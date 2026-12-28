# Orchestration Architecture

Wisdoverse Forge orchestration is owned by the Rust orchestrator in the default runtime path. It is responsible for participant provisioning, tasks, reviews, teams, metrics, knowledge, and workflow execution backed by Temporal when enabled.

## Service Boundary

| Service           | Port            | Responsibility                                                  |
| ----------------- | --------------- | --------------------------------------------------------------- |
| Rust API          | `4003`          | Agent execution, internal MCP bridge, user-facing control plane |
| Rust orchestrator | `4010`          | Orchestration APIs, workflow runtime, orchestration realtime    |
| Temporal          | `7233` / `8233` | Durable workflow execution and operator UI                      |

## Core Domains

| Domain       | Description                                                                 |
| ------------ | --------------------------------------------------------------------------- |
| Participants | Internal participants linked to users or agents for orchestration scenarios |
| Tasks        | Work items, assignment state, transitions, and execution metadata           |
| Reviews      | Review rounds, comments, approvals, and rejections                          |
| Teams        | Team definitions and memberships                                            |
| Metrics      | Aggregated operational metrics over orchestration state                     |
| Knowledge    | Search and indexing integrations for orchestration context                  |
| Workflows    | DAG definitions, node state, runtime history, and live execution            |

## Workflow Runtime

In the current default path:

1. Workflow CRUD is served by the Rust orchestrator.
2. When `ORCHESTRATOR_TEMPORAL_ENABLED=true`, the orchestrator connects to Temporal.
3. The orchestrator starts its local workflow worker during live startup.
4. Workflow activities call the Rust API internal MCP endpoint to create sessions, prompt agents, and poll results.
5. Workflow run, status, cancel, signal, and history endpoints are fully owned by the Rust orchestrator.

`POST /api/v1/workflows` accepts up to 256 valid nodes and returns them in the response.
For more than 256 nodes, the orchestrator returns HTTP `400` with `workflow node count exceeds limit`.
The [workflow contract test](../../rust/crates/orchestrator/tests/workflow_contract.rs) covers both sides of the limit through the API with in-memory storage.

### Workflow reconciler error backoff

Both failed leader tick paths in [the workflow reconciler](../../rust/crates/orchestrator/src/workflow_reconciler.rs)
use `next_error_backoff`. For any previous `u32` streak, `saturating_add(1)`
advances it by one or leaves it at `u32::MAX`. For a streak of zero,
`backoff_ticks` returns zero. For streaks of 1 through 3, the shift distance is
0 through 2, yielding 1, 2, and 4 skipped ticks. For streaks of 4 through 32,
the shift yields at least 8 and the cap returns 8. From 33 onward,
`checked_shl` returns `None` and the fallback also caps to 8. This proves the
arithmetic contract for every input. Successful leader ticks reset the streak,
and skipped ticks do not advance it.

With [the shipped 60-second interval](../../rust/crates/orchestrator/src/workflow_reconciler.rs),
reaching the overflow boundary from a fresh streak would take about 73,500
years of consecutive failed attempts, including the scheduled skips.

