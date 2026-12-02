import { createContext, useContext, useEffect, useEffectEvent, useRef } from 'react'

export type WsStatus = 'connecting' | 'connected' | 'disconnected'
export type MessageHandler = (data: unknown) => void

/**
 * `recoveryVersion` counts recoveries from a delivery outage; `readyVersion` counts every
 * confirmed `ready` frame, including the first one after connecting.
 */
export const INITIAL_REALTIME_DELIVERY = { paused: false, recoveryVersion: 0, readyVersion: 0 }

export interface WebSocketContextValue {
  status: WsStatus
  delivery: typeof INITIAL_REALTIME_DELIVERY
  send: (data: unknown) => void
  subscribe: (handler: MessageHandler) => () => void
}

export const WebSocketContext = createContext<WebSocketContextValue | null>(null)

export function useWebSocket(): WebSocketContextValue {
  const ctx = useContext(WebSocketContext)
  if (!ctx) throw new Error('useWebSocket must be used within WebSocketProvider')
  return ctx
}

export function useRealtimeDelivery() {
  return useContext(WebSocketContext)?.delivery ?? INITIAL_REALTIME_DELIVERY
}

export function useOnRealtimeRecovery(onRecovery: () => void) {
  const { recoveryVersion } = useRealtimeDelivery()
  const seenRecovery = useRef(recoveryVersion)
  const notify = useEffectEvent(onRecovery)
  useEffect(() => {
    if (seenRecovery.current === recoveryVersion) return
    seenRecovery.current = recoveryVersion
    notify()
  }, [recoveryVersion])
}
