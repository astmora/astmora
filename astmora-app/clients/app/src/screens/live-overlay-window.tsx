import { useEffect, useRef, useState } from 'react'

import {
  AiGestureOverlay,
  type AiGestureOverlayHandle,
  type AiGesturePayload,
} from '@/components/ai-gesture-overlay'
import {
  applyRemoteRobotProfile,
  type RobotProfileState,
} from '@/lib/robot-profile'
import { websocketUrl } from '@/server-base'

type LiveControlState = {
  human_takeover?: boolean
  owner?: string
  control_mode?: 'dry_run' | 'background' | 'drive' | 'guide' | string
}

function getQueryParam(name: string, fallback = ''): string {
  if (typeof window === 'undefined') return fallback
  return new URLSearchParams(window.location.search).get(name)?.trim() || fallback
}

function modeAccentColor(state: LiveControlState): string {
  if (state.human_takeover) return 'rgba(244, 63, 94, 0.55)'
  switch (state.control_mode) {
    case 'guide':
      return 'rgba(16, 185, 129, 0.55)'
    case 'dry_run':
      return 'rgba(245, 158, 11, 0.55)'
    case 'background':
      return 'rgba(99, 102, 241, 0.50)'
    default:
      return 'rgba(6, 182, 212, 0.45)'
  }
}

export function LiveOverlayWindowScreen() {
  const deviceId = getQueryParam('deviceId', 'local')
  const stageRef = useRef<HTMLDivElement | null>(null)
  const overlayRef = useRef<AiGestureOverlayHandle | null>(null)

  const [controlState, setControlState] = useState<LiveControlState>({
    control_mode: 'drive',
    human_takeover: false,
  })
  const [dims, setDims] = useState(() => {
    const dpr = typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1
    return {
      w: typeof window !== 'undefined' ? Math.max(1, Math.round(window.innerWidth * dpr)) : 1920,
      h: typeof window !== 'undefined' ? Math.max(1, Math.round(window.innerHeight * dpr)) : 1080,
    }
  })

  useEffect(() => {
    document.documentElement.classList.add('remote-floating-transparent')
    const prevHtmlBg = document.documentElement.style.background
    const prevBodyBg = document.body.style.background
    document.documentElement.style.background = 'transparent'
    document.body.style.background = 'transparent'

    const updateDims = () => {
      const dpr = window.devicePixelRatio || 1
      setDims({
        w: Math.max(1, Math.round(window.innerWidth * dpr)),
        h: Math.max(1, Math.round(window.innerHeight * dpr)),
      })
    }
    window.addEventListener('resize', updateDims)
    return () => {
      window.removeEventListener('resize', updateDims)
      document.documentElement.classList.remove('remote-floating-transparent')
      document.documentElement.style.background = prevHtmlBg
      document.body.style.background = prevBodyBg
    }
  }, [])

  useEffect(() => {
    let disposed = false
    let ws: WebSocket | null = null
    let reconnectTimer: number | null = null

    const connect = () => {
      if (disposed) return
      const url = websocketUrl(`/api/live-control/ws?device_id=${encodeURIComponent(deviceId)}`)
      ws = new WebSocket(url)

      ws.onmessage = (event) => {
        if (disposed || typeof event.data !== 'string') return
        try {
          const msg = JSON.parse(event.data) as {
            type?: string
            controlState?: LiveControlState
            activeOverlays?: AiGesturePayload[]
            gesture?: AiGesturePayload
            overlay?: AiGesturePayload
            robotProfile?: Partial<RobotProfileState>
            profile?: Partial<RobotProfileState>
          }
          if (msg.type === 'init') {
            if (msg.controlState) setControlState(msg.controlState)
            if (msg.robotProfile) applyRemoteRobotProfile(msg.robotProfile)
            if (Array.isArray(msg.activeOverlays)) {
              for (const ov of msg.activeOverlays) {
                overlayRef.current?.pushGesture(ov)
              }
            }
          } else if (msg.type === 'robot_profile' && msg.profile) {
            applyRemoteRobotProfile(msg.profile)
          } else if (msg.type === 'takeover_changed' && msg.controlState) {
            setControlState(msg.controlState)
          } else if (msg.type === 'ai_gesture' && msg.gesture) {
            overlayRef.current?.pushGesture(msg.gesture)
          } else if (msg.type === 'overlay_draw' && msg.overlay) {
            overlayRef.current?.pushGesture(msg.overlay)
          }
        } catch {
          // Ignore malformed control frames
        }
      }

      ws.onclose = () => {
        if (!disposed) {
          reconnectTimer = window.setTimeout(connect, 1500)
        }
      }
      ws.onerror = () => {
        ws?.close()
      }
    }

    connect()
    return () => {
      disposed = true
      if (reconnectTimer !== null) window.clearTimeout(reconnectTimer)
      ws?.close()
    }
  }, [deviceId])

  const borderColor = modeAccentColor(controlState)

  return (
    <div
      ref={stageRef}
      className="pointer-events-none fixed inset-0 overflow-hidden select-none"
      style={{
        background: 'transparent',
        boxShadow: `inset 0 0 0 2px ${borderColor}`,
      }}
    >
      <AiGestureOverlay
        ref={overlayRef}
        stageRef={stageRef}
        getMediaEl={() => stageRef.current}
        screenWidth={dims.w}
        screenHeight={dims.h}
        fitMode="stretch"
      />
    </div>
  )
}
