import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { Profiler } from 'react'
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest'
import { ChatView } from '@app/features/chat/ChatView'
import { useAgentsStore, type AgentInfo } from '@app/entities/agent'
import { type Turn, useChatStore } from '@app/features/chat/model/chat.store'
import type { AgentMessageRow } from '@shared/types'
import * as legacyApi from '@app/shared/api/legacy'
import { createAgentAPI } from '@app/shared/api/legacy/AgentAPI'

const providerAgent: AgentInfo = {
  id: 'provider-agent',
  name: 'Provider Agent',
  provider: 'Anthropic',
  model: 'claude-sonnet-4-6',
  status: 'idle',
  tasksCompleted: 0,
  tasksInProgress: 0,
  successRate: 0,
  cliTool: undefined,
}

const offlineProviderAgent: AgentInfo = {
  ...providerAgent,
  status: 'offline',
}

const cliAgent: AgentInfo = {
  ...providerAgent,
  id: 'cli-agent',
  name: 'CLI Agent',
  cliTool: 'claude',
  containerId: 'container-1',
}

const offlineCliAgent: AgentInfo = {
  ...cliAgent,
  status: 'offline',
}

function message(content: string, overrides: Partial<AgentMessageRow> = {}): AgentMessageRow {
  return {
    id: overrides.id ?? 'msg-1',
    agentId: providerAgent.id,
    role: 'assistant' as const,
    content,
    tokensIn: null,
    tokensOut: null,
    model: providerAgent.model,
    finishReason: 'stop',
    createdAt: '2026-04-25T06:00:00Z',
    ...overrides,
  }
}

function turn(overrides: Partial<Turn>): Turn {
  return {
    id: 'turn-1',
    prompt: 'Investigate failing deploy',
    toolCalls: [],
    response: 'Deployment is ready',
    timestamp: Date.parse('2026-04-25T06:00:00Z'),
    ...overrides,
  }
}

function seedChatState(overrides: Partial<ReturnType<typeof useChatStore.getState>> = {}) {
  useChatStore.setState({
    agentId: useAgentsStore.getState().agents[0]?.id ?? null,
    turns: [],
    messages: [],
    loading: false,
    messagesLoading: false,
    streaming: false,
    streamingMessageId: null,
    error: null,
    fetchEvents: vi.fn().mockResolvedValue(undefined),
    loadMessages: vi.fn().mockResolvedValue(undefined),
    clearMessages: vi.fn().mockResolvedValue(undefined),
    reset: vi.fn(),
    ...overrides,
  })
}

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn()
  useAgentsStore.getState().reset()
  seedChatState()
})

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

