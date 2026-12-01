import { createRoute } from '@tanstack/react-router'
import { lazy } from 'react'
import { Route as rootRoute } from './__root'

const BillingPage = lazy(() =>
  import('@app/pages/billing').then((module) => ({ default: module.BillingPage }))
)

export const Route = createRoute({
  getParentRoute: () => rootRoute,
  path: '/billing',
  component: BillingPage,
})
