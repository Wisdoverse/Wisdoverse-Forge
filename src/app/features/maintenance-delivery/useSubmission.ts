import { useEffect, useRef, useState } from 'react'
import { MaintenanceError } from '@app/entities/maintenance'
import { deliveryGuidance } from './guidance'

/** Reuse the reference for an unchanged retry, including a lost HTTP response. */
// shortcut: one remembered request per form; edit-and-restore and plain-HTTP origins are tracked in #1436
export function useSubmission(onSaved: () => void) {
  const active = useRef<AbortController | null>(null)
  const reference = useRef<{ fingerprint: string; key: string; payload: unknown } | null>(null)
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState('')
  useEffect(
    () => () => {
      active.current?.abort()
    },
    []
  )
  /** Forget the remembered request: an explicit rebind starts a new one. */
  function reset() {
    reference.current = null
  }
  async function submit<T extends object>(
    payload: T,
    write: (key: string, payload: T, signal: AbortSignal) => Promise<unknown>,
    bound: string
  ) {
    if (active.current) return
    // A background reload can change only the task version between attempts. Resend the
    // remembered request then, so a lost success is replayed by the server, not duplicated.
    // `bound` names the revision and run the draft is for (not every payload carries the
    // run), so any change to them starts a new request.
    const fingerprint = JSON.stringify([bound, { ...payload, expectedVersion: undefined }])
    if (reference.current?.fingerprint !== fingerprint)
      reference.current = { fingerprint, key: crypto.randomUUID(), payload }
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
        // Stale evidence (409): nothing was saved, so the next attempt uses the current evidence.
        if (error instanceof MaintenanceError && error.reason === 'conflict')
          reference.current = null
        setMessage(deliveryGuidance(error))
      }
    } finally {
      if (!controller.signal.aborted) {
        active.current = null
        setBusy(false)
      }
    }
  }
  return { busy, message, submit, reset }
}
