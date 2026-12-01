import { Link } from '@tanstack/react-router'
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import type { ReactNode } from 'react'
import { afterEach, expect, test, vi } from 'vitest'
import '@app/i18n'
import App from '@app/App'

const analytics = vi.hoisted(() => {
  window.history.replaceState(null, '', '/analytics')
  return Promise.withResolvers<{ AnalyticsPage: () => ReactNode }>()
})

vi.mock('@app/layouts/AppLayout', () => ({
  AppLayout: ({ children }: { children: ReactNode }) => (
    <main aria-label="Workspace">
      <Link to="/tasks/$taskId" params={{ taskId: 'task-123' }}>
        Open task
      </Link>
      <Link to="/billing">Open billing</Link>
      {children}
    </main>
  ),
}))
vi.mock('@app/hooks/useWsDispatch', () => ({ useWsDispatch: () => undefined }))
vi.mock('@app/shared/model/auth.context', () => ({
  useAuth: () => ({ isAuthenticated: true, isLoading: false }),
}))
vi.mock('@app/entities/navigation', () => {
  const state = { loadOrgs: () => undefined }
  return { useNavigationStore: (select: (value: typeof state) => unknown) => select(state) }
})
vi.mock('@app/entities/context', () => {
  const state = { load: () => undefined, reset: () => undefined }
  return { useContextFeaturesStore: (select: (value: typeof state) => unknown) => select(state) }
})
vi.mock('@app/entities/settings', () => {
  const state = { loadPreferences: () => undefined }
  return { useSettingsStore: (select: (value: typeof state) => unknown) => select(state) }
})
vi.mock('@app/pages/analytics', () => analytics.promise)
vi.mock('@app/pages/billing', () => {
  throw new Error('Failed to fetch dynamically imported module')
})
vi.mock('@app/pages/task-detail', () => ({
  TaskDocumentPage: ({ taskId }: { taskId: string }) => <h1>Task {taskId}</h1>,
}))

afterEach(() => {
  cleanup()
  window.history.replaceState(null, '', '/')
  localStorage.removeItem('af:auth:access')
  sessionStorage.removeItem('af:chunk-reload-attempted')
})

test('loads route modules inside the workspace and uses the existing recovery UI on rejection', async () => {
  localStorage.setItem('af:auth:access', 'header.payload.signature')
  // Simulate a previous auto-reload so the existing boundary renders recovery.
  sessionStorage.setItem('af:chunk-reload-attempted', '1')
  render(<App />)

  const workspace = within(await screen.findByRole('main', { name: 'Workspace' }))
  expect(await workspace.findByRole('status')).toHaveTextContent('Opening this page')
  await act(async () => analytics.resolve({ AnalyticsPage: () => <h1>Analytics</h1> }))
  expect(await workspace.findByRole('heading', { name: 'Analytics' })).toBeVisible()

  fireEvent.click(workspace.getByRole('link', { name: 'Open task' }))
  expect(await workspace.findByRole('heading', { name: 'Task task-123' })).toBeVisible()

  fireEvent.click(workspace.getByRole('link', { name: 'Open billing' }))
  expect(await workspace.findByRole('button', { name: /reload/i })).toBeVisible()
})
