import { describe, test, expect, afterEach, vi, beforeEach } from 'vitest'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { render, screen, cleanup, act } from '@testing-library/react'
import { useState, useEffect, type ReactNode } from 'react'
import { WebSocketProvider } from '@app/providers/WebSocketProvider'
import { useWebSocket } from '@app/shared/model/websocket.context'
import { AuthContext } from '@app/shared/model/auth.context'
import { AuthManager } from '@app/shared/auth/AuthManager'
import { CONTROL_FRAME_FIXTURES } from '@app/hooks/wsFrameCoverage'

function controlFixture(name: keyof typeof CONTROL_FRAME_FIXTURES): unknown {
  const directory =
    process.env.WS_PROTOCOL_FIXTURE_DIR ?? join(process.cwd(), 'tests/fixtures/ws-protocol')
  return JSON.parse(readFileSync(join(directory, name), 'utf8'))
}

afterEach(() => {
  cleanup()
  localStorage.clear()
  vi.unstubAllGlobals()
  vi.useRealTimers()
})

class MockWebSocket {
  static instances: MockWebSocket[] = []
  static OPEN = 1
  url: string
  readyState = 0
  onopen: (() => void) | null = null
  onclose: (() => void) | null = null
  onmessage: ((e: { data: string }) => void) | null = null
  onerror: (() => void) | null = null
  send = vi.fn()
  close = vi.fn(() => {
    this.readyState = 3
  })

  constructor(url: string) {
    this.url = url
    MockWebSocket.instances.push(this)
  }

  simulateOpen() {
    this.readyState = 1
    this.onopen?.()
  }

  simulateMessage(data: unknown) {
    this.onmessage?.({ data: JSON.stringify(data) })
  }

  simulateClose() {
    this.readyState = 3
    this.onclose?.()
  }
}

// Minimal AuthManager stub: the provider only uses `onAccessTokenChange` and
// `refreshTokens`. The
// returned `fireTokenChange` drives login/refresh/logout from the test.
function createMockAuthManager() {
  let tokenCb: ((token: string | null) => void) | null = null
  const refreshTokens = vi.fn(() => Promise.resolve(true))
  const am = {
    refreshTokens,
    onAccessTokenChange: (cb: (token: string | null) => void) => {
      tokenCb = cb
      return () => {
        tokenCb = null
      }
    },
  }
  return {
    authManager: am as unknown as AuthManager,
    refreshTokens,
    fireTokenChange: (token: string | null) => act(() => tokenCb?.(token)),
  }
}

function renderWithAuth(authManager: AuthManager, ui: ReactNode) {
  return render(
    <AuthContext.Provider
      value={{ authManager, user: null, isAuthenticated: true, isLoading: false }}
    >
      {ui}
    </AuthContext.Provider>
  )
}

beforeEach(() => {
  MockWebSocket.instances = []
  localStorage.setItem('af:auth:access', 'test-token')
  vi.stubGlobal('WebSocket', MockWebSocket)
})

function StatusDisplay() {
  const { status, subscribe, delivery } = useWebSocket()
  const [lastMsg, setLastMsg] = useState<string>('none')

  useEffect(() => {
    return subscribe((data) => {
      setLastMsg(JSON.stringify(data))
    })
  }, [subscribe])

  return (
    <div>
      <span data-testid="status">{status}</span>
      <span data-testid="delivery">{delivery.paused ? 'paused' : 'active'}</span>
      <span data-testid="recovery-version">{delivery.recoveryVersion}</span>
      <span data-testid="message">{lastMsg}</span>
    </div>
  )
}

