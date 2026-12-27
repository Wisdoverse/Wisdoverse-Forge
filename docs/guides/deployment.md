# Deployment Guide

This guide describes the supported Docker Compose deployment models for the current Rust-first runtime.

## Current Default Runtime

The default backend deployment path contains these services:

- `agentforge-server` (`agentforge-server`) on `:4003`
- `agentforge-frontend` (`agentforge-frontend`) serving the built SPA inside the `prod` profile
- `orchestrator` (`agentforge-orchestrator`) on `:4010`
- `temporal` on `:7233` with UI on `:8233`
- PostgreSQL, Redis, and NATS backing services

Legacy `agentforge`, `platform-runtime`, `agentforge-mcp`, and `orchestrator-legacy` helper paths are not part of the default runtime.

In the self-contained `prod` profile, Caddy terminates HTTPS and proxies
browser routes and static assets to the `agentforge-frontend` artifact service.
In the `external` profile,
frontend assets are still deployed by your web tier or deployment automation.

## Prerequisites

- Docker and Docker Compose v2
- Make
- A populated `docker/.env`
- For external mode, reachable external databases and networks

## One-Time Setup

For a first local self-host trial, use the bootstrap target:

```bash
make bootstrap-local
```

It creates `docker/.env` when missing and fills the local secrets required by
the default Compose stack.
Both bootstrap targets keep existing custom settings such as the NATS server name.

With `ENVIRONMENT=production`, the API requires a nonblank `LLM_ENCRYPTION_KEY` at startup.
The API accepts an unset or blank value in development.
When the API receives no `ENVIRONMENT` setting, it uses development mode.

For production or shared environments, review and manage `docker/.env`
explicitly:

```bash
cp docker/.env.example docker/.env
make setup
```

At minimum, configure these values in `docker/.env`:

- `POSTGRES_PASSWORD`
- `ORCHESTRATOR_DB_PASSWORD` (`prod` profile; use hex, for example `openssl rand -hex 24`)
- `REDIS_PASSWORD`
- `JWT_SECRET`
- NATS callout variables listed in [NATS Auth Runbook](../runbooks/nats-auth.md)
- `STORAGE_PROVIDER` and `STORAGE_LOCAL_PATH` when the defaults are not acceptable

## Profiles

| Profile    | Purpose                                                        |
| ---------- | -------------------------------------------------------------- |
| `dev`      | Local backend development stack                                |
| `prod`     | Self-contained production stack with internal backing services |
| `external` | Rust services attached to externally managed infrastructure    |
| `tools`    | Adminer and Redis Commander                                    |
| `backup`   | Daily backup of both bundled PostgreSQL databases              |
| `storage`  | RustFS S3-compatible object storage                            |
| `casdoor`  | Casdoor identity provider integration                          |

## Service Inventory

| Service               | Default Port   | Role                                        |
| --------------------- | -------------- | ------------------------------------------- |
| `agentforge-server`   | `4003`         | Rust API and realtime gateway               |
| `agentforge-frontend` | internal       | Built SPA artifact server in `prod`         |
| `orchestrator`        | `4010`         | Rust orchestrator and workflow API          |
| `temporal`            | `7233`, `8233` | Workflow engine and UI                      |
| `db`                  | `5432`         | Application PostgreSQL                      |
| `orchestrator-db`     | internal       | Orchestrator PostgreSQL                     |
| `redis`               | `6379`         | Cache and coordination                      |
| `nats`                | `4222`, `8222` | Event transport                             |
| `caddy`               | `80`, `443`    | Reverse proxy and automatic HTTPS in `prod` |

## Which Ports Are Reachable From Other Machines

With the default configuration, only the Caddy reverse proxy (`80` and `443`
in the `prod` profile) listens on every address of the host, IPv4 and IPv6.
Every other published port listens on `127.0.0.1`, so only programs on the
host itself can reach it. Reach the product from elsewhere through the reverse
proxy. Reach an internal tool, such as the Temporal UI, through an SSH tunnel:

