/**
 * Dual-backend low-latency H.264 player for Astmora Workbench:
 * - WebCodecs (`VideoDecoder`): preferred in Secure Contexts (HTTPS / localhost / Tauri WebView)
 *   for zero-latency direct `<canvas>` presentation with VSync single-slot mailbox.
 * - fMP4 + MediaSource Extensions (MSE): automatically activates on plain LAN HTTP
 *   (e.g. `http://192.168.x.x:3000`) where browsers hide `VideoDecoder`, keeping GPU hardware
 *   H.264 decoding and smooth live-edge tracking without falling back to slow JPEG snapshots.
 */

import {
  buildAvcCRecord,
  buildFmp4InitSegment,
  buildFmp4MediaSegment,
  bytesEqual,
  codecStringFromSps,
  concatBytes,
  parseAnnexBAu,
} from './h264-fmp4.ts'

export type H264DecoderBackend = 'webcodecs' | 'mse' | 'none'

export interface WebH264PlayerCallbacks {
  onBackendChange?: (backend: H264DecoderBackend) => void
  onResolutionChange?: (width: number, height: number) => void
  onRequestIdr?: () => void
  onFrameDecoded?: (width: number, height: number, frameCount?: number) => void
  onAutoplayBlocked?: (blocked: boolean) => void
  onError?: (message: string) => void
}

const MSE_TIMESCALE = 90000

type AnyMediaSourceCtor = typeof MediaSource

function getMediaSourceCtor(): AnyMediaSourceCtor | null {
  if (typeof globalThis === 'undefined') return null
  const g = globalThis as {
    MediaSource?: AnyMediaSourceCtor
    ManagedMediaSource?: AnyMediaSourceCtor
  }
  if (typeof g.MediaSource === 'function') return g.MediaSource
  if (typeof g.ManagedMediaSource === 'function') return g.ManagedMediaSource
  return null
}

export function isWebCodecsH264Available(): boolean {
  if (typeof globalThis === 'undefined') return false
  const g = globalThis as { VideoDecoder?: unknown; EncodedVideoChunk?: unknown }
  return typeof g.VideoDecoder === 'function' && typeof g.EncodedVideoChunk === 'function'
}

export function isMseH264Available(): boolean {
  const ctor = getMediaSourceCtor()
  if (!ctor) return false
  if (typeof ctor.isTypeSupported === 'function') {
    return (
      ctor.isTypeSupported('video/mp4; codecs="avc1.42e01f"') ||
      ctor.isTypeSupported('video/mp4; codecs="avc1.640028"')
    )
  }
  return true
}

export class WebH264Player {
  private canvas: HTMLCanvasElement
  private ctx: CanvasRenderingContext2D | null
  private video: HTMLVideoElement
  private callbacks: WebH264PlayerCallbacks

  private backend: H264DecoderBackend = 'none'
  private webcodecsFailed = false
  private destroyed = false

  private sps: Uint8Array | null = null
  private pps: Uint8Array | null = null
  private codecStr = 'avc1.42e01f'
  private width = 0
  private height = 0
  private lastIdrAu: {
    data: Uint8Array
    width: number
    height: number
    ptsUs: number
    fps: number
  } | null = null

  // WebCodecs state
  private wcDecoder: VideoDecoder | null = null
  private wcConfiguredKey = ''
  private wcWaitingKey = true
  private wcPendingFrame: VideoFrame | null = null
  private wcRafId = 0
  private wcLastPaintMs = 0
  private lastIdrReqMs = 0
  private wcAccelMode: 'prefer-hardware' | 'no-preference' = 'prefer-hardware'
  private wcDecodedAnyFrame = false

  // MSE state
  private mediaSource: MediaSource | null = null
  private mediaSourceUrl: string | null = null
  private sourceBuffer: SourceBuffer | null = null
  private mseQueue: Uint8Array[] = []
  private mseQueuedFrames = 0
  private mseAppendingFrames = 0
  private mseCodec = ''
  private mseInitSent = false
  private mseWaitingKey = true
  private mseSeq = 1
  private mseDecodeTime = 0n
  private mseLastPtsUs: number | null = null
  private msePendingIdrSeek = false
  private mseSyncTimer = 0
  private mseLastEvictMs = 0
  private mseAutoplayBlocked = false
  private mseConsecutiveErrors = 0
  private mseLastFps = 30
  private mseRvfcId = 0
  private mseUsingRvfc = false

