import { useContextStore } from './context.store'

/** Any `context_candidate.*` frame: re-read the pending count from the server. */
export function handleContextWsMessage(): void {
  useContextStore
    .getState()
    .refreshPendingCandidateCount()
    .catch((err: unknown) => {
      // The badge keeps its last count; the next event or queue load retries.
      if (import.meta.env.DEV) console.error('[contextRealtime] pending count refresh failed', err)
    })
}
