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

### Redis presence integration tests

Start a disposable Redis instance and set `REDIS_TEST_URL` to its URL. From `rust/`, run:

```sh
cargo test -p agentforge-jobs --test presence_redis_test -- --ignored
```

The Rust Tests CI job starts Redis and runs this command.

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

### Verify a Rust test runner change

The Rust Tests job runs the workspace with the pinned nextest CI profile.
It publishes JUnit results and a test inventory, then runs the workspace doctests with Cargo.
The separate service steps still count the sidecar JetStream, known-agent authentication, clone image, and Redis presence tests.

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
