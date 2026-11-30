import { useContextStore } from './context.store'

export type ContextRealtimeEventType =
  'context_candidate.created' | 'context_candidate.approved' | 'context_candidate.rejected'

export interface ContextRealtimeMessage {
  type: ContextRealtimeEventType
  payload?: unknown
  [key: string]: unknown
}

const MAX_SEEN_EVENTS = 512
const seenEventIds: string[] = []
const seenEventIdSet = new Set<string>()

export function handleContextWsMessage(message: ContextRealtimeMessage): void {
  const payload = objectPayload(message)
  if (!trackEventOnce(message, payload)) return

  switch (message.type) {
    case 'context_candidate.created':
      useContextStore.getState().incrementPendingCandidateCount()
      return
    case 'context_candidate.approved':
    case 'context_candidate.rejected':
      useContextStore.getState().decrementPendingCandidateCount()
  }
}

export function resetContextHandlerDedupeForTests(): void {
  seenEventIds.length = 0
  seenEventIdSet.clear()
}

function trackEventOnce(
  message: ContextRealtimeMessage,
  payload: Record<string, unknown>
): boolean {
  const eventId =
    stringField(payload.eventId ?? payload.event_id ?? payload.id ?? message.eventId) ??
    fallbackEventKey(message, payload)
  if (!eventId) return true
  if (seenEventIdSet.has(eventId)) return false

  seenEventIdSet.add(eventId)
  seenEventIds.push(eventId)
  while (seenEventIds.length > MAX_SEEN_EVENTS) {
    const stale = seenEventIds.shift()
    if (stale) seenEventIdSet.delete(stale)
  }
  return true
}

function fallbackEventKey(
  message: ContextRealtimeMessage,
  payload: Record<string, unknown>
): string | undefined {
  const candidateId = stringField(
    payload.candidateId ?? payload.candidate_id ?? message.candidateId
  )
  if (candidateId) return `${message.type}:${candidateId}`
  return undefined
}

function objectPayload(message: ContextRealtimeMessage): Record<string, unknown> {
  const nested = objectField(message.payload)
  if (nested) return nested
  const { type: _type, payload: _payload, ...rest } = message
  return rest
}

function objectField(value: unknown): Record<string, unknown> | null {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null
}

function stringField(value: unknown): string | undefined {
  return typeof value === 'string' && value.trim() ? value : undefined
}