describe('ChatView', () => {
  const previousFindHelpCopy = new RegExp(['find', 'blockers'].join('\\s+'), 'i')
  const previousHandoffLabel = 'Conversation handoff'
  const previousHandoffTitle = 'Agent updates and help needed'

  test.each([
    ['Provider', providerAgent, 'loadMessages'],
    ['Container CLI', cliAgent, 'fetchEvents'],
  ] as const)(
    'hides the previous %s history while the selected Agent loads',
    (_, previous, read) => {
      const selected = { ...previous, id: 'selected-agent', name: 'Selected Agent' }
      const previousHistory = 'An update from the previous Agent'
      const previousError = 'Could not refresh the previous Agent history'
      const pending = Promise.withResolvers<void>()
      const load = vi.fn().mockResolvedValueOnce(undefined).mockReturnValueOnce(pending.promise)
      useAgentsStore.setState({ agents: [previous, selected] })
      seedChatState({
        ...(read === 'loadMessages'
          ? { messages: [message(previousHistory)], error: previousError }
          : { turns: [turn({ response: previousHistory })] }),
        [read]: load,
      })

      const { rerender } = render(<ChatView agentId={previous.id} />)
      expect(screen.getByText(previousHistory)).toBeVisible()
      if (read === 'loadMessages')
        expect(screen.getByRole('alert')).toHaveTextContent(previousError)

      rerender(<ChatView agentId={selected.id} />)

      expect(load).toHaveBeenLastCalledWith(selected.id)
      expect(screen.queryByText(previousHistory)).not.toBeInTheDocument()
      expect(screen.queryByRole('alert')).not.toBeInTheDocument()
      pending.resolve()
    }
  )

  test('shows simple chat agent banner when agent has no cliTool', async () => {
    const loadMessages = vi.fn().mockResolvedValue(undefined)
    useAgentsStore.setState({ agents: [providerAgent] })
    seedChatState({ messages: [message('Hello from provider')], loadMessages })

    render(<ChatView agentId={providerAgent.id} />)

    const banner = screen.getByTestId('provider-agent-chat-banner')
    expect(banner).toBeInTheDocument()
    expect(within(banner).getByText('Simple chat agent')).toBeInTheDocument()
    expect(within(banner).getByText(/messages use anthropic/i)).toBeInTheDocument()
    expect(
      within(banner).getByText(
        /can answer in chat.*does not take Tasks, change files, or use computer apps/i
      )
    ).toBeInTheDocument()
    expect(
      within(banner).getByText(/Use an agent with Project files or This computer for code changes/i)
    ).toBeInTheDocument()
    expect(banner).not.toHaveTextContent(/run commands/i)
    expect(banner).not.toHaveTextContent(/workspace files/i)
    expect(banner).not.toHaveTextContent(/terminal/i)
    expect(banner).not.toHaveTextContent(/provider/i)
    expect(banner).not.toHaveTextContent(/model service/i)
    expect(banner).not.toHaveTextContent(/command window/i)
    expect(banner).not.toHaveTextContent('Chat-only AI service')
    expect(screen.getByText('Hello from provider')).toBeInTheDocument()
    await waitFor(() => expect(loadMessages).toHaveBeenCalledWith(providerAgent.id))
  })

  test('keeps simple chat input scoped away from Tasks and code changes', () => {
    useAgentsStore.setState({ agents: [providerAgent] })
    seedChatState({ messages: [] })

    render(<ChatView agentId={providerAgent.id} />)

    expect(
      screen.getByRole('textbox', { name: /message this agent/i })
    ).toHaveAccessibleDescription(
      /for Tasks or code changes, use an agent with Project files or This computer/i
    )
  })

  test('does not expose raw AI service slugs in the chat-only banner', () => {
    useAgentsStore.setState({
      agents: [
        {
          ...providerAgent,
          id: 'unknown-provider-agent',
          provider: 'future_provider',
        },
      ],
    })
    seedChatState({ messages: [] })

    render(<ChatView agentId="unknown-provider-agent" />)

    const banner = screen.getByTestId('provider-agent-chat-banner')
    expect(within(banner).getByText(/messages use Check AI service/i)).toBeInTheDocument()
    expect(banner).not.toHaveTextContent(/future_provider/i)
    expect(banner).not.toHaveTextContent(/future provider/i)
  })

  test('does not show banner for container CLI agent', async () => {
    const fetchEvents = vi.fn().mockResolvedValue(undefined)
    useAgentsStore.setState({ agents: [cliAgent] })
    seedChatState({ fetchEvents })

    render(<ChatView agentId={cliAgent.id} />)

    expect(screen.queryByTestId('provider-agent-chat-banner')).toBeNull()
    await waitFor(() => expect(fetchEvents).toHaveBeenCalledWith(cliAgent.id))
  })

  test('banner still renders with empty-state history', () => {
    useAgentsStore.setState({ agents: [providerAgent] })
    seedChatState({ messages: [] })

    render(<ChatView agentId={providerAgent.id} />)

    expect(screen.getByTestId('provider-agent-chat-banner')).toBeInTheDocument()
    expect(screen.getByTestId('conversation-empty-state')).toBeInTheDocument()
    expect(screen.getByText('Start by asking this agent')).toBeInTheDocument()
    expect(screen.getByText('Ask for one outcome at a time.')).toBeInTheDocument()
    expect(screen.getByText('Use Attention after a reply to find what needs help.')).toBeVisible()
    expect(screen.getByText(/old messages are no longer useful/i)).toBeInTheDocument()
    expect(screen.queryByText(previousFindHelpCopy)).toBeNull()
    expect(screen.queryByText(/old context/i)).toBeNull()
  })

  test('guides offline chat-only agents to AI service settings before messaging', () => {
    useAgentsStore.setState({ agents: [offlineProviderAgent] })
    seedChatState({ messages: [] })

    render(<ChatView agentId={offlineProviderAgent.id} />)

    const emptyState = screen.getByTestId('conversation-empty-state')
    expect(emptyState).toHaveTextContent(
      'This simple chat agent is not ready because its AI service needs a check. Open AI services in Settings, choose Check connection, then come back to this chat when the service shows Ready.'
    )
    expect(emptyState).not.toHaveTextContent('Open AI service settings')
    expect(emptyState).not.toHaveTextContent('Settings > AI services')
    expect(emptyState).not.toHaveTextContent('refresh the list')
    expect(emptyState).not.toHaveTextContent('return to Agents')
    expect(emptyState).not.toHaveTextContent('choose this agent again')
    expect(emptyState).not.toHaveTextContent('Start it before sending a message')
    const textbox = screen.getByRole('textbox', { name: /message this agent/i })
    expect(textbox).toBeDisabled()
    expect(textbox).toHaveAttribute(
      'placeholder',
      'Check this AI service before sending a message.'
    )
    expect(
      screen.getByText(
        'Open AI services in Settings, choose Check connection, then come back to this chat when the service shows Ready.'
      )
    ).toBeVisible()
    expect(screen.queryByText(/Open AI service settings/i)).toBeNull()
    const action = screen.getByRole('link', { name: /open ai services/i })
    expect(action).toHaveAttribute('href', '/settings/providers')
    expect(
      screen.queryByText('This agent is offline. Start it before sending a message.')
    ).toBeNull()
  })

  test('tells users when they can send while earlier messages load', () => {
    useAgentsStore.setState({ agents: [providerAgent] })
    seedChatState({
      messages: [message('Earlier reply')],
      messagesLoading: true,
    })

    render(<ChatView agentId={providerAgent.id} />)

    const textbox = screen.getByRole('textbox', { name: /message this agent/i })
    expect(textbox).toBeDisabled()
    expect(textbox).toHaveAttribute('placeholder', 'Wait for earlier messages to load.')
    expect(screen.getByRole('button', { name: /send/i })).toBeDisabled()
    expect(
      screen.getByText(
        'Wait for earlier messages to finish loading, then send your message from this chat.'
      )
    ).toBeVisible()
    expect(screen.queryByText(/You can send once loading finishes/i)).toBeNull()
  })

  test('uses check wording while updates load', () => {
    useAgentsStore.setState({ agents: [providerAgent] })
    seedChatState({ messages: [], messagesLoading: true })

    render(<ChatView agentId={providerAgent.id} />)

    expect(screen.getByText('Checking updates...')).toBeDefined()
    expect(screen.queryByText('Loading updates...')).toBeNull()
  })

  test('guides empty managed workspace history toward routed work', () => {
    useAgentsStore.setState({ agents: [cliAgent] })
    seedChatState({ turns: [] })

    render(<ChatView agentId={cliAgent.id} />)

    expect(screen.getByTestId('conversation-empty-state')).toBeInTheDocument()
    expect(screen.getByText('Send this agent a task to start updates')).toBeInTheDocument()
    expect(screen.getByText('Send work to create the first update.')).toBeInTheDocument()
    expect(
      screen.getByText(
        'Create a task from Tasks. Choose this agent directly, or choose a place for new tasks. New tasks wait there until this agent can start.'
      )
    ).toBeInTheDocument()
    expect(screen.getByTestId('conversation-empty-state')).not.toHaveTextContent('task queue')
    expect(screen.getByTestId('conversation-empty-state')).not.toHaveTextContent('where tasks wait')
    expect(screen.getByTestId('conversation-empty-state')).not.toHaveTextContent(
      'task queue that includes this agent'
    )
    expect(screen.queryByText(/assign it to this agent/i)).toBeNull()
    expect(
      screen.getByText('Check Attention once work starts to see what needs help.')
    ).toBeVisible()
    expect(
      screen.getByText('Open Agents, confirm this agent shows Ready, then return here.')
    ).toBeVisible()
    const action = screen.getByRole('link', { name: /create a task/i })
    expect(action).toHaveAttribute('href', '/tasks')
    expect(screen.getByTestId('conversation-empty-state')).not.toHaveTextContent('lane')
    expect(screen.queryByText('No updates from this agent yet')).toBeNull()
    expect(screen.queryByText('No updates captured yet')).toBeNull()
    expect(screen.queryByText(previousFindHelpCopy)).toBeNull()
  })

  test('gives offline managed workspace agents a direct Agents setup action', () => {
    useAgentsStore.setState({ agents: [offlineCliAgent] })
    seedChatState({ turns: [] })

    render(<ChatView agentId={offlineCliAgent.id} />)

    const emptyState = screen.getByTestId('conversation-empty-state')
    expect(emptyState).toHaveTextContent(
      'This agent is not ready. Open Agents, start or reconnect it, then return here when it shows Ready.'
    )
    const action = screen.getByRole('link', { name: /open agents/i })
    expect(action).toHaveAttribute('href', '/agents')
    expect(emptyState).not.toHaveTextContent('Start it before sending a message')
  })

  test('shows a clear recovery path when workspace chat history cannot load', () => {
    const fetchEvents = vi.fn().mockResolvedValue(undefined)
    useAgentsStore.setState({ agents: [cliAgent] })
    seedChatState({
      error:
        'Check conversation again to load the chat history. Check your connection, then choose Check conversation again. Forge could not connect while loading this conversation.',
      fetchEvents,
    })

    render(<ChatView agentId={cliAgent.id} />)

    const alert = screen.getByRole('alert')
    expect(alert).toHaveAttribute('aria-live', 'polite')
    expect(alert).toHaveTextContent('Check this conversation')
    expect(alert).toHaveTextContent('Check your connection, then choose Check conversation again.')
    expect(alert).not.toHaveTextContent('HTTP')
    expect(alert).not.toHaveTextContent('Failed to fetch')

    fireEvent.click(screen.getByRole('button', { name: /check conversation again/i }))
    expect(fetchEvents).toHaveBeenCalledWith(cliAgent.id)
  })

  test('shows provider chat errors as attention without raw transport details', () => {
    useAgentsStore.setState({ agents: [providerAgent] })
    seedChatState({
      messages: [message('Earlier answer')],
      error:
        'Check conversation again to load the chat history. Wait a few minutes, then choose Check conversation again. Forge could not load this conversation right now. If it still fails, ask an owner or admin to check this agent chat.',
    })

    render(<ChatView agentId={providerAgent.id} />)

    const alert = screen.getByRole('alert')
    expect(alert).toHaveAttribute('aria-live', 'polite')
    expect(alert).toHaveTextContent('Check this conversation')
    expect(alert).toHaveTextContent('ask an owner or admin to check this agent chat')
    expect(alert).not.toHaveTextContent('HTTP 500')
    expect(alert).not.toHaveTextContent('Server error')
    expect(screen.getByText('Earlier answer')).toBeInTheDocument()
  })

  test('summarizes provider conversation handoff and filters updates', () => {
    useAgentsStore.setState({ agents: [providerAgent] })
    seedChatState({
      messages: [
        message('Please check the billing flow', {
          id: 'user-1',
          role: 'user',
          content: 'Please check the billing flow',
        }),
        message('Billing flow is blocked by a missing secret', {
          id: 'assistant-1',
          content: 'Billing flow is blocked by a missing secret',
          finishReason: 'error',
        }),
        message('Settings page shipped', {
          id: 'assistant-2',
          content: 'Settings page shipped',
          createdAt: '2026-04-25T06:10:00Z',
        }),
        message('Internal sender is not listed yet', {
          id: 'future-role',
          role: 'function_call' as never,
          content: 'Internal sender is not listed yet',
        }),
        message('Sender is still loading', {
          id: 'blank-role',
          role: '' as never,
          content: 'Sender is still loading',
        }),
      ],
    })

    render(<ChatView agentId={providerAgent.id} />)

    expect(screen.getByTestId('conversation-handoff-summary')).toBeInTheDocument()
    expect(screen.getByText('Conversation summary')).toBeInTheDocument()
    expect(screen.getByText('Updates and next steps')).toBeInTheDocument()
    expect(screen.queryByText(previousHandoffLabel)).toBeNull()
    expect(screen.queryByText(previousHandoffTitle)).toBeNull()
    expect(
      screen.getByPlaceholderText('Search chat updates or help requests...')
    ).toBeInTheDocument()
    expect(screen.queryByPlaceholderText('Search updates, help requests, work steps...')).toBeNull()
    expect(
      screen.getByRole('searchbox', { name: /search conversation/i })
    ).toHaveAccessibleDescription(/use show all updates to return to the full conversation/i)
    expect(screen.getByTestId('conversation-result-count')).toHaveAttribute('role', 'status')
    expect(screen.getByTestId('conversation-result-count')).toHaveAttribute('aria-live', 'polite')
    expect(screen.getByTestId('conversation-result-count')).toHaveTextContent(
      'Showing 5 of 5 updates'
    )
    expect(
      within(screen.getByTestId('conversation-metric-operator')).getByText('Your messages')
    ).toBeInTheDocument()
    expect(
      within(screen.getByTestId('conversation-metric-operator')).getByText('1')
    ).toBeInTheDocument()
    expect(
      within(screen.getByTestId('conversation-metric-agent')).getByText('2')
    ).toBeInTheDocument()
    expect(
      within(screen.getByTestId('conversation-metric-attention')).getByText('1')
    ).toBeInTheDocument()
    expect(screen.queryByTestId('conversation-metric-tools')).toBeNull()
    expect(screen.getAllByText('You').length).toBeGreaterThan(0)
    expect(screen.getAllByText('Agent').length).toBeGreaterThan(0)
    expect(screen.getByText('Check message sender')).toBeInTheDocument()
    expect(screen.getByText('Open this chat again to load the sender')).toBeInTheDocument()
    expect(screen.queryByText('Refresh chat to load sender')).toBeNull()
    expect(screen.queryByText('Message needs review')).toBeNull()
    expect(screen.queryByText(/^user$/i)).toBeNull()
    expect(screen.queryByText(/^assistant$/i)).toBeNull()
    expect(screen.queryByText(/function_call/i)).toBeNull()

    const filters = screen.getByTestId('conversation-filter-group')
    expect(
      within(filters).getByRole('button', { name: /show your messages, 1 matching update/i })
    ).toBeInTheDocument()
    expect(within(filters).queryByRole('button', { name: /show work steps/i })).toBeNull()
    fireEvent.click(
      within(filters).getByRole('button', {
        name: /show updates that need your next step, 1 matching update/i,
      })
    )
    expect(screen.getByText('Billing flow is blocked by a missing secret')).toBeInTheDocument()
    expect(screen.queryByText('Settings page shipped')).toBeNull()
    expect(screen.getByTestId('conversation-result-count')).toHaveTextContent(
      'Showing 1 of 5 updates'
    )

    fireEvent.change(screen.getByTestId('conversation-search'), {
      target: { value: 'missing-term' },
    })
    const emptyState = screen.getByTestId('conversation-filter-empty')
    expect(emptyState).toBeInTheDocument()
    expect(emptyState).toHaveAttribute('role', 'status')
    expect(emptyState).toHaveAttribute('aria-live', 'polite')
    expect(
      within(emptyState).getByText('Search and selected view are hiding updates')
    ).toBeInTheDocument()
    expect(within(emptyState).getByText(/useful updates may be hidden/i)).toBeInTheDocument()
    expect(
      within(emptyState).getByText('Next: show all updates, then search again with one short word.')
    ).toBeInTheDocument()
    expect(within(emptyState).getByText(/search again with one short word/i)).toBeInTheDocument()
    expect(emptyState).not.toHaveTextContent('clear filters')
    expect(emptyState).not.toHaveTextContent('review every update')
    expect(emptyState).not.toHaveTextContent('No conversation updates match the current filters.')
    expect(emptyState).not.toHaveTextContent('Try All, Attention, or a shorter search term.')
    fireEvent.click(within(emptyState).getByRole('button', { name: /show all updates/i }))
    expect(screen.getByTestId('conversation-search')).toHaveValue('')
    expect(screen.getByText('Settings page shipped')).toBeInTheDocument()
    expect(screen.queryByText('Simple chat agents cannot change project files')).toBeNull()
    expect(screen.queryByText(/file work/i)).toBeNull()
    expect(screen.queryByText(/send a file-work task/i)).toBeNull()
    expect(screen.queryByText(/Assign a task to see work steps/i)).toBeNull()
    expect(screen.queryByText(/assign a task so work steps can appear/i)).toBeNull()
    expect(screen.queryByText('No work steps have been reported yet')).toBeNull()
    expect(screen.queryByText('No work steps are showing yet')).toBeNull()
  })

  test('explains empty project-file work steps with a concrete Task path', () => {
    useAgentsStore.setState({ agents: [cliAgent] })
    seedChatState({
      turns: [
        turn({
          id: 'turn-without-tool',
          prompt: 'Summarize status',
          toolCalls: [],
          response: 'Status is ready',
        }),
      ],
    })

    render(<ChatView agentId={cliAgent.id} />)

    const filters = screen.getByTestId('conversation-filter-group')
    fireEvent.click(
      within(filters).getByRole('button', { name: /show work steps, 0 matching updates/i })
    )

    const emptyState = screen.getByTestId('conversation-filter-empty')
    expect(emptyState).toHaveTextContent('Send a Task that changes project files to see work steps')
    expect(emptyState).toHaveTextContent(
      'Work steps appear when an agent with Project files or This computer shows what changed, what it checked, or what needs help.'
    )
    expect(emptyState).toHaveTextContent(
      'Next: use All to see chat updates, or create a Task that needs project files or code changes.'
    )
    expect(emptyState).not.toHaveTextContent('commands')
    expect(emptyState).not.toHaveTextContent('live work access')
    expect(emptyState).not.toHaveTextContent('file-work task')
    expect(emptyState).not.toHaveTextContent('file work')
  })

  test('searches provider chat by visible message text only', () => {
    useAgentsStore.setState({ agents: [providerAgent] })
    seedChatState({
      messages: [
        message('Billing answer is ready', {
          id: 'assistant-visible',
          model: 'claude-sonnet-hidden',
          finishReason: 'internal-stop',
        }),
      ],
    })

    render(<ChatView agentId={providerAgent.id} />)

    fireEvent.change(screen.getByTestId('conversation-search'), {
      target: { value: 'claude-sonnet-hidden' },
    })

    const emptyState = screen.getByTestId('conversation-filter-empty')
    expect(
      within(emptyState).getByText('Search did not find a conversation update')
    ).toBeInTheDocument()
    expect(screen.queryByText('Billing answer is ready')).toBeNull()

    fireEvent.click(within(emptyState).getByRole('button', { name: /show all updates/i }))
    fireEvent.change(screen.getByTestId('conversation-search'), {
      target: { value: 'billing answer' },
    })

    expect(screen.getByText('Billing answer is ready')).toBeInTheDocument()
    expect(screen.queryByText('claude-sonnet-hidden')).toBeNull()
    expect(screen.queryByText('internal-stop')).toBeNull()
  })

  test('searches managed workspace chat by safe work-step text only', () => {
    useAgentsStore.setState({ agents: [cliAgent] })
    seedChatState({
      turns: [
        turn({
          id: 'turn-with-secret',
          prompt: 'Check deploy',
          response: 'Deploy check finished',
          toolCalls: [
            {
              toolUseId: 'tool-1',
              tool: 'bash',
              input: { command: 'npm test', apiKey: 'secret-token-42' },
              success: true,
            },
          ],
        }),
      ],
    })

    render(<ChatView agentId={cliAgent.id} />)

    expect(screen.getByText('Deploy check finished')).toBeInTheDocument()
    expect(screen.getByText(/agent saved a work step/i)).toBeInTheDocument()
    fireEvent.change(screen.getByTestId('conversation-search'), {
      target: { value: 'secret-token-42' },
    })

    const emptyState = screen.getByTestId('conversation-filter-empty')
    expect(
      within(emptyState).getByText('Search did not find a conversation update')
    ).toBeInTheDocument()
    expect(screen.queryByText('Deploy check finished')).toBeNull()
  })

  test('keeps chat usable when saved work-step details cannot be serialized', () => {
    const circularOutput: Record<string, unknown> = {
      summary: 'Saved setup details',
    }
    circularOutput.self = circularOutput
    useAgentsStore.setState({ agents: [cliAgent] })
    seedChatState({
      turns: [
        turn({
          id: 'turn-circular-tool-output',
          prompt: 'Check setup details',
          response: 'Setup details are saved',
          toolCalls: [
            {
              toolUseId: 'tool-circular',
              tool: 'future_tool_runner',
              input: { summary: 'Check setup' },
              output: circularOutput,
              success: true,
            },
          ],
        }),
      ],
    })

    render(<ChatView agentId={cliAgent.id} />)

    expect(screen.getByText('Setup details are saved')).toBeInTheDocument()
    expect(screen.getByText(/Agent saved a work step/i)).toBeInTheDocument()
    expect(screen.getByTestId('conversation-result-count')).toHaveTextContent(
      'Showing 1 of 1 update'
    )
  })

  test('explains an empty You filter without operator jargon', () => {
    useAgentsStore.setState({ agents: [providerAgent] })
    seedChatState({
      messages: [
        message('Settings page shipped', {
          id: 'assistant-1',
          content: 'Settings page shipped',
        }),
      ],
    })

    render(<ChatView agentId={providerAgent.id} />)

    const filters = screen.getByTestId('conversation-filter-group')
    fireEvent.click(
      within(filters).getByRole('button', { name: /show your messages, 0 matching updates/i })
    )

    const emptyState = screen.getByTestId('conversation-filter-empty')
    expect(emptyState).toHaveTextContent('Send a message to see your requests here')
    expect(emptyState).toHaveTextContent('This view only shows requests you sent.')
    expect(emptyState).not.toHaveTextContent('No messages from you in this view yet')
    expect(emptyState).not.toHaveTextContent('You filter')
    expect(emptyState).not.toHaveTextContent('operator')
  })

  test('explains an empty Agent view without filter jargon', () => {
    useAgentsStore.setState({ agents: [providerAgent] })
    seedChatState({
      messages: [
        message('Please check the setup', {
          id: 'user-only',
          role: 'user',
          content: 'Please check the setup',
        }),
      ],
    })

    render(<ChatView agentId={providerAgent.id} />)

    const filters = screen.getByTestId('conversation-filter-group')
    fireEvent.click(
      within(filters).getByRole('button', { name: /show agent replies, 0 matching updates/i })
    )

    const emptyState = screen.getByTestId('conversation-filter-empty')
    expect(emptyState).toHaveTextContent('Wait for the agent reply, or use All')
    expect(emptyState).toHaveTextContent(
      'This view only shows answers or progress notes from the agent.'
    )
    expect(emptyState).toHaveTextContent('use All to see the full history')
    expect(emptyState).not.toHaveTextContent('Agent filter')
    expect(emptyState).not.toHaveTextContent('No updates in Agent yet')
  })

  test('explains an empty Attention filter with the next place to check', () => {
    useAgentsStore.setState({ agents: [providerAgent] })
    seedChatState({
      messages: [
        message('Settings page shipped', {
          id: 'assistant-1',
          content: 'Settings page shipped',
        }),
      ],
    })

    render(<ChatView agentId={providerAgent.id} />)

    const filters = screen.getByTestId('conversation-filter-group')
    fireEvent.click(
      within(filters).getByRole('button', {
        name: /show updates that need your next step, 0 matching updates/i,
      })
    )

    const emptyState = screen.getByTestId('conversation-filter-empty')
    expect(emptyState).toHaveTextContent('Use All if you expected a next step')
    expect(emptyState).toHaveTextContent('No message needs your next step in this view.')
    expect(emptyState).toHaveTextContent('use All to read the full conversation')
    expect(emptyState).not.toHaveTextContent('No help requests are open')
  })

  test('summarizes CLI turns with tools and failed tool attention', async () => {
    const fetchEvents = vi.fn().mockResolvedValue(undefined)
    useAgentsStore.setState({ agents: [cliAgent] })
    seedChatState({
      fetchEvents,
      turns: [
        turn({
          id: 'turn-success',
          prompt: 'Run typecheck',
          toolCalls: [
            {
              toolUseId: 'tool-1',
              tool: 'shell',
              input: { command: 'npm run typecheck' },
              success: true,
            },
          ],
          response: 'Typecheck passed',
        }),
        turn({
          id: 'turn-failed',
          prompt: 'Deploy preview',
          toolCalls: [
            {
              toolUseId: 'tool-2',
              tool: 'deploy',
              input: { target: 'preview' },
              output: { error: 'Missing token' },
              success: false,
            },
          ],
          response: 'Deploy failed because credentials are missing',
        }),
      ],
    })

    render(<ChatView agentId={cliAgent.id} />)

    await waitFor(() => expect(fetchEvents).toHaveBeenCalledWith(cliAgent.id))
    expect(
      within(screen.getByTestId('conversation-metric-operator')).getByText('2')
    ).toBeInTheDocument()
    expect(
      within(screen.getByTestId('conversation-metric-agent')).getByText('2')
    ).toBeInTheDocument()
    expect(
      within(screen.getByTestId('conversation-metric-tools')).getByText('Work steps')
    ).toBeInTheDocument()
    expect(
      within(screen.getByTestId('conversation-metric-tools')).getByText('2')
    ).toBeInTheDocument()
    expect(
      within(screen.getByTestId('conversation-metric-attention')).getByText('1')
    ).toBeInTheDocument()

    const filters = screen.getByTestId('conversation-filter-group')
    expect(
      within(filters).getByRole('button', { name: /show work steps, 2 matching updates/i })
    ).toBeInTheDocument()
    fireEvent.click(
      within(filters).getByRole('button', {
        name: /show updates that need your next step, 1 matching update/i,
      })
    )
    expect(screen.getByText(/Deploy failed because credentials are missing/i)).toBeInTheDocument()
    expect(screen.queryByText(/Typecheck passed/i)).toBeNull()
  })
})

