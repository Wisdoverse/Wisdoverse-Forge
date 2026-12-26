import { describe, test, expect, afterEach, beforeEach, vi } from 'vitest'
import { render, screen, cleanup, fireEvent, waitFor, within } from '@testing-library/react'
import { i18n } from '@app/i18n'
import { useBoardStore } from '@app/entities/navigation/model/board.store'
import { useNavigationStore } from '@app/entities/navigation'
import { useSettingsStore } from '@app/entities/settings'
import { WebSocketContext } from '@app/shared/model/websocket.context'

const mockGetParticipants = vi.fn()
const mockCreateTask = vi.fn()
const mockUpdateTask = vi.fn()
const mockGetGroups = vi.fn()
const mockCreateGroup = vi.fn()
const routerState = vi.hoisted(() => ({ path: '/tasks' }))
const originalSetGettingStartedDismissed = useSettingsStore.getState().setGettingStartedDismissed

vi.mock('@app/shared/model/auth.context', () => ({
  useAuth: () => ({
    authManager: { logout: vi.fn() },
    user: { role: 'user' },
    isAuthenticated: true,
    isLoading: false,
  }),
}))

vi.mock('@tanstack/react-router', () => ({
  useRouterState: ({ select }: { select: (s: any) => string }) =>
    select({ location: { pathname: routerState.path } }),
  useNavigate: () => vi.fn(),
}))

const mockListTaskTemplates = vi.fn()

vi.mock('@app/shared/api/orchestration', () => ({
  taskResultArtifacts: (result: unknown) => (Array.isArray(result) ? result : []),
  orchestrationApi: {
    getParticipants: (...args: unknown[]) => mockGetParticipants(...args),
    createTask: (...args: unknown[]) => mockCreateTask(...args),
    updateTask: (...args: unknown[]) => mockUpdateTask(...args),
    listTaskTemplates: (...args: unknown[]) => mockListTaskTemplates(...args),
  },
}))

vi.mock('@app/entities/navigation/agent-group', () => ({
  agentGroupApi: {
    getGroups: (...args: unknown[]) => mockGetGroups(...args),
    createGroup: (...args: unknown[]) => mockCreateGroup(...args),
  },
  waitingPlaceDisplayName: (name: string | null | undefined) => name || 'this place',
}))

import { MemoryRouter } from './layout-test-wrapper'

beforeEach(() => {
  routerState.path = '/tasks'
  useNavigationStore.getState().reset()
  mockGetParticipants.mockResolvedValue([
    { id: 'participant-1', agentId: 'agent-1', name: 'Agent One', status: 'available' },
  ])
  mockGetGroups.mockResolvedValue([{ id: 'group-1', name: 'Default', projectId: 'p1' }])
  mockCreateGroup.mockResolvedValue({ id: 'group-new', name: 'Frontend', projectId: 'p1' })
  mockListTaskTemplates.mockResolvedValue([])
  mockCreateTask.mockResolvedValue({
    ok: true,
    task: {
      id: 'modal-task-1',
      groupId: 'group-1',
      state: 'working',
      method: 'tasks/send',
      params: { task: 'Modal task', message: 'Details' },
      assignedTo: 'agent-1',
      assignedAgentName: 'Agent One',
      priority: 'high',
      progress: 0,
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    },
  })
  mockUpdateTask.mockResolvedValue({
    ok: true,
    task: {
      id: 'modal-task-1',
      groupId: 'group-1',
      state: 'working',
      method: 'tasks/send',
      params: { task: 'Modal task', message: 'Details' },
      assignedTo: 'agent-1',
      assignedAgentName: 'Agent One',
      priority: 'high',
      progress: 0,
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
    },
  })
})

afterEach(async () => {
  cleanup()
  useBoardStore.getState().reset()
  useNavigationStore.getState().reset()
  useSettingsStore.setState({
    preferences: null,
    preferencesLoaded: false,
    setGettingStartedDismissed: originalSetGettingStartedDismissed,
  })
  vi.clearAllMocks()
  vi.unstubAllGlobals()
  Object.defineProperty(window, 'innerWidth', { value: 1024, configurable: true })
  await i18n.changeLanguage('en')
})

function seedProjectNavigation(selectedProjectId: string | null = 'p1') {
  useNavigationStore.setState({
    orgs: [{ id: 'org1', name: 'Org', slug: 'org', plan: 'pro', role: 'owner' }],
    selectedOrgId: 'org1',
    teams: [
      {
        id: 't1',
        orgId: 'org1',
        name: 'Team Alpha',
        slug: 'team-alpha',
        visibility: 'open',
        description: '',
      },
    ],
    projects: {
      t1: [
        {
          id: 'p1',
          teamId: 't1',
          name: 'Project X',
          slug: 'project-x',
          color: '#007AFF',
          description: '',
        },
      ],
    },
    expandedTeams: ['t1'],
    selectedProjectId,
  })
}

const unassignedTask = {
  id: 'modal-task-1',
  groupId: 'group-1',
  state: 'backlog',
  method: 'tasks/send',
  params: {
    task: 'Start this task',
    message: 'Where to work:\n- Forge\n\nDone when:\n- it starts',
  },
  priority: 'normal',
  progress: 0,
  createdAt: '2026-01-01T00:00:00Z',
  updatedAt: '2026-01-01T00:00:00Z',
} as const
const startedTask = { ...unassignedTask, state: 'working', progress: 10 } as const

async function submitUnassignedTask() {
  seedProjectNavigation('p1')
  useBoardStore.getState().setSelectedGroupId('group-1')
  mockCreateTask.mockResolvedValueOnce({ ok: true, task: unassignedTask })

  render(<MemoryRouter />)
  fireEvent.click(screen.getByRole('button', { name: /new task/i }))
  await waitFor(() => expect(mockGetParticipants).toHaveBeenCalledWith('all'))
  fireEvent.change(await screen.findByLabelText(/what should the agent finish/i), {
    target: { value: unassignedTask.params.task },
  })
  fireEvent.change(screen.getByLabelText(/details the agent should know/i), {
    target: { value: unassignedTask.params.message },
  })
  fireEvent.click(screen.getByRole('button', { name: /create task/i }))
  return screen.findByTestId('task-created-status')
}

