/**
 * Zero-dependency Web Audio synthesizer for subtle, tactile Digital World feedback:
 *  - Brushed-brass command bell chime
 *  - Soft pentatonic sparkle chime (approvals, task drop, petting Robo-Cat)
 *  - Gentle filtered rain ambiance during Rainy Midnight (`obsidian`)
 *
 * Strictly opt-in (muted until user toggles sound ON).
 */
export class WorldSoundscape {
  private ctx: AudioContext | null = null
  private enabled = false
  private rainActive = false
  private rainNode: AudioNode | null = null
  private rainGain: GainNode | null = null

  private ensureContext(): AudioContext | null {
    if (typeof window === 'undefined') return null
    if (!this.ctx) {
      const Ctor =
        window.AudioContext ||
        (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext
      if (!Ctor) return null
      try {
        this.ctx = new Ctor()
      } catch {
        return null
      }
    }
    if (this.ctx.state === 'suspended') {
      void this.ctx.resume().catch(() => {})
    }
    return this.ctx
  }

  public setEnabled(enabled: boolean, isRaining: boolean) {
    this.enabled = enabled
    if (!enabled) {
      this.stopRain()
      return
    }
    this.ensureContext()
    this.syncRain(isRaining)
  }

  public syncRain(isRaining: boolean) {
    this.rainActive = isRaining
    if (!this.enabled || !isRaining) {
      this.stopRain()
      return
    }
    const ctx = this.ensureContext()
    if (!ctx || this.rainNode) return

    const bufferSize = ctx.sampleRate * 2
    const buffer = ctx.createBuffer(1, bufferSize, ctx.sampleRate)
    const data = buffer.getChannelData(0)
    let b0 = 0
    let b1 = 0
    let b2 = 0
    for (let i = 0; i < bufferSize; i += 1) {
      const white = Math.random() * 2 - 1
      b0 = 0.997 * b0 + white * 0.029
      b1 = 0.985 * b1 + white * 0.032
      b2 = 0.95 * b2 + white * 0.048
      data[i] = (b0 + b1 + b2 + white * 0.015) * 0.35
    }

    const source = ctx.createBufferSource()
    source.buffer = buffer
    source.loop = true

    const filter = ctx.createBiquadFilter()
    filter.type = 'bandpass'
    filter.frequency.value = 950
    filter.Q.value = 0.55

    const gain = ctx.createGain()
    gain.gain.setValueAtTime(0.0001, ctx.currentTime)
    gain.gain.exponentialRampToValueAtTime(0.045, ctx.currentTime + 0.8)

    source.connect(filter)
    filter.connect(gain)
    gain.connect(ctx.destination)
    source.start()

    this.rainNode = source
    this.rainGain = gain
  }

  private stopRain() {
    if (this.rainGain && this.ctx) {
      try {
        this.rainGain.gain.setTargetAtTime(0.0001, this.ctx.currentTime, 0.12)
      } catch {
        // ignore
      }
    }
    const node = this.rainNode
    this.rainNode = null
    this.rainGain = null
    if (node) {
      window.setTimeout(() => {
        try {
          ;(node as AudioBufferSourceNode).stop()
          node.disconnect()
        } catch {
          // ignore
        }
      }, 320)
    }
  }

  /** Warm brushed-brass desk bell harmonic chime. */
  public playBell() {
    if (!this.enabled) return
    const ctx = this.ensureContext()
    if (!ctx) return
    const now = ctx.currentTime
    const partials: Array<[number, number, number]> = [
      [880, 0.14, 1.35],
      [1760, 0.07, 0.95],
      [2637, 0.035, 0.65],
    ]
    for (const [freq, peak, dur] of partials) {
      const osc = ctx.createOscillator()
      const gain = ctx.createGain()
      osc.type = 'sine'
      osc.frequency.setValueAtTime(freq, now)
      gain.gain.setValueAtTime(0.0001, now)
      gain.gain.exponentialRampToValueAtTime(peak, now + 0.012)
      gain.gain.exponentialRampToValueAtTime(0.0001, now + dur)
      osc.connect(gain)
      gain.connect(ctx.destination)
      osc.start(now)
      osc.stop(now + dur + 0.04)
    }
  }

  /** Crisp uplifting 2-note pentatonic sparkle chime (approvals / task drops / petting). */
  public playSparkle() {
    if (!this.enabled) return
    const ctx = this.ensureContext()
    if (!ctx) return
    const now = ctx.currentTime
    const notes = [659.25, 987.77] // E5 -> B5
    notes.forEach((freq, idx) => {
      const t = now + idx * 0.085
      const osc = ctx.createOscillator()
      const gain = ctx.createGain()
      osc.type = 'triangle'
      osc.frequency.setValueAtTime(freq, t)
      gain.gain.setValueAtTime(0.0001, t)
      gain.gain.exponentialRampToValueAtTime(0.08, t + 0.015)
      gain.gain.exponentialRampToValueAtTime(0.0001, t + 0.42)
      osc.connect(gain)
      gain.connect(ctx.destination)
      osc.start(t)
      osc.stop(t + 0.45)
    })
  }

  public dispose() {
    this.stopRain()
    if (this.ctx) {
      void this.ctx.close().catch(() => {})
      this.ctx = null
    }
    this.rainActive = false
  }

  public isRaining(): boolean {
    return this.rainActive
  }
}
