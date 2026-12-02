import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest'
import { chatErrorMessage } from '@app/features/chat/model/chat.errors'
import { useChatStore } from '@app/features/chat/model/chat.store'

const agentApiMock = vi.hoisted(() => ({
  fetchMessages: vi.fn(),
  deleteMessages: vi.fn(),
}))

vi.mock('@app/shared/api/legacy', () => ({
  getAgentApi: () => agentApiMock,
}))

describe('chatErrorMessage', () => {
  test('maps load permission errors to agent access guidance', () => {
    expect(chatErrorMessage('load', new Error('HTTP 403'))).toBe(
      'Check conversation again to load the chat history. Ask an owner or admin to give you access to this agent.'
    )
  })

  test('maps role-required errors to agent access guidance', () => {
    const message = chatErrorMessage('load', 'owner role required')

    expect(message).toBe(
      'Check conversation again to load the chat history. Ask an owner or admin to give you access to this agent.'
    )
    expect(message).not.toContain('owner role required')
  })

  test('maps structured sign-in errors without exposing token details', () => {
    const message = chatErrorMessage('load', {
      code: '401',
      detail: 'unauthorized chat token expired',
    })

    expect(message).toBe(
      'Check conversation again to load the chat history. Sign in again, then reopen this chat.'
    )
    expect(message).not.toContain('chat token expired')
  })

  test('uses server error details for structured sign-in failures', () => {
    const message = chatErrorMessage('load', {
      serverError: 'unauthorized chat session expired',
      statusCode: '401',
    })

    expect(message).toBe(
      'Check conversation again to load the chat history. Sign in again, then reopen this chat.'
    )
    expect(message).not.toContain('chat session expired')
  })

  test('maps authorization header failures to sign-in guidance', () => {
    const message = chatErrorMessage(
      'load',
      new Error('Authorization: Bearer chat-secret-token rejected')
    )

    expect(message).toBe(
      'Check conversation again to load the chat history. Sign in again, then reopen this chat.'
    )
    expect(message).not.toContain('Authorization')
    expect(message).not.toContain('Bearer')
    expect(message).not.toContain('chat-secret-token')
  })

  test('maps structured clear conflicts to a wait and retry step', () => {
    const message = chatErrorMessage('clear', {
      reason: 'conversation delete already in progress',
      statusCode: 409,
    })

    expect(message).toBe(
      'Chat was not cleared. Wait a moment, then clear chat again if you still want to remove the messages. Another chat action is still saving.'
    )
    expect(message).not.toContain('delete already in progress')
  })

  test('maps missing conversations to an agent chat navigation step', () => {
    const message = chatErrorMessage('load', {
      detail: 'chat not found',
      statusCode: 404,
    })

    expect(message).toBe(
      'Check conversation again to load the chat history. Open Agents, choose this agent again, then open Chat. This agent or conversation may have changed.'
    )
    expect(message).not.toContain('chat not found')
    expect(message).not.toContain('Refresh the page')
  })

  test('maps structured rate limits without raw provider text', () => {
    const message = chatErrorMessage('load', {
      error: 'too many provider history reads',
      status: 429,
    })

    expect(message).toBe(
      'Check conversation again to load the chat history. Wait a minute, then choose Check conversation again. Too many chat requests are happening right now.'
    )
    expect(message).not.toContain('provider history')
  })

  test('maps server errors without exposing transport text', () => {
    const message = chatErrorMessage('clear', 'Server error (503)')

    expect(message).toBe(
      'Chat was not cleared. Wait a few minutes, then clear chat again if you still want to remove the messages. Forge could not update this chat right now. If it still fails, ask an owner or admin to check this agent chat.'
    )
    expect(message).not.toContain('503')
    expect(message).not.toContain('platform')
  })

  test('keeps unformatted service failures on the chat recovery path', () => {
    const message = chatErrorMessage('load', new Error('database unavailable while loading chat'))

    expect(message).toBe(
      'Check conversation again to load the chat history. Wait a few minutes, then choose Check conversation again. Forge could not load this conversation right now. If it still fails, ask an owner or admin to check this agent chat.'
    )
    expect(message).not.toContain('database unavailable')
    expect(message).not.toContain('Choose Check conversation again. If it still fails')
  })

  test('maps unusable conversation data without exposing raw response wording', () => {
    const message = chatErrorMessage('load', new Error('Server returned ok: false'))

    expect(message).toBe(
      'Check conversation again to load the chat history. Choose Check conversation again. Forge could not read this conversation.'
    )
    expect(message).not.toContain('ok: false')
    expect(message).not.toContain('Refresh the chat')
  })

  test('uses the visible retry action for unknown conversation load failures', () => {
    const message = chatErrorMessage('load', new Error('chat storage mismatch'))

    expect(message).toBe(
      'Check conversation again to load the chat history. Choose Check conversation again. If it still fails, ask an owner or admin to check this agent chat.'
    )
    expect(message).not.toContain('chat storage mismatch')
    expect(message).not.toContain('Try again.')
  })

  test('uses the clear chat action for unknown clear failures', () => {
    const message = chatErrorMessage('clear', new Error('chat delete failed'))

    expect(message).toBe(
      'Chat was not cleared. Clear chat again if you still want to remove the messages. If it still fails, ask an owner or admin to check this agent chat.'
    )
    expect(message).not.toContain('chat delete failed')
    expect(message).not.toContain('Try again.')
  })
})

