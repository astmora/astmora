import { apiUrl, resolveLocalOriginDevice, websocketUrl } from '../server-base'

export type VoiceCallState =
  | 'connecting'
  | 'idle'
  | 'listening'
  | 'transcribing'
  | 'thinking'
  | 'speaking'
  | 'interrupted'
  | 'closed'

export type VoiceInteractionMode = 'handsfree' | 'manual'

export type VoiceOption = {
  id: string
  name: string
  language?: string
  description?: string
}

export type VoiceprintStatus = {
  available: boolean
  model: string | null
  enrolled: boolean
  enabled: boolean
  threshold: number
  profilesCount: number
  profiles: Array<{
    id: string
    name: string
    role: string
    samples_count: number
    total_speech_secs: number
  }>
}

export type AudioServiceStatus = {
  configured: boolean
  available: boolean
  voiceReady: boolean
  asr: {
    configured: boolean
    available: boolean
    model: string | null
    endpointHost: string | null
    streaming: boolean | null
    transport: 'stream_ws' | 'http' | null
    vad: string | null
    voiceprint: VoiceprintStatus | null
    probeError: string | null
  }
  tts: {
    configured: boolean
    available: boolean
    model: string | null
    voice: string | null
    endpointHost: string | null
    streaming: boolean | null
    probeError: string | null
  }
}

export type VoiceImageAttachment = {
  id: string
  mimeType: string
  dataBase64: string
  fileName?: string
}

export type VoiceTranscriptEntry = {
  id: string
  role: 'user' | 'assistant'
  text: string
  images?: VoiceImageAttachment[]
  streaming?: boolean
  turnId: number
  timestamp: number
}

export type VoiceConfirmRequest = {
  confirmId: string
  deviceId: string
  category: string
  summary: string
  command: string
  timeoutSecs: number
  expiresAtMs: number
}

export type VoiceSessionSnapshot = {
  connected: boolean
  state: VoiceCallState
  mode: VoiceInteractionMode
  micActive: boolean
  micMuted: boolean
  micSupported: boolean
  micNotice: string
  ttsEnabled: boolean
  voice: string
  userLevel: number
  assistantLevel: number
  partialUserText: string
  activeToolLabel: string
  transcript: VoiceTranscriptEntry[]
  error: string
  asrConfigured: boolean
  ttsConfigured: boolean
  voiceprintEnabled: boolean
  voiceprintNotice: string
  originDeviceId: string
  originDeviceName: string
  activeTargetDeviceId: string
  activeTargetDeviceName: string
  pendingConfirms: VoiceConfirmRequest[]
}

export async function fetchAudioStatus(probe = true): Promise<AudioServiceStatus> {
  const response = await fetch(apiUrl(`/api/audio/status?probe=${probe ? 'true' : 'false'}`), {
    headers: { accept: 'application/json' },
  })
  if (!response.ok) {
    throw new Error(`音频状态检查失败 (${response.status})`)
  }
  const body = (await response.json()) as Record<string, unknown>
  const asr = (body.asr && typeof body.asr === 'object' ? body.asr : {}) as Record<string, unknown>
  const tts = (body.tts && typeof body.tts === 'object' ? body.tts : {}) as Record<string, unknown>
  return {
    configured: Boolean(body.configured),
    available: Boolean(body.available),
    voiceReady: Boolean(body.voice_ready),
    asr: {
      configured: Boolean(asr.configured ?? body.configured),
      available: Boolean(asr.available ?? body.available),
      model: typeof asr.model === 'string' ? asr.model : typeof body.model === 'string' ? body.model : null,
      endpointHost:
        typeof asr.endpoint_host === 'string'
          ? asr.endpoint_host
          : typeof body.endpoint_host === 'string'
            ? body.endpoint_host
            : null,
      streaming: typeof asr.streaming === 'boolean' ? asr.streaming : null,
      transport: asr.transport === 'http' || asr.transport === 'stream_ws' ? asr.transport : null,
      vad: typeof asr.vad === 'string' && asr.vad.trim() ? asr.vad.trim() : null,
      voiceprint:
        asr.voiceprint && typeof asr.voiceprint === 'object'
          ? {
              available: Boolean((asr.voiceprint as Record<string, unknown>).available),
              model:
                typeof (asr.voiceprint as Record<string, unknown>).model === 'string'
                  ? ((asr.voiceprint as Record<string, unknown>).model as string)
                  : null,
              enrolled: Boolean((asr.voiceprint as Record<string, unknown>).enrolled),
              enabled: Boolean((asr.voiceprint as Record<string, unknown>).enabled ?? true),
              threshold:
                typeof (asr.voiceprint as Record<string, unknown>).threshold === 'number'
                  ? ((asr.voiceprint as Record<string, unknown>).threshold as number)
                  : 0.58,
              profilesCount:
                typeof (asr.voiceprint as Record<string, unknown>).profiles_count === 'number'
                  ? ((asr.voiceprint as Record<string, unknown>).profiles_count as number)
                  : 0,
              profiles: Array.isArray((asr.voiceprint as Record<string, unknown>).profiles)
                ? ((asr.voiceprint as Record<string, unknown>).profiles as VoiceprintStatus['profiles'])
                : [],
            }
          : null,
      probeError: typeof asr.probe_error === 'string' ? asr.probe_error : null,
    },
    tts: {
      configured: Boolean(tts.configured),
      available: Boolean(tts.available),
      model: typeof tts.model === 'string' ? tts.model : null,
      voice: typeof tts.voice === 'string' ? tts.voice : null,
      endpointHost: typeof tts.endpoint_host === 'string' ? tts.endpoint_host : null,
      streaming: typeof tts.streaming === 'boolean' ? tts.streaming : null,
      probeError: typeof tts.probe_error === 'string' ? tts.probe_error : null,
    },
  }
}

