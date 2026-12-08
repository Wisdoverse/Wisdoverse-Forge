import type { TaskSummary } from '@shared/types/agent'

/**
 * A complete `TaskSummary` for tests. Pass only the fields a test cares about;
 * when the type gains a required field, add its default here once.
 */
export function makeTaskSummary(overrides: Partial<TaskSummary> = {}): TaskSummary {
  return {
    id: 'task-1',
    groupId: null,
    state: 'backlog',
    method: 'tasks/send',
    params: { task: 'Test task', message: '' },
    priority: 'normal',
    progress: 0,
    createdBy: 'user-1',
    createdAt: '2026-01-01T00:00:00.000Z',
    updatedAt: '2026-01-01T00:00:00.000Z',
    selfFix: false,
    contextCounts: { appliedMemories: 0, appliedSkills: 0, total: 0 },
    attempt: 1,
    ...overrides,
  }
}
