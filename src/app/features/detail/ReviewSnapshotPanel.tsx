import { useEffect, useId, useState } from 'react'
import { useRealtimeDelivery } from '@app/shared/model/websocket.context'
import {
  CheckCircle2,
  ExternalLink,
  GitPullRequest,
  Loader2,
  RefreshCw,
  ShieldAlert,
  XCircle,
} from 'lucide-react'
import { cn } from '@app/shared/lib/utils'
import { uiStyles } from '@app/shared/lib/uiStyles'
import { BeginnerLoadingState } from '@app/shared/ui/BeginnerLoadingState'
import {
  orchestrationApi,
  type SelfFixReview,
  type SelfFixReviewStatus,
  type TaskSummary,
} from '@app/shared/api/orchestration'
import { useBoardStore } from '@app/entities/navigation'
import { reviewSnapshotErrorMessage } from './model/reviewSnapshotErrorMessage'

interface ReviewSnapshotPanelProps {
  task: TaskSummary
}

const STATUS_LABEL: Record<SelfFixReviewStatus, string> = {
  pending: 'Waiting for the check to start',
  in_review: 'Waiting for someone to check',
  approved: 'Finishing started, not confirmed',
  changes_requested: 'Needs changes',
  rejected: 'Turned down by a reviewer',
  merged: 'Finished',
  sensitive_blocked: 'Needs owner or admin check',
}

/** Total lookup: a status this page does not know yet still shows a readable label. */
function reviewStatusLabel(status: string): string {
  return (
    Object.entries(STATUS_LABEL).find(([key]) => key === status)?.[1] ??
    'Not shown here yet. Open the fix check page to see the current status.'
  )
}

/**
 * Pull request review surface (plan milestone 9). Fetches the server-side
 * review state and lets an operator approve and merge. Approve is enabled ONLY
 * when a pull request exists and `checksGreen && !sensitive &&
 * reviewStatus !== 'merged' && !currentRevisionRejected`; the merge decision still lives server-side, so
 * disabling here is defense-in-depth, not the security boundary. Errors are
 * surfaced in a banner — never swallowed.
 */
