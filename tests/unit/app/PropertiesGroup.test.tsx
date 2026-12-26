import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react'
import { userEvent } from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest'
import { PropertiesGroup } from '@app/features/detail/rail/PropertiesGroup'
import { useContextFeaturesStore } from '@app/entities/context/model/context-features.store'
import { useBoardStore } from '@app/entities/navigation/model/board.store'
import type { ParticipantSummary } from '@app/shared/api/orchestration'
import type { ContextPreviewResponse } from '@shared/types/context'
import { makeTaskSummary } from '../../support/builders/task-summary'

const orchestrationApiMock = vi.hoisted(() => ({
  retryTask: vi.fn(),
  approveTask: vi.fn(),
  cancelTask: vi.fn(),
  getParticipants: vi.fn(),
  previewContext: vi.fn(),
  publishWithContext: vi.fn(),
}))

vi.mock('@app/shared/api/orchestration', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@app/shared/api/orchestration')>()
  return {
    ...actual,
    orchestrationApi: {
      ...actual.orchestrationApi,
      ...orchestrationApiMock,
    },
  }
})

const task = makeTaskSummary({
  id: 'task-1',
  state: 'queued',
  method: 'work',
  params: { task: 'Test task', message: '' },
  priority: 'normal',
  progress: 0,
  createdAt: new Date().toISOString(),
  updatedAt: new Date().toISOString(),
  attempt: 1,
})

beforeEach(() => {
  orchestrationApiMock.retryTask.mockResolvedValue({ ok: true, task: null })
})

afterEach(() => {
  cleanup()
  useContextFeaturesStore.getState().reset()
  useBoardStore.getState().reset()
  vi.clearAllMocks()
})

describe('PropertiesGroup', () => {
  test('renders the status dot and label while omitting an empty agent row', () => {
    render(<PropertiesGroup task={task} />)

    const statusLabel = screen.getByText('Waiting to start')
    const statusDot = statusLabel.parentElement?.querySelector('[aria-hidden="true"]')
    expect(statusDot?.className).toContain('bg-apple-gray-1')
    expect(screen.queryByText('Agent')).toBeNull()
  })

  test('retries a failed task', async () => {
    render(<PropertiesGroup task={{ ...task, state: 'failed' }} />)

    await userEvent.setup().click(screen.getByRole('button', { name: 'Retry task' }))

    await waitFor(() => expect(orchestrationApiMock.retryTask).toHaveBeenCalledWith('task-1'))
  })
})

describe('PropertiesGroup task actions', () => {
  test('keeps task cancellation available after a connection error', async () => {
    const canceled = { ...task, state: 'canceled' as const }
    useBoardStore.getState().setTasks([task])
    orchestrationApiMock.cancelTask
      .mockRejectedValueOnce(new TypeError('Failed to fetch'))
      .mockResolvedValueOnce({ ok: true, task: canceled })
    render(<PropertiesGroup task={task} />)

    const user = userEvent.setup()
    await user.click(screen.getByRole('button', { name: /^Cancel$/ }))
    expect(orchestrationApiMock.cancelTask).not.toHaveBeenCalled()
    await user.click(screen.getByRole('button', { name: 'Cancel task' }))

    expect(await screen.findByRole('alert')).toHaveTextContent(
      'The task was not canceled. If it still does not update, check your connection before choosing Cancel again.'
    )
    expect(useBoardStore.getState().columns.queued).toEqual([task])

    await user.click(screen.getByRole('button', { name: 'Cancel task' }))
    expect(orchestrationApiMock.cancelTask).toHaveBeenLastCalledWith(task.id)
    expect(useBoardStore.getState().columns.canceled).toEqual([canceled])
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Cancel task' })).not.toBeInTheDocument()
  })

  test('keeps approval pending after a conflict and updates the board on success', async () => {
    const waiting = { ...task, state: 'blocked' as const, blockedReason: 'waiting_approval' }
    useBoardStore.getState().setTasks([waiting])
    orchestrationApiMock.approveTask
      .mockRejectedValueOnce(new Error('API 409: The task changed'))
      .mockResolvedValueOnce({ ok: true, task })
    render(<PropertiesGroup task={waiting} />)

    const user = userEvent.setup()
    const approve = screen.getByRole('button', { name: 'Allow and continue' })
    await user.click(approve)

    expect(await screen.findByRole('alert')).toHaveTextContent(
      'The task did not continue. This task changed while you were working.'
    )
    expect(useBoardStore.getState().columns.blocked).toEqual([waiting])

    await user.click(approve)
    expect(orchestrationApiMock.approveTask).toHaveBeenLastCalledWith(task.id)
    expect(useBoardStore.getState().columns.queued).toEqual([task])
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
  })

  test('tells the operator when retrying a failed task is rate limited', async () => {
    const failed = { ...task, state: 'failed' as const }
    useBoardStore.getState().setTasks([failed])
    orchestrationApiMock.retryTask.mockRejectedValueOnce(new Error('API 429: Too many requests'))
    render(<PropertiesGroup task={failed} />)

    await userEvent.setup().click(screen.getByRole('button', { name: 'Retry task' }))

    expect(await screen.findByRole('alert')).toHaveTextContent(
      'The task was not retried. Wait a moment before choosing Retry task again.'
    )
    expect(screen.getByRole('button', { name: 'Retry task' })).toBeEnabled()
    expect(useBoardStore.getState().columns.failed).toEqual([failed])
  })
})

