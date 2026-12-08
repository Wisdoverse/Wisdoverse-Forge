import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { ReviewSnapshotPanel } from '@app/features/detail/ReviewSnapshotPanel'
import {
  orchestrationApi,
  type SelfFixReview,
  type TaskSummary,
} from '@app/shared/api/orchestration'
import { makeTaskSummary } from '../../support/builders/task-summary'

// The panel reads `upsertTask` off the board store; a no-op selector is enough.
vi.mock('@app/entities/navigation/model/board.store', () => ({
  useBoardStore: (selector: (s: { upsertTask: () => void }) => unknown) =>
    selector({ upsertTask: () => {} }),
}))

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
})

function task(overrides: Partial<TaskSummary> = {}): TaskSummary {
  return makeTaskSummary({
    id: 'task-1',
    state: 'completed',
    method: 'code_fix',
    params: { task: 'Fix the bug', message: '' },
    priority: 'normal',
    progress: 100,
    createdAt: '2026-06-16T00:00:00.000Z',
    updatedAt: '2026-06-16T00:00:00.000Z',
    selfFix: true,
    ...overrides,
  })
}

function review(overrides: Partial<SelfFixReview> = {}): SelfFixReview {
  return {
    taskId: 'task-1',
    prNumber: 42,
    prUrl: 'https://github.com/o/r/pull/42',
    diffUrl: 'https://github.com/o/r/pull/42/files',
    headSha: 'deadbeef',
    checksGreen: true,
    sensitive: false,
    reviewStatus: 'in_review',
    currentRevisionRejected: false,
    ...overrides,
  }
}