export async function fetchAudioVoices(): Promise<{
  configured: boolean
  defaultVoice: string
  voices: VoiceOption[]
}> {
  const response = await fetch(apiUrl('/api/audio/voices'), {
    headers: { accept: 'application/json' },
  })
  if (!response.ok) {
    return { configured: false, defaultVoice: 'Vivian', voices: [] }
  }
  const body = (await response.json()) as Record<string, unknown>
  const rawVoices = Array.isArray(body.voices) ? body.voices : []
  const voices: VoiceOption[] = rawVoices
    .map((item): VoiceOption | null => {
      if (typeof item === 'string' && item.trim()) {
        return { id: item.trim(), name: item.trim() }
      }
      if (!item || typeof item !== 'object') return null
      const row = item as Record<string, unknown>
      const id = typeof row.id === 'string' ? row.id.trim() : typeof row.name === 'string' ? row.name.trim() : ''
      if (!id) return null
      return {
        id,
        name: typeof row.name === 'string' && row.name.trim() ? row.name.trim() : id,
        language: typeof row.language === 'string' ? row.language : undefined,
        description: typeof row.description === 'string' ? row.description : undefined,
      }
    })
    .filter((v): v is VoiceOption => v !== null)
  return {
    configured: Boolean(body.configured),
    defaultVoice: typeof body.default_voice === 'string' && body.default_voice ? body.default_voice : 'Vivian',
    voices,
  }
}

type PendingTtsMeta = {
  turnId: number
  seq: number
  text: string
  mime: string
  sampleRate: number
}

const TARGET_SAMPLE_RATE = 16000
const FRAME_SAMPLES = 640 // 40ms @ 16kHz
const PRE_ROLL_FRAMES = 8 // 320ms pre-speech ring buffer
const SPEECH_START_RMS = 0.02
const SPEECH_CONT_RMS = 0.013
const SPEECH_ONSET_MS = 120
const SILENCE_COMMIT_MS = 900
const MAX_UTTERANCE_MS = 45000
const BARGE_IN_RMS = 0.068
const BARGE_IN_MS = 240

const WORKLET_CODE = `
class AstmoraPcm16CaptureProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this._targetRate = 16000;
    this._frameSize = 640;
    this._out = new Int16Array(this._frameSize);
    this._outPos = 0;
    this._ratio = sampleRate / this._targetRate;
    this._phase = 0;
    this._lastSample = 0;
  }

  process(inputs) {
    const input = inputs[0];
    if (!input || !input[0] || input[0].length === 0) return true;
    const ch = input[0];
    let idx = this._phase;
    while (idx < ch.length) {
      const i0 = Math.floor(idx);
      const frac = idx - i0;
      const s0 = i0 >= 0 ? ch[i0] : this._lastSample;
      const s1 = i0 + 1 < ch.length ? ch[i0 + 1] : s0;
      const sample = s0 + (s1 - s0) * frac;
      const clamped = sample < -1 ? -1 : sample > 1 ? 1 : sample;
      this._out[this._outPos++] = clamped < 0 ? Math.round(clamped * 32768) : Math.round(clamped * 32767);
      if (this._outPos >= this._frameSize) {
        let sumSq = 0;
        for (let j = 0; j < this._frameSize; j++) {
          const f = this._out[j] / 32768;
          sumSq += f * f;
        }
        const rms = Math.sqrt(sumSq / this._frameSize);
        const copy = this._out.buffer.slice(0);
        this.port.postMessage({ pcm: copy, rms }, [copy]);
        this._outPos = 0;
      }
      idx += this._ratio;
    }
    this._phase = idx - ch.length;
    this._lastSample = ch[ch.length - 1];
    return true;
  }
}
registerProcessor('astmora-pcm16-capture', AstmoraPcm16CaptureProcessor);
`

export type VoiceSessionOptions = {
  agentId: string
  sessionId: string
  voice?: string
  language?: string
  client?: string
  callId?: string
  openingLine?: string
  originDeviceId?: string
  originDeviceName?: string
  originPlatform?: string
  targetDeviceId?: string
  mode?: VoiceInteractionMode
  continuousVad?: boolean
  streamPcm?: boolean
  initialTtsEnabled?: boolean
  startMic?: boolean
  onUpdate: (snapshot: VoiceSessionSnapshot) => void
  onTurnCompleted?: () => void
  onPlaybackFinished?: () => void
}

export class HubVoiceSessionClient {
  private readonly opts: VoiceSessionOptions
  private ws: WebSocket | null = null
  private disposed = false

  private serverVad = false
  private lastReportedPlayback = false
  private state: VoiceCallState = 'connecting'
  private mode: VoiceInteractionMode
  private connected = false
  private micActive = false
  private micMuted = false
  private micSupported = true
  private micNotice = ''
  private ttsEnabled = true
  private voice: string
  private userLevel = 0
  private assistantLevel = 0
  private partialUserText = ''
  private activeToolLabel = ''
  private transcript: VoiceTranscriptEntry[] = []
  private error = ''
  private asrConfigured = false
  private ttsConfigured = false
  private voiceprintEnabled = true
  private voiceprintNotice = ''
  private originDeviceId = ''
  private originDeviceName = ''
  private originPlatform = ''
  private activeTargetDeviceId = ''
  private activeTargetDeviceName = ''
  private pendingConfirms: VoiceConfirmRequest[] = []

  // Capture resources
  private mediaStream: MediaStream | null = null
  private captureCtx: AudioContext | null = null
  private workletNode: AudioWorkletNode | null = null
  private scriptNode: ScriptProcessorNode | null = null
  private workletBlobUrl: string | null = null

  // VAD state
  private preRoll: ArrayBuffer[] = []
  private vadSpeaking = false
  private vadOnsetMs = 0
  private vadSilenceMs = 0
  private vadUtteranceMs = 0
  private bargeInAccumMs = 0
  private manualRecording = false
  private serverListening = false

