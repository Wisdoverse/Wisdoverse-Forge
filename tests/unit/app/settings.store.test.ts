import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, test, vi } from 'vitest'
import {
  SETTINGS_DEFAULT_SECTION,
  normalizeSettingsSection,
  useSettingsStore,
} from '@app/entities/settings'
import { initLegacyApis, resetLegacyApis } from '@app/shared/api/legacy'
import type { AuthManager } from '@app/shared/auth/AuthManager'

describe('settings store routing helpers', () => {
  test('normalizes canonical settings sections', () => {
    expect(normalizeSettingsSection('projects')).toBe('projects')
    expect(normalizeSettingsSection('runtime')).toBe('runtime')
    expect(normalizeSettingsSection(SETTINGS_DEFAULT_SECTION)).toBe('providers')
  })

  test('normalizes common settings URL aliases', () => {
    expect(normalizeSettingsSection('api-keys')).toBe('keys')
    expect(normalizeSettingsSection('profile')).toBe('account')
    expect(normalizeSettingsSection('git')).toBe('git-credentials')
    expect(normalizeSettingsSection('ssh')).toBe('ssh-keys')
    expect(normalizeSettingsSection('workspace')).toBe('resources')
  })

  test('rejects unknown settings sections', () => {
    expect(normalizeSettingsSection('missing-section')).toBeNull()
    expect(normalizeSettingsSection('')).toBeNull()
  })
})

describe('Settings action failures from browser requests', () => {
  const fetchMock = vi.fn<typeof fetch>()

  beforeAll(() => {
    initLegacyApis({ getAuthHeader: () => ({}) } as AuthManager)
  })

  beforeEach(() => {
    vi.stubGlobal('fetch', fetchMock.mockReset())
  })

  afterEach(() => {
    useSettingsStore.setState(useSettingsStore.getInitialState(), true)
    vi.unstubAllGlobals()
  })

  afterAll(() => {
    resetLegacyApis()
  })

  test('keeps an AI service after a plain-text removal failure', async () => {
    const row = {
      id: 'provider-1',
      provider: 'openai' as const,
      displayName: 'OpenAI',
      model: 'gpt-4o',
      priority: 1,
      isEnabled: true,
      isDefault: true,
    }
    useSettingsStore.setState({ providers: [row] })
    fetchMock.mockResolvedValueOnce(new Response('Service unavailable', { status: 503 }))

    expect(await useSettingsStore.getState().deleteProvider(row.id)).toBe(false)
    expect(fetchMock).toHaveBeenCalledExactlyOnceWith(
      '/api/v1/llm-providers/provider-1',
      expect.objectContaining({ method: 'DELETE' })
    )
    expect(useSettingsStore.getState()).toMatchObject({
      providers: [row],
      providersError:
        'Open Settings and AI services again, then delete the AI service again. Forge could not update Settings right now. If it still fails, ask an owner or admin to check Settings.',
    })
  })

  test('offers a wait and retry step when tool access key creation is throttled', async () => {
    fetchMock.mockResolvedValueOnce(
      Response.json({ error: { message: 'Too many requests' } }, { status: 429 })
    )

    expect(await useSettingsStore.getState().createApiKey('reporting job')).toBeNull()
    expect(fetchMock).toHaveBeenCalledExactlyOnceWith(
      '/api/v1/api-keys',
      expect.objectContaining({ method: 'POST', body: JSON.stringify({ name: 'reporting job' }) })
    )
    expect(useSettingsStore.getState()).toMatchObject({
      apiKeys: [],
      keysError: 'Wait a moment, then create the tool access key again. The Settings page is busy.',
    })
  })

  test('keeps invalid code website guidance on the save path', async () => {
    fetchMock.mockResolvedValueOnce(Response.json({ error: 'Invalid host' }, { status: 422 }))

    expect(
      await useSettingsStore.getState().saveGitCredential('github', 'test-token', 'not-a-host')
    ).toBe(false)
    expect(fetchMock).toHaveBeenCalledExactlyOnceWith(
      '/api/v1/git-credentials',
      expect.objectContaining({ method: 'POST' })
    )
    expect(useSettingsStore.getState()).toMatchObject({
      gitCredentials: [],
      gitCredentialsError:
        'Check the code website address. Leave it blank for github.com or gitlab.com, then save again.',
    })
  })

  test('guides users to the public key line after SSH key validation fails', async () => {
    fetchMock.mockResolvedValueOnce(
      Response.json({ error: { message: 'Invalid public key' } }, { status: 422 })
    )

    expect(
      await useSettingsStore
        .getState()
        .createSshKey('work laptop', 'ssh-ed25519 AAAA dev@example.com')
    ).toBe(false)
    expect(fetchMock).toHaveBeenCalledExactlyOnceWith(
      '/api/v1/ssh-keys',
      expect.objectContaining({ method: 'POST' })
    )
    expect(useSettingsStore.getState()).toMatchObject({
      sshKeys: [],
      sshKeysError: 'Paste the safe public key line from the .pub file, then save again.',
    })
  })
})
