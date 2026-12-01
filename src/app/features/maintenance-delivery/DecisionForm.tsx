import { useId, useState, type FormEvent } from 'react'
import type {
  HumanMinutes,
  HumanVerdict,
  MaintenanceDelivery,
  ReviewDecision,
  VerificationReport,
} from '@shared/types/maintenance-delivery'
import { recordMaintenanceDecision } from '@app/entities/maintenance'
import { uiStyles } from '@app/shared/lib/uiStyles'
import { Feedback, TextField } from './fields'
import { useSubmission } from './useSubmission'
import { evidenceLabel, StaleDraftNotice, useDraftBinding } from './useDraftBinding'

const categories: (keyof HumanMinutes)[] = [
  'setup',
  'handling',
  'review',
  'recovery',
  'rework',
  'operation',
]
/** Start from the totals of an earlier verdict on the same report. */
const minutesOf = (previous: ReviewDecision | undefined) =>
  Object.fromEntries(
    categories.map((c) => [c, previous?.humanMinutes[c]?.toString() ?? ''])
  ) as Record<keyof HumanMinutes, string>
export function DecisionForm({
  data,
  report,
  onSaved,
}: {
  data: MaintenanceDelivery
  /** The report for the current run and revision, when one exists. */
  report: VerificationReport | undefined
  onSaved: () => void
}) {
  const verdictId = useId()
  const previous = report && data.decisions.find((d) => d.reportId === report.id)
  const [verdict, setVerdict] = useState<HumanVerdict>('rework'),
    [reason, setReason] = useState(''),
    [baseline, setBaseline] = useState(previous?.baselineMinutes?.toString() ?? ''),
    [minutes, setMinutes] = useState(() => minutesOf(previous)),
    [seeded, setSeeded] = useState(previous?.id)
  const submission = useSubmission(onSaved)
  const binding = useDraftBinding(
    `${evidenceLabel(data)} · report ${report?.id ?? 'not created yet'}`
  )
  // Background reloads keep this form mounted; re-seed it while nothing is typed.
  if (!binding.pinned && seeded !== previous?.id) {
    setSeeded(previous?.id)
    setMinutes(minutesOf(previous))
    setBaseline(previous?.baselineMinutes?.toString() ?? '')
  }
  // A typed verdict stays on screen when its report stops being current.
  if (!report && !binding.pinned)
    return (
      <p className={uiStyles.note}>
        Create a report for the current recorded run and revision before recording a human verdict.
      </p>
    )
  const canAccept =
    data.currentChecks.status === 'observed' &&
    data.currentChecks.revision === data.currentRevision &&
    report?.snapshot.revisionKind === 'produced' &&
    !!report.snapshot.runtime?.finishedAt
  function save(event: FormEvent) {
    event.preventDefault()
    if (!report || binding.stale) return
    const humanMinutes: HumanMinutes = {
      setup: null,
      handling: null,
      review: null,
      recovery: null,
      rework: null,
      operation: null,
    }
    for (const category of categories)
      humanMinutes[category] = minutes[category].trim() === '' ? null : Number(minutes[category])
    const input = {
      reportId: report.id,
      expectedVersion: data.taskVersion,
      expectedRevision: data.currentRevision,
      verdict,
      reason,
      humanMinutes,
      baselineMinutes: baseline.trim() === '' ? null : Number(baseline),
    }
    void submission.submit(
      input,
      (requestKey, sent, signal) =>
        recordMaintenanceDecision(data.trace.taskId, { ...sent, requestKey }, signal),
      `decision:${data.trace.taskId}:${binding.pinned}`
    )
  }
  return (
    <details className={uiStyles.cardPadded}>
      <summary className="cursor-pointer font-medium">Record human verdict and effort</summary>
      <p className={uiStyles.sectionDescription}>
        Review this report’s exact revision against its criteria. Acceptance records your judgement;
        merge still uses the repository’s separate checks and approval controls.
      </p>
      <form className="mt-4 space-y-3" onSubmit={save} onChange={binding.edit}>
        <fieldset disabled={submission.busy} className="space-y-3">
          <div className="block">
            <label htmlFor={verdictId} className={uiStyles.label}>
              Human verdict
            </label>
            <select
              id={verdictId}
              className={uiStyles.select}
              value={verdict}
              onChange={(e) => setVerdict(e.target.value as HumanVerdict)}
            >
              <option value="rework">Needs rework</option>
              <option value="rejected">Rejected</option>
              <option value="reopened">Reopened after review</option>
              <option value="accepted" disabled={!canAccept}>
                Accepted
              </option>
            </select>
          </div>
          {!canAccept && (
            <p className={uiStyles.note}>
              Acceptance needs a produced revision, a finished run and a fresh matching GitHub head.
              Refresh evidence after those are available.
            </p>
          )}
          <TextField
            label="Verdict reason and quality findings"
            value={reason}
            onChange={setReason}
          />
          <p className={uiStyles.sectionDescription}>
            Minutes are cumulative totals for this task, including earlier attempts. Leave an
            unknown category blank; enter 0 only when no time was spent. Later verdicts replace
            earlier totals in the summary.
          </p>
          <div className="grid grid-cols-2 gap-3 sm:grid-cols-3">
            {categories.map((category) => (
              <label key={category}>
                <span className={`${uiStyles.label} capitalize`}>{category} minutes</span>
                <input
                  type="number"
                  min={0}
                  max={100000}
                  step={1}
                  className={uiStyles.input}
                  value={minutes[category]}
                  onChange={(e) => setMinutes((old) => ({ ...old, [category]: e.target.value }))}
                />
              </label>
            ))}
          </div>
          <label className="block">
            <span className={uiStyles.label}>
              Comparable baseline minutes (optional, total for equivalent human work)
            </span>
            <input
              type="number"
              min={0}
              max={600000}
              step={1}
              className={uiStyles.input}
              value={baseline}
              onChange={(e) => setBaseline(e.target.value)}
            />
          </label>
          <StaleDraftNotice binding={binding} canConfirm={!!report} />
          <button
            type="submit"
            className={uiStyles.primaryButton}
            disabled={!report || binding.stale}
          >
            {submission.busy ? 'Saving verdict…' : 'Save human verdict'}
          </button>
        </fieldset>
        <Feedback message={submission.message} />
      </form>
    </details>
  )
}
