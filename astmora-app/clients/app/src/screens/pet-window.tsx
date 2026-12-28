import { useCallback, useEffect, useRef, useState } from 'react'
import {
  ArrowUp,
  ChevronDown,
  Crop,
  Infinity as InfinityIcon,
  LayoutGrid,
  MessageSquare,
  Mic,
  Monitor,
  OctagonAlert,
  ShieldAlert,
  Square,
  Trash2,
  Volume2,
  VolumeX,
  X,
  Zap,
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
  applyRemoteRobotProfile,
  getRobotProfileSnapshot,
  refreshRobotProfile,
  updateRobotProfile,
  useRobotProfile,
  type RobotProfileState,
} from '@/lib/robot-profile'
import { playRobotSfx } from '@/lib/robot-sfx'
import {
  HubVoiceSessionClient,
  type VoiceCallState,
  type VoiceSessionSnapshot,
  type VoiceTranscriptEntry,
} from '@/lib/voice-session'
import { type DesktopImagePayload } from '@/screenshot'
import { apiUrl, websocketUrl } from '@/server-base'

async function invokePetTauri<T = unknown>(
  cmd: string,
  args?: Record<string, unknown>,
): Promise<T | null> {
  if (typeof window === 'undefined') return null
  const g = window as unknown as {
    __TAURI__?: { core?: { invoke?: <R = unknown>(c: string, a?: Record<string, unknown>) => Promise<R> } }
    __TAURI_INTERNALS__?: { invoke?: <R = unknown>(c: string, a?: Record<string, unknown>) => Promise<R> }
  }
  const fn = g.__TAURI__?.core?.invoke ?? g.__TAURI_INTERNALS__?.invoke
  if (typeof fn !== 'function') return null
  return fn<T>(cmd, args)
}

type RobotReaction = 'sleep' | 'stop'

const DUAL_SCREEN_MODES: Array<{ id: ControlMode; label: string; shortLabel: string }> = [
  { id: 'background', label: '隔离屏模式', shortLabel: '隔离' },
  { id: 'drive', label: '物理主屏', shortLabel: '主屏' },
]

const PET_TTS_ENABLED_KEY = 'astmora.pet.tts-enabled.v1'
const PET_CONTINUOUS_KEY = 'astmora.pet.continuous-mode.v1'

function readStoredBool(key: string, fallback: boolean): boolean {
  if (typeof window === 'undefined') return fallback
  try {
    const raw = window.localStorage.getItem(key)
    if (raw === '0' || raw === 'false') return false
    if (raw === '1' || raw === 'true') return true
  } catch {
    // ignore storage errors
  }
  return fallback
}

function writeStoredBool(key: string, value: boolean): void {
  if (typeof window === 'undefined') return
  try {
    window.localStorage.setItem(key, value ? '1' : '0')
  } catch {
    // ignore storage errors
  }
}

