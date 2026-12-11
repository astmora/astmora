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
  computeControlReconnectDelayMs,
  isH264WsPacket,
  parseH264WsPacket,
  resolveEffectiveControlFps,
  supportsNativeH264Playback,
} from '@/lib/h264-stream'
import { WebH264Player } from '@/lib/web-h264-player'
import {
  isPhoneAsset,
  mapClientPointToScreen,
  normalizeVirtualSession,
  type AndroidVirtualSession,
  type DesktopControlState,
  type DesktopDisplayInfo,
  type MoraLinkScreenAsset,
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

function readLocalDisplayTarget(): { width: number; height: number; scalePercent: number } | null {
  if (typeof window === 'undefined' || !window.screen) return null
  const dpr =
    Number.isFinite(window.devicePixelRatio) && window.devicePixelRatio > 0
      ? window.devicePixelRatio
      : 1
  const rawW = Math.round(window.screen.width * dpr)
  const rawH = Math.round(window.screen.height * dpr)
  if (rawW < 640 || rawH < 480) return null
  const width = Math.min(3840, Math.max(800, rawW & ~1))
  const height = Math.min(2160, Math.max(600, rawH & ~1))
  const scalePercent = Math.min(300, Math.max(100, Math.round(dpr * 100)))
  return { width, height, scalePercent }
}

export const VirtualScreenStage = forwardRef<
  VirtualScreenStageHandle,
  {
    asset: MoraLinkScreenAsset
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
  const h264PlayerRef = useRef<WebH264Player | null>(null)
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
  const [meta, setMeta] = useState<VirtualScreenMeta | null>(null)
  const [ripples, setRipples] = useState<ClickRipple[]>([])

  // Reset H.264 fallback flag when switching to a different device/session.
  useEffect(() => {
    setForceJpegFallback(false)
    setAutoplayBlocked(false)
  }, [asset.id, asset.source])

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
    if (!active) {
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
    const isNativeControl = asset.source === 'control' || isControlSession
    const preferH264 = isNativeControl && !forceJpegFallback && supportsNativeH264Playback()
    const initialFps = resolveEffectiveControlFps(initial.fps, preferH264)
    const params = new URLSearchParams()
    if (initial.isPhone) {
      params.set('display_id', String(initial.displayId))
    } else if (initial.display && initial.display !== 'auto') {
      params.set('display', initial.display)
    }
    const localTarget =
      !initial.isPhone && !initial.compact && initial.matchLocalResolution
        ? readLocalDisplayTarget()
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
    if (localTarget) {
      params.set('target_width', String(localTarget.width))
      params.set('target_height', String(localTarget.height))
      params.set('target_scale_percent', String(localTarget.scalePercent))
    }
    if (preferH264 && typeof initial.bitrateMbps === 'number' && initial.bitrateMbps > 0) {
      params.set('bitrate_kbps', String(Math.round(initial.bitrateMbps * 1000)))
    }
    if (isNativeControl) {
      params.set('codec', preferH264 ? 'h264' : 'jpeg')
    }

    const wsPath = isControlSession
      ? `/api/control/sessions/${encodeURIComponent(asset.id)}/screen/stream?${params.toString()}`
      : isNativeControl
        ? `/api/control/devices/${encodeURIComponent(asset.id)}/screen/stream?${params.toString()}`
        : `/api/moralink/assets/${encodeURIComponent(asset.id)}/screen/stream?${params.toString()}`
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
    }, 1000)

    let lastKeyframeReqAt = 0
    const requestKeyframe = () => {
      const now = Date.now()
      if (now - lastKeyframeReqAt < 350) return
      lastKeyframeReqAt = now
      if (ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ type: 'keyframe' }))
      }
    }

    let h264Player: WebH264Player | null = null
    if (preferH264 && canvasRef.current && videoRef.current) {
      h264Player = new WebH264Player(canvasRef.current, videoRef.current, {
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
      if (isNativeControl) {
        requestKeyframe()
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
          controlState?: DesktopControlState | null
          displays?: DesktopDisplayInfo[]
          sessions?: unknown[]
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
          const nextMeta: VirtualScreenMeta = {
            assetId: msg.assetId || asset.id,
            name: msg.name || curMeta.assetName,
            kind: msg.kind || curMeta.assetKind,
            platform: msg.platform || curMeta.assetPlatform,
            codec: msg.codec || (isNativeControl ? 'h264' : 'jpeg'),
            screenWidth: Number(msg.screenWidth || 0),
            screenHeight: Number(msg.screenHeight || 0),
            imageWidth: Number(msg.imageWidth || 0),
            imageHeight: Number(msg.imageHeight || 0),
            display: msg.display ?? null,
            displayId: typeof msg.displayId === 'number' ? msg.displayId : null,
            source: msg.source || '',
          }
          setMeta((prev) => {
            const merged: VirtualScreenMeta = {
              ...nextMeta,
              screenWidth: nextMeta.screenWidth || prev?.screenWidth || 0,
              screenHeight: nextMeta.screenHeight || prev?.screenHeight || 0,
            }
            callbacksRef.current.onMetaChange?.(merged)
            return merged
          })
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
          const isFatal =
            Boolean(msg.fatal) ||
            code === 'approval_denied' ||
            code === 'approval_timeout' ||
            code === 'approval_unavailable'
          if (isFatal) {
            fatalClosed = true
          }
          setApprovalMessage('')
          setErrorCode(code)
          setErrorMessage(err)
          updateStatus('error', err)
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
      const delay = computeControlReconnectDelayMs(retryCountRef.current)
      retryCountRef.current += 1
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
    reconnectSeq,
    updateStatus,
  ])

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
    const useRealtimePhone = isPhone && asset.source === 'control' && e.button === 0 && Boolean(pt)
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
    // 60Hz mouse tracking for both hover and drag keeps remote cursor motion crisp.
    if (now - lastMoveSentRef.current.at < 16) return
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
    if (now - lastWheelAtRef.current < 45) return
    lastWheelAtRef.current = now
    const pt = resolveMediaPoint(e.clientX, e.clientY)
    if (!pt) return
    if (isPhone) {
      if (asset.source === 'control') {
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
          dy: e.deltaY > 0 ? -3 : 3,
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
  const mediaSizeClass = 'h-full w-full'
  const mediaStyle = undefined

  const mediaCursorClass = interactive
    ? isPhone
      ? 'cursor-pointer touch-none'
      : status === 'live'
        ? 'cursor-none touch-none'
        : 'cursor-default touch-none'
    : 'cursor-default'

  return (
    <div
      ref={stageRef}
      className={`relative flex min-h-0 flex-1 items-center justify-center overflow-hidden select-none ${
        fillContainer ? (status === 'live' ? 'h-full w-full bg-transparent' : 'h-full w-full bg-black') : 'bg-[#070a11]'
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

      {ripples.map((r) => (
        <span
          key={r.id}
          aria-hidden
          style={{ left: r.x, top: r.y, borderColor: r.color }}
          className="pointer-events-none absolute size-6 -translate-x-1/2 -translate-y-1/2 animate-ping rounded-full border-2 opacity-80"
        />
      ))}

      {status === 'connecting' && Boolean(meta?.imageWidth) && (
        <div className="pointer-events-none absolute top-3 left-1/2 z-20 flex -translate-x-1/2 items-center gap-2 rounded-full border border-amber-400/35 bg-[#0b101b]/90 px-3 py-1 text-[11px] font-medium text-amber-200 shadow-lg backdrop-blur-md">
          <Loader2 className="size-3.5 animate-spin text-amber-300" />
          <span>{approvalMessage || '网络波动，正在重新连接…'}</span>
        </div>
      )}

      {status === 'connecting' && !meta?.imageWidth && (
        <div className="pointer-events-none absolute inset-0 flex flex-col items-center justify-center gap-2.5 bg-zinc-950/80 px-4 text-center text-xs text-zinc-200">
          {approvalMessage ? (
            <>
              <div className="flex items-center gap-2 rounded-full border border-amber-400/35 bg-amber-500/15 px-3 py-1 text-amber-200">
                <ShieldAlert className="size-4 animate-pulse text-amber-300" />
                <span className="font-medium">跨组远控 · 等待对方确认</span>
              </div>
              <p className="max-w-sm leading-relaxed text-zinc-300">{approvalMessage}</p>
            </>
          ) : (
            <>
              <Loader2 className="size-5 animate-spin text-primary" />
              <span>正在连接 {asset.name} 虚拟屏…</span>
            </>
          )}
        </div>
      )}

      {autoplayBlocked && useMseVideo && status !== 'error' && (
        <div className="absolute inset-0 z-20 flex items-center justify-center bg-zinc-950/65 backdrop-blur-xs">
          <button
            type="button"
            onClick={() => {
              h264PlayerRef.current?.ensurePlaying()
              setAutoplayBlocked(false)
            }}
            className="inline-flex items-center gap-2 rounded-full border border-sky-400/40 bg-sky-500/20 px-4 py-2 text-xs font-medium text-sky-100 shadow-lg transition hover:bg-sky-500/30"
          >
            <Play size={14} className="fill-current" />
            <span>点击画面恢复实时播放</span>
          </button>
        </div>
      )}

      {status === 'error' && errorMessage && (
        <div className="absolute inset-0 flex flex-col items-center justify-center gap-2.5 bg-zinc-950/85 px-4 text-center">
          <AlertTriangle className="size-5 text-amber-400" />
          <p className="max-w-xs text-xs leading-relaxed text-zinc-200">{errorMessage}</p>
          <button
            type="button"
            onClick={() => {
              retryCountRef.current = 0
              setApprovalMessage('')
              setErrorMessage('')
              setErrorCode('')
              setReconnectSeq((s) => s + 1)
            }}
            className="inline-flex items-center gap-1.5 rounded-md border border-zinc-700 bg-zinc-800 px-2.5 py-1 text-xs font-medium text-zinc-100 hover:bg-zinc-700"
          >
            <RefreshCw size={12} />
            {errorCode.startsWith('approval_') ? '重新请求授权' : '重新连接'}
          </button>
        </div>
      )}

      {inputError && (
        <div className="pointer-events-none absolute inset-x-3 bottom-2 flex justify-center">
          <div className="rounded-md border border-amber-500/40 bg-zinc-900/95 px-2.5 py-1 text-[11px] text-amber-200 shadow-lg">
            {inputError}
          </div>
        </div>
      )}
    </div>
  )
})
