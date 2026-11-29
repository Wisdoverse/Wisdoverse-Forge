import { useEffect, useCallback, useState } from 'react'
import { useOnRealtimeRecovery } from '@app/shared/model/websocket.context'
import { useTranslation } from 'react-i18next'
import { Activity, AlertTriangle, ArrowRight, CheckCircle2, RefreshCw } from 'lucide-react'
import { cn } from '@app/shared/lib/utils'
import { formatRelativeTime } from '@app/shared/lib/time'
import { uiStyles } from '@app/shared/lib/uiStyles'
import { PreferenceGuideDisclosure, useSettingsStore } from '@app/entities/settings'
import { getAgentApi } from '@app/shared/api/legacy'
import { orchestrationApi, type ParticipantSummary } from '@app/shared/api/orchestration'
import type { CliAuthProxyProvider, CliAuthProxyStatusEntry } from '@app/entities/agent'
import type {
  RuntimeCliToolDetail,
  RuntimeSettings,
  RuntimeType,
  CliTool,
} from '@app/shared/api/legacy/settingsApi'
import { runtimeErrorMessage, runtimeSettingsErrorMessage } from './runtimeErrorMessages'

// ============================================================================
// Setting Row
// ============================================================================

interface SettingRowProps {
  label: string
  description?: string
  children: React.ReactNode
}

interface RuntimeChecklistItem {
  id: string
  title: string
  detail: string
  ready: boolean
  action?: 'refresh' | 'connect'
  actionLabel?: string
  provider?: string
}

type RuntimeSectionFocus = 'overview' | 'sign-ins'

const RUNTIME_SETTINGS_LOAD_GUIDANCE =
  'Open Settings, then open Where agents work. If it still does not load, ask an owner or admin to check Where agents work in Settings.'
const AGENT_READY_CHECK_GUIDANCE =
  'Open Agents and make sure one agent shows Ready, then choose Check again.'

function SettingRow({ label, description, children }: SettingRowProps) {
  return (
    <div
      className={cn(
        'flex flex-col gap-3 px-4 py-3 sm:flex-row sm:items-center sm:justify-between sm:gap-4',
        uiStyles.row
      )}
    >
      <div className="min-w-0">
        <span className="text-ui-body font-medium text-foreground-light dark:text-foreground-dark">
          {label}
        </span>
        {description && (
          <p className="mt-0.5 text-ui-caption text-secondary-light dark:text-secondary-dark">
            {description}
          </p>
        )}
      </div>
      <div className="w-full sm:w-auto sm:shrink-0">{children}</div>
    </div>
  )
}

// ============================================================================
// RuntimeSection
// ============================================================================

