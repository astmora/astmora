import { AlertTriangle, Loader2, Play, RefreshCw, ShieldAlert } from 'lucide-react'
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
import { localWebsocketUrl, websocketUrl } from '@/server-base'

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
}

export type VirtualScreenStatus = 'idle' | 'connecting' | 'live' | 'error'

export type VirtualScreenFitMode = 'contain' | 'cover' | 'stretch'

export type VirtualScreenStats = {
  fps: number
  kbps: number
  backend: 'webcodecs' | 'mse' | 'jpeg' | 'none'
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

function mapDesktopKeyName(key: string): string | null {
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
    case ' ':
      return 'space'
    default:
      if (/^F([1-9]|1[0-2])$/.test(key)) return key
      if (key.length === 1) return key.toLowerCase()
      return null
  }
}

function readLocalDisplayTarget(
  stageEl?: HTMLElement | null,
): { width: number; height: number; scalePercent: number } | null {
  if (typeof window === 'undefined' || !window.screen) return null
  const dpr =
    Number.isFinite(window.devicePixelRatio) && window.devicePixelRatio > 0
      ? window.devicePixelRatio
      : 1
  // Prefer the actual remote-control stage viewport dimensions (like RDP Dynamic Display Resize)
  // so 1440×860 / 1920×1080 windows render crisp 1:1 pixels with zero blurry downscaling.
  const rect = stageEl?.getBoundingClientRect()
  const cssW = rect && rect.width >= 640 ? rect.width : window.screen.width
  const cssH = rect && rect.height >= 420 ? rect.height : window.screen.height
  const rawW = Math.round(cssW * dpr)
  const rawH = Math.round(cssH * dpr)
  if (rawW < 640 || rawH < 480) return null
  const width = Math.min(3840, Math.max(960, rawW & ~1))
  const height = Math.min(2160, Math.max(600, rawH & ~1))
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
  const lastWheelAtRef = useRef(0)
  const rippleSeqRef = useRef(1)

  const [status, setStatus] = useState<VirtualScreenStatus>('idle')
  const [useMseVideo, setUseMseVideo] = useState(false)
  const [forceJpegFallback, setForceJpegFallback] = useState(false)
  const [autoplayBlocked, setAutoplayBlocked] = useState(false)
  const [approvalMessage, setApprovalMessage] = useState('')
  const [errorMessage, setErrorMessage] = useState('')
  const [errorCode, setErrorCode] = useState('')
  const [inputError, setInputError] = useState('')
  const [reconnectSeq, setReconnectSeq] = useState(0)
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
  }

  const callbacksRef = useRef({
    onMetaChange,
    onControlChange,
    onVirtualSessionsChange,
    onStatusChange,
    onStatsChange,
    onNotice,
  })
  callbacksRef.current = {
    onMetaChange,
    onControlChange,
    onVirtualSessionsChange,
    onStatusChange,
    onStatsChange,
    onNotice,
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
    : `${display || 'auto'}|${matchLocalResolution && !compact ? 'match' : 'native'}`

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
    const localTarget =
      !initial.isPhone && !initial.compact && initial.matchLocalResolution
        ? readLocalDisplayTarget(stageRef.current)
        : null
    const maxEdge = initial.compact
      ? 960
      : preferH264
        ? initial.isPhone
          ? 1920
          : 3840
        : 1440
    params.set('max_edge', String(maxEdge))
    params.set('quality', String(initial.quality))
    params.set('fps', String(initialFps))
    if (!initial.isPhone) {
      // Request 0ms single-cursor mode (host omits captured cursor & emits live CSS cursor shapes).
      params.set('hide_cursor', 'true')
    }
    if (localTarget) {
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

    let statsFrames = 0
    let statsBytes = 0
    let statsBackend: 'webcodecs' | 'mse' | 'jpeg' | 'none' = 'none'
    let statsLastAt = performance.now()
    let isLiveReported = false
    let lastDecodedW = 0
    let lastDecodedH = 0
    let abrIdrSignals = 0
    let abrCalmSecs = 0
    let abrActiveKbps =
      typeof initial.bitrateMbps === 'number' && initial.bitrateMbps > 0
        ? Math.round(initial.bitrateMbps * 1000)
        : 8000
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
      })

      // Adaptive Bitrate (ABR): smoothly step down on congestion/IDR-reset bursts and ramp back
      // up once link stabilizes, bounded strictly within [3 Mbps, user ceiling].
      const curP = latestPropsRef.current
      if (
        preferH264 &&
        !curP.isPhone &&
        curP.autoBitrate &&
        isLiveReported &&
        ws.readyState === WebSocket.OPEN &&
        statsBackend !== 'jpeg'
      ) {
        const ceilingKbps =
          typeof curP.bitrateMbps === 'number' && curP.bitrateMbps > 0
            ? Math.round(curP.bitrateMbps * 1000)
            : 8000
        const minKbps = Math.min(3000, ceilingKbps)
        const congested =
          abrIdrSignals >= 2 || (measuredKbps > 2200 && measuredFps > 0 && measuredFps < 14)
        abrIdrSignals = 0
        if (congested) {
          abrCalmSecs = 0
          const nextKbps = Math.max(minKbps, Math.round(abrActiveKbps * 0.75))
          if (nextKbps < abrActiveKbps - 250) {
            abrActiveKbps = nextKbps
            ws.send(JSON.stringify({ type: 'config', bitrate_kbps: abrActiveKbps }))
          }
        } else {
          abrCalmSecs += 1
          if (abrCalmSecs >= 6 && abrActiveKbps < ceilingKbps) {
            abrCalmSecs = 0
            abrActiveKbps = Math.min(ceilingKbps, Math.round(abrActiveKbps * 1.18))
            ws.send(JSON.stringify({ type: 'config', bitrate_kbps: abrActiveKbps }))
          }
        }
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

    let h264Player: WebH264Player | null = null
    if (preferH264 && canvasRef.current && videoRef.current) {
      h264Player = new WebH264Player(canvasRef.current, videoRef.current, {
        sharpen: !initial.isPhone && sharpen,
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
      const openFps = resolveEffectiveControlFps(cur.fps, preferH264)
      const openMaxEdge = cur.compact
        ? 960
        : preferH264
          ? cur.isPhone
            ? 1920
            : 3840
          : 1440
      ws.send(
        JSON.stringify({
          type: 'config',
          ...(cur.isPhone ? { display_id: cur.displayId } : { display: cur.display || 'auto' }),
          max_edge: openMaxEdge,
          quality: cur.quality,
          fps: openFps,
          ...(preferH264 && typeof cur.bitrateMbps === 'number' && cur.bitrateMbps > 0
            ? { bitrate_kbps: Math.round(cur.bitrateMbps * 1000) }
            : {}),
        }),
      )
      if (cur.audioEnabled) {
        ws.send(JSON.stringify({ type: 'audio', enabled: true }))
      }
      requestKeyframe()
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
          cursorHidden?: boolean
          shape?: string
          controlState?: DesktopControlState | null
          displays?: DesktopDisplayInfo[]
          sessions?: unknown[]
          gesture?: AiGesturePayload
          message?: string
          code?: string
          fatal?: boolean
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
          setApprovalMessage('')
          const curMeta = latestPropsRef.current
          const nextCodec = msg.codec || 'h264'
          // If a phone stream fell back from H.264 (which requested 1920px) to JPEG snapshot mode,
          // immediately downshift resolution & quality so the fallback stream stays snappy.
          if (
            curMeta.isPhone &&
            nextCodec === 'jpeg' &&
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
          }
          setHostCursorHidden(Boolean(msg.cursorHidden))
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
          setHostCursorHidden(true)
          setRemoteCursorShape(msg.shape || 'default')
        } else if (msg.type === 'ai_gesture' && msg.gesture) {
          aiGestureRef.current?.pushGesture(msg.gesture)
        } else if (msg.type === 'control') {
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
          const err = msg.message || '虚拟屏画面采集失败'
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
          setErrorMessage(isVirtualDisplayClosed ? `平行虚拟屏 #${initial.displayId} 已关闭` : err)
          updateStatus('error', isVirtualDisplayClosed ? `平行虚拟屏 #${initial.displayId} 已关闭` : err)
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
        const closedMsg = `平行虚拟屏 #${initial.displayId} 已关闭或不可用`
        setErrorCode('virtual_display_closed')
        setErrorMessage(closedMsg)
        updateStatus('error', closedMsg)
        return
      }
      const delay = computeControlReconnectDelayMs(retryCountRef.current - 1)
      updateStatus('connecting', retryCountRef.current >= 4 ? '正在尝试重连虚拟屏…' : '')
      retryTimerRef.current = window.setTimeout(() => {
        retryTimerRef.current = null
        setReconnectSeq((s) => s + 1)
      }, delay)
    }

    ws.onerror = () => {
      if (disposed || fatalClosed) return
      updateStatus('connecting', '虚拟屏连接重连中…')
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

  // Dynamic window-level 1:1 display resolution matching (like RDP Dynamic Display Resize):
  // when resizing/maximizing the desktop remote window, debounce 500ms and align host pixels 1:1.
  useEffect(() => {
    if (isPhone || compact || !active || !matchLocalResolution || status !== 'live') return
    const el = stageRef.current
    if (!el || typeof ResizeObserver === 'undefined') return
    let timer: number | null = null
    let lastSentW = meta?.screenWidth || 0
    let lastSentH = meta?.screenHeight || 0
    const ro = new ResizeObserver(() => {
      if (timer !== null) window.clearTimeout(timer)
      timer = window.setTimeout(() => {
        timer = null
        const ws = wsRef.current
        if (!ws || ws.readyState !== WebSocket.OPEN) return
        const target = readLocalDisplayTarget(el)
        if (!target) return
        if (Math.abs(target.width - lastSentW) < 48 && Math.abs(target.height - lastSentH) < 48) {
          return
        }
        lastSentW = target.width
        lastSentH = target.height
        ws.send(
          JSON.stringify({
            type: 'set_resolution',
            width: target.width,
            height: target.height,
            scale_percent: target.scalePercent,
          }),
        )
      }, 500)
    })
    ro.observe(el)
    return () => {
      ro.disconnect()
      if (timer !== null) window.clearTimeout(timer)
    }
  }, [active, compact, isPhone, matchLocalResolution, meta?.screenHeight, meta?.screenWidth, status])

  // Live-update GPU CAS text sharpening without tearing down the stream.
  useEffect(() => {
    h264PlayerRef.current?.setSharpen(!isPhone && sharpen)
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
        max_edge: compact ? 960 : useH264 ? (isPhone ? 1920 : 3840) : 1440,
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
  const effectivePlatform = (meta?.platform || asset.host_platform || '').trim().toLowerCase()
  const useRealtimeMouse =
    !isPhone && (effectivePlatform === 'windows' || effectivePlatform === 'linux')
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
        fitMode,
      )
    },
    [fitMode, screenHeight, screenWidth, useMseVideo],
  )

  const clearLongPressTimer = useCallback(() => {
    if (longPressTimerRef.current !== null) {
      window.clearTimeout(longPressTimerRef.current)
      longPressTimerRef.current = null
    }
  }, [])

  useEffect(() => clearLongPressTimer, [clearLongPressTimer])

  const handlePointerDown = (e: ReactPointerEvent<HTMLElement>) => {
    h264PlayerRef.current?.ensurePlaying()
    setAutoplayBlocked(false)
    if (!interactive) return
    e.currentTarget.focus({ preventScroll: true })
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
      isPhone && meta?.codec === 'h264' && meta?.source !== 'ws_bridge'
    const useRealtimePhone = supportsRealtimePhoneShellInput && e.button === 0 && Boolean(pt)
    // For touch controlling Desktop: wait on single-finger down so 2-finger scroll & long-press right-click
    // never emit accidental left mouse down events.
    const sendImmediateDesktopDown = Boolean(useRealtimeMouse && !isTouch && pt)
    pointerDownRef.current = {
      pointerId: e.pointerId,
      pointerType: e.pointerType,
      clientX: e.clientX,
      clientY: e.clientY,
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
      const now = performance.now()
      if (now - lastMoveSentRef.current.at < 16) return
      const pt = resolveMediaPoint(e.clientX, e.clientY)
      if (!pt) return
      if (pt.x === lastMoveSentRef.current.x && pt.y === lastMoveSentRef.current.y) return
      lastMoveSentRef.current = { at: now, x: pt.x, y: pt.y }
      sendWsJson({
        type: 'input',
        payload: {
          operation: 'touch_move',
          x: pt.x,
          y: pt.y,
          ...(displayId > 0 ? { displayId } : {}),
        },
      })
      return
    }
    if (!useRealtimeMouse) return
    const now = performance.now()
    // 125Hz mouse tracking for crisp RDP-like drag & pointer responsiveness.
    if (now - lastMoveSentRef.current.at < 8) return
    const pt = resolveMediaPoint(e.clientX, e.clientY)
    if (!pt) return
    if (pt.x === lastMoveSentRef.current.x && pt.y === lastMoveSentRef.current.y) return
    lastMoveSentRef.current = { at: now, x: pt.x, y: pt.y }
    sendWsJson({
      type: 'input',
      payload: {
        kind: 'mouse',
        action: 'move',
        x: pt.x,
        y: pt.y,
        ...(activeDisplayName ? { display: activeDisplayName } : {}),
      },
    })
  }

  const handlePointerUp = (e: ReactPointerEvent<HTMLElement>) => {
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
      // Ignore release errors.
    }
    if (!interactive || !down || down.pointerId !== e.pointerId) return
    if (down.longPressFired || down.canceledByMultiTouch) return
    const endPt = resolveMediaPoint(e.clientX, e.clientY)

    if (down.sentRealtimePhoneTouch) {
      const pt = endPt ?? down.pt
      if (pt) {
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
        sendWsJson({
          type: 'input',
          payload: {
            operation: 'swipe',
            x: down.pt.x,
            y: down.pt.y,
            x2: endPt.x,
            y2: endPt.y,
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
    if (Math.abs(e.deltaY) < 4) return
    const now = Date.now()
    const supportsRealtimePhoneShellInput =
      isPhone && meta?.codec === 'h264' && meta?.source !== 'ws_bridge'
    const minWheelInterval = isPhone && !supportsRealtimePhoneShellInput ? 220 : 25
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
          sendWsJson({
            type: 'input',
            payload: {
              operation: 'wheel',
              x: pt.x,
              y: pt.y,
              dy: Math.round(-e.deltaY),
              ...(displayId > 0 ? { displayId } : {}),
            },
          })
        }
      } else {
        sendWsJson({
          type: 'input',
          payload: {
            operation: 'scroll',
            direction: e.deltaY > 0 ? 'down' : 'up',
            ...(displayId > 0 ? { displayId } : {}),
          },
        })
      }
    } else {
      sendWsJson({
        type: 'input',
        payload: {
          kind: 'mouse',
          action: 'scroll',
          x: pt.x,
          y: pt.y,
          // Host desktop backends treat positive `dy` as scroll-down and negative `dy` as scroll-up.
          dy: e.deltaY > 0 ? 3 : -3,
          ...(activeDisplayName ? { display: activeDisplayName } : {}),
        },
      })
    }
  }

  const handleKeyDown = (e: ReactKeyboardEvent<HTMLElement>) => {
    if (!interactive) return
    const target = e.target as HTMLElement | null
    if (target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)) {
      return
    }
    if (e.key === 'Shift' || e.key === 'Control' || e.key === 'Alt' || e.key === 'Meta') {
      return
    }
    e.preventDefault()

    if (isPhone) {
      if (e.key === 'Escape') {
        sendWsJson({ type: 'input', payload: { operation: 'key', key: 'back' } })
      } else if (e.key === 'Enter') {
        sendWsJson({ type: 'input', payload: { operation: 'key', key: 'enter' } })
      } else if (e.key === 'Backspace') {
        sendWsJson({ type: 'input', payload: { operation: 'key', key: 'del' } })
      } else if (!e.ctrlKey && !e.altKey && !e.metaKey && e.key.length === 1) {
        sendWsJson({ type: 'input', payload: { operation: 'type', text: e.key, submit: false } })
      }
      return
    }

    const mapped = mapDesktopKeyName(e.key)
    const hasModifier = e.ctrlKey || e.altKey || e.metaKey
    if (!hasModifier && e.key.length === 1) {
      sendWsJson({
        type: 'input',
        payload: { kind: 'text', text: e.key, submit: false },
      })
      return
    }
    if (!mapped) return
    const parts: string[] = []
    if (e.ctrlKey) parts.push('ctrl')
    if (e.altKey) parts.push('alt')
    if (e.shiftKey && mapped.length === 1) parts.push('shift')
    if (e.metaKey) parts.push('super')
    parts.push(mapped)
    sendWsJson({
      type: 'input',
      payload: {
        kind: parts.length > 1 ? 'hotkey' : 'key',
        key: parts.join('+'),
      },
    })
  }

  const fitClass =
    fitMode === 'cover'
      ? 'object-cover'
      : fitMode === 'stretch'
        ? 'object-fill'
        : 'object-contain'
  // Always fill the stage container so 1080p/1440p streams upscale smoothly on 2K/4K monitors
  // under object-contain instead of shrinking to a small centered box with wide margins.
  const mediaSizeClass = 'h-full w-full will-change-transform'
  // When the host omits its captured cursor (`hostCursorHidden === true`), render the 0ms native
  // OS hardware cursor synced to the exact remote cursor shape (arrow/I-beam/hand/resize) for
  // single-cursor zero-lag responsiveness. On older hosts that bake the cursor into video frames,
  // keep `cursor-none` so there is never a double cursor.
  const useLocalSyncedCursor = interactive && !isPhone && status === 'live' && hostCursorHidden
  const mediaStyle = useLocalSyncedCursor ? { cursor: remoteCursorShape } : undefined
  const mediaCursorClass = interactive
    ? isPhone
      ? 'cursor-pointer touch-none'
      : status === 'live'
        ? useLocalSyncedCursor
          ? 'touch-none'
          : 'cursor-none touch-none'
        : 'cursor-default touch-none'
    : 'cursor-default'

  return (
    <div
      ref={stageRef}
      onContextMenu={(e) => e.preventDefault()}
      className={`relative flex min-h-0 flex-1 items-center justify-center overflow-hidden select-none ${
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
        aria-label={`${asset.name} 虚拟屏画布`}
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
        aria-label={`${asset.name} 虚拟屏视频流`}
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
        fitMode={fitMode}
      />

      {ripples.map((r) => (
        <span
          key={r.id}
          aria-hidden
          style={{ left: r.x, top: r.y, borderColor: r.color }}
          className="pointer-events-none absolute size-6 -translate-x-1/2 -translate-y-1/2 animate-ping rounded-full border-2 opacity-80"
        />
      ))}

      {status === 'connecting' && Boolean(meta?.imageWidth) && (
        <div className="pointer-events-none absolute top-3 left-1/2 z-20 flex -translate-x-1/2 items-center gap-2 rounded-full border border-amber-500/35 bg-popover/95 px-3 py-1 text-[11px] font-medium text-amber-700 shadow-[var(--shadow-popover)] backdrop-blur-md dark:text-amber-200">
          <Loader2 className="size-3.5 animate-spin text-amber-500 dark:text-amber-300" />
          <span>{approvalMessage || '网络波动，正在重新连接…'}</span>
        </div>
      )}

      {status === 'connecting' && !meta?.imageWidth && (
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
              <span className="text-muted-foreground">正在连接 {asset.name} 虚拟屏…</span>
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
