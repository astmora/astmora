/**
 * Low-latency Web Audio API PCM16LE remote audio player for Astmora control streams.
 *
 * Binary WS frame layout (matches `astmora-control/src/proto.rs` & `ShellH264Streamer.java`):
 * `[0x03][codec: u8 (1=pcm16le)][channels: u8][reserved: u8][sample_rate: u32 BE][pts_us: u64 BE][pcm_le...]`
 */

export const WS_BIN_AUDIO_MAGIC = 0x03
export const AUDIO_CODEC_PCM16LE = 0x01
export const AUDIO_HEADER_BYTES = 16

export type ParsedAudioWsPacket = {
  codec: number
  channels: number
  sampleRate: number
  ptsUs: number
  pcmBytes: Uint8Array
}

export function isAudioWsPacket(buffer: ArrayBuffer): boolean {
  if (buffer.byteLength <= AUDIO_HEADER_BYTES) return false
  const head = new Uint8Array(buffer, 0, 2)
  return head[0] === WS_BIN_AUDIO_MAGIC && head[1] === AUDIO_CODEC_PCM16LE
}

export function parseAudioWsPacket(buffer: ArrayBuffer): ParsedAudioWsPacket | null {
  if (!isAudioWsPacket(buffer)) return null
  const view = new DataView(buffer)
  const codec = view.getUint8(1)
  const channels = Math.max(1, Math.min(2, view.getUint8(2)))
  const sampleRate = view.getUint32(4, false)
  if (sampleRate < 8_000 || sampleRate > 96_000) return null
  const ptsHi = view.getUint32(8, false)
  const ptsLo = view.getUint32(12, false)
  const ptsUs = ptsHi * 4294967296 + ptsLo
  const pcmBytes = new Uint8Array(buffer, AUDIO_HEADER_BYTES)
  if (pcmBytes.byteLength < channels * 2) return null
  return { codec, channels, sampleRate, ptsUs, pcmBytes }
}

export class WebAudioPcmPlayer {
  private ctx: AudioContext | null = null
  private gainNode: GainNode | null = null
  private nextPlayTime = 0
  private muted = false
  private destroyed = false

  ensureRunning(): void {
    if (this.destroyed || typeof window === 'undefined') return
    if (!this.ctx) {
      const AudioCtx =
        window.AudioContext ||
        (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext
      if (!AudioCtx) return
      try {
        this.ctx = new AudioCtx({ latencyHint: 'interactive' })
        this.gainNode = this.ctx.createGain()
        this.gainNode.gain.value = this.muted ? 0 : 1
        this.gainNode.connect(this.ctx.destination)
        this.nextPlayTime = 0
      } catch {
        this.ctx = null
        this.gainNode = null
        return
      }
    }
    if (this.ctx && this.ctx.state === 'suspended') {
      void this.ctx.resume().catch(() => {})
    }
  }

  /**
   * Must be called synchronously inside a user click handler so WebKitGTK / Safari / Chrome
   * unlocks AudioContext output immediately without autoplay blocking.
   */
  unlockOnUserGesture(): void {
    this.muted = false
    this.ensureRunning()
    const ctx = this.ctx
    const gain = this.gainNode
    if (!ctx || !gain) return
    try {
      gain.gain.setValueAtTime(1, ctx.currentTime)
      if (ctx.state === 'suspended') {
        void ctx.resume().catch(() => {})
      }
      const silent = ctx.createBuffer(1, 1, ctx.sampleRate || 48000)
      const src = ctx.createBufferSource()
      src.buffer = silent
      src.connect(gain)
      src.start(0)
    } catch {
      // ignore unlock errors
    }
  }

  setMuted(muted: boolean): void {
    this.muted = muted
    if (this.gainNode && this.ctx) {
      this.gainNode.gain.setValueAtTime(muted ? 0 : 1, this.ctx.currentTime)
    }
  }

  pushPacket(pkt: ParsedAudioWsPacket): void {
    if (this.destroyed || this.muted) return
    if (!this.ctx || !this.gainNode) {
      this.ensureRunning()
    }
    const ctx = this.ctx
    const gain = this.gainNode
    if (!ctx || !gain) return
    if (ctx.state === 'suspended') {
      void ctx.resume().catch(() => {})
    }

    const bytesPerFrame = pkt.channels * 2
    const frameCount = Math.floor(pkt.pcmBytes.byteLength / bytesPerFrame)
    if (frameCount <= 0) return

    const audioBuf = ctx.createBuffer(pkt.channels, frameCount, pkt.sampleRate)
    const view = new DataView(
      pkt.pcmBytes.buffer,
      pkt.pcmBytes.byteOffset,
      frameCount * bytesPerFrame,
    )

    if (pkt.channels === 2) {
      const left = audioBuf.getChannelData(0)
      const right = audioBuf.getChannelData(1)
      let off = 0
      for (let i = 0; i < frameCount; i++) {
        left[i] = view.getInt16(off, true) / 32768
        right[i] = view.getInt16(off + 2, true) / 32768
        off += 4
      }
    } else {
      const mono = audioBuf.getChannelData(0)
      let off = 0
      for (let i = 0; i < frameCount; i++) {
        mono[i] = view.getInt16(off, true) / 32768
        off += 2
      }
    }

    const now = ctx.currentTime
    // Keep tight ~55ms jitter cushion; snap forward if queue drifted behind or >240ms ahead.
    if (this.nextPlayTime < now + 0.015 || this.nextPlayTime > now + 0.24) {
      this.nextPlayTime = now + 0.055
    }

    const src = ctx.createBufferSource()
    src.buffer = audioBuf
    src.connect(gain)
    src.start(this.nextPlayTime)
    this.nextPlayTime += audioBuf.duration
  }

  reset(): void {
    this.nextPlayTime = 0
  }

  destroy(): void {
    this.destroyed = true
    this.nextPlayTime = 0
    if (this.ctx) {
      const c = this.ctx
      this.ctx = null
      this.gainNode = null
      void c.close().catch(() => {})
    }
  }
}
