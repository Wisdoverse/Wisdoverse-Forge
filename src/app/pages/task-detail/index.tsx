import { useEffect, useMemo, useRef, useState } from 'react'
import { useNavigate } from '@tanstack/react-router'
import {
  ContextTab,
  DetailsGroup,
  HistoryTab,
  PropertiesGroup,
  RailSection,
  ReviewChecklist,
  ReviewSnapshotPanel,
  SECTION_LABEL,
  TaskDocumentBody,
  TaskStatus,
} from '@app/features/detail'
import { useContextFeaturesStore } from '@app/entities/context'
import { useBoardStore, useNavigationStore } from '@app/entities/navigation'
import { taskPriorityLabel } from '@app/entities/task'
import { MaintenanceTracePanel } from '@app/features/maintenance'
import { MaintenanceDeliveryPanel } from '@app/features/maintenance-delivery'
import { orchestrationApi, type TaskSummary } from '@app/shared/api/orchestration'
import { BeginnerLoadingState } from '@app/shared/ui/BeginnerLoadingState'
import { uiStyles } from '@app/shared/lib/uiStyles'
import { useRealtimeDelivery } from '@app/shared/model/websocket.context'
import { useAuth } from '@app/shared/model/auth.context'

interface TaskDocumentPageProps {
  taskId: string
}