describe('ReviewSnapshotPanel', () => {
  it('explains finish readiness loading for first-time users', () => {
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockImplementation(
      () => new Promise(() => undefined)
    )

    render(<ReviewSnapshotPanel task={task()} />)

    const loading = screen.getByRole('status', { name: /checking finish readiness/i })
    expect(loading).toHaveTextContent('Checking finish readiness')
    expect(loading).toHaveTextContent(
      'Forge is checking whether this fix is ready to finish and automated checks have passed.'
    )
    expect(loading).toHaveTextContent(
      'If this takes more than a moment, choose Check fix status or ask an owner or admin to confirm finish access.'
    )
    expect(loading).toHaveTextContent(
      'Success looks like automated check status and a Finish this fix button when it is safe.'
    )
    expect(loading).not.toHaveTextContent('Checking fix check status...')
  })

  it('renders the PR link and status once loaded', async () => {
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockResolvedValue(review())
    render(<ReviewSnapshotPanel task={task()} />)

    expect(await screen.findByText('Fix check status')).toBeInTheDocument()
    expect(screen.queryByText('Fix review')).toBeNull()
    expect(screen.queryByText(/code fix review/i)).toBeNull()
    expect(await screen.findByText('Fix check page #42')).toBeInTheDocument()
    expect(screen.queryByText(/Review page/i)).toBeNull()
    expect(screen.queryByText(/GitHub review/i)).toBeNull()
    expect(screen.getByText('Waiting for someone to check')).toBeInTheDocument()
    expect(screen.queryByText('Waiting for review')).toBeNull()
    expect(screen.getByText('Automated checks passed')).toBeInTheDocument()
    expect(screen.queryByText(/Build checks/i)).toBeNull()
    expect(screen.getByLabelText('Check fix status again')).toBeInTheDocument()
    expect(screen.getByText('Check fix status')).toBeInTheDocument()
    expect(screen.queryByText('Check again')).toBeNull()
    expect(screen.queryByLabelText('Refresh review status')).toBeNull()
    expect(screen.getByText('Check the changes')).toBeInTheDocument()
    expect(screen.queryByText(/changed files/i)).toBeNull()
  })

  it.each([
    ['pending', 'Waiting for the check to start'],
    ['rejected', 'Turned down by a reviewer'],
    ['archived_later', 'Not shown here yet. Open the fix check page to see the current status.'],
  ])('labels review status %s with readable text', async (reviewStatus, label) => {
    // `pending` and `rejected` are allowed by the review_status CHECK; any other
    // stored string still gets a visible label instead of an empty one.
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockResolvedValue(review({ reviewStatus }))
    render(<ReviewSnapshotPanel task={task()} />)

    expect(await screen.findByText(label)).toBeInTheDocument()
  })

  it('enables Approve when checks are green and the change is not sensitive', async () => {
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockResolvedValue(
      review({ checksGreen: true, sensitive: false })
    )
    const approveSpy = vi.spyOn(orchestrationApi, 'approveSelfFix').mockResolvedValue('merged')
    render(<ReviewSnapshotPanel task={task()} />)

    const button = await screen.findByTestId('review-approve')
    expect(button).not.toBeDisabled()
    expect(button).toHaveTextContent('Finish this fix')

    fireEvent.click(button)
    await waitFor(() => expect(approveSpy).toHaveBeenCalledWith('task-1'))
    // After finishing both the status row and the button can show terminal
    // wording; target the button unambiguously by its test id.
    await waitFor(() => expect(screen.getByTestId('review-approve')).toHaveTextContent('Finished'))
    expect(screen.getByTestId('review-approve')).toBeDisabled()
  })

  it('disables finishing when automated checks are not green', async () => {
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockResolvedValue(review({ checksGreen: false }))
    render(<ReviewSnapshotPanel task={task()} />)

    expect(await screen.findByTestId('review-approve')).toBeDisabled()
    expect(screen.getByText(/automated checks pass/i)).toBeInTheDocument()
    expect(screen.getByText(/choose check fix status after they finish/i)).toBeInTheDocument()
    expect(screen.queryByText(/use refresh/i)).toBeNull()
    expect(screen.queryByText(/build checks/i)).toBeNull()
    expect(screen.queryByText(/merge unlocks/i)).toBeNull()
  })

  it('disables finishing until a fix check page exists', async () => {
    const approveSpy = vi.spyOn(orchestrationApi, 'approveSelfFix').mockResolvedValue('merged')
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockResolvedValue(
      review({ prNumber: undefined, prUrl: undefined, diffUrl: undefined, checksGreen: true })
    )
    render(<ReviewSnapshotPanel task={task()} />)

    expect(await screen.findByText(/still preparing the fix check page/i)).toBeInTheDocument()
    const button = screen.getByTestId('review-approve')
    expect(button).toBeDisabled()
    expect(screen.getByText(/finish after the agent opens the fix check page/i)).toBeInTheDocument()
    expect(screen.getAllByText(/choose check fix status after it appears/i).length).toBeGreaterThan(
      0
    )
    expect(screen.queryByText(/review page/i)).toBeNull()
    expect(screen.queryByText(/use refresh/i)).toBeNull()
    expect(screen.queryByText(/merge unlocks/i)).toBeNull()

    fireEvent.click(button)

    expect(approveSpy).not.toHaveBeenCalled()
  })

  it('disables Approve and shows a warning when the change is sensitive', async () => {
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockResolvedValue(
      review({ checksGreen: true, sensitive: true, reviewStatus: 'sensitive_blocked' })
    )
    render(<ReviewSnapshotPanel task={task()} />)

    expect(await screen.findByTestId('review-approve')).toBeDisabled()
    expect(screen.getByText('Needs owner or admin check')).toBeInTheDocument()
    expect(screen.getByText(/fix changes sensitive files or settings/i)).toBeInTheDocument()
    expect(screen.queryByText(/owner or admin review/i)).toBeNull()
    expect(screen.queryByText(/project areas/i)).toBeNull()
    expect(screen.queryByText(/maintainer/i)).toBeNull()
    expect(screen.queryByText(/protected files/i)).toBeNull()
  })

  it('disables finishing and explains why when the current revision was rejected', async () => {
    const approveSpy = vi.spyOn(orchestrationApi, 'approveSelfFix').mockResolvedValue('merged')
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockResolvedValue(
      review({ checksGreen: true, currentRevisionRejected: true })
    )
    render(<ReviewSnapshotPanel task={task()} />)

    const button = await screen.findByTestId('review-approve')
    expect(button).toBeDisabled()
    const reason = screen.getByTestId('review-rejected-reason')
    expect(reason).toHaveTextContent(
      'A reviewer rejected this version of the fix, so it cannot finish here.'
    )
    expect(reason).toHaveAttribute('role', 'status')
    expect(button).toHaveAttribute('aria-describedby', reason.id)
    expect(button).toHaveAccessibleDescription(/a reviewer rejected this version/i)
    fireEvent.click(button)
    expect(approveSpy).not.toHaveBeenCalled()
  })

  it('keeps an unconfirmed finish reconcilable even when automated checks are not green', async () => {
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockResolvedValue(
      review({ reviewStatus: 'approved', checksGreen: false })
    )
    render(<ReviewSnapshotPanel task={task({ reviewStatus: 'approved' })} />)

    expect(await screen.findByTestId('review-approve')).not.toBeDisabled()
    expect(screen.getByTestId('review-finish-unconfirmed')).toBeInTheDocument()
    expect(screen.queryByText(/automated checks pass/i)).toBeNull()
  })

  it('still disables finishing an in-review fix when automated checks are not green', async () => {
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockResolvedValue(
      review({ reviewStatus: 'in_review', checksGreen: false })
    )
    render(<ReviewSnapshotPanel task={task()} />)

    expect(await screen.findByTestId('review-approve')).toBeDisabled()
  })

  it.each([
    [
      'errors.self_fix.merge_unconfirmed',
      'The last finish attempt is not confirmed yet. Wait a moment, then choose Finish this fix again.',
    ],
    [
      'errors.self_fix.merge_attempts_exhausted_unconfirmed',
      'No finish attempts remain, and the last one is not confirmed. Merge or close the pull request on GitHub, then choose Finish this fix to update its status.',
    ],
  ])('explains the %s refusal in plain language', async (code, message) => {
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockResolvedValue(
      review({ reviewStatus: 'approved' })
    )
    vi.spyOn(orchestrationApi, 'approveSelfFix').mockRejectedValue(
      new Error(`API 409: {"ok":false,"error":{"code":"${code}","message":"x"}}`)
    )
    render(<ReviewSnapshotPanel task={task({ reviewStatus: 'approved' })} />)

    fireEvent.click(await screen.findByTestId('review-approve'))

    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent(message)
    expect(alert).not.toHaveTextContent('API 409')
  })

  it('explains that another change to this fix is in progress', async () => {
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockResolvedValue(review())
    vi.spyOn(orchestrationApi, 'approveSelfFix').mockRejectedValue(
      new Error(
        'API 409: {"ok":false,"error":{"code":"errors.self_fix.merge_running","message":"x"}}'
      )
    )
    render(<ReviewSnapshotPanel task={task()} />)

    fireEvent.click(await screen.findByTestId('review-approve'))

    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('Another change to this fix is in progress.')
    expect(alert).not.toHaveTextContent('API 409')
  })

  it('explains an unconfirmed finish and keeps Finish this fix available to complete it', async () => {
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockResolvedValue(
      review({ reviewStatus: 'approved' })
    )
    render(<ReviewSnapshotPanel task={task({ reviewStatus: 'approved' })} />)

    expect(await screen.findByText('Finishing started, not confirmed')).toBeInTheDocument()
    expect(screen.getByTestId('review-finish-unconfirmed')).toHaveTextContent(
      'Choose Finish this fix to check and complete it.'
    )
    expect(screen.getByTestId('review-approve')).not.toBeDisabled()
    expect(screen.getByTestId('review-approve')).not.toHaveAttribute('aria-describedby')
  })

  it('explains a server-side rejection refusal without raw API details', async () => {
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockResolvedValue(review())
    vi.spyOn(orchestrationApi, 'approveSelfFix').mockRejectedValue(
      new Error(
        'API 409: {"ok":false,"error":{"code":"errors.maintenance.merge_rejected","message":"x"}}'
      )
    )
    render(<ReviewSnapshotPanel task={task()} />)

    fireEvent.click(await screen.findByTestId('review-approve'))

    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('A reviewer rejected this version of the fix')
    expect(alert).not.toHaveTextContent('API 409')
  })

  it('surfaces a beginner-safe fetch error instead of raw API details', async () => {
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockRejectedValue(
      new Error('API 500: {"error":"database unavailable"}')
    )
    render(<ReviewSnapshotPanel task={task()} />)

    const alert = await screen.findByRole('alert')
    expect(alert).toHaveAttribute('aria-live', 'polite')
    expect(alert).toHaveTextContent(
      'Choose Check fix status again. Forge could not load the current fix check status.'
    )
    expect(alert).not.toHaveTextContent('Refresh review status')
    expect(alert).not.toHaveTextContent('Refresh fix review')
    expect(alert).not.toHaveTextContent('code fix review')
    expect(alert).not.toHaveTextContent('current review status')
    expect(alert).not.toHaveTextContent('API 500')
    expect(alert).not.toHaveTextContent('database')
  })

  it('explains when the current user cannot approve their own pull request', async () => {
    vi.spyOn(orchestrationApi, 'getSelfFixReview').mockResolvedValue(review())
    vi.spyOn(orchestrationApi, 'approveSelfFix').mockRejectedValue(
      new Error('GraphQL: Review Can not approve your own pull request (addPullRequestReview)')
    )
    render(<ReviewSnapshotPanel task={task()} />)

    fireEvent.click(await screen.findByTestId('review-approve'))

    const alert = await screen.findByRole('alert')
    expect(alert).toHaveAttribute('aria-live', 'polite')
    expect(alert).toHaveTextContent('Ask another owner or admin to check this fix.')
    expect(alert).toHaveTextContent(
      'This finish step needs someone else to check changes you opened yourself.'
    )
    expect(alert).not.toHaveTextContent('review system')
    expect(alert).not.toHaveTextContent('review changes')
    expect(alert).not.toHaveTextContent('code host')
    expect(alert).not.toHaveTextContent('maintainer')
    expect(alert).not.toHaveTextContent('pull request')
    expect(alert).not.toHaveTextContent('GraphQL')
    expect(alert).not.toHaveTextContent('addPullRequestReview')
  })

  it('refetches the full snapshot when a pushed review-status change arrives', async () => {
    // First load = in_review; the post-merge refetch returns the fresh snapshot.
    const fetchSpy = vi
      .spyOn(orchestrationApi, 'getSelfFixReview')
      .mockResolvedValueOnce(review({ reviewStatus: 'in_review', checksGreen: true }))
      .mockResolvedValueOnce(review({ reviewStatus: 'merged', checksGreen: true }))
    const { rerender } = render(<ReviewSnapshotPanel task={task({ reviewStatus: 'in_review' })} />)

    // Initial snapshot load.
    expect(await screen.findByText('Waiting for someone to check')).toBeInTheDocument()
    expect(fetchSpy).toHaveBeenCalledTimes(1)

    // Another operator's approve→merge arrives as an `orchestration:task_update`
    // frame → board upsert → this task prop flips to `merged`. The panel re-pulls
    // the full snapshot so every field stays consistent —
    // never stale passing-check copy next to a fresh "Merged".
    rerender(<ReviewSnapshotPanel task={task({ reviewStatus: 'merged' })} />)

    await waitFor(() => expect(screen.getByTestId('review-approve')).toHaveTextContent('Finished'))
    expect(screen.getByTestId('review-approve')).toBeDisabled()
    expect(fetchSpy).toHaveBeenCalledTimes(2)
  })
})