export function RuntimeSection({ focus = 'overview' }: { focus?: RuntimeSectionFocus } = {}) {
  const { t } = useTranslation()
  const {
    runtimeSettings,
    runtimeLoading,
    runtimeError,
    loadRuntimeSettings,
    updateRuntimeSettings,
  } = useSettingsStore()
  const [saving, setSaving] = useState(false)
  const [cliStatuses, setCliStatuses] = useState<CliAuthProxyStatusEntry[]>([])
  const [cliStatusLoading, setCliStatusLoading] = useState(false)
  const [cliStatusError, setCliStatusError] = useState<string | null>(null)
  const [openingProvider, setOpeningProvider] = useState<string | null>(null)
  const [participants, setParticipants] = useState<ParticipantSummary[]>([])
  const [participantsError, setParticipantsError] = useState<string | null>(null)

  const loadCliAuthStatus = useCallback(async () => {
    setCliStatusLoading(true)
    setCliStatusError(null)
    try {
      const [statusResponse, providersResponse] = await Promise.all([
        getAgentApi().getCliAuthProxyStatus(),
        getAgentApi().getCliAuthProxyProviders(),
      ])
      const statuses = statusResponse.ok ? statusResponse.statuses : []
      const providers = providersResponse.ok ? providersResponse.providers : []
      setCliStatuses(mergeCliAuthProxyStatuses(providers, statuses))
      if (!statusResponse.ok) {
        setCliStatusError(runtimeErrorMessage('loadCliSignIn', statusResponse))
      } else if (!providersResponse.ok && statuses.length === 0) {
        setCliStatusError(runtimeErrorMessage('loadCliSignIn', providersResponse))
      }
    } catch (err) {
      setCliStatuses([])
      setCliStatusError(runtimeErrorMessage('loadCliSignIn', err))
    } finally {
      setCliStatusLoading(false)
    }
  }, [])

  const loadParticipants = useCallback(async () => {
    setParticipantsError(null)
    try {
      setParticipants(await orchestrationApi.getParticipants('all'))
    } catch (err) {
      setParticipants([])
      setParticipantsError(runtimeErrorMessage('loadAgentSignals', err))
    }
  }, [])

  const refreshRuntimeSignals = useCallback(async () => {
    await Promise.allSettled([loadCliAuthStatus(), loadParticipants()])
  }, [loadCliAuthStatus, loadParticipants])
  useOnRealtimeRecovery(() => void refreshRuntimeSignals())

  useEffect(() => {
    void loadRuntimeSettings()
    void refreshRuntimeSignals()
  }, [loadRuntimeSettings, refreshRuntimeSignals])

  async function handleRuntimeChange(value: RuntimeType) {
    if (!runtimeSettings) return
    setSaving(true)
    await updateRuntimeSettings({ defaultRuntime: value })
    setSaving(false)
  }

  async function handleCliToolChange(value: CliTool) {
    if (!runtimeSettings) return
    setSaving(true)
    await updateRuntimeSettings({ defaultCliTool: value })
    setSaving(false)
  }

  const runtimeLabel = (rt: RuntimeType | string): string =>
    t(`settings.runtime.runtimeLabels.${rt}`, { defaultValue: fallbackRuntimeLabel(rt) })
  const cliToolLabel = (tool: CliTool | string): string =>
    t(`settings.runtime.cliToolLabels.${tool}`, { defaultValue: fallbackCliToolLabel(tool) })
  const cliToolDetails = runtimeSettings?.cliToolDetails ?? []
  const readyToolCount = cliToolDetails.filter(isImageReady).length
  const connectedCredentialCount = cliStatuses.filter((status) => status.connected).length
  const disconnectedCredentials = cliStatuses.filter((status) => !status.connected)
  const latestHeartbeat = latestParticipantHeartbeat(participants)
  const checklistItems = runtimeLaunchChecklistItems(
    runtimeSettings,
    cliStatuses,
    cliStatusError,
    participantsError,
    latestHeartbeat,
    runtimeLabel,
    cliToolLabel
  )
  const checklistReadyCount = checklistItems.filter((item) => item.ready).length
  const setupReady = checklistItems.length > 0 && checklistReadyCount === checklistItems.length
  const nextChecklistItem = checklistItems.find((item) => !item.ready) ?? null
  const sectionTitle = focus === 'sign-ins' ? 'Sign in to code tools' : t('settings.runtime.title')
  const sectionDescription =
    focus === 'sign-ins'
      ? 'Sign in to Codex or another tool before agents work on project files.'
      : t('settings.runtime.description')
  const codexSignInStatus = cliStatuses.find((status) => status.cliTool === 'codex') ?? null
  const codexSignInLabel = codexSignInStatus?.displayName ?? 'Codex'
  const codexSignInInstruction = codexSignInStatus
    ? `For Codex, choose Sign in to ${codexSignInLabel}, finish the browser login, then return here and choose Check again.`
    : 'Choose Check again to load the sign-in options. When Codex appears, choose its Sign in button, finish the browser login, then return here and choose Check again.'

  async function connectCliProvider(provider: string) {
    const label = cliSignInDisplayName(cliStatuses, provider)
    setOpeningProvider(provider)
    setCliStatusError(null)
    try {
      const result = await getAgentApi().startCliAuthProxyLogin(provider)
      if (!result.ok || !result.url) {
        setCliStatusError(runtimeErrorMessage('startCliSignIn', result))
        return
      }
      const popup = window.open(result.url, '_blank', 'noopener,noreferrer')
      if (!popup) {
        setCliStatusError(
          `Allow pop-ups for this site, then choose Sign in to ${label} again. The ${label} browser sign-in page did not open.`
        )
      }
    } catch (err) {
      setCliStatusError(runtimeErrorMessage('startCliSignIn', err))
    } finally {
      setOpeningProvider(null)
    }
  }

  function handleChecklistAction(item: RuntimeChecklistItem) {
    if (item.action === 'refresh') {
      void refreshRuntimeSignals()
      return
    }
    if (item.action === 'connect' && item.provider) {
      void connectCliProvider(item.provider)
    }
  }

  return (
    <div>
      {/* Section header */}
      <div className={uiStyles.sectionHeader}>
        <div>
          <h2 className={uiStyles.sectionTitle}>{sectionTitle}</h2>
          <p className={uiStyles.sectionDescription}>{sectionDescription}</p>
        </div>
        {saving && (
          <span className="text-ui-caption text-secondary-light dark:text-secondary-dark">
            {t('settings.runtime.saving')}
          </span>
        )}
      </div>

      {/* Error */}
      {runtimeError && (
        <div role="alert" aria-live="polite" className={uiStyles.error}>
          {runtimeSettingsErrorMessage(runtimeError)}
        </div>
      )}
      {cliStatusError && (
        <div role="alert" aria-live="polite" className={uiStyles.error}>
          {cliStatusError}
        </div>
      )}
      {participantsError && (
        <div role="alert" aria-live="polite" className={uiStyles.error}>
          {participantsError}
        </div>
      )}

      {focus === 'sign-ins' && (
        <div data-testid="runtime-sign-in-entry" className="mb-4">
          <PreferenceGuideDisclosure
            guideKey="settings-code-tool-sign-in-help"
            icon={<Activity />}
            title="Start here when Codex asks you to sign in"
          >
            <p>
              Use this page when Codex or another code tool asks you to sign in.{' '}
              {codexSignInInstruction}
            </p>
            <p className="mt-2 text-ui-caption">
              If the Codex sign-in option does not appear, choose Check again. If it still does not
              appear, ask an owner or admin to check Codex sign-in in Settings.
            </p>
          </PreferenceGuideDisclosure>
        </div>
      )}

      <section
        data-testid="runtime-readiness"
        className="mb-4 border-y border-black/[0.06] bg-transparent py-4 dark:border-white/[0.08]"
      >
        <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              {setupReady ? (
                <CheckCircle2 size={17} strokeWidth={2.25} className="text-apple-green" />
              ) : (
                <AlertTriangle size={17} strokeWidth={2.25} className="text-apple-orange" />
              )}
              <h3 className={uiStyles.sectionTitle}>
                {setupReady ? 'Where agents work is ready' : 'Finish where agents work'}
              </h3>
            </div>
            <p className="mt-1 text-ui-body text-secondary-light dark:text-secondary-dark">
              {runtimeSettings
                ? runtimeReadinessSummary(
                    runtimeSettings,
                    connectedCredentialCount,
                    cliStatuses.length,
                    participants.length
                  )
                : RUNTIME_SETTINGS_LOAD_GUIDANCE}
            </p>
          </div>
          <button
            type="button"
            onClick={() => void refreshRuntimeSignals()}
            disabled={cliStatusLoading}
            className={cn(uiStyles.secondaryButton, 'shrink-0')}
          >
            <RefreshCw
              size={14}
              strokeWidth={2}
              className={cn(cliStatusLoading && 'animate-spin')}
              aria-hidden="true"
            />
            <span>{cliStatusLoading ? 'Checking now' : 'Check again'}</span>
          </button>
        </div>

        <div className="mt-4 grid gap-3 md:grid-cols-4">
          <RuntimeReadinessMetric
            label="Where project files open"
            value={
              runtimeSettings
                ? runtimeLabel(runtimeSettings.defaultRuntime)
                : 'Load setup to choose where project files open'
            }
            ready={Boolean(
              runtimeSettings?.availableRuntimes.includes(runtimeSettings.defaultRuntime)
            )}
          />
          <RuntimeReadinessMetric
            label="Work tools"
            value={
              cliToolDetails.length > 0
                ? `${readyToolCount}/${cliToolDetails.length} work tools ready`
                : 'Check again after tools finish. If this stays here, ask an owner to finish adding the tools.'
            }
            ready={cliToolDetails.length > 0 && readyToolCount === cliToolDetails.length}
          />
          <RuntimeReadinessMetric
            label="Last agent online"
            value={
              latestHeartbeat ? formatRelativeTime(latestHeartbeat) : AGENT_READY_CHECK_GUIDANCE
            }
            ready={Boolean(latestHeartbeat)}
          />
          <RuntimeReadinessMetric
            label="Code tool sign-ins"
            value={
              cliStatuses.length > 0
                ? `${connectedCredentialCount}/${cliStatuses.length} signed in`
                : 'No extra sign-ins needed'
            }
            ready={cliStatuses.length === 0 || disconnectedCredentials.length === 0}
          />
        </div>

        {cliStatuses.length > 0 && (
          <div className="mt-4 space-y-2" data-testid="runtime-credential-statuses">
            {cliStatuses.map((status) => (
              <CredentialStatusRow
                key={status.provider}
                status={status}
                opening={openingProvider === status.provider}
                cliToolLabel={cliToolLabel}
                onConnect={() => void connectCliProvider(status.provider)}
              />
            ))}
          </div>
        )}

        {cliToolDetails.length > 0 && (
          <div className="mt-4 space-y-2" data-testid="runtime-cli-versions">
            <div className="flex items-center justify-between gap-2">
              <p className="text-ui-caption font-medium text-secondary-light dark:text-secondary-dark">
                Work tools
              </p>
              <p className="text-ui-caption text-secondary-light dark:text-secondary-dark">
                {readyToolCount} work tool{readyToolCount === 1 ? '' : 's'} ready
              </p>
            </div>
            {cliToolDetails.map((detail) => (
              <div
                key={detail.cliTool}
                className="grid gap-2 rounded-card bg-black/[0.03] px-3 py-2 text-ui-caption dark:bg-white/[0.04] sm:grid-cols-[minmax(0,0.8fr)_minmax(0,1.2fr)_auto]"
              >
                <div className="min-w-0">
                  <span className="block font-medium text-foreground-light dark:text-foreground-dark">
                    {cliToolLabel(detail.cliTool)}
                  </span>
                  <span className="block truncate text-secondary-light dark:text-secondary-dark">
                    {detail.imagePresent
                      ? (detail.version ?? 'Version not shown yet')
                      : 'Install this work tool'}
                  </span>
                  {detail.imagePresent && (detail.imageDigest || detail.imageId) && (
                    <span className="block font-mono text-[11px] text-secondary-light dark:text-secondary-dark">
                      <span className="sr-only">Image {detail.imageDigest ?? detail.imageId}</span>
                      <span aria-hidden="true" className="block truncate">
                        Image {shortImageIdentity(detail.imageDigest ?? detail.imageId ?? '')}
                      </span>
                    </span>
                  )}
                </div>
                <span className="min-w-0 truncate text-secondary-light dark:text-secondary-dark">
                  {isImageReady(detail)
                    ? 'Trusted and ready'
                    : detail.imagePresent
                      ? (detail.imageError ?? 'Image verification needed')
                      : 'Install this tool'}
                </span>
                <span className="inline-flex h-fit items-center gap-1.5 text-ui-caption font-medium text-secondary-light dark:text-secondary-dark">
                  <span
                    className={cn(
                      'h-1.5 w-1.5 shrink-0 rounded-full',
                      isImageReady(detail) ? 'bg-apple-green' : 'bg-apple-orange'
                    )}
                  />
                  {imageTrustLabel(detail)}
                </span>
              </div>
            ))}
          </div>
        )}

        <RuntimeNextStepPanel
          item={nextChecklistItem}
          allReady={checklistItems.length > 0 && checklistReadyCount === checklistItems.length}
          busy={
            nextChecklistItem?.action === 'refresh'
              ? cliStatusLoading
              : openingProvider === nextChecklistItem?.provider
          }
          onAction={() => {
            if (nextChecklistItem) handleChecklistAction(nextChecklistItem)
          }}
        />

        <div
          data-testid="runtime-launch-checklist"
          className="mt-4 rounded-card border border-black/[0.06] bg-black/[0.02] p-3 dark:border-white/[0.08] dark:bg-white/[0.03]"
        >
          <div className="flex flex-col gap-2 sm:flex-row sm:items-start sm:justify-between">
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <Activity
                  size={14}
                  strokeWidth={2}
                  className="text-apple-blue"
                  aria-hidden="true"
                />
                <h4 className="text-ui-body font-semibold text-foreground-light dark:text-foreground-dark">
                  Before sending Tasks that change project files
                </h4>
              </div>
              <p className="mt-1 text-ui-caption text-secondary-light dark:text-secondary-dark">
                Make these ready before giving agents Tasks that change project files, run checks,
                or show live progress.
              </p>
            </div>
            <span className="shrink-0 rounded-button bg-white px-2 py-0.5 text-ui-caption font-medium tabular-nums text-secondary-light dark:bg-white/[0.06] dark:text-secondary-dark">
              {checklistReadyCount}/{checklistItems.length} ready
            </span>
          </div>
          <div className="mt-3 grid gap-2 lg:grid-cols-2">
            {checklistItems.map((item) => (
              <RuntimeChecklistRow
                key={item.id}
                item={item}
                busy={
                  item.action === 'refresh' ? cliStatusLoading : openingProvider === item.provider
                }
                onAction={() => handleChecklistAction(item)}
              />
            ))}
          </div>
        </div>
      </section>

      {/* Settings card */}
      <div className="border-y border-black/[0.06] bg-transparent dark:border-white/[0.08]">
        {runtimeLoading && !runtimeSettings ? (
          <div className="px-4 py-6 text-center text-ui-body text-secondary-light dark:text-secondary-dark">
            {t('settings.runtime.loading')}
          </div>
        ) : !runtimeSettings ? (
          <div className="px-4 py-6 text-center">
            <p className="text-ui-body text-secondary-light dark:text-secondary-dark">
              {t('settings.runtime.couldNotLoad')}
            </p>
          </div>
        ) : (
          <>
            {/* Default place for project changes */}
            <SettingRow
              label={t('settings.runtime.defaultRuntimeLabel')}
              description={t('settings.runtime.defaultRuntimeDescription')}
            >
              <select
                value={runtimeSettings.defaultRuntime}
                onChange={(e) => handleRuntimeChange(e.target.value as RuntimeType)}
                disabled={saving}
                className={cn(uiStyles.select, 'disabled:opacity-50')}
              >
                {runtimeSettings.availableRuntimes.map((rt) => (
                  <option key={rt} value={rt}>
                    {runtimeLabel(rt)}
                  </option>
                ))}
              </select>
            </SettingRow>

            {/* Default local work tool */}
            <SettingRow
              label={t('settings.runtime.defaultContainerCliLabel')}
              description={t('settings.runtime.defaultContainerCliDescription')}
            >
              <select
                value={runtimeSettings.defaultCliTool}
                onChange={(e) => handleCliToolChange(e.target.value as CliTool)}
                disabled={saving}
                className={cn(uiStyles.select, 'disabled:opacity-50')}
              >
                {runtimeSettings.availableCliTools.map((tool) => (
                  <option key={tool} value={tool}>
                    {cliToolLabel(tool)}
                  </option>
                ))}
              </select>
            </SettingRow>

            {/* Read-only: places where agents can work */}
            <SettingRow
              label={t('settings.runtime.availableRuntimesLabel')}
              description={t('settings.runtime.availableRuntimesDescription')}
            >
              <div className="flex flex-wrap justify-end gap-1.5">
                {runtimeSettings.availableRuntimes.map((rt) => (
                  <span key={rt} className={uiStyles.badge}>
                    {runtimeLabel(rt)}
                  </span>
                ))}
              </div>
            </SettingRow>

            {/* Read-only: available work tools */}
            <SettingRow
              label={t('settings.runtime.availableContainerClisLabel')}
              description={t('settings.runtime.availableContainerClisDescription')}
            >
              <div className="flex flex-wrap justify-end gap-1.5">
                {runtimeSettings.availableCliTools.map((tool) => (
                  <span key={tool} className={uiStyles.badge}>
                    {cliToolLabel(tool)}
                  </span>
                ))}
              </div>
            </SettingRow>
          </>
        )}
      </div>
    </div>
  )
}

