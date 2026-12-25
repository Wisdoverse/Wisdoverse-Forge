# ADR 0009 — D8 surface retention and retirement criteria

## Status

Accepted.

## Context

The D8 review considered the Rust orchestrator, the VS Code extension, and the
Workshop 3D task view for retirement. Repository references show active service
and UI contracts, but do not establish deployment use or zero users.

## Decision

| Surface | Decision | Evidence and retirement condition |
| --- | --- | --- |
| Rust orchestrator on `:4010` | Retain the service and its workflow API. It owns the Temporal runtime and serves task, review, metrics, and workflow routes. | [Architecture overview](../architecture/overview.md#L39-L39) and [workflow runbook](../runbooks/runtime-validation.md#L1067-L1078) identify callers; [router](../../rust/crates/orchestrator/src/router.rs#L23-L44) and [workflow routes](../../rust/crates/orchestrator/src/workflow/handler.rs#L21-L29) implement the contract. Retire only after supported callers migrate and runtime evidence proves the replacement handles workflow execution. |
| VS Code extension | Keep it as an optional source-built preview. Do not claim a supported packaged client: its default `:4003` target exposes a different task path, and its WebSocket path differs from the orchestrator route. | [Extension defaults](../../vscode-extension/src/config.ts#L12-L16), [extension requests](../../vscode-extension/src/api/client.ts#L96-L142), [Rust API task routes](../../rust/crates/api/src/routes/orchestration.rs#L640-L650), and [orchestrator WebSocket route](../../rust/crates/orchestrator/src/realtime.rs#L454-L458) show the compatibility gap. The package defines local build and packaging scripts, but no extension-specific Dependabot or release workflow is present ([package scripts](../../vscode-extension/package.json#L153-L158), [Dependabot entries](../../.github/dependabot.yml#L20-L22), [workflow directory](../../.github/workflows/)). Do not infer zero deployed users from missing repository callers; reconsider retirement after an owner-backed deployment and user inventory. |
| Workshop 3D task view and `three` | Retain the visible task view and dependency. The task page lazy-loads the view, and browser smoke coverage exercises navigation, rendering, selection, and return navigation. | [Visible Map control](../../src/app/layouts/TopBar.tsx#L19-L24), [task view route](../../src/app/routes/tasks.tsx#L10-L14), [lazy view](../../src/app/widgets/views/index.ts#L1-L8), and [smoke test](../../tests/e2e/specs/react-app-smoke.spec.ts#L440-L469) show the active surface; [`three` dependency](../../package.json#L96-L97) supplies it. Retire only after an owner decision backed by usage evidence, removal of the visible control, and updated smoke coverage. |

## Consequences

The orchestrator and Workshop 3D view remain part of the current runtime and
browser contract. The extension stays in source with explicit compatibility
limits. Retirement requires caller and usage evidence instead of repository
search alone.

## References

- [ADR 0001 — Rust workspace owns backend behavior](0001-rust-backend-ownership.md)
- [Orchestration architecture](../architecture/orchestration.md)
