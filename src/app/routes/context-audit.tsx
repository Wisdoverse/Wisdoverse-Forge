import { createRoute } from '@tanstack/react-router'
import { lazy } from 'react'
import { Route as rootRoute } from './__root'

const ContextAuditPage = lazy(() =>
  import('@app/pages/context-audit').then((module) => ({ default: module.ContextAuditPage }))
)

export const Route = createRoute({
  getParentRoute: () => rootRoute,
  path: '/context/audit',
  component: ContextAuditPage,
})