  constructor(
    canvas: HTMLCanvasElement,
    video: HTMLVideoElement,
    callbacks: WebH264PlayerCallbacks,
  ) {
    this.canvas = canvas
    // Avoid `desynchronized: true` because Windows Edge WebView2 / DWM DirectComposition can
    // stutter or drop back to CPU readback when pairing desynchronized Canvas2D with VideoFrame.
    this.ctx = canvas.getContext('2d', { alpha: false, colorSpace: 'srgb' })
    if (this.ctx) {
      this.ctx.imageSmoothingEnabled = true
      this.ctx.imageSmoothingQuality = 'high'
    }
    this.video = video
    this.callbacks = callbacks
    this.selectBackend()
  }

  getActiveBackend(): H264DecoderBackend {
    return this.backend
  }

  private selectBackend(): void {
    this.teardownWebCodecs()
    this.teardownMse()

    const canWc = isWebCodecsH264Available() && !this.webcodecsFailed
    const canMse = isMseH264Available()

    const next: H264DecoderBackend = canWc ? 'webcodecs' : canMse ? 'mse' : 'none'
    this.backend = next
    this.callbacks.onBackendChange?.(next)
    if (next === 'none') {
      this.callbacks.onError?.('当前浏览器既不支持 WebCodecs 也不支持 MSE H.264 解码')
    }
  }

  pushAu(
    annexB: Uint8Array,
    width: number,
    height: number,
    ptsUs: number,
    isIdrFlag: boolean,
    fps = 30,
  ): void {
    if (this.destroyed || this.backend === 'none') return

    const parsed = parseAnnexBAu(annexB)
    const isIdr = isIdrFlag || parsed.hasIdr

    let configChanged = false
    if (parsed.sps && !bytesEqual(parsed.sps, this.sps)) {
      this.sps = new Uint8Array(parsed.sps)
      this.codecStr = codecStringFromSps(this.sps)
      configChanged = true
    }
    if (parsed.pps && !bytesEqual(parsed.pps, this.pps)) {
      this.pps = new Uint8Array(parsed.pps)
      configChanged = true
    }
    if (width > 0 && height > 0 && (width !== this.width || height !== this.height)) {
      this.width = width
      this.height = height
      configChanged = true
      this.callbacks.onResolutionChange?.(width, height)
    }

    if (isIdr && this.sps && this.pps) {
      this.lastIdrAu = {
        data: new Uint8Array(annexB),
        width: this.width || width,
        height: this.height || height,
        ptsUs,
        fps,
      }
    }

    if (!parsed.hasVcl || parsed.avccSample.length === 0) {
      return
    }
    if (!this.sps || !this.pps) {
      this.requestIdrThrottled()
      return
    }

    if (this.backend === 'webcodecs') {
      this.feedWebCodecs(parsed.avccSample, ptsUs, isIdr, configChanged)
    } else if (this.backend === 'mse') {
      this.feedMse(parsed.avccSample, ptsUs, isIdr, configChanged, fps)
    }
  }

  private requestIdrThrottled(): void {
    const now = performance.now()
    if (now - this.lastIdrReqMs >= 350) {
      this.lastIdrReqMs = now
      this.callbacks.onRequestIdr?.()
    }
  }

  private presentWebCodecsFrame(frame: VideoFrame): void {
    try {
      if (this.destroyed) return
      const fw = frame.displayWidth || frame.codedWidth
      const fh = frame.displayHeight || frame.codedHeight
      if (fw > 0 && fh > 0 && (this.canvas.width !== fw || this.canvas.height !== fh)) {
        this.canvas.width = fw
        this.canvas.height = fh
      }
      this.ctx?.drawImage(frame, 0, 0)
      this.wcLastPaintMs = performance.now()
      this.wcDecodedAnyFrame = true
      this.callbacks.onFrameDecoded?.(fw, fh, 1)
    } finally {
      frame.close()
    }
  }