function mergeCliAuthProxyStatuses(
  providers: CliAuthProxyProvider[],
  statuses: CliAuthProxyStatusEntry[]
): CliAuthProxyStatusEntry[] {
  const byProvider = new Map(statuses.map((status) => [status.provider, status]))
  for (const provider of providers) {
    if (byProvider.has(provider.name)) continue
    byProvider.set(provider.name, {
      provider: provider.name,
      displayName: provider.displayName,
      cliTool: provider.cliTool,
      connected: false,
    })
  }
  return Array.from(byProvider.values())
}

function cliSignInDisplayName(statuses: CliAuthProxyStatusEntry[], provider: string): string {
  return statuses.find((status) => status.provider === provider)?.displayName ?? provider
}

function RuntimeNextStepPanel({
  item,
  allReady,
  busy,
  onAction,
}: {
  item: RuntimeChecklistItem | null
  allReady: boolean
  busy: boolean
  onAction: () => void
}) {
  const busyLabel = item?.action === 'refresh' ? 'Checking' : 'Opening'

  return (
    <div data-testid="runtime-next-step" className="mt-4">
      <PreferenceGuideDisclosure
        guideKey="settings-runtime-next-step"
        icon={allReady ? <CheckCircle2 /> : <AlertTriangle />}
        title={allReady ? 'Ready' : 'Next step'}
      >
        <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
          <div className="min-w-0">
            <h3 className="text-ui-section font-semibold text-foreground-light dark:text-foreground-dark">
              {allReady ? 'Ready to give agents work' : item?.title}
            </h3>
            <p className="mt-1 text-ui-body text-secondary-light dark:text-secondary-dark">
              {allReady
                ? 'Where project files open, work tools, sign-ins, and online status are ready.'
                : item?.detail}
            </p>
            <p className="mt-2 text-ui-caption text-secondary-light dark:text-secondary-dark">
              What success looks like:{' '}
              {allReady
                ? 'Open Agents, create or select an agent, then send a task from Tasks.'
                : 'This item changes to Ready.'}
            </p>
          </div>
          {!allReady && item?.action && item.actionLabel && (
            <button
              type="button"
              onClick={onAction}
              disabled={busy}
              className={cn(uiStyles.secondaryButton, 'w-full sm:w-auto sm:shrink-0')}
            >
              <span>{busy ? busyLabel : item.actionLabel}</span>
              <ArrowRight size={13} strokeWidth={2} aria-hidden="true" />
            </button>
          )}
        </div>
      </PreferenceGuideDisclosure>
    </div>
  )
}

