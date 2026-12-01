import { createRoute } from '@tanstack/react-router'
import { lazy } from 'react'
import { Route as rootRoute } from './__root'

const OperationsPage = lazy(() =>
  import('@app/pages/operations').then((module) => ({ default: module.OperationsPage }))
)

export const Route = createRoute({
  getParentRoute: () => rootRoute,
  path: '/operations',
  component: OperationsPage,
})
