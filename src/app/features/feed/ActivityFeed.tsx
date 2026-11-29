import { useEffect, useMemo, useState } from 'react'
import { useNavigate } from '@tanstack/react-router'
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  CircleDot,
  ClipboardList,
  ListFilter,
} from 'lucide-react'
import { cn } from '@app/shared/lib/utils'
import { uiStyles } from '@app/shared/lib/uiStyles'
import { useBoardStore, useNavigationStore } from '@app/entities/navigation'
import { type AgentStatus, useFeedStore } from '@app/entities/feed'
import { orchestrationApi } from '@app/shared/api/orchestration'
import { useRealtimeDelivery } from '@app/shared/model/websocket.context'
import { AgentStatusBar } from './AgentStatusBar'
import { AttentionZone } from './AttentionZone'
import { FeedItem } from './FeedItem'

type FeedFilter = 'all' | 'needs-action' | 'progress' | 'completed'

const FEED_FILTERS: { value: FeedFilter; label: string; ariaLabel: string }[] = [
  { value: 'all', label: 'All', ariaLabel: 'Show all recent updates' },
  {
    value: 'needs-action',
    label: 'Needs action',
    ariaLabel: 'Show updates that need your help or stopped early',
  },
  { value: 'progress', label: 'Progress', ariaLabel: 'Show updates for work in progress' },
  { value: 'completed', label: 'Completed', ariaLabel: 'Show completed task updates' },
]

interface FeedFilteredEmptyCopy {
  title: string
  detail: string
  nextStep: string
}

interface ActivityFeedProps {
  onOpenBoard?: () => void
}

function feedFilteredEmptyCopy(filter: FeedFilter): FeedFilteredEmptyCopy {
  if (filter === 'needs-action') {
    return {
      title: 'You are caught up on urgent updates',
      detail: 'Urgent updates are clear. Use All to check tasks that are still moving.',
      nextStep: 'Next: show all updates before starting another task.',
    }
  }

  if (filter === 'progress') {
    return {
      title: 'Only moving work shows here',
      detail: 'Completed or urgent updates may still be in All.',
      nextStep: 'Next: show all updates before deciding nothing changed.',
    }
  }

  if (filter === 'completed') {
    return {
      title: 'Completed updates will appear here',
      detail: 'Finished task results show here after an agent closes a task.',
      nextStep: 'Next: show all updates to see what happened most recently.',
    }
  }

  return {
    title: 'Activity will appear here',
    detail: 'Recent task updates show up here after an agent starts or finishes work.',
    nextStep: 'Next: check back after an agent sends its first update.',
  }
}