function RuntimeChecklistRow({
  item,
  busy,
  onAction,
}: {
  item: RuntimeChecklistItem
  busy: boolean
  onAction: () => void
}) {
  const busyLabel = item.action === 'refresh' ? 'Checking' : 'Opening'

  return (
    <div
      className={cn(
        'flex min-w-0 flex-col gap-3 rounded-card border border-black/[0.08] bg-white px-3 py-2 dark:border-white/[0.1] dark:bg-surface-dark sm:flex-row sm:items-center sm:justify-between'
      )}
    >
      <div className="flex min-w-0 items-start gap-2">
        {item.ready ? (
          <CheckCircle2
            size={15}
            strokeWidth={2.25}
            className="mt-0.5 shrink-0 text-apple-green"
            aria-hidden="true"
          />
        ) : (
          <AlertTriangle
            size={15}
            strokeWidth={2.25}
            className="mt-0.5 shrink-0 text-apple-orange"
            aria-hidden="true"
          />
        )}
        <div className="min-w-0">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <p className="font-medium text-ui-caption text-foreground-light dark:text-foreground-dark">
              {item.title}
            </p>
            <span className="inline-flex items-center gap-1.5 text-ui-caption font-medium text-secondary-light dark:text-secondary-dark">
              <span
                className={cn(
                  'h-1.5 w-1.5 shrink-0 rounded-full',
                  item.ready ? 'bg-apple-green' : 'bg-apple-orange'
                )}
              />
              {item.ready ? 'Ready' : 'Check before use'}
            </span>
          </div>
          <p className="mt-1 text-ui-caption leading-relaxed text-secondary-light dark:text-secondary-dark">
            {item.detail}
          </p>
        </div>
      </div>
      {item.action && item.actionLabel && (
        <button
          type="button"
          onClick={onAction}
          disabled={busy}
          className={cn(uiStyles.secondaryButton, 'h-8 w-full px-2.5 sm:w-auto sm:shrink-0')}
        >
          <span>{busy ? busyLabel : item.actionLabel}</span>
          <ArrowRight size={13} strokeWidth={2} aria-hidden="true" />
        </button>
      )}
    </div>
  )
}

