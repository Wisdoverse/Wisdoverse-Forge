import { describe, test, expect, afterEach, vi, beforeEach } from 'vitest'
import { render, screen, cleanup, waitFor, act, fireEvent, within } from '@testing-library/react'
import '@app/i18n'
import { BoardView } from '@app/features/board/BoardView'
import { useBoardStore } from '@app/entities/navigation/model/board.store'
import { useNavigationStore } from '@app/entities/navigation'
import { WebSocketContext } from '@app/shared/model/websocket.context'

// The DOM signature of setInterval (numeric id); with Node types loaded, `window` also carries Node's overload.
const domWindow: Window = window

const boardSocketMocks = vi.hoisted(() => ({
  status: 'disconnected' as 'connecting' | 'connected' | 'disconnected',
}))
const mockGetTasks = vi.fn().mockResolvedValue([])
const mockCreateTask = vi.fn().mockResolvedValue({ ok: true, task: null })
const mockUpdateTask = vi.fn().mockResolvedValue({ ok: true })
const mockGetParticipants = vi.fn().mockResolvedValue([])
const mockGetLatestHumanMarks = vi.fn().mockResolvedValue([])
const mockRetireStaleTasks = vi.fn().mockResolvedValue({ count: 2, taskIds: ['a', 'b'] })
const navigate = vi.hoisted(() => vi.fn())

vi.mock('@tanstack/react-router', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@tanstack/react-router')>()),
  useNavigate: () => navigate,
}))

vi.mock('@app/shared/model/websocket.context', async (original) => ({
  ...(await original<typeof import('@app/shared/model/websocket.context')>()),
  useWebSocket: () => ({
    status: boardSocketMocks.status,
    send: vi.fn(),
    subscribe: vi.fn(() => () => {}),
  }),
}))

vi.mock('@app/shared/api/orchestration', () => ({
  taskResultArtifacts: (result: unknown) => (Array.isArray(result) ? result : []),
  orchestrationApi: {
    getTasks: (...args: unknown[]) => mockGetTasks(...args),
    createTask: (...args: unknown[]) => mockCreateTask(...args),
    updateTask: (...args: unknown[]) => mockUpdateTask(...args),
    getParticipants: (...args: unknown[]) => mockGetParticipants(...args),
    getLatestHumanMarks: (...args: unknown[]) => mockGetLatestHumanMarks(...args),
    retireStaleTasks: (...args: unknown[]) => mockRetireStaleTasks(...args),
  },
}))

beforeEach(() => {
  boardSocketMocks.status = 'disconnected'
  mockGetTasks.mockClear().mockResolvedValue([])
  mockCreateTask.mockClear().mockResolvedValue({ ok: true, task: null })
  mockUpdateTask.mockClear()
  mockGetParticipants.mockClear().mockResolvedValue([])
  mockGetLatestHumanMarks.mockClear().mockResolvedValue([])
  mockRetireStaleTasks.mockClear().mockResolvedValue({ count: 2, taskIds: ['a', 'b'] })
  navigate.mockReset()
})

afterEach(() => {
  vi.useRealTimers()
  vi.restoreAllMocks()
  cleanup()
  useBoardStore.getState().reset()
  useNavigationStore.getState().reset()
})

