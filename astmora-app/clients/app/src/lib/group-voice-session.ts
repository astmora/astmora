import {
  type GroupVoiceLevelView,
  type GroupVoiceRoomSnapshot,
} from '@/api'
import { isTauriDesktop, websocketUrl } from '@/server-base'
import { VoiceDenoiser16k } from './voice-denoiser'

async function invokeDesktopCmd<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const win = window as unknown as {
    __TAURI__?: { core?: { invoke?: (c: string, a?: Record<string, unknown>) => Promise<T> } }
    __TAURI_INTERNALS__?: { invoke?: (c: string, a?: Record<string, unknown>) => Promise<T> }
  }
  const fn = win.__TAURI__?.core?.invoke ?? win.__TAURI_INTERNALS__?.invoke
  if (typeof fn !== 'function') {
    throw new Error('Tauri IPC 不可用')
  }
  return fn(cmd, args)
}

const TARGET_SAMPLE_RATE = 16_000
const FRAME_SAMPLES = 320 // 20ms @ 16kHz

export const SCREEN_CODEC_H264 = 1
export const SCREEN_CODEC_JPEG = 2
const SCREEN_HEADER_LEN = 16
const SCREEN_FLAG_KEYFRAME = 0x01

export type ScreenVideoFrame = {
  codec: number
  isKeyframe: boolean
  width: number
  height: number
  seq: number
  payload: Uint8Array
}

export type DesktopDisplayOption = {
  id: number
  name: string
  label: string
  width: number
  height: number
  primary: boolean
  is_virtual: boolean
}

export async function listDesktopScreenDisplays(): Promise<DesktopDisplayOption[]> {
  if (!isTauriDesktop()) return []
  try {
    const res = await invokeDesktopCmd<DesktopDisplayOption[]>('list_group_screen_displays')
    return Array.isArray(res) ? res : []
  } catch {
    return []
  }
}

export function encodeScreenVideoFrame(
  codec: number,
  isKeyframe: boolean,
  width: number,
  height: number,
  seq: number,
  payload: Uint8Array,
): Uint8Array {
  const out = new Uint8Array(SCREEN_HEADER_LEN + payload.byteLength)
  out[0] = 0x41 // A
  out[1] = 0x56 // V
  out[2] = 0x53 // S
  out[3] = 0x43 // C
  out[4] = 1 // version
  out[5] = codec & 0xff
  out[6] = isKeyframe ? SCREEN_FLAG_KEYFRAME : 0
  out[7] = 0
  const view = new DataView(out.buffer, out.byteOffset, SCREEN_HEADER_LEN)
  view.setUint16(8, Math.max(1, Math.min(65535, width)), false)
  view.setUint16(10, Math.max(1, Math.min(65535, height)), false)
  view.setUint32(12, seq >>> 0, false)
  out.set(payload, SCREEN_HEADER_LEN)
  return out
}

export function parseScreenVideoFrame(buf: ArrayBuffer): ScreenVideoFrame | null {
  if (buf.byteLength <= SCREEN_HEADER_LEN) return null
  const bytes = new Uint8Array(buf)
  if (
    bytes[0] !== 0x41 ||
    bytes[1] !== 0x56 ||
    bytes[2] !== 0x53 ||
    bytes[3] !== 0x43 ||
    bytes[4] !== 1
  ) {
    return null
  }
  const codec = bytes[5]
  if (codec !== SCREEN_CODEC_H264 && codec !== SCREEN_CODEC_JPEG) return null
  const view = new DataView(buf, 0, SCREEN_HEADER_LEN)
  const width = view.getUint16(8, false)
  const height = view.getUint16(10, false)
  if (width === 0 || height === 0) return null
  const seq = view.getUint32(12, false)
  const isKeyframe = (bytes[6] & SCREEN_FLAG_KEYFRAME) !== 0 || codec === SCREEN_CODEC_JPEG
  return {
    codec,
    isKeyframe,
    width,
    height,
    seq,
    payload: bytes.subarray(SCREEN_HEADER_LEN),
  }
}

function fitEvenDimensions(srcW: number, srcH: number, maxW = 1280, maxH = 720): [number, number] {
  const safeW = Math.max(2, Math.round(srcW || maxW))
  const safeH = Math.max(2, Math.round(srcH || maxH))
  const scale = Math.min(1, maxW / safeW, maxH / safeH)
  const w = Math.max(16, Math.floor((safeW * scale) / 2) * 2)
  const h = Math.max(16, Math.floor((safeH * scale) / 2) * 2)
  return [w, h]
}

function downsampleTo16kPcm16(input: Float32Array, inputSampleRate: number): Int16Array {
  if (inputSampleRate === TARGET_SAMPLE_RATE) {
    const out = new Int16Array(input.length)
    for (let i = 0; i < input.length; i++) {
      const s = Math.max(-1, Math.min(1, input[i]))
      out[i] = s < 0 ? Math.round(s * 32768) : Math.round(s * 32767)
    }
    return out
  }
  const ratio = inputSampleRate / TARGET_SAMPLE_RATE
  const outLen = Math.max(1, Math.floor(input.length / ratio))
  const out = new Int16Array(outLen)
  let offsetResult = 0
  let offsetBuffer = 0
  while (offsetResult < outLen) {
    const nextOffsetBuffer = Math.min(input.length, Math.round((offsetResult + 1) * ratio))
    let sum = 0
    let count = 0
    for (let i = offsetBuffer; i < nextOffsetBuffer; i++) {
      sum += input[i]
      count++
    }
    const sample = count > 0 ? sum / count : 0
    const clamped = Math.max(-1, Math.min(1, sample))
    out[offsetResult] = clamped < 0 ? Math.round(clamped * 32768) : Math.round(clamped * 32767)
    offsetResult++
    offsetBuffer = nextOffsetBuffer
  }
  return out
}

