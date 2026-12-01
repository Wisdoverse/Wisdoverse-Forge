import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { MaintenanceDeliveryPanel } from '@app/features/maintenance-delivery'
import { MaintenanceError } from '@app/entities/maintenance'
import { useBoardStore, useNavigationStore } from '@app/entities/navigation'
import { dispatchWsMessage } from '@app/hooks/useWsDispatch'
import { WebSocketContext } from '@app/shared/model/websocket.context'
import { maintenanceTaskId } from '../../support/fixtures/maintenance'
import {
  maintenanceDelivery,
  maintenanceDeliveryDecision,
  maintenanceDeliveryReport,
} from '../../support/fixtures/maintenance-delivery'
import type { MaintenanceDelivery } from '@shared/types/maintenance-delivery'

const mocks = vi.hoisted(() => ({
  auth: {
    user: { id: 'admin-1', orgId: 'org-1', isAdmin: true },
    isAuthenticated: true,
    isLoading: false,
  },
  get: vi.fn(),
  report: vi.fn(),
  decision: vi.fn(),
  handoff: vi.fn(),
  reconcile: vi.fn(),
}))
vi.mock('@app/shared/model/auth.context', () => ({ useAuth: () => mocks.auth }))
vi.mock('@app/entities/maintenance', async (original) => ({
  ...(await original<typeof import('@app/entities/maintenance')>()),
  getMaintenanceDelivery: mocks.get,
  createVerification: mocks.report,
  recordMaintenanceDecision: mocks.decision,
  recordMaintenanceHandoff: mocks.handoff,
  reconcileMaintenanceHead: mocks.reconcile,
}))
beforeEach(() => {
  mocks.auth = {
    user: { id: 'admin-1', orgId: 'org-1', isAdmin: true },
    isAuthenticated: true,
    isLoading: false,
  }
  useNavigationStore.setState({ selectedOrgId: 'org-1' })
  useBoardStore.getState().reset()
  mocks.get.mockResolvedValue(maintenanceDelivery())
  mocks.report.mockResolvedValue(maintenanceDeliveryReport())
  mocks.decision.mockResolvedValue(maintenanceDeliveryDecision())
})
afterEach(cleanup)
function fillReport() {
  fireEvent.change(screen.getByLabelText('Allowed scope'), { target: { value: 'one module' } })
  fireEvent.change(screen.getByLabelText('Acceptance criteria'), {
    target: { value: 'tests pass' },
  })
  fireEvent.change(screen.getByLabelText('Environment and constraints'), {
    target: { value: 'same fixture' },
  })
  fireEvent.change(screen.getByLabelText('Changes and known failures'), {
    target: { value: 'updated one module' },
  })
}
const otherTaskId = '22222222-2222-4222-8222-222222222222'
const updatedAt = '2026-11-30T00:00:00Z'
function taskSummary(id: string, rowVersion: number) {
  return {
    id,
    groupId: 'g-other',
    state: 'completed',
    method: 'work',
    params: { task: 'Maintenance task', message: 'Fix it' },
    priority: 'normal',
    progress: 100,
    createdBy: 'another-user',
    createdAt: updatedAt,
    // A recorded PR preparation failure bumps only rowVersion, never updatedAt.
    updatedAt,
    rowVersion,
    selfFix: true,
    contextCounts: { appliedMemories: 0, appliedSkills: 0, total: 0 },
    attempt: 1,
  }
}
/** What the task page does on a cold deep link: the task is cached but not on the board. */
function openTaskFromDeepLink() {
  useBoardStore.getState().setSelectedGroupId('g-board')
  useBoardStore.getState().upsertTask(taskSummary(maintenanceTaskId, 3) as never)
  useBoardStore.getState().upsertTask(taskSummary(otherTaskId, 8) as never)
}
function announce(id: string, rowVersion: number) {
  act(() => {
    dispatchWsMessage({
      type: 'orchestration:task_update',
      payload: {
        action: 'self_fix.delivery_changed',
        eventId: `evt-${id}-${rowVersion}`,
        task: taskSummary(id, rowVersion),
      },
    })
  })
}
function failed(data = maintenanceDelivery()): MaintenanceDelivery {
  return {
    ...data,
    taskVersion: 4,
    recovery: {
      ...data.recovery,
      bridge: {
        state: 'dead',
        attempts: 1,
        limit: 3,
        nextAttemptAt: null,
        failure: {
          code: 'errors.self_fix.github_not_configured',
          message: 'The Forge GitHub App is not configured.',
        },
      },
    },
  }
}
function realtimeView(readyVersion: number) {
  return (
    <WebSocketContext.Provider
      value={{
        status: 'connected',
        delivery: { paused: false, recoveryVersion: 0, readyVersion },
        send: vi.fn(),
        subscribe: vi.fn(),
      }}
    >
      <MaintenanceDeliveryPanel taskId={maintenanceTaskId} />
    </WebSocketContext.Provider>
  )
}
describe('maintenance evidence refreshed by realtime task updates', () => {
  it('shows a newly recorded failure on a task update for this task and keeps typed drafts', async () => {
    openTaskFromDeepLink()
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByTestId('verification-report')
    fillReport()
    fireEvent.change(screen.getByLabelText('Handoff blocker or reason'), {
      target: { value: 'waiting on the GitHub App' },
    })
    mocks.get.mockResolvedValue(failed())

    announce(otherTaskId, 9)
    expect(mocks.get).toHaveBeenCalledTimes(1)

    announce(maintenanceTaskId, 4)
    expect(screen.queryByText(/Loading recorded evidence/)).not.toBeInTheDocument()
    expect(
      await screen.findByRole('heading', {
        name: 'Last pull request preparation failure requiring action',
      })
    ).toBeInTheDocument()
    expect(mocks.get).toHaveBeenCalledTimes(2)
    expect(screen.getByLabelText('Allowed scope')).toHaveValue('one module')
    expect(screen.getByLabelText('Handoff blocker or reason')).toHaveValue(
      'waiting on the GitHub App'
    )

    // Same revision and run: the new task version is adopted without a prompt.
    expect(screen.queryByText(/The evidence changed while you were writing/)).toBeNull()
    fireEvent.submit(screen.getByLabelText('Allowed scope').closest('form')!)
    await waitFor(() => expect(mocks.report).toHaveBeenCalledTimes(1))
    expect(mocks.report.mock.calls[0][1]).toMatchObject({ expectedVersion: 4, scope: 'one module' })
  })
  it('keeps a draft on its revision and run until the administrator confirms the new ones', async () => {
    openTaskFromDeepLink()
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByTestId('verification-report')
    fillReport()
    fireEvent.change(screen.getByLabelText('Verdict reason and quality findings'), {
      target: { value: 'needs more review' },
    })
    const moved = { ...failed(), currentRevision: 'e'.repeat(40), latestRunId: null }
    mocks.get.mockResolvedValue(moved)

    announce(maintenanceTaskId, 4)
    const notices = await screen.findAllByText(/The evidence changed while you were writing/)
    expect(notices).toHaveLength(2)
    expect(notices[0]).toHaveTextContent(`revision ${'e'.repeat(40)} · run none recorded`)
    expect(screen.getByLabelText('Allowed scope')).toHaveValue('one module')
    expect(screen.getByLabelText('Verdict reason and quality findings')).toHaveValue(
      'needs more review'
    )
    expect(screen.getByRole('button', { name: 'Save human verdict', hidden: true })).toBeDisabled()
    expect(
      screen.getByText(
        'Create a report for the current run and revision before recording this verdict.'
      )
    ).toBeInTheDocument()

    const report = screen.getByLabelText('Allowed scope').closest('form')!
    expect(
      within(report).getByRole('button', { name: 'Save verification report', hidden: true })
    ).toBeDisabled()
    fireEvent.submit(report)
    expect(mocks.report).not.toHaveBeenCalled()

    fireEvent.click(
      within(report).getByRole('button', {
        name: 'Use the current evidence for this draft',
        hidden: true,
      })
    )
    fireEvent.submit(report)
    await waitFor(() => expect(mocks.report).toHaveBeenCalledTimes(1))
    expect(mocks.report.mock.calls[0][1]).toMatchObject({
      expectedVersion: 4,
      expectedRevision: 'e'.repeat(40),
      runId: null,
    })
  })
  it('closes an open revision confirmation when a reload moves the revisions it showed', async () => {
    openTaskFromDeepLink()
    const data = maintenanceDelivery()
    data.trace.producedState.headChanged = true
    data.trace.producedState.snapshot!.headSha = 'd'.repeat(40)
    mocks.get.mockResolvedValue(data)
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    fireEvent.click(await screen.findByRole('button', { name: 'Use the new revision' }))
    expect(
      screen.getByRole('button', { name: /Confirm: use revision ddddddd/ })
    ).toBeInTheDocument()

    const moved = structuredClone(data)
    moved.trace.producedState.snapshot!.headSha = 'f'.repeat(40)
    mocks.get.mockResolvedValue(moved)
    announce(maintenanceTaskId, 4)
    await screen.findByText(/newer revision on GitHub fffffff/)
    expect(screen.queryByRole('button', { name: /Confirm: use revision/ })).toBeNull()
    expect(screen.getByRole('button', { name: 'Use the new revision' })).toBeInTheDocument()

    // Back to the pair it was opened for: the confirmation stays closed.
    mocks.get.mockResolvedValue(data)
    announce(maintenanceTaskId, 5)
    await screen.findByText(/newer revision on GitHub ddddddd/)
    expect(screen.queryByRole('button', { name: /Confirm: use revision/ })).toBeNull()
    expect(mocks.reconcile).not.toHaveBeenCalled()
  })
  it('remounts the draft confirmation for each new target and keeps focus in the draft', async () => {
    openTaskFromDeepLink()
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByTestId('verification-report')
    fillReport()
    const report = screen.getByLabelText('Allowed scope').closest('form')!
    const confirm = () =>
      within(report).getByRole('button', {
        name: 'Use the current evidence for this draft',
        hidden: true,
      })
    mocks.get.mockResolvedValue({ ...failed(), currentRevision: 'e'.repeat(40) })
    announce(maintenanceTaskId, 4)
    await within(report).findByText(new RegExp(`current evidence is revision ${'e'.repeat(40)}`))
    const first = confirm()

    mocks.get.mockResolvedValue({ ...failed(), currentRevision: 'f'.repeat(40) })
    announce(maintenanceTaskId, 5)
    await within(report).findByText(new RegExp(`current evidence is revision ${'f'.repeat(40)}`))
    expect(first).not.toBeInTheDocument()

    fireEvent.click(confirm())
    expect(screen.getByLabelText('Allowed scope')).toHaveFocus()
    fireEvent.submit(report)
    await waitFor(() => expect(mocks.report).toHaveBeenCalledTimes(1))
    expect(mocks.report.mock.calls[0][1].expectedRevision).toBe('f'.repeat(40))
  })
  it('resends the same payload and key after an unconfirmed result and a version-only reload', async () => {
    openTaskFromDeepLink()
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByTestId('verification-report')
    fillReport()
    const report = screen.getByLabelText('Allowed scope').closest('form')!
    mocks.report.mockRejectedValueOnce(new MaintenanceError('unreachable'))
    fireEvent.submit(report)
    await screen.findByText(/The result is unconfirmed/)

    mocks.get.mockResolvedValue(failed())
    announce(maintenanceTaskId, 4)
    await screen.findByText('The Forge GitHub App is not configured.')
    mocks.report.mockRejectedValueOnce(new MaintenanceError('timeout'))
    fireEvent.submit(report)
    await waitFor(() => expect(mocks.report).toHaveBeenCalledTimes(2))
    const [first, second] = mocks.report.mock.calls.map((call) => call[1])
    expect(first.expectedVersion).toBe(3)
    expect(second).toEqual(first)

    // An edit starts a fresh submission on the current evidence.
    await screen.findByText(/The result is unconfirmed/)
    fireEvent.change(screen.getByLabelText('Allowed scope'), { target: { value: 'two modules' } })
    fireEvent.submit(report)
    await waitFor(() => expect(mocks.report).toHaveBeenCalledTimes(3))
    const third = mocks.report.mock.calls[2][1]
    expect(third.requestKey).not.toBe(first.requestKey)
    expect(third).toMatchObject({ expectedVersion: 4, scope: 'two modules' })
  })
  it('does not save a missing-artifact explanation hidden by a recorded change', async () => {
    openTaskFromDeepLink()
    const before = maintenanceDelivery()
    before.trace.recordedPrHeadSha = null
    mocks.get.mockResolvedValue(before)
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByLabelText('Why no change artifact is available')
    fillReport()
    fireEvent.change(screen.getByLabelText('Why no change artifact is available'), {
      target: { value: 'the pull request was not created yet' },
    })

    mocks.get.mockResolvedValue(maintenanceDelivery())
    announce(maintenanceTaskId, 4)
    await waitFor(() =>
      expect(screen.queryByLabelText('Why no change artifact is available')).toBeNull()
    )
    fireEvent.submit(screen.getByLabelText('Allowed scope').closest('form')!)
    await waitFor(() => expect(mocks.report).toHaveBeenCalledTimes(1))
    expect(mocks.report.mock.calls[0][1].noArtifactReason).toBeNull()
  })
  it('reads once more when realtime delivery becomes ready after the first read', async () => {
    const { rerender } = render(realtimeView(0))
    await screen.findByTestId('verification-report')
    mocks.get.mockResolvedValue(failed())
    rerender(realtimeView(1))
    await screen.findByText('The Forge GitHub App is not configured.')
    expect(mocks.get).toHaveBeenCalledTimes(2)
    rerender(realtimeView(1))
    // A reconnect confirms delivery again: one more read.
    rerender(realtimeView(2))
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(3))
  })
  it('does not read again for a ready that came before the read started', async () => {
    const { rerender } = render(realtimeView(3))
    await screen.findByTestId('verification-report')
    rerender(realtimeView(3))
    expect(mocks.get).toHaveBeenCalledTimes(1)
  })
  it('starts no queued read after the panel unmounts', async () => {
    openTaskFromDeepLink()
    let finish!: (data: MaintenanceDelivery) => void
    mocks.get.mockReturnValueOnce(
      new Promise<MaintenanceDelivery>((done) => {
        finish = done
      })
    )
    const { unmount } = render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(1))
    announce(maintenanceTaskId, 4)
    unmount()
    await act(async () => finish(maintenanceDelivery()))
    expect(mocks.get).toHaveBeenCalledTimes(1)
  })
  it('ignores a write that completes after a read was refused', async () => {
    openTaskFromDeepLink()
    const data = maintenanceDelivery()
    data.trace.producedState.headChanged = true
    data.trace.producedState.snapshot!.headSha = 'd'.repeat(40)
    mocks.get.mockResolvedValue(data)
    let reconciled!: (value: unknown) => void
    mocks.reconcile.mockReturnValueOnce(
      new Promise((done) => {
        reconciled = done
      })
    )
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    fireEvent.click(await screen.findByRole('button', { name: 'Use the new revision' }))
    fireEvent.click(screen.getByRole('button', { name: /Confirm: use revision/ }))
    await waitFor(() => expect(mocks.reconcile).toHaveBeenCalledTimes(1))

    let refuse!: (error: unknown) => void
    mocks.get.mockReturnValueOnce(
      new Promise((_, fail) => {
        refuse = fail
      })
    )
    announce(maintenanceTaskId, 4)
    expect(mocks.get).toHaveBeenCalledTimes(2)
    await act(async () => {
      refuse(new MaintenanceError('forbidden', 403))
      reconciled({
        taskId: maintenanceTaskId,
        previousHead: data.trace.recordedPrHeadSha,
        currentHead: 'd'.repeat(40),
        changed: true,
        sensitive: true,
        reviewStatus: 'sensitive_blocked',
      })
    })
    expect(await screen.findByRole('alert')).toHaveTextContent('Administrator access is required.')
    expect(screen.queryByText(/newer revision is now recorded/)).toBeNull()
    expect(screen.queryByText('Current GitHub observation')).toBeNull()
    expect(mocks.get).toHaveBeenCalledTimes(2)
  })
  it('moves focus to the draft when an update removes the focused confirmation', async () => {
    openTaskFromDeepLink()
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByTestId('verification-report')
    fillReport()
    const report = screen.getByLabelText('Allowed scope').closest('form')!
    mocks.get.mockResolvedValue({ ...failed(), currentRevision: 'e'.repeat(40) })
    announce(maintenanceTaskId, 4)
    const button = await within(report).findByRole('button', {
      name: 'Use the current evidence for this draft',
      hidden: true,
    })
    act(() => button.focus())
    expect(button).toHaveFocus()
    mocks.get.mockResolvedValue({ ...failed(), currentRevision: 'f'.repeat(40) })
    announce(maintenanceTaskId, 5)
    await waitFor(() => expect(button).not.toBeInTheDocument())
    expect(screen.getByLabelText('Allowed scope')).toHaveFocus()
  })
  it('moves focus to the revision action when an update closes the focused confirmation', async () => {
    openTaskFromDeepLink()
    const data = maintenanceDelivery()
    data.trace.producedState.headChanged = true
    data.trace.producedState.snapshot!.headSha = 'd'.repeat(40)
    mocks.get.mockResolvedValue(data)
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    fireEvent.click(await screen.findByRole('button', { name: 'Use the new revision' }))
    const confirm = screen.getByRole('button', { name: /Confirm: use revision ddddddd/ })
    await waitFor(() => expect(confirm).toHaveFocus())
    const moved = structuredClone(data)
    moved.trace.producedState.snapshot!.headSha = 'f'.repeat(40)
    mocks.get.mockResolvedValue(moved)
    announce(maintenanceTaskId, 4)
    await screen.findByText(/newer revision on GitHub fffffff/)
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Use the new revision' })).toHaveFocus()
    )
  })
  it('coalesces updates during a slow read into exactly one more read', async () => {
    openTaskFromDeepLink()
    let finish!: (data: MaintenanceDelivery) => void
    mocks.get.mockReturnValueOnce(
      new Promise<MaintenanceDelivery>((done) => {
        finish = done
      })
    )
    mocks.get.mockResolvedValue(failed())
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(1))
    const slow = mocks.get.mock.calls[0][1] as AbortSignal
    for (const rowVersion of [4, 5, 6, 7, 8]) announce(maintenanceTaskId, rowVersion)
    expect(mocks.get).toHaveBeenCalledTimes(1)
    expect(slow.aborted).toBe(false)

    await act(async () => finish(maintenanceDelivery()))
    expect(await screen.findByText('The Forge GitHub App is not configured.')).toBeInTheDocument()
    expect(mocks.get).toHaveBeenCalledTimes(2)
  })
  it('clears the evidence and the reconcile notice when a background read is refused', async () => {
    openTaskFromDeepLink()
    const data = maintenanceDelivery()
    data.trace.producedState.headChanged = true
    data.trace.producedState.snapshot!.headSha = 'd'.repeat(40)
    mocks.get.mockResolvedValue(data)
    mocks.reconcile.mockResolvedValue({
      taskId: maintenanceTaskId,
      previousHead: data.trace.recordedPrHeadSha,
      currentHead: 'd'.repeat(40),
      changed: true,
      sensitive: true,
      reviewStatus: 'sensitive_blocked',
    })
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    fireEvent.click(await screen.findByRole('button', { name: 'Use the new revision' }))
    fireEvent.click(screen.getByRole('button', { name: /Confirm: use revision/ }))
    const notice = await screen.findByText(/finishing in Forge is disabled/)
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(2))
    await screen.findByText('Current GitHub observation')

    mocks.get.mockRejectedValueOnce(new MaintenanceError('forbidden'))
    announce(maintenanceTaskId, 4)
    expect(await screen.findByRole('alert')).toHaveTextContent('Administrator access is required.')
    expect(notice).not.toBeInTheDocument()
    expect(screen.queryByText(/finishing in Forge is disabled/)).toBeNull()
    expect(screen.queryByText('Current GitHub observation')).toBeNull()
    expect(screen.queryByTestId('verification-report')).toBeNull()
  })
  it('keeps evidence on a transient reload failure and clears it when access is refused', async () => {
    openTaskFromDeepLink()
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByTestId('verification-report')

    mocks.get.mockRejectedValueOnce(new MaintenanceError('unreachable'))
    announce(maintenanceTaskId, 4)
    expect(await screen.findByRole('alert')).toHaveTextContent(/The result is unconfirmed/)
    expect(screen.getByTestId('verification-report')).toBeInTheDocument()

    mocks.get.mockRejectedValueOnce(new MaintenanceError('forbidden'))
    announce(maintenanceTaskId, 5)
    await waitFor(() => expect(screen.queryByTestId('verification-report')).toBeNull())
    expect(screen.getByRole('alert')).toHaveTextContent('Administrator access is required.')
  })
})
describe('request keys derived from the draft', () => {
  async function openReportDraft() {
    openTaskFromDeepLink()
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByTestId('verification-report')
    fillReport()
    return screen.getByLabelText('Allowed scope').closest('form')!
  }
  /** Submit once and wait until the form accepts another submission. */
  async function attempt(form: HTMLFormElement, calls: number) {
    fireEvent.submit(form)
    await waitFor(() => expect(mocks.report).toHaveBeenCalledTimes(calls))
    await waitFor(() =>
      expect(
        within(form).getByRole('button', { name: 'Save verification report', hidden: true })
      ).toBeEnabled()
    )
  }
  const sent = (n: number) => mocks.report.mock.calls[n][1]
  it('resends the first request after a lost success and a 503', async () => {
    const form = await openReportDraft()
    mocks.report
      .mockRejectedValueOnce(new MaintenanceError('unreachable'))
      .mockRejectedValueOnce(new MaintenanceError('provider-unavailable', 503))
      .mockRejectedValueOnce(new MaintenanceError('unreachable'))
    await attempt(form, 1)
    await attempt(form, 2)
    await attempt(form, 3)
    expect(sent(2)).toEqual(sent(0))
    expect(sent(1)).toEqual(sent(0))
  })
  it.each([
    ['a 422 refusal', new MaintenanceError('invalid-delivery', 422), false],
    ['a 409 stale-version refusal', new MaintenanceError('conflict', 409), false],
    ['a 429 rate limit', new MaintenanceError('failed', 429), true],
    ['a 408 timeout', new MaintenanceError('failed', 408), true],
    ['a 500 error', new MaintenanceError('failed', 500), true],
  ])('after %s, keeps the key only when the outcome is unknown', async (_case, error, same) => {
    const form = await openReportDraft()
    mocks.report.mockRejectedValueOnce(error).mockRejectedValueOnce(new MaintenanceError('timeout'))
    await attempt(form, 1)
    await attempt(form, 2)
    expect(sent(1).requestKey === sent(0).requestKey).toBe(same)
  })
  it('returns to the same key and frozen request when an edit is undone', async () => {
    const form = await openReportDraft()
    mocks.report.mockRejectedValue(new MaintenanceError('unreachable'))
    await attempt(form, 1)
    fireEvent.change(screen.getByLabelText('Allowed scope'), { target: { value: 'two modules' } })
    await attempt(form, 2)
    expect(sent(1).requestKey).not.toBe(sent(0).requestKey)
    fireEvent.change(screen.getByLabelText('Allowed scope'), { target: { value: 'one module' } })
    mocks.get.mockResolvedValue(failed())
    announce(maintenanceTaskId, 4)
    await screen.findByText('The Forge GitHub App is not configured.')
    await attempt(form, 3)
    expect(sent(2)).toEqual(sent(0))
    expect(sent(2).expectedVersion).toBe(3)
  })
  it('uses a new key after a new revision is confirmed', async () => {
    const form = await openReportDraft()
    mocks.report.mockRejectedValue(new MaintenanceError('unreachable'))
    await attempt(form, 1)
    mocks.get.mockResolvedValue({ ...failed(), currentRevision: 'e'.repeat(40) })
    announce(maintenanceTaskId, 4)
    fireEvent.click(
      await within(form).findByRole('button', {
        name: 'Use the current evidence for this draft',
        hidden: true,
      })
    )
    await attempt(form, 2)
    expect(sent(1).requestKey).not.toBe(sent(0).requestKey)
    expect(sent(1)).toMatchObject({ expectedRevision: 'e'.repeat(40), expectedVersion: 4 })
    expect(sent(0).requestKey).toMatch(
      /^[0-9a-f]{8}-[0-9a-f]{4}-8[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/
    )
  })
})
describe('maintenance evidence operator workflow', () => {
  it('requires live platform-admin state before loading records', () => {
    mocks.auth.user.isAdmin = false
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    expect(mocks.get).not.toHaveBeenCalled()
    expect(screen.queryByTestId('maintenance-delivery')).not.toBeInTheDocument()
  })
  it('keeps reported checks, timestamped observations and human acceptance visibly separate', async () => {
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByTestId('verification-report')
    expect(screen.getByText('Current GitHub observation')).toBeInTheDocument()
    expect(
      screen.getByText('GitHub checks observed when this report was saved')
    ).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Human verdict' })).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Review the exact change' })).toHaveAttribute(
      'href',
      `https://github.com/${maintenanceDeliveryReport().snapshot.repository}/compare/${maintenanceDeliveryReport().startingRevision}...${maintenanceDeliveryReport().revision}`
    )
    expect(mocks.decision).not.toHaveBeenCalled()
  })
  it('shows a pull request failure separately and clears it when refreshed evidence clears it', async () => {
    const data = maintenanceDelivery()
    data.recovery.failureCode = 'execution_failed'
    const message = 'The Forge GitHub App is not configured.'
    mocks.get.mockResolvedValueOnce({
      ...data,
      recovery: {
        ...data.recovery,
        bridge: {
          state: 'dead',
          attempts: 1,
          limit: 3,
          nextAttemptAt: null,
          failure: { code: 'errors.self_fix.github_not_configured', message },
        },
      },
    })
    mocks.get.mockResolvedValue(data)
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByRole('heading', {
      name: 'Last pull request preparation failure requiring action',
    })
    expect(screen.getByText(/Pull request preparation stopped/)).toBeInTheDocument()
    expect(screen.getByText(message)).toBeInTheDocument()
    expect(
      screen.getByText(/Share the reported cause with the Forge administrator/)
    ).toHaveTextContent('Record the next action in a handoff.')
    expect(screen.getByText(/execution_failed/)).toBeInTheDocument()
    expect(screen.queryByText(/next eligible attempt/)).not.toBeInTheDocument()

    fireEvent.click(screen.getByRole('button', { name: 'Refresh evidence' }))
    await screen.findByTestId('verification-report')
    expect(screen.queryByText(message)).not.toBeInTheDocument()
    expect(screen.getByText(/execution_failed/)).toBeInTheDocument()
  })
  it('reuses an unchanged submission reference after an unconfirmed response', async () => {
    mocks.report.mockRejectedValueOnce(new MaintenanceError('unreachable'))
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByTestId('verification-report')
    fillReport()
    const form = screen.getByLabelText('Allowed scope').closest('form')!
    fireEvent.submit(form)
    await screen.findByText(/The result is unconfirmed/)
    fireEvent.submit(form)
    await waitFor(() => expect(mocks.report).toHaveBeenCalledTimes(2))
    expect(mocks.report.mock.calls[0][1].requestKey).toEqual(
      mocks.report.mock.calls[1][1].requestKey
    )
    expect(mocks.report.mock.calls[1][1]).toMatchObject({
      expectedVersion: 3,
      expectedRevision: maintenanceDelivery().currentRevision,
      runId: maintenanceDelivery().latestRunId,
    })
  })
  it('explains that a verdict waits while a Forge merge is unconfirmed', async () => {
    mocks.decision.mockRejectedValueOnce(new MaintenanceError('merge-in-progress'))
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByTestId('verification-report')
    fireEvent.change(screen.getByLabelText('Verdict reason and quality findings'), {
      target: { value: 'needs more review' },
    })
    fireEvent.submit(screen.getByLabelText('Verdict reason and quality findings').closest('form')!)
    expect(
      await screen.findByText(/A merge of this change is in progress or unconfirmed/)
    ).toHaveTextContent('Choose Finish this fix')
  })
  it('keeps omitted human time unknown and preserves explicit zero in a verdict', async () => {
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByTestId('verification-report')
    fireEvent.change(screen.getByLabelText('Verdict reason and quality findings'), {
      target: { value: 'needs more review' },
    })
    fireEvent.change(screen.getByLabelText('review minutes'), { target: { value: '0' } })
    for (const category of ['setup', 'handling', 'recovery', 'rework', 'operation'])
      fireEvent.change(screen.getByLabelText(`${category} minutes`), { target: { value: '' } })
    fireEvent.submit(screen.getByLabelText('Verdict reason and quality findings').closest('form')!)
    await waitFor(() => expect(mocks.decision).toHaveBeenCalledTimes(1))
    expect(mocks.decision.mock.calls[0][1].humanMinutes).toEqual({
      setup: null,
      handling: null,
      review: 0,
      recovery: null,
      rework: null,
      operation: null,
    })
  })
  it('offers the newer pull-request revision with both revisions and a confirmation step', async () => {
    const data = maintenanceDelivery()
    const stored = data.trace.recordedPrHeadSha!
    const next = 'd'.repeat(40)
    data.trace.producedState.headChanged = true
    data.trace.producedState.snapshot!.headSha = next
    mocks.get.mockResolvedValue(data)
    mocks.reconcile.mockResolvedValue({
      taskId: maintenanceTaskId,
      previousHead: stored,
      currentHead: next,
      changed: true,
      sensitive: false,
      reviewStatus: 'in_review',
    })
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    const action = await screen.findByRole('button', { name: 'Use the new revision' })
    const group = screen.getByTestId('maintenance-reconcile-head')
    expect(group).toHaveTextContent(`Recorded revision ${stored.slice(0, 7)}`)
    expect(group).toHaveTextContent(`newer revision on GitHub ${next.slice(0, 7)}`)
    expect(action).toHaveAccessibleDescription(
      'Earlier reports and verdicts no longer apply; a new report is needed before acceptance.'
    )
    fireEvent.click(action)
    const confirm = screen.getByRole('button', {
      name: `Confirm: use revision ${next.slice(0, 7)}`,
    })
    await waitFor(() => expect(confirm).toHaveFocus())
    expect(mocks.reconcile).not.toHaveBeenCalled()
    fireEvent.click(confirm)
    await waitFor(() => expect(mocks.reconcile).toHaveBeenCalledTimes(1))
    expect(mocks.reconcile.mock.calls[0][0]).toBe(maintenanceTaskId)
    expect(mocks.reconcile.mock.calls[0][1]).toEqual({
      expectedStoredHead: stored,
      expectedNewHead: next,
    })
    const notice = await screen.findByText(
      'The newer revision is now recorded. Earlier reports and verdicts no longer apply. Create a new report for the new revision before acceptance.'
    )
    expect(notice).toHaveAttribute('role', 'status')
    await waitFor(() => expect(notice).toHaveFocus())
    expect(mocks.get).toHaveBeenCalledTimes(2)
  })
  it.each([
    [
      'a task at the attempt limit',
      'in_review',
      3,
      /no finish attempts remain\. Review the new revision and finish it on GitHub\./,
    ],
    [
      'a task with changes requested',
      'changes_requested',
      0,
      /changes were requested or no finish attempts remain/,
    ],
    ['a sensitive new revision', 'sensitive_blocked', 0, /finishing in Forge is disabled/],
  ] as const)(
    'tells the truth about what happens next for %s',
    async (_case, status, attempts, expected) => {
      const data = maintenanceDelivery()
      data.trace.producedState.headChanged = true
      data.trace.producedState.snapshot!.headSha = 'd'.repeat(40)
      data.recovery.mergeAttempts = attempts
      data.recovery.reviewStatus = status === 'sensitive_blocked' ? 'in_review' : status
      mocks.get.mockResolvedValue(data)
      mocks.reconcile.mockResolvedValue({
        taskId: maintenanceTaskId,
        previousHead: data.trace.recordedPrHeadSha,
        currentHead: 'd'.repeat(40),
        changed: true,
        sensitive: status === 'sensitive_blocked',
        reviewStatus: status,
      })
      render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
      fireEvent.click(await screen.findByRole('button', { name: 'Use the new revision' }))
      fireEvent.click(screen.getByRole('button', { name: /Confirm: use revision/ }))
      expect(await screen.findByText(expected)).toHaveAttribute('role', 'status')
    }
  )
  it('cancels the confirmation without writing', async () => {
    const data = maintenanceDelivery()
    data.trace.producedState.headChanged = true
    data.trace.producedState.snapshot!.headSha = 'd'.repeat(40)
    mocks.get.mockResolvedValue(data)
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    fireEvent.click(await screen.findByRole('button', { name: 'Use the new revision' }))
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(screen.getByRole('button', { name: 'Use the new revision' })).toBeInTheDocument()
    expect(mocks.reconcile).not.toHaveBeenCalled()
  })
  it.each([
    ['the head did not change', (d: MaintenanceDelivery) => d],
    [
      'a merge is in progress or unconfirmed',
      (d: MaintenanceDelivery) => ({ ...d, recovery: { ...d.recovery, reviewStatus: 'approved' } }),
    ],
    [
      'the change is merged',
      (d: MaintenanceDelivery) => ({ ...d, recovery: { ...d.recovery, reviewStatus: 'merged' } }),
    ],
    [
      'the pull request is closed',
      (d: MaintenanceDelivery) => {
        d.trace.producedState.snapshot!.state = 'closed'
        return d
      },
    ],
  ])('does not offer the newer revision when %s', async (name, shape) => {
    const data = maintenanceDelivery()
    if (name !== 'the head did not change') {
      data.trace.producedState.headChanged = true
      data.trace.producedState.snapshot!.headSha = 'd'.repeat(40)
    }
    mocks.get.mockResolvedValue(shape(data))
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByTestId('verification-report')
    expect(screen.queryByTestId('maintenance-reconcile-head')).toBeNull()
  })
  it.each([
    [
      'reconcile-merge-unconfirmed',
      'A finish attempt for this change is in progress or not confirmed. Choose Finish this fix to complete it, then use the new revision.',
    ],
    [
      'provider-unavailable',
      'GitHub could not be read, so nothing was changed. Try again. If it keeps failing, check that the pull request still exists and that the GitHub App can access the repository.',
    ],
  ] as const)('explains the %s refusal of the newer revision', async (reason, message) => {
    const data = maintenanceDelivery()
    data.trace.producedState.headChanged = true
    data.trace.producedState.snapshot!.headSha = 'd'.repeat(40)
    mocks.get.mockResolvedValue(data)
    mocks.reconcile.mockRejectedValueOnce(new MaintenanceError(reason))
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    fireEvent.click(await screen.findByRole('button', { name: 'Use the new revision' }))
    fireEvent.click(screen.getByRole('button', { name: /Confirm: use revision/ }))
    expect(await screen.findByRole('alert')).toHaveTextContent(message)
  })
  it('explains a refused newer revision in plain language', async () => {
    const data = maintenanceDelivery()
    data.trace.producedState.headChanged = true
    data.trace.producedState.snapshot!.headSha = 'd'.repeat(40)
    mocks.get.mockResolvedValue(data)
    mocks.reconcile.mockRejectedValueOnce(new MaintenanceError('reconcile-head-moved'))
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    fireEvent.click(await screen.findByRole('button', { name: 'Use the new revision' }))
    fireEvent.click(screen.getByRole('button', { name: /Confirm: use revision/ }))
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'The pull request moved to another revision. Refresh evidence to see the newest revision, then try again.'
    )
  })
  it('disables acceptance on a changed head and handoff while work is active', async () => {
    const data = maintenanceDelivery()
    data.currentChecks.status = 'head_changed'
    data.recovery.taskState = 'working'
    mocks.get.mockResolvedValue(data)
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByTestId('verification-report')
    expect(screen.getByRole('option', { name: 'Accepted', hidden: true })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Save handoff', hidden: true })).toBeDisabled()
  })
  it('requires a new report when the latest report is stale even if older evidence matches', async () => {
    const data = maintenanceDelivery()
    const latest = maintenanceDeliveryReport()
    latest.id = '99999999-9999-4999-8999-999999999999'
    latest.revision = 'c'.repeat(40)
    data.reports.unshift(latest)
    mocks.get.mockResolvedValue(data)
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await screen.findByText(/Create a report for the current recorded run and revision/)
    expect(screen.queryByLabelText('Verdict reason and quality findings')).not.toBeInTheDocument()
    expect(screen.getAllByTestId('verification-report')).toHaveLength(2)
  })
  it('aborts and discards prior team-space reads before a new space renders', async () => {
    let resolve!: (data: MaintenanceDelivery) => void
    const pending = new Promise<MaintenanceDelivery>((done) => {
      resolve = done
    })
    mocks.get.mockReturnValueOnce(pending)
    render(<MaintenanceDeliveryPanel taskId={maintenanceTaskId} />)
    await waitFor(() => expect(mocks.get).toHaveBeenCalledTimes(1))
    const signal = mocks.get.mock.calls[0][1] as AbortSignal
    act(() => useNavigationStore.setState({ selectedOrgId: 'org-2' }))
    await screen.findByTestId('verification-report')
    expect(signal.aborted).toBe(true)
    const old = maintenanceDelivery()
    old.reports[0].snapshot.changeSummary = 'Prior team private draft'
    await act(async () => resolve(old))
    expect(screen.queryByText('Prior team private draft')).not.toBeInTheDocument()
  })
})