export function ReviewSnapshotPanel({ task }: ReviewSnapshotPanelProps) {
  const upsertTask = useBoardStore((state) => state.upsertTask)
  const [review, setReview] = useState<SelfFixReview | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const [approving, setApproving] = useState(false)
  const rejectedReasonId = useId()
  const { recoveryVersion } = useRealtimeDelivery()

  // Load the pull request review on mount AND whenever the task's review status
  // changes. A server-side transition (another operator's approve→merge, or
  // the PR worker opening the pull request) is broadcast as an
  // `orchestration:task_update` frame → board upsert → this task prop. Keying
  // the fetch on `task.reviewStatus` re-pulls the full snapshot on that real
  // transition, so `checksGreen`/`sensitive`/`prNumber` stay consistent with
  // the new status instead of going stale. This is NOT a fetch-on-every-render
  // loop: status transitions are rare and the effect ignores all other task
  // field changes. While refetching, the prior snapshot stays on screen (the
  // loading screen only shows when there is no snapshot yet).
  useEffect(() => {
    let cancelled = false
    setLoading(true)
    setError(null)
    orchestrationApi
      .getSelfFixReview(task.id)
      .then((snapshot) => {
        if (!cancelled) setReview(snapshot)
      })
      .catch((err) => {
        if (!cancelled) setError(reviewSnapshotErrorMessage('load', err))
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [task.id, task.reviewStatus, recoveryVersion])

  async function refresh() {
    setLoading(true)
    setError(null)
    try {
      setReview(await orchestrationApi.getSelfFixReview(task.id))
    } catch (err) {
      setError(reviewSnapshotErrorMessage('load', err))
    } finally {
      setLoading(false)
    }
  }

  async function approve() {
    if (!review?.prNumber || !review.prUrl) return
    setApproving(true)
    setError(null)
    try {
      const reviewStatus = await orchestrationApi.approveSelfFix(task.id)
      setReview({ ...review, reviewStatus })
      upsertTask({ ...task, reviewStatus })
    } catch (err) {
      setError(reviewSnapshotErrorMessage('approve', err))
    } finally {
      setApproving(false)
    }
  }

  const merged = review?.reviewStatus === 'merged'
  const hasPullRequest = Boolean(review?.prNumber && review.prUrl)
  const rejected = Boolean(review?.currentRevisionRejected) && !merged
  // An unconfirmed finish must stay reconcilable even with red or unknown CI;
  // the server re-checks every gate before a real merge.
  const unconfirmed = review?.reviewStatus === 'approved'
  const approveDisabled =
    !review ||
    !hasPullRequest ||
    (!review.checksGreen && !unconfirmed) ||
    review.sensitive ||
    rejected ||
    merged ||
    approving

  return (
    <div className="py-3 space-y-3" data-testid="review-snapshot-panel">
      <div className="flex items-center justify-between">
        <span className="text-ui-caption font-medium text-secondary-light dark:text-secondary-dark">
          Fix check status
        </span>
        <button
          onClick={refresh}
          disabled={loading}
          className={cn(
            uiStyles.subtleButton,
            'h-auto gap-1 px-0 text-ui-caption',
            'hover:text-foreground-light dark:hover:text-foreground-dark transition-colors disabled:opacity-50'
          )}
          aria-label="Check fix status again"
        >
          <RefreshCw size={11} className={loading ? 'animate-spin' : undefined} />
          Check fix status
        </button>
      </div>

      {error && (
        <div className={uiStyles.error} role="alert" aria-live="polite">
          {error}
        </div>
      )}

      {loading && !review ? (
        <BeginnerLoadingState
          title="Checking finish readiness"
          detail="Forge is checking whether this fix is ready to finish and automated checks have passed."
          nextStep="If this takes more than a moment, choose Check fix status or ask an owner or admin to confirm finish access."
          success="Success looks like automated check status and a Finish this fix button when it is safe."
          testId="review-snapshot-loading"
          framed={false}
          compact
        />
      ) : review ? (
        <div className="space-y-3 rounded-card border border-black/[0.06] bg-white p-3 dark:border-white/[0.08] dark:bg-white/[0.04]">
          {/* PR linkage */}
          {hasPullRequest ? (
            <a
              href={review.prUrl}
              target="_blank"
              rel="noopener noreferrer"
              className="flex items-center gap-2 text-ui-body font-medium text-apple-blue hover:underline"
            >
              <GitPullRequest size={14} />
              Fix check page #{review.prNumber}
              <ExternalLink size={11} />
            </a>
          ) : (
            <p className="text-ui-body text-secondary-light dark:text-secondary-dark">
              The agent is still preparing the fix check page for this fix. Choose Check fix status
              after it appears.
            </p>
          )}

          {/* Status + CI + sensitive rows */}
          <div className="space-y-1.5 text-ui-body">
            {review.reviewStatus && (
              <Row label="Status" value={reviewStatusLabel(review.reviewStatus)} />
            )}
            <div className="flex items-center gap-1.5">
              {review.checksGreen ? (
                <CheckCircle2 size={13} className="text-apple-green" />
              ) : (
                <XCircle size={13} className="text-secondary-light dark:text-secondary-dark" />
              )}
              <span className="text-foreground-light dark:text-foreground-dark">
                {review.checksGreen ? 'Automated checks passed' : 'Automated checks still running'}
              </span>
            </div>
            {review.sensitive && (
              <div className="flex items-start gap-1.5 text-apple-red">
                <ShieldAlert size={13} className="mt-px shrink-0" />
                <span>
                  This fix changes sensitive files or settings. Ask an owner or admin to check and
                  finish it manually.
                </span>
              </div>
            )}
          </div>

          {review.diffUrl && (
            <a
              href={review.diffUrl}
              target="_blank"
              rel="noopener noreferrer"
              className="inline-flex items-center gap-1 text-ui-caption text-secondary-light transition-colors hover:text-apple-blue dark:text-secondary-dark"
            >
              Check the changes
              <ExternalLink size={10} />
            </a>
          )}

          {/* Approve action */}
          <div className="pt-1">
            <button
              onClick={approve}
              disabled={approveDisabled}
              aria-describedby={rejected ? rejectedReasonId : undefined}
              data-testid="review-approve"
              className={cn(uiStyles.primaryButton, 'w-full')}
            >
              {approving && <Loader2 size={13} className="animate-spin" />}
              {merged ? 'Finished' : approving ? 'Finishing…' : 'Finish this fix'}
            </button>
            {!merged && !hasPullRequest && (
              <p className="mt-1.5 text-ui-caption text-secondary-light dark:text-secondary-dark">
                You can finish after the agent opens the fix check page. Choose Check fix status
                after it appears.
              </p>
            )}
            {rejected && (
              <p
                id={rejectedReasonId}
                role="status"
                className="mt-1.5 text-ui-caption text-apple-red"
                data-testid="review-rejected-reason"
              >
                A reviewer rejected this version of the fix, so it cannot finish here. Record a new
                review decision on a newer report, or finish the change on GitHub, then choose Check
                fix status.
              </p>
            )}
            {unconfirmed && (
              <p
                role="status"
                className="mt-1.5 text-ui-caption text-secondary-light dark:text-secondary-dark"
                data-testid="review-finish-unconfirmed"
              >
                Forge started finishing this fix but could not confirm it finished. Choose Finish
                this fix to check and complete it.
              </p>
            )}
            {!merged &&
              !unconfirmed &&
              hasPullRequest &&
              !review.checksGreen &&
              !review.sensitive && (
                <p className="mt-1.5 text-ui-caption text-secondary-light dark:text-secondary-dark">
                  You can finish after automated checks pass. Choose Check fix status after they
                  finish.
                </p>
              )}
          </div>
        </div>
      ) : null}
    </div>
  )
}

function Row({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex items-center justify-between">
      <span className="text-secondary-light dark:text-secondary-dark">{label}</span>
      <span className="text-foreground-light dark:text-foreground-dark">{value}</span>
    </div>
  )
}
