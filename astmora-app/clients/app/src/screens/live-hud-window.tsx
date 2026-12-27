import { useCallback, useEffect, useRef, useState } from 'react'
import {
  BookmarkPlus,
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  GripVertical,
  Hand,
  Lock,
  Mic,
  MicOff,
  MonitorCog,
  OctagonAlert,
  Play,
  Radio,
  Send,
  ShieldAlert,
  Trash2,
  Volume2,
  X,
  Zap,
} from 'lucide-react'

import { AstmoraRobotAvatar, type RobotMood } from '@/components/astmora-robot-avatar'
import { apiUrl, websocketUrl } from '@/server-base'

type ControlMode = 'guide' | 'dry_run' | 'background' | 'drive'
type LiveEngineMode = 'stream' | 'realtime'

type LiveControlState = {
  human_takeover?: boolean
  owner?: string
  control_mode?: ControlMode | string
  pause_reason?: string | null
}

type PrivateModeState = {
  enabled: boolean
  app_name?: string | null
}

type ConfirmRequest = {
  confirm_id: string
  device_id: string
  display_id: number
  category: string
  summary: string
  command: string
  timeout_secs: number
  expires_at_ms: number
}

type HudChatTurn = {
  id: number
  role: 'user' | 'assistant'
  text: string
  ok?: boolean
  ms?: number
}

function getQueryParam(name: string, fallback = ''): string {
  if (typeof window === 'undefined') return fallback
  return new URLSearchParams(window.location.search).get(name)?.trim() || fallback
}

function sanitizeDisplayText(raw: string): string {
  return raw
    .replace(/傻妞|小牛/g, 'Astmora')
    .replace(/^[🧠💭🎙📞⏳⚡✂📸]\s*/u, '')
    .trim()
}

function resolveHudHttpUrl(path: string, serverOverride: string): string {
  if (serverOverride) {
    const clean = serverOverride.replace(/\/+$/, '')
    const normPath = path.startsWith('/') ? path : `/${path}`
    return `${clean}${normPath}`
  }
  return apiUrl(path)
}

function resolveHudWsUrl(path: string, serverOverride: string): string {
  if (serverOverride) {
    const clean = serverOverride.replace(/\/+$/, '')
    const wsBase = clean.startsWith('https://')
      ? `wss://${clean.slice(8)}`
      : clean.startsWith('http://')
        ? `ws://${clean.slice(7)}`
        : clean
    const normPath = path.startsWith('/') ? path : `/${path}`
    return `${wsBase}${normPath}`
  }
  return websocketUrl(path)
}

function uint8ToBase64(bytes: Uint8Array): string {
  let binary = ''
  const chunk = 0x4000
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk))
  }
  return btoa(binary)
}

function downsampleTo16kPcm16(input: Float32Array, inputRate: number): Uint8Array {
  const targetRate = 16000
  const ratio = Math.max(1, inputRate / targetRate)
  const outLen = Math.max(1, Math.floor(input.length / ratio))
  const pcm = new Int16Array(outLen)
  for (let i = 0; i < outLen; i++) {
    const start = Math.floor(i * ratio)
    const end = Math.min(input.length, Math.max(start + 1, Math.floor((i + 1) * ratio)))
    let sum = 0
    for (let j = start; j < end; j++) {
      sum += input[j] ?? 0
    }
    const sample = Math.max(-1, Math.min(1, sum / Math.max(1, end - start)))
    pcm[i] = sample < 0 ? Math.round(sample * 32768) : Math.round(sample * 32767)
  }
  return new Uint8Array(pcm.buffer)
}

function downsampleTo16kPcm16Base64(input: Float32Array, inputRate: number): string {
  return uint8ToBase64(downsampleTo16kPcm16(input, inputRate))
}

function encodePcm16ChunksToWav(chunks: Uint8Array[], sampleRate = 16000): Blob {
  let totalBytes = 0
  for (const c of chunks) totalBytes += c.byteLength
  const header = new ArrayBuffer(44)
  const view = new DataView(header)
  const writeStr = (off: number, s: string) => {
    for (let i = 0; i < s.length; i++) view.setUint8(off + i, s.charCodeAt(i))
  }
  writeStr(0, 'RIFF')
  view.setUint32(4, 36 + totalBytes, true)
  writeStr(8, 'WAVE')
  writeStr(12, 'fmt ')
  view.setUint32(16, 16, true)
  view.setUint16(20, 1, true)
  view.setUint16(22, 1, true)
  view.setUint32(24, sampleRate, true)
  view.setUint32(28, sampleRate * 2, true)
  view.setUint16(32, 2, true)
  view.setUint16(34, 16, true)
  writeStr(36, 'data')
  view.setUint32(40, totalBytes, true)
  const merged = new Uint8Array(44 + totalBytes)
  merged.set(new Uint8Array(header), 0)
  let offset = 44
  for (const c of chunks) {
    merged.set(c, offset)
    offset += c.byteLength
  }
  return new Blob([merged], { type: 'audio/wav' })
}

function decodePcm16Base64ToFloat32(b64: string): Float32Array<ArrayBuffer> {
  const raw = atob(b64)
  const bytes = new Uint8Array(raw.length)
  for (let i = 0; i < raw.length; i++) {
    bytes[i] = raw.charCodeAt(i)
  }
  return decodePcm16BytesToFloat32(bytes)
}

function decodePcm16BytesToFloat32(bytes: Uint8Array): Float32Array<ArrayBuffer> {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  const len = Math.floor(bytes.byteLength / 2)
  const out = new Float32Array(new ArrayBuffer(len * 4))
  for (let i = 0; i < len; i++) {
    out[i] = view.getInt16(i * 2, true) / 32768
  }
  return out
}

function parseSampleRateFromMime(mime?: string): number {
  const match = mime?.match(/rate=(\d+)/i)
  const parsed = match ? Number(match[1]) : 24000
  return Number.isFinite(parsed) && parsed >= 8000 && parsed <= 48000 ? parsed : 24000
}

function computeFloatRms(ch: Float32Array): number {
  let sum = 0
  for (let i = 0; i < ch.length; i++) {
    const v = ch[i] ?? 0
    sum += v * v
  }
  return Math.sqrt(sum / Math.max(1, ch.length))
}

async function invokeTauriLive<T = unknown>(
  cmd: string,
  args: Record<string, unknown> = {},
): Promise<T | null> {
  if (typeof window === 'undefined') return null
  const g = window as unknown as {
    __TAURI__?: { core?: { invoke?: (c: string, a?: Record<string, unknown>) => Promise<T> } }
    __TAURI_INTERNALS__?: { invoke?: (c: string, a?: Record<string, unknown>) => Promise<T> }
  }
  const fn = g.__TAURI__?.core?.invoke ?? g.__TAURI_INTERNALS__?.invoke
  if (typeof fn !== 'function') return null
  try {
    return await fn(cmd, args)
  } catch {
    return null
  }
}

const MODES: Array<{ id: ControlMode; label: string; hint: string }> = [
  { id: 'background', label: '隔离屏', hint: '智能体在后台隔离屏运行，不抢主屏鼠标' },
  { id: 'drive', label: '主屏幕', hint: '直接操控当前物理主屏幕（高危需确认）' },
]

