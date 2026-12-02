import { create } from 'zustand'
import { agentGroupApi, type CreateAgentGroupInput, type NavAgentGroup } from '../agent-group'
import { organizationApi, type NavOrg } from '../organization'
import {
  projectApi,
  type CloneStatus,
  type CloneSummary,
  type NavProject,
  type UpdateProjectInput,
} from '../project'
import { teamApi, type NavTeam, type UpdateTeamInput } from '../team'
import { useBoardStore } from './board.store'

/** A realtime clone-status change applied to one project in the tree. */
export interface CloneStatusUpdate {
  projectId: string
  cloneStatus: CloneStatus
  /** The latest attempt detail; absent when the frame carried no summary. */
  clone?: CloneSummary
}

/**
 * Whether `next` is at least as recent as `current` and should replace it.
 * Higher attempt wins; on the same attempt, the newer `updatedAt` wins; a
 * byte-identical resend (same attempt + timestamp) is treated as "apply" so the
 * overwrite is a no-op rather than a regression — keeping the reducer idempotent.
 */
function isCloneUpdateNewer(current: CloneSummary | undefined, next: CloneSummary): boolean {
  if (!current) return true
  if (next.attempt !== current.attempt) return next.attempt >= current.attempt
  return Date.parse(next.updatedAt) >= Date.parse(current.updatedAt)
}

interface NavigationState {
  orgs: NavOrg[]
  selectedOrgId: string | null
  teams: NavTeam[]
  projects: Record<string, NavProject[]>
  agentGroups: NavAgentGroup[]
  selectedProjectId: string | null
  sidebarExpanded: boolean
  expandedTeams: string[]
  loading: boolean
  error: string | null

  loadOrgs: () => Promise<void>
  selectOrg: (orgId: string) => Promise<void>
  updateOrg: (orgId: string, input: { name?: string }) => Promise<void>
  updateTeam: (teamId: string, input: UpdateTeamInput) => Promise<void>
  deleteTeam: (teamId: string) => Promise<void>
  updateProject: (projectId: string, input: UpdateProjectInput) => Promise<void>
  deleteProject: (projectId: string) => Promise<void>
  /**
   * Apply a clone-status update from the `project_clone:status_update` realtime
   * frame to the matching project in the tree. Idempotent and monotonic: an
   * older or duplicate attempt never regresses the displayed status, so applying
   * the same event twice yields a single state change. A page refresh self-heals
   * because the project list fetch already carries `cloneStatus`/`clone`.
   */
  applyCloneStatusUpdate: (update: CloneStatusUpdate) => void
  /** Resolves `false` when the project was selected but its places for new tasks
   * failed to load; callers that need them show a retry
   * message instead of wrongly telling the user to create a new one. */
  selectProject: (projectId: string) => Promise<boolean>
  createAgentGroup: (
    projectId: string,
    input: Omit<CreateAgentGroupInput, 'projectId'>
  ) => Promise<NavAgentGroup>
  toggleSidebar: () => void
  toggleTeam: (teamId: string) => void
  reset: () => void
}

const LS_ORG = 'af:nav:orgId'
const LS_PROJECT = 'af:nav:projectId'
const LS_SIDEBAR = 'af:nav:sidebarExpanded'
const LS_TEAMS = 'af:nav:expandedTeams'

type NavigationErrorArea = 'organizations' | 'teamProjects' | 'workLanes' | 'workLane'
type NavigationErrorAction = 'load' | 'create'

const NAVIGATION_AREA_LABELS: Record<NavigationErrorArea, string> = {
  organizations: 'team spaces',
  teamProjects: 'teams and projects',
  workLanes: 'places for new tasks',
  workLane: 'place for new tasks',
}

function navigationAreaNotReadyMessage(area: NavigationErrorArea): string {
  switch (area) {
    case 'workLane':
      return 'The place for new tasks is not ready yet.'
    case 'organizations':
      return 'Team spaces are not ready yet.'
    case 'teamProjects':
      return 'Teams and projects are not ready yet.'
    case 'workLanes':
      return 'Places for new tasks are not ready yet.'
  }
}

function navigationActionPhrase(area: NavigationErrorArea, action: NavigationErrorAction): string {
  switch (action) {
    case 'load':
      return `load ${NAVIGATION_AREA_LABELS[area]}`
    case 'create':
      return `create the ${NAVIGATION_AREA_LABELS[area]}`
  }
}

function navigationPermissionMessage(
  area: NavigationErrorArea,
  action: NavigationErrorAction
): string {
  const actionPhrase = navigationActionPhrase(area, action)
  const retry =
    action === 'create'
      ? `choose the project and ${actionPhrase} again`
      : `open the left menu and ${actionPhrase}`
  return `Ask an owner or admin to update your team space access, then ${retry}. You do not have permission to ${actionPhrase}.`
}