  private scheduleWebCodecsPresent(): void {
    if (this.wcRafId) return
    this.wcRafId = requestAnimationFrame(() => {
      this.wcRafId = 0
      const frame = this.wcPendingFrame
      this.wcPendingFrame = null
      if (!frame) return
      this.presentWebCodecsFrame(frame)
    })
  }

  private effectiveWebCodecsCodec(): string {
    // Some hardware VAAPI encoders emit non-zero High-profile constraint bits (e.g. `avc1.640c2a`)
    // that strict Windows MediaFoundation hardware decoders reject; normalize to `avc1.6400XX`
    // when retrying in `no-preference` mode.
    if (this.wcAccelMode === 'no-preference' && /^avc1\.64[0-9a-f]{4}$/i.test(this.codecStr)) {
      return `avc1.6400${this.codecStr.slice(-2)}`
    }
    return this.codecStr
  }

  private feedWebCodecs(
    avccSample: Uint8Array,
    ptsUs: number,
    isIdr: boolean,
    configChanged: boolean,
  ): void {
    if (!this.sps || !this.pps) return
    const codec = this.effectiveWebCodecsCodec()
    const configKey = `${codec}:${this.wcAccelMode}:${this.width}x${this.height}:${this.sps.length}:${this.pps.length}`

    if (
      !this.wcDecoder ||
      this.wcDecoder.state === 'closed' ||
      configChanged ||
      this.wcConfiguredKey !== configKey
    ) {
      this.teardownWebCodecs()
      try {
        const avcC = buildAvcCRecord(this.sps, this.pps)
        const decoder = new VideoDecoder({
          output: (frame: VideoFrame) => {
            if (this.destroyed) {
              frame.close()
              return
            }
            const now = performance.now()
            if (!this.wcRafId && !this.wcPendingFrame && now - this.wcLastPaintMs >= 45) {
              this.presentWebCodecsFrame(frame)
              return
            }
            if (this.wcPendingFrame) {
              this.wcPendingFrame.close()
            }
            this.wcPendingFrame = frame
            this.scheduleWebCodecsPresent()
          },
          error: (err: DOMException) => {
            if (!this.destroyed && !this.wcDecodedAnyFrame && this.wcAccelMode === 'prefer-hardware') {
              this.wcAccelMode = 'no-preference'
              this.teardownWebCodecs()
              if (this.lastIdrAu) {
                const snap = this.lastIdrAu
                this.pushAu(snap.data, snap.width, snap.height, snap.ptsUs, true, snap.fps)
              } else {
                this.requestIdrThrottled()
              }
              return
            }
            this.fallbackFromWebCodecs(`WebCodecs 解码异常 (${err.message || err.name})`)
          },
        })
        const baseConfig: VideoDecoderConfig = {
          codec,
          description: avcC as unknown as BufferSource,
          optimizeForLatency: true,
        }
        try {
          decoder.configure({
            ...baseConfig,
            hardwareAcceleration: this.wcAccelMode,
          })
        } catch {
          this.wcAccelMode = 'no-preference'
          decoder.configure({
            ...baseConfig,
            codec: this.effectiveWebCodecsCodec(),
            hardwareAcceleration: 'no-preference',
          })
        }
        this.wcDecoder = decoder
        this.wcConfiguredKey = configKey
        this.wcWaitingKey = true
      } catch (e) {
        this.fallbackFromWebCodecs(
          `WebCodecs 初始化失败 (${e instanceof Error ? e.message : String(e)})`,
        )
        return
      }
    }

    if (this.wcWaitingKey) {
      if (!isIdr) {
        this.requestIdrThrottled()
        return
      }
      this.wcWaitingKey = false
    }

    if (!this.wcDecoder || this.wcDecoder.state !== 'configured') return

    // Only flush on genuine sustained backlog (>10 frames, ~166ms at 60fps); transient WAN
    // micro-bursts of 3–5 frames decode in <2ms on GPU and must NOT trigger a freezing reset.
    if (this.wcDecoder.decodeQueueSize > 10 || (isIdr && this.wcDecoder.decodeQueueSize > 6)) {
      try {
        const avcC = buildAvcCRecord(this.sps, this.pps)
        this.wcDecoder.reset()
        this.wcDecoder.configure({
          codec: this.effectiveWebCodecsCodec(),
          description: avcC as unknown as BufferSource,
          optimizeForLatency: true,
          hardwareAcceleration: this.wcAccelMode,
        })
      } catch {
        this.teardownWebCodecs()
        this.requestIdrThrottled()
        return
      }
      if (!isIdr) {
        this.wcWaitingKey = true
        this.requestIdrThrottled()
        return
      }
    }

    try {
      const chunk = new EncodedVideoChunk({
        type: isIdr ? 'key' : 'delta',
        timestamp: ptsUs,
        data: avccSample as unknown as BufferSource,
      })
      this.wcDecoder.decode(chunk)
    } catch (e) {
      this.fallbackFromWebCodecs(
        `WebCodecs 喂帧失败 (${e instanceof Error ? e.message : String(e)})`,
      )
    }
  }

