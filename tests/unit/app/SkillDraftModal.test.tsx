import { afterEach, describe, expect, test, vi } from 'vitest'
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { SkillDraftModal } from '@app/features/detail/SkillDraftModal'
import { useSkillsStore } from '@app/entities/skill'
import type { TaskSummary } from '@app/shared/api/orchestration'
import { makeTaskSummary } from '../../support/builders/task-summary'

const fetchMock = vi.fn()
vi.stubGlobal('fetch', fetchMock)

// Analytics events are best-effort side-channel data; keep draft tests
// focused on the modal flow.
vi.mock('@app/shared/api/orchestration', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@app/shared/api/orchestration')>()
  return {
    ...actual,
    orchestrationApi: {
      ...actual.orchestrationApi,
      trackProductEvent: vi.fn().mockResolvedValue(undefined),
      listAnalyticsEvents: vi.fn().mockResolvedValue([]),
    },
  }
})

const completedTask: TaskSummary = makeTaskSummary({
  id: 'task-1',
  groupId: 'group-1',
  state: 'completed',
  method: 'tasks/send',
  params: {
    task: 'Refactor database migration',
    message: 'Update the schema for v2',
  },
  priority: 'normal',
  progress: 100,
  createdAt: new Date(Date.now() - 7200000).toISOString(),
  updatedAt: new Date().toISOString(),
  completedAt: new Date().toISOString(),
})

afterEach(() => {
  cleanup()
  useSkillsStore.getState().reset()
  fetchMock.mockReset()
  localStorage.clear()
})

