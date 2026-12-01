import { useState } from 'react'
import type { MaintenanceDelivery } from '@shared/types/maintenance-delivery'
import { uiStyles } from '@app/shared/lib/uiStyles'

/** The recorded revision and run a draft is written for. */
export const evidenceLabel = (data: MaintenanceDelivery) =>
  `revision ${data.currentRevision} · run ${data.latestRunId ?? 'none recorded'}`

/**
 * Keep a typed draft on the evidence it was started for. Evidence refreshed
 * in the background can move to a new revision or run; the draft then keeps
 * its text but waits for an explicit confirmation instead of being rebound.
 * A task version change alone does not change `current` and is adopted.
 */
export function useDraftBinding(current: string) {
  const [pinned, setPinned] = useState<string | null>(null)
  return {
    stale: pinned !== null && pinned !== current,
    pinned,
    current,
    edit: () => setPinned((old) => old ?? current),
    confirm: () => setPinned(current),
  }
}

export function StaleDraftNotice({
  binding,
  canConfirm = true,
}: {
  binding: ReturnType<typeof useDraftBinding>
  canConfirm?: boolean
}) {
  if (!binding.stale) return null
  return (
    <div role="status" className={`${uiStyles.note} space-y-2 break-all`}>
      <p>
        The evidence changed while you were writing. This draft was started for {binding.pinned};
        the current evidence is {binding.current}. Your text is kept and nothing was submitted.
      </p>
      {canConfirm ? (
        <button type="button" className={uiStyles.secondaryButton} onClick={binding.confirm}>
          Use the current evidence for this draft
        </button>
      ) : (
        <p>Create a report for the current run and revision before recording this verdict.</p>
      )}
    </div>
  )
}