function RuntimeReadinessMetric({
  label,
  value,
  ready,
}: {
  label: string
  value: string
  ready: boolean
}) {
  return (
    <div className="rounded-card border border-black/[0.06] px-3 py-2 dark:border-white/[0.08]">
      <div className="flex items-center gap-2">
        <span
          className={cn('h-2 w-2 rounded-full', ready ? 'bg-apple-green' : 'bg-apple-orange')}
        />
        <span className="text-ui-caption font-medium text-secondary-light dark:text-secondary-dark">
          {label}
        </span>
      </div>
      <p className="mt-1 line-clamp-2 text-ui-body font-medium text-foreground-light dark:text-foreground-dark">
        {value}
      </p>
    </div>
  )
}

function CredentialStatusRow({
  status,
  opening,
  cliToolLabel,
  onConnect,
}: {
  status: CliAuthProxyStatusEntry
  opening: boolean
  cliToolLabel: (tool: string) => string
  onConnect: () => void
}) {
  const detail = status.connected
    ? status.lastRefresh
      ? `Last checked ${formatRelativeTime(status.lastRefresh)}`
      : 'Work tool signed in'
    : `Choose Sign in to ${status.displayName}. The browser login page opens, then return here and choose Check again.`
  const actionLabel = opening ? `Opening ${status.displayName}` : `Sign in to ${status.displayName}`

  return (
    <div className="flex flex-col gap-2 rounded-card bg-black/[0.03] px-3 py-2 dark:bg-white/[0.04] sm:flex-row sm:items-center sm:justify-between">
      <div className="min-w-0">
        <div className="flex min-w-0 items-center gap-2">
          <span
            className={cn(
              'h-2 w-2 rounded-full',
              status.connected ? 'bg-apple-green' : 'bg-apple-orange'
            )}
          />
          <span className="truncate text-ui-body font-medium text-foreground-light dark:text-foreground-dark">
            {status.displayName}
          </span>
          <span className={cn(uiStyles.chip, 'shrink-0')}>{cliToolLabel(status.cliTool)}</span>
        </div>
        <p className="mt-0.5 text-ui-caption text-secondary-light dark:text-secondary-dark">
          {detail}
        </p>
      </div>
      {!status.connected && (
        <button
          type="button"
          onClick={onConnect}
          disabled={opening}
          title={`Open the ${status.displayName} browser login page`}
          className={cn(
            uiStyles.secondaryButton,
            'h-auto min-h-8 w-full whitespace-normal py-1.5 text-center leading-tight sm:w-auto sm:shrink-0 sm:whitespace-nowrap'
          )}
        >
          {actionLabel}
        </button>
      )}
    </div>
  )
}