  // Playback resources
  private playCtx: AudioContext | null = null
  private analyser: AnalyserNode | null = null
  private activeSources = new Set<AudioBufferSourceNode>()
  private nextPlayTime = 0
  private playbackGen = 0
  private activeTurnId = 0
  private pendingMeta: PendingTtsMeta | null = null
  private serverTtsDoneForTurn = new Set<number>()
  private decodeChain: Promise<void> = Promise.resolve()
  private levelRaf = 0
  private pingTimer: number | null = null
  private playbackEndTimer: number | null = null
  private pendingTextQueue: Array<{ text: string; images?: VoiceImageAttachment[] }> = []
  private wsReady = false

  constructor(opts: VoiceSessionOptions) {
    this.opts = opts
    this.mode = opts.mode ?? 'handsfree'
    this.voice = opts.voice?.trim() ?? ''
    this.ttsEnabled = opts.initialTtsEnabled ?? true
    this.originDeviceId = opts.originDeviceId?.trim() ?? ''
    this.originDeviceName = opts.originDeviceName?.trim() ?? ''
    this.originPlatform = opts.originPlatform?.trim() ?? ''
    this.activeTargetDeviceId = opts.targetDeviceId?.trim() ?? ''
  }

  public getSnapshot(): VoiceSessionSnapshot {
    return {
      connected: this.connected,
      state: this.state,
      mode: this.mode,
      micActive: this.micActive,
      micMuted: this.micMuted,
      micSupported: this.micSupported,
      micNotice: this.micNotice,
      ttsEnabled: this.ttsEnabled,
      voice: this.voice,
      userLevel: this.userLevel,
      assistantLevel: this.assistantLevel,
      partialUserText: this.partialUserText,
      activeToolLabel: this.activeToolLabel,
      transcript: this.transcript,
      error: this.error,
      asrConfigured: this.asrConfigured,
      ttsConfigured: this.ttsConfigured,
      voiceprintEnabled: this.voiceprintEnabled,
      voiceprintNotice: this.voiceprintNotice,
      originDeviceId: this.originDeviceId,
      originDeviceName: this.originDeviceName,
      activeTargetDeviceId: this.activeTargetDeviceId,
      activeTargetDeviceName: this.activeTargetDeviceName,
      pendingConfirms: this.pendingConfirms,
    }
  }

  private emit() {
    if (this.disposed) return
    this.opts.onUpdate(this.getSnapshot())
  }

  public async start(): Promise<void> {
    this.ensurePlaybackContext()
    if (!this.originDeviceId) {
      const localOrigin = await resolveLocalOriginDevice().catch(() => null)
      if (localOrigin?.deviceId && !this.disposed) {
        this.originDeviceId = localOrigin.deviceId
        if (!this.originDeviceName && localOrigin.deviceName) {
          this.originDeviceName = localOrigin.deviceName
        }
        if (!this.originPlatform && localOrigin.platform) {
          this.originPlatform = localOrigin.platform
        }
      }
    }
    if (this.disposed) return
    this.connectWebSocket()
    if (this.opts.startMic !== false) {
      await this.startMicrophone()
    }
    this.startAssistantMeterLoop()
  }

  public setTargetDevice(deviceId: string, deviceName?: string): void {
    const cleanId = deviceId.trim()
    if (!cleanId) return
    this.sendJson({
      type: 'set_target_device',
      device_id: cleanId,
      ...(deviceName?.trim() ? { device_name: deviceName.trim() } : {}),
    })
  }

  public resolveConfirm(confirmId: string, allow: boolean, reason?: string): void {
    const cleanId = confirmId.trim()
    if (!cleanId) return
    this.pendingConfirms = this.pendingConfirms.filter((c) => c.confirmId !== cleanId)
    this.sendJson({
      type: 'resolve_confirm',
      confirm_id: cleanId,
      allow,
      ...(reason?.trim() ? { reason: reason.trim() } : {}),
    })
    this.emit()
  }

  public async enableMicrophone(): Promise<void> {
    if (this.disposed) return
    this.micMuted = false
    if (!this.micActive) {
      await this.startMicrophone()
    }
    this.emit()
  }

  public disableMicrophone(): void {
    if (this.serverListening) {
      this.sendJson({ type: 'cancel_listening' })
      this.serverListening = false
      this.vadSpeaking = false
      this.manualRecording = false
      this.partialUserText = ''
    }
    this.userLevel = 0
    this.stopMicrophone()
    this.emit()
  }

  public clearTranscript(): void {
    this.transcript = []
    this.partialUserText = ''
    this.emit()
  }

  public dispose(): void {
    this.disposed = true
    if (this.levelRaf) {
      cancelAnimationFrame(this.levelRaf)
      this.levelRaf = 0
    }
    if (this.pingTimer !== null) {
      window.clearInterval(this.pingTimer)
      this.pingTimer = null
    }
    if (this.playbackEndTimer !== null) {
      window.clearTimeout(this.playbackEndTimer)
      this.playbackEndTimer = null
    }
    this.stopPlayback()
    this.stopMicrophone()
    if (this.ws) {
      try {
        this.ws.close()
      } catch {
        // ignore
      }
      this.ws = null
    }
    if (this.playCtx) {
      void this.playCtx.close().catch(() => undefined)
      this.playCtx = null
      this.analyser = null
    }
    this.state = 'closed'
    this.connected = false
  }

  public setMode(mode: VoiceInteractionMode): void {
    if (this.mode === mode) return
    this.mode = mode
    if (mode === 'manual' && this.serverListening && !this.manualRecording) {
      this.sendJson({ type: 'cancel_listening' })
      this.serverListening = false
      this.vadSpeaking = false
    }
    this.emit()
  }

