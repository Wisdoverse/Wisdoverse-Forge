import { create } from 'zustand'
import { orchestrationApi } from '@app/shared/api/orchestration'

interface ContextState {
  pendingCandidateCount: number
  /**
   * Sets the badge from the server's pending list. The only way the count
   * changes after a decision or a realtime event, so overlapping triggers can
   * never subtract twice; when requests overlap, the last one started wins.
   */
  refreshPendingCandidateCount: () => Promise<void>
  reset: () => void
}

const initialState = {
  pendingCandidateCount: 0,
}

let refreshRequest = 0

export const useContextStore = create<ContextState>((set) => ({
  ...initialState,
  refreshPendingCandidateCount: async () => {
    const request = ++refreshRequest
    const pending = await orchestrationApi.listContextCandidates({ state: 'pending', limit: 200 })
    if (request === refreshRequest) set({ pendingCandidateCount: pending.length })
  },
  reset: () => {
    refreshRequest++
    set(initialState)
  },
}))
