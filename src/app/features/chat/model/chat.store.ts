import { create } from 'zustand'
import type { ClaudeEvent } from '@shared/types/events'
import type { AgentMessageRow } from '@shared/types'
import { getAgentApi } from '@app/shared/api/legacy'
import { authFetch } from '@app/shared/api/authFetch'
import { extractApiError } from '@app/shared/api/agent-api-types'
import { chatErrorMessage } from './chat.errors'

// ============================================================================
// Types
// ============================================================================

export interface ToolCall {
  toolUseId: string
  tool: string
  input: Record<string, unknown>
  output?: Record<string, unknown>
  success?: boolean
  duration?: number
}

export interface Turn {
  id: string
  prompt?: string
  toolCalls: ToolCall[]
  response?: string
  timestamp: number
}

interface ChatState {
  agentId: string | null
  historyKind: 'events' | 'messages' | null
  // Existing CLI-tool event-grouped model (unchanged):
  turns: Turn[]
  /** Set by fetchEvents — CLI event-grouping path (turn-based view). */
  loading: boolean
  error: string | null
  fetchEvents: (agentId: string) => Promise<void>
  reset: () => void

  // Provider+prompt streaming model:
  messages: AgentMessageRow[]
  streaming: boolean
  streamingMessageId: string | null
  /** Set by loadMessages — SSE/provider+prompt chat history path. */
  messagesLoading: boolean

  loadMessages: (agentId: string) => Promise<void>
  /** Optimistically append a user-role message before the assistant stream starts. */
  onUserMessage: (row: { id: string; agentId: string; content: string }) => void
  onMessageStart: (frame: { id: string; agentId: string; model?: string }) => void
  onDelta: (id: string, text: string) => void
  onMessageStop: (
    id: string,
    finishReason: string,
    tokensIn?: number | null,
    tokensOut?: number | null
  ) => void
  onStreamError: (message: string) => void
  clearMessages: (agentId: string) => Promise<void>
  resetMessages: () => void
}

// ============================================================================
// Turn Grouping
// ============================================================================

function groupEventsIntoTurns(events: ClaudeEvent[]): Turn[] {
  const turns: Turn[] = []
  let current: Turn | null = null

  // Events arrive newest-first from the API; reverse for chronological processing
  const sorted = [...events].sort((a, b) => a.timestamp - b.timestamp)

  for (const event of sorted) {
    switch (event.type) {
      case 'user_prompt_submit': {
        // Start a new turn
        if (current) turns.push(current)
        current = {
          id: event.id,
          prompt: event.prompt,
          toolCalls: [],
          timestamp: event.timestamp,
        }
        break
      }
      case 'pre_tool_use': {
        if (!current) {
          current = {
            id: event.id,
            toolCalls: [],
            timestamp: event.timestamp,
          }
        }
        current.toolCalls.push({
          toolUseId: event.toolUseId,
          tool: event.tool,
          input: event.toolInput,
        })
        break
      }
      case 'post_tool_use': {
        if (current) {
          const tc = current.toolCalls.find((t) => t.toolUseId === event.toolUseId)
          if (tc) {
            tc.output = event.toolResponse
            tc.success = event.success
            tc.duration = event.duration
          }
        }
        break
      }
      case 'stop': {
        if (!current) {
          current = {
            id: event.id,
            toolCalls: [],
            timestamp: event.timestamp,
          }
        }
        current.response = event.response
        turns.push(current)
        current = null
        break
      }
      default:
        // Ignore lifecycle events (session_start, session_end, etc.)
        break
    }
  }

  // Push any incomplete turn
  if (current) turns.push(current)

  return turns
}

// ============================================================================
// Store
// ============================================================================

const initialState = {
  agentId: null,
  historyKind: null,
  turns: [] as Turn[],
  loading: false,
  error: null as string | null,
  messages: [] as AgentMessageRow[],
  streaming: false,
  streamingMessageId: null as string | null,
  messagesLoading: false,
}

