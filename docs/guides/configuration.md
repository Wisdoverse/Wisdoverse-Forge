# Configuration Guide

This guide documents the primary configuration surfaces for the Rust-first runtime. It focuses on variables that operators and contributors change regularly. The code remains the final source of truth for defaults and validation.

## Source of Truth

- `rust/crates/core/src/config.rs` for Rust API configuration
- `rust/crates/orchestrator/src/config.rs` for Rust orchestrator configuration
- `rust/crates/api/src/mcp.rs` for internal MCP and container runtime settings
- `docker/compose.yml` and overlays for deployment wiring

## Configuration Layers

| Layer                              | Surface                                                        | Purpose                                                    |
| ---------------------------------- | -------------------------------------------------------------- | ---------------------------------------------------------- |
| Docker and Compose                 | `docker/.env`, `docker/compose*.yml`                           | Ports, passwords, profile wiring, external networks        |
| Rust API                           | standard env vars such as `PORT`, `DATABASE_URL`, `JWT_SECRET` | User-facing API and realtime service                       |
| Rust orchestrator                  | `ORCHESTRATOR_*` vars                                          | Tasks, reviews, workflows, knowledge, Temporal integration |
| Internal MCP and container runtime | `MCP_*`, `CONTAINER_*`, `AGENTFORGE_WORKSPACE_ROOT`            | Agent session execution and workflow activities            |

## Minimum Local Development Values

For the recommended Compose path, run `make bootstrap-local` to create and fill
these values in `docker/.env`:

- `POSTGRES_PASSWORD`
- `REDIS_PASSWORD`
- `JWT_SECRET`
- `MCP_TOKEN`
- `API_KEY_SALT`
- `LLM_ENCRYPTION_KEY`
- `NATS_BACKEND_PASSWORD`
- `NATS_AUTH_SERVICE_PASSWORD`
- `NATS_SYS_PASSWORD`
- `NATS_CALLOUT_ISSUER_SEED`
- `NATS_CALLOUT_ACCOUNT_SIGNING_KEY_SEED`
- `NATS_CALLOUT_XKEY_SEED`
- `NATS_CALLOUT_ISSUER_PUBLIC`
- `NATS_CALLOUT_XKEY_PUBLIC`

Common optional values for local clarity:

- `AGENTFORGE_PORT`
- `BIND_ADDRESS`
- `ORCHESTRATOR_PORT`

For a fresh production database, enter `BOOTSTRAP_ADMIN_TOKEN` in the browser's
Deployment setup token field when creating the first administrator. The
development Compose override explicitly skips this token for disposable local
databases; direct/custom server starts fail closed unless they opt in.

## Rust API Variables

