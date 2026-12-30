# Contributing to Wisdoverse Forge

Wisdoverse Forge is Rust-first. New product and runtime work belongs in `rust/`, `src/`, `shared/`, `docker/`, and the active test suites. The agent-container buildx proxy and the entire runtime path are Rust-owned.

## Prerequisites

- Node.js 24+
- Docker and Docker Compose v2
- Make
- Git
- A local environment that can run PostgreSQL-, Redis-, NATS-, and Temporal-backed containers

## Local Setup

```bash
git clone https://github.com/Wisdoverse/Wisdoverse-Forge.git wisdoverse-forge
cd wisdoverse-forge
npm install

cp docker/.env.example docker/.env
# Set POSTGRES_PASSWORD, REDIS_PASSWORD, JWT_SECRET, and NATS callout values.

make setup
make dev
npm run dev
```

`make dev` brings up the backend stack. `npm run dev` starts the Vite frontend separately.

## Supported Development Loops

| Loop                 | Commands                                             | Use When                                                                         |
| -------------------- | ---------------------------------------------------- | -------------------------------------------------------------------------------- |
| Full platform        | `make setup`, `make dev`, `npm run dev`              | Daily development, orchestration work, workflow runtime, end-to-end verification |
| API-only             | `npm run server`, `npm run dev`                      | Frontend or API work that does not require orchestrator or Temporal              |
| Orchestrator-focused | `cd rust && cargo run --bin agentforge-orchestrator` | Focused orchestrator development against existing infrastructure                 |
| Rust workspace only  | `cd rust && cargo test --workspace`                  | Pure backend iteration and contract work                                         |

For workflow runtime work, use the full platform loop unless you have already provisioned a compatible Temporal and orchestrator database locally.

### Fast inner loop (sub-minute backend reload)

`make dev` rebuilds the backend Docker image on each change. For tight backend
iteration, run only the infrastructure in Docker and run the Rust server locally
so a change recompiles in seconds instead of rebuilding an image:

```bash
cargo install cargo-watch   # one-time
make dev-infra              # PostgreSQL (5432), Redis (6379), NATS (4222) only
make backend-watch          # cargo watch -x 'run --bin agentforge-server'
npm run dev                 # frontend, separate terminal
```

`make backend-watch` recompiles and reruns `agentforge-server` on every save.
Point the server's `DATABASE_URL` / `REDIS_URL` / `NATS_URL` at the
`dev-infra` services on `localhost` (the ports above).

What is already hot — no rebuild needed:

- **Frontend:** `npm run dev` (Vite) is live-reload and proxies `/api` + `/ws`
  to the local server; frontend changes never rebuild the backend.
- **Configuration and feature flags:** the server is fully env-driven, so
  flipping a flag (for example `PRESENCE_REDIS_ENABLED`) or rotating config
  needs only a server restart — never a rebuild.

For an already-deployed external-profile stack, redeploy a single backend
service with `make deploy-server` / `make deploy-orchestrator` instead of
rebuilding the whole stack (see `docs/guides/deployment.md`).

## Repository Boundaries

| Path                                           | Status | Notes                                                                      |
| ---------------------------------------------- | ------ | -------------------------------------------------------------------------- |
| `rust/`                                        | Active | Backend workspace                                                          |
| `src/` and `shared/`                           | Active | Frontend and shared contracts                                              |
| `docker/`                                      | Active | Compose, Dockerfiles, deployment helpers                                   |
| `tests/unit`, `tests/integration`, `tests/e2e` | Active | Validation suites                                                          |
| `hooks/`                                       | Active | Event relay hook (container → sidecar via UDS)                             |
| `rust/bins/buildx-plugin/`                     | Active | Rust helper for intercepting `docker buildx build` inside agent containers |

## Validation Expectations

Run the union of the checks for every area you touched.