```bash
ssh -L 8233:127.0.0.1:8233 <user>@<server>
```

Then open `http://localhost:8233` on your own machine.

| Port (default)                          | Service                     | Host address setting   | Default     |
| --------------------------------------- | --------------------------- | ---------------------- | ----------- |
| `80`, `443` (`HTTP_PORT`, `HTTPS_PORT`) | Caddy reverse proxy         | none, all addresses    | all         |
| `4003` (`AGENTFORGE_PORT`)              | Rust API                    | `BIND_ADDRESS`         | `127.0.0.1` |
| `4010` (`ORCHESTRATOR_PORT`)            | Rust orchestrator           | `BIND_ADDRESS`         | `127.0.0.1` |
| `5432` (`DB_EXPOSED_PORT`)              | Bundled PostgreSQL          | `BIND_ADDRESS`         | `127.0.0.1` |
| `6379` (`REDIS_EXPOSED_PORT`)           | Bundled Redis               | `BIND_ADDRESS`         | `127.0.0.1` |
| `4222` (`NATS_PORT`)                    | NATS client port            | `NATS_BIND_ADDRESS`    | `127.0.0.1` |
| `8222` (`NATS_MONITOR_PORT`)            | NATS monitoring, no login   | `BIND_ADDRESS`         | `127.0.0.1` |
| `7233` (`TEMPORAL_PORT`)                | Temporal, no login          | `BIND_ADDRESS`         | `127.0.0.1` |
| `8233` (`TEMPORAL_UI_PORT`)             | Temporal UI, no login       | `BIND_ADDRESS`         | `127.0.0.1` |
| `8080` (`ADMINER_PORT`)                 | Adminer (`tools`)           | `BIND_ADDRESS`         | `127.0.0.1` |
| `8081` (`REDIS_COMMANDER_PORT`)         | Redis Commander (`tools`)   | `BIND_ADDRESS`         | `127.0.0.1` |
| `5000` (`REGISTRY_PORT`)                | Image registry (`storage`)  | `BIND_ADDRESS`         | `127.0.0.1` |
| `9000`, `9001` (`RUSTFS_*_PORT`)        | RustFS (`storage`)          | `RUSTFS_BIND_ADDRESS`  | `127.0.0.1` |
| `8000` (`CASDOOR_PORT`)                 | Casdoor sign-in (`casdoor`) | `CASDOOR_BIND_ADDRESS` | `127.0.0.1` |
| `5433` (`CASDOOR_DB_PORT`)              | Casdoor PostgreSQL          | fixed                  | `127.0.0.1` |

`BIND_ADDRESS=0.0.0.0` opens every port in its rows at once, including ports
without a login. Avoid it on a host with a public address.

### Host CLI agents on other machines

Agent containers on this host do not use the published NATS port. By default
they connect to `nats:4222` on the Docker network. Host CLI agents on other machines connect
to the address in `NATS_AGENT_URL`, so that machine must reach the NATS client
port:

1. In `docker/.env`, set `NATS_BIND_ADDRESS` to the address of the host
   interface those machines reach, or `0.0.0.0` for all IPv4 addresses. Write
   an IPv6 address in brackets, for example `[2001:db8::10]`.
2. In the host firewall, allow port `4222` only from those machines.
3. Set `NATS_AGENT_URL` to the address they use. Also set
   `NATS_CONTAINER_URL=nats://nats:4222`, so agent containers keep using the
   Docker network instead of the public address.
4. Start the stack the way you normally do, for example `make prod-pull`.

Container Agents try `NATS_CONTAINER_URL` first, then `NATS_AGENT_URL`, then
`NATS_URL`. Empty and whitespace-only values fall through to the next setting.