function runtimeLaunchChecklistItems(
  runtimeSettings: RuntimeSettings | null,
  cliStatuses: CliAuthProxyStatusEntry[],
  cliStatusError: string | null,
  participantsError: string | null,
  latestHeartbeat: string | null,
  runtimeLabel: (rt: RuntimeType) => string,
  cliToolLabel: (tool: CliTool) => string
): RuntimeChecklistItem[] {
  const items: RuntimeChecklistItem[] = []
  if (!runtimeSettings) {
    return [
      {
        id: 'runtime-api',
        title: 'Where agents work status',
        detail: RUNTIME_SETTINGS_LOAD_GUIDANCE,
        ready: false,
        action: 'refresh',
        actionLabel: 'Check again',
      },
    ]
  }

  const defaultRuntimeReady =
    runtimeSettings.availableRuntimes.length > 0 &&
    runtimeSettings.availableCliTools.length > 0 &&
    runtimeSettings.availableRuntimes.includes(runtimeSettings.defaultRuntime) &&
    runtimeSettings.availableCliTools.includes(runtimeSettings.defaultCliTool)
  items.push({
    id: 'defaults',
    title: 'Where project files open and tool',
    detail: defaultRuntimeReady
      ? `${runtimeLabel(runtimeSettings.defaultRuntime)} with ${cliToolLabel(
          runtimeSettings.defaultCliTool
        )} is selected for new agents.`
      : 'Choose where new agents open project files and which tool, such as Claude or Codex, opens the work.',
    ready: defaultRuntimeReady,
  })

  const missingImages = runtimeSettings.cliToolDetails.filter((detail) => !isImageReady(detail))
  const readyToolCount = runtimeSettings.cliToolDetails.length - missingImages.length
  const imageInventoryReady =
    runtimeSettings.availableCliTools.length > 0 &&
    runtimeSettings.cliToolDetails.length > 0 &&
    missingImages.length === 0
  let imageDetail = `${readyToolCount}/${runtimeSettings.cliToolDetails.length} work tools are ready.`
  if (runtimeSettings.availableCliTools.length === 0) {
    imageDetail =
      'Enable at least one work tool before giving agents Tasks that change project files, run checks, or show live progress.'
  } else if (runtimeSettings.cliToolDetails.length === 0) {
    imageDetail =
      'Check again after tools finish. If this stays here, ask an owner to finish adding the tools.'
  } else if (missingImages.length > 0) {
    imageDetail = `${missingImages.length} tool${
      missingImages.length === 1 ? '' : 's'
    } need setup. Ask an owner to finish setting up the tools, then check again.`
  }
  items.push({
    id: 'images',
    title: 'Work tools ready',
    detail: imageDetail,
    ready: imageInventoryReady,
    action: imageInventoryReady ? undefined : 'refresh',
    actionLabel: imageInventoryReady ? undefined : 'Check again',
  })

  const connectedCredentialCount = cliStatuses.filter((status) => status.connected).length
  const disconnectedCredential = cliStatuses.find((status) => !status.connected)
  const credentialReady = !cliStatusError && (!disconnectedCredential || cliStatuses.length === 0)
  items.push({
    id: 'credentials',
    title: 'Code tool sign-ins',
    detail: cliStatusError
      ? 'Choose Check again to check Codex sign-in. If it still cannot be checked, ask an owner or admin to check Codex sign-in in Settings.'
      : cliStatuses.length === 0
        ? 'No code tool sign-ins are required.'
        : disconnectedCredential
          ? `${connectedCredentialCount}/${cliStatuses.length} code tool sign-ins ready. Sign in to ${disconnectedCredential.displayName} before starting agents that use this tool.`
          : `${connectedCredentialCount}/${cliStatuses.length} code tool sign-ins ready.`,
    ready: credentialReady,
    action: cliStatusError ? 'refresh' : disconnectedCredential ? 'connect' : undefined,
    actionLabel: cliStatusError
      ? 'Check again'
      : disconnectedCredential
        ? `Sign in to ${disconnectedCredential.displayName}`
        : undefined,
    provider: disconnectedCredential?.provider,
  })

  items.push({
    id: 'heartbeats',
    title: 'Agent online status',
    detail: participantsError
      ? 'Choose Check again to check agent online status. If it still cannot be checked, ask an owner or admin to check Where agents work in Settings.'
      : latestHeartbeat
        ? `An agent was online ${formatRelativeTime(latestHeartbeat)}.`
        : AGENT_READY_CHECK_GUIDANCE,
    ready: !participantsError && Boolean(latestHeartbeat),
    action: participantsError || !latestHeartbeat ? 'refresh' : undefined,
    actionLabel: participantsError || !latestHeartbeat ? 'Check again' : undefined,
  })

  return items
}