| Change Scope                  | Minimum Validation                                                                                                              |
| ----------------------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| Documentation only            | `git diff --check`                                                                                                              |
| Frontend / shared / scripts   | `npm run lint`, `npm run format:check`, `npm run typecheck`, `npm run test:unit`                                                |
| Rust code                     | `cd rust && cargo fmt --all --check`, `cd rust && cargo clippy --workspace -- -D warnings`, `cd rust && cargo test --workspace` |
| Platform protobuf definitions | [Platform gRPC contract test](docs/agents/workflow.md#validation) with `protoc` installed                                       |

If a change spans multiple areas, run the combined matrix before pushing.

Test sources are type-checked too. `npm run typecheck:tests` checks every `.ts` and `.tsx` file under `tests/` (unit, integration, support and Playwright specs) against the current application types, using `tsconfig.tests.json`; the required Typecheck (Client) job runs it after `npm run typecheck`. Script modules that tests import get types inferred from their code and JSDoc, but the scripts themselves are not checked. When a type gains a required field, update the shared fixture builder (for example `tests/support/builders/task-summary.ts`) instead of casting. Use `@ts-expect-error` only where a test deliberately passes an invalid shape to exercise a runtime guard, one per case with a one-line reason; do not use `@ts-ignore`, `as any` or `as unknown as` to silence the check.

For npm dependency updates, run `npm audit --audit-level=high` from the repository root with access to the configured registry. The required Dependency Audit check fails on high or critical findings or if npm cannot complete the audit. Lower-severity findings remain visible in the report.

### Deploy-release PostgreSQL tests

The required **Integration Tests** job runs the deploy-release suite against a disposable PostgreSQL 18 service on the job's Docker network.
The job requires at least 13 passing cases and fails if any case in the suite is skipped.
The `junit-integration-report` artifact contains the results.

Local runs of `npm run test:integration` skip this suite unless you supply its PostgreSQL settings.
For a local run, use Bash with Docker and Node.js 24 from the repository root.
Run `npm ci` before the first run.
Run one copy of this suite at a time per Docker daemon because the SQL helpers use fixed names.
Use a fresh server because the suite creates and deletes test databases.

```bash
(
  set -e
  network="$(docker network create --internal "rehearsal-1319-$$-$RANDOM")"
  pg_id=''
  trap 'if [ -n "$pg_id" ]; then docker rm -f "$pg_id" >/dev/null; fi; docker network rm "$network" >/dev/null' EXIT
  pw="$(node -p "require('node:crypto').randomBytes(18).toString('hex')")"
  pg_id="$(docker run -d --rm --network "$network" --network-alias postgres \
    --tmpfs /var/lib/postgresql -e POSTGRES_PASSWORD="$pw" postgres:18-alpine)"
  for _ in {1..30}; do
    if docker exec "$pg_id" pg_isready -q -h 127.0.0.1 -U postgres; then
      break
    fi
    sleep 1
  done
  docker exec "$pg_id" pg_isready -h 127.0.0.1 -U postgres
  FORGE_DEPLOY_IT_NETWORK="$network" FORGE_DEPLOY_IT_PGHOST=postgres \
    FORGE_DEPLOY_IT_PGPASSWORD="$pw" npm run test:integration -- tests/integration/deploy-release-pg.test.ts
)
```

The disposable server has no published ports.
Expect every case in `deploy-release-pg.test.ts` to pass.

### Deploy release tests

With npm dependencies installed, run the first-deploy and bind-address cases
together to exercise their loopback listeners in the same Vitest run.

```sh
npx vitest run --config tests/vitest.config.ts --project unit --maxWorkers=2 \
  tests/unit/shared/deploy-release-firstdeploy.test.ts \
  tests/unit/shared/deploy-release.test.ts \
  -t 'first live deploy through the real executor|a release that moved BIND_ADDRESS'
```

### Deletion PRs

A PR that deletes code must show it broke nothing. In practice that means:

- Test names stay the same, except the deleted code's own tests. Compare the test lists before and after, and name every removed test in the PR.
- The coverage floors in `tests/vitest.config.ts` still hold (`npm run test:coverage`).
- Any change to the route inventory is listed explicitly in the PR. The route inventory test arrives with the Rust part of #1403.
- `npm run protocol:contract` and `npm run metrics:contract` are green (both run inside `npm run lint`).
- The E2E Smoke CI job is green.

To find candidates and measure the result:

```bash
# Unused files, exports, types and dependencies in the TypeScript code
npm run unused:report

# Fails only on findings that are not in knip-baseline.json
npm run unused:check

# After removing unused code, shrink the baseline in the same PR
node scripts/check-unused-baseline.mjs --write

# Lines by area (Rust, frontend, tests, generated, docs, ...) as a markdown table
npm run size:ledger

# Unused Rust dependencies (needs cargo-machete 0.10.1)
node scripts/report-rust-unused-deps.mjs --check
```

CI runs both scanners once in the required **Dependency Audit** job.
Download `knip.txt` and `cargo-machete.txt` from the `unused-code-reports` artifact.
New findings, scanner errors, and configuration errors fail the job.
Findings already listed in a baseline and findings that have disappeared allow the check to pass.
For the local Rust command, see the [Rust dependency report](rust/README.md#unused-rust-dependency-report).

How the unused-code tools behave:

- `unused:report` exits 0 whatever it finds, but still exits non-zero when knip itself fails (for example a broken `knip.json`).
- Member findings include the parent name so two enums can have distinct unused members with the same spelling.
- `--write` only shrinks the baseline: it drops findings knip no longer reports and never adds new ones, so refreshing cannot hide a regression. To accept a new finding, add its line to `knip-baseline.json` by hand in a reviewed PR.
- For Rust, remove resolved rows from `rust/unused-dependencies-baseline.tsv` in the same PR. Add exceptions only after review.
- The `ignoreBinaries` entries in `knip.json` cover system tools (`flock`, `shellcheck`, `make`, and `cargo-machete`). The Rust dependency report invokes the pinned `cargo-machete` executable separately from npm.

Paste the size ledger from before and after the change into the PR description.

### Property tests

Randomized Rust property tests use `proptest` and run 256 cases each in the normal test suite.
For a deeper local run, set `PROPTEST_CASES`, for example `cd rust && PROPTEST_CASES=4096 cargo test -p agentforge-jobs prop_`.
Name each property `prop_<class>_<statement>`, for example `prop_parsing_bounds_replay_window_matches_wide_arithmetic`.
Keep input strategies next to the property until a second crate needs them.
When a property fails, proptest writes the shrunk failing input to the crate's `proptest-regressions/` directory.
Commit that file with the fix, so that later runs replay the failing input first.

### Fix ledger

The fix ledger (`tests/property/fix-ledger.json`) classifies commits selected by
the subject rule below and by review. It shows which recorded behavioural fixes
have a verified property and where the evidence is still missing.

The ledger automatically includes a commit when its subject line contains a word starting with
`fix` (such as `fix`, `fixes` or `fixture`) or contains `bug` anywhere (such as
`debug`), in any letter case.
The ledger must hold exactly one row for every such commit in the full history
of its `cutoff` commit (all ancestors, merges included).

A pre-cutoff fix with a different title can have a row when `curated` also lists its full SHA and an evidence reason.
The reason identifies the defect and the correction in that commit.
The check rejects duplicate curated SHAs, title-matched SHAs, and SHAs outside the cutoff ancestry.
The report counts title-matched and curated entries separately.

Prerequisite: a full (non-shallow) git clone and Node.

- See the table and per-class counts: `node scripts/fix-ledger.mjs`
- Validate the file: `npm run fix-ledger:check`. Success prints
  `fix-ledger: ok (<n> entries)`. A shallow clone prints "skipped: shallow clone"
  and exits 0 without checking.

This check is a local command, not a CI gate. CI only runs the checker's unit
tests through `npm run test:unit`.

To add rows for newer fixes, update the ledger in one change:

1. Set `cutoff` to the full sha of the current `main` commit
   (`git rev-parse origin/main`). It must be a 40-character sha that is an
   ancestor of your branch.
2. Add a row for every fix commit between the old and the new cutoff. List them
   with `git log --format='%H %s' <old-cutoff>..<new-cutoff>` and keep the ones
   that match the subject rule above. Add any verified title exceptions to `curated`.
3. Key each row by the full commit sha. Set `class` to one of the ids in the
   file's `classes` map. If the commit does not change shipped behaviour, set
   `class` to `null` and `reason` to one of
   `docs|ci|build|deps|infra|test-only|ui-copy|revert|not-a-fix`.
4. Leave `property` as `null` until a property test exists. Its name must match
   `prop_[a-z0-9_]+`, for example `prop_parsing_bounds_rejects_oversize`, and it
   must be a runnable test: a Rust `fn prop_parsing_bounds_rejects_oversize(`
   under `#[test]`, `#[tokio::test]` or `#[sqlx::test]` (or inside
   `proptest! { }`) and not `#[ignore]`, or a TypeScript `it(` / `test(` call
   whose title is exactly `'prop_parsing_bounds_rejects_oversize'` (not `.skip`
   or `.todo`).
5. Run `npm run fix-ledger:check` until it prints `fix-ledger: ok`.

For a new behavioural fix, state the property in the PR and add a runnable test
that exercises it. Run the same test with the fix reverted and with the fix
applied. Record the command and both results in the PR, including the failing
assertion or counterexample. Say which cases the property covers and leave the
ledger mapping empty when that evidence does not cover the recorded defect.

#### Model contracts

The #971 tests check the Rust vision gate and TypeScript upload affordance
across sampled provider and model names, ASCII casing, and whitespace. The #988
property checks the Gemini Container CLI arguments for a default or selected
model with zero, one, or two workspace images.

#### Late writes after Agent deletion

Set `DATABASE_URL` to a disposable PostgreSQL instance where the test user
can create databases. From the repository root, run the property for #912.

```bash
cd rust
cargo test --locked -p agentforge-api --test org_fk_guards_test \
  prop_agent_retirement_rejects_late_events_and_registrations -- --exact
```

Expect one passing test. It deletes either of two Agents in one organization.
After deletion, a late event and a Participant registration for the deleted
Agent must both return `NotFound`. The test checks the surviving Agent's ID,
event and registration in both orders.

On `1efc5154`, both writes returned internal database errors. The same test
passed on `ae8e474f`. This checks sequential writes in one organization.
It leaves concurrent deletion and cross-organization behavior untested.

#### WAL drain replay

Start a fresh, disposable JetStream broker with no streams. Use the broker
startup commands in the [local JetStream setup](rust/README.md#jetstream-integration-tests).
Set `NATS_TEST_URL` to the new broker's URL.

From the repository root, run the property before any suite that creates the
`EVENTS` stream. Its capture subject overlaps the `EVENTS` subject filter.

```bash
cd rust
cargo test --locked -p agentforge-sidecar --features nats-test \
  unix_socket_listener::tests::prop_idempotency_dedup_wal_drain_defers_live_records -- --exact
```

Expect one passing test. The test removes its capture stream on success.
If the test fails, start a fresh disposable broker before you retry.

The test checks the event IDs stored by JetStream for all 16 splits of four WAL
records into recent and recovered records. It drains once within the recent
records' live confirmation window, ages the deferred records, and drains twice
more to check recovery and repeat drain.

To reproduce the historical comparison, apply the sidecar test and its Cargo
feature to `8b85c327d19bcc8a52c1f3124d53b329fb84dbd9` and its parent
`04cd8ed3df7a717fd51c571487d47291736af847` in separate worktrees. Set
`CARGO_TARGET_DIR` to a different directory in each worktree. Run the same command
in both. The fixed revision passes. On the parent, when only record `0` is
recent, the first drain publishes `["0", "1", "2", "3"]`. The expected IDs are
`["1", "2", "3"]`.

#### Feedback writes with missing targets

Set `DATABASE_URL` to a disposable PostgreSQL 18 instance.
Use a role that can create and drop SQLx test databases.
Run this command from the repository root.

```bash
cd rust
cargo test --locked -p agentforge-api --test tenant_predicate_writes_test \
  prop_error_classification_feedback_requires_existing_run_and_item -- --exact
```

Expect one passing test. The test covers eight combinations of item type, run presence, and item presence in one organization.
If a target is missing, the write must return `Forbidden` and leave every feedback row unchanged.
A repeated valid write must preserve the row ID and contents except for `updated_at`.

For the historical comparison, use separate worktrees at `d8549550` and `890dc3ab`.

1. Copy the same property and its fixtures into `rust/crates/api/tests/feedback_matrix_replay.rs` in both worktrees.
2. Include the imports and the `Tenant` type with `ws` and `proof`.
3. Include the helpers `exec`, `seed_tenant`, `seed_memory`, `seed_skill`, `seed_run`, `upsert_feedback`, and `feedback_state`.
4. From each worktree root, run the command above with `--test feedback_matrix_replay` in place of `--test tenant_predicate_writes_test`.

On the parent revision, the write inserts a feedback row for an existing run and a missing memory item.
The test passes on the fixed revision.
This comparison covers missing targets in #1368. The tenant isolation entry in the fix ledger stays open.

## Regenerate TypeScript Platform Bindings

Forge no longer tracks TypeScript bindings under `shared/generated/platform/`.
If your project imports these files directly from Git, generate a local copy.
The platform protobuf definitions are in `rust/crates/platform/proto/`.

Install Node.js 24, `protoc` 3.21.12, and GNU `sed`.
Use a checkout that includes the revision below.
Run these commands from the repository root.
The commands use the previous generator and its locked dependencies in a temporary directory.
They also restore the hand-maintained `index.ts` export file.

```bash
revision=6f3c05e67cc7221c4d961f94062190621a8d463d
bindings_dir=$(mktemp -d)
git archive "$revision" package.json package-lock.json .prettierrc \
  shared/generated/platform/index.ts | tar -xf - -C "$bindings_dir"
mkdir -p "$bindings_dir/rust/crates/platform"
cp -R rust/crates/platform/proto "$bindings_dir/rust/crates/platform/"
(
  cd "$bindings_dir" &&
  npm ci --ignore-scripts &&
  npm run proto:gen
)
```

Copy the files from `$bindings_dir/shared/generated/platform/` into your project.
Use the runtime dependency versions from the archived lockfile, `@bufbuild/protobuf` 2.15.0 and `@grpc/grpc-js` 1.14.7.

## Branches and Commits

- Use descriptive branches such as `feat/rust-workflow-runtime`, `fix/orchestrator-health`, or `docs/runtime-guides`.
- Follow Conventional Commits, for example `feat(orchestrator): start temporal worker in live mode`.
- Keep commits reviewable. Separate functional changes, refactors, and documentation sweeps when possible.

## Pull Request Standard

For new product capabilities, name the workflow outcome and relevant
[roadmap](ROADMAP.md) priority. Reuse the current task/run/evidence and runtime
boundaries. Platform expansion needs a demonstrated workflow blocker or an
explicitly reviewed requirement; a new feature alone is not adoption evidence.

Keep planned, implemented, runtime-verified and adopted status distinct. Link
implementation PRs and reproducible validation; record measured product outcomes
using the [Product Validation Guide](docs/guides/product-validation.md), with
private pilot data kept outside the public repository.

Every PR should include:

- a short summary of the user or operator impact,
- the concrete validation commands that were run,
- screenshots or API examples when UI or contract behavior changes,
- migration, environment, or rollout notes when runtime behavior changes,
- documentation updates for any changed API, runtime, deployment path, or contributor workflow.

### Low-token PR status checks

Do not repeatedly refresh PR, MR, or CI status inside an agent chat. Use one
compact snapshot first.

For GitHub pull requests:

```bash
npm run pr:summary
```

For GitLab merge requests or pipelines, use one `glab` snapshot with the fields
needed for `ACTION`, `WAIT`, or `DONE`; do not use watch mode from chat.

Read the buckets this way:

- `ACTION`: fix the listed PRs or checks now.
- `WAIT`: stop checking in chat; review, CI, or the merge queue is still
  working. Reuse `npm run pr:summary:local` if you only need to show the last
  saved snapshot.
- `DONE`: no action is needed for that PR or MR.

For an external monitor, schedule the low-noise command instead of asking an
agent to watch a loop:

```bash
npm run pr:summary:monitor
```

That command reuses the local snapshot for 1 hour when it runs too soon and
exits with an alert only when a PR needs action. See
[docs/guides/pr-status-summary.md](docs/guides/pr-status-summary.md) for the
refresh rules and emergency one-time override.
Do not lower the repeat-read guard below 60 seconds or put the emergency
override in scripts, aliases, scheduled jobs, or agent instructions. Do not
lower the monitor cache below 1 hour in scheduled jobs.

### Merge requirements

For a normal manual merge, get one approving review from a human.
Use a squash merge through the PR.
The `main` ruleset has no bypass actors.
It enforces the PR requirement and all current required status checks.
It blocks force pushes and deletion of `main`.
The `main-review` ruleset requires one approval by default.
It permits repository admins to waive that approval through a PR.

A maintainer can delegate review and merge for a named PR or group of PRs.
Eligible PRs in that scope need no further approval from the maintainer.
Use this path for ready, open PRs from this repository to `main`.
Exclude PRs in a merge queue or with auto-merge enabled.
Exclude PRs with extra review requirements or outstanding review blockers.

A verifier agent that did not write the patch audits it outside the writer's context.
The verifier runs validation of the affected behavior against the target base.
A delegated merge requires a `PASS` or `PASS+NOTES` verdict from the verifier.
The verdict identifies the verifier, PR, full base and head SHAs, patch ID, evidence, and limits.
The primary agent reviews the evidence and posts a countersign for that verdict before merge.

The primary agent can post the verifier's attributed verdict on the PR before countersigning.
GitHub counts only an eligible review as approval.
Self-approval is prohibited.
Passing CI cannot replace independent verification.

If the single approval is the only blocker, a delegated repository admin may waive it.
In an emergency with no eligible reviewer, a repository admin may use the emergency waiver.
Follow the [merge runbook](docs/runbooks/break-glass-merge.md) for both waivers and normal merges.

The independent verification step follows the [pstack shipping playbook](https://github.com/cursor/plugins/blob/aa9d1dfec8a1e0a24e6cd71fb4f85d8ce66e75cb/pstack/skills/poteto-mode/playbooks/shipping.md).

## User Experience Standard

Build and document features for first-time users, not only professional
engineers.

- The first path in UI and docs should be the shortest safe path.
- Prerequisites must appear before commands or configuration fields.
- Each workflow should say what success looks like and what to do next.
- Advanced internals belong in a later section, runbook, or validation block.
- Error messages should explain the failed action, why it matters, and the next
  action the user can take.
- Avoid exposing implementation-only terms when a product term exists in the
  glossary.

For UI changes, PRs should include a screenshot or a concise description of the
operator path that was tested. For CLI changes, include the command used, the
target platform, and the expected success output.

The browser copy guard runs with `npm run beginner:ux:copy`. Add line rules in
`LINE_RULES` in `scripts/check-beginner-ux-copy.mjs`, which reports them in
declaration order when multiple rules match a line. Use `fileSuffixes` and
`patterns` when the shared parser-line exclusion applies. Use a `matches`
predicate for rules that need exact paths or nearby lines. Test changed rules
in `tests/unit/shared/check-beginner-ux-copy.test.ts`.

Use `acceptsCopy` for fixtures that should pass and `flagsCopy` for fixtures with
expected diagnostics. Keep the source text and the expected matching mode in
each case. Run `npm run test:unit -- tests/unit/shared/check-beginner-ux-copy.test.ts`
to exercise all 633 cases. Three cases cover the seven recorded mutations.

## CLI Platform Standard

The Platform CLI and local sidecar are supported product surfaces. Changes to
`rust/bins/cli`, `rust/crates/cli`, `rust/bins/sidecar`, release packaging, or
Host CLI enrollment must preserve the multi-platform policy in
[`docs/guides/cli-platform-support.md`](docs/guides/cli-platform-support.md).

CLI-related PRs should state support for:

- Linux x86_64 and ARM64,
- macOS Apple Silicon and Intel,
- Windows x86_64,
- Windows ARM64 when the release pipeline has a validated runner and signer.

If a platform cannot be validated in the PR, document it as unverified rather
than implying support. Public release artifacts should include checksums,
signature or provenance instructions, and a smoke test for `agentforge --help`
and `agentforge-sidecar --help`.

## Documentation Policy

Documentation is English-first. Public docs, repository guides, examples, and
operator-facing runbooks should use English as the source text. Add translated
notes only as secondary material when they are necessary for a specific
audience.

Update docs in the same PR when you change:

- default runtime ownership,
- API or workflow contracts,
- Compose profiles or deployment topology,
- contributor setup or validation commands,
- environment variables or operational runbooks.

At minimum, runtime and deployment changes usually require updates to `README.md`, `docs/architecture/overview.md`, and the relevant guide under `docs/guides/`.
CLI and local-agent changes require updates to
`docs/guides/cli-platform-support.md` or
`docs/runbooks/host-cli-agent-enrollment.md` when user-facing behavior changes.

## Security and Secrets

- Never commit live credentials, tokens, or production hostnames.
- Use placeholder values in examples.
- Treat internal tokens such as `MCP_TOKEN` and `ORCHESTRATOR_INTERNAL_TOKEN` as secrets.
- If a change affects auth, workspace isolation, or container boundaries, call that out explicitly in the PR.
