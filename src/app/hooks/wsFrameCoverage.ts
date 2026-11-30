import type { InboundServerMessage } from '@shared/types'

/**
 * Golden-fixture coverage for every frame type the browser decodes (#1327).
 * `satisfies Record<...>` makes a new union member without an entry a compile
 * error; tests/unit/app/useWsDispatch.test.ts checks this table against the
 * files in tests/fixtures/ws-protocol/ and dispatches every fixture. Since
 * #1366 every frame has a fixture, and a new one cannot be registered without.
 */
export type FrameFixture = { fixture: string }

export const WS_FRAME_FIXTURES = {
  event: { fixture: 'event.json' },
  turn_invalidate: { fixture: 'turn_invalidate.json' },
  terminal_output: { fixture: 'terminal_output.json' },
  terminal_error: { fixture: 'terminal_error.json' },
  'cli_image.updated': { fixture: 'cli_image.updated.json' },
  'project_clone:status_update': { fixture: 'project_clone_status_update.json' },
  'orchestration:task_update': { fixture: 'orchestration_task_update.json' },
  'orchestration:participant_update': { fixture: 'orchestration_participant_update.json' },
  'credential:status_update': { fixture: 'credential_status_update.json' },
  'context_candidate.created': { fixture: 'context_candidate.created.json' },
  'context_candidate.approved': { fixture: 'context_candidate.approved.json' },
  'context_candidate.rejected': { fixture: 'context_candidate.rejected.json' },
  'workflow:status': { fixture: 'workflow_status.json' },
  'workflow:node_status': { fixture: 'workflow_node_status.json' },
  'review.escalated': { fixture: 'review.escalated.json' },
} as const satisfies Record<InboundServerMessage['type'], FrameFixture>

/** Gateway control frames consumed by WebSocketProvider. */
export const CONTROL_FRAME_FIXTURES = {
  'realtime_unavailable.json': 'pause',
  'realtime_disconnected.json': 'pause',
  'realtime_ready.json': 'ready',
} as const
