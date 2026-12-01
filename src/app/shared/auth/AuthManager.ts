/**
 * AuthManager - Token storage, refresh, and authentication state management
 *
 * Features:
 * - Dynamic JWT expiry calculation from server-returned expiresIn
 * - Multi-tab sync via storage events
 * - Remember Me support (longer refresh token)
 */

import type { MeResponse } from '@shared/types'
import { withJitter } from '@app/shared/lib/time'

/**
 * Outcome of a token refresh. `rejected`: the server says the session is no
 * longer valid and the user has been logged out. `unavailable`: the server
 * could not answer (network error, timeout, 5xx); the current tokens are kept
 * and a retry is scheduled, so callers must not log the user out.
 */
export type RefreshResult = 'refreshed' | 'rejected' | 'unavailable'

export interface AuthUser {
  id: string
  email: string
  username: string
  orgId?: string
  role?: string
  /**
   * GLOBAL platform-admin flag (`users.is_admin`). NOT in the JWT — it is
   * populated from `GET /me` (see `fetchMe`). The admin console is gated on
   * this, matching the backend platform-admin gate (#881), instead of the
   * self-assignable per-org `role`.
   */
  isAdmin?: boolean
}

export interface LoginResult {
  ok: boolean
  error?: string
  errorCode?: string
  user?: AuthUser
  tokens?: {
    accessToken: string
    expiresIn: number
  }
}

type AuthChangeCallback = (authenticated: boolean) => void
type AccessTokenChangeCallback = (accessToken: string | null) => void

/** A hung refresh request counts as a transient failure, not a stuck mutex. */
const REFRESH_TIMEOUT_MS = 15_000

const STORAGE_KEYS = {
  access: 'af:auth:access',
  user: 'af:auth:user',
  rememberMe: 'af:auth:rememberMe',
  /** @deprecated Refresh token now lives in an httpOnly cookie — key only used to clear legacy values. */
  legacyRefresh: 'af:auth:refresh',
} as const

const AUTH_LOGIN_NETWORK_ERROR =
  'Check your connection, then choose Sign in again. Forge could not connect.'
const AUTH_REGISTER_NETWORK_ERROR =
  'Check your connection, then create the account again. Forge could not connect.'
const AUTH_LOGIN_FALLBACK =
  'Check your email and password, then choose Sign in again. Forge could not finish sign-in.'
const AUTH_REGISTER_FALLBACK =
  'Check the account details, then create the account again. Forge could not finish account creation.'
const AUTH_SSO_EXCHANGE_FALLBACK =
  'Start sign-in again from this page. Forge could not finish this sign-in link.'
const AUTH_RESEND_VERIFICATION_FALLBACK =
  'Check the email address, then send the verification email again. Forge could not finish sending it.'
const AUTH_FORGOT_PASSWORD_FALLBACK =
  'Check the email address, then request the reset email again. Forge could not finish sending it.'
const AUTH_RESET_PASSWORD_FALLBACK =
  'Check the password rules, then save the new password again. Forge could not finish password reset.'

export class AuthManager {
  private accessToken: string | null = null
  private user: AuthUser | null = null
  private refreshTimer: ReturnType<typeof setTimeout> | null = null
  private callbacks: AuthChangeCallback[] = []
  private tokenListeners: AccessTokenChangeCallback[] = []
  private apiUrl: string
  private refreshPromise: Promise<RefreshResult> | null = null
  private onStorageChange: (e: StorageEvent) => void