export type GroupVoiceSessionCallbacks = {
  onStateChange?: (state: 'connecting' | 'connected' | 'ended' | 'error', error?: string) => void
  onMicStatus?: (micReady: boolean, notice?: string) => void
  onRoomUpdate?: (room: GroupVoiceRoomSnapshot) => void
  onLevels?: (levels: GroupVoiceLevelView[]) => void
  onRoomEnded?: (reason: string) => void
  onScreenFrame?: (frame: ScreenVideoFrame) => void
  onScreenShareChange?: (sharing: boolean, localStream: MediaStream | null, notice?: string) => void
}

/**
 * Full-duplex Web/Desktop group voice session:
 * - Connects to `/api/groups/{id}/voice/ws` first so the user always joins the room cleanly
 * - Initializes AudioContext + getUserMedia (AEC + NS + AGC) without tearing down the call if mic fails
 *   (falls back gracefully to listen-only muted mode with a retryable notice)
 * - Streams 20ms 16kHz Mono PCM16 frames uplink and plays N-1 mixed downlink seamlessly
 */
export class GroupVoiceSession {
  private readonly groupId: string
  private readonly label?: string
  private readonly cb: GroupVoiceSessionCallbacks

  private ws: WebSocket | null = null
  private audioCtx: AudioContext | null = null
  private mediaStream: MediaStream | null = null
  private sourceNode: MediaStreamAudioSourceNode | null = null
  private micHpfNode: BiquadFilterNode | null = null
  private micLpfNode: BiquadFilterNode | null = null
  private processorNode: ScriptProcessorNode | null = null
  private muteGain: GainNode | null = null
  private micDenoiser = new VoiceDenoiser16k()

  // Continuous downlink ring-buffer playback (eliminates 20ms BufferSource boundary clicks/buzz)
  private playRing = new Float32Array(8192)
  private playReadPos = 0
  private playWritePos = 0
  private playBuffered = 0
  private playPrimed = false
  private playPhase = 0
  private playLastSample = 0
  private playOutputRms = 0
  private playNode: ScriptProcessorNode | null = null

  private pcmRemainder: number[] = []
  private muted = false
  private speakerMuted = false
  private micReady = false
  private closed = false
  private clientId = ''

  // Screen sharing sender state
  private screenStream: MediaStream | null = null
  private screenVideoEl: HTMLVideoElement | null = null
  private screenCanvas: HTMLCanvasElement | null = null
  private screenEncoder: VideoEncoder | null = null
  private screenTimer: number | null = null
  private screenReaderCancel: (() => void) | null = null
  private nativeScreenWs: WebSocket | null = null
  private screenAudioSource: MediaStreamAudioSourceNode | null = null
  private screenAudioLpf: BiquadFilterNode | null = null
  private screenAudioProcessor: ScriptProcessorNode | null = null
  private screenAudioGain: GainNode | null = null
  private screenAudioRemainder: number[] = []
  private screenAudioPendingFrames: Int16Array[] = []
  private screenAudioActive = false
  private screenSharing = false
  private screenSeq = 0
  private screenForceKeyframe = false
  private screenWidth = 0
  private screenHeight = 0
  private screenCodec = SCREEN_CODEC_H264
  private screenJpegBusy = false

  constructor(groupId: string, cb: GroupVoiceSessionCallbacks, label?: string) {
    this.groupId = groupId
    this.cb = cb
    this.label = label
  }

  getClientId(): string {
    return this.clientId
  }

  isScreenSharing(): boolean {
    return this.screenSharing
  }

  isMuted(): boolean {
    return this.muted
  }

  isSpeakerMuted(): boolean {
    return this.speakerMuted
  }

  isMicReady(): boolean {
    return this.micReady
  }

