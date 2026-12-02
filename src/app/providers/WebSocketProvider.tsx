import { useEffect, useRef, useState, useCallback, type ReactNode } from 'react'
import {
  INITIAL_REALTIME_DELIVERY,
  WebSocketContext,
  type MessageHandler,
  type WsStatus,
} from '@app/shared/model/websocket.context'
import { useAuth } from '@app/shared/model/auth.context'
import { decodeRealtimeControlFrame } from '@app/hooks/decodeServerMessage'
import { withJitter } from '@app/shared/lib/time'

interface WebSocketProviderProps {
  url: string
  children: ReactNode
  reconnectInterval?: number
}

export function WebSocketProvider({
  url,
  children,
  reconnectInterval = 3000,
}: WebSocketProviderProps) {
  const { authManager } = useAuth()
  const [status, setStatus] = useState<WsStatus>('connecting')
  const [delivery, setDelivery] = useState(INITIAL_REALTIME_DELIVERY)
  const wsRef = useRef<WebSocket | null>(null)
  const reconnectTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const backoffRef = useRef(reconnectInterval)
  const closedIntentionallyRef = useRef(false)
  const connectedTokenRef = useRef<string | null>(null)
  // One recovery refresh per disconnected episode; cleared only when a socket opens.
  const episodeRefreshedRef = useRef(false)
  const handlersRef = useRef<Set<MessageHandler>>(new Set())
  const MAX_BACKOFF = 30000

  const pauseDelivery = useCallback(() => {
    setDelivery((current) => (current.paused ? current : { ...current, paused: true }))
  }, [])

  const subscribe = useCallback((handler: MessageHandler) => {
    handlersRef.current.add(handler)
    return () => {
      handlersRef.current.delete(handler)
    }
  }, [])

  // Tear down the live socket and detach its handlers so its async `onclose`
  // cannot schedule a reconnect for a connection we are deliberately replacing.
  const teardownSocket = useCallback(() => {
    if (reconnectTimerRef.current) {
      clearTimeout(reconnectTimerRef.current)
      reconnectTimerRef.current = null
    }
    const ws = wsRef.current
    wsRef.current = null
    if (ws) {
      ws.onopen = null
      ws.onmessage = null
      ws.onerror = null
      ws.onclose = null
      ws.close()
    }
  }, [])

  const urlRef = useRef(url)
  const reconnectIntervalRef = useRef(reconnectInterval)
  useEffect(() => {
    urlRef.current = url
    reconnectIntervalRef.current = reconnectInterval
  }, [url, reconnectInterval])

  const connect = useCallback(() => {
    closedIntentionallyRef.current = false

    const token = localStorage.getItem('af:auth:access')
    if (!token) {
      setStatus('disconnected')
      if (reconnectTimerRef.current) clearTimeout(reconnectTimerRef.current)
      reconnectTimerRef.current = setTimeout(connect, withJitter(backoffRef.current))
      backoffRef.current = Math.min(backoffRef.current * 2, MAX_BACKOFF)
      return
    }

    const wsUrl = new URL(urlRef.current, window.location.href)
    wsUrl.searchParams.set('token', token)

    const ws = new WebSocket(wsUrl.toString())
    wsRef.current = ws
    connectedTokenRef.current = token
    setStatus('connecting')
    let opened = false

    ws.onopen = () => {
      opened = true
      episodeRefreshedRef.current = false
      setStatus('connected')
      backoffRef.current = reconnectIntervalRef.current
    }

    ws.onmessage = (event) => {
      let data: unknown
      try {
        data = JSON.parse(event.data)
      } catch {
        data = event.data
      }
      const control = decodeRealtimeControlFrame(data)
      if (control) {
        if (control.ok) {
          setDelivery((current) => ({
            paused: false,
            recoveryVersion: current.recoveryVersion + (current.paused ? 1 : 0),
            readyVersion: current.readyVersion + 1,
          }))
        } else pauseDelivery()
        return
      }
      for (const handler of handlersRef.current) {
        handler(data)
      }
    }

    ws.onclose = () => {
      setStatus('disconnected')
      wsRef.current = null
      if (!closedIntentionallyRef.current) {
        pauseDelivery()
        // The server refuses the upgrade when the token selects a team, project
        // or workspace the user lost (#1394). A refresh re-issues only the axes
        // still readable; the new token reconnects via onAccessTokenChange.
        // Once per disconnected episode (until a socket opens), so a slow or
        // failing backend cannot turn this into a refresh loop.
        if (!opened && !episodeRefreshedRef.current) {
          episodeRefreshedRef.current = true
          void authManager.refreshTokens()
        }
        if (reconnectTimerRef.current) clearTimeout(reconnectTimerRef.current)
        reconnectTimerRef.current = setTimeout(connect, withJitter(backoffRef.current))
        backoffRef.current = Math.min(backoffRef.current * 2, MAX_BACKOFF)
      }
    }

    ws.onerror = () => {
      ws.close()
    }
  }, [authManager, pauseDelivery])

  useEffect(() => {
    connect()
    return () => {
      closedIntentionallyRef.current = true
      teardownSocket()
    }
  }, [connect, teardownSocket])

  // F070: react to auth changes on the LIVE connection. A logout closes the
  // socket so it stops receiving the prior session's broadcasts and does not
  // reconnect; a new or refreshed token rebuilds the socket so it authenticates
  // with the current token instead of running on a stale one. (`onAccessTokenChange`
  // is the only signal that fires on a silent refresh — `onAuthChange` does not.)
  useEffect(
    () =>
      authManager.onAccessTokenChange((token) => {
        if (token === null) {
          closedIntentionallyRef.current = true
          connectedTokenRef.current = null
          episodeRefreshedRef.current = false
          teardownSocket()
          setStatus('disconnected')
          setDelivery((current) => (current.paused ? { ...current, paused: false } : current))
          return
        }
        if (token === connectedTokenRef.current) return
        if (connectedTokenRef.current !== null) {
          pauseDelivery()
        }
        // The backoff resets only when a socket opens: a new token must not
        // restart a failing episode's backoff.
        teardownSocket()
        connect()
      }),
    [authManager, connect, pauseDelivery, teardownSocket]
  )

  const send = useCallback((data: unknown) => {
    if (wsRef.current?.readyState === WebSocket.OPEN) {
      wsRef.current.send(JSON.stringify(data))
    }
  }, [])

  return (
    <WebSocketContext.Provider value={{ status, delivery, send, subscribe }}>
      {children}
    </WebSocketContext.Provider>
  )
}
