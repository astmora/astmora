import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Check,
  ClipboardCopy,
  ClipboardPaste,
  Cpu,
  Eye,
  KeyRound,
  Laptop,
  Loader2,
  LogIn,
  Maximize2,
  Minimize2,
  Monitor,
  MonitorPlay,
  Moon,
  MousePointerClick,
  RefreshCw,
  ShieldCheck,
  Sun,
  Unplug,
  Volume2,
  VolumeX,
  Wifi,
  X,
} from 'lucide-react'
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type WheelEvent as ReactWheelEvent,
} from 'react'

import { AstmoraLogo, Badge } from '../components/ui'
import { navigateSpa, normalizeRemoteCodeInput, useTheme } from '../lib/theme'

import {
  isH264WsPacket,
  isRefineWsPacket,
  parseH264WsPacket,
  parseRefineWsPacket,
  REFINE_FLAG_TILE_PATCH,
  supportsNativeH264Playback,
} from './lib/h264-stream'
import { isAudioWsPacket, parseAudioWsPacket, WebAudioPcmPlayer } from './lib/web-audio-player'
import { WebH264Player, type H264DecoderBackend } from './lib/web-h264-player'
import {
  WebRemoteTransport,
  type StreamStartOptions,
  type WebRemoteSessionInfo,
  type WebRemoteTransportMode,
} from './transport'

type WebRemotePublicConfig = {
  enabled: boolean
  require_auth: boolean
  ice_servers: string[]
  web_remote_url: string
}

type QualityPreset = {
  id: string
  label: string
  fps: number
  bitrateKbps: number
  maxEdge: number
  quality: number
}

const QUALITY_PRESETS: ReadonlyArray<QualityPreset> = [
  { id: 'ultra', label: '超清 60fps · 12M', fps: 60, bitrateKbps: 12_000, maxEdge: 2560, quality: 84 },
  { id: 'hd', label: '高清 60fps · 8M', fps: 60, bitrateKbps: 8_000, maxEdge: 1920, quality: 78 },
  { id: 'smooth60', label: '丝滑 60fps · 4M', fps: 60, bitrateKbps: 4_000, maxEdge: 1920, quality: 74 },
  { id: 'smooth', label: '流畅 30fps · 3M', fps: 30, bitrateKbps: 3_000, maxEdge: 1600, quality: 72 },
  { id: 'eco', label: '极速省流 30fps · 1.5M', fps: 30, bitrateKbps: 1_500, maxEdge: 1280, quality: 66 },
]

function mapRemoteCursorShapeToCss(shape?: string): string {
  switch ((shape || '').toLowerCase()) {
    case 'pointer':
    case 'hand':
      return 'pointer'
    case 'text':
    case 'ibeam':
      return 'text'
    case 'crosshair':
      return 'crosshair'
    case 'move':
    case 'all-scroll':
      return 'move'
    case 'ew-resize':
    case 'col-resize':
      return 'ew-resize'
    case 'ns-resize':
    case 'row-resize':
      return 'ns-resize'
    case 'nesw-resize':
      return 'nesw-resize'
    case 'nwse-resize':
      return 'nwse-resize'
    case 'wait':
    case 'progress':
      return 'progress'
    case 'not-allowed':
    case 'no-drop':
      return 'not-allowed'
    case 'grab':
      return 'grab'
    case 'grabbing':
      return 'grabbing'
    default:
      return 'default'
  }
}

type RemoteDisplayOption = {
  id: string
  name: string
  width?: number
  height?: number
  primary?: boolean
}

type StreamMeta = {
  screenWidth: number
  screenHeight: number
  codec: string
  display: string
}

const AUTH_TOKEN_STORAGE = 'astmora_hub_web_remote_auth_v1'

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
    case 'Control':
    case 'Shift':
    case 'Alt':
    case 'Meta':
      return null
    default: {
      if (key.length === 1) return key
      return mapCodeToDesktopKey(code)
    }
  }
}

function collectModifiers(e: {
  ctrlKey: boolean
  shiftKey: boolean
  altKey: boolean
  metaKey: boolean
}): string[] {
  const mods: string[] = []
  if (e.ctrlKey) mods.push('ctrl')
  if (e.shiftKey) mods.push('shift')
  if (e.altKey) mods.push('alt')
  if (e.metaKey) mods.push('super')
  return mods
}

function mapClientPointToRemote(
  clientX: number,
  clientY: number,
  stageEl: HTMLElement,
  screenW: number,
  screenH: number,
): { x: number; y: number } | null {
  if (screenW <= 0 || screenH <= 0) return null
  const rect = stageEl.getBoundingClientRect()
  if (rect.width <= 0 || rect.height <= 0) return null
  const scale = Math.min(rect.width / screenW, rect.height / screenH)
  const drawW = screenW * scale
  const drawH = screenH * scale
  const offsetX = rect.left + (rect.width - drawW) / 2
  const offsetY = rect.top + (rect.height - drawH) / 2
  const rx = (clientX - offsetX) / drawW
  const ry = (clientY - offsetY) / drawH
  if (rx < -0.02 || rx > 1.02 || ry < -0.02 || ry > 1.02) return null
  return {
    x: Math.max(0, Math.min(screenW - 1, Math.round(rx * screenW))),
    y: Math.max(0, Math.min(screenH - 1, Math.round(ry * screenH))),
  }
}

function parseDisplaysList(raw: unknown): RemoteDisplayOption[] {
  if (!Array.isArray(raw)) return []
  const out: RemoteDisplayOption[] = []
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue
    const obj = item as Record<string, unknown>
    const id = String(obj.id ?? obj.name ?? '').trim()
    if (!id) continue
    out.push({
      id,
      name: String(obj.label ?? obj.name ?? id),
      width: typeof obj.width === 'number' ? obj.width : undefined,
      height: typeof obj.height === 'number' ? obj.height : undefined,
      primary: Boolean(obj.primary),
    })
  }
  return out
}

