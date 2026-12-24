import { AlertTriangle, Cast, Loader2, Play, RefreshCw, ShieldAlert } from 'lucide-react'
import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type WheelEvent as ReactWheelEvent,
} from 'react'

import {
  AiGestureOverlay,
  type AiGestureOverlayHandle,
  type AiGesturePayload,
} from '@/components/ai-gesture-overlay'
import {
  createDoubleAltTracker,
  isLoopbackHost,
  shouldHideLocalCursor,
} from '@/lib/control-escape'
import {
  computeControlReconnectDelayMs,
  isH264WsPacket,
  parseH264WsPacket,
  resolveEffectiveControlFps,
  supportsNativeH264Playback,
} from '@/lib/h264-stream'
import { isAudioWsPacket, parseAudioWsPacket, WebAudioPcmPlayer } from '@/lib/web-audio-player'
import { WebH264Player, type H264DecoderPreference } from '@/lib/web-h264-player'
import {
  isPhoneAsset,
  mapClientPointToScreen,
  normalizeVirtualSession,
  type AndroidVirtualSession,
  type DesktopControlState,
  type DesktopDisplayInfo,
  type ControlScreenAsset,
} from '@/lib/virtual-screen-store'
import { localWebsocketUrl, setRemoteKeyboardGrab, websocketUrl } from '@/server-base'

export type VirtualScreenMeta = {
  assetId: string
  name: string
  kind: string
  platform: string
  codec?: string
  screenWidth: number
  screenHeight: number
  imageWidth: number
  imageHeight: number
  display: unknown
  displayId: number | null
  source: string
  shellPrivileged?: boolean
  projectionActive?: boolean
  projectionAvailable?: boolean
}

export type VirtualScreenStatus = 'idle' | 'connecting' | 'live' | 'error'

export type VirtualScreenFitMode = 'contain' | 'cover' | 'stretch'

export type VirtualScreenStats = {
  fps: number
  kbps: number
  backend: 'webcodecs' | 'mse' | 'jpeg' | 'none'
  rttMs?: number
  path?: 'local' | 'direct' | 'relay'
}

export type VirtualScreenStageHandle = {
  sendInput: (payload: Record<string, unknown>) => boolean
  sendControl: (
    mode: 'human_takeover' | 'resume_agent' | 'release_inputs' | 'select_display',
    display?: string,
    reason?: string,
  ) => void
  setResolution: (width: number, height: number, scalePercent?: number) => boolean
  restoreResolution: () => boolean
  refresh: () => void
  requestKeyframe: () => void
  unlockAudio: () => void
  resetInputs: () => void
  reconnect: () => void
  capturePngFile: () => Promise<File | undefined>
}

type ProjectionPromptState = {
  deviceName: string
  promptSent: boolean
  launchedDirect: boolean
  apkOutdated: boolean
  accessibilityConnected: boolean
  lastError: string
  message: string
}

type ClickRipple = {
  id: number
  x: number
  y: number
  color: string
}

type PointerDownSnapshot = {
  pointerId: number
  pointerType: string
  clientX: number
  clientY: number
  downAt: number
  button: number
  pt: { x: number; y: number } | null
  sentRealtimeDown?: boolean
  sentRealtimePhoneTouch?: boolean
  buttonName?: 'left' | 'right' | 'middle'
  longPressFired?: boolean
  canceledByMultiTouch?: boolean
}

function mouseButtonName(button: number): 'left' | 'right' | 'middle' {
  if (button === 2) return 'right'
  if (button === 1) return 'middle'
  return 'left'
}

function mapCodeToDesktopKey(code?: string): string | null {
  if (!code) return null
  if (/^Key[A-Z]$/.test(code)) return code.slice(3).toLowerCase()
  if (/^Digit[0-9]$/.test(code)) return code.slice(5)
  if (/^F([1-9]|1[0-2])$/.test(code)) return code
  switch (code) {
    case 'Enter':
    case 'NumpadEnter':
      return 'Return'
    case 'Backspace':
      return 'BackSpace'
    case 'Escape':
      return 'Escape'
    case 'Tab':
      return 'Tab'
    case 'Delete':
      return 'Delete'
    case 'Insert':
      return 'Insert'
    case 'Home':
      return 'Home'
    case 'End':
      return 'End'
    case 'PageUp':
      return 'Prior'
    case 'PageDown':
      return 'Next'
    case 'ArrowUp':
      return 'Up'
    case 'ArrowDown':
      return 'Down'
    case 'ArrowLeft':
      return 'Left'
    case 'ArrowRight':
      return 'Right'
    case 'Space':
      return 'space'
    case 'PrintScreen':
      return 'print'
    case 'Minus':
      return '-'
    case 'Equal':
      return '='
    case 'BracketLeft':
      return '['
    case 'BracketRight':
      return ']'
    case 'Backslash':
      return '\\'
    case 'Semicolon':
      return ';'
    case 'Quote':
      return "'"
    case 'Comma':
      return ','
    case 'Period':
      return '.'
    case 'Slash':
      return '/'
    case 'Backquote':
      return '`'
    default:
      return null
  }
}

function mapDesktopKeyName(key: string, code?: string): string | null {
  switch (key) {
    case 'Enter':
      return 'Return'
    case 'Backspace':
      return 'BackSpace'
    case 'Escape':
      return 'Escape'
    case 'Tab':
      return 'Tab'
    case 'Delete':
      return 'Delete'
    case 'Insert':
      return 'Insert'
    case 'Home':
      return 'Home'
    case 'End':
      return 'End'
    case 'PageUp':
      return 'Prior'
    case 'PageDown':
      return 'Next'
    case 'ArrowUp':
      return 'Up'
    case 'ArrowDown':
      return 'Down'
    case 'ArrowLeft':
      return 'Left'
    case 'ArrowRight':
      return 'Right'
    case 'PrintScreen':
      return 'print'
    case ' ':
      return 'space'
    default:
      if (/^F([1-9]|1[0-2])$/.test(key)) return key
      if (key.length === 1) return key.toLowerCase()
      return mapCodeToDesktopKey(code)
  }
}

function getBrowserKeyboardLockApi(): {
  lock?: (keys?: string[]) => Promise<void>
  unlock?: () => void
} | null {
  if (typeof navigator === 'undefined' || !('keyboard' in navigator)) return null
  const kb = Reflect.get(navigator, 'keyboard')
  if (!kb || typeof kb !== 'object') return null
  const lock = Reflect.get(kb, 'lock')
  const unlock = Reflect.get(kb, 'unlock')
  return {
    lock: typeof lock === 'function' ? lock.bind(kb) : undefined,
    unlock: typeof unlock === 'function' ? unlock.bind(kb) : undefined,
  }
}

function getTauriEventListen():
  | ((
      ev: string,
      cb: (e: { payload?: Record<string, unknown> }) => void,
    ) => Promise<() => void>)
  | null {
  if (typeof window === 'undefined' || !('__TAURI__' in window)) return null
  const tauri = Reflect.get(window, '__TAURI__')
  if (!tauri || typeof tauri !== 'object') return null
  const eventMod = Reflect.get(tauri, 'event')
  if (!eventMod || typeof eventMod !== 'object') return null
  const listen = Reflect.get(eventMod, 'listen')
  return typeof listen === 'function' ? listen.bind(eventMod) : null
}

function readLocalDisplayTarget(
  stageEl?: HTMLElement | null,
): { width: number; height: number; scalePercent: number } | null {
  if (typeof window === 'undefined') return null
  const dpr =
    Number.isFinite(window.devicePixelRatio) && window.devicePixelRatio > 0
      ? window.devicePixelRatio
      : 1
  // Prefer the exact remote-control stage viewport dimensions (like RDP Dynamic Display Resize)
  // so any browser tab, maximized window, or tiled pane gets crisp 1:1 pixels with zero black bars.
  const rect = stageEl?.getBoundingClientRect()
  const cssW =
    rect && rect.width >= 400
      ? rect.width
      : Math.max(640, window.innerWidth || window.screen?.width || 1920)
  const cssH =
    rect && rect.height >= 300
      ? rect.height
      : Math.max(480, (window.innerHeight ? window.innerHeight - 40 : 0) || window.screen?.height || 1080)
  const rawW = Math.round(cssW * dpr)
  const rawH = Math.round(cssH * dpr)
  if (rawW < 640 || rawH < 480) return null
  const width = Math.min(3840, Math.max(640, rawW & ~1))
  const height = Math.min(2160, Math.max(480, rawH & ~1))
  const scalePercent = Math.min(300, Math.max(100, Math.round(dpr * 100)))
  return { width, height, scalePercent }
}

export const VirtualScreenStage = forwardRef<
  VirtualScreenStageHandle,
  {
    asset: ControlScreenAsset
    display: string
    displayId: number
    fps: number
    quality: number
    bitrateMbps?: number
    interactive: boolean
    active: boolean
    compact?: boolean
    fitMode?: VirtualScreenFitMode
    fillContainer?: boolean
    matchLocalResolution?: boolean
    touchRightClickMode?: boolean
    audioEnabled?: boolean
    sharpen?: boolean
    autoBitrate?: boolean
    decoderPreference?: H264DecoderPreference
    localCursorMode?: boolean
    invertScroll?: boolean
    keyboardGrabActive?: boolean
    onKeyboardGrabRelease?: () => void
    onKeyboardGrabReacquire?: () => void
    onReleaseControl?: () => void
    onMetaChange?: (meta: VirtualScreenMeta | null) => void
    onControlChange?: (control: DesktopControlState | null, displays?: DesktopDisplayInfo[]) => void
    onVirtualSessionsChange?: (sessions: AndroidVirtualSession[]) => void
    onStatusChange?: (status: VirtualScreenStatus, message?: string) => void
    onStatsChange?: (stats: VirtualScreenStats) => void
    onNotice?: (message: string) => void
  }
