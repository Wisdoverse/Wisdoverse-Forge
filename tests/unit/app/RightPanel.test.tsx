import { afterEach, describe, expect, test, vi } from 'vitest'
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { RightPanel } from '@app/layouts/RightPanel'

vi.mock('@app/features/feed', () => ({
  ActivityFeed: () => <div data-testid="activity-feed" />,
}))

afterEach(cleanup)

describe('RightPanel', () => {
  test('labels the default panel as live task updates for new users', async () => {
    render(<RightPanel collapsed={false} onToggle={() => {}} />)

    expect(screen.getByRole('heading', { name: /live task updates/i })).toBeDefined()
    expect(
      screen.getByText(/agent progress, help needed, and finished task results/i)
    ).toBeDefined()
    expect(screen.queryByText(/agent progress, help needed, and finished work/i)).toBeNull()
    expect(screen.queryByText(/blockers/i)).toBeNull()
    expect(screen.getByLabelText(/hide live task updates/i)).toBeDefined()
    expect(screen.queryByLabelText(/panel/i)).toBeNull()
    const panel = screen.getByRole('complementary', { name: 'Live task updates' })
    expect(panel).toHaveClass('min-h-0', 'overflow-hidden')
    expect(panel.className).not.toContain('backdrop-blur')
    expect(await screen.findByTestId('activity-feed')).toBeVisible()
  })

  test('keeps the activity header outside the feed scroll container', async () => {
    render(<RightPanel collapsed={false} onToggle={() => {}} />)

    const panel = screen.getByTestId('right-panel')
    const heading = screen.getByRole('heading', { name: 'Live task updates' })
    const hide = screen.getByRole('button', { name: 'Hide live task updates' })
    const feed = await screen.findByTestId('activity-feed')
    const scrollOwner = feed.closest<HTMLElement>('.overflow-y-auto')
    expect(panel).toHaveClass('min-h-0', 'overflow-hidden')
    expect(panel).toContainElement(heading)
    expect(panel).toContainElement(hide)
    expect(panel).toContainElement(scrollOwner)
    expect(scrollOwner).toHaveClass('min-h-0', 'flex-1')
    expect(scrollOwner).not.toContainElement(heading)
    expect(scrollOwner).not.toContainElement(hide)
  })

  test('calls the toggle handler from the readable hide control', async () => {
    const onToggle = vi.fn()
    const user = userEvent.setup()

    render(<RightPanel collapsed={false} onToggle={onToggle} />)

    await user.click(screen.getByLabelText(/hide live task updates/i))

    expect(onToggle).toHaveBeenCalledTimes(1)
  })
})
