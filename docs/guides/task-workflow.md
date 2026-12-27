# Task Workflow Guide

This guide describes the current product workflow for turning setup into useful
agent work. It is written for operators and product reviewers who need to verify
the browser flow, not for backend-only API testing.

## Scope

The primary workflow is:

1. Prepare workspace routing.
2. Confirm runtime readiness.
3. Add a provider or Container CLI credential.
4. Create a task-capable agent.
5. Set up a place for new tasks in the selected project.
6. Create and assign a task.
7. Review execution, artifacts, evidence, and context.
8. Save reusable learning when completed work is durable.

## Prerequisites

- The Rust API is reachable on `:4003`.
- The browser app is reachable on `:4002` in development, or through the
  production frontend service.
- The user has an organization context and can create or select a team, project,
  task group, provider, and agent.
- Provider-backed agents need a tested provider in Settings -> Providers.
- Container CLI agents need a configured runtime image and a connected CLI
  credential or deployment-level fallback key.

## First-Run Checklist

Open `/start` after login. The checklist is the shortest path through the
product:

| Step                   | Route                                        | Expected result                                                                                     |
| ---------------------- | -------------------------------------------- | --------------------------------------------------------------------------------------------------- |
| Workspace              | Settings -> Projects                         | A team and project exist for task routing.                                                          |
| Runtime                | Settings -> Runtime                          | At least one runtime and one Container CLI option are available.                                    |
| Provider or credential | Settings -> Providers or Settings -> Runtime | Provider-backed agents have a tested provider, or Container CLI agents have a connected credential. |
| Agent                  | Agents                                       | A Project files or This computer agent exists. Simple chat agents remain Chat-only.                 |
| Place for new tasks    | Agents                                       | The selected project has a place where new tasks can wait.                                          |
| First task             | Tasks                                        | A task is created in the selected project task group.                                               |
| Review                 | Tasks -> task document                       | Brief, Result, Activity, Context, and Details show the task lifecycle.                              |
| Reusable learning      | Skills or Context                            | Completed work can be reviewed and drafted as a skill.                                              |

## Runtime Readiness

Use Settings -> Runtime before creating Container CLI agents. The page combines
signals from several backend surfaces:

- Runtime defaults from `GET /api/v1/settings/runtime`.
- CLI image metadata from the `cliToolDetails` response field.
- CLI credential state from `GET /api/v1/cli-auth-proxy/status`.
- Agent heartbeat state from `GET /api/v1/orchestration/participants`.

The readiness panel should show:

- Default runtime.
- CLI image/version reporting.
- Connected credential count.
- Latest heartbeat source.
- Remediation guidance when runtime settings, CLI images, credential state, or
  participant heartbeats are missing.

The Rust settings API reports each CLI tool as:

```json
{
  "cliTool": "claude",
  "image": "agentforge-agent:claude",
  "version": "claude",
  "imagePresent": false,
  "versionSource": "image-tag"
}
```

When Docker can inspect the image, `imagePresent` is true and `versionSource`
is either `docker-label` or `image-tag`.

## Task Creation And Assignment

Open Tasks after selecting a project. The board uses project-scoped task groups.
If no project or group exists, the empty state should point the user to the
owning setup action instead of requiring manual API work.

Before a task is created, the board shows assignment readiness:

- Available agents can take new work.
- Busy or offline agents are visible but disabled in the task form.
- If no online agent is available, a task can still be created and queued for
  later dispatch.

When the readiness response has no participant list, the Tasks board shows the
same setup guidance as an empty list. Open **Agents** to check which agents are
available before assigning work.

If the 3D Map is unavailable on the device, use its agent list to select an
agent. Switch to **Board** or **List** to continue reviewing tasks.

Task creation should capture the title, prompt body, project task group,
priority, and optional assigned agent. Tasks that require unavailable inputs or
approval may start blocked instead of immediately dispatching.

### Inspect an Agent task dispatch

When assignment starts a Container CLI Agent, save the `dispatchId` from the
assignment response. In the same organization, request
`GET /api/v1/tasks/<task-id>/dispatch` and compare the returned ID. The
orchestrator records `queued`, then `starting`, then `started` or `failed`.
A failed dispatch includes the error. If the Agent session was created before
the failure, the dispatch retains its session ID.

### Waiting For Other Tasks

Before creating dependent work, create its prerequisite tasks in the selected
task group. In the new task form, select **Wait for these tasks first** and pick
up to 10 prerequisites. Leave the Agent unassigned while the task must wait.

The task stays blocked until every selected prerequisite and any parent task
has completed. Approval does not bypass this wait. Failed, canceled, or missing
prerequisites keep dependent work blocked; resolve the prerequisite first. When
all prerequisites finish, ready work returns to the queue automatically. If
human approval or required inputs are also needed, satisfy those gates before
assigning an Agent.

If two prerequisite completions overlap, the task can stay blocked briefly
after both are listed as completed. The next dependency check moves it to the
queue once the committed results are visible. Refresh the board to confirm
that it is queued.

### Changing Task State

Move tasks between the backlog and queue before execution starts. Once an Agent
owns active execution, wait for its result or lease recovery; the board does not
offer manual cancel, complete, fail, or pause actions for that execution.

