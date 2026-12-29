# Wisdoverse Forge Rust Backend

## Quick Start

Install the Rust toolchain, the protobuf compiler, and Git.
For the full workspace test suite, use a PostgreSQL test server and two disposable JetStream brokers.

- Set `DATABASE_URL` to the PostgreSQL test database. Use a role that can create and drop SQLx test databases.
- Put Git and standard Unix fixture tools on `PATH`.
- Set `NATS_TEST_URL` to a disposable broker with JetStream enabled and `NATS_BOOT_TEST_URL` to a separate fresh JetStream broker.
  See [JetStream integration tests](#jetstream-integration-tests) for a local Docker recipe.

From the repository root, run:

```bash
cd rust
cargo check
cargo test --workspace
cargo build --release
```

The test command prints the passing, failed, and ignored totals for each suite.
The [integration prerequisites](#integration-prerequisites-and-test-counts) describe the separate opt-in test groups.

## Project Structure

| Crate    | Purpose                                        |
| -------- | ---------------------------------------------- |
| core     | Shared types, errors, config, TenantScope      |
| db       | SQLx pool, migrations, entity structs          |
| auth     | JWT, Argon2, AuthUser middleware               |
| infra    | Redis + NATS clients (graceful degradation)    |
| api      | Axum router, routes, services, repositories    |
| platform | Docker container management, security, pool    |
| jobs     | PostgreSQL task queue (FOR UPDATE SKIP LOCKED) |
| llm      | Multi-provider LLM gateway                     |
| server   | Main server binary                             |
| sidecar  | Agent container sidecar                        |

## Development

```bash
make ci              # Run full CI check locally
make fmt             # Format code
make clippy          # Lint
make audit           # Security audit
```

## Environment Variables

Required:

- `DATABASE_URL` -- PostgreSQL connection string
- `JWT_SECRET` -- JWT signing key (>= 32 chars)

Optional:

- `REDIS_URL` -- Redis connection (graceful degradation if absent)
- `NATS_URL` -- NATS connection (graceful degradation if absent)
- `PORT` -- Server port (default: 4003)
- `HOST` -- Bind address (default: 0.0.0.0)
- `LOG_LEVEL` -- Log level (default: info)
- `CORS_ORIGIN` -- Allowed CORS origin (required in production)

## Docker

```bash
make docker          # Build server + sidecar images
```

## Tests

The workspace suites cover:

- Security policy enforcement
- Error handling (3-layer system)
- JWT/Argon2 auth
- Tenant isolation (TenantScope)
- HMAC message signing
- WAL buffer resilience
- Type system invariants

The Docker stop timeout contract test sends requests to a loopback HTTP
fixture. It checks that timeouts within the signed 32-bit range reach the
`t` query parameter unchanged and that wider values fail before a request.

The Anthropic request contract test compares chat and streaming JSON at a
local HTTP endpoint. Both paths use the same token budget and system prompt
rules. An omitted temperature leaves the provider default in effect.

### Provider base URL port range

With the Rust build tools installed, run this test from `rust/`.
The test uses local configuration drafts and makes no provider requests.

```sh
cargo test --locked -p agentforge-api --lib \
  domain::credential::tests::prop_parsing_bounds_provider_draft_port_range -- --exact
```

Expect one passing test. The test covers creation and update for every port from 65520 through 65551.
Both operations must trim the surrounding spaces and preserve the URL through port 65535.
For higher ports in this range, both must return a validation error.

For the replay of the port check from #935, use separate worktrees at `a8dc3835` and `b9dea362`.

1. Copy the same test into the credential test module in each worktree.
2. Use a separate Cargo target directory for each worktree.
3. From `rust/` in each worktree, run the command above.

On the parent revision, creation accepted port 65536.
On the fixed revision, the test passed all 32 port cases for both operations.
This property covers draft URL syntax only.

### Provider prompt history budget

From `rust/`, run the history tests with the Rust toolchain installed.

```sh
cargo test --locked -p agentforge-api --lib services::prompt::build_history_tests
```

The history budgets for an unknown model and `llama3.2` are 2,252 and 4,505 estimated tokens.
An exact fit keeps the last two messages in order. One token over keeps only the
last message, even when an older message would fit.

### Provider prompt stream cleanup

Install the repository Rust toolchain. Set `DATABASE_URL` to a disposable PostgreSQL 18 instance.
Use a role that can create and drop SQLx test databases. Run this command from `rust/`.

```sh
cargo test --locked -p agentforge-api --test provider_prompt_e2e prompt_disconnect_ -- --test-threads=1
```

Expect two passing tests. Both use the API router, PostgreSQL, and a mock provider.
The first test disconnects an interrupted stream before or after a replacement starts for the same Agent.
In both cases, an overlapping prompt receives HTTP 409 and the replacement reply finishes normally.
The second test drops an unread response after a panic poisons the prompt mutex.
The same Agent then accepts a new prompt and completes the reply.

### Agent lifecycle lock test

Set `DATABASE_URL` to a disposable PostgreSQL 18 instance with a role that can
create and drop SQLx test databases. Run this command from `rust/`.

```sh
cargo test -p agentforge-api --lib -- \
  services::agent_container_control::tests::post_start_sweep_can_reacquire_lifecycle_only_after_finish_commit --exact
```

Expect one passing test. A separate PostgreSQL connection checks that the lock
is held before the lifecycle transaction finishes and can be acquired after it
finishes. PostgreSQL also reports that the holder transaction committed.

### Runtime recovery tests

Set `DATABASE_URL` to a disposable PostgreSQL 18 instance with a role that can
create and drop SQLx test databases. With the repository Rust toolchain, run
these commands from `rust/`.

```sh
cargo test --locked -p agentforge-orchestrator --test dispatch_reaper_contract
cargo test --locked -p agentforge-orchestrator --test workflow_reconcile_contract
cargo test --locked -p agentforge-jobs --lib queue::tests::prop_concurrency_timing_abandoned_claims_preserve_retry_budget -- --exact
```

Expect the tests to pass. Timed-out dispatches return assigned tasks to pending,
a recovered workflow execution clears its missing mark, and an abandoned job
claim preserves its retry budget. The workflow tests use controlled execution
observations and a local runtime to restart nodes.

### API migration source checks

From the repository checkout, run these checks with the Rust toolchain installed. The checks run without PostgreSQL.

```sh
cd rust
cargo test --locked -p agentforge-db --lib migration_sources_tests
```

All four tests should pass. They compare the API's embedded migration names and
SQL bytes with the files on disk and run the manifest verifier used before
SQLx at startup.

Commit `6510bfdd` restored the original bytes of
`015_agent_fk_policy.sql` after a comment edit caused a manifest mismatch.
If an already-applied migration changes, restore its original bytes and put
any schema changes in a new migration. The source checks compare files with
the embedded manifest. SQLx separately validates the checksums recorded in
`_sqlx_migrations` on the target database.

### Review migration contract tests

Set `DATABASE_URL` to a disposable PostgreSQL 18 instance with a role that can
create SQLx test databases. Then run these commands from the repository root.

```sh
cd rust
cargo test --locked -p agentforge-orchestrator --test audit_actor_type_contract \
  prop_migration_schema_http_review_decisions_persist_human_audits -- --exact
cargo test --locked -p agentforge-db --test schema_hardening_contract \
  prop_migration_schema_review_status_vocabulary -- --exact
```

Expect one passing test per command. The first sends a review approval and a
workflow decision through the HTTP router and reads the two audit rows from
PostgreSQL. It uses the in-memory workflow runtime. The second verifies that
the review-status CHECK accepts the seven canonical values and NULL, and
rejects a typo with PostgreSQL error 23514 without changing the saved value.

### Redis presence integration tests

Start a disposable Redis instance and set `REDIS_TEST_URL` to its URL. From `rust/`, run:

```sh
cargo test -p agentforge-jobs --test presence_redis_test -- --ignored
```

The Rust Tests CI job starts Redis and uses filtered nextest to run the five
ignored cases in `presence_redis_test`.

### JetStream integration tests

Start a disposable NATS broker with Docker. Set `DATABASE_URL` to a PostgreSQL test server that can create databases.

From `rust/`, run:

```sh
(
  set -e
  broker=$(docker run --rm -d -p 127.0.0.1::4222 nats:2.12.7-alpine -js)
  trap 'docker stop "$broker" >/dev/null' EXIT
  export NATS_TEST_URL="nats://$(docker port "$broker" 4222/tcp)"
  cargo test -p agentforge-jobs --test event_consumer_contract \
    --test orchestration_result_contract --test orchestration_durable_delivery_test
  cargo test -p agentforge-sidecar -- --ignored
)
```

For the server startup stream property, start a separate disposable broker using
the same Docker recipe. Export its URL as `NATS_BOOT_TEST_URL` and run
`cargo test -p agentforge-server --bin agentforge-server prop_contract_drift_events_boot_preserves_stream_and_sequence`.
The property requires a fresh broker and verifies provisioning against its real
stored messages. CI starts both brokers and runs the property in the workspace tests.

### Orchestrator realtime relay recovery

From `rust/`, run the two recovery properties with the Rust toolchain installed.
The startup case opens and closes its own loopback NATS stand-in.

```sh
cargo test --locked -p agentforge-orchestrator --lib prop_concurrency_timing_configured_relay_recovers_after_startup_outage
cargo test --locked -p agentforge-orchestrator --lib prop_concurrency_timing_relay_monitor_uses_last_bounded_sample
```

The startup case checks ordered local delivery throughout an outage and one
new NATS publication after recovery. The monitor case checks both connection
directions and records one transition after at most four live-state samples.

### Provider prompt interruption after a panic

Install the repository Rust toolchain.
Set `DATABASE_URL` to a disposable PostgreSQL 18 instance.
Use a role that can create and drop SQLx test databases.
Run this command from `rust/`.

```sh
cargo test --locked -p agentforge-api --lib services::agent_prompt::tests::prop_concurrency_timing_prompt_interrupt_recovers_after_poison -- --exact
```

Expect one passing test. A thread panics while it holds the prompt mutex.
The test registers one stream before the panic and one after the panic.
The test observes a cancellation signal for each stream.
Both streams use the same Agent and prompt mutex.
The test uses pending streams and makes no provider requests.

For the replay of the prompt mutex change from #941, use clean worktrees at `f8ca7843` and `0460e37e`.

1. From `rust/` in each worktree, append the same test module to `crates/api/src/services/agent_prompt.rs`.
2. Use a separate Cargo target directory for each worktree.
3. From `rust/` in each worktree, run the command above.

On the parent revision, the first interrupt caused a panic.
On the fixed revision, both streams received cancellation signals.
When we restored only the old lock handling in `register_inflight_stream`, the second registration panicked.

### Clone image integration tests

With Docker running and access to the public Git fixture, run `make build-clone` at the repository root.
From `rust/`, run `cargo test -p agentforge-platform --lib clone_runtime::tests::e2e_ -- --ignored`.
These cases check a public clone and the container user's access to its test credential.

### Integration prerequisites and test counts

The Rust Tests job reports passing, failing, and ignored totals for each command.
Check the job summary for its actual counts.
Each named integration step enforces its required pass count.

| Test group                  | Where it runs                                                                                                         |
| --------------------------- | --------------------------------------------------------------------------------------------------------------------- |
| Self-fix bridge and rebuild | Workspace tests use Git and Unix fixture tools on the runner.                                                         |
| Redis presence              | The named step runs the ignored cases against a disposable Redis service.                                             |
| Jobs and sidecar JetStream  | Workspace tests and the named sidecar step use the job's disposable broker.                                           |
| NATS auth callout           | Workspace plumbing tests use the shared broker. The known-agent step starts a separate broker with fresh credentials. |
| Clone image                 | The named step builds the image and runs the public clone and credential-read cases.                                  |
| Platform CLI                | Workspace tests run the Rust binary against HTTP and output fixtures. A supplied Go binary adds optional comparisons. |
| Buildx context header       | A local socket accepts a request for a workspace-relative context.                                                    |

Job queue workers poll for committed jobs that are due. Rolled-back enqueues
leave no job to claim. Migration 073 removed the unused `new_job` notification.
The queue contract test pairs transaction commit and rollback with direct job
priorities above and below the transactional job. Each case checks claim order
and verifies the retired notification stays absent through a committed marker.

The orchestrator's PostgreSQL contract tests exercise duplicate assignment and
dispatch while a dispatch is queued, starting, or started. A task can dispatch
again after both the task and its active dispatch are marked failed.

The result writer contract test replays completed and failed deliveries for
ordinary and self-fix tasks. A completed self-fix task has one PR preparation
job and keeps the existing job identity if it was already queued.

The sidecar inbox test reopens the same files twice with a finished delivery
marker and each combination of leftover assignment and result files. Recovery
keeps the marker, removes finished leftovers, and still lists unfinished
assignments and their cached results for replay.

The Agent stop contract test uses disposable PostgreSQL and a local Docker HTTP
fixture. It clears an Agent's container reference and marks it offline when
inspect confirms absence. A repeated stop needs no Docker request. A running
container or a failed inspect leaves the stored reference and status intact.

Run `python3 scripts/check-rust-test-skips.py` from the repository root to check formatted Rust test functions for explicit
early success returns. This guard covers the common `return;` and `return Ok(())` forms. Assertions still need to cover
the result of each operation, including branches that reach the end of the function.

### Unused Rust dependency report

Install the pinned [cargo-machete 0.10.1](https://github.com/bnjbvr/cargo-machete/releases/tag/v0.10.1).
Run these commands from the repository root:

```sh
cargo install --locked cargo-machete --version 0.10.1
node scripts/report-rust-unused-deps.mjs --check
```

The report compares the current Rust workspace with `rust/unused-dependencies-baseline.tsv`.
Each row has a repository-relative manifest path, package name, and dependency name.
The scanner excludes build output and the vendored SQLx sources under `rust/third_party`.
In check mode, exit code 0 means the scan found no new rows. Exit code 1 means new rows need review.
A tool error or an incomplete scan returns exit code 2. Run without `--check` to report changes without enforcing the baseline.

Review each finding before changing a dependency.
Check generated code, build scripts and feature-specific targets for uses the scanner may miss.
Use `node scripts/report-rust-unused-deps.mjs --snapshot` to print the current rows when validating a baseline change.

When Cargo reports `cargo::unused_workspace_dependencies`, verify that no member inherits the entry before removal.
Keep direct dependency declarations in member manifests.
From the same `rust/` directory, run `cargo metadata --format-version 1 --all-features --locked` before and after removal.
Compare the resolved packages, edges, and features across all targets.
Confirm that `Cargo.lock` has identical bytes.

### Verify a Rust test runner change

The Rust Tests job runs the workspace with the pinned nextest CI profile.
It publishes JUnit results and a test inventory, then runs the workspace doctests with Cargo.
The workspace summary requires one passing JUnit result per non-ignored inventory
case, matched by binary ID and test name. Only completed results count toward
that match. Extra or duplicate completed results fail the check.
The separate service steps enforce pass counts for sidecar JetStream, known-agent
authentication, clone image, and Redis presence. The clone image and Redis presence
steps use filtered nextest with the same workspace build settings and run only
the selected ignored cases.

For a runner change, compare the two inventories in one checkout with the same toolchain and features.
From `rust/`, capture the baseline and candidate lists:

```sh
cargo test --workspace --locked --no-run --message-format json > libtest-binaries.json
cargo nextest list --workspace --locked --profile ci --run-ignored all --message-format json > nextest-list.json
cargo test --workspace --locked --doc -- --list
```

From each Cargo compiler artifact with `profile.test` and an executable, list tests with `--list --format terse`.
List its ignored tests with `--list --format terse --ignored`. Keep rows ending in `: test`.
Use Cargo metadata to map the artifact package ID to its package name.
Compare sorted package, target kind, target name, test name, and ignored status against the nextest JSON suites.
The workspace doctest command remains the same. Compare its names separately by crate.

After the runner change merges, record five distinct completed main-branch CI run IDs.
Set `repo` to the GitHub owner and repository.
For each recorded `run_id`, read the Rust Tests job start time, end time, and conclusion:

```sh
gh api "repos/$repo/actions/runs/$run_id/jobs" --paginate \
  --jq '.jobs[] | select(.name == "Rust Tests") | [.started_at, .completed_at, .conclusion] | @tsv'
```

Use total job time, including the CLI build and service tests, for the 420-second median target.

The December 2 [runner comparison](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/46783093958/job/143131695500) produced byte-identical Cargo and nextest inventories for 157 targets, including four empty targets. Nextest ran 3,088 tests successfully and listed 17 as ignored. Cargo retained the same 13 doctest harnesses and five ignored examples. All eleven explicit service cases passed. The full PR job took 1,371 seconds, including 261 seconds running the nextest cases. The five-run median on `main` must be measured after integration.

### Integration target grouping pilot

Keep the existing `agentforge-jobs` integration targets. The #1411 pilot combined
seven binaries into one. Both layouts listed 45 cases, including seven ignored
cases, with no missing or duplicate cases after removing one module prefix from
each aggregate case name.

The Rust Tests job selects the `presence_redis_test` binary with nextest.
An aggregate-only layout removes that target, so the CI step fails with no
matching tests. The new name
`orchestration_durable_delivery_test::measure_assignment_outbox_latency` also
changes the `--exact` filter for `measure_assignment_outbox_latency`. Keeping the
aggregate and all seven old targets in Cargo's default discovery registers every
case twice.

The pilot used revision `58f9ff6e320a43383a84b50f50738ce0d344065c`, its committed
lockfile, Rust and Cargo 1.95.0 on Linux x86-64, the workspace test profile, and two
Cargo jobs. Both layouts used the default linker and disabled sccache. Each build
recompiled the package and reused the same dependency artifacts. No test bodies
ran. Child CPU seconds include user and system time for Cargo and its
descendants through compilation and linking.

| Pair | Reference wall (s) | Aggregate wall (s) | Reference child CPU (s) | Aggregate child CPU (s) |
| ---: | -----------------: | -----------------: | ----------------------: | ----------------------: |
|    1 |            217.051 |            237.875 |                  46.917 |                  29.839 |
|    2 |            150.622 |             89.469 |                  44.610 |                  25.041 |
|    3 |             97.675 |             86.775 |                  42.728 |                  26.680 |
|    4 |            107.671 |            175.403 |                  41.954 |                  29.503 |
|    5 |            134.985 |            160.928 |                  43.216 |                  28.254 |

The seven reference executables totaled 496,385,240 file bytes. The pilot
executable was 84,645,392 file bytes in every trial. The aggregate used less
CPU in each pair. The 10-second CPU pressure average ranged from 82.06% to
93.99% at the trial boundaries, and the wall-time ranges overlap. The 420-second
target still uses the total hosted Rust Tests job duration, including the CLI
build and service tests.

To reproduce the compile and discovery comparison, use a disposable checkout
at the pinned revision and an absolute `CARGO_TARGET_DIR` on disk reserved for
the pilot. Set `CARGO_BUILD_RUSTC_WRAPPER=` and run from `rust/`. First warm the
dependencies, then clean only `agentforge-jobs` before each timed build.

```sh
cargo test --locked --offline -j 2 -p agentforge-jobs --no-run --lib
cargo clean --offline -p agentforge-jobs
cargo test --locked --offline -j 2 -p agentforge-jobs --no-run --message-format json --timings \
  --test dependency_release_benchmark --test event_consumer_contract \
  --test orchestration_durable_delivery_test --test orchestration_lease_recovery_test \
  --test orchestration_result_contract --test participant_heartbeat_liveness_test \
  --test presence_redis_test
```

For the candidate, add `crates/jobs/tests/pilot/main.rs`. For each target above,
add `#[path = "../<target>.rs"] mod <target>;` with the target name substituted.
Keep the same flags and replace the seven `--test` selectors with `--test pilot`.
Alternate layouts in the same checkout and remove the aggregate file for each
reference build. Both layouts should reuse every dependency artifact. List the
emitted executables with the libtest commands above and compare the old target
name, case name, and ignored flag after stripping the candidate module prefix.
