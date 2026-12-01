import { useEffect, useRef, useState } from 'react'
import { MaintenanceError, type MaintenanceFailure } from '@app/entities/maintenance'
import { deliveryGuidance } from './guidance'

/** No definite server answer: the record may or may not have been saved. */
const UNCONFIRMED = new Set<MaintenanceFailure>([
  'failed',
  'unreachable',
  'timeout',
  'cancelled',
  'invalid-response',
])

/**
 * Reuse the reference for an unchanged retry, including a lost HTTP response.
 * After an unconfirmed result the unchanged draft resends the exact payload and
 * request key, even if a background reload moved the task version, so the server
 * returns the record it may already have saved instead of creating a second one.
 * Any edit, or a different `scope` (the evidence the draft is bound to), starts a
 * fresh payload and key.
 */
export function useSubmission(onSaved: () => void) {
  const active = useRef<AbortController | null>(null)
  const reference = useRef<{ draft: string; key: string; payload: unknown } | null>(null)
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState('')
  useEffect(
    () => () => {
      active.current?.abort()
    },
    []
  )
  async function submit<T extends object>(
    payload: T,
    write: (key: string, payload: T, signal: AbortSignal) => Promise<unknown>,
    scope: string | null = null
  ) {
    if (active.current) return
    // The task version follows background reloads; it is not part of the draft.
    const draft = JSON.stringify([scope, { ...payload, expectedVersion: undefined }])
    if (reference.current?.draft !== draft)
      reference.current = { draft, key: crypto.randomUUID(), payload }
    const { key } = reference.current
    const sent = reference.current.payload as T
    const controller = new AbortController()
    active.current = controller
    setBusy(true)
    setMessage('')
    try {
      await write(key, sent, controller.signal)
      if (!controller.signal.aborted) {
        reference.current = null
        onSaved()
      }
    } catch (error) {
      if (!controller.signal.aborted) {
        const unconfirmed = !(error instanceof MaintenanceError) || UNCONFIRMED.has(error.reason)
        // A definite refusal saved nothing; the next attempt is built from the current evidence.
        if (!unconfirmed) reference.current = null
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
