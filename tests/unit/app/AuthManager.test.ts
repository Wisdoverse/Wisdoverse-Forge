/**
 * @vitest-environment jsdom
 */

import { afterEach, describe, expect, it, vi } from 'vitest'

import { AuthManager } from '@app/shared/auth/AuthManager'
import { createAuthFetch } from '@app/shared/api/legacy/authFetch'

const LOGIN_NETWORK_FALLBACK =
  'Check your connection, then choose Sign in again. Forge could not connect.'
const REGISTER_NETWORK_FALLBACK =
  'Check your connection, then create the account again. Forge could not connect.'

function makeManager(): AuthManager {
  localStorage.clear()
  return new AuthManager('http://localhost:4003')
}

/**
 * Build a non-expired, structurally valid JWT string. `AuthManager` decodes the
 * payload without verifying the signature, so a base64url `header.payload.sig`
 * with a future `exp` is enough for `loadFromStorage` to accept it.
 */
function makeFakeJwt(): string {
  const b64url = (obj: unknown) =>
    btoa(JSON.stringify(obj)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '')
  const header = b64url({ alg: 'HS256', typ: 'JWT' })
  const payload = b64url({
    exp: Math.floor(Date.now() / 1000) + 3600,
    orgId: 'org-1',
    role: 'owner',
  })
  return `${header}.${payload}.sig`
}

/**
 * Seed a logged-in, NON-admin user into storage then construct a manager whose
 * `this.user` is populated (so `fetchMe` won't short-circuit on a missing user).
 */
function makeAuthedManager(): AuthManager {
  localStorage.clear()
  localStorage.setItem('af:auth:access', makeFakeJwt())
  localStorage.setItem(
    'af:auth:user',
    JSON.stringify({
      id: 'u1',
      email: 'dev@example.com',
      username: 'dev',
      role: 'owner',
      isAdmin: false,
    })
  )
  return new AuthManager('http://localhost:4003')
}

describe('AuthManager beginner-safe errors', () => {
  afterEach(() => {
    vi.restoreAllMocks()
    localStorage.clear()
  })

  function mockAuthFailure() {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue({
        json: vi.fn().mockResolvedValue({ ok: false }),
      })
    )
  }

  it('returns an actionable login message when Forge cannot connect', async () => {
    const manager = makeManager()
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new TypeError('Failed to fetch')))

    const result = await manager.login('dev@example.com', 'password')

    expect(result.error).toBe(LOGIN_NETWORK_FALLBACK)
    expect(result.error).not.toContain('try signing in')
    expect(result.error).not.toContain('Network error')
    manager.dispose()
  })

  it('returns an actionable login fallback when the server gives no message', async () => {
    const manager = makeManager()
    mockAuthFailure()

    const result = await manager.login('dev@example.com', 'password')

    expect(result.error).toBe(
      'Check your email and password, then choose Sign in again. Forge could not finish sign-in.'
    )
    expect(result.error).not.toContain('try signing in')
    expect(result.error).not.toContain('Login failed')
    manager.dispose()
  })

  it('returns an actionable registration message when Forge cannot connect', async () => {
    const manager = makeManager()
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new TypeError('Failed to fetch')))

    const result = await manager.register('dev@example.com', 'password')

    expect(result.error).toBe(REGISTER_NETWORK_FALLBACK)
    expect(result.error).not.toContain('Network error')
    manager.dispose()
  })

  it('returns an actionable registration fallback when the server gives no message', async () => {
    const manager = makeManager()
    mockAuthFailure()

    const result = await manager.register('dev@example.com', 'password')

    expect(result.error).toBe(
      'Check the account details, then create the account again. Forge could not finish account creation.'
    )
    expect(result.error).not.toContain('account setup')
    expect(result.error).not.toContain('Registration failed')
    manager.dispose()
  })

  it('sends the deployment setup token only in the registration body', async () => {
    const manager = makeManager()
    const fetchSpy = vi.fn().mockResolvedValue({
      json: vi.fn().mockResolvedValue({
        ok: false,
        error: 'SETUP_TOKEN_REQUIRED_OR_INVALID',
        message: 'The deployment setup token is required or invalid',
      }),
    })
    vi.stubGlobal('fetch', fetchSpy)

    const result = await manager.register(
      'dev@example.com',
      'LongPassword123!',
      'Dev',
      'a'.repeat(64)
    )

    expect(fetchSpy).toHaveBeenCalledOnce()
    const [url, init] = fetchSpy.mock.calls[0] as [string, RequestInit]
    expect(url).toBe('http://localhost:4003/auth/register')
    expect(url).not.toContain('setupToken')
    expect(url).not.toContain('a'.repeat(64))
    expect(JSON.parse(String(init.body))).toEqual({
      email: 'dev@example.com',
      password: 'LongPassword123!',
      username: 'Dev',
      setupToken: 'a'.repeat(64),
    })
    expect(localStorage).toHaveLength(0)
    expect(result.errorCode).toBe('SETUP_TOKEN_REQUIRED_OR_INVALID')
    manager.dispose()
  })

  it('throws actionable account-recovery fallbacks when the server gives no message', async () => {
    const manager = makeManager()
    mockAuthFailure()

    await expect(manager.exchangeAuthCode('code')).rejects.toThrow(
      'Start sign-in again from this page. Forge could not finish this sign-in link.'
    )
    await expect(manager.resendVerification('dev@example.com')).rejects.toThrow(
      'Check the email address, then send the verification email again. Forge could not finish sending it.'
    )
    await expect(manager.forgotPassword('dev@example.com')).rejects.toThrow(
      'Check the email address, then request the reset email again. Forge could not finish sending it.'
    )
    await expect(manager.resetPassword('token', 'new-password')).rejects.toThrow(
      'Check the password rules, then save the new password again. Forge could not finish password reset.'
    )
    manager.dispose()
  })
})