>(function VirtualScreenStage(
  {
    asset,
    display,
    displayId,
    fps,
    quality,
    bitrateMbps,
    interactive,
    active,
    compact = false,
    fitMode = 'contain',
    fillContainer = false,
    matchLocalResolution = false,
    touchRightClickMode = false,
    audioEnabled = false,
    sharpen = true,
    autoBitrate = true,
    decoderPreference = 'auto',
    localCursorMode = false,
    invertScroll = false,
    keyboardGrabActive = false,
    onKeyboardGrabRelease,
    onKeyboardGrabReacquire,
    onReleaseControl,
    onMetaChange,
    onControlChange,
    onVirtualSessionsChange,
    onStatusChange,
    onStatsChange,
    onNotice,
  },
  ref,
) {
  const isPhone = isPhoneAsset(asset)
  const stageRef = useRef<HTMLDivElement | null>(null)
  const canvasRef = useRef<HTMLCanvasElement | null>(null)
  const videoRef = useRef<HTMLVideoElement | null>(null)
  const aiGestureRef = useRef<AiGestureOverlayHandle | null>(null)
  const h264PlayerRef = useRef<WebH264Player | null>(null)
  const audioPlayerRef = useRef<WebAudioPcmPlayer | null>(null)
  const wsRef = useRef<WebSocket | null>(null)
  const decodingFrameRef = useRef(false)
  const pendingFrameRef = useRef<ArrayBuffer | null>(null)
  const retryCountRef = useRef(0)
  const retryTimerRef = useRef<number | null>(null)
  const pointerDownRef = useRef<PointerDownSnapshot | null>(null)
  const activeTouchesRef = useRef<Map<number, { clientX: number; clientY: number }>>(new Map())
  const twoFingerMidYRef = useRef<number | null>(null)
  const longPressTimerRef = useRef<number | null>(null)
  const lastTapRef = useRef<{ at: number; x: number; y: number }>({ at: 0, x: 0, y: 0 })
  const lastMoveSentRef = useRef<{ at: number; x: number; y: number }>({ at: 0, x: -1, y: -1 })
  const pendingMoveRef = useRef<{
    x: number
    y: number
    isPhoneTouch: boolean
    displayId: number
    display?: string
  } | null>(null)
  const moveFlushTimerRef = useRef<number | null>(null)
  const lastWheelAtRef = useRef(0)
  const rippleSeqRef = useRef(1)

  const [status, setStatus] = useState<VirtualScreenStatus>('idle')
  const [useMseVideo, setUseMseVideo] = useState(false)
  const [forceJpegFallback, setForceJpegFallback] = useState(false)
  const [autoplayBlocked, setAutoplayBlocked] = useState(false)
  const [approvalMessage, setApprovalMessage] = useState('')
  const [projectionPrompt, setProjectionPrompt] = useState<ProjectionPromptState | null>(null)
  const [projectionRequestBusy, setProjectionRequestBusy] = useState(false)
  const [errorMessage, setErrorMessage] = useState('')
  const [errorCode, setErrorCode] = useState('')
  const [inputError, setInputError] = useState('')
  const [reconnectSeq, setReconnectSeq] = useState(0)
  const activeDisplayIsVirtualRef = useRef(false)
  const [stageSize, setStageSize] = useState<{ w: number; h: number }>({ w: 0, h: 0 })
  const [yieldedToOtherWindow, setYieldedToOtherWindow] = useState(false)
  const [hostCursorHidden, setHostCursorHidden] = useState(false)
  const [remoteCursorShape, setRemoteCursorShape] = useState<string>('default')
  const [meta, setMeta] = useState<VirtualScreenMeta | null>(null)
  const [ripples, setRipples] = useState<ClickRipple[]>([])
  const streamOwnerIdRef = useRef(
    `vs-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`,
  )
  const isPopoutWindow =
    typeof window !== 'undefined' &&
    new URLSearchParams(window.location.search).get('remote_window') === '1'
  const streamPriority = isPopoutWindow ? 2 : 1
  const phoneStreamKey = isPhone ? `${asset.id}:d${displayId}` : ''

  // Reset H.264 fallback & ownership yield flag when switching to a different device/session/display.
  useEffect(() => {
    setForceJpegFallback(false)
    setAutoplayBlocked(false)
    setYieldedToOtherWindow(false)
    setHostCursorHidden(false)
    setRemoteCursorShape('default')
    aiGestureRef.current?.clear()
  }, [asset.id, asset.source, displayId])

  // Prevent infinite reconnect ping-pong on Android single-session H.264 displays when both the
  // main window (inline workbench / PiP) and a native floating popout window target the same
  // (device_id, display_id): popout windows win over inline panes, and newer claims win ties.
  useEffect(() => {
    if (!active || !isPhone || !phoneStreamKey || typeof window === 'undefined') return
    if (yieldedToOtherWindow) return

    const ownerId = streamOwnerIdRef.current
    const STORAGE_KEY = 'astmora:screen-stream-owner'
    const claimPayload = {
      type: 'claim',
      streamKey: phoneStreamKey,
      ownerId,
      priority: streamPriority,
      ts: Date.now(),
    }

    const handleClaim = (msg: unknown) => {
      if (!msg || typeof msg !== 'object') return
      const data = msg as {
        type?: string
        streamKey?: string
        ownerId?: string
        priority?: number
        ts?: number
      }
      if (data.type !== 'claim' || data.streamKey !== phoneStreamKey) return
      if (!data.ownerId || data.ownerId === ownerId) return
      const otherPriority = typeof data.priority === 'number' ? data.priority : 1
      if (otherPriority >= streamPriority) {
        setYieldedToOtherWindow(true)
      }
    }

    let bc: BroadcastChannel | null = null
    try {
      if (typeof BroadcastChannel !== 'undefined') {
        bc = new BroadcastChannel('astmora:screen-stream-owner')
        bc.onmessage = (ev) => handleClaim(ev.data)
        bc.postMessage(claimPayload)
      }
    } catch {
      bc = null
    }

    const onStorage = (ev: StorageEvent) => {
      if (ev.key !== STORAGE_KEY || !ev.newValue) return
      try {
        handleClaim(JSON.parse(ev.newValue))
      } catch {
        // ignore malformed storage value
      }
    }
    window.addEventListener('storage', onStorage)
    try {
      window.localStorage.setItem(STORAGE_KEY, JSON.stringify(claimPayload))
    } catch {
      // ignore storage quota errors
    }

    return () => {
      window.removeEventListener('storage', onStorage)
      if (bc) {
        try {
          bc.close()
        } catch {
          // ignore
        }
      }
    }
  }, [active, isPhone, phoneStreamKey, streamPriority, yieldedToOtherWindow, reconnectSeq])

  // Also accept AI gesture events pushed via the global `/ws` bus (`astmora:device-control`)
  // as a fallback while the dedicated video stream WebSocket is handshaking.
  useEffect(() => {
    if (!active || typeof window === 'undefined') return
    const onBusEvent = (ev: Event) => {
      const detail = (ev as CustomEvent<Record<string, unknown>>).detail
      if (!detail || typeof detail !== 'object') return
      if (detail.device_id !== asset.id) return
      const gesture = detail.gesture as AiGesturePayload | undefined
      if (!gesture || typeof gesture !== 'object' || !gesture.kind) return
      if (isPhone) {
        const gDid = typeof gesture.display_id === 'number' ? gesture.display_id : 0
        if (gDid !== displayId) return
      }
      aiGestureRef.current?.pushGesture(gesture)
    }
    window.addEventListener('astmora:device-control', onBusEvent)
    return () => window.removeEventListener('astmora:device-control', onBusEvent)
  }, [active, asset.id, displayId, isPhone])

  const latestPropsRef = useRef({
    assetName: asset.name,
    assetKind: asset.kind,
    assetPlatform: asset.host_platform ?? '',
    display,
    displayId,
    fps,
    quality,
    bitrateMbps,
    isPhone,
    compact,
    matchLocalResolution,
    forceJpegFallback,
    audioEnabled,
    autoBitrate,
    localCursorMode,
    invertScroll,
    keyboardGrabActive,
  })
  latestPropsRef.current = {
    assetName: asset.name,
    assetKind: asset.kind,
    assetPlatform: asset.host_platform ?? '',
    display,
    displayId,
    fps,
    quality,
    bitrateMbps,
    isPhone,
    compact,
    matchLocalResolution,
    forceJpegFallback,
    audioEnabled,
    autoBitrate,
    localCursorMode,
    invertScroll,
    keyboardGrabActive,
  }

  const callbacksRef = useRef({
    onMetaChange,
    onControlChange,
    onVirtualSessionsChange,
    onStatusChange,
    onStatsChange,
    onNotice,
    onKeyboardGrabRelease,
    onKeyboardGrabReacquire,
    onReleaseControl,
  })
  callbacksRef.current = {
    onMetaChange,
    onControlChange,
    onVirtualSessionsChange,
    onStatusChange,
    onStatsChange,
    onNotice,
    onKeyboardGrabRelease,
    onKeyboardGrabReacquire,
    onReleaseControl,
  }

  const updateStatus = useCallback((next: VirtualScreenStatus, msg = '') => {
    setStatus(next)
    callbacksRef.current.onStatusChange?.(next, msg)
  }, [])

  const spawnRipple = useCallback((clientX: number, clientY: number, color = '#8b5cf6') => {
    const stage = stageRef.current
    if (!stage) return
    const rect = stage.getBoundingClientRect()
    const id = rippleSeqRef.current++
    const x = clientX - rect.left
    const y = clientY - rect.top
    setRipples((prev) => [...prev.slice(-4), { id, x, y, color }])
    window.setTimeout(() => {
      setRipples((prev) => prev.filter((item) => item.id !== id))
    }, 420)
  }, [])

  const sendWsJson = useCallback((msg: Record<string, unknown>) => {
    const ws = wsRef.current
    if (!ws || ws.readyState !== WebSocket.OPEN) return false
    ws.send(JSON.stringify(msg))
    return true
  }, [])

  useImperativeHandle(
    ref,
    () => ({
      sendInput: (payload) => {
        setInputError('')
        return sendWsJson({ type: 'input', payload })
      },
      sendControl: (mode, targetDisplay, reason) => {
        setInputError('')
        sendWsJson({
          type: 'control',
          mode,
          ...(targetDisplay ? { display: targetDisplay } : {}),
          ...(reason ? { reason } : {}),
        })
      },
      setResolution: (width, height, scalePercent) => {
        setInputError('')
        return sendWsJson({
          type: 'set_resolution',
          width: Math.round(width),
          height: Math.round(height),
          ...(typeof scalePercent === 'number' && scalePercent >= 100
            ? { scale_percent: Math.round(scalePercent) }
            : {}),
        })
      },
      restoreResolution: () => {
        setInputError('')
        return sendWsJson({ type: 'restore_resolution' })
      },
      refresh: () => {
        sendWsJson({ type: 'refresh' })
      },
      requestKeyframe: () => {
        sendWsJson({ type: 'keyframe' })
        sendWsJson({ type: 'refresh' })
      },
      unlockAudio: () => {
        if (!audioPlayerRef.current) {
          audioPlayerRef.current = new WebAudioPcmPlayer()
        }
        audioPlayerRef.current.unlockOnUserGesture()
      },
      resetInputs: () => {
        pointerDownRef.current = null
        if (latestPropsRef.current.isPhone) {
          sendWsJson({ type: 'input', payload: { operation: 'touch_cancel' } })
        } else {
          sendWsJson({ type: 'control', mode: 'release_inputs' })
        }
      },
      reconnect: () => {
        retryCountRef.current = 0
        setApprovalMessage('')
        setErrorMessage('')
        setErrorCode('')
        setReconnectSeq((s) => s + 1)
      },
      capturePngFile: async () => {
        const safeName = asset.name.replace(/[^a-zA-Z0-9_-]+/g, '-').toLowerCase() || 'screen'
        const player = h264PlayerRef.current
        if (player && player.getActiveBackend() !== 'none') {
          const blob = await player.capturePngBlob()
          if (blob) {
            return new File([blob], `virtual-screen-${safeName}-${Date.now()}.png`, { type: 'image/png' })
          }
        }
        const video = videoRef.current
        if (
          h264PlayerRef.current?.getActiveBackend() === 'mse' &&
          video &&
          video.videoWidth > 0 &&
          video.videoHeight > 0
        ) {
          const snapCanvas = document.createElement('canvas')
          snapCanvas.width = video.videoWidth
          snapCanvas.height = video.videoHeight
          const ctx = snapCanvas.getContext('2d')
          if (!ctx) return undefined
          ctx.drawImage(video, 0, 0, snapCanvas.width, snapCanvas.height)
          return new Promise((resolve) => {
            snapCanvas.toBlob(
              (blob) => {
                if (!blob) {
                  resolve(undefined)
                  return
                }
                resolve(new File([blob], `virtual-screen-${safeName}-${Date.now()}.png`, { type: 'image/png' }))
              },
              'image/png',
            )
          })
        }
        const canvas = canvasRef.current
        if (!canvas || canvas.width <= 0 || canvas.height <= 0) return undefined
        return new Promise((resolve) => {
          canvas.toBlob(
            (blob) => {
              if (!blob) {
                resolve(undefined)
                return
              }
              resolve(new File([blob], `virtual-screen-${safeName}-${Date.now()}.png`, { type: 'image/png' }))
            },
            'image/png',
          )
        })
      },
    }),
    [asset.name, sendWsJson],
  )

  // Reopen the capture pipeline cleanly when switching desktop monitors, toggling local-resolution
  // matching, or switching Android displayIds so decoder & display mode state reset cleanly.
  const desktopDisplayKey = isPhone
    ? `d${displayId}`
    : `${display || 'auto'}|${matchLocalResolution && !compact ? 'match' : 'native'}|${localCursorMode ? 'localcur' : 'remotecur'}`

  // Live WebSocket stream lifecycle (reuses single socket across fps/quality/bitrate changes).
  useEffect(() => {
    if (!active || yieldedToOtherWindow) {
      setUseMseVideo(false)
      setAutoplayBlocked(false)
      updateStatus('idle')
      return
    }
    let disposed = false
    let fatalClosed = false
    setAutoplayBlocked(false)
    setApprovalMessage('')
    setProjectionPrompt(null)
    setProjectionRequestBusy(false)
    setErrorMessage('')
    setErrorCode('')
    setInputError('')
    updateStatus('connecting')

    const initial = latestPropsRef.current
    const isControlSession = asset.source === 'control_session'
    const preferH264 = !forceJpegFallback && supportsNativeH264Playback()
    const initialFps = resolveEffectiveControlFps(initial.fps, preferH264)
    const params = new URLSearchParams()
    if (initial.isPhone) {
      params.set('display_id', String(initial.displayId))
    } else if (initial.display && initial.display !== 'auto') {
      params.set('display', initial.display)
    }
    const initPlatform = (initial.assetPlatform || '').trim().toLowerCase()
    // On Windows physical monitors, avoid blindly sending arbitrary window sizes (e.g. 1440×810)
    // on connect which can downgrade a crisp 1920×1080 monitor to 16:10 1440×900 with black bars.
    // Linux Wayland (`set_custom_mode`) and Windows virtual displays sync exact viewport 1:1.
    const allowInitialAutoResize = initPlatform !== 'windows'
    const localTarget =
      !initial.isPhone && !initial.compact && initial.matchLocalResolution && allowInitialAutoResize
        ? readLocalDisplayTarget(stageRef.current)
        : null
    const resolvePhoneOrDesktopMaxEdge = (
      isCompact: boolean,
      useH264: boolean,
      phone: boolean,
      mbps?: number,
    ) => {
      if (isCompact) return 960
      if (!useH264) return 1440
      if (!phone) return 3840
      if (typeof mbps === 'number' && mbps >= 20) return 3200
      return typeof mbps === 'number' && mbps >= 12 ? 2400 : 2160
    }
    const maxEdge = resolvePhoneOrDesktopMaxEdge(
      initial.compact,
      preferH264,
      initial.isPhone,
      initial.bitrateMbps,
    )
    params.set('max_edge', String(maxEdge))
    params.set('quality', String(initial.quality))
    params.set('fps', String(initialFps))
    if (!initial.isPhone) {
      // Default to host-rendered native cursor + local `cursor: none` so Windows hosts whose
      // WGC/DWM software cursor cannot be suppressed never produce two cursors on screen.
      params.set('hide_cursor', initial.localCursorMode ? 'true' : 'false')
    }
    const isExplicitVirtualTarget =
      (!initial.isPhone && initial.display.trim().toLowerCase() === '@virtual') ||
      activeDisplayIsVirtualRef.current
    if (localTarget && isExplicitVirtualTarget) {
      params.set('target_width', String(localTarget.width))
      params.set('target_height', String(localTarget.height))
      params.set('target_scale_percent', String(localTarget.scalePercent))
    }
    if (preferH264 && typeof initial.bitrateMbps === 'number' && initial.bitrateMbps > 0) {
      params.set('bitrate_kbps', String(Math.round(initial.bitrateMbps * 1000)))
    }
    if (initial.audioEnabled) {
      params.set('audio', 'true')
    }
    params.set('codec', preferH264 ? 'h264' : 'jpeg')

    const wsPath = isControlSession
      ? `/api/control/sessions/${encodeURIComponent(asset.id)}/screen/stream?${params.toString()}`
      : `/api/control/devices/${encodeURIComponent(asset.id)}/screen/stream?${params.toString()}`
    const ws = new WebSocket(isControlSession ? localWebsocketUrl(wsPath) : websocketUrl(wsPath))
    ws.binaryType = 'arraybuffer'
    wsRef.current = ws

    const initDisplay = initial.isPhone ? '' : initial.display || 'auto'
    const initDisplayId = initial.isPhone ? initial.displayId : 0
    const initFps = initialFps
    const initMaxEdge = maxEdge
    const initQuality = initial.quality
    const initBitrateKbps =
      preferH264 && typeof initial.bitrateMbps === 'number' && initial.bitrateMbps > 0
        ? Math.round(initial.bitrateMbps * 1000)
        : 0
    const initAudio = Boolean(initial.audioEnabled)

    let statsFrames = 0
    let statsBytes = 0
    let statsBackend: 'webcodecs' | 'mse' | 'jpeg' | 'none' = 'none'
    let statsLastAt = performance.now()
    let isLiveReported = false
    let lastDecodedW = 0
    let lastDecodedH = 0
    let abrIdrSignals = 0
    let abrRttSpikeStreak = 0
    let abrCalmSecs = 0
    let abrActiveKbps = initBitrateKbps > 0 ? initBitrateKbps : initial.isPhone ? 12000 : 8000
    let measuredRttMs: number | undefined
    let baselineRttMs = 0
    let transportPath: 'local' | 'direct' | 'relay' | undefined
    let pendingPingSentAt = 0
    let lastPongAt = 0
    const statsTimer = window.setInterval(() => {
      if (disposed) return
      const now = performance.now()
      const elapsedSec = Math.max(0.25, (now - statsLastAt) / 1000)
      const measuredFps = Math.round(statsFrames / elapsedSec)
      const measuredKbps = Math.round((statsBytes * 8) / elapsedSec / 1000)
      statsFrames = 0
      statsBytes = 0
      statsLastAt = now
      callbacksRef.current.onStatsChange?.({
        fps: measuredFps,
        kbps: measuredKbps,
        backend: statsBackend,
        rttMs: measuredRttMs,
        path: transportPath,
      })

      if (ws.readyState === WebSocket.OPEN && (pendingPingSentAt === 0 || now - pendingPingSentAt > 3000)) {
        pendingPingSentAt = now
        ws.send(JSON.stringify({ type: 'ping', t: now }))
      }

      // RTT + path-aware Adaptive Bitrate (ABR): soft-cap Relay to 8 Mbps, step down quickly on
      // RTT inflation or IDR bursts, and ramp smoothly once RTT stabilizes near baseline.
      const curP = latestPropsRef.current
      if (
        preferH264 &&
        curP.autoBitrate &&
        isLiveReported &&
        ws.readyState === WebSocket.OPEN &&
        statsBackend !== 'jpeg'
      ) {
        const userCeilingKbps =
          typeof curP.bitrateMbps === 'number' && curP.bitrateMbps > 0
            ? Math.round(curP.bitrateMbps * 1000)
            : curP.isPhone
              ? 12000
              : 12000
        const effectiveCeilingKbps =
          transportPath === 'relay' ? Math.min(userCeilingKbps, 10000) : userCeilingKbps
        const minKbps = Math.min(curP.isPhone ? 4000 : 2000, effectiveCeilingKbps)
        if (abrActiveKbps > effectiveCeilingKbps) {
          abrCalmSecs = 0
          abrRttSpikeStreak = 0
          abrActiveKbps = effectiveCeilingKbps
          ws.send(JSON.stringify({ type: 'config', bitrate_kbps: abrActiveKbps }))
          abrIdrSignals = 0
          return
        }
        const rttSpikedNow =
          measuredRttMs !== undefined &&
          baselineRttMs > 0 &&
          measuredRttMs > Math.max(baselineRttMs * 1.85 + 35, 115)
        abrRttSpikeStreak = rttSpikedNow ? abrRttSpikeStreak + 1 : 0
        const rttCalmForIdle =
          transportPath === 'local' ||
          (measuredRttMs !== undefined && baselineRttMs > 0 && measuredRttMs <= baselineRttMs + 20)
        const congested =
          abrIdrSignals >= 2 ||
          abrRttSpikeStreak >= 2 ||
          (!rttCalmForIdle && measuredKbps > 2600 && measuredFps > 0 && measuredFps < 14)
        abrIdrSignals = 0
        if (congested) {
          abrCalmSecs = 0
          const nextKbps = Math.max(minKbps, Math.round(abrActiveKbps * 0.78))
          if (nextKbps < abrActiveKbps - 250) {
            abrActiveKbps = nextKbps
            ws.send(JSON.stringify({ type: 'config', bitrate_kbps: abrActiveKbps }))
          }
        } else {
          const rttCalm =
            measuredRttMs === undefined ||
            baselineRttMs === 0 ||
            measuredRttMs <= baselineRttMs + 25
          abrCalmSecs = rttCalm ? abrCalmSecs + 1 : 0
          if (abrCalmSecs >= 3 && abrActiveKbps < effectiveCeilingKbps) {
            abrCalmSecs = 0
            abrActiveKbps = Math.min(effectiveCeilingKbps, Math.round(abrActiveKbps * 1.22))
            ws.send(JSON.stringify({ type: 'config', bitrate_kbps: abrActiveKbps }))
          }
        }
      } else {
        abrIdrSignals = 0
      }
    }, 1000)

    let lastKeyframeReqAt = 0
    const requestKeyframe = () => {
      const now = Date.now()
      if (now - lastKeyframeReqAt < 350) return
      lastKeyframeReqAt = now
      abrIdrSignals += 1
      if (ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ type: 'keyframe' }))
      }
    }

    let lastFrameAckSentAt = 0
    let lastFrameAckPts = 0
    let activeStreamSource = ''
    const sendFrameAck = (ptsUs: number) => {
      if (disposed || !initial.isPhone || ptsUs <= 0 || ptsUs === lastFrameAckPts) return
      // Shell H.264 peers over Mesh (`/astmora/control/1`) use server-side coalesced ACKs;
      // only send client `frame_ack` for mobile `ws_bridge` / `mediaprojection` uplinks.
      if (activeStreamSource.startsWith('shell-')) return
      const now = performance.now()
      if (now - lastFrameAckSentAt < 28 && ptsUs > lastFrameAckPts) return
      if (ws.readyState !== WebSocket.OPEN) return
      lastFrameAckSentAt = now
      lastFrameAckPts = ptsUs
      ws.send(JSON.stringify({ type: 'frame_ack', pts_us: Math.trunc(ptsUs) }))
    }

    let h264Player: WebH264Player | null = null
    if (preferH264 && canvasRef.current && videoRef.current) {
      h264Player = new WebH264Player(canvasRef.current, videoRef.current, {
        sharpen: sharpen ? (initial.isPhone ? 0.3 : 0.55) : 0,
        preferredBackend: decoderPreference,
        onBackendChange: (backend) => {
          if (!disposed) {
            statsBackend = backend
            setUseMseVideo(backend === 'mse')
          }
        },
        onRequestIdr: () => {
          if (!disposed) {
            requestKeyframe()
          }
        },
        onFramePresented: (ptsUs) => {
          sendFrameAck(ptsUs)
        },
        onAutoplayBlocked: (blocked) => {
          if (!disposed) {
            setAutoplayBlocked(blocked)
          }
        },
        onError: () => {
          if (disposed) return
          if (preferH264 && !latestPropsRef.current.forceJpegFallback) {
            callbacksRef.current.onNotice?.('当前浏览器 H.264 硬解受限，已自动切换为兼容 JPEG 模式')
            setForceJpegFallback(true)
          }
        },
        onFrameDecoded: (fw, fh, frameCount = 1) => {
          if (disposed) return
          statsFrames += Math.max(1, frameCount)
          if (statsBackend === 'none') {
            statsBackend = h264Player?.getActiveBackend() ?? 'webcodecs'
          }
          // Avoid triggering React state updates 60 times/sec on steady-state frames.
          if (!isLiveReported || (fw > 0 && fh > 0 && (fw !== lastDecodedW || fh !== lastDecodedH))) {
            if (fw > 0 && fh > 0) {
              lastDecodedW = fw
              lastDecodedH = fh
            }
            setMeta((prev) => {
              if (
                prev &&
                prev.codec === 'h264' &&
                prev.screenWidth > 0 &&
                prev.screenHeight > 0 &&
                (fw <= 0 || prev.imageWidth === fw) &&
                (fh <= 0 || prev.imageHeight === fh)
              ) {
                return prev
              }
              const curMeta = latestPropsRef.current
              const next: VirtualScreenMeta = {
                assetId: prev?.assetId || asset.id,
                name: prev?.name || curMeta.assetName,
                kind: prev?.kind || curMeta.assetKind,
                platform: prev?.platform || curMeta.assetPlatform,
                codec: 'h264',
                screenWidth: prev?.screenWidth || fw,
                screenHeight: prev?.screenHeight || fh,
                imageWidth: fw || prev?.imageWidth || 0,
                imageHeight: fh || prev?.imageHeight || 0,
                display: prev?.display ?? null,
                displayId: prev?.displayId ?? null,
                source: prev?.source || 'h264',
              }
              callbacksRef.current.onMetaChange?.(next)
              return next
            })
            if (!isLiveReported) {
              isLiveReported = true
              setApprovalMessage('')
              setProjectionPrompt(null)
              setProjectionRequestBusy(false)
              setErrorMessage('')
              setErrorCode('')
              updateStatus('live')
            }
          }
        },
      })
      h264PlayerRef.current = h264Player
      const initBackend = h264Player.getActiveBackend()
      statsBackend = initBackend
      setUseMseVideo(initBackend === 'mse')
    } else {
      setUseMseVideo(false)
    }

    const paintNextFrame = (buffer: ArrayBuffer) => {
      if (disposed) return
      statsBytes += buffer.byteLength
      if (isAudioWsPacket(buffer)) {
        if (latestPropsRef.current.audioEnabled) {
          const audioPkt = parseAudioWsPacket(buffer)
          if (audioPkt) {
            if (!audioPlayerRef.current) {
              audioPlayerRef.current = new WebAudioPcmPlayer()
            }
            audioPlayerRef.current.pushPacket(audioPkt)
          }
        }
        return
      }
      if (isH264WsPacket(buffer)) {
        const pkt = parseH264WsPacket(buffer)
        if (!pkt || pkt.data.byteLength === 0) return
        if (h264Player) {
          if (statsBackend === 'jpeg' || statsBackend === 'none') {
            const activeBackend = h264Player.getActiveBackend()
            statsBackend = activeBackend
            setUseMseVideo(activeBackend === 'mse')
          }
          const curFps = resolveEffectiveControlFps(latestPropsRef.current.fps, true)
          h264Player.pushAu(pkt.data, pkt.width, pkt.height, pkt.ptsUs, pkt.keyframe, curFps)
        }
        return
      }
      statsBackend = 'jpeg'
      statsFrames += 1
      setUseMseVideo(false)
      if (decodingFrameRef.current) {
        pendingFrameRef.current = buffer
        return
      }
      decodingFrameRef.current = true
      const head = new Uint8Array(buffer, 0, Math.min(4, buffer.byteLength))
      const mime = head[0] === 0x89 && head[1] === 0x50 ? 'image/png' : 'image/jpeg'
      const blob = new Blob([buffer], { type: mime })
      void createImageBitmap(blob)
        .then((bitmap) => {
          if (disposed) {
            bitmap.close()
            return
          }
          const canvas = canvasRef.current
          if (canvas) {
            if (!h264Player || !h264Player.drawBitmap(bitmap)) {
              if (canvas.width !== bitmap.width || canvas.height !== bitmap.height) {
                canvas.width = bitmap.width
                canvas.height = bitmap.height
              }
              const ctx = canvas.getContext('2d')
              if (ctx) {
                ctx.imageSmoothingEnabled = true
                ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height)
              }
            }
          }
          setMeta((prev) => {
            if (prev && prev.screenWidth > 0 && prev.screenHeight > 0) return prev
            const curMeta = latestPropsRef.current
            const fallback: VirtualScreenMeta = {
              assetId: asset.id,
              name: curMeta.assetName,
              kind: curMeta.assetKind,
              platform: curMeta.assetPlatform,
              codec: 'jpeg',
              screenWidth: bitmap.width,
              screenHeight: bitmap.height,
              imageWidth: bitmap.width,
              imageHeight: bitmap.height,
              display: null,
              displayId: initial.isPhone ? initial.displayId : null,
              source: '',
            }
            callbacksRef.current.onMetaChange?.(fallback)
            return fallback
          })
          bitmap.close()
          setApprovalMessage('')
          setProjectionPrompt(null)
          setProjectionRequestBusy(false)
          setErrorMessage('')
          setErrorCode('')
          updateStatus('live')
        })
        .catch(() => {})
        .finally(() => {
          decodingFrameRef.current = false
          const queued = pendingFrameRef.current
          if (queued && !disposed) {
            pendingFrameRef.current = null
            paintNextFrame(queued)
          }
        })
    }

    ws.onopen = () => {
      if (disposed) return
      retryCountRef.current = 0
      const cur = latestPropsRef.current
      const curDisplay = cur.isPhone ? '' : cur.display || 'auto'
      const curDisplayId = cur.isPhone ? cur.displayId : 0
      const openFps = resolveEffectiveControlFps(cur.fps, preferH264)
      const openMaxEdge = resolvePhoneOrDesktopMaxEdge(
        cur.compact,
        preferH264,
        cur.isPhone,
        cur.bitrateMbps,
      )
      const openBitrateKbps =
        preferH264 && typeof cur.bitrateMbps === 'number' && cur.bitrateMbps > 0
          ? Math.round(cur.bitrateMbps * 1000)
          : 0
      // Only send `config` when props changed between WS dial and open; query string already
      // configures the initial stream cleanly without triggering a duplicate startup IDR burst.
      if (
        curDisplay !== initDisplay ||
        curDisplayId !== initDisplayId ||
        openFps !== initFps ||
        openMaxEdge !== initMaxEdge ||
        cur.quality !== initQuality ||
        openBitrateKbps !== initBitrateKbps
      ) {
        ws.send(
          JSON.stringify({
            type: 'config',
            ...(cur.isPhone ? { display_id: cur.displayId } : { display: cur.display || 'auto' }),
            max_edge: openMaxEdge,
            quality: cur.quality,
            fps: openFps,
            ...(openBitrateKbps > 0 ? { bitrate_kbps: openBitrateKbps } : {}),
          }),
        )
      }
      if (Boolean(cur.audioEnabled) || Boolean(cur.audioEnabled) !== initAudio) {
        ws.send(JSON.stringify({ type: 'audio', enabled: Boolean(cur.audioEnabled) }))
      }
    }

    ws.onmessage = (event) => {
      if (disposed) return
      if (event.data instanceof ArrayBuffer) {
        paintNextFrame(event.data)
        return
      }
      if (typeof event.data !== 'string') return
      try {
        const msg = JSON.parse(event.data) as {
          type?: string
          t?: number
          path?: 'local' | 'direct' | 'relay'
          rtt_ms?: number
          assetId?: string
          name?: string
          kind?: string
          platform?: string
          codec?: string
          screenWidth?: number
          screenHeight?: number
          imageWidth?: number
          imageHeight?: number
          display?: unknown
          displayId?: number | null
          source?: string
          shellPrivileged?: boolean
          projectionActive?: boolean
          projectionAvailable?: boolean
          cursorHidden?: boolean
          shape?: string
          controlState?: DesktopControlState | null
          displays?: DesktopDisplayInfo[]
          sessions?: unknown[]
          gesture?: AiGesturePayload
          message?: string
          code?: string
          fatal?: boolean
          deviceName?: string
          promptSent?: boolean
          launchedDirect?: boolean
          apkOutdated?: boolean
          accessibilityConnected?: boolean
          lastError?: string
        }
        if (msg.type === 'pong') {
          pendingPingSentAt = 0
          lastPongAt = performance.now()
          if (typeof msg.t === 'number' && Number.isFinite(msg.t)) {
            const sample = Math.max(0, Math.round(lastPongAt - msg.t))
            measuredRttMs =
              measuredRttMs === undefined ? sample : Math.round(measuredRttMs * 0.65 + sample * 0.35)
            const eff = Math.max(1, sample)
            baselineRttMs =
              baselineRttMs === 0 ? eff : Math.min(baselineRttMs * 0.995 + eff * 0.005, eff)
          }
          return
        }
        if (msg.type === 'transport') {
          if (msg.path === 'local' || msg.path === 'direct' || msg.path === 'relay') {
            transportPath = msg.path
          }
          const pongStale = lastPongAt === 0 || performance.now() - lastPongAt > 3000
          if (
            (measuredRttMs === undefined || pongStale) &&
            typeof msg.rtt_ms === 'number' &&
            Number.isFinite(msg.rtt_ms)
          ) {
            const sample = Math.max(0, Math.round(msg.rtt_ms))
            measuredRttMs =
              measuredRttMs === undefined ? sample : Math.round(measuredRttMs * 0.65 + sample * 0.35)
            const eff = Math.max(1, sample)
            baselineRttMs =
              baselineRttMs === 0 ? eff : Math.min(baselineRttMs * 0.995 + eff * 0.005, eff)
          }
          return
        }
        if (msg.type === 'projection_required') {
          const prompt: ProjectionPromptState = {
            deviceName: msg.deviceName || latestPropsRef.current.assetName || asset.name,
            promptSent: Boolean(msg.promptSent),
            launchedDirect: Boolean(msg.launchedDirect),
            apkOutdated: Boolean(msg.apkOutdated),
            accessibilityConnected:
              typeof msg.accessibilityConnected === 'boolean' ? msg.accessibilityConnected : true,
            lastError: msg.lastError || '',
            message:
              msg.message ||
              '免 Root / 免 Shizuku 手机需在手机点一次「立即开始」授权屏幕投屏，以启用 60fps 硬件 H.264 流畅远控',
          }
          setProjectionPrompt(prompt)
          setProjectionRequestBusy(false)
          setApprovalMessage('')
          setErrorMessage('')
          setErrorCode('')
          isLiveReported = false
          updateStatus('connecting', prompt.message)
          return
        }
        if (msg.type === 'projection_ready') {
          const readyText = msg.message || '已获得手机投屏授权，正在建立 60fps H.264 画面…'
          setProjectionPrompt(null)
          setProjectionRequestBusy(false)
          setApprovalMessage('')
          setErrorMessage('')
          setErrorCode('')
          updateStatus('connecting', readyText)
          return
        }
        if (msg.type === 'approval_pending') {
          const pendingText = msg.message || '已向对方发送跨组远程控制请求，等待对方点击确认授权…'
          setApprovalMessage(pendingText)
          setErrorMessage('')
          setErrorCode('')
          updateStatus('connecting', pendingText)
          return
        }
        if (msg.type === 'approval_granted') {
          const grantedText = msg.message || '对方已确认授权，正在建立画面…'
          setApprovalMessage('')
          updateStatus('connecting', grantedText)
          return
        }
        if (msg.type === 'meta') {
          if (typeof msg.source === 'string' && msg.source.length > 0) {
            activeStreamSource = msg.source
          }
          setApprovalMessage('')
          const curMeta = latestPropsRef.current
          const nextCodec = msg.codec || 'h264'
          // If a phone stream fell back from H.264 (which requested 1920px) to JPEG snapshot mode,
          // immediately downshift resolution & quality so the fallback stream stays snappy.
          if (
            curMeta.isPhone &&
            nextCodec === 'jpeg' &&
            msg.source !== 'android_a11y' &&
            Number(msg.imageHeight || 0) > 1000 &&
            ws.readyState === WebSocket.OPEN
          ) {
            ws.send(
              JSON.stringify({
                type: 'config',
                display_id: curMeta.displayId,
                max_edge: 860,
                quality: 62,
                fps: 12,
              }),
            )
          }
          const nextMeta: VirtualScreenMeta = {
            assetId: msg.assetId || asset.id,
            name: msg.name || curMeta.assetName,
            kind: msg.kind || curMeta.assetKind,
            platform: msg.platform || curMeta.assetPlatform,
            codec: nextCodec,
            screenWidth: Number(msg.screenWidth || 0),
            screenHeight: Number(msg.screenHeight || 0),
            imageWidth: Number(msg.imageWidth || 0),
            imageHeight: Number(msg.imageHeight || 0),
            display: msg.display ?? null,
            displayId: typeof msg.displayId === 'number' ? msg.displayId : null,
            source: msg.source || '',
            shellPrivileged:
              typeof msg.shellPrivileged === 'boolean' ? msg.shellPrivileged : undefined,
            projectionActive:
              typeof msg.projectionActive === 'boolean' ? msg.projectionActive : undefined,
            projectionAvailable:
              typeof msg.projectionAvailable === 'boolean' ? msg.projectionAvailable : undefined,
          }
          setHostCursorHidden(Boolean(latestPropsRef.current.localCursorMode && msg.cursorHidden))
          setMeta((prev) => {
            const merged: VirtualScreenMeta = {
              ...nextMeta,
              screenWidth: nextMeta.screenWidth || prev?.screenWidth || 0,
              screenHeight: nextMeta.screenHeight || prev?.screenHeight || 0,
            }
            callbacksRef.current.onMetaChange?.(merged)
            return merged
          })
        } else if (msg.type === 'cursor' && typeof msg.shape === 'string') {
          if (latestPropsRef.current.localCursorMode) {
            setHostCursorHidden(true)
            setRemoteCursorShape(msg.shape || 'default')
          }
        } else if (msg.type === 'ai_gesture' && msg.gesture) {
          aiGestureRef.current?.pushGesture(msg.gesture)
        } else if (msg.type === 'control') {
          if (Array.isArray(msg.displays)) {
            const selDisp = latestPropsRef.current.display
            const activeDisp =
              (selDisp && selDisp !== 'auto'
                ? msg.displays.find((d) => d.name.toLowerCase() === selDisp.toLowerCase())
                : undefined) ??
              msg.displays.find((d) => d.primary) ??
              msg.displays[0]
            activeDisplayIsVirtualRef.current = Boolean(activeDisp?.is_virtual)
          }
          callbacksRef.current.onControlChange?.(
            msg.controlState ?? null,
            Array.isArray(msg.displays) ? msg.displays : undefined,
          )
        } else if (msg.type === 'virtual_sessions') {
          const list = Array.isArray(msg.sessions)
            ? msg.sessions
                .map(normalizeVirtualSession)
                .filter((item): item is AndroidVirtualSession => item !== null)
            : []
          callbacksRef.current.onVirtualSessionsChange?.(list)
        } else if (msg.type === 'error') {
          const err = msg.message || '隔离屏画面采集失败'
          const code = msg.code || ''
          const isVirtualDisplayClosed =
            initial.isPhone &&
            initial.displayId > 0 &&
            (err.includes('virtual_display_closed') ||
              err.includes('virtual_display_attach_failed') ||
              err.includes('virtual_display_host_unavailable') ||
              err.includes('已关闭'))
          const isFatal =
            Boolean(msg.fatal) ||
            isVirtualDisplayClosed ||
            code === 'approval_denied' ||
            code === 'approval_timeout' ||
            code === 'approval_unavailable'
          if (isFatal) {
            fatalClosed = true
          }
          setApprovalMessage('')
          setErrorCode(isVirtualDisplayClosed ? 'virtual_display_closed' : code)
          setErrorMessage(isVirtualDisplayClosed ? `平行隔离屏 #${initial.displayId} 已关闭` : err)
          updateStatus('error', isVirtualDisplayClosed ? `平行隔离屏 #${initial.displayId} 已关闭` : err)
        } else if (msg.type === 'notice' && msg.message) {
          callbacksRef.current.onNotice?.(msg.message)
        } else if (msg.type === 'input_error') {
          const err = msg.message || '输入指令发送失败'
          setInputError(err)
          window.setTimeout(() => {
            setInputError((cur) => (cur === err ? '' : cur))
          }, 3500)
        }
      } catch {
        // Ignore malformed text frames.
      }
    }

    const handleOnline = () => {
      if (disposed) return
      if (!wsRef.current || wsRef.current.readyState === WebSocket.CLOSED) {
        if (retryTimerRef.current !== null) {
          window.clearTimeout(retryTimerRef.current)
          retryTimerRef.current = null
        }
        retryCountRef.current = 0
        setReconnectSeq((s) => s + 1)
      }
    }
    window.addEventListener('online', handleOnline)

    ws.onclose = () => {
      if (disposed) return
      if (wsRef.current === ws) wsRef.current = null
      if (fatalClosed) {
        return
      }
      retryCountRef.current += 1
      if (initial.isPhone && initial.displayId > 0 && !isLiveReported && retryCountRef.current >= 4) {
        fatalClosed = true
        const closedMsg = `平行隔离屏 #${initial.displayId} 已关闭或不可用`
        setErrorCode('virtual_display_closed')
        setErrorMessage(closedMsg)
        updateStatus('error', closedMsg)
        return
      }
      const delay = computeControlReconnectDelayMs(retryCountRef.current - 1)
      updateStatus('connecting', retryCountRef.current >= 4 ? '正在尝试重连隔离屏…' : '')
      retryTimerRef.current = window.setTimeout(() => {
        retryTimerRef.current = null
        setReconnectSeq((s) => s + 1)
      }, delay)
    }

    ws.onerror = () => {
      if (disposed || fatalClosed) return
      updateStatus('connecting', '隔离屏连接重连中…')
    }

    return () => {
      disposed = true
      window.clearInterval(statsTimer)
      window.removeEventListener('online', handleOnline)
      if (retryTimerRef.current !== null) {
        window.clearTimeout(retryTimerRef.current)
        retryTimerRef.current = null
      }
      if (h264Player) {
        h264Player.destroy()
        if (h264PlayerRef.current === h264Player) {
          h264PlayerRef.current = null
        }
      }
      if (audioPlayerRef.current) {
        audioPlayerRef.current.destroy()
        audioPlayerRef.current = null
      }
      decodingFrameRef.current = false
      pendingFrameRef.current = null
      if (wsRef.current === ws) wsRef.current = null
      if (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING) {
        ws.close()
      }
    }
  }, [
    active,
    asset.id,
    asset.source,
    desktopDisplayKey,
    forceJpegFallback,
    isPhone,
    decoderPreference,
    reconnectSeq,
    updateStatus,
    yieldedToOtherWindow,
  ])

  // Track live stage container dimensions so tiny residual aspect mismatches (e.g. 40px header
  // bar on a fixed 1080p physical monitor or 16px-aligned phone streams) auto-fill cleanly.
  useEffect(() => {
    const el = stageRef.current
    if (!el) return
    const measure = () => {
      const r = el.getBoundingClientRect()
      const w = Math.round(r.width)
      const h = Math.round(r.height)
      setStageSize((prev) => (prev.w === w && prev.h === h ? prev : { w, h }))
    }
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const ro = new ResizeObserver(measure)
    ro.observe(el)
    return () => ro.disconnect()
  }, [])

  // Dynamic window-level 1:1 display resolution matching (like RDP Dynamic Display Resize):
  // tracks last requested target in refs so snapped EDID modes or other viewers never cause
  // meta->useEffect->set_resolution feedback storms.
  const lastRequestedResRef = useRef<{
    display: string
    width: number
    height: number
    scale: number
  } | null>(null)
  const latestMetaDimsRef = useRef<{ width: number; height: number }>({ width: 0, height: 0 })
  latestMetaDimsRef.current = {
    width: meta?.screenWidth || 0,
    height: meta?.screenHeight || 0,
  }

  useEffect(() => {
    if (isPhone || compact || !active || !matchLocalResolution || status !== 'live') {
      lastRequestedResRef.current = null
      return
    }
    const el = stageRef.current
    if (!el || typeof ResizeObserver === 'undefined') return
    let timer: number | null = null
    const scheduleSync = (delayMs: number, isResizeEvent: boolean) => {
      if (timer !== null) window.clearTimeout(timer)
      timer = window.setTimeout(() => {
        timer = null
        const ws = wsRef.current
        if (!ws || ws.readyState !== WebSocket.OPEN) return
        if (!activeDisplayIsVirtualRef.current) return
        if (document.visibilityState !== 'visible') return
        if (isResizeEvent && !document.hasFocus()) return
        const target = readLocalDisplayTarget(el)
        if (!target) return
        const prevReq = lastRequestedResRef.current
        if (
          prevReq &&
          prevReq.display === display &&
          Math.abs(target.width - prevReq.width) < 16 &&
          Math.abs(target.height - prevReq.height) < 16 &&
          prevReq.scale === target.scalePercent
        ) {
          return
        }
        const curMeta = latestMetaDimsRef.current
        if (
          Math.abs(target.width - curMeta.width) < 16 &&
          Math.abs(target.height - curMeta.height) < 16
        ) {
          lastRequestedResRef.current = {
            display,
            width: target.width,
            height: target.height,
            scale: target.scalePercent,
          }
          return
        }
        lastRequestedResRef.current = {
          display,
          width: target.width,
          height: target.height,
          scale: target.scalePercent,
        }
        ws.send(
          JSON.stringify({
            type: 'set_resolution',
            width: target.width,
            height: target.height,
            scale_percent: target.scalePercent,
          }),
        )
      }, delayMs)
    }
    scheduleSync(240, false)
    const ro = new ResizeObserver(() => scheduleSync(450, true))
    ro.observe(el)
    return () => {
      ro.disconnect()
      if (timer !== null) window.clearTimeout(timer)
      lastRequestedResRef.current = null
    }
  }, [active, asset.id, compact, display, isPhone, matchLocalResolution, status])

  // Live-update GPU CAS text sharpening without tearing down the stream.
  useEffect(() => {
    h264PlayerRef.current?.setSharpen(sharpen ? (isPhone ? 0.3 : 0.55) : 0)
  }, [isPhone, sharpen])

  // Hot-toggle live remote audio streaming without tearing down the video WebSocket.
  useEffect(() => {
    if (audioEnabled) {
      if (!audioPlayerRef.current) {
        audioPlayerRef.current = new WebAudioPcmPlayer()
      }
      audioPlayerRef.current.setMuted(false)
      audioPlayerRef.current.ensureRunning()
    } else if (audioPlayerRef.current) {
      audioPlayerRef.current.setMuted(true)
      audioPlayerRef.current.reset()
    }
    const ws = wsRef.current
    if (!active || !ws || ws.readyState !== WebSocket.OPEN) return
    ws.send(JSON.stringify({ type: 'audio', enabled: Boolean(audioEnabled) }))
  }, [active, audioEnabled])

  // Hot-update stream display_id / quality / fps / bitrate without tearing down the WebSocket.
  useEffect(() => {
    const ws = wsRef.current
    if (!active || !ws || ws.readyState !== WebSocket.OPEN) return
    const useH264 =
      (asset.source === 'control' || asset.source === 'control_session') &&
      !forceJpegFallback &&
      supportsNativeH264Playback()
    ws.send(
      JSON.stringify({
        type: 'config',
        ...(isPhone ? { display_id: displayId } : { display: display || 'auto' }),
        max_edge: compact
          ? 960
          : useH264
            ? isPhone
              ? typeof bitrateMbps === 'number' && bitrateMbps >= 20
                ? 3200
                : typeof bitrateMbps === 'number' && bitrateMbps >= 12
                  ? 2400
                  : 2160
              : 3840
            : 1440,
        quality,
        fps: resolveEffectiveControlFps(fps, useH264),
        ...(useH264 && typeof bitrateMbps === 'number' && bitrateMbps > 0
          ? { bitrate_kbps: Math.round(bitrateMbps * 1000) }
          : {}),
      }),
    )
  }, [active, asset.source, bitrateMbps, compact, display, displayId, forceJpegFallback, fps, isPhone, matchLocalResolution, quality])

  const screenWidth = meta?.screenWidth || (isPhone ? 1080 : 1920)
  const screenHeight = meta?.screenHeight || (isPhone ? 2400 : 1080)
  const mediaWidth = meta?.imageWidth || screenWidth
  const mediaHeight = meta?.imageHeight || screenHeight
  // Eliminate thin residual black bars (<= 8% aspect mismatch, e.g. 40px top bar on a fixed
  // 1080p physical monitor or 16px-aligned mobile video) by snapping contain -> fill while
  // keeping 100% pixel-accurate pointer mapping; large mismatches still preserve aspect ratio.
  const effectiveFitMode: VirtualScreenFitMode =
    fitMode === 'contain' &&
    stageSize.w > 0 &&
    stageSize.h > 0 &&
    mediaWidth > 0 &&
    mediaHeight > 0 &&
    Math.abs(stageSize.w / stageSize.h / (mediaWidth / mediaHeight) - 1) <= 0.08
      ? 'stretch'
      : fitMode
  const effectivePlatform = (meta?.platform || asset.host_platform || '').trim().toLowerCase()
  const useRealtimeMouse =
    !isPhone && (effectivePlatform === 'windows' || effectivePlatform === 'linux')
  const isLoopbackSelfControl =
    Boolean(asset.is_local) &&
    typeof window !== 'undefined' &&
    isLoopbackHost(window.location.hostname)
  const activeDisplayName =
    !isPhone && typeof meta?.display === 'string' && meta.display.trim()
      ? meta.display.trim()
      : !isPhone && display && display !== 'auto'
        ? display
        : undefined

  const resolveMediaPoint = useCallback(
    (clientX: number, clientY: number) => {
      const target = useMseVideo ? videoRef.current : canvasRef.current
      if (!target) return null
      return mapClientPointToScreen(
        clientX,
        clientY,
        target.getBoundingClientRect(),
        screenWidth,
        screenHeight,
        effectiveFitMode,
      )
    },
    [effectiveFitMode, screenHeight, screenWidth, useMseVideo],
  )

  const clearLongPressTimer = useCallback(() => {
    if (longPressTimerRef.current !== null) {
      window.clearTimeout(longPressTimerRef.current)
      longPressTimerRef.current = null
    }
  }, [])

  const clearMoveTimer = useCallback(() => {
    if (moveFlushTimerRef.current !== null) {
      window.clearTimeout(moveFlushTimerRef.current)
      moveFlushTimerRef.current = null
    }
    pendingMoveRef.current = null
  }, [])

  useEffect(() => {
    return () => {
      clearLongPressTimer()
      clearMoveTimer()
    }
  }, [clearLongPressTimer, clearMoveTimer])

  const emitMovePoint = useCallback(
    (x: number, y: number, isPhoneTouch: boolean, dispId: number, dispName?: string) => {
      if (x === lastMoveSentRef.current.x && y === lastMoveSentRef.current.y) return
      lastMoveSentRef.current = { at: performance.now(), x, y }
      if (isPhoneTouch) {
        sendWsJson({
          type: 'input',
          payload: {
            operation: 'touch_move',
            x,
            y,
            ...(dispId > 0 ? { displayId: dispId } : {}),
          },
        })
      } else {
        sendWsJson({
          type: 'input',
          payload: {
            kind: 'mouse',
            action: 'move',
            x,
            y,
            ...(dispName ? { display: dispName } : {}),
          },
        })
      }
    },
    [sendWsJson],
  )

  const handlePointerDown = (e: ReactPointerEvent<HTMLElement>) => {
    clearMoveTimer()
    h264PlayerRef.current?.ensurePlaying()
    setAutoplayBlocked(false)
    if (!interactive) return
    e.currentTarget.focus({ preventScroll: true })
    if (!isPhone && status === 'live' && !keyboardGrabActive) {
      callbacksRef.current.onKeyboardGrabReacquire?.()
    }
    const isTouch = e.pointerType === 'touch'
    if (isTouch && !isPhone) {
      activeTouchesRef.current.set(e.pointerId, { clientX: e.clientX, clientY: e.clientY })
      if (activeTouchesRef.current.size >= 2) {
        // Two-finger gesture on mobile Web -> switch to desktop scroll and cancel single-finger down/long-press.
        clearLongPressTimer()
        const down = pointerDownRef.current
        if (down) {
          down.canceledByMultiTouch = true
          if (down.sentRealtimeDown) {
            down.sentRealtimeDown = false
            sendWsJson({
              type: 'input',
              payload: {
                kind: 'mouse',
                action: 'up',
                button: down.buttonName ?? 'left',
                ...(activeDisplayName ? { display: activeDisplayName } : {}),
              },
            })
          }
        }
        const pts = Array.from(activeTouchesRef.current.values())
        twoFingerMidYRef.current = (pts[0].clientY + pts[1].clientY) / 2
        return
      }
    }

    if (isPhone && e.button === 2) {
      sendWsJson({
        type: 'input',
        payload: {
          operation: 'key',
          key: 'back',
          ...(displayId > 0 ? { displayId } : {}),
        },
      })
      spawnRipple(e.clientX, e.clientY, '#f59e0b')
      return
    }
    const pt = resolveMediaPoint(e.clientX, e.clientY)
    const effectiveButton = isTouch && !isPhone && touchRightClickMode ? 2 : e.button
    const btn = mouseButtonName(effectiveButton)
    const supportsRealtimePhoneShellInput =
      isPhone &&
      meta?.codec === 'h264' &&
      meta?.source !== 'ws_bridge' &&
      meta?.source !== 'android_mediaprojection_h264'
    const useRealtimePhone = supportsRealtimePhoneShellInput && e.button === 0 && Boolean(pt)
    // For touch controlling Desktop: wait on single-finger down so 2-finger scroll & long-press right-click
    // never emit accidental left mouse down events.
    const sendImmediateDesktopDown = Boolean(useRealtimeMouse && !isTouch && pt)
    pointerDownRef.current = {
      pointerId: e.pointerId,
      pointerType: e.pointerType,
      clientX: e.clientX,
      clientY: e.clientY,
      downAt: performance.now(),
      button: effectiveButton,
      pt,
      sentRealtimeDown: sendImmediateDesktopDown,
      sentRealtimePhoneTouch: useRealtimePhone,
      buttonName: btn,
    }
    try {
      e.currentTarget.setPointerCapture(e.pointerId)
    } catch {
      // Ignore synthetic events without pointer capture support.
    }
    if (isTouch && !isPhone && pt && !touchRightClickMode) {
      clearLongPressTimer()
      const startClientX = e.clientX
      const startClientY = e.clientY
      longPressTimerRef.current = window.setTimeout(() => {
        longPressTimerRef.current = null
        const cur = pointerDownRef.current
        if (!cur || cur.pointerId !== e.pointerId || cur.canceledByMultiTouch || !cur.pt) return
        cur.longPressFired = true
        sendWsJson({
          type: 'input',
          payload: {
            kind: 'mouse',
            action: 'click',
            button: 'right',
            x: cur.pt.x,
            y: cur.pt.y,
            ...(activeDisplayName ? { display: activeDisplayName } : {}),
          },
        })
        spawnRipple(startClientX, startClientY, '#f59e0b')
      }, 450)
      return
    }
    if (useRealtimePhone && pt) {
      lastMoveSentRef.current = { at: performance.now(), x: pt.x, y: pt.y }
      sendWsJson({
        type: 'input',
        payload: {
          operation: 'touch_down',
          x: pt.x,
          y: pt.y,
          ...(displayId > 0 ? { displayId } : {}),
        },
      })
      spawnRipple(e.clientX, e.clientY, '#38bdf8')
      return
    }
    if (sendImmediateDesktopDown && pt) {
      lastMoveSentRef.current = { at: performance.now(), x: pt.x, y: pt.y }
      sendWsJson({
        type: 'input',
        payload: {
          kind: 'mouse',
          action: 'down',
          button: btn,
          x: pt.x,
          y: pt.y,
          ...(activeDisplayName ? { display: activeDisplayName } : {}),
        },
      })
    }
  }

  const handlePointerMove = (e: ReactPointerEvent<HTMLElement>) => {
    if (!interactive) return
    if (e.pointerType === 'touch' && !isPhone) {
      if (activeTouchesRef.current.has(e.pointerId)) {
        activeTouchesRef.current.set(e.pointerId, { clientX: e.clientX, clientY: e.clientY })
      }
      if (activeTouchesRef.current.size >= 2) {
        const pts = Array.from(activeTouchesRef.current.values())
        const midY = (pts[0].clientY + pts[1].clientY) / 2
        const midX = (pts[0].clientX + pts[1].clientX) / 2
        if (twoFingerMidYRef.current !== null) {
          const dyPx = midY - twoFingerMidYRef.current
          if (Math.abs(dyPx) >= 14) {
            const now = Date.now()
            if (now - lastWheelAtRef.current >= 45) {
              lastWheelAtRef.current = now
              twoFingerMidYRef.current = midY
              const pt = resolveMediaPoint(midX, midY)
              if (pt) {
                sendWsJson({
                  type: 'input',
                  payload: {
                    kind: 'mouse',
                    action: 'scroll',
                    x: pt.x,
                    y: pt.y,
                    dy: dyPx > 0 ? 3 : -3,
                    ...(activeDisplayName ? { display: activeDisplayName } : {}),
                  },
                })
              }
            }
          }
        } else {
          twoFingerMidYRef.current = midY
        }
        return
      }
      const downTouch = pointerDownRef.current
      if (
        downTouch &&
        downTouch.pointerId === e.pointerId &&
        Math.hypot(e.clientX - downTouch.clientX, e.clientY - downTouch.clientY) > 10
      ) {
        clearLongPressTimer()
      }
      return
    }
    const down = pointerDownRef.current
    if (down?.sentRealtimePhoneTouch) {
      const pt = resolveMediaPoint(e.clientX, e.clientY)
      if (!pt) return
      const now = performance.now()
      const elapsed = now - lastMoveSentRef.current.at
      if (elapsed < 8) {
        pendingMoveRef.current = {
          x: pt.x,
          y: pt.y,
          isPhoneTouch: true,
          displayId,
          display: activeDisplayName,
        }
        if (moveFlushTimerRef.current === null) {
          moveFlushTimerRef.current = window.setTimeout(() => {
            moveFlushTimerRef.current = null
            const pend = pendingMoveRef.current
            pendingMoveRef.current = null
            if (pend) {
              emitMovePoint(pend.x, pend.y, pend.isPhoneTouch, pend.displayId, pend.display)
            }
          }, Math.max(1, 8 - elapsed))
        }
        return
      }
      pendingMoveRef.current = null
      emitMovePoint(pt.x, pt.y, true, displayId, activeDisplayName)
      return
    }
    if (isLoopbackSelfControl && !down) return
    if (!useRealtimeMouse) return
    const pt = resolveMediaPoint(e.clientX, e.clientY)
    if (!pt) return
    const now = performance.now()
    const elapsed = now - lastMoveSentRef.current.at
    // 125Hz mouse tracking with trailing flush so rapid cursor stops always land at final pixel.
    if (elapsed < 8) {
      pendingMoveRef.current = {
        x: pt.x,
        y: pt.y,
        isPhoneTouch: false,
        displayId,
        display: activeDisplayName,
      }
      if (moveFlushTimerRef.current === null) {
        moveFlushTimerRef.current = window.setTimeout(() => {
          moveFlushTimerRef.current = null
          const pend = pendingMoveRef.current
          pendingMoveRef.current = null
          if (pend) {
            emitMovePoint(pend.x, pend.y, pend.isPhoneTouch, pend.displayId, pend.display)
          }
        }, Math.max(1, 8 - elapsed))
      }
      return
    }
    pendingMoveRef.current = null
    emitMovePoint(pt.x, pt.y, false, displayId, activeDisplayName)
  }

  const handlePointerUp = (e: ReactPointerEvent<HTMLElement>) => {
    clearLongPressTimer()
    clearMoveTimer()
    if (e.pointerType === 'touch') {
      activeTouchesRef.current.delete(e.pointerId)
      if (activeTouchesRef.current.size < 2) {
        twoFingerMidYRef.current = null
      }
    }
    const down = pointerDownRef.current
    if (down && down.pointerId === e.pointerId) {
      pointerDownRef.current = null
    }
    try {
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId)
      }
    } catch {
      // Ignore release errors.
    }
    if (!interactive || !down || down.pointerId !== e.pointerId) return
    if (down.longPressFired || down.canceledByMultiTouch) return
    const endPt = resolveMediaPoint(e.clientX, e.clientY)

    if (down.sentRealtimePhoneTouch) {
      const pt = endPt ?? down.pt
      if (pt) {
        // Flush final moved point before touch_up so rapid swipes/flings keep accurate exit velocity.
        if (
          Math.abs(pt.x - lastMoveSentRef.current.x) > 2 ||
          Math.abs(pt.y - lastMoveSentRef.current.y) > 2
        ) {
          emitMovePoint(pt.x, pt.y, true, displayId, activeDisplayName)
        }
        sendWsJson({
          type: 'input',
          payload: {
            operation: 'touch_up',
            x: pt.x,
            y: pt.y,
            ...(displayId > 0 ? { displayId } : {}),
          },
        })
      }
      return
    }

    if (down.sentRealtimeDown) {
      const pt = endPt ?? down.pt
      sendWsJson({
        type: 'input',
        payload: {
          kind: 'mouse',
          action: 'up',
          button: down.buttonName ?? mouseButtonName(down.button),
          ...(pt ? { x: pt.x, y: pt.y } : {}),
          ...(activeDisplayName ? { display: activeDisplayName } : {}),
        },
      })
      return
    }

    const dist = Math.hypot(e.clientX - down.clientX, e.clientY - down.clientY)

    if (dist > 10 && down.pt && endPt) {
      if (isPhone) {
        const dragMs = performance.now() - down.downAt
        const swipeDurationMs = Math.round(Math.max(85, Math.min(180, dragMs * 0.65)))
        sendWsJson({
          type: 'input',
          payload: {
            operation: 'swipe',
            x: down.pt.x,
            y: down.pt.y,
            x2: endPt.x,
            y2: endPt.y,
            durationMs: swipeDurationMs,
            ...(displayId > 0 ? { displayId } : {}),
          },
        })
      } else {
        sendWsJson({
          type: 'input',
          payload: {
            kind: 'drag',
            x: down.pt.x,
            y: down.pt.y,
            x2: endPt.x,
            y2: endPt.y,
            button: mouseButtonName(down.button),
            ...(activeDisplayName ? { display: activeDisplayName } : {}),
          },
        })
      }
      if (isPhone) {
        spawnRipple(e.clientX, e.clientY, '#3b82f6')
      }
      return
    }

    if (!endPt) return
    const now = Date.now()
    const isDouble =
      down.button === 0 &&
      now - lastTapRef.current.at < 320 &&
      Math.hypot(e.clientX - lastTapRef.current.x, e.clientY - lastTapRef.current.y) < 12
    lastTapRef.current = { at: now, x: e.clientX, y: e.clientY }

    if (isPhone) {
      sendWsJson({
        type: 'input',
        payload: {
          operation: 'tap',
          x: endPt.x,
          y: endPt.y,
          ...(displayId > 0 ? { displayId } : {}),
        },
      })
      spawnRipple(e.clientX, e.clientY, down.button === 2 ? '#f59e0b' : '#38bdf8')
    } else {
      const btn = mouseButtonName(down.button)
      sendWsJson({
        type: 'input',
        payload: {
          kind: 'mouse',
          action: isDouble && btn === 'left' ? 'double' : 'click',
          button: btn,
          x: endPt.x,
          y: endPt.y,
          ...(activeDisplayName ? { display: activeDisplayName } : {}),
        },
      })
    }
  }

  const handlePointerCancel = (e: ReactPointerEvent<HTMLElement>) => {
    clearLongPressTimer()
    if (e.pointerType === 'touch') {
      activeTouchesRef.current.delete(e.pointerId)
      if (activeTouchesRef.current.size < 2) {
        twoFingerMidYRef.current = null
      }
    }
    const down = pointerDownRef.current
    if (down && down.pointerId === e.pointerId) {
      pointerDownRef.current = null
    }
    try {
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId)
      }
    } catch {
      // Ignore.
    }
    if (down?.sentRealtimePhoneTouch && interactive) {
      sendWsJson({
        type: 'input',
        payload: {
          operation: 'touch_cancel',
          ...(displayId > 0 ? { displayId } : {}),
        },
      })
      return
    }
    if (down?.sentRealtimeDown && interactive) {
      sendWsJson({
        type: 'input',
        payload: {
          kind: 'mouse',
          action: 'up',
          button: down.buttonName ?? mouseButtonName(down.button),
          ...(activeDisplayName ? { display: activeDisplayName } : {}),
        },
      })
    }
  }

  const handleWheel = (e: ReactWheelEvent<HTMLElement>) => {
    if (!interactive) return
    e.preventDefault()
    if (Math.abs(e.deltaY) < 4) return
    const now = Date.now()
    const supportsRealtimePhoneShellInput =
      isPhone &&
      meta?.codec === 'h264' &&
      meta?.source !== 'ws_bridge' &&
      meta?.source !== 'android_mediaprojection_h264'
    const minWheelInterval = isPhone && !supportsRealtimePhoneShellInput ? 150 : 25
    if (now - lastWheelAtRef.current < minWheelInterval) return
    lastWheelAtRef.current = now
    const pt = resolveMediaPoint(e.clientX, e.clientY)
    if (!pt) return
    if (isPhone) {
      if (supportsRealtimePhoneShellInput) {
        if (e.ctrlKey) {
          sendWsJson({
            type: 'input',
            payload: {
              operation: 'pinch',
              x: pt.x,
              y: pt.y,
              delta: Math.round(-e.deltaY),
              ...(displayId > 0 ? { displayId } : {}),
            },
          })
        } else {
          const phoneWheelSign = invertScroll ? -1 : 1
          sendWsJson({
            type: 'input',
            payload: {
              operation: 'wheel',
              x: pt.x,
              y: pt.y,
              dy: Math.round(-e.deltaY * phoneWheelSign),
              ...(displayId > 0 ? { displayId } : {}),
            },
          })
        }
      } else {
        const downDir = invertScroll ? 'up' : 'down'
        const upDir = invertScroll ? 'down' : 'up'
        sendWsJson({
          type: 'input',
          payload: {
            operation: 'scroll',
            direction: e.deltaY > 0 ? downDir : upDir,
            ...(displayId > 0 ? { displayId } : {}),
          },
        })
      }
    } else {
      const rawLines =
        e.deltaMode === 1 ? e.deltaY : e.deltaMode === 2 ? e.deltaY * 6 : e.deltaY / 40
      const mag = Math.max(1, Math.min(6, Math.round(Math.abs(rawLines) || 1)))
      const dirSign = invertScroll ? -1 : 1
      sendWsJson({
        type: 'input',
        payload: {
          kind: 'mouse',
          action: 'scroll',
          x: pt.x,
          y: pt.y,
          // Host desktop backends treat positive `dy` as scroll-down and negative `dy` as scroll-up.
          dy: (e.deltaY > 0 ? mag : -mag) * dirSign,
          ...(activeDisplayName ? { display: activeDisplayName } : {}),
        },
      })
    }
  }

  // Keyboard grab lifecycle: engages W3C Keyboard Lock (in browser fullscreen) + native Windows
  // WH_KEYBOARD_LL hook (in Tauri desktop) so Win+shortcuts / Alt+Tab / Ctrl+W go straight to the
  // remote host, and releases cleanly on double-tap Win, blur, or exit.
  useEffect(() => {
    const engage = Boolean(keyboardGrabActive && interactive && active && !isPhone && status === 'live')
    const navKb = getBrowserKeyboardLockApi()
    if (engage) {
      const mediaEl = useMseVideo ? videoRef.current : canvasRef.current
      mediaEl?.focus({ preventScroll: true })
      if (document.fullscreenElement && navKb?.lock) {
        void navKb.lock().catch(() => {})
      }
      void setRemoteKeyboardGrab(true)
    } else {
      try {
        navKb?.unlock?.()
      } catch {
        // ignore
      }
      void setRemoteKeyboardGrab(false)
    }
    return () => {
      try {
        navKb?.unlock?.()
      } catch {
        // ignore
      }
      void setRemoteKeyboardGrab(false)
    }
  }, [active, interactive, isPhone, keyboardGrabActive, status, useMseVideo])

  // Double-tap standalone Alt escape hatch: immediately releases mouse/keyboard inputs,
  // exits pointer lock, blurs the canvas, and switches host controls back to read-only.
  useEffect(() => {
    if (!active || !interactive || status !== 'live') return
    const tracker = createDoubleAltTracker(420)

    const releaseAll = () => {
      clearMoveTimer()
      clearLongPressTimer()
      pointerDownRef.current = null
      if (isPhone) {
        sendWsJson({
          type: 'input',
          payload: {
            operation: 'touch_cancel',
            ...(displayId > 0 ? { displayId } : {}),
          },
        })
      } else {
        sendWsJson({ type: 'control', mode: 'release_inputs' })
      }
      if (typeof document !== 'undefined' && document.pointerLockElement) {
        try {
          document.exitPointerLock()
        } catch {
          // ignore
        }
      }
      canvasRef.current?.blur()
      videoRef.current?.blur()
      if (latestPropsRef.current.keyboardGrabActive) {
        callbacksRef.current.onKeyboardGrabRelease?.()
      }
      callbacksRef.current.onReleaseControl?.()
      callbacksRef.current.onNotice?.('已双击 Alt 释放鼠键控制（已切为只读）')
    }

    const onKeyDown = (e: KeyboardEvent) => {
      tracker.onKeyDown(e.key, e.code, e.repeat, e.altKey)
    }
    const onKeyUp = (e: KeyboardEvent) => {
      if (tracker.onKeyUp(e.key, e.code, performance.now())) {
        e.preventDefault()
        e.stopPropagation()
        releaseAll()
      }
    }
    const onBlur = () => {
      tracker.reset()
    }

    window.addEventListener('keydown', onKeyDown, true)
    window.addEventListener('keyup', onKeyUp, true)
    window.addEventListener('blur', onBlur)
    return () => {
      window.removeEventListener('keydown', onKeyDown, true)
      window.removeEventListener('keyup', onKeyUp, true)
      window.removeEventListener('blur', onBlur)
    }
  }, [active, clearLongPressTimer, clearMoveTimer, displayId, interactive, isPhone, sendWsJson, status])

  // Unified desktop keyboard + Win-shortcut + double-tap-Win release handler (keeps focus intact
  // in fullscreen and receives native Windows WH_KEYBOARD_LL grabbed hotkeys from Tauri).
  useEffect(() => {
    if (!active || !interactive || isPhone || status !== 'live') return
    let winDown = false
    let winComboUsed = false
    let lastWinTapAt = 0
    let singleWinTimer: number | null = null

    const clearSingleWinTimer = () => {
      if (singleWinTimer !== null) {
        window.clearTimeout(singleWinTimer)
        singleWinTimer = null
      }
    }

    const scheduleStandaloneWinTap = () => {
      clearSingleWinTimer()
      singleWinTimer = window.setTimeout(() => {
        singleWinTimer = null
        sendWsJson({
          type: 'input',
          payload: { kind: 'key', key: 'super' },
        })
      }, 230)
    }

    const isEditableTarget = (el: EventTarget | null): boolean => {
      const node = el instanceof HTMLElement ? el : null
      return Boolean(
        node &&
          (node.tagName === 'INPUT' ||
            node.tagName === 'TEXTAREA' ||
            node.tagName === 'SELECT' ||
            node.isContentEditable),
      )
    }

    const shouldCaptureKeyboard = (target: EventTarget | null): boolean => {
      if (isEditableTarget(target)) return false
      if (latestPropsRef.current.keyboardGrabActive || document.fullscreenElement) return true
      const ae = document.activeElement
      return (
        ae === canvasRef.current ||
        ae === videoRef.current ||
        ae === stageRef.current ||
        ae === document.body
      )
    }

    const onKeyDown = (e: KeyboardEvent) => {
      if (!shouldCaptureKeyboard(e.target)) return
      if (e.key === 'Meta' || e.code === 'MetaLeft' || e.code === 'MetaRight') {
        e.preventDefault()
        if (!e.repeat) {
          winDown = true
          winComboUsed = false
          // Cancel a pending single-Win tap as soon as the 2nd press of a double-tap begins.
          if (latestPropsRef.current.keyboardGrabActive && performance.now() - lastWinTapAt <= 420) {
            clearSingleWinTimer()
          }
        }
        return
      }
      if (e.key === 'Shift' || e.key === 'Control' || e.key === 'Alt') {
        if (latestPropsRef.current.keyboardGrabActive) e.preventDefault()
        return
      }
      e.preventDefault()
      const metaHeld = e.metaKey || winDown
      if (metaHeld) {
        winComboUsed = true
        lastWinTapAt = 0
        clearSingleWinTimer()
      }
      const hasModifier = e.ctrlKey || e.altKey || metaHeld
      if (!hasModifier && e.key.length === 1) {
        sendWsJson({
          type: 'input',
          payload: { kind: 'text', text: e.key, submit: false },
        })
        return
      }
      const mapped = mapDesktopKeyName(e.key, e.code)
      if (!mapped) return
      const parts: string[] = []
      if (e.ctrlKey) parts.push('ctrl')
      if (e.altKey) parts.push('alt')
      if (e.shiftKey && (hasModifier || mapped.length > 1)) parts.push('shift')
      if (metaHeld) parts.push('super')
      parts.push(mapped)
      sendWsJson({
        type: 'input',
        payload: {
          kind: parts.length > 1 ? 'hotkey' : 'key',
          key: parts.join('+'),
        },
      })
    }

    const onKeyUp = (e: KeyboardEvent) => {
      if (e.key === 'Meta' || e.code === 'MetaLeft' || e.code === 'MetaRight') {
        if (!shouldCaptureKeyboard(e.target) && !winDown) return
        e.preventDefault()
        const wasCombo = winComboUsed
        winDown = false
        winComboUsed = false
        if (!wasCombo) {
          const now = performance.now()
          if (latestPropsRef.current.keyboardGrabActive && now - lastWinTapAt <= 420) {
            lastWinTapAt = 0
            clearSingleWinTimer()
            callbacksRef.current.onKeyboardGrabRelease?.()
            return
          }
          lastWinTapAt = now
          scheduleStandaloneWinTap()
        }
      }
    }

    const onWindowBlur = () => {
      winDown = false
      winComboUsed = false
      clearSingleWinTimer()
    }

    window.addEventListener('keydown', onKeyDown, true)
    window.addEventListener('keyup', onKeyUp, true)
    window.addEventListener('blur', onWindowBlur)

    // Listen for native Windows WH_KEYBOARD_LL grabbed Win/Alt+Tab events from Tauri shell.
    const tauriListen = getTauriEventListen()
    let cancelled = false
    const unlisteners: Array<() => void> = []
    if (tauriListen) {
      void tauriListen('remote://grab-key', (ev) => {
        if (cancelled) return
        const p = ev.payload ?? {}
        const kind = typeof p.kind === 'string' ? p.kind : ''
        if (kind === 'win_tap') {
          scheduleStandaloneWinTap()
          return
        }
        const key = typeof p.key === 'string' ? p.key : ''
        if (key) {
          clearSingleWinTimer()
          sendWsJson({
            type: 'input',
            payload: { kind: kind === 'hotkey' ? 'hotkey' : 'key', key },
          })
        }
      }).then((fn) => {
        if (cancelled) fn()
        else unlisteners.push(fn)
      })
      void tauriListen('remote://grab-released', (ev) => {
        if (cancelled) return
        clearSingleWinTimer()
        lastWinTapAt = 0
        const reason = typeof ev.payload?.reason === 'string' ? ev.payload.reason : ''
        if (reason === 'double_alt') {
          clearMoveTimer()
          clearLongPressTimer()
          pointerDownRef.current = null
          sendWsJson({ type: 'control', mode: 'release_inputs' })
          callbacksRef.current.onKeyboardGrabRelease?.()
          callbacksRef.current.onReleaseControl?.()
          return
        }
        callbacksRef.current.onKeyboardGrabRelease?.()
      }).then((fn) => {
        if (cancelled) fn()
        else unlisteners.push(fn)
      })
    }

    return () => {
      cancelled = true
      clearSingleWinTimer()
      window.removeEventListener('keydown', onKeyDown, true)
      window.removeEventListener('keyup', onKeyUp, true)
      window.removeEventListener('blur', onWindowBlur)
      for (const fn of unlisteners) fn()
    }
  }, [active, interactive, isPhone, sendWsJson, status])

  const handleKeyDown = (e: ReactKeyboardEvent<HTMLElement>) => {
    if (!interactive || !isPhone) return
    const target = e.target instanceof HTMLElement ? e.target : null
    if (target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)) {
      return
    }
    if (e.key === 'Shift' || e.key === 'Control' || e.key === 'Alt' || e.key === 'Meta') {
      return
    }
    e.preventDefault()
    if (e.key === 'Escape') {
      sendWsJson({ type: 'input', payload: { operation: 'key', key: 'back' } })
    } else if (e.key === 'Enter') {
      sendWsJson({ type: 'input', payload: { operation: 'key', key: 'enter' } })
    } else if (e.key === 'Backspace') {
      sendWsJson({ type: 'input', payload: { operation: 'key', key: 'del' } })
    } else if (!e.ctrlKey && !e.altKey && !e.metaKey && e.key.length === 1) {
      sendWsJson({ type: 'input', payload: { operation: 'type', text: e.key, submit: false } })
    }
  }

  const fitClass =
    effectiveFitMode === 'cover'
      ? 'object-cover'
      : effectiveFitMode === 'stretch'
        ? 'object-fill'
        : 'object-contain'
  // under object-contain instead of shrinking to a small centered box with wide margins.
  const mediaSizeClass = 'h-full w-full will-change-transform'
  // Default (`localCursorMode=false`): host renders its true native OS cursor and viewer hides
  // the local OS cursor (`cursor: none` on stage + media) so two cursors can NEVER appear.
  // Optional `localCursorMode=true`: only renders local synced cursor when host confirmed hidden.
  const useLocalSyncedCursor =
    interactive && !isPhone && status === 'live' && localCursorMode && hostCursorHidden
  const hideLocalCursor = shouldHideLocalCursor({
    interactive,
    isPhone,
    status,
    useLocalSyncedCursor,
    isLoopbackSelfControl,
  })
  const mediaStyle = useLocalSyncedCursor
    ? { cursor: remoteCursorShape }
    : hideLocalCursor
      ? { cursor: 'none' }
      : undefined
  const mediaCursorClass = interactive
    ? isPhone
      ? 'cursor-pointer touch-none'
      : status === 'live'
        ? hideLocalCursor
          ? 'cursor-none touch-none'
          : 'cursor-default touch-none'
        : 'cursor-default touch-none'
    : 'cursor-default'

  return (
    <div
      ref={stageRef}
      onContextMenu={(e) => e.preventDefault()}
      style={hideLocalCursor ? { cursor: 'none' } : undefined}
      className={`relative flex min-h-0 flex-1 items-center justify-center overflow-hidden select-none ${
        hideLocalCursor ? 'cursor-none ' : ''
      }${
        fillContainer
          ? status === 'live'
            ? 'h-full w-full bg-transparent'
            : 'h-full w-full bg-panel dark:bg-[#090c10]'
          : 'bg-panel/85 dark:bg-[#090c10]'
      }`}
    >
      <canvas
        ref={canvasRef}
        tabIndex={0}
        aria-label={`${asset.name} 隔离屏画布`}
        onContextMenu={(e) => e.preventDefault()}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onPointerCancel={handlePointerCancel}
        onWheel={handleWheel}
        onKeyDown={handleKeyDown}
        style={mediaStyle}
        className={`${useMseVideo ? 'hidden' : 'block'} ${mediaSizeClass} ${fitClass} outline-none ${mediaCursorClass}`}
      />
      <video
        ref={videoRef}
        tabIndex={0}
        muted
        playsInline
        autoPlay
        aria-label={`${asset.name} 隔离屏视频流`}
        onContextMenu={(e) => e.preventDefault()}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onPointerCancel={handlePointerCancel}
        onWheel={handleWheel}
        onKeyDown={handleKeyDown}
        style={mediaStyle}
        className={`${useMseVideo ? 'block' : 'hidden'} ${mediaSizeClass} ${fitClass} outline-none ${mediaCursorClass}`}
      />

      <AiGestureOverlay
        ref={aiGestureRef}
        stageRef={stageRef}
        getMediaEl={() => (useMseVideo ? videoRef.current : canvasRef.current)}
        screenWidth={screenWidth}
        screenHeight={screenHeight}
        fitMode={effectiveFitMode}
      />
      {ripples.map((r) => (
        <span
          key={r.id}
          aria-hidden
          style={{ left: r.x, top: r.y, borderColor: r.color }}
          className="pointer-events-none absolute size-6 -translate-x-1/2 -translate-y-1/2 animate-ping rounded-full border-2 opacity-80"
        />
      ))}

      {projectionPrompt && (
        <div
          data-tauri-drag-region="false"
          onPointerDown={(e) => e.stopPropagation()}
          className="absolute inset-0 z-25 flex flex-col items-center justify-center gap-3 bg-[#090d16]/94 px-5 text-center backdrop-blur-md"
        >
          <div className="flex h-11 w-11 items-center justify-center rounded-2xl border border-sky-400/35 bg-sky-500/15 text-sky-300 shadow-[0_0_24px_rgba(56,189,248,0.2)]">
            <Cast className="size-5" />
          </div>
          <div className="space-y-1">
            <div className="text-[13px] font-semibold text-white">
              {projectionPrompt.apkOutdated
                ? '请先更新手机端 Astmora'
                : projectionPrompt.promptSent
                  ? '请在手机上点击「立即开始」'
                  : '开启免 Root 流畅投屏 (60fps H.264)'}
            </div>
            <p className="max-w-[260px] text-[11.5px] leading-relaxed text-slate-300">
              {projectionPrompt.message}
            </p>
          </div>
          {projectionPrompt.promptSent && !projectionPrompt.apkOutdated && (
            <div className="inline-flex items-center gap-1.5 rounded-full border border-sky-400/30 bg-sky-500/12 px-3 py-1 text-[11px] text-sky-200">
              <Loader2 className="size-3 animate-spin text-sky-300" />
              <span>等待手机确认，同意后自动切入 60fps</span>
            </div>
          )}
          {!projectionPrompt.accessibilityConnected && !projectionPrompt.apkOutdated && (
            <div className="max-w-[260px] rounded-xl border border-amber-400/30 bg-amber-500/12 px-2.5 py-1.5 text-[11px] leading-relaxed text-amber-200">
              提示：手机尚未开启 Astmora 无障碍服务，开启后才支持远程点击与滑动操作
            </div>
          )}
          {projectionPrompt.lastError && (
            <div className="max-w-[260px] rounded-xl border border-rose-400/30 bg-rose-500/12 px-2.5 py-1.5 text-[11px] leading-relaxed text-rose-200">
              {projectionPrompt.lastError}
            </div>
          )}
          {!projectionPrompt.apkOutdated && (
            <button
              type="button"
              disabled={projectionRequestBusy}
              onClick={() => {
                setProjectionRequestBusy(true)
                const sent = sendWsJson({ type: 'request_projection' })
                if (!sent) {
                  setProjectionRequestBusy(false)
                  setReconnectSeq((s) => s + 1)
                }
              }}
              className="inline-flex items-center gap-1.5 rounded-xl bg-sky-600 px-3.5 py-2 text-xs font-medium text-white shadow-md transition hover:bg-sky-500 disabled:opacity-50"
            >
              <Cast className="size-3.5" />
              <span>
                {projectionRequestBusy
                  ? '正在发送到手机…'
                  : projectionPrompt.promptSent
                    ? '重新在手机弹出授权框'
                    : '一键在手机弹出投屏授权'}
              </span>
            </button>
          )}
          {!projectionPrompt.apkOutdated && (
            <p className="max-w-[250px] text-[10.5px] leading-relaxed text-slate-400">
              也可手动打开手机 Astmora → 设置 → 本机权限与无障碍 → 流畅远控投屏
            </p>
          )}
        </div>
      )}

      {status === 'connecting' && !projectionPrompt && Boolean(meta?.imageWidth) && (
        <div className="pointer-events-none absolute top-3 left-1/2 z-20 flex -translate-x-1/2 items-center gap-2 rounded-full border border-amber-500/35 bg-popover/95 px-3 py-1 text-[11px] font-medium text-amber-700 shadow-[var(--shadow-popover)] backdrop-blur-md dark:text-amber-200">
          <Loader2 className="size-3.5 animate-spin text-amber-500 dark:text-amber-300" />
          <span>{approvalMessage || '网络波动，正在重新连接…'}</span>
        </div>
      )}

      {status === 'connecting' && !projectionPrompt && !meta?.imageWidth && (
        <div className="pointer-events-none absolute inset-0 flex flex-col items-center justify-center gap-2.5 bg-background/85 px-4 text-center text-xs text-foreground backdrop-blur-xs">
          {approvalMessage ? (
            <>
              <div className="flex items-center gap-2 rounded-full border border-amber-500/35 bg-amber-500/12 px-3 py-1 text-amber-700 dark:text-amber-200">
                <ShieldAlert className="size-4 animate-pulse text-amber-500 dark:text-amber-300" />
                <span className="font-medium">跨组远控 · 等待对方确认</span>
              </div>
              <p className="max-w-sm leading-relaxed text-muted-foreground">{approvalMessage}</p>
            </>
          ) : (
            <>
              <Loader2 className="size-5 animate-spin text-brand dark:text-brand-bright" />
              <span className="text-muted-foreground">正在连接 {asset.name} 隔离屏…</span>
            </>
          )}
        </div>
      )}

      {autoplayBlocked && useMseVideo && status !== 'error' && (
        <div className="absolute inset-0 z-20 flex items-center justify-center bg-background/70 backdrop-blur-xs">
          <button
            type="button"
            onClick={() => {
              h264PlayerRef.current?.ensurePlaying()
              setAutoplayBlocked(false)
            }}
            className="inline-flex items-center gap-2 rounded-full bg-brand px-4 py-2 text-xs font-medium text-on-brand shadow-[var(--shadow-popover)] transition hover:bg-brand/90"
          >
            <Play size={14} className="fill-current" />
            <span>点击画面恢复实时播放</span>
          </button>
        </div>
      )}

      {yieldedToOtherWindow && active && (
        <div className="absolute inset-0 z-20 flex flex-col items-center justify-center gap-2.5 bg-background/88 px-4 text-center backdrop-blur-xs">
          <p className="max-w-xs text-xs leading-relaxed text-muted-foreground">
            画面已在独立远控窗口中显示，已暂停此窗口串流以避免抢占断连
          </p>
          <button
            type="button"
            onClick={() => {
              retryCountRef.current = 0
              setYieldedToOtherWindow(false)
              setReconnectSeq((s) => s + 1)
            }}
            className="inline-flex items-center gap-1.5 rounded-lg bg-brand px-3 py-1.5 text-xs font-medium text-on-brand shadow-xs transition hover:bg-brand/90"
          >
            <RefreshCw size={12} />
            接回此窗口显示
          </button>
        </div>
      )}

      {status === 'error' && errorMessage && (
        <div className="absolute inset-0 flex flex-col items-center justify-center gap-2.5 bg-background/88 px-4 text-center backdrop-blur-xs">
          <AlertTriangle className="size-5 text-amber-500 dark:text-amber-400" />
          <p className="max-w-xs text-xs leading-relaxed text-muted-foreground">{errorMessage}</p>
          <button
            type="button"
            onClick={() => {
              retryCountRef.current = 0
              setApprovalMessage('')
              setErrorMessage('')
              setErrorCode('')
              setReconnectSeq((s) => s + 1)
            }}
            className="inline-flex items-center gap-1.5 rounded-lg border border-border-accent bg-card px-3 py-1.5 text-xs font-medium text-foreground shadow-xs transition hover:bg-accent"
          >
            <RefreshCw size={12} />
            {errorCode.startsWith('approval_') ? '重新请求授权' : '重新连接'}
          </button>
        </div>
      )}

      {inputError && (
        <div className="pointer-events-none absolute inset-x-3 bottom-2 flex justify-center">
          <div className="rounded-lg border border-amber-500/40 bg-popover/95 px-2.5 py-1 text-[11px] text-amber-700 shadow-[var(--shadow-popover)] dark:text-amber-200">
            {inputError}
          </div>
        </div>
      )}
    </div>
  )
})