function isImageReady(detail: RuntimeCliToolDetail): boolean {
  return detail.imageReady === true
}

function imageTrustLabel(detail: RuntimeCliToolDetail): string {
  if (detail.imageTrust === 'verified-signature') return 'Verified signature'
  if (detail.imageTrust === 'host-local') return 'Trusted by this host'
  if (detail.imagePresent) return 'Not trusted'
  return 'Check again'
}

function shortImageIdentity(identity: string): string {
  return identity.length > 23 ? `${identity.slice(0, 23)}…` : identity
}

function runtimeReadinessSummary(
  runtimeSettings: RuntimeSettings,
  connectedCredentialCount: number,
  credentialStatusCount: number,
  onlineAgentCount: number
): string {
  const locations = countPhrase(runtimeSettings.availableRuntimes.length, 'place')
  const tools = countPhrase(
    runtimeSettings.availableCliTools.length,
    'tool that can change project files',
    'tools that can change project files'
  )
  const signIns =
    credentialStatusCount === 0
      ? 'No extra tool sign-ins are needed'
      : connectedCredentialCount === 0
        ? 'Sign in to a code tool before starting agents that need to change project files'
        : `${countPhrase(connectedCredentialCount, 'tool sign-in')} ${
            connectedCredentialCount === 1 ? 'is' : 'are'
          } connected`
  const onlineAgents =
    onlineAgentCount === 0
      ? 'Open Agents and make sure one agent shows Ready'
      : `${countPhrase(onlineAgentCount, 'agent')} ${onlineAgentCount === 1 ? 'is' : 'are'} online`

  return `Forge can run agents in ${locations} and use ${tools}, such as Claude or Codex. ${signIns}. ${onlineAgents}.`
}

function countPhrase(count: number, singular: string, plural = `${singular}s`): string {
  return `${count} ${count === 1 ? singular : plural}`
}

function fallbackRuntimeLabel(runtime: string): string {
  switch (runtime.trim().toLowerCase()) {
    case 'cli':
      return 'This computer'
    case 'api':
      return 'Simple chat agent'
    case 'container':
      return 'Project files'
    default:
      return 'Check where files open'
  }
}

function fallbackCliToolLabel(tool: string): string {
  switch (tool.trim().toLowerCase()) {
    case 'claude':
      return 'Claude'
    case 'codex':
      return 'Codex'
    case 'gemini':
      return 'Gemini'
    case 'opencode':
      return 'OpenCode'
    default:
      return 'Check work tool'
  }
}

function latestParticipantHeartbeat(participants: ParticipantSummary[]): string | null {
  let latest: string | null = null
  let latestMs = Number.NEGATIVE_INFINITY
  for (const participant of participants) {
    if (!participant.lastHeartbeatAt) continue
    const value = Date.parse(participant.lastHeartbeatAt)
    if (!Number.isFinite(value) || value <= latestMs) continue
    latest = participant.lastHeartbeatAt
    latestMs = value
  }
  return latest
}