const unassignedStartCases = [
  {
    outcome: 'working response',
    respond: () => mockUpdateTask.mockResolvedValueOnce({ ok: true, task: startedTask }),
    expectedTask: startedTask,
    guidance: /watch it there for progress/i,
  },
  {
    outcome: 'rejected request',
    respond: () => mockUpdateTask.mockRejectedValueOnce(new Error('start failed')),
    expectedTask: unassignedTask,
    guidance: 'Task saved but not started. Move it to Waiting to start to retry.',
  },
  {
    outcome: 'unsuccessful response',
    respond: () => mockUpdateTask.mockResolvedValueOnce({ ok: false, task: startedTask }),
    expectedTask: unassignedTask,
    guidance: 'Task saved but not started. Move it to Waiting to start to retry.',
  },
  {
    outcome: 'missing returned task',
    respond: () => mockUpdateTask.mockResolvedValueOnce({ ok: true, task: null }),
    expectedTask: unassignedTask,
    guidance: 'Task saved but not started. Move it to Waiting to start to retry.',
  },
]

describe('AppLayout', () => {
  test('announces paused live updates and clears the notice without moving focus', () => {
    const value = { status: 'connected' as const, send: vi.fn(), subscribe: vi.fn() }
    const renderShell = (paused: boolean) => (
      <WebSocketContext.Provider
        value={{ ...value, delivery: { paused, recoveryVersion: 0, readyVersion: 0 } }}
      >
        <MemoryRouter />
      </WebSocketContext.Provider>
    )
    const { rerender } = render(renderShell(false))
    const activity = screen.getByRole('button', { name: 'Show live task updates' })
    activity.focus()
    const notice = screen.getByTestId('realtime-notice')
    expect(notice).toBeEmptyDOMElement()

    rerender(renderShell(true))
    expect(notice).toHaveAttribute('role', 'status')
    expect(notice).toHaveTextContent(
      'Live updates are paused. Some information may be out of date.'
    )
    expect(activity).toHaveFocus()

    rerender(renderShell(false))
    expect(notice).toBeEmptyDOMElement()
    expect(activity).toHaveFocus()
  })

  test('records only the first shell commit across mounts', () => {
    const getEntriesByName = vi.fn().mockReturnValue([])
    const mark = vi.fn(() => {
      getEntriesByName.mockReturnValue([{ name: 'forge:app-shell-commit' }])
    })
    vi.stubGlobal('performance', { now: performance.now.bind(performance), mark, getEntriesByName })
    render(<MemoryRouter />)
    cleanup()
    render(<MemoryRouter />)
    expect(mark).toHaveBeenCalledExactlyOnceWith('forge:app-shell-commit')
    expect(screen.getByTestId('main-content')).toBeDefined()
  })

  test('renders when the Performance mark API is unavailable', () => {
    vi.stubGlobal('performance', { now: performance.now.bind(performance) })
    render(<MemoryRouter />)
    expect(screen.getByTestId('main-content')).toBeDefined()
  })

  test('renders when optional measurement fails', () => {
    vi.stubGlobal('performance', {
      now: performance.now.bind(performance),
      getEntriesByName: () => [],
      mark: () => {
        throw new Error('Measurement unavailable')
      },
    })
    render(<MemoryRouter />)
    expect(screen.getByTestId('main-content')).toBeDefined()
  })

  test('renders sidebar, top bar, main content area, and right panel toggle', () => {
    render(<MemoryRouter />)
    expect(screen.getByTestId('sidebar')).toBeDefined()
    expect(screen.getByTestId('top-bar')).toBeDefined()
    expect(screen.getByTestId('main-content')).toBeDefined()
    // The updates area defaults to collapsed; assert the reveal affordance instead.
    const revealButton = screen.getByRole('button', { name: /show live task updates/i })
    expect(revealButton).toBeDefined()
    expect(within(revealButton).getByText('Activity')).toBeDefined()
  })

  test('provides a keyboard route directly to the workspace', () => {
    render(<MemoryRouter />)
    expect(screen.getByRole('link', { name: 'Skip to workspace' })).toHaveAttribute(
      'href',
      '#forge-workspace'
    )
    expect(screen.getByTestId('main-content')).toHaveAttribute('tabindex', '-1')
  })

  test('closes mobile navigation on cancellation, navigation, and desktop resize', () => {
    Object.defineProperty(window, 'innerWidth', { value: 320, configurable: true })
    const onNavigate = vi.fn()
    render(<MemoryRouter onNavigate={onNavigate} />)
    const openNavigation = screen.getByRole('button', { name: 'Open navigation' })
    fireEvent.click(openNavigation)
    const navigation = screen.getByRole('dialog', { name: 'Workspace navigation' })
    expect(navigation).toHaveAttribute('open')
    fireEvent(navigation, new Event('cancel'))
    expect(navigation).not.toHaveAttribute('open')

    fireEvent.click(openNavigation)
    fireEvent.click(screen.getByTestId('sidebar-nav-inbox'))
    expect(onNavigate).toHaveBeenCalledWith('/inbox')
    expect(navigation).not.toHaveAttribute('open')

    fireEvent.click(openNavigation)
    Object.defineProperty(window, 'innerWidth', { value: 1024, configurable: true })
    fireEvent(window, new Event('resize'))
    expect(screen.queryByRole('dialog', { name: 'Workspace navigation' })).toBeNull()
    expect(screen.getByTestId('sidebar')).toBeDefined()
  })

  test('keeps global task and sidebar shortcuts inside the active modal', () => {
    seedProjectNavigation('p1')
    useBoardStore.getState().setSelectedGroupId('group-1')
    render(<MemoryRouter />)
    fireEvent.click(screen.getByTestId('top-bar-command-search'))
    const expanded = useNavigationStore.getState().sidebarExpanded
    fireEvent.keyDown(document, { key: 'n' })
    fireEvent.keyDown(document, { key: '\\', ctrlKey: true })
    expect(useNavigationStore.getState().sidebarExpanded).toBe(expanded)
    expect(screen.queryByRole('dialog', { name: /tell an agent what to do/i })).toBeNull()
    expect(screen.getByRole('dialog', { name: /find what you need/i })).toBeDefined()
    fireEvent.keyDown(document, { key: 'k', ctrlKey: true })
    expect(screen.queryByRole('dialog', { name: /find what you need/i })).toBeNull()
  })

  test('empty live updates can open the task board', async () => {
    routerState.path = '/settings'
    const onNavigate = vi.fn()

    render(<MemoryRouter onNavigate={onNavigate} />)

    fireEvent.click(screen.getByRole('button', { name: /show live task updates/i }))
    fireEvent.click(await screen.findByRole('button', { name: /open task board/i }))

    expect(onNavigate).toHaveBeenCalledWith('/tasks')
  })

  test('sidebar has navigation items', () => {
    render(<MemoryRouter />)
    const navItems = screen.getAllByTestId(/^sidebar-nav-/)
    expect(navItems.length).toBeGreaterThanOrEqual(1)
    expect(screen.getByTestId('sidebar-nav-start')).toBeDefined()
    expect(screen.getByTestId('sidebar-nav-tasks')).toBeDefined()
  })

  test('top bar shows view toggles', () => {
    seedProjectNavigation('p1')
    useBoardStore.getState().setSelectedGroupId('group-1')

    render(<MemoryRouter />)
    expect(screen.getByRole('button', { name: 'Board' })).toBeDefined()
    expect(screen.getByRole('button', { name: 'List' })).toBeDefined()
    expect(screen.getByRole('button', { name: 'Timeline' })).toBeDefined()
    expect(screen.getByRole('button', { name: 'Map' })).toBeDefined()
    expect(screen.getByRole('button', { name: /new task/i })).toBeDefined()
    expect(screen.queryByRole('button', { name: '3D' })).toBeNull()
    expect(screen.queryByRole('button', { name: /\+ task/i })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Status' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Agent' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Priority' })).toBeNull()
  })

  test('localizes the top bar and page title for Chinese beginners', async () => {
    await i18n.changeLanguage('zh')
    seedProjectNavigation('p1')
    useBoardStore.getState().setSelectedGroupId('group-1')

    render(<MemoryRouter />)

    expect(screen.getByRole('heading', { name: '任务' })).toBeDefined()
    expect(screen.getByText('创建任务，并跟进智能体进度')).toBeDefined()
    const searchButton = screen.getByRole('button', { name: '搜索页面和可做的事' })
    expect(searchButton).toBeDefined()
    expect(within(searchButton).queryByText('搜索')).toBeNull()
    expect(screen.getByRole('button', { name: '切换到深色模式' })).toBeDefined()
    expect(screen.getByRole('button', { name: '看板' })).toBeDefined()
    expect(screen.getByRole('button', { name: '列表' })).toBeDefined()
    expect(screen.getByRole('button', { name: '时间线' })).toBeDefined()
    expect(screen.getByRole('button', { name: '地图' })).toBeDefined()
    const taskButton = screen.getByRole('button', { name: '新任务' })
    expect(taskButton).toHaveAttribute('title', '告诉智能体你想要的结果，以及如何检查是否完成。')
    expect(screen.queryByRole('heading', { name: 'Tasks' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Search pages and things to do' })).toBeNull()
  })

  test('top bar shows the setup step instead of New task when no project exists', () => {
    render(<MemoryRouter />)

    const setupButton = screen.getByRole('button', { name: 'Set up project' })
    expect(setupButton).toHaveAttribute(
      'title',
      'Open project settings so tasks have a place to belong.'
    )
    expect(screen.queryByRole('button', { name: /^new task$/i })).toBeNull()
  })

  test('top bar shows waiting-place setup before task creation when project setup is incomplete', () => {
    seedProjectNavigation('p1')

    render(<MemoryRouter />)

    const setupButton = screen.getByRole('button', { name: 'Set up place' })
    expect(setupButton).toHaveAttribute(
      'title',
      'Open Agents to set up a place where new tasks wait.'
    )
    expect(setupButton).not.toHaveTextContent('task queue')
    expect(screen.queryByRole('button', { name: /^new task$/i })).toBeNull()
  })

  test('top bar labels the command search entry for beginners', () => {
    render(<MemoryRouter />)

    const searchButton = screen.getByTestId('top-bar-command-search')
    expect(searchButton).toHaveAccessibleName('Search pages and things to do')
    expect(within(searchButton).queryByText('Search')).toBeNull()

    fireEvent.click(searchButton)

    expect(screen.getByPlaceholderText(/search what you want to do/i)).toBeDefined()
    expect(
      screen.queryByPlaceholderText(new RegExp(['search', 'commands'].join('\\s+'), 'i'))
    ).toBeNull()
  })

  test('keeps the theme toggle in the sidebar above Logout', () => {
    render(<MemoryRouter />)

    const topBar = screen.getByTestId('top-bar')
    const sidebar = screen.getByTestId('sidebar')
    expect(within(topBar).queryByRole('button', { name: /switch to dark mode/i })).toBeNull()

    const themeButton = within(sidebar).getByRole('button', { name: /switch to dark mode/i })
    const logoutButton = within(sidebar).getByRole('button', { name: /logout: sign out of Forge/i })
    expect(themeButton).toHaveTextContent('Theme')
    expect(
      themeButton.compareDocumentPosition(logoutButton) & Node.DOCUMENT_POSITION_FOLLOWING
    ).toBe(4)
  })

  test('command palette New task action opens the task form', async () => {
    seedProjectNavigation('p1')
    useBoardStore.getState().setSelectedGroupId('group-1')

    render(<MemoryRouter />)

    fireEvent.click(screen.getByTestId('top-bar-command-search'))
    fireEvent.click(screen.getByText('Tell an agent the result you want and how to check it.'))

    await waitFor(() => expect(mockGetParticipants).toHaveBeenCalledWith('all'))
    expect(await screen.findByRole('dialog', { name: /tell an agent what to do/i })).toBeVisible()
    expect(screen.getByLabelText(/what should the agent finish/i)).toBeDefined()
    expect(screen.queryByPlaceholderText(/search what you want to do/i)).toBeNull()
  })

  test('new task form keeps chat-only participants out of the ready agent list', async () => {
    seedProjectNavigation('p1')
    useBoardStore.getState().setSelectedGroupId('group-1')
    mockGetParticipants.mockResolvedValueOnce([
      {
        id: 'participant-1',
        agentId: 'agent-1',
        name: 'Chat Helper',
        status: 'available',
        capabilities: [],
      },
    ])

    render(<MemoryRouter />)

    fireEvent.click(screen.getByRole('button', { name: /^new task$/i }))

    await waitFor(() => expect(mockGetParticipants).toHaveBeenCalledWith('all'))
    fireEvent.click(await screen.findByRole('button', { name: /task options/i }))
    expect(
      screen.getByRole('option', {
        name: 'Chat Helper (questions only - use Chat)',
      })
    ).toBeDisabled()
    expect(screen.getByText(/0 ready/i)).toBeDefined()
    expect(screen.queryByText('1 ready')).toBeNull()
  })

  test('command palette routes first task setup to project settings when no project exists', async () => {
    const onNavigate = vi.fn()

    render(<MemoryRouter onNavigate={onNavigate} />)

    fireEvent.click(screen.getByTestId('top-bar-command-search'))
    await waitFor(() => {
      expect(screen.getByText('Set up project before task')).toBeDefined()
    })
    fireEvent.click(screen.getByText('Open project settings so tasks have a place to belong.'))

    expect(onNavigate).toHaveBeenCalledWith('/settings/projects')
    expect(screen.queryByPlaceholderText(/search what you want to do/i)).toBeNull()
    expect(screen.queryByRole('dialog', { name: /tell an agent what to do/i })).toBeNull()
  })

  test('command palette keeps first task setup copy readable in Chinese', async () => {
    await i18n.changeLanguage('zh')
    const onNavigate = vi.fn()

    render(<MemoryRouter onNavigate={onNavigate} />)

    fireEvent.click(screen.getByTestId('top-bar-command-search'))
    await waitFor(() => {
      expect(screen.getByText('创建任务前先设置项目')).toBeDefined()
    })
    fireEvent.click(screen.getByText('打开项目设置，让任务有归属位置。'))

    expect(onNavigate).toHaveBeenCalledWith('/settings/projects')
    expect(screen.queryByPlaceholderText('搜索页面或要做的事，例如：任务、收件箱、设置')).toBeNull()
  })

  test('command palette routes task setup to Agents when tasks have nowhere to wait', async () => {
    seedProjectNavigation('p1')
    const onNavigate = vi.fn()

    render(<MemoryRouter onNavigate={onNavigate} />)

    fireEvent.click(screen.getByTestId('top-bar-command-search'))
    const commandPalette = screen.getByRole('dialog', { name: /find what you need/i })
    await waitFor(() => {
      expect(within(commandPalette).getByText('Set up place for new tasks')).toBeDefined()
    })
    fireEvent.click(
      within(commandPalette).getByText('Open Agents to set up a place where new tasks wait.')
    )
    expect(commandPalette).not.toHaveTextContent('Set up task queue')

    expect(onNavigate).toHaveBeenCalledWith('/agents')
    expect(screen.queryByPlaceholderText(/search what you want to do/i)).toBeNull()
    expect(screen.queryByRole('dialog', { name: /tell an agent what to do/i })).toBeNull()
  })

  test('command palette task view actions open Tasks before switching view', () => {
    routerState.path = '/settings'
    const onNavigate = vi.fn()

    render(<MemoryRouter onNavigate={onNavigate} />)

    fireEvent.click(screen.getByTestId('top-bar-command-search'))
    fireEvent.click(screen.getByText('Scan tasks in one sortable table.'))

    expect(onNavigate).toHaveBeenCalledWith('/tasks')
    expect(useBoardStore.getState().viewMode).toBe('list')
    expect(screen.queryByPlaceholderText(/search what you want to do/i)).toBeNull()
  })

  test('project menu New task opens the task form when the project has a waiting place', async () => {
    seedProjectNavigation(null)
    const onNavigate = vi.fn()

    render(<MemoryRouter onNavigate={onNavigate} />)

    fireEvent.contextMenu(screen.getByTestId('project-p1'))
    fireEvent.click(screen.getByRole('menuitem', { name: /new task for this project/i }))

    await waitFor(() => expect(mockGetGroups).toHaveBeenCalledWith('p1'))
    expect(onNavigate).toHaveBeenCalledWith('/tasks')
    await waitFor(() => expect(mockGetParticipants).toHaveBeenCalledWith('all'))
    expect(await screen.findByRole('dialog', { name: /tell an agent what to do/i })).toBeVisible()
  })

  test('project menu New task routes to Agents when the project has no waiting place', async () => {
    seedProjectNavigation(null)
    mockGetGroups.mockResolvedValueOnce([])
    const onNavigate = vi.fn()

    render(<MemoryRouter onNavigate={onNavigate} />)

    fireEvent.contextMenu(screen.getByTestId('project-p1'))
    fireEvent.click(screen.getByRole('menuitem', { name: /new task for this project/i }))

    await waitFor(() => expect(mockGetGroups).toHaveBeenCalledWith('p1'))
    expect(onNavigate).toHaveBeenCalledWith('/agents')
    expect(screen.queryByRole('dialog', { name: /tell an agent what to do/i })).toBeNull()
  })

  test('command palette opens Codex sign-in directly', async () => {
    const onNavigate = vi.fn()

    render(<MemoryRouter onNavigate={onNavigate} />)

    fireEvent.click(screen.getByTestId('top-bar-command-search'))
    fireEvent.change(screen.getByPlaceholderText(/search what you want to do/i), {
      target: { value: 'codex login' },
    })

    await waitFor(() => {
      expect(
        screen.getByText('Sign in before agents edit project files with Codex or another tool.')
      ).toBeDefined()
    })
    fireEvent.click(
      screen.getByText('Sign in before agents edit project files with Codex or another tool.')
    )

    expect(onNavigate).toHaveBeenCalledWith('/settings/work-tool-sign-ins')
    expect(screen.queryByPlaceholderText(/search what you want to do/i)).toBeNull()
  })

  test('command palette opens direct Settings sections for beginner setup searches', async () => {
    const onNavigate = vi.fn()

    render(<MemoryRouter onNavigate={onNavigate} />)

    fireEvent.click(screen.getByTestId('top-bar-command-search'))
    fireEvent.change(screen.getByPlaceholderText(/search what you want to do/i), {
      target: { value: 'project settings' },
    })

    await waitFor(() => {
      expect(
        screen.getByText('Create or choose where tasks, agents, and files belong.')
      ).toBeDefined()
    })
    fireEvent.click(screen.getByText('Create or choose where tasks, agents, and files belong.'))

    expect(onNavigate).toHaveBeenCalledWith('/settings/projects')
    expect(screen.queryByPlaceholderText(/search what you want to do/i)).toBeNull()
  })

  test('command palette restores and opens the setup checklist directly', async () => {
    const onNavigate = vi.fn()
    const setGettingStartedDismissed = vi.fn().mockResolvedValue(true)
    useSettingsStore.setState({
      preferences: { gettingStartedDismissed: true },
      preferencesLoaded: true,
      setGettingStartedDismissed,
    })

    render(<MemoryRouter onNavigate={onNavigate} />)

    fireEvent.click(screen.getByTestId('top-bar-command-search'))
    fireEvent.change(screen.getByPlaceholderText(/search what you want to do/i), {
      target: { value: 'start tutorial' },
    })

    await waitFor(() => {
      expect(
        screen.getByText(
          'Show the setup checklist in the left menu again. Projects, agents, and tasks stay unchanged.'
        )
      ).toBeDefined()
    })
    fireEvent.click(screen.getByText('Reset setup checklist'))

    await waitFor(() => expect(setGettingStartedDismissed).toHaveBeenCalledWith(false))
    await waitFor(() => expect(onNavigate).toHaveBeenCalledWith('/start'))
    expect(onNavigate).not.toHaveBeenCalledWith('/settings/account')
    expect(screen.queryByPlaceholderText(/search what you want to do/i)).toBeNull()
  })

  test('command palette opens Account settings when setup checklist restore fails', async () => {
    const onNavigate = vi.fn()
    const setGettingStartedDismissed = vi.fn().mockResolvedValue(false)
    useSettingsStore.setState({
      preferences: { gettingStartedDismissed: true },
      preferencesLoaded: true,
      setGettingStartedDismissed,
    })

    render(<MemoryRouter onNavigate={onNavigate} />)

    fireEvent.click(screen.getByTestId('top-bar-command-search'))
    fireEvent.change(screen.getByPlaceholderText(/search what you want to do/i), {
      target: { value: 'start tutorial' },
    })

    await waitFor(() => {
      expect(
        screen.getByText(
          'Show the setup checklist in the left menu again. Projects, agents, and tasks stay unchanged.'
        )
      ).toBeDefined()
    })
    fireEvent.click(screen.getByText('Reset setup checklist'))

    await waitFor(() => expect(setGettingStartedDismissed).toHaveBeenCalledWith(false))
    await waitFor(() => expect(onNavigate).toHaveBeenCalledWith('/settings/account'))
    expect(screen.queryByPlaceholderText(/search what you want to do/i)).toBeNull()
  })

  test('uses beginner-facing start page metadata', () => {
    routerState.path = '/start'

    render(<MemoryRouter />)

    expect(screen.getByRole('heading', { name: 'Setup checklist' })).toBeDefined()
    expect(screen.getByText('Set up Forge and send your first task')).toBeDefined()
    expect(screen.queryByText(/^Start$/)).toBeNull()
    expect(screen.queryByText(/first-run setup/i)).toBeNull()
    expect(screen.queryByText(/launch checklist/i)).toBeNull()
  })

  test('uses beginner-facing tasks page metadata', () => {
    routerState.path = '/tasks'

    render(<MemoryRouter />)

    expect(screen.getByRole('heading', { name: 'Tasks' })).toBeDefined()
    expect(screen.getByText('Create tasks and follow agent progress')).toBeDefined()
    expect(screen.queryByText(/assign/i)).toBeNull()
    expect(screen.queryByText(/track agent work/i)).toBeNull()
  })

  test('uses beginner-facing inbox page metadata', () => {
    routerState.path = '/inbox'

    render(<MemoryRouter />)

    expect(screen.getByRole('heading', { name: 'Inbox' })).toBeDefined()
    expect(screen.getByText('Check updates that need a next step')).toBeDefined()
    expect(screen.queryByText('See what needs your attention')).toBeNull()
    expect(screen.queryByText(/notifications and updates/i)).toBeNull()
  })

  test('uses beginner-facing settings page metadata', () => {
    routerState.path = '/settings'

    render(<MemoryRouter />)

    expect(screen.getByRole('heading', { name: 'Settings' })).toBeDefined()
    expect(screen.getByText('Set up your account, AI services, and team')).toBeDefined()
    expect(screen.queryByText(/Account, AI services, and workspace/i)).toBeNull()
    expect(screen.queryByText(/model services/i)).toBeNull()
    expect(screen.queryByText(/providers/i)).toBeNull()
  })

  test('uses beginner-facing saved context page metadata', () => {
    routerState.path = '/context'

    render(<MemoryRouter />)

    expect(screen.getByRole('heading', { name: 'Context' })).toBeDefined()
    expect(screen.getByText('Check what agents may reuse later')).toBeDefined()
    expect(screen.queryByRole('heading', { name: 'Saved notes and instructions' })).toBeNull()
    expect(screen.queryByText(/Saved\s+memories/i)).toBeNull()
    expect(screen.queryByRole('heading', { name: 'Saved guidance' })).toBeNull()
    expect(screen.queryByText(/approval queue/i)).toBeNull()
    expect(screen.queryByText(/governed context/i)).toBeNull()
  })

  test('uses beginner-facing agents page metadata', () => {
    routerState.path = '/agents'

    render(<MemoryRouter />)

    expect(screen.getByRole('heading', { name: 'Agents' })).toBeDefined()
    expect(screen.getByText('Create agents for tasks or simple chat')).toBeDefined()
    expect(screen.queryByText('Create and manage agents that handle tasks')).toBeNull()
    expect(screen.queryByText(/deploy and manage/i)).toBeNull()
    expect(screen.queryByText(/AI coding agents/i)).toBeNull()
  })

  test('uses beginner-facing analytics page metadata', () => {
    routerState.path = '/analytics'

    render(<MemoryRouter />)

    expect(screen.getByRole('heading', { name: 'Analytics' })).toBeDefined()
    expect(screen.getByText('See agent activity and results')).toBeDefined()
    expect(screen.queryByText(/performance and activity metrics/i)).toBeNull()
  })

  test('uses beginner-facing billing page metadata', () => {
    routerState.path = '/billing'

    render(<MemoryRouter />)

    expect(screen.getByRole('heading', { name: 'Billing' })).toBeDefined()
    expect(screen.getByText('Plan, payments, and invoices')).toBeDefined()
    expect(screen.queryByText(/usage/i)).toBeNull()
  })

  test('uses beginner-facing admin page metadata', () => {
    routerState.path = '/admin'

    render(<MemoryRouter />)

    expect(screen.getByRole('heading', { name: 'Admin' })).toBeDefined()
    expect(screen.getByText('Check app health and manage people')).toBeDefined()
    expect(screen.queryByText(/System health and user management/i)).toBeNull()
  })

  test('uses plain saved item history metadata', () => {
    routerState.path = '/context/audit'

    render(<MemoryRouter />)

    expect(screen.getByText('Context history')).toBeDefined()
    expect(screen.getByText('See what was checked or reused')).toBeDefined()
    expect(screen.queryByText(/exports/i)).toBeNull()
    expect(screen.queryByText(/governance event/i)).toBeNull()
  })

  test('does not expose task destination controls from the Tasks top bar', async () => {
    seedProjectNavigation('p1')
    useNavigationStore.setState({ agentGroups: [] })

    render(<MemoryRouter />)

    expect(screen.queryByRole('button', { name: /new task queue/i })).toBeNull()
    expect(
      within(screen.getByTestId('top-bar')).queryByRole('combobox', {
        name: /place for new tasks/i,
      })
    ).toBeNull()
    expect(mockCreateGroup).not.toHaveBeenCalled()
  })

  test('mobile leaves task details to the document route instead of an overlay', () => {
    Object.defineProperty(window, 'innerWidth', { value: 390, configurable: true })

    render(<MemoryRouter />)

    expect(screen.queryByTestId('right-panel')).toBeNull()
    expect(screen.queryByLabelText('Close task detail')).toBeNull()
  })

  test('adds a task returned from the New Task modal to the board store', async () => {
    seedProjectNavigation('p1')
    useBoardStore.getState().setSelectedGroupId('group-1')
    const taskDetails =
      'Where to work:\n- src/app/features/board\n\nDone when:\n- AppLayout test passes'

    render(<MemoryRouter />)
    fireEvent.click(screen.getByRole('button', { name: /new task/i }))

    await waitFor(() => expect(mockGetParticipants).toHaveBeenCalledWith('all'))
    fireEvent.change(await screen.findByLabelText(/what should the agent finish/i), {
      target: { value: 'Modal task' },
    })
    fireEvent.change(screen.getByLabelText(/details the agent should know/i), {
      target: { value: taskDetails },
    })
    fireEvent.click(screen.getByRole('button', { name: /task options/i }))
    const modal = screen.getByRole('dialog')
    const [, prioritySelect, assigneeSelect] = within(modal).getAllByRole('combobox')
    fireEvent.change(prioritySelect, { target: { value: 'high' } })
    fireEvent.change(assigneeSelect, { target: { value: 'agent-1' } })
    fireEvent.click(screen.getByRole('button', { name: /create task/i }))

    await waitFor(() =>
      expect(mockCreateTask).toHaveBeenCalledWith({
        groupId: 'group-1',
        params: { task: 'Modal task', message: taskDetails },
        priority: 'high',
        assignedTo: 'agent-1',
      })
    )
    await waitFor(() => {
      expect(useBoardStore.getState().columns.working.map((task) => task.id)).toContain(
        'modal-task-1'
      )
    })
    expect(mockUpdateTask).not.toHaveBeenCalled()
    expect(screen.queryByRole('dialog')).toBeNull()
    const status = screen.getByTestId('task-created-status')
    expect(status).toHaveAttribute('role', 'status')
    expect(status).toHaveTextContent(
      'Task saved on the board. Watch it there for progress, then open it when it is ready to check.'
    )
  })

  test('starts an unassigned task created from the New Task modal', async () => {
    mockUpdateTask.mockResolvedValueOnce({ ok: true, task: startedTask })
    await submitUnassignedTask()

    expect(mockUpdateTask).toHaveBeenCalledWith(unassignedTask.id, { state: 'queued' })
    expect(useBoardStore.getState().columns.working).toContainEqual(startedTask)
    expect(useBoardStore.getState().columns.backlog).toEqual([])
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  describe.each(unassignedStartCases)(
    'unassigned task start ($outcome)',
    ({ respond, expectedTask, guidance }) => {
      test('prop_state_machine_unassigned_task_start', async () => {
        respond()
        const status = await submitUnassignedTask()

        expect(mockCreateTask).toHaveBeenCalledExactlyOnceWith({
          groupId: unassignedTask.groupId,
          params: unassignedTask.params,
          priority: unassignedTask.priority,
        })
        expect(mockUpdateTask).toHaveBeenCalledExactlyOnceWith(unassignedTask.id, {
          state: 'queued',
        })
        expect(mockCreateTask).toHaveBeenCalledBefore(mockUpdateTask)
        const rows = Object.entries(useBoardStore.getState().columns).flatMap(([lane, tasks]) =>
          tasks.filter((task) => task.id === unassignedTask.id).map((task) => ({ lane, task }))
        )
        expect(rows).toEqual([{ lane: expectedTask.state, task: expectedTask }])
        expect(status).toHaveAttribute('role', 'status')
        expect(status).toHaveTextContent(guidance)
        expect(screen.queryByRole('dialog')).toBeNull()
      })
    }
  )

  test('keeps a task waiting instead of starting it before its prerequisite', async () => {
    seedProjectNavigation('p1')
    useBoardStore.getState().setSelectedGroupId('group-1')
    useBoardStore.getState().setTasks([
      {
        id: 'prerequisite-task',
        groupId: 'group-1',
        state: 'working',
        method: 'tasks/send',
        params: { task: 'Finish the first step', message: '' },
        priority: 'normal',
        progress: 25,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
    ] as never)
    mockCreateTask.mockResolvedValueOnce({
      ok: true,
      task: {
        id: 'waiting-task',
        groupId: 'group-1',
        state: 'blocked',
        blockedReason: 'waiting_dependency',
        method: 'tasks/send',
        params: {
          task: 'Start after the first step',
          message: 'Where to work:\n- Forge\n\nDone when:\n- the follow-up is complete',
          dependency_ids: ['prerequisite-task'],
        },
        priority: 'normal',
        progress: 0,
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
    })

    render(<MemoryRouter />)
    fireEvent.click(screen.getByRole('button', { name: /new task/i }))
    await waitFor(() => expect(mockGetParticipants).toHaveBeenCalledWith('all'))
    fireEvent.change(await screen.findByLabelText(/what should the agent finish/i), {
      target: { value: 'Start after the first step' },
    })
    fireEvent.change(screen.getByLabelText(/details the agent should know/i), {
      target: {
        value: 'Where to work:\n- Forge\n\nDone when:\n- the follow-up is complete',
      },
    })
    fireEvent.click(screen.getByRole('button', { name: /task options/i }))
    fireEvent.click(screen.getByRole('checkbox', { name: /Finish the first step/i }))
    fireEvent.click(screen.getByRole('button', { name: /^create task$/i }))

    await waitFor(() =>
      expect(mockCreateTask).toHaveBeenCalledWith(
        expect.objectContaining({
          params: expect.objectContaining({ dependencyIds: ['prerequisite-task'] }),
        })
      )
    )
    expect(mockUpdateTask).not.toHaveBeenCalled()
    expect(useBoardStore.getState().columns.blocked.map((task) => task.id)).toContain(
      'waiting-task'
    )
    expect(screen.getByTestId('task-created-status')).toHaveTextContent(
      'Task saved and waiting for its prerequisite tasks. It will start after all of them finish.'
    )
  })

  test('keeps a created task when starting it fails', async () => {
    mockUpdateTask.mockRejectedValueOnce(new Error('start failed'))
    const status = await submitUnassignedTask()

    expect(mockUpdateTask).toHaveBeenCalledTimes(1)
    expect(mockCreateTask).toHaveBeenCalledTimes(1)
    expect(useBoardStore.getState().columns.backlog).toContainEqual(unassignedTask)
    expect(screen.queryByRole('dialog')).toBeNull()
    expect(status).toHaveTextContent(
      'Task saved but not started. Move it to Waiting to start to retry.'
    )
  })

  test('shows beginner guidance when New Task does not return a created task', async () => {
    seedProjectNavigation('p1')
    useBoardStore.getState().setSelectedGroupId('group-1')
    mockCreateTask.mockResolvedValueOnce({ ok: true, task: null })

    render(<MemoryRouter />)
    fireEvent.click(screen.getByRole('button', { name: /new task/i }))

    await waitFor(() => expect(mockGetParticipants).toHaveBeenCalledWith('all'))
    fireEvent.change(await screen.findByLabelText(/what should the agent finish/i), {
      target: { value: 'Modal task without result' },
    })
    fireEvent.change(screen.getByLabelText(/details the agent should know/i), {
      target: {
        value:
          'Where to work:\n- src/app/features/board\n\nDone when:\n- no task result returns guidance',
      },
    })
    fireEvent.click(screen.getByRole('button', { name: /create task/i }))

    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent(
      'Add the task result, choose a project and a place for new tasks, then create the task again. The task was not created.'
    )
    expect(alert.textContent).not.toContain('task queue')
    expect(alert.textContent).not.toContain('API')
  })

  test('routes no-agent setup from New Task to Agents', async () => {
    seedProjectNavigation('p1')
    useBoardStore.getState().setSelectedGroupId('group-1')
    mockGetParticipants.mockResolvedValueOnce([])
    const onNavigate = vi.fn()

    render(<MemoryRouter onNavigate={onNavigate} />)
    fireEvent.click(screen.getByRole('button', { name: /new task/i }))

    await waitFor(() => expect(mockGetParticipants).toHaveBeenCalledWith('all'))
    expect(await screen.findByText('Connect an agent before this task can start')).toBeDefined()
    expect(screen.queryByText('No agents are online')).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: /open agents/i }))

    expect(onNavigate).toHaveBeenCalledWith('/agents')
    expect(screen.queryByRole('dialog', { name: /tell an agent what to do/i })).toBeNull()
  })

  test('routes unavailable-agent setup from New Task to Agents', async () => {
    seedProjectNavigation('p1')
    useBoardStore.getState().setSelectedGroupId('group-1')
    mockGetParticipants.mockResolvedValueOnce([
      { id: 'participant-1', agentId: 'agent-1', name: 'Busy Agent', status: 'busy' },
    ])
    const onNavigate = vi.fn()

    render(<MemoryRouter onNavigate={onNavigate} />)
    fireEvent.click(screen.getByRole('button', { name: /new task/i }))

    await waitFor(() => expect(mockGetParticipants).toHaveBeenCalledWith('all'))
    expect(
      await screen.findByText('Start or connect an agent before this task can start')
    ).toBeDefined()
    expect(screen.queryByText('No agents are available right now')).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: /open agents/i }))

    expect(onNavigate).toHaveBeenCalledWith('/agents')
    expect(screen.queryByRole('dialog', { name: /tell an agent what to do/i })).toBeNull()
  })

  test('asks for confirmation before creating from an unchanged task template', async () => {
    seedProjectNavigation('p1')
    useBoardStore.getState().setSelectedGroupId('group-1')

    render(<MemoryRouter />)
    fireEvent.click(screen.getByRole('button', { name: /new task/i }))

    await waitFor(() => expect(mockGetParticipants).toHaveBeenCalledWith('all'))
    const briefGroup = await screen.findByRole('group', { name: /task templates/i })
    expect(screen.getByText(/clear task has three plain-language parts/i)).toBeDefined()
    expect(screen.getByText('Goal')).toBeDefined()
    expect(screen.getByText(/visible change, answer, or decision/i)).toBeDefined()

    fireEvent.click(within(briefGroup).getByRole('button', { name: /fix a problem/i }))

    expect(screen.getByLabelText(/what should the agent finish/i)).toHaveValue(
      'Fix a problem you can repeat'
    )
    expect(screen.getByLabelText(/details the agent should know/i)).toHaveValue()
    expect(
      (screen.getByLabelText(/details the agent should know/i) as HTMLTextAreaElement).value
    ).toContain('What is broken:')

    fireEvent.click(screen.getByRole('button', { name: /create task/i }))
    await screen.findByTestId('task-brief-confirmation')
    expect(screen.getByText(/replace the template title/i)).toBeDefined()
    fireEvent.click(screen.getByRole('button', { name: /create task anyway/i }))

    await waitFor(() =>
      expect(mockCreateTask).toHaveBeenCalledWith({
        groupId: 'group-1',
        params: {
          task: 'Fix a problem you can repeat',
          message: expect.stringContaining('Done when:'),
        },
        priority: 'high',
      })
    )
  })

  test('lets New Task choose a project before creating', async () => {
    seedProjectNavigation(null)

    render(<MemoryRouter />)
    fireEvent.click(screen.getByRole('button', { name: /new task/i }))

    const projectSelect = await screen.findByLabelText(/project/i)
    const createButton = screen.getByRole('button', { name: /create task/i })
    expect(createButton).toBeEnabled()

    fireEvent.change(projectSelect, { target: { value: 'p1' } })
    await waitFor(() => expect(mockGetGroups).toHaveBeenCalledWith('p1'))

    fireEvent.change(await screen.findByLabelText(/what should the agent finish/i), {
      target: { value: 'Project-scoped task' },
    })
    await waitFor(() => expect(createButton).toBeEnabled())
    expect(screen.getByTestId('task-work-lane-readiness').textContent).toContain(
      'Task can be created'
    )
    fireEvent.click(createButton)
    await screen.findByTestId('task-brief-confirmation')
    fireEvent.click(screen.getByRole('button', { name: /create task anyway/i }))

    await waitFor(() =>
      expect(mockCreateTask).toHaveBeenCalledWith({
        groupId: 'group-1',
        params: { task: 'Project-scoped task', message: 'Project-scoped task' },
        priority: 'normal',
      })
    )
    expect(useNavigationStore.getState().selectedProjectId).toBe('p1')
  })

  test('requires a waiting place instead of initializing one from New Task', async () => {
    seedProjectNavigation(null)
    mockGetGroups.mockResolvedValue([])

    render(<MemoryRouter />)
    fireEvent.click(screen.getByRole('button', { name: /new task/i }))
    const projectSelect = await screen.findByLabelText(/project/i)
    const createButton = screen.getByRole('button', { name: /create task/i })
    expect(createButton).toBeEnabled()

    fireEvent.change(projectSelect, { target: { value: 'p1' } })
    await waitFor(() => expect(mockGetGroups).toHaveBeenCalledWith('p1'))

    fireEvent.change(await screen.findByLabelText(/what should the agent finish/i), {
      target: { value: 'Initialize project board' },
    })
    await waitFor(() =>
      expect(screen.getByTestId('task-work-lane-readiness').textContent).toContain(
        'Set up a place for new tasks before creating this task'
      )
    )
    expect(screen.getByText(/Create one place for new tasks to wait/i)).toBeDefined()
    expect(screen.queryByText(/Create one place for new work to wait/i)).toBeNull()
    expect(
      within(screen.getByRole('dialog', { name: /tell an agent what to do/i })).getByRole(
        'button',
        { name: /set up place/i }
      )
    ).toBeDefined()
    const previousQueueInstruction = ['agents', 'check', 'task', 'queues'].join(' ')
    expect(screen.queryByText(new RegExp(previousQueueInstruction, 'i'))).toBeNull()
    expect(screen.queryByText(/task queues/i)).toBeNull()
    expect(createButton).toBeEnabled()
    fireEvent.click(createButton)
    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('Set up a place for new tasks before saving this task.')
    expect(alert.textContent).not.toContain('task queue')
    expect(mockCreateGroup).not.toHaveBeenCalled()
    expect(mockCreateTask).not.toHaveBeenCalled()
    expect(useBoardStore.getState().selectedGroupId).toBeNull()
  }, 20_000)

  test('routes missing project setup from New Task to project settings', async () => {
    const onNavigate = vi.fn()
    render(<MemoryRouter onNavigate={onNavigate} />)
    fireEvent.click(screen.getByRole('button', { name: /set up project/i }))

    expect(onNavigate).toHaveBeenCalledWith('/settings/projects')
    expect(screen.queryByRole('dialog', { name: /tell an agent what to do/i })).toBeNull()
    expect(screen.queryByText(/no projects available/i)).toBeNull()
  })

  test('routes missing waiting place setup from New Task to Agents', async () => {
    seedProjectNavigation('p1')
    const onNavigate = vi.fn()

    render(<MemoryRouter onNavigate={onNavigate} />)
    fireEvent.click(screen.getByRole('button', { name: /set up place/i }))

    expect(onNavigate).toHaveBeenCalledWith('/agents')
    expect(screen.queryByRole('dialog', { name: /tell an agent what to do/i })).toBeNull()
  })
})
