import { RAW_SERVICE_DETAIL, errorText, statusCode, isNetworkError } from './settingsError'

type SshKeyAction = 'load' | 'save' | 'remove'

function actionFromText(text: string): SshKeyAction {
  const lower = text.toLowerCase()
  if (/\b(save|saving|saved|create|created|update|updated)\b/i.test(text)) return 'save'
  if (/\b(delete|deleted|remove|removed|removing)\b/i.test(text)) return 'remove'
  if (
    lower.includes('add a name') ||
    lower.includes('add a label') ||
    lower.includes('shareable ssh') ||
    lower.includes('public ssh key') ||
    lower.includes('public key') ||
    lower.includes('private key') ||
    lower.includes('already exists') ||
    lower.includes('duplicate') ||
    lower.includes('required')
  ) {
    return 'save'
  }
  return 'load'
}

function retryAction(action: SshKeyAction): string {
  if (action === 'save') return 'save this code access for SSH links again'
  if (action === 'remove') return 'remove this code access for SSH links again'
  return 'open Settings and code access for SSH links again'
}

function connectionMessage(action: SshKeyAction): string {
  if (action === 'load') {
    return 'Check your connection, then open Settings and code access for SSH links again. Forge could not connect while opening code access for SSH links.'
  }
  if (action === 'remove') {
    return 'Check your connection, then remove this code access for SSH links again. The removal did not finish.'
  }
  return 'Check your connection, then save this code access for SSH links again. The save did not finish.'
}

export function sshKeysErrorMessage(error: unknown): string {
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
    return 'Ask an owner or admin for access to manage code access for SSH links.'
  }
  if (isNetworkError(error)) {
    return connectionMessage(action)
  }
  if (RAW_SERVICE_DETAIL.test(lower)) {
    if (action === 'load') {
      return 'Open Settings and code access for SSH links again. If it still fails, ask an owner or admin to check code access for SSH links.'
    }
    return `Open Settings and code access for SSH links again, then ${retry}. If it still fails, ask an owner or admin to check code access for SSH links.`
  }
  if (
    lower.includes('add a name') ||
    lower.includes('add a label') ||
    lower.includes('access name')
  ) {
    return 'Add a name for this access, then save again.'
  }
  if (
    lower.includes('invalid public key') ||
    lower.includes('invalid ssh key') ||
    lower.includes('bad key') ||
    lower.includes('private key') ||
    lower.includes('openssh private key') ||
    lower.includes('begin private key')
  ) {
    return 'Paste only the safe one-line public key from the .pub file, then save again. Do not paste a private key block.'
  }
  if (code === 409 || lower.includes('already exists') || lower.includes('duplicate')) {
    return 'Choose the saved access or remove the old one first. This safe public key line is already saved.'
  }
  if (
    lower.includes('shareable ssh line') ||
    lower.includes('shareable ssh key') ||
    lower.includes('public key') ||
    lower.includes('ssh key')
  ) {
    return 'Paste the safe public key line from the .pub file, then save again.'
  }
  if (code === 422 || lower.includes('required') || lower.includes('missing')) {
    return `Check the access name and safe public key line, then ${retry}.`
  }
  if (code === 429 || lower.includes('busy') || lower.includes('too many')) {
    return `Wait a minute, then ${retry}. Forge is receiving too many requests for code access for SSH links right now.`
  }
  if (code != null && code >= 500) {
    if (action === 'load') {
      return 'Open Settings and code access for SSH links again. If it still fails, ask an owner or admin to check code access for SSH links.'
    }
    return `Open Settings and code access for SSH links again, then ${retry}. If it still fails, ask an owner or admin to check code access for SSH links.`
  }

  if (action === 'load') {
    return 'Open Settings and code access for SSH links again. If it still fails, ask an owner or admin to check code access for SSH links.'
  }

  return `${retry.charAt(0).toUpperCase()}${retry.slice(1)}. If it still fails, ask an owner or admin to check code access for SSH links.`
}
