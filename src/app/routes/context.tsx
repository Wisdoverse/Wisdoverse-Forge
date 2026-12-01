import { createRoute } from '@tanstack/react-router'
import { lazy } from 'react'
import { Route as rootRoute } from './__root'

const ContextApprovalPage = lazy(() =>
  import('@app/pages/context-approval').then((module) => ({ default: module.ContextApprovalPage }))
)

export const Route = createRoute({
  getParentRoute: () => rootRoute,
  path: '/context',
  component: ContextApprovalPage,
})
