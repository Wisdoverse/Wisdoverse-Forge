import { errorDetail, errorStatus, isNetworkError } from '@app/shared/lib/errorDetail'

export type GovernanceAuditErrorAction = 'exportAudit' | 'exportTasks' | 'loadAudit'

const ACTION_FALLBACKS: Record<GovernanceAuditErrorAction, string> = {
  exportAudit: 'Keep secrets hidden, choose Check change history again, then export again.',
  exportTasks:
    'Check the connection, then export the task history again. The CSV file was not downloaded.',
  loadAudit: 'Choose Check change history again, then show changes again.',
}

const ACTION_RETRY_STEPS: Record<GovernanceAuditErrorAction, string> = {
  exportAudit: 'choose Export change history again',
  exportTasks: 'choose Export task history again',
  loadAudit: 'choose Check change history again',
}

export function governanceAuditErrorMessage(
  action: GovernanceAuditErrorAction,
  err: unknown
): string {
  const detail = errorDetail(err)
  const normalized = detail.toLowerCase()
  const status = errorStatus(err, normalized)

  if (isNetworkError(normalized)) {
    return `${ACTION_FALLBACKS[action]} ${networkRecoveryMessage(action)}`
  }

  if (status == null && isServiceError(detail)) {
    return `${ACTION_FALLBACKS[action]} If it still fails, ask an owner or admin to check change history access.`
  }

  if (status === 401) {
    return `Your sign-in expired. Sign in again, then ${ACTION_RETRY_STEPS[action]}.`
  }

  if (
    status === 403 ||
    normalized.includes('permission') ||
    normalized.includes('forbidden') ||
    normalized.includes('role required')
  ) {
    return `Ask an owner or admin to update your team space access, then ${ACTION_RETRY_STEPS[action]}. You do not have permission to view or export change history.`
  }

  if (status === 404) {
    return `Open Admin change history again, then ${ACTION_RETRY_STEPS[action]}. If it still fails, ask an owner or admin to check team space access.`
  }

  if (status === 409) {
    return action === 'exportAudit'
      ? 'Choose Check change history again, then choose Export change history again because the change list changed while export was running.'
      : 'Choose Check change history again because the change list changed while you were checking it.'
  }

  if (status === 422) {
    return validationMessage(action, detail)
  }

  if (status === 429) {
    return `Wait a moment, then ${ACTION_RETRY_STEPS[action]}. Change history is handling too many requests right now.`
  }

  if (status && status >= 500) {
    return `${ACTION_FALLBACKS[action]} If it still fails, ask an owner or admin to check change history access.`
  }

  return validationMessage(action, detail)
}

function isServiceError(detail: string): boolean {
  return /\b(database|sql|stack trace|traceback|exception|panic|internal server error)\b/i.test(
    detail
  )
}

function networkRecoveryMessage(action: GovernanceAuditErrorAction): string {
  if (action === 'exportAudit') {
    return 'If it still does not export, check your connection and choose Export change history again.'
  }
  return 'If it still does not load, check your connection and choose Check change history again.'
}

function validationMessage(action: GovernanceAuditErrorAction, detail: string): string {
  const normalized = detail.toLowerCase()
  if (normalized.includes('time')) {
    return 'Choose a valid time range. Make sure From is before To, then show changes again.'
  }
  if (normalized.includes('limit')) {
    return 'Enter a row limit from 1 to 200, then show changes again.'
  }
  if (normalized.includes('event')) {
    return 'Choose a common change view or paste a specific change name, then show changes again.'
  }
  if (normalized.includes('id')) {
    return 'Check the selected team space, work area, person, or task help text, then show changes again.'
  }
  return ACTION_FALLBACKS[action]
}