function rawNavigationErrorMessage(error: unknown): string | null {
  if (typeof error === 'string' && error.trim()) return error.trim()
  if (error instanceof Error && error.message.trim()) return error.message.trim()
  if (error && typeof error === 'object') {
    const details = (error as { details?: { reason?: unknown } }).details
    if (typeof details?.reason === 'string' && details.reason.trim()) {
      return details.reason.trim()
    }

    for (const key of ['serverError', 'detail', 'error', 'message', 'reason'] as const) {
      const value = (error as Record<string, unknown>)[key]
      if (typeof value === 'string' && value.trim()) return value.trim()
    }
  }
  return null
}

function detailFromPayload(payload: unknown): string | null {
  if (!payload || typeof payload !== 'object') return null
  const record = payload as Record<string, unknown>
  const nestedError = record.error
  if (nestedError && typeof nestedError === 'object') {
    const message = (nestedError as { message?: unknown }).message
    if (typeof message === 'string' && message.trim()) return message.trim()
  }
  const details = record.details
  if (details && typeof details === 'object' && !Array.isArray(details)) {
    const reason = (details as { reason?: unknown }).reason
    if (typeof reason === 'string' && reason.trim()) return reason.trim()
  }

  for (const key of ['serverError', 'error', 'message', 'detail', 'reason']) {
    const value = record[key]
    if (typeof value === 'string' && value.trim()) return value.trim()
  }
  return null
}

function navigationErrorDetail(error: unknown): string | null {
  const raw = rawNavigationErrorMessage(error)
  if (!raw) return null

  const apiMatch = raw.match(/\b(?:API|HTTP)\s+\d{3}:?\s*(.*)$/i)
  const body = apiMatch?.[1]?.trim()
  if (body) {
    try {
      const parsed = JSON.parse(body) as unknown
      const detail = detailFromPayload(parsed)
      if (detail) return detail
    } catch {
      return body
    }
  }

  return raw
}