| Variable                            | Default       | Required               | Purpose                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| ----------------------------------- | ------------- | ---------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `PORT`                              | `4003`        | No                     | Rust API listen port                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `HOST`                              | `0.0.0.0`     | No                     | Rust API bind host                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `DATABASE_URL`                      | none          | Yes                    | PostgreSQL connection string                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `REDIS_URL`                         | none          | No                     | Redis connection string. Redis is optional: while it is unavailable the API keeps running and Redis-backed features degrade. The API reconnects by itself, also when Redis was unreachable at startup. See [Redis availability](#redis-availability)                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `REQUIRE_EXTERNAL_STATE`            | `false`       | No                     | For multiple API replicas, set `true`. Startup requires configured Redis and successful `SET`/`GETDEL` operations. Readiness returns 503 if these operations fail. Compose forwards this setting. With `REDIS_URL`, Container CLI OAuth state uses Redis even when this flag is `false`. Without `REDIS_URL`, single-replica deployments use process memory. See [Redis recovery](../runbooks/redis-recovery.md). |
| `PRESENCE_REDIS_ENABLED`            | `false`       | No                     | ADR 0008 Phase 2: serve agent liveness from a Redis TTL key instead of a per-heartbeat PostgreSQL write. Requires `REDIS_URL`; degrades to PostgreSQL if Redis is down. Keep off until the per-beat write is a measured bottleneck                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `PARTICIPANT_STALE_AFTER_SECS`      | `90`          | No                     | Seconds with no agent heartbeat before the agent is marked offline (also the Redis presence key TTL when Phase 2 is on). Keep ~3x the sidecar heartbeat interval                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `PARTICIPANT_SWEEP_INTERVAL_SECS`   | `30`          | No                     | How often the participant offline sweep runs                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `NATS_URL`                          | none          | No                     | NATS connection string                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `JWT_SECRET`                        | none          | Yes                    | JWT signing secret; must be at least 32 characters                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `BOOTSTRAP_ADMIN_TOKEN`             | none          | Fresh production       | One-time secret for creating the first platform administrator. Generate at least 32 random characters; later registrations do not require it.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `ALLOW_UNPROTECTED_ADMIN_BOOTSTRAP` | `false`       | No                     | Local development/test only. Set by the development Compose override; ignored in other runtime modes.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `JWT_EXPIRY_SECONDS`                | `900`         | No                     | Access token lifetime in seconds                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `ENVIRONMENT`                       | `development` | No                     | Runtime mode                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `LOG_LEVEL`                         | `info`        | No                     | Tracing filter                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `CORS_ORIGIN`                       | none          | Required in production | Allowed browser origin for production CORS                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |

Access and refresh JWTs must have different purpose claims. The server rejects
JWTs without a purpose claim. After the update, sign in again.

An issued HTTP access token can stay valid until its configured
`JWT_EXPIRY_SECONDS` lifetime ends. Account or session changes do not invalidate
that token at once.

Set `CORS_ORIGIN` to one browser origin, such as `https://staging.example.com`.
Do not use `*` or a comma-separated list. The scheme, hostname, and port in
`CORS_ORIGIN` must match the browser origin. For example, `localhost` and
`127.0.0.1` are different origins. Compose uses `APP_URL` as a fallback when
`CORS_ORIGIN` is blank.

WebSocket requests with an `Origin` must match
`CORS_ORIGIN`. Production WebSocket requests must include an `Origin` header. Development HTTP
CORS accepts any origin. Development CORS does not change the WebSocket origin check.

The bundled local Nginx access logs replace invite redemption paths, including
trailing slashes and suffixes, with `/api/v1/invites/{token}/redeem`. Other
request paths remain unchanged. This masking applies only to those Nginx access
logs.

### Redis availability

Redis is optional. When `REDIS_URL` is set and Redis stops answering, the API
keeps serving requests:

- Requests that need Redis take their usual degraded path at once. Container
  CLI and SSO sign-in fail with an error instead of storing state elsewhere,
  the context cache uses process memory, and Redis presence falls back to
  PostgreSQL. No request waits for a reconnection.
- `/api/health` reports `"redis": false`. With `REQUIRE_EXTERNAL_STATE=true`
  readiness returns 503 until Redis accepts writes again.
- The API reconnects by itself, also when Redis was unreachable at startup. It
  uses Redis again at most 8 seconds after Redis is reachable. You do not need
  to restart the API. This also holds when the old connection went silent
  without closing (a firewall dropping packets, a host gone without notice) and
  after a disabled Redis user is enabled again: every retry uses a new
  connection and a new login.

What you see in the API log, once per change:

- `Redis connection lost` (warning) when Redis stops answering.
- `Redis connection restored` (info) with `down_for_ms`, the outage length.

The counter `agentforge_redis_state_changes_total{state="lost"|"restored"}`
counts the same changes.

Numbers behind the 8-second bound: each connection attempt times out after
1 second and each reply after 0.5 seconds, so one check takes at most
1.5 seconds. A request-path command gets at most 1 second in total. While
Redis is usable, the API sends `PING` every 5 seconds. While Redis is down, it
tries a new connection with a delay that starts at 0.25 seconds and doubles up
to 5 seconds, with random jitter. The bound is two checks of 1.5 seconds plus
one 5-second wait.

A command that timed out may still have run on Redis. The API never resends it,
so a sign-in that failed during an outage must be started again.

If Redis stays down, check Redis itself: `docker compose logs redis` for the
bundled service, or your provider's status for an external one.

## Enterprise Sign-In (OpenID Connect)

Optional single sign-on through any generic OIDC provider — Casdoor, Keycloak,
Authentik, Entra ID, and similar. When disabled (the default) the login page
shows only email/password. When enabled, a "Single sign-on" button appears;
a first-time sign-in with a provider email creates the account and its own
team space automatically (SSO accounts have no password — they sign in
through the provider only).

| Variable                       | Default                | Required     | Purpose                                                                                                     |
| ------------------------------ | ---------------------- | ------------ | ----------------------------------------------------------------------------------------------------------- |
| `AUTH_SSO__ENABLED`            | `false`                | No           | Master switch for the SSO button and flow                                                                   |
| `AUTH_SSO__OIDC_DISCOVERY_URL` | none                   | When enabled | Discovery document, e.g. `https://casdoor.example.com/.well-known/openid-configuration`                     |
| `AUTH_SSO__OIDC_CLIENT_ID`     | none                   | When enabled | OIDC client id for this instance                                                                            |
| `AUTH_SSO__OIDC_CLIENT_SECRET` | none                   | When enabled | OIDC client secret                                                                                          |
| `AUTH_SSO__OIDC_SCOPES`        | `openid profile email` | No           | Space-separated OIDC scopes                                                                                 |
| `AUTH_SSO__DISPLAY_NAME`       | `Single sign-on`       | No           | Login-page button label                                                                                     |
| `AUTH_SSO__SPA_BASE_URL`       | none                   | When enabled | Public base URL of the app (login page)                                                                     |
| `AUTH_SSO__ROLE_CLAIM`         | none (mapping off)     | Paired       | Userinfo claim holding the user's groups (e.g. `groups`)                                                    |
| `AUTH_SSO__ADMIN_GROUPS`       | none (mapping off)     | Paired       | Comma-separated groups that grant the org `admin` role                                                      |
| `AUTH_SSO__ORG_GROUP_MAP`      | none (off)             | With claim   | `orgSlug=group;…` — a matching group adds the user to that org (`member`, or `admin` with an admin group)   |
| `AUTH_SSO__TEAM_GROUP_MAP`     | none (off)             | With claim   | `teamName=group;…` — a matching group adds the user to that team (`member`, or `admin` with an admin group) |
| `AUTH_SSO__DEPROVISION`        | `false`                | No           | Deny sign-in when no mapped org group applies; remove other stale mapped memberships when safe              |

Flow: the login button redirects to the provider; the provider redirects back
to `/api/v1/auth/sso/oidc/callback`; the backend validates the state (cookie

- single-use store), exchanges the code, reads the email, and returns the
  browser to `SPA_BASE_URL/login?auth_code=…`. The opaque one-time `auth_code`
  expires after 120 seconds and is redeemed at `/api/v1/auth/sso/exchange`. Register
  the provider's redirect URI as
  `https://your-host/api/v1/auth/sso/oidc/callback`. SSO state lives in Redis
  when `REDIS_URL` is set, otherwise in the API process (single-replica).

Password accounts continue to use password sign-in. SSO and SCIM do not link
password accounts by email. They do not add mapped memberships to those accounts. If SSO reports
`SSO_ACCOUNT_LINK_REQUIRED`, sign in with your existing password. Ask your organization administrator for an SSO migration. Before the migration,
the administrator must make sure that you own the account.

Role mapping (optional): set `AUTH_SSO__ROLE_CLAIM` (a userinfo claim with the
user's group list, e.g. `groups`) plus `AUTH_SSO__ADMIN_GROUPS` (comma-separated
group names). On each sign-in, a member whose groups include an admin group is
assigned the org `admin` role in their default team space; other mapped members
are assigned `member`. Owners are never changed.

Org provisioning (optional): `AUTH_SSO__ORG_GROUP_MAP` (`orgSlug=group;…`) adds a
user to the mapped org whenever their provider groups contain the mapped group
(`member`, or `admin` when also in an admin group). `AUTH_SSO__DEPROVISION=true`
denies sign-in when none of the mapped groups apply. If at least one applies,
other stale mapped memberships are removed when safe. Owners and the user's
last org membership remain stored, but that retention does not grant sign-in.

Deprovisioning webhook (optional): set `AUTH_SSO__DEPROVISION_TOKEN` (a
shared secret) to enable `POST /api/v1/auth/deprovision`. Provider or IdP
automation sends `email` in the body and `x-forge-deprovision-token` in the
header. The server compares this header in constant time. Each call records a
session invalidation cutoff and removes every non-owner membership. The server
uses that cutoff for refresh and context-switch requests.

An HTTP access token can stay valid until its configured lifetime expires.
JWT validation uses 60 seconds of clock tolerance. The issuer lifetime
defaults to 15 minutes. The service keeps owner memberships.

Authentication for `POST /api/v1/auth/sso/provision` uses the same token
(SCIM-style provisioning). The body
`{email, displayName?, orgSlugs?: [...], roles?: [...]}` creates a missing
account and adds member (or admin) memberships for the requested org slugs.
The service ignores unknown slugs. If the token is not set, both endpoints
return 404.

SCIM 2.0 Users (same token, `x-forge-deprovision-token` header):

| Method   | Path                               | Behavior                                                                                                                                                                                         |
| -------- | ---------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `GET`    | `/api/v1/auth/sso/scim/Users`      | Paged list — `startIndex` (1-based, min 1) and `count` (clamped 1..=100, default 50); SCIM ListResponse with `totalResults`; oldest-first order; deactivated accounts excluded                   |
| `GET`    | `/api/v1/auth/sso/scim/Users/{id}` | Single User resource (404 SCIM error body when unknown/deactivated)                                                                                                                              |
| `POST`   | `/api/v1/auth/sso/scim/Users`      | Ensure account: body `{userName, displayName?, groups?: [{value: orgSlug}], active?}`; creates when missing, adds non-owner memberships for each group slug (unknown slugs skipped); returns 201 |
| `DELETE` | `/api/v1/auth/sso/scim/Users/{id}` | 204; strips non-owner memberships and deactivates the account (subsequent GET/list 404). Re-provisioning the same `userName` later creates a fresh account                                       |

`POST` rejects `active: false`; use `DELETE` to deactivate an account. SCIM errors use
the SCIM 2.0 Error schema (`urn:ietf:params:scim:api:messages:2.0:Error`).

Team provisioning (optional): `AUTH_SSO__TEAM_GROUP_MAP` (`teamName=group;…`) adds
the user to the mapped team (matched by name inside the org that `org_group_map`
or the default team space selects) whenever their groups contain the mapped
group — `member`, or `admin` when also in an admin group. With
`AUTH_SSO__DEPROVISION=true`, a sign-in without the group removes that team
membership. Unknown team names are skipped, so a rename never blocks sign-in.

`NODE_ENV` may still appear in Compose or frontend tooling, but the Rust API configuration source of truth is `ENVIRONMENT`.

### Casdoor profile

Prerequisites: Node.js 24 and Docker Compose.

For a new local setup, follow these steps:

1. Run `make bootstrap-local`.
2. Run `make dev-casdoor` or `make prod-casdoor`.

These targets generate missing secrets in `docker/.env` and private config
files before Compose starts.

Docker Compose resolves exported secret variables before values in `docker/.env`.
Setup rejects blank exported values and conflicting nonblank values. A valid
exported value fills a blank entry in `docker/.env`. `CASDOOR_CONFIG_DIR` uses
Compose's `${VAR:-default}` behavior. A blank exported value selects the default
path.

Setup keeps the private configuration, with operator changes to redirect URIs
and domains. Setup makes sure that stored secrets still match the effective values.

Before you reuse a Casdoor database volume, put its matching secrets in `docker/.env`.
Administrator access to PostgreSQL and Casdoor is necessary for credential changes.
If those secrets are missing or use old defaults, follow these steps before startup:

1. Change the password for the PostgreSQL `casdoor` role.
2. Change the client credentials in Casdoor.
3. Set the private configuration files to those values.

Setup does not change the database. Setup does not overwrite mismatched private
configuration files.

The target starts Casdoor. A new installation includes the configured clients.
Application SSO configuration and a real sign-in are still necessary.
Set `AUTH_SSO__*` to match the client. Do a real sign-in.

## Local Agent Join Variables

These control the one-command Host CLI join flow
(see [Host CLI Agent Enrollment](../runbooks/host-cli-agent-enrollment.md)).

| Variable                    | Default                           | Required | Purpose                                                                                                                                                                            |
| --------------------------- | --------------------------------- | -------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `APP_URL`                   | none                              | No       | Public URL of this deployment; required for the join commands to be generated                                                                                                      |
| `NATS_AGENT_URL`            | none                              | No       | NATS address reachable from operator machines; must be `tls://` unless plaintext is explicitly allowed                                                                             |
| `NATS_CONTAINER_URL`        | falls back to `NATS_AGENT_URL`    | No       | NATS address reachable from agent containers on the Docker network (e.g. `nats://agentforge-nats:4222`); set it when the host firewall blocks containers from the public NATS port |
| `ALLOW_PLAINTEXT_HOST_NATS` | `false`                           | No       | Permit `nats://` (plaintext) Host CLI enrollment — isolated dev/test only                                                                                                          |
| `HOST_JOIN_BINARY_BASE_URL` | this repo's GitHub latest release | No       | Where the join script downloads `agentforge-sidecar` binaries; point at an internal mirror for air-gapped deployments                                                              |

## Attachment Storage Variables

The Rust API owns attachment metadata and object access. Metadata is stored in
PostgreSQL; bytes are stored through the configured object storage provider.

| Variable                        | Default                      | Required                     | Purpose                                                                                                                                                                                                                                                                                                                    |
| ------------------------------- | ---------------------------- | ---------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `STORAGE_PROVIDER`              | `local`                      | No                           | Attachment object provider: `local` or `s3` (`minio` remains a compatibility alias)                                                                                                                                                                                                                                        |
| `STORAGE_LOCAL_PATH`            | `~/.agentforge/data/uploads` | Required for local provider  | Local object root used when `STORAGE_PROVIDER=local`                                                                                                                                                                                                                                                                       |
| `STORAGE_MAX_FILE_SIZE`         | `10485760`                   | No                           | Maximum upload size in bytes                                                                                                                                                                                                                                                                                               |
| `STORAGE_MAX_FILES_PER_SESSION` | `20`                         | No                           | Per-agent attachment count guard                                                                                                                                                                                                                                                                                           |
| `STORAGE_SIGNED_URL_EXPIRY`     | `3600`                       | No                           | Signed URL expiry contract for object providers                                                                                                                                                                                                                                                                            |
| `S3_ENDPOINT`                   | none                         | Required when provider is S3 | S3-compatible endpoint, for example `http://rustfs:9000`                                                                                                                                                                                                                                                                   |
| `S3_ACCESS_KEY`                 | none                         | Required when provider is S3 | S3 access key; provide your own secret value                                                                                                                                                                                                                                                                               |
| `S3_SECRET_KEY`                 | none                         | Required when provider is S3 | S3 secret key; provide your own secret value                                                                                                                                                                                                                                                                               |
| `S3_BUCKET`                     | `agentforge`                 | No                           | Object bucket                                                                                                                                                                                                                                                                                                              |
| `S3_USE_SSL`                    | `false`                      | No                           | Use HTTPS for S3 access                                                                                                                                                                                                                                                                                                    |
| `S3_REGION`                     | `us-east-1`                  | No                           | S3 signing region                                                                                                                                                                                                                                                                                                          |
| `MINIO_*`                       | legacy aliases               | No                           | Compatibility aliases for existing deployments. Corresponding `S3_*` values take precedence; use one naming scheme for new configurations.                                                                                                                                                                                 |
| `TASK_IMAGES_CLEANUP_TTL_SECS`  | `86400`                      | No                           | Age (seconds) after a task ends before its materialized instruction images under `/workspace/.task-images/<task-id>/` are reclaimed by the cleanup sweeper. Lower it on high-churn hosts to reclaim disk sooner. Must be a positive integer; a malformed value or `0` fails startup rather than silently using the default |

Instruction images attached to a task are stored in object storage (above) and
also materialized into the assigned container agent's workspace at dispatch. A
background sweeper removes the per-task workspace copies once the task has been
terminal (completed/failed/canceled) for `TASK_IMAGES_CLEANUP_TTL_SECS`; the
object-storage copy follows the normal attachment lifecycle.

Compose overrides the local-path default to `/var/lib/agentforge/uploads` and
mounts the `agentforge-uploads` named volume there so the Rust API can keep a
read-only root filesystem. For managed object storage, use
`STORAGE_PROVIDER=s3`, set the `S3_*` values above, and start the `storage`
profile. The API reaches RustFS at `http://rustfs:9000`; its console is on port
9001 and readiness is checked at `/health/ready`. See the
[RustFS migration guide](rustfs-migration.md) before moving existing objects.
RustFS requires explicit `S3_ACCESS_KEY` and `S3_SECRET_KEY`; legacy
`MINIO_*` values do not configure the RustFS service.

### LLM cost estimates

Analytics can estimate per-agent LLM cost from token usage when price rates
are configured. Rates are USD per 1M tokens, keyed by the model string
recorded on assistant messages (matching is case-insensitive):

| Variable      | Default | Required | Purpose                                                                                                                                           |
| ------------- | ------- | -------- | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| `LLM_PRICING` | none    | No       | JSON object `{ "model": { "input": 2.5, "output": 10.0 } }`; invalid JSON or negative rates fail startup. Missing models simply show no estimate. |

Example: `LLM_PRICING={"gpt-4o":{"input":2.5,"output":10.0},"claude-sonnet-4-20250514":{"input":3.0,"output":15.0}}`.
Without `LLM_PRICING`, Analytics shows token counts only.

### Project-scoped task templates

Templates created with a `projectId` (Settings → Task templates → "Use in
project") appear in that project's task form, alongside team-wide templates
(`projectId` unset). The task form requests `GET /api/v1/task-templates?projectId=…`
when a project is selected.

### Scheduled compliance exports

`COMPLIANCE_EXPORT_INTERVAL_HOURS` (> 0) makes the server write a per-org CSV
export of the latest 1000 tasks (same format as the on-demand export) into
`COMPLIANCE_EXPORT_DIR` on each cadence, one `<org-slug>/agentforge-compliance-<timestamp>.csv`
file per team space, plus a `.last_run` marker so a restart does not re-export
immediately. `COMPLIANCE_EXPORT_INTERVAL_HOURS` requires
`COMPLIANCE_EXPORT_DIR` — the pairing is checked at startup. 0 (default)
disables scheduled exports.

### Telemetry retention

`ANALYTICS_RETENTION_DAYS` (0 = keep forever, default) purges `events` and
`analytics_events` rows older than that many days on boot and every 6 hours.
`RUN_RETENTION_DAYS` purges finished run attempts of terminal tasks older than
the window (same cadence). Run-scoped context injections cascade; event/
message/attachment links are nulled so those records are preserved. Task rows,
comments, and review evidence are never deleted by these policies.

### Result acceptance gates

`REVIEW_REQUIRED_GATES` (comma-separated check keys) makes selected review
checklist items required: a human cannot mark a task completed (PATCH state or
`POST /orchestration/tasks/{id}/complete`) until every required key is ticked by
any reviewer. Known keys: `result_matches_brief`, `artifacts_checked`,
`no_secrets`, `reusable_saved` — unknown keys fail startup. Unset means the
checklist stays advisory.

## Rust Orchestrator Variables

| Variable                                     | Default                                    | Required                          | Purpose                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| -------------------------------------------- | ------------------------------------------ | --------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ORCHESTRATOR_PORT`                          | `4010`                                     | No                                | Orchestrator listen port                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `ORCHESTRATOR_HOST`                          | `0.0.0.0`                                  | No                                | Orchestrator bind host                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `ORCHESTRATOR_DATABASE_URL`                  | empty                                      | Yes in live mode                  | Orchestrator PostgreSQL connection                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `ORCHESTRATOR_LOG_LEVEL`                     | `info`                                     | No                                | Tracing filter                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `ORCHESTRATOR_INTERNAL_TOKEN`                | none                                       | Recommended                       | Internal auth for live workflow and service-to-service calls                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `ORCHESTRATOR_JWT_SIGNING_KEY`               | none                                       | Optional                          | JWT auth mode signing key; if set, must be valid hex and decode to at least 32 bytes                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `ORCHESTRATOR_NATS_URL`                      | falls back to `NATS_URL`, else none        | Optional                          | NATS server URL that enables the realtime relay to the frontend. When set, the orchestrator also publishes its realtime events (`workflow:status`, `workflow:node_status`, `review.escalated`) to `broadcast.{org_id}`, which the Rust API forwards to browser clients. Without it the orchestrator runs in-process-only and the browser never sees these events. Must be a BACKEND NATS credential (same as the API/jobs publishers): `broadcast.>` publish is denied to per-agent sidecar credentials. NATS is optional: the orchestrator starts and stays ready without it and reconnects by itself, see [Realtime relay availability](#realtime-relay-availability) |
| `ORCHESTRATOR_MCP_ENDPOINT`                  | `http://localhost:4003/mcp`                | No                                | Rust API MCP endpoint used by workflow activities                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `ORCHESTRATOR_MCP_TOKEN`                     | empty                                      | Required when Temporal is enabled | Shared token for internal MCP calls                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `ORCHESTRATOR_TEMPORAL_ENABLED`              | `false` in code, `true` in default Compose | No                                | Enables live Temporal runtime                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `ORCHESTRATOR_TEMPORAL_HOST`                 | `localhost:7233`                           | No                                | Temporal frontend address                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `ORCHESTRATOR_TEMPORAL_NAMESPACE`            | `orchestrator`                             | No                                | Temporal namespace                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `ORCHESTRATOR_TEMPORAL_CONNECT_TIMEOUT_SECS` | `10`                                       | No                                | Bounded preflight timeout for the boot-time Temporal connect. On timeout or connect failure the orchestrator no longer aborts startup — it serves in degraded (API-only) mode and `/health` reports `workflowRuntime: "unreachable"`                                                                                                                                                                                                                                                                    |
| `ORCHESTRATOR_DISPATCH_TIMEOUT_SECS`         | `3600`                                     | No                                | TTL in seconds for `task_dispatches` rows stuck in `queued` or `starting` state; the dispatch reaper flips them to `failed` after this interval                                                                                                                                                                                                                                                                                                                                                         |
| `ORCHESTRATOR_REVIEW_ESCALATION_ENABLED`     | `false`                                    | No                                | Opt-in. When `true`, the orchestrator runs the overdue review escalation reaper, which flags non-terminal reviews past their SLA grace window (`escalated_at`), writes a `review.escalated` audit log, and emits a realtime event. It never changes a review's verdict state                                                                                                                                                                                                                            |
| `ORCHESTRATOR_REVIEW_ESCALATION_GRACE_SECS`  | `3600`                                     | No                                | Grace period in seconds past a review's `due_at` before the escalation reaper flags it; lets a reviewer who is slightly over SLA finish without an escalation                                                                                                                                                                                                                                                                                                                                           |
| `ORCHESTRATOR_LEADER_ELECTION_ENABLED`       | `false`                                    | No                                | Opt-in (CN-6). When `true` and more than one orchestrator replica runs, only the replica holding a Postgres advisory lock runs each singleton reaper tick (dispatch TTL + review escalation); the others skip. Single-replica deployments are unaffected, and the data-plane `SKIP LOCKED` consumers are never gated                                                                                                                                                                                    |
| `ORCHESTRATOR_WORKFLOW_RECONCILE_ENABLED`   | `true`                                     | No                                | Runs the workflow execution reconciler (#1352) once a minute whenever Temporal is enabled; it keeps trying to reach Temporal, so it also works when Temporal starts after the orchestrator. It checks `running` workflows against Temporal and ends rows whose execution closed or is lost, so they show their real state and can be re-run. It never starts, cancels or signals a workflow, and changes nothing while Temporal cannot be asked. Set `false` to turn it off |
| `ORCHESTRATOR_WORKFLOW_RECONCILE_GRACE_SECS` | `600`                                      | No                                | Minimum seconds an execution must stay missing (seen on at least two checks) before its workflow is marked `failed` with cause `execution_lost`. A minimum, not a guaranteed recovery time: with a large backlog the next check can come later |
| `ORCHESTRATOR_WORKFLOW_RECONCILE_TRUST_CURRENT_TEMPORAL` | `false`                        | No                                | Operator acknowledgment. Normally a missing execution is acted on only when the workflow was started in the same Temporal namespace (same server-assigned namespace id). Set `true` only after you confirmed the orchestrator points at the right Temporal, to also reconcile workflows started before this check existed or in a Temporal that was re-created; set it back to `false` afterwards. The bundled Compose files forward all three settings from `docker/.env`; recreate the orchestrator container after a change (`up -d --force-recreate --no-deps orchestrator`), because a restart keeps the old value. While it is on, the orchestrator logs a warning and reports it as the `orchestrator_workflow_reconcile_trust_current_temporal` gauge and in `/health/ready`. See the [disaster-recovery guide](disaster-recovery.md#after-the-restore-check-for-skew) |
| `ORCHESTRATOR_OPENSEARCH_ENABLED`            | `false`                                    | No                                | Enables OpenSearch-backed knowledge search                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `ORCHESTRATOR_OPENSEARCH_URL`                | `http://localhost:9200`                    | No                                | OpenSearch endpoint                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `ORCHESTRATOR_EMBEDDING_API_URL`             | empty                                      | Optional                          | Embedding provider endpoint                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| `ORCHESTRATOR_EMBEDDING_API_KEY`             | empty                                      | Optional                          | Embedding provider secret                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `ORCHESTRATOR_EMBEDDING_MODEL`               | `text-embedding-3-small`                   | No                                | Embedding model name                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |

### Orchestration readiness

The orchestrator's public `/health` endpoint reports a `workflowRuntime` field (and
`realtimeRelay`, see [Realtime relay availability](#realtime-relay-availability)) so
operators can tell the difference between "API up, workflows running" and "API up,
workflows down":

- `up` — Temporal connected and the workflow worker is running.
- `disabled` — Temporal is intentionally off (`ORCHESTRATOR_TEMPORAL_ENABLED=false`)
  or no store is configured.
- `unreachable` — Temporal is enabled but could not be reached within
  `ORCHESTRATOR_TEMPORAL_CONNECT_TIMEOUT_SECS` at boot. The process keeps serving
  read paths instead of crash-looping; workflows are paused until Temporal recovers.
  Fix Temporal (host/namespace are logged at boot), then restart the orchestrator.

### Realtime relay availability

The realtime relay is how browsers see workflow and review events from the
orchestrator. It needs `ORCHESTRATOR_NATS_URL` (or `NATS_URL`). NATS is
optional: readiness (`/health/ready`) never depends on it.

- The orchestrator connects to NATS in the background, also when NATS is
  unreachable at startup, and reconnects by itself after an outage. You do not
  need to restart the orchestrator. For a NATS URL whose host name resolves to
  one address, without TLS, the relay works again at most 8 seconds after NATS
  is reachable, not counting the time to resolve the name. See the numbers
  below for more addresses and TLS.
- While the relay is not connected, events are dropped, not queued, and
  counted. Browsers miss those events.
- `/health` reports `realtimeRelay`: `connected`, `unavailable`, or `disabled`
  (no NATS URL set).

What you see in the orchestrator log, once per change:

- `orchestrator realtime NATS relay unavailable` (warning) when NATS was
  unreachable at startup or the connection was lost.
- `orchestrator realtime NATS relay connected` (info) when it connects.

With the log level at `info`, `debug` or `trace`, the NATS client library's
own lines (one per connection attempt) are hidden below warnings. A stricter
level such as `error` or `off` is kept as it is. To see the library's lines,
name it in the log level, for example
`ORCHESTRATOR_LOG_LEVEL=info,async_nats=info`. The default Compose file
sets `ORCHESTRATOR_LOG_LEVEL` from `LOG_LEVEL`, which the API also reads; the
`async_nats` rule applies to the orchestrator only.

Metrics on the orchestrator's `/metrics`:

- `orchestrator_realtime_relay_connected`: 1 while connected, else 0.
- `orchestrator_realtime_relay_state_changes_total{state="connected"|"unavailable"}`.
- `orchestrator_realtime_relay_dropped_total{reason="unavailable"|"publish_failed"}`:
  events not relayed, because the relay was not connected or a publish failed
  or took longer than 1 second.

The log lines and metrics follow the live connection state. The orchestrator
samples it after every connection event and at least every 5 seconds, so they
catch up within 5 seconds even if the client library dropped an event. When a
sample does not yet match the event (the library reports a new connection just
before it marks itself connected), it samples again up to 3 times, 50
milliseconds apart. The
gauge always shows the last sample. A log line and a counter step are written
only when a sample differs from the last recorded state. So the counter counts
observed transitions; a flap shorter than the sampling interval may go
uncounted.

Numbers behind the 8-second bound: one connection attempt to one address
times out after 2 seconds. After a loss the first retry is immediate; later
retries wait 0.25 seconds, doubling up to 4 seconds, with random jitter. The
bound is one attempt that was already failing, one 4-second wait, and one
successful attempt. Each attempt tries every address the host name resolves
to, with 2 seconds each, so every extra address adds 4 seconds to the bound.
With TLS each address can wait 2 more seconds for the server's second
greeting, so TLS doubles the time per address. In general the bound is
2 × (addresses × 2 seconds, × 2 with TLS) + 4 seconds: 8 seconds for one
address, 12 seconds for two addresses or for one address with TLS, and
20 seconds for two addresses with TLS. Resolving the host name is not covered by these
timeouts. With a NATS cluster the client also tries the other servers it
learned from the cluster, one attempt each.

A connection that goes silent without closing (a firewall dropping packets) is
noticed after three unanswered pings sent every 5 seconds, so at most
15 seconds, and then reconnects as above. Events published in that window can
be lost without being counted. An event accepted in the instant before a loss
can still be sent late, after the reconnect.

If the relay stays `unavailable`, check NATS itself (`docker compose logs nats`)
and that the URL carries a backend credential.

## Internal MCP and Container Runtime Variables

| Variable                           | Default                                    | Purpose                                                                                                                                                                                                                                                                                          |
| ---------------------------------- | ------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `MCP_ENABLED`                      | `false` in code, `true` in default Compose | Enables the Rust API internal MCP bridge                                                                                                                                                                                                                                                         |
| `MCP_TOKEN`                        | none                                       | Shared token for trusted MCP callers                                                                                                                                                                                                                                                             |
| `AGENTFORGE_WORKSPACE_ROOT`        | `/data/agentforge/workspaces`              | Root path for managed workspaces                                                                                                                                                                                                                                                                 |
| `CONTAINER_AGENT_IMAGE`            | `agentforge-agent:latest`                  | Default agent image                                                                                                                                                                                                                                                                              |
| `CONTAINER_IMAGE_CLAUDE`           | falls back to default image                | Claude-specific agent image                                                                                                                                                                                                                                                                      |
| `CONTAINER_IMAGE_OPENCODE`         | empty                                      | OpenCode-specific image override                                                                                                                                                                                                                                                                 |
| `CONTAINER_IMAGE_CODEX`            | empty                                      | Codex-specific image override                                                                                                                                                                                                                                                                    |
| `CONTAINER_IMAGE_GEMINI`           | empty                                      | Gemini-specific image override                                                                                                                                                                                                                                                                   |
| `CONTAINER_ANTHROPIC_API_KEY`      | empty                                      | Injected provider credential for Claude agent images                                                                                                                                                                                                                                             |
| `CONTAINER_OPENAI_API_KEY`         | empty                                      | Injected provider credential for Codex/OpenAI agent images                                                                                                                                                                                                                                       |
| `CONTAINER_GOOGLE_API_KEY`         | empty                                      | Injected provider credential for Gemini agent images                                                                                                                                                                                                                                             |
| `DEV_ENV_ALLOWED_IMAGE_REGISTRIES` | empty                                      | Comma-separated extra image-reference prefixes a dev-environment may run (e.g. `ghcr.io/myorg/,docker.io/`). Official Docker Hub library images (e.g. `ubuntu:22.04`) and managed `agentforge-agent` images are always allowed; anything else is rejected. Set this to permit your own registry. |

Public releases publish pre-built `agent-base`, `agent-opencode`,
`agent-codex`, and `agent-gemini` images to
`ghcr.io/wisdoverse/wisdoverse-forge`. Run `make update-agents` to pull and tag
them locally as `agentforge-agent:<tool>`. `agent-base` follows
`GHCR_IMAGE_TAG` (`main` by default), while the redistributable CLI overlay
images use `latest`. Public releases intentionally exclude `agent-claude`; build
it locally with `make build-agent CLI_TOOL=claude` after accepting the vendor
terms. Stock Compose currently supports runtime verification from public signed
registries only; authenticated private-registry use needs future explicit
credential plumbing for both Docker and cosign.

When `MCP_ENABLED=true`, Docker must be available to the Rust API service.
Run `make setup` before you start the stack. The bootstrap generates a private
`MCP_TOKEN`. When `MCP_ENABLED=true`, set the token to at least 32 non-whitespace bytes.
Startup stops if the token is not set or does not have at least 32 non-whitespace bytes. Set `MCP_ENABLED=false` only when you intend to disable internal
MCP workflows.

## Development container workspace access

Only organization owners and administrators can mount the managed workspace.
Choose the active workspace first. If you set a project, it must belong to that
workspace. Use this configuration:

```json
{
  "image": "ubuntu:22.04",
  "mounts": [{ "source": "workspace", "target": "/workspace", "read_only": true }]
}
```

The server resolves the organization and workspace path. A workspace mount
includes all its projects. Ordinary members can run environments without mounts.
The server rejects host paths, other container targets, and duplicate mounts
before startup.

To replace an environment with custom host paths, follow these steps:

1. Stop the environment.
2. Delete its saved configuration.
3. Create an environment with the example above.

Containers in operation keep their original mounts until you stop them.
A source update does not change those mounts.

## CLI Agent Image Updater Variables

These variables control the background CLI agent-image auto-updater. When it is
enabled, a worker periodically pulls newer Container CLI overlay images so newly
spawned agents start on the current CLI. Running agents are never touched; only
the image the next spawn resolves is refreshed.

Prerequisites: set `CLI_IMAGE_AUTO_UPDATE_ENABLED=true` and make Docker available
to the Rust API service (the same requirement as `MCP_ENABLED=true`). The updater
is deployment-global and has no tenant scope, because image state is per host.

| Variable                                  | Default                               | Purpose                                                                                                                                                  |
| ----------------------------------------- | ------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `CLI_IMAGE_AUTO_UPDATE_ENABLED`           | `false`                               | Enables the background CLI agent-image auto-updater                                                                                                      |
| `CLI_IMAGE_AUTO_UPDATE_INTERVAL_SECS`     | `900`                                 | Registry poll interval in seconds (15 min); clamped to a 60-second minimum                                                                               |
| `CLI_IMAGE_PRUNE_ENABLED`                 | `false`                               | Prunes superseded dangling agent overlays after each sweep; only runs when auto-update is on                                                             |
| `CLI_IMAGE_CLAUDE_AUTO_BUILD`             | `false`                               | Builds the local `claude` image automatically when npm publishes a newer Claude Code; off = detect-only with a one-click Build button in the admin panel |
| `CLI_IMAGE_NPM_REGISTRY`                  | `https://registry.npmjs.org`          | npm registry base for the claude version check and build; point at a mirror (e.g. `https://registry.npmmirror.com`) behind restrictive networks          |
| `AGENT_REGISTRY`                          | `ghcr.io/wisdoverse/wisdoverse-forge` | Registry base the updater pulls overlays from, as `${AGENT_REGISTRY}/agent-<tool>:<tag>`                                                                 |
| `AGENT_IMAGE_SIGNER_REPOSITORY`           | `Wisdoverse/Wisdoverse-Forge`         | GitHub `owner/repository` whose allowlisted main-branch workflows must have signed public Container CLI overlays                                         |
| `AGENT_CLI_IMAGE_TAG`                     | `latest`                              | Image tag the updater tracks, used as the `<tag>` in the remote ref above                                                                                |
| `AGENT_CONTAINER_RECONCILE_ENABLED`       | `true`                                | Periodic backstop that clears `agents.container_id` references whose container has vanished; no-ops without a Docker runtime                             |
| `AGENT_CONTAINER_RECONCILE_INTERVAL_SECS` | `300`                                 | Reconcile sweep interval in seconds; must be greater than 0                                                                                              |

`AGENT_IMAGE_SIGNER_REPOSITORY` is a signature trust root, not a registry URL.
Keep the official default when using the official images. If a public fork
publishes its own signed images, configure both values together, for example:

```dotenv
AGENT_REGISTRY=ghcr.io/example-org/forge
AGENT_IMAGE_SIGNER_REPOSITORY=example-org/forge
```

The signer value must match the GitHub repository recorded in the Sigstore
certificate. Only the repository's allowlisted image workflows on
`refs/heads/main` are trusted; changing this setting does not make an unsigned
image trusted.

Success looks like newly spawned agents picking up the current CLI overlay
without an operator running `make update-agents` by hand. Confirm status at the
admin-only `GET /api/v1/admin/cli-images` endpoint, which surfaces the resolved
`registry`, `imageTag`, and `pollIntervalSecs`, plus per-tool digests and prune
counters (JSON is camelCase).
`claude` is excluded from the registry poll set because it has no public
registry image (the license requires a self-build). Instead, the same sweep
compares the local `agentforge-agent:claude` image's version label against the
npm registry and reports `update_available` in the admin panel, where one click
builds the image on the server — or set `CLI_IMAGE_CLAUDE_AUTO_BUILD=true` to
build with zero clicks. See the "Claude (local build)" section of
`docs/guides/cli-image-auto-update.md`.

When `CLI_IMAGE_PRUNE_ENABLED=true`, the prune pass runs inside the updater loop
and is image-level only: it removes solely the deployment's own dangling agent
overlays that no running or stopped container references, and never touches
containers. See `docs/guides/cli-image-auto-update.md` for the full operator
guide, including the operator-initiated image roll.

## Project Git Clone Variables

These variables control the project-git-clone feature: an optional "Git
repository URL" on project create that the platform clones into the project's
workspace directory using a short-lived, locked-down `agentforge-clone`
container. See [`docs/guides/project-git-clone.md`](project-git-clone.md) for the
operator/user guide and [`docs/runbooks/clone-egress-firewall.md`](../runbooks/clone-egress-firewall.md)
for the required deploy-layer egress firewall.

Prerequisites: Docker must be available to the Rust API service (the same
requirement as `MCP_ENABLED=true`), and — if your host can reach an internal
network — the egress firewall from the runbook must be applied. Build the clone
image once with `make build-clone` (also built by `make build-agent-all`).

| Variable                       | Default                         | Purpose                                                                                                                                                                                                                                                                                                                                                                                                                           |
| ------------------------------ | ------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `PROJECT_CLONE_WORKER_ENABLED` | `true`                          | Enables the clone worker + reconciler. When on, the worker starts only if a Docker daemon is available. Set `false` to disable project cloning entirely (e.g. an air-gapped deployment).                                                                                                                                                                                                                                          |
| `PROJECT_CLONE_IMAGE`          | `agentforge-clone:latest`       | Image ref the worker launches per clone. Override to pin a digest or a registry copy.                                                                                                                                                                                                                                                                                                                                             |
| `PROJECT_CLONE_SECRET_ROOT`    | `/tmp/agentforge/clone-secrets` | Backend-controlled secret root (created mode `0700`) the per-clone credential file is materialized under, OUTSIDE the projects/workspace tree that agent containers bind. Confidentiality is the `0700` root.                                                                                                                                                                                                                     |
| `PROJECT_CLONE_TIMEOUT_SECS`   | `600`                           | Hard wall-clock timeout per clone, in seconds (10 min). Also sizes the worker's lease TTL (`timeout + 300s`), heartbeat (≈⅓ of the lease), and the orphan-container sweep ceiling.                                                                                                                                                                                                                                                |
| `SELF_FIX_PR_WORKER_ENABLED`   | `true`                          | Enables the self-fix PR-bridge worker. When on, a task that completes with `self_fix = true` auto-enqueues a `self_fix_pr` job — in the same transaction as the completion, so the trigger is never lost and never fires for an uncommitted completion — and the worker opens its draft PR via the GitHub App. The worker no-ops with a visible error when the GitHub App is unconfigured. Set `false` to keep PR opening manual. |
| `SELF_FIX_MAX_MERGE_ATTEMPTS` | `5`                             | How many times Forge may try to finish (merge) one self-fix task before it refuses with `merge_attempts_exhausted` and sets `changes_requested`. Allowed range `1`–`10`: a value above 10 is used as 10, zero or below as 1, and the API logs one warning naming the setting, the value given and the value used. |
| `SELF_FIX_REVIEW_DEADLINE_SECS` | `604800` (7 days)           | How long a self-fix pull request may wait in review (`in_review`) before the review reaper moves it to `changes_requested`, which in-app finishing refuses. Allowed range `3600` (1 hour) to `2592000` (30 days): a value outside it is replaced by the nearest bound, and the API logs one warning naming the setting, the value given and the value used. |

Success looks like a project created with a public `https://github.com/...` URL
reaching the **Ready** clone status, with the repository checked out under the
workspace directory shown on the create form. A clone whose URL points at a
private/internal address is rejected at create with a validation error (the
in-app SSRF deny-list), and — with the egress firewall applied — a DNS-rebinding
URL that slips past the deny-list still fails closed at the network layer.

Other clone limits (max retry attempts, retry backoff, lease/heartbeat cadence,
reconcile interval) are derived from `PROJECT_CLONE_TIMEOUT_SECS` or fixed
compile-time defaults (3 attempts, 30s base backoff) and are not separate
environment variables in this version.

The clone worker writes to the workspace projects root resolved from
`AGENTFORGE_WORKSPACE_ROOT` (see the section above); the per-clone staging
directory and the final atomic rename both live on that same filesystem.

## Self-Fix Loop Variables

These variables enable the human-gated self-fix loop: an agent proposes a code
change to this repository as a GitHub draft pull request that an operator reviews
and merges from inside the app. See
[`docs/guides/self-fix-loop.md`](self-fix-loop.md) for the operator guide and
[`docs/security/self-fix-loop.md`](../security/self-fix-loop.md) for the safety
model.

The four `GITHUB_APP_*` variables are **all-or-none**: set all four to enable the
loop, or leave all four unset to disable it. Setting only some fails startup so
the loop can never boot half-wired. The API service receives the private key
from its environment and keeps it in memory to sign App requests. Operators
must manage it through the deployment's secret store and keep it out of logs.
`LLM_ENCRYPTION_KEY` remains an independent production requirement; it does not
encrypt this GitHub App key.

| Variable                     | Default                   | Required          | Purpose                                                                                                                                                                                                                                                       |
| ---------------------------- | ------------------------- | ----------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `GITHUB_APP_ID`              | none                      | All four together | GitHub App identifier used to mint installation tokens and open/merge PRs                                                                                                                                                                                     |
| `GITHUB_APP_INSTALLATION_ID` | none                      | All four together | Installation identifier (the per-account install of the App) that scopes the minted token                                                                                                                                                                     |
| `GITHUB_APP_PRIVATE_KEY`     | none                      | All four together | App private key supplied through the API service environment and held in memory to sign App requests. Base64-encoded PEM (env-safe single line) is preferred; raw PEM starting with `-----BEGIN` is also accepted. Manage through the deployment secret store |
| `GITHUB_APP_REPO`            | none                      | All four together | Single approved `owner/repo` the self-fix loop targets; the server discovers its default branch from GitHub                                                                                                                                                   |
| `SELF_FIX_WORK_DIR`          | `/tmp/agentforge-selffix` | No                | Server-owned scratch root for the per-task clone the Bridge builds the PR from. Never inside an agent `/workspace`. One ephemeral subdirectory per task                                                                                                       |

The GitHub App needs repository permissions **Contents: Read and write** and
**Pull requests: Read and write**. The review/merge path also needs **Checks:
Read-only** and repository squash merging enabled. A platform admin can check
repository access, default branch, starting revision and these prerequisites
with `GET /api/v1/self-fix/repository` before creating work; see the operator
guide for the authenticated command. Archived/disabled repositories or missing
write permissions are refused before clone/push. Success looks like a self-fix
task reaching a
draft PR you can Approve from the task's **Review** tab; the server squash-merges
the exact reviewed commit and posts an audit comment. Sensitive-path changes are
server-side hard-refused from in-platform merge and routed to a human maintainer.

For Compose, set all four `GITHUB_APP_*` values in `docker/.env`; use the
single-line base64 literal for `GITHUB_APP_PRIVATE_KEY`, not a shell expression.
Protect the file as a secret. For the external profile, run `make deploy-server`
to rebuild and recreate only the API service. For other profiles, recreate
`agentforge-server` with the same Compose files and profile used by the running
stack; the operator guide includes a production-profile command example. Keep
the private key out of logs.

## Compose-Level Deployment Variables

| Variable                     | Typical Use                                                                                                                  |
| ---------------------------- | ---------------------------------------------------------------------------------------------------------------------------- |
| `AGENTFORGE_PORT`            | Host port mapping for the Rust API                                                                                           |
| `AGENTFORGE_HOST_PORT`       | Optional host-only override for the Rust API published port; the container still listens on `4003`                           |
| `ORCHESTRATOR_PORT`          | Host port mapping for the Rust orchestrator                                                                                  |
| `BIND_ADDRESS`               | Host address for the API, orchestrator, bundled DB and Redis, NATS monitoring, Temporal, its UI and tools; `127.0.0.1`       |
| `NATS_BIND_ADDRESS`          | Host address for the NATS client port; default `127.0.0.1`. Change it only for Host CLI agents on other machines             |
| `CASDOOR_BIND_ADDRESS`       | Host address for the Casdoor sign-in port (`casdoor` profile); default `127.0.0.1`                                           |
| `CONTAINER_NAME_PREFIX`      | Optional Compose container-name prefix for running an isolated second stack on the same host                                 |
| `APP_HOST`                   | Public host served by Caddy in the self-contained `prod` profile                                                             |
| `HTTP_PORT` / `HTTPS_PORT`   | Public Caddy port mappings for the `prod` profile; non-443 HTTPS ports are included in generated `APP_URL` and `CORS_ORIGIN` |
| `POSTGRES_PASSWORD`          | Internal PostgreSQL password for dev or prod profiles                                                                        |
| `ORCHESTRATOR_DB_PASSWORD`   | Bundled orchestrator PostgreSQL password; required by the prod profile, generated by `make bootstrap-selfhost`               |
| `REDIS_PASSWORD`             | Internal Redis password for dev or prod profiles                                                                             |
| `NATS_BACKEND_PASSWORD`      | Backend NATS user password                                                                                                   |
| `NATS_AUTH_SERVICE_PASSWORD` | NATS auth callout service password                                                                                           |
| `NATS_SYS_PASSWORD`          | SYS-account password for monitoring and targeted KICK                                                                        |
| `NATS_CALLOUT_*`             | Issuer, account-signing, and XKey material for NATS auth callout                                                             |
| `MCP_TOKEN`                  | Shared token used by the Rust API and orchestrator                                                                           |
| `EXTERNAL_NETWORK`           | External Docker network name for the `external` profile                                                                      |
| `STORAGE_PROVIDER`           | Attachment object storage provider                                                                                           |
| `STORAGE_LOCAL_PATH`         | Writable mount path for local attachment storage                                                                             |
| `S3_*`                       | S3 settings when using the `storage` profile                                                                                 |
| `MINIO_*`                    | Compatibility aliases for older object-storage configurations                                                                |

Which ports other machines can reach, and how to open one safely: [Deployment Guide](deployment.md#which-ports-are-reachable-from-other-machines).

## Telemetry Export (OpenTelemetry, optional)

Both the API server and the orchestrator export **spans** over OTLP when you
point them at an OpenTelemetry Collector (or any OTLP receiver). Unset, the
binaries keep their JSON/pretty logs and **no exporter code runs** — verdict
logs and metrics are unaffected, and an unreachable collector can never stop
a service from starting (export falls back to logs and retries in batches).
Standard OpenTelemetry SDK variables are used, so any existing collector
pipeline works unchanged.

| Variable                      | Default                | Purpose                                                                                        |
| ----------------------------- | ---------------------- | ---------------------------------------------------------------------------------------------- |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | none (export disabled) | Collector URL, e.g. `http://otel-collector:4317` (gRPC) or `http://otel-collector:4318` (HTTP) |
| `OTEL_EXPORTER_OTLP_PROTOCOL` | `grpc`                 | `grpc` or `http/protobuf`. Unknown values warn and fall back to `grpc`                         |
| `OTEL_TRACES_SAMPLER`         | `always_on`            | `always_on`, `always_off`, `traceidratio`, `parentbased_traceidratio`                          |
| `OTEL_TRACES_SAMPLER_ARG`     | `1.0`                  | Sampling ratio (0.0–1.0); invalid values disable sampling rather than exporting unexpectedly   |
| `OTEL_SERVICE_NAME`           | binary name            | Resource `service.name` (`agentforge-server`, `agentforge-orchestrator` by default)            |

OTLP 0.33 retries transient export failures up to three times with backoff.
Use an explicit `http://` or `https://` collector URL. Schemeless gRPC endpoints
default to TLS; set `OTEL_EXPORTER_OTLP_INSECURE=true` if such an endpoint needs
plaintext transport. Explicit URL schemes retain their transport behavior.

W3C `traceparent` contexts are propagated across the API → NATS → sidecar →
container-CLI hops, so one user request shows up as a single trace end to end.

### Minimal collector (Docker Compose)

```yaml
otel-collector:
  image: otel/opentelemetry-collector-contrib:0.102.0
  command: ['--config=/etc/otelcol/otel-collector-config.yaml']
  volumes:
    - ./otel-collector-config.yaml:/etc/otelcol/otel-collector-config.yaml:ro
  ports: ['4317:4317', '4318:4318']
```

`otel-collector-config.yaml` — export every trace to the console (replace the
`debug` exporter with your backend — Tempo, Jaeger or a vendor endpoint):

```yaml
receivers:
  otlp:
    protocols:
      grpc: { endpoint: 0.0.0.0:4317 }
      http: { endpoint: 0.0.0.0:4318 }
processors:
  batch: {}
exporters:
  debug: { verbosity: detailed }
service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [debug]
```

Then set `OTEL_EXPORTER_OTLP_ENDPOINT=http://otel-collector:4317` (default
gRPC) or `...:4318` with `OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf`, and
restart the stack. **Success looks like** span batches in the collector logs
after the first traced request (export batches every few seconds), with
`service.name = agentforge-server` or `agentforge-orchestrator`.

> Sampling: start at `OTEL_TRACES_SAMPLER=always_on`, then set e.g.
> `OTEL_TRACES_SAMPLER=parentbased_traceidratio` + `OTEL_TRACES_SAMPLER_ARG=0.1`
> for 10% of traces (parent traces always sampled).

## Mainstream China-Region LLM Providers

The LLM gateway ships first-class entries for the mainstream Chinese model
vendors. You do not need environment variables for these. Open
Settings -> Providers, choose Add Provider, pick the vendor entry, paste the
API key, and save — the matching vendor endpoint is filled in for you.

Two things matter before you pick an entry:

- Each vendor sells two separate products. The plain entry (for example
  `zhipu`) takes the vendor's pay-as-you-go API key and talks to its
  OpenAI-compatible endpoint. The Coding Plan entry (for example
  `zhipu_coding`) takes the vendor's coding subscription key and talks to its
  Anthropic-compatible endpoint. The keys are different products and are not
  interchangeable — use the key from the product you bought.
- The default Base URL is the China endpoint. If your account lives on the
  vendor's global/international platform, paste the global endpoint from the
  table below into the Base URL field. The Providers form shows the same
  global URL as a hint under the field.

| Provider entry                                | Product           | China endpoint (default)                               | Global endpoint (paste into Base URL)                       |
| --------------------------------------------- | ----------------- | ------------------------------------------------------ | ----------------------------------------------------------- |
| Zhipu GLM (`zhipu`)                           | Pay-as-you-go API | `https://open.bigmodel.cn/api/paas/v4`                 | `https://api.z.ai/api/paas/v4`                              |
| Zhipu GLM Coding Plan (`zhipu_coding`)        | Coding Plan       | `https://open.bigmodel.cn/api/anthropic`               | `https://api.z.ai/api/anthropic`                            |
| MiniMax (`minimax`)                           | Pay-as-you-go API | `https://api.minimaxi.com/v1`                          | `https://api.minimax.io/v1`                                 |
| MiniMax Coding Plan (`minimax_coding`)        | Coding Plan       | `https://api.minimaxi.com/anthropic`                   | `https://api.minimax.io/anthropic`                          |
| Moonshot Kimi (`moonshot`)                    | Pay-as-you-go API | `https://api.moonshot.cn/v1`                           | `https://api.moonshot.ai/v1`                                |
| Moonshot Kimi Coding Plan (`moonshot_coding`) | Coding Plan       | `https://api.moonshot.cn/anthropic`                    | `https://api.moonshot.ai/anthropic`                         |
| Alibaba Qwen (`dashscope`)                    | Pay-as-you-go API | `https://dashscope.aliyuncs.com/compatible-mode/v1`    | `https://dashscope-intl.aliyuncs.com/compatible-mode/v1`    |
| Alibaba Qwen Coding Plan (`dashscope_coding`) | Coding Plan       | `https://coding.dashscope.aliyuncs.com/apps/anthropic` | `https://coding-intl.dashscope.aliyuncs.com/apps/anthropic` |
| Tencent Hunyuan (`hunyuan`)                   | Pay-as-you-go API | `https://api.hunyuan.cloud.tencent.com/v1`             | None — China endpoint only today                            |
| Xiaomi MiMo (`xiaomi`)                        | Pay-as-you-go API | `https://api.xiaomimimo.com/v1`                        | Same host serves all regions                                |
| Xiaomi MiMo Coding Plan (`xiaomi_coding`)     | Coding Plan       | `https://api.xiaomimimo.com/anthropic`                 | See the Xiaomi note below                                   |

Success looks like: after saving, the provider row's Test button returns
"Connection ready", and the provider appears when creating a Provider + Prompt
agent.

Notes:

- Tencent Hunyuan has no Anthropic-compatible coding endpoint today, so there
  is no `hunyuan_coding` entry.
- Xiaomi MiMo Token Plan subscribers receive a dedicated endpoint host from
  the Xiaomi console (for example `token-plan-cn.xiaomimimo.com`). If your
  console shows one, paste it into the Base URL field instead of the default.
- Common vendor spellings work as aliases when calling the API directly:
  `glm`/`bigmodel`/`z-ai` resolve to `zhipu`, `kimi` to `moonshot`,
  `qwen`/`alibaba`/`aliyun` to `dashscope`, `mimo` to `xiaomi`, and `tencent`
  to `hunyuan`. The same aliases with a `_coding` suffix resolve to the
  matching Coding Plan entry.

## Choosing a Model (Live Discovery)

When you add or edit an AI service in Settings → AI services, the model field
offers the provider's common models as clickable chips, and you can always type
any model name yourself.

To pull the provider's current model list instead of the built-in one:

1. Pick the AI service and paste the service access key (and Base URL, if your
   service uses a custom one).
2. Select **Find available models**.
3. The chips refresh with the live list and the form shows "Live list from the
   service". The model field still accepts any custom name.

What success looks like: the chips update to the provider's current models and
the note reads "Live list from the service".

If discovery cannot reach the provider (no key yet, an unreachable or private
Base URL, or a provider that does not publish a model list), the form keeps the
built-in list and shows a short "Showing the built-in models" note — adding the
service still works normally. Discovery only contacts public HTTPS endpoints;
private, loopback, and metadata addresses are refused. Discovery uses the
current caller's credentials on every lookup; catalogs are not shared between
users. Discovery responses are limited to 1 MiB.

## Guidance

- Keep `MCP_TOKEN`, `ORCHESTRATOR_MCP_TOKEN`, and `ORCHESTRATOR_INTERNAL_TOKEN` aligned in trusted deployments.
- Use separate database URLs or logical databases for the Rust API and orchestrator domains.
- Keep `STORAGE_LOCAL_PATH` aligned with the Compose volume mount when using local attachment storage.
- Treat all secrets as deployment-managed values; do not hardcode them in scripts or examples.
- If you add or rename a runtime variable, update this guide and the corresponding startup or deployment doc in the same change.