describe('WebSocketProvider', () => {
  test('shows connecting status initially', () => {
    const { authManager } = createMockAuthManager()
    renderWithAuth(
      authManager,
      <WebSocketProvider url="ws://localhost:4003/ws">
        <StatusDisplay />
      </WebSocketProvider>
    )
    expect(screen.getByTestId('status').textContent).toBe('connecting')
    expect(MockWebSocket.instances).toHaveLength(1)
    expect(new URL(MockWebSocket.instances[0].url).searchParams.get('token')).toBe('test-token')
  })

  test('stays disconnected without an auth token', () => {
    localStorage.removeItem('af:auth:access')
    const { authManager } = createMockAuthManager()
    renderWithAuth(
      authManager,
      <WebSocketProvider url="ws://localhost:4003/ws">
        <StatusDisplay />
      </WebSocketProvider>
    )
    expect(screen.getByTestId('status').textContent).toBe('disconnected')
    expect(MockWebSocket.instances).toHaveLength(0)
  })

  test('shows connected after open', () => {
    const { authManager } = createMockAuthManager()
    renderWithAuth(
      authManager,
      <WebSocketProvider url="ws://localhost:4003/ws">
        <StatusDisplay />
      </WebSocketProvider>
    )
    act(() => {
      MockWebSocket.instances[0].simulateOpen()
    })
    expect(screen.getByTestId('status').textContent).toBe('connected')
  })

  test('receives messages', () => {
    const { authManager } = createMockAuthManager()
    renderWithAuth(
      authManager,
      <WebSocketProvider url="ws://localhost:4003/ws">
        <StatusDisplay />
      </WebSocketProvider>
    )
    act(() => {
      MockWebSocket.instances[0].simulateOpen()
      MockWebSocket.instances[0].simulateMessage({ type: 'task.progress', taskId: '1' })
    })
    expect(screen.getByTestId('message').textContent).toContain('task.progress')
  })

  test.each(['realtime_unavailable.json', 'realtime_disconnected.json'] as const)(
    'reports %s while the socket is open and waits for confirmed delivery',
    (fixture) => {
      const { authManager } = createMockAuthManager()
      renderWithAuth(
        authManager,
        <WebSocketProvider url="ws://localhost:4003/ws">
          <StatusDisplay />
        </WebSocketProvider>
      )
      const [socket] = MockWebSocket.instances
      act(() => socket.simulateOpen())
      act(() => socket.simulateMessage(controlFixture('realtime_ready.json')))
      expect(screen.getByTestId('recovery-version')).toHaveTextContent('0')

      act(() => socket.simulateMessage(controlFixture(fixture)))
      expect(screen.getByTestId('status')).toHaveTextContent('connected')
      expect(screen.getByTestId('delivery')).toHaveTextContent('paused')
      expect(screen.getByTestId('message')).toHaveTextContent('none')
      act(() => socket.simulateMessage({ type: 'terminal_output' }))
      expect(screen.getByTestId('message')).toHaveTextContent('terminal_output')
      expect(screen.getByTestId('delivery')).toHaveTextContent('paused')

      act(() => {
        socket.simulateMessage(controlFixture('realtime_ready.json'))
        socket.simulateMessage(controlFixture('realtime_ready.json'))
      })
      expect(screen.getByTestId('delivery')).toHaveTextContent('active')
      expect(screen.getByTestId('recovery-version')).toHaveTextContent('1')
      expect(MockWebSocket.instances).toHaveLength(1)
    }
  )

  test('socket reconnect alone does not clear the delivery outage', () => {
    vi.useFakeTimers()
    const { authManager } = createMockAuthManager()
    renderWithAuth(
      authManager,
      <WebSocketProvider url="ws://localhost:4003/ws" reconnectInterval={10}>
        <StatusDisplay />
      </WebSocketProvider>
    )
    act(() => {
      MockWebSocket.instances[0].simulateOpen()
      MockWebSocket.instances[0].simulateClose()
      vi.advanceTimersByTime(10)
      MockWebSocket.instances[1].simulateOpen()
    })
    expect(screen.getByTestId('status')).toHaveTextContent('connected')
    expect(screen.getByTestId('delivery')).toHaveTextContent('paused')
    act(() => MockWebSocket.instances[1].simulateMessage(controlFixture('realtime_ready.json')))
    expect(screen.getByTestId('delivery')).toHaveTextContent('active')
    expect(screen.getByTestId('recovery-version')).toHaveTextContent('1')
  })

  test('shows disconnected after close', () => {
    const { authManager } = createMockAuthManager()
    renderWithAuth(
      authManager,
      <WebSocketProvider url="ws://localhost:4003/ws">
        <StatusDisplay />
      </WebSocketProvider>
    )
    act(() => {
      MockWebSocket.instances[0].simulateOpen()
      MockWebSocket.instances[0].simulateClose()
    })
    expect(screen.getByTestId('status').textContent).toBe('disconnected')
  })

  // F070: auth reactivity on the live connection.
  test('logout closes the socket and does not reconnect', () => {
    const { authManager, fireTokenChange } = createMockAuthManager()
    renderWithAuth(
      authManager,
      <WebSocketProvider url="ws://localhost:4003/ws">
        <StatusDisplay />
      </WebSocketProvider>
    )
    act(() => MockWebSocket.instances[0].simulateOpen())
    const socket = MockWebSocket.instances[0]

    fireTokenChange(null)

    expect(socket.close).toHaveBeenCalled()
    expect(screen.getByTestId('status').textContent).toBe('disconnected')
    // No replacement socket — the prior session's connection is gone for good.
    expect(MockWebSocket.instances).toHaveLength(1)
  })

  test('a refreshed token reconnects with the new token', () => {
    const { authManager, fireTokenChange } = createMockAuthManager()
    renderWithAuth(
      authManager,
      <WebSocketProvider url="ws://localhost:4003/ws">
        <StatusDisplay />
      </WebSocketProvider>
    )
    act(() => MockWebSocket.instances[0].simulateOpen())
    const oldSocket = MockWebSocket.instances[0]

    // AuthManager has persisted the refreshed token before notifying listeners.
    localStorage.setItem('af:auth:access', 'new-token')
    fireTokenChange('new-token')

    expect(oldSocket.close).toHaveBeenCalled()
    expect(MockWebSocket.instances).toHaveLength(2)
    expect(new URL(MockWebSocket.instances[1].url).searchParams.get('token')).toBe('new-token')
  })

  // #1394: a refused upgrade may mean the token selects a lost team/project/
  // workspace; one refresh per token re-issues a narrower scope.
  test('a refused upgrade refreshes the token once', () => {
    vi.useFakeTimers()
    const { authManager, refreshTokens, fireTokenChange } = createMockAuthManager()
    renderWithAuth(
      authManager,
      <WebSocketProvider url="ws://localhost:4003/ws">
        <StatusDisplay />
      </WebSocketProvider>
    )
    // A server-closed live socket is an ordinary drop: no refresh.
    act(() => {
      MockWebSocket.instances[0].simulateOpen()
      MockWebSocket.instances[0].simulateClose()
    })
    expect(refreshTokens).not.toHaveBeenCalled()

    // The reconnect with the same token is refused before opening: refresh.
    act(() => vi.advanceTimersByTime(3000))
    act(() => MockWebSocket.instances[1].simulateClose())
    expect(refreshTokens).toHaveBeenCalledTimes(1)

    // Refused again with the same token: no second refresh.
    act(() => vi.advanceTimersByTime(6000))
    act(() => MockWebSocket.instances[2].simulateClose())
    expect(refreshTokens).toHaveBeenCalledTimes(1)

    // The refreshed token reconnects immediately.
    localStorage.setItem('af:auth:access', 'narrower-token')
    fireTokenChange('narrower-token')
    const latest = MockWebSocket.instances[MockWebSocket.instances.length - 1]
    expect(new URL(latest.url).searchParams.get('token')).toBe('narrower-token')
  })

  // #1394: a refused upgrade during a database outage (refresh answers 500)
  // makes one refresh call, keeps the session and does not loop.
  test('a refused upgrade during an outage refreshes once and does not log out', async () => {
    vi.useFakeTimers()
    const b64url = (obj: unknown) =>
      btoa(JSON.stringify(obj)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '')
    const token = `${b64url({ alg: 'HS256' })}.${b64url({ exp: Math.floor(Date.now() / 1000) + 3600 })}.sig`
    localStorage.setItem('af:auth:access', token)
    const fetchSpy = vi.fn().mockResolvedValue({
      status: 500,
      ok: false,
      json: vi.fn().mockResolvedValue({ ok: false }),
    })
    vi.stubGlobal('fetch', fetchSpy)
    const authManager = new AuthManager('http://localhost:4003')
    const refreshTokens = vi.spyOn(authManager, 'refreshTokens')
    renderWithAuth(
      authManager,
      <WebSocketProvider url="ws://localhost:4003/ws">
        <StatusDisplay />
      </WebSocketProvider>
    )

    // Every upgrade is refused (closed before opening) for ~9 s, inside the
    // 10 s refresh backoff a failed refresh schedules.
    act(() => MockWebSocket.instances[0].simulateClose())
    for (const wait of [3000, 6000]) {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(wait)
      })
      act(() => MockWebSocket.instances[MockWebSocket.instances.length - 1].simulateClose())
    }

    expect(refreshTokens).toHaveBeenCalledTimes(1)
    const urls = fetchSpy.mock.calls.map(([url]) => String(url))
    expect(urls.filter((url) => url.endsWith('/auth/refresh'))).toHaveLength(2) // two bounded attempts
    expect(urls.filter((url) => url.endsWith('/auth/logout'))).toHaveLength(0)
    expect(authManager.getAccessToken()).toBe(token)
    expect(localStorage.getItem('af:auth:access')).toBe(token)
    expect(MockWebSocket.instances).toHaveLength(3) // backoff, not a tight loop
    authManager.dispose()
  })

  test('an unchanged token does not rebuild the socket', () => {
    const { authManager, fireTokenChange } = createMockAuthManager()
    renderWithAuth(
      authManager,
      <WebSocketProvider url="ws://localhost:4003/ws">
        <StatusDisplay />
      </WebSocketProvider>
    )
    act(() => MockWebSocket.instances[0].simulateOpen())

    // e.g. a user-profile update persists without changing the access token.
    fireTokenChange('test-token')

    expect(MockWebSocket.instances).toHaveLength(1)
  })
})