function categoryLabel(cat: string): string {
  switch (cat) {
    case 'payment':
      return '支付/转账'
    case 'destructive':
      return '高危/删除'
    case 'outbound':
      return '外发消息'
    case 'credential':
      return '凭证/密码'
    default:
      return '高危操作'
  }
}

export function LiveHudWindowScreen() {
  const deviceId = getQueryParam('deviceId', 'local')
  const serverOverride = getQueryParam('server', '')
  const initialMode = (getQueryParam('mode', '') === 'drive' ? 'drive' : 'background') as ControlMode

  const wsRef = useRef<WebSocket | null>(null)
  const realtimeWsRef = useRef<WebSocket | null>(null)
  const asrWsRef = useRef<WebSocket | null>(null)
  const asrChunksRef = useRef<Uint8Array[]>([])
  const asrPartialRef = useRef<string>('')
  const asrFinalizedRef = useRef<boolean>(false)
  const asrSpokenRef = useRef<boolean>(false)
  const asrLastVoiceAtRef = useRef<number>(0)
  const asrStartedAtRef = useRef<number>(0)
  const asrVadTimerRef = useRef<number | null>(null)
  const captureStreamRef = useRef<MediaStream | null>(null)
  const captureCtxRef = useRef<AudioContext | null>(null)
  const captureProcRef = useRef<ScriptProcessorNode | null>(null)
  const playCtxRef = useRef<AudioContext | null>(null)
  const activeSourcesRef = useRef<AudioBufferSourceNode[]>([])
  const nextPlayTimeRef = useRef<number>(0)
  const lastEscRef = useRef<number>(0)
  const inputRef = useRef<HTMLInputElement | null>(null)
  const chatScrollRef = useRef<HTMLDivElement | null>(null)
  const turnIdRef = useRef<number>(1)

  const [wsConnected, setWsConnected] = useState(false)
  const [engineMode, setEngineMode] = useState<LiveEngineMode>('stream')
  const [micActive, setMicActive] = useState(false)
  const [realtimeReady, setRealtimeReady] = useState(false)
  const [privateMode, setPrivateMode] = useState<PrivateModeState>({ enabled: false })
  const [controlState, setControlState] = useState<LiveControlState>({
    control_mode: initialMode,
    human_takeover: false,
    owner: 'idle',
  })
  const [pendingConfirms, setPendingConfirms] = useState<ConfirmRequest[]>([])
  const [commandInput, setCommandInput] = useState('')
  const [busy, setBusy] = useState(false)
  const [speakingTurnId, setSpeakingTurnId] = useState<number | null>(null)
  const [copiedTurnId, setCopiedTurnId] = useState<number | null>(null)
  const [turns, setTurns] = useState<HudChatTurn[]>([])
  const [chatExpanded, setChatExpanded] = useState(false)
  const [feedback, setFeedback] = useState<{ ok: boolean; text: string; ms?: number } | null>(null)
  const [nowMs, setNowMs] = useState(() => Date.now())

  const appendTurn = useCallback(
    (role: 'user' | 'assistant', rawText: string, opts?: { ok?: boolean; ms?: number }) => {
      const clean = sanitizeDisplayText(rawText)
      if (!clean) return
      const next: HudChatTurn = {
        id: turnIdRef.current++,
        role,
        text: clean,
        ok: opts?.ok ?? true,
        ms: opts?.ms,
      }
      setTurns((prev) => [...prev.slice(-29), next])
      setChatExpanded(true)
    },
    [],
  )

  useEffect(() => {
    if (!chatExpanded) return
    const el = chatScrollRef.current
    if (el) {
      el.scrollTop = el.scrollHeight
    }
  }, [turns, busy, chatExpanded])

  useEffect(() => {
    const prevHtmlBg = document.documentElement.style.background
    const prevBodyBg = document.body.style.background
    document.documentElement.style.background = '#0B1222'
    document.body.style.background = '#0B1222'
    inputRef.current?.focus()
    return () => {
      document.documentElement.style.background = prevHtmlBg
      document.body.style.background = prevBodyBg
    }
  }, [])

  useEffect(() => {
    if (pendingConfirms.length === 0) return
    const timer = window.setInterval(() => setNowMs(Date.now()), 120)
    return () => window.clearInterval(timer)
  }, [pendingConfirms.length])

  useEffect(() => {
    let disposed = false
    let reconnectTimer: number | null = null

    const connect = () => {
      if (disposed) return
      const url = resolveHudWsUrl(
        `/api/live-control/ws?device_id=${encodeURIComponent(deviceId)}`,
        serverOverride,
      )
      const ws = new WebSocket(url)
      wsRef.current = ws

      ws.onopen = () => {
        if (!disposed) setWsConnected(true)
      }

      ws.onmessage = (event) => {
        if (disposed || typeof event.data !== 'string') return
        try {
          const msg = JSON.parse(event.data) as {
            type?: string
            controlState?: LiveControlState
            pendingConfirms?: ConfirmRequest[]
            privateMode?: PrivateModeState
            confirm?: ConfirmRequest
            resolution?: { confirm_id?: string }
            ok?: boolean
            error?: string
            event?: {
              type?: string
              message?: string
              index?: number
              line?: string
              ok?: boolean
              elapsed_ms?: number
            }
            result?: {
              source?: string
              executed_lines?: number
              reply?: string
              summary?: string
              clocks?: { total_ms?: number }
            }
          }
          if (msg.type === 'init') {
            if (msg.controlState) setControlState(msg.controlState)
            if (Array.isArray(msg.pendingConfirms)) setPendingConfirms(msg.pendingConfirms)
            if (msg.privateMode) setPrivateMode(msg.privateMode)
          } else if (msg.type === 'takeover_changed' && msg.controlState) {
            setControlState(msg.controlState)
          } else if (msg.type === 'confirm_request' && msg.confirm) {
            setPendingConfirms((prev) => [
              ...prev.filter((c) => c.confirm_id !== msg.confirm!.confirm_id),
              msg.confirm!,
            ])
          } else if (msg.type === 'confirm_resolved' && msg.resolution?.confirm_id) {
            const cid = msg.resolution.confirm_id
            setPendingConfirms((prev) => prev.filter((c) => c.confirm_id !== cid))
          } else if (msg.type === 'planner_event' && msg.event) {
            const ev = msg.event
            if (ev.type === 'status' && ev.message) {
              setFeedback({ ok: true, text: sanitizeDisplayText(ev.message) })
            } else if (ev.type === 'line_planned' && ev.line) {
              setFeedback({ ok: true, text: `规划：${ev.line}` })
            } else if (ev.type === 'line_executed' && ev.line) {
              const stepNum = typeof ev.index === 'number' ? ev.index + 1 : 1
              setFeedback({
                ok: ev.ok !== false,
                text: `步骤 #${stepNum}：${ev.line}`,
                ms: ev.elapsed_ms,
              })
            }
          } else if (msg.type === 'command_result') {
            setBusy(false)
            const ms = msg.result?.clocks?.total_ms
            if (msg.ok) {
              const replyText = (msg.result?.reply || msg.result?.summary || '').trim()
              const label =
                typeof msg.result?.executed_lines === 'number'
                  ? `已完成 ${msg.result.executed_lines} 步`
                  : replyText
                    ? '已回复'
                    : '指令已执行'
              if (replyText) {
                appendTurn('assistant', replyText, { ok: true, ms })
              } else if (typeof msg.result?.executed_lines === 'number') {
                appendTurn('assistant', `已完成 ${msg.result.executed_lines} 步桌面操作。`, {
                  ok: true,
                  ms,
                })
              }
              setFeedback({ ok: true, text: label, ms })
            } else {
              const errMsg = msg.error || '执行失败'
              appendTurn('assistant', errMsg, { ok: false, ms })
              setFeedback({ ok: false, text: errMsg })
            }
          }
        } catch {
          // Ignore malformed WS frames
        }
      }

      ws.onclose = () => {
        if (!disposed) {
          setWsConnected(false)
          wsRef.current = null
          reconnectTimer = window.setTimeout(connect, 1500)
        }
      }
      ws.onerror = () => ws.close()
    }

    connect()
    return () => {
      disposed = true
      if (reconnectTimer !== null) window.clearTimeout(reconnectTimer)
      wsRef.current?.close()
      wsRef.current = null
    }
  }, [appendTurn, deviceId, serverOverride])

  const sendWs = useCallback((payload: Record<string, unknown>): boolean => {
    const ws = wsRef.current
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify(payload))
      return true
    }
    return false
  }, [])

  const stopPlaybackSources = useCallback(() => {
    for (const src of activeSourcesRef.current) {
      try {
        src.stop()
      } catch {
        // Ignore already stopped sources
      }
    }
    activeSourcesRef.current = []
    nextPlayTimeRef.current = 0
    setSpeakingTurnId(null)
  }, [])

  const playFloat32Samples = useCallback(
    (samples: Float32Array<ArrayBuffer>, sampleRate: number, onEnded?: () => void) => {
      if (samples.length === 0 || typeof window === 'undefined') return
      let ctx = playCtxRef.current
      if (!ctx || ctx.state === 'closed') {
        ctx = new AudioContext()
        playCtxRef.current = ctx
      }
      if (ctx.state === 'suspended') {
        void ctx.resume().catch(() => {})
      }
      const buffer = ctx.createBuffer(1, samples.length, sampleRate)
      buffer.copyToChannel(samples, 0)
      const source = ctx.createBufferSource()
      source.buffer = buffer
      source.connect(ctx.destination)
      const now = ctx.currentTime
      const startAt = Math.max(now + 0.015, nextPlayTimeRef.current)
      nextPlayTimeRef.current = startAt + buffer.duration
      activeSourcesRef.current.push(source)
      source.onended = () => {
        activeSourcesRef.current = activeSourcesRef.current.filter((s) => s !== source)
        onEnded?.()
      }
      source.start(startAt)
    },
    [],
  )

  const schedulePcmAudio = useCallback(
    (audioB64: string, mime?: string) => {
      if (!audioB64) return
      try {
        const sampleRate = parseSampleRateFromMime(mime)
        const samples = decodePcm16Base64ToFloat32(audioB64)
        playFloat32Samples(samples, sampleRate)
      } catch {
        // Ignore malformed audio delta chunks
      }
    },
    [playFloat32Samples],
  )

  const speakTurn = useCallback(
    async (turn: HudChatTurn) => {
      if (speakingTurnId === turn.id) {
        stopPlaybackSources()
        return
      }
      stopPlaybackSources()
      setSpeakingTurnId(turn.id)
      try {
        const resp = await fetch(resolveHudHttpUrl('/api/audio/speech', serverOverride), {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            input: turn.text.slice(0, 260),
            response_format: 'pcm',
            language: 'zh',
          }),
        })
        if (!resp.ok) {
          setSpeakingTurnId(null)
          setFeedback({ ok: false, text: '语音合成暂不可用' })
          return
        }
        const rate = Number(resp.headers.get('x-audio-sample-rate') || '24000') || 24000
        const buf = new Uint8Array(await resp.arrayBuffer())
        const samples = decodePcm16BytesToFloat32(buf)
        playFloat32Samples(samples, rate, () => {
          setSpeakingTurnId((cur) => (cur === turn.id ? null : cur))
        })
      } catch {
        setSpeakingTurnId(null)
        setFeedback({ ok: false, text: '语音播报连接失败' })
      }
    },
    [playFloat32Samples, serverOverride, speakingTurnId, stopPlaybackSources],
  )

  const releaseMicHardware = useCallback(() => {
    if (asrVadTimerRef.current !== null) {
      window.clearInterval(asrVadTimerRef.current)
      asrVadTimerRef.current = null
    }
    if (captureProcRef.current) {
      captureProcRef.current.onaudioprocess = null
      captureProcRef.current.disconnect()
      captureProcRef.current = null
    }
    if (captureStreamRef.current) {
      for (const track of captureStreamRef.current.getTracks()) {
        track.stop()
      }
      captureStreamRef.current = null
    }
    if (captureCtxRef.current) {
      void captureCtxRef.current.close().catch(() => {})
      captureCtxRef.current = null
    }
    setMicActive(false)
  }, [])

  const stopMicCapture = useCallback(() => {
    releaseMicHardware()
    if (asrWsRef.current) {
      try {
        asrWsRef.current.close()
      } catch {
        // Ignore WS close failure
      }
      asrWsRef.current = null
    }
    asrChunksRef.current = []
    asrPartialRef.current = ''
    asrFinalizedRef.current = true
  }, [releaseMicHardware])

  const closeRealtimeSession = useCallback(() => {
    stopMicCapture()
    stopPlaybackSources()
    if (playCtxRef.current) {
      void playCtxRef.current.close().catch(() => {})
      playCtxRef.current = null
    }
    if (realtimeWsRef.current) {
      try {
        realtimeWsRef.current.close()
      } catch {
        // Ignore WS close failure
      }
      realtimeWsRef.current = null
    }
    setRealtimeReady(false)
  }, [stopMicCapture, stopPlaybackSources])

  useEffect(() => {
    return () => {
      closeRealtimeSession()
    }
  }, [closeRealtimeSession])

  const ensureRealtimeWs = useCallback(async (): Promise<WebSocket | null> => {
    const existing = realtimeWsRef.current
    if (existing && existing.readyState === WebSocket.OPEN) {
      return existing
    }
    if (existing) {
      try {
        existing.close()
      } catch {
        // Ignore close error
      }
      realtimeWsRef.current = null
    }

    const url = resolveHudWsUrl(
      `/api/live-control/realtime/ws?device_id=${encodeURIComponent(deviceId)}`,
      serverOverride,
    )
    const ws = new WebSocket(url)
    realtimeWsRef.current = ws

    ws.onmessage = (event) => {
      if (typeof event.data !== 'string') return
      try {
        const msg = JSON.parse(event.data) as {
          type?: string
          vendor?: string
          error?: string
          audio_b64?: string
          mime?: string
          text?: string
          name?: string
          goal?: string
          summary?: string
          ok?: boolean
        }
        switch (msg.type) {
          case 'realtime_ready':
            setRealtimeReady(true)
            setFeedback({ ok: true, text: `全双工 Live 已就绪 (${msg.vendor || 'live'})` })
            break
          case 'realtime_error':
            setRealtimeReady(false)
            stopMicCapture()
            setFeedback({ ok: false, text: msg.error || '全双工 Live 连接失败' })
            break
          case 'audio_delta':
            if (msg.audio_b64) schedulePcmAudio(msg.audio_b64, msg.mime)
            break
          case 'interrupted':
            stopPlaybackSources()
            setFeedback({ ok: true, text: '已打断播报' })
            break
          case 'text_delta':
          case 'live_say':
            if (msg.text?.trim()) {
              const txt = msg.text.trim()
              setFeedback({ ok: true, text: txt.slice(0, 68) })
              if (msg.type === 'live_say') {
                appendTurn('assistant', txt, { ok: true })
              }
            }
            break
          case 'tool_call':
            if (msg.name) {
              setFeedback({ ok: true, text: `调用工具：${msg.name}` })
            }
            break
          case 'live_task_started':
            setFeedback({ ok: true, text: `已委派任务：${(msg.goal || '').slice(0, 44)}` })
            break
          case 'live_task_done':
            if (msg.summary?.trim()) {
              appendTurn('assistant', msg.summary.trim(), { ok: msg.ok !== false })
            }
            setFeedback({
              ok: msg.ok !== false,
              text: `任务完成：${(msg.summary || '').slice(0, 52)}`,
            })
            break
        }
      } catch {
        // Ignore malformed realtime frames
      }
    }

    ws.onclose = () => {
      if (realtimeWsRef.current === ws) {
        realtimeWsRef.current = null
      }
      setRealtimeReady(false)
      stopMicCapture()
    }

    return await new Promise<WebSocket | null>((resolve) => {
      const timer = window.setTimeout(() => resolve(ws.readyState === WebSocket.OPEN ? ws : null), 4000)
      ws.onopen = () => {
        window.clearTimeout(timer)
        resolve(ws)
      }
      ws.onerror = () => {
        window.clearTimeout(timer)
        resolve(null)
      }
    })
  }, [appendTurn, deviceId, schedulePcmAudio, serverOverride, stopMicCapture, stopPlaybackSources])

  const submitCommandText = useCallback(
    async (rawText: string) => {
      const text = rawText.trim()
      if (!text) return
      setBusy(true)
      setCommandInput('')
      appendTurn('user', text)
      setFeedback({ ok: true, text: 'Astmora 思考中…' })

      if (engineMode === 'realtime') {
        const rws = await ensureRealtimeWs()
        setBusy(false)
        if (rws && rws.readyState === WebSocket.OPEN) {
          rws.send(JSON.stringify({ type: 'text', text }))
          setFeedback({ ok: true, text: '已发送至全双工 Live' })
        } else {
          const err = '未检测到实时模型凭证或连接失败'
          appendTurn('assistant', err, { ok: false })
          setFeedback({ ok: false, text: err })
        }
        return
      }

      if (sendWs({ type: 'command', text, display_id: 0 })) {
        return
      }
      try {
        const resp = await fetch(resolveHudHttpUrl('/api/live-control/command', serverOverride), {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ device_id: deviceId, text, allow_confirm: true }),
        })
        const data = (await resp.json()) as {
          ok?: boolean
          error?: string
          result?: {
            reply?: string
            summary?: string
            clocks?: { total_ms?: number }
          }
        }
        setBusy(false)
        const ms = data.result?.clocks?.total_ms
        if (resp.ok && data.ok) {
          const reply = (data.result?.reply || data.result?.summary || '').trim()
          if (reply) {
            appendTurn('assistant', reply, { ok: true, ms })
          }
          setFeedback({ ok: true, text: reply ? '已回复' : '指令已执行', ms })
        } else {
          const err = data.error || '执行失败'
          appendTurn('assistant', err, { ok: false, ms })
          setFeedback({ ok: false, text: err })
        }
      } catch {
        setBusy(false)
        const err = '无法连接 Astmora 服务'
        appendTurn('assistant', err, { ok: false })
        setFeedback({ ok: false, text: err })
      }
    },
    [appendTurn, deviceId, engineMode, ensureRealtimeWs, sendWs, serverOverride],
  )

  const finishServerAsrAndSubmit = useCallback(async () => {
    if (asrFinalizedRef.current) return
    releaseMicHardware()
    setFeedback({ ok: true, text: '正在识别语音…' })

    const ws = asrWsRef.current
    const fallbackUpload = async () => {
      if (asrFinalizedRef.current) return
      asrFinalizedRef.current = true
      const chunks = asrChunksRef.current
      asrChunksRef.current = []
      const partialFallback = asrPartialRef.current.trim()
      if (chunks.length > 0) {
        try {
          const wav = encodePcm16ChunksToWav(chunks, 16000)
          const resp = await fetch(
            resolveHudHttpUrl('/api/audio/transcriptions?filename=hud.wav&language=zh', serverOverride),
            {
              method: 'POST',
              headers: { 'Content-Type': 'audio/wav', Accept: 'application/json' },
              body: wav,
            },
          )
          if (resp.ok) {
            const data = (await resp.json()) as { text?: string }
            const spoken = (data.text || '').trim() || partialFallback
            if (spoken) {
              setCommandInput(spoken)
              void submitCommandText(spoken)
              return
            }
          }
        } catch {
          // Fall back to partial transcript if available
        }
      }
      if (partialFallback) {
        setCommandInput(partialFallback)
        void submitCommandText(partialFallback)
      } else {
        setFeedback({ ok: false, text: '未识别到有效语音，请重试' })
      }
    }

    if (ws && ws.readyState === WebSocket.OPEN) {
      try {
        ws.send(JSON.stringify({ type: 'finish' }))
      } catch {
        void fallbackUpload()
        return
      }
      window.setTimeout(() => {
        if (!asrFinalizedRef.current) {
          try {
            ws.close()
          } catch {
            // Ignore close error
          }
          asrWsRef.current = null
          void fallbackUpload()
        }
      }, 3200)
    } else {
      void fallbackUpload()
    }
  }, [releaseMicHardware, serverOverride, submitCommandText])

  const handleToggleMic = useCallback(async () => {
    if (micActive) {
      if (engineMode === 'stream' && asrWsRef.current) {
        void finishServerAsrAndSubmit()
        return
      }
      stopMicCapture()
      setFeedback({ ok: true, text: '麦克风已关闭' })
      return
    }

    if (engineMode === 'realtime') {
      if (!navigator.mediaDevices?.getUserMedia) {
        const nativeOk = await invokeTauriLive<boolean>('trigger_live_voice')
        setFeedback(
          nativeOk
            ? { ok: true, text: '已切至系统原生麦克风聆听…' }
            : { ok: false, text: '当前环境不支持实时麦克风采集' },
        )
        return
      }
      const rws = await ensureRealtimeWs()
      if (!rws || rws.readyState !== WebSocket.OPEN) {
        setFeedback({ ok: false, text: '全双工 Live 尚未连上，请检查实时模型 Key' })
        return
      }
      try {
        const stream = await navigator.mediaDevices.getUserMedia({
          audio: { echoCancellation: true, noiseSuppression: true, channelCount: 1 },
        })
        captureStreamRef.current = stream
        const ctx = new AudioContext()
        captureCtxRef.current = ctx
        const source = ctx.createMediaStreamSource(stream)
        const proc = ctx.createScriptProcessor(4096, 1, 1)
        const muteGain = ctx.createGain()
        muteGain.gain.value = 0
        proc.onaudioprocess = (ev) => {
          const activeWs = realtimeWsRef.current
          if (!activeWs || activeWs.readyState !== WebSocket.OPEN) return
          const ch = ev.inputBuffer.getChannelData(0)
          const b64 = downsampleTo16kPcm16Base64(ch, ctx.sampleRate)
          activeWs.send(JSON.stringify({ type: 'audio_chunk', audio_b64: b64 }))
        }
        source.connect(proc)
        proc.connect(muteGain)
        muteGain.connect(ctx.destination)
        captureProcRef.current = proc
        setMicActive(true)
        setFeedback({ ok: true, text: '全双工实时收音中（可随时打断）' })
      } catch {
        stopMicCapture()
        const nativeOk = await invokeTauriLive<boolean>('trigger_live_voice')
        setFeedback(
          nativeOk
            ? { ok: true, text: '已切至系统原生麦克风聆听…' }
            : { ok: false, text: '麦克风权限未授权或设备不可用' },
        )
      }
      return
    }

    if (!navigator.mediaDevices?.getUserMedia) {
      const nativeOk = await invokeTauriLive<boolean>('trigger_live_voice')
      setFeedback(
        nativeOk
          ? { ok: true, text: '已启动系统原生语音聆听，请直接说话…' }
          : { ok: false, text: '当前环境不支持麦克风采集，请直接输入' },
      )
      return
    }

    try {
      const stream = await navigator.mediaDevices.getUserMedia({
        audio: { echoCancellation: true, noiseSuppression: true, channelCount: 1 },
      })
      captureStreamRef.current = stream
      const ctx = new AudioContext()
      captureCtxRef.current = ctx
      asrChunksRef.current = []
      asrPartialRef.current = ''
      asrFinalizedRef.current = false
      asrSpokenRef.current = false
      const now = Date.now()
      asrStartedAtRef.current = now
      asrLastVoiceAtRef.current = now

      const wsUrl = resolveHudWsUrl('/api/audio/stream?language=zh', serverOverride)
      const aws = new WebSocket(wsUrl)
      aws.binaryType = 'arraybuffer'
      asrWsRef.current = aws
      const prebuffer: Uint8Array[] = []

      aws.onopen = () => {
        while (prebuffer.length > 0 && aws.readyState === WebSocket.OPEN) {
          const frame = prebuffer.shift()
          if (frame) aws.send(frame)
        }
      }
      aws.onmessage = (ev) => {
        if (typeof ev.data !== 'string' || asrFinalizedRef.current) return
        try {
          const msg = JSON.parse(ev.data) as { type?: string; text?: string; message?: string }
          if (msg.type === 'partial' || msg.type === 'segment') {
            const txt = (msg.text || '').trim()
            if (txt) {
              asrPartialRef.current = txt
              asrSpokenRef.current = true
              asrLastVoiceAtRef.current = Date.now()
              setCommandInput(txt)
            }
          } else if (msg.type === 'final') {
            asrFinalizedRef.current = true
            releaseMicHardware()
            try {
              aws.close()
            } catch {
              // Ignore close error
            }
            if (asrWsRef.current === aws) asrWsRef.current = null
            const spoken = (msg.text || '').trim() || asrPartialRef.current.trim()
            asrChunksRef.current = []
            if (spoken) {
              setCommandInput(spoken)
              void submitCommandText(spoken)
            } else {
              setFeedback({ ok: false, text: '未识别到语音内容，请重试' })
            }
          } else if (msg.type === 'error' && msg.message?.includes('asr_not_configured')) {
            stopMicCapture()
            setFeedback({ ok: false, text: '服务端尚未启用 ASR 语音识别' })
          }
        } catch {
          // Ignore malformed frames
        }
      }

      const source = ctx.createMediaStreamSource(stream)
      const proc = ctx.createScriptProcessor(4096, 1, 1)
      const muteGain = ctx.createGain()
      muteGain.gain.value = 0
      proc.onaudioprocess = (ev) => {
        const ch = ev.inputBuffer.getChannelData(0)
        const rms = computeFloatRms(ch)
        if (rms >= 0.018) {
          asrSpokenRef.current = true
          asrLastVoiceAtRef.current = Date.now()
        }
        const pcm = downsampleTo16kPcm16(ch, ctx.sampleRate)
        asrChunksRef.current.push(pcm)
        if (aws.readyState === WebSocket.OPEN) {
          aws.send(pcm)
        } else if (aws.readyState === WebSocket.CONNECTING && prebuffer.length < 40) {
          prebuffer.push(pcm)
        }
      }
      source.connect(proc)
      proc.connect(muteGain)
      muteGain.connect(ctx.destination)
      captureProcRef.current = proc

      asrVadTimerRef.current = window.setInterval(() => {
        if (asrFinalizedRef.current) return
        const t = Date.now()
        const spokenMs = t - asrStartedAtRef.current
        const silenceMs = t - asrLastVoiceAtRef.current
        const hasPartial = asrPartialRef.current.trim().length > 0
        if (
          asrSpokenRef.current &&
          ((hasPartial && spokenMs >= 550 && silenceMs >= 620) ||
            (!hasPartial && spokenMs >= 800 && silenceMs >= 920))
        ) {
          void finishServerAsrAndSubmit()
        } else if (!asrSpokenRef.current && spokenMs >= 9000) {
          stopMicCapture()
          setFeedback({ ok: true, text: '未检测到人声，已停止收音' })
        }
      }, 100)

      setMicActive(true)
      setFeedback({ ok: true, text: '正在聆听，说完自动发送（或再点麦结束）…' })
    } catch {
      stopMicCapture()
      const nativeOk = await invokeTauriLive<boolean>('trigger_live_voice')
      setFeedback(
        nativeOk
          ? { ok: true, text: '已启动系统原生语音聆听，请直接说话…' }
          : { ok: false, text: '麦克风未授权或设备不可用，请直接输入' },
      )
    }
  }, [
    engineMode,
    ensureRealtimeWs,
    finishServerAsrAndSubmit,
    micActive,
    releaseMicHardware,
    serverOverride,
    stopMicCapture,
    submitCommandText,
  ])

  const handleTogglePrivateMode = useCallback(async () => {
    const nextEnabled = !privateMode.enabled
    const appName = nextEnabled ? privateMode.app_name || '当前焦点应用' : undefined
    try {
      const resp = await fetch(resolveHudHttpUrl('/api/live-control/private-mode', serverOverride), {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ device_id: deviceId, enabled: nextEnabled, app_name: appName }),
      })
      const data = (await resp.json()) as { privateMode?: PrivateModeState }
      setPrivateMode(data.privateMode ?? { enabled: nextEnabled, app_name: appName ?? null })
      setFeedback({
        ok: true,
        text: nextEnabled ? '已开启单应用隐私遮罩' : '已关闭隐私遮罩',
      })
    } catch {
      setFeedback({ ok: false, text: '切换隐私遮罩失败' })
    }
  }, [deviceId, privateMode.app_name, privateMode.enabled, serverOverride])

  const handleDistillMacro = useCallback(async () => {
    const stamp = new Date().toTimeString().slice(0, 8).replace(/:/g, '')
    const name = `live_macro_${stamp}`
    try {
      const resp = await fetch(
        resolveHudHttpUrl('/api/live-control/macros/distill', serverOverride),
        {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            device_id: deviceId,
            name,
            description: '从 Astmora Live 成功轨迹自动蒸馏',
            auto_parameterize: true,
          }),
        },
      )
      const data = (await resp.json()) as {
        ok?: boolean
        error?: string
        macro?: { name?: string; steps?: unknown[] }
        extracted_vars?: Record<string, unknown>
      }
      if (!resp.ok || !data.ok) {
        setFeedback({ ok: false, text: data.error || '暂无可保存的操作轨迹' })
        return
      }
      const stepsCount = data.macro?.steps?.length ?? 0
      const varsCount = Object.keys(data.extracted_vars ?? {}).length
      setFeedback({
        ok: true,
        text: `已存为宏 ${data.macro?.name || name}（${stepsCount} 步/${varsCount} 参数）`,
      })
    } catch {
      setFeedback({ ok: false, text: '保存宏失败' })
    }
  }, [deviceId, serverOverride])

  const handleSetMode = useCallback(
    async (mode: ControlMode) => {
      setControlState((prev) => ({ ...prev, control_mode: mode }))
      if (sendWs({ type: 'set_mode', mode })) return
      try {
        const resp = await fetch(resolveHudHttpUrl('/api/live-control/mode', serverOverride), {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ device_id: deviceId, mode }),
        })
        const data = (await resp.json()) as { controlState?: LiveControlState }
        if (data.controlState) setControlState(data.controlState)
      } catch {
        setFeedback({ ok: false, text: '模式切换失败' })
      }
    },
    [deviceId, sendWs, serverOverride],
  )

  const handleEmergencyStop = useCallback(async () => {
    setBusy(false)
    setPendingConfirms([])
    if (realtimeWsRef.current && realtimeWsRef.current.readyState === WebSocket.OPEN) {
      realtimeWsRef.current.send(JSON.stringify({ type: 'emergency_stop' }))
    }
    closeRealtimeSession()
    sendWs({ type: 'emergency_stop', reason: 'Astmora 指令栏紧急停止' })
    const tauriRes = await invokeTauriLive('trigger_live_emergency_stop', { deviceId })
    if (!tauriRes) {
      await fetch(resolveHudHttpUrl('/api/live-control/emergency-stop', serverOverride), {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ device_id: deviceId, reason: 'Astmora 指令栏紧急停止' }),
      }).catch(() => {})
    }
    setFeedback({ ok: true, text: '已急停并释放全部按键' })
  }, [closeRealtimeSession, deviceId, sendWs, serverOverride])

  const handleResumeAgent = useCallback(() => {
    sendWs({ type: 'resume_agent' })
    setFeedback({ ok: true, text: '已交还 AI 控制权' })
  }, [sendWs])

  const handleConfirm = useCallback(
    async (confirmId: string, allow: boolean) => {
      setPendingConfirms((prev) => prev.filter((c) => c.confirm_id !== confirmId))
      if (sendWs({ type: 'confirm_response', confirm_id: confirmId, allow })) return
      await fetch(
        resolveHudHttpUrl(
          `/api/live-control/confirm/${encodeURIComponent(confirmId)}`,
          serverOverride,
        ),
        {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ allow }),
        },
      ).catch(() => {})
    },
    [sendWs, serverOverride],
  )

  const handleClose = useCallback(async () => {
    closeRealtimeSession()
    const res = await invokeTauriLive('close_live_session')
    if (res === null) {
      window.close()
    }
  }, [closeRealtimeSession])

  const handleSubmitCommand = useCallback(async () => {
    await submitCommandText(commandInput)
  }, [commandInput, submitCommandText])

  const handleCopyTurn = useCallback((turn: HudChatTurn) => {
    void navigator.clipboard?.writeText(turn.text).catch(() => {})
    setCopiedTurnId(turn.id)
    window.setTimeout(() => {
      setCopiedTurnId((cur) => (cur === turn.id ? null : cur))
    }, 1500)
  }, [])

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return
      const now = Date.now()
      if (now - lastEscRef.current <= 1000) {
        lastEscRef.current = 0
        void handleEmergencyStop()
      } else {
        lastEscRef.current = now
        if (pendingConfirms.length > 0) {
          void handleConfirm(pendingConfirms[0].confirm_id, false)
        } else {
          void handleClose()
        }
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [handleClose, handleConfirm, handleEmergencyStop, pendingConfirms])

  const activeMode = (controlState.control_mode === 'drive' ? 'drive' : 'background') as ControlMode
  const isTakeover = Boolean(controlState.human_takeover)
  const topConfirm = pendingConfirms[0] ?? null
  const hasConfirm = Boolean(topConfirm)
  const showChatPanel = chatExpanded && turns.length > 0

  // Dynamically resize native window height to tightly hug active panels (zero wasted black/purple box!)
  useEffect(() => {
    const targetHeight =
      104 + (showChatPanel ? 216 : 0) + (hasConfirm ? 92 : 0)
    void invokeTauriLive('set_live_hud_height', { height: targetHeight })
  }, [hasConfirm, showChatPanel])

  const hudMood: RobotMood = (() => {
    if (isTakeover) return 'stopped'
    if (topConfirm) return 'confirm'
    if (micActive) return 'listening'
    if (speakingTurnId !== null) return 'speaking'
    if (busy) return 'thinking'
    return activeMode
  })()

  return (
    <div className="flex h-screen w-screen flex-col items-stretch overflow-hidden bg-[#0B1222] text-slate-100 select-none">
      {/* Raycast × Apple Spotlight Obsidian Command Capsule — Edge-to-Edge Flush */}
      <div className="relative flex h-[104px] w-full shrink-0 flex-col justify-between border border-white/12 bg-gradient-to-b from-[#111A2E] to-[#090F1D] px-3.5 py-2.5">
        <div className="pointer-events-none absolute inset-x-14 top-0 h-px bg-gradient-to-r from-transparent via-sky-400/45 to-transparent" />

        {/* Row 1: Hero Spotlight Input Row */}
        <form
          onSubmit={(e) => {
            e.preventDefault()
            void handleSubmitCommand()
          }}
          className="flex items-center gap-2.5"
        >
          <div
            data-tauri-drag-region
            title="按住拖动指令栏"
            className="flex shrink-0 cursor-grab items-center gap-1.5 active:cursor-grabbing"
          >
            <GripVertical className="h-3.5 w-3.5 text-slate-500/80" />
            <AstmoraRobotAvatar mood={hudMood} variant="head" size={32} />
          </div>

          <input
            ref={inputRef}
            type="text"
            value={commandInput}
            onChange={(e) => setCommandInput(e.target.value)}
            placeholder={
              engineMode === 'realtime'
                ? '直接说话或输入，与全双工 Live 实时对话…'
                : '向 Astmora 提问或下达指令，如「你好」「打开微信」…'
            }
            className="h-9 min-w-0 flex-1 rounded-xl border border-white/10 bg-[#050A14]/75 px-3 text-[13px] text-slate-50 placeholder:text-slate-500 focus:border-sky-400/55 focus:outline-none"
          />

          <button
            type="button"
            title={
              micActive
                ? '点击结束收音并发送'
                : engineMode === 'realtime'
                  ? '开启全双工实时语音'
                  : '语音对话 / 指令（Qwen3-ASR 实时识别）'
            }
            onClick={() => void handleToggleMic()}
            className={`flex h-9 w-9 shrink-0 cursor-pointer items-center justify-center rounded-xl border transition ${
              micActive
                ? 'animate-pulse border-rose-300/60 bg-rose-500/85 text-white shadow-[0_0_16px_rgba(244,63,94,0.45)]'
                : 'border-white/10 bg-white/[0.06] text-slate-200 hover:border-sky-400/45 hover:bg-sky-500/18 hover:text-sky-100'
            }`}
          >
            {micActive ? <MicOff className="h-4 w-4" /> : <Mic className="h-4 w-4" />}
          </button>

          <button
            type="submit"
            disabled={busy || !commandInput.trim()}
            className="flex h-9 shrink-0 cursor-pointer items-center gap-1.5 rounded-xl bg-sky-400 px-3.5 text-xs font-semibold text-slate-950 transition hover:bg-sky-300 disabled:cursor-not-allowed disabled:opacity-35"
          >
            <Send className="h-3.5 w-3.5" />
            <span>{busy ? '思考中' : '发送'}</span>
          </button>
        </form>

        {/* Row 2: Quiet Minimal Utility Strip */}
        <div className="mt-2 flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2">
            {/* Compact Mode Switch */}
            <div className="flex shrink-0 items-center gap-0.5 rounded-lg border border-white/8 bg-[#050A14]/70 p-0.5">
              {MODES.map((m) => {
                const selected = activeMode === m.id
                return (
                  <button
                    key={m.id}
                    type="button"
                    title={m.hint}
                    onClick={() => void handleSetMode(m.id)}
                    className={`flex cursor-pointer items-center gap-1 rounded-[6px] px-2 py-0.5 text-[10.5px] font-medium transition ${
                      selected
                        ? m.id === 'drive'
                          ? 'bg-emerald-500/22 text-emerald-100 ring-1 ring-emerald-400/40'
                          : 'bg-sky-500/22 text-sky-100 ring-1 ring-sky-400/40'
                        : 'text-slate-400 hover:text-slate-200'
                    }`}
                  >
                    {m.id === 'background' ? (
                      <MonitorCog className="h-3 w-3" />
                    ) : (
                      <Play className="h-2.5 w-2.5" />
                    )}
                    <span>{m.label}</span>
                  </button>
                )
              })}
            </div>

            {/* Clean Inline Status / Feedback */}
            <div className="flex min-w-0 items-center gap-1.5 truncate text-[11px]">
              <span
                className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                  isTakeover
                    ? 'bg-rose-400'
                    : micActive || busy
                      ? 'animate-pulse bg-sky-400'
                      : wsConnected
                        ? activeMode === 'drive'
                          ? 'bg-emerald-400'
                          : 'bg-sky-400'
                        : 'bg-amber-400'
                }`}
              />
              {feedback ? (
                <span className={`truncate ${feedback.ok ? 'text-sky-200/95' : 'text-rose-300'}`}>
                  {feedback.text}
                  {typeof feedback.ms === 'number' && feedback.ms > 0
                    ? ` · ${(feedback.ms / 1000).toFixed(1)}s`
                    : ''}
                </span>
              ) : (
                <span className="truncate text-slate-400">
                  {isTakeover ? '人工接管暂停中' : 'Ctrl+Shift+Space 随时呼出'}
                </span>
              )}
            </div>
          </div>

          {/* Right Quiet Action Controls */}
          <div className="flex shrink-0 items-center gap-1">
            {turns.length > 0 && (
              <button
                type="button"
                onClick={() => setChatExpanded((v) => !v)}
                title={showChatPanel ? '收起对话记录' : '展开对话记录'}
                className="flex h-6 cursor-pointer items-center gap-0.5 rounded-md border border-white/8 bg-white/[0.04] px-1.5 text-[10.5px] text-sky-200 transition hover:bg-white/10"
              >
                {showChatPanel ? (
                  <ChevronUp className="h-3 w-3" />
                ) : (
                  <ChevronDown className="h-3 w-3" />
                )}
                <span>对话 {turns.length}</span>
              </button>
            )}

            {isTakeover && (
              <button
                type="button"
                onClick={handleResumeAgent}
                className="flex h-6 cursor-pointer items-center gap-1 rounded-md border border-emerald-400/35 bg-emerald-500/18 px-2 text-[10.5px] font-medium text-emerald-200 hover:bg-emerald-500/28"
                title="解除人工暂停，交还控制权"
              >
                <Hand className="h-3 w-3" />
                <span>交还</span>
              </button>
            )}

            <button
              type="button"
              title={
                engineMode === 'realtime'
                  ? '全双工 Live 实时对话，点击切回极速模式'
                  : '极速对话与控屏模式，点击切到全双工 Live'
              }
              onClick={() => {
                const next: LiveEngineMode = engineMode === 'stream' ? 'realtime' : 'stream'
                if (next === 'stream') closeRealtimeSession()
                else stopMicCapture()
                setEngineMode(next)
              }}
              className={`flex h-6 cursor-pointer items-center gap-1 rounded-md border px-2 text-[10.5px] font-medium transition ${
                engineMode === 'realtime'
                  ? 'border-cyan-400/45 bg-cyan-500/18 text-cyan-100'
                  : 'border-white/8 bg-white/[0.04] text-slate-300 hover:bg-white/10 hover:text-white'
              }`}
            >
              {engineMode === 'realtime' ? (
                <Radio className={`h-3 w-3 ${realtimeReady ? 'animate-pulse text-cyan-300' : ''}`} />
              ) : (
                <Zap className="h-3 w-3 text-sky-300" />
              )}
              <span>{engineMode === 'realtime' ? 'Live' : '极速'}</span>
            </button>

            <button
              type="button"
              title={privateMode.enabled ? '关闭隐私遮罩' : '开启单应用隐私涂黑遮罩'}
              onClick={() => void handleTogglePrivateMode()}
              className={`flex h-6 cursor-pointer items-center gap-1 rounded-md border px-1.5 text-[10.5px] transition ${
                privateMode.enabled
                  ? 'border-amber-400/45 bg-amber-500/18 text-amber-100'
                  : 'border-white/8 bg-white/[0.04] text-slate-400 hover:bg-white/10 hover:text-slate-100'
              }`}
            >
              <Lock className="h-3 w-3" />
              <span>隐私</span>
            </button>

            <button
              type="button"
              title="将刚才的成功操作保存为可复用宏"
              onClick={() => void handleDistillMacro()}
              className="flex h-6 cursor-pointer items-center gap-1 rounded-md border border-white/8 bg-white/[0.04] px-1.5 text-[10.5px] text-slate-400 transition hover:bg-white/10 hover:text-slate-100"
            >
              <BookmarkPlus className="h-3 w-3" />
              <span>存宏</span>
            </button>

            <button
              type="button"
              onClick={() => void handleEmergencyStop()}
              title="紧急停止并释放所有按键（连按两次 Esc）"
              className="flex h-6 cursor-pointer items-center gap-1 rounded-md border border-rose-400/35 bg-rose-500/20 px-2 text-[10.5px] font-semibold text-rose-200 transition hover:bg-rose-500/32"
            >
              <OctagonAlert className="h-3 w-3 text-rose-300" />
              <span>急停</span>
            </button>

            <button
              type="button"
              onClick={() => void handleClose()}
              title="收起指令栏 (Esc)"
              className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md text-slate-400 transition hover:bg-white/10 hover:text-white"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        </div>
      </div>

      {/* Expandable Multi-Turn Obsidian Dialogue Thread */}
      {showChatPanel && (
        <div className="flex h-[216px] w-full shrink-0 flex-col border-x border-b border-white/12 bg-[#070C18]">
          <div className="flex items-center justify-between border-b border-white/6 px-3.5 py-1 text-[10.5px] text-slate-400">
            <span>Astmora 智能中枢对话</span>
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={() => {
                  stopPlaybackSources()
                  setTurns([])
                  setChatExpanded(false)
                }}
                className="flex cursor-pointer items-center gap-1 text-slate-400 transition hover:text-rose-300"
              >
                <Trash2 className="h-3 w-3" />
                <span>清空</span>
              </button>
              <button
                type="button"
                onClick={() => setChatExpanded(false)}
                className="cursor-pointer text-slate-400 transition hover:text-slate-100"
              >
                收起
              </button>
            </div>
          </div>

          <div
            ref={chatScrollRef}
            className="flex flex-1 flex-col gap-2 overflow-y-auto px-3.5 py-2.5"
          >
            {turns.map((turn) =>
              turn.role === 'user' ? (
                <div key={turn.id} className="flex justify-end">
                  <div className="max-w-[80%] rounded-2xl rounded-tr-sm border border-sky-400/28 bg-sky-500/18 px-3 py-1.5 text-xs leading-relaxed text-sky-50 select-text">
                    {turn.text}
                  </div>
                </div>
              ) : (
                <div key={turn.id} className="flex items-start gap-2">
                  <div className="mt-0.5 shrink-0">
                    <AstmoraRobotAvatar mood={turn.ok === false ? 'stopped' : 'background'} variant="head" size={22} />
                  </div>
                  <div
                    className={`group relative max-w-[84%] rounded-2xl rounded-tl-sm border px-3 py-1.5 text-xs leading-relaxed whitespace-pre-wrap select-text ${
                      turn.ok === false
                        ? 'border-rose-400/30 bg-rose-950/45 text-rose-100'
                        : 'border-white/10 bg-[#10182B] text-slate-100'
                    }`}
                  >
                    <div>{turn.text}</div>
                    <div className="mt-1 flex items-center gap-2 text-[10px] text-slate-400">
                      {typeof turn.ms === 'number' && turn.ms > 0 && (
                        <span>{(turn.ms / 1000).toFixed(1)}s</span>
                      )}
                      <button
                        type="button"
                        onClick={() => handleCopyTurn(turn)}
                        className="flex cursor-pointer items-center gap-0.5 transition hover:text-sky-300"
                        title="复制回复"
                      >
                        {copiedTurnId === turn.id ? (
                          <Check className="h-3 w-3 text-emerald-400" />
                        ) : (
                          <Copy className="h-3 w-3" />
                        )}
                        <span>{copiedTurnId === turn.id ? '已复制' : '复制'}</span>
                      </button>
                      <button
                        type="button"
                        onClick={() => void speakTurn(turn)}
                        className={`flex cursor-pointer items-center gap-0.5 transition ${
                          speakingTurnId === turn.id
                            ? 'text-teal-300'
                            : 'hover:text-teal-300'
                        }`}
                        title="语音朗读回复"
                      >
                        <Volume2 className="h-3 w-3" />
                        <span>{speakingTurnId === turn.id ? '停止' : '朗读'}</span>
                      </button>
                    </div>
                  </div>
                </div>
              ),
            )}

            {busy && (
              <div className="flex items-center gap-2 text-[11px] text-sky-300/85">
                <AstmoraRobotAvatar mood="thinking" variant="head" size={22} />
                <span className="animate-pulse">Astmora 正在组织回复…</span>
              </div>
            )}
          </div>
        </div>
      )}

      {/* Countdown Confirm Strip (Only Rendered When High-Risk Action Needs Approval) */}
      {topConfirm && (
        <div className="flex h-[92px] w-full shrink-0 flex-col justify-between border-x border-b border-amber-400/35 bg-[#161108] px-3.5 py-2 text-slate-100">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <ShieldAlert className="h-4 w-4 text-amber-400" />
              <span className="rounded bg-amber-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-amber-200">
                {categoryLabel(topConfirm.category)}
              </span>
              <span className="text-xs font-medium text-amber-50">{topConfirm.summary}</span>
            </div>
            <span className="font-mono text-[11px] text-amber-300">
              {Math.max(0, Math.ceil((topConfirm.expires_at_ms - nowMs) / 1000))}s
            </span>
          </div>

          <div className="h-1 w-full overflow-hidden rounded-full bg-white/10">
            <div
              className="h-full bg-amber-400 transition-[width] duration-100"
              style={{
                width: `${Math.max(
                  0,
                  Math.min(
                    100,
                    ((topConfirm.expires_at_ms - nowMs) /
                      Math.max(1, topConfirm.timeout_secs * 1000)) *
                      100,
                  ),
                )}%`,
              }}
            />
          </div>

          <div className="flex items-center justify-between gap-2">
            <code className="truncate rounded bg-black/45 px-2 py-0.5 text-[11px] text-slate-300">
              {topConfirm.command}
            </code>
            <div className="flex shrink-0 items-center gap-1.5">
              <button
                type="button"
                onClick={() => void handleConfirm(topConfirm.confirm_id, false)}
                className="cursor-pointer rounded-lg bg-white/10 px-2.5 py-1 text-[11px] font-medium text-slate-200 hover:bg-white/20"
              >
                拒绝 (Esc)
              </button>
              <button
                type="button"
                onClick={() => void handleConfirm(topConfirm.confirm_id, true)}
                className="cursor-pointer rounded-lg bg-amber-400 px-2.5 py-1 text-[11px] font-semibold text-slate-950 hover:bg-amber-300"
              >
                立即执行
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
