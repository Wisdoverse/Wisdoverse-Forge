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
    agentApiMock.deleteMessages.mockRejectedValue(new Error('HTTP 403'))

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
})