export function ActivityFeed({ onOpenBoard }: ActivityFeedProps = {}) {
  const agents = useFeedStore((state) => state.agents)
  const attentionItems = useFeedStore((state) => state.attentionItems)
  const feedItems = useFeedStore((state) => state.feedItems)
  const boardColumns = useBoardStore((state) => state.columns)
  const removeAttentionItem = useFeedStore((state) => state.removeAttentionItem)
  const navigate = useNavigate()
  const [activeFilter, setActiveFilter] = useState<FeedFilter>('all')
  const [attentionHelp, setAttentionHelp] = useState<string | null>(null)
  const { recoveryVersion } = useRealtimeDelivery()
  const orgId = useNavigationStore((state) => state.selectedOrgId)

  useEffect(() => {
    if (recoveryVersion === 0) return
    let cancelled = false
    const before = new Map(useFeedStore.getState().agents.map((agent) => [agent.id, agent]))
    void orchestrationApi.getParticipants('all').then(
      (participants) => {
        if (cancelled) return
        const { agents, setAgents } = useFeedStore.getState()
        const merged = new Map<string, AgentStatus>(
          participants.map(({ agentId, name, status }) => {
            const agentStatus =
              status === 'available' ? 'idle' : status === 'busy' ? 'working' : status
            return [agentId, { id: agentId, name, status: agentStatus }]
          })
        )
        // Keep live changes received while the snapshot was in flight.
        for (const agent of agents) {
          if (agent !== before.get(agent.id)) merged.set(agent.id, agent)
        }
        setAgents([...merged.values()])
      },
      () => undefined
    )
    return () => {
      cancelled = true
    }
  }, [orgId, recoveryVersion])

  const operations = useMemo(() => {
    const workingAgents = agents.filter((agent) => agent.status === 'working').length
    const unavailableAgents = agents.filter(
      (agent) => agent.status === 'blocked' || agent.status === 'offline'
    ).length
    const failedUpdates = feedItems.filter(
      (item) => item.type === 'task.blocked' || item.type === 'task.failed'
    ).length
    const completedUpdates = feedItems.filter((item) => item.type === 'task.completed').length

    return {
      workingAgents,
      needsAction: attentionItems.length + unavailableAgents + failedUpdates,
      recentUpdates: feedItems.length,
      completedUpdates,
    }
  }, [agents, attentionItems.length, feedItems])

  const filterCounts = useMemo(
    () =>
      FEED_FILTERS.map((filter) => ({
        ...filter,
        count: countFilterItems(feedItems, filter.value),
      })),
    [feedItems]
  )

  const visibleFeedItems = useMemo(
    () => feedItems.filter((item) => feedItemMatchesFilter(item.type, activeFilter)),
    [activeFilter, feedItems]
  )

  return (
    <div className="flex flex-col gap-3">
      <section
        data-testid="feed-ops-summary"
        className="rounded-card border border-black/[0.08] bg-white/70 p-3 dark:border-white/[0.1] dark:bg-white/[0.04]"
      >
        <div className="mb-3 flex items-center gap-2">
          <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-apple-blue/[0.1] text-apple-blue">
            <Activity size={15} strokeWidth={2.1} aria-hidden="true" />
          </span>
          <div className="min-w-0">
            <div className="truncate text-ui-caption font-semibold text-foreground-light dark:text-foreground-dark">
              Current tasks
            </div>
            <div className="text-ui-caption text-secondary-light dark:text-secondary-dark">
              Start with anything that needs action.
            </div>
          </div>
        </div>
        <div className="grid grid-cols-2 gap-2">
          <SummaryMetric
            label="Working"
            value={operations.workingAgents}
            Icon={CircleDot}
            tone="working"
            testId="feed-metric-working"
          />
          <SummaryMetric
            label="Needs action"
            value={operations.needsAction}
            Icon={AlertTriangle}
            tone="attention"
            testId="feed-metric-needs-action"
          />
          <SummaryMetric
            label="Recent updates"
            value={operations.recentUpdates}
            Icon={ListFilter}
            tone="neutral"
            testId="feed-metric-updates"
          />
          <SummaryMetric
            label="Completed"
            value={operations.completedUpdates}
            Icon={CheckCircle2}
            tone="complete"
            testId="feed-metric-completed"
          />
        </div>
      </section>

      <section
        data-testid="feed-review-guide"
        className="rounded-card border border-apple-blue/15 bg-apple-blue/[0.055] px-3 py-2.5 dark:border-apple-blue/25 dark:bg-apple-blue/[0.09]"
      >
        <div className="text-ui-caption font-semibold uppercase tracking-[0.08em] text-apple-blue">
          Check order
        </div>
        <p className="mt-1 text-ui-caption leading-relaxed text-secondary-light dark:text-secondary-dark">
          Handle needs action first, then confirm completed work. Progress updates usually only need
          a quick glance.
        </p>
      </section>

      <AgentStatusBar agents={agents} />
      <AttentionZone
        items={attentionItems}
        help={attentionHelp}
        onView={(taskId) => {
          const taskExists = Object.values(boardColumns)
            .flat()
            .some((task) => task.id === taskId)
          if (taskExists) {
            void navigate({ to: '/tasks/$taskId', params: { taskId } })
            setAttentionHelp(null)
            return
          }
          setAttentionHelp(
            'Open the task board, check tasks again if needed, then open this task from the board.'
          )
          onOpenBoard?.()
        }}
        onDismiss={(id) => {
          removeAttentionItem(id)
          setAttentionHelp(
            'Removed from needs your decision. Check the task details if it stops again.'
          )
        }}
      />

      {feedItems.length > 0 ? (
        <div>
          <div className="mb-2 flex flex-col gap-2">
            <div className="text-ui-caption font-semibold uppercase tracking-[0.08em] text-secondary-light dark:text-secondary-dark">
              Recent activity
            </div>
            <div
              className="inline-flex max-w-full items-center gap-1 overflow-x-auto rounded-button bg-black/[0.035] p-1 dark:bg-white/[0.05]"
              role="group"
              aria-label="Feed filter"
              data-testid="feed-filter-group"
            >
              {filterCounts.map((filter) => (
                <FeedFilterButton
                  key={filter.value}
                  active={activeFilter === filter.value}
                  label={filter.label}
                  ariaLabel={filter.ariaLabel}
                  count={filter.count}
                  onClick={() => setActiveFilter(filter.value)}
                />
              ))}
            </div>
          </div>
          {visibleFeedItems.length > 0 ? (
            <div className="flex flex-col divide-y divide-black/[0.04] dark:divide-white/[0.04]">
              {visibleFeedItems.map((item) => (
                <FeedItem key={item.id} item={item} />
              ))}
            </div>
          ) : (
            <FilteredEmptyState filter={activeFilter} onShowAll={() => setActiveFilter('all')} />
          )}
        </div>
      ) : (
        <div className="flex flex-col items-center text-center gap-2 py-10 px-2">
          <div className="w-10 h-10 rounded-full bg-black/[0.04] dark:bg-white/[0.06] text-secondary-light dark:text-secondary-dark flex items-center justify-center">
            <Activity size={18} strokeWidth={1.75} />
          </div>
          <p className="text-ui-caption font-medium text-foreground-light dark:text-foreground-dark">
            Quiet so far
          </p>
          <p className="text-ui-caption text-secondary-light dark:text-secondary-dark leading-relaxed">
            Start a task or wait for the chosen agent to send its first update.
          </p>
          <p className="max-w-[240px] text-ui-caption leading-relaxed text-secondary-light dark:text-secondary-dark">
            Next: open the task board, create a task or choose an agent for one, then return here
            after the first agent update.
          </p>
          <p className="max-w-[240px] text-ui-caption leading-relaxed text-secondary-light dark:text-secondary-dark">
            Success looks like one update listed here with the task name and what changed.
          </p>
          {onOpenBoard && (
            <button type="button" onClick={onOpenBoard} className={uiStyles.primaryButton}>
              <ClipboardList size={13} strokeWidth={2.25} aria-hidden="true" />
              <span>Open task board</span>
            </button>
          )}
        </div>
      )}
    </div>
  )
}

