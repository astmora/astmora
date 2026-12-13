import { useCallback, useEffect, useRef, useState } from 'react'
import {
  AudioLines,
  Hand,
  Loader2,
  Mic,
  MicOff,
  PhoneOff,
  Send,
  Settings,
  Sparkles,
  Volume2,
  VolumeX,
  Wrench,
} from 'lucide-react'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from '@/components/ui/dialog'
import {
  fetchAudioStatus,
  fetchAudioVoices,
  HubVoiceSessionClient,
  type AudioServiceStatus,
  type VoiceInteractionMode,
  type VoiceOption,
  type VoiceSessionSnapshot,
} from '@/lib/voice-session'

const VOICE_STORAGE_KEY = 'astmora.voice.preferred-speaker'
const MODE_STORAGE_KEY = 'astmora.voice.preferred-mode'

function readStoredVoice(): string {
  try {
    return localStorage.getItem(VOICE_STORAGE_KEY)?.trim() || ''
  } catch {
    return ''
  }
}

function readStoredMode(): VoiceInteractionMode {
  try {
    const raw = localStorage.getItem(MODE_STORAGE_KEY)
    return raw === 'manual' ? 'manual' : 'handsfree'
  } catch {
    return 'handsfree'
  }
}

export type VoiceCallDialogProps = {
  open: boolean
  onOpenChange: (open: boolean) => void
  agentId: string
  agentName: string
  sessionId: string
  sessionTitle?: string
  onTurnCompleted?: () => void
  onOpenSettings?: () => void
}

const INITIAL_SNAPSHOT: VoiceSessionSnapshot = {
  connected: false,
  state: 'connecting',
  mode: 'handsfree',
  micActive: false,
  micMuted: false,
  micSupported: true,
  micNotice: '',
  ttsEnabled: true,
  voice: 'Vivian',
  userLevel: 0,
  assistantLevel: 0,
  partialUserText: '',
  activeToolLabel: '',
  transcript: [],
  error: '',
  asrConfigured: false,
  ttsConfigured: false,
  voiceprintEnabled: true,
  voiceprintNotice: '',
}