  private ensureAudioContext(): AudioContext | null {
    if (this.audioCtx) {
      if (this.audioCtx.state === 'suspended') {
        void this.audioCtx.resume().catch(() => {})
      }
      return this.audioCtx
    }
    try {
      const AudioCtx =
        window.AudioContext ||
        (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext
      // Use native device sample rate instead of forcing 48000Hz (avoids NotSupportedError on WebKitGTK/PipeWire)
      const ctx = new AudioCtx()
      this.audioCtx = ctx
      if (ctx.state === 'suspended') {
        void ctx.resume().catch(() => {})
      }
      return ctx
    } catch {
      return null
    }
  }

  async initMicrophone(): Promise<boolean> {
    if (this.closed) return false
    if (this.mediaStream && this.micReady) return true

    const ctx = this.ensureAudioContext()
    if (!ctx) {
      this.micReady = false
      this.cb.onMicStatus?.(false, '音频引擎初始化失败（当前静音旁听）')
      return false
    }

    if (typeof navigator === 'undefined' || !navigator.mediaDevices?.getUserMedia) {
      this.micReady = false
      this.muted = true
      this.cb.onMicStatus?.(
        false,
        '当前窗口未启用麦克风接口（已切为静音旁听，仍可收听他人声音）',
      )
      return false
    }

    try {
      const stream = await navigator.mediaDevices.getUserMedia({
        audio: {
          channelCount: 1,
          echoCancellation: true,
          noiseSuppression: true,
          autoGainControl: true,
        },
        video: false,
      })
      if (this.closed) {
        stream.getTracks().forEach((t) => t.stop())
        return false
      }
      this.mediaStream = stream
      this.micDenoiser.reset()
      const source = ctx.createMediaStreamSource(stream)
      // 120Hz HPF kills fan motor hum & chassis vibration before spectral denoising
      const hpf = ctx.createBiquadFilter()
      hpf.type = 'highpass'
      hpf.frequency.value = 120
      hpf.Q.value = 0.707
      const lpf = ctx.createBiquadFilter()
      lpf.type = 'lowpass'
      lpf.frequency.value = 7200
      lpf.Q.value = 0.707
      const processor = ctx.createScriptProcessor(1024, 1, 1)
      const silentGain = ctx.createGain()
      silentGain.gain.value = 0

      processor.onaudioprocess = (ev) => {
        if (this.closed || this.muted || !this.ws || this.ws.readyState !== WebSocket.OPEN) {
          return
        }
        const ch0 = ev.inputBuffer.getChannelData(0)
        const rawPcm16 = downsampleTo16kPcm16(ch0, ctx.sampleRate)
        const pcm16 = this.micDenoiser.processPcm16(rawPcm16, this.playOutputRms)
        for (let i = 0; i < pcm16.length; i++) {
          this.pcmRemainder.push(pcm16[i])
        }
        while (this.pcmRemainder.length >= FRAME_SAMPLES) {
          const frame = new Int16Array(FRAME_SAMPLES)
          for (let i = 0; i < FRAME_SAMPLES; i++) {
            frame[i] = this.pcmRemainder[i]
          }
          this.pcmRemainder.splice(0, FRAME_SAMPLES)
          const sysFrame = this.screenAudioActive ? this.screenAudioPendingFrames.shift() : undefined
          if (sysFrame) {
            for (let i = 0; i < FRAME_SAMPLES; i++) {
              const mixed = frame[i] + sysFrame[i]
              frame[i] = mixed > 32767 ? 32767 : mixed < -32768 ? -32768 : mixed
            }
          }
          if (this.ws && this.ws.readyState === WebSocket.OPEN) {
            this.ws.send(frame.buffer)
          }
        }
      }

      source.connect(hpf)
      hpf.connect(lpf)
      lpf.connect(processor)
      processor.connect(silentGain)
      silentGain.connect(ctx.destination)

      this.sourceNode = source
      this.micHpfNode = hpf
      this.micLpfNode = lpf
      this.processorNode = processor
      this.muteGain = silentGain
      this.micReady = true
      this.cb.onMicStatus?.(true)
      return true
    } catch (err) {
      const msg = err instanceof Error ? err.message : '权限被拒绝或未找到麦克风'
      this.micReady = false
      this.muted = true
      if (this.ws && this.ws.readyState === WebSocket.OPEN) {
        this.ws.send(JSON.stringify({ type: 'mute', muted: true }))
      }
      this.cb.onMicStatus?.(false, `麦克风不可用（${msg}），当前以静音旁听模式通话`)
      return false
    }
  }

  async connect(initialMuted = false): Promise<void> {
    this.muted = initialMuted
    this.closed = false
    this.cb.onStateChange?.('connecting')

    // Prepare playback AudioContext during user gesture so downlink audio plays immediately.
    this.ensureAudioContext()

    const params = new URLSearchParams()
    if (this.label && this.label.trim()) {
      params.set('label', this.label.trim())
    }
    if (initialMuted) {
      params.set('muted', 'true')
    }
    const qs = params.toString()
    const url = websocketUrl(
      `/api/groups/${encodeURIComponent(this.groupId)}/voice/ws${qs ? `?${qs}` : ''}`,
    )

    const ws = new WebSocket(url)
    ws.binaryType = 'arraybuffer'
    this.ws = ws

    ws.onopen = () => {
      if (this.closed) {
        ws.close()
        return
      }
      this.cb.onStateChange?.('connected')
      if (!this.muted) {
        void this.initMicrophone()
      }
    }

    ws.onmessage = (event) => {
      if (this.closed) return
      if (event.data instanceof ArrayBuffer) {
        const videoFrame = parseScreenVideoFrame(event.data)
        if (videoFrame) {
          this.cb.onScreenFrame?.(videoFrame)
        } else {
          this.enqueueDownlinkPcm16(event.data)
        }
        return
      }
      if (typeof event.data === 'string') {
        try {
          const msg = JSON.parse(event.data) as {
            type?: string
            client_id?: string
            room?: GroupVoiceRoomSnapshot
            levels?: GroupVoiceLevelView[]
            reason?: string
            error?: string
          }
          if (msg.type === 'ready') {
            if (msg.client_id) this.clientId = msg.client_id
            if (msg.room) this.cb.onRoomUpdate?.(msg.room)
          } else if (msg.type === 'room_state' && msg.room) {
            this.cb.onRoomUpdate?.(msg.room)
          } else if (msg.type === 'speaking_levels' && Array.isArray(msg.levels)) {
            this.cb.onLevels?.(msg.levels)
          } else if (msg.type === 'request_keyframe') {
            this.screenForceKeyframe = true
            if (this.nativeScreenWs && this.nativeScreenWs.readyState === WebSocket.OPEN) {
              this.nativeScreenWs.send(JSON.stringify({ type: 'request_keyframe' }))
            }
          } else if (msg.type === 'screen_share_stopped') {
            this.stopScreenShare(false, msg.reason || '其他成员开始了屏幕共享')
          } else if (msg.type === 'room_ended') {
            this.cb.onRoomEnded?.(msg.reason || '语音通话已结束')
            this.disconnect()
          } else if (msg.type === 'error') {
            this.cb.onStateChange?.('error', msg.error || '群语音连接失败')
          }
        } catch {
          // ignore malformed control frame
        }
      }
    }

    ws.onerror = () => {
      if (!this.closed) {
        this.cb.onStateChange?.('error', '群语音 WebSocket 连接失败，请确认服务端已更新并在线')
      }
    }

    ws.onclose = (ev) => {
      if (!this.closed) {
        this.closed = true
        this.cleanupAudio()
        if (ev.code === 1000) {
          this.cb.onStateChange?.('ended')
        } else {
          this.cb.onStateChange?.('error', `语音通道已断开 (code=${ev.code})`)
        }
      }
    }
  }

  async setMuted(muted: boolean): Promise<void> {
    if (!muted && !this.micReady) {
      const ok = await this.initMicrophone()
      if (!ok) return
    }
    this.muted = muted
    if (muted) {
      this.pcmRemainder = []
    }
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ type: 'mute', muted }))
    }
  }

  setSpeakerMuted(muted: boolean): void {
    this.speakerMuted = muted
  }

  invite(accountIds: string[], nodeIds: string[] = []): void {
    if (accountIds.length === 0 && nodeIds.length === 0) return
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(
        JSON.stringify({ type: 'invite', account_ids: accountIds, node_ids: nodeIds }),
      )
    }
  }

  requestScreenKeyframe(): void {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ type: 'request_keyframe' }))
    }
  }

  async startScreenShare(opts?: { display?: string; displayId?: number }): Promise<boolean> {
    if (this.closed || !this.ws || this.ws.readyState !== WebSocket.OPEN) {
      this.cb.onScreenShareChange?.(false, null, '尚未连接到群通话房间')
      return false
    }
    if (this.screenSharing) {
      if (opts && (opts.display !== undefined || opts.displayId !== undefined)) {
        // Switching monitor mid-share: detach old WS locally without firing an async stop IPC
        // (start_group_screen_share atomically stops the previous stream in Rust before starting the new one).
        if (this.nativeScreenWs) {
          const oldWs = this.nativeScreenWs
          this.nativeScreenWs = null
          try {
            oldWs.onclose = null
            oldWs.onmessage = null
            oldWs.close()
          } catch {
            // ignore
          }
        }
        this.screenSharing = false
      } else {
        return true
      }
    }

    // Prefer native Rust hardware screen capture (astmora-control: Wayland/niri/X11/WGC + VAAPI/x264/MFT)
    // inside Tauri Desktop — bypasses Linux WebKitGTK missing getDisplayMedia and delivers Remote-Control-grade 1080p30 H.264.
    if (isTauriDesktop()) {
      const startedNative = await this.startNativeTauriScreenShare(opts)
      if (startedNative) return true
    }

    if (typeof navigator === 'undefined' || !navigator.mediaDevices?.getDisplayMedia) {
      this.cb.onScreenShareChange?.(
        false,
        null,
        '当前浏览器环境不支持采集屏幕（非 HTTPS 局域网地址会被浏览器限制，请用桌面端 / localhost / HTTPS 访问，观看他人共享不受影响）',
      )
      return false
    }

    let stream: MediaStream
    const videoConstraints: MediaTrackConstraints = {
      width: { ideal: 1920, max: 2560 },
      height: { ideal: 1080, max: 1440 },
      frameRate: { ideal: 30, max: 60 },
    }
    try {
      // Request system / tab audio alongside video; fall back to video-only if portal/browser rejects audio
      try {
        stream = await navigator.mediaDevices.getDisplayMedia({
          video: videoConstraints,
          audio: {
            echoCancellation: false,
            noiseSuppression: false,
            autoGainControl: false,
          } as MediaTrackConstraints,
        })
      } catch (audioErr) {
        const errMsg = audioErr instanceof Error ? audioErr.message : ''
        if (/cancel|abort|denied|notallowed/i.test(errMsg)) {
          throw audioErr
        }
        stream = await navigator.mediaDevices.getDisplayMedia({
          video: videoConstraints,
          audio: false,
        })
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : '已取消屏幕共享'
      if (!/cancel|abort|denied|notallowed/i.test(msg)) {
        this.cb.onScreenShareChange?.(false, null, `开启屏幕共享失败：${msg}`)
      }
      return false
    }

    if (this.closed) {
      stream.getTracks().forEach((t) => t.stop())
      return false
    }

    const track = stream.getVideoTracks()[0]
    if (!track) {
      stream.getTracks().forEach((t) => t.stop())
      return false
    }

    // Hint browser compositor that screen capture contains crisp text/UI detail
    if ('contentHint' in track) {
      try {
        track.contentHint = 'detail'
      } catch {
        // ignore unsupported contentHint
      }
    }

    this.screenStream = stream
    this.screenSharing = true
    this.screenSeq = 0
    this.screenForceKeyframe = true
    this.attachScreenAudioTrack(stream)

    track.addEventListener('ended', () => {
      if (this.screenSharing) {
        this.stopScreenShare(true)
      }
    })

    const video = document.createElement('video')
    video.muted = true
    video.playsInline = true
    video.srcObject = stream
    this.screenVideoEl = video
    try {
      await video.play()
    } catch {
      // continue; readyState will still populate
    }

    const settings = track.getSettings?.() || {}
    const srcW = video.videoWidth || settings.width || 1920
    const srcH = video.videoHeight || settings.height || 1080
    const [encW, encH] = fitEvenDimensions(srcW, srcH, 1920, 1080)
    const targetFps = 30
    const targetBitrate = encW * encH >= 1920 * 1000 ? 6_000_000 : 4_000_000
    this.screenWidth = encW
    this.screenHeight = encH

    let useWebCodecs = false
    if (typeof VideoEncoder === 'function' && typeof VideoFrame === 'function') {
      const codecCandidates = ['avc1.64002a', 'avc1.4d002a', 'avc1.42e028', 'avc1.42001f']
      const accelCandidates: HardwareAcceleration[] = ['prefer-hardware', 'no-preference']
      let chosenConfig: VideoEncoderConfig | null = null
      for (const hardwareAcceleration of accelCandidates) {
        for (const codec of codecCandidates) {
          const cfg: VideoEncoderConfig = {
            codec,
            width: encW,
            height: encH,
            bitrate: targetBitrate,
            framerate: targetFps,
            bitrateMode: 'variable',
            hardwareAcceleration,
            latencyMode: 'realtime',
            avc: { format: 'annexb' },
          }
          try {
            const support = await VideoEncoder.isConfigSupported(cfg)
            if (support.supported) {
              chosenConfig = cfg
              break
            }
          } catch {
            // try next candidate
          }
        }
        if (chosenConfig) break
      }

      if (chosenConfig) {
        try {
          const encoder = new VideoEncoder({
            output: (chunk) => {
              if (!this.screenSharing || !this.ws || this.ws.readyState !== WebSocket.OPEN) return
              const isKey = chunk.type === 'key'
              if (this.ws.bufferedAmount > 2_500_000) {
                if (!isKey) {
                  // Never silently drop a P-frame without forcing immediate IDR resync
                  this.screenForceKeyframe = true
                  return
                }
              }
              const raw = new Uint8Array(chunk.byteLength)
              chunk.copyTo(raw)
              const seq = ++this.screenSeq
              const pkt = encodeScreenVideoFrame(
                SCREEN_CODEC_H264,
                isKey,
                this.screenWidth,
                this.screenHeight,
                seq,
                raw,
              )
              this.ws.send(pkt.buffer)
            },
            error: () => {
              if (this.screenSharing) {
                this.switchScreenToJpegFallback()
              }
            },
          })
          encoder.configure(chosenConfig)
          this.screenEncoder = encoder
          this.screenCodec = SCREEN_CODEC_H264
          useWebCodecs = true
        } catch {
          useWebCodecs = false
        }
      }
    }

    if (!useWebCodecs) {
      this.screenCodec = SCREEN_CODEC_JPEG
    }

    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(
        JSON.stringify({
          type: 'screen_share',
          sharing: true,
          width: encW,
          height: encH,
          codec: this.screenCodec,
        }),
      )
    }

    this.cb.onScreenShareChange?.(true, stream)

    if (useWebCodecs) {
      const TrackProcessorCtor = (
        globalThis as unknown as {
          MediaStreamTrackProcessor?: new (init: {
            track: MediaStreamTrack
          }) => { readable: ReadableStream<VideoFrame> }
        }
      ).MediaStreamTrackProcessor

      let frameCount = 0
      const needScale = srcW !== encW || srcH !== encH
      let scaleCanvas: HTMLCanvasElement | null = null
      let scaleCtx: CanvasRenderingContext2D | null = null
      if (needScale) {
        scaleCanvas = document.createElement('canvas')
        scaleCanvas.width = encW
        scaleCanvas.height = encH
        this.screenCanvas = scaleCanvas
        scaleCtx = scaleCanvas.getContext('2d', { alpha: false })
        if (scaleCtx) {
          scaleCtx.imageSmoothingEnabled = true
          scaleCtx.imageSmoothingQuality = 'high'
        }
      }

      const encodeOneFrame = (vf: VideoFrame) => {
        if (!this.screenSharing || !this.screenEncoder || this.screenEncoder.state !== 'configured') {
          vf.close()
          return
        }
        if (this.screenEncoder.encodeQueueSize >= 3 || (this.ws && this.ws.bufferedAmount > 2_000_000)) {
          vf.close()
          return
        }
        const keyFrame = this.screenForceKeyframe || frameCount % (targetFps * 2) === 0
        this.screenForceKeyframe = false
        frameCount += 1
        try {
          if (
            scaleCanvas &&
            scaleCtx &&
            (vf.codedWidth !== encW || vf.codedHeight !== encH)
          ) {
            scaleCtx.drawImage(vf, 0, 0, encW, encH)
            const scaled = new VideoFrame(scaleCanvas, {
              timestamp: vf.timestamp || Math.round(performance.now() * 1000),
            })
            vf.close()
            this.screenEncoder.encode(scaled, { keyFrame })
            scaled.close()
          } else {
            this.screenEncoder.encode(vf, { keyFrame })
            vf.close()
          }
        } catch {
          try {
            vf.close()
          } catch {
            // ignore
          }
        }
      }

      if (typeof TrackProcessorCtor === 'function') {
        // Zero-copy compositor VideoFrame stream (Chromium / Tauri WebView2 / Edge)
        let cancelled = false
        let lastFrameMs = 0
        const processor = new TrackProcessorCtor({ track })
        const reader = processor.readable.getReader()
        this.screenReaderCancel = () => {
          cancelled = true
          void reader.cancel().catch(() => {})
        }
        void (async () => {
          while (!cancelled && this.screenSharing) {
            let res: ReadableStreamReadResult<VideoFrame>
            try {
              res = await reader.read()
            } catch {
              break
            }
            if (res.done || !res.value) break
            const nowMs = performance.now()
            if (nowMs - lastFrameMs < 28 && !this.screenForceKeyframe) {
              res.value.close()
              continue
            }
            lastFrameMs = nowMs
            encodeOneFrame(res.value)
          }
          try {
            reader.releaseLock()
          } catch {
            // ignore
          }
        })()
      } else {
        // Fallback: direct VideoFrame(video) at 30fps without unnecessary 2D canvas copy
        this.screenTimer = window.setInterval(() => {
          if (!this.screenSharing || !this.screenVideoEl || this.screenVideoEl.readyState < 2) return
          try {
            const vf = new VideoFrame(this.screenVideoEl, {
              timestamp: Math.round(performance.now() * 1000),
            })
            encodeOneFrame(vf)
          } catch {
            // ignore transient frame capture error
          }
        }, 33)
      }
    } else {
      this.startScreenJpegLoop()
    }

    return true
  }

  private switchScreenToJpegFallback(): void {
    this.screenReaderCancel?.()
    this.screenReaderCancel = null
    try {
      this.screenEncoder?.close()
    } catch {
      // ignore
    }
    this.screenEncoder = null
    if (this.screenTimer !== null) {
      window.clearInterval(this.screenTimer)
      this.screenTimer = null
    }
    this.screenCodec = SCREEN_CODEC_JPEG
    this.startScreenJpegLoop()
  }

  private startScreenJpegLoop(): void {
    const [jw, jh] = fitEvenDimensions(
      this.screenWidth || 1600,
      this.screenHeight || 900,
      1600,
      900,
    )
    const canvas = this.screenCanvas || document.createElement('canvas')
    canvas.width = jw
    canvas.height = jh
    this.screenCanvas = canvas
    const ctx = canvas.getContext('2d', { alpha: false })
    if (ctx) {
      ctx.imageSmoothingEnabled = true
      ctx.imageSmoothingQuality = 'high'
    }
    this.screenTimer = window.setInterval(() => {
      if (!this.screenSharing || this.screenJpegBusy || !this.ws || this.ws.readyState !== WebSocket.OPEN) {
        return
      }
      if (!this.screenVideoEl || this.screenVideoEl.readyState < 2 || !ctx) return
      if (this.ws.bufferedAmount > 1_200_000) return
      this.screenJpegBusy = true
      try {
        ctx.drawImage(this.screenVideoEl, 0, 0, canvas.width, canvas.height)
        canvas.toBlob(
          (blob) => {
            if (!blob || !this.screenSharing || !this.ws || this.ws.readyState !== WebSocket.OPEN) {
              this.screenJpegBusy = false
              return
            }
            void blob
              .arrayBuffer()
              .then((ab) => {
                if (!this.screenSharing || !this.ws || this.ws.readyState !== WebSocket.OPEN) return
                const seq = ++this.screenSeq
                const pkt = encodeScreenVideoFrame(
                  SCREEN_CODEC_JPEG,
                  true,
                  canvas.width,
                  canvas.height,
                  seq,
                  new Uint8Array(ab),
                )
                this.ws.send(pkt.buffer)
              })
              .finally(() => {
                this.screenJpegBusy = false
              })
          },
          'image/jpeg',
          0.82,
        )
      } catch {
        this.screenJpegBusy = false
      }
    }, 66)
  }

  private attachScreenAudioTrack(stream: MediaStream): void {
    this.detachScreenAudioTrack()
    const audioTracks = stream.getAudioTracks()
    if (audioTracks.length === 0) return
    const ctx = this.ensureAudioContext()
    if (!ctx) return
    try {
      const audioStream = new MediaStream(audioTracks)
      const source = ctx.createMediaStreamSource(audioStream)
      // Anti-aliasing 7.2kHz lowpass filter before 16kHz downsampling
      const lpf = ctx.createBiquadFilter()
      lpf.type = 'lowpass'
      lpf.frequency.value = 7200
      lpf.Q.value = 0.707
      const processor = ctx.createScriptProcessor(1024, 1, 1)
      const silentGain = ctx.createGain()
      silentGain.gain.value = 0

      this.screenAudioRemainder = []
      this.screenAudioPendingFrames = []
      this.screenAudioActive = true

      processor.onaudioprocess = (ev) => {
        if (this.closed || !this.screenSharing || !this.ws || this.ws.readyState !== WebSocket.OPEN) {
          return
        }
        const ch0 = ev.inputBuffer.getChannelData(0)
        const pcm16 = downsampleTo16kPcm16(ch0, ctx.sampleRate)
        for (let i = 0; i < pcm16.length; i++) {
          this.screenAudioRemainder.push(pcm16[i])
        }
        while (this.screenAudioRemainder.length >= FRAME_SAMPLES) {
          const frame = new Int16Array(FRAME_SAMPLES)
          for (let i = 0; i < FRAME_SAMPLES; i++) {
            frame[i] = this.screenAudioRemainder[i]
          }
          this.screenAudioRemainder.splice(0, FRAME_SAMPLES)
          // Only queue for mic mixing when mic is live AND unmuted; otherwise stream directly on its own steady clock
          if (this.micReady && this.processorNode && !this.muted) {
            if (this.screenAudioPendingFrames.length >= 6) {
              this.screenAudioPendingFrames.shift()
            }
            this.screenAudioPendingFrames.push(frame)
          } else if (this.ws && this.ws.readyState === WebSocket.OPEN) {
            this.screenAudioPendingFrames = []
            this.ws.send(frame.buffer)
          }
        }
      }

      source.connect(lpf)
      lpf.connect(processor)
      processor.connect(silentGain)
      silentGain.connect(ctx.destination)
      this.screenAudioSource = source
      this.screenAudioLpf = lpf
      this.screenAudioProcessor = processor
      this.screenAudioGain = silentGain
    } catch {
      this.detachScreenAudioTrack()
    }
  }

  private detachScreenAudioTrack(): void {
    this.screenAudioActive = false
    this.screenAudioRemainder = []
    this.screenAudioPendingFrames = []
    try {
      this.screenAudioProcessor?.disconnect()
    } catch {
      // ignore
    }
    try {
      this.screenAudioLpf?.disconnect()
    } catch {
      // ignore
    }
    try {
      this.screenAudioSource?.disconnect()
    } catch {
      // ignore
    }
    try {
      this.screenAudioGain?.disconnect()
    } catch {
      // ignore
    }
    this.screenAudioProcessor = null
    this.screenAudioLpf = null
    this.screenAudioSource = null
    this.screenAudioGain = null
  }

  private async startNativeTauriScreenShare(opts?: {
    display?: string
    displayId?: number
  }): Promise<boolean> {
    try {
      const info = await invokeDesktopCmd<{ ws_url: string; codec: string }>(
        'start_group_screen_share',
        {
          display: opts?.display ?? null,
          displayId: null,
        },
      )
      if (!info?.ws_url || this.closed) return false

      const nws = new WebSocket(info.ws_url)
      nws.binaryType = 'arraybuffer'
      this.nativeScreenWs = nws
      this.screenSharing = true
      this.screenSeq = 0
      this.screenWidth = 0
      this.screenHeight = 0
      this.screenCodec = SCREEN_CODEC_H264

      let announcedW = 0
      let announcedH = 0
      let announcedCodec = 0

      await new Promise<void>((resolve, reject) => {
        const timer = window.setTimeout(() => reject(new Error('本机硬件屏幕采集启动超时')), 5000)
        nws.onopen = () => {
          window.clearTimeout(timer)
          resolve()
        }
        nws.onerror = () => {
          window.clearTimeout(timer)
          reject(new Error('无法连接本机屏幕采集流'))
        }
      })

      this.cb.onScreenShareChange?.(true, null)

      nws.onmessage = (ev) => {
        if (!this.screenSharing || this.closed || !this.ws || this.ws.readyState !== WebSocket.OPEN) {
          return
        }
        if (ev.data instanceof ArrayBuffer) {
          const parsed = parseScreenVideoFrame(ev.data)
          if (!parsed) return
          if (
            parsed.width !== announcedW ||
            parsed.height !== announcedH ||
            parsed.codec !== announcedCodec
          ) {
            announcedW = parsed.width
            announcedH = parsed.height
            announcedCodec = parsed.codec
            this.screenWidth = parsed.width
            this.screenHeight = parsed.height
            this.screenCodec = parsed.codec
            this.ws.send(
              JSON.stringify({
                type: 'screen_share',
                sharing: true,
                width: parsed.width,
                height: parsed.height,
                codec: parsed.codec,
              }),
            )
          }
          if (this.ws.bufferedAmount > 2_500_000 && !parsed.isKeyframe) {
            if (nws.readyState === WebSocket.OPEN) {
              nws.send(JSON.stringify({ type: 'request_keyframe' }))
            }
            return
          }
          this.ws.send(ev.data)
        }
      }

      nws.onclose = () => {
        if (this.nativeScreenWs === nws) {
          this.nativeScreenWs = null
          if (this.screenSharing) {
            this.stopScreenShare(true)
          }
        }
      }

      return true
    } catch (err) {
      this.screenSharing = false
      if (this.nativeScreenWs) {
        try {
          this.nativeScreenWs.close()
        } catch {
          // ignore
        }
        this.nativeScreenWs = null
      }
      const msg = err instanceof Error ? err.message : String(err)
      // If browser getDisplayMedia doesn't exist either, surface the native error clearly
      if (typeof navigator === 'undefined' || !navigator.mediaDevices?.getDisplayMedia) {
        this.cb.onScreenShareChange?.(false, null, `本机硬件共享启动失败：${msg}`)
      }
      return false
    }
  }

  stopScreenShare(notifyServer = true, notice?: string): void {
    const wasSharing = this.screenSharing
    this.screenSharing = false
    this.screenForceKeyframe = false
    this.screenJpegBusy = false
    this.detachScreenAudioTrack()
    if (this.nativeScreenWs) {
      const nws = this.nativeScreenWs
      this.nativeScreenWs = null
      try {
        nws.close()
      } catch {
        // ignore
      }
      if (isTauriDesktop()) {
        void invokeDesktopCmd('stop_group_screen_share').catch(() => {})
      }
    }
    this.screenReaderCancel?.()
    this.screenReaderCancel = null
    if (this.screenTimer !== null) {
      window.clearInterval(this.screenTimer)
      this.screenTimer = null
    }
    try {
      this.screenEncoder?.close()
    } catch {
      // ignore
    }
    this.screenEncoder = null
    if (this.screenVideoEl) {
      try {
        this.screenVideoEl.pause()
        this.screenVideoEl.srcObject = null
      } catch {
        // ignore
      }
      this.screenVideoEl = null
    }
    this.screenCanvas = null
    if (this.screenStream) {
      this.screenStream.getTracks().forEach((t) => {
        try {
          t.stop()
        } catch {
          // ignore
        }
      })
      this.screenStream = null
    }
    if (notifyServer && wasSharing && this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ type: 'screen_share', sharing: false }))
    }
    if (wasSharing || notice) {
      this.cb.onScreenShareChange?.(false, null, notice)
    }
  }

  disconnect(): void {
    if (this.closed) return
    this.closed = true
    this.stopScreenShare(false)
    if (this.ws) {
      try {
        if (this.ws.readyState === WebSocket.OPEN) {
          this.ws.send(JSON.stringify({ type: 'leave' }))
        }
        this.ws.close(1000, 'hangup')
      } catch {
        // ignore
      }
      this.ws = null
    }
    this.cleanupAudio()
    this.cb.onStateChange?.('ended')
  }

  private ensureDownlinkPlayer(ctx: AudioContext): void {
    if (this.playNode) return
    const node = ctx.createScriptProcessor(1024, 0, 1)
    const step = TARGET_SAMPLE_RATE / ctx.sampleRate
    const ringLen = this.playRing.length
    node.onaudioprocess = (ev) => {
      const out = ev.outputBuffer.getChannelData(0)
      if (this.speakerMuted || this.closed) {
        out.fill(0)
        this.playOutputRms = 0
        return
      }
      if (!this.playPrimed) {
        if (this.playBuffered >= FRAME_SAMPLES * 2) {
          this.playPrimed = true
        } else {
          out.fill(0)
          this.playOutputRms = 0
          return
        }
      }
      let energy = 0
      for (let i = 0; i < out.length; i++) {
        if (this.playBuffered < 2) {
          // Smooth exponential decay to zero on underrun (no hard click/pop)
          this.playLastSample *= 0.92
          out[i] = this.playLastSample
          energy += this.playLastSample * this.playLastSample
          if (Math.abs(this.playLastSample) < 1e-4) {
            this.playLastSample = 0
            this.playPrimed = false
          }
          continue
        }
        const s0 = this.playRing[this.playReadPos]
        const s1 = this.playRing[(this.playReadPos + 1) % ringLen]
        const sample = s0 + (s1 - s0) * this.playPhase
        out[i] = sample
        energy += sample * sample
        this.playLastSample = sample
        this.playPhase += step
        while (this.playPhase >= 1) {
          this.playPhase -= 1
          this.playReadPos = (this.playReadPos + 1) % ringLen
          this.playBuffered -= 1
          if (this.playBuffered < 2) break
        }
      }
      this.playOutputRms = Math.sqrt(energy / out.length)
    }
    node.connect(ctx.destination)
    this.playNode = node
  }

  private enqueueDownlinkPcm16(buf: ArrayBuffer): void {
    if (this.speakerMuted) return
    const ctx = this.ensureAudioContext()
    if (!ctx) return
    this.ensureDownlinkPlayer(ctx)
    const pcm16 = new Int16Array(buf)
    if (pcm16.length === 0) return

    const ringLen = this.playRing.length
    // Keep live latency bounded (< 200ms = 3200 samples)
    const maxBuffered = FRAME_SAMPLES * 10
    if (this.playBuffered + pcm16.length > maxBuffered) {
      const drop = this.playBuffered + pcm16.length - FRAME_SAMPLES * 4
      this.playReadPos = (this.playReadPos + drop) % ringLen
      this.playBuffered = Math.max(0, this.playBuffered - drop)
    }
    for (let i = 0; i < pcm16.length; i++) {
      this.playRing[this.playWritePos] = pcm16[i] / 32768
      this.playWritePos = (this.playWritePos + 1) % ringLen
      this.playBuffered += 1
    }
  }

  private cleanupAudio(): void {
    this.pcmRemainder = []
    this.playReadPos = 0
    this.playWritePos = 0
    this.playBuffered = 0
    this.playPrimed = false
    this.playPhase = 0
    this.playLastSample = 0
    this.playOutputRms = 0
    this.micReady = false
    this.micDenoiser.reset()
    try {
      this.playNode?.disconnect()
    } catch {
      // ignore
    }
    try {
      this.processorNode?.disconnect()
    } catch {
      // ignore
    }
    try {
      this.micLpfNode?.disconnect()
    } catch {
      // ignore
    }
    try {
      this.micHpfNode?.disconnect()
    } catch {
      // ignore
    }
    try {
      this.sourceNode?.disconnect()
    } catch {
      // ignore
    }
    try {
      this.muteGain?.disconnect()
    } catch {
      // ignore
    }
    this.playNode = null
    this.processorNode = null
    this.micLpfNode = null
    this.micHpfNode = null
    this.sourceNode = null
    this.muteGain = null
    if (this.mediaStream) {
      this.mediaStream.getTracks().forEach((t) => t.stop())
      this.mediaStream = null
    }
    if (this.audioCtx) {
      void this.audioCtx.close().catch(() => {})
      this.audioCtx = null
    }
  }
}
