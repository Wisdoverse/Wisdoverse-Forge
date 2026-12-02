import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { MaintenanceDelivery } from '@shared/types/maintenance-delivery'
import { getMaintenanceDelivery, MaintenanceError } from '@app/entities/maintenance'
import { useBoardStore, useNavigationStore } from '@app/entities/navigation'
import { useAuth } from '@app/shared/model/auth.context'
import { useRealtimeDelivery } from '@app/shared/model/websocket.context'
import { uiStyles } from '@app/shared/lib/uiStyles'
import { deliveryGuidance } from './guidance'
import { Timestamp } from './fields'
import { ReportForm } from './ReportForm'
import { DecisionForm } from './DecisionForm'
import { HandoffForm } from './HandoffForm'
import { ReconcileHeadForm } from './ReconcileHeadForm'
import { CheckObservation, ReportCard } from './ReportCard'

type State =
  | { status: 'loading' }
  | { status: 'error'; message: string }
  | { status: 'ready'; data: MaintenanceDelivery | null; message?: string }
/** Access is rechecked on every read; these failures must not leave evidence on screen. */
const REVOKED = new Set(['unauthenticated', 'forbidden', 'missing'])
export function MaintenanceDeliveryPanel({ taskId }: { taskId: string }) {
  const { user, isAuthenticated, isLoading } = useAuth()
  const org = useNavigationStore((s) => s.selectedOrgId)
  if (isLoading || !isAuthenticated || !user?.isAdmin) return null
  return <Panel key={`${user.id}:${user.orgId ?? ''}:${org ?? ''}:${taskId}`} taskId={taskId} />
}
function Panel({ taskId }: { taskId: string }) {
  const [state, setState] = useState<State>({ status: 'loading' }),
    [version, setVersion] = useState(0),
    [notice, setNotice] = useState(''),
    [focusNotice, setFocusNotice] = useState(0),
    [focusRefresh, setFocusRefresh] = useState(0)
  const noticeRef = useRef<HTMLParagraphElement>(null)
  const refreshRef = useRef<HTMLButtonElement>(null)
  const sectionRef = useRef<HTMLElement>(null)
  // Every committed task write bumps rowVersion; a PR preparation failure changes no
  // other task field.
  const rowVersion = useBoardStore(
    (s) =>
      Object.values(s.columns)
        .flat()
        .find((t) => t.id === taskId)?.rowVersion
  )
  // Counts every confirmed realtime `ready`, the first one included: a read that started
  // before it may have missed an update sent before delivery was live.
  const { readyVersion } = useRealtimeDelivery()
  useEffect(() => {
    if (focusNotice) noticeRef.current?.focus()
  }, [focusNotice])
  // A denial unmounts the forms; focus inside the cleared content moves to Refresh evidence.
  useEffect(() => {
    if (focusRefresh) refreshRef.current?.focus()
  }, [focusRefresh])
  // A denied read bumps the generation; write callbacks started before it do nothing.
  // Task and identity changes remount the panel, which `mounted` covers.
  const generation = useRef(0)
  const mounted = useRef(true)
  useLayoutEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])
  // One read at a time: only the first load and Refresh show loading and abort the
  // read in flight. A background reload keeps the evidence and any typed draft on
  // screen, and updates during a read coalesce into one more read after it settles.
  const reading = useRef<AbortController | null>(null)
  const pending = useRef(false)
  // The triggers as of this render. Every read, the foreground one included, records them
  // when it starts, so a change it already covers does not queue another read.
  const triggers = useRef({ rowVersion, readyVersion })
  triggers.current = { rowVersion, readyVersion }
  const seenAtRead = useRef(triggers.current)
  function read() {
    const controller = new AbortController()
    reading.current = controller
    seenAtRead.current = triggers.current
    void getMaintenanceDelivery(taskId, controller.signal)
      .then(
        (data) => {
          if (!controller.signal.aborted) setState({ status: 'ready', data })
        },
        (error) => {
          if (controller.signal.aborted) return
          const message = deliveryGuidance(error)
          const revoked = error instanceof MaintenanceError && REVOKED.has(error.reason)
          if (revoked) {
            generation.current += 1
            setNotice('')
            const focused = document.activeElement
            if (focused !== refreshRef.current && sectionRef.current?.contains(focused))
              setFocusRefresh((n) => n + 1)
          }
          setState((old) =>
            old.status === 'ready' && !revoked ? { ...old, message } : { status: 'error', message }
          )
        }
      )
      .finally(() => {
        if (reading.current !== controller) return
        reading.current = null
        if (pending.current && mounted.current) {
          pending.current = false
          read()
        }
      })
  }
  function readInBackground() {
    if (reading.current) pending.current = true
    else read()
  }
  useEffect(() => {
    read()
    return () => {
      reading.current?.abort()
      reading.current = null
      pending.current = false
    }
  }, [taskId, version])
  // shortcut: the two-read bound (an active read and its queued successor, each up to 25 s on GitHub, about 50 s) covers GitHub waits only; a timed-out broadcast is not replayed, and a failed final read keeps the last shown evidence until the next update, reconnect or manual refresh; split bridge state from observations if that latency matters
  // One effect for both triggers, so a row change and a ready frame in the same render
  // start one read.
  useEffect(() => {
    const seen = seenAtRead.current
    if (seen.rowVersion !== rowVersion || seen.readyVersion < readyVersion) readInBackground()
  }, [rowVersion, readyVersion])
  if (state.status === 'ready' && state.data === null) return null
  const data = state.status === 'ready' ? state.data : null
  const message = state.status === 'loading' ? undefined : state.message
  const bridge = data?.recovery.bridge
  const current = (report: MaintenanceDelivery['reports'][number]) =>
    report.revision === data?.currentRevision && report.runId === data.latestRunId
  const latest = data?.reports[0] && current(data.reports[0]) ? data.reports[0] : undefined
  function refresh() {
    setState({ status: 'loading' })
    setVersion((v) => v + 1)
  }
  // Captured when the form starts its write (the render its submit ran from).
  const at = generation.current
  const stillCurrent = () => mounted.current && generation.current === at
  function saved() {
    if (!stillCurrent()) return
    setNotice('Record saved. Refreshing the current evidence and history.')
    refresh()
  }
  function reconciled(message: string) {
    if (!stillCurrent()) return
    setNotice(message)
    setFocusNotice((n) => n + 1)
    refresh()
  }
  return (
    <section
      ref={sectionRef}
      className="mt-6 space-y-4 break-words"
      data-testid="maintenance-delivery"
      aria-labelledby="maintenance-delivery-title"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id="maintenance-delivery-title" className={uiStyles.sectionTitle}>
          Verification, recovery and human review
        </h2>
        <button
          ref={refreshRef}
          type="button"
          className={uiStyles.secondaryButton}
          disabled={state.status === 'loading'}
          onClick={refresh}
        >
          Refresh evidence
        </button>
      </div>
      {notice && (
        <p ref={noticeRef} tabIndex={-1} role="status" className={uiStyles.note}>
          {notice}
        </p>
      )}
      {state.status === 'loading' && (
        <p role="status">
          Loading recorded evidence and checking GitHub. This takes up to 30 seconds.
        </p>
      )}
      {message && (
        <p role="alert" aria-live="polite" className={uiStyles.error}>
          {message}
        </p>
      )}
      {data && (
        <>
          <div className={`${uiStyles.cardPadded} space-y-3`}>
            <p className="break-all font-mono text-ui-caption">
              Current recorded revision: {data.currentRevision}
            </p>
            <CheckObservation checks={data.currentChecks} label="Current GitHub observation" />
          </div>
          <ReconcileHeadForm
            data={data}
            onReconciled={reconciled}
            onFocusLost={() => refreshRef.current?.focus()}
          />
          <div className={`${uiStyles.cardPadded} space-y-2`}>
            <h3 className="font-medium">Recovery state</h3>
            <p>
              Observed <Timestamp value={data.recovery.observedAt} />
            </p>
            <p>
              {data.recovery.taskState} · task attempt {data.recovery.attempt}
              {data.recovery.failureCode && ` · ${data.recovery.failureCode}`}
              {data.recovery.blockedReason && ` · waiting on ${data.recovery.blockedReason}`}
            </p>
            <p>
              Merge attempts: {data.recovery.mergeAttempts} / {data.recovery.mergeLimit}
            </p>
            <p className={uiStyles.sectionDescription}>
              {data.recovery.manualRetryAllowed
                ? 'Use Retry in task controls to request another execution after checking the blocker.'
                : 'Review the blocker and task controls before deciding whether work can continue.'}{' '}
              Stored reports and handoffs remain available after retries. A retry can create a new
              run and revision requiring a new report.
            </p>
            {bridge && (
              <p>
                {bridge.failure && bridge.state === 'dead'
                  ? 'Pull request preparation stopped'
                  : `PR preparation: ${bridge.state}`}{' '}
                · failed attempts {bridge.attempts} / {bridge.limit}
                {bridge.nextAttemptAt && (
                  <>
                    {' '}
                    · next eligible attempt <Timestamp value={bridge.nextAttemptAt} />
                  </>
                )}
              </p>
            )}
            {bridge?.failure && (
              <div className="space-y-1" role="status">
                <h4 className="font-medium">
                  Last pull request preparation failure requiring action
                </h4>
                <p>{bridge.failure.message}</p>
                <p className={uiStyles.sectionDescription}>
                  Share the reported cause with the Forge administrator or repository maintainer.
                  Record the next action in a handoff.
                </p>
              </div>
            )}
          </div>
          <ReportForm data={data} onSaved={saved} />
          <DecisionForm data={data} report={latest} onSaved={saved} />
          <HandoffForm data={data} onSaved={saved} />
          {!data.reports.length && (
            <p className={uiStyles.note}>
              No verification reports yet. Finish an execution and review its change, or record why
              no change artifact is available.
            </p>
          )}
          {data.reports.map((r) => (
            <ReportCard
              key={r.id}
              report={r}
              current={current(r)}
              decision={data.decisions.find((d) => d.reportId === r.id)}
            />
          ))}
          {data.handoffs.map((h) => (
            <article
              key={h.id}
              className={`${uiStyles.cardPadded} space-y-2`}
              data-testid="maintenance-handoff"
            >
              <h3 className="font-medium">Recorded handoff</h3>
              <p>
                <Timestamp value={h.createdAt} />
              </p>
              <p className="whitespace-pre-wrap">{h.reason}</p>
              <p className="whitespace-pre-wrap">Next action: {h.nextStep}</p>
              <p className="break-all font-mono text-ui-caption">
                Revision: {h.snapshot.revision} · run: {h.snapshot.runId ?? 'none recorded'}
              </p>
              <p>
                Recorded state: {h.snapshot.recovery.taskState} · attempt{' '}
                {h.snapshot.recovery.attempt}
              </p>
              <p className={uiStyles.sectionDescription}>
                Refresh task controls before continuing. This records the state at handoff time.
              </p>
            </article>
          ))}
          {(data.hasMoreReports || data.hasMoreDecisions || data.hasMoreHandoffs) && (
            <p className={uiStyles.note}>
              Showing up to 20 reports, 100 verdicts and 20 handoffs. Older reports can be retrieved
              by their report reference through the maintenance report API.
            </p>
          )}
        </>
      )}
    </section>
  )
}