let historyRequest = 0
interface PendingClear {
  promise: Promise<void>
  ownsView: boolean
  deleted: boolean
}
const pendingClears = new Map<string, PendingClear>()
const TURN_REFRESH_DELAY_MS = 300
let turnRefreshTimer: ReturnType<typeof setTimeout> | undefined
let turnsInvalidated = false

function clearTurnRefresh() {
  clearTimeout(turnRefreshTimer)
  turnRefreshTimer = undefined
  turnsInvalidated = false
}

export function invalidateChatTurns(agentId = useChatStore.getState().agentId) {
  const chat = useChatStore.getState()
  if (!agentId || chat.agentId !== agentId || chat.historyKind !== 'events') return
  turnsInvalidated = true
  if (chat.loading || turnRefreshTimer !== undefined) return
  turnRefreshTimer = setTimeout(() => {
    void useChatStore.getState().fetchEvents(agentId)
  }, TURN_REFRESH_DELAY_MS)
}

function beginHistoryRequest(agentId: string, kind: 'events' | 'messages') {
  clearTurnRefresh()
  const request = ++historyRequest
  const previous = useChatStore.getState()
  if (previous.agentId !== agentId || previous.historyKind !== kind) {
    releaseClearView(previous.agentId)
  }
  useChatStore.setState((state) => ({
    ...(state.agentId === agentId ? {} : initialState),
    agentId,
    historyKind: kind,
    error: null,
    loading: kind === 'events',
    messagesLoading: kind === 'messages',
  }))
  return () => request === historyRequest && useChatStore.getState().agentId === agentId
}

function releaseClearView(agentId: string | null) {
  const clear = agentId ? pendingClears.get(agentId) : undefined
  if (clear) clear.ownsView = false
}

