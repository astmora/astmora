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
export type H264DecoderPreference = 'auto' | 'webcodecs' | 'mse'

export interface WebH264PlayerCallbacks {
  onBackendChange?: (backend: H264DecoderBackend) => void
  onResolutionChange?: (width: number, height: number) => void
  onRequestIdr?: () => void
  onFrameDecoded?: (width: number, height: number, frameCount?: number) => void
  onFramePresented?: (ptsUs: number) => void
  onAutoplayBlocked?: (blocked: boolean) => void
  onError?: (message: string) => void
  sharpen?: boolean | number
  preferredBackend?: H264DecoderPreference
}

function resolveSharpenAmount(sharpen: boolean | number | undefined): number {
  if (typeof sharpen === 'number') {
    return Number.isFinite(sharpen) ? Math.max(0, Math.min(1, sharpen)) : 0
  }
  return sharpen ? 0.55 : 0.0
}

/**
 * Zero-copy WebGL2 GPU texture presenter for `VideoFrame` and `ImageBitmap` with optional subtle
 * CAS-style sharpening to restore crisp ClearType desktop text over YUV 4:2:0 H.264 streams
 * while avoiding Linux WebKitGTK Canvas2D CPU readback overhead.
 */
class WebGlFramePresenter {
  private gl: WebGL2RenderingContext
  private program: WebGLProgram
  private tex: WebGLTexture
  private uTexelSize: WebGLUniformLocation | null
  private uSharp: WebGLUniformLocation | null
  private sharpenAmount = 0.55
  private lastWidth = 0
  private lastHeight = 0
  private hasTexture = false

  private constructor(
    gl: WebGL2RenderingContext,
    program: WebGLProgram,
    tex: WebGLTexture,
    uTexelSize: WebGLUniformLocation | null,
    uSharp: WebGLUniformLocation | null,
    sharpen: boolean | number,
  ) {
    this.gl = gl
    this.program = program
    this.tex = tex
    this.uTexelSize = uTexelSize
    this.uSharp = uSharp
    this.sharpenAmount = resolveSharpenAmount(sharpen)
  }