export function TaskDocumentPage({ taskId }: TaskDocumentPageProps) {
  const navigate = useNavigate()
  const contextVisible = useContextFeaturesStore((s) => s.governance || s.injection)
  const columns = useBoardStore((s) => s.columns)
  const upsertTask = useBoardStore((s) => s.upsertTask)
  const removeTask = useBoardStore((s) => s.removeTask)
  const { user } = useAuth()
  const orgId = useNavigationStore((s) => s.selectedOrgId)
  const scope = `${user?.id ?? ''}:${user?.orgId ?? ''}:${orgId ?? ''}`
  const taskScope = `${scope}:${taskId}`
  const [cacheScope, setCacheScope] = useState(scope)
  const [deniedScope, setDeniedScope] = useState<string | null>(null)
  const denied = deniedScope === taskScope
  const cachedTask = useMemo(
    () =>
      Object.values(columns)
        .flat()
        .find((t) => t.id === taskId) ?? null,
    [columns, taskId]
  )
  const storeTask = cacheScope === scope && !denied ? cachedTask : null
  const [fetchState, setFetchState] = useState<'idle' | 'loading' | 'missing' | 'failed'>('idle')
  const titleRef = useRef<HTMLHeadingElement>(null)
  const { recoveryVersion } = useRealtimeDelivery()
  const seenRecovery = useRef(recoveryVersion)
  const hasStoredTask = storeTask !== null

  // The task can be absent on a cold deep link or stale after a delivery outage.
  useEffect(() => {
    const recovered = seenRecovery.current !== recoveryVersion
    seenRecovery.current = recoveryVersion
    if ((hasStoredTask || denied) && !recovered) return
    let cancelled = false
    const isCurrent = () => !cancelled && useNavigationStore.getState().selectedOrgId === orgId
    setFetchState('loading')
    orchestrationApi
      .getTask(taskId)
      .then((task: TaskSummary) => {
        if (!isCurrent()) return
        if (task.id !== taskId) throw new Error('Unexpected task response')
        upsertTask(task)
        setCacheScope(scope)
        setDeniedScope(null)
        setFetchState('idle')
      })
      .catch((err: unknown) => {
        if (!isCurrent()) return
        const message = err instanceof Error ? err.message : ''
        const missing = /^API (?:403|404):/.test(message)
        if (missing) {
          setDeniedScope(taskScope)
          removeTask(taskId)
        }
        setFetchState(missing ? 'missing' : 'failed')
      })
    return () => {
      cancelled = true
    }
  }, [
    denied,
    hasStoredTask,
    orgId,
    recoveryVersion,
    removeTask,
    scope,
    taskId,
    taskScope,
    upsertTask,
  ])

  useEffect(() => {
    titleRef.current?.focus()
  }, [storeTask?.id])

  if (!storeTask && fetchState === 'loading') {
    return (
      <BeginnerLoadingState
        testId="task-document-loading"
        title="Opening this task"
        detail="Wait a moment while the task loads."
        nextStep="Keep this page open while Forge finds the task."
      />
    )
  }

  if (!storeTask) {
    return (
      <div className="mx-auto max-w-[760px] px-4 py-10 sm:px-6">
        <h1 className="text-ui-doc-title font-medium text-foreground-light dark:text-foreground-dark">
          This task is not on the board anymore.
        </h1>
        <p className="mt-2 text-ui-body text-secondary-light dark:text-secondary-dark">
          {fetchState === 'failed'
            ? 'Check your connection, then open the task board to find current work.'
            : 'Open the task board to find current work, or check the change history.'}
        </p>
        <button
          type="button"
          className={`${uiStyles.primaryButton} mt-4`}
          onClick={() => void navigate({ to: '/tasks' })}
        >
          Open the task board
        </button>
      </div>
    )
  }

  return (
    <div className="flex h-full min-h-0 flex-col overflow-y-auto lg:flex-row lg:overflow-hidden">
      <div className="shrink-0 lg:min-h-0 lg:flex-1 lg:overflow-y-auto">
        <div className="mx-auto max-w-[760px] px-4 py-5 sm:px-6">
          <nav
            aria-label="Breadcrumb"
            className="text-ui-caption text-secondary-light dark:text-secondary-dark"
          >
            <button
              type="button"
              className="hover:text-foreground-light dark:hover:text-foreground-dark"
              onClick={() => void navigate({ to: '/tasks' })}
            >
              Tasks
            </button>
            <span aria-hidden="true" className="px-1.5">
              ›
            </span>
            <span className="text-foreground-light dark:text-foreground-dark">
              {storeTask.params.task}
            </span>
          </nav>
          <div className="mt-3 flex items-center gap-2 text-ui-caption text-secondary-light dark:text-secondary-dark lg:hidden">
            <TaskStatus state={storeTask.state} />
            <span aria-hidden="true">·</span>
            <span>{taskPriorityLabel(storeTask.priority)} priority</span>
          </div>
          <h1
            ref={titleRef}
            tabIndex={-1}
            className="mt-3 text-ui-doc-title font-medium text-foreground-light outline-none dark:text-foreground-dark"
          >
            {storeTask.params.task}
          </h1>
          <TaskDocumentBody key={storeTask.id} task={storeTask} />
          <MaintenanceTracePanel taskId={storeTask.id} />
          {storeTask.selfFix && <MaintenanceDeliveryPanel taskId={storeTask.id} />}
          {(storeTask.state === 'completed' || storeTask.state === 'failed') && (
            <ReviewChecklist taskId={storeTask.id} />
          )}
          <h2 className={SECTION_LABEL}>Activity</h2>
          <HistoryTab task={storeTask} />
        </div>
      </div>
      <aside className="flex w-full flex-col border-t border-black/[0.08] bg-background-light dark:border-white/[0.1] dark:bg-background-dark max-lg:[&_button]:min-h-11 max-lg:[&_select]:min-h-11 lg:min-h-0 lg:w-[280px] lg:flex-shrink-0 lg:border-l lg:border-t-0 lg:overflow-hidden">
        <div className="p-4 lg:min-h-0 lg:flex-1 lg:overflow-y-auto">
          <PropertiesGroup task={storeTask} />
          {storeTask.selfFix && (
            <RailSection title="Review">
              <ReviewSnapshotPanel task={storeTask} />
            </RailSection>
          )}
          {contextVisible && (
            <RailSection title="Context" defaultOpen={false}>
              <ContextTab taskId={storeTask.id} />
            </RailSection>
          )}
          <DetailsGroup task={storeTask} />
        </div>
      </aside>
    </div>
  )
}