describe('BoardView', () => {
  test('retires stale tasks after confirmation and reports the result', async () => {
    const days = 86_400_000
    mockGetTasks.mockResolvedValue([
      {
        id: 'stale-1',
        state: 'backlog',
        method: 'tasks/send',
        params: { task: 'Stale work', message: 'Details' },
        priority: 'normal',
        progress: 0,
        createdAt: new Date(Date.now() - 10 * days).toISOString(),
        updatedAt: new Date(Date.now() - 10 * days).toISOString(),
      },
      {
        id: 'stale-2',
        state: 'queued',
        method: 'tasks/send',
        params: { task: 'Stale work', message: 'Details' },
        priority: 'normal',
        progress: 0,
        createdAt: new Date(Date.now() - 12 * days).toISOString(),
        updatedAt: new Date(Date.now() - 12 * days).toISOString(),
      },
    ])
    useBoardStore.getState().setSelectedGroupId('group-1')
    render(<BoardView />)

    fireEvent.click(await screen.findByRole('button', { name: 'Filters and options' }))
    fireEvent.click(await screen.findByTestId('board-retire-stale'))
    const dialog = screen.getByRole('dialog', { name: 'Retire stale tasks?' })
    expect(dialog).toBeDefined()
    expect(screen.getByTestId('retire-stale-summary').textContent).toContain('2 stale tasks')
    fireEvent.click(screen.getByTestId('board-retire-confirm'))

    await waitFor(() => expect(mockRetireStaleTasks).toHaveBeenCalledWith('group-1'))
    expect(await screen.findByText(/Retired 2 stale tasks/)).toBeDefined()
    expect(screen.queryByRole('dialog', { name: 'Retire stale tasks?' })).toBeNull()
  })

  test('explains the main task board loading state for first-time users', () => {
    mockGetTasks.mockImplementationOnce(() => new Promise(() => undefined))
    useBoardStore.getState().setSelectedGroupId('test-group')
    useBoardStore.setState({ loading: true })

    render(<BoardView />)

    const loading = screen.getByRole('status', { name: /checking tasks/i })
    expect(loading).toHaveTextContent('Checking tasks')
    expect(loading).toHaveTextContent(
      'Forge is checking which tasks are waiting, working, need help, or finished in this project.'
    )
    expect(loading).toHaveTextContent(
      'If this takes more than a moment, open Tasks again or ask an owner or admin to check the place for new tasks.'
    )
    expect(loading).toHaveTextContent(
      'Success looks like task columns or an add-the-first-task step.'
    )
    expect(loading).not.toHaveTextContent('Loading tasks')
  })

  test('shows no-group placeholder when no group is selected', () => {
    const onOpenProjectsSetup = vi.fn()

    render(<BoardView onOpenProjectsSetup={onOpenProjectsSetup} />)

    expect(screen.getByTestId('board-no-group')).toBeDefined()
    expect(screen.getByText(/create or choose a project before creating tasks/i)).toBeDefined()
    expect(screen.getByText(/open project settings to create a project/i)).toBeDefined()
    expect(screen.queryByText(/choose a project from the sidebar/i)).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: /open project settings/i }))
    expect(onOpenProjectsSetup).toHaveBeenCalledTimes(1)
  })

  test('explains missing place for new tasks when a project is selected', () => {
    useNavigationStore.setState({ selectedProjectId: 'p1' })
    const onOpenTaskQueues = vi.fn()

    render(<BoardView onOpenTaskQueues={onOpenTaskQueues} />)

    expect(screen.getByText(/set up a place for new tasks before sending work/i)).toBeDefined()
    expect(screen.getByText(/new tasks need a place before an agent starts them/i)).toBeDefined()
    expect(screen.queryByText(/set up where tasks wait before sending work/i)).toBeNull()
    expect(screen.queryByText(/open task queues to create one/i)).toBeNull()
    expect(screen.queryByText(/task queue/i)).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: /set up place/i }))
    expect(onOpenTaskQueues).toHaveBeenCalledTimes(1)
  })

  test('renders task lifecycle columns with correct headers', async () => {
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)
    await waitFor(() => {
      expect(screen.getAllByText('Not sent yet').length).toBeGreaterThan(0)
    })
    expect(screen.queryByText('Backlog')).toBeNull()
    expect(screen.getByText('Waiting to start')).toBeDefined()
    expect(screen.getByText('Working')).toBeDefined()
    expect(screen.getAllByText('Needs help').length).toBeGreaterThan(0)
    expect(screen.queryByText('Blocked')).toBeNull()
    expect(screen.getByText('Done')).toBeDefined()
    expect(screen.getByText(/check the result, then save repeatable steps/i)).toBeDefined()
    expect(screen.getByText(/create a follow-up task/i)).toBeDefined()
    expect(screen.queryByText(/saved guidance/i)).toBeNull()
    expect(screen.getByText('Check retry steps')).toBeDefined()
    expect(screen.queryByText('Failed')).toBeNull()
    expect(screen.getByText('Canceled')).toBeDefined()
  })

  test('shows beginner sign-in guidance when tasks fail to load', async () => {
    mockGetTasks.mockRejectedValueOnce(new Error('401 Unauthorized'))
    useBoardStore.getState().setSelectedGroupId('test-group')

    render(<BoardView />)

    const error = await screen.findByTestId('board-error')
    const alert = within(error).getByRole('alert')
    expect(alert).toHaveAttribute('aria-live', 'polite')
    expect(error.textContent).toContain('Sign in again')
    expect(error.textContent).not.toContain('Code:')
    expect(error.textContent).not.toContain('401 Unauthorized')
    expect(within(error).getByRole('button', { name: /check tasks again/i })).toBeDefined()
    expect(within(error).queryByRole('button', { name: /try again/i })).toBeNull()
  })

  test('lets users retry when tasks fail to load', async () => {
    mockGetTasks.mockRejectedValueOnce(new Error('HTTP 503')).mockResolvedValueOnce([])
    useBoardStore.getState().setSelectedGroupId('test-group')

    render(<BoardView />)

    const error = await screen.findByTestId('board-error')
    fireEvent.click(within(error).getByRole('button', { name: /check tasks again/i }))

    await waitFor(() => expect(mockGetTasks).toHaveBeenCalledTimes(2))
    await waitFor(() => expect(screen.queryByTestId('board-error')).toBeNull())
    expect(screen.getByTestId('assignment-readiness')).toBeDefined()
  })

  test('shows beginner network guidance when readiness cannot load', async () => {
    mockGetParticipants.mockRejectedValueOnce(new TypeError('Failed to fetch'))
    useBoardStore.getState().setSelectedGroupId('test-group')

    render(<BoardView />)

    const readiness = await screen.findByTestId('assignment-readiness')
    expect(readiness.textContent).toContain('Choose Check agent status before sending work.')
    expect(readiness.textContent).toContain(
      'If it still does not load, check your connection, then choose Check agent status.'
    )
    expect(screen.queryByText(/failed to fetch/i)).toBeNull()
  })

  test('shows board-level assignment readiness with agent blockers', async () => {
    mockGetParticipants.mockResolvedValueOnce([
      {
        id: 'participant-1',
        agentId: 'agent-1',
        name: 'Ready Agent',
        status: 'available',
        capabilities: ['codex'],
      },
      {
        id: 'participant-2',
        agentId: 'agent-2',
        name: 'Busy Agent',
        status: 'busy',
        capabilities: ['claude'],
      },
    ])
    useBoardStore.getState().setSelectedGroupId('test-group')

    render(<BoardView />)

    expect(await screen.findByTestId('assignment-readiness')).toBeDefined()
    expect(screen.getByText(/1 agent can take work now/i)).toBeDefined()
    expect(screen.getByText('Ready Agent')).toBeDefined()
    expect(screen.getByText('Busy Agent')).toBeDefined()
    expect(screen.getAllByText('Can take work').length).toBeGreaterThan(0)
    expect(screen.getAllByText('Working now').length).toBeGreaterThan(0)
  })

  test('summarizes work handoff pressure from board columns', async () => {
    mockGetParticipants.mockResolvedValueOnce([
      {
        id: 'participant-1',
        agentId: 'agent-1',
        name: 'Ready Agent',
        status: 'available',
        capabilities: ['codex'],
      },
    ])
    mockGetTasks.mockResolvedValueOnce([
      {
        id: 'backlog-1',
        state: 'backlog',
        params: { task: 'Unassigned task A', message: '' },
        priority: 'normal',
        progress: 0,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
      {
        id: 'backlog-2',
        state: 'backlog',
        params: { task: 'Unassigned task B', message: '' },
        priority: 'normal',
        progress: 0,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
      {
        id: 'working-1',
        state: 'working',
        params: { task: 'Running task', message: '' },
        assignedTo: 'agent-1',
        assignedAgentName: 'Ready Agent',
        priority: 'normal',
        progress: 50,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
      {
        id: 'blocked-1',
        state: 'blocked',
        params: { task: 'Task waiting for help', message: '' },
        assignedTo: 'agent-1',
        assignedAgentName: 'Ready Agent',
        priority: 'high',
        progress: 10,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
      {
        id: 'done-1',
        state: 'completed',
        params: { task: 'Completed task', message: '' },
        assignedTo: 'agent-1',
        assignedAgentName: 'Ready Agent',
        priority: 'normal',
        progress: 100,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
        completedAt: new Date().toISOString(),
      },
    ] as any)
    useBoardStore.getState().setSelectedGroupId('test-group')

    render(<BoardView />)

    expect(await screen.findByText(/2 tasks need an agent/i)).toBeDefined()
    expect(screen.getByText(/choose an available agent to start them/i)).toBeDefined()
    expect(screen.getByTestId('assignment-metric-backlog').textContent).toContain('2')
    expect(screen.getByTestId('assignment-metric-unassigned').textContent).toContain('2')
    expect(screen.getByTestId('assignment-metric-unassigned').textContent).toContain('Needs agent')
    expect(screen.getByTestId('assignment-metric-working').textContent).toContain('1')
    expect(screen.getByTestId('assignment-metric-working').textContent).toContain('Being worked on')
    expect(screen.queryByTestId('assignment-metric-in-flight')).toBeNull()
    expect(screen.getByTestId('assignment-metric-blocked').textContent).toContain('1')
    expect(screen.getByTestId('assignment-metric-blocked').textContent).toContain('Needs help')
    expect(screen.getByTestId('assignment-metric-ready-to-check').textContent).toContain('1')
    expect(screen.getByTestId('assignment-metric-ready-to-check').textContent).toContain(
      'Ready to check'
    )
    expect(screen.queryByTestId('assignment-metric-review')).toBeNull()
  })

  test('renders failed tasks outside the Done column', async () => {
    mockGetTasks.mockResolvedValueOnce([
      {
        id: 'failed-task',
        state: 'failed',
        params: { task: 'Task failed with auth error', message: '' },
        priority: 'normal',
        progress: 0,
        error: '401 Unauthorized',
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
    ] as any)
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)
    await waitFor(() => {
      expect(screen.getByText('Task failed with auth error')).toBeDefined()
    })
    expect(screen.getByTestId('column-count-done').textContent).toBe('0')
    expect(screen.getByTestId('column-count-failed').textContent).toBe('1')
  })

  test('renders task cards in correct columns', async () => {
    const tasks = [
      {
        id: '1',
        state: 'backlog',
        params: { task: 'Task A', message: '' },
        priority: 'normal',
        progress: 0,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      } as any,
      {
        id: '2',
        state: 'working',
        params: { task: 'Task B', message: '' },
        priority: 'high',
        progress: 50,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      } as any,
    ]
    mockGetTasks.mockResolvedValueOnce(tasks)
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)
    await waitFor(() => {
      expect(screen.getByText('Task A')).toBeDefined()
    })
    expect(screen.getByText('Task B')).toBeDefined()
  })

  test('opens a task card on its document route', async () => {
    mockGetTasks.mockResolvedValueOnce([
      {
        id: 'document-task',
        state: 'backlog',
        method: 'tasks/send',
        params: { task: 'Open task document', message: 'Read the full brief' },
        priority: 'normal',
        progress: 0,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
        attempt: 1,
      },
    ] as never)
    useBoardStore.getState().setSelectedGroupId('test-group')

    render(<BoardView />)
    fireEvent.click(await screen.findByText('Open task document'))

    expect(navigate).toHaveBeenCalledWith({
      to: '/tasks/$taskId',
      params: { taskId: 'document-task' },
    })
  })

  test('filters board cards by task search and clears empty results', async () => {
    mockGetTasks.mockResolvedValueOnce([
      {
        id: 'api-1',
        state: 'backlog',
        params: { task: 'API migration', message: 'Move settings to Rust' },
        priority: 'urgent',
        progress: 0,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
      {
        id: 'ui-1',
        state: 'working',
        params: { task: 'Dashboard polish', message: 'Tighten board cards' },
        assignedTo: 'agent-1',
        assignedAgentName: 'Design Agent',
        priority: 'low',
        progress: 50,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
    ] as any)
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)

    expect(await screen.findByText('API migration')).toBeDefined()
    fireEvent.change(screen.getByTestId('board-search'), { target: { value: 'dashboard' } })
    expect(screen.queryByText('API migration')).toBeNull()
    expect(screen.getByText('Dashboard polish')).toBeDefined()

    fireEvent.change(screen.getByTestId('board-search'), { target: { value: 'missing' } })
    const emptyState = screen.getByTestId('board-filter-empty')
    expect(emptyState).toHaveAttribute('role', 'status')
    expect(emptyState).toHaveAttribute('aria-live', 'polite')
    expect(within(emptyState).getByText('Search is hiding tasks')).toBeDefined()
    expect(
      within(emptyState).getByText(/show all tasks, then search with fewer words/i)
    ).toBeDefined()
    expect(within(emptyState).getByText(/before deciding the board is empty/i)).toBeDefined()
    expect(emptyState.textContent).not.toContain('No tasks match your search')
    expect(emptyState.textContent).not.toContain('No Tasks Match This Board View')
    expect(emptyState.textContent).not.toContain('full workflow')

    fireEvent.click(within(emptyState).getByRole('button', { name: /show all tasks/i }))
    expect(screen.getByText('API migration')).toBeDefined()
    expect(screen.getByText('Dashboard polish')).toBeDefined()
  })

  test('does not match hidden task ids in board search', async () => {
    mockGetTasks.mockResolvedValueOnce([
      {
        id: 'internal-ticket-42',
        state: 'backlog',
        params: { task: 'Write customer handoff note', message: 'Summarize the next step' },
        priority: 'normal',
        progress: 0,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
    ] as any)
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)

    expect(await screen.findByText('Write customer handoff note')).toBeDefined()
    fireEvent.change(screen.getByTestId('board-search'), {
      target: { value: 'internal-ticket-42' },
    })

    const emptyState = screen.getByTestId('board-filter-empty')
    expect(emptyState).toHaveTextContent('Search is hiding tasks')
    expect(screen.queryByText('Write customer handoff note')).toBeNull()
  })

  test('does not match hidden task descriptions in board search', async () => {
    mockGetTasks.mockResolvedValueOnce([
      {
        id: 'brief-hidden-1',
        state: 'backlog',
        params: {
          task: 'Prepare customer summary',
          message: 'internal-only rollout migration note',
        },
        priority: 'normal',
        progress: 0,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
    ] as any)
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)

    expect(await screen.findByText('Prepare customer summary')).toBeDefined()
    expect(screen.queryByText('internal-only rollout migration note')).toBeNull()
    fireEvent.change(screen.getByTestId('board-search'), {
      target: { value: 'internal-only rollout migration note' },
    })

    const emptyState = screen.getByTestId('board-filter-empty')
    expect(emptyState).toHaveTextContent('Search is hiding tasks')
    expect(screen.queryByText('Prepare customer summary')).toBeNull()
  })

  test('explains empty board choices without filter jargon', async () => {
    mockGetTasks.mockResolvedValueOnce([
      {
        id: 'assigned-1',
        state: 'queued',
        params: { task: 'Review launch note', message: '' },
        assignedTo: 'agent-1',
        assignedAgentName: 'Reviewer',
        priority: 'normal',
        progress: 0,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
    ] as any)
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)

    expect(await screen.findByText('Review launch note')).toBeDefined()
    const toolbar = screen.getByTestId('board-toolbar')
    fireEvent.click(within(toolbar).getByRole('button', { name: /^filters and options/i }))

    fireEvent.click(
      within(toolbar).getByRole('button', { name: /show high priority tasks, 0 matching tasks/i })
    )
    const priorityEmpty = screen.getByTestId('board-filter-empty')
    expect(priorityEmpty).toHaveTextContent('Priority choice is hiding tasks')
    expect(priorityEmpty).toHaveTextContent(
      'Tasks may still exist. Show all tasks, then choose one priority at a time.'
    )
    expect(priorityEmpty).toHaveTextContent(
      'Next: show all tasks before deciding this priority is empty.'
    )
    expect(priorityEmpty).not.toHaveTextContent('No tasks match this priority')
    expect(priorityEmpty).not.toHaveTextContent('priority filter')

    fireEvent.click(within(priorityEmpty).getByRole('button', { name: /show all tasks/i }))
    fireEvent.click(
      within(toolbar).getByRole('button', {
        name: /show tasks that still need an agent, 0 matching tasks/i,
      })
    )
    const agentEmpty = screen.getByTestId('board-filter-empty')
    expect(agentEmpty).toHaveTextContent('Agent choice is hiding tasks')
    expect(agentEmpty).toHaveTextContent(
      'Tasks may still exist. Show all tasks, then choose one agent option at a time.'
    )
    expect(agentEmpty).toHaveTextContent('Next: show all tasks before deciding nothing is waiting.')
    expect(agentEmpty).not.toHaveTextContent('No tasks match this agent choice')
    expect(agentEmpty).not.toHaveTextContent('agent filter')

    fireEvent.change(screen.getByTestId('board-search'), { target: { value: 'missing' } })
    const combinedEmpty = screen.getByTestId('board-filter-empty')
    expect(combinedEmpty).toHaveTextContent('Search and choices are hiding tasks')
    expect(combinedEmpty).toHaveTextContent(
      'The board still has tasks. Show all tasks, then narrow one choice at a time.'
    )
    expect(combinedEmpty).not.toHaveTextContent('No tasks match this view')
    expect(combinedEmpty).not.toHaveTextContent('Filters are hiding every task')
  })

  test('filters board cards by priority and assignee state', async () => {
    mockGetTasks.mockResolvedValueOnce([
      {
        id: 'urgent-1',
        state: 'backlog',
        params: { task: 'Production incident', message: '' },
        priority: 'urgent',
        progress: 0,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
      {
        id: 'low-1',
        state: 'queued',
        params: { task: 'Copy review', message: '' },
        assignedTo: 'agent-1',
        assignedAgentName: 'Reviewer',
        priority: 'low',
        progress: 0,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
    ] as any)
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)

    expect(await screen.findByText('Production incident')).toBeDefined()
    const toolbar = screen.getByTestId('board-toolbar')

    fireEvent.click(within(toolbar).getByRole('button', { name: /^filters and options/i }))
    fireEvent.click(
      within(toolbar).getByRole('button', { name: /show urgent priority tasks, 1 matching task/i })
    )
    expect(screen.getByText('Production incident')).toBeDefined()
    expect(screen.queryByText('Copy review')).toBeNull()

    fireEvent.click(
      within(toolbar).getByRole('button', {
        name: /show tasks at all priority levels, 2 matching tasks/i,
      })
    )
    fireEvent.click(
      within(toolbar).getByRole('button', {
        name: /show tasks that already have an agent, 1 matching task/i,
      })
    )
    expect(screen.queryByText('Production incident')).toBeNull()
    expect(screen.getByText('Copy review')).toBeDefined()
  })

  test('shows beginner guidance when quick task creation returns no task', async () => {
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)

    fireEvent.click(await screen.findByRole('button', { name: /add task idea/i }))
    fireEvent.change(screen.getByLabelText(/task goal/i), {
      target: { value: 'Task without result' },
    })
    fireEvent.click(screen.getByRole('button', { name: /^save for later$/i }))

    const alert = await screen.findByTestId('board-action-error')
    expect(alert).toHaveAttribute('aria-live', 'polite')
    expect(alert).toHaveTextContent(
      'Add the task result, choose a project and a place for new tasks, then create the task again. The task was not created.'
    )
    expect(screen.getByLabelText(/task goal/i)).toHaveAccessibleDescription(
      /add the task result, choose a project and a place for new tasks, then create the task again/i
    )
    expect(alert.textContent).not.toContain('task queue')
    expect(alert.textContent).not.toContain('API')
  })

  test('updates priority from the task card and keeps card interactions isolated', async () => {
    const task = {
      id: 'priority-task',
      groupId: 'test-group',
      state: 'backlog',
      method: 'tasks/send',
      params: { task: 'Prioritize this task', message: '' },
      priority: 'normal',
      progress: 0,
      attempt: 1,
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    }
    const updatedTask = { ...task, priority: 'urgent' }
    mockGetTasks.mockResolvedValueOnce([task] as any)
    mockUpdateTask.mockResolvedValueOnce({ ok: true, task: updatedTask } as any)
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)

    const priority = await screen.findByRole('combobox', {
      name: 'Change priority for Prioritize this task',
    })
    fireEvent.pointerDown(priority, { button: 0, clientX: 8, clientY: 8 })
    fireEvent.pointerUp(priority, { button: 0, clientX: 8, clientY: 8 })
    fireEvent.click(priority)
    expect(navigate).not.toHaveBeenCalled()

    fireEvent.change(priority, { target: { value: 'urgent' } })
    await waitFor(() => {
      expect(mockUpdateTask).toHaveBeenCalledWith('priority-task', { priority: 'urgent' })
      expect(
        useBoardStore
          .getState()
          .columns.backlog.find((boardTask) => boardTask.id === 'priority-task')?.priority
      ).toBe('urgent')
    })
    expect(await screen.findByText('Priority updated.')).toBeDefined()
  })

  test('keeps the old priority after a failed save and allows retry', async () => {
    const task = {
      id: 'priority-retry-task',
      groupId: 'test-group',
      state: 'backlog',
      method: 'tasks/send',
      params: { task: 'Retry priority update', message: '' },
      priority: 'normal',
      progress: 0,
      attempt: 1,
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    }
    mockGetTasks.mockResolvedValueOnce([task] as any)
    mockUpdateTask
      .mockRejectedValueOnce(new Error('HTTP 500'))
      .mockResolvedValueOnce({ ok: true, task: { ...task, priority: 'high' } } as any)
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)

    const priority = await screen.findByRole('combobox', {
      name: 'Change priority for Retry priority update',
    })
    fireEvent.change(priority, { target: { value: 'high' } })
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'Could not save this priority. It is unchanged. Choose a priority again to retry.'
    )
    expect(priority).toHaveValue('normal')

    fireEvent.change(priority, { target: { value: 'high' } })
    await waitFor(() => expect(mockUpdateTask).toHaveBeenCalledTimes(2))
    await waitFor(() => {
      expect(
        useBoardStore
          .getState()
          .columns.backlog.find((boardTask) => boardTask.id === 'priority-retry-task')?.priority
      ).toBe('high')
    })
  })

  test('does not apply a priority response after switching task groups', async () => {
    const originalTask = {
      id: 'group-one-task',
      groupId: 'group-one',
      state: 'backlog',
      method: 'tasks/send',
      params: { task: 'Old group task', message: '' },
      priority: 'normal',
      progress: 0,
      attempt: 1,
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    }
    const nextTask = {
      ...originalTask,
      id: 'group-two-task',
      groupId: 'group-two',
      params: { task: 'Current group task', message: '' },
    }
    let resolveUpdate!: (result: unknown) => void
    mockGetTasks.mockImplementation(async (groupId) =>
      groupId === 'group-one' ? ([originalTask] as any) : ([nextTask] as any)
    )
    mockUpdateTask.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveUpdate = resolve
      })
    )
    useBoardStore.getState().setSelectedGroupId('group-one')
    render(<BoardView />)

    const priority = await screen.findByRole('combobox', {
      name: 'Change priority for Old group task',
    })
    fireEvent.change(priority, { target: { value: 'urgent' } })
    await waitFor(() =>
      expect(mockUpdateTask).toHaveBeenCalledWith('group-one-task', { priority: 'urgent' })
    )

    act(() => useBoardStore.getState().setSelectedGroupId('group-two'))
    expect(await screen.findByText('Current group task')).toBeDefined()
    await act(async () => {
      resolveUpdate({ ok: true, task: { ...originalTask, priority: 'urgent' } })
    })

    expect(screen.queryByText('Old group task')).toBeNull()
    expect(
      Object.values(useBoardStore.getState().columns)
        .flat()
        .map((boardTask) => boardTask.id)
    ).toEqual(['group-two-task'])
  })

  test('keeps loaded cards visible and offers retry after a background refresh fails', async () => {
    const task = {
      id: 'refresh-task',
      groupId: 'test-group',
      state: 'backlog',
      method: 'tasks/send',
      params: { task: 'Keep this loaded task', message: '' },
      priority: 'normal',
      progress: 0,
      attempt: 1,
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    }
    let backgroundRefresh!: () => void
    vi.spyOn(domWindow, 'setInterval').mockImplementation((handler) => {
      if (!backgroundRefresh) backgroundRefresh = handler as () => void
      return 1
    })
    mockGetTasks.mockResolvedValueOnce([task] as any)
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)
    expect(await screen.findByText('Keep this loaded task')).toBeDefined()

    mockGetTasks.mockRejectedValueOnce(new TypeError('Failed to fetch'))
    await act(async () => backgroundRefresh())

    expect(screen.getByTestId('board-stale-refresh')).toHaveTextContent(
      'Could not refresh tasks. Showing the last loaded cards.'
    )
    expect(screen.getByText('Keep this loaded task')).toBeDefined()

    let resolveRetry!: (tasks: unknown[]) => void
    mockGetTasks.mockReturnValueOnce(new Promise((resolve) => (resolveRetry = resolve)) as any)
    fireEvent.click(screen.getByRole('button', { name: 'Check tasks again' }))
    expect(screen.getByTestId('board-stale-refresh')).toBeDefined()
    await act(async () => {
      resolveRetry([{ ...task, params: { task: 'Refreshed task', message: '' } }])
    })

    expect(screen.queryByTestId('board-stale-refresh')).toBeNull()
    expect(screen.getByText('Refreshed task')).toBeDefined()
  })

  test('does not let an older background response overwrite a newer retry', async () => {
    const task = {
      id: 'refresh-order-task',
      groupId: 'test-group',
      state: 'backlog',
      method: 'tasks/send',
      params: { task: 'Initial task', message: '' },
      priority: 'normal',
      progress: 0,
      attempt: 1,
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    }
    let backgroundRefresh!: () => void
    vi.spyOn(domWindow, 'setInterval').mockImplementation((handler) => {
      if (!backgroundRefresh) backgroundRefresh = handler as () => void
      return 1
    })
    mockGetTasks.mockResolvedValueOnce([task] as any)
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)
    expect(await screen.findByText('Initial task')).toBeDefined()

    mockGetTasks.mockRejectedValueOnce(new TypeError('Failed to fetch'))
    await act(async () => backgroundRefresh())
    expect(screen.getByTestId('board-stale-refresh')).toBeDefined()

    let resolveBackground!: (tasks: unknown[]) => void
    mockGetTasks.mockReturnValueOnce(new Promise((resolve) => (resolveBackground = resolve)) as any)
    act(() => backgroundRefresh())
    mockGetTasks.mockResolvedValueOnce([
      { ...task, params: { task: 'Newer retry task', message: '' } },
    ] as any)
    fireEvent.click(screen.getByRole('button', { name: 'Check tasks again' }))
    expect(await screen.findByText('Newer retry task')).toBeDefined()
    await act(async () => {
      resolveBackground([{ ...task, params: { task: 'Older background task', message: '' } }])
    })

    expect(screen.getByText('Newer retry task')).toBeDefined()
    expect(screen.queryByText('Older background task')).toBeNull()
  })

  test('clears the initial loading state when a background refresh supersedes it', async () => {
    const task = {
      id: 'slow-initial-task',
      groupId: 'test-group',
      state: 'backlog',
      method: 'tasks/send',
      params: { task: 'Loaded by background refresh', message: '' },
      priority: 'normal',
      progress: 0,
      attempt: 1,
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    }
    let backgroundRefresh!: () => void
    vi.spyOn(domWindow, 'setInterval').mockImplementation((handler) => {
      if (!backgroundRefresh) backgroundRefresh = handler as () => void
      return 1
    })
    mockGetTasks
      .mockImplementationOnce(() => new Promise(() => undefined))
      .mockResolvedValueOnce([task] as any)
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)

    expect(screen.getByRole('status', { name: /checking tasks/i })).toBeDefined()
    await act(async () => backgroundRefresh())

    expect(await screen.findByText('Loaded by background refresh')).toBeDefined()
    expect(screen.queryByRole('status', { name: /checking tasks/i })).toBeNull()
  })

  test('shows column task count', async () => {
    const tasks = [
      {
        id: '1',
        state: 'working',
        params: { task: 'Task A', message: '' },
        priority: 'normal',
        progress: 0,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      } as any,
      {
        id: '2',
        state: 'working',
        params: { task: 'Task B', message: '' },
        priority: 'normal',
        progress: 0,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      } as any,
    ]
    mockGetTasks.mockResolvedValueOnce(tasks)
    useBoardStore.getState().setSelectedGroupId('test-group')
    render(<BoardView />)
    await waitFor(() => {
      expect(screen.getByTestId('column-count-working').textContent).toBe('2')
    })
  })

  test('polls selected group as websocket fallback', async () => {
    vi.useFakeTimers()
    useBoardStore.getState().setSelectedGroupId('test-group')

    render(<BoardView />)
    await act(async () => {
      await Promise.resolve()
    })
    expect(mockGetTasks).toHaveBeenCalledTimes(1)

    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000)
    })

    expect(mockGetTasks).toHaveBeenCalledTimes(2)
  })

  test('refetches the selected queue once when live delivery recovers', async () => {
    useBoardStore.getState().setSelectedGroupId('test-group')
    const socket = { status: 'connected' as const, send: vi.fn(), subscribe: vi.fn() }
    const renderBoard = (paused: boolean, recoveryVersion: number) => (
      <WebSocketContext.Provider
        value={{ ...socket, delivery: { paused, recoveryVersion, readyVersion: 0 } }}
      >
        <BoardView />
      </WebSocketContext.Provider>
    )
    const { rerender } = render(renderBoard(false, 0))
    await waitFor(() => expect(mockGetTasks).toHaveBeenCalledTimes(1))
    rerender(renderBoard(true, 0))
    expect(mockGetTasks).toHaveBeenCalledTimes(1)
    rerender(renderBoard(false, 1))
    await waitFor(() => expect(mockGetTasks).toHaveBeenCalledTimes(2))
    expect(mockGetTasks).toHaveBeenLastCalledWith('test-group')
    rerender(renderBoard(false, 1))
    expect(mockGetTasks).toHaveBeenCalledTimes(2)
  })

  test('authoritative polling heals an inverted legacy frame while connected', async () => {
    vi.useFakeTimers()
    boardSocketMocks.status = 'connected'
    const base = {
      id: 'task-rolling-upgrade',
      groupId: 'test-group',
      params: { task: 'Rolling upgrade', message: '' },
      priority: 'normal',
      progress: 0,
      createdAt: '2026-08-30T09:00:00Z',
    }
    mockGetTasks
      .mockResolvedValueOnce([
        {
          ...base,
          state: 'queued',
          rowVersion: 1,
          updatedAt: '2026-08-30T10:00:00Z',
        },
      ])
      .mockResolvedValueOnce([
        {
          ...base,
          state: 'canceled',
          rowVersion: 2,
          updatedAt: '2026-08-30T09:59:00Z',
        },
      ])
    useBoardStore.getState().setSelectedGroupId('test-group')

    render(<BoardView />)
    await act(async () => {
      await Promise.resolve()
    })
    expect(mockGetTasks).toHaveBeenCalledTimes(1)
    useBoardStore.getState().upsertTask({
      ...base,
      state: 'canceled',
      updatedAt: '2026-08-30T09:59:00Z',
    } as any)
    expect(useBoardStore.getState().columns.queued).toHaveLength(1)

    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000)
    })

    expect(mockGetTasks).toHaveBeenCalledTimes(2)
    expect(useBoardStore.getState().columns.canceled[0].rowVersion).toBe(2)
  })
})
