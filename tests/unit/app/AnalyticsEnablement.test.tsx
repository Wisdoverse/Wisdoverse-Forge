import { act, cleanup, render, screen } from '@testing-library/react'
import { afterEach, expect, test, vi } from 'vitest'
import { AnalyticsDashboard } from '@app/features/analytics/AnalyticsDashboard'
import { useAnalyticsStore } from '@app/features/analytics/model/analytics.store'
import { useContextFeaturesStore } from '@app/entities/context/model/context-features.store'
import { orchestrationApi } from '@app/shared/api/orchestration'

vi.mock('@app/shared/api/legacy', () => ({
  getAgentApi: () => ({
    getAnalyticsSummary: async () => ({ ok: true, totalEvents: 1 }),
    getAnalyticsTools: async () => ({ ok: true, tools: [] }),
    getAnalyticsActivity: async () => ({ ok: true, activity: [] }),
    getAgents: async () => ({ ok: true, agents: [] }),
  }),
}))

vi.mock('@app/shared/api/orchestration', () => ({
  orchestrationApi: {
    listAnalyticsEvents: async () => [],
    fetchAgentReliability: async () => ({ agents: [] }),
    fetchAgentUsage: async () => ({ agents: [] }),
    fetchContextUsageAnalytics: vi.fn(),
  },
}))

afterEach(() => {
  cleanup()
  useAnalyticsStore.setState(useAnalyticsStore.getInitialState(), true)
  useContextFeaturesStore.setState(useContextFeaturesStore.getInitialState(), true)
})

test('prop_ui_state_analytics_enablement_loads_context_usage', async () => {
  const fetchUsage = vi.mocked(orchestrationApi.fetchContextUsageAnalytics)
  const refreshed = new Date().toISOString()
  fetchUsage.mockResolvedValue({
    lastRefreshedAt: refreshed,
    staleAfterHours: 24,
    isStale: false,
    query: { limit: 8, minApplied: 1, staleAfterDays: 30, minSuccessRate: 0.5, negativeRate: 0.25 },
    summary: {
      rowCount: 1,
      distinctItems: 1,
      distinctAgents: 1,
      appliedCount: 1,
      completedCount: 1,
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
        appliedCount: 1,
        completedCount: 1,
        successRate: 1,
        feedbackTotalCount: 1,
        feedbackUsefulCount: 1,
        feedbackNegativeCount: 0,
        negativeFeedbackRate: 0,
        lastUsedAt: refreshed,
      },
    ],
    staleItems: [],
    needsReview: [],
  })

  for (const range of ['today', '7d', '30d'] as const) {
    for (const enabledAtMount of [false, true]) {
      fetchUsage.mockClear()
      useAnalyticsStore.setState({ ...useAnalyticsStore.getInitialState(), dateRange: range }, true)
      useContextFeaturesStore.setState({ analytics: enabledAtMount, loaded: true })

      render(<AnalyticsDashboard />)
      await act(async () => {})
      expect(useAnalyticsStore.getState().loading).toBe(false)
      expect(fetchUsage).toHaveBeenCalledTimes(Number(enabledAtMount))

      if (!enabledAtMount) {
        expect(screen.queryByText('Release checklist')).not.toBeInTheDocument()
        await act(async () => useContextFeaturesStore.setState({ analytics: true }))
      }

      expect(fetchUsage).toHaveBeenCalledTimes(1)
      expect(fetchUsage).toHaveBeenCalledWith({ limit: 8 })
      expect(screen.getByText('Release checklist')).toBeInTheDocument()
      expect(useAnalyticsStore.getState().dateRange).toBe(range)
      cleanup()
    }
  }
})