export const useChatStore = create<ChatState>((set, get) => ({
  ...initialState,

  fetchEvents: async (agentId: string) => {
    const isCurrent = beginHistoryRequest(agentId, 'events')
    try {
      const res = await authFetch(`/api/v1/agents/${encodeURIComponent(agentId)}/events?limit=200`)
      if (!res.ok) {
        throw new Error(`HTTP ${res.status}`)
      }
      const data = (await res.json()) as { ok: boolean; events: ClaudeEvent[] }
      if (!data.ok) {
        throw new Error('Server returned ok: false')
      }
      if (isCurrent()) set({ turns: groupEventsIntoTurns(data.events), loading: false })
    } catch (err) {
      if (isCurrent()) set({ loading: false, error: chatErrorMessage('load', err) })
    } finally {
      if (isCurrent() && turnsInvalidated) invalidateChatTurns(agentId)
    }
  },

  reset: () => {
    clearTurnRefresh()
    releaseClearView(get().agentId)
    historyRequest++
    set(initialState)
  },

  loadMessages: async (agentId: string) => {
    const isCurrent = beginHistoryRequest(agentId, 'messages')
    const pending = pendingClears.get(agentId)
    if (pending) await pending.promise
    if (!isCurrent()) return
    const started = get()
    try {
      const api = getAgentApi()
      const result = await api.fetchMessages(agentId, { limit: 50 })
      if (!isCurrent()) return
      const clear = pendingClears.get(agentId)
      if (clear) await clear.promise
      if (!isCurrent()) return
      if (result.ok && result.messages) {
        const current = get()
        // A server snapshot cannot identify an optimistic prompt. Keep the
        // local transcript if a send or stream overlapped this read.
        const hasLiveMessages =
          pending?.deleted &&
          (started.streaming ||
            current.streaming ||
            current.messages !== started.messages ||
            started.messages.length > 0)
        set({
          messages: hasLiveMessages ? current.messages : result.messages,
          messagesLoading: false,
        })
      } else {
        set({
          messagesLoading: false,
          error: chatErrorMessage('load', extractApiError(result, 'Failed to load messages')),
        })
      }
    } catch (err) {
      if (!isCurrent()) return
      const clear = pendingClears.get(agentId)
      if (clear) await clear.promise
      if (!isCurrent()) return
      console.error('loadMessages failed:', err)
      set({
        messagesLoading: false,
        error: chatErrorMessage('load', err),
      })
    }
  },

  onUserMessage: (row) =>
    set((s) => {
      // Idempotent against accidental double-fire (e.g., re-entrant send).
      if (s.messages.some((m) => m.id === row.id)) return s
      return {
        messages: [
          ...s.messages,
          {
            id: row.id,
            agentId: row.agentId,
            role: 'user' as const,
            content: row.content,
            tokensIn: null,
            tokensOut: null,
            model: null,
            finishReason: null,
            createdAt: new Date().toISOString(),
          },
        ],
      }
    }),

  onMessageStart: ({ id, agentId, model }) =>
    set((s) => {
      // Idempotent against duplicate start frames (SSE reconnect).
      if (s.messages.some((m) => m.id === id)) {
        return { streaming: true, streamingMessageId: id }
      }
      return {
        streaming: true,
        streamingMessageId: id,
        messages: [
          ...s.messages,
          {
            id,
            agentId,
            role: 'assistant' as const,
            content: '',
            tokensIn: null,
            tokensOut: null,
            model: model ?? null,
            finishReason: null,
            createdAt: new Date().toISOString(),
          },
        ],
      }
    }),

  onDelta: (id, text) =>
    set((s) => ({
      messages: s.messages.map((m) => (m.id === id ? { ...m, content: m.content + text } : m)),
    })),

  onMessageStop: (id, finishReason, tokensIn, tokensOut) =>
    set((s) => ({
      streaming: false,
      streamingMessageId: null,
      messages: s.messages.map((m) =>
        m.id === id
          ? {
              ...m,
              tokensIn: tokensIn ?? m.tokensIn,
              tokensOut: tokensOut ?? m.tokensOut,
              finishReason,
            }
          : m
      ),
    })),

  onStreamError: (msg) =>
    set((s) => ({
      streaming: false,
      streamingMessageId: null,
      error: msg,
      messages: s.streamingMessageId
        ? s.messages.map((m) =>
            m.id === s.streamingMessageId ? { ...m, finishReason: 'error' } : m
          )
        : s.messages,
    })),

  clearMessages: (agentId: string) => {
    const existing = pendingClears.get(agentId)
    if (existing) return existing.promise

    const started = get()
    const generation = historyRequest
    const oldIds = new Set(started.messages.map(({ id }) => id))
    const clear: PendingClear = {
      ownsView: started.agentId === agentId && started.historyKind === 'messages',
      deleted: false,
      promise: Promise.resolve()
        .then(async () => {
          try {
            const result = await getAgentApi().deleteMessages(agentId)
            clear.deleted = result.ok
            if (!clear.ownsView) return
            if (!result.ok) {
              set({
                error: chatErrorMessage('clear', extractApiError(result, 'Failed to clear chat')),
              })
              return
            }

            const current = get()
            const readWaitedForClear = generation !== historyRequest
            if (!readWaitedForClear) historyRequest++
            set({
              messages: current.messages.filter(
                ({ id }) =>
                  !oldIds.has(id) ||
                  id === started.streamingMessageId ||
                  id === current.streamingMessageId
              ),
              messagesLoading: readWaitedForClear && current.messagesLoading,
              error: current.error === started.error ? null : current.error,
            })
          } catch (err) {
            if (!clear.ownsView) return
            console.error('clearMessages failed:', err)
            set({ error: chatErrorMessage('clear', err) })
          }
        })
        .finally(() => pendingClears.delete(agentId)),
    }
    pendingClears.set(agentId, clear)
    return clear.promise
  },

  resetMessages: () => {
    const current = get()
    if (current.historyKind === 'messages') {
      releaseClearView(current.agentId)
      historyRequest++
    }
    set({ messages: [], streaming: false, streamingMessageId: null, messagesLoading: false })
  },
}))

export function useChatTranscript(agentId: string) {
  return useChatStore((state) => (state.agentId === agentId ? state : initialState))
}