  private fallbackFromWebCodecs(reason: string): void {
    if (this.destroyed) return
    this.webcodecsFailed = true
    this.teardownWebCodecs()
    if (isMseH264Available()) {
      this.backend = 'mse'
      this.callbacks.onBackendChange?.('mse')
      if (this.lastIdrAu) {
        const snap = this.lastIdrAu
        this.pushAu(snap.data, snap.width, snap.height, snap.ptsUs, true, snap.fps)
      } else {
        this.callbacks.onRequestIdr?.()
      }
    } else {
      this.backend = 'none'
      this.callbacks.onBackendChange?.('none')
      this.callbacks.onError?.(reason)
    }
  }

  private ensureMseOpened(codecStr: string): void {
    if (this.mediaSource && this.mseCodec === codecStr) {
      return
    }
    this.teardownMse()

    const MSCtor = getMediaSourceCtor()
    if (!MSCtor) {
      this.callbacks.onError?.('浏览器不支持 MediaSource (MSE)')
      return
    }

    const mime = `video/mp4; codecs="${codecStr}"`
    const supportedMime =
      typeof MSCtor.isTypeSupported === 'function' && MSCtor.isTypeSupported(mime)
        ? mime
        : 'video/mp4; codecs="avc1.42e01f"'
    if (typeof MSCtor.isTypeSupported === 'function' && !MSCtor.isTypeSupported(supportedMime)) {
      this.callbacks.onError?.(`浏览器 MSE 不支持 H.264 编码配置 (${mime})`)
      return
    }

    const ms = new MSCtor()
    this.mediaSource = ms
    this.mseCodec = codecStr
    this.mseInitSent = false
    this.mseWaitingKey = true
    this.mseSeq = 1
    this.mseDecodeTime = 0n
    this.mseLastPtsUs = null
    this.msePendingIdrSeek = false
    this.mseQueue = []
    this.mseQueuedFrames = 0
    this.mseAppendingFrames = 0

    ms.addEventListener('sourceopen', () => {
      if (this.destroyed || this.mediaSource !== ms) return
      try {
        const sb = ms.addSourceBuffer(supportedMime)
        sb.mode = 'segments'
        sb.addEventListener('updateend', () => {
          this.onMseUpdateEnd()
        })
        sb.addEventListener('error', () => {
          this.mseConsecutiveErrors += 1
          if (this.mseConsecutiveErrors >= 3) {
            this.callbacks.onError?.('浏览器 MSE H.264 解码失败')
            return
          }
          this.mseCodec = ''
          this.callbacks.onRequestIdr?.()
        })
        this.sourceBuffer = sb
        if (this.sps && this.pps && !this.mseInitSent) {
          this.enqueueMseInit(true)
        }
        this.pumpMseQueue()
      } catch (e) {
        this.callbacks.onError?.(
          `MSE SourceBuffer 初始化失败: ${e instanceof Error ? e.message : String(e)}`,
        )
      }
    })

    const managedCtor =
      typeof window !== 'undefined'
        ? (window as unknown as { ManagedMediaSource?: AnyMediaSourceCtor }).ManagedMediaSource
        : undefined
    const isManaged = Boolean(managedCtor && ms instanceof managedCtor)
    this.video.muted = true
    this.video.playsInline = true
    this.video.autoplay = true
    if (isManaged) {
      ;(this.video as unknown as { disableRemotePlayback?: boolean }).disableRemotePlayback = true
      this.video.srcObject = ms as unknown as MediaProvider
    } else {
      const url = URL.createObjectURL(ms)
      this.mediaSourceUrl = url
      this.video.src = url
    }
    this.video
      .play()
      .then(() => {
        if (!this.destroyed && this.mseAutoplayBlocked) {
          this.mseAutoplayBlocked = false
          this.callbacks.onAutoplayBlocked?.(false)
        }
      })
      .catch(() => {
        if (!this.destroyed) {
          this.mseAutoplayBlocked = true
          this.callbacks.onAutoplayBlocked?.(true)
        }
      })
    this.startMseSyncLoop()
    this.startMseFrameObserver()
  }

