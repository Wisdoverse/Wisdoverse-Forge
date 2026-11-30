import { DndContext, DragOverlay, type DragEndEvent, type DragStartEvent } from '@dnd-kit/core'
import { useNavigate } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { ArrowRight, FolderKanban } from 'lucide-react'
import { useState, useEffect, useMemo, useCallback, useRef } from 'react'
import { useBoardStore, useNavigationStore } from '@app/entities/navigation'
import { useContextFeaturesStore, InjectionPreviewModal } from '@app/entities/context'
import { BeginnerLoadingState } from '@app/shared/ui/BeginnerLoadingState'
import { uiStyles } from '@app/shared/lib/uiStyles'
import { cn } from '@app/shared/lib/utils'
import { KanbanColumn } from './KanbanColumn'
import { TaskCard, taskCardSearchText } from './TaskCard'
import {
  orchestrationApi,
  type HumanMark,
  type ParticipantSummary,
  type TaskSummary,
} from '@app/shared/api/orchestration'
import type { ColumnId } from '@app/shared/model/board.types'
import { useOnRealtimeRecovery } from '@app/shared/model/websocket.context'
import type { ContextPreviewResponse } from '@shared/types/context'
import { AssignmentReadinessPanel, type BoardWorkloadSnapshot } from './AssignmentReadinessPanel'
import { AgentGroupSelector } from './AgentGroupSelector'
import {
  BoardToolbar,
  type BoardAssigneeFilter,
  type BoardDisplayMode,
  type BoardFilterCounts,
  type BoardPriorityFilter,
} from './BoardToolbar'
import { boardActionErrorMessage } from './boardErrorMessages'
import { staleTaskCount } from './model/staleTasks'

const COLUMN_ORDER: ColumnId[] = [
  'backlog',
  'queued',
  'working',
  'blocked',
  'done',
  'failed',
  'canceled',
]
const BOARD_FALLBACK_REFRESH_MS = 30_000
const TAP_DRAG_DISTANCE_PX = 6

interface BoardFilterEmptyCopy {
  title: string
  detail: string
  nextStep: string
}

interface BoardViewProps {
  onOpenProjectsSetup?: () => void
  onOpenTaskQueues?: () => void
}