  static tryCreate(canvas: HTMLCanvasElement, sharpen: boolean | number): WebGlFramePresenter | null {
    try {
      const webkitEngine = isLinuxWebKitGtk() || isAppleWebKit()
      const baseAttrs: WebGLContextAttributes = {
        alpha: false,
        antialias: false,
        depth: false,
        stencil: false,
        // On WebKit (Linux WebKitGTK / macOS WKWebView), `desynchronized: true` with
        // `preserveDrawingBuffer: false` races compositor swaps and flashes blank on odd VSync
        // ticks whenever the stream FPS (e.g. 30fps / VFR) is lower than the monitor refresh rate.
        desynchronized: !webkitEngine,
        powerPreference: 'high-performance',
        preserveDrawingBuffer: webkitEngine,
      }
      const gl =
        canvas.getContext('webgl2', baseAttrs) ||
        canvas.getContext('webgl2', { ...baseAttrs, desynchronized: false })
      if (!gl) return null

      const vsSrc = `#version 300 es
        const vec2 POS[3] = vec2[3](vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
        out vec2 vUv;
        void main() {
          vec2 p = POS[gl_VertexID];
          vUv = vec2(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
          gl_Position = vec4(p, 0.0, 1.0);
        }`
      const fsSrc = `#version 300 es
        precision mediump float;
        uniform sampler2D uTex;
        uniform vec2 uTexelSize;
        uniform float uSharp;
        in vec2 vUv;
        out vec4 fragColor;
        void main() {
          vec3 c = texture(uTex, vUv).rgb;
          if (uSharp > 0.001) {
            vec3 n = texture(uTex, vUv + vec2(0.0, -uTexelSize.y)).rgb;
            vec3 s = texture(uTex, vUv + vec2(0.0,  uTexelSize.y)).rgb;
            vec3 w = texture(uTex, vUv + vec2(-uTexelSize.x, 0.0)).rgb;
            vec3 e = texture(uTex, vUv + vec2( uTexelSize.x, 0.0)).rgb;
            // True 5-tap Contrast-Adaptive Sharpening (CAS): sharpens chroma-softened text edges
            // while automatically attenuating on already high-contrast borders to prevent ringing.
            vec3 mn = min(c, min(min(n, s), min(w, e)));
            vec3 mx = max(c, max(max(n, s), max(w, e)));
            vec3 amp = clamp(min(mn, 1.0 - mx) / max(mx, vec3(1e-4)), 0.0, 1.0);
            vec3 wt = -sqrt(amp) * (uSharp * 0.28);
            c = clamp((c + (n + s + w + e) * wt) / max(1.0 + 4.0 * wt, vec3(1e-4)), 0.0, 1.0);
          }
          fragColor = vec4(c, 1.0);
        }`

      const compile = (type: number, src: string): WebGLShader | null => {
        const sh = gl.createShader(type)
        if (!sh) return null
        gl.shaderSource(sh, src)
        gl.compileShader(sh)
        if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
          gl.deleteShader(sh)
          return null
        }
        return sh
      }
      const vs = compile(gl.VERTEX_SHADER, vsSrc)
      const fs = compile(gl.FRAGMENT_SHADER, fsSrc)
      if (!vs || !fs) {
        if (vs) gl.deleteShader(vs)
        if (fs) gl.deleteShader(fs)
        return null
      }
      const prog = gl.createProgram()
      if (!prog) {
        gl.deleteShader(vs)
        gl.deleteShader(fs)
        return null
      }
      gl.attachShader(prog, vs)
      gl.attachShader(prog, fs)
      gl.linkProgram(prog)
      gl.deleteShader(vs)
      gl.deleteShader(fs)
      if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
        gl.deleteProgram(prog)
        return null
      }
      const tex = gl.createTexture()
      if (!tex) {
        gl.deleteProgram(prog)
        return null
      }
      gl.bindTexture(gl.TEXTURE_2D, tex)
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE)
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE)
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR)
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR)
      gl.useProgram(prog)
      const uTex = gl.getUniformLocation(prog, 'uTex')
      if (uTex) gl.uniform1i(uTex, 0)
      const uTexelSize = gl.getUniformLocation(prog, 'uTexelSize')
      const uSharp = gl.getUniformLocation(prog, 'uSharp')
      return new WebGlFramePresenter(gl, prog, tex, uTexelSize, uSharp, sharpen)
    } catch {
      return null
    }
  }

  setSharpen(enabled: boolean | number): void {
    this.sharpenAmount = resolveSharpenAmount(enabled)
  }

  private renderBoundTexture(
    srcW: number,
    srcH: number,
    outW: number,
    outH: number,
  ): void {
    const gl = this.gl
    gl.viewport(0, 0, outW, outH)
    gl.useProgram(this.program)
    if (this.uTexelSize) gl.uniform2f(this.uTexelSize, 1 / Math.max(1, srcW), 1 / Math.max(1, srcH))
    if (this.uSharp) gl.uniform1f(this.uSharp, this.sharpenAmount)
    gl.drawArrays(gl.TRIANGLES, 0, 3)
  }

  draw(
    source: TexImageSource,
    fw: number,
    fh: number,
    outW = fw,
    outH = fh,
  ): boolean {
    const gl = this.gl
    if (gl.isContextLost()) return false
    try {
      gl.activeTexture(gl.TEXTURE0)
      gl.bindTexture(gl.TEXTURE_2D, this.tex)
      if (this.hasTexture && fw === this.lastWidth && fh === this.lastHeight) {
        try {
          gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, gl.RGBA, gl.UNSIGNED_BYTE, source)
        } catch {
          gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, source)
        }
      } else {
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, source)
      }
      this.renderBoundTexture(fw, fh, outW, outH)
      this.lastWidth = fw
      this.lastHeight = fh
      this.hasTexture = true
      return true
    } catch {
      return false
    }
  }

  redrawLastFrame(outW = this.lastWidth, outH = this.lastHeight): boolean {
    if (!this.hasTexture || this.lastWidth <= 0 || this.lastHeight <= 0) return false
    const gl = this.gl
    if (gl.isContextLost()) return false
    try {
      gl.activeTexture(gl.TEXTURE0)
      gl.bindTexture(gl.TEXTURE_2D, this.tex)
      this.renderBoundTexture(this.lastWidth, this.lastHeight, outW, outH)
      return true
    } catch {
      return false
    }
  }

  destroy(): void {
    try {
      this.gl.deleteTexture(this.tex)
      this.gl.deleteProgram(this.program)
    } catch {
      // ignore
    }
  }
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

/**
 * WebKitGTK on Linux (Tauri desktop shell) decodes WebCodecs `VideoFrame` via GStreamer VA-API
 * into `GstGLMemory`, where `gl.texSubImage2D(..., VideoFrame)` triggers a synchronous main-thread
 * CPU download + `videoconvert` + `/dev/udmabuf` re-upload (~12ms/frame, 60-85% main-thread CPU).
 * Its `<video>` MSE pipeline renders VA-API frames directly through `webkitvideosink` + GL
 * TextureMapper without main-thread readback, so `'auto'` prefers MSE on Linux WebKitGTK.
 */