export function VoiceCallDialog({
  open,
  onOpenChange,
  agentId,
  agentName,
  sessionId,
  sessionTitle,
  onTurnCompleted,
  onOpenSettings,
}: VoiceCallDialogProps) {
  const clientRef = useRef<HubVoiceSessionClient | null>(null)
  const transcriptEndRef = useRef<HTMLDivElement | null>(null)
  const [snap, setSnap] = useState<VoiceSessionSnapshot>(INITIAL_SNAPSHOT)
  const [audioStatus, setAudioStatus] = useState<AudioServiceStatus | null>(null)
  const [voices, setVoices] = useState<VoiceOption[]>([])
  const [textDraft, setTextDraft] = useState('')
  const [spaceHolding, setSpaceHolding] = useState(false)

  const onTurnCompletedRef = useRef(onTurnCompleted)
  onTurnCompletedRef.current = onTurnCompleted

  // Load status & voices and start the WebSocket + Audio pipeline when opened
  useEffect(() => {
    if (!open) return
    let cancelled = false

    const storedVoice = readStoredVoice()
    const storedMode = readStoredMode()

    const boot = async () => {
      const [status, voiceRes] = await Promise.all([
        fetchAudioStatus(true).catch(() => null),
        fetchAudioVoices().catch(() => null),
      ])
      if (cancelled) return
      if (status) setAudioStatus(status)
      if (voiceRes) setVoices(voiceRes.voices)

      // Pick valid stored voice if present in current voice list, else use server default
      const voiceIds = new Set((voiceRes?.voices ?? []).map((v) => v.id))
      const initialVoice =
        storedVoice && (voiceIds.size === 0 || voiceIds.has(storedVoice))
          ? storedVoice
          : voiceRes?.defaultVoice || storedVoice || undefined

      const client = new HubVoiceSessionClient({
        agentId,
        sessionId,
        voice: initialVoice,
        language: 'zh',
        mode: storedMode,
        continuousVad: Boolean(status?.asr.vad),
        streamPcm: Boolean(status?.tts.streaming),
        onUpdate: (next) => {
          if (!cancelled) setSnap(next)
        },
        onTurnCompleted: () => {
          if (!cancelled) onTurnCompletedRef.current?.()
        },
      })
      clientRef.current = client
      setSnap(client.getSnapshot())
      void client.start()
    }

    void boot()

    return () => {
      cancelled = true
      const current = clientRef.current
      if (current) {
        current.dispose()
        clientRef.current = null
      }
      setSpaceHolding(false)
    }
  }, [open, agentId, sessionId])

  // Auto-scroll live captions
  useEffect(() => {
    transcriptEndRef.current?.scrollIntoView({ behavior: 'smooth', block: 'end' })
  }, [snap.transcript, snap.partialUserText])

  // Spacebar shortcut: push-to-talk in manual mode, or instant barge-in when assistant is speaking
  useEffect(() => {
    if (!open) return
    const isEditable = (target: EventTarget | null) => {
      if (!(target instanceof HTMLElement)) return false
      const tag = target.tagName
      return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || target.isContentEditable
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.code !== 'Space' || e.repeat || isEditable(e.target)) return
      const client = clientRef.current
      if (!client) return
      e.preventDefault()
      const current = client.getSnapshot()
      if (current.state === 'speaking' || current.state === 'thinking') {
        client.bargeIn()
        return
      }
      if (current.mode === 'manual' && current.micActive && !current.micMuted) {
        setSpaceHolding(true)
        client.startManualTalk()
      }
    }
    const onKeyUp = (e: KeyboardEvent) => {
      if (e.code !== 'Space' || isEditable(e.target)) return
      const client = clientRef.current
      if (!client) return
      if (spaceHolding) {
        e.preventDefault()
        setSpaceHolding(false)
        client.stopManualTalk(false)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    window.addEventListener('keyup', onKeyUp)
    return () => {
      window.removeEventListener('keydown', onKeyDown)
      window.removeEventListener('keyup', onKeyUp)
    }
  }, [open, spaceHolding])

  const handleVoiceChange = useCallback((nextVoice: string) => {
    try {
      localStorage.setItem(VOICE_STORAGE_KEY, nextVoice)
    } catch {
      // ignore
    }
    clientRef.current?.setVoice(nextVoice)
  }, [])

  const handleModeChange = useCallback((nextMode: VoiceInteractionMode) => {
    try {
      localStorage.setItem(MODE_STORAGE_KEY, nextMode)
    } catch {
      // ignore
    }
    clientRef.current?.setMode(nextMode)
  }, [])

  const handleOrbClick = useCallback(() => {
    const client = clientRef.current
    if (!client) return
    if (snap.state === 'speaking' || snap.state === 'thinking') {
      client.bargeIn()
      return
    }
    if (snap.state === 'listening') {
      client.stopManualTalk(false)
      return
    }
    if (snap.micActive && !snap.micMuted) {
      client.startManualTalk()
    }
  }, [snap.state, snap.micActive, snap.micMuted])

  const handleQuickTextSubmit = useCallback(
    (e: React.FormEvent) => {
      e.preventDefault()
      const trimmed = textDraft.trim()
      if (!trimmed) return
      clientRef.current?.sendText(trimmed)
      setTextDraft('')
    },
    [textDraft],
  )

  const liveEnergy =
    snap.state === 'speaking'
      ? Math.max(0.18, snap.assistantLevel)
      : snap.state === 'listening'
        ? Math.max(0.16, snap.userLevel)
        : snap.state === 'thinking' || snap.state === 'transcribing'
          ? 0.22
          : 0.05

  const orbScale = 1 + liveEnergy * 0.24
  const ringScale = 1.12 + liveEnergy * 0.42

  const statusHeadline = (() => {
    if (!snap.connected) return '正在建立语音通道…'
    switch (snap.state) {
      case 'listening':
        return snap.mode === 'manual' ? '正在聆听，松开或点击发送' : '正在聆听…'
      case 'transcribing':
        return '正在精准转写…'
      case 'thinking':
        return snap.activeToolLabel || `${agentName}正在思考…`
      case 'speaking':
        return '正在语音回复 · 开口或点击可随时打断'
      case 'interrupted':
        return '已打断，请继续说'
      case 'closed':
        return '语音通话已断开'
      default:
        if (snap.micMuted) return '麦克风已静音'
        if (!snap.micActive) return '文本语音模式就绪'
        return snap.mode === 'manual'
          ? '按住空格或点击光球开始说话'
          : '免提监听中，直接开口对话'
    }
  })()

  const asrOk = audioStatus ? audioStatus.asr.available : snap.asrConfigured
  const ttsOk = audioStatus ? audioStatus.tts.available : snap.ttsConfigured
  const missingAudio = audioStatus !== null && (!audioStatus.asr.configured || !audioStatus.tts.configured)

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        showCloseButton={false}
        className="max-w-lg gap-0 overflow-hidden border-border/80 bg-background/95 p-0 shadow-2xl backdrop-blur-xl sm:rounded-2xl"
      >
        <DialogTitle className="sr-only">{agentName} 语音对话</DialogTitle>
        <DialogDescription className="sr-only">
          与 {agentName} 进行实时双向语音通话，对话记录同步保存在当前会话中。
        </DialogDescription>

        {/* Top header bar */}
        <div className="flex items-center justify-between gap-3 border-b border-border/60 px-5 py-3.5">
          <div className="flex min-w-0 items-center gap-2.5">
            <div className="flex size-8 shrink-0 items-center justify-center rounded-full bg-emerald-600/15 text-emerald-700 dark:text-emerald-400">
              <AudioLines size={16} strokeWidth={1.8} />
            </div>
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <span className="truncate text-sm font-semibold text-foreground">
                  {agentName} · 语音对话
                </span>
                <span className="shrink-0 rounded-full bg-muted px-2 py-0.5 text-[10px] font-medium text-muted-foreground">
                  {sessionTitle || (sessionId === 'main' ? '主会话同步' : sessionId)}
                </span>
              </div>
              <div className="mt-0.5 flex items-center gap-3 text-[11px] text-muted-foreground">
                <span className="inline-flex items-center gap-1">
                  <span
                    className={`size-1.5 rounded-full ${
                      asrOk ? 'bg-emerald-500' : 'bg-amber-500'
                    }`}
                  />
                  ASR {audioStatus?.asr.model || (asrOk ? '就绪' : '未连')}
                  {audioStatus?.asr.vad ? ' · Silero VAD' : ''}
                </span>
                <span className="inline-flex items-center gap-1">
                  <span
                    className={`size-1.5 rounded-full ${
                      ttsOk ? 'bg-emerald-500' : 'bg-amber-500'
                    }`}
                  />
                  TTS {audioStatus?.tts.model || (ttsOk ? '就绪' : '未连')}
                  {audioStatus?.tts.streaming ? ' · 流式' : ''}
                </span>
              </div>
            </div>
          </div>

          {/* Mode switch + Voice select */}
          <div className="flex shrink-0 items-center gap-1.5">
            <div className="inline-flex rounded-lg border border-border/70 bg-muted/40 p-0.5 text-[11px]">
              <button
                type="button"
                onClick={() => handleModeChange('handsfree')}
                className={`rounded-md px-2 py-1 font-medium transition-colors ${
                  snap.mode === 'handsfree'
                    ? 'bg-background text-foreground shadow-xs'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                免提
              </button>
              <button
                type="button"
                onClick={() => handleModeChange('manual')}
                className={`rounded-md px-2 py-1 font-medium transition-colors ${
                  snap.mode === 'manual'
                    ? 'bg-background text-foreground shadow-xs'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                按键
              </button>
            </div>
            {voices.length > 0 && (
              <select
                aria-label="选择语音音色"
                value={snap.voice}
                onChange={(e) => handleVoiceChange(e.target.value)}
                className="h-7 max-w-[130px] truncate rounded-lg border border-border/70 bg-background px-2 text-[11px] text-foreground outline-none focus:border-emerald-600"
              >
                {voices.map((v) => (
                  <option key={v.id} value={v.id}>
                    {v.name}
                  </option>
                ))}
              </select>
            )}
          </div>
        </div>

        {/* Service notice banners */}
        {(missingAudio || snap.micNotice || snap.voiceprintNotice || snap.error) && (
          <div className="space-y-1.5 border-b border-border/50 bg-muted/30 px-5 py-2.5 text-xs">
            {missingAudio && (
              <div className="flex items-center justify-between gap-2 text-amber-700 dark:text-amber-400">
                <span>
                  {!audioStatus?.asr.configured
                    ? '未配置 ASR 地址 (ASTMORA_ASR_ENDPOINT)'
                    : '未配置 TTS 地址 (ASTMORA_TTS_ENDPOINT)，暂只能文字展示'}
                </span>
                {onOpenSettings && (
                  <button
                    type="button"
                    onClick={() => {
                      onOpenChange(false)
                      onOpenSettings()
                    }}
                    className="inline-flex shrink-0 items-center gap-1 rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 text-[11px] font-medium hover:bg-amber-500/20"
                  >
                    <Settings size={11} />
                    去配置
                  </button>
                )}
              </div>
            )}
            {snap.micNotice && (
              <div className="text-muted-foreground">{snap.micNotice}</div>
            )}
            {snap.voiceprintNotice && (
              <div className="text-amber-600 dark:text-amber-400">{snap.voiceprintNotice}</div>
            )}
            {snap.error && (
              <div className="text-destructive">{snap.error}</div>
            )}
          </div>
        )}

        {/* Central living voice orb */}
        <div className="relative flex flex-col items-center justify-center px-6 py-8">
          <button
            type="button"
            onClick={handleOrbClick}
            title={
              snap.state === 'speaking' || snap.state === 'thinking'
                ? '点击立即打断'
                : snap.state === 'listening'
                  ? '点击结束说话并发送'
                  : '点击开始说话'
            }
            className="group relative flex size-36 items-center justify-center rounded-full focus:outline-none"
          >
            {/* Outer ambient ripple */}
            <span
              className={`pointer-events-none absolute inset-0 rounded-full transition-transform duration-150 ${
                snap.state === 'listening'
                  ? 'bg-emerald-500/20'
                  : snap.state === 'speaking'
                    ? 'bg-teal-500/22'
                    : snap.state === 'thinking' || snap.state === 'transcribing'
                      ? 'animate-pulse bg-emerald-600/15'
                      : 'bg-muted/60'
              }`}
              style={{ transform: `scale(${ringScale.toFixed(3)})` }}
            />
            {/* Secondary ring */}
            <span
              className={`pointer-events-none absolute inset-3 rounded-full border transition-all duration-150 ${
                snap.state === 'listening'
                  ? 'border-emerald-500/50 bg-emerald-500/12'
                  : snap.state === 'speaking'
                    ? 'border-teal-400/60 bg-teal-500/15'
                    : snap.state === 'thinking'
                      ? 'border-emerald-500/35 bg-emerald-500/10'
                      : 'border-border/80 bg-background/60'
              }`}
              style={{ transform: `scale(${orbScale.toFixed(3)})` }}
            />
            {/* Core orb */}
            <span
              className={`relative z-10 flex size-24 flex-col items-center justify-center rounded-full shadow-lg transition-all duration-200 group-hover:scale-105 ${
                snap.state === 'listening'
                  ? 'bg-gradient-to-br from-emerald-600 to-teal-700 text-white shadow-emerald-600/30'
                  : snap.state === 'speaking'
                    ? 'bg-gradient-to-br from-teal-600 to-emerald-800 text-white shadow-teal-600/30'
                    : snap.state === 'thinking' || snap.state === 'transcribing'
                      ? 'bg-gradient-to-br from-emerald-700/90 to-slate-800 text-white shadow-emerald-700/20'
                      : 'bg-gradient-to-br from-emerald-800 to-emerald-950 text-emerald-50 shadow-emerald-900/25'
              }`}
            >
              {snap.state === 'thinking' || snap.state === 'transcribing' ? (
                <Loader2 size={28} strokeWidth={1.7} className="animate-spin" />
              ) : snap.state === 'speaking' ? (
                <AudioLines size={30} strokeWidth={1.7} className="animate-pulse" />
              ) : snap.state === 'listening' ? (
                <Mic size={28} strokeWidth={1.7} />
              ) : (
                <Sparkles size={26} strokeWidth={1.6} />
              )}
            </span>
          </button>

          {/* Status label + active tool badge */}
          <div className="mt-5 flex flex-col items-center gap-1.5 text-center">
            <div className="text-sm font-medium text-foreground">{statusHeadline}</div>
            {snap.activeToolLabel && (
              <div className="inline-flex items-center gap-1.5 rounded-full border border-emerald-600/25 bg-emerald-600/10 px-2.5 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
                <Wrench size={11} className="animate-pulse" />
                <span>{snap.activeToolLabel}</span>
              </div>
            )}
          </div>
        </div>

        {/* Live transcript stream */}
        <div className="mx-5 mb-3 max-h-44 min-h-24 overflow-y-auto rounded-xl border border-border/60 bg-muted/25 px-3.5 py-2.5">
          {snap.transcript.length === 0 && !snap.partialUserText ? (
            <div className="flex h-16 items-center justify-center text-center text-xs text-muted-foreground">
              实时双语字幕与中枢回复会显示在这里，并自动同步至主对话流。
            </div>
          ) : (
            <div className="space-y-2 text-xs leading-relaxed">
              {snap.transcript.map((item) => (
                <div
                  key={item.id}
                  className={`flex ${item.role === 'user' ? 'justify-end' : 'justify-start'}`}
                >
                  <div
                    className={`max-w-[85%] rounded-xl px-3 py-1.5 whitespace-pre-wrap break-words ${
                      item.role === 'user'
                        ? 'bg-emerald-700 text-white'
                        : 'border border-border/60 bg-background text-foreground'
                    }`}
                  >
                    {item.text}
                  </div>
                </div>
              ))}
              {snap.partialUserText && (
                <div className="flex justify-end">
                  <div className="max-w-[85%] rounded-xl border border-emerald-500/40 bg-emerald-500/10 px-3 py-1.5 text-emerald-900 dark:text-emerald-100">
                    {snap.partialUserText}
                    <span className="ms-1 inline-block size-1.5 animate-pulse rounded-full bg-emerald-500 align-middle" />
                  </div>
                </div>
              )}
              <div ref={transcriptEndRef} />
            </div>
          )}
        </div>

        {/* Optional quick text input bar (also serves as fallback on non-HTTPS LAN) */}
        <form
          onSubmit={handleQuickTextSubmit}
          className="mx-5 mb-3 flex items-center gap-2 rounded-xl border border-border/70 bg-background px-3 py-1.5 focus-within:border-emerald-600/60"
        >
          <input
            type="text"
            value={textDraft}
            onChange={(e) => setTextDraft(e.target.value)}
            placeholder="也可以直接输入文字，中枢会语音回复你…"
            className="min-w-0 flex-1 bg-transparent text-xs text-foreground placeholder:text-muted-foreground focus:outline-none"
          />
          <button
            type="submit"
            disabled={!textDraft.trim() || !snap.connected}
            aria-label="发送文字并语音回复"
            className="inline-flex size-6 items-center justify-center rounded-full bg-emerald-700 text-white transition-opacity disabled:opacity-35"
          >
            <Send size={12} />
          </button>
        </form>

        {/* Bottom call control dock */}
        <div className="flex items-center justify-center gap-3 border-t border-border/60 bg-muted/20 px-5 py-4">
          <button
            type="button"
            disabled={!snap.micActive}
            onClick={() => clientRef.current?.setMicMuted(!snap.micMuted)}
            title={snap.micMuted ? '取消静音麦克风' : '静音麦克风'}
            className={`inline-flex size-11 items-center justify-center rounded-full border transition-colors disabled:opacity-40 ${
              snap.micMuted
                ? 'border-amber-500/40 bg-amber-500/15 text-amber-700 dark:text-amber-300'
                : 'border-border bg-background text-foreground hover:bg-muted'
            }`}
          >
            {snap.micMuted ? <MicOff size={18} /> : <Mic size={18} />}
          </button>

          {snap.state === 'speaking' || snap.state === 'thinking' ? (
            <button
              type="button"
              onClick={() => clientRef.current?.bargeIn()}
              className="inline-flex h-11 items-center gap-2 rounded-full border border-emerald-600/30 bg-emerald-600/12 px-5 text-xs font-medium text-emerald-800 transition-colors hover:bg-emerald-600/20 dark:text-emerald-200"
            >
              <Hand size={16} />
              打断
            </button>
          ) : snap.mode === 'manual' ? (
            <button
              type="button"
              disabled={!snap.micActive || snap.micMuted}
              onMouseDown={() => clientRef.current?.startManualTalk()}
              onMouseUp={() => clientRef.current?.stopManualTalk(false)}
              onTouchStart={(e) => {
                e.preventDefault()
                clientRef.current?.startManualTalk()
              }}
              onTouchEnd={(e) => {
                e.preventDefault()
                clientRef.current?.stopManualTalk(false)
              }}
              className={`inline-flex h-11 items-center gap-2 rounded-full px-5 text-xs font-medium transition-all disabled:opacity-40 ${
                snap.state === 'listening'
                  ? 'bg-emerald-600 text-white shadow-md shadow-emerald-600/25'
                  : 'bg-foreground text-background hover:opacity-90'
              }`}
            >
              <Mic size={15} />
              {snap.state === 'listening' ? '松开发送' : '按住说话'}
            </button>
          ) : (
            <button
              type="button"
              disabled={!snap.micActive || snap.micMuted}
              onClick={handleOrbClick}
              className="inline-flex h-11 items-center gap-2 rounded-full border border-border bg-background px-5 text-xs font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-40"
            >
              <Mic size={15} />
              {snap.state === 'listening' ? '立刻发送' : '主动开口'}
            </button>
          )}

          <button
            type="button"
            onClick={() => clientRef.current?.setTtsEnabled(!snap.ttsEnabled)}
            title={snap.ttsEnabled ? '关闭语音播报' : '开启语音播报'}
            className={`inline-flex size-11 items-center justify-center rounded-full border transition-colors ${
              !snap.ttsEnabled
                ? 'border-amber-500/40 bg-amber-500/15 text-amber-700 dark:text-amber-300'
                : 'border-border bg-background text-foreground hover:bg-muted'
            }`}
          >
            {snap.ttsEnabled ? <Volume2 size={18} /> : <VolumeX size={18} />}
          </button>

          <button
            type="button"
            onClick={() => onOpenChange(false)}
            title="结束语音对话"
            className="inline-flex size-11 items-center justify-center rounded-full bg-red-600 text-white shadow-sm transition-colors hover:bg-red-700"
          >
            <PhoneOff size={18} />
          </button>
        </div>
      </DialogContent>
    </Dialog>
  )
}