  private startMseFrameObserver(): void {
    const v = this.video as HTMLVideoElement & {
      requestVideoFrameCallback?: (cb: () => void) => number
      cancelVideoFrameCallback?: (id: number) => void
    }
    if (typeof v.requestVideoFrameCallback !== 'function') {
      this.mseUsingRvfc = false
      return
    }
    this.mseUsingRvfc = true
    const tick = () => {
      this.mseRvfcId = 0
      if (this.destroyed || this.backend !== 'mse') return
      this.callbacks.onFrameDecoded?.(
        this.video.videoWidth || this.width,
        this.video.videoHeight || this.height,
        1,
      )
      this.mseRvfcId = v.requestVideoFrameCallback!(tick)
    }
    this.mseRvfcId = v.requestVideoFrameCallback(tick)
  }

  private enqueueMseInit(prepend = false): void {
    if (!this.sps || !this.pps) return
    const initSeg = buildFmp4InitSegment(
      this.sps,
      this.pps,
      this.width || 1920,
      this.height || 1080,
      MSE_TIMESCALE,
    )
    if (prepend) {
      this.mseQueue.unshift(initSeg)
    } else {
      this.mseQueue.push(initSeg)
    }
    this.mseInitSent = true
  }

  private feedMse(
    avccSample: Uint8Array,
    ptsUs: number,
    isIdr: boolean,
    configChanged: boolean,
    fps: number,
  ): void {
    if (!this.sps || !this.pps) return
    this.mseLastFps = Math.max(15, Math.min(240, fps || 30))

    if (!this.mediaSource || this.mseCodec !== this.codecStr) {
      this.ensureMseOpened(this.codecStr)
    } else if (configChanged && this.sourceBuffer) {
      this.enqueueMseInit(false)
      this.mseWaitingKey = true
      this.mseLastPtsUs = null
    }

    if (this.mseWaitingKey) {
      if (!isIdr) {
        this.requestIdrThrottled()
        return
      }
      this.mseWaitingKey = false
      if (this.sourceBuffer && !this.mseInitSent) {
        this.enqueueMseInit(true)
      }
    }

    if (this.mseQueue.length > 12) {
      this.mseQueue = []
      this.mseQueuedFrames = 0
      this.mseWaitingKey = true
      this.mseLastPtsUs = null
      this.requestIdrThrottled()
      if (!isIdr) return
      this.mseWaitingKey = false
      if (this.sourceBuffer) {
        this.enqueueMseInit()
      }
    }

    const nominalTicks = Math.max(
      375,
      Math.round(MSE_TIMESCALE / Math.max(15, Math.min(240, fps))),
    )
    const maxInteractiveTicks = Math.round(nominalTicks * 1.35)
    let durTicks = nominalTicks
    if (this.mseLastPtsUs !== null && ptsUs > this.mseLastPtsUs) {
      const dtUs = ptsUs - this.mseLastPtsUs
      if (dtUs >= 4_000 && dtUs <= 50_000) {
        durTicks = Math.min(
          maxInteractiveTicks,
          Math.round((dtUs * MSE_TIMESCALE) / 1_000_000),
        )
      }
    }
    this.mseLastPtsUs = ptsUs
    if (isIdr) {
      this.msePendingIdrSeek = true
    }

    const seg = buildFmp4MediaSegment(
      this.mseSeq++,
      this.mseDecodeTime,
      durTicks,
      avccSample,
      isIdr,
    )
    this.mseDecodeTime += BigInt(durTicks)

    this.mseQueue.push(seg)
    this.mseQueuedFrames += 1
    this.pumpMseQueue()
  }

