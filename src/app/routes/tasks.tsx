import { createRoute } from '@tanstack/react-router'
import { lazy } from 'react'
import { TasksPage } from '@app/pages/tasks'
import { Route as rootRoute } from './__root'

const TaskDocumentPage = lazy(() =>
  import('@app/pages/task-detail').then((module) => ({ default: module.TaskDocumentPage }))
)

export const Route = createRoute({
  getParentRoute: () => rootRoute,
  path: '/tasks',
  component: TasksPage,
})

export const DetailRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/tasks/$taskId',
  component: function TaskDetailRoute() {
    const { taskId } = DetailRoute.useParams()
    return <TaskDocumentPage taskId={taskId} />
  },
})