const clearOutcomes = ['success', 'failure', 'throw'] as const

describe('useChatStore beginner errors', () => {
  beforeEach(() => {
    useChatStore.getState().reset()
    agentApiMock.fetchMessages.mockReset()
    agentApiMock.deleteMessages.mockReset()
    vi.spyOn(console, 'error').mockImplementation(() => {})
  })

  afterEach(() => {
    vi.restoreAllMocks()
    vi.unstubAllGlobals()
  })

  test('turns failed message loads into retryable guidance', async () => {
    agentApiMock.fetchMessages.mockResolvedValue({ ok: false, error: 'Server error (503)' })

    await useChatStore.getState().loadMessages('agent-1')

    expect(useChatStore.getState().error).toBe(
      'Check conversation again to load the chat history. Wait a few minutes, then choose Check conversation again. Forge could not load this conversation right now. If it still fails, ask an owner or admin to check this agent chat.'
    )
    expect(useChatStore.getState().error).not.toContain('503')
    expect(useChatStore.getState().error).not.toContain('platform')
    expect(useChatStore.getState().messagesLoading).toBe(false)
  })

  test('turns message load network exceptions into connection guidance', async () => {
    agentApiMock.fetchMessages.mockRejectedValue(new TypeError('Failed to fetch'))

    await useChatStore.getState().loadMessages('agent-1')

    expect(useChatStore.getState().error).toBe(
      'Check conversation again to load the chat history. Check your connection, then choose Check conversation again. Forge could not connect while loading this conversation.'
    )
    expect(useChatStore.getState().error).not.toContain('Failed to fetch')
  })

  test('turns clear chat failures into access guidance', async () => {
    agentApiMock.fetchMessages.mockResolvedValue({ ok: true, messages: [] })
    agentApiMock.deleteMessages.mockRejectedValue(new Error('HTTP 403'))

    await useChatStore.getState().loadMessages('agent-1')
    await useChatStore.getState().clearMessages('agent-1')

    expect(useChatStore.getState().error).toBe(
      'Chat was not cleared. Ask an owner or admin to give you access to this agent.'
    )
    expect(useChatStore.getState().error).not.toContain('HTTP 403')
  })

  test('turns event history failures into the same conversation recovery copy', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue({
        ok: false,
        status: 500,
      })
    )

    await useChatStore.getState().fetchEvents('agent-1')

    expect(useChatStore.getState().error).toBe(
      'Check conversation again to load the chat history. Wait a few minutes, then choose Check conversation again. Forge could not load this conversation right now. If it still fails, ask an owner or admin to check this agent chat.'
    )
    expect(useChatStore.getState().error).not.toContain('HTTP 500')
    expect(useChatStore.getState().loading).toBe(false)
  })

  test.each(['fetchEvents', 'loadMessages'] as const)(
    '%s discards requests from an earlier view even when that agent is selected again',
    async (load) => {
      const a = Promise.withResolvers<string>()
      const b = Promise.withResolvers<string>()
      const current = Promise.withResolvers<string>()
      const readResponse = vi
        .fn()
        .mockReturnValueOnce(a.promise)
        .mockReturnValueOnce(b.promise)
        .mockReturnValueOnce(current.promise)
      if (load === 'fetchEvents') {
        vi.stubGlobal('fetch', async () => ({
          ok: true,
          json: async () => ({
            ok: true,
            events: [
              {
                type: 'user_prompt_submit',
                id: await readResponse(),
                prompt: 'prompt',
                timestamp: 1,
              },
            ],
          }),
        }))
      } else {
        agentApiMock.fetchMessages.mockImplementation(async () => ({
          ok: true,
          messages: [{ id: await readResponse() }],
        }))
      }

      const actions = useChatStore.getState()
      const earlierA = actions[load]('agent-a')
      actions.reset()
      const earlierB = actions[load]('agent-b')
      actions.reset()
      const latestA = actions[load]('agent-a')
      current.resolve('new agent-a history')
      await latestA
      b.resolve('agent-b history')
      await earlierB
      a.reject(new Error('late failure from agent-a'))
      await earlierA

      const { agentId, turns, messages, error, loading, messagesLoading } = useChatStore.getState()
      expect(agentId).toBe('agent-a')
      expect(load === 'fetchEvents' ? turns[0]?.id : messages[0]?.id).toBe('new agent-a history')
      expect({ error, loading, messagesLoading }).toEqual({
        error: null,
        loading: false,
        messagesLoading: false,
      })
    }
  )

  test.each(clearOutcomes)('prop_concurrency_timing_clear_stays_in_chat', async (outcome) => {
    const actions = useChatStore.getState()
    for (const destination of ['loaded', 'loading', 'reset', 'return'] as const) {
      actions.reset()
      const deletion = Promise.withResolvers<{ ok: boolean; error?: string }>()
      const nextHistory = Promise.withResolvers<{
        ok: boolean
        messages: { id: string }[]
      }>()
      agentApiMock.deleteMessages.mockReturnValueOnce(deletion.promise)
      agentApiMock.fetchMessages.mockResolvedValueOnce({ ok: true, messages: [{ id: 'old-a' }] })
      await actions.loadMessages('a')
      const clear = actions.clearMessages('a')

      actions.reset()
      let nextLoad: Promise<void> | undefined
      if (destination === 'return') {
        agentApiMock.fetchMessages.mockResolvedValueOnce({ ok: true, messages: [{ id: 'b' }] })
        await actions.loadMessages('b')
        actions.reset()
      }
      const nextAgent = destination === 'return' ? 'a' : 'b'
      if (destination !== 'reset') {
        agentApiMock.fetchMessages.mockReturnValueOnce(nextHistory.promise)
        nextLoad = actions.loadMessages(nextAgent)
        if (destination === 'loaded') {
          nextHistory.resolve({ ok: true, messages: [{ id: `current-${nextAgent}` }] })
          await nextLoad
        }
      }
      agentApiMock.fetchMessages.mockResolvedValue({ ok: true, messages: [{ id: 'current-a' }] })
      const readsBeforeCompletion = agentApiMock.fetchMessages.mock.calls.length
      if (outcome === 'throw') deletion.reject(new Error('HTTP 403'))
      else deletion.resolve({ ok: outcome === 'success', error: 'HTTP 403' })
      await clear

      if (destination === 'return') {
        nextHistory.resolve({ ok: true, messages: [{ id: 'current-a' }] })
        await nextLoad
      }
      expect(agentApiMock.fetchMessages).toHaveBeenCalledTimes(
        readsBeforeCompletion + Number(destination === 'return')
      )
      expect(useChatStore.getState().error).toBeNull()
      expect(useChatStore.getState().messagesLoading).toBe(destination === 'loading')
      expect(useChatStore.getState().messages.map((row) => row.id)).toEqual(
        destination === 'loaded' || destination === 'return' ? [`current-${nextAgent}`] : []
      )
      if (destination === 'loading') {
        nextHistory.resolve({ ok: true, messages: [{ id: 'current-b' }] })
        await nextLoad
        expect(useChatStore.getState().messages.map((row) => row.id)).toEqual(['current-b'])
      }
    }
  })

  test('prop_concurrency_timing_clear_preserves_live_rows_and_rejects_old_reads', async () => {
    const actions = useChatStore.getState()
    const deletion = Promise.withResolvers<{ ok: boolean }>()
    const olderHistory = Promise.withResolvers<{ ok: boolean; messages: { id: string }[] }>()
    const freshHistory = Promise.withResolvers<{ ok: boolean; messages: { id: string }[] }>()
    const revalidating = Promise.withResolvers<void>()
    agentApiMock.fetchMessages
      .mockResolvedValueOnce({ ok: true, messages: [{ id: 'old' }] })
      .mockReturnValueOnce(olderHistory.promise)
      .mockImplementationOnce(() => {
        revalidating.resolve()
        return freshHistory.promise
      })
    agentApiMock.deleteMessages.mockReturnValueOnce(deletion.promise)
    await actions.loadMessages('a')
    const oldRead = actions.loadMessages('a')
    const clear = actions.clearMessages('a')
    const reloaded = actions.loadMessages('a')
    expect(agentApiMock.fetchMessages).toHaveBeenCalledTimes(2)
    actions.onUserMessage({ id: 'sent', agentId: 'a', content: 'new prompt' })
    actions.onMessageStart({ id: 'reply', agentId: 'a' })
    actions.onDelta('reply', 'partial')
    deletion.resolve({ ok: true })
    await revalidating.promise
    expect(agentApiMock.fetchMessages).toHaveBeenCalledTimes(3)
    expect(useChatStore.getState().messages.map((row) => row.id)).toEqual(['sent', 'reply'])
    expect(useChatStore.getState().streamingMessageId).toBe('reply')

    olderHistory.resolve({ ok: true, messages: [{ id: 'deleted-old' }] })
    await oldRead
    actions.onDelta('reply', ' reply')
    freshHistory.resolve({ ok: true, messages: [{ id: 'server-new' }, { id: 'reply' }] })
    await Promise.all([clear, reloaded])

    expect(useChatStore.getState().messages.map((row) => row.id)).toEqual(['sent', 'reply'])
    expect(useChatStore.getState().messages.find((row) => row.id === 'reply')?.content).toBe(
      'partial reply'
    )
    expect(useChatStore.getState()).toMatchObject({
      streaming: true,
      streamingMessageId: 'reply',
      messagesLoading: false,
      error: null,
    })
  })

  test('a post-clear history read cannot replace the next Agent transcript', async () => {
    const actions = useChatStore.getState()
    const deletion = Promise.withResolvers<{ ok: boolean }>()
    const fresh = Promise.withResolvers<{ ok: boolean; messages: { id: string }[] }>()
    const revalidating = Promise.withResolvers<void>()
    agentApiMock.fetchMessages
      .mockResolvedValueOnce({ ok: true, messages: [{ id: 'old-a' }] })
      .mockResolvedValueOnce({ ok: true, messages: [{ id: 'first-b' }] })
      .mockImplementationOnce(() => {
        revalidating.resolve()
        return fresh.promise
      })
      .mockResolvedValueOnce({ ok: true, messages: [{ id: 'current-b' }] })
    agentApiMock.deleteMessages.mockReturnValueOnce(deletion.promise)
    await actions.loadMessages('a')
    const clear = actions.clearMessages('a')
    await actions.loadMessages('b')
    const readingA = actions.loadMessages('a')
    expect(agentApiMock.fetchMessages).toHaveBeenCalledTimes(2)
    deletion.resolve({ ok: true })
    await revalidating.promise
    expect(agentApiMock.fetchMessages).toHaveBeenLastCalledWith('a', { limit: 50 })

    await actions.loadMessages('b')
    actions.onMessageStart({ id: 'b-live', agentId: 'b' })
    actions.onDelta('b-live', 'new B reply')
    fresh.resolve({ ok: true, messages: [{ id: 'reconciled-a' }] })
    await Promise.all([readingA, clear])

    expect(useChatStore.getState().messages.map((row) => row.id)).toEqual(['current-b', 'b-live'])
    expect(useChatStore.getState()).toMatchObject({
      agentId: 'b',
      streaming: true,
      streamingMessageId: 'b-live',
      messagesLoading: false,
      error: null,
    })
  })

  test('one DELETE settles concurrent clears and invalidates a read that began first', async () => {
    const actions = useChatStore.getState()
    const deletion = Promise.withResolvers<{ ok: boolean }>()
    const earlier = Promise.withResolvers<{ ok: boolean; messages: { id: string }[] }>()
    agentApiMock.fetchMessages.mockReturnValueOnce(earlier.promise)
    agentApiMock.deleteMessages.mockReturnValue(deletion.promise)

    const oldRead = actions.loadMessages('a')
    const first = actions.clearMessages('a')
    const second = actions.clearMessages('a')
    earlier.resolve({ ok: true, messages: [{ id: 'deleted-old' }] })
    await Promise.resolve()
    expect(agentApiMock.deleteMessages).toHaveBeenCalledTimes(1)
    expect(useChatStore.getState().messages).toEqual([])

    deletion.resolve({ ok: true })
    await Promise.all([first, second, oldRead])
    expect(useChatStore.getState()).toMatchObject({
      messages: [],
      messagesLoading: false,
      error: null,
    })
  })

  test('ordinary history loads publish persisted rows when a local message arrives', async () => {
    const actions = useChatStore.getState()
    const history = Promise.withResolvers<{ ok: boolean; messages: { id: string }[] }>()
    const messages = Array.from({ length: 50 }, (_, index) => ({ id: `persisted-${index}` }))
    agentApiMock.fetchMessages.mockReturnValueOnce(history.promise)
    const loading = actions.loadMessages('a')
    actions.onUserMessage({ id: 'local', agentId: 'a', content: 'recent prompt' })
    expect(useChatStore.getState().messages.map((row) => row.id)).toEqual(['local'])

    history.resolve({ ok: true, messages })
    await loading

    expect(useChatStore.getState()).toMatchObject({ messages, messagesLoading: false })
    expect(agentApiMock.deleteMessages).not.toHaveBeenCalled()
  })

  test('current clear succeeds without another read and a returned error keeps its transcript', async () => {
    const actions = useChatStore.getState()
    agentApiMock.fetchMessages.mockResolvedValueOnce({ ok: true, messages: [{ id: 'old' }] })
    agentApiMock.deleteMessages
      .mockResolvedValueOnce({ ok: false, error: 'HTTP 403' })
      .mockResolvedValueOnce({ ok: true })
    await actions.loadMessages('a')

    await actions.clearMessages('a')
    expect(useChatStore.getState().messages.map((row) => row.id)).toEqual(['old'])
    expect(useChatStore.getState().error).toContain('give you access to this agent')

    await actions.clearMessages('a')
    expect(useChatStore.getState()).toMatchObject({
      messages: [],
      error: null,
      messagesLoading: false,
    })
    expect(agentApiMock.fetchMessages).toHaveBeenCalledTimes(1)
  })
})
