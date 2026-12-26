import { afterEach, describe, expect, test, vi } from 'vitest'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { type AgentInfo, useAgentsStore } from '@app/entities/agent'
import { ErrorBoundary } from '@app/shared/ui/ErrorBoundary'
import { Workshop3DView } from '@app/widgets/views/Workshop3DView'

const renderer = vi.hoisted(() => ({ supported: false, render: vi.fn(), dispose: vi.fn() }))

vi.mock('three', async (importOriginal) => ({
  ...(await importOriginal<typeof import('three')>()),
  WebGLRenderer: class {
    readonly domElement = document.createElement('canvas')
    readonly shadowMap = { enabled: false }
    setPixelRatio = vi.fn()
    setSize = vi.fn()
    render = renderer.render
    dispose = renderer.dispose

    constructor() {
      if (!renderer.supported) throw new Error('Synthetic WebGL context unavailable')
    }
  },
}))

vi.mock('@tanstack/react-router', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@tanstack/react-router')>()),
  useNavigate: () => vi.fn(),
}))
vi.mock('@app/shared/lib/frontendReliability', () => ({ recordFrontendCrash: vi.fn() }))

const originalAgents = useAgentsStore.getState()
const agent: AgentInfo = {
  id: 'fixture-agent',
  name: 'Planning fixture agent',
  provider: 'openai_compatible',
  model: 'fixture-model',
  status: 'idle',
  tasksCompleted: 0,
  tasksInProgress: 0,
  successRate: 0,
  cliTool: 'codex',
  runtimeKind: 'cli',
}

afterEach(() => {
  cleanup()
  useAgentsStore.setState(originalAgents, true)
  vi.unstubAllGlobals()
})

describe.each([{ supported: false }, { supported: true }])(
  'renderer supported=$supported',
  ({ supported }) => {
    test('prop_ui_state_workshop_map_keeps_agent_selection_with_or_without_webgl', () => {
      renderer.supported = supported
      vi.stubGlobal(
        'ResizeObserver',
        class {
          observe() {}
          disconnect() {}
        }
      )
      vi.stubGlobal(
        'requestAnimationFrame',
        vi.fn(() => 1)
      )
      vi.spyOn(console, 'warn').mockImplementation(() => undefined)
      vi.spyOn(console, 'error').mockImplementation(() => undefined)
      useAgentsStore.setState({ agents: [agent], selectedAgentId: null, loading: false })

      const view = render(
        <ErrorBoundary>
          <Workshop3DView />
        </ErrorBoundary>
      )
      expect(screen.queryByTestId('error-fallback')).toBeNull()
      expect(screen.getByTestId('workshop-3d-scene')).toBeInTheDocument()
      if (supported) {
        expect(screen.getByLabelText('Agent activity visual map')).toBeInTheDocument()
        expect(screen.queryByTestId('workshop-3d-webgl-unavailable')).toBeNull()
        expect(renderer.render).toHaveBeenCalled()
      } else {
        expect(screen.queryByTestId('workshop-3d-canvas')).toBeNull()
        expect(screen.getByTestId('workshop-3d-webgl-unavailable')).toHaveTextContent(
          /your agents are still listed here/i
        )
        expect(renderer.render).not.toHaveBeenCalled()
      }
      const choice = screen.getByRole('button', { name: /Planning fixture agent/ })
      expect(choice).toHaveAttribute('aria-pressed', 'false')
      fireEvent.click(choice)
      expect(choice).toHaveAttribute('aria-pressed', 'true')
      expect(screen.getByTestId('workshop-3d-selected-agent')).toHaveTextContent(agent.name)
      view.unmount()
      expect(renderer.dispose).toHaveBeenCalledTimes(supported ? 1 : 0)
    })
  }
)