Open a failed or canceled task, or a task waiting for result verification. Check
its latest update, then choose **Retry task**. The retry API also accepts other
blocks marked retryable. If the task is waiting for required approval, approve or
cancel it first. Completed tasks stay closed.

Retry keeps the task ID, clears the previous assignment and resets progress.
When the retry finds no blockers, the task returns to **Backlog**. Queue it when
you want it to run. If it stays **Blocked**, address missing inputs first, then
required approval, then unfinished prerequisites. If the task changed while you
were retrying it, refresh the board and check its new state before trying again.

When an Agent finishes a run but its result misses the task’s verification
criteria, the run is recorded as completed. The task stays blocked for
verification and reports `task.blocked`. An operator can dispatch it again.
Automatic pickup waits for the hold to be resolved.

## Attaching Images To A Task

Some Container CLI agents can read images (screenshots, mockups, diagrams) as
part of an instruction. When the task is assigned to a vision-capable agent, the
task form shows an image attach control next to the prompt.

Prerequisites:

- Object storage (RustFS/S3) is configured for the deployment; uploaded images
  are stored there, not on the API host.
- The task is assigned to a **Container CLI** agent whose tool supports image
  input. Today that is Claude Code, Codex, and Gemini CLI. Provider+prompt (API)
  agents accept images directly in the instruction composer instead.
- Host CLI (local-process) agents cannot receive task images: their `/workspace`
  is on the operator's own machine, so the platform has nowhere to place the
  file. The task form hides the control for them, and the API rejects the upload
  if attempted.

Steps:

1. In the task form, pick a vision-capable Container CLI agent as the assignee.
   The image control appears once a supported agent is selected.
2. Attach up to 8 images (PNG, JPEG, WebP, or GIF). Each is validated and
   re-encoded to PNG on upload, which strips metadata and rejects malformed or
   oversized files.
3. Create the task as usual.

What success looks like: when the task dispatches, the platform copies the
images into the agent's workspace under `/workspace/.task-images/<task-id>/` and
passes them to the Container CLI. The agent can then reference the screenshot in
its reasoning. Nothing extra is needed in the prompt text.

Troubleshooting:

- No image control in the task form: the selected agent is not a vision-capable
  Container CLI agent, no agent is assigned yet, or the agent is still running an
  older build that predates image support (see the rolling-deploy note below).
- Upload rejected: the file is not a supported image type, is too large, or is
  not a real image. Re-export it as PNG and retry.
- "image tasks are only supported for container CLI agents": the assignee is a
  Host CLI or API agent. Reassign to a Container CLI agent.
- "agent's sidecar does not yet support instruction images": the agent is still
  running an older container image from before image support shipped. This is
  expected during a rolling upgrade — the platform refuses to run an image task
  without its images rather than silently dropping them. Roll or restart the
  agent onto the current image, then retry. The task form also hides the image
  control for such agents, so this only appears for tasks created before the
  agent was upgraded.

## Task Review

Open a task from the board to review the work. The task document shows:

- **Brief** and assignment guidance in the main document.
- **Result** files below the brief when output exists.
- **Activity** below the document, including execution attempts and lifecycle
  status.
- **Context** (when enabled) and **Details** in the right rail on wide screens.

Activity reads real execution attempts from:

```text
GET /api/v1/orchestration/tasks/{id}/runs
```

Use it to distinguish a queued task, a running attempt, a completed attempt, and
a failed retry path.

## Reusable Learning

When completed work reveals reusable guidance, open Context or Skills and keep
only durable steps. After publishing a skill, attach it to the agents that
should reuse it. The agent profile shows recent task activity and applied skill
counts so reviewers can confirm whether the agent is using that learning.

## Validation

For changes to this workflow, run checks by the changed surface:

```bash
npm run fsd:check
npm run lint
npm run format:check
npm run typecheck
npm run test:unit -- --run tests/unit/app/GettingStartedView.test.tsx tests/unit/app/BoardView.test.tsx tests/unit/app/TaskDocumentBody.test.tsx tests/unit/app/TaskDocumentPage.test.tsx tests/unit/app/AgentDetailView.test.tsx
```

To check which tasks leave a dependency hold, set `DATABASE_URL` to a disposable
PostgreSQL instance with a role that can create test databases. From the
repository root, run:

```bash
cd rust
cargo test --locked -p agentforge-jobs --lib prop_state_machine_dependency_release
```

Both cases check the queued child IDs and the rows that should stay on hold.
A completion releases ready children of that task. Reconciliation also recovers
ready children of other completed tasks.

For Rust API changes in runtime settings or orchestration task runs, also run:

```bash
cd rust
cargo test -p agentforge-api --lib routes::settings
cargo test -p agentforge-api --lib domain::orchestration
```

Workspace-wide Rust tests that touch SQLx test databases require `DATABASE_URL`
to be set.

To check the retry contract, use the repository Rust toolchain and set
`DATABASE_URL` to a disposable PostgreSQL instance. The database user needs
permission to create test databases. Run from the repository root.

```bash
cd rust
cargo test --locked -p agentforge-api --test orchestration_blocked_reasons_test 'retry::'
```

All retry contract tests should pass. The workspace Rust CI runs the same tests.
