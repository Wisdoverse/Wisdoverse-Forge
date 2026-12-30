# App-shell first-load measurement

This measurement records verified app-shell readiness on `/tasks`. Readiness
requires both the shell commit and server authentication to complete. It uses a fixed
desktop profile. It does not measure task-data completion, Largest Contentful
Paint (LCP), or real-user crash-free sessions.

## Before you start

Meet each prerequisite before you run the measurement:

- Serve the current production frontend at the target origin.
- Install Node.js 24.15.0 or later and npm.
- Install dependencies with `npm ci` from the repository root.
- Install Chromium with `npx playwright install chromium`.
- Use Playwright's installed Chromium by default. See the [Playwright configuration](../../tests/e2e/playwright.config.ts).
- Use a valid private auth state for the existing `dev@example.com` account.
- Match the auth-state origin to `BASE_URL`, including scheme, host, and port.
- Match every auth cookie domain to the target hostname.

On Unix, set the auth-state file mode to `0600`. The auth state must not expire
or redirect to login during the run. Do not create a throwaway account. Do not
copy or edit the auth-state contents. Do not print auth state, tokens,
passwords, or browser storage.

Build the production frontend locally. Start the preview server in the same terminal:

```sh
npm run build
npm run preview -- --host 127.0.0.1
```

Vite serves the build at `http://127.0.0.1:4173` by default. Use a valid auth
state for this exact origin. You can use another production target if its
origin matches the auth state.

Set the target origin and private auth-state path. Replace both placeholders:

```sh
export BASE_URL='https://staging.example.com'
export E2E_STORAGE_STATE='/path/to/private-auth-state.json'
```

In Windows PowerShell, replace both placeholders with paths and the exact
target origin:

```powershell
$env:BASE_URL = 'https://staging.example.com'
$env:E2E_STORAGE_STATE = 'C:\path\to\private-auth-state.json'
npm run measure:app-shell
```

Set `CHROMIUM_PATH` only to override the Playwright browser binary. It does not
select a config file:

```sh
export CHROMIUM_PATH='/path/to/chromium'
```

## Run the measurement

For command help, run `npm run measure:app-shell -- --help`.

Run the command from the repository root:

```sh
npm run measure:app-shell
```

