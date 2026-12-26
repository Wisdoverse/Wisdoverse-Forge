import { cleanup, render, screen, within } from '@testing-library/react'
import { i18n } from '@app/i18n'
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest'
import { AssignmentReadinessPanel } from '@app/features/board/AssignmentReadinessPanel'

import { orchestrationApi, type ParticipantSummary } from '@app/shared/api/orchestration'
import { ErrorBoundary } from '@app/shared/ui/ErrorBoundary'

vi.mock('@app/shared/lib/frontendReliability', () => ({ recordFrontendCrash: vi.fn() }))

const emptyWorkload = {
  backlog: 2,
  unassigned: 1,
  inFlight: 0,
  blocked: 0,
  review: 0,
}

const healthyWorkload = {
  backlog: 0,
  unassigned: 0,
  inFlight: 1,
  blocked: 0,
  review: 0,
}

beforeEach(() => i18n.changeLanguage('en'))

afterEach(() => {
  cleanup()
})

describe('AssignmentReadinessPanel', () => {
  test('keeps healthy readiness compact before the task cards', () => {
    render(
      <AssignmentReadinessPanel
        participants={[
          {
            id: 'participant-1',
            agentId: 'agent-1',
            name: 'Ready Agent',
            status: 'available',
            capabilities: ['codex'],
          },
        ]}
        workload={healthyWorkload}
        loading={false}
        error={null}
        onRefresh={vi.fn()}
      />
    )

    const readiness = screen.getByTestId('assignment-readiness')

    expect(readiness).toHaveTextContent('1 agent can take work now.')
    expect(screen.queryByTestId('assignment-metric-backlog')).toBeNull()
    expect(screen.queryByText('Ready Agent')).toBeNull()
  })

  test('explains missing agents without queue-state wording', () => {
    render(
      <AssignmentReadinessPanel
        participants={[]}
        workload={emptyWorkload}
        loading={false}
        error={null}
        onRefresh={vi.fn()}
      />
    )

    const emptyState = screen.getByTestId('assignment-readiness-empty')

    expect(
      within(emptyState).getByText(
        'Set up a place for new tasks in this project, then add or start an agent. Until then, new tasks wait on this board.'
      )
    ).toBeDefined()
    expect(emptyState).not.toHaveTextContent('task queue')
    expect(emptyState).not.toHaveTextContent('where tasks wait')
    expect(emptyState).not.toHaveTextContent('available agent')
    expect(emptyState).not.toHaveTextContent('Not sent yet')
    expect(emptyState).not.toHaveTextContent('ready agent')
  })

  test('keeps setup and errors visible before optional status details', () => {
    render(
      <AssignmentReadinessPanel
        participants={[]}
        workload={emptyWorkload}
        loading={false}
        error="Agent status could not load."
        onRefresh={vi.fn()}
      />
    )
    const details = screen.getByText('Agent and task details').closest('details')
    expect(details).not.toHaveAttribute('open')
    expect(screen.getByRole('link', { name: 'Open Agents' }).closest('details')).toBeNull()
    expect(screen.getByRole('alert').closest('details')).toBeNull()
    expect(screen.getByTestId('assignment-readiness-empty').closest('details')).toBe(details)
  })

  test('does not count chat-only agents as able to take Tasks', () => {
    render(
      <AssignmentReadinessPanel
        participants={[
          {
            id: 'participant-1',
            agentId: 'agent-1',
            name: 'Chat Helper',
            status: 'available',
            capabilities: [],
          },
        ]}
        workload={emptyWorkload}
        loading={false}
        error={null}
        onRefresh={vi.fn()}
      />
    )

    const readiness = screen.getByTestId('assignment-readiness')

    expect(readiness).toHaveTextContent(
      'Simple chat agents answer in Chat. For Tasks, add an agent with Project files or This computer.'
    )
    expect(readiness).toHaveTextContent(
      '1 task needs an agent. Open Agents to start or connect an agent, or wait for one to finish.'
    )
    expect(screen.getByTestId('assignment-metric-can-take-work')).toHaveTextContent('0')
    expect(screen.getByTestId('assignment-metric-questions-only')).toHaveTextContent('1')
    expect(screen.getByText('Chat Helper')).toBeDefined()
    expect(screen.getAllByText('Questions only').length).toBeGreaterThanOrEqual(1)
    expect(screen.queryByText('Chat only')).toBeNull()
    expect(
      screen.getByText(
        'Simple chat only. Use an agent with Project files or This computer for Tasks.'
      )
    ).toBeDefined()
    expect(readiness).not.toHaveTextContent('Add a Project files or This computer agent')
    expect(readiness).not.toHaveTextContent('1 agent can take work now.')
  })
})

const readyRoster: ParticipantSummary[] = [
  {
    id: 'fixture-participant',
    agentId: 'fixture-agent',
    name: 'Ready fixture agent',
    status: 'available',
    capabilities: ['codex'],
  },
]

describe.each([
  { label: 'missing', payload: { ok: true }, expected: [] },
  { label: 'null', payload: { ok: true, participants: null }, expected: [] },
  { label: 'empty', payload: { ok: true, participants: [] }, expected: [] },
  { label: 'ready', payload: { ok: true, participants: readyRoster }, expected: readyRoster },
])('participant roster $label', ({ payload, expected }) => {
  test('prop_ui_state_participant_envelope_keeps_assignment_readiness_available', async () => {
    const fetch = vi.spyOn(globalThis, 'fetch').mockResolvedValueOnce(Response.json(payload))
    const participants = await orchestrationApi.getParticipants('all')
    expect(fetch).toHaveBeenCalledWith('/api/v1/orchestration/participants', expect.anything())
    render(
      <ErrorBoundary>
        <AssignmentReadinessPanel
          participants={participants}
          workload={emptyWorkload}
          loading={false}
          error={null}
          onRefresh={vi.fn()}
        />
      </ErrorBoundary>
    )

    expect(screen.queryByTestId('error-fallback')).toBeNull()
    const readiness = screen.getByTestId('assignment-readiness')
    if (expected.length === 0) {
      expect(readiness).toHaveTextContent(/connect an agent/i)
    } else {
      expect(readiness).toHaveTextContent('1 agent can take work now.')
    }
    expect(participants).toEqual(expected)
  })
})
