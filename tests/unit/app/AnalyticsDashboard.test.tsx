import { describe, test, expect, beforeEach, afterEach, vi } from 'vitest'
import { render, screen, fireEvent, cleanup } from '@testing-library/react'
import { AnalyticsDashboard } from '@app/features/analytics/AnalyticsDashboard'
import { useAnalyticsStore } from '@app/features/analytics/model/analytics.store'
import { useContextFeaturesStore } from '@app/entities/context/model/context-features.store'

// The dashboard kicks off a `load()` on mount. Stub it so we render
// synchronously with a curated slice of state.
beforeEach(() => {
  vi.spyOn(useAnalyticsStore.getState(), 'load').mockResolvedValue()
  useAnalyticsStore.setState({
    dateRange: 'today',
    summary: {
      totalEvents: 100,
      toolCalls: 40,
      prompts: 30,
      responses: 30,
      uniqueAgents: 3,
      timeSpanHours: 24,
    },
    tools: [],
    hourly: [
      { hour: 10, count: 5 },
      { hour: 11, count: 10 },
      { hour: 12, count: 20 },
      { hour: 13, count: 8 },
    ],
    agentStats: { total: 3, online: 2, offline: 1, working: 1 },
    contextUsage: null,
    loading: false,
    error: null,
  })
  useContextFeaturesStore.getState().reset()
})

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  useContextFeaturesStore.getState().reset()
})

