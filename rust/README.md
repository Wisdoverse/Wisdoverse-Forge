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

### Unused Rust dependency report

Install the pinned [cargo-machete 0.10.1](https://github.com/bnjbvr/cargo-machete/releases/tag/v0.10.1).
Run these commands from the repository root:

```sh
cargo install --locked cargo-machete --version 0.10.1
node scripts/report-rust-unused-deps.mjs
```

The report compares the current Rust workspace with `rust/unused-dependencies-baseline.tsv`.
Each row has a repository-relative manifest path, package name, and dependency name.
The scanner excludes build output and the vendored SQLx sources under `rust/third_party`.
A successful scan reports additions and removals with exit code 0.
A tool error or an incomplete scan returns exit code 2.

Review each finding before changing a dependency.
Generated code and build scripts can account for findings such as `prost` and `tonic-prost-build`.
Use `node scripts/report-rust-unused-deps.mjs --snapshot` to print the current rows when validating a baseline change.
