import { useCallback, useEffect, useRef, useState } from 'react'
import {
  Crop,
  LayoutGrid,
  Mic,
  MicOff,
  Monitor,
  OctagonAlert,
  ShieldAlert,
  Sparkles,
  Volume2,
  X,
} from 'lucide-react'

import { AstmoraRobotAvatar, type RobotMood } from '@/components/astmora-robot-avatar'
import {
  type ConfirmRequest,
  type ControlMode,
  type LiveCommandResultPayload,
  type LiveControlState,
  type LivePlannerEventPayload,
  invokePetAction,
  isTauriPetRuntime,
  modeBadgeMeta,
  normalizeControlMode,
} from '@/lib/live-pet'
import {
  HubVoiceSessionClient,
  type VoiceCallState,
  type VoiceSessionSnapshot,
} from '@/lib/voice-session'
import { apiUrl, websocketUrl } from '@/server-base'

type RobotReaction = 'sleep' | 'stop'

const DUAL_SCREEN_MODES: Array<{ id: ControlMode; label: string; shortLabel: string }> = [
  { id: 'background', label: '隔离屏模式', shortLabel: '隔离' },
  { id: 'drive', label: '物理主屏', shortLabel: '主屏' },
]

export function PetWindowScreen() {
  const inTauri = isTauriPetRuntime()
  const wsRef = useRef<WebSocket | null>(null)
  const voiceClientRef = useRef<HubVoiceSessionClient | null>(null)
  const externalVoiceBusyRef = useRef(false)
  const lastHandledCallIdRef = useRef<string | null>(null)
  const lastTranscriptIdRef = useRef<string>('')
  const downPosRef = useRef<{ x: number; y: number } | null>(null)
  const dragMovedRef = useRef(false)
  const browserDragOriginRef = useRef<{ x: number; y: number; ox: number; oy: number } | null>(null)
  const reactionTimerRef = useRef<number | null>(null)
  const whisperTimerRef = useRef<number | null>(null)
  const leaveTimerRef = useRef<number | null>(null)
  const singleClickTimerRef = useRef<number | null>(null)
  const clickAnimTimerRef = useRef<number | null>(null)
  const lastRobotClickRef = useRef<number>(0)
  const lastEscRef = useRef<number>(0)

  const [wsConnected, setWsConnected] = useState(false)
  const [controlState, setControlState] = useState<LiveControlState>({
    control_mode: 'background',
    human_takeover: false,
  })
  const [voiceActive, setVoiceActive] = useState(false)
  const [voiceState, setVoiceState] = useState<VoiceCallState>('closed')
  const [pendingConfirms, setPendingConfirms] = useState<ConfirmRequest[]>([])
  const [reaction, setReaction] = useState<RobotReaction | null>(null)
  const [whisper, setWhisper] = useState<string>('')
  const [hovered, setHovered] = useState(false)
  const [clicked, setClicked] = useState(false)
  const [gaze, setGaze] = useState<{ x: number; y: number }>({ x: 0, y: 0 })
  const [menuOpen, setMenuOpen] = useState(false)
  const [browserOffset, setBrowserOffset] = useState<{ x: number; y: number }>({ x: 0, y: 0 })

  const showWhisper = useCallback((text: string, ms = 3200) => {
    const clean = text.trim()
    setWhisper(clean)
    if (whisperTimerRef.current !== null) window.clearTimeout(whisperTimerRef.current)
    if (!clean) return
    whisperTimerRef.current = window.setTimeout(() => {
      setWhisper('')
    }, ms)
  }, [])

  const stopVoiceSession = useCallback(
    (quiet = false) => {
      const client = voiceClientRef.current
      if (client) {
        voiceClientRef.current = null
        client.dispose()
      }
      setVoiceActive(false)
      setVoiceState('closed')
      if (!quiet) {
        showWhisper('已结束语音对话', 2000)
      }
    },
    [showWhisper],
  )

  const startVoiceSession = useCallback(
    (opts?: { callId?: string; openingLine?: string }) => {
      if (externalVoiceBusyRef.current) {
        showWhisper('工作台语音通话进行中…', 2400)
        return
      }
      if (voiceClientRef.current) {
        voiceClientRef.current.dispose()
        voiceClientRef.current = null
      }
      lastTranscriptIdRef.current = ''
      setVoiceActive(true)
      setVoiceState('connecting')
      showWhisper(opts?.openingLine ? opts.openingLine : '正在连接语音通道…', 5000)

      const client = new HubVoiceSessionClient({
        agentId: 'intelligence-hub',
        sessionId: 'main',
        language: 'zh',
        client: 'pet',
        callId: opts?.callId,
        openingLine: opts?.openingLine,
        mode: 'handsfree',
        continuousVad: true,
        streamPcm: true,
        onUpdate: (snap: VoiceSessionSnapshot) => {
          if (voiceClientRef.current !== client) return
          setVoiceState(snap.state)
          if (snap.state === 'closed') {
            voiceClientRef.current = null
            setVoiceActive(false)
            return
          }
          if (snap.error) {
            showWhisper(`语音：${snap.error}`, 3800)
            return
          }
          if (snap.activeToolLabel) {
            showWhisper(snap.activeToolLabel, 5000)
            return
          }
          if (snap.partialUserText) {
            showWhisper(`听：${snap.partialUserText}`, 3500)
            return
          }
          const latest = snap.transcript[snap.transcript.length - 1]
          if (latest && latest.id !== lastTranscriptIdRef.current && latest.text.trim()) {
            lastTranscriptIdRef.current = latest.id
            if (latest.role === 'assistant') {
              showWhisper(latest.text, 5500)
            } else {
              showWhisper(`你：${latest.text}`, 3200)
            }
            return
          }
          if (snap.state === 'listening') {
            showWhisper('正在聆听你的指令…', 8000)
          } else if (snap.state === 'transcribing') {
            showWhisper('正在识别语音…', 4000)
          } else if (snap.state === 'thinking') {
            showWhisper('智能中枢思考中…', 6000)
          }
        },
      })
      voiceClientRef.current = client
      void client.start().catch((err: unknown) => {
        if (voiceClientRef.current === client) {
          voiceClientRef.current = null
          setVoiceActive(false)
          setVoiceState('closed')
          const msg = err instanceof Error ? err.message : '无法启动麦克风'
          showWhisper(`语音启动失败：${msg}`, 4000)
        }
      })
    },
    [showWhisper],
  )

  const toggleVoice = useCallback(() => {
    const client = voiceClientRef.current
    if (client) {
      if (voiceState === 'speaking') {
        client.bargeIn()
        showWhisper('已打断播报，请说…', 2400)
        return
      }
      stopVoiceSession()
      return
    }
    startVoiceSession()
  }, [showWhisper, startVoiceSession, stopVoiceSession, voiceState])

  const applyReaction = useCallback(
    (kind: RobotReaction) => {
      if (reactionTimerRef.current !== null) {
        window.clearTimeout(reactionTimerRef.current)
        reactionTimerRef.current = null
      }
      if (kind === 'sleep') {
        setReaction((prev) => {
          const next = prev === 'sleep' ? null : 'sleep'
          if (next === 'sleep') {
            stopVoiceSession(true)
          }
          showWhisper(next === 'sleep' ? '已休眠待机（暂停语音）' : '智能中枢已唤醒，随时听令')
          return next
        })
        return
      }
      setReaction(kind)
      showWhisper('已紧急停止，全部键鼠已释放')
      reactionTimerRef.current = window.setTimeout(() => {
        setReaction(null)
      }, 3600)
    },
    [showWhisper, stopVoiceSession],
  )

  const handleSetMode = useCallback(
    async (mode: ControlMode) => {
      setControlState((prev) => ({ ...prev, control_mode: mode, human_takeover: false }))
      const label = modeBadgeMeta(mode).label
      showWhisper(`已切换至「${label}」`)
      const ws = wsRef.current
      if (ws && ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ type: 'set_mode', mode }))
        return
      }
      await fetch(apiUrl('/api/live-control/mode'), {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ device_id: 'local', mode }),
      }).catch(() => {})
    },
    [showWhisper],
  )

  const handleConfirm = useCallback(
    async (confirmId: string, allow: boolean) => {
      setPendingConfirms((prev) => prev.filter((c) => c.confirm_id !== confirmId))
      showWhisper(allow ? '已批准执行操作' : '已拒绝高危操作', 2400)
      const ws = wsRef.current
      if (ws && ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ type: 'confirm_response', confirm_id: confirmId, allow }))
        return
      }
      await fetch(apiUrl(`/api/live-control/confirm/${encodeURIComponent(confirmId)}`), {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ allow }),
      }).catch(() => {})
    },
    [showWhisper],
  )

  const handleEmergencyStop = useCallback(async () => {
    stopVoiceSession(true)
    applyReaction('stop')
    setPendingConfirms([])
    setMenuOpen(false)
    const ws = wsRef.current
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ type: 'emergency_stop', reason: 'Astmora 中枢急停' }))
    }
    const invoked = await invokePetAction('emergency_stop')
    if (!invoked) {
      await fetch(apiUrl('/api/live-control/emergency-stop'), {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ device_id: 'local', reason: 'Astmora 中枢急停' }),
      }).catch(() => {})
    }
  }, [applyReaction, stopVoiceSession])

  useEffect(() => {
    let disposed = false
    let reconnectTimer: number | null = null

    const connect = () => {
      if (disposed) return
      const url = websocketUrl('/api/live-control/ws?device_id=local')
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
            confirm?: ConfirmRequest
            resolution?: { confirm_id?: string }
            ok?: boolean
            active?: boolean
            event?: LivePlannerEventPayload | string
            call?: { call_id?: string; opening_line?: string; reason?: string }
            result?: LiveCommandResultPayload
          }
          if (msg.type === 'init') {
            if (msg.controlState) setControlState(msg.controlState)
            if (Array.isArray(msg.pendingConfirms)) setPendingConfirms(msg.pendingConfirms)
          } else if (msg.type === 'takeover_changed' && msg.controlState) {
            setControlState(msg.controlState)
            if (msg.controlState.human_takeover) {
              showWhisper('你已接管控制权，中枢暂停等待')
            }
          } else if (msg.type === 'external_voice_state') {
            const busy = Boolean(msg.active)
            externalVoiceBusyRef.current = busy
            if (busy && voiceClientRef.current) {
              stopVoiceSession(true)
            }
          } else if (msg.type === 'voice_call' && msg.event === 'ringing' && msg.call?.call_id) {
            const cid = msg.call.call_id
            const opening = (msg.call.opening_line || msg.call.reason || '').trim()
            if (
              cid !== lastHandledCallIdRef.current &&
              opening &&
              !externalVoiceBusyRef.current &&
              !voiceClientRef.current
            ) {
              lastHandledCallIdRef.current = cid
              startVoiceSession({ callId: cid, openingLine: opening })
            }
          } else if (msg.type === 'confirm_request' && msg.confirm) {
            setPendingConfirms((prev) => [
              ...prev.filter((c) => c.confirm_id !== msg.confirm!.confirm_id),
              msg.confirm!,
            ])
            showWhisper(`待确认：${msg.confirm.summary}`, 10000)
          } else if (msg.type === 'confirm_resolved' && msg.resolution?.confirm_id) {
            const cid = msg.resolution.confirm_id
            setPendingConfirms((prev) => prev.filter((c) => c.confirm_id !== cid))
          } else if (
            msg.type === 'planner_event' &&
            msg.event &&
            typeof msg.event === 'object' &&
            msg.event.type === 'line_planned' &&
            msg.event.line
          ) {
            showWhisper(`执行：${msg.event.line.slice(0, 20)}`)
          } else if (msg.type === 'command_result') {
            const ms = msg.result?.clocks?.total_ms
            showWhisper(msg.ok ? `已完成${typeof ms === 'number' ? ` (${ms}ms)` : ''}` : '执行失败')
          }
        } catch {
          // Ignore malformed WS frames
        }
      }

      ws.onclose = () => {
        if (!disposed) {
          setWsConnected(false)
          wsRef.current = null
          reconnectTimer = window.setTimeout(connect, 1800)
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
      voiceClientRef.current?.dispose()
      voiceClientRef.current = null
    }
  }, [showWhisper, startVoiceSession, stopVoiceSession])

  useEffect(() => {
    const onReaction = (ev: Event) => {
      const detail = (ev as CustomEvent<string>).detail
      if (detail === 'sleep' || detail === 'stop') {
        applyReaction(detail)
      }
    }
    const onMode = (ev: Event) => {
      const detail = (ev as CustomEvent<string>).detail
      void handleSetMode(normalizeControlMode(detail))
    }
    const onVoiceToggle = () => {
      toggleVoice()
    }
    window.addEventListener('pet-reaction', onReaction)
    window.addEventListener('pet-mode', onMode)
    window.addEventListener('pet-voice-toggle', onVoiceToggle)
    return () => {
      window.removeEventListener('pet-reaction', onReaction)
      window.removeEventListener('pet-mode', onMode)
      window.removeEventListener('pet-voice-toggle', onVoiceToggle)
    }
  }, [applyReaction, handleSetMode, toggleVoice])

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return
      const now = Date.now()
      if (now - lastEscRef.current <= 1000) {
        lastEscRef.current = 0
        void handleEmergencyStop()
      } else {
        lastEscRef.current = now
        if (menuOpen) setMenuOpen(false)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [handleEmergencyStop, menuOpen])

  const activeMode = normalizeControlMode(controlState.control_mode)
  const modeMeta = modeBadgeMeta(activeMode)
  const topConfirm = pendingConfirms[0] ?? null
  const isSleeping = reaction === 'sleep'

  const robotMood: RobotMood = (() => {
    if (reaction === 'stop' || controlState.human_takeover) return 'stopped'
    if (pendingConfirms.length > 0) return 'confirm'
    if (isSleeping) return 'sleeping'
    if (voiceActive) {
      if (voiceState === 'thinking') return 'thinking'
      if (voiceState === 'speaking') return 'speaking'
      if (
        voiceState === 'listening' ||
        voiceState === 'connecting' ||
        voiceState === 'transcribing'
      ) {
        return 'listening'
      }
    }
    return activeMode
  })()

  const statusLine = (() => {
    if (controlState.human_takeover) return '人工接管暂停'
    if (isSleeping) return '休眠待机'
    if (voiceActive) {
      if (voiceState === 'speaking') return '语音播报中'
      if (voiceState === 'thinking') return '中枢思考中'
      return '语音聆听中'
    }
    return wsConnected ? `在线 · ${modeMeta.label}` : '离线 · 等待重连'
  })()

  const statusDotClass = (() => {
    if (controlState.human_takeover || reaction === 'stop') return 'bg-rose-400'
    if (topConfirm) return 'bg-amber-400 animate-pulse'
    if (voiceActive) return 'bg-sky-400 animate-pulse'
    if (wsConnected) return activeMode === 'drive' ? 'bg-emerald-400' : 'bg-sky-400'
    return 'bg-slate-500'
  })()

  return (
    <div
      className="relative flex h-screen w-screen items-end justify-end overflow-hidden bg-transparent select-none"
      onMouseMove={(e) => {
        const rect = e.currentTarget.getBoundingClientRect()
        const nx = ((e.clientX - rect.left) / Math.max(1, rect.width) - 0.5) * 4.5
        const ny = ((e.clientY - rect.top) / Math.max(1, rect.height) - 0.5) * 4.5
        setGaze({ x: nx, y: ny })
        if (!inTauri && browserDragOriginRef.current) {
          const dx = e.clientX - browserDragOriginRef.current.x
          const dy = e.clientY - browserDragOriginRef.current.y
          if (Math.hypot(dx, dy) > 4) {
            dragMovedRef.current = true
            setBrowserOffset({
              x: browserDragOriginRef.current.ox + dx,
              y: browserDragOriginRef.current.oy + dy,
            })
          }
        }
      }}
      onMouseUp={() => {
        browserDragOriginRef.current = null
      }}
    >
      {!inTauri && (
        <div className="pointer-events-none fixed inset-0 bg-[radial-gradient(circle_at_72%_74%,rgba(56,189,248,0.11),transparent_48%)]" />
      )}

      {/* Unified Floating Anchor Container (fits 404x388 Tauri window & browser preview cleanly) */}
      <div
        className={`flex items-end justify-end gap-2 ${
          inTauri ? 'relative h-full w-full px-2 pb-2' : 'fixed right-6 bottom-5 z-20'
        }`}
        style={
          inTauri
            ? undefined
            : { transform: `translate(${browserOffset.x}px, ${browserOffset.y}px)` }
        }
        onMouseEnter={() => {
          if (leaveTimerRef.current !== null) {
            window.clearTimeout(leaveTimerRef.current)
            leaveTimerRef.current = null
          }
          setHovered(true)
        }}
        onMouseLeave={() => {
          if (leaveTimerRef.current !== null) window.clearTimeout(leaveTimerRef.current)
          leaveTimerRef.current = window.setTimeout(() => {
            setHovered(false)
          }, 360)
        }}
      >
        {/* Custom Obsidian Liquid Glass Right-Click Command Card */}
        {menuOpen ? (
          <div
            onClick={(e) => e.stopPropagation()}
            onContextMenu={(e) => e.preventDefault()}
            className="flex w-[228px] flex-col gap-2 rounded-[18px] border border-white/14 bg-[#0B1222]/95 p-3 text-slate-100 shadow-[0_18px_46px_rgba(2,6,18,0.68)] backdrop-blur-2xl"
          >
            {/* Header */}
            <div className="flex items-start justify-between gap-2">
              <div className="min-w-0">
                <div className="flex items-center gap-1.5">
                  <span className={`size-2 shrink-0 rounded-full ${statusDotClass}`} />
                  <span className="truncate text-[12.5px] font-semibold tracking-tight text-slate-50">
                    Astmora 智能中枢
                  </span>
                </div>
                <p className="mt-0.5 truncate pl-3.5 text-[10px] text-slate-400">{statusLine}</p>
              </div>
              <button
                type="button"
                aria-label="关闭面板"
                onClick={() => setMenuOpen(false)}
                className="flex size-6 shrink-0 cursor-pointer items-center justify-center rounded-full border border-white/10 bg-white/5 text-slate-400 transition-colors hover:bg-white/12 hover:text-white"
              >
                <X className="size-3.5" />
              </button>
            </div>

            {/* Inline High-Risk Confirm Card */}
            {topConfirm && (
              <div className="flex flex-col gap-1.5 rounded-xl border border-amber-400/40 bg-amber-500/12 px-2.5 py-2">
                <div className="flex items-center gap-1.5 text-[10.5px] font-medium text-amber-100">
                  <ShieldAlert className="size-3.5 shrink-0 text-amber-400" />
                  <span className="truncate">{topConfirm.summary}</span>
                </div>
                <div className="grid grid-cols-2 gap-1.5">
                  <button
                    type="button"
                    onClick={() => void handleConfirm(topConfirm.confirm_id, true)}
                    className="cursor-pointer rounded-lg bg-amber-400 py-1 text-[10.5px] font-semibold text-slate-950 transition-colors hover:bg-amber-300"
                  >
                    批准执行
                  </button>
                  <button
                    type="button"
                    onClick={() => void handleConfirm(topConfirm.confirm_id, false)}
                    className="cursor-pointer rounded-lg border border-white/12 bg-white/8 py-1 text-[10.5px] text-slate-200 transition-colors hover:bg-white/15"
                  >
                    拒绝
                  </button>
                </div>
              </div>
            )}

            {/* Mode Segmented Switch */}
            <div className="grid grid-cols-2 gap-1 rounded-[11px] border border-white/8 bg-[#060B16]/80 p-0.5">
              {DUAL_SCREEN_MODES.map((m) => {
                const selected = activeMode === m.id
                return (
                  <button
                    key={m.id}
                    type="button"
                    onClick={() => void handleSetMode(m.id)}
                    className={`cursor-pointer rounded-[9px] py-1.5 text-[11px] font-medium transition-all ${
                      selected
                        ? m.id === 'drive'
                          ? 'bg-emerald-500/22 text-emerald-100 ring-1 ring-emerald-400/50'
                          : 'bg-sky-500/22 text-sky-100 ring-1 ring-sky-400/50'
                        : 'text-slate-400 hover:bg-white/5 hover:text-slate-200'
                    }`}
                  >
                    {m.label}
                  </button>
                )
              })}
            </div>

            {/* 2x2 Core Action Tiles */}
            <div className="grid grid-cols-2 gap-1.5">
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false)
                  void invokePetAction('open_workbench')
                }}
                className="flex cursor-pointer items-center gap-1.5 rounded-[11px] border border-white/10 bg-white/[0.045] px-2.5 py-2 text-[11px] font-medium text-slate-100 transition-colors hover:border-sky-400/35 hover:bg-white/10"
              >
                <LayoutGrid className="size-3.5 text-sky-300" />
                <span>工作台</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false)
                  void invokePetAction('toggle_live_hud')
                }}
                className="flex cursor-pointer items-center gap-1.5 rounded-[11px] border border-white/10 bg-white/[0.045] px-2.5 py-2 text-[11px] font-medium text-slate-100 transition-colors hover:border-sky-400/35 hover:bg-white/10"
              >
                <Sparkles className="size-3.5 text-cyan-300" />
                <span>指令栏</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false)
                  void invokePetAction('screenshot')
                  showWhisper('正在启动区域截图…', 2200)
                }}
                className="flex cursor-pointer items-center gap-1.5 rounded-[11px] border border-white/10 bg-white/[0.045] px-2.5 py-2 text-[11px] font-medium text-slate-100 transition-colors hover:border-sky-400/35 hover:bg-white/10"
              >
                <Crop className="size-3.5 text-slate-300" />
                <span>区域截图</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false)
                  void invokePetAction('toggle_pip')
                }}
                className="flex cursor-pointer items-center gap-1.5 rounded-[11px] border border-white/10 bg-white/[0.045] px-2.5 py-2 text-[11px] font-medium text-slate-100 transition-colors hover:border-sky-400/35 hover:bg-white/10"
              >
                <Monitor className="size-3.5 text-indigo-300" />
                <span>屏幕小窗</span>
              </button>
            </div>

            {/* Inline Voice Toggle Row */}
            <button
              type="button"
              onClick={() => toggleVoice()}
              className="flex cursor-pointer items-center justify-between rounded-[11px] border border-white/8 bg-white/[0.03] px-2.5 py-2 text-[11px] text-slate-200 transition-colors hover:bg-white/[0.07]"
            >
              <span className="flex items-center gap-1.5">
                {voiceActive ? (
                  voiceState === 'speaking' ? (
                    <Volume2 className="size-3.5 text-teal-300" />
                  ) : (
                    <Mic className="size-3.5 text-sky-300" />
                  )
                ) : (
                  <MicOff className="size-3.5 text-slate-400" />
                )}
                <span>实时语音对话</span>
              </span>
              <span
                className={`relative inline-flex h-[18px] w-[32px] items-center rounded-full transition-colors ${
                  voiceActive ? 'bg-sky-400' : 'bg-slate-600/75'
                }`}
              >
                <span
                  className={`inline-block size-3.5 rounded-full bg-white shadow transition-transform ${
                    voiceActive ? 'translate-x-[15px]' : 'translate-x-[2px]'
                  }`}
                />
              </span>
            </button>

            {/* Compact 4-Button Footer */}
            <div className="grid grid-cols-4 gap-1 border-t border-white/8 pt-2">
              <button
                type="button"
                title="紧急停止 (Esc×2)"
                onClick={() => void handleEmergencyStop()}
                className="flex cursor-pointer items-center justify-center gap-0.5 rounded-lg border border-rose-400/35 bg-rose-500/18 py-1.5 text-[10.5px] font-semibold text-rose-200 transition-colors hover:bg-rose-500/30"
              >
                <OctagonAlert className="size-3" />
                <span>急停</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false)
                  applyReaction('sleep')
                }}
                className="cursor-pointer rounded-lg border border-white/8 bg-white/[0.04] py-1.5 text-[10.5px] text-slate-300 transition-colors hover:bg-white/10 hover:text-white"
              >
                {isSleeping ? '唤醒' : '休眠'}
              </button>
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false)
                  void invokePetAction('hide')
                }}
                className="cursor-pointer rounded-lg border border-white/8 bg-white/[0.04] py-1.5 text-[10.5px] text-slate-300 transition-colors hover:bg-white/10 hover:text-white"
              >
                收起
              </button>
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false)
                  void invokePetAction('quit')
                }}
                className="cursor-pointer rounded-lg border border-white/8 bg-white/[0.04] py-1.5 text-[10.5px] text-slate-400 transition-colors hover:bg-white/10 hover:text-rose-200"
              >
                退出
              </button>
            </div>
          </div>
        ) : (
          /* Minimalist Hover Obsidian Quick-Action Pill */
          <div
            className={`flex w-[62px] flex-col items-center rounded-[30px] border border-white/14 bg-[#0B1222]/94 px-1.5 py-2.5 text-slate-100 shadow-[0_14px_34px_rgba(2,6,18,0.58)] backdrop-blur-xl transition-all duration-200 ${
              hovered
                ? 'pointer-events-auto translate-x-0 opacity-100'
                : 'pointer-events-none translate-x-4 opacity-0'
            }`}
          >
            {/* Compact Mode Status Pill */}
            <div className="mb-1.5 flex items-center gap-1 px-1">
              <span className={`size-1.5 shrink-0 rounded-full ${statusDotClass}`} />
              <span className="text-[10px] font-medium text-slate-200">
                {controlState.human_takeover ? '急停' : activeMode === 'drive' ? '主屏' : '隔离'}
              </span>
            </div>

            <div className="mb-1.5 h-px w-8 bg-white/10" />

            <button
              type="button"
              title="呼出 Astmora 指令栏"
              onClick={(e) => {
                e.stopPropagation()
                void invokePetAction('toggle_live_hud')
              }}
              className="flex w-full cursor-pointer flex-col items-center gap-0.5 rounded-2xl py-1.5 text-[10px] text-slate-200 transition-colors hover:bg-sky-500/20 hover:text-sky-100"
            >
              <Sparkles className="size-3.5 text-sky-300" />
              <span>指令</span>
            </button>

            <button
              type="button"
              title={voiceActive ? (voiceState === 'speaking' ? '打断播报' : '停止语音') : '开始语音对话'}
              onClick={(e) => {
                e.stopPropagation()
                toggleVoice()
              }}
              className={`mt-0.5 flex w-full cursor-pointer flex-col items-center gap-0.5 rounded-2xl py-1.5 text-[10px] transition-colors ${
                voiceActive
                  ? 'bg-sky-500/25 text-sky-100 ring-1 ring-sky-400/45'
                  : 'text-slate-200 hover:bg-white/10 hover:text-white'
              }`}
            >
              {voiceActive ? (
                voiceState === 'speaking' ? (
                  <Volume2 className="size-3.5 text-teal-300" />
                ) : (
                  <Mic className="size-3.5 text-sky-300" />
                )
              ) : (
                <Mic className="size-3.5 text-slate-300" />
              )}
              <span>{voiceActive ? (voiceState === 'speaking' ? '打断' : '停止') : '语音'}</span>
            </button>

            <button
              type="button"
              title="区域截图"
              onClick={(e) => {
                e.stopPropagation()
                void invokePetAction('screenshot')
                showWhisper('正在启动区域截图…', 2200)
              }}
              className="mt-0.5 flex w-full cursor-pointer flex-col items-center gap-0.5 rounded-2xl py-1.5 text-[10px] text-slate-200 transition-colors hover:bg-white/10 hover:text-white"
            >
              <Crop className="size-3.5 text-slate-300" />
              <span>截图</span>
            </button>

            <button
              type="button"
              title="打开 / 收起隔离屏小窗"
              onClick={(e) => {
                e.stopPropagation()
                void invokePetAction('toggle_pip')
              }}
              className="mt-0.5 flex w-full cursor-pointer flex-col items-center gap-0.5 rounded-2xl py-1.5 text-[10px] text-slate-200 transition-colors hover:bg-white/10 hover:text-white"
            >
              <Monitor className="size-3.5 text-slate-300" />
              <span>屏窗</span>
            </button>
          </div>
        )}

        {/* Right Column: Notification Whisper Pill + Unified Ceramic Robot */}
        <div className="flex flex-col items-end">
          {whisper && !menuOpen && (
            <button
              type="button"
              onClick={() => {
                if (pendingConfirms.length > 0) {
                  setMenuOpen(true)
                }
                setWhisper('')
              }}
              className={`mb-1.5 max-w-[152px] cursor-pointer truncate rounded-full border px-3 py-1 text-[11px] font-medium shadow-[0_8px_22px_rgba(2,6,18,0.55)] backdrop-blur-xl transition-opacity ${
                pendingConfirms.length > 0
                  ? 'border-amber-400/60 bg-[#1B1307]/95 text-amber-100'
                  : 'border-sky-400/40 bg-[#0B1222]/94 text-slate-100'
              }`}
            >
              {whisper}
            </button>
          )}

          {/* Interactive Unified Ceramic-White × Obsidian-Visor Astmora Core Robot */}
          <div
            role="button"
            tabIndex={0}
            title="左键：指令栏 · 双击：工作台 · 右键：中枢面板 · 中键：语音 · 拖动：移动"
            className="cursor-pointer outline-none"
            onPointerDown={(e) => {
              if (e.button === 1) {
                e.preventDefault()
                toggleVoice()
                return
              }
              if (e.button !== 0) return
              downPosRef.current = { x: e.clientX, y: e.clientY }
              dragMovedRef.current = false
              if (!inTauri) {
                browserDragOriginRef.current = {
                  x: e.clientX,
                  y: e.clientY,
                  ox: browserOffset.x,
                  oy: browserOffset.y,
                }
              }
            }}
            onPointerMove={(e) => {
              if (!downPosRef.current || dragMovedRef.current) return
              const dx = e.clientX - downPosRef.current.x
              const dy = e.clientY - downPosRef.current.y
              if (Math.hypot(dx, dy) > 5) {
                dragMovedRef.current = true
                downPosRef.current = null
                if (inTauri) {
                  void invokePetAction('drag')
                }
              }
            }}
            onPointerUp={() => {
              downPosRef.current = null
              browserDragOriginRef.current = null
            }}
            onClick={() => {
              if (dragMovedRef.current) {
                dragMovedRef.current = false
                return
              }
              if (menuOpen) {
                setMenuOpen(false)
                return
              }
              setClicked(true)
              if (clickAnimTimerRef.current !== null) window.clearTimeout(clickAnimTimerRef.current)
              clickAnimTimerRef.current = window.setTimeout(() => setClicked(false), 300)

              const now = Date.now()
              if (now - lastRobotClickRef.current <= 260) {
                lastRobotClickRef.current = 0
                if (singleClickTimerRef.current !== null) {
                  window.clearTimeout(singleClickTimerRef.current)
                  singleClickTimerRef.current = null
                }
                if (inTauri) {
                  void invokePetAction('open_workbench')
                }
                return
              }
              lastRobotClickRef.current = now
              singleClickTimerRef.current = window.setTimeout(() => {
                singleClickTimerRef.current = null
                if (voiceActive && voiceState === 'speaking') {
                  toggleVoice()
                  return
                }
                if (pendingConfirms.length > 0) {
                  setMenuOpen(true)
                  return
                }
                if (inTauri) {
                  void invokePetAction('toggle_live_hud')
                } else {
                  toggleVoice()
                }
              }, 240)
            }}
            onContextMenu={(e) => {
              e.preventDefault()
              setMenuOpen((prev) => !prev)
            }}
          >
            <AstmoraRobotAvatar
              mood={robotMood}
              gazeX={gaze.x}
              gazeY={gaze.y}
              hovered={hovered || menuOpen}
              clicked={clicked}
              size={136}
            />
          </div>
        </div>
      </div>
    </div>
  )
}