describe('SkillDraftModal', () => {
  test('uses explicit close wording before saving reusable guidance', async () => {
    const onClose = vi.fn()
    const user = userEvent.setup()

    render(
      <SkillDraftModal
        open
        task={completedTask}
        artifacts={[{ name: 'summary.md', mimeType: 'text/markdown', data: 'Done' }]}
        onClose={onClose}
      />
    )

    expect(screen.getByRole('button', { name: 'Close without saving' })).toBeDefined()
    expect(screen.getByRole('heading', { name: 'Draft reusable guidance' })).toBeDefined()
    expect(screen.getByText(/Examine the steps before you save this guidance/i)).toBeDefined()
    expect(screen.queryByRole('heading', { name: 'Draft saved instruction' })).toBeNull()
    expect(
      screen.queryByText(/Review what should repeat before saving it for your team space/i)
    ).toBeNull()
    expect(screen.queryByText(/saving it for the workspace/i)).toBeNull()
    expect(screen.queryByRole('button', { name: /^Cancel$/ })).toBeNull()

    await user.click(screen.getByRole('button', { name: 'Close without saving' }))

    expect(onClose).toHaveBeenCalledTimes(1)
    expect(fetchMock).not.toHaveBeenCalled()
  })

  test('keeps the user in flow after saving reusable guidance', async () => {
    fetchMock.mockResolvedValueOnce({
      ok: true,
      json: async () => ({
        ok: true,
        data: {
          id: 'skill-1',
          organization_id: 'org-1',
          name: 'refactor-database-migration',
          description: 'Reusable database migration review',
          trigger_pattern: 'refactor database migration',
          content: 'Check migration safety and rollback notes.',
          enabled: true,
        },
      }),
    })

    render(
      <SkillDraftModal
        open
        task={completedTask}
        artifacts={[{ name: 'summary.md', mimeType: 'text/markdown', data: 'Done' }]}
        onClose={() => {}}
      />
    )

    expect(screen.getByText(/check before saving/i)).toBeDefined()
    expect(screen.getByText(/Use matching words that teammates will recognize/i)).toBeDefined()
    expect(screen.queryByText(/trigger words/i)).toBeNull()
    expect(screen.getByLabelText(/^matching words for future tasks$/i)).toBeDefined()
    expect(screen.queryByLabelText(/^use when$/i)).toBeNull()
    expect(
      screen.getByText(
        'This name appears when choosing guidance for a task. Use words a teammate would recognize.'
      )
    ).toBeDefined()
    expect(
      screen.queryByText(/Use a short name people will understand in the saved instruction list/i)
    ).toBeNull()
    expect(screen.getByText('Keep private details out')).toBeDefined()
    expect(screen.getByText(/remove passwords, access keys/i)).toBeDefined()
    expect(screen.queryByText('No secrets')).toBeNull()
    expect(screen.queryByText(/secret keys/i)).toBeNull()
    expect(screen.queryByText(/tokens/i)).toBeNull()
    expect(screen.getByText(/choose the agents that should follow it/i)).toBeDefined()
    expect(screen.queryByText(/publishing/i)).toBeNull()
    expect(screen.queryByRole('button', { name: /publish instruction/i })).toBeNull()
    expect(screen.queryByRole('button', { name: /save instruction/i })).toBeNull()
    const reusableGuidance = screen.getByLabelText(/^reusable guidance$/i) as HTMLTextAreaElement
    expect(reusableGuidance.value).toContain(
      'Use this guidance when a future task needs the same judgment, steps, or way of working.'
    )
    expect(reusableGuidance.value).not.toContain('implementation pattern')
    expect(reusableGuidance.value).not.toContain('workflow')

    await userEvent.setup().click(screen.getByRole('button', { name: /save skill/i }))

    expect(await screen.findByTestId('skill-published-state')).toBeDefined()
    expect(screen.getByText('Reusable guidance is ready')).toBeDefined()
    expect(screen.getByText('refactor-database-migration')).toBeDefined()

    const openSkills = screen.getByRole('link', { name: /open skills/i })
    expect(openSkills.getAttribute('href')).toBe('/skills')
    // Attach-back is now inline: the published state offers the agent picker
    // instead of a plain link to /agents.
    expect(screen.queryByRole('link', { name: /choose agent/i })).toBeNull()
    expect(screen.getByTestId('skill-draft-agent-picker')).toBeDefined()
    expect(screen.queryByRole('link', { name: /open saved instructions/i })).toBeNull()
    expect(
      screen.getByText('Find this skill, then check the reusable steps before agents use them.')
    ).toBeDefined()
    expect(
      screen.queryByText(
        'Find this instruction, then check the reusable steps before agents use them.'
      )
    ).toBeNull()
    expect(screen.queryByText(/review the reusable steps before agents use them/i)).toBeNull()

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        '/api/v1/skills',
        expect.objectContaining({
          method: 'POST',
          body: expect.stringContaining('refactor-database-migration'),
        })
      )
    })
  })

  test('names saved-instruction progress while saving', async () => {
    let finishSave: (response: Response) => void = () => undefined
    fetchMock.mockReturnValueOnce(
      new Promise<Response>((resolve) => {
        finishSave = resolve
      })
    )

    render(
      <SkillDraftModal
        open
        task={completedTask}
        artifacts={[{ name: 'summary.md', mimeType: 'text/markdown', data: 'Done' }]}
        onClose={() => {}}
      />
    )

    await userEvent.setup().click(screen.getByRole('button', { name: /save skill/i }))

    expect(screen.getByRole('button', { name: /saving skill/i })).toBeDisabled()
    expect(screen.queryByRole('button', { name: /^Saving\.\.\.$/i })).toBeNull()

    finishSave(
      new Response(
        JSON.stringify({
          ok: true,
          data: {
            id: 'skill-1',
            organization_id: 'org-1',
            name: 'refactor-database-migration',
            description: 'Reusable database migration review',
            trigger_pattern: 'refactor database migration',
            content: 'Check migration safety and rollback notes.',
            enabled: true,
          },
        }),
        { status: 200, headers: { 'Content-Type': 'application/json' } }
      )
    )
    expect(await screen.findByTestId('skill-published-state')).toBeDefined()
  })

  test('guides the user through required draft fields before saving', async () => {
    const user = userEvent.setup()

    render(
      <SkillDraftModal
        open
        task={completedTask}
        artifacts={[{ name: 'summary.md', mimeType: 'text/markdown', data: 'Done' }]}
        onClose={() => {}}
      />
    )

    expect(screen.getByText(/Review the guidance name/i)).toBeDefined()
    expect(document.querySelectorAll('[id="skill-draft-trigger-help"]')).toHaveLength(1)
    expect(document.querySelectorAll('[id="skill-draft-trigger-intro"]')).toHaveLength(1)
    expect(screen.getByText(/type words teammates would put in a task/i)).toBeDefined()
    expect(
      screen.queryByText(/Short phrase that tells agents when this instruction fits/i)
    ).toBeNull()
    expect(screen.queryByText(/future users are likely to search/i)).toBeNull()
    expect(screen.getByLabelText(/^matching words for future tasks$/i)).toHaveAttribute(
      'aria-describedby',
      'skill-draft-trigger-intro skill-draft-trigger-help'
    )

    await user.clear(screen.getByLabelText(/^guidance name$/i))
    await user.click(screen.getByRole('button', { name: /save skill/i }))

    const nameAlert = screen.getByRole('alert')
    expect(nameAlert).toHaveTextContent('Name this guidance before saving it.')
    expect(nameAlert).toHaveAttribute('aria-live', 'polite')
    expect(screen.getByLabelText(/^guidance name$/i)).toHaveFocus()
    expect(screen.getByLabelText(/^guidance name$/i)).toHaveAttribute('aria-invalid', 'true')

    await user.type(screen.getByLabelText(/^guidance name$/i), 'migration-review')
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    expect(screen.getByLabelText(/^guidance name$/i)).not.toHaveAttribute('aria-invalid', 'true')

    await user.clear(screen.getByLabelText(/^reusable guidance$/i))
    await user.click(screen.getByRole('button', { name: /save skill/i }))

    const stepsAlert = screen.getByRole('alert')
    expect(stepsAlert).toHaveTextContent(
      'Add the repeatable steps, or keep the suggested steps, before saving.'
    )
    expect(stepsAlert).toHaveAttribute('aria-live', 'polite')
    expect(screen.getByLabelText(/^reusable guidance$/i)).toHaveFocus()
    expect(screen.getByLabelText(/^reusable guidance$/i)).toHaveAttribute('aria-invalid', 'true')
    expect(fetchMock).not.toHaveBeenCalled()
  })

  test('uses the task message for saved instruction defaults when the title is empty', () => {
    render(
      <SkillDraftModal
        open
        task={{
          ...completedTask,
          id: 'task-1234567890',
          params: {
            task: '',
            message: 'Check release readiness before launch\nInclude validation notes.',
          },
        }}
        artifacts={[]}
        onClose={() => {}}
      />
    )

    expect(screen.getByLabelText(/^guidance name$/i)).toHaveValue(
      'check-release-readiness-before-launch'
    )
    expect(screen.getByLabelText(/^matching words for future tasks$/i)).toHaveValue(
      'check release readiness before launch'
    )
    expect((screen.getByLabelText(/^reusable guidance$/i) as HTMLTextAreaElement).value).toContain(
      '# Guidance: Check release readiness before launch'
    )
    expect(screen.queryByDisplayValue(/task-1234567890/i)).toBeNull()
  })

  test('explains save permission failures without raw API text', async () => {
    const user = userEvent.setup()
    fetchMock.mockResolvedValueOnce({
      ok: false,
      status: 403,
      json: async () => ({ error: { message: 'Forbidden' } }),
    })

    render(
      <SkillDraftModal
        open
        task={completedTask}
        artifacts={[{ name: 'summary.md', mimeType: 'text/markdown', data: 'Done' }]}
        onClose={() => {}}
      />
    )

    await user.click(screen.getByRole('button', { name: /save skill/i }))

    expect(await screen.findByRole('alert')).toHaveTextContent(
      'Ask an owner or admin to let you save reusable guidance, then save again. Reusable guidance was not saved.'
    )
    expect(screen.queryByText(/HTTP 403/i)).toBeNull()
  })
})