export function isLinuxWebKitGtk(): boolean {
  if (typeof navigator === 'undefined') return false
  const ua = navigator.userAgent || ''
  return (
    /Linux/i.test(ua) &&
    /AppleWebKit\//i.test(ua) &&
    !/(Chrome|Chromium|Edg|Android|OPR|Brave)/i.test(ua)
  )
}

/**
 * Apple WebKit (macOS Tauri WKWebView & Safari) decodes `<video>` MSE directly through CoreMedia /
 * VideoToolbox -> IOSurface -> CoreAnimation with zero JS `texSubImage2D(VideoFrame)` copies or
 * ANGLE/Metal WebGL2 shader overhead, avoiding heavy `WebKit.GPU` + `WindowServer` load.
 */
export function isAppleWebKit(): boolean {
  if (typeof navigator === 'undefined') return false
  const ua = navigator.userAgent || ''
  return (
    /(Macintosh|Mac OS X|iPhone|iPad|iPod)/i.test(ua) &&
    /AppleWebKit\//i.test(ua) &&
    !/(Chrome|Chromium|Edg|OPR|Brave|Firefox|FxiOS|CriOS)/i.test(ua)
  )
}

export function resolvePreferredH264Backend(
  preference: H264DecoderPreference,
  canWebCodecs: boolean,
  canMse: boolean,
  preferMseWebKit = isLinuxWebKitGtk() || isAppleWebKit(),
): H264DecoderBackend {
  if (preference === 'mse') {
    return canMse ? 'mse' : canWebCodecs ? 'webcodecs' : 'none'
  }
  if (preference === 'webcodecs') {
    return canWebCodecs ? 'webcodecs' : canMse ? 'mse' : 'none'
  }
  if (preferMseWebKit && canMse) {
    return 'mse'
  }
  return canWebCodecs ? 'webcodecs' : canMse ? 'mse' : 'none'
}

export interface MseRenderWatchdogInput {
  paused: boolean
  hidden: boolean
  appendedFrames: number
  elapsedSinceFirstAppendMs: number
  rvfcFrames: number
  lastRvfcFrames: number
  videoWidth: number
  qualityTotalFrames: number | null
  lastQualityFrames: number
  appendedAtLastProgress: number
  elapsedSinceProgressMs: number
}

/**
 * Pure watchdog helper that detects an MSE `<video>` decoder stuck on a blank/black screen
 * (e.g. missing codec plugin or broken cross-GPU DMA-BUF path) while frames are actively being
 * appended and playback is unpaused & visible. Returns a human-readable reason when MSE should
 * fail over to WebCodecs, or `null` when playback is healthy (including static 1fps screens and
 * engines like WebKitGTK whose `getVideoPlaybackQuality().totalVideoFrames` lags behind `rVFC`).
 */
export function evaluateMseRenderWatchdog(input: MseRenderWatchdogInput): string | null {
  if (input.paused || input.hidden) {
    return null
  }
  const hasQuality =
    typeof input.qualityTotalFrames === 'number' && Number.isFinite(input.qualityTotalFrames)
  const qualityTotal = hasQuality ? input.qualityTotalFrames! : 0

  // Case 1: active segments appended for >= 3s, yet zero frames were decoded/presented at all.
  if (
    input.appendedFrames >= 8 &&
    input.elapsedSinceFirstAppendMs >= 3000 &&
    input.rvfcFrames === 0 &&
    qualityTotal === 0 &&
    input.videoWidth === 0
  ) {
    return 'MSE 解码无画面输出，已自动切换 WebCodecs'
  }
  // Case 2: video dimensions parsed, yet playback never presented a single frame in 3.5s.
  if (
    input.appendedFrames >= 12 &&
    input.elapsedSinceFirstAppendMs >= 3500 &&
    input.rvfcFrames === 0 &&
    qualityTotal === 0
  ) {
    return 'MSE 无渲染帧输出，已自动切换 WebCodecs'
  }
  // Case 3: high-rate stream (>=60 new frames over >=5s) where BOTH rVFC and playback quality
  // completely stopped advancing (checked after caller already updates progress on any rVFC,
  // qualityTotal, or currentTime advancement).
  const hadPriorProgress = input.lastRvfcFrames > 0 || input.lastQualityFrames > 0
  const noRvfcAdvance = input.rvfcFrames <= input.lastRvfcFrames
  const noQualityAdvance = !hasQuality || qualityTotal <= input.lastQualityFrames
  if (
    hadPriorProgress &&
    noRvfcAdvance &&
    noQualityAdvance &&
    input.appendedFrames - input.appendedAtLastProgress >= 60 &&
    input.elapsedSinceProgressMs >= 5000
  ) {
    return 'MSE 画面渲染卡死，已自动切换 WebCodecs'
  }
  return null
}