The bundled NATS server (`docker/nats.conf`) has no TLS, so this traffic is not
encrypted. Host CLI enrollment rejects a `NATS_AGENT_URL` that does not start
with `tls://` unless `ALLOW_PLAINTEXT_HOST_NATS=true`. For anything but an
isolated lab, enable TLS in the NATS server configuration (a `tls` block in
`docker/nats.conf`) and use the `tls://` address, or carry the traffic through
a VPN or SSH tunnel. See [Host CLI Agent Enrollment](../runbooks/host-cli-agent-enrollment.md).

Success looks like this: on the host, `ss -ltn | grep 4222` shows the address
you set, and the agent shows as online in the Agents view.

## Development Deployment

```bash
make dev
```

This starts the backend platform for local development. Run the frontend separately:

```bash
npm run dev
```

Common companion commands:

```bash
make dev-d
make dev-tools
make dev-down
make dev-logs
```

## Self-Contained Production

For a public domain, point DNS at this host and pass the domain through
`DOMAIN`. Use the prebuilt-image path for a first VPS because it avoids a local
Rust/frontend build:

```bash
make quickstart-selfhost-pull DOMAIN=forge.example.com
```

For a private localhost trial, omit `DOMAIN`:

```bash
make quickstart-selfhost-pull
```

Caddy obtains and renews public HTTPS certificates automatically when DNS points
to the host and ports `80` and `443` are reachable. Local/private trials use
Caddy's internal local CA and may show a browser warning unless that CA is
trusted on the client machine.

If the host already uses `80` or `443`, pass alternate public ports. The
bootstrap writes the matching `APP_URL` and `CORS_ORIGIN`:

```bash
make quickstart-selfhost-pull DOMAIN=localhost HTTP_PORT=18080 HTTPS_PORT=18443
```

Open `https://localhost:18443` for that trial.

The first production account also needs the one-time setup token generated in
`docker/.env`. On the deployment host, read it without writing it to a URL or
browser storage:

```bash
sed -n 's/^BOOTSTRAP_ADMIN_TOKEN=//p' docker/.env
```

Enter that value in **Deployment setup token** when creating the first account.
After a platform administrator exists, new accounts leave this field blank.

This starts the Rust API, frontend artifact service, Caddy, PostgreSQL, Redis,
NATS, Temporal, and the orchestrator, then checks the final Caddy HTTPS URL plus
API readiness through the public ingress.

Before treating a build as beginner-ready, run the self-host audit. The default
audit is non-destructive: it verifies the beginner Make targets, fresh env
bootstrap, generated production secrets, Compose config, Caddy config, and that
the self-host bootstrap does not depend on the local Node/npm development path:

```bash
make beginner-audit
```

For release or VPS validation, include the optional checks that pull the public
images, start an isolated localhost production stack, probe the live ingress,
and exercise a real Provider + Prompt agent:

```bash
make beginner-audit DOMAIN=forge.example.com BEGINNER_AUDIT_FLAGS="--pull-images --local-smoke --live"

BEGINNER_ORIGIN_IP=203.0.113.10 \
make beginner-audit DOMAIN=forge.example.com BEGINNER_AUDIT_FLAGS="--live"

BASE_URL=https://forge.example.com \
E2E_EMAIL=dev@example.com \
E2E_PASSWORD=... \
BEGINNER_PROVIDER=openrouter \
BEGINNER_MODEL=openai/gpt-4o-mini \
BEGINNER_API_KEY=... \
make beginner-audit DOMAIN=forge.example.com BEGINNER_AUDIT_FLAGS="--provider"

BASE_URL=https://forge.example.com \
E2E_EMAIL=dev@example.com \
E2E_PASSWORD=... \
BEGINNER_USE_EXISTING_PROVIDER=1 \
make beginner-audit DOMAIN=forge.example.com BEGINNER_AUDIT_FLAGS="--provider"
```