function SummaryMetric({
  label,
  value,
  Icon,
  tone,
  testId,
}: {
  label: string
  value: number
  Icon: typeof Activity
  tone: 'working' | 'attention' | 'neutral' | 'complete'
  testId: string
}) {
  return (
    <div
      data-testid={testId}
      className="min-w-0 rounded-card border border-black/[0.08] bg-black/[0.025] px-2.5 py-2 dark:border-white/[0.1] dark:bg-white/[0.045]"
    >
      <div className="mb-1 flex items-center gap-1.5 text-secondary-light dark:text-secondary-dark">
        <Icon
          size={12}
          strokeWidth={2.1}
          aria-hidden="true"
          className={cn({
            'text-apple-green': tone === 'working' || tone === 'complete',
            'text-apple-red': tone === 'attention',
            'text-apple-blue': tone === 'neutral',
          })}
        />
        <span className="truncate text-ui-caption font-medium uppercase tracking-wide">
          {label}
        </span>
      </div>
      <div className="text-ui-section font-semibold tabular-nums text-foreground-light dark:text-foreground-dark">
        {value}
      </div>
    </div>
  )
}

function FeedFilterButton({
  active,
  label,
  ariaLabel,
  count,
  onClick,
}: {
  active: boolean
  label: string
  ariaLabel: string
  count: number
  onClick: () => void
}) {
  const countLabel = `${count} matching ${count === 1 ? 'update' : 'updates'}`
  return (
    <button
      type="button"
      aria-pressed={active}
      aria-label={`${ariaLabel}, ${countLabel}`}
      onClick={onClick}
      className={cn(
        'inline-flex h-7 shrink-0 items-center gap-1 rounded-button px-2 text-ui-caption font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-apple-blue/35',
        active
          ? 'bg-black/[0.06] text-foreground-light dark:bg-white/[0.08] dark:text-foreground-dark'
          : 'text-secondary-light hover:bg-black/[0.04] hover:text-foreground-light dark:text-secondary-dark dark:hover:bg-white/[0.06] dark:hover:text-foreground-dark'
      )}
    >
      <span>{label}</span>
      <span className="tabular-nums text-secondary-light dark:text-secondary-dark">{count}</span>
    </button>
  )
}

function FilteredEmptyState({ filter, onShowAll }: { filter: FeedFilter; onShowAll: () => void }) {
  const copy = feedFilteredEmptyCopy(filter)
  return (
    <div
      data-testid="feed-filter-empty"
      role="status"
      aria-live="polite"
      className="flex flex-col items-center gap-2 rounded-card border border-dashed border-black/[0.08] px-3 py-6 text-center dark:border-white/[0.1]"
    >
      <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-black/[0.04] text-secondary-light dark:bg-white/[0.06] dark:text-secondary-dark">
        <ListFilter size={15} strokeWidth={1.9} aria-hidden="true" />
      </div>
      <p className="text-ui-caption font-medium text-foreground-light dark:text-foreground-dark">
        {copy.title}
      </p>
      <p className="max-w-[220px] text-ui-caption leading-relaxed text-secondary-light dark:text-secondary-dark">
        {copy.detail}
      </p>
      <p className="max-w-[220px] text-ui-caption leading-relaxed text-secondary-light dark:text-secondary-dark">
        {copy.nextStep}
      </p>
      <button type="button" onClick={onShowAll} className={uiStyles.secondaryButton}>
        Show all updates
      </button>
    </div>
  )
}

function countFilterItems(items: { type: string }[], filter: FeedFilter): number {
  if (filter === 'all') return items.length
  return items.filter((item) => feedItemMatchesFilter(item.type, filter)).length
}

function feedItemMatchesFilter(type: string, filter: FeedFilter): boolean {
  if (filter === 'all') return true
  if (filter === 'needs-action') return type === 'task.blocked' || type === 'task.failed'
  if (filter === 'completed') return type === 'task.completed'
  return type === 'task.working' || type === 'task.progress' || type === 'task.queued'
}