/**
 * Computes a safe upper bound for `SourceBuffer.remove(start, end)` so eviction NEVER cuts
 * inside the currently playing GOP (which per W3C MSE / GStreamer removes the entire coded frame
 * group up to the next IDR and empties `buffered` on long-GOP encoders like Intel QSV).
 */
export function computeSafeMseEvictEnd(
  bufferedStart: number,
  currentTime: number,
  lastIdrTimeSec: number | null,
): { removeEnd: number | null; shouldRequestIdr: boolean } {
  const span = currentTime - bufferedStart
  if (span <= 10.0) {
    return { removeEnd: null, shouldRequestIdr: false }
  }
  if (lastIdrTimeSec === null || lastIdrTimeSec <= bufferedStart + 0.5) {
    // No newer IDR inside the buffer yet; ask encoder for an IDR before trimming history.
    return { removeEnd: null, shouldRequestIdr: span > 12.0 }
  }
  const safeEnd = Math.min(currentTime - 2.0, lastIdrTimeSec - 0.05)
  if (safeEnd - bufferedStart < 2.0) {
    return { removeEnd: null, shouldRequestIdr: span > 14.0 }
  }
  return { removeEnd: safeEnd, shouldRequestIdr: false }
}

/**
 * Computes the fMP4 sample duration (`durTicks` in 90 kHz timescale) for the next MSE segment.
 *
 * - Preserves actual VFR inter-frame intervals up to 100ms (`dtUs <= 100_000`) so interactive
 *   20–45 FPS mouse hover / typing / menu drags never under-feed the MSE timeline and trigger
 *   repeated GStreamer `readyState=2 (WAITING)` rebuffering stalls.
 * - On Linux WebKitGTK, NEVER alter `video.playbackRate` (which calls `flushCurrentBuffer()` and
 *   flashes the video blank); instead, when live-edge lag exceeds 42ms (safely above GStreamer's
 *   ~32ms pipeline floor), gently compress `durTicks` by 8–22% for flush-free low-latency catch-up.
 */
export function computeMseSegmentDurationTicks(
  nominalTicks: number,
  dtUs: number | null,
  liveLagSec: number,
  compressForCatchup: boolean,
): number {
  const maxVfrTicks = Math.max(Math.round(nominalTicks * 1.5), Math.round(0.1 * MSE_TIMESCALE))
  let durTicks = nominalTicks
  if (dtUs !== null && dtUs >= 4_000 && dtUs <= 100_000) {
    durTicks = Math.min(maxVfrTicks, Math.round((dtUs * MSE_TIMESCALE) / 1_000_000))
  }
  if (compressForCatchup && liveLagSec > 0.042) {
    const factor = liveLagSec > 0.16 ? 0.78 : liveLagSec > 0.08 ? 0.86 : 0.92
    durTicks = Math.max(600, Math.round(durTicks * factor))
  }
  return durTicks
}

export class WebH264Player {
  private canvas: HTMLCanvasElement
  private glPresenter: WebGlFramePresenter | null = null
  private ctx: CanvasRenderingContext2D | null = null
  private canvasPresenterInitialized = false
  private sharpenOpt: boolean | number = true
  private video: HTMLVideoElement
  private callbacks: WebH264PlayerCallbacks
  private preferredBackend: H264DecoderPreference = 'auto'

  private backend: H264DecoderBackend = 'none'
  private webcodecsFailed = false
  private mseFailed = false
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
  private wcLastInputPtsUs = 0
  private wcLastFps = 60
  private wcLastSourceW = 0
  private wcLastSourceH = 0
  private lastIdrReqMs = 0
  private wcAccelMode: 'prefer-hardware' | 'no-preference' = 'prefer-hardware'
  private wcNormalizedCodecTried = false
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
  private mseAppendingPtsUs = 0
  private msePendingIdrSeek = false
  private mseSyncTimer = 0
  private mseLastEvictMs = 0
  private mseAutoplayBlocked = false
  private mseConsecutiveErrors = 0
  private mseLastFps = 30
  private mseRvfcId = 0
  private mseUsingRvfc = false
  private mseFirstMediaAt = 0
  private mseAppendedMediaCount = 0
  private msePresentedFrames = 0
  private mseLastRvfcFrames = 0
  private mseLastQualityFrames = 0
  private mseLastVideoTimeSec = 0
  private mseAppendedAtLastProgress = 0
  private mseLastProgressAt = 0
  private mseLastIdrTimeSec: number | null = null
  private mseLastSeekAt = 0
  private mseLastRateChangeAt = 0
  private mseRetriedPlayAfterData = false
  private mseLastWatchdogCheckAt = 0
  private readonly mseAvoidPlaybackRateControl = isLinuxWebKitGtk() || isAppleWebKit()
  private avccScratch = { buf: new Uint8Array(65536) }

