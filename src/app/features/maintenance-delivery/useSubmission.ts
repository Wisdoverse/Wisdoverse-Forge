import { useEffect, useRef, useState } from 'react'
import { MaintenanceError } from '@app/entities/maintenance'
import { deliveryGuidance } from './guidance'

/**
 * A definite answer: the server decided, so a new attempt may start over. Any 2xx
 * (handled on success), or a 4xx other than 408 and 429. Everything else (no
 * response, an unreadable success, 408, 429, any 5xx) may have saved the record.
 */
function definite(error: unknown) {
  const status = error instanceof MaintenanceError ? error.status : undefined
  return status !== undefined && status >= 400 && status < 500 && status !== 408 && status !== 429
}

/** A request key the server accepts (a non-nil UUID), derived with SHA-256. */
async function requestKey(material: string) {
  const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(material))
  const bytes = new Uint8Array(digest).slice(0, 16)
  bytes[6] = (bytes[6] & 0x0f) | 0x80 // version 8: custom
  bytes[8] = (bytes[8] & 0x3f) | 0x80 // RFC 9562 variant
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('')
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`
}

/**
 * Submit a draft so that a retry can never create a second record. The request key
 * is derived from what the draft says (`scope` names the form, task and the bound
 * revision and run) plus a salt: the same draft always gets the same key, any edit or
 * rebind gets another, and editing back returns to the original. The first payload
 * sent for a key is frozen, task version included, and resent for every later send
 * of that key, so the server's replay returns the record if an earlier attempt saved
 * it. The salt, and with it every frozen payload, changes only on a definite answer.
 */
export function useSubmission(onSaved: () => void) {
  const active = useRef<AbortController | null>(null)
  const salt = useRef(crypto.randomUUID())
  const frozen = useRef(new Map<string, unknown>())
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState('')
  useEffect(
    () => () => {
      active.current?.abort()
    },
    []
  )
  function renew() {
    salt.current = crypto.randomUUID()
    frozen.current.clear()
  }
  async function submit<T extends object>(
    payload: T,
    write: (key: string, payload: T, signal: AbortSignal) => Promise<unknown>,
    scope: string
  ) {
    if (active.current) return
    const controller = new AbortController()
    active.current = controller
    setBusy(true)
    setMessage('')
    try {
      // The task version follows background reloads; it is not part of what the draft says.
      const draft = { ...payload, expectedVersion: undefined }
      const key = await requestKey(JSON.stringify([scope, draft, salt.current]))
      if (!frozen.current.has(key)) frozen.current.set(key, payload)
      await write(key, frozen.current.get(key) as T, controller.signal)
      if (!controller.signal.aborted) {
        renew()
        onSaved()
      }
    } catch (error) {
      if (!controller.signal.aborted) {
        if (definite(error)) renew()
        setMessage(deliveryGuidance(error))
      }
    } finally {
      if (!controller.signal.aborted) {
        active.current = null
        setBusy(false)
      }
    }
  }
  return { busy, message, submit }
}