  constructor(apiUrl: string) {
    this.apiUrl = apiUrl
    this.loadFromStorage()
    if (this.accessToken) {
      this.scheduleRefresh()
    }

    // Multi-tab sync: listen for storage changes from other tabs
    this.onStorageChange = (e: StorageEvent) => {
      if (e.key === STORAGE_KEYS.access) {
        if (e.newValue === null) {
          // Another tab logged out
          this.accessToken = null
          this.user = null
          this.clearRefreshTimer()
          this.notifyCallbacks()
          this.notifyTokenListeners()
        } else {
          // Another tab refreshed the token
          this.accessToken = e.newValue
          const userJson = localStorage.getItem(STORAGE_KEYS.user)
          this.user = userJson ? JSON.parse(userJson) : this.user
          this.scheduleRefresh()
          this.notifyTokenListeners()
        }
      } else if (e.key === STORAGE_KEYS.user && e.newValue !== null) {
        try {
          this.user = JSON.parse(e.newValue)
        } catch {
          /* ignore parse errors */
        }
      }
    }
    window.addEventListener('storage', this.onStorageChange)
  }

  dispose(): void {
    window.removeEventListener('storage', this.onStorageChange)
    this.clearRefreshTimer()
  }

  /** Decode JWT payload without verification (claims are already server-signed). */
  private parseJwtPayload(token: string): Record<string, unknown> | null {
    try {
      const parts = token.split('.')
      if (parts.length !== 3) return null
      const payload = atob(parts[1].replace(/-/g, '+').replace(/_/g, '/'))
      return JSON.parse(payload)
    } catch {
      return null
    }
  }

  /** Enrich user object with orgId/role from JWT when missing (backward compat). */
  private enrichUserFromToken(): void {
    if (!this.user || !this.accessToken) return
    const claims = this.parseJwtPayload(this.accessToken)
    if (!claims) return
    if (!this.user.orgId && typeof claims.orgId === 'string') {
      this.user.orgId = claims.orgId
    }
    if (!this.user.role && typeof claims.role === 'string') {
      this.user.role = claims.role
    }
  }

  private loadFromStorage(): void {
    try {
      // Evict legacy refresh token from localStorage — it now lives in an httpOnly cookie.
      localStorage.removeItem(STORAGE_KEYS.legacyRefresh)
      this.accessToken = localStorage.getItem(STORAGE_KEYS.access)
      const userJson = localStorage.getItem(STORAGE_KEYS.user)
      this.user = userJson ? JSON.parse(userJson) : null
      this.enrichUserFromToken()
      if (this.user) this.saveToStorage()
    } catch {
      this.clearStorage()
    }
  }

  private saveToStorage(): void {
    if (this.accessToken) {
      localStorage.setItem(STORAGE_KEYS.access, this.accessToken)
    } else {
      localStorage.removeItem(STORAGE_KEYS.access)
    }
    if (this.user) {
      localStorage.setItem(STORAGE_KEYS.user, JSON.stringify(this.user))
    } else {
      localStorage.removeItem(STORAGE_KEYS.user)
    }
    // Notify AFTER persisting so a listener that reads storage (the WebSocket
    // provider reconnects with the current token) sees the fresh value. A silent
    // token refresh goes through here, so this is the only signal of a new token
    // — `notifyCallbacks` (auth-state boolean) does NOT fire on refresh.
    this.notifyTokenListeners()
  }

  private clearStorage(): void {
    this.accessToken = null
    this.user = null
    localStorage.removeItem(STORAGE_KEYS.access)
    localStorage.removeItem(STORAGE_KEYS.user)
    localStorage.removeItem(STORAGE_KEYS.legacyRefresh)
    this.notifyTokenListeners()
  }

  /**
   * Subscribe to ACCESS-TOKEN changes (login, silent refresh, org-switch
   * `updateTokens`, logout). The callback receives the new token, or `null` when
   * the session is cleared. Returns an unsubscribe. Distinct from
   * [`onAuthChange`], which only fires on authenticated/unauthenticated
   * transitions and NOT on a silent refresh.
   */
  onAccessTokenChange(callback: AccessTokenChangeCallback): () => void {
    this.tokenListeners.push(callback)
    return () => {
      this.tokenListeners = this.tokenListeners.filter((cb) => cb !== callback)
    }
  }

