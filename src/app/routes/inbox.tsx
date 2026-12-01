import { createRoute } from '@tanstack/react-router'
import { lazy } from 'react'
import { Route as rootRoute } from './__root'

const InboxPage = lazy(() =>
  import('@app/pages/inbox').then((module) => ({ default: module.InboxPage }))
)

export const Route = createRoute({
  getParentRoute: () => rootRoute,
  path: '/inbox',
  component: InboxPage,
})
