import { useCallback, useEffect, useRef, useState } from 'react'
import {
  ArrowUp,
  ChevronDown,
  Crop,
  Ellipsis,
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
  type VoiceImageAttachment,
  type VoiceSessionSnapshot,
  type VoiceTranscriptEntry,
} from '@/lib/voice-session'
import { type DesktopImagePayload } from '@/screenshot'
import { isPasteShortcutKeyDown, pastedFiles, readBrowserClipboardImages, shouldFallbackToAsyncClipboardImage } from '@/lib/clipboard-paste'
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
const PET_APPEARANCE_KEY = 'astmora.pet.appearance.v1'

type PetAppearance = 'auto' | 'light' | 'dark'

function readStoredAppearance(): PetAppearance {
  if (typeof window === 'undefined') return 'auto'
  try {
    const raw = window.localStorage.getItem(PET_APPEARANCE_KEY)
    if (raw === 'light' || raw === 'dark' || raw === 'auto') return raw
  } catch {
    // ignore storage errors
  }
  return 'auto'
}

function writeStoredAppearance(val: PetAppearance): void {
  if (typeof window === 'undefined') return
  try {
    window.localStorage.setItem(PET_APPEARANCE_KEY, val)
  } catch {
    // ignore storage errors
  }
}

function readSystemPrefersDark(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return false
  return window.matchMedia('(prefers-color-scheme: dark)').matches
}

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
  const pillRef = useRef<HTMLDivElement | null>(null)
  const sheetColumnRef = useRef<HTMLDivElement | null>(null)
  const menuCardRef = useRef<HTMLDivElement | null>(null)
  const confirmCardRef = useRef<HTMLDivElement | null>(null)
  const chatCardRef = useRef<HTMLDivElement | null>(null)
  const subtitleCardRef = useRef<HTMLDivElement | null>(null)
  const attachmentCardRef = useRef<HTMLDivElement | null>(null)
  const lastLayoutSyncKeyRef = useRef<string>('')
  const subtitleDragRef = useRef<{
    pointerId: number
    startX: number
    startY: number
    startTime: number
    moved: boolean
    lastDx: number
  } | null>(null)
  const subtitleWheelRef = useRef<{ acc: number; resetTimer: number | null }>({
    acc: 0,
    resetTimer: null,
  })
  const subtitleExitTimerRef = useRef<number | null>(null)
  const latestAssistantIdRef = useRef<string | null>(null)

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
  const [dismissedReplyId, setDismissedReplyId] = useState<string | null>(null)
  const [subtitleHovered, setSubtitleHovered] = useState(false)
  const [subtitleSwipeX, setSubtitleSwipeX] = useState(0)
  const [subtitleSwiping, setSubtitleSwiping] = useState(false)
  const [subtitleExitDir, setSubtitleExitDir] = useState<'left' | 'right' | 'fade' | null>(null)
  const [hovered, setHovered] = useState(false)
  const [clicked, setClicked] = useState(false)
  const [gaze, setGaze] = useState<{ x: number; y: number }>({ x: 0, y: 0 })
  const [menuOpen, setMenuOpen] = useState(false)
  const [screenshotBusy, setScreenshotBusy] = useState(false)
  const [pendingImages, setPendingImages] = useState<VoiceImageAttachment[]>([])
  const [browserOffset, setBrowserOffset] = useState<{ x: number; y: number }>({ x: 0, y: 0 })
  const [appearance, setAppearance] = useState<PetAppearance>(() => readStoredAppearance())
  const [systemDark, setSystemDark] = useState<boolean>(() => readSystemPrefersDark())

  useEffect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return
    const mq = window.matchMedia('(prefers-color-scheme: dark)')
    const onChange = (ev: MediaQueryListEvent) => setSystemDark(ev.matches)
    setSystemDark(mq.matches)
    if (typeof mq.addEventListener === 'function') {
      mq.addEventListener('change', onChange)
      return () => mq.removeEventListener('change', onChange)
    }
    mq.addListener(onChange)
    return () => mq.removeListener(onChange)
  }, [])

  const isDark = appearance === 'auto' ? systemDark : appearance === 'dark'

  const handleCycleAppearance = useCallback(() => {
    setAppearance((prev) => {
      const next: PetAppearance = prev === 'auto' ? 'light' : prev === 'light' ? 'dark' : 'auto'
      writeStoredAppearance(next)
      return next
    })
  }, [])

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
    if (subtitleExitTimerRef.current !== null) {
      window.clearTimeout(subtitleExitTimerRef.current)
      subtitleExitTimerRef.current = null
    }
    setSubtitleExitDir(null)
    setSubtitleSwipeX(0)
    setSubtitleSwiping(false)
    setWhisper(clean)
    setPendingNoticeOpen(Boolean(clean && openOnClick))
    if (whisperTimerRef.current !== null) window.clearTimeout(whisperTimerRef.current)
    if (!clean) return
    whisperTimerRef.current = window.setTimeout(() => {
      setWhisper('')
      setPendingNoticeOpen(false)
    }, ms)
  }, [])

  const dismissSubtitleCard = useCallback((dir: 'left' | 'right' | 'fade' = 'fade') => {
    if (subtitleExitTimerRef.current !== null) return
    setSubtitleSwiping(false)
    setSubtitleExitDir(dir)
    if (dir === 'left') setSubtitleSwipeX(-260)
    else if (dir === 'right') setSubtitleSwipeX(260)
    if (whisperTimerRef.current !== null) {
      window.clearTimeout(whisperTimerRef.current)
      whisperTimerRef.current = null
    }
    subtitleExitTimerRef.current = window.setTimeout(() => {
      subtitleExitTimerRef.current = null
      if (latestAssistantIdRef.current) {
        setDismissedReplyId(latestAssistantIdRef.current)
      }
      setWhisper('')
      setPendingNoticeOpen(false)
      setSubtitleExitDir(null)
      setSubtitleSwipeX(0)
      setSubtitleHovered(false)
    }, 210)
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
    const imgs = pendingImages
    if (!clean && imgs.length === 0) return
    setTextDraft('')
    setPendingImages([])
    setWhisper('')
    const prof = getRobotProfileSnapshot()
    if (prof.sfx_enabled && ttsEnabledRef.current) {
      playRobotSfx('thinking', prof.persona, true)
    }
    const client = ensureSession({ startMic: micActiveRef.current })
    client?.sendText(clean, imgs)
  }, [ensureSession, pendingImages, textDraft])

  const attachDesktopImagePayload = useCallback(
    (payload: DesktopImagePayload | null | undefined) => {
      const b64 = (payload?.data_base64 ?? '').trim()
      if (!b64) return false
      const item: VoiceImageAttachment = {
        id: `img-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
        mimeType: (payload?.mime_type || 'image/png').trim() || 'image/png',
        dataBase64: b64,
        fileName: (payload?.file_name || '屏幕截图.png').trim() || '屏幕截图.png',
      }
      setPendingImages((prev) => [...prev.slice(-3), item])
      setMenuOpen(false)
      setWhisper('')
      setKeyboardMode(true)
      window.setTimeout(() => textInputRef.current?.focus(), 60)
      return true
    },
    [],
  )

  const lastPetPasteAtRef = useRef(0)
  const attachPastedFile = useCallback((file: File) => {
    const reader = new FileReader()
    reader.onload = () => {
      const raw = typeof reader.result === 'string' ? reader.result : ''
      const b64 = raw.includes(',') ? raw.slice(raw.indexOf(',') + 1) : raw
      if (b64) attachDesktopImagePayload({ mime_type: file.type || 'image/png', file_name: file.name || '剪贴板图片.png', data_base64: b64 })
    }
    reader.readAsDataURL(file)
  }, [attachDesktopImagePayload])
  const tryPetClipboardImage = useCallback(() => {
    if (inTauri) {
      void invokePetTauri<DesktopImagePayload | null>('desktop_read_clipboard_image')
        .then((payload) => { if (payload?.data_base64) attachDesktopImagePayload(payload) })
        .catch(() => {})
    } else {
      void readBrowserClipboardImages().then((imgs) => { if (imgs[0]) attachPastedFile(imgs[0]) })
    }
  }, [attachDesktopImagePayload, attachPastedFile, inTauri])
  const handlePasteInInput = useCallback((e: React.ClipboardEvent<HTMLInputElement>) => {
    lastPetPasteAtRef.current = Date.now()
    const imgs = pastedFiles(e.clipboardData, { imagesOnly: true })
    if (imgs[0]) { e.preventDefault(); attachPastedFile(imgs[0]); return }
    if (shouldFallbackToAsyncClipboardImage(e.clipboardData).shouldTry) tryPetClipboardImage()
  }, [attachPastedFile, tryPetClipboardImage])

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
        if (attachDesktopImagePayload(payload)) {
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
  }, [attachDesktopImagePayload, inTauri, screenshotBusy, showWhisper])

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
    void listen('pet-cursor-hover', (ev) => {
      const payload = ev.payload as { inside?: boolean; in_pill?: boolean } | null
      if (!payload) return
      if (payload.in_pill) {
        if (leaveTimerRef.current !== null) {
          window.clearTimeout(leaveTimerRef.current)
          leaveTimerRef.current = null
        }
        setHovered(true)
      } else if (!payload.inside) {
        setHoverHint('')
        setSubtitleHovered(false)
        if (leaveTimerRef.current !== null) window.clearTimeout(leaveTimerRef.current)
        leaveTimerRef.current = window.setTimeout(() => {
          leaveTimerRef.current = null
          setHovered(false)
        }, 280)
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
        if (latestAssistantIdRef.current) setDismissedReplyId(latestAssistantIdRef.current)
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
    if (controlState.human_takeover || reaction === 'stop') return 'bg-rose-500'
    if (topConfirm) return 'bg-amber-500 animate-pulse'
    if (isSpeaking) return 'bg-teal-500 animate-pulse'
    if (isThinking) return 'bg-indigo-500 animate-pulse'
    if (isListening) return isGirl ? 'bg-rose-500 animate-pulse' : 'bg-sky-500 animate-pulse'
    if (!wsConnected) return 'bg-zinc-400'
    return activeMode === 'drive' ? 'bg-emerald-500' : 'bg-sky-500'
  })()

  const lastUserTurn = [...transcript].reverse().find((t) => t.role === 'user')
  const lastAssistantTurn = [...transcript].reverse().find((t) => t.role === 'assistant')
  latestAssistantIdRef.current = lastAssistantTurn?.id ?? null

  const subtitleUser = partialUserText || (isThinking || isSpeaking ? lastUserTurn?.text ?? '' : '')
  const subtitleReply =
    lastAssistantTurn && lastAssistantTurn.id !== dismissedReplyId ? lastAssistantTurn.text : ''
  const showSubtitleCard =
    !chatExpanded &&
    !menuOpen &&
    Boolean(activeToolLabel || subtitleUser || subtitleReply || whisper || isThinking)

  // Auto-dismiss finished reply card after 6.5s of idle (paused while hovering/swiping/speaking/thinking)
  useEffect(() => {
    if (
      !showSubtitleCard ||
      !subtitleReply ||
      lastAssistantTurn?.streaming ||
      isThinking ||
      isSpeaking ||
      Boolean(activeToolLabel) ||
      Boolean(partialUserText) ||
      subtitleHovered ||
      subtitleSwiping ||
      Boolean(subtitleExitDir)
    ) {
      return
    }
    const timer = window.setTimeout(() => {
      dismissSubtitleCard('fade')
    }, 6500)
    return () => window.clearTimeout(timer)
  }, [
    activeToolLabel,
    dismissSubtitleCard,
    isSpeaking,
    isThinking,
    lastAssistantTurn?.id,
    lastAssistantTurn?.streaming,
    partialUserText,
    showSubtitleCard,
    subtitleExitDir,
    subtitleHovered,
    subtitleReply,
    subtitleSwiping,
  ])

  useEffect(() => {
    return () => {
      if (subtitleExitTimerRef.current !== null) window.clearTimeout(subtitleExitTimerRef.current)
      if (subtitleWheelRef.current.resetTimer !== null) {
        window.clearTimeout(subtitleWheelRef.current.resetTimer)
      }
    }
  }, [])

  const hasAboveSheet =
    menuOpen ||
    chatExpanded ||
    showSubtitleCard ||
    Boolean(topConfirm) ||
    pendingImages.length > 0
  const isInputMode = keyboardMode || chatExpanded || pendingImages.length > 0
  const dockVisible =
    hovered ||
    isInputMode ||
    menuOpen ||
    isVoiceBusy ||
    Boolean(topConfirm) ||
    Boolean(whisper)

  // Synchronize exact visible interactive hit rects & tight window bounds to native Rust so
  // empty space above/beside the floating pet & cards is ALWAYS 100% OS click-through.
  const syncPetLayout = useCallback(() => {
    if (!inTauri || typeof window === 'undefined') return
    const rects: Array<{
      x: number
      y: number
      width: number
      height: number
      kind: 'pill' | 'subtitle' | 'sheet'
    }> = []

    const targetPillW = isInputMode ? 380 : dockVisible ? 184 : 44
    const pillEl = pillRef.current
    if (pillEl) {
      const r = pillEl.getBoundingClientRect()
      if (r.width > 0.5 && r.height > 0.5) {
        // Use the target width immediately on hover-expand (so sweeping onto newly revealed icons
        // never hits a click-through gap mid-animation) and on idle-collapse (so space left of the
        // avatar becomes click-through immediately).
        const effW = targetPillW
        const effX = wingSide === 'left' ? r.right - effW : r.left
        rects.push({
          x: Math.round(effX),
          y: Math.round(r.top),
          width: Math.round(effW),
          height: Math.round(r.height),
          kind: 'pill',
        })
      }
    }

    const pushElement = (el: HTMLDivElement | null, kind: 'subtitle' | 'sheet') => {
      if (!el) return
      const r = el.getBoundingClientRect()
      if (r.width > 0.5 && r.height > 0.5) {
        rects.push({
          x: Math.round(r.left),
          y: Math.round(r.top),
          width: Math.round(r.width),
          height: Math.round(r.height),
          kind,
        })
      }
    }

    if (menuOpen) {
      pushElement(menuCardRef.current, 'sheet')
    } else {
      if (topConfirm) pushElement(confirmCardRef.current, 'sheet')
      if (chatExpanded) pushElement(chatCardRef.current, 'sheet')
      if (showSubtitleCard && !subtitleExitDir) pushElement(subtitleCardRef.current, 'subtitle')
      if (pendingImages.length > 0) pushElement(attachmentCardRef.current, 'sheet')
    }

    const sheetHeight = hasAboveSheet
      ? Math.ceil(
          sheetColumnRef.current?.offsetHeight ||
            sheetColumnRef.current?.getBoundingClientRect().height ||
            0,
        )
      : 0
    const desiredWidth = isInputMode || hasAboveSheet ? 436 : 240
    const desiredHeight = hasAboveSheet
      ? Math.min(496, Math.max(112, sheetHeight + 8 + 44 + 48))
      : 112
    const viewportWidth = Math.max(1, window.innerWidth)
    const viewportHeight = Math.max(1, window.innerHeight)

    const key = [
      desiredWidth,
      desiredHeight,
      viewportWidth,
      viewportHeight,
      ...rects.map((r) => `${r.kind}:${r.x},${r.y},${r.width},${r.height}`),
    ].join('|')
    if (key === lastLayoutSyncKeyRef.current) return
    lastLayoutSyncKeyRef.current = key

    void invokePetTauri('desktop_pet_sync_layout', {
      layout: {
        desired_width: desiredWidth,
        desired_height: desiredHeight,
        viewport_width: viewportWidth,
        viewport_height: viewportHeight,
        rects,
      },
    }).catch(() => {})
  }, [
    chatExpanded,
    dockVisible,
    hasAboveSheet,
    inTauri,
    isInputMode,
    menuOpen,
    pendingImages.length,
    showSubtitleCard,
    subtitleExitDir,
    topConfirm,
    wingSide,
  ])

  useEffect(() => {
    if (!inTauri) return
    const raf1 = window.requestAnimationFrame(() => syncPetLayout())
    const t1 = window.setTimeout(() => syncPetLayout(), 90)
    const t2 = window.setTimeout(() => syncPetLayout(), 280)
    return () => {
      window.cancelAnimationFrame(raf1)
      window.clearTimeout(t1)
      window.clearTimeout(t2)
    }
  }, [
    inTauri,
    syncPetLayout,
    subtitleReply,
    subtitleUser,
    whisper,
    activeToolLabel,
    transcript.length,
  ])

  useEffect(() => {
    if (!inTauri || typeof window === 'undefined') return
    const onResize = () => syncPetLayout()
    window.addEventListener('resize', onResize)
    let ro: ResizeObserver | null = null
    if (typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(() => syncPetLayout())
      if (pillRef.current) ro.observe(pillRef.current)
      if (sheetColumnRef.current) ro.observe(sheetColumnRef.current)
    }
    return () => {
      window.removeEventListener('resize', onResize)
      ro?.disconnect()
    }
  }, [inTauri, hasAboveSheet, syncPetLayout])

  // Apple / Raycast Neutral Frosted Glass Tokens (rich solid-frosted opacity prevents unblurred OS bleed-through!)
  const surfaceClass = isDark
    ? 'border border-white/[0.13] bg-[#16161A]/[0.96] text-zinc-100 shadow-[0_6px_18px_rgba(0,0,0,0.42),0_1px_3px_rgba(0,0,0,0.28),inset_0_1px_0_rgba(255,255,255,0.09)] backdrop-blur-2xl backdrop-saturate-150'
    : 'border border-slate-900/[0.09] bg-white/[0.97] text-zinc-900 shadow-[0_4px_16px_rgba(15,23,42,0.11),0_1px_3px_rgba(15,23,42,0.06),inset_0_1px_0_rgba(255,255,255,0.98)] backdrop-blur-2xl backdrop-saturate-150'
  const cardSurfaceClass = isDark
    ? 'border border-white/[0.13] bg-[#16161A]/[0.96] text-zinc-100 shadow-[0_10px_24px_rgba(0,0,0,0.46),0_2px_6px_rgba(0,0,0,0.26),inset_0_1px_0_rgba(255,255,255,0.08)] backdrop-blur-2xl backdrop-saturate-150'
    : 'border border-slate-900/[0.09] bg-white/[0.97] text-zinc-900 shadow-[0_8px_22px_rgba(15,23,42,0.12),0_2px_5px_rgba(15,23,42,0.06),inset_0_1px_0_rgba(255,255,255,0.98)] backdrop-blur-2xl backdrop-saturate-150'
  const sheetOriginClass = wingSide === 'left' ? 'origin-bottom-right' : 'origin-bottom-left'
  const canSubmit = Boolean(textDraft.trim()) || pendingImages.length > 0
  const dividerClass = isDark ? 'bg-white/[0.10]' : 'bg-zinc-900/[0.09]'
  const mutedTextClass = isDark ? 'text-zinc-400' : 'text-zinc-500'
  const subtleTileClass = isDark
    ? 'border border-white/[0.07] bg-white/[0.045] text-zinc-200 hover:bg-white/[0.09] hover:text-white'
    : 'border border-zinc-900/[0.06] bg-zinc-900/[0.03] text-zinc-700 hover:bg-zinc-900/[0.065] hover:text-zinc-950'
  const ghostIconClass = isDark
    ? 'text-zinc-400 hover:bg-white/[0.09] hover:text-zinc-50'
    : 'text-zinc-500 hover:bg-zinc-900/[0.06] hover:text-zinc-900'
  const ghostIconActiveClass = isDark
    ? 'bg-white/[0.12] text-white'
    : 'bg-zinc-900/[0.08] text-zinc-950'
  const tooltipClass = isDark
    ? 'border border-white/[0.12] bg-zinc-800/95 text-zinc-100 shadow-[0_4px_12px_rgba(0,0,0,0.36)]'
    : 'border border-zinc-900/[0.08] bg-zinc-900/92 text-zinc-50 shadow-[0_4px_12px_rgba(15,23,42,0.16)]'
  const medallionDiscClass = isDark
    ? 'border border-white/[0.12] bg-gradient-to-b from-zinc-700/90 to-zinc-800/95'
    : 'border border-zinc-900/[0.08] bg-gradient-to-b from-zinc-100 to-zinc-200/90'
  const dotRingClass = isDark ? 'ring-zinc-900' : 'ring-white'

  const voiceIconBtnClass = (() => {
    if (isSpeaking) {
      return isDark
        ? 'bg-teal-500/20 text-teal-300 hover:bg-teal-500/30'
        : 'bg-teal-500/12 text-teal-700 hover:bg-teal-500/20'
    }
    if (isThinking) {
      return isDark
        ? 'bg-indigo-500/20 text-indigo-300 hover:bg-indigo-500/30'
        : 'bg-indigo-500/12 text-indigo-700 hover:bg-indigo-500/20'
    }
    if (micActive) {
      return isDark
        ? 'bg-rose-500/22 text-rose-300 hover:bg-rose-500/32'
        : 'bg-rose-500/12 text-rose-600 hover:bg-rose-500/20'
    }
    return ghostIconClass
  })()

  return (
    <div
      className={`relative flex h-screen w-screen items-end overflow-hidden bg-transparent select-none ${
        wingSide === 'left' ? 'justify-end' : 'justify-start'
      }`}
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
      {/* Apple / Dynamic Island Spring Motion Keyframes */}
      <style>{`
        @keyframes astmoraPetSheetIn {
          0% { opacity: 0; transform: translateY(10px) scale(0.96); }
          100% { opacity: 1; transform: translateY(0) scale(1); }
        }
        @keyframes astmoraPetMsgIn {
          0% { opacity: 0; transform: translateY(6px) scale(0.97); }
          100% { opacity: 1; transform: translateY(0) scale(1); }
        }
        @keyframes astmoraPetThumbIn {
          0% { opacity: 0; transform: scale(0.86); }
          100% { opacity: 1; transform: scale(1); }
        }
        @keyframes astmoraPetTooltipIn {
          0% { opacity: 0; transform: translateY(4px) scale(0.96); }
          100% { opacity: 1; transform: translateY(0) scale(1); }
        }
        @keyframes astmoraPetBarReveal {
          0% { opacity: 0; transform: translateX(6px); }
          100% { opacity: 1; transform: translateX(0); }
        }
        .pet-sheet-in { animation: astmoraPetSheetIn 240ms cubic-bezier(0.22, 1, 0.36, 1) both; }
        .pet-msg-in { animation: astmoraPetMsgIn 200ms cubic-bezier(0.22, 1, 0.36, 1) both; }
        .pet-thumb-in { animation: astmoraPetThumbIn 220ms cubic-bezier(0.34, 1.56, 0.64, 1) both; }
        .pet-tooltip-in { animation: astmoraPetTooltipIn 150ms cubic-bezier(0.22, 1, 0.36, 1) both; }
        .pet-bar-reveal { animation: astmoraPetBarReveal 210ms cubic-bezier(0.22, 1, 0.36, 1) both; }
        @media (prefers-reduced-motion: reduce) {
          .pet-sheet-in, .pet-msg-in, .pet-thumb-in, .pet-tooltip-in, .pet-bar-reveal {
            animation: none !important;
          }
        }
      `}</style>

      {/* Generous 24px shadow-safe perimeter guarantees ZERO clipped gray rectangles on white wallpapers */}
      <div
        className={`flex flex-col gap-2 ${
          wingSide === 'left' ? 'items-end' : 'items-start'
        } ${inTauri ? 'relative px-6 pb-6 pt-5' : 'fixed right-6 bottom-6 z-20 p-4'}`}
        style={
          inTauri
            ? undefined
            : { transform: `translate(${browserOffset.x}px, ${browserOffset.y}px)` }
        }
      >
        {/* Above-Capsule Floating Sheets — exact 380px width matches the 380px Command Pill flush! */}
        {hasAboveSheet && (
          <div ref={sheetColumnRef} className="flex w-[380px] flex-col gap-2">
            {menuOpen ? (
              <div
                ref={menuCardRef}
                onClick={(e) => e.stopPropagation()}
                onContextMenu={(e) => e.preventDefault()}
                className={`pet-sheet-in flex w-[304px] flex-col gap-2.5 rounded-[20px] p-3 ${sheetOriginClass} ${cardSurfaceClass} ${
                  wingSide === 'left' ? 'self-end' : 'self-start'
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex min-w-0 items-center gap-2">
                    <span className={`size-2 shrink-0 rounded-full ${statusDotClass}`} />
                    <div className="min-w-0">
                      <div className="truncate text-[12.5px] font-semibold">
                        {robotProfile.label}
                      </div>
                      <div className={`truncate text-[10.5px] ${mutedTextClass}`}>
                        {modeMeta.label} · 音色 {robotProfile.tts_voice}
                      </div>
                    </div>
                  </div>
                  <button
                    type="button"
                    aria-label="关闭面板"
                    onClick={() => setMenuOpen(false)}
                    className={`flex size-6 shrink-0 cursor-pointer items-center justify-center rounded-full transition-colors ${ghostIconClass}`}
                  >
                    <X className="size-3.5" />
                  </button>
                </div>

                {/* Dual-Screen Mode Switch (Clean iOS Segmented Control) */}
                <div
                  className={`grid grid-cols-2 gap-1 rounded-[12px] p-1 ${
                    isDark ? 'bg-black/35' : 'bg-zinc-900/[0.05]'
                  }`}
                >
                  {DUAL_SCREEN_MODES.map((m) => {
                    const selected = activeMode === m.id
                    return (
                      <button
                        key={m.id}
                        type="button"
                        onClick={() => void handleSetMode(m.id)}
                        className={`flex cursor-pointer items-center justify-center gap-1.5 rounded-[9px] py-1.5 text-[11px] font-medium transition-all ${
                          selected
                            ? isDark
                              ? 'bg-zinc-800 text-white shadow-[0_1px_3px_rgba(0,0,0,0.35)]'
                              : 'bg-white text-zinc-950 shadow-[0_1px_3px_rgba(15,23,42,0.10)]'
                            : `${mutedTextClass} hover:opacity-90`
                        }`}
                      >
                        <span
                          className={`size-1.5 rounded-full ${
                            selected
                              ? m.id === 'drive'
                                ? 'bg-emerald-500'
                                : 'bg-sky-500'
                              : isDark
                                ? 'bg-zinc-600'
                                : 'bg-zinc-300'
                          }`}
                        />
                        <span>{m.label}</span>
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
                    className={`flex cursor-pointer items-center gap-2 rounded-[11px] px-2.5 py-2 text-[11.5px] font-medium transition-colors ${subtleTileClass}`}
                  >
                    <LayoutGrid className={`size-3.5 ${mutedTextClass}`} />
                    <span>打开工作台</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setMenuOpen(false)
                      setChatExpanded(true)
                      setKeyboardMode(true)
                    }}
                    className={`flex cursor-pointer items-center gap-2 rounded-[11px] px-2.5 py-2 text-[11.5px] font-medium transition-colors ${subtleTileClass}`}
                  >
                    <MessageSquare className={`size-3.5 ${mutedTextClass}`} />
                    <span>展开对话</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => void handleScreenshot()}
                    className={`flex cursor-pointer items-center gap-2 rounded-[11px] px-2.5 py-2 text-[11.5px] font-medium transition-colors ${subtleTileClass}`}
                  >
                    <Crop className={`size-3.5 ${mutedTextClass}`} />
                    <span>区域截图</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setMenuOpen(false)
                      void invokePetAction('toggle_pip')
                    }}
                    className={`flex cursor-pointer items-center gap-2 rounded-[11px] px-2.5 py-2 text-[11.5px] font-medium transition-colors ${subtleTileClass}`}
                  >
                    <Monitor className={`size-3.5 ${mutedTextClass}`} />
                    <span>屏幕小窗</span>
                  </button>
                </div>

                {/* Companion Preferences */}
                <div className="grid grid-cols-2 gap-1.5">
                  <button
                    type="button"
                    onClick={handleToggleTts}
                    className={`flex cursor-pointer items-center justify-between rounded-[10px] px-2.5 py-1.5 text-[11px] transition-colors ${subtleTileClass}`}
                  >
                    <span className="flex items-center gap-1.5">
                      {ttsEnabled ? (
                        <Volume2 className="size-3 text-emerald-500" />
                      ) : (
                        <VolumeX className={`size-3 ${mutedTextClass}`} />
                      )}
                      <span>语音播报</span>
                    </span>
                    <span className={`font-medium ${ttsEnabled ? '' : mutedTextClass}`}>
                      {ttsEnabled ? '开' : '关'}
                    </span>
                  </button>
                  <button
                    type="button"
                    onClick={handleToggleContinuous}
                    className={`flex cursor-pointer items-center justify-between rounded-[10px] px-2.5 py-1.5 text-[11px] transition-colors ${subtleTileClass}`}
                  >
                    <span className="flex items-center gap-1.5">
                      <InfinityIcon
                        className={`size-3 ${continuousMode ? 'text-emerald-500' : mutedTextClass}`}
                      />
                      <span>连续对话</span>
                    </span>
                    <span className={`font-medium ${continuousMode ? '' : mutedTextClass}`}>
                      {continuousMode ? '开' : '单轮'}
                    </span>
                  </button>
                  <button
                    type="button"
                    onClick={() => void handleTogglePersona()}
                    className={`flex cursor-pointer items-center justify-between rounded-[10px] px-2.5 py-1.5 text-[11px] transition-colors ${subtleTileClass}`}
                  >
                    <span className={mutedTextClass}>伴侣形象</span>
                    <span className="font-medium">{isGirl ? '小柠' : '小墨'}</span>
                  </button>
                  <button
                    type="button"
                    onClick={handleCycleAppearance}
                    className={`flex cursor-pointer items-center justify-between rounded-[10px] px-2.5 py-1.5 text-[11px] transition-colors ${subtleTileClass}`}
                  >
                    <span className={mutedTextClass}>外观主题</span>
                    <span className="font-medium">
                      {appearance === 'auto' ? '自动' : appearance === 'light' ? '浅色' : '深色'}
                    </span>
                  </button>
                </div>

                {/* Footer Controls */}
                <div
                  className={`grid grid-cols-4 gap-1 border-t pt-2 ${
                    isDark ? 'border-white/[0.08]' : 'border-zinc-900/[0.07]'
                  }`}
                >
                  <button
                    type="button"
                    onClick={() => void handleEmergencyStop()}
                    className={`flex cursor-pointer items-center justify-center gap-0.5 rounded-lg py-1.5 text-[11px] font-medium transition-colors ${
                      isDark
                        ? 'bg-rose-500/18 text-rose-300 hover:bg-rose-500/28'
                        : 'bg-rose-500/10 text-rose-600 hover:bg-rose-500/18'
                    }`}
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
                    className={`cursor-pointer rounded-lg py-1.5 text-[11px] transition-colors ${ghostIconClass}`}
                  >
                    {isSleeping ? '唤醒' : '休眠'}
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setMenuOpen(false)
                      void invokePetAction('hide')
                    }}
                    className={`cursor-pointer rounded-lg py-1.5 text-[11px] transition-colors ${ghostIconClass}`}
                  >
                    收起
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setMenuOpen(false)
                      void invokePetAction('quit')
                    }}
                    className={`cursor-pointer rounded-lg py-1.5 text-[11px] transition-colors ${ghostIconClass}`}
                  >
                    退出
                  </button>
                </div>
              </div>
            ) : (
              <>
                {/* High-Risk Inline Confirm Card */}
                {topConfirm && (
                  <div
                    ref={confirmCardRef}
                    className={`pet-sheet-in w-full rounded-[18px] border px-3.5 py-2.5 backdrop-blur-2xl ${sheetOriginClass} ${
                      isDark
                        ? 'border-amber-400/35 bg-[#1B1710]/[0.96] text-amber-50 shadow-[0_8px_20px_rgba(0,0,0,0.4)]'
                        : 'border-amber-500/35 bg-amber-50/[0.97] text-amber-950 shadow-[0_6px_18px_rgba(180,83,9,0.12)]'
                    }`}
                  >
                    <div className="flex items-center gap-1.5 text-[11.5px] font-medium">
                      <ShieldAlert className="size-3.5 shrink-0 text-amber-500" />
                      <span className="truncate">{topConfirm.summary}</span>
                    </div>
                    <div className="mt-2 grid grid-cols-2 gap-1.5">
                      <button
                        type="button"
                        onClick={() => void handleConfirm(topConfirm.confirm_id, true)}
                        className="cursor-pointer rounded-lg bg-amber-500 py-1 text-[11px] font-semibold text-white transition-all hover:bg-amber-400 active:scale-[0.97]"
                      >
                        批准执行
                      </button>
                      <button
                        type="button"
                        onClick={() => void handleConfirm(topConfirm.confirm_id, false)}
                        className={`cursor-pointer rounded-lg py-1 text-[11px] transition-all active:scale-[0.97] ${subtleTileClass}`}
                      >
                        拒绝
                      </button>
                    </div>
                  </div>
                )}

                {/* Above-Capsule Multi-Turn Conversation Stream (exact 380px flush alignment!) */}
                {chatExpanded && (
                  <div
                    ref={chatCardRef}
                    className={`pet-sheet-in flex w-full flex-col rounded-[20px] transition-[height] duration-200 ${
                      pendingImages.length > 0 ? 'h-[246px]' : 'h-[288px]'
                    } ${sheetOriginClass} ${cardSurfaceClass}`}
                  >
                    <div
                      className={`flex items-center justify-between border-b px-3.5 py-2.5 ${
                        isDark ? 'border-white/[0.08]' : 'border-zinc-900/[0.07]'
                      }`}
                    >
                      <span className={`text-[11.5px] font-semibold ${mutedTextClass}`}>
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
                            className={`flex size-6 cursor-pointer items-center justify-center rounded-full transition-all hover:scale-105 active:scale-90 ${ghostIconClass}`}
                          >
                            <Trash2 className="size-3.5" />
                          </button>
                        )}
                        <button
                          type="button"
                          aria-label="收起对话"
                          onClick={() => {
                            if (lastAssistantTurn?.id) setDismissedReplyId(lastAssistantTurn.id)
                            setChatExpanded(false)
                            setKeyboardMode(false)
                          }}
                          className={`flex size-6 cursor-pointer items-center justify-center rounded-full transition-all hover:scale-105 active:scale-90 ${ghostIconClass}`}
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
                        <p className={`py-8 text-center text-[12px] ${mutedTextClass}`}>
                          输入文字、截图或点击语音，即可与{isGirl ? '小柠' : '小墨'}对话
                        </p>
                      ) : (
                        transcript.map((item) => (
                          <div
                            key={item.id}
                            className={`pet-msg-in flex ${item.role === 'user' ? 'justify-end' : 'justify-start'}`}
                          >
                            <div
                              className={`flex max-w-[86%] flex-col gap-1.5 rounded-2xl px-3 py-2 ${
                                item.role === 'user'
                                  ? isDark
                                    ? 'bg-zinc-100 text-zinc-950'
                                    : 'bg-zinc-900 text-white'
                                  : isDark
                                    ? 'bg-white/[0.08] text-zinc-100'
                                    : 'bg-zinc-100 text-zinc-900'
                              }`}
                            >
                              {item.images && item.images.length > 0 && (
                                <div
                                  className={`grid gap-1.5 ${
                                    item.images.length > 1 ? 'grid-cols-2' : 'grid-cols-1'
                                  }`}
                                >
                                  {item.images.map((img) => (
                                    <img
                                      key={img.id}
                                      src={`data:${img.mimeType};base64,${img.dataBase64}`}
                                      alt={img.fileName || '截图'}
                                      className="max-h-36 w-full rounded-xl object-cover ring-1 ring-black/10"
                                    />
                                  ))}
                                </div>
                              )}
                              {item.text && <span>{item.text}</span>}
                            </div>
                          </div>
                        ))
                      )}
                      {partialUserText && (
                        <div className="pet-msg-in flex justify-end">
                          <div
                            className={`max-w-[86%] rounded-2xl px-3 py-1.5 text-[12px] ${
                              isDark ? 'bg-white/[0.08] text-zinc-300' : 'bg-zinc-100 text-zinc-600'
                            }`}
                          >
                            {partialUserText}…
                          </div>
                        </div>
                      )}
                    </div>
                  </div>
                )}

                {/* Above-Capsule Compact Speech Card (auto-dismisses after 6.5s + left/right swipe to dismiss!) */}
                {showSubtitleCard && (
                  <div
                    ref={subtitleCardRef}
                    role="button"
                    tabIndex={0}
                    onMouseEnter={() => setSubtitleHovered(true)}
                    onMouseLeave={() => setSubtitleHovered(false)}
                    onPointerDown={(e) => {
                      if (e.button !== 0 || subtitleExitDir) return
                      if ((e.target as HTMLElement).closest('button')) return
                      try {
                        e.currentTarget.setPointerCapture(e.pointerId)
                      } catch {
                        // ignore pointer capture failure
                      }
                      subtitleDragRef.current = {
                        pointerId: e.pointerId,
                        startX: e.clientX,
                        startY: e.clientY,
                        startTime: Date.now(),
                        moved: false,
                        lastDx: 0,
                      }
                      setSubtitleSwiping(true)
                    }}
                    onPointerMove={(e) => {
                      const drag = subtitleDragRef.current
                      if (!drag || drag.pointerId !== e.pointerId) return
                      const dx = e.clientX - drag.startX
                      const dy = e.clientY - drag.startY
                      if (!drag.moved && Math.abs(dx) > 6 && Math.abs(dx) >= Math.abs(dy) * 0.7) {
                        drag.moved = true
                      }
                      if (drag.moved) {
                        drag.lastDx = dx
                        setSubtitleSwipeX(dx)
                      }
                    }}
                    onPointerUp={(e) => {
                      const drag = subtitleDragRef.current
                      if (!drag || drag.pointerId !== e.pointerId) return
                      subtitleDragRef.current = null
                      try {
                        if (e.currentTarget.hasPointerCapture(e.pointerId)) {
                          e.currentTarget.releasePointerCapture(e.pointerId)
                        }
                      } catch {
                        // ignore
                      }
                      const dx = e.clientX - drag.startX
                      const dt = Math.max(1, Date.now() - drag.startTime)
                      const vx = Math.abs(dx) / dt
                      if (drag.moved && (Math.abs(dx) >= 56 || (Math.abs(dx) >= 22 && vx >= 0.42))) {
                        dismissSubtitleCard(dx < 0 ? 'left' : 'right')
                        return
                      }
                      setSubtitleSwiping(false)
                      setSubtitleSwipeX(0)
                      if (!drag.moved) {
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
                          dismissSubtitleCard('fade')
                        }
                      }
                    }}
                    onPointerCancel={() => {
                      subtitleDragRef.current = null
                      setSubtitleSwiping(false)
                      setSubtitleSwipeX(0)
                    }}
                    onWheel={(e) => {
                      if (subtitleExitDir) return
                      if (Math.abs(e.deltaX) <= Math.abs(e.deltaY) || Math.abs(e.deltaX) < 2) {
                        return
                      }
                      e.preventDefault()
                      const w = subtitleWheelRef.current
                      w.acc = Math.max(-180, Math.min(180, w.acc - e.deltaX * 0.85))
                      setSubtitleSwipeX(w.acc)
                      if (w.resetTimer !== null) window.clearTimeout(w.resetTimer)
                      if (Math.abs(w.acc) >= 58) {
                        const dir = w.acc < 0 ? 'left' : 'right'
                        w.acc = 0
                        w.resetTimer = null
                        dismissSubtitleCard(dir)
                        return
                      }
                      w.resetTimer = window.setTimeout(() => {
                        w.acc = 0
                        w.resetTimer = null
                        setSubtitleSwipeX(0)
                      }, 170)
                    }}
                    style={{
                      transform:
                        subtitleExitDir === 'fade'
                          ? 'translateY(6px) scale(0.97)'
                          : subtitleSwipeX !== 0
                            ? `translateX(${subtitleSwipeX.toFixed(1)}px) rotate(${(subtitleSwipeX * 0.015).toFixed(2)}deg)`
                            : undefined,
                      opacity:
                        subtitleExitDir !== null
                          ? 0
                          : subtitleSwipeX !== 0
                            ? Math.max(0.15, 1 - Math.abs(subtitleSwipeX) / 165)
                            : undefined,
                      transition: subtitleSwiping
                        ? 'none'
                        : 'transform 220ms cubic-bezier(0.22, 1, 0.36, 1), opacity 200ms ease-out',
                    }}
                    className={`pet-sheet-in group relative flex w-full cursor-grab flex-col items-start gap-1 rounded-[18px] px-4 py-3 pr-8 text-left touch-pan-y select-none active:cursor-grabbing ${sheetOriginClass} ${cardSurfaceClass}`}
                  >
                    <button
                      type="button"
                      aria-label="收起提示卡片"
                      onClick={(e) => {
                        e.stopPropagation()
                        dismissSubtitleCard('fade')
                      }}
                      className={`absolute top-2.5 right-2.5 flex size-5 cursor-pointer items-center justify-center rounded-full opacity-0 transition-all duration-150 group-hover:opacity-100 hover:scale-105 active:scale-90 ${ghostIconClass}`}
                    >
                      <X className="size-3" />
                    </button>

                    {activeToolLabel ? (
                      <span className={`text-[11.5px] font-medium ${mutedTextClass}`}>
                        ⚙ {activeToolLabel}
                      </span>
                    ) : subtitleUser ? (
                      <span className={`line-clamp-1 w-full text-[12px] ${mutedTextClass}`}>
                        {subtitleUser}
                      </span>
                    ) : null}

                    {whisper && !subtitleReply ? (
                      <span className="line-clamp-3 w-full text-[13.5px] font-medium leading-relaxed">
                        {whisper}
                      </span>
                    ) : subtitleReply ? (
                      <span className="line-clamp-4 w-full text-[13.5px] font-medium leading-relaxed">
                        {subtitleReply}
                      </span>
                    ) : isThinking ? (
                      <span className={`text-[13px] font-medium ${mutedTextClass}`}>正在思考…</span>
                    ) : null}

                    {whisper && subtitleReply && (
                      <span className={`line-clamp-1 w-full text-[11px] ${mutedTextClass}`}>
                        {whisper}
                      </span>
                    )}
                    {pendingNoticeOpen ? (
                      <span className={`mt-0.5 text-[10.5px] font-medium ${mutedTextClass}`}>
                        轻点查看详情 ↗ · 左右滑收起
                      </span>
                    ) : transcript.length >= 1 ? (
                      <span className={`mt-0.5 text-[10.5px] font-medium ${mutedTextClass}`}>
                        轻点展开完整对话 ↗ · 左右滑收起
                      </span>
                    ) : null}
                  </div>
                )}

                {/* Aligned 380px Screenshot Attachment Preview Tray (appears immediately after capture/paste!) */}
                {pendingImages.length > 0 && (
                  <div
                    ref={attachmentCardRef}
                    className={`pet-sheet-in flex w-full items-center gap-2.5 rounded-[16px] px-2.5 py-2 ${sheetOriginClass} ${cardSurfaceClass}`}
                  >
                    <div className="flex min-w-0 flex-1 items-center gap-2 overflow-x-auto">
                      {pendingImages.map((img) => (
                        <div
                          key={img.id}
                          className="pet-thumb-in group relative h-12 w-[74px] shrink-0 overflow-hidden rounded-[10px] ring-1 ring-black/10 dark:ring-white/15"
                        >
                          <img
                            src={`data:${img.mimeType};base64,${img.dataBase64}`}
                            alt={img.fileName || '截图'}
                            className="h-full w-full object-cover"
                          />
                          <button
                            type="button"
                            aria-label="移除截图"
                            onClick={() =>
                              setPendingImages((prev) => prev.filter((item) => item.id !== img.id))
                            }
                            className="absolute top-1 right-1 flex size-4 cursor-pointer items-center justify-center rounded-full bg-black/70 text-white opacity-90 transition-transform hover:scale-110 hover:bg-black"
                          >
                            <X className="size-2.5" />
                          </button>
                        </div>
                      ))}
                      <div className="min-w-0 flex-1 pl-0.5">
                        <div className="truncate text-[11.5px] font-medium">
                          已附带 {pendingImages.length} 张截图
                        </div>
                        <div className={`truncate text-[10.5px] ${mutedTextClass}`}>
                          输入说明或直接回车发送给{isGirl ? '小柠' : '小墨'}
                        </div>
                      </div>
                    </div>
                  </div>
                )}
              </>
            )}
          </div>
        )}

        {/* Raycast / Apple Minimal Companion Pill (44px tall; smooth continuous spring width morph!) */}
        <div className="relative flex items-center">
          {/* Neutral Micro Tooltip (outside overflow-hidden so never clipped) */}
          {dockVisible && hoverHint && !menuOpen && !chatExpanded && !showSubtitleCard && pendingImages.length === 0 && (
            <div
              className={`pet-tooltip-in pointer-events-none absolute -top-8 rounded-full px-2.5 py-0.5 text-[10.5px] font-medium whitespace-nowrap ${tooltipClass} ${
                wingSide === 'left' ? 'right-12' : 'left-12'
              }`}
            >
              {hoverHint}
            </div>
          )}

          <div
            ref={pillRef}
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
                leaveTimerRef.current = null
                setHovered(false)
              }, 360)
            }}
            className={`relative flex h-[44px] items-center overflow-hidden rounded-full transition-[width,background-color,border-color,box-shadow] duration-[280ms] ease-[cubic-bezier(0.22,1,0.36,1)] ${
              wingSide === 'left' ? 'flex-row justify-end' : 'flex-row-reverse justify-end'
            } ${
              isInputMode ? 'w-[380px] px-1' : dockVisible ? 'w-[184px] px-1' : 'w-[44px] p-1'
            } ${surfaceClass}`}
          >
            {/* State 3 — Pure 380px Command Pill (exact width flush with above sheets!) */}
            {isInputMode ? (
              <div
                className={`pet-bar-reveal flex h-full min-w-0 flex-1 items-center ${
                  wingSide === 'left' ? 'flex-row pl-0.5' : 'flex-row-reverse pr-0.5'
                }`}
              >
                <form
                  onSubmit={(e) => {
                    e.preventDefault()
                    handleSubmitText()
                  }}
                  className="flex h-full min-w-0 flex-1 items-center gap-1"
                >
                  <button
                    type="button"
                    aria-label="收起文字对话"
                    onClick={() => {
                      if (lastAssistantTurn?.id) setDismissedReplyId(lastAssistantTurn.id)
                      setKeyboardMode(false)
                      setChatExpanded(false)
                      setPendingImages([])
                    }}
                    className={`flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-full transition-all duration-150 hover:scale-[1.06] active:scale-[0.92] ${ghostIconClass}`}
                  >
                    <X className="size-3.5" />
                  </button>

                  <input
                    ref={textInputRef}
                    type="text"
                    value={textDraft}
                    onChange={(e) => setTextDraft(e.target.value)}
                    onPaste={handlePasteInInput}
                    onKeyDown={(e) => {
                      if (inTauri && isPasteShortcutKeyDown(e)) {
                        const pressedAt = Date.now()
                        window.setTimeout(() => { if (lastPetPasteAtRef.current < pressedAt) tryPetClipboardImage() }, 70)
                      }
                      if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                        e.preventDefault()
                        handleSubmitText()
                      } else if (e.key === 'Escape') {
                        e.preventDefault()
                        if (latestAssistantIdRef.current) {
                          setDismissedReplyId(latestAssistantIdRef.current)
                        }
                        setKeyboardMode(false)
                        setChatExpanded(false)
                      }
                    }}
                    placeholder={
                      pendingImages.length > 0
                        ? `说说截图想让${isGirl ? '小柠' : '小墨'}做什么…`
                        : `问${isGirl ? '小柠' : '小墨'}任何事…`
                    }
                    className={`min-w-0 flex-1 bg-transparent px-0.5 text-[13px] outline-none ${
                      isDark
                        ? 'text-zinc-50 placeholder-zinc-500'
                        : 'text-zinc-900 placeholder-zinc-400'
                    }`}
                  />

                  <button
                    type="button"
                    aria-label="区域截图"
                    disabled={screenshotBusy}
                    onClick={() => void handleScreenshot()}
                    onMouseEnter={() => setHoverHint('截一张图附带提问')}
                    onMouseLeave={() => setHoverHint('')}
                    className={`flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-full transition-all duration-150 hover:scale-[1.06] active:scale-[0.92] disabled:opacity-40 ${ghostIconClass}`}
                  >
                    <Crop className="size-3.5" />
                  </button>

                  <button
                    type="submit"
                    aria-label="发送"
                    disabled={!canSubmit}
                    className={`flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-full transition-all duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] ${
                      canSubmit
                        ? isDark
                          ? 'scale-100 bg-zinc-50 text-zinc-950 hover:scale-[1.06] hover:bg-white active:scale-[0.92]'
                          : 'scale-100 bg-zinc-900 text-white hover:scale-[1.06] hover:bg-zinc-800 active:scale-[0.92]'
                        : isDark
                          ? 'scale-95 bg-white/[0.07] text-zinc-600'
                          : 'scale-95 bg-zinc-900/[0.06] text-zinc-400'
                    }`}
                  >
                    <ArrowUp className="size-3.5" />
                  </button>
                </form>

                <span className={`mx-1.5 h-4 w-px shrink-0 ${dividerClass}`} />

                <button
                  type="button"
                  aria-label={isSpeaking ? '打断播报' : micActive ? '停止聆听' : '开启语音对话'}
                  onClick={toggleVoice}
                  onMouseEnter={() =>
                    setHoverHint(
                      isSpeaking
                        ? '打断播报'
                        : micActive
                          ? '结束对话'
                          : continuousMode
                            ? '连续语音对话'
                            : '语音对话',
                    )
                  }
                  onMouseLeave={() => setHoverHint('')}
                  className={`flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-full transition-all duration-150 hover:scale-[1.06] active:scale-[0.92] ${
                    wingSide === 'left' ? 'mr-1' : 'ml-1'
                  } ${voiceIconBtnClass}`}
                >
                  {isSpeaking ? (
                    <Volume2 className="size-3.5 animate-pulse" />
                  ) : micActive ? (
                    <Square className="size-2.5 fill-current" />
                  ) : (
                    <Mic className="size-3.5" />
                  )}
                </button>
              </div>
            ) : dockVisible ? (
              /* State 2 — Ultra-Clean Minimal Hover Bar (only 4 uniform monochrome ghost icons!) */
              <div
                className={`pet-bar-reveal flex h-full items-center gap-0.5 ${
                  wingSide === 'left' ? 'flex-row pl-1.5 pr-0.5' : 'flex-row-reverse pl-0.5 pr-1.5'
                }`}
              >
                <button
                  type="button"
                  aria-label="更多设置"
                  onClick={() => setMenuOpen((prev) => !prev)}
                  onMouseEnter={() => setHoverHint('更多与模式切换')}
                  onMouseLeave={() => setHoverHint('')}
                  className={`flex size-7 cursor-pointer items-center justify-center rounded-full transition-all duration-150 hover:scale-[1.06] active:scale-[0.92] ${
                    menuOpen ? ghostIconActiveClass : ghostIconClass
                  }`}
                >
                  <Ellipsis className="size-4" />
                </button>

                <button
                  type="button"
                  aria-label="区域截图"
                  disabled={screenshotBusy}
                  onClick={() => void handleScreenshot()}
                  onMouseEnter={() => setHoverHint('区域截图')}
                  onMouseLeave={() => setHoverHint('')}
                  className={`flex size-7 cursor-pointer items-center justify-center rounded-full transition-all duration-150 hover:scale-[1.06] active:scale-[0.92] disabled:opacity-40 ${ghostIconClass}`}
                >
                  <Crop className="size-3.5" />
                </button>

                <button
                  type="button"
                  aria-label="文字对话"
                  onClick={() => {
                    setMenuOpen(false)
                    if (transcript.length > 0) setChatExpanded(true)
                    setKeyboardMode(true)
                  }}
                  onMouseEnter={() => setHoverHint('文字对话')}
                  onMouseLeave={() => setHoverHint('')}
                  className={`flex size-7 cursor-pointer items-center justify-center rounded-full transition-all duration-150 hover:scale-[1.06] active:scale-[0.92] ${ghostIconClass}`}
                >
                  <MessageSquare className="size-3.5" />
                </button>

                <button
                  type="button"
                  aria-label={isSpeaking ? '打断播报' : micActive ? '停止聆听' : '语音对话'}
                  onClick={toggleVoice}
                  onMouseEnter={() =>
                    setHoverHint(
                      isSpeaking
                        ? '打断播报'
                        : micActive
                          ? '结束对话'
                          : continuousMode
                            ? '连续语音对话'
                            : '语音对话',
                    )
                  }
                  onMouseLeave={() => setHoverHint('')}
                  className={`flex size-7 cursor-pointer items-center justify-center rounded-full transition-all duration-150 hover:scale-[1.06] active:scale-[0.92] ${voiceIconBtnClass}`}
                >
                  {isSpeaking ? (
                    <Volume2 className="size-3.5 animate-pulse" />
                  ) : micActive ? (
                    <Square className="size-2.5 fill-current" />
                  ) : (
                    <Mic className="size-3.5" />
                  )}
                </button>

                <span className={`mx-1 h-4 w-px shrink-0 ${dividerClass}`} />
              </div>
            ) : null}

            {/* Framed 36x36 Circular Avatar Medallion (cleanly contains full head & micro-dot inside capsule!) */}
            <div
              role="button"
              tabIndex={0}
              className="relative flex size-[36px] shrink-0 cursor-pointer items-center justify-center outline-none"
              onMouseEnter={() =>
                setHoverHint(`${isGirl ? '小柠' : '小墨'} · ${modeMeta.shortLabel} · ${statusTag}`)
              }
              onMouseLeave={() => setHoverHint('')}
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
              {/* Circular Studio Medallion Frame — keeps antenna & chin neatly enclosed */}
              <span
                className={`relative flex size-[36px] items-center justify-center overflow-hidden rounded-full transition-transform duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] hover:scale-[1.03] ${medallionDiscClass} ${
                  clicked ? 'scale-95' : ''
                }`}
              >
                <AstmoraRobotAvatar
                  mood={robotMood}
                  variant="head"
                  noBackdrop
                  gazeX={gaze.x}
                  gazeY={gaze.y}
                  level={voiceLevel}
                  hovered={false}
                  clicked={clicked}
                  size={30}
                />
              </span>

              {/* Subtle Acoustic / Alert Pulse Ring (ONLY when actively speaking/listening/confirming) */}
              {(isVoiceBusy || pendingConfirms.length > 0 || reaction === 'stop') && (
                <span
                  className={`pointer-events-none absolute -inset-[1px] animate-pulse rounded-full border ${
                    reaction === 'stop'
                      ? 'border-rose-500/70'
                      : pendingConfirms.length > 0
                        ? 'border-amber-500/70'
                        : isSpeaking
                          ? 'border-teal-500/65'
                          : isThinking
                            ? 'border-indigo-500/65'
                            : 'border-rose-500/65'
                  }`}
                />
              )}

              {/* Minimal Mode / Live Status Micro-Dot — neatly tucked inside the 44px capsule curve */}
              <span
                className={`pointer-events-none absolute right-[1px] bottom-[1px] size-[7px] rounded-full ring-[1.5px] ${dotRingClass} ${statusDotClass}`}
              />
            </div>
          </div>
        </div>
      </div>
    </div>
  )
}