describe('AnalyticsDashboard · ActivityBarChart', () => {
  test('explains the next operator action before the raw metrics', () => {
    render(<AnalyticsDashboard />)

    const nextStep = screen.getByTestId('analytics-next-step')
    expect(nextStep).toHaveTextContent('What to check next')
    expect(nextStep).toHaveTextContent('Bring offline agents back before judging work')
    expect(nextStep).toHaveTextContent('Open Agents and reconnect or restart the offline agents')
    expect(nextStep).toHaveTextContent('then return to Analytics')
    expect(nextStep).not.toHaveTextContent('refresh this page')
    expect(screen.getByText('Messages sent')).toBeDefined()
    expect(screen.queryByText('Instructions sent')).toBeNull()
  })

  test('guides an empty activity range toward running a first task', () => {
    useAnalyticsStore.setState({
      summary: {
        totalEvents: 0,
        toolCalls: 0,
        prompts: 0,
        responses: 0,
        uniqueAgents: 0,
        timeSpanHours: 24,
      },
      tools: [],
      hourly: [],
      agentStats: { total: 1, online: 1, offline: 0, working: 0 },
    })

    render(<AnalyticsDashboard />)

    const nextStep = screen.getByTestId('analytics-next-step')
    expect(nextStep).toHaveTextContent('Start a task to create activity data')
    expect(nextStep).toHaveTextContent('this time range has no work updates yet')
    expect(nextStep).toHaveTextContent('Create one simple task')
    expect(screen.getByText('Run a task to fill this chart')).toBeDefined()
    expect(screen.getByText('Work steps appear after an agent finishes a task')).toBeDefined()
    expect(nextStep).not.toHaveTextContent('work updates were recorded')
    expect(screen.queryByText('Tool use appears after an agent runs a task')).toBeNull()
    expect(screen.queryByText('Tool use appears after an agent finishes a task')).toBeNull()
    expect(screen.queryByText('No activity data')).toBeNull()
    expect(screen.queryByText('No tool usage data')).toBeNull()
  })

  test('explains how analytics starts when no agents exist yet', () => {
    useAnalyticsStore.setState({
      summary: {
        totalEvents: 0,
        toolCalls: 0,
        prompts: 0,
        responses: 0,
        uniqueAgents: 0,
        timeSpanHours: 24,
      },
      tools: [],
      hourly: [],
      agentStats: { total: 0, online: 0, offline: 0, working: 0 },
    })

    render(<AnalyticsDashboard />)

    const nextStep = screen.getByTestId('analytics-next-step')
    expect(nextStep).toHaveTextContent('Create or connect an agent first')
    expect(nextStep).toHaveTextContent(
      'This page starts showing trends after at least one agent is connected and has run a task.'
    )
    expect(nextStep).toHaveTextContent('Open Agents, add one agent')
    expect(nextStep).not.toHaveTextContent('No agents are reporting status yet')
  })

  test('uses plain activity wording while work is running', () => {
    useAnalyticsStore.setState({
      summary: {
        totalEvents: 4,
        toolCalls: 2,
        prompts: 1,
        responses: 1,
        uniqueAgents: 1,
        timeSpanHours: 24,
      },
      agentStats: { total: 2, online: 2, offline: 0, working: 1 },
    })

    render(<AnalyticsDashboard />)

    const nextStep = screen.getByTestId('analytics-next-step')
    expect(nextStep).toHaveTextContent('Work is running now')
    expect(nextStep).toHaveTextContent('recent activity is showing up here')
    expect(nextStep).toHaveTextContent('compare messages sent with replies received')
    expect(nextStep).not.toHaveTextContent('instructions sent')
    expect(nextStep).not.toHaveTextContent('activity is being recorded')
  })

  test('points beginners at the busiest low-success tool first', () => {
    useAnalyticsStore.setState({
      tools: [{ tool: 'shell_command', count: 12, successRate: 0.42 }],
      agentStats: { total: 2, online: 2, offline: 0, working: 0 },
    })

    render(<AnalyticsDashboard />)

    const nextStep = screen.getByTestId('analytics-next-step')
    expect(nextStep).toHaveTextContent('Check the busiest work step first')
    expect(nextStep).toHaveTextContent('Computer step completed cleanly only 42%')
    expect(nextStep).toHaveTextContent('check the recovery notes')
    expect(nextStep).not.toHaveTextContent('retry steps')
    expect(nextStep).not.toHaveTextContent('failed tool steps')
    expect(nextStep).not.toHaveTextContent('failures first')
    expect(nextStep).not.toHaveTextContent('ended in error')
    expect(screen.getByText('Work steps')).toBeDefined()
    expect(screen.getByText('Work steps used most')).toBeDefined()
    expect(screen.getByText('Busiest work step')).toBeDefined()
    expect(screen.getAllByText('Computer step').length).toBeGreaterThan(0)
    expect(screen.queryByText('Tool steps')).toBeNull()
    expect(screen.queryByText('Tools used most')).toBeNull()
    expect(screen.queryByText('Busiest tool')).toBeNull()
    expect(screen.queryByText('Command line')).toBeNull()
    expect(screen.queryByText('shell_command')).toBeNull()
  })

  test('shows a retry action when analytics cannot load', () => {
    const load = vi.fn().mockResolvedValue(undefined)
    useAnalyticsStore.setState({
      load,
      error: 'Check your connection, then open Analytics again. Analytics could not connect.',
    })

    render(<AnalyticsDashboard />)

    const alert = screen.getByRole('alert')
    expect(alert).toHaveTextContent('Check analytics again')
    expect(alert).toHaveTextContent('Check your connection, then open Analytics again.')
    expect(alert).not.toHaveTextContent('Refresh dashboard')
    fireEvent.click(screen.getByRole('button', { name: /check analytics again/i }))
    expect(load).toHaveBeenCalled()
  })

  test('names analytics retry progress while the dashboard is loading', () => {
    useAnalyticsStore.setState({
      loading: true,
      error: 'Check your connection, then open Analytics again. Analytics could not connect.',
    })

    render(<AnalyticsDashboard />)

    expect(screen.getByRole('button', { name: /checking analytics/i })).toBeDisabled()
    expect(screen.queryByRole('button', { name: /^Loading\.\.\.$/i })).toBeNull()
  })

  test('shows range refresh progress and locks range controls', () => {
    const setDateRange = vi.fn()
    useAnalyticsStore.setState({
      dateRange: '7d',
      loading: true,
      setDateRange,
    })

    render(<AnalyticsDashboard />)

    expect(screen.getByText('Checking Last 7 days...')).toBeDefined()
    const currentRange = screen.getByRole('button', { name: /last 7 days, checking now/i })
    expect(currentRange).toBeDisabled()
    expect(currentRange).toHaveAttribute('aria-pressed', 'true')
    expect(screen.getByRole('button', { name: 'Today' })).toBeDisabled()

    fireEvent.click(screen.getByRole('button', { name: 'Today' }))
    expect(setDateRange).not.toHaveBeenCalled()
  })

  test('labels local agent work without container jargon', () => {
    useContextFeaturesStore.setState({ analytics: true, loaded: true, loading: false })
    useAnalyticsStore.setState({
      contextUsage: {
        lastRefreshedAt: new Date().toISOString(),
        staleAfterHours: 24,
        isStale: false,
        query: {
          limit: 8,
          minApplied: 1,
          staleAfterDays: 30,
          minSuccessRate: 0.5,
          negativeRate: 0.25,
        },
        summary: {
          rowCount: 1,
          distinctItems: 1,
          distinctAgents: 1,
          appliedCount: 3,
          completedCount: 3,
          successRate: 1,
          feedbackUsefulCount: 1,
          feedbackNegativeCount: 0,
        },
        topUseful: [
          {
            itemId: 'memory-1',
            itemKind: 'memory',
            itemTitle: 'Release checklist',
            taskKind: 'coding',
            runtime: 'cli',
            agentId: 'agent-1',
            agentName: 'Local Agent',
            appliedCount: 3,
            completedCount: 3,
            successRate: 1,
            feedbackTotalCount: 1,
            feedbackUsefulCount: 1,
            feedbackNegativeCount: 0,
            negativeFeedbackRate: 0,
            lastUsedAt: new Date().toISOString(),
          },
        ],
        staleItems: [],
        needsReview: [],
      },
    })

    render(<AnalyticsDashboard />)

    const item = screen.getByTestId('context-usage-item')
    expect(item.textContent).toContain('Local Agent · This computer · Code change')
    expect(item.textContent).not.toContain('Container CLI')
  })

  test('renders the hourly activity chart with axis labels', () => {
    render(<AnalyticsDashboard />)
    const chart = screen.getByTestId('activity-chart')
    expect(chart).toBeDefined()
    // First and last bar labels should be visible in the axis
    expect(chart.textContent).toContain('10:00')
    expect(chart.textContent).toContain('13:00')
  })

  test('shows the most-recent bar detail by default', () => {
    render(<AnalyticsDashboard />)
    const detail = screen.getByTestId('activity-chart-detail')
    // Last bar: 13:00, 8 updates
    expect(detail.textContent).toContain('13:00')
    expect(detail.textContent).toContain('8 updates')
    expect(screen.getByRole('group', { name: /hourly work updates/i })).toBeDefined()
    expect(screen.getByRole('button', { name: /13:00: 8 updates/i })).toBeDefined()
    expect(detail).not.toHaveTextContent(/events/i)
    expect(screen.queryByRole('group', { name: /hourly event activity/i })).toBeNull()
    expect(screen.getByText('most recent')).toBeDefined()
  })

  test('updates the detail header on bar hover with share-of-window', () => {
    render(<AnalyticsDashboard />)
    // Hover the 12:00 bar (third bar, index 2, count=20 out of 43 total ≈ 47%)
    const bars = screen.getByTestId('activity-chart').querySelectorAll('button')
    expect(bars.length).toBe(4)
    fireEvent.mouseEnter(bars[2])

    const detail = screen.getByTestId('activity-chart-detail')
    expect(detail.textContent).toContain('12:00')
    expect(detail.textContent).toContain('20 updates')
    expect(screen.getByText(/47% of shown hours/)).toBeDefined()
    expect(screen.queryByText(/47% of window/)).toBeNull()
  })

  test('restores most-recent label when mouse leaves the chart', () => {
    render(<AnalyticsDashboard />)
    const chart = screen.getByTestId('activity-chart')
    const bars = chart.querySelectorAll('button')
    fireEvent.mouseEnter(bars[0])
    expect(screen.getByTestId('activity-chart-detail').textContent).toContain('10:00')
    fireEvent.mouseLeave(chart)
    expect(screen.getByText('most recent')).toBeDefined()
  })

  test('shows per-agent work reliability with success rates', () => {
    useAnalyticsStore.setState({
      agentReliability: [
        {
          agentId: 'agent-1',
          name: 'Reliable',
          total: 5,
          succeeded: 4,
          failed: 1,
          successRate: 0.8,
        },
        {
          agentId: 'agent-2',
          name: 'Flaky',
          total: 3,
          succeeded: 1,
          failed: 2,
          successRate: 0.3333,
        },
      ],
    })

    render(<AnalyticsDashboard />)

    const list = screen.getByTestId('agent-reliability-list')
    const reliableRow = screen.getByTestId('agent-reliability-0')
    expect(reliableRow.textContent).toContain('Reliable')
    expect(reliableRow.textContent).toContain('4 of 5 finished')
    expect(reliableRow.textContent).toContain('1 failed')
    expect(reliableRow.textContent).toContain('80%')
    const flakyRow = screen.getByTestId('agent-reliability-1')
    expect(flakyRow.textContent).toContain('Flaky')
    expect(flakyRow.textContent).toContain('1 of 3 finished')
    expect(flakyRow.textContent).toContain('33%')
    expect(list).toBeDefined()
  })

  test('explains when no agent has finished runs yet', () => {
    useAnalyticsStore.setState({ agentReliability: [] })

    render(<AnalyticsDashboard />)

    expect(
      screen.getByText("Run tasks to see each agent's success rate over the last 24 hours.")
    ).toBeDefined()
    expect(screen.queryByTestId('agent-reliability-list')).toBeNull()
  })

  test('shows per-agent usage with share of tokens and cost estimates', () => {
    useAnalyticsStore.setState({
      usagePricingConfigured: true,
      agentUsage: [
        {
          agentId: 'agent-1',
          name: 'Worker',
          requests: 12,
          tokensIn: 12_300,
          tokensOut: 4_100,
          totalTokens: 16_400,
          share: 0.75,
          estimatedCost: 0.0421,
        },
      ],
    })

    render(<AnalyticsDashboard />)

    const row = screen.getByTestId('agent-usage-0')
    expect(row.textContent).toContain('Worker')
    expect(row.textContent).toContain('12 runs')
    expect(row.textContent).toContain('12k tokens in')
    expect(row.textContent).toContain('4k tokens out')
    expect(row.textContent).toContain('≈ $0.04')
    expect(row.textContent).toContain('75% of tokens')
    expect(screen.getByTestId('agent-usage-list')).toBeDefined()
    expect(
      screen.queryByText(
        'Token counts only. Set LLM price rates for your models to see cost estimates.'
      )
    ).toBeNull()
  })

  test('explains token-only usage before price rates are set', () => {
    useAnalyticsStore.setState({
      usagePricingConfigured: false,
      agentUsage: [
        {
          agentId: 'agent-1',
          name: 'Worker',
          requests: 2,
          tokensIn: 1_000,
          tokensOut: 200,
          totalTokens: 1_200,
          share: 1,
          estimatedCost: null,
        },
      ],
    })

    render(<AnalyticsDashboard />)

    expect(
      screen.getByText(
        'Token counts only. Set LLM price rates for your models to see cost estimates.'
      )
    ).toBeDefined()
    expect(screen.getByTestId('agent-usage-0').textContent).not.toContain('$')
  })

  test('explains usage before any agent answers', () => {
    useAnalyticsStore.setState({ agentUsage: [] })

    render(<AnalyticsDashboard />)

    expect(
      screen.getByText(
        'Token usage appears after an agent answers a question or finishes a run in the last 24 hours.'
      )
    ).toBeDefined()
    expect(screen.queryByTestId('agent-usage-list')).toBeNull()
  })
})
