# ADR 0009 — D8 surface retention and retirement criteria

## Status

Accepted.

## Context

The D8 review considered the Rust orchestrator, the VS Code extension, and the
Workshop 3D task view for retirement. The sources below document their current
contracts. Operator records are needed to measure deployment use.

## Decision

### Retain the Rust orchestrator

Keep the Rust orchestrator on port `4010` and its workflow API. It owns the Temporal runtime and
serves workflow operations, while the architecture also assigns it task,
review, team, metrics, and knowledge routes. Retire it only after supported
callers migrate and runtime evidence shows the replacement handles workflow
execution. [Architecture overview](../architecture/overview.md#L39), [workflow
runbook](../runbooks/runtime-validation.md#L1067-L1078), [orchestrator router](../../rust/crates/orchestrator/src/router.rs#L23-L33),
and [workflow routes](../../rust/crates/orchestrator/src/workflow/handler.rs#L21-L29).

### Keep the VS Code extension as a source preview

The extension is an optional source-built preview. By default it connects to
`http://localhost:4003` and calls `/api/v1/tasks`. The Rust API serves tasks at
`/api/v1/orchestration/tasks`. The extension opens `/ws/orchestrator`. The Rust
API serves WebSocket clients at `/ws` and the orchestrator at `/ws/events`. [Extension defaults](../../vscode-extension/src/config.ts#L12-L16),
[extension requests](../../vscode-extension/src/api/client.ts#L96-L142), [Rust API
task routes](../../rust/crates/api/src/routes/orchestration.rs#L640-L650), [API
router](../../rust/crates/api/src/router.rs#L122-L131), [extension WebSocket
path](../../vscode-extension/src/extension.ts#L367-L379), and [orchestrator
WebSocket route](../../rust/crates/orchestrator/src/realtime.rs#L455-L458).

The package provides local compile and packaging scripts. The repository has no
extension release workflow or dedicated Dependabot entry. Reconsider retirement
after the owner inventories deployments and users. [Package scripts](../../vscode-extension/package.json#L153-L158),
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

The orchestrator and Workshop Map remain supported runtime paths. The extension
needs compatible task and WebSocket routes before it can offer a supported
packaged release.

## References

- [ADR 0001 — Rust workspace owns backend behavior](0001-rust-backend-ownership.md)
- [Orchestration architecture](../architecture/orchestration.md)