  constructor(
    canvas: HTMLCanvasElement,
    video: HTMLVideoElement,
    callbacks: WebH264PlayerCallbacks,
  ) {
    this.canvas = canvas
    this.preferredBackend = callbacks.preferredBackend ?? 'auto'
    this.sharpenOpt = callbacks.sharpen ?? true
    this.video = video
    this.callbacks = callbacks
    this.selectBackend()
  }

  private ensureCanvasPresenter(): void {
    if (this.canvasPresenterInitialized || this.destroyed) return
    this.canvasPresenterInitialized = true
    this.glPresenter = WebGlFramePresenter.tryCreate(this.canvas, this.sharpenOpt)
    if (!this.glPresenter) {
      // Fallback to Canvas2D when WebGL2 is unavailable.
      this.ctx = this.canvas.getContext('2d', { alpha: false, colorSpace: 'srgb' })
      if (this.ctx) {
        this.ctx.imageSmoothingEnabled = true
        this.ctx.imageSmoothingQuality = 'high'
      }
    }
  }

  setSharpen(enabled: boolean | number): void {
    this.sharpenOpt = enabled
    this.glPresenter?.setSharpen(enabled)
  }

  private computeCanvasBackingSize(fw: number, fh: number): [number, number] {
    if (!this.glPresenter || typeof window === 'undefined' || isAppleWebKit()) {
      return [fw, fh]
    }
    const rect = this.canvas.getBoundingClientRect()
    const dpr =
      Number.isFinite(window.devicePixelRatio) && window.devicePixelRatio > 0
        ? window.devicePixelRatio
        : 1
    const dispW = Math.round(rect.width * dpr)
    const dispH = Math.round(rect.height * dpr)
    if (dispW <= fw || dispH <= fh) {
      return [fw, fh]
    }
    // Render WebGL CAS pass directly at the displayed physical resolution (preserving exact
    // source aspect ratio, capped at 2x source / 4K) so 1080p-on-4K avoids sharpening at 1080p
    // followed by a blurry CSS bilinear stretch.
    const scale = Math.min(dispW / fw, dispH / fh, 2.0, 3840 / fw, 2160 / fh)
    if (!Number.isFinite(scale) || scale <= 1.05) {
      return [fw, fh]
    }
    return [Math.max(fw, Math.round(fw * scale)), Math.max(fh, Math.round(fh * scale))]
  }

  drawBitmap(bitmap: ImageBitmap): boolean {
    if (this.destroyed) return false
    this.ensureCanvasPresenter()
    const fw = bitmap.width
    const fh = bitmap.height
    const [outW, outH] = this.computeCanvasBackingSize(fw, fh)
    if (outW > 0 && outH > 0 && (this.canvas.width !== outW || this.canvas.height !== outH)) {
      this.canvas.width = outW
      this.canvas.height = outH
    }
    if (this.glPresenter && this.glPresenter.draw(bitmap, fw, fh, outW, outH)) {
      return true
    }
    if (this.ctx) {
      this.ctx.drawImage(bitmap, 0, 0, this.canvas.width, this.canvas.height)
      return true
    }
    return false
  }

  getActiveBackend(): H264DecoderBackend {
    return this.backend
  }

  capturePngBlob(): Promise<Blob | null> {
    if (this.destroyed) return Promise.resolve(null)
    if (this.backend === 'mse' && this.video.videoWidth > 0 && this.video.videoHeight > 0) {
      const snapCanvas = document.createElement('canvas')
      snapCanvas.width = this.video.videoWidth
      snapCanvas.height = this.video.videoHeight
      const ctx = snapCanvas.getContext('2d')
      if (!ctx) return Promise.resolve(null)
      ctx.drawImage(this.video, 0, 0, snapCanvas.width, snapCanvas.height)
      return new Promise((resolve) => {
        snapCanvas.toBlob((blob) => resolve(blob), 'image/png')
      })
    }
    if (this.canvas.width <= 0 || this.canvas.height <= 0) {
      return Promise.resolve(null)
    }
    // Redraw last GPU texture synchronously right before capture since preserveDrawingBuffer=false.
    this.glPresenter?.redrawLastFrame(this.canvas.width, this.canvas.height)
    return new Promise((resolve) => {
      this.canvas.toBlob((blob) => resolve(blob), 'image/png')
    })
  }