export function PetWindowScreen() {
  const inTauri = isTauriPetRuntime()
  const robotProfile = useRobotProfile()
  const isGirl = robotProfile.persona === 'girl'

  const wsRef = useRef<WebSocket | null>(null)
  const voiceClientRef = useRef<HubVoiceSessionClient | null>(null)
  const externalVoiceBusyRef = useRef(false)
  const lastHandledCallIdRef = useRef<string | null>(null)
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
  const textInputRef = useRef<HTMLInputElement | null>(null)
  const chatScrollRef = useRef<HTMLDivElement | null>(null)

  const [wsConnected, setWsConnected] = useState(false)
  const [controlState, setControlState] = useState<LiveControlState>({
    control_mode: 'background',
    human_takeover: false,
  })
  const [micActive, setMicActive] = useState(false)
  const [voiceState, setVoiceState] = useState<VoiceCallState>('closed')
  const [voiceLevel, setVoiceLevel] = useState(0)
  const [partialUserText, setPartialUserText] = useState('')
  const [activeToolLabel, setActiveToolLabel] = useState('')
  const [transcript, setTranscript] = useState<VoiceTranscriptEntry[]>([])
  const [ttsEnabled, setTtsEnabled] = useState<boolean>(() =>
    readStoredBool(PET_TTS_ENABLED_KEY, true),
  )
  const [continuousMode, setContinuousMode] = useState<boolean>(() =>
    readStoredBool(PET_CONTINUOUS_KEY, true),
  )
  const [keyboardMode, setKeyboardMode] = useState(false)
  const [chatExpanded, setChatExpanded] = useState(false)
  const [wingSide, setWingSide] = useState<'left' | 'right'>('left')
  const [textDraft, setTextDraft] = useState('')
  const [hoverHint, setHoverHint] = useState('')
  const [pendingConfirms, setPendingConfirms] = useState<ConfirmRequest[]>([])
  const [reaction, setReaction] = useState<RobotReaction | null>(null)
  const [whisper, setWhisper] = useState<string>('')
  const [pendingNoticeOpen, setPendingNoticeOpen] = useState(false)
  const [hovered, setHovered] = useState(false)
  const [clicked, setClicked] = useState(false)
  const [gaze, setGaze] = useState<{ x: number; y: number }>({ x: 0, y: 0 })
  const [menuOpen, setMenuOpen] = useState(false)
  const [screenshotBusy, setScreenshotBusy] = useState(false)
  const [browserOffset, setBrowserOffset] = useState<{ x: number; y: number }>({ x: 0, y: 0 })

  const ttsEnabledRef = useRef(ttsEnabled)
  ttsEnabledRef.current = ttsEnabled
  const continuousModeRef = useRef(continuousMode)
  continuousModeRef.current = continuousMode
  const micActiveRef = useRef(micActive)
  micActiveRef.current = micActive

  useEffect(() => {
    void refreshRobotProfile()
  }, [])

  useEffect(() => {
    if (chatExpanded && chatScrollRef.current) {
      chatScrollRef.current.scrollTop = chatScrollRef.current.scrollHeight
    }
  }, [chatExpanded, transcript, partialUserText])

  useEffect(() => {
    if (keyboardMode) {
      window.setTimeout(() => textInputRef.current?.focus(), 40)
    }
  }, [keyboardMode])

  const showWhisper = useCallback((text: string, ms = 2800, openOnClick = false) => {
    const clean = text.trim()
    setWhisper(clean)
    setPendingNoticeOpen(Boolean(clean && openOnClick))
    if (whisperTimerRef.current !== null) window.clearTimeout(whisperTimerRef.current)
    if (!clean) return
    whisperTimerRef.current = window.setTimeout(() => {
      setWhisper('')
      setPendingNoticeOpen(false)
    }, ms)
  }, [])

  const disposeSession = useCallback(
    (quiet = false) => {
      const client = voiceClientRef.current
      if (client) {
        voiceClientRef.current = null
        client.dispose()
      }
      setMicActive(false)
      setVoiceState('closed')
      setVoiceLevel(0)
      setPartialUserText('')
      setActiveToolLabel('')
      if (!quiet) {
        showWhisper('已暂停语音对话', 1800)
      }
    },
    [showWhisper],
  )

  const handleTurnAudioDone = useCallback(() => {
    // In single-turn mode (`continuousMode === false`), automatically pause the mic after
    // the assistant finishes speaking so it won't keep capturing ambient audio.
    if (!continuousModeRef.current && micActiveRef.current && voiceClientRef.current) {
      voiceClientRef.current.disableMicrophone()
      setMicActive(false)
      setVoiceLevel(0)
    }
  }, [])

  const ensureSession = useCallback(
    (opts: { startMic: boolean; callId?: string; openingLine?: string }): HubVoiceSessionClient | null => {
      if (opts.startMic && externalVoiceBusyRef.current) {
        showWhisper('工作台语音通话进行中…', 2200)
        return null
      }

      const existing = voiceClientRef.current
      if (existing && !opts.callId && !opts.openingLine) {
        if (opts.startMic && !micActiveRef.current) {
          setMicActive(true)
          void existing.enableMicrophone().catch((err: unknown) => {
            setMicActive(false)
            const msg = err instanceof Error ? err.message : '无法开启麦克风'
            showWhisper(`麦克风失败：${msg}`, 3400)
          })
        }
        return existing
      }

      if (existing) {
        existing.dispose()
        voiceClientRef.current = null
      }

      setMicActive(opts.startMic)
      setVoiceState('connecting')
      if (opts.openingLine) {
        showWhisper(opts.openingLine, 4200)
      }

      const client = new HubVoiceSessionClient({
        agentId: 'intelligence-hub',
        sessionId: 'main',
        language: 'zh',
        client: 'pet',
        callId: opts.callId,
        openingLine: opts.openingLine,
        mode: 'handsfree',
        continuousVad: true,
        streamPcm: true,
        initialTtsEnabled: ttsEnabledRef.current,
        startMic: opts.startMic,
        onUpdate: (snap: VoiceSessionSnapshot) => {
          if (voiceClientRef.current !== client) return
          setVoiceState(snap.state)
          setMicActive(snap.micActive && !snap.micMuted)
          setVoiceLevel(
            snap.state === 'speaking'
              ? snap.assistantLevel
              : snap.micActive && !snap.micMuted
                ? snap.userLevel
                : 0,
          )
          setPartialUserText(snap.partialUserText)
          setActiveToolLabel(snap.activeToolLabel)
          setTranscript(snap.transcript)
          if (snap.state === 'closed') {
            voiceClientRef.current = null
            setMicActive(false)
            setVoiceLevel(0)
            return
          }
          if (snap.error) {
            showWhisper(`语音：${snap.error}`, 3400)
          } else if (snap.micNotice && opts.startMic) {
            showWhisper(snap.micNotice, 3600)
          }
        },
        onTurnCompleted: () => {
          if (!ttsEnabledRef.current) {
            handleTurnAudioDone()
          }
        },
        onPlaybackFinished: () => {
          handleTurnAudioDone()
        },
      })

      voiceClientRef.current = client
      void client.start().catch((err: unknown) => {
        if (voiceClientRef.current === client) {
          voiceClientRef.current = null
          setMicActive(false)
          setVoiceState('closed')
          const msg = err instanceof Error ? err.message : '无法启动语音通道'
          showWhisper(`语音启动失败：${msg}`, 3600)
        }
      })
      return client
    },
    [handleTurnAudioDone, showWhisper],
  )

  const toggleVoice = useCallback(() => {
    const prof = getRobotProfileSnapshot()
    const client = voiceClientRef.current
    if (client && voiceState === 'speaking') {
      client.bargeIn()
      if (!micActiveRef.current) {
        setMicActive(true)
        void client.enableMicrophone().catch(() => setMicActive(false))
      }
      showWhisper('已打断播报，请说…', 1800)
      return
    }
    if (client && micActiveRef.current) {
      client.disableMicrophone()
      setMicActive(false)
      setVoiceLevel(0)
      showWhisper('已闭麦', 1500)
      return
    }
    if (prof.sfx_enabled && ttsEnabledRef.current) {
      playRobotSfx('listen', prof.persona, true)
    }
    ensureSession({ startMic: true })
  }, [ensureSession, showWhisper, voiceState])

  const handleToggleTts = useCallback(() => {
    const next = !ttsEnabledRef.current
    setTtsEnabled(next)
    writeStoredBool(PET_TTS_ENABLED_KEY, next)
    voiceClientRef.current?.setTtsEnabled(next)
    showWhisper(next ? '语音播报已开启' : '语音播报已静音', 1800)
  }, [showWhisper])

  const handleToggleContinuous = useCallback(() => {
    const inCall =
      micActiveRef.current ||
      voiceState === 'connecting' ||
      voiceState === 'listening' ||
      voiceState === 'transcribing' ||
      voiceState === 'thinking' ||
      voiceState === 'speaking'
    if (!inCall) {
      setContinuousMode(true)
      writeStoredBool(PET_CONTINUOUS_KEY, true)
      const prof = getRobotProfileSnapshot()
      if (prof.sfx_enabled && ttsEnabledRef.current) {
        playRobotSfx('listen', prof.persona, true)
      }
      showWhisper('连续对话已开启 · 请直接说话', 3600)
      ensureSession({ startMic: true })
      return
    }
    const next = !continuousModeRef.current
    setContinuousMode(next)
    writeStoredBool(PET_CONTINUOUS_KEY, next)
    showWhisper(next ? '连续对话：已开启' : '单轮语音：说完自动闭麦', 2000)
  }, [ensureSession, showWhisper, voiceState])

  const handleSubmitText = useCallback(() => {
    const clean = textDraft.trim()
    if (!clean) return
    setTextDraft('')
    const prof = getRobotProfileSnapshot()
    if (prof.sfx_enabled && ttsEnabledRef.current) {
      playRobotSfx('thinking', prof.persona, true)
    }
    const client = ensureSession({ startMic: micActiveRef.current })
    client?.sendText(clean)
  }, [ensureSession, textDraft])

  const handleScreenshot = useCallback(async () => {
    if (screenshotBusy) return
    setScreenshotBusy(true)
    setMenuOpen(false)
    showWhisper('请框选截图区域…', 2400)
    try {
      if (inTauri) {
        const payload = await invokePetTauri<DesktopImagePayload | null>(
          'desktop_capture_screenshot_region',
        )
        if (payload?.data_base64) {
          showWhisper('截图已复制', 2400)
          const prof = getRobotProfileSnapshot()
          if (prof.sfx_enabled && ttsEnabledRef.current) {
            playRobotSfx('done', prof.persona, true)
          }
        } else {
          showWhisper('已取消截图', 1500)
        }
      } else {
        await invokePetAction('screenshot')
      }
    } catch (caught) {
      const msg = caught instanceof Error && caught.message ? caught.message : '截图失败'
      showWhisper(msg, 3000)
    } finally {
      setScreenshotBusy(false)
    }
  }, [inTauri, screenshotBusy, showWhisper])

  const handleTogglePersona = useCallback(async () => {
    const nextPersona = isGirl ? 'boy' : 'girl'
    const updated = await updateRobotProfile({ persona: nextPersona, sync_voice: true })
    if (updated.tts_voice) {
      voiceClientRef.current?.setVoice(updated.tts_voice)
    }
    showWhisper(`已切换为「${updated.label}」`, 2200)
  }, [isGirl, showWhisper])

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
            disposeSession(true)
            const prof = getRobotProfileSnapshot()
            if (prof.sfx_enabled && ttsEnabledRef.current) {
              playRobotSfx('sleep', prof.persona, true)
            }
          }
          showWhisper(next === 'sleep' ? '已休眠待机' : '智能中枢已唤醒')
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
    [disposeSession, showWhisper],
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
    disposeSession(true)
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
  }, [applyReaction, disposeSession])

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
            cue?: { id?: string; opening_line?: string; reason?: string }
            notice?: {
              id?: string
              title?: string
              detail?: string
              level?: string
              attention_level?: string
              category?: string
            }
            result?: LiveCommandResultPayload
            robotProfile?: Partial<RobotProfileState>
            profile?: Partial<RobotProfileState>
          }
          if (msg.type === 'init') {
            if (msg.controlState) setControlState(msg.controlState)
            if (msg.robotProfile) applyRemoteRobotProfile(msg.robotProfile)
            if (Array.isArray(msg.pendingConfirms)) setPendingConfirms(msg.pendingConfirms)
          } else if (msg.type === 'robot_profile' && msg.profile) {
            applyRemoteRobotProfile(msg.profile)
            if (msg.profile.tts_voice) {
              voiceClientRef.current?.setVoice(msg.profile.tts_voice)
            }
          } else if (msg.type === 'takeover_changed' && msg.controlState) {
            setControlState(msg.controlState)
            if (msg.controlState.human_takeover) {
              showWhisper('你已接管控制权，中枢暂停等待')
            }
          } else if (msg.type === 'external_voice_state') {
            const busy = Boolean(msg.active)
            externalVoiceBusyRef.current = busy
            if (busy && micActiveRef.current) {
              voiceClientRef.current?.disableMicrophone()
              setMicActive(false)
            }
          } else if (msg.type === 'pet_proactive' && msg.cue?.id) {
            const cueId = msg.cue.id
            const opening = (msg.cue.opening_line || msg.cue.reason || '').trim()
            if (
              cueId !== lastHandledCallIdRef.current &&
              opening &&
              !externalVoiceBusyRef.current &&
              !micActiveRef.current
            ) {
              lastHandledCallIdRef.current = cueId
              ensureSession({ startMic: true, openingLine: opening })
            }
          } else if (msg.type === 'voice_call' && msg.event === 'ringing' && msg.call?.call_id) {
            const cid = msg.call.call_id
            const opening = (msg.call.opening_line || msg.call.reason || '').trim()
            if (
              cid !== lastHandledCallIdRef.current &&
              opening &&
              !externalVoiceBusyRef.current &&
              !micActiveRef.current
            ) {
              lastHandledCallIdRef.current = cid
              ensureSession({ startMic: true, callId: cid, openingLine: opening })
            }
          } else if (msg.type === 'notice' && msg.notice?.title) {
            const title = msg.notice.title.trim()
            const detail = (msg.notice.detail || '').trim()
            const summary = detail ? `${title} · ${detail}` : title
            const clipped = summary.length > 42 ? `${summary.slice(0, 41)}…` : summary
            const prof = getRobotProfileSnapshot()
            if (prof.sfx_enabled && ttsEnabledRef.current) {
              const isAlert =
                msg.notice.attention_level === 'L3' ||
                msg.notice.category === 'decision' ||
                msg.notice.category === 'approval' ||
                msg.notice.level === 'warning' ||
                msg.notice.level === 'error'
              playRobotSfx(isAlert ? 'listen' : 'greet', prof.persona, true)
            }
            showWhisper(clipped, 6500, true)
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
            showWhisper(`执行：${msg.event.line.slice(0, 22)}`)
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
  }, [ensureSession, showWhisper])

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

  const transcriptLenRef = useRef(0)
  transcriptLenRef.current = transcript.length

  useEffect(() => {
    if (!inTauri) return
    const listen = (
      window as unknown as {
        __TAURI__?: {
          event?: {
            listen?: (
              event: string,
              handler: (ev: { payload: unknown }) => void,
            ) => Promise<() => void>
          }
        }
      }
    ).__TAURI__?.event?.listen
    if (typeof listen !== 'function') return

    let disposed = false
    const unlisteners: Array<() => void> = []
    void listen('pet-wing-side', (ev) => {
      if (ev.payload === 'left' || ev.payload === 'right') {
        setWingSide(ev.payload)
      }
    }).then((unlisten) => {
      if (disposed) unlisten()
      else unlisteners.push(unlisten)
    })
    void listen('pet-toggle-text-input', () => {
      setMenuOpen(false)
      setKeyboardMode((prev) => {
        if (prev) {
          setChatExpanded(false)
          return false
        }
        if (transcriptLenRef.current > 0) {
          setChatExpanded(true)
        }
        return true
      })
    }).then((unlisten) => {
      if (disposed) unlisten()
      else unlisteners.push(unlisten)
    })
    return () => {
      disposed = true
      for (const fn of unlisteners) fn()
    }
  }, [inTauri])

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return
      if (keyboardMode || chatExpanded) {
        setKeyboardMode(false)
        setChatExpanded(false)
        return
      }
      if (menuOpen) {
        setMenuOpen(false)
        return
      }
      const now = Date.now()
      if (now - lastEscRef.current <= 1000) {
        lastEscRef.current = 0
        void handleEmergencyStop()
      } else {
        lastEscRef.current = now
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [chatExpanded, handleEmergencyStop, keyboardMode, menuOpen])

  const activeMode = normalizeControlMode(controlState.control_mode)
  const modeMeta = modeBadgeMeta(activeMode)
  const topConfirm = pendingConfirms[0] ?? null
  const isSleeping = reaction === 'sleep'

  const isSpeaking = voiceState === 'speaking'
  const isThinking = voiceState === 'thinking'
  const isListening =
    micActive &&
    (voiceState === 'listening' ||
      voiceState === 'connecting' ||
      voiceState === 'transcribing' ||
      voiceState === 'idle')
  const isVoiceBusy = isSpeaking || isThinking || micActive

  const robotMood: RobotMood = (() => {
    if (reaction === 'stop' || controlState.human_takeover) return 'stopped'
    if (pendingConfirms.length > 0) return 'confirm'
    if (isSleeping) return 'sleeping'
    if (isThinking) return 'thinking'
    if (isSpeaking) return 'speaking'
    if (isListening) return 'listening'
    return activeMode
  })()

  const statusTag = (() => {
    if (controlState.human_takeover) return '已接管'
    if (isSleeping) return '休眠中'
    if (isSpeaking) return '播报中'
    if (isThinking) return '思考中'
    if (isListening) return continuousMode ? '连续聆听' : '聆听中'
    return wsConnected ? '在线' : '重连中'
  })()

  const statusDotClass = (() => {
    if (controlState.human_takeover || reaction === 'stop') return 'bg-rose-400'
    if (topConfirm) return 'bg-amber-400 animate-pulse'
    if (isSpeaking) return 'bg-teal-400 animate-pulse'
    if (isThinking) return 'bg-indigo-400 animate-pulse'
    if (isListening) return isGirl ? 'bg-rose-400 animate-pulse' : 'bg-sky-400 animate-pulse'
    if (wsConnected) return isGirl ? 'bg-rose-400' : 'bg-sky-400'
    return 'bg-slate-500'
  })()

  const lastUserTurn = [...transcript].reverse().find((t) => t.role === 'user')
  const lastAssistantTurn = [...transcript].reverse().find((t) => t.role === 'assistant')
  const subtitleUser = partialUserText || (isThinking || isSpeaking ? lastUserTurn?.text ?? '' : '')
  const subtitleReply = lastAssistantTurn?.text ?? ''
  const showSubtitleCard =
    !chatExpanded &&
    !menuOpen &&
    Boolean(activeToolLabel || subtitleUser || subtitleReply || whisper || isThinking)

  const wingExpanded =
    menuOpen || chatExpanded || keyboardMode || showSubtitleCard || Boolean(topConfirm)

  useEffect(() => {
    if (!inTauri) return
    void invokePetAction(wingExpanded ? 'expand_wing' : 'collapse_wing')
  }, [inTauri, wingExpanded])

  const dockVisible =
    hovered ||
    keyboardMode ||
    menuOpen ||
    chatExpanded ||
    isVoiceBusy ||
    Boolean(topConfirm) ||
    Boolean(whisper)

  const accentBorder = isGirl ? 'border-rose-400/35' : 'border-sky-400/35'
  const wingEdgeAccent =
    wingSide === 'left'
      ? isGirl
        ? 'border-r-2 border-r-rose-400/55'
        : 'border-r-2 border-r-sky-400/55'
      : isGirl
        ? 'border-l-2 border-l-rose-400/55'
        : 'border-l-2 border-l-sky-400/55'
  const accentText = isGirl ? 'text-rose-200' : 'text-sky-200'
  const accentSoftBg = isGirl ? 'bg-rose-500/20' : 'bg-sky-500/20'

  const voiceOrbBg = (() => {
    if (isSpeaking) return 'bg-gradient-to-br from-teal-400 to-sky-500 text-white'
    if (isThinking) return 'bg-gradient-to-br from-indigo-500 to-violet-500 text-white'
    if (micActive) {
      return isGirl
        ? 'bg-gradient-to-br from-rose-500 to-pink-500 text-white'
        : 'bg-gradient-to-br from-sky-400 to-cyan-500 text-slate-950'
    }
    return 'bg-gradient-to-br from-slate-50 to-sky-100 text-slate-950'
  })()

  return (
    <div
      className="relative flex h-screen w-screen items-end justify-center overflow-hidden bg-transparent select-none"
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
            const nextX = browserDragOriginRef.current.ox + dx
            setBrowserOffset({
              x: nextX,
              y: browserDragOriginRef.current.oy + dy,
            })
            setWingSide(nextX < -window.innerWidth * 0.42 ? 'right' : 'left')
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

      {/* Desktop Adaptive Side-Wing Stage (232x268 compact <-> 588x368 side-wing expanded) */}
      <div
        className={`flex items-end gap-2.5 ${
          wingSide === 'left' ? 'flex-row' : 'flex-row-reverse'
        } ${inTauri ? 'relative h-full w-full justify-center px-2 pb-2 pt-1.5' : 'fixed right-6 bottom-5 z-20 px-2 pb-2'}`}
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
          setHoverHint('')
          if (leaveTimerRef.current !== null) window.clearTimeout(leaveTimerRef.current)
          leaveTimerRef.current = window.setTimeout(() => {
            setHovered(false)
          }, 380)
        }}
      >
        {/* Adaptive Side Wing (blooms LEFT when docked right, RIGHT when docked left!) */}
        {wingExpanded && (
          <div className="flex h-full w-[336px] shrink-0 flex-col justify-end gap-2">
            {menuOpen ? (
              <div
                onClick={(e) => e.stopPropagation()}
                onContextMenu={(e) => e.preventDefault()}
                className={`flex w-[304px] flex-col gap-2 rounded-[22px] border border-white/[0.14] bg-[#0A101E]/95 p-3 text-slate-100 shadow-[0_20px_48px_rgba(2,6,18,0.74),inset_0_1px_0_rgba(255,255,255,0.08)] backdrop-blur-2xl ${
                  wingSide === 'left' ? 'self-end' : 'self-start'
                } ${wingEdgeAccent}`}
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex min-w-0 items-center gap-2">
                    <span className={`size-2 shrink-0 rounded-full ${statusDotClass}`} />
                    <div className="min-w-0">
                      <div className="truncate text-[12px] font-semibold text-slate-50">
                        {robotProfile.label}
                      </div>
                      <div className="truncate text-[10px] text-slate-400">
                        {modeMeta.label} · 音色 {robotProfile.tts_voice}
                      </div>
                    </div>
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

                {/* Dual-Screen Mode Switch */}
                <div className="grid grid-cols-2 gap-1 rounded-[11px] border border-white/8 bg-[#050A14]/80 p-0.5">
                  {DUAL_SCREEN_MODES.map((m) => {
                    const selected = activeMode === m.id
                    return (
                      <button
                        key={m.id}
                        type="button"
                        onClick={() => void handleSetMode(m.id)}
                        className={`cursor-pointer rounded-[9px] py-1 text-[11px] font-medium transition-all ${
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

                {/* 2x2 Quick Tools */}
                <div className="grid grid-cols-2 gap-1.5">
                  <button
                    type="button"
                    onClick={() => {
                      setMenuOpen(false)
                      void invokePetAction('open_workbench')
                    }}
                    className="flex cursor-pointer items-center gap-1.5 rounded-[11px] border border-white/10 bg-white/[0.045] px-2.5 py-1.5 text-[11px] font-medium text-slate-100 transition-colors hover:border-sky-400/35 hover:bg-white/10"
                  >
                    <LayoutGrid className="size-3.5 text-sky-300" />
                    <span>打开工作台</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setMenuOpen(false)
                      setChatExpanded(true)
                      setKeyboardMode(true)
                    }}
                    className="flex cursor-pointer items-center gap-1.5 rounded-[11px] border border-white/10 bg-white/[0.045] px-2.5 py-1.5 text-[11px] font-medium text-slate-100 transition-colors hover:border-sky-400/35 hover:bg-white/10"
                  >
                    <MessageSquare className="size-3.5 text-cyan-300" />
                    <span>展开对话</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => void handleScreenshot()}
                    className="flex cursor-pointer items-center gap-1.5 rounded-[11px] border border-white/10 bg-white/[0.045] px-2.5 py-1.5 text-[11px] font-medium text-slate-100 transition-colors hover:border-sky-400/35 hover:bg-white/10"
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
                    className="flex cursor-pointer items-center gap-1.5 rounded-[11px] border border-white/10 bg-white/[0.045] px-2.5 py-1.5 text-[11px] font-medium text-slate-100 transition-colors hover:border-sky-400/35 hover:bg-white/10"
                  >
                    <Monitor className="size-3.5 text-indigo-300" />
                    <span>屏幕小窗</span>
                  </button>
                </div>

                {/* Companion Appearance & Voice Preferences */}
                <div className="grid grid-cols-2 gap-1.5">
                  <button
                    type="button"
                    onClick={() => void handleTogglePersona()}
                    className="flex cursor-pointer items-center justify-between rounded-[11px] border border-white/8 bg-white/[0.035] px-2.5 py-1.5 text-[10.5px] text-slate-200 transition-colors hover:bg-white/[0.08]"
                  >
                    <span>伴侣形象</span>
                    <span className={`font-semibold ${accentText}`}>
                      {isGirl ? '女·小柠' : '男·小墨'}
                    </span>
                  </button>
                  <button
                    type="button"
                    onClick={() =>
                      void updateRobotProfile({
                        voice_style:
                          robotProfile.voice_style === 'cute_robot' ? 'natural' : 'cute_robot',
                      })
                    }
                    className="flex cursor-pointer items-center justify-between rounded-[11px] border border-white/8 bg-white/[0.035] px-2.5 py-1.5 text-[10.5px] text-slate-200 transition-colors hover:bg-white/[0.08]"
                  >
                    <span>声线风格</span>
                    <span className="font-semibold text-teal-200">
                      {robotProfile.voice_style === 'cute_robot' ? '萌系机声' : '纯自然声'}
                    </span>
                  </button>
                </div>

                {/* Footer Controls */}
                <div className="grid grid-cols-4 gap-1 border-t border-white/8 pt-1.5">
                  <button
                    type="button"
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
              <>
                {/* High-Risk Inline Confirm Card */}
                {topConfirm && (
                  <div className="w-full rounded-[18px] border border-amber-400/45 bg-[#181207]/94 px-3.5 py-2.5 text-amber-50 shadow-[0_14px_34px_rgba(2,6,18,0.64)] backdrop-blur-2xl">
                    <div className="flex items-center gap-1.5 text-[11px] font-medium text-amber-100">
                      <ShieldAlert className="size-3.5 shrink-0 text-amber-400" />
                      <span className="truncate">{topConfirm.summary}</span>
                    </div>
                    <div className="mt-1.5 grid grid-cols-2 gap-1.5">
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
                        className="cursor-pointer rounded-lg border border-white/14 bg-white/8 py-1 text-[10.5px] text-slate-200 transition-colors hover:bg-white/15"
                      >
                        拒绝
                      </button>
                    </div>
                  </div>
                )}

                {/* Side-Wing Multi-Turn Conversation Stream (336x286) */}
                {chatExpanded && (
                  <div
                    className={`flex h-[286px] w-full flex-col rounded-[22px] border border-white/15 bg-[#070B16]/94 text-slate-100 shadow-[0_18px_46px_rgba(2,6,18,0.72)] backdrop-blur-2xl ${wingEdgeAccent}`}
                  >
                    <div className="flex items-center justify-between border-b border-white/[0.08] px-3.5 py-2">
                      <span className="text-[11.5px] font-semibold text-slate-300">
                        实时对话 · {transcript.length} 条
                      </span>
                      <div className="flex items-center gap-1">
                        {transcript.length > 0 && (
                          <button
                            type="button"
                            aria-label="清空对话"
                            onClick={() => {
                              voiceClientRef.current?.clearTranscript()
                              setTranscript([])
                            }}
                            className="flex size-6 cursor-pointer items-center justify-center rounded-full text-slate-400 transition-colors hover:bg-white/10 hover:text-slate-100"
                          >
                            <Trash2 className="size-3.5" />
                          </button>
                        )}
                        <button
                          type="button"
                          aria-label="收起对话"
                          onClick={() => {
                            setChatExpanded(false)
                            setKeyboardMode(false)
                          }}
                          className="flex size-6 cursor-pointer items-center justify-center rounded-full text-slate-400 transition-colors hover:bg-white/10 hover:text-white"
                        >
                          <ChevronDown className="size-4" />
                        </button>
                      </div>
                    </div>
                    <div
                      ref={chatScrollRef}
                      className="flex flex-1 flex-col gap-2 overflow-y-auto px-3.5 py-2.5 text-[13px] leading-relaxed select-text"
                    >
                      {transcript.length === 0 && !partialUserText ? (
                        <p className="py-6 text-center text-[12px] text-slate-400">
                          输入文字或点击右侧语音球，即可与{isGirl ? '小柠' : '小墨'}连续对话
                        </p>
                      ) : (
                        transcript.map((item) => (
                          <div
                            key={item.id}
                            className={`flex ${item.role === 'user' ? 'justify-end' : 'justify-start'}`}
                          >
                            <div
                              className={`max-w-[88%] rounded-2xl px-3 py-2 ${
                                item.role === 'user'
                                  ? `${accentSoftBg} border ${accentBorder} text-slate-50`
                                  : 'border border-white/12 bg-white/[0.07] text-slate-50'
                              }`}
                            >
                              {item.text}
                            </div>
                          </div>
                        ))
                      )}
                      {partialUserText && (
                        <div className="flex justify-end">
                          <div className="max-w-[88%] rounded-2xl border border-white/12 bg-white/8 px-3 py-1.5 text-[12px] text-slate-300">
                            {partialUserText}…
                          </div>
                        </div>
                      )}
                    </div>
                  </div>
                )}

                {/* Side-Wing Compact Speech Card (floats gracefully beside the robot!) */}
                {showSubtitleCard && (
                  <button
                    type="button"
                    onClick={() => {
                      if (pendingNoticeOpen) {
                        setPendingNoticeOpen(false)
                        setWhisper('')
                        if (inTauri) {
                          void invokePetAction('open_workbench')
                        }
                        return
                      }
                      if (transcript.length > 0) {
                        setChatExpanded(true)
                        setKeyboardMode(true)
                      } else {
                        setWhisper('')
                      }
                    }}
                    className={`flex w-full cursor-pointer flex-col items-start gap-1 rounded-[18px] border border-white/15 bg-[#070B16]/92 px-4 py-3 text-left shadow-[0_14px_36px_rgba(2,6,18,0.65)] backdrop-blur-2xl transition-colors hover:border-white/28 ${wingEdgeAccent} ${
                      keyboardMode ? '' : 'mb-16'
                    }`}
                  >
                    {activeToolLabel ? (
                      <span className={`text-[12px] font-medium ${accentText}`}>
                        ⚙ {activeToolLabel}
                      </span>
                    ) : subtitleUser ? (
                      <span className="line-clamp-1 w-full text-[12px] text-slate-300/80">
                        {subtitleUser}
                      </span>
                    ) : null}

                    {whisper && !subtitleReply ? (
                      <span className="line-clamp-3 w-full text-[14px] font-medium leading-relaxed text-slate-100">
                        {whisper}
                      </span>
                    ) : subtitleReply ? (
                      <span className="line-clamp-4 w-full text-[14px] font-medium leading-relaxed text-white">
                        {subtitleReply}
                      </span>
                    ) : isThinking ? (
                      <span className={`text-[13.5px] font-medium ${accentText}`}>正在思考…</span>
                    ) : null}

                    {whisper && subtitleReply && (
                      <span className="line-clamp-1 w-full text-[11px] text-slate-400">
                        {whisper}
                      </span>
                    )}
                    {pendingNoticeOpen ? (
                      <span className={`mt-0.5 text-[10.5px] font-semibold ${accentText}`}>
                        轻点查看详情 ↗
                      </span>
                    ) : transcript.length >= 1 ? (
                      <span className={`mt-0.5 text-[10.5px] font-semibold ${accentText} opacity-90`}>
                        轻点展开完整对话 ↗
                      </span>
                    ) : null}
                  </button>
                )}

                {/* Side-Wing Seamless Single-Pill Liquid-Glass Input Bar (336x46) */}
                {(keyboardMode || chatExpanded) && (
                  <form
                    onSubmit={(e) => {
                      e.preventDefault()
                      handleSubmitText()
                    }}
                    className={`flex h-[46px] w-full items-center gap-2 rounded-full border bg-[#0C1426]/94 px-1.5 shadow-[0_14px_34px_rgba(2,6,18,0.62)] backdrop-blur-2xl ${accentBorder}`}
                  >
                    <button
                      type="button"
                      aria-label="收起对话侧翼"
                      onClick={() => {
                        setKeyboardMode(false)
                        setChatExpanded(false)
                      }}
                      className="flex size-8 shrink-0 cursor-pointer items-center justify-center rounded-full border border-white/12 bg-white/10 text-slate-100 transition-colors hover:bg-white/20 hover:text-white"
                    >
                      <X className="size-3.5" />
                    </button>

                    <input
                      ref={textInputRef}
                      type="text"
                      value={textDraft}
                      onChange={(e) => setTextDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                          e.preventDefault()
                          handleSubmitText()
                        } else if (e.key === 'Escape') {
                          e.preventDefault()
                          setKeyboardMode(false)
                          setChatExpanded(false)
                        }
                      }}
                      placeholder={`和 ${isGirl ? '小柠' : '小墨'} 对话，或下达控屏指令…`}
                      className="min-w-0 flex-1 bg-transparent px-1 text-[13px] text-white placeholder-slate-400/70 outline-none"
                    />

                    <button
                      type="submit"
                      aria-label="发送"
                      disabled={!textDraft.trim()}
                      className={`flex size-8 shrink-0 cursor-pointer items-center justify-center rounded-full transition-all ${
                        textDraft.trim()
                          ? 'bg-slate-50 text-slate-950 hover:bg-white'
                          : 'bg-white/10 text-slate-500'
                      }`}
                    >
                      <ArrowUp className="size-3.5" />
                    </button>
                  </form>
                )}
              </>
            )}
          </div>
        )}

        {/* Compact Edge-Anchored Robot Column (216px — sleek 136x170 robot, NEVER jumps!) */}
        <div className="flex w-[216px] shrink-0 flex-col items-center justify-end gap-1.5">
          {/* Pure Unobstructed Living Robot Silhouette */}
          <div
            role="button"
            tabIndex={0}
            className="relative flex cursor-pointer items-center justify-center outline-none"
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
              setClicked(true)
              const prof = getRobotProfileSnapshot()
              if (prof.sfx_enabled && ttsEnabledRef.current) {
                playRobotSfx('greet', prof.persona, true)
              }
              if (clickAnimTimerRef.current !== null) window.clearTimeout(clickAnimTimerRef.current)
              clickAnimTimerRef.current = window.setTimeout(() => setClicked(false), 320)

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
                if (menuOpen) {
                  setMenuOpen(false)
                  return
                }
                if (isSpeaking) {
                  toggleVoice()
                  return
                }
                if (chatExpanded) {
                  setChatExpanded(false)
                  setKeyboardMode(false)
                  return
                }
                if (pendingConfirms.length > 0) {
                  setMenuOpen(true)
                  return
                }
                toggleVoice()
              }, 240)
            }}
            onContextMenu={(e) => {
              e.preventDefault()
              setMenuOpen((prev) => !prev)
            }}
          >
            <div className="relative flex items-center justify-center">
              {/* True Studio Dual-Foot Contact Grounding (ZERO background fog/blob!) */}
              <svg
                viewBox="0 0 180 36"
                className="pointer-events-none absolute -bottom-1 left-1/2 w-[176px] -translate-x-1/2 overflow-visible"
                aria-hidden="true"
              >
                <defs>
                  <radialGradient id="petFootAO" cx="50%" cy="50%" r="50%">
                    <stop offset="0%" stopColor="#000000" stopOpacity="0.28" />
                    <stop offset="60%" stopColor="#000000" stopOpacity="0.10" />
                    <stop offset="100%" stopColor="#000000" stopOpacity="0" />
                  </radialGradient>
                </defs>
                <ellipse cx="90" cy="19" rx="44" ry="4.5" fill="url(#petFootAO)" opacity="0.65" />
                <ellipse cx="70" cy="18" rx="22" ry="3.2" fill="url(#petFootAO)" />
                <ellipse cx="110" cy="18" rx="22" ry="3.2" fill="url(#petFootAO)" />
                {/* Back half of 3D perspective floor ring (behind sneakers) when active */}
                {(isVoiceBusy || pendingConfirms.length > 0 || reaction === 'stop') && (
                  <path
                    d="M 30 17 A 60 8.8 0 0 1 150 17"
                    fill="none"
                    stroke={
                      reaction === 'stop'
                        ? '#f43f5e'
                        : pendingConfirms.length > 0
                          ? '#f59e0b'
                          : isSpeaking
                            ? '#2dd4bf'
                            : isThinking
                              ? '#818cf8'
                              : isGirl
                                ? '#fb7185'
                                : '#38bdf8'
                    }
                    strokeWidth="1.05"
                    strokeOpacity="0.38"
                  />
                )}
              </svg>

              <AstmoraRobotAvatar
                mood={robotMood}
                variant="living"
                noBackdrop
                gazeX={gaze.x}
                gazeY={gaze.y}
                level={voiceLevel}
                hovered={hovered}
                clicked={clicked}
                size={168}
              />

              {/* Front half of 3D perspective floor ring (in front of sneakers) when active */}
              {(isVoiceBusy || pendingConfirms.length > 0 || reaction === 'stop') && (
                <svg
                  viewBox="0 0 180 36"
                  className="pointer-events-none absolute -bottom-1 left-1/2 w-[176px] -translate-x-1/2 overflow-visible"
                  aria-hidden="true"
                >
                  <path
                    d="M 30 17 A 60 8.8 0 0 0 150 17"
                    fill="none"
                    stroke={
                      reaction === 'stop'
                        ? '#f43f5e'
                        : pendingConfirms.length > 0
                          ? '#f59e0b'
                          : isSpeaking
                            ? '#2dd4bf'
                            : isThinking
                              ? '#818cf8'
                              : isGirl
                                ? '#fb7185'
                                : '#38bdf8'
                    }
                    strokeWidth="1.4"
                    strokeOpacity={isSpeaking ? 0.86 : 0.72}
                    strokeLinecap="round"
                  />
                  <path
                    d="M 56 24.4 A 60 8.8 0 0 0 124 24.4"
                    fill="none"
                    stroke="#f0f9ff"
                    strokeWidth="0.95"
                    strokeOpacity={0.52 + voiceLevel * 0.32}
                    strokeLinecap="round"
                  />
                  {(isListening || isSpeaking) && (
                    <path
                      d="M 18 17 A 72 11.2 0 0 0 162 17"
                      fill="none"
                      stroke={isSpeaking ? '#2dd4bf' : isGirl ? '#fb7185' : '#38bdf8'}
                      strokeWidth="0.95"
                      strokeOpacity={0.28 + voiceLevel * 0.3}
                      strokeLinecap="round"
                      className="animate-pulse"
                    />
                  )}
                </svg>
              )}
            </div>
          </div>

          {/* Sculpted Compact Floating Glass Controls below sneakers (216px) */}
          <div className="relative flex w-full flex-col items-center gap-1.5">
            <div
              className={`flex w-full flex-col gap-1.5 transition-all duration-200 ${
                dockVisible
                  ? 'pointer-events-auto translate-y-0 scale-100 opacity-100'
                  : 'pointer-events-none translate-y-2 scale-[0.96] opacity-0'
              }`}
            >
              {/* Row 1: Compact Floating Translucent Micro-Pills */}
              <div className="flex items-center justify-between gap-1">
                <button
                  type="button"
                  onClick={() => void handleTogglePersona()}
                  onMouseEnter={() => setHoverHint('切换形象')}
                  onMouseLeave={() => setHoverHint('')}
                  className={`flex h-[22px] min-w-0 cursor-pointer items-center gap-1 rounded-full border bg-[#0A1020]/86 px-2 text-[9.5px] font-medium text-slate-100 shadow-[0_6px_16px_rgba(2,6,18,0.45)] backdrop-blur-xl transition-colors hover:text-white ${accentBorder}`}
                >
                  <span className={`size-1.5 shrink-0 rounded-full ${statusDotClass}`} />
                  <span className="shrink-0 font-semibold">{isGirl ? '小柠' : '小墨'}</span>
                  <span className="text-white/25">·</span>
                  <span className="truncate text-slate-300">{hoverHint || statusTag}</span>
                </button>

                <div className="flex h-[22px] shrink-0 items-center gap-0.5 rounded-full border border-white/15 bg-[#0A1020]/86 px-1 shadow-[0_6px_16px_rgba(2,6,18,0.45)] backdrop-blur-xl">
                  <button
                    type="button"
                    aria-label={ttsEnabled ? '关闭语音播报' : '开启语音播报'}
                    onClick={handleToggleTts}
                    onMouseEnter={() => setHoverHint(ttsEnabled ? '播报：开' : '播报：关')}
                    onMouseLeave={() => setHoverHint('')}
                    className={`flex size-[18px] cursor-pointer items-center justify-center rounded-full transition-colors ${
                      ttsEnabled
                        ? `${accentText} hover:bg-white/12`
                        : 'text-slate-500 hover:bg-white/10 hover:text-slate-300'
                    }`}
                  >
                    {ttsEnabled ? <Volume2 className="size-2.5" /> : <VolumeX className="size-2.5" />}
                  </button>
                  <button
                    type="button"
                    onClick={() =>
                      void handleSetMode(activeMode === 'drive' ? 'background' : 'drive')
                    }
                    onMouseEnter={() => setHoverHint('主屏 / 隔离')}
                    onMouseLeave={() => setHoverHint('')}
                    className="flex h-[18px] cursor-pointer items-center gap-1 rounded-full px-1 text-[9.5px] font-medium text-slate-200 transition-colors hover:bg-white/12 hover:text-white"
                  >
                    <span
                      className={`size-1.5 rounded-full ${
                        activeMode === 'drive' ? 'bg-emerald-400' : 'bg-sky-400'
                      }`}
                    />
                    <span>{activeMode === 'drive' ? '主屏' : '隔离'}</span>
                  </button>
                  <button
                    type="button"
                    aria-label="打开工作台"
                    onClick={() => void invokePetAction('open_workbench')}
                    onMouseEnter={() => setHoverHint('打开工作台')}
                    onMouseLeave={() => setHoverHint('')}
                    className="flex size-[18px] cursor-pointer items-center justify-center rounded-full text-slate-300 transition-colors hover:bg-white/12 hover:text-white"
                  >
                    <LayoutGrid className="size-2.5" />
                  </button>
                </div>
              </div>

              {/* Row 2: 5 Jewel-Compact Floating Glass Orbs (32px side orbs + 44px hero voice orb) */}
              <div className="flex h-[46px] w-full items-center justify-between px-0.5">
                <button
                  type="button"
                  aria-label="文字对话"
                  onClick={() => {
                    setMenuOpen(false)
                    if (keyboardMode || chatExpanded) {
                      setKeyboardMode(false)
                      setChatExpanded(false)
                    } else {
                      if (transcript.length > 0) setChatExpanded(true)
                      setKeyboardMode(true)
                    }
                  }}
                  onMouseEnter={() => setHoverHint('文字对话')}
                  onMouseLeave={() => setHoverHint('')}
                  className={`flex size-[32px] cursor-pointer items-center justify-center rounded-full border bg-[#0E1628]/86 shadow-[0_6px_18px_rgba(2,6,18,0.48)] backdrop-blur-xl transition-all hover:scale-105 hover:bg-[#16223A]/92 ${
                    keyboardMode || chatExpanded
                      ? `${accentBorder} text-white`
                      : 'border-white/20 text-slate-100 hover:border-sky-400/50 hover:text-white'
                  }`}
                >
                  <MessageSquare className="size-[13.5px]" />
                </button>

                <button
                  type="button"
                  aria-label="区域截图"
                  disabled={screenshotBusy}
                  onClick={() => void handleScreenshot()}
                  onMouseEnter={() => setHoverHint('区域截图')}
                  onMouseLeave={() => setHoverHint('')}
                  className="flex size-[32px] cursor-pointer items-center justify-center rounded-full border border-white/20 bg-[#0E1628]/86 text-slate-100 shadow-[0_6px_18px_rgba(2,6,18,0.48)] backdrop-blur-xl transition-all hover:scale-105 hover:border-sky-400/50 hover:bg-[#16223A]/92 hover:text-white disabled:opacity-40"
                >
                  <Crop className="size-[13px]" />
                </button>

                <button
                  type="button"
                  aria-label={isSpeaking ? '打断播报' : micActive ? '停止聆听' : '开启连续对话'}
                  onClick={toggleVoice}
                  onMouseEnter={() =>
                    setHoverHint(
                      isSpeaking
                        ? '打断播报'
                        : micActive
                          ? '结束对话'
                          : continuousMode
                            ? '连续对话'
                            : '单轮语音',
                    )
                  }
                  onMouseLeave={() => setHoverHint('')}
                  className="relative flex size-[44px] cursor-pointer items-center justify-center rounded-full border border-white/28 bg-[#0E1628]/68 shadow-[0_8px_22px_rgba(2,6,18,0.55)] backdrop-blur-xl transition-transform active:scale-95"
                >
                  <span
                    className={`flex size-[35px] items-center justify-center rounded-full shadow-[0_4px_16px_rgba(56,189,248,0.28)] transition-transform ${voiceOrbBg}`}
                    style={{
                      transform:
                        voiceLevel > 0.04 ? `scale(${(1 + voiceLevel * 0.09).toFixed(3)})` : undefined,
                    }}
                  >
                    {isSpeaking ? (
                      <Volume2 className="size-4 animate-pulse" />
                    ) : micActive ? (
                      <Square className="size-3 fill-current" />
                    ) : (
                      <Mic className="size-4" />
                    )}
                  </span>
                </button>

                <button
                  type="button"
                  aria-label={continuousMode ? '关闭连续对话' : '开启连续对话'}
                  onClick={handleToggleContinuous}
                  onMouseEnter={() => setHoverHint(continuousMode ? '连续：开' : '单轮：开')}
                  onMouseLeave={() => setHoverHint('')}
                  className={`relative flex size-[32px] cursor-pointer items-center justify-center rounded-full border bg-[#0E1628]/86 shadow-[0_6px_18px_rgba(2,6,18,0.48)] backdrop-blur-xl transition-all hover:scale-105 hover:bg-[#16223A]/92 ${
                    continuousMode
                      ? 'border-emerald-400/50 text-emerald-300'
                      : 'border-white/20 text-slate-300 hover:text-white'
                  }`}
                >
                  <InfinityIcon className="size-[13.5px]" />
                  {continuousMode && (
                    <span className="absolute bottom-1 size-1 rounded-full bg-emerald-400" />
                  )}
                </button>

                <button
                  type="button"
                  aria-label="能力面板"
                  onClick={() => setMenuOpen((prev) => !prev)}
                  onMouseEnter={() => setHoverHint('能力面板')}
                  onMouseLeave={() => setHoverHint('')}
                  className={`flex size-[32px] cursor-pointer items-center justify-center rounded-full border bg-[#0E1628]/86 shadow-[0_6px_18px_rgba(2,6,18,0.48)] backdrop-blur-xl transition-all hover:scale-105 hover:bg-[#16223A]/92 ${
                    menuOpen
                      ? `${accentBorder} text-white`
                      : 'border-white/20 text-slate-100 hover:border-sky-400/50 hover:text-white'
                  }`}
                >
                  <Zap className="size-[13.5px]" />
                </button>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  )
}
