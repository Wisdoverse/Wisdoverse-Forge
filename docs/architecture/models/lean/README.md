# Verify the Forge models with Lean

Use [Lean 4](https://lean-lang.org/install/) with the version in [lean-toolchain](lean-toolchain).
Run these commands from the repository root. The models use only the Lean distribution.

```sh
cd docs/architecture/models/lean
lean --version
lean -j1 -DwarningAsError=true WalHandoff.lean
lean -j1 -DwarningAsError=true TaskStatus.lean
lean -j1 -DwarningAsError=true Bounds.lean
lean -j1 -DwarningAsError=true Transport.lean
lean -j1 -DwarningAsError=true Framing.lean
lean -j1 -DwarningAsError=true Feed.lean
```

Expect version 4.37.1 and a zero exit code. If a check fails, compare the first failed
theorem with its implementation and tests before changing the model.
A proof covers the stated transition rules. Check the linked implementation separately
after changing a rule.

## Sidecar delivery

[WalHandoff.lean](WalHandoff.lean) starts when the sidecar appends one event
to the write-ahead log (WAL). Induction covers any finite number of sequential
attempts, including retries after a timeout, lost reply or failed file removal.

- `noLoss` and `confirmedRemoval` prove that either the record remains buffered or
  the broker has accepted it, and that deletion requires a positive reply.
- `copiesBounded` and `copyBoundAttained` prove the upper bound of one accepted
  copy per attempt. Every attempt can succeed even if every reply is lost.
- `healthyRemoval`, `duplicateAcceptance` and `legacyPrematureRemoval` exhibit
  successful cleanup, duplicate delivery and the previous loss after a local flush.

The [live and replay paths](../../../../rust/bins/sidecar/src/unix_socket_listener.rs)
share `attempt_durable_publish`. It returns `Ack` only after
[`publish_and_wait_for_ack`](../../../../rust/bins/sidecar/src/publisher.rs) receives
the JetStream reply. Both paths then call [`Wal::acknowledge`](../../../../rust/bins/sidecar/src/wal.rs).
The [broker test and TLC run](../../overview.md#check-the-sidecar-wal-handoff)
exercise this boundary and the two-attempt model.

The proof assumes a stable file until deletion, retained stream copies and
a reply tied to the current attempt. It excludes overlapping attempts, late
broker actions, pre-append failure and stream expiry. A trace can keep retrying
forever. Eventual delivery and exactly-once delivery do not follow.

## Task transitions and retry

[TaskStatus.lean](TaskStatus.lean) compares all 49 pairs in the
[Rust move table](../../../../rust/crates/core/src/types.rs) and
[migration 114](../../../../rust/crates/db/migrations/114_orchestration_task_status_transitions.sql).
The two agree on every status change. The trigger skips updates with equal statuses.
Rust rejects three of those self-moves, for working, completed and failed tasks.

Only completed tasks must stay in the same state through every finite sequence of
allowed writes. Failed and canceled tasks can reopen. All seven states are reachable
from backlog in this graph.

The [retry policy](../../../../rust/crates/api/src/domain/orchestration.rs) checks
approval before accepting a retry. The proof groups reasons by the two strings the
policy compares, with one class for all other inputs. Each admitted retry can reset
to the [initial lane](../../../../rust/crates/core/src/orchestration_view.rs)
under both write policies, across all 16 combinations of missing input, approval,
parent and dependency flags. Run the [database tests](../../../../rust/crates/api/tests/orchestration_blocked_reasons_test/retry.rs)
to check stored metadata, conflicting writes and dispatch.

## Integer limits

[Bounds.lean](Bounds.lean) checks these rules using exact arithmetic.

- The [replay window](../../../../rust/crates/jobs/src/replay_window.rs) includes both
  300-second endpoints. Even opposite signed 64-bit extremes fit an unsigned difference.
- The [Docker stop timeout](../../../../rust/crates/platform/src/container.rs) must fit a
  signed 32-bit integer. The [terminal input cap](../../../../rust/crates/api/src/gateway/ws.rs)
  rejects a 65,537-byte payload even though that size fits the WebSocket cap.
  Encoded frame size and transport behavior need separate tests.
- Given a baseline, the [gzip check](../../../../scripts/check-bundle-budget.mjs)
  allows the smaller of the [absolute budget](../../../../scripts/bundle-budget.json)
  and 105% of the baseline rounded down to whole bytes. This assumes exact sums and products.
- With positive totals, passing both [extension thresholds](../../../../tests/vitest.config.ts)
  implies passing the lower one on pooled counts. For each of the four metrics, a
  pooled result can pass even the higher threshold while TypeScript misses its own.

The coverage result models integer hundredths of a percentage point. It excludes
empty groups, zero totals and floating-point rounding. For example, `@vitest/istanbul-lib-coverage` 2.1.1
reports 71.47% for 7,147,000,004,191 hits out of 10,000,000,005,864. The exact
ratio falls just below the floor. Keep the actual coverage run as the CI check.

## HTTP retries and provider responses

[Transport.lean](Transport.lean) checks when the
[Platform CLI](../../../../rust/crates/cli/src/client/http.rs) retries a response.
Only GET and DELETE can retry. Each retry spends one unit from either the
three retries for 429 or the two shared by 502 and 503. Five retries are
possible on a single GET, even though neither counter alone reaches five.

For upstream HTTP failures, the model partitions numeric statuses and
compares [prompt](../../../../rust/crates/api/src/domain/prompt.rs) and
[knowledge](../../../../rust/crates/orchestrator/src/knowledge/handler.rs)
responses. A 429 with a parsed delay is the only case that returns
`Retry-After`. The output is between one and 300 seconds inclusive.
Keep the HTTP tests for header parsing, response encoding and transport errors.

## Stream boundaries and browser attention

[Framing.lean](Framing.lean) checks the [SSE reader](../../../../rust/crates/llm/src/sse_framer.rs).
For any partition of a byte list into successful chunks, removing carriage
returns and framing produces the same output. Two line feeds terminate a
frame. Both count toward the 4 MiB limit. With a full buffer, the next
non-carriage-return byte stops the stream with one error. The proof assumes a
deterministic complete-frame decoder. Test UTF-8 conversion and payload parsing
with the reader itself.

[Feed.lean](Feed.lean) checks the [attention list](../../../../src/app/entities/feed/model/feed.store.ts).
Appends retain the newest 100 items. Interleaving appends, removals and resets
preserves the bound and survivor order. With unique IDs, dismissal removes
exactly one matching item. This assumes fresh IDs, exact counter increments
and no counter reset while earlier IDs remain in use.

The [WebSocket handler](../../../../src/app/hooks/useWsDispatch.ts) model covers
six event kinds. Both permission spellings and blocked events request attention.
Text and token streams create neither activity nor attention. The projection
uses decoded flat fields and allows separate clock readings for activity and
attention. The decoder and browser rendering remain outside the proof.