describe('AuthManager.fetchMe platform-admin hydration (#881)', () => {
  // fetchMe is the load-bearing source of the global `isAdmin` flag (the JWT
  // does NOT carry it). It must fail closed — leaving the user un-elevated and
  // returning null — on any non-happy path, and elevate ONLY on a strict
  // `data.isAdmin === true`. The `/admin` route guard reads the resulting cached
  // user, and the backend re-enforces the real gate, so a truthy-but-non-boolean
  // value must never grant admin access.
  afterEach(() => {
    vi.restoreAllMocks()
    localStorage.clear()
  })

  function mockMe(response: unknown, ok = true) {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue({
        ok,
        json: vi.fn().mockResolvedValue(response),
      })
    )
  }

  it('returns null and stays un-elevated when there is no access token', async () => {
    const manager = makeManager() // no token seeded
    const fetchSpy = vi.fn()
    vi.stubGlobal('fetch', fetchSpy)

    const result = await manager.fetchMe()

    expect(result).toBeNull()
    expect(fetchSpy).not.toHaveBeenCalled() // short-circuits before any request
    manager.dispose()
  })

  it('returns null and stays un-elevated when the response is not ok', async () => {
    const manager = makeAuthedManager()
    mockMe({ ok: true, isAdmin: true }, /* ok */ false)

    const result = await manager.fetchMe()

    expect(result).toBeNull()
    expect(manager.getUser()?.isAdmin).toBe(false)
    manager.dispose()
  })

  it('returns null and stays un-elevated when data.ok !== true', async () => {
    const manager = makeAuthedManager()
    mockMe({ ok: false, isAdmin: true })

    const result = await manager.fetchMe()

    expect(result).toBeNull()
    expect(manager.getUser()?.isAdmin).toBe(false)
    manager.dispose()
  })

  it('returns null and stays un-elevated when fetch throws', async () => {
    const manager = makeAuthedManager()
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new TypeError('Failed to fetch')))

    const result = await manager.fetchMe()

    expect(result).toBeNull()
    expect(manager.getUser()?.isAdmin).toBe(false)
    manager.dispose()
  })

  it('does NOT elevate on a truthy non-boolean isAdmin (server sends "true")', async () => {
    const manager = makeAuthedManager()
    mockMe({ ok: true, user_id: 'u1', org_id: 'org-1', role: 'owner', isAdmin: 'true' })

    const result = await manager.fetchMe()

    // The merge still succeeds, but isAdmin is normalized to a strict false.
    expect(result).not.toBeNull()
    expect(result?.isAdmin).toBe(false)
    expect(manager.getUser()?.isAdmin).toBe(false)
    manager.dispose()
  })

  it('elevates ONLY on a strict boolean isAdmin === true', async () => {
    const manager = makeAuthedManager()
    mockMe({ ok: true, user_id: 'u1', org_id: 'org-1', role: 'owner', isAdmin: true })

    const result = await manager.fetchMe()

    expect(result?.isAdmin).toBe(true)
    expect(manager.getUser()?.isAdmin).toBe(true)
    // Persists the elevated flag so the synchronous `/admin` route guard sees it.
    expect(JSON.parse(localStorage.getItem('af:auth:user') ?? '{}').isAdmin).toBe(true)
    manager.dispose()
  })
})

