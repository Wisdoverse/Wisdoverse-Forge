import { createRoute } from '@tanstack/react-router'
import { lazy } from 'react'
import { Route as rootRoute } from './__root'

const SkillsPage = lazy(() =>
  import('@app/pages/skills').then((module) => ({ default: module.SkillsPage }))
)

export const Route = createRoute({
  getParentRoute: () => rootRoute,
  path: '/skills',
  component: SkillsPage,
})