function navigationErrorStatus(error: unknown): number | null {
  if (error && typeof error === 'object') {
    for (const key of ['statusCode', 'status', 'code'] as const) {
      const status = numericStatus((error as Record<string, unknown>)[key])
      if (status) return status
    }
  }

  const raw = rawNavigationErrorMessage(error)
  if (raw?.toLowerCase().includes('role required')) return 403
  const match = raw?.match(/\b(?:API|HTTP|Server error \()? ?(\d{3})\b/)
  return match ? Number(match[1]) : null
}

function numericStatus(value: unknown): number | null {
  if (typeof value === 'number' && Number.isFinite(value)) return value
  if (typeof value === 'string' && /^\d{3}$/.test(value.trim())) return Number(value.trim())
  return null
}

function isRawNavigationFailure(detail: string | null): boolean {
  if (!detail) return true
  return (
    /^API \d{3}/i.test(detail) ||
    /^HTTP \d{3}/i.test(detail) ||
    /^Server error \(\d{3}\)$/i.test(detail) ||
    /^Network error$/i.test(detail) ||
    /^Failed to fetch$/i.test(detail)
  )
}

function isRawNavigationServiceFailure(detail: string | null): boolean {
  if (!detail) return false
  return /\b(database|sql|timeout|internal server error|service unavailable|upstream)\b/i.test(
    detail
  )
}

function navigationServiceRecoveryMessage(): string {
  return 'Open the left menu to load teams and projects. If it still fails, ask an owner or admin to check Teams or Projects in Settings.'
}

export function navigationActionErrorMessage(
  area: NavigationErrorArea,
  action: NavigationErrorAction,
  error?: unknown
): string {
  const actionPhrase = navigationActionPhrase(area, action)
  const status = navigationErrorStatus(error)
  const detail = navigationErrorDetail(error)

  if (!status) {
    if (isRawNavigationServiceFailure(detail)) {
      return navigationServiceRecoveryMessage()
    }
    if (!isRawNavigationFailure(detail)) {
      return navigationValidationMessage(area, action, detail)
    }
    return `Check your connection, then open the left menu and ${actionPhrase} again.`
  }

  if (status === 401) {
    return `Sign in again, then open the left menu and ${actionPhrase} again.`
  }
  if (status === 403) {
    return navigationPermissionMessage(area, action)
  }
  if (status === 404) {
    return `Open the left menu and ${actionPhrase} again. ${navigationAreaNotReadyMessage(area)}`
  }
  if (status === 409) {
    return `Open the left menu, check the current teams and projects, then ${actionPhrase} again. The left menu changed while you were working.`
  }
  if (status === 422) {
    return navigationValidationMessage(area, action, detail)
  }
  if (status === 429) {
    return `Wait a moment, then ${actionPhrase} again. The left menu is busy.`
  }
  if (status >= 500) {
    return navigationServiceRecoveryMessage()
  }

  return `Open the left menu and ${actionPhrase} again.`
}

function navigationValidationMessage(
  area: NavigationErrorArea,
  action: NavigationErrorAction,
  detail: string | null
): string {
  const normalized = detail?.toLowerCase() ?? ''

  if (area === 'workLane' || area === 'workLanes') {
    if (normalized.includes('name') || normalized.includes('title')) {
      return 'Name this place for new tasks, choose its project, then create it again.'
    }
    if (normalized.includes('project')) {
      return 'Choose the project for this place, then create it again.'
    }
    return action === 'create'
      ? 'Check the place name and project, then create it again.'
      : 'Open the left menu, choose the selected project, then load places for new tasks again.'
  }

  if (area === 'teamProjects') {
    return 'Choose a team space you can access, then open the left menu and load its teams and projects again.'
  }

  return `Check the ${NAVIGATION_AREA_LABELS[area]} selection, then open the left menu and ${navigationActionPhrase(area, action)} again.`
}

function lsGet(key: string): string | null {
  try {
    return localStorage.getItem(key)
  } catch {
    return null
  }
}

function lsSet(key: string, value: string) {
  try {
    localStorage.setItem(key, value)
  } catch {
    /* noop */
  }
}

const initialState = {
  orgs: [] as NavOrg[],
  selectedOrgId: null as string | null,
  teams: [] as NavTeam[],
  projects: {} as Record<string, NavProject[]>,
  agentGroups: [] as NavAgentGroup[],
  selectedProjectId: null as string | null,
  sidebarExpanded: lsGet(LS_SIDEBAR) !== 'false',
  expandedTeams: JSON.parse(lsGet(LS_TEAMS) || '[]') as string[],
  loading: false,
  error: null as string | null,
}

let organizationSelection = 0

export const useNavigationStore = create<NavigationState>((set, get) => ({
  ...initialState,

  loadOrgs: async () => {
    set({ loading: true, error: null })
    try {
      const orgs = await organizationApi.getOrgs()
      set({ orgs, loading: false })

      if (orgs.length > 0) {
        const savedOrg = lsGet(LS_ORG)
        const targetOrg = savedOrg && orgs.some((o) => o.id === savedOrg) ? savedOrg : orgs[0].id
        await get().selectOrg(targetOrg)

        const savedProject = lsGet(LS_PROJECT)
        if (savedProject) {
          const allProjects = Object.values(get().projects).flat()
          if (allProjects.find((p) => p.id === savedProject)) {
            await get().selectProject(savedProject)
          }
        }
      }
    } catch (err) {
      set({
        error: navigationActionErrorMessage('organizations', 'load', err),
        loading: false,
      })
    }
  },

  selectOrg: async (orgId: string) => {
    const selection = ++organizationSelection
    set({ selectedOrgId: orgId, selectedProjectId: null, teams: [], projects: {}, agentGroups: [] })
    useBoardStore.getState().setSelectedGroupId(null)
    lsSet(LS_ORG, orgId)

    try {
      const teams = await teamApi.getTeams(orgId)
      if (selection !== organizationSelection) return

      const projectMap: Record<string, NavProject[]> = {}
      const results = await Promise.all(teams.map((t) => projectApi.getProjects(t.id)))
      if (selection !== organizationSelection) return

      teams.forEach((t, i) => {
        projectMap[t.id] = results[i]
      })
      set({ teams, projects: projectMap })
    } catch (err) {
      if (selection !== organizationSelection) return
      set({ error: navigationActionErrorMessage('teamProjects', 'load', err) })
    }
  },

  updateOrg: async (orgId: string, input: { name?: string }) => {
    const updated = await organizationApi.updateOrg(orgId, input)
    set({
      orgs: get().orgs.map((o) => (o.id === orgId ? { ...o, ...updated } : o)),
    })
  },

  updateTeam: async (teamId: string, input: UpdateTeamInput) => {
    const team = get().teams.find((item) => item.id === teamId)
    if (!team) throw new Error('Team not found')

    const updated = await teamApi.updateTeam(team.orgId, teamId, input)
    set({
      teams: get().teams.map((item) => (item.id === teamId ? { ...item, ...updated } : item)),
    })
  },

  deleteTeam: async (teamId: string) => {
    const team = get().teams.find((item) => item.id === teamId)
    if (!team) throw new Error('Team not found')

    await teamApi.deleteTeam(team.orgId, teamId)

    const removedProjects = get().projects[teamId] ?? []
    const selectedProjectWasRemoved = removedProjects.some(
      (project) => project.id === get().selectedProjectId
    )
    const nextProjects = { ...get().projects }
    delete nextProjects[teamId]

    set({
      teams: get().teams.filter((item) => item.id !== teamId),
      expandedTeams: get().expandedTeams.filter((id) => id !== teamId),
      projects: nextProjects,
      selectedProjectId: selectedProjectWasRemoved ? null : get().selectedProjectId,
      agentGroups: selectedProjectWasRemoved ? [] : get().agentGroups,
    })
    if (selectedProjectWasRemoved) {
      useBoardStore.getState().setSelectedGroupId(null)
    }
  },

  updateProject: async (projectId: string, input: UpdateProjectInput) => {
    const projectEntry = Object.entries(get().projects).find(([, projects]) =>
      projects.some((project) => project.id === projectId)
    )
    if (!projectEntry) throw new Error('Project not found')

    const [projectTeamId] = projectEntry
    const updated = await projectApi.updateProject(projectTeamId, projectId, input)
    set({
      projects: Object.fromEntries(
        Object.entries(get().projects).map(([teamId, projects]) => [
          teamId,
          projects.map((project) =>
            project.id === projectId ? { ...project, ...updated } : project
          ),
        ])
      ),
    })
  },

  deleteProject: async (projectId: string) => {
    const projectEntry = Object.entries(get().projects).find(([, projects]) =>
      projects.some((project) => project.id === projectId)
    )
    if (!projectEntry) throw new Error('Project not found')

    const [projectTeamId] = projectEntry
    await projectApi.deleteProject(projectTeamId, projectId)
    set({
      selectedProjectId: get().selectedProjectId === projectId ? null : get().selectedProjectId,
      agentGroups: get().selectedProjectId === projectId ? [] : get().agentGroups,
      projects: Object.fromEntries(
        Object.entries(get().projects).map(([teamId, projects]) => [
          teamId,
          projects.filter((project) => project.id !== projectId),
        ])
      ),
    })
    if (get().selectedProjectId === null) {
      useBoardStore.getState().setSelectedGroupId(null)
    }
  },

  applyCloneStatusUpdate: ({ projectId, cloneStatus, clone }: CloneStatusUpdate) => {
    const projects = get().projects
    let changed = false
    const nextProjects = Object.fromEntries(
      Object.entries(projects).map(([teamId, teamProjects]) => [
        teamId,
        teamProjects.map((project) => {
          if (project.id !== projectId) return project
          // Guard against out-of-order/duplicate frames: never let an older
          // attempt (or a stale resend) overwrite a newer summary. Applying the
          // same frame twice resolves to the identical object below → idempotent.
          if (clone && !isCloneUpdateNewer(project.clone, clone)) return project
          const nextProject: NavProject = {
            ...project,
            cloneStatus,
            clone: clone ?? project.clone,
          }
          changed = true
          return nextProject
        }),
      ])
    )
    if (changed) set({ projects: nextProjects })
  },

  selectProject: async (projectId: string) => {
    set({ selectedProjectId: projectId, agentGroups: [] })
    useBoardStore.getState().setSelectedGroupId(null)
    lsSet(LS_PROJECT, projectId)

    try {
      const groups = await agentGroupApi.getGroups(projectId)
      set({ agentGroups: groups })
      if (groups.length > 0) {
        useBoardStore.getState().setSelectedGroupId(groups[0].id)
      } else {
        useBoardStore.getState().setSelectedGroupId(null)
      }
      return true
    } catch (err) {
      set({ error: navigationActionErrorMessage('workLanes', 'load', err) })
      return false
    }
  },

  createAgentGroup: async (projectId, input) => {
    try {
      const group = await agentGroupApi.createGroup({ projectId, ...input })
      if (get().selectedProjectId === projectId) {
        set({
          agentGroups: get().agentGroups.some((item) => item.id === group.id)
            ? get().agentGroups.map((item) => (item.id === group.id ? group : item))
            : [...get().agentGroups, group],
        })
        useBoardStore.getState().setSelectedGroupId(group.id)
      }
      return group
    } catch (err) {
      set({ error: navigationActionErrorMessage('workLane', 'create', err) })
      throw err
    }
  },

  toggleSidebar: () => {
    const next = !get().sidebarExpanded
    set({ sidebarExpanded: next })
    lsSet(LS_SIDEBAR, String(next))
  },

  toggleTeam: (teamId: string) => {
    const current = get().expandedTeams
    const next = current.includes(teamId)
      ? current.filter((id) => id !== teamId)
      : [...current, teamId]
    set({ expandedTeams: next })
    lsSet(LS_TEAMS, JSON.stringify(next))
  },

  reset: () => {
    organizationSelection += 1
    set(initialState)
  },
}))