  private selectBackend(): void {
    this.teardownWebCodecs()
    this.teardownMse()

    const canWc = isWebCodecsH264Available() && !this.webcodecsFailed
    const canMse = isMseH264Available() && !this.mseFailed

    const next = resolvePreferredH264Backend(this.preferredBackend, canWc, canMse)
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

    const parsed = parseAnnexBAu(annexB, this.avccScratch)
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
      this.feedWebCodecs(parsed.avccSample, ptsUs, isIdr, configChanged, fps)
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
      this.ensureCanvasPresenter()
      const fw = frame.displayWidth || frame.codedWidth
      const fh = frame.displayHeight || frame.codedHeight
      const [outW, outH] = this.computeCanvasBackingSize(fw, fh)
      const sourceResChanged = fw !== this.wcLastSourceW || fh !== this.wcLastSourceH
      const backingDelta =
        Math.abs(outW - this.canvas.width) > 4 || Math.abs(outH - this.canvas.height) > 4
      if (outW > 0 && outH > 0 && (sourceResChanged || backingDelta)) {
        this.canvas.width = outW
        this.canvas.height = outH
        this.wcLastSourceW = fw
        this.wcLastSourceH = fh
      }
      if (
        !this.glPresenter ||
        !this.glPresenter.draw(frame, fw, fh, this.canvas.width, this.canvas.height)
      ) {
        this.ctx?.drawImage(frame, 0, 0, this.canvas.width, this.canvas.height)
      }
      this.wcDecodedAnyFrame = true
      this.callbacks.onFrameDecoded?.(fw, fh, 1)
      const ackPts =
        typeof frame.timestamp === 'number' && frame.timestamp > 0
          ? frame.timestamp
          : this.wcLastInputPtsUs
      if (ackPts > 0) {
        this.callbacks.onFramePresented?.(ackPts)
      }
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
    // while retrying hardware decode BEFORE falling back to `no-preference`.
    if (
      (this.wcNormalizedCodecTried || this.wcAccelMode === 'no-preference') &&
      /^avc1\.64[0-9a-f]{4}$/i.test(this.codecStr)
    ) {
      return `avc1.6400${this.codecStr.slice(-2)}`
    }
    return this.codecStr
  }