The optional Kani proof requires Linux, Python 3, GNU `timeout`, and [Kani 0.69.0](https://github.com/model-checking/kani/releases/tag/kani-0.69.0).
After [Kani setup](https://model-checking.github.io/kani/install-guide.html), run the command from the repository root.
The command copies `MAX_BACKOFF_TICKS`, `backoff_ticks`, and `next_error_backoff` into a temporary file.

```sh
python3 - <<'PYTHON'
import re
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory

source = Path("rust/crates/orchestrator/src/workflow_reconciler.rs").read_bytes()
parts = []
for name, pattern in (
    ("MAX_BACKOFF_TICKS", rb"^pub const MAX_BACKOFF_TICKS: u32 = [^;\n]+;$"),
    ("backoff_ticks", rb"^pub fn backoff_ticks\([^\n]*\) -> u32 \{\n.*?^\}$"),
    ("next_error_backoff", rb"^fn next_error_backoff\([^\n]*\) -> \(u32, u32\) \{\n.*?^\}$"),
):
    matches = re.findall(pattern, source, re.MULTILINE | re.DOTALL)
    if len(matches) != 1:
        raise SystemExit(f"Cannot select {name} exactly once. Review the proof input boundaries.")
    parts.extend(matches)

proof = Path("docs/architecture/models/reconciler_backoff.rs").read_bytes()
with TemporaryDirectory() as scratch:
    name = "reconciler_backoff.rs"
    (Path(scratch) / name).write_bytes(b"\n\n".join((*parts, proof)))
    run(["timeout", "-k", "5s", "180s", "kani", name], cwd=scratch, check=True)
PYTHON
```

Expect `VERIFICATION:- SUCCESSFUL` and `SATISFIED` for `u32 saturation boundary`.
The [proof](models/reconciler_backoff.rs) verifies counter saturation and the skip schedule for every previous `u32` streak.
It also verifies that a streak of zero skips no ticks.
The proof covers only arithmetic for a single transition.
Leader election, tick scheduling, and calls to Temporal and PostgreSQL require runtime validation.
Kani 0.69.0 passed the proof. Replacing `saturating_add(1)` with `wrapping_add(1)` in a temporary copy failed the failure count assertion.

With the Rust toolchain installed, run the regression from the repository root.
Expect one passing test covering the schedule and the counter boundary.

```sh
cd rust
cargo test --locked -p agentforge-orchestrator --lib workflow_reconciler::tests::prop_workflow_reconciler_error_backoff_saturates -- --exact
```

### Runtime deadlines

The [prompt service](../../rust/crates/api/src/services/prompt.rs) gives a
provider 60 seconds to start a stream and 90 seconds to produce each decoded
item. An idle gap returns a retryable stream error. Progress starts a new idle
window, while the separate total-stream deadline still applies.

The [agent-task activity](../../rust/crates/orchestrator/src/workflow/activities.rs)
checks its elapsed limit before starting each status poll. Its one-time warnings
appear at 50% and 90% of the limit. The first poll at or after the limit fails
the node with a non-retryable deadline error. A status request already in
progress is governed by the status client's request behavior.

Both agent tasks and human reviews use the same warning thresholds. For a
duration of `n` whole seconds, the 90% threshold is `n - ceil(n / 10)`, which
equals `floor(9n / 10)` because `n` is an integer. The subtraction stays
within range for every `u64` duration.

## Internal Structure

The orchestrator is organized around repository, service, transport, and runtime layers inside `rust/crates/orchestrator/`.

Key modules include:

- `auth/` for participant provisioning and API auth modes
- `task/`, `review/`, `team/`, `metrics/`, `knowledge/`, `workflow/` for domain logic
- `realtime.rs` for orchestration-specific WebSocket fan-out
- `state.rs` for live dependency construction and service wiring

### Workspace dispatch

Each queued task gets its participant counts and available candidates from
the workspace of its task group’s project. Dispatch prefers an available
Agent in that exact project, then falls back to another available Agent in
the same workspace. The reservation rechecks the task and participant
before marking the participant busy.

## Realtime Model

The orchestrator exposes `/ws/events` for orchestration updates. This is separate from the Rust API browser-facing `/ws` gateway.

## Dependencies

| Dependency                      | Required                                    | Purpose                                           |
| ------------------------------- | ------------------------------------------- | ------------------------------------------------- |
| Orchestrator PostgreSQL         | Yes in live mode                            | Persistent orchestration state                    |
| Temporal                        | Required for live workflow runtime          | Durable workflow engine                           |
| Rust API MCP endpoint           | Required for live workflow agent activities | Session creation, prompt dispatch, status polling |
| OpenSearch / embedding provider | Optional                                    | Knowledge search and embedding workflows          |

## Historical Note

The former Go orchestrator and helper runtime paths are not part of the default stack. When older design docs mention BullMQ, Go services, or placeholder workflow execution, read them as migration history rather than current architecture.