`BEGINNER_ORIGIN_IP` is optional. Use it when DNS points through a CDN but you
also need to prove the source VPS answers on `:80` and `:443` with the
production domain as Host/SNI.
`BEGINNER_USE_EXISTING_PROVIDER=1` is useful after a user has already added and
successfully tested a provider in Settings; it reuses that stored provider to
verify the real Provider + Prompt path without re-entering the API key.
For local keyless inference, run Ollama separately, set `OLLAMA_BASE_URL` to a
URL reachable from the `agentforge-server` container, add the `ollama` provider
in Settings without an API key, then test it there before running the existing
provider audit.

Use `make quickstart-selfhost` instead when you intentionally want to build the
server and frontend images from source on the host.

To run the same flow step-by-step:

```bash
make bootstrap-selfhost DOMAIN=forge.example.com
make selfhost-check DOMAIN=forge.example.com
make prod-pull
make selfhost-health DOMAIN=forge.example.com
```

Optional variants:

```bash
make prod-backup
make prod-storage
make prod-casdoor
make prod-down
make prod-logs
make selfhost-health
```

This mode is intended for environments where PostgreSQL, Redis, Temporal, and
the HTTPS reverse proxy are managed inside the Compose stack.

For local attachment storage, Compose mounts the `agentforge-uploads` named
volume at `${STORAGE_LOCAL_PATH:-/var/lib/agentforge/uploads}` inside the Rust
API container. Keep that mount in place when hardening the service with a
read-only root filesystem.

For managed RustFS attachments, set `STORAGE_PROVIDER=s3` and configure
`S3_ENDPOINT=http://rustfs:9000`, `S3_ACCESS_KEY`, `S3_SECRET_KEY`,
`S3_BUCKET=agentforge`, `S3_REGION=us-east-1`, and `S3_USE_SSL=false`, then
start the storage profile:

```bash
make prod-storage
```

The RustFS S3 API listens on container port 9000; its console uses container
port 9001 and its readiness endpoint is `/health/ready`. Host ports are
controlled by `RUSTFS_API_PORT` and `RUSTFS_CONSOLE_PORT` and bind to
`127.0.0.1` by default. Keep the API on the Compose network.
Existing `STORAGE_PROVIDER=minio` and `MINIO_*` configurations remain supported
as aliases, with `S3_*` values taking precedence. New configurations should
use only `S3_*`. RustFS requires explicit `S3_ACCESS_KEY` and `S3_SECRET_KEY`;
the RustFS service does not inherit legacy `MINIO_*` credentials. See the
[RustFS migration guide](rustfs-migration.md) before moving existing objects;
the MinIO and RustFS data volumes are independent.

## External-Service Production

```bash
make prod-ext
```

Use this mode when PostgreSQL, Redis, or supporting network boundaries are managed outside the stack. In this profile, Compose still starts the Rust API, Rust orchestrator, Temporal, and NATS, but the application database, orchestrator database, and Redis can remain externally managed.

Before startup, ensure:

- `DATABASE_URL` points at the intended Wisdoverse Forge application database. This can be an existing legacy database; the current Rust migrations are written to run idempotently in place.
- `ORCHESTRATOR_DATABASE_URL` points at the intended orchestrator database.
- `REDIS_URL` points at the intended external Redis instance.
- `EXTERNAL_NETWORK` is a Docker network shared with any external containers or gateways the stack must reach.
- `STORAGE_PROVIDER=local` has a writable named volume at `STORAGE_LOCAL_PATH`, or `STORAGE_PROVIDER=s3` has valid S3 credentials. Existing `minio` provider configuration remains a compatibility alias.

Companion commands:

```bash
make prod-ext-down
make prod-ext-logs
```

### Fast incremental redeploys (one service at a time)

`make prod-ext` rebuilds and recreates the entire external-profile stack. Once
the stack is up, a change to just the API server or just the orchestrator does
not need a whole-stack rebuild — use the per-service targets:

```bash
make deploy-server        # rebuild + restart only the API server
make deploy-orchestrator  # rebuild + restart only the orchestrator
```

Each rebuilds and recreates a single service against the already-running
PostgreSQL, Redis, and NATS, which are left untouched. The Rust images use
`cargo-chef` with BuildKit cache mounts, so an unchanged-dependency build only
recompiles application code. The frontend is independent of these targets — it
ships as a separate `vite build` to its web root with no backend rebuild.

