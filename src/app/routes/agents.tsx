import { createRoute } from '@tanstack/react-router'
import { lazy } from 'react'
import { Route as rootRoute } from './__root'

const AgentsPage = lazy(() =>
  import('@app/pages/agents').then((module) => ({ default: module.AgentsPage }))
)

export const Route = createRoute({
  getParentRoute: () => rootRoute,
  path: '/agents',
  component: AgentsPage,
})
