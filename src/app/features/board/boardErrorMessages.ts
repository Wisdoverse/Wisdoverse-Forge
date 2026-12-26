import { errorDetail, errorStatus, isNetworkError } from '@app/shared/lib/errorDetail'

export type BoardErrorAction =
  | 'createTask'
  | 'exportTasks'
  | 'retireStaleTasks'
  | 'loadReadiness'
  | 'loadTasks'
  | 'moveTask'
  | 'previewContext'
  | 'publishTask'
  | 'selectProject'

const ACTION_FALLBACKS: Record<BoardErrorAction, string> = {
  createTask:
    'Add the task result, choose a project and a place for new tasks, then create the task again. The task was not created.',
  exportTasks:
    'Check the connection, then export the task history again. The CSV file was not downloaded.',
  retireStaleTasks:
    'Check the connection and that you are an owner or admin, then retire stale tasks again. Nothing was retired.',
  loadReadiness: 'Choose Check agent status before sending work.',
  loadTasks: 'Choose Check tasks again to load tasks.',
  moveTask:
    'Choose Check tasks again, then move the task again. The task was moved back because the board change was not saved.',
  previewContext: 'Choose an agent, then check context items again.',
  publishTask:
    'Check the saved notes, then send the task with selected saved notes again. The task was not sent.',
  selectProject: 'Choose the project again, then create the task. The project was not selected.',
}

const ACTION_RETRY_STEPS: Record<BoardErrorAction, string> = {
  createTask: 'create the task again',
  exportTasks: 'export the task history again',
  retireStaleTasks: 'retire stale tasks again',
  loadReadiness: 'choose Check agent status',
  loadTasks: 'choose Check tasks again',
  moveTask: 'move the task again',
  previewContext: 'open context items from this task again',
  publishTask: 'send the task with selected saved notes again',
  selectProject: 'choose the project again',
}

const RAW_SERVICE_DETAIL =
  /\b(database|sql|stack trace|traceback|exception|panic|internal server error)\b/

export function boardActionErrorMessage(action: BoardErrorAction, err: unknown): string {
  const detail = errorDetail(err)
  const normalized = detail.toLowerCase()
  const status = errorStatus(err, normalized)

  if (/no available agent|no agent.*available/.test(normalized)) {
    return 'No agent can check context items right now. Open Agents to start or connect an agent, then open the Tasks page and check context items again.'
  }

  if (isNetworkError(normalized)) {
    return `${ACTION_FALLBACKS[action]} ${networkRecoveryMessage(action)}`
  }

  if (status === 401) {
    return `Sign in again, then ${ACTION_RETRY_STEPS[action]}.`
  }

  if (
    status === 403 ||
    normalized.includes('permission') ||
    normalized.includes('forbidden') ||
    normalized.includes('role required')
  ) {
    return `Ask an owner or admin to give you access to the Tasks page, then ${ACTION_RETRY_STEPS[action]}. You do not have permission to change this board.`
  }

  if (status === 404) {
    return 'Choose Check tasks again, then choose the current task again.'
  }

  if (status === 409) {
    return `Choose Check tasks again so you see the latest tasks, then ${ACTION_RETRY_STEPS[action]}. The task board changed while you were working.`
  }

  if (status === 422) {
    return validationRecovery(action, detail)
  }

  if (status === 429) {
    return `The board is busy with too many requests. Wait a moment, then ${ACTION_RETRY_STEPS[action]}.`
  }

  if (status && status >= 500) {
    return serviceRecoveryMessage(action)
  }

  if (!status && RAW_SERVICE_DETAIL.test(normalized)) {
    return serviceRecoveryMessage(action)
  }

  return validationRecovery(action, detail)
}

function networkRecoveryMessage(action: BoardErrorAction): string {
  if (action === 'loadReadiness') {
    return 'If it still does not load, check your connection, then choose Check agent status.'
  }
  if (action === 'loadTasks') {
    return 'If it still does not load, check your connection, then choose Check tasks again.'
  }
  return `If it still does not update, check your connection, then ${ACTION_RETRY_STEPS[action]}.`
}

function serviceRecoveryMessage(action: BoardErrorAction): string {
  if (action === 'loadReadiness' || action === 'loadTasks') {
    return `${ACTION_FALLBACKS[action]} If it still fails, ask an owner or admin to check task board access.`
  }
  return `${ACTION_FALLBACKS[action]} If it still fails, ask an owner or admin to check task board actions.`
}

function validationRecovery(action: BoardErrorAction, detail: string): string {
  const normalized = detail.toLowerCase()

  if (normalized.includes('title') || normalized.includes('name')) {
    return 'Add the task result, choose a project and a place for new tasks, then create the task again.'
  }
  if (normalized.includes('project')) {
    return `Choose a project you can access, then ${ACTION_RETRY_STEPS[action]}.`
  }
  if (normalized.includes('lane') || normalized.includes('group')) {
    return `Choose a place for new tasks in this project, then ${ACTION_RETRY_STEPS[action]}.`
  }
  if (normalized.includes('agent')) {
    return `Choose an agent, then ${ACTION_RETRY_STEPS[action]}.`
  }

  return ACTION_FALLBACKS[action]
}
