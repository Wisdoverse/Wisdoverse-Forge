# Docker Assets for Wisdoverse Forge

This directory contains the Docker and Compose assets for the current Rust-first runtime. The default Compose path deploys the Rust API, Rust orchestrator, Temporal, and supporting infrastructure. Legacy helper services are not part of the default path.

For the operator guide, see [docs/guides/deployment.md](../docs/guides/deployment.md).

## Quick Start

```bash
npm install
make quickstart-local
npm run dev
```

For local UI development, keep `npm run dev` running separately from the backend stack.

For the self-contained production profile:

```bash
make quickstart-selfhost-pull DOMAIN=forge.example.com
```

Use the default `DOMAIN=localhost` for a private trial. Public domains receive
automatic HTTPS through the Caddy service in the `prod` profile.

When the host already has a web server on `80` or `443`, use alternate public
ports:

```bash
make quickstart-selfhost-pull DOMAIN=localhost HTTP_PORT=18080 HTTPS_PORT=18443
```

Use `make quickstart-selfhost` when you intentionally want to build the server
and frontend images from source on the host.

Run `make beginner-audit BEGINNER_AUDIT_FLAGS="--pull-images --local-smoke"`
to verify the prebuilt-image path with an isolated localhost production stack.
For CDN-backed domains, add `BEGINNER_ORIGIN_IP=<vps-ip>` to the `--live`
audit so the source host is checked directly on `:80` and `:443`.
After a provider is already configured and tested in Settings, add
`BEGINNER_USE_EXISTING_PROVIDER=1` to the `--provider` audit to reuse it without
re-entering the API key.
For local keyless inference, run Ollama on the host or another reachable
machine, set `OLLAMA_BASE_URL` in `docker/.env`, then add the `ollama` provider
without an API key.

## Agent Images

Container CLI sessions use local image tags such as `agentforge-agent:codex`.
For public releases, pre-built images are published to GitHub Container
Registry under `ghcr.io/wisdoverse/wisdoverse-forge`.

```bash
make update-agents
```

That command pulls `agent-base` using `GHCR_IMAGE_TAG` (`main` by default) and
the redistributable public CLI images (`agent-opencode`, `agent-codex`, and
`agent-gemini`), then tags them locally for the Rust API. Public releases
intentionally do not publish `agent-claude`
because Claude Code is governed by Anthropic terms rather than a standard
open-source redistribution license. To use Claude after accepting the vendor
terms, or to test local runtime or sidecar changes, build the image locally:

```bash
make build-agent-all
# or only Claude:
make build-agent CLI_TOOL=claude
```

Private deployments may publish a Claude image to an internal registry only when
their third-party terms permit redistribution:

```bash
make update-agents AGENT_REGISTRY=registry.example.com/wisdoverse/forge AGENT_TOOLS="claude opencode codex gemini"
```

See [Third-Party CLI Image Policy](../docs/security/third-party-cli-images.md)
for the public redistribution boundary.

### Verify managed CLI files and startup defaults

With Bash and the repository's Node.js dependencies installed, run this check
from the repository root:

```sh
npm run test:unit -- tests/unit/shared/container-cli-harness.test.ts
```

Expect four passing cases. Codex and Claude each get the bundled guide, commands
and skills in fresh and reused home directories. Existing user commands are
preserved, and a project skill takes priority over a global one with the same name.

With the repository Rust toolchain installed, run these checks from `rust/`:

```sh
cargo test --locked -p agentforge-core --lib prop_parsing_bounds_selfhost_empty_optional_settings
cargo test --locked -p agentforge-api --lib prop_contract_drift_container_runtime_selects_dedicated_broker
```

Each command should pass one test. Blank optional SMTP settings stay unset,
and the Container CLI broker address takes priority when configured. The tests
use fixture values and temporary files.

## Key Files

| File                   | Purpose                             |
| ---------------------- | ----------------------------------- |
| `compose.yml`          | Base service definitions            |
| `compose.dev.yml`      | Development overlay                 |
| `compose.prod.yml`     | Self-contained production overlay   |
| `compose.external.yml` | External-service production overlay |
| `.env.example`         | Docker configuration template       |
| `Dockerfile.agent`     | Agent image build                   |
| `deploy-frontend.sh`   | Static frontend deployment helper   |
| `alertmanager/`        | Secretless Alertmanager examples    |

## Default Services

| Service                 | Role                                   |
| ----------------------- | -------------------------------------- |
| `agentforge-server`     | Rust API and realtime gateway          |
| `agentforge-frontend`   | Built SPA artifact server in `prod`    |
| `orchestrator`          | Rust orchestrator and workflow runtime |
| `temporal`              | Workflow engine                        |
| `db`, `orchestrator-db` | Persistence layers                     |
| `redis`, `nats`         | Coordination and event transport       |
| `caddy`                 | Reverse proxy and automatic HTTPS      |

## Check development image selection

From `rust/` with the Rust build prerequisites installed, run the focused test.

```sh
cargo test --locked -p agentforge-api --lib domain::dev_environment::tests::prop_parsing_bounds_dev_image_registry_selection -- --exact
```

Expect one passing test. It checks all four subsets of two example namespaces
in [`DEV_ENV_ALLOWED_IMAGE_REGISTRIES`](../docs/guides/configuration.md) and
seven built-in image forms. Reordering, repeating or adding a trailing slash
to those prefixes leaves the selections unchanged. The test uses in-memory
settings and pulls no images.

## Check MCP container creation defaults

From `rust/`, use the repository Rust toolchain to run the focused test.
It sends the create and inspect requests to a loopback HTTP fixture.

```sh
cargo test --locked -p agentforge-api --lib prop_tenant_authz_mcp_create_projects_hardened_defaults
```

Expect one passing test covering both workspace mount modes. A failure shows
which create request or inspect response differed. The test checks the request
payload, including CPU, memory, process limits and the configured network.

## Notes

- `make dev` starts the backend platform, not the Vite frontend.
- `make prod` serves the built frontend through the `agentforge-frontend`
  artifact service and Caddy. The `external` profile deploys frontend assets
  separately through the configured web tier.
- The agent base image installs a Rust-built `docker-buildx` proxy from `rust/bins/buildx-plugin/` to intercept `docker buildx build` inside agent containers.
- The Alertmanager examples are wiring templates only. Keep webhook URLs, tokens,
  and contact-point secrets in the deployment secret store, then generate a
  sanitized route contract with `scripts/release/orchestration_alert_route_contract.mjs`.
- If you change the default runtime path, update this file and `docs/guides/deployment.md` together.
