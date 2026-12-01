import { useCallback, useEffect, useId, useRef, useState } from 'react'
import type { MaintenanceDelivery, ReconcileHeadResult } from '@shared/types/maintenance-delivery'
import { reconcileMaintenanceHead } from '@app/entities/maintenance'
import { uiStyles } from '@app/shared/lib/uiStyles'
import { Feedback } from './fields'
import { useSubmission } from './useSubmission'

const short = (sha: string) => sha.slice(0, 7)

/** The pull request's new head, when an administrator may adopt it now. */
export function adoptableHead(data: MaintenanceDelivery): { stored: string; next: string } | null {
  const observed = data.trace.producedState
  const stored = data.trace.recordedPrHeadSha
  const status = data.recovery.reviewStatus
  const snapshot = observed.snapshot
  if (!observed.headChanged || snapshot?.state !== 'open') return null
  if (!stored || status === 'approved' || status === 'merged') return null
  return { stored, next: snapshot.headSha }
}

/** What the operator can do after the newer revision is recorded. */
export function reconciledNotice(result: ReconcileHeadResult, data: MaintenanceDelivery): string {
  const recorded =
    'The newer revision is now recorded. Earlier reports and verdicts no longer apply.'
  if (result.reviewStatus === 'sensitive_blocked')
    return `${recorded} It changes sensitive files or could not be fully checked, so finishing in Forge is disabled. Ask an owner or admin to review it and finish it on GitHub.`
  if (
    result.reviewStatus === 'changes_requested' ||
    data.recovery.mergeAttempts >= data.recovery.mergeLimit
  )
    return `${recorded} Forge cannot finish this change any more because changes were requested or no finish attempts remain. Review the new revision and finish it on GitHub.`
  return `${recorded} Create a new report for the new revision before acceptance.`
}

/**
 * Adopt the pull request's new head after an outside push. Two steps: the
 * action, then an in-page confirmation showing both revisions.
 */
export function ReconcileHeadForm({
  data,
  onReconciled,
  onFocusLost,
}: {
  data: MaintenanceDelivery
  onReconciled: (notice: string) => void
  /** Where focus goes when the whole group disappears (another operator adopted the head). */
  onFocusLost: () => void
}) {
  const heads = adoptableHead(data)
  // A confirmation belongs to the revisions it showed; a background reload that moves them closes it.
  const shown = heads ? `${heads.stored}:${heads.next}` : null
  const [confirmed, setConfirmed] = useState<string | null>(null)
  // Closed on the first mismatch, so it does not reopen if the pair changes back.
  if (confirmed !== null && confirmed !== shown) setConfirmed(null)
  const confirming = confirmed !== null && confirmed === shown
  const result = useRef<ReconcileHeadResult | null>(null)
  const submission = useSubmission(() => {
    if (result.current) onReconciled(reconciledNotice(result.current, data))
  })
  const consequenceId = useId()
  const confirmRef = useRef<HTMLButtonElement>(null)
  // Move focus to the confirmation when it appears.
  useEffect(() => {
    if (confirming) confirmRef.current?.focus()
  }, [confirming])
  // Focus inside a control or the whole group that an update removes goes to the action
  // replacing it, or to Refresh evidence when the group itself is gone.
  const openRef = useRef<HTMLButtonElement>(null)
  const refocus = useRef(false)
  const keepFocus = useCallback((element: HTMLElement | null) => {
    if (!element) return
    return () => {
      if (element.contains(document.activeElement)) refocus.current = true
    }
  }, [])
  const bindConfirm = useCallback(
    (button: HTMLButtonElement | null) => {
      confirmRef.current = button
      return keepFocus(button)
    },
    [keepFocus]
  )
  useEffect(() => {
    if (!refocus.current) return
    refocus.current = false
    if (openRef.current) openRef.current.focus()
    else onFocusLost()
  })
  if (!heads) return null
  function adopt() {
    if (!heads) return
    const input = { expectedStoredHead: heads.stored, expectedNewHead: heads.next }
    void submission.submit(
      input,
      async (_key, sent, signal) => {
        result.current = await reconcileMaintenanceHead(data.trace.taskId, sent, signal)
      },
      `${heads.stored}:${heads.next}`
    )
  }
  return (
    <div
      ref={keepFocus}
      className={`${uiStyles.cardPadded} space-y-3`}
      data-testid="maintenance-reconcile-head"
      role="group"
      aria-labelledby={`${consequenceId}-title`}
    >
      <h3 id={`${consequenceId}-title`} className="font-medium">
        The pull request has a newer revision
      </h3>
      <p className="break-all font-mono text-ui-caption">
        Recorded revision {short(heads.stored)} · newer revision on GitHub {short(heads.next)}
      </p>
      <p id={consequenceId} className={uiStyles.sectionDescription}>
        Earlier reports and verdicts no longer apply; a new report is needed before acceptance.
      </p>
      {confirming ? (
        <div className="flex flex-wrap gap-2">
          <button
            ref={bindConfirm}
            type="button"
            className={uiStyles.primaryButton}
            disabled={submission.busy}
            aria-describedby={consequenceId}
            onClick={adopt}
          >
            {submission.busy
              ? 'Using the new revision…'
              : `Confirm: use revision ${short(heads.next)}`}
          </button>
          <button
            ref={keepFocus}
            type="button"
            className={uiStyles.secondaryButton}
            disabled={submission.busy}
            onClick={() => setConfirmed(null)}
          >
            Cancel
          </button>
        </div>
      ) : (
        <button
          ref={openRef}
          type="button"
          className={uiStyles.secondaryButton}
          aria-describedby={consequenceId}
          onClick={() => {
            // Choosing a target is an explicit rebind: start a new request.
            submission.reset()
            setConfirmed(shown)
          }}
        >
          Use the new revision
        </button>
      )}
      <Feedback message={submission.message} />
    </div>
  )
}
