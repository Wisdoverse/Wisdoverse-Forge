import { createRoute } from '@tanstack/react-router'
import { lazy } from 'react'
import { Route as rootRoute } from './__root'

const AnalyticsPage = lazy(() =>
  import('@app/pages/analytics').then((module) => ({ default: module.AnalyticsPage }))
)

export const Route = createRoute({
  getParentRoute: () => rootRoute,
  path: '/analytics',
  component: AnalyticsPage,
})