  private feedWebCodecs(
    avccSample: Uint8Array,
    ptsUs: number,
    isIdr: boolean,
    configChanged: boolean,
    fps = 60,
  ): void {
    if (!this.sps || !this.pps) return
    this.wcLastFps = Math.max(15, Math.min(240, fps || 60))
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
            // Always present on requestAnimationFrame VSync via a single-slot mailbox so WebGL2
            // never races compositor swaps outside VSync (eliminating 30fps/VFR flicker on
            // WebKitGTK/XWayland while adding <=1 VSync interval of latency).
            if (this.wcPendingFrame) {
              this.wcPendingFrame.close()
            }
            this.wcPendingFrame = frame
            this.scheduleWebCodecsPresent()
          },
          error: (err: DOMException) => {
            if (!this.destroyed && !this.wcDecodedAnyFrame && this.wcAccelMode === 'prefer-hardware') {
              if (!this.wcNormalizedCodecTried && /^avc1\.64(?!00)[0-9a-f]{4}$/i.test(this.codecStr)) {
                this.wcNormalizedCodecTried = true
              } else {
                this.wcAccelMode = 'no-preference'
              }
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

    // Keep WebCodecs decode queue bounded (~100ms) so transient GPU stalls never accumulate
    // multi-hundred-millisecond video lag, while still absorbing 3–4 frame Wi-Fi/QUIC bursts
    // without falsely resetting the decoder and triggering an IDR storm.
    const maxDeltaQueue = Math.max(6, Math.ceil(this.wcLastFps / 10))
    if (this.wcDecoder.decodeQueueSize > maxDeltaQueue || (isIdr && this.wcDecoder.decodeQueueSize > 3)) {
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
      if (ptsUs > 0) {
        this.wcLastInputPtsUs = ptsUs
      }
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

  private fallbackFromMse(reason: string): void {
    if (this.destroyed) return
    this.mseFailed = true
    this.teardownMse()
    if (isWebCodecsH264Available() && !this.webcodecsFailed) {
      this.backend = 'webcodecs'
      this.callbacks.onBackendChange?.('webcodecs')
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
    this.mseFirstMediaAt = 0
    this.mseAppendedMediaCount = 0
    this.msePresentedFrames = 0
    this.mseLastRvfcFrames = 0
    this.mseLastQualityFrames = 0
    this.mseLastVideoTimeSec = 0
    this.mseAppendedAtLastProgress = 0
    this.mseLastProgressAt = 0
    this.mseLastIdrTimeSec = null
    this.mseLastSeekAt = 0
    this.mseLastRateChangeAt = 0
    this.mseRetriedPlayAfterData = false
    this.mseLastWatchdogCheckAt = 0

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
            this.fallbackFromMse('浏览器 MSE H.264 解码失败')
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
        this.fallbackFromMse(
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
      this.msePresentedFrames += 1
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

    if (this.mseQueue.length > 4) {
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
    const dtUs =
      this.mseLastPtsUs !== null && ptsUs > this.mseLastPtsUs ? ptsUs - this.mseLastPtsUs : null
    const liveLagSec =
      this.video.buffered.length > 0 && !this.video.paused
        ? this.video.buffered.end(this.video.buffered.length - 1) - this.video.currentTime
        : 0
    const durTicks = computeMseSegmentDurationTicks(
      nominalTicks,
      dtUs,
      liveLagSec,
      this.mseAvoidPlaybackRateControl,
    )
    this.mseLastPtsUs = ptsUs
    const segStartSec = Number(this.mseDecodeTime) / MSE_TIMESCALE
    if (isIdr) {
      this.mseLastIdrTimeSec = segStartSec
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
      const { removeEnd, shouldRequestIdr } = computeSafeMseEvictEnd(
        start,
        cur,
        this.mseLastIdrTimeSec,
      )
      if (shouldRequestIdr) {
        this.requestIdrThrottled()
      }
      if (removeEnd !== null) {
        this.mseLastEvictMs = now
        try {
          sb.remove(start, removeEnd)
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
    this.mseAppendingPtsUs = this.mseLastPtsUs ?? 0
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
          this.fallbackFromMse(`MSE 追加视频帧失败: ${err.message || err.name}`)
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
    const appendedPtsUs = this.mseAppendingPtsUs
    this.mseAppendingFrames = 0
    this.mseAppendingPtsUs = 0
    if (appendedFrames > 0) {
      const now = performance.now()
      if (this.mseFirstMediaAt === 0) {
        this.mseFirstMediaAt = now
        this.mseLastProgressAt = now
      }
      this.mseAppendedMediaCount += appendedFrames
      // Retry play() once after the first decoded data arrives in case the initial play() before
      // sourceopen was rejected prematurely before media metadata was available.
      if (this.mseAutoplayBlocked && !this.mseRetriedPlayAfterData && this.video.readyState >= 2) {
        this.mseRetriedPlayAfterData = true
        this.video
          .play()
          .then(() => {
            if (!this.destroyed && this.mseAutoplayBlocked) {
              this.mseAutoplayBlocked = false
              this.callbacks.onAutoplayBlocked?.(false)
            }
          })
          .catch(() => {
            // Keep autoplayBlocked overlay visible until user clicks.
          })
      }
    }
    if (!this.mseUsingRvfc && appendedFrames > 0) {
      this.callbacks.onFrameDecoded?.(
        this.video.videoWidth || this.width,
        this.video.videoHeight || this.height,
        appendedFrames,
      )
    }
    if (appendedFrames > 0 && appendedPtsUs > 0) {
      this.callbacks.onFramePresented?.(appendedPtsUs)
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
    const start = v.buffered.start(0)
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
    // Keep a >=42ms cushion when performing a hard seek so GStreamer/WebKitGTK stays above its
    // ~32ms pipeline floor without underrunning into `waiting`, while cutting live latency.
    // On Linux WebKitGTK, NEVER alter `video.playbackRate` because `MediaPlayerPrivateGStreamer::
    // updatePlaybackRate()` calls `flushCurrentBuffer()`, visibly flashing the video blank on
    // every rate change; live-edge catch-up is handled flush-free via `computeMseSegmentDurationTicks()`.
    const now = performance.now()
    const canHardSeek = !v.seeking && now - this.mseLastSeekAt >= 1800
    const seekCushion = Math.max(0.042, 2.5 / this.mseLastFps)
    const seekTarget = Math.max(start, end - seekCushion)
    if (v.currentTime < start - 0.05 || lag < -0.1) {
      if (!v.seeking) {
        this.mseLastSeekAt = now
        try {
          v.currentTime = seekTarget
          if (!this.mseAvoidPlaybackRateControl && v.playbackRate !== 1.0) {
            v.playbackRate = 1.0
          }
        } catch {
          // Ignore seek errors.
        }
      }
    } else if (lag > 0.38 || (justAppendedIdr && lag > 0.28)) {
      if (lag > 0.8) {
        this.requestIdrThrottled()
      }
      if (canHardSeek) {
        this.mseLastSeekAt = now
        try {
          v.currentTime = seekTarget
          if (!this.mseAvoidPlaybackRateControl && v.playbackRate !== 1.0) {
            v.playbackRate = 1.0
          }
        } catch {
          // Ignore seek errors.
        }
      }
    } else if (!this.mseAvoidPlaybackRateControl) {
      const desiredRate =
        lag > 0.26 ? 1.35 : lag > 0.16 ? 1.2 : lag > 0.09 ? 1.1 : lag > 0.045 ? 1.04 : 1.0
      if (
        Math.abs(v.playbackRate - desiredRate) > 0.001 &&
        (desiredRate === 1.0 || now - this.mseLastRateChangeAt >= 500)
      ) {
        this.mseLastRateChangeAt = now
        v.playbackRate = desiredRate
      }
    }
  }

  private checkMseRenderWatchdog(): void {
    if (this.destroyed || this.backend !== 'mse' || this.mseFirstMediaAt === 0) return
    const now = performance.now()
    if (now - this.mseLastWatchdogCheckAt < 500) return
    this.mseLastWatchdogCheckAt = now

    const v = this.video
    const qualityFn = (
      v as HTMLVideoElement & {
        getVideoPlaybackQuality?: () => { totalVideoFrames?: number }
      }
    ).getVideoPlaybackQuality
    const qualityTotal =
      typeof qualityFn === 'function' ? Number(qualityFn.call(v)?.totalVideoFrames ?? 0) : null

    const rvfcAdvanced = this.msePresentedFrames > this.mseLastRvfcFrames
    const qualityAdvanced = qualityTotal !== null && qualityTotal > this.mseLastQualityFrames
    const timeAdvanced = v.currentTime > this.mseLastVideoTimeSec + 0.04
    if (rvfcAdvanced || qualityAdvanced || timeAdvanced) {
      if (rvfcAdvanced) this.mseLastRvfcFrames = this.msePresentedFrames
      if (qualityAdvanced && qualityTotal !== null) this.mseLastQualityFrames = qualityTotal
      if (timeAdvanced) this.mseLastVideoTimeSec = v.currentTime
      this.mseAppendedAtLastProgress = this.mseAppendedMediaCount
      this.mseLastProgressAt = now
    }

    const reason = evaluateMseRenderWatchdog({
      paused: v.paused,
      hidden: typeof document !== 'undefined' ? document.hidden : false,
      appendedFrames: this.mseAppendedMediaCount,
      elapsedSinceFirstAppendMs: now - this.mseFirstMediaAt,
      rvfcFrames: this.msePresentedFrames,
      lastRvfcFrames: this.mseLastRvfcFrames,
      videoWidth: v.videoWidth || 0,
      qualityTotalFrames: qualityTotal,
      lastQualityFrames: this.mseLastQualityFrames,
      appendedAtLastProgress: this.mseAppendedAtLastProgress,
      elapsedSinceProgressMs: now - this.mseLastProgressAt,
    })
    if (reason) {
      this.fallbackFromMse(reason)
    }
  }

  private startMseSyncLoop(): void {
    if (this.mseSyncTimer) window.clearInterval(this.mseSyncTimer)
    this.mseSyncTimer = window.setInterval(() => {
      if (this.destroyed || this.backend !== 'mse' || document.hidden) return
      this.syncMseLiveEdge(false)
      this.checkMseRenderWatchdog()
    }, 16)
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
    this.mseFirstMediaAt = 0
    this.mseAppendedMediaCount = 0
    this.msePresentedFrames = 0
    this.mseLastRvfcFrames = 0
    this.mseLastQualityFrames = 0
    this.mseLastVideoTimeSec = 0
    this.mseAppendedAtLastProgress = 0
    this.mseLastProgressAt = 0
    this.mseLastIdrTimeSec = null
    this.mseLastSeekAt = 0
    this.mseLastRateChangeAt = 0
    this.mseRetriedPlayAfterData = false
    this.mseLastWatchdogCheckAt = 0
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
    this.glPresenter?.destroy()
    this.glPresenter = null
  }
}