describe('PropertiesGroup context preview', () => {
  const agent: ParticipantSummary = {
    id: 'participant-1',
    agentId: 'agent-1',
    name: 'Build Agent',
    status: 'available',
    capabilities: ['code'],
  }

  beforeEach(() => {
    useContextFeaturesStore.setState({ preview: true, injection: true, loaded: true })
    orchestrationApiMock.getParticipants.mockResolvedValue([agent])
  })

  test('reports an unavailable Agent list before an operator can preview', async () => {
    orchestrationApiMock.getParticipants.mockRejectedValueOnce(
      new Error('API 429: Too many requests')
    )
    render(<PropertiesGroup task={{ ...task, state: 'blocked', blockedReason: 'waiting_agent' }} />)

    expect(await screen.findByRole('alert')).toHaveTextContent(
      'Wait a moment, then open this task again from the Tasks page. Task details are busy right now.'
    )
    expect(orchestrationApiMock.getParticipants).toHaveBeenCalledWith('available')
    expect(screen.getByRole('button', { name: 'Preview and send' })).toBeDisabled()
  })

  test('keeps sending disabled when the new lookup finds no available Agent', async () => {
    const earlier = Promise.withResolvers<ParticipantSummary[]>()
    const current = Promise.withResolvers<ParticipantSummary[]>()
    orchestrationApiMock.getParticipants
      .mockReturnValueOnce(earlier.promise)
      .mockReturnValueOnce(current.promise)
    const { rerender } = render(<PropertiesGroup task={task} />)

    rerender(<PropertiesGroup task={{ ...task, state: 'working' }} />)
    await act(async () => earlier.resolve([agent]))
    rerender(<PropertiesGroup task={{ ...task, state: 'backlog' }} />)

    expect(screen.queryByRole('option', { name: agent.name })).not.toBeInTheDocument()
    await act(async () => current.resolve([]))
    expect(screen.getByRole('combobox', { name: 'Available agent' })).toHaveValue('')
    expect(screen.getByRole('button', { name: 'Preview and send' })).toBeDisabled()
  })

  test('lets the operator return to the task if previewing context fails', async () => {
    orchestrationApiMock.previewContext.mockRejectedValueOnce(
      new Error('API 409: The task changed')
    )
    render(<PropertiesGroup task={task} />)
    const user = userEvent.setup()
    const previewButton = screen.getByRole('button', { name: 'Preview and send' })
    await waitFor(() => expect(previewButton).toBeEnabled())
    await user.click(previewButton)

    const dialog = within(
      screen.getByRole('dialog', { name: 'Check context items before sending' })
    )
    expect(await dialog.findByRole('alert')).toHaveTextContent(
      'Choose an agent, then check context items again. This task changed while you were working.'
    )
    expect(dialog.getByRole('button', { name: 'Send task with selected notes' })).toBeDisabled()
    expect(orchestrationApiMock.publishWithContext).not.toHaveBeenCalled()
    await user.click(dialog.getByRole('button', { name: 'Back to task' }))
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
  })

  test('keeps the context check open on send failure and updates the board after resending', async () => {
    const preview: ContextPreviewResponse = {
      contextPreviewId: 'preview-1',
      previewHash: 'hash-1',
      taskId: task.id,
      agentId: agent.agentId,
      expiresAt: '2027-01-01T00:00:00Z',
      capability: {},
      degradation: [],
      items: [],
      suggestedItems: [],
      previouslyPinned: [],
      warnings: [],
    }
    const sent = { ...task, state: 'working' as const, assignedTo: agent.agentId }
    const pending = Promise.withResolvers<{ ok: boolean; task: typeof sent }>()
    useBoardStore.getState().setTasks([task])
    orchestrationApiMock.previewContext.mockResolvedValueOnce(preview)
    orchestrationApiMock.publishWithContext
      .mockReturnValueOnce(pending.promise)
      .mockResolvedValueOnce({ ok: true, task: sent })
    render(<PropertiesGroup task={task} />)

    const user = userEvent.setup()
    const previewButton = screen.getByRole('button', { name: 'Preview and send' })
    await waitFor(() => expect(previewButton).toBeEnabled())
    await user.click(previewButton)
    expect(orchestrationApiMock.previewContext).toHaveBeenCalledWith(task.id, agent.agentId)

    const dialog = within(
      screen.getByRole('dialog', { name: 'Check context items before sending' })
    )
    const send = dialog.getByRole('button', { name: 'Send task with selected notes' })
    await waitFor(() => expect(send).toBeEnabled())
    await user.click(send)
    expect(dialog.getByRole('button', { name: 'Sending…' })).toBeDisabled()
    expect(dialog.getByRole('button', { name: 'Back to task' })).toBeDisabled()

    await act(async () => pending.reject(new TypeError('Failed to fetch')))
    expect(await dialog.findByRole('alert')).toHaveTextContent(
      'The task was not sent with selected notes. If it still does not update, check your connection before sending the task again.'
    )
    expect(useBoardStore.getState().columns.queued).toEqual([task])
    await user.click(send)

    expect(orchestrationApiMock.publishWithContext).toHaveBeenLastCalledWith(task.id, {
      contextPreviewId: preview.contextPreviewId,
      previewHash: preview.previewHash,
      pinnedIds: [],
      removedIds: [],
    })
    expect(useBoardStore.getState().columns.working).toEqual([sent])
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
  })
})