describe('AuthManager.refreshTokens failure handling (#1394)', () => {
  // The refresh route answers 401 only for a session that is no longer valid.
  // Anything else (5xx during a database outage, network error, timeout) must
  // keep the current tokens so a WebSocket-triggered refresh cannot log users out.
  afterEach(() => {
    vi.useRealTimers()
    vi.unstubAllGlobals()
    localStorage.clear()
  })

  const refreshCalls = (fetchSpy: ReturnType<typeof vi.fn>) =>
    fetchSpy.mock.calls.filter(([url]) => String(url).endsWith('/auth/refresh')).length
  const logoutCalls = (fetchSpy: ReturnType<typeof vi.fn>) =>
    fetchSpy.mock.calls.filter(([url]) => String(url).endsWith('/auth/logout')).length

  async function refreshWith(fetchSpy: ReturnType<typeof vi.fn>) {
    vi.useFakeTimers()
    vi.stubGlobal('fetch', fetchSpy)
    const manager = makeAuthedManager()
    const token = manager.getAccessToken()
    const result = manager.refreshTokens()
    await vi.advanceTimersByTimeAsync(2000) // the built-in retry delay
    const refreshed = await result
    manager.dispose()
    return { refreshed, token, manager }
  }

  it('logs out when the server rejects the session with 401', async () => {
    const fetchSpy = vi.fn().mockResolvedValue({
      status: 401,
      ok: false,
      json: vi.fn().mockResolvedValue({ ok: false }),
    })
    const { refreshed, manager } = await refreshWith(fetchSpy)

    expect(refreshed).toBe('rejected')
    expect(manager.getAccessToken()).toBeNull()
    expect(localStorage.getItem('af:auth:access')).toBeNull()
    expect(logoutCalls(fetchSpy)).toBe(1)
    expect(refreshCalls(fetchSpy)).toBe(1)
  })

  it('keeps the tokens and does not log out on a 500', async () => {
    const fetchSpy = vi.fn().mockResolvedValue({
      status: 500,
      ok: false,
      json: vi.fn().mockResolvedValue({ ok: false }),
    })
    const { refreshed, token, manager } = await refreshWith(fetchSpy)

    expect(refreshed).toBe('unavailable')
    expect(manager.getAccessToken()).toBe(token)
    expect(localStorage.getItem('af:auth:access')).toBe(token)
    expect(logoutCalls(fetchSpy)).toBe(0)
    expect(refreshCalls(fetchSpy)).toBe(2) // one call, two bounded attempts
  })

  it('keeps the tokens and does not log out on a network error', async () => {
    const fetchSpy = vi.fn().mockRejectedValue(new TypeError('Failed to fetch'))
    const { refreshed, token, manager } = await refreshWith(fetchSpy)

    expect(refreshed).toBe('unavailable')
    expect(manager.getAccessToken()).toBe(token)
    expect(localStorage.getItem('af:auth:access')).toBe(token)
    expect(logoutCalls(fetchSpy)).toBe(0)
  })

  it('times out a hanging refresh and keeps the session', async () => {
    // A fetch that never answers but honors abort, like a request to a hung server.
    const fetchSpy = vi.fn(
      (_url: string, init?: RequestInit) =>
        new Promise((_resolve, reject) => {
          init?.signal?.addEventListener('abort', () => reject(init.signal?.reason))
        })
    )
    vi.useFakeTimers()
    vi.stubGlobal('fetch', fetchSpy)
    const manager = makeAuthedManager()
    const token = manager.getAccessToken()
    let result: string | undefined
    void manager.refreshTokens().then((value) => {
      result = value
    })

    // Two attempts, each cut off by the 15 s timeout, with a <= 2 s retry delay.
    await vi.advanceTimersByTimeAsync(15_000 + 2_000 + 15_000)

    expect(result).toBe('unavailable')
    expect(manager.getAccessToken()).toBe(token)
    expect(logoutCalls(fetchSpy)).toBe(0)
    manager.dispose()
  })
})

describe('authFetch with a real AuthManager (#1394)', () => {
  afterEach(() => {
    vi.useRealTimers()
    vi.unstubAllGlobals()
    localStorage.clear()
  })

  // Wired as AuthProvider wires it: an expired session logs out.
  async function restCallWithRefreshStatus(refreshStatus: number) {
    vi.useFakeTimers()
    const fetchSpy = vi.fn(async (url: string) => {
      if (url.endsWith('/auth/refresh')) {
        return new Response(JSON.stringify({ ok: false }), { status: refreshStatus })
      }
      if (url.endsWith('/auth/logout')) return new Response(null, { status: 200 })
      return new Response(null, { status: 401 })
    })
    vi.stubGlobal('fetch', fetchSpy)
    const manager = makeAuthedManager()
    const token = manager.getAccessToken()
    const authFetch = createAuthFetch({
      authManager: manager,
      onAuthExpired: () => manager.logout(),
    })
    const response = authFetch('http://localhost:4003/api/v1/skills')
    await vi.advanceTimersByTimeAsync(2_000)
    const status = (await response).status
    manager.dispose()
    const urls = fetchSpy.mock.calls.map(([url]) => url)
    return {
      status,
      token,
      manager,
      logouts: urls.filter((url) => url.endsWith('/auth/logout')).length,
    }
  }

  it('keeps the session when the refresh after a REST 401 answers 500', async () => {
    const { status, token, manager, logouts } = await restCallWithRefreshStatus(500)

    expect(status).toBe(401) // the caller gets the original response
    expect(logouts).toBe(0) // the server never clears the refresh cookie
    expect(manager.getAccessToken()).toBe(token)
    expect(localStorage.getItem('af:auth:access')).toBe(token)
  })

  it('logs out when the refresh after a REST 401 answers 401', async () => {
    const { status, manager, logouts } = await restCallWithRefreshStatus(401)

    expect(status).toBe(401)
    expect(logouts).toBeGreaterThanOrEqual(1)
    expect(manager.getAccessToken()).toBeNull()
    expect(localStorage.getItem('af:auth:access')).toBeNull()
  })
})
