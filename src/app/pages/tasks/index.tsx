import { lazy, Suspense, useEffect, useRef } from 'react'
import { useNavigate } from '@tanstack/react-router'
import { BoardView } from '@app/features/board'
import { MaintenanceIntake } from '@app/features/maintenance'
import { useBoardStore } from '@app/entities/navigation'
import { useRealtimeDelivery } from '@app/shared/model/websocket.context'
import { orchestrationApi } from '@app/shared/api/orchestration'
// Lazy components — the widgets/views barrel owns the lazy() wrappers so both
// stay separate dynamic chunks behind the Suspense boundaries below.
import { TimelineView, Workshop3DView } from '@app/widgets/views'

const ListView = lazy(() =>
  import('@app/features/list').then((module) => ({ default: module.ListView }))
)

export function TaskViewLoadingFallback({ viewName }: { viewName: string }) {
  return (
    <div
      data-testid="task-view-loading"
      role="status"
      aria-live="polite"
      className="flex h-full min-h-64 items-center justify-center px-4 text-center"
    >
      <div className="flex max-w-sm flex-col items-center gap-2">
        <div className="h-2 w-2 animate-pulse rounded-full bg-apple-blue" aria-hidden="true" />
        <p className="text-ui-body font-medium text-foreground-light dark:text-foreground-dark">
          Opening {viewName}
        </p>
        <p className="text-ui-caption leading-relaxed text-secondary-light dark:text-secondary-dark">
          This can take a few seconds the first time. The task board is still available from the
          view switcher.
        </p>
      </div>
    </div>
  )
}

export function TasksPage() {
  return (
    <div data-testid="page-tasks" className="flex h-full min-h-0 flex-col">
      <MaintenanceIntake />
      <div className="min-h-0 flex-1">
        <TaskViews />
      </div>
    </div>
  )
}

function TaskViews() {
  const viewMode = useBoardStore((state) => state.viewMode)
  const selectedGroupId = useBoardStore((state) => state.selectedGroupId)
  const reconcileGroupTasks = useBoardStore((state) => state.reconcileGroupTasks)
  const { recoveryVersion } = useRealtimeDelivery()
  const seenRecovery = useRef(recoveryVersion)
  const navigate = useNavigate()

  useEffect(() => {
    const recovered = seenRecovery.current !== recoveryVersion
    seenRecovery.current = recoveryVersion
    if (!recovered || viewMode !== 'list' || !selectedGroupId) return
    let cancelled = false
    const before = useBoardStore.getState().columns
    void orchestrationApi.getTasks(selectedGroupId).then(
      (tasks) => {
        if (!cancelled) reconcileGroupTasks(selectedGroupId, tasks, before)
      },
      () => undefined
    )
    return () => {
      cancelled = true
    }
  }, [reconcileGroupTasks, recoveryVersion, selectedGroupId, viewMode])

  if (viewMode === 'list')
    return (
      <div className="h-full">
        <Suspense fallback={<TaskViewLoadingFallback viewName="List view" />}>
          <ListView />
        </Suspense>
      </div>
    )
  if (viewMode === 'timeline')
    return (
      <div className="h-full">
        <Suspense fallback={<TaskViewLoadingFallback viewName="Timeline view" />}>
          <TimelineView />
        </Suspense>
      </div>
    )
  if (viewMode === '3d')
    return (
      <div className="h-full">
        <Suspense fallback={<TaskViewLoadingFallback viewName="visual map" />}>
          <Workshop3DView />
        </Suspense>
      </div>
    )
  return (
    <div className="h-full">
      <BoardView
        onOpenProjectsSetup={() => {
          void navigate({ to: '/settings/$section', params: { section: 'projects' } })
        }}
        onOpenTaskQueues={() => {
          void navigate({ to: '/agents' })
        }}
      />
    </div>
  )
}