  private notifyTokenListeners(): void {
    for (const cb of this.tokenListeners) cb(this.accessToken)
  }

  private clearRefreshTimer(): void {
    if (this.refreshTimer) {
      clearTimeout(this.refreshTimer)
      this.refreshTimer = null
    }
  }

  private notifyCallbacks(): void {
    const authenticated = this.isAuthenticated()
    for (const cb of this.callbacks) {
      cb(authenticated)
    }
  }

  private scheduleRefresh(expiresInSeconds?: number, jitter = false): void {
    this.clearRefreshTimer()
    const expiryMs = (expiresInSeconds ?? 900) * 1000
    const refreshMs = Math.max(expiryMs - 120_000, 10_000) // 2 min early, min 10s
    this.refreshTimer = setTimeout(
      () => this.refreshTokens(),
      jitter ? withJitter(refreshMs) : refreshMs
    )
  }

  async login(email: string, password: string, rememberMe?: boolean): Promise<LoginResult> {
    try {
      const res = await fetch(`${this.apiUrl}/auth/login`, {
        method: 'POST',
        credentials: 'include',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ email, password, rememberMe }),
      })
      const data = await res.json()
      if (!data.ok) {
        return {
          ok: false,
          error: data.message || data.error || AUTH_LOGIN_FALLBACK,
          errorCode: data.details?.code || data.error,
        }
      }
      this.accessToken = data.tokens.accessToken
      this.user = {
        id: data.user.id,
        email: data.user.email,
        username: data.user.username,
        orgId: data.user.orgId,
        role: data.user.role,
      }
      this.enrichUserFromToken()
      this.saveToStorage()
      if (rememberMe !== undefined) {
        localStorage.setItem(STORAGE_KEYS.rememberMe, JSON.stringify(rememberMe))
      }
      this.scheduleRefresh(data.tokens.expiresIn)
      this.notifyCallbacks()
      // Hydrate the global isAdmin flag (#881); persists + re-notifies on success.
      void this.fetchMe()
      return { ok: true, user: this.user }
    } catch {
      return { ok: false, error: AUTH_LOGIN_NETWORK_ERROR }
    }
  }

  async register(
    email: string,
    password: string,
    username?: string,
    setupToken?: string
  ): Promise<LoginResult> {
    try {
      const res = await fetch(`${this.apiUrl}/auth/register`, {
        method: 'POST',
        credentials: 'include',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ email, password, username, setupToken }),
      })
      const data = await res.json()
      if (!data.ok) {
        return {
          ok: false,
          error: data.message || data.error || AUTH_REGISTER_FALLBACK,
          errorCode: data.details?.code || data.error,
        }
      }
      // Check if tokens are present (dev mode) or email verification required
      if (data.tokens) {
        // Auto login (dev mode or SMTP disabled)
        this.accessToken = data.tokens.accessToken
        this.user = {
          id: data.user.id,
          email: data.user.email,
          username: data.user.username,
          orgId: data.user.orgId,
          role: data.user.role,
        }
        this.saveToStorage()
        this.scheduleRefresh(data.tokens.expiresIn)
        this.notifyCallbacks()
        // Hydrate the global isAdmin flag (#881); persists + re-notifies on success.
        void this.fetchMe()
        return { ok: true, user: this.user, tokens: data.tokens }
      } else {
        // Email verification required - return user data but no tokens
        return {
          ok: true,
          user: {
            id: data.user.id,
            email: data.user.email,
            username: data.user.username,
            orgId: data.user.orgId,
            role: data.user.role,
          },
        }
      }
    } catch {
      return { ok: false, error: AUTH_REGISTER_NETWORK_ERROR }
    }
  }

  async refreshTokens(): Promise<RefreshResult> {
    // Refresh token lives in an httpOnly cookie — the server reads it from the request.
    // Mutex: if a refresh is already in flight, share the same promise
    if (this.refreshPromise) return this.refreshPromise
    this.refreshPromise = this._doRefresh()
    try {
      return await this.refreshPromise
    } finally {
      this.refreshPromise = null
    }
  }

  private async _doRefresh(): Promise<RefreshResult> {
    const maxAttempts = 2
    for (let attempt = 0; attempt < maxAttempts; attempt++) {
      const timeout = new AbortController()
      const timer = setTimeout(() => timeout.abort(), REFRESH_TIMEOUT_MS)
      try {
        const res = await fetch(`${this.apiUrl}/auth/refresh`, {
          method: 'POST',
          credentials: 'include',
          signal: timeout.signal,
        })
        if (res.status === 401) {
          // The refresh route answers 401 only when the session is no longer valid.
          this.logout()
          return 'rejected'
        }
        // 5xx (e.g. database outage) or an unexpected body: keep the current
        // tokens and fall through to the retry/backoff below, never log out.
        const data = res.ok ? await res.json() : null
        if (!data?.ok) throw new Error(`refresh failed with HTTP ${res.status}`)
        this.accessToken = data.tokens.accessToken
        this.saveToStorage()
        this.scheduleRefresh(data.tokens.expiresIn)
        return 'refreshed'
      } catch {
        if (attempt < maxAttempts - 1) {
          await new Promise((r) => setTimeout(r, withJitter(2000)))
          continue
        }
        // Network error, timeout or 5xx after retries — don't logout (tokens may
        // still be valid). Schedule another refresh attempt so recovery is
        // automatic when the server is reachable again.
        this.scheduleRefresh(60, true) // retries in 5-10s (scheduleRefresh's floor, jittered)
        return 'unavailable'
      } finally {
        clearTimeout(timer)
      }
    }
    return 'unavailable'
  }

  logout(): void {
    this.clearRefreshTimer()
    // Fire and forget logout endpoint — server revokes the refresh token and clears the cookie.
    fetch(`${this.apiUrl}/auth/logout`, {
      method: 'POST',
      credentials: 'include',
      headers: this.accessToken ? { Authorization: `Bearer ${this.accessToken}` } : {},
    }).catch(() => undefined)
    this.clearStorage()
    this.notifyCallbacks()
  }

  getAccessToken(): string | null {
    return this.accessToken
  }

  getAuthHeader(): Record<string, string> {
    if (this.accessToken) {
      return { Authorization: `Bearer ${this.accessToken}` }
    }
    return {}
  }

  isAuthenticated(): boolean {
    if (!this.accessToken || !this.user) return false
    // Check if access token is expired (or will expire within 30s)
    // If expired but refresh token exists, consider unauthenticated
    // so the startup flow triggers a refresh or login
    if (this.isTokenExpired(this.accessToken, 30)) {
      return false
    }
    return true
  }

  private isTokenExpired(token: string, bufferSeconds = 0): boolean {
    try {
      const parts = token.split('.')
      if (parts.length !== 3) return true
      const payload = JSON.parse(atob(parts[1].replace(/-/g, '+').replace(/_/g, '/')))
      if (!payload.exp) return true
      return payload.exp * 1000 <= Date.now() + bufferSeconds * 1000
    } catch {
      return true
    }
  }

  getUser(): AuthUser | null {
    return this.user
  }

  /**
   * Refresh the cached user from `GET /me`, populating the GLOBAL `isAdmin`
   * flag. The JWT carries only the per-org `role`, not `is_admin`, so the admin
   * console can only be gated correctly once this has run (#881).
   *
   * Persists the merged user to localStorage (`af:auth:user`) so the `/admin`
   * route guard — which reads the stored user synchronously in `beforeLoad` —
   * sees `isAdmin`. Best-effort: a network failure leaves the existing user
   * untouched and returns `null` (the guard then fails closed). Notifies
   * auth-change listeners so React state (`AuthProvider`) re-renders with the
   * enriched user.
   */
  async fetchMe(): Promise<AuthUser | null> {
    if (!this.accessToken) return null
    try {
      const res = await fetch(`${this.apiUrl}/me`, {
        method: 'GET',
        credentials: 'include',
        headers: this.getAuthHeader(),
      })
      if (!res.ok) return null
      const data = (await res.json()) as Partial<MeResponse>
      if (data?.ok !== true) return null
      if (!this.user) return null
      this.user = {
        ...this.user,
        isAdmin: data.isAdmin === true,
        // Keep org/role in sync with the server's view when present.
        orgId: typeof data.org_id === 'string' ? data.org_id : this.user.orgId,
        role: typeof data.role === 'string' ? data.role : this.user.role,
      }
      this.saveToStorage()
      this.notifyCallbacks()
      return this.user
    } catch {
      return null
    }
  }

  getRememberMe(): boolean {
    try {
      return JSON.parse(localStorage.getItem(STORAGE_KEYS.rememberMe) ?? 'false')
    } catch {
      return false
    }
  }

  onAuthChange(callback: AuthChangeCallback): void {
    this.callbacks.push(callback)
  }

  /** Exchange SSO auth_code for tokens */
  async exchangeAuthCode(code: string): Promise<void> {
    const response = await fetch(`${this.apiUrl}/auth/sso/exchange`, {
      method: 'POST',
      credentials: 'include',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ code }),
    })
    const data = await response.json()
    if (!data.ok) throw new Error(data.message || AUTH_SSO_EXCHANGE_FALLBACK)
    this.accessToken = data.tokens.accessToken
    this.user = {
      id: data.user.id,
      email: data.user.email,
      username: data.user.username,
      orgId: data.user.orgId,
      role: data.user.role,
    }
    this.saveToStorage()
    this.scheduleRefresh(data.tokens.expiresIn)
    this.notifyCallbacks()
    // Hydrate the global isAdmin flag (#881); persists + re-notifies on success.
    void this.fetchMe()
  }

  /** Resend verification email */
  async resendVerification(email: string): Promise<void> {
    const response = await fetch(`${this.apiUrl}/auth/resend-verification`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ email }),
    })
    const data = await response.json()
    if (!data.ok) throw new Error(data.message || AUTH_RESEND_VERIFICATION_FALLBACK)
  }

  /** Request password reset */
  async forgotPassword(email: string): Promise<void> {
    const response = await fetch(`${this.apiUrl}/auth/forgot-password`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ email }),
    })
    const data = await response.json()
    if (!data.ok) throw new Error(data.message || AUTH_FORGOT_PASSWORD_FALLBACK)
  }

  /** Reset password with token */
  async resetPassword(token: string, newPassword: string): Promise<void> {
    const response = await fetch(`${this.apiUrl}/auth/reset-password`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ token, newPassword }),
    })
    const data = await response.json()
    if (!data.ok) throw new Error(data.message || AUTH_RESET_PASSWORD_FALLBACK)
  }

  /** Fetch available auth providers */
  async getProviders(): Promise<Array<{ name: string; displayName: string; icon?: string }>> {
    try {
      const response = await fetch(`${this.apiUrl}/auth/providers`)
      const data = await response.json()
      return data.ok ? data.providers : []
    } catch {
      return []
    }
  }

  /**
   * Store a new access token and update org context (used by org switch).
   * The matching refresh token is set server-side as an httpOnly cookie on the same response.
   */
  updateTokens(accessToken: string, expiresInSeconds?: number, orgId?: string): void {
    if (!accessToken) return
    this.accessToken = accessToken
    if (orgId && this.user) {
      this.user = { ...this.user, orgId }
    }
    this.saveToStorage()
    this.scheduleRefresh(expiresInSeconds)
  }

  /** Helper to store user (used by exchangeAuthCode) */
  private storeUser(user: AuthUser): void {
    this.user = user
    this.saveToStorage()
  }
}
