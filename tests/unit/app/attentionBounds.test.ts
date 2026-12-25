import { afterEach, describe, expect, it, vi } from 'vitest'
import { useFeedStore } from '@app/entities/feed'
import { dispatchWsMessage } from '@app/hooks/useWsDispatch'

const traces: {
  name: string
  clockStep: number
  phases: { arrivals: number; dismissAt?: number }[]
}[] = [
  {
    name: 'bursts at capacity',
    clockStep: 1,
    phases: [{ arrivals: 99 }, { arrivals: 1 }, { arrivals: 1 }, { arrivals: 35 }],
  },
  {
    name: 'a same-millisecond burst',
    clockStep: 0,
    phases: [{ arrivals: 5, dismissAt: 2 }],
  },
  {
    name: 'interleaved arrivals and dismissals',
    clockStep: -1,
    phases: [
      { arrivals: 100, dismissAt: 0 },
      { arrivals: 4, dismissAt: 50 },
      { arrivals: 110, dismissAt: 99 },
      { arrivals: 1 },
    ],
  },
]

afterEach(() => vi.restoreAllMocks())

describe.each(traces)('attention requests during $name', ({ clockStep, phases }) => {
  it('prop_parsing_bounds_attention_requests_follow_bounded_queue', () => {
    const store = useFeedStore.getState()
    store.reset()
    let now = 1_000
    vi.spyOn(Date, 'now').mockImplementation(() => now)

    const expected: string[] = []
    let nextRequest = 0
    for (const { arrivals, dismissAt } of phases) {
      for (let index = 0; index < arrivals; index++) {
        const eventType = nextRequest % 2 === 0 ? 'permission_request' : 'blocked'
        const title = `Request ${++nextRequest}`
        dispatchWsMessage({
          type: 'event',
          eventType,
          eventData: { type: eventType, tool: title, timestamp: now },
          agentId: 'agent-1',
          orgId: 'org-1',
        })
        now += clockStep
        expected.push(title)
        if (expected.length > 100) expected.shift()
      }

      const items = useFeedStore.getState().attentionItems
      expect(
        items.map((item) => item.taskTitle),
        `after ${nextRequest} arrivals`
      ).toEqual(expected)
      expect
        .soft(new Set(items.map((item) => item.id)).size, 'distinct dismissal IDs')
        .toBe(items.length)

      if (dismissAt !== undefined) {
        store.removeAttentionItem(items[dismissAt].id)
        expected.splice(dismissAt, 1)
        expect(
          useFeedStore.getState().attentionItems.map((item) => item.taskTitle),
          `after dismissing ${items[dismissAt].taskTitle}`
        ).toEqual(expected)
      }
    }
  })
})
