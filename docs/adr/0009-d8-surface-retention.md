# ADR 0009 — D8 surface retention and retirement criteria

## Status

Accepted.

## Context

The D8 review considered the Rust orchestrator, the VS Code extension, and the
Workshop 3D task view for retirement. Repository code and documentation show
active contracts, but do not establish deployment use or zero users.

## Decision

### Retain the Rust orchestrator

Keep the orchestrator and its workflow API. It owns the Temporal runtime and
serves workflow operations, while the architecture also assigns it task,
review, team, metrics, and knowledge routes. Retire it only after supported
callers migrate and runtime evidence shows the replacement handles workflow
execution. [Architecture overview](../architecture/overview.md#L39), [workflow
runbook](../runbooks/runtime-validation.md#L1067-L1078), [orchestrator router](../../rust/crates/orchestrator/src/router.rs#L23-L33),
and [workflow routes](../../rust/crates/orchestrator/src/workflow/handler.rs#L21-L29).

### Keep the VS Code extension as a source preview

Keep the extension in source as an optional preview, without claiming a
supported packaged client. Its default server is `http://localhost:4003`, but
its task calls use `/api/v1/tasks`; the Rust API registers the corresponding
task contract at `/api/v1/orchestration/tasks`. Its WebSocket request is
`/ws/orchestrator`, while the Rust API exposes `/ws` and the orchestrator
exposes `/ws/events`. [Extension defaults](../../vscode-extension/src/config.ts#L12-L16),
[extension requests](../../vscode-extension/src/api/client.ts#L96-L142), [Rust API
task routes](../../rust/crates/api/src/routes/orchestration.rs#L640-L650), [API
router](../../rust/crates/api/src/router.rs#L122-L131), [extension WebSocket
path](../../vscode-extension/src/extension.ts#L367-L379), and [orchestrator
WebSocket route](../../rust/crates/orchestrator/src/realtime.rs#L455-L458).

The repository has local compile and packaging scripts, but no Dependabot
entry for the extension or extension release workflow. Missing repository callers do
not prove that the extension has no deployed users. Reconsider retirement only
after an owner-backed deployment and user inventory. [Package scripts](../../vscode-extension/package.json#L153-L158),
[Dependabot entries](../../.github/dependabot.yml#L16-L28), and [workflow directory](../../.github/workflows/).

### Retain the Workshop 3D task view

Keep the visible Map view and its `three` dependency. The task page lazy-loads
the Workshop 3D view, and browser smoke coverage checks rendering, selection,
and return navigation. Retire it only after an owner decision backed by usage
evidence, removal of the visible control, and updated smoke coverage. [Visible
Map control](../../src/app/layouts/TopBar.tsx#L19-L24), [task view
route](../../src/app/routes/tasks.tsx#L10-L14), [lazy view](../../src/app/widgets/views/index.ts#L1-L8),
[smoke test](../../tests/e2e/specs/react-app-smoke.spec.ts#L440-L469), and [`three`
dependency](../../package.json#L96-L97).

## Consequences

The orchestrator and Workshop 3D view remain part of the repository's current
runtime and browser contracts. The extension remains available as source with
documented compatibility limits. Repository evidence does not establish
deployment use or user counts; retirement therefore requires owner and runtime
evidence as stated above.

## References

- [ADR 0001 — Rust workspace owns backend behavior](0001-rust-backend-ownership.md)
- [Orchestration architecture](../architecture/orchestration.md)