  public setMicMuted(muted: boolean): void {
    this.micMuted = muted
    if (muted && this.serverListening) {
      this.sendJson({ type: 'cancel_listening' })
      this.serverListening = false
      this.vadSpeaking = false
      this.manualRecording = false
      this.partialUserText = ''
    }
    if (muted) {
      this.userLevel = 0
    }
    this.emit()
  }

  public setTtsEnabled(enabled: boolean): void {
    this.ttsEnabled = enabled
    if (!enabled) {
      this.stopPlayback()
    }
    this.sendJson({ type: 'set_config', tts_enabled: enabled })
    this.emit()
  }

  public setVoice(voice: string): void {
    const clean = voice.trim()
    if (!clean) return
    this.voice = clean
    this.sendJson({ type: 'set_config', voice: clean })
    this.emit()
  }

  public setVoiceprintEnabled(enabled: boolean): void {
    this.voiceprintEnabled = enabled
    if (!enabled) this.voiceprintNotice = ''
    this.sendJson({ type: 'set_config', voiceprint_enabled: enabled })
    this.emit()
  }

  public startManualTalk(): void {
    if (this.micMuted || !this.micActive) return
    this.ensurePlaybackContext()
    if (this.state === 'speaking' || this.state === 'thinking') {
      this.bargeIn()
    }
    this.manualRecording = true
    this.serverListening = true
    this.partialUserText = ''
    this.error = ''
    this.sendJson({ type: 'start_listening' })
    for (const chunk of this.preRoll) {
      this.sendBinary(chunk)
    }
    this.preRoll = []
    this.state = 'listening'
    this.emit()
  }

  public stopManualTalk(cancel = false): void {
    if (!this.manualRecording && !this.serverListening) return
    this.manualRecording = false
    this.vadSpeaking = false
    this.serverListening = false
    if (cancel) {
      this.partialUserText = ''
      this.sendJson({ type: 'cancel_listening' })
      this.state = 'idle'
    } else {
      this.sendJson({ type: 'commit_utterance' })
      this.state = 'transcribing'
    }
    this.emit()
  }

  public bargeIn(): void {
    this.stopPlayback()
    this.activeToolLabel = ''
    this.sendJson({ type: 'barge_in' })
    this.state = 'idle'
    this.emit()
  }