export function BoardView({ onOpenProjectsSetup, onOpenTaskQueues }: BoardViewProps = {}) {
  const {
    columns,
    upsertTask,
    selectedGroupId,
    setSelectedGroupId,
    loading,
    error,
    reconcileGroupTasks,
    clearTasks,
    setLoading,
    setError,
  } = useBoardStore()
  const navigate = useNavigate()
  const { t } = useTranslation()
  const selectedProjectId = useNavigationStore((s) => s.selectedProjectId)
  const agentGroups = useNavigationStore((s) => s.agentGroups)
  const canPublishWithContext = useContextFeaturesStore((s) => s.preview && s.injection)
  const [activeTask, setActiveTask] = useState<TaskSummary | null>(null)
  const [previewTask, setPreviewTask] = useState<TaskSummary | null>(null)
  const [preview, setPreview] = useState<ContextPreviewResponse | null>(null)
  const [previewLoading, setPreviewLoading] = useState(false)
  const [previewError, setPreviewError] = useState<string | null>(null)
  const [publishing, setPublishing] = useState(false)
  const [participants, setParticipants] = useState<ParticipantSummary[]>([])
  const [participantsLoading, setParticipantsLoading] = useState(false)
  const [participantsError, setParticipantsError] = useState<string | null>(null)
  const [actionError, setActionError] = useState<string | null>(null)
  const [searchQuery, setSearchQuery] = useState('')
  const [priorityFilter, setPriorityFilter] = useState<BoardPriorityFilter>('all')
  const [assigneeFilter, setAssigneeFilter] = useState<BoardAssigneeFilter>('all')
  const [displayMode, setDisplayMode] = useState<BoardDisplayMode>('comfortable')
  const [humanMarks, setHumanMarks] = useState<Record<string, HumanMark>>({})
  const [exporting, setExporting] = useState(false)
  const [retireConfirmOpen, setRetireConfirmOpen] = useState(false)
  const [retiring, setRetiring] = useState(false)
  const [actionNotice, setActionNotice] = useState<string | null>(null)
  const [refreshError, setRefreshError] = useState<string | null>(null)
  const [refreshRetrying, setRefreshRetrying] = useState(false)
  const taskRefreshRequest = useRef(0)
  const participantRefreshRequest = useRef(0)
  const workload = useMemo(() => summarizeWorkload(columns), [columns])
  const staleCount = useMemo(() => staleTaskCount(Object.values(columns).flat()), [columns])
  const boardFilters = useMemo(
    () => ({
      searchQuery,
      priorityFilter,
      assigneeFilter,
      canOpenPublishPreview: canPublishWithContext,
    }),
    [assigneeFilter, canPublishWithContext, priorityFilter, searchQuery]
  )
  const visibleColumns = useMemo(
    () => filterBoardColumns(columns, boardFilters),
    [columns, boardFilters]
  )
  const filterCounts = useMemo(
    () => summarizeBoardFilters(columns, visibleColumns),
    [columns, visibleColumns]
  )
  const boardFilterEmpty = useMemo(() => boardFilterEmptyCopy(boardFilters), [boardFilters])
  const hasActiveBoardFilter =
    searchQuery.trim().length > 0 || priorityFilter !== 'all' || assigneeFilter !== 'all'
  const clearBoardFilters = () => {
    setSearchQuery('')
    setPriorityFilter('all')
    setAssigneeFilter('all')
  }
  const loadTasksForGroup = useCallback(
    async (groupId: string, showLoading: boolean, shouldApply: () => boolean = () => true) => {
      const requestId = ++taskRefreshRequest.current
      const isCurrent = () => shouldApply() && taskRefreshRequest.current === requestId
      try {
        if (showLoading && isCurrent()) setLoading(true)
        if (showLoading && isCurrent()) {
          setError(null)
          setRefreshError(null)
        }
        const before = useBoardStore.getState().columns
        const tasks = await orchestrationApi.getTasks(groupId)
        if (isCurrent()) {
          reconcileGroupTasks(groupId, tasks, before)
          setRefreshError(null)
          setError(null)
        }
      } catch (err) {
        if (isCurrent()) {
          if (showLoading) setError(boardActionErrorMessage('loadTasks', err))
          else setRefreshError(t('board.refresh.stale'))
        }
      } finally {
        if (isCurrent()) setLoading(false)
      }
    },
    [reconcileGroupTasks, setError, setLoading, t]
  )

  async function retryTaskRefresh() {
    if (!selectedGroupId || refreshRetrying) return
    const groupId = selectedGroupId
    setRefreshRetrying(true)
    try {
      await loadTasksForGroup(
        groupId,
        false,
        () => useBoardStore.getState().selectedGroupId === groupId
      )
    } finally {
      setRefreshRetrying(false)
    }
  }

  useEffect(() => {
    if (!selectedGroupId) return
    const groupId = selectedGroupId
    let cancelled = false
    const shouldApply = () => !cancelled
    void loadTasksForGroup(groupId, true, shouldApply)
    const fallbackRefresh = window.setInterval(() => {
      if (document.visibilityState === 'hidden') return
      void loadTasksForGroup(groupId, false, shouldApply)
    }, BOARD_FALLBACK_REFRESH_MS)
    return () => {
      cancelled = true
      window.clearInterval(fallbackRefresh)
    }
  }, [loadTasksForGroup, selectedGroupId])

  useOnRealtimeRecovery(() => {
    if (!selectedGroupId) return
    const groupId = selectedGroupId
    void loadTasksForGroup(
      groupId,
      false,
      () => useBoardStore.getState().selectedGroupId === groupId
    )
    void loadParticipants(false)
  })

  // Batch retire: owner/admin only; confirm first because it is destructive.
  async function handleRetireStale() {
    if (retiring || !selectedGroupId) return
    setRetireConfirmOpen(false)
    setRetiring(true)
    setActionError(null)
    try {
      const result = await orchestrationApi.retireStaleTasks(selectedGroupId)
      setActionNotice(
        result.count === 0
          ? 'No stale tasks to retire — everything in this queue is still active.'
          : `Retired ${result.count} stale task${result.count === 1 ? '' : 's'}. The queue now shows only active work.`
      )
      clearTasks()
      await loadTasksForGroup(selectedGroupId, true)
    } catch (err) {
      setActionError(boardActionErrorMessage('retireStaleTasks', err))
    } finally {
      setRetiring(false)
    }
  }

  // Compliance export: download the latest task history as a local CSV file.
  async function handleExportTasks() {
    if (exporting) return
    setExporting(true)
    setActionError(null)
    try {
      const content = await orchestrationApi.exportTaskHistoryCsv(500)
      const blob = new Blob([content], { type: 'text/csv;charset=utf-8' })
      const url = URL.createObjectURL(blob)
      const link = document.createElement('a')
      const date = new Date().toISOString().slice(0, 10)
      link.href = url
      link.download = `wisdoverse-task-history-${date}.csv`
      document.body.appendChild(link)
      link.click()
      link.remove()
      URL.revokeObjectURL(url)
    } catch (err) {
      setActionError(boardActionErrorMessage('exportTasks', err))
    } finally {
      setExporting(false)
    }
  }

  // Board badges for human blocker signals: fetch the latest blocker/unblock
  // mark for every task currently in the store whenever the task set changes.
  useEffect(() => {
    const taskIds = Object.values(columns)
      .flat()
      .map((task) => task.id)
    if (taskIds.length === 0) {
      setHumanMarks({})
      return
    }
    let cancelled = false
    orchestrationApi
      .getLatestHumanMarks(taskIds)
      .then((marks) => {
        if (cancelled) return
        const list = Array.isArray(marks) ? marks : []
        setHumanMarks(
          Object.fromEntries(
            list
              .filter((mark) => mark.kind === 'blocker' || mark.kind === 'unblock')
              .map((mark) => [mark.taskId, mark])
          )
        )
      })
      .catch(() => {
        if (!cancelled) setHumanMarks({})
      })
    return () => {
      cancelled = true
    }
  }, [columns])

  async function loadParticipants(showLoading = true) {
    const request = ++participantRefreshRequest.current
    try {
      if (showLoading) setParticipantsLoading(true)
      setParticipantsError(null)
      const current = await orchestrationApi.getParticipants('all')
      if (request === participantRefreshRequest.current) setParticipants(current)
    } catch (err) {
      if (request === participantRefreshRequest.current) {
        setParticipants([])
        setParticipantsError(boardActionErrorMessage('loadReadiness', err))
      }
    } finally {
      if (request === participantRefreshRequest.current) setParticipantsLoading(false)
    }
  }

  useEffect(() => {
    if (!selectedGroupId) {
      setParticipants([])
      setParticipantsLoading(false)
      return
    }
    void loadParticipants(true)
    const fallbackRefresh = window.setInterval(() => {
      if (document.visibilityState === 'hidden') return
      void loadParticipants(false)
    }, BOARD_FALLBACK_REFRESH_MS)
    return () => {
      participantRefreshRequest.current++
      window.clearInterval(fallbackRefresh)
    }
  }, [selectedGroupId])

  function handleDragStart(event: DragStartEvent) {
    const taskId = event.active.id as string
    for (const col of Object.values(columns)) {
      const task = col.find((t) => t.id === taskId)
      if (task) {
        setActiveTask(task)
        break
      }
    }
  }

  async function handleDragEnd(event: DragEndEvent) {
    setActiveTask(null)
    const { active, over } = event
    if (!over) return

    const taskId = active.id as string
    const targetColumn = over.id as string

    if (!COLUMN_ORDER.includes(targetColumn as ColumnId)) return

    const colId = targetColumn as ColumnId

    // Skip if task is already in the target column
    const currentCol = COLUMN_ORDER.find((c) => columns[c].some((t) => t.id === taskId))
    if (currentCol === colId) {
      const movedDistance = Math.hypot(event.delta.x, event.delta.y)
      if (movedDistance <= TAP_DRAG_DISTANCE_PX) {
        void navigate({ to: '/tasks/$taskId', params: { taskId } })
      }
      return
    }

    const newState = colId === 'done' ? 'completed' : colId
    setActionError(null)

    try {
      const response = await orchestrationApi.updateTask(taskId, { state: newState })
      if (response.task) upsertTask(response.task)
    } catch (err) {
      setActionError(boardActionErrorMessage('moveTask', err))
      console.error('Failed to persist task move')
    }
  }

  async function handleQuickCreate(title: string): Promise<boolean | string> {
    if (!selectedGroupId) return false
    setActionError(null)
    try {
      const response = await orchestrationApi.createTask({
        groupId: selectedGroupId,
        params: { task: title, message: '' },
      })
      if (response.ok && response.task) {
        upsertTask(response.task)
        return true
      } else {
        const message = boardActionErrorMessage('createTask', response)
        setActionError(message)
        return message
      }
    } catch (err) {
      const message = boardActionErrorMessage('createTask', err)
      setActionError(message)
      console.error('Failed to create task:', err)
      return message
    }
  }

  async function openPublishPreview(task: TaskSummary) {
    setPreviewTask(task)
    setPreview(null)
    setPreviewError(null)
    setPreviewLoading(true)
    try {
      const participants = await orchestrationApi.getParticipants('available')
      const agentId = participants[0]?.agentId
      if (!agentId) {
        throw new Error('No available agent for context preview')
      }
      setPreview(await orchestrationApi.previewContext(task.id, agentId))
    } catch (err) {
      setPreviewError(boardActionErrorMessage('previewContext', err))
    } finally {
      setPreviewLoading(false)
    }
  }

  async function publishPreview(selection: { pinnedIds: string[]; removedIds: string[] }) {
    if (!previewTask || !preview) return
    setPublishing(true)
    setPreviewError(null)
    try {
      const response = await orchestrationApi.publishWithContext(previewTask.id, {
        contextPreviewId: preview.contextPreviewId,
        previewHash: preview.previewHash,
        pinnedIds: selection.pinnedIds,
        removedIds: selection.removedIds,
      })
      if (response.ok && response.task) upsertTask(response.task)
      setPreviewTask(null)
      setPreview(null)
    } catch (err) {
      setPreviewError(boardActionErrorMessage('publishTask', err))
    } finally {
      setPublishing(false)
    }
  }

  if (!selectedGroupId) {
    const actionLabel = selectedProjectId ? 'Set up place' : 'Open project settings'
    const action = selectedProjectId ? onOpenTaskQueues : onOpenProjectsSetup

    return (
      <div
        data-testid="board-no-group"
        className="mx-auto flex h-full max-w-sm flex-col items-center justify-center gap-4 px-6 text-center"
      >
        <div className="flex h-14 w-14 items-center justify-center rounded-full bg-apple-blue/10 text-apple-blue">
          <FolderKanban size={26} strokeWidth={1.85} aria-hidden="true" />
        </div>
        <div className="space-y-1">
          <p className="text-ui-section font-semibold text-foreground-light dark:text-foreground-dark">
            {selectedProjectId
              ? 'Set up a place for new tasks before sending work'
              : 'Create or choose a project before creating tasks'}
          </p>
          <p className="text-ui-body text-secondary-light dark:text-secondary-dark">
            {selectedProjectId
              ? 'New tasks need a place before an agent starts them. Open Agents, set up one place, then come back here.'
              : 'Open project settings to create a project, or choose an existing project from the project list. A project keeps tasks, agents, and places together.'}
          </p>
        </div>
        {action ? (
          <button type="button" onClick={action} className={cn(uiStyles.primaryButton, 'px-4')}>
            <span>{actionLabel}</span>
            <ArrowRight size={14} strokeWidth={2.25} aria-hidden="true" />
          </button>
        ) : null}
      </div>
    )
  }

  if (loading) {
    return (
      <BeginnerLoadingState
        title="Checking tasks"
        detail="Forge is checking which tasks are waiting, working, need help, or finished in this project."
        nextStep="If this takes more than a moment, open Tasks again or ask an owner or admin to check the place for new tasks."
        success="Success looks like task columns or an add-the-first-task step."
        testId="board-loading"
        framed={false}
        className="h-full"
      />
    )
  }

  if (error) {
    return (
      <div
        data-testid="board-error"
        className="flex h-full items-center justify-center px-6 text-center"
      >
        <div className="flex max-w-sm flex-col items-center gap-3">
          <p role="alert" aria-live="polite" className="text-ui-body text-apple-red">
            {error}
          </p>
          {selectedGroupId ? (
            <button
              type="button"
              onClick={() => void loadTasksForGroup(selectedGroupId, true)}
              className={cn(
                uiStyles.dangerButton,
                'gap-1.5 border border-apple-red/20 bg-white px-3 dark:bg-white/[0.04]'
              )}
            >
              Check tasks again
            </button>
          ) : null}
        </div>
      </div>
    )
  }

  return (
    <>
      <DndContext onDragStart={handleDragStart} onDragEnd={handleDragEnd}>
        <div className="flex min-h-full flex-col gap-3 p-1 md:h-full">
          <AssignmentReadinessPanel
            participants={participants}
            workload={workload}
            loading={participantsLoading}
            error={participantsError}
            onRefresh={() => void loadParticipants(true)}
          />
          <BoardToolbar
            taskDestinationSelector={
              <AgentGroupSelector
                groups={agentGroups}
                selectedGroupId={selectedGroupId}
                selectedProjectId={selectedProjectId}
                onSelectGroup={setSelectedGroupId}
              />
            }
            searchQuery={searchQuery}
            onSearchQueryChange={setSearchQuery}
            priorityFilter={priorityFilter}
            onPriorityFilterChange={setPriorityFilter}
            assigneeFilter={assigneeFilter}
            onAssigneeFilterChange={setAssigneeFilter}
            displayMode={displayMode}
            onDisplayModeChange={setDisplayMode}
            counts={filterCounts}
            onClear={clearBoardFilters}
            onExportTasks={() => void handleExportTasks()}
            exporting={exporting}
            onRetireStale={() => setRetireConfirmOpen(true)}
            retiring={retiring}
          />
          {actionError ? (
            <div
              data-testid="board-action-error"
              role="alert"
              aria-live="polite"
              className={cn(uiStyles.error, 'mb-0')}
            >
              {actionError}
            </div>
          ) : actionNotice ? (
            <div
              data-testid="board-action-notice"
              role="status"
              aria-live="polite"
              className="mb-0 rounded-card border border-apple-green/25 bg-apple-green/[0.07] px-3 py-2 text-ui-caption font-medium text-apple-green"
            >
              {actionNotice}
            </div>
          ) : null}
          {refreshError && (
            <div
              data-testid="board-stale-refresh"
              role="status"
              aria-live="polite"
              className="flex flex-wrap items-center justify-between gap-2 rounded-card border border-apple-orange/25 bg-apple-orange/[0.08] px-3 py-2 text-ui-caption text-foreground-light dark:text-foreground-dark"
            >
              <span>{refreshError}</span>
              <button
                type="button"
                onClick={() => void retryTaskRefresh()}
                disabled={refreshRetrying}
                className={cn(uiStyles.secondaryButton, 'min-h-8 px-2.5 py-1')}
              >
                {refreshRetrying ? t('board.refresh.retrying') : t('board.refresh.retry')}
              </button>
            </div>
          )}
          {hasActiveBoardFilter && filterCounts.visible === 0 ? (
            <div
              data-testid="board-filter-empty"
              role="status"
              aria-live="polite"
              className="flex min-h-64 flex-1 flex-col items-center justify-center gap-3 rounded-card border border-dashed border-black/10 px-6 text-center dark:border-white/10"
            >
              <p className="text-ui-section font-semibold text-foreground-light dark:text-foreground-dark">
                {boardFilterEmpty.title}
              </p>
              <p className="max-w-sm text-ui-body text-secondary-light dark:text-secondary-dark">
                {boardFilterEmpty.detail}
              </p>
              <p className="max-w-sm text-ui-body text-secondary-light dark:text-secondary-dark">
                {boardFilterEmpty.nextStep}
              </p>
              <button
                type="button"
                onClick={clearBoardFilters}
                className={uiStyles.secondaryButton}
              >
                Show all tasks
              </button>
            </div>
          ) : (
            <div className="flex flex-none flex-col gap-3 md:min-h-0 md:flex-1 md:flex-row md:overflow-x-auto md:overflow-y-hidden">
              {COLUMN_ORDER.map((colId) => (
                <KanbanColumn
                  key={colId}
                  columnId={colId}
                  tasks={visibleColumns[colId]}
                  onTaskClick={(taskId) =>
                    void navigate({ to: '/tasks/$taskId', params: { taskId } })
                  }
                  onTaskPublish={
                    canPublishWithContext ? (task) => void openPublishPreview(task) : undefined
                  }
                  onQuickCreate={handleQuickCreate}
                  displayMode={displayMode}
                  humanMarks={humanMarks}
                />
              ))}
            </div>
          )}
        </div>
        <DragOverlay>{activeTask ? <TaskCard task={activeTask} /> : null}</DragOverlay>
        <InjectionPreviewModal
          isOpen={previewTask !== null}
          preview={preview}
          loading={previewLoading}
          publishing={publishing}
          error={previewError}
          onClose={() => {
            if (!publishing) {
              setPreviewTask(null)
              setPreview(null)
            }
          }}
          onConfirm={(selection) => void publishPreview(selection)}
        />
      </DndContext>
      {retireConfirmOpen && (
        <div className="fixed inset-0 z-50 flex items-center justify-center px-3 py-4">
          <button
            type="button"
            aria-label="Close retire confirmation"
            className="absolute inset-0 bg-black/40 backdrop-blur-sm"
            onClick={() => setRetireConfirmOpen(false)}
          />
          <div
            role="dialog"
            aria-modal="true"
            aria-labelledby="retire-stale-title"
            className="relative w-full max-w-md rounded-panel border border-black/[0.08] bg-white p-4 dark:border-white/[0.1] dark:bg-surface-dark"
          >
            <h2
              id="retire-stale-title"
              className="text-ui-title font-semibold text-foreground-light dark:text-foreground-dark"
            >
              Retire stale tasks?
            </h2>
            <p
              className="mt-2 text-ui-body text-secondary-light dark:text-secondary-dark"
              data-testid="retire-stale-summary"
            >
              {staleCount === 0
                ? 'No stale tasks in this queue right now — everything is still active.'
                : `${staleCount} stale task${staleCount === 1 ? '' : 's'}: backlog or queued work that has not changed for at least 7 days and was never started. Closed tasks stay in history, and you can retry one later from its task page.`}
            </p>
            <div className="mt-4 flex justify-end gap-2">
              <button
                type="button"
                className={uiStyles.secondaryButton}
                onClick={() => setRetireConfirmOpen(false)}
              >
                Keep them
              </button>
              <button
                type="button"
                data-testid="board-retire-confirm"
                className={uiStyles.primaryButton}
                onClick={() => void handleRetireStale()}
                disabled={retiring || staleCount === 0}
              >
                {retiring
                  ? 'Retiring...'
                  : staleCount === 0
                    ? 'Queue is clean'
                    : 'Retire stale tasks'}
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  )
}

function boardFilterEmptyCopy(filters: BoardFilters): BoardFilterEmptyCopy {
  const hasSearch = filters.searchQuery.trim().length > 0
  const hasPriority = filters.priorityFilter !== 'all'
  const hasAssignee = filters.assigneeFilter !== 'all'

  if (hasSearch && !hasPriority && !hasAssignee) {
    return {
      title: 'Search is hiding tasks',
      detail: 'Tasks may still exist. Show all tasks, then search with fewer words.',
      nextStep: 'Next: show all tasks before deciding the board is empty.',
    }
  }

  if (!hasSearch && hasPriority && !hasAssignee) {
    return {
      title: 'Priority choice is hiding tasks',
      detail: 'Tasks may still exist. Show all tasks, then choose one priority at a time.',
      nextStep: 'Next: show all tasks before deciding this priority is empty.',
    }
  }

  if (!hasSearch && !hasPriority && hasAssignee) {
    return {
      title: 'Agent choice is hiding tasks',
      detail: 'Tasks may still exist. Show all tasks, then choose one agent option at a time.',
      nextStep: 'Next: show all tasks before deciding nothing is waiting.',
    }
  }

  return {
    title: 'Search and choices are hiding tasks',
    detail: 'The board still has tasks. Show all tasks, then narrow one choice at a time.',
    nextStep: 'Next: show all tasks, then narrow the board one choice at a time.',
  }
}

interface BoardFilters {
  searchQuery: string
  priorityFilter: BoardPriorityFilter
  assigneeFilter: BoardAssigneeFilter
  canOpenPublishPreview: boolean
}

function summarizeWorkload(columns: Record<ColumnId, TaskSummary[]>): BoardWorkloadSnapshot {
  const backlog = columns.backlog.length
  return {
    backlog,
    unassigned: columns.backlog.filter((task) => !task.assignedTo && !task.assignedAgentName)
      .length,
    inFlight: columns.queued.length + columns.working.length,
    blocked: columns.blocked.length,
    review: columns.done.length,
  }
}

function filterBoardColumns(
  columns: Record<ColumnId, TaskSummary[]>,
  filters: BoardFilters
): Record<ColumnId, TaskSummary[]> {
  return COLUMN_ORDER.reduce(
    (result, columnId) => {
      result[columnId] = columns[columnId].filter((task) => taskMatchesBoardFilters(task, filters))
      return result
    },
    {} as Record<ColumnId, TaskSummary[]>
  )
}

function taskMatchesBoardFilters(task: TaskSummary, filters: BoardFilters): boolean {
  if (filters.priorityFilter !== 'all' && task.priority !== filters.priorityFilter) return false
  if (filters.assigneeFilter === 'assigned' && !task.assignedTo && !task.assignedAgentName)
    return false
  if (filters.assigneeFilter === 'unassigned' && (task.assignedTo || task.assignedAgentName))
    return false

  const query = filters.searchQuery.trim().toLowerCase()
  if (!query) return true

  return taskCardSearchText(task, {
    canOpenPublishPreview: filters.canOpenPublishPreview,
  }).includes(query)
}

function summarizeBoardFilters(
  columns: Record<ColumnId, TaskSummary[]>,
  visibleColumns: Record<ColumnId, TaskSummary[]>
): BoardFilterCounts {
  const tasks = COLUMN_ORDER.flatMap((columnId) => columns[columnId])
  const visibleTasks = COLUMN_ORDER.flatMap((columnId) => visibleColumns[columnId])
  return {
    total: tasks.length,
    visible: visibleTasks.length,
    priority: {
      all: tasks.length,
      urgent: tasks.filter((task) => task.priority === 'urgent').length,
      high: tasks.filter((task) => task.priority === 'high').length,
      normal: tasks.filter((task) => task.priority === 'normal').length,
      low: tasks.filter((task) => task.priority === 'low').length,
    },
    assignee: {
      all: tasks.length,
      assigned: tasks.filter((task) => task.assignedTo || task.assignedAgentName).length,
      unassigned: tasks.filter((task) => !task.assignedTo && !task.assignedAgentName).length,
    },
  }
}