  private pumpMseQueue(): void {
    const sb = this.sourceBuffer
    const ms = this.mediaSource
    if (!sb || !ms || ms.readyState !== 'open' || sb.updating) return

    const now = performance.now()
    if (now - this.mseLastEvictMs > 4000 && sb.buffered.length > 0) {
      const start = sb.buffered.start(0)
      const cur = this.video.currentTime
      if (cur - start > 6.0) {
        this.mseLastEvictMs = now
        try {
          sb.remove(start, cur - 2.0)
          return
        } catch {
          // Ignore eviction errors.
        }
      }
    }

    if (this.mseQueue.length === 0) return
    const batch = this.mseQueue.length === 1 ? this.mseQueue[0] : concatBytes(this.mseQueue)
    const batchFrames = this.mseQueuedFrames
    this.mseQueue = []
    this.mseQueuedFrames = 0
    this.mseAppendingFrames = batchFrames
    try {
      sb.appendBuffer(batch as unknown as BufferSource)
    } catch (err) {
      this.mseAppendingFrames = 0
      if (sb.buffered.length > 0 && !sb.updating) {
        const start = sb.buffered.start(0)
        const end = sb.buffered.end(sb.buffered.length - 1)
        if (end - start > 1.0) {
          this.mseQueue.unshift(batch)
          this.mseQueuedFrames += batchFrames
          try {
            sb.remove(start, Math.max(start + 0.5, end - 0.5))
            return
          } catch {
            // Fall through to reset.
          }
        }
      }
      if (err instanceof Error && err.name !== 'InvalidStateError') {
        this.mseConsecutiveErrors += 1
        if (this.mseConsecutiveErrors >= 3) {
          this.callbacks.onError?.(`MSE 追加视频帧失败: ${err.message || err.name}`)
          return
        }
        this.mseCodec = ''
        this.requestIdrThrottled()
      }
    }
  }

  private onMseUpdateEnd(): void {
    if (this.destroyed) return
    if (this.video.buffered.length > 0) {
      this.mseConsecutiveErrors = 0
    }
    const appendedFrames = this.mseAppendingFrames
    this.mseAppendingFrames = 0
    if (!this.mseUsingRvfc && appendedFrames > 0) {
      this.callbacks.onFrameDecoded?.(
        this.video.videoWidth || this.width,
        this.video.videoHeight || this.height,
        appendedFrames,
      )
    }
    const idrSeek = this.msePendingIdrSeek
    this.msePendingIdrSeek = false
    this.syncMseLiveEdge(idrSeek)
    this.pumpMseQueue()
  }