  public sendText(text: string, images?: VoiceImageAttachment[]): void {
    const cleanImages = (images ?? []).filter((img) => img.dataBase64.trim().length > 0).slice(0, 4)
    const trimmed = text.trim() || (cleanImages.length > 0 ? '请看看这张截图' : '')
    if (!trimmed) return
    this.ensurePlaybackContext()
    this.stopPlayback()
    this.error = ''
    this.partialUserText = ''
    this.transcript = [
      ...this.transcript.slice(-24),
      {
        id: `u-txt-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
        role: 'user',
        text: trimmed,
        images: cleanImages.length > 0 ? cleanImages : undefined,
        turnId: this.activeTurnId + 1,
        timestamp: Date.now(),
      },
    ]
    const wireImages =
      cleanImages.length > 0
        ? cleanImages.map((img) => ({
            mime_type: img.mimeType || 'image/png',
            data_base64: img.dataBase64,
          }))
        : undefined
    if (!this.wsReady || this.ws?.readyState !== WebSocket.OPEN) {
      this.pendingTextQueue.push({
        text: trimmed,
        images: cleanImages.length > 0 ? cleanImages : undefined,
      })
      this.state = 'thinking'
      this.emit()
      return
    }
    this.state = 'thinking'
    this.emit()
    this.sendJson({
      type: 'text_input',
      text: trimmed,
      ...(wireImages ? { images: wireImages } : {}),
    })
  }

  private connectWebSocket(): void {
    const params = new URLSearchParams()
    params.set('agent_id', this.opts.agentId)
    params.set('session_id', this.opts.sessionId)
    if (this.voice) params.set('voice', this.voice)
    if (this.opts.language) params.set('language', this.opts.language)
    params.set('tts_format', this.opts.streamPcm ? 'pcm' : 'wav')
    if (this.opts.continuousVad) {
      params.set('continuous', 'true')
    }
    if (this.opts.client) {
      params.set('client', this.opts.client)
    }
    if (this.opts.callId) {
      params.set('call_id', this.opts.callId)
    }
    if (this.opts.openingLine) {
      params.set('opening_line', this.opts.openingLine)
    }
    if (this.originDeviceId) {
      params.set('origin_device_id', this.originDeviceId)
    }
    if (this.originDeviceName) {
      params.set('origin_device_name', this.originDeviceName)
    }
    if (this.originPlatform) {
      params.set('origin_platform', this.originPlatform)
    }
    if (this.activeTargetDeviceId) {
      params.set('target_device_id', this.activeTargetDeviceId)
    }

    const url = websocketUrl(`/api/voice/session?${params.toString()}`)
    const ws = new WebSocket(url)
    ws.binaryType = 'arraybuffer'
    this.ws = ws

    ws.onopen = () => {
      if (this.disposed) return
      this.connected = true
      this.error = ''
      this.pingTimer = window.setInterval(() => {
        if (this.ws?.readyState === WebSocket.OPEN) {
          this.sendJson({ type: 'ping' })
        }
      }, 20000)
      this.emit()
    }

    ws.onmessage = (event) => {
      if (this.disposed) return
      if (event.data instanceof ArrayBuffer) {
        const meta = this.pendingMeta
        this.pendingMeta = null
        if (meta) {
          this.enqueueAudioChunk(meta, event.data)
        }
        return
      }
      if (typeof event.data !== 'string') return
      let msg: Record<string, unknown>
      try {
        msg = JSON.parse(event.data) as Record<string, unknown>
      } catch {
        return
      }
      this.handleServerMessage(msg)
    }

    ws.onerror = () => {
      if (this.disposed) return
      this.error = '语音会话连接异常，请检查服务端状态'
      this.emit()
    }

    ws.onclose = () => {
      if (this.disposed) return
      this.connected = false
      this.wsReady = false
      this.serverListening = false
      this.state = 'closed'
      if (this.pingTimer !== null) {
        window.clearInterval(this.pingTimer)
        this.pingTimer = null
      }
      this.emit()
    }
  }

  private handleServerMessage(msg: Record<string, unknown>): void {
    const type = typeof msg.type === 'string' ? msg.type : ''
    const turnId = typeof msg.turn_id === 'number' ? msg.turn_id : this.activeTurnId

    switch (type) {
      case 'ready': {
        this.wsReady = true
        this.asrConfigured = Boolean(msg.asr_configured)
        this.ttsConfigured = Boolean(msg.tts_configured)
        this.serverVad = msg.vad_mode === 'silero_server'
        if (typeof msg.voiceprint_enabled === 'boolean') {
          this.voiceprintEnabled = msg.voiceprint_enabled
        }
        if (typeof msg.voice === 'string' && msg.voice.trim()) {
          this.voice = msg.voice.trim()
        }
        if (typeof msg.origin_device_id === 'string' && msg.origin_device_id.trim()) {
          this.originDeviceId = msg.origin_device_id.trim()
        }
        if (typeof msg.origin_device_name === 'string' && msg.origin_device_name.trim()) {
          this.originDeviceName = msg.origin_device_name.trim()
        }
        if (typeof msg.active_target_device_id === 'string' && msg.active_target_device_id.trim()) {
          this.activeTargetDeviceId = msg.active_target_device_id.trim()
        }
        if (typeof msg.active_target_device_name === 'string' && msg.active_target_device_name.trim()) {
          this.activeTargetDeviceName = msg.active_target_device_name.trim()
        }
        if (!this.ttsEnabled) {
          this.sendJson({ type: 'set_config', tts_enabled: false })
        }
        if (this.pendingTextQueue.length > 0) {
          const queued = this.pendingTextQueue.splice(0, this.pendingTextQueue.length)
          this.state = 'thinking'
          for (const item of queued) {
            const wireImages =
              item.images && item.images.length > 0
                ? item.images.map((img) => ({
                    mime_type: img.mimeType || 'image/png',
                    data_base64: img.dataBase64,
                  }))
                : undefined
            this.sendJson({
              type: 'text_input',
              text: item.text,
              ...(wireImages ? { images: wireImages } : {}),
            })
          }
        } else {
          this.state = 'idle'
        }
        this.emit()
        break
      }
      case 'config_updated': {
        if (typeof msg.voiceprint_enabled === 'boolean') {
          this.voiceprintEnabled = msg.voiceprint_enabled
          this.emit()
        }
        break
      }
      case 'target_device_changed': {
        const devId = typeof msg.device_id === 'string' ? msg.device_id.trim() : ''
        const devName = typeof msg.device_name === 'string' ? msg.device_name.trim() : ''
        if (devId) this.activeTargetDeviceId = devId
        if (devName || devId) this.activeTargetDeviceName = devName || devId
        this.emit()
        break
      }
      case 'confirm_requested': {
        const raw = msg.confirm && typeof msg.confirm === 'object' ? (msg.confirm as Record<string, unknown>) : null
        const cid = raw && typeof raw.confirm_id === 'string' ? raw.confirm_id.trim() : ''
        if (raw && cid) {
          const item: VoiceConfirmRequest = {
            confirmId: cid,
            deviceId: typeof raw.device_id === 'string' ? raw.device_id : '',
            category: typeof raw.category === 'string' ? raw.category : '',
            summary: typeof raw.summary === 'string' ? raw.summary : '高危操作确认',
            command: typeof raw.command === 'string' ? raw.command : '',
            timeoutSecs: typeof raw.timeout_secs === 'number' ? raw.timeout_secs : 30,
            expiresAtMs: typeof raw.expires_at_ms === 'number' ? raw.expires_at_ms : Date.now() + 30_000,
          }
          this.pendingConfirms = [...this.pendingConfirms.filter((c) => c.confirmId !== cid), item]
          this.playToolEarcon()
          this.emit()
        }
        break
      }
      case 'confirm_resolved': {
        const cid = typeof msg.confirm_id === 'string' ? msg.confirm_id.trim() : ''
        if (cid) {
          this.pendingConfirms = this.pendingConfirms.filter((c) => c.confirmId !== cid)
          this.emit()
        }
        break
      }
      case 'confirm_voice_blocked': {
        const message =
          typeof msg.message === 'string' && msg.message.trim()
            ? msg.message.trim()
            : '声纹未验证通过，请在屏幕上点击确认高危操作'
        this.voiceprintNotice = message
        this.emit()
        break
      }
      case 'speaker_rejected': {
        const score = typeof msg.score === 'number' ? msg.score : 0
        const thr = typeof msg.threshold === 'number' ? msg.threshold : 0.58
        this.partialUserText = ''
        this.serverListening = false
        this.vadSpeaking = false
        this.manualRecording = false
        this.voiceprintNotice = `已过滤非主人声音（相似度 ${score.toFixed(2)} < ${thr.toFixed(2)}）`
        this.emit()
        break
      }
      case 'state': {
        const next = typeof msg.state === 'string' ? (msg.state as VoiceCallState) : 'idle'
        if (turnId >= this.activeTurnId) {
          this.activeTurnId = turnId
        }
        if (next === 'idle' && this.activeSources.size > 0) {
          // Keep visual state as 'speaking' until local audio buffer finishes playing
          this.state = 'speaking'
        } else if (next === 'interrupted') {
          this.stopPlayback()
          this.activeToolLabel = ''
          this.state = 'idle'
        } else {
          this.state = next
          if (next === 'idle' || next === 'listening') {
            this.activeToolLabel = ''
          }
        }
        this.emit()
        break
      }
      case 'asr_partial': {
        const text = typeof msg.text === 'string' ? msg.text.trim() : ''
        if (text) {
          this.partialUserText = text
          this.emit()
        }
        break
      }
      case 'asr_final': {
        const text = typeof msg.text === 'string' ? msg.text.trim() : ''
        this.partialUserText = ''
        this.voiceprintNotice = ''
        this.serverListening = false
        this.vadSpeaking = false
        this.manualRecording = false
        if (text) {
          this.activeTurnId = turnId
          const last = this.transcript[this.transcript.length - 1]
          const isEchoOfLocalText =
            Boolean(last) &&
            last.role === 'user' &&
            last.id.startsWith('u-txt-') &&
            last.text === text &&
            Date.now() - last.timestamp < 15_000
          if (isEchoOfLocalText && last) {
            this.transcript = [
              ...this.transcript.slice(0, -1),
              { ...last, turnId },
            ]
          } else {
            this.transcript = [
              ...this.transcript.slice(-24),
              {
                id: `u-${turnId}-${Date.now()}`,
                role: 'user',
                text,
                turnId,
                timestamp: Date.now(),
              },
            ]
          }
        }
        this.emit()
        break
      }
      case 'assistant_tool': {
        if (turnId < this.activeTurnId) return
        const label = typeof msg.label === 'string' ? msg.label : '正在调用工具'
        this.activeToolLabel = label
        this.playToolEarcon()
        this.emit()
        break
      }
      case 'assistant_delta': {
        if (turnId < this.activeTurnId) return
        const delta = typeof msg.text === 'string' ? msg.text : ''
        if (!delta) return
        this.activeToolLabel = ''
        const last = this.transcript[this.transcript.length - 1]
        if (last && last.role === 'assistant' && last.turnId === turnId) {
          const updated = { ...last, text: last.text + delta, streaming: true }
          this.transcript = [...this.transcript.slice(0, -1), updated]
        } else {
          this.transcript = [
            ...this.transcript.slice(-24),
            {
              id: `a-${turnId}`,
              role: 'assistant',
              text: delta,
              streaming: true,
              turnId,
              timestamp: Date.now(),
            },
          ]
        }
        this.emit()
        break
      }
      case 'assistant_done': {
        if (turnId < this.activeTurnId) return
        const full = typeof msg.text === 'string' ? msg.text : ''
        const last = this.transcript[this.transcript.length - 1]
        if (last && last.role === 'assistant' && last.turnId === turnId) {
          this.transcript = [
            ...this.transcript.slice(0, -1),
            { ...last, text: full || last.text, streaming: false },
          ]
        } else if (full) {
          this.transcript = [
            ...this.transcript.slice(-24),
            {
              id: `a-${turnId}`,
              role: 'assistant',
              text: full,
              streaming: false,
              turnId,
              timestamp: Date.now(),
            },
          ]
        }
        this.activeToolLabel = ''
        this.opts.onTurnCompleted?.()
        this.emit()
        break
      }
      case 'tts_chunk_meta': {
        this.pendingMeta = {
          turnId,
          seq: typeof msg.seq === 'number' ? msg.seq : 0,
          text: typeof msg.text === 'string' ? msg.text : '',
          mime: typeof msg.mime === 'string' ? msg.mime : 'audio/wav',
          sampleRate: typeof msg.sample_rate === 'number' ? msg.sample_rate : 24000,
        }
        break
      }
      case 'tts_done': {
        this.serverTtsDoneForTurn.add(turnId)
        if (this.activeSources.size === 0) {
          if (this.state === 'speaking') {
            this.state = 'idle'
            this.emit()
          }
          this.opts.onPlaybackFinished?.()
        }
        break
      }
      case 'error': {
        const message = typeof msg.message === 'string' ? msg.message : '语音对话出现异常'
        this.error = message
        this.emit()
        break
      }
      default:
        break
    }
  }

  private async startMicrophone(): Promise<void> {
    if (typeof navigator === 'undefined' || !navigator.mediaDevices?.getUserMedia) {
      this.micSupported = false
      this.micActive = false
      this.micNotice =
        '当前页面无法访问麦克风（需 localhost / HTTPS / 桌面端）。你仍可在下方输入文字，智能中枢会直接语音播报回复。'
      this.emit()
      return
    }
    try {
      const stream = await navigator.mediaDevices.getUserMedia({
        audio: {
          echoCancellation: true,
          noiseSuppression: true,
          autoGainControl: true,
          channelCount: 1,
        },
        video: false,
      })
      if (this.disposed) {
        stream.getTracks().forEach((t) => t.stop())
        return
      }
      this.mediaStream = stream
      const Ctx =
        window.AudioContext ||
        (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext
      const ctx = new Ctx()
      this.captureCtx = ctx
      const source = ctx.createMediaStreamSource(stream)

      if (ctx.audioWorklet) {
        const blob = new Blob([WORKLET_CODE], { type: 'application/javascript' })
        this.workletBlobUrl = URL.createObjectURL(blob)
        await ctx.audioWorklet.addModule(this.workletBlobUrl)
        const node = new AudioWorkletNode(ctx, 'astmora-pcm16-capture')
        node.port.onmessage = (e: MessageEvent<{ pcm: ArrayBuffer; rms: number }>) => {
          if (e.data?.pcm) {
            this.handleMicFrame(e.data.pcm, e.data.rms ?? 0)
          }
        }
        source.connect(node)
        // Connect silently to keep audio graph active on Safari/Chromium
        const gain = ctx.createGain()
        gain.gain.value = 0
        node.connect(gain)
        gain.connect(ctx.destination)
        this.workletNode = node
      } else {
        const script = ctx.createScriptProcessor(2048, 1, 1)
        const ratio = ctx.sampleRate / TARGET_SAMPLE_RATE
        let acc: number[] = []
        script.onaudioprocess = (ev) => {
          const input = ev.inputBuffer.getChannelData(0)
          for (let i = 0; i < input.length; i += ratio) {
            const s = input[Math.floor(i)] ?? 0
            acc.push(Math.max(-1, Math.min(1, s)))
            if (acc.length >= FRAME_SAMPLES) {
              const out = new Int16Array(FRAME_SAMPLES)
              let sumSq = 0
              for (let j = 0; j < FRAME_SAMPLES; j++) {
                const f = acc[j]
                sumSq += f * f
                out[j] = f < 0 ? Math.round(f * 32768) : Math.round(f * 32767)
              }
              acc = acc.slice(FRAME_SAMPLES)
              this.handleMicFrame(out.buffer, Math.sqrt(sumSq / FRAME_SAMPLES))
            }
          }
        }
        source.connect(script)
        const gain = ctx.createGain()
        gain.gain.value = 0
        script.connect(gain)
        gain.connect(ctx.destination)
        this.scriptNode = script
      }

      if (ctx.state === 'suspended') {
        await ctx.resume().catch(() => undefined)
      }
      this.micSupported = true
      this.micActive = true
      this.micNotice = ''
      this.emit()
    } catch (err) {
      this.micActive = false
      const msg = err instanceof Error ? err.message : String(err)
      this.micNotice = `麦克风启动失败（${msg}），请检查浏览器权限；仍可使用下方文本快捷对话。`
      this.emit()
    }
  }

  private stopMicrophone(): void {
    this.micActive = false
    if (this.workletNode) {
      try {
        this.workletNode.disconnect()
      } catch {
        // ignore
      }
      this.workletNode = null
    }
    if (this.scriptNode) {
      try {
        this.scriptNode.disconnect()
      } catch {
        // ignore
      }
      this.scriptNode = null
    }
    if (this.captureCtx) {
      void this.captureCtx.close().catch(() => undefined)
      this.captureCtx = null
    }
    if (this.mediaStream) {
      this.mediaStream.getTracks().forEach((t) => t.stop())
      this.mediaStream = null
    }
    if (this.workletBlobUrl) {
      URL.revokeObjectURL(this.workletBlobUrl)
      this.workletBlobUrl = null
    }
  }

  private handleMicFrame(pcm: ArrayBuffer, rms: number): void {
    if (this.disposed || this.micMuted || !this.connected) return

    const frameMs = 40
    const normalized = Math.min(1, rms * 6.5)
    this.userLevel = this.userLevel * 0.6 + normalized * 0.4

    // Maintain pre-roll buffer when not actively streaming
    if (!this.serverListening) {
      this.preRoll.push(pcm)
      if (this.preRoll.length > PRE_ROLL_FRAMES) {
        this.preRoll.shift()
      }
    }

    if (this.mode === 'manual') {
      if (this.manualRecording && (this.serverListening || this.serverVad)) {
        this.sendBinary(pcm)
      }
      this.emit()
      return
    }

    // Server-side neural Silero VAD + Smart Turn full-duplex mode:
    // Gate raw mic PCM while loudspeaker TTS is actively playing (+ echo-tail grace) so platforms
    // without real WebRTC AEC (e.g. Linux WebKitGTK / Tauri) never transcribe their own voice.
    if (this.serverVad) {
      const echoGuarded =
        this.state === 'speaking' ||
        this.activeSources.size > 0 ||
        this.playbackEndTimer !== null
      if (!echoGuarded) {
        this.sendBinary(pcm)
      }
      this.emit()
      return
    }

    // Fallback client RMS VAD mode
    const assistantBusy = this.state === 'speaking' || this.activeSources.size > 0
    if (assistantBusy) {
      // Allow natural barge-in when user speaks clearly over assistant playback
      if (rms >= BARGE_IN_RMS) {
        this.bargeInAccumMs += frameMs
        if (this.bargeInAccumMs >= BARGE_IN_MS) {
          this.bargeInAccumMs = 0
          this.bargeIn()
          this.beginVadUtterance()
        }
      } else {
        this.bargeInAccumMs = Math.max(0, this.bargeInAccumMs - frameMs * 2)
      }
      this.emit()
      return
    }

    // Avoid triggering VAD while transcribing or waiting on a short tool call unless user explicitly clicks
    if (this.state === 'transcribing' || this.state === 'thinking') {
      this.emit()
      return
    }

    if (!this.vadSpeaking) {
      if (rms >= SPEECH_START_RMS) {
        this.vadOnsetMs += frameMs
        if (this.vadOnsetMs >= SPEECH_ONSET_MS) {
          this.beginVadUtterance()
        }
      } else {
        this.vadOnsetMs = 0
      }
    } else {
      this.sendBinary(pcm)
      this.vadUtteranceMs += frameMs
      if (rms < SPEECH_CONT_RMS) {
        this.vadSilenceMs += frameMs
      } else {
        this.vadSilenceMs = 0
      }
      if (this.vadSilenceMs >= SILENCE_COMMIT_MS || this.vadUtteranceMs >= MAX_UTTERANCE_MS) {
        this.vadSpeaking = false
        this.vadOnsetMs = 0
        this.vadSilenceMs = 0
        this.vadUtteranceMs = 0
        this.serverListening = false
        this.sendJson({ type: 'commit_utterance' })
        this.state = 'transcribing'
      }
    }

    this.emit()
  }

  private beginVadUtterance(): void {
    this.vadSpeaking = true
    this.vadOnsetMs = 0
    this.vadSilenceMs = 0
    this.vadUtteranceMs = 0
    this.serverListening = true
    this.partialUserText = ''
    this.error = ''
    this.sendJson({ type: 'start_listening' })
    for (const chunk of this.preRoll) {
      this.sendBinary(chunk)
    }
    this.preRoll = []
    this.state = 'listening'
    this.emit()
  }

  private ensurePlaybackContext(): AudioContext {
    if (!this.playCtx) {
      const Ctx =
        window.AudioContext ||
        (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext
      this.playCtx = new Ctx()
      this.analyser = this.playCtx.createAnalyser()
      this.analyser.fftSize = 256
      this.analyser.connect(this.playCtx.destination)
    }
    if (this.playCtx.state === 'suspended') {
      void this.playCtx.resume().catch(() => undefined)
    }
    return this.playCtx
  }

  private enqueueAudioChunk(meta: PendingTtsMeta, rawBuffer: ArrayBuffer): void {
    if (!this.ttsEnabled || meta.turnId < this.activeTurnId) return
    const gen = this.playbackGen
    const ctx = this.ensurePlaybackContext()

    this.decodeChain = this.decodeChain
      .then(async () => {
        if (this.disposed || gen !== this.playbackGen || meta.turnId < this.activeTurnId) {
          return
        }
        let audioBuffer: AudioBuffer
        if (meta.mime.includes('pcm')) {
          const int16 = new Int16Array(rawBuffer)
          audioBuffer = ctx.createBuffer(1, int16.length, meta.sampleRate || 24000)
          const ch = audioBuffer.getChannelData(0)
          for (let i = 0; i < int16.length; i++) {
            ch[i] = int16[i] / 32768
          }
        } else {
          audioBuffer = await ctx.decodeAudioData(rawBuffer.slice(0))
        }
        if (this.disposed || gen !== this.playbackGen || meta.turnId < this.activeTurnId) {
          return
        }
        if (ctx.state === 'suspended') {
          await ctx.resume().catch(() => undefined)
        }
        const src = ctx.createBufferSource()
        src.buffer = audioBuffer
        src.connect(this.analyser ?? ctx.destination)

        const now = ctx.currentTime
        const startAt = Math.max(now + 0.015, this.nextPlayTime)
        this.nextPlayTime = startAt + audioBuffer.duration
        const wasIdle = this.activeSources.size === 0
        if (this.playbackEndTimer !== null) {
          window.clearTimeout(this.playbackEndTimer)
          this.playbackEndTimer = null
        }
        this.activeSources.add(src)
        if (wasIdle) {
          this.reportAssistantPlayback(true)
        }
        this.state = 'speaking'
        this.emit()

        src.onended = () => {
          this.activeSources.delete(src)
          if (this.activeSources.size === 0 && !this.disposed) {
            this.assistantLevel = 0
            // Hold acoustic echo-tail grace for 700ms after loudspeaker audio stops so PipeWire/ALSA
            // hardware output buffers and room reverb of the last TTS syllable are never transcribed back.
            if (this.playbackEndTimer !== null) {
              window.clearTimeout(this.playbackEndTimer)
            }
            this.playbackEndTimer = window.setTimeout(() => {
              this.playbackEndTimer = null
              if (!this.disposed && this.activeSources.size === 0) {
                this.reportAssistantPlayback(false)
              }
            }, 700)
            if (this.serverTtsDoneForTurn.has(meta.turnId)) {
              if (this.state === 'speaking') {
                this.state = 'idle'
              }
              this.opts.onPlaybackFinished?.()
            }
            this.emit()
          }
        }
        src.start(startAt)
      })
      .catch(() => {
        // Ignore decode errors from cancelled/empty audio chunks
      })
  }

  private reportAssistantPlayback(speaking: boolean): void {
    if (this.lastReportedPlayback === speaking) return
    this.lastReportedPlayback = speaking
    if (this.serverVad) {
      this.sendJson({ type: 'assistant_playback', speaking })
    }
  }

  private stopPlayback(): void {
    this.playbackGen += 1
    this.pendingMeta = null
    this.nextPlayTime = 0
    for (const src of this.activeSources) {
      try {
        src.onended = null
        src.stop()
        src.disconnect()
      } catch {
        // ignore
      }
    }
    if (this.playbackEndTimer !== null) {
      window.clearTimeout(this.playbackEndTimer)
      this.playbackEndTimer = null
    }
    this.activeSources.clear()
    this.reportAssistantPlayback(false)
    this.assistantLevel = 0
  }

  private playToolEarcon(): void {
    if (!this.ttsEnabled) return
    try {
      const ctx = this.ensurePlaybackContext()
      const now = ctx.currentTime
      const osc = ctx.createOscillator()
      const gain = ctx.createGain()
      osc.type = 'sine'
      osc.frequency.setValueAtTime(528, now)
      osc.frequency.exponentialRampToValueAtTime(660, now + 0.11)
      gain.gain.setValueAtTime(0.0001, now)
      gain.gain.exponentialRampToValueAtTime(0.045, now + 0.025)
      gain.gain.exponentialRampToValueAtTime(0.0001, now + 0.16)
      osc.connect(gain)
      gain.connect(ctx.destination)
      osc.start(now)
      osc.stop(now + 0.18)
    } catch {
      // ignore earcon errors
    }
  }

  private startAssistantMeterLoop(): void {
    const data = new Uint8Array(128)
    const tick = () => {
      if (this.disposed) return
      if (this.analyser && this.activeSources.size > 0) {
        this.analyser.getByteTimeDomainData(data)
        let sumSq = 0
        for (let i = 0; i < data.length; i++) {
          const v = (data[i] - 128) / 128
          sumSq += v * v
        }
        const rms = Math.sqrt(sumSq / data.length)
        const next = Math.min(1, rms * 4.5)
        if (Math.abs(next - this.assistantLevel) > 0.02) {
          this.assistantLevel = this.assistantLevel * 0.55 + next * 0.45
          this.emit()
        }
      }
      this.levelRaf = requestAnimationFrame(tick)
    }
    this.levelRaf = requestAnimationFrame(tick)
  }

  private sendJson(payload: Record<string, unknown>): void {
    if (this.ws?.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify(payload))
    }
  }

  private sendBinary(buf: ArrayBuffer): void {
    if (this.ws?.readyState === WebSocket.OPEN) {
      this.ws.send(buf)
    }
  }
}
