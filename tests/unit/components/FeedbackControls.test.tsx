import { afterEach, describe, expect, test, vi } from 'vitest'
import { act, cleanup, render, screen } from '@testing-library/react'
import { userEvent } from '@testing-library/user-event'
import { FeedbackControls } from '@app/entities/context/ui/FeedbackControls'
import type {
  AppliedContextItem,
  ContextFeedbackLabel,
  ContextFeedbackOutcome,
} from '@shared/types/context'

afterEach(cleanup)

const now = '2026-05-25T10:00:00.000Z'

function contextItem(overrides: Partial<AppliedContextItem> = {}): AppliedContextItem {
  return {
    injectionId: 'injection-1',
    runId: 'run-1',
    itemId: 'memory-1',
    itemKind: 'memory',
    position: 0,
    title: 'Release memory',
    contentPreview: 'Use the validated release checklist.',
    contentTruncated: false,
    contentRef: 'memory_items/memory-1',
    scopeKind: 'project',
    scopeId: 'project-1',
    sensitivity: 'internal',
    state: 'active',
    revoked: false,
    sourceTaskId: 'task-1',
    sourceRunId: 'run-1',
    source: {
      sourceType: 'memory_item',
      sourceId: 'memory-1',
      title: 'Release memory',
    },
    lastUsedAt: now,
    lastVerifiedAt: now,
    appliedAt: now,
    adapter: 'claude',
    envelopeVersion: 'v1',
    capabilityProfile: {},
    degradationReason: null,
    feedback: null,
    ...overrides,
  }
}

function outcome(label: ContextFeedbackLabel): ContextFeedbackOutcome {
  return {
    feedback: {
      id: 'feedback-1',
      organization_id: 'org-1',
      workspace_id: 'workspace-1',
      run_id: 'run-1',
      item_id: 'memory-1',
      item_kind: 'memory',
      label,
      note: null,
      user_id: 'user-1',
      created_at: now,
      updated_at: now,
    },
    item_state_changed: false,
  }
}

describe('FeedbackControls', () => {
  test('explains context feedback choices in beginner language', () => {
    render(<FeedbackControls item={contextItem()} onRecord={async (label) => outcome(label)} />)

    expect(screen.getByText('Was this context item helpful?')).toBeInTheDocument()
    expect(
      screen.getByText('Your answer helps future tasks choose safer, more useful context items.')
    ).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Outdated' })).toHaveAttribute(
      'title',
      'The information is old and should be checked before reuse.'
    )
    expect(screen.getByRole('button', { name: 'Do not use again' })).toHaveAttribute(
      'title',
      'Stop selecting this item for future tasks.'
    )
  })

  test('records feedback and confirms what future tasks will do', async () => {
    let complete!: (result: ContextFeedbackOutcome) => void
    const request = new Promise<ContextFeedbackOutcome>((resolve) => {
      complete = resolve
    })
    const onRecord = vi.fn(() => request)

    render(
      <FeedbackControls
        item={contextItem({ feedback: { label: 'useful', updatedAt: now } })}
        onRecord={onRecord}
      />
    )

    expect(screen.getByRole('button', { name: 'Useful', pressed: true })).toBeInTheDocument()
    const button = screen.getByRole('button', { name: 'Too sensitive', pressed: false })
    await userEvent.setup().click(button)

    expect(onRecord).toHaveBeenCalledWith('too_sensitive')
    expect(screen.getByRole('button', { name: 'Too sensitive', pressed: true })).toBe(button)
    expect(button).toHaveAttribute('aria-busy', 'true')
    for (const option of screen.getAllByRole('button')) expect(option).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Useful', pressed: false })).toBeDisabled()
    await act(async () => complete(outcome('too_sensitive')))

    expect(
      await screen.findByText('Saved: future tasks will handle this item more carefully.')
    ).toBeInTheDocument()
    expect(button).not.toHaveAttribute('aria-busy')
    expect(button).toBeEnabled()
    expect(button).toHaveAttribute('aria-pressed', 'true')
  })

  test('prop_ui_state_feedback_choice_pending', async () => {
    for (const [label, name] of [
      ['too_sensitive', 'Too sensitive'],
      ['stale', 'Outdated'],
    ] as const) {
      for (const succeeds of [true, false]) {
        let settle!: () => void
        const request = new Promise<ContextFeedbackOutcome>((resolve, reject) => {
          settle = () => (succeeds ? resolve(outcome(label)) : reject(new Error('API 403')))
        })
        const onRecord = vi.fn(() => request)
        const { unmount } = render(
          <FeedbackControls
            item={contextItem({ feedback: { label: 'useful', updatedAt: now } })}
            onRecord={onRecord}
          />
        )
        const button = screen.getByRole('button', { name })
        try {
          await userEvent.setup().click(button)
          expect(onRecord.mock.calls).toEqual([[label]])
          expect(screen.getByRole('button', { name })).toBe(button)
          expect(screen.getAllByRole('button', { pressed: true })).toEqual([button])
          expect(screen.getAllByRole('button', { busy: true })).toEqual([button])
          for (const option of screen.getAllByRole('button')) expect(option).toBeDisabled()
        } finally {
          await act(async () => settle())
        }

        for (const option of screen.getAllByRole('button')) expect(option).toBeEnabled()
        expect(screen.queryByRole('button', { busy: true })).not.toBeInTheDocument()
        expect(screen.getAllByRole('button', { pressed: true })).toEqual([
          succeeds ? button : screen.getByRole('button', { name: 'Useful' }),
        ])
        unmount()
      }
    }
  })

  test('confirms outdated feedback without vague review wording', async () => {
    const onRecord = vi.fn(async (label: ContextFeedbackLabel) => outcome(label))

    render(<FeedbackControls item={contextItem()} onRecord={onRecord} />)

    await userEvent.setup().click(screen.getByRole('button', { name: 'Outdated' }))

    expect(onRecord).toHaveBeenCalledWith('stale')
    expect(
      await screen.findByText(
        'Saved: future tasks will ask you to check this item before using it.'
      )
    ).toBeInTheDocument()
    expect(screen.queryByText(/needing review/i)).toBeNull()
  })

  test('shows recovery guidance when feedback cannot be saved', async () => {
    const onRecord = vi.fn(async () => {
      throw new Error('API 403: Forbidden')
    })

    render(
      <FeedbackControls
        item={contextItem({ feedback: { label: 'useful', updatedAt: now } })}
        onRecord={onRecord}
      />
    )

    await userEvent.setup().click(screen.getByRole('button', { name: 'Outdated' }))

    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toContain('You do not have permission')
    expect(alert.textContent).toContain('this context item')
    expect(alert.textContent).toContain('Ask an owner or admin')
    expect(alert.textContent).not.toContain('API 403')
    expect(alert.textContent).not.toContain('Forbidden')
    expect(screen.getByRole('button', { name: 'Useful', pressed: true })).toBeEnabled()
    expect(screen.getByRole('button', { name: 'Outdated', pressed: false })).toBeEnabled()
    expect(screen.getByRole('button', { name: 'Outdated' })).not.toHaveAttribute('aria-busy')
    expect(screen.getByRole('button', { name: 'Outdated' })).not.toHaveClass('bg-apple-blue')
  })
})