const historyCompletionOrders = [
  [0, 1, 2],
  [0, 2, 1],
  [1, 0, 2],
  [1, 2, 0],
  [2, 0, 1],
  [2, 1, 0],
] as const
const historyCases = [providerAgent, cliAgent].flatMap((agent) =>
  [providerAgent, cliAgent].flatMap((other) =>
    historyCompletionOrders.flatMap((order) =>
      [false, true].map((latestFails) => ({ agent, other, order, latestFails }))
    )
  )
)

function historyUrl(agent: AgentInfo) {
  return `/api/v1/agents/${agent.id}/${agent.cliTool ? 'events?limit=200' : 'messages?limit=50'}`
}

function historyResponse(agent: AgentInfo, id: string) {
  return Response.json(
    agent.cliTool
      ? { ok: true, events: [{ type: 'user_prompt_submit', id, prompt: id, timestamp: 1 }] }
      : { ok: true, messages: [message(id, { id, agentId: agent.id })] }
  )
}

function historyFailure(status: number) {
  return Response.json({ ok: false, error: `HTTP ${status}` }, { status })
}

test.each(historyCases)('prop_ui_state_latest_agent_history_wins', async (scenario) => {
  const { agent, other, order, latestFails } = scenario
  const previous = { ...other, id: 'agent-b', name: 'Other Agent' }
  const agents = [agent, previous, agent]
  const historyIds = ['Earlier A history', 'Earlier B history', 'Latest A history']
  const previousHistory = 'Already loaded Agent history'
  const replies = historyIds.map(() => Promise.withResolvers<Response>())
  const afterClose = Promise.withResolvers<Response>()
  const fetchHistory = vi
    .fn<typeof fetch>()
    .mockResolvedValueOnce(
      latestFails ? historyFailure(403) : historyResponse(previous, previousHistory)
    )
  for (const { promise } of [...replies, afterClose]) fetchHistory.mockReturnValueOnce(promise)
  vi.stubGlobal('fetch', fetchHistory)
  vi.spyOn(legacyApi, 'getAgentApi').mockReturnValue(
    createAgentAPI('/api/v1', () => ({}), fetchHistory)
  )
  useAgentsStore.setState({ agents: [agent, previous] })
  useChatStore.setState(useChatStore.getInitialState())

  const visibleHistory = () =>
    [previousHistory, ...historyIds].filter((id) => document.body.textContent?.includes(id))
  const visibleError = () => document.querySelector('[role="alert"]')?.textContent ?? null
  let firstSwitchCommit: { history: string[]; error: string | null } | undefined
  const chat = (id: string) => (
    <Profiler
      id="chat"
      onRender={() => {
        if (id === agent.id)
          firstSwitchCommit ??= { history: visibleHistory(), error: visibleError() }
      }}
    >
      <ChatView agentId={id} />
    </Profiler>
  )
  const { rerender, unmount } = render(chat(previous.id))
  if (latestFails) expect(await screen.findByRole('alert')).toBeVisible()
  else expect(await screen.findByText(previousHistory)).toBeVisible()
  for (const { id } of agents) rerender(chat(id))
  expect(fetchHistory.mock.calls.map(([url]) => url)).toEqual([previous, ...agents].map(historyUrl))
  // Passive cleanup can erase stale content after the first commit for the new Agent.
  expect
    .soft(firstSwitchCommit, 'the first commit after switching Agents')
    .toEqual({ history: [], error: null })

  const statuses = latestFails ? [200, 500, 404] : [403, 200, 200]
  for (const [completed, index] of order.entries()) {
    await act(async () => {
      replies[index].resolve(
        statuses[index] === 200
          ? historyResponse(agents[index], historyIds[index])
          : historyFailure(statuses[index])
      )
    })
    const latestFinished = order.indexOf(2) <= completed
    const history = latestFinished && !latestFails ? [historyIds[2]] : []
    const error =
      latestFinished && latestFails
        ? expect.stringContaining('This agent or conversation may have changed.')
        : null
    const cli = Boolean(agent.cliTool)
    const state = useChatStore.getState()
    const step = `${historyUrl(agent)}, ${historyUrl(previous)}, order ${order}, completed ${index}, latest HTTP ${statuses[2]}`
    expect
      .soft(
        {
          turns: state.turns.map(({ id }) => id),
          messages: state.messages.map(({ id }) => id),
          loading: state.loading,
          messagesLoading: state.messagesLoading,
          error: state.error,
        },
        `${step}: stored history`
      )
      .toEqual({
        turns: cli ? history : [],
        messages: cli ? [] : history,
        loading: cli && !latestFinished,
        messagesLoading: !cli && !latestFinished,
        error,
      })
    expect
      .soft({ history: visibleHistory(), error: visibleError() }, `${step}: visible history`)
      .toEqual({ history, error })
  }

  rerender(chat(previous.id))
  expect(fetchHistory.mock.lastCall?.[0]).toBe(historyUrl(previous))
  unmount()
  await act(async () => afterClose.resolve(historyResponse(previous, 'History after closing')))
  expect
    .soft(useChatStore.getState(), 'a read cannot repopulate the store after unmount')
    .toMatchObject({
      turns: [],
      messages: [],
      loading: false,
      messagesLoading: false,
      error: null,
    })
})