export function WebRemoteApp() {
  const { dark, toggleTheme } = useTheme()
  const [config, setConfig] = useState<WebRemotePublicConfig | null>(null)
  const [configLoading, setConfigLoading] = useState(true)

  // Optional Hub account login state (only shown if Hub enables ASTMORA_HUB_WEB_REMOTE_REQUIRE_AUTH)
  const [authToken, setAuthToken] = useState<string>(() => {
    try {
      return sessionStorage.getItem(AUTH_TOKEN_STORAGE) || ''
    } catch {
      return ''
    }
  })
  const [loginHandle, setLoginHandle] = useState('')
  const [loginPassword, setLoginPassword] = useState('')
  const [loginBusy, setLoginBusy] = useState(false)

  const initialUrlCode = useMemo(() => {
    if (typeof window === 'undefined') return ''
    const params = new URLSearchParams(window.location.search)
    return normalizeRemoteCodeInput(params.get('code') || '')
  }, [])

  const [codeInput, setCodeInput] = useState(initialUrlCode)
  const [connecting, setConnecting] = useState(false)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')

  const [session, setSession] = useState<WebRemoteSessionInfo | null>(null)
  const [transportMode, setTransportMode] = useState<WebRemoteTransportMode>('closed')
  const [statusDetail, setStatusDetail] = useState('')
  const [interactive, setInteractive] = useState(true)
  const [audioEnabled, setAudioEnabled] = useState(false)
  const [presetId, setPresetId] = useState<string>('smooth60')
  const [hideRemoteCursor, setHideRemoteCursor] = useState<boolean>(false)
  const [remoteCursorCss, setRemoteCursorCss] = useState<string>('default')
  const [hostCursorHidden, setHostCursorHidden] = useState<boolean>(false)
  const [fsPillExpanded, setFsPillExpanded] = useState<boolean>(false)
  const [selectedDisplay, setSelectedDisplay] = useState<string>('auto')
  const [displays, setDisplays] = useState<RemoteDisplayOption[]>([])
  const [isFullscreen, setIsFullscreen] = useState(false)
  const [useMseVideo, setUseMseVideo] = useState(false)
  const [jpegUrl, setJpegUrl] = useState<string | null>(null)
  const [forceJpeg, setForceJpeg] = useState(false)
  const [streamMeta, setStreamMeta] = useState<StreamMeta>({
    screenWidth: 0,
    screenHeight: 0,
    codec: '',
    display: 'auto',
  })
  const [telemetry, setTelemetry] = useState<{
    fps: number
    kbps: number
    rttMs?: number
    backend: H264DecoderBackend | 'jpeg'
    rgb444: boolean
  }>({
    fps: 0,
    kbps: 0,
    backend: 'none',
    rgb444: false,
  })
  const [clipBusy, setClipBusy] = useState<'pull' | 'push' | null>(null)
  const [copiedFlash, setCopiedFlash] = useState(false)
  const [reconnectSeq, setReconnectSeq] = useState(0)

  const viewerRootRef = useRef<HTMLDivElement | null>(null)
  const stageBoxRef = useRef<HTMLDivElement | null>(null)
  const canvasRef = useRef<HTMLCanvasElement | null>(null)
  const videoRef = useRef<HTMLVideoElement | null>(null)
  const refineCanvasRef = useRef<HTMLCanvasElement | null>(null)
  const transportRef = useRef<WebRemoteTransport | null>(null)
  const audioPlayerRef = useRef<WebAudioPcmPlayer | null>(null)
  const h264PlayerRef = useRef<WebH264Player | null>(null)
  const screenSizeRef = useRef<{ w: number; h: number }>({ w: 0, h: 0 })
  const lastMoveSentAtRef = useRef(0)
  const lastAltTapAtRef = useRef(0)
  const jpegUrlRef = useRef<string | null>(null)

  const activePreset = useMemo(
    () => QUALITY_PRESETS.find((p) => p.id === presetId) ?? QUALITY_PRESETS[1],
    [presetId],
  )

  useEffect(() => {
    void fetch('/api/v1/web-remote/config')
      .then((r) => r.json())
      .then((data: WebRemotePublicConfig) => setConfig(data))
      .catch(() => {
        setConfig({
          enabled: true,
          require_auth: false,
          ice_servers: ['stun:stun.miwifi.com:3478', 'stun:stun.l.google.com:19302'],
          web_remote_url: `${window.location.origin}/remote`,
        })
      })
      .finally(() => setConfigLoading(false))
  }, [])

  useEffect(() => {
    const onFsChange = () => setIsFullscreen(Boolean(document.fullscreenElement))
    document.addEventListener('fullscreenchange', onFsChange)
    return () => document.removeEventListener('fullscreenchange', onFsChange)
  }, [])

  const handleHubAccountLogin = async (e: FormEvent) => {
    e.preventDefault()
    if (!loginHandle.trim() || !loginPassword) return
    setLoginBusy(true)
    setError('')
    try {
      const res = await fetch('/api/v1/auth/login', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ handle: loginHandle.trim(), password: loginPassword }),
      })
      const data = (await res.json().catch(() => ({}))) as {
        session_token?: string
        message?: string
      }
      if (!res.ok || !data.session_token) {
        throw new Error(data.message || '账号登录失败')
      }
      setAuthToken(data.session_token)
      try {
        sessionStorage.setItem(AUTH_TOKEN_STORAGE, data.session_token)
      } catch {
        // ignore storage quota
      }
      setLoginPassword('')
      setNotice('账号已登录，请输入远控邀请码开始连接。')
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setLoginBusy(false)
    }
  }

  const handleConnect = useCallback(
    async (overrideCode?: string) => {
      const clean = (overrideCode ?? codeInput).trim().toUpperCase()
      if (!clean) return
      setConnecting(true)
      setError('')
      setNotice('')
      try {
        const headers: Record<string, string> = { 'Content-Type': 'application/json' }
        if (authToken) {
          headers.Authorization = `Bearer ${authToken}`
        }
        const res = await fetch('/api/v1/web-remote/connect', {
          method: 'POST',
          headers,
          body: JSON.stringify({ code: clean }),
        })
        const data = (await res.json().catch(() => ({}))) as Partial<WebRemoteSessionInfo> & {
          message?: string
        }
        if (!res.ok || !data.session_id || !data.session_token) {
          if (res.status === 401 && config?.require_auth) {
            setAuthToken('')
            try {
              sessionStorage.removeItem(AUTH_TOKEN_STORAGE)
            } catch {
              // ignore
            }
          }
          throw new Error(data.message || `连接失败（HTTP ${res.status}）`)
        }
        setDisplays([])
        setSelectedDisplay('auto')
        setForceJpeg(false)
        setStreamMeta({ screenWidth: 0, screenHeight: 0, codec: '', display: 'auto' })
        setSession(data as WebRemoteSessionInfo)
        // Remove invite code from URL bar after successful redeem so refresh doesn't replay a one-time code.
        if (window.location.search.includes('code=')) {
          window.history.replaceState({}, '', '/remote')
        }
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err))
      } finally {
        setConnecting(false)
      }
    },
    [authToken, codeInput, config?.require_auth],
  )

  const handleDisconnect = useCallback(async () => {
    const cur = session
    transportRef.current?.close()
    transportRef.current = null
    setSession(null)
    setTransportMode('closed')
    setStatusDetail('')
    if (cur) {
      void fetch(
        `/api/v1/web-remote/sessions/${encodeURIComponent(cur.session_id)}?token=${encodeURIComponent(cur.session_token)}`,
        { method: 'DELETE' },
      ).catch(() => {})
    }
  }, [session])

  // Main live session lifecycle (WebRTC P2P primary + automatic Hub WebSocket fallback)
  useEffect(() => {
    if (!session) return
    let disposed = false
    const preferH264 = !forceJpeg && supportsNativeH264Playback()

    const audioPlayer = new WebAudioPcmPlayer()
    audioPlayer.setMuted(!audioEnabled)
    audioPlayerRef.current = audioPlayer

    let statsFrames = 0
    let statsBytes = 0
    let statsBackend: H264DecoderBackend | 'jpeg' = 'none'
    let statsRgb444 = false
    let statsLastAt = performance.now()
    let pendingPingAt = 0
    let measuredRttMs: number | undefined

    const clearRefineOverlay = () => {
      statsRgb444 = false
      const rc = refineCanvasRef.current
      if (rc && rc.width > 0 && rc.height > 0) {
        const ctx = rc.getContext('2d')
        ctx?.clearRect(0, 0, rc.width, rc.height)
      }
    }

    let h264Player: WebH264Player | null = null
    if (preferH264 && canvasRef.current && videoRef.current) {
      h264Player = new WebH264Player(canvasRef.current, videoRef.current, {
        sharpen: 0.45,
        onBackendChange: (backend) => {
          if (disposed) return
          statsBackend = backend
          setUseMseVideo(backend === 'mse')
        },
        onRequestIdr: () => {
          if (!disposed) {
            transportRef.current?.sendJson({ type: 'keyframe' })
          }
        },
        onFrameDecoded: (fw, fh, count = 1) => {
          if (disposed) return
          statsFrames += Math.max(1, count)
          if (statsBackend === 'none') {
            statsBackend = h264Player?.getActiveBackend() ?? 'webcodecs'
          }
          if (fw > 0 && fh > 0 && screenSizeRef.current.w === 0) {
            screenSizeRef.current = { w: fw, h: fh }
            setStreamMeta((prev) => ({ ...prev, screenWidth: fw, screenHeight: fh }))
          }
        },
        onError: () => {
          if (!disposed && !forceJpeg) {
            setNotice('当前浏览器 H.264 硬解受限，已自动切换为兼容 JPEG 模式')
            setForceJpeg(true)
          }
        },
      })
      h264PlayerRef.current = h264Player
    }

    const startOpts: StreamStartOptions = {
      codec: preferH264 ? 'h264' : 'jpeg',
      fps: activePreset.fps,
      bitrate_kbps: activePreset.bitrateKbps,
      max_edge: activePreset.maxEdge,
      quality: activePreset.quality,
      audio: audioEnabled,
      hide_cursor: hideRemoteCursor,
      lossless_refine: preferH264 && session.webrtc_supported,
      display: selectedDisplay,
    }

    const transport = new WebRemoteTransport(session, startOpts, {
      onModeChange: (mode, detail) => {
        if (disposed) return
        setTransportMode(mode)
        if (detail) setStatusDetail(detail)
        if (mode === 'webrtc_p2p') {
          setPresetId('hd')
        } else if (mode === 'hub_fallback') {
          setPresetId('smooth60')
        }
      },
      onRevoked: (reason) => {
        if (disposed) return
        setSession(null)
        setTransportMode('closed')
        setNotice(
          reason === 'permanent_invite_refreshed'
            ? '远端主机已手动刷新永久邀请码，当前远控会话已自动断开。'
            : '远端主机已主动断开当前远控会话。',
        )
      },
      onError: (msg, fatal) => {
        if (disposed) return
        if (fatal) {
          setError(msg)
        } else {
          setNotice(msg)
        }
      },
      onTextMessage: (msg) => {
        if (disposed) return
        const t = String(msg.type || '')
        if (t === 'meta') {
          const sw = Number(msg.screenWidth || msg.imageWidth || 0)
          const sh = Number(msg.screenHeight || msg.imageHeight || 0)
          if (sw > 0 && sh > 0) {
            screenSizeRef.current = { w: sw, h: sh }
          }
          setStreamMeta({
            screenWidth: sw,
            screenHeight: sh,
            codec: String(msg.codec || ''),
            display: String(msg.display || 'auto'),
          })
          setHostCursorHidden(Boolean(msg.cursorHidden))
          setError('')
        } else if (t === 'cursor') {
          setRemoteCursorCss(mapRemoteCursorShapeToCss(String(msg.shape || '')))
        } else if (t === 'control') {
          const parsed = parseDisplaysList(msg.displays)
          if (parsed.length > 0) {
            setDisplays(parsed)
          }
        } else if (t === 'pong') {
          const sent = Number(msg.t || 0)
          if (sent > 0) {
            measuredRttMs = Math.max(1, Math.round(performance.now() - sent))
            pendingPingAt = 0
          }
        } else if (t === 'error') {
          const errMsg = String(msg.message || '远控流发生错误')
          setError(errMsg)
        }
      },
      onBinaryMessage: (buf) => {
        if (disposed) return
        statsBytes += buf.byteLength
        if (isAudioWsPacket(buf)) {
          const pkt = parseAudioWsPacket(buf)
          if (pkt) audioPlayer.pushPacket(pkt)
          return
        }
        if (isH264WsPacket(buf)) {
          const pkt = parseH264WsPacket(buf)
          if (pkt && h264Player) {
            if (!pkt.keepalive && statsRgb444) {
              clearRefineOverlay()
            }
            h264Player.pushAu(
              pkt.data,
              pkt.width,
              pkt.height,
              pkt.ptsUs,
              pkt.keyframe,
              activePreset.fps,
            )
            if (transport.getMode() === 'webrtc_p2p' && pkt.ptsUs > 0) {
              transport.sendJson({ type: 'ack', pts_us: pkt.ptsUs })
            }
          }
          return
        }
        if (isRefineWsPacket(buf)) {
          const pkt = parseRefineWsPacket(buf)
          const rc = refineCanvasRef.current
          if (pkt && rc) {
            const bytes = new Uint8Array(pkt.data.byteLength)
            bytes.set(pkt.data)
            const blob = new Blob([bytes], { type: 'image/png' })
            void createImageBitmap(blob)
              .then((bmp) => {
                if (disposed) {
                  bmp.close()
                  return
                }
                if (rc.width !== pkt.width || rc.height !== pkt.height) {
                  rc.width = pkt.width
                  rc.height = pkt.height
                }
                const ctx = rc.getContext('2d')
                if (ctx) {
                  if (pkt.flags === REFINE_FLAG_TILE_PATCH && pkt.rect) {
                    ctx.clearRect(pkt.rect.x, pkt.rect.y, pkt.rect.width, pkt.rect.height)
                    ctx.drawImage(bmp, pkt.rect.x, pkt.rect.y, pkt.rect.width, pkt.rect.height)
                  } else {
                    ctx.clearRect(0, 0, rc.width, rc.height)
                    ctx.drawImage(bmp, 0, 0, rc.width, rc.height)
                  }
                  statsRgb444 = true
                }
                bmp.close()
              })
              .catch(() => {})
          }
          return
        }

        // Raw JPEG fallback frame
        statsFrames += 1
        statsBackend = 'jpeg'
        clearRefineOverlay()
        const blob = new Blob([buf], { type: 'image/jpeg' })
        const url = URL.createObjectURL(blob)
        if (jpegUrlRef.current) URL.revokeObjectURL(jpegUrlRef.current)
        jpegUrlRef.current = url
        setJpegUrl(url)
      },
    })
    transportRef.current = transport
    transport.connect()

    const timer = window.setInterval(() => {
      if (disposed) return
      const now = performance.now()
      const dt = Math.max(0.25, (now - statsLastAt) / 1000)
      const fps = Math.round(statsFrames / dt)
      const kbps = Math.round((statsBytes * 8) / dt / 1000)
      statsFrames = 0
      statsBytes = 0
      statsLastAt = now

      if (pendingPingAt === 0 || now - pendingPingAt > 3000) {
        pendingPingAt = now
        transport.sendJson({ type: 'ping', t: now })
      }

      setTelemetry({
        fps,
        kbps,
        rttMs: measuredRttMs,
        backend: statsBackend,
        rgb444: statsRgb444,
      })
    }, 1000)

    return () => {
      disposed = true
      window.clearInterval(timer)
      transport.close()
      if (transportRef.current === transport) transportRef.current = null
      h264Player?.destroy()
      h264PlayerRef.current = null
      audioPlayer.destroy()
      audioPlayerRef.current = null
      if (jpegUrlRef.current) {
        URL.revokeObjectURL(jpegUrlRef.current)
        jpegUrlRef.current = null
      }
      setJpegUrl(null)
      setUseMseVideo(false)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [session, forceJpeg, selectedDisplay, hideRemoteCursor, reconnectSeq])

  // Apply live quality preset changes without reconnecting
  useEffect(() => {
    if (!session) return
    transportRef.current?.sendJson({
      type: 'config',
      fps: activePreset.fps,
      bitrate_bps: activePreset.bitrateKbps * 1000,
      max_edge: activePreset.maxEdge,
      quality: activePreset.quality,
    })
  }, [activePreset, session])

  // Release stuck modifier keys on window blur
  useEffect(() => {
    if (!session) return
    const onBlur = () => {
      transportRef.current?.sendJson({ type: 'control', mode: 'release_inputs' })
    }
    window.addEventListener('blur', onBlur)
    return () => window.removeEventListener('blur', onBlur)
  }, [session])

  const sendInput = useCallback(
    (payload: Record<string, unknown>) => {
      if (!interactive) return
      transportRef.current?.sendJson({ type: 'input', payload })
    },
    [interactive],
  )

  const releaseControl = useCallback((reason?: string) => {
    setInteractive(false)
    transportRef.current?.sendJson({ type: 'control', mode: 'release_inputs' })
    stageBoxRef.current?.blur()
    if (document.pointerLockElement) {
      try {
        document.exitPointerLock()
      } catch {
        // ignore
      }
    }
    setNotice(reason || '已脱离鼠键控制（当前只读观看，点击「恢复操控」可继续控制）')
  }, [])

  const handlePointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (!interactive || !stageBoxRef.current) return
    const now = performance.now()
    const minGapMs = transportMode === 'webrtc_p2p' ? 8 : 16
    if (now - lastMoveSentAtRef.current < minGapMs) return
    lastMoveSentAtRef.current = now
    const pt = mapClientPointToRemote(
      e.clientX,
      e.clientY,
      stageBoxRef.current,
      screenSizeRef.current.w,
      screenSizeRef.current.h,
    )
    if (!pt) return
    sendInput({ kind: 'mouse', action: 'move', x: pt.x, y: pt.y })
  }

  const handlePointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    stageBoxRef.current?.focus({ preventScroll: true })
    if (!interactive || !stageBoxRef.current) return
    e.preventDefault()
    const pt = mapClientPointToRemote(
      e.clientX,
      e.clientY,
      stageBoxRef.current,
      screenSizeRef.current.w,
      screenSizeRef.current.h,
    )
    if (!pt) return
    try {
      e.currentTarget.setPointerCapture(e.pointerId)
    } catch {
      // ignore
    }
    sendInput({
      kind: 'mouse',
      action: 'down',
      button: mouseButtonName(e.button),
      x: pt.x,
      y: pt.y,
    })
  }

  const handlePointerUp = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (!interactive || !stageBoxRef.current) return
    e.preventDefault()
    const pt = mapClientPointToRemote(
      e.clientX,
      e.clientY,
      stageBoxRef.current,
      screenSizeRef.current.w,
      screenSizeRef.current.h,
    )
    if (!pt) return
    sendInput({
      kind: 'mouse',
      action: 'up',
      button: mouseButtonName(e.button),
      x: pt.x,
      y: pt.y,
    })
  }

  const handleWheel = (e: ReactWheelEvent<HTMLDivElement>) => {
    if (!interactive || !stageBoxRef.current) return
    e.preventDefault()
    const pt = mapClientPointToRemote(
      e.clientX,
      e.clientY,
      stageBoxRef.current,
      screenSizeRef.current.w,
      screenSizeRef.current.h,
    )
    if (!pt) return
    const dy = Math.abs(e.deltaY) >= 1 ? Math.sign(e.deltaY) * Math.min(5, Math.max(1, Math.round(Math.abs(e.deltaY) / 40))) : 0
    const dx = Math.abs(e.deltaX) >= 1 ? Math.sign(e.deltaX) * Math.min(5, Math.max(1, Math.round(Math.abs(e.deltaX) / 40))) : 0
    if (dy !== 0 || dx !== 0) {
      sendInput({ kind: 'mouse', action: 'scroll', x: pt.x, y: pt.y, dx, dy })
    }
  }

  const handleKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    // Easy escape shortcuts: Double-tap Alt OR Ctrl+Alt+Shift releases remote mouse/keyboard immediately.
    if (e.ctrlKey && e.altKey && e.shiftKey) {
      e.preventDefault()
      e.stopPropagation()
      releaseControl('已按 Ctrl+Alt+Shift 脱离鼠键控制（当前只读观看）')
      return
    }
    if (e.key === 'Alt' && !e.repeat) {
      const now = performance.now()
      if (now - lastAltTapAtRef.current < 420) {
        lastAltTapAtRef.current = 0
        e.preventDefault()
        releaseControl('已双击 Alt 脱离鼠键控制（当前只读观看，点击「恢复操控」可继续）')
        return
      }
      lastAltTapAtRef.current = now
    }
    if (!interactive) return
    const mapped = mapDesktopKeyName(e.key, e.code)
    if (!mapped) return
    e.preventDefault()
    e.stopPropagation()
    const modifiers = collectModifiers(e)
    sendInput({
      kind: 'keyboard',
      action: 'key',
      key: mapped,
      ...(modifiers.length > 0 ? { modifiers } : {}),
    })
  }

  const toggleAudio = () => {
    const next = !audioEnabled
    setAudioEnabled(next)
    if (next) {
      audioPlayerRef.current?.unlockOnUserGesture()
    } else {
      audioPlayerRef.current?.setMuted(true)
    }
    transportRef.current?.sendJson({ type: 'audio', enabled: next })
  }

  const handlePullClipboard = async () => {
    const t = transportRef.current
    if (!t) return
    setClipBusy('pull')
    try {
      const res = (await t.invokeRpc('clipboard.get', {})) as { text?: string } | string
      const text = typeof res === 'string' ? res : String(res?.text ?? '')
      if (!text) {
        setNotice('远端主机剪贴板为空')
        return
      }
      await navigator.clipboard.writeText(text)
      setCopiedFlash(true)
      window.setTimeout(() => setCopiedFlash(false), 1600)
      setNotice(`已从远端主机复制 ${text.length} 个字符到本机剪贴板`)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setClipBusy(null)
    }
  }

  const handlePushClipboard = async () => {
    const t = transportRef.current
    if (!t) return
    setClipBusy('push')
    try {
      const text = await navigator.clipboard.readText()
      if (!text) {
        setNotice('本机剪贴板为空')
        return
      }
      await t.invokeRpc('clipboard.set', { text })
      setNotice(`已推送 ${text.length} 个字符到远端主机剪贴板`)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setClipBusy(null)
    }
  }

  const toggleFullscreen = () => {
    if (document.fullscreenElement) {
      void document.exitFullscreen()
    } else {
      void viewerRootRef.current?.requestFullscreen?.()
    }
  }

  // ==================== ACTIVE REMOTE VIEWER ====================
  if (session) {
    const isP2p = transportMode === 'webrtc_p2p'
    const isRelay = transportMode === 'hub_fallback'
    const isConnecting = transportMode === 'connecting_p2p' || transportMode === 'connecting_relay'

    return (
      <div
        ref={viewerRootRef}
        className="flex h-screen w-screen flex-col overflow-hidden bg-[#070a0f] text-slate-100 select-none"
      >
        {/* Top Control Toolbar (hidden in fullscreen in favor of compact floating pill) */}
        {!isFullscreen && (
        <header className="flex flex-wrap items-center justify-between gap-2 border-b border-white/10 bg-[#0d121b]/95 px-3 py-2 text-xs">
          <div className="flex min-w-0 items-center gap-2">
            <span
              className={`size-2 shrink-0 rounded-full ${
                isP2p
                  ? 'bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.8)]'
                  : isRelay
                    ? 'bg-sky-400 shadow-[0_0_8px_rgba(56,189,248,0.8)]'
                    : isConnecting
                      ? 'animate-pulse bg-amber-400'
                      : 'bg-rose-500'
              }`}
            />
            <Laptop size={14} className="shrink-0 text-slate-400" />
            <span className="max-w-[180px] truncate font-semibold text-white">
              {session.host_name || session.host_node_id.slice(0, 12)}
            </span>
            <span
              className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium ${
                isP2p
                  ? 'border-emerald-500/35 bg-emerald-500/15 text-emerald-300'
                  : isRelay
                    ? 'border-sky-500/35 bg-sky-500/15 text-sky-300'
                    : 'border-amber-500/35 bg-amber-500/15 text-amber-300'
              }`}
            >
              <Wifi size={11} />
              <span>
                {isP2p
                  ? 'WebRTC P2P 直连'
                  : isRelay
                    ? 'Hub 中继兜底'
                    : transportMode === 'connecting_p2p'
                      ? '正在 P2P 打洞…'
                      : transportMode === 'connecting_relay'
                        ? '正在中继连接…'
                        : '已断开'}
              </span>
            </span>
            {streamMeta.screenWidth > 0 && (
              <span className="hidden rounded-full border border-white/10 bg-white/5 px-2 py-0.5 font-mono text-[10px] text-slate-300 md:inline-flex">
                {streamMeta.screenWidth}×{streamMeta.screenHeight} ·{' '}
                {telemetry.fps > 0 ? `${telemetry.fps} FPS` : '静止'} ·{' '}
                {telemetry.kbps >= 1000
                  ? `${(telemetry.kbps / 1000).toFixed(1)} Mbps`
                  : `${telemetry.kbps} kbps`}
                {typeof telemetry.rttMs === 'number' ? ` · ${telemetry.rttMs}ms` : ''}
                {telemetry.rgb444 ? ' · 4:4:4' : ''}
              </span>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            {displays.length > 1 && (
              <label className="inline-flex items-center gap-1 rounded-md border border-white/10 bg-white/5 px-2 py-1 text-[11px] text-slate-200">
                <Monitor size={12} className="text-slate-400" />
                <select
                  value={selectedDisplay}
                  onChange={(e) => setSelectedDisplay(e.target.value)}
                  className="bg-transparent text-[11px] text-slate-100 outline-none"
                >
                  <option value="auto" className="bg-[#0d121b]">
                    自动显示器
                  </option>
                  {displays.map((d) => (
                    <option key={d.id} value={d.id} className="bg-[#0d121b]">
                      {d.name}
                      {d.width && d.height ? ` (${d.width}×${d.height})` : ''}
                    </option>
                  ))}
                </select>
              </label>
            )}

            <select
              value={presetId}
              onChange={(e) => setPresetId(e.target.value)}
              title="清晰度与帧率"
              className="h-7 rounded-md border border-white/10 bg-white/5 px-2 text-[11px] text-slate-200 outline-none"
            >
              {QUALITY_PRESETS.map((p) => (
                <option key={p.id} value={p.id} className="bg-[#0d121b]">
                  {p.label}
                </option>
              ))}
            </select>

            <button
              type="button"
              onClick={() => {
                if (interactive) {
                  releaseControl()
                } else {
                  setInteractive(true)
                  setNotice('')
                  stageBoxRef.current?.focus({ preventScroll: true })
                }
              }}
              title="快捷键：双击 Alt 或 Ctrl+Alt+Shift 立即脱离鼠键控制"
              className={`inline-flex h-7 items-center gap-1 rounded-md border px-2.5 text-[11px] font-medium transition-colors ${
                interactive
                  ? 'border-emerald-500/40 bg-emerald-500/15 text-emerald-300 hover:bg-emerald-500/25'
                  : 'border-amber-500/40 bg-amber-500/15 text-amber-200 hover:bg-amber-500/25'
              }`}
            >
              {interactive ? <MousePointerClick size={12} /> : <Eye size={12} />}
              <span>{interactive ? '脱离控制 (双击Alt)' : '已脱离 · 点此恢复'}</span>
            </button>

            <button
              type="button"
              onClick={() => setHideRemoteCursor((v) => !v)}
              title={
                hideRemoteCursor
                  ? '当前隐藏远端光标（0ms本机光标），点击切回显示远端鼠标'
                  : '当前显示远端鼠标，点击可隐藏远端鼠标避免双光标'
              }
              className={`inline-flex h-7 items-center gap-1 rounded-md border px-2 text-[11px] transition-colors ${
                hideRemoteCursor
                  ? 'border-sky-500/40 bg-sky-500/15 text-sky-300'
                  : 'border-white/10 bg-white/5 text-slate-300 hover:bg-white/10'
              }`}
            >
              <span>{hideRemoteCursor ? '本机光标' : '远端鼠标'}</span>
            </button>

            <button
              type="button"
              onClick={toggleAudio}
              title={audioEnabled ? '关闭远端声音' : '开启远端声音'}
              className={`inline-flex h-7 w-7 items-center justify-center rounded-md border transition-colors ${
                audioEnabled
                  ? 'border-emerald-500/40 bg-emerald-500/15 text-emerald-300'
                  : 'border-white/10 bg-white/5 text-slate-300 hover:bg-white/10'
              }`}
            >
              {audioEnabled ? <Volume2 size={13} /> : <VolumeX size={13} />}
            </button>

            <button
              type="button"
              disabled={clipBusy !== null}
              onClick={() => void handlePullClipboard()}
              title="复制远端剪贴板到本机"
              className="inline-flex h-7 items-center gap-1 rounded-md border border-white/10 bg-white/5 px-2 text-[11px] text-slate-200 hover:bg-white/10 disabled:opacity-50"
            >
              {copiedFlash ? (
                <Check size={12} className="text-emerald-400" />
              ) : (
                <ClipboardCopy size={12} />
              )}
              <span className="hidden sm:inline">拉剪贴板</span>
            </button>

            <button
              type="button"
              disabled={clipBusy !== null}
              onClick={() => void handlePushClipboard()}
              title="粘贴本机剪贴板到远端"
              className="inline-flex h-7 items-center gap-1 rounded-md border border-white/10 bg-white/5 px-2 text-[11px] text-slate-200 hover:bg-white/10 disabled:opacity-50"
            >
              <ClipboardPaste size={12} />
              <span className="hidden sm:inline">推剪贴板</span>
            </button>

            <button
              type="button"
              onClick={() => {
                if (isP2p || isRelay) {
                  transportRef.current?.sendJson({ type: 'keyframe' })
                } else {
                  setReconnectSeq((n) => n + 1)
                }
              }}
              title="刷新关键帧 / 重连"
              className="inline-flex h-7 w-7 items-center justify-center rounded-md border border-white/10 bg-white/5 text-slate-200 hover:bg-white/10"
            >
              <RefreshCw size={12.5} />
            </button>

            <button
              type="button"
              onClick={toggleFullscreen}
              title={isFullscreen ? '退出全屏' : '全屏'}
              className="inline-flex h-7 w-7 items-center justify-center rounded-md border border-white/10 bg-white/5 text-slate-200 hover:bg-white/10"
            >
              {isFullscreen ? <Minimize2 size={12.5} /> : <Maximize2 size={12.5} />}
            </button>

            <button
              type="button"
              onClick={() => void handleDisconnect()}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-rose-500/40 bg-rose-500/15 px-2.5 text-[11px] font-medium text-rose-300 hover:bg-rose-500/25"
            >
              <Unplug size={12} />
              <span>断开</span>
            </button>
          </div>
        </header>
        )}

        {/* Floating Notice / Error */}
        {(error || notice) && (
          <div
            className={`flex items-center justify-between gap-2 border-b px-3 py-1.5 text-xs ${
              error
                ? 'border-rose-500/30 bg-rose-500/15 text-rose-200'
                : 'border-emerald-500/25 bg-emerald-500/10 text-emerald-200'
            }`}
          >
            <span className="truncate">{error || notice}</span>
            <button
              type="button"
              onClick={() => {
                setError('')
                setNotice('')
              }}
              className="shrink-0 opacity-75 hover:opacity-100"
            >
              <X size={13} />
            </button>
          </div>
        )}

        {/* Remote Screen Stage */}
        <div
          ref={stageBoxRef}
          tabIndex={0}
          onPointerMove={handlePointerMove}
          onPointerDown={handlePointerDown}
          onPointerUp={handlePointerUp}
          onWheel={handleWheel}
          onKeyDown={handleKeyDown}
          onContextMenu={(e) => e.preventDefault()}
          style={{
            cursor:
              !interactive || !hideRemoteCursor
                ? 'default'
                : hostCursorHidden
                  ? remoteCursorCss
                  : 'default',
          }}
          className="relative flex min-h-0 flex-1 items-center justify-center overflow-hidden bg-[#05070b] outline-none"
        >
          {/* Fullscreen Floating Escape Pill (hover top center to expand) */}
          {isFullscreen && (
            <div
              onMouseEnter={() => setFsPillExpanded(true)}
              onMouseLeave={() => setFsPillExpanded(false)}
              className="absolute top-0 left-1/2 z-30 -translate-x-1/2 pt-1.5"
            >
              {fsPillExpanded ? (
                <div className="flex items-center gap-1.5 rounded-full border border-white/15 bg-[#0d121b]/95 px-3 py-1.5 text-[11px] shadow-2xl backdrop-blur-md">
                  <span className="font-medium text-slate-200">{session.host_name}</span>
                  <span className="font-mono text-[10px] text-slate-400">
                    {isP2p ? 'P2P' : '中继'}
                    {typeof telemetry.rttMs === 'number' ? ` ${telemetry.rttMs}ms` : ''} · {telemetry.fps}fps
                  </span>
                  <button
                    type="button"
                    onClick={() =>
                      interactive
                        ? releaseControl()
                        : (setInteractive(true), stageBoxRef.current?.focus({ preventScroll: true }))
                    }
                    className="rounded-full border border-amber-500/40 bg-amber-500/15 px-2.5 py-0.5 font-medium text-amber-200 hover:bg-amber-500/25"
                  >
                    {interactive ? '脱离控制 (双击Alt)' : '恢复操控'}
                  </button>
                  <button
                    type="button"
                    onClick={toggleFullscreen}
                    className="rounded-full border border-white/15 bg-white/10 px-2.5 py-0.5 text-slate-100 hover:bg-white/20"
                  >
                    退出全屏
                  </button>
                  <button
                    type="button"
                    onClick={() => void handleDisconnect()}
                    className="rounded-full border border-rose-500/40 bg-rose-500/15 px-2.5 py-0.5 font-medium text-rose-300 hover:bg-rose-500/25"
                  >
                    断开
                  </button>
                </div>
              ) : (
                <div className="rounded-full border border-white/15 bg-[#0d121b]/70 px-3 py-0.5 text-[10px] text-slate-300 backdrop-blur-sm">
                  双击 Alt 脱离控制 · 移至顶部退出全屏
                </div>
              )}
            </div>
          )}

          {/* Read-only (Released Control) Floating Hint */}
          {!interactive && streamMeta.screenWidth > 0 && (
            <div className="absolute bottom-4 left-1/2 z-20 flex -translate-x-1/2 items-center gap-2 rounded-full border border-amber-500/35 bg-[#0d121b]/90 px-3.5 py-1.5 text-xs text-amber-200 shadow-xl backdrop-blur-md">
              <Eye size={13} />
              <span>已脱离鼠键控制（只读模式）</span>
              <button
                type="button"
                onClick={() => {
                  setInteractive(true)
                  setNotice('')
                  stageBoxRef.current?.focus({ preventScroll: true })
                }}
                className="rounded-full bg-emerald-600 px-2.5 py-0.5 text-[11px] font-medium text-white hover:bg-emerald-500"
              >
                恢复操控
              </button>
            </div>
          )}
          {/* WebCodecs Canvas */}
          <canvas
            ref={canvasRef}
            className={`h-full w-full object-contain ${
              useMseVideo || jpegUrl ? 'hidden' : 'block'
            }`}
          />
          {/* MSE Hardware H.264 Fallback Video (for plain HTTP LAN contexts) */}
          <video
            ref={videoRef}
            autoPlay
            muted
            playsInline
            className={`h-full w-full object-contain ${useMseVideo && !jpegUrl ? 'block' : 'hidden'}`}
          />
          {/* JPEG Compatibility Fallback */}
          {jpegUrl && (
            <img
              src={jpegUrl}
              alt="remote screen"
              draggable={false}
              className="h-full w-full object-contain"
            />
          )}
          {/* Asynchronous Lossless RGB 4:4:4 Text Refinement Overlay */}
          <canvas
            ref={refineCanvasRef}
            className="pointer-events-none absolute inset-0 h-full w-full object-contain"
          />

          {/* Connecting Overlay */}
          {(isConnecting || streamMeta.screenWidth === 0) && !error && (
            <div className="pointer-events-none absolute inset-0 flex flex-col items-center justify-center gap-3 bg-[#070a0f]/80 backdrop-blur-xs">
              <Loader2 size={28} className="animate-spin text-emerald-400" />
              <div className="space-y-1 text-center">
                <p className="text-sm font-medium text-white">
                  {statusDetail || '正在建立远程桌面画面流…'}
                </p>
                <p className="text-[11px] text-slate-400">
                  目标主机：{session.host_name}（{session.host_os || 'desktop'}）
                </p>
              </div>
            </div>
          )}
        </div>
      </div>
    )
  }

  // ==================== LANDING / INVITE CODE ENTRY ====================
  const needsLogin = Boolean(config?.require_auth && !authToken)
  const browserSecure = typeof window === 'undefined' ? true : window.isSecureContext
  const hasWebCodecs = typeof window !== 'undefined' && 'VideoDecoder' in window
  const hasWebRtc = typeof window !== 'undefined' && 'RTCPeerConnection' in window

  const handlePasteInviteCode = async () => {
    try {
      const txt = await navigator.clipboard.readText()
      const clean = normalizeRemoteCodeInput(txt)
      if (clean) setCodeInput(clean)
    } catch {
      // clipboard permission blocked; user can paste natively
    }
  }

  return (
    <div className="relative flex min-h-screen flex-col overflow-hidden bg-bg text-fg">
      <div className="ambient-halo pointer-events-none fixed inset-0" />
      <div className="ambient-grid pointer-events-none fixed inset-0" />

      {/* Unified Editorial Obsidian Frosted Header */}
      <header className="nav-glass relative z-10 border-b border-line">
        <div className="mx-auto flex h-14 max-w-[1120px] items-center justify-between gap-3 px-4 sm:px-6">
          <div className="flex min-w-0 items-center gap-2.5">
            <button
              type="button"
              onClick={() => navigateSpa('/')}
              className="group flex shrink-0 items-center gap-2.5 text-left"
              title="返回 Hub 首页"
            >
              <div className="flex size-8 shrink-0 items-center justify-center rounded-xl border border-line-strong bg-elevated text-brand shadow-xs transition-colors group-hover:border-brand/40">
                <AstmoraLogo className="size-4" />
              </div>
              <span className="whitespace-nowrap text-sm font-semibold tracking-tight text-fg">
                Astmora Hub
              </span>
            </button>
            <span className="hidden sm:inline-flex">
              <Badge tone="jade" dot="on">
                Web 远控
              </Badge>
            </span>
          </div>

          <div className="flex shrink-0 items-center gap-1.5 sm:gap-2">
            <button
              type="button"
              onClick={() => navigateSpa('/')}
              className="inline-flex h-8 items-center gap-1.5 rounded-full px-2.5 text-xs font-medium whitespace-nowrap text-fg-secondary transition-colors hover:bg-subtle hover:text-fg sm:px-3"
              title="返回 Hub 首页"
            >
              <ArrowLeft className="size-3.5" />
              <span className="hidden sm:inline">Hub 首页</span>
            </button>
            <button
              type="button"
              onClick={() => navigateSpa('/admin')}
              className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-full border border-line bg-elevated px-3 text-xs font-medium whitespace-nowrap text-fg-secondary transition-colors hover:border-line-strong hover:text-fg"
            >
              <span className="sm:hidden">控制台</span>
              <span className="hidden sm:inline">管理控制台</span>
              <ArrowRight className="size-3" />
            </button>
            <button
              type="button"
              onClick={toggleTheme}
              aria-label={dark ? '切换浅色外观' : '切换深色外观'}
              className="inline-flex size-8 items-center justify-center rounded-full border border-line bg-elevated text-fg-secondary transition-colors hover:border-line-strong hover:text-fg"
            >
              {dark ? <Sun className="size-3.5" /> : <Moon className="size-3.5" />}
            </button>
          </div>
        </div>
      </header>

      <main className="relative z-10 flex flex-1 items-center justify-center px-4 py-10">
        <div className="animate-tab-enter w-full max-w-[496px] space-y-6">
          <div className="space-y-2.5 text-center">
            <div className="mx-auto inline-flex size-12 items-center justify-center rounded-2xl border border-emerald-500/30 bg-emerald-500/10 text-brand shadow-xs">
              <MonitorPlay size={22} />
            </div>
            <h1 className="font-[var(--font-display)] text-2xl font-semibold tracking-tight text-fg sm:text-[28px]">
              Astmora Web 远程控制
            </h1>
            <p className="mx-auto max-w-[420px] text-xs leading-relaxed text-fg-secondary text-balance">
              无需安装客户端，输入目标电脑的远控邀请码即可直连操控。优先建立{' '}
              <span className="font-medium text-brand-text">WebRTC P2P 加密直连</span>
              ，受限网络自动中继兜底。
            </p>
          </div>

          {!browserSecure && (
            <div className="flex items-start gap-2.5 rounded-2xl border border-amber-500/30 bg-amber-500/10 px-4 py-3 text-xs text-amber-700 dark:text-amber-300">
              <AlertTriangle className="mt-0.5 size-4 shrink-0" />
              <span>
                当前页面运行在非 HTTPS 环境中，浏览器的 WebCodecs 硬件解码与系统剪贴板同步将受限；建议使用 HTTPS 域名访问。
              </span>
            </div>
          )}

          <div className="rounded-2xl border border-line-strong bg-elevated/95 p-6 shadow-[var(--shadow-card)] backdrop-blur-md">
            {configLoading ? (
              <div className="flex items-center justify-center gap-2 py-8 text-xs text-fg-muted">
                <Loader2 size={16} className="animate-spin text-brand" />
                <span>正在检查 Hub 远控入口状态…</span>
              </div>
            ) : config && !config.enabled ? (
              <div className="space-y-2 py-6 text-center">
                <p className="text-sm font-medium text-rose-600 dark:text-rose-300">
                  当前 Hub 未启用 Web 远控入口
                </p>
                <p className="text-xs text-fg-muted">
                  请联系管理员设置{' '}
                  <code className="rounded bg-subtle px-1.5 py-0.5 font-mono text-fg">
                    ASTMORA_HUB_WEB_REMOTE_ENABLED=1
                  </code>
                  。
                </p>
              </div>
            ) : needsLogin ? (
              <form onSubmit={(e) => void handleHubAccountLogin(e)} className="space-y-4">
                <div className="space-y-1">
                  <h2 className="text-sm font-semibold text-fg">先登录 Astmora 账号</h2>
                  <p className="text-xs text-fg-secondary">
                    当前 Hub 已开启访问认证，请登录后再输入远控邀请码。
                  </p>
                </div>
                {error && (
                  <div className="rounded-xl border border-rose-500/30 bg-rose-500/10 px-3.5 py-2.5 text-xs text-rose-600 dark:text-rose-300">
                    {error}
                  </div>
                )}
                <div className="space-y-2.5">
                  <input
                    type="text"
                    value={loginHandle}
                    onChange={(e) => setLoginHandle(e.target.value)}
                    placeholder="账号名 / 邮箱"
                    className="h-10 w-full rounded-xl border border-line-strong bg-bg px-3.5 text-xs text-fg placeholder:text-fg-muted outline-none focus:border-brand"
                  />
                  <input
                    type="password"
                    value={loginPassword}
                    onChange={(e) => setLoginPassword(e.target.value)}
                    placeholder="密码"
                    className="h-10 w-full rounded-xl border border-line-strong bg-bg px-3.5 text-xs text-fg placeholder:text-fg-muted outline-none focus:border-brand"
                  />
                </div>
                <button
                  type="submit"
                  disabled={loginBusy || !loginHandle.trim() || !loginPassword}
                  className="pill-primary h-10 w-full text-xs"
                >
                  {loginBusy ? <Loader2 size={15} className="animate-spin" /> : <LogIn size={15} />}
                  <span>登录并继续</span>
                </button>
              </form>
            ) : (
              <form
                onSubmit={(e) => {
                  e.preventDefault()
                  void handleConnect()
                }}
                className="space-y-4"
              >
                <div className="space-y-1.5">
                  <label
                    htmlFor="web-remote-code-input"
                    className="flex items-center justify-between text-xs font-medium text-fg-secondary"
                  >
                    <span className="inline-flex items-center gap-1.5">
                      <KeyRound size={13} className="text-brand" />
                      <span>远控邀请码</span>
                    </span>
                    <span className="font-mono text-[10.5px] text-fg-muted">支持粘贴完整链接</span>
                  </label>
                  <div className="relative flex items-center">
                    <input
                      id="web-remote-code-input"
                      type="text"
                      autoFocus
                      value={codeInput}
                      onChange={(e) => setCodeInput(normalizeRemoteCodeInput(e.target.value))}
                      placeholder="输入 RC1-XXX-XXX-XXX 或 RCP-…"
                      className="h-12 w-full rounded-xl border border-line-strong bg-bg pr-20 pl-4 font-mono text-sm font-semibold tracking-wider text-fg placeholder:font-sans placeholder:text-xs placeholder:font-normal placeholder:tracking-normal placeholder:text-fg-muted outline-none transition-colors focus:border-brand sm:text-base"
                    />
                    <button
                      type="button"
                      onClick={() => void handlePasteInviteCode()}
                      title="从剪贴板粘贴邀请码"
                      className="absolute right-2 inline-flex h-8 items-center gap-1 rounded-lg border border-line bg-elevated px-2.5 text-[11px] font-medium text-fg-secondary transition-colors hover:border-line-strong hover:text-fg"
                    >
                      <ClipboardPaste className="size-3.5" />
                      <span>粘贴</span>
                    </button>
                  </div>
                </div>

                {error && (
                  <div className="flex items-center justify-between gap-2 rounded-xl border border-rose-500/30 bg-rose-500/10 px-3.5 py-2.5 text-xs text-rose-600 dark:text-rose-300">
                    <span>{error}</span>
                    <button type="button" onClick={() => setError('')} aria-label="关闭提示">
                      <X size={13} />
                    </button>
                  </div>
                )}

                {notice && (
                  <div className="flex items-center justify-between gap-2 rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-3.5 py-2.5 text-xs text-emerald-700 dark:text-emerald-300">
                    <span>{notice}</span>
                    <button type="button" onClick={() => setNotice('')} aria-label="关闭提示">
                      <X size={13} />
                    </button>
                  </div>
                )}

                <button
                  type="submit"
                  disabled={connecting || !codeInput.trim()}
                  className="pill-primary h-11 w-full text-xs sm:text-sm"
                >
                  {connecting ? (
                    <Loader2 size={16} className="animate-spin" />
                  ) : (
                    <MonitorPlay size={16} />
                  )}
                  <span>{connecting ? '正在定位源电脑…' : '立即远程控制'}</span>
                </button>

                <div className="space-y-2 rounded-xl border border-line bg-subtle/50 p-3.5 text-[11.5px] leading-relaxed text-fg-secondary">
                  <div className="flex items-start gap-2">
                    <ShieldCheck size={14} className="mt-0.5 shrink-0 text-brand" />
                    <span>
                      <strong className="text-fg">P2P 加密直连优先：</strong>
                      Hub 仅验证邀请码并协助交换信令，打洞成功后画面与鼠键直连源电脑，不经服务器流量。
                    </span>
                  </div>
                  <div className="flex items-start gap-2">
                    <Wifi size={14} className="mt-0.5 shrink-0 text-sky-500" />
                    <span>
                      <strong className="text-fg">零组网暴露 &amp; 全电脑兼容：</strong>
                      仅授予远程桌面控制权，支持所有接入本 Hub 的 Astmora 桌面端与轻量节点主机。
                    </span>
                  </div>
                </div>
              </form>
            )}

            {/* Live Browser Hardware Capabilities Strip */}
            <div className="mt-5 flex flex-wrap items-center justify-between gap-2 border-t border-line pt-4">
              <span className="inline-flex items-center gap-1.5 text-[11px] text-fg-muted">
                <Cpu className="size-3.5" />
                <span>本机浏览器能力</span>
              </span>
              <div className="flex flex-wrap gap-1.5">
                <Badge tone={hasWebRtc ? 'jade' : 'amber'}>
                  {hasWebRtc ? 'WebRTC P2P 就绪' : '仅中继模式'}
                </Badge>
                <Badge tone={hasWebCodecs && browserSecure ? 'jade' : 'neutral'}>
                  {hasWebCodecs && browserSecure ? 'WebCodecs 硬件 H.264' : 'MSE / JPEG 兼容'}
                </Badge>
              </div>
            </div>
          </div>

          <div className="flex items-center justify-between px-1 text-[11px] text-fg-muted">
            <span>Astmora Web Remote · P2P + 自动中继</span>
            <button
              type="button"
              onClick={() => navigateSpa('/admin')}
              className="transition-colors hover:text-fg"
            >
              Hub 管理台 →
            </button>
          </div>
        </div>
      </main>
    </div>
  )
}
