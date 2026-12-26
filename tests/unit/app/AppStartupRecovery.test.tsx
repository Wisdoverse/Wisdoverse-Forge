import { cleanup, render, screen } from '@testing-library/react'
import type { ReactNode } from 'react'
import { expect, test, vi } from 'vitest'

const renderRoot = vi.hoisted(() => vi.fn<(tree: ReactNode) => void>())

vi.mock('react-dom/client', { spy: true })
vi.mock('@app/providers/AuthProvider', () => ({
  AuthProvider: () => {
    throw new Error('Startup provider failed')
  },
}))
vi.mock('@app/providers/WebSocketProvider', () => ({
  WebSocketProvider: ({ children }: { children: ReactNode }) => children,
}))
vi.mock('@app/App', () => ({ default: () => null }))

test('prop_ui_state_startup_provider_failure_offers_reload', async () => {
  const { createRoot } = await import('react-dom/client')
  const root = document.createElement('div')
  root.id = 'root'
  document.body.append(root)

  const createRootSpy = vi.mocked(createRoot)
  createRootSpy.mockReturnValueOnce({ render: renderRoot, unmount: vi.fn() })
  const errorSpy = vi.spyOn(console, 'error').mockImplementation(() => undefined)
  try {
    await import('@app/main')
    expect(createRootSpy).toHaveBeenCalledWith(root)
    expect(renderRoot).toHaveBeenCalledOnce()

    render(renderRoot.mock.calls[0][0])
    expect(screen.getByRole('alert')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Reload' })).toBeEnabled()
  } finally {
    cleanup()
    root.remove()
    errorSpy.mockRestore()
  }
})