## Frontend Deployment

For `make prod`, Compose builds and runs the `agentforge-frontend` artifact
service automatically.

For the `external` profile or a custom web tier, build the frontend artifact
with:

```bash
npm run build
```

Publish `dist/` through your web tier. The repository also includes deployment helpers such as `docker/deploy-frontend.sh` for environments that copy static assets into a reverse-proxy web root.

## Health Verification

After deployment, verify:

```bash
curl http://localhost:4003/api/health
curl http://localhost:4010/health
```

The API has two health URLs:

| URL           | Name      | Answers                         | Fails when                                                                                                          |
| ------------- | --------- | ------------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| `/health`     | Liveness  | Is the process running?         | Only when the process is down or hung                                                                               |
| `/api/health` | Readiness | Can the API serve requests now? | PostgreSQL is unreachable, NATS is configured but disconnected, or Redis is down with `REQUIRE_EXTERNAL_STATE=true` |

Success looks like this: `/api/health` returns HTTP 200 with
`"status":"ready"`. HTTP 503 with `"status":"degraded"` means a required
dependency is down; the `checks` field names it.

Compose marks `agentforge-server` healthy only when readiness passes, so
`depends_on: service_healthy` and `docker compose up --wait` wait for a usable
API. Readiness checks all dependencies at the same time and gives each one at
most 2 seconds, so it answers within the Compose probe timeout even when a
dependency hangs. A dependency that does not answer in time counts as down. If
that dependency is optional, such as Docker, the API reports it in `checks` but
stays ready. It becomes `unhealthy` after three failed probes in a row, so a short NATS
or Redis restart does not change it. The image's own `HEALTHCHECK` uses
liveness because an image cannot assume its dependencies. On platforms with
separate probes, such as Kubernetes, use `/health` for liveness and
`/api/health` for readiness.

If Compose reports healthy but Agents cannot run work, run `make selfhost-health`
from the repository root on the deployment host. Success includes Docker access,
the orchestrator workflow runtime, NATS, and Temporal. A failed line names the
component to inspect first.

In environments that run Temporal, also confirm `http://localhost:8233` is reachable from the host itself (it listens on `BIND_ADDRESS`).

For the external profile, also verify internal workflow and event wiring:

```bash
docker exec agentforge-temporal temporal operator cluster health --address temporal-internal:7233
docker exec agentforge-nats wget -qO- http://127.0.0.1:8222/connz?subs=1
```

`temporal-internal` should report `SERVING`, and `connz` should show at least one Rust client when the API has connected to NATS.

## Migrations

Use the Rust server migration entry point when needed:

```bash
npm run migrate
```

In containerized deployments, `make migrate` runs the migration command inside the Rust server container.

Upgrade note: on a database first created by the legacy backend, the old `team_invites` table is moved to the `legacy_pre_089` schema before migration 089 creates the current one. Its rows are kept there; the server logs one `moved legacy table out of public before its migration` line when this happens. Startup is refused, with nothing changed, only when a legacy-shaped `public.team_invites` is still waiting to be moved and `legacy_pre_089.team_invites` already exists. In that case, check whether `legacy_pre_089.team_invites` still holds data you need, back it up, rename or drop it, and start again.

The archived invitations are kept for inspection only. They are not imported into the current invitation system, so anyone who still needs access must be invited again through the current invite flow. Once you no longer need the archive, remove it with:

```sql
DROP TABLE legacy_pre_089.team_invites;
DROP SCHEMA legacy_pre_089;
```

`DROP TABLE` without `CASCADE` stops with an error if another table still has a foreign key to the archive, so nothing else is removed by accident.

## When to Update This Document

Update this guide whenever you change:

- Compose profiles or service inventory,
- default ports or published endpoints,
- runtime ownership between services,
- frontend deployment expectations,
- required environment variables for deployment.