  private syncMseLiveEdge(justAppendedIdr = false): void {
    if (this.backend !== 'mse') return
    const v = this.video
    if (v.buffered.length === 0) return
    const end = v.buffered.end(v.buffered.length - 1)
    const lag = end - v.currentTime
    if (v.paused && !this.mseAutoplayBlocked) {
      v.play()
        .then(() => {
          if (!this.destroyed && this.mseAutoplayBlocked) {
            this.mseAutoplayBlocked = false
            this.callbacks.onAutoplayBlocked?.(false)
          }
        })
        .catch(() => {
          if (!this.destroyed) {
            this.mseAutoplayBlocked = true
            this.callbacks.onAutoplayBlocked?.(true)
          }
        })
    }
    // Never seek on non-IDR frames unless badly behind (>0.8s), because Chrome resets the
    // decoder back to the prior keyframe. Smooth playbackRate keeps glass-to-glass latency tight.
    const seekMargin = Math.max(0.008, 0.5 / this.mseLastFps)
    if (lag < -0.05 || (justAppendedIdr && lag > 0.035)) {
      try {
        v.currentTime = Math.max(0, end - seekMargin)
        v.playbackRate = 1.0
      } catch {
        // Ignore seek errors.
      }
    } else if (lag > 0.8) {
      this.requestIdrThrottled()
      try {
        v.currentTime = Math.max(0, end - seekMargin)
        v.playbackRate = 1.0
      } catch {
        // Ignore seek errors.
      }
    } else if (lag > 0.25) {
      this.requestIdrThrottled()
      v.playbackRate = 2.5
    } else if (lag > 0.14) {
      v.playbackRate = 1.8
    } else if (lag > 0.08) {
      v.playbackRate = 1.35
    } else if (lag > 0.04) {
      v.playbackRate = 1.15
    } else if (lag > 0.02) {
      v.playbackRate = 1.05
    } else if (v.playbackRate !== 1.0) {
      v.playbackRate = 1.0
    }
  }

  private startMseSyncLoop(): void {
    if (this.mseSyncTimer) window.clearInterval(this.mseSyncTimer)
    this.mseSyncTimer = window.setInterval(() => {
      if (this.destroyed || this.backend !== 'mse' || document.hidden) return
      this.syncMseLiveEdge(false)
    }, 35)
  }

  ensurePlaying(): void {
    this.mseAutoplayBlocked = false
    this.callbacks.onAutoplayBlocked?.(false)
    if (this.backend === 'mse' && this.video.paused) {
      this.video.play().catch(() => {
        if (!this.destroyed) {
          this.mseAutoplayBlocked = true
          this.callbacks.onAutoplayBlocked?.(true)
        }
      })
    }
  }

  private teardownWebCodecs(): void {
    if (this.wcRafId) {
      cancelAnimationFrame(this.wcRafId)
      this.wcRafId = 0
    }
    if (this.wcPendingFrame) {
      this.wcPendingFrame.close()
      this.wcPendingFrame = null
    }
    if (this.wcDecoder) {
      try {
        if (this.wcDecoder.state !== 'closed') {
          this.wcDecoder.close()
        }
      } catch {
        // Ignore close errors.
      }
      this.wcDecoder = null
    }
    this.wcConfiguredKey = ''
    this.wcWaitingKey = true
  }

  private teardownMse(): void {
    if (this.mseSyncTimer) {
      window.clearInterval(this.mseSyncTimer)
      this.mseSyncTimer = 0
    }
    if (this.mseRvfcId) {
      const v = this.video as HTMLVideoElement & {
        cancelVideoFrameCallback?: (id: number) => void
      }
      try {
        v.cancelVideoFrameCallback?.(this.mseRvfcId)
      } catch {
        // Ignore cancel errors.
      }
      this.mseRvfcId = 0
    }
    this.mseUsingRvfc = false
    this.mseQueue = []
    this.mseQueuedFrames = 0
    this.mseAppendingFrames = 0
    this.sourceBuffer = null
    this.mseInitSent = false
    this.mseWaitingKey = true
    this.mseCodec = ''
    this.mseLastPtsUs = null
    this.msePendingIdrSeek = false
    if (this.mediaSource) {
      try {
        if (this.mediaSource.readyState === 'open') {
          this.mediaSource.endOfStream()
        }
      } catch {
        // Ignore close errors.
      }
      this.mediaSource = null
    }
    if (this.mediaSourceUrl) {
      URL.revokeObjectURL(this.mediaSourceUrl)
      this.mediaSourceUrl = null
    }
    this.video.srcObject = null
    this.video.removeAttribute('src')
    this.video.load()
  }

  destroy(): void {
    this.destroyed = true
    this.lastIdrAu = null
    this.teardownWebCodecs()
    this.teardownMse()
  }
}
