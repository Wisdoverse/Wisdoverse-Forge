# ADR 0004 — TenantScope guards tenant-scoped queries

## Status

Accepted.

## Context

This is a multi-tenant system. Every authenticated query must be scoped to an
organization so that data from one tenant never leaks to another. Doing this
through ad-hoc `WHERE organization_id = ?` calls is fragile: a single missing
clause silently broadens a query across all tenants. The codebase needs a
type-level guard that makes the wrong query hard to write.

## Decision

`agentforge_core::TenantScope` is the only way to express "the caller's
authorization context." It carries `OrgId`, `UserId` and optional
workspace/team/project axes. Its fields are private.

Rules:

1. **Who may construct a scope.** `core` cannot limit visibility to other
   crates, so the constructors are `pub` and a guard enforces who calls them:
   - `TenantScope::with_axes` — only the auth middleware
     (`rust/crates/auth/src/middleware.rs`, `from_request_parts`) and the
     WebSocket gateway (`rust/crates/api/src/gateway/ws.rs`, `ws_handler`),
     each after validating the JWT the values come from.
   - `TenantScope::for_background(org_id, acting_user, workspace_id)` —
     background work (workers, schedulers, sweeps). The organization comes from
     a database row or server-enqueued job the worker loaded, never from
     request input. The acting user is the stored owner of the work (for
     example a recurring task's `created_by`, which is persisted and has a
     foreign key to `users`), or `UserId::SYSTEM` (the nil UUID) when the work
     has no owner. Current callers: the self-fix PR worker (system user), the
     recurring-task runner (`created_by`), the compliance exporter (a live
     member) and the Agent reconcile worker (the Agent's owner and workspace).
   - `TenantScope::new` — test code only.
2. Every tenant-scoped repository method takes `&TenantScope`, or a
   `ScopedRead`/`ScopedWrite` proof built from it, as its first business
   argument and applies the organization filter **inside the SQL**.
3. **By-id writes carry the organization in the statement.** An `UPDATE`,
   `DELETE` or upsert conflict branch that targets a row by id constrains
   `organization_id = $n`, or an `EXISTS` through the owning row when the table
   has no such column (for example `agent_collaborators` through `agents`). A
   check the caller made earlier does not replace it. When the predicate
   excludes the row, the method returns exactly what it returns for an id that
   does not exist (the same error, `Ok(None)` or `Ok(false)`), so nothing tells
   the caller that the id exists in another organization.
4. Routes obtain the scope from the `AuthUser` extractor and pass it through
   the service layer to the repository. Services may narrow but never widen
   a scope.
5. **Pre-auth queries** — operations that must run _before_ a scope exists
   (login by email, context-switch authorization for a target org) take raw
   `Uuid`s. Every such method carries a doc comment that explains why it
   bypasses `TenantScope`: `repositories::user::UserRepository`,
   `repositories::identity::OrganizationRepository::find_member_role`,
   `repositories::identity::TeamRepository::is_user_member`,
   `repositories::workspace::WorkspaceRepository::exists_in_org`, and
   `repositories::project::ProjectRepository::user_can_read`.

### Enforcement

`scripts/check-scope-construction.sh`, run by
`rust/crates/auth/tests/scope_construction_allowlist_test.rs`, scans every
production line under `rust/` and rejects `TenantScope::new`,
`TenantScope::with_axes` and `ScopedRead`/`ScopedWrite::unchecked_*` outside
the allowlist in `rust/crates/auth/src/scope_construction_allowlist.txt`.
Entries name one function (`path::fn_name`) or, for the definition and the
test-only helper, a whole file. The scanner also rejects an aliased import or
type alias of `TenantScope`, whitespace or a line break inside the constructor
path, a function pointer to a constructor, and any `impl` block for
`TenantScope` outside its definition. It matches whole statements (lines joined
up to the next `;`, `{` or `}`, whitespace collapsed), so splitting a type
alias, impl header or constructor path over several lines does not hide it.
It is a text scan: a macro that pastes the identifier together is left to
review.

Cross-organization tests for rule 3 live in
`rust/crates/api/tests/tenant_predicate_writes_test.rs` and in the repository
modules `agent/mcp.rs`, `agent/mod.rs` and `identity/group.rs` (those call the
statements beneath the public methods' pre-checks).

Organization rename (`OrganizationRepository::update`) is allowed only for a
live owner or admin membership of that organization, checked in the `UPDATE`
statement itself.

The project clone worker and manual retry mirror clone status only to a live
project in the organization recorded on the attempt. A missing, soft-deleted,
or out-of-organization project leaves the project summary untouched. Attempt
state and retry outbox writes keep their existing transaction boundaries.

`UserRepository::update_profile` requires membership in the scoped organization
in the `UPDATE` predicate. The display name belongs to the account and is shared
across its organizations.

Setting an Agent plugin override checks the Agent's organization and the
plugin's visibility in the upsert. Organization plugins and global plugins
are eligible. A missing or out-of-scope Agent or plugin returns the same
not-found response without changing an override.

### Legitimately unscoped writes

These repository writes do not take a request scope. Each is listed with the
reason it is safe:

- **MCP bridge** (`repositories::agent::McpAgentRepository`): the internal MCP
  bridge has no `TenantScope`; its lease and delete writes take the caller's
  organization id as a raw `Uuid` and constrain by it in SQL.
- **Pre-authentication:** `credential::api_key` `update_last_used` (id from the
  key-hash lookup); `agent::join_code` `record_claim` (pairing-code hash);
  `resource::invite` `grant_memberships` and `mark_accepted` (invite-token
  hash); `user` `update_last_login`, `update_password_hash` and the
  password-reset token writes.
- **Platform administrator, deployment-wide:** `agent`
  `delete_as_platform_admin_in_tx` (checks the expected container id);
  `admin` `set_user_admin`, `soft_delete_user`; SCIM and identity-provider
  deprovisioning in `user` (`deactivate_user`, `invalidate_sessions`,
  `add_team_membership`, `remove_team_membership`).
- **Keyed by the caller's own user id:** `credential::cli` and
  `user::llm_config` writes, `user` `merge_preferences` — these tables hold
  per-user rows without an organization.
- **Background workers on rows they loaded:** `project_clone` clone-attempt
  bookkeeping (claim, credential and container ids, publish, finalize, lease,
  recovery); `recurring_task` `claim_due`; `credential::cli` refresh-sweep
  counters.
- **Cross-tenant maintenance:** `retention` purges, `usage_analytics`
  refresh bookkeeping, the startup legacy-hash reset.
- **Provider webhooks:** `billing` Stripe subscription and invoice upserts,
  keyed by Stripe ids from signed payloads.

WebSocket and MCP gateways authenticate before reaching application code; the
WebSocket gateway builds its scope from the validated JWT as described in rule 1.
A long-lived WebSocket session does not trust those axes for its lifetime: before
subscribing and every 25 seconds it re-runs the context-switch rules for each
selected workspace, team and project in one query
(`UserRepository::readable_axes`) and closes the connection when any axis is
lost, so the exposure window after a removal is one check interval. Token
refresh runs the same query and re-issues only the axes that are still readable,
so the reconnect gets a narrower scope instead of being refused. See the
[threat model](../security/threat-model.md#websocket).

### Repository scope inventory

The [scope inventory](../../rust/crates/api/tests/fixtures/repository-scope-inventory.tsv)
covers 73 production repository files, including modules with no direct SQL.
It records 571 operation and target rows from 569 SQLx query and builder sites,
including 178 UPDATE, DELETE and conflict-update targets. The quarantine
statement updates tasks and runs and deletes outbox entries. Each target has
its own record. The inventory pins the production tokens of each module
and records the operation, target, fingerprint, class and review reason
at each site.

The plugin rows record organization-scoped updates, deletes and override
upserts. The plain plugin creation INSERT records the authenticated
organization written into the new row. The three retention deletes have
instance-wide lifecycle authority from the server retention schedule. The
analytics purge keeps browser observations with a recent matching session
start. The inventory records that query against the retention method and
pins its materialized CTE, target and binds.

The inbox repository delegates to the database crate. Agent work admission
and task dependency release also delegate to other crates. These totals count
API repository sites.

With the repository's Rust toolchain installed, run
`cargo test -p agentforge-api --test route_ddd_boundary_test inventory` from
`rust/`. The command should pass the scope, plugin and retention inventory tests.

Use the SQL call's ordinal within its method or free function to review each
site. Multi-target statements append the target ordinal after a period.
The guard checks reviewed literal and CTE shapes. It fingerprints SQL
owners and their binds, the declarations of referenced local literal
constants, and the named dependencies of the approved formats and builders.
Adding a format, builder or interpolation caller requires review of its SQL
and dependency records. Before renewing a fingerprint, check the operation,
all targets, actual bind provenance and the source of every SQL fragment.

Skill attachment and task review checks constrain both the parent selection
and conflict update to the bound organization. Repeated writes in the same
organization retain the row identity and creation time. A review check write
continues to refresh its update time.

Team invite redemption uses a signed-in account and a pending, unexpired
invite for that account's email. The team and organization come from the
invite. Creation requires team manager permission and a team lookup in that
organization. Reissuing an invite requires the existing invitation to belong
to the same organization.

Redemption claims the same invitation, destination, token, and email, then
grants both memberships in one transaction. The claim supplies the role. The
team write locks the live team in the invitation's organization and uses team
and account as the membership key. Existing organization roles are preserved.
A failed membership write leaves the invite pending so the user can retry.

SQL construction and write authority are independent checks. A statement
can have a pinned SQL shape while depending on a platform admin or worker to
select its target. The clone attempt lifecycle uses stored attempt IDs and
operation-specific state checks. The project mirror binds the stored
attempt's project and organization and updates only a live project.
The queued task read ranks the organization's queued tasks by Agent lane,
then returns positions for the requested task IDs. The analytics snapshot
refresh has deployment-wide authority and is recorded separately from its
metadata updates. This finite source inventory leaves caller completeness,
database behavior and repository hardening under separate verification.

Actor membership permits organization updates where the authenticated user
currently has an owner or admin role in the target organization.
Navigation project updates and soft deletes bind the project and its team
to the same authenticated organization. The service requires project manager
permission.
Caller-authorized mutations record deployment-wide platform administration.
An invite's organization membership grant uses the claimed invitation and
authenticated account and preserves any existing role. PostgreSQL tests
check refusal outcomes, unchanged unrelated rows and authorized persistence.

## Consequences

- Cross-tenant data leaks require active circumvention, not omission. A new
  repository method without `&TenantScope` is an immediate review red flag.
- A by-id write stays inside the organization even when its caller forgot its
  own check.
- Tests that exercise repository methods need a real or test `TenantScope`,
  which forces them to think about the org they are simulating.
- Pre-auth queries are visible in code review because they have to declare
  the exception. Hidden untrust-by-default queries are not.
- Background jobs and Temporal workflow activities that act on behalf of a
  tenant build their scope with `TenantScope::for_background` from a row they
  loaded; they cannot take an organization from request input.

## References

- `rust/crates/core/src/tenant.rs` — `TenantScope` definition.
- `rust/crates/auth/src/middleware.rs` — the request-scope constructor.
- `scripts/check-scope-construction.sh` — the construction guard.
- [Backend API and data rules](../agents/backend.md#api-and-data).
- PR #289 — the most recent precedent for documenting a pre-auth exception.
