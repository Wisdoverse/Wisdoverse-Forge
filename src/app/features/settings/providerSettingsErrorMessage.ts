import { RAW_SERVICE_DETAIL, errorText, statusCode, isNetworkError } from './settingsError'

type ProviderSettingsAction = 'load' | 'save' | 'remove'

function actionFromText(text: string): ProviderSettingsAction {
  const lower = text.toLowerCase()
  if (/\b(delete|deleted|remove|removed|removing)\b/i.test(text)) return 'remove'
  if (
    /\b(save|saved|saving|create|created|creating|update|updated|updating)\b/i.test(text) ||
    lower.includes('required fields for provider') ||
    lower.includes('api key is required') ||
    lower.includes('model is required') ||
    lower.includes('base url is required') ||
    lower.includes('base_url is required') ||
    lower.includes('invalid provider') ||
    lower.includes('already exists') ||
    lower.includes('duplicate')
  ) {
    return 'save'
  }
  return 'load'
}

function retryAction(action: ProviderSettingsAction): string {
  if (action === 'save') return 'save this AI service again'
  if (action === 'remove') return 'remove this AI service again'
  return 'open Settings and AI services again'
}

function validationGuidance(lower: string): string {
  if (lower.includes('api key') || lower.includes('token') || lower.includes('key')) {
    return 'Paste the service access key from the selected AI service, then save again.'
  }
  if (lower.includes('model')) {
    return 'Keep the suggested service choice or choose the choice name from your service guide, then save again.'
  }
  if (lower.includes('base url') || lower.includes('base_url')) {
    return 'Add the service address for this AI service, then save again.'
  }
  if (lower.includes('provider')) {
    return 'Choose an AI service from the list, then save again.'
  }
  return 'Choose the AI service, keep the suggested service choice, add the service access key if needed, then save again.'
}

export function providerSettingsErrorMessage(error: unknown): string {
  const text = errorText(error)
  const lower = text.toLowerCase()
  const code = statusCode(error)
  const action = actionFromText(text)
  const retry = retryAction(action)

  if (code === 401 || lower.includes('sign in again') || lower.includes('unauthorized')) {
    return `Sign in again, then ${retry}. Your sign-in expired.`
  }
  if (
    code === 403 ||
    lower.includes('permission') ||
    lower.includes('forbidden') ||
    lower.includes('role required')
  ) {
    return 'Ask an owner or admin to let you manage AI services.'
  }
  if (code === 409 || lower.includes('already exists') || lower.includes('duplicate')) {
    return 'Open Settings and AI services again, check the current AI service, then choose a different name or remove the old service first.'
  }
  if (RAW_SERVICE_DETAIL.test(lower)) {
    if (action === 'load') {
      return 'Open Settings and AI services again. If it still fails, ask an owner or admin to check AI services.'
    }
    return `Open Settings and AI services again, then ${retry}. If it still fails, ask an owner or admin to check AI services.`
  }
  if (
    code === 422 ||
    lower.includes('api key') ||
    lower.includes('model is required') ||
    lower.includes('base url') ||
    lower.includes('invalid provider')
  ) {
    return validationGuidance(lower)
  }
  if (code === 429 || lower.includes('busy') || lower.includes('too many')) {
    return `Wait a minute, then ${retry}. Forge is receiving too many AI service requests right now.`
  }
  if (code != null && code >= 500) {
    if (action === 'load') {
      return 'Open Settings and AI services again. If it still fails, ask an owner or admin to check AI services.'
    }
    return `Open Settings and AI services again, then ${retry}. If it still fails, ask an owner or admin to check AI services.`
  }
  if (isNetworkError(error)) {
    if (action === 'load') {
      return 'Check your connection, then open Settings and AI services again. Forge could not connect while opening AI services.'
    }
    if (action === 'remove') {
      return 'Check your connection, then remove this AI service again. The removal did not finish.'
    }
    return 'Check your connection, then save this AI service again. The save did not finish.'
  }

  if (action === 'load') {
    return 'Open Settings and AI services again. If it still fails, ask an owner or admin to check AI services.'
  }

  return `${retry.charAt(0).toUpperCase()}${retry.slice(1)}. If it still fails, ask an owner or admin to check AI services.`
}
