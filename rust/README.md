# Wisdoverse Forge Rust Backend

## Quick Start

```bash
cd rust
cargo check          # Verify compilation
cargo test           # Run all tests
cargo build --release # Build release binaries
```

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

197 tests covering:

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

All five tests should pass. The Rust Tests CI job starts Redis and runs this command.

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

The nine jobs cases and three explicitly selected sidecar cases should pass. Workspace tests also require this broker.
The Rust Tests CI job starts its own broker.

### Clone image integration tests

With Docker running and access to the public Git fixture, run `make build-clone` at the repository root.
From `rust/`, run `cargo test -p agentforge-platform --lib clone_runtime::tests::e2e_ -- --ignored`.
The two cases check a public clone and the container user's access to its test credential.

### Integration prerequisites and test counts

The Rust Tests job reports passing, failing and ignored counts for each Cargo command. The workspace count includes
tests that the named integration steps subsequently run. For each selector the job requires at least its documented
number of passing cases.

| Tests previously reporting success without running | Where they run                                                                                                    |
| -------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------- |
| Six self-fix bridge and five rebuild cases         | Workspace tests use Git and Unix fixture tools on the runner.                                                     |
| Five Redis presence cases                          | The Redis presence step runs the ignored cases against a disposable service.                                      |
| Nine jobs and three sidecar broker cases           | Workspace tests and the explicit sidecar invocation use the job's disposable JetStream broker.                    |
| Three auth-callout broker cases                    | Two run against the disposable broker. The known-agent step starts its own broker with fresh credentials.         |
| Two clone image cases                              | The clone image step builds the image and requires the public clone and credential-read cases to pass.            |
| Twelve Platform CLI cases                          | Each checks the Rust binary against HTTP and output fixtures. An available Go binary adds an optional comparison. |
| Buildx context header                              | A local socket accepts a request for a workspace-relative context without creating a host workspace.              |

Run `python3 scripts/check-rust-test-skips.py` from the repository root to check formatted Rust test functions for explicit
early success returns. This guard covers the common `return;` and `return Ok(())` forms. Assertions still need to cover
the result of each operation, including branches that reach the end of the function.