The command opens 20 fresh browser contexts. It disables cache and service
workers. It uses a 1440 by 900 viewport, 10 Mbps download, 1 Mbps upload, 40 ms
minimum request-to-header latency, and 4x CPU slowdown. It uses the Chrome
DevTools Protocol. See the official [Network](https://chromedevtools.github.io/devtools-protocol/tot/Network/)
and [Emulation](https://chromedevtools.github.io/devtools-protocol/tot/Emulation/)
domain references.

Each sample starts at `Performance.timeOrigin` for the `/tasks` document
navigation. The first shell mark is `forge:app-shell-commit`. The sample ends
at the later of that mark's `startTime` and the authenticated `/api/v1/me`
resource timing entry's `responseEnd`. This measures verified app-shell
readiness. Context creation, browser configuration, and auth preparation occur
before navigation and outside the timed interval.

Each sample must also receive an authenticated identity response. The harness
accepts only `GET /api/v1/me` from the exact target origin, including scheme,
hostname, and port. The response must have a successful HTTP status and JSON
`ok: true`. A missing response or Resource Timing entry makes the sample fail.
The harness does not log the response or credentials.

The output records the host platform, CPU model, browser version, profile,
samples, failed attempts, and p75. Keep the output private. The command must
not print auth state or credentials.

## Read the result

The command reports `PASS`, `FAIL`, or `NOT_RUN`.

- `PASS` requires exactly 20 valid samples, zero failed attempts, and p75 below
  3,500 ms.
- `FAIL` means a sample failed, the cohort is incomplete, or p75 is 3,500 ms or
  higher.
- `NOT_RUN` means required input, the private auth-state file, or the browser
  prerequisite is missing or invalid before sampling starts.

After sampling starts, an unreachable target, a rejected `/api/v1/me` response,
a login redirect, a timeout, a missing shell mark, or a missing Resource Timing
entry causes `FAIL`. The harness reports `expected` and `attempted` counts.
Attempted can be less than 20. Do not
claim 20 completed samples unless the output has 20 valid samples. Keep failed
attempts in the count. Do not remove failed samples to calculate p75. Empty or
incomplete cohorts cannot pass.

After `PASS`, record the output with the tested revision and reference profile.
Use this result only for the documented browser benchmark. It does not prove
production latency or physical-device performance. It does not measure the
99.5% real-user crash-free objective. Measure that objective separately.

For `NOT_RUN`, restore a valid auth state for the exact target origin or fix the
missing prerequisite. For `FAIL`, use the output's fixed `issue` code to find
the failed stage. Fix that issue. Run the full 20-context cohort again.

## Modal regression checks

Use Node.js 24 or later and install the locked dependencies with `npm ci`.
From the repository root, run these checks for task titles and AI service loading.

```sh
npm run test:unit -- tests/unit/app/TaskFormModal.test.tsx -t prop_ui_state_task_title_is_required_and_trimmed_on_submit
npm run test:unit -- tests/unit/app/CreateAgentModal.test.tsx -t prop_ui_state_agent_modal_loads_providers_once_per_open
```

Each command should report one passing test. For #597 the task check verifies
that submission trims ASCII and Unicode padding. Blank titles show an alert
and never submit. The provider check covers opening with a populated, loading,
or empty store, including empty completion and reopening. When loading
succeeds, the configured service is available for a simple chat agent.

For the [#1411 fixture cleanup](https://github.com/Wisdoverse/Wisdoverse-Forge/issues/1411),
run the first-run checklist and Agent creation suites together.

```sh
npm run test:unit -- tests/unit/app/GettingStartedView.test.tsx tests/unit/app/CreateAgentModal.test.tsx
```

Expect 61 passing cases. The suites cover checklist progress and Agent setup,
including provider loading on reopen and validation of names and models.

## Task start and Agents layout regression checks

Use Node.js 24 and install the locked dependencies with `npm ci`. From the
repository root, run the focused cases with mocked task API responses and a
fixture feed.

```sh
npm run test:unit -- tests/unit/app/AppLayout.test.tsx -t prop_state_machine_unassigned_task_start
npm run test:unit -- tests/unit/app/AgentListView.test.tsx tests/unit/app/RightPanel.test.tsx -t 'prop_other_behavioural_inline_agent_setup|keeps the activity header outside the feed scroll container'
```

The first command should report four passing tests. Creating an unassigned
backlog task requests a start once. A successful response puts the returned
task in Working. If the request fails or returns no task, the original task
stays in Not sent yet. The confirmation tells the user to move it to Waiting
to start to retry.

The second command should report three passing tests. Setup opens inside the
Agents section and closes again with an empty list or one Agent. The live task
updates header stays outside the feed's scroll container. These unit checks
cover DOM grouping and the classes that assign overflow ownership.

From the repository root, run the TaskCard suite.

```sh
npm run test:unit -- tests/unit/app/TaskCard.test.tsx
```

Expect 42 passing cases. They cover task status, assignment, queue estimates,
recovery guidance, results, and card actions. Keep task overrides shallow so
each case controls the complete value of any nested field it changes.

## Theme, invoices, and Inbox regression checks

Use Node.js 24 or later and install the locked dependencies with `npm ci`.
From the repository root, run the three focused properties.

```sh
npm run test:unit -- tests/unit/app/ThemeProvider.test.tsx -t prop_ui_state_theme_preference_and_document_stay_in_sync
npm run test:unit -- tests/unit/app/BillingBeginnerGuidance.test.tsx -t prop_ui_state_invoice_guidance_follows_each_row_status
npm run test:unit -- tests/unit/app/InboxView.test.tsx -t prop_ui_state_empty_inbox_keeps_retry_available_until_updates_load
```

Each command should report one passing test.

- #2 checks the theme provider when there is no prepaint attribute. The
  displayed theme, document attribute, dark class, color scheme, and stored
  preference agree through mount, system changes, and manual selection.
- #448 checks that each of the five invoice statuses gives the appropriate
  payment guidance in its own row, including when a displayed invoice changes
  status.
- #449 checks an initially empty Inbox after one or two saved-update failures.
  The alert offers a retry after every failure. A successful retry shows the
  saved update and clears the alert.

## Navigation request order

For `selectOrg`, only the latest call starts project requests or publishes
teams, projects, and errors after its asynchronous work. A reset invalidates
pending `selectOrg` calls. Selecting the same organization starts a new call.

The navigation store property test enumerates all six completion orders for
three selections in the sequence A, B, A. It checks team results and project
results separately. It also checks reset and failure cases with controlled
promises. Run this command from the repository root.

```sh
npm run test:unit -- tests/unit/app/navigation.store.test.ts -t prop_concurrency_timing_only_latest_org_selection_can_publish_navigation
```

With four teams in each of two stale results, the fixture reduces project
requests from nine to one. The current selection supplies the one remaining request.
The guard discards late results from requests that already started.

## Project loading and creation

The Projects page keeps available rows visible when one team's project list
fails and explains that some projects may be missing. After a successful
create, it refreshes the workspace navigation before selecting the new project.

```sh
npm run test:unit -- tests/unit/app/WorkspaceSettingsEmptyStates.test.tsx -t 'prop_ui_state_partial_project_load|prop_ui_state_created_project_becomes_active'
```

## Context feedback while saving

The selected feedback choice keeps its accessible name while saving. If the
save fails, the controls re-enable and show the previously saved choice.

```sh
npm run test:unit -- tests/unit/components/FeedbackControls.test.tsx -t prop_ui_state_feedback_choice_pending
```

## Where agents work regression check

With Node.js 24.15.0 or later, install the locked dependencies with `npm ci`.
Run the suite from the repository root.

```sh
npm run test:unit -- tests/unit/app/RuntimeSection.test.tsx
```

Expect 16 passing tests. The missing setup test verifies that the guidance
remains visible in the readiness section after **Check again** appears there.

## Reopening the command palette

A close event queued before reopening leaves the open palette and its focused
search field in place. A close event delivered while the dialog is closed still
reaches the parent. The unit test delivers both event types with the jsdom
dialog shim.

```sh
npm run test:unit -- tests/unit/app/CommandPalette.test.tsx -t prop_ui_state_palette_ignores_stale_close
```

## Focus after a maintenance revision update

When another operator adopts a revision, the panel removes the revision controls.
If either control had focus, focus moves to **Refresh evidence**.
React can remove the controls before it moves focus.
Resolve the simulated response inside `act` before asserting both results.

From the repository root, run the focused cases after `npm ci`.

```sh
npm run test:unit -- tests/unit/app/MaintenanceDelivery.test.tsx -t 'moves focus to Refresh evidence'
```

## Agent chat history request order

Switching Agents hides the previous history and error on the first rendered
update. Only the latest history request may publish results or change the
loading state, including when a user opens Agent A, switches to Agent B, and
returns to Agent A. Closing the chat invalidates pending reads.

The property runs the chat view and store through all six completion orders
for A → B → A, with both Provider and Container CLI Agents at A and B. Two
response patterns exercise stale successes and failures while the latest request
is pending and after it settles. The test checks the first render after switching,
the store and visible chat after each response, and the store after closing.
Run from the repository root.

```sh
npm run test:unit -- tests/unit/app/ChatView.test.tsx -t prop_ui_state_latest_agent_history_wins
```

The same 48 cases pass at the #1374 fix (`5d9aab1c`) and fail at its parent
(`4935596a`). For example, with two Provider Agents and completions in request
order, the parent briefly shows B's loaded history at the switch to A. When the
older A request fails, its error appears and A stops loading even though the
latest request is still pending. B's late response then appears in A's transcript.

## Clear chat request order

Start a clear in Agent A, then open Agent B while the request is pending.
Previously A's success emptied B's transcript, and A's failure displayed an
error in B. Now the clear only reports errors in the view that started it.
A successful clear invalidates older reads of that Agent's visible history.
Repeated clicks share one delete for the Agent. A new history load for that
Agent, including reopening it, waits for the pending delete before reading.
The clear keeps new local messages and the active reply. A read waiting for
that delete leaves overlapping local updates visible until the next ordinary load.

The store tests control success, failure, and read completion independently.
They cover loaded and loading destinations, reset, and switching A to B to A.
The server can process a send on either side of a delete. A later history
load shows what persisted. Until then the store keeps the local transcript
when a read cannot match optimistic prompts to persisted rows by ID.

```sh
npm run test:unit -- tests/unit/app/chat.store-errors.test.ts
```

## Browser task requests and session refresh

An initialized browser client loads the task list directly when the request
succeeds. If the task request returns 401 and the session refresh succeeds,
the client retries the same filtered request once with the refreshed session.
The shared fetch adapter also preserves caller headers and request options.

Run from the repository root with Node.js 24 and dependencies installed via
`npm ci`. The tests use mock transports and synthetic sessions.

```sh
npm run test:unit -- tests/unit/app/legacy-api.test.ts -t 'prop_concurrency_timing_task_list_recovers_once_after_refresh|prop_ui_state_session_headers_follow_refresh'
```

## Browser WebSocket recovery

On an open connection, an unchanged session keeps the socket open. A refreshed
access token replaces it, and signing out closes it without a replacement.
Live updates can pause even while the socket stays open. Terminal output can
still arrive, and the first ready frame after an outage registers one recovery.

With the same local setup, exercise provider behavior with synthetic socket
events and fake timers.

```sh
npm run test:unit -- tests/unit/app/WebSocketProvider.test.tsx -t 'prop_ui_state_socket_tracks_active_session|prop_ui_state_delivery_recovers_once_per_outage'
```

## Analytics, review, startup, and Admin navigation checks

Use Node.js 24 or later and install the locked dependencies with `npm ci`.
From the repository root, run these checks.

```sh
npm run test:unit -- tests/unit/app/AnalyticsEnablement.test.tsx -t prop_ui_state_analytics_enablement_loads_context_usage
npm run test:unit -- tests/unit/app/ReviewSnapshotPanel.test.tsx -t prop_ui_state_review_status_refreshes_the_snapshot_once
npm run test:unit -- tests/unit/app/AppStartupRecovery.test.tsx -t prop_ui_state_startup_provider_failure_offers_reload
npm run test:unit -- tests/unit/app/ErrorBoundary.test.tsx -t prop_ui_state_chunk_recovery_limits_reload_until_guard_reset
npm run test:unit -- tests/unit/app/SidebarNav.test.tsx -t prop_ui_state_admin_link_follows_platform_capability
```

Each command should report one passing test.

- #209 checks all three date ranges. Enabling context analytics loads and
  displays context usage without changing the selected range.
- #637 checks that a changed review status refreshes the snapshot and its check
  result. Updating unrelated task fields leaves the request count unchanged.
- #947 checks that a startup provider failure exposes a Reload button. Chunk
  recovery allows one automatic reload until the session guard is explicitly
  cleared.
- #499 tracks Admin link visibility in both sidebar layouts. The historical
  owner case remains visible when the account has platform Admin capability.
  Current link visibility follows that capability across organization roles.

## Registration verification address check

Use Node.js 24 or later and run `npm ci` from the repository root.

```sh
npm run test:unit -- tests/unit/app/AuthPage.test.ts -t prop_parsing_bounds_pending_email_is_one_text_node
```

Expect four passing cases. With mocked registration and resend, the pending view
displays the exact submitted address as one text node and uses the same address
when the user asks to send the verification email again.

## Browser copy guard timing

Use `patterns` for line rules that skip parser and guard lines. Add
`fileSuffixes` to limit a rule to particular files. Keep the rules in the
order in which readers should see the diagnostics.

Moving 15 rules to `patterns` cut calls to `isLikelyGuardOrParserLine` from
1,482,225 to 525,090 across 63,809 lines in 263 files. The checker shrank
from 5,701 to 5,625 lines. All 633 original cases kept the same ordered findings.

To repeat the measurement on Linux, use Node.js 24.23.0 and clean worktrees
for `a8323396` and this change. From each root, run
`time node scripts/check-beginner-ux-copy.mjs` once to warm up. Run 12 pairs
and alternate which revision goes first. Expect the success message and exit
code 0 every time. On a shared host, median wall time went from 3.837 seconds
(range 3.426–5.150) to 3.283 seconds (2.632–4.349). The change was faster in
11 pairs. The median reduction within pairs was 16.6%.

## Browser copy guard expectations

The copy guard suite went from 17,647 to 16,257 lines by collecting 412
expected diagnostics in 102 same-rule, same-file groups. A follow-up reduced
it to 15,070 lines by using `findingsAt` for 108 single-diagnostic arrays and
81 consecutive groups within mixed arrays. List line numbers in expected
order. Keep the fixture and the `exact` or `contains` comparison in each case.

The suite uses `findingsWithSamples` to list sample substrings for one
diagnostic type per array. Applying the helper to 37 arrays reduced the suite
from 15,070 to 14,500 lines.

Use `findingsWithLocations` when one rule reports findings across files.
Keep each expected path and line number explicit. Grouping 117 locations in
39 `contains` assertions reduced the suite from 14,500 to 14,153 lines.

With Node.js 24.15.0 or later, install dependencies with `npm ci`. Then run
this command from the repository root. The suite should report 633 passing cases.

```sh
npm run test:unit -- tests/unit/shared/check-beginner-ux-copy.test.ts
```

## FSD boundary checker assertions

The FSD suite went from 1,146 to 1,065 lines by sharing 24 single-error
assertions. All 65 cases passed on Node.js 24.23.0. Comparison with
`1cf259b8` confirmed identical case names, fixture files, inventory inputs,
checker reports, and assertion expectations. All 206 V8 execution counts
for the checker matched.

## Local validation (2026-10-10)

This result used source commit `238c172f217f4576c5a572c08603117aee53a5e0`.
It used a production client build, a real Rust HTTP API, and PostgreSQL.
The API used a synthetic authentication identity. This was not a production deployment.

The host ran Linux x64 on an AMD EPYC 7763 CPU. Chromium was `153.0.8010.12`.
The run used 20 new browser contexts at 1440 by 900 pixels. It limited
download to 10 Mbps and upload to 1 Mbps. It set the minimum RTT to 40 ms and
the CPU slowdown to 4x. It disabled the cache and blocked service workers.

All 20 samples were valid. The run had zero failed attempts. The p75 was
2,921 ms, below the 3,500 ms limit. This result passes the fixed local profile.
It does not prove production latency or the all-user crash-free target.

## Bundle size budget

The required Build Client job enforces the [absolute gzip budgets](../../scripts/bundle-budget.json).
On a pull request, it builds the merge commit and its first parent.
It fails if either the entry scripts or all JavaScript grow by more than 5%.
An increase of exactly 5% passes if the build meets the absolute budgets.
The [Bundle size workflow](../../.github/workflows/bundle-size.yml) posts the per-file size report.

Use the same Node.js 24 release for both builds.
In each checkout, install its dependencies with `npm ci`.
In each checkout, run `npm run build:client`.
From the merge commit checkout, replace the example path with the base build's `dist` directory.

```bash
npm run bundle:budget -- --base-dist /path/to/base/dist
```

The command prints the base and merge commit gzip sizes in bytes.
If it reports growth above the limit, reduce the affected JavaScript and rebuild.
If it reports an invalid baseline, rebuild the base checkout and use its `dist` directory.
For the absolute budgets alone, run `npm run bundle:budget` after the client build.
When raising an absolute budget, update `scripts/bundle-budget.json` in the same PR
and explain the increase in the PR description.

## Route chunk measurement (2026-12-01)

Forge loads the sign-in page, the setup checklist, and the task board with the
entry script. Other pages load when their routes open. The task form, the
list view, and the activity feed load on first use.

| JavaScript metric                                          |  Baseline | Route splitting | Change |
| ---------------------------------------------------------- | --------: | --------------: | -----: |
| Gzipped entry script                                       | 401,416 B |       186,032 B | −53.7% |
| Gzipped entry and module preloads                          | 495,386 B |       301,835 B | −39.1% |
| Gzipped scripts fetched on a cold signed-in `/tasks` visit | 495,386 B |       301,835 B | −39.1% |
| Script requests on the same visit                          |         5 |              10 |     +5 |
| All built JavaScript, gzipped                              | 777,254 B |       799,517 B |  +2.9% |

At the time, CI limited the gzipped entry to 200,000 B and all JavaScript to 800,600 B.
The final build measured 186,034 B for the entry and 799,502 B for all JavaScript.

The baseline came from the [main CI artifact](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/46686440039)
at source commit `6f3c05e6`. The candidate used `npm run build:client` with
Node.js 24.18.0. Byte counts use the bundle gate's Node.js gzip level 9.
The browser comparison used Chromium 145.0.7632.6 and the same loopback API
fixtures. Each build used a fresh context with the default board view.

The build groups icons and shared modules already reachable from the entry.
Three.js and xterm remain in their on-demand feature chunks.

The browser showed the loading message while the Analytics chunk was held.
The workspace navigation stayed visible. The page opened when the chunk arrived.
When the Billing chunk failed twice, Forge reloaded once. It then showed
its recovery controls inside the workspace.

To repeat the byte comparison, build both revisions with the same dependencies.
Record the script and module preload paths from each `dist/index.html`.
Open `/tasks` in a fresh browser context with service workers blocked.
Wait for a successful `GET /api/v1/me` and for the task board to appear.
Use the network log to list the JavaScript assets the browser fetched.
Compress each asset once with the parameters above.
Add the sizes of all fetched JavaScript assets.

### App-shell comparison on one CI runner

Both builds used the documented 20-context profile and the same Rust API,
PostgreSQL service, browser, and preview origin.
[CI comparison](https://github.com/Wisdoverse/Wisdoverse-Forge/actions/runs/46723731282).

| Build           | Source     | Valid samples | Failures |      p75 |
| --------------- | ---------- | ------------: | -------: | -------: |
| Baseline        | `6f3c05e6` |            20 |        0 | 1,204 ms |
| Route splitting | `ce13132f` |            20 |        0 |   851 ms |

App-shell p75 improved by 29.3%. The result meets the 25% F4 improvement target.
The tested merge checkout `ce13132f` had the same production build inputs as
the candidate branch at `a87957e5`.

To repeat the comparison, use the same runner, authentication setup, browser
version, and network profile for both revisions.

## Readiness and Agent restart regression checks

The readiness store presents the overall status and every dependency when
`/api/health` returns a structured 200 or 503. The test covers all 16
combinations of database, Redis, NATS, and Docker checks with database and NATS
required.

The Agent store test verifies that a start failure that requires sign-in keeps the
new Agent offline and links to the correct settings page.

A failed Agent restart refreshes the container ID before publishing its error.
The store test holds that refresh open and checks both a cleared and a
replacement ID. The panel test checks each pair of restart outcomes and the
reported counts for stopped, still running, and unconfirmed Agents.

With repository dependencies installed, run the three suites from the root.
Each suite should pass with its `prop_` test included.

```sh
npm run test:unit -- tests/unit/app/admin.store.test.ts tests/unit/app/agents.store.test.ts tests/unit/app/CliImagesPanel.test.tsx
```
