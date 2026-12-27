/**
 * Zero-latency WebAudio cute-robot micro-vocalization synthesizer (Astro Bot / WALL-E / EVE style).
 * Synthesizes silky FM-warmed harmonic glissando chirps with distinct Boy (warm clear mid-high)
 * and Girl (sparkling +4 semitones) pitch profiles.
 */

export type RobotSfxKind = 'greet' | 'listen' | 'thinking' | 'click' | 'type' | 'done' | 'sleep'
export type RobotPersona = 'boy' | 'girl'

type ChirpNote = {
  start: number
  dur: number
  f0: number
  f1: number
  gain: number
}

const BOY_NOTES: Record<RobotSfxKind, ChirpNote[]> = {
  greet: [
    { start: 0.0, dur: 0.075, f0: 587, f1: 784, gain: 0.16 },
    { start: 0.068, dur: 0.115, f0: 784, f1: 1046, gain: 0.18 },
  ],
  listen: [
    { start: 0.0, dur: 0.065, f0: 523, f1: 698, gain: 0.14 },
    { start: 0.055, dur: 0.095, f0: 784, f1: 988, gain: 0.16 },
  ],
  thinking: [
    { start: 0.0, dur: 0.065, f0: 554, f1: 622, gain: 0.11 },
    { start: 0.075, dur: 0.085, f0: 622, f1: 740, gain: 0.12 },
  ],
  click: [{ start: 0.0, dur: 0.052, f0: 730, f1: 1020, gain: 0.10 }],
  type: [
    { start: 0.0, dur: 0.032, f0: 780, f1: 890, gain: 0.08 },
    { start: 0.038, dur: 0.032, f0: 890, f1: 1015, gain: 0.08 },
    { start: 0.076, dur: 0.036, f0: 825, f1: 1080, gain: 0.09 },
  ],
  done: [
    { start: 0.0, dur: 0.065, f0: 622, f1: 698, gain: 0.14 },
    { start: 0.06, dur: 0.065, f0: 784, f1: 830, gain: 0.15 },
    { start: 0.12, dur: 0.125, f0: 932, f1: 1109, gain: 0.17 },
  ],
  sleep: [
    { start: 0.0, dur: 0.095, f0: 698, f1: 554, gain: 0.13 },
    { start: 0.09, dur: 0.135, f0: 523, f1: 392, gain: 0.12 },
  ],
}

const GIRL_NOTES: Record<RobotSfxKind, ChirpNote[]> = {
  greet: [
    { start: 0.0, dur: 0.075, f0: 740, f1: 988, gain: 0.16 },
    { start: 0.068, dur: 0.115, f0: 988, f1: 1318, gain: 0.18 },
  ],
  listen: [
    { start: 0.0, dur: 0.065, f0: 660, f1: 880, gain: 0.14 },
    { start: 0.055, dur: 0.095, f0: 988, f1: 1245, gain: 0.16 },
  ],
  thinking: [
    { start: 0.0, dur: 0.065, f0: 698, f1: 784, gain: 0.11 },
    { start: 0.075, dur: 0.085, f0: 784, f1: 932, gain: 0.12 },
  ],
  click: [{ start: 0.0, dur: 0.052, f0: 920, f1: 1280, gain: 0.10 }],
  type: [
    { start: 0.0, dur: 0.032, f0: 980, f1: 1120, gain: 0.08 },
    { start: 0.038, dur: 0.032, f0: 1120, f1: 1280, gain: 0.08 },
    { start: 0.076, dur: 0.036, f0: 1040, f1: 1360, gain: 0.09 },
  ],
  done: [
    { start: 0.0, dur: 0.065, f0: 784, f1: 880, gain: 0.14 },
    { start: 0.06, dur: 0.065, f0: 988, f1: 1046, gain: 0.15 },
    { start: 0.12, dur: 0.125, f0: 1175, f1: 1397, gain: 0.17 },
  ],
  sleep: [
    { start: 0.0, dur: 0.095, f0: 880, f1: 698, gain: 0.13 },
    { start: 0.09, dur: 0.135, f0: 659, f1: 494, gain: 0.12 },
  ],
}

let sharedAudioCtx: AudioContext | null = null
let lastPlayedMs = 0

function getAudioContext(): AudioContext | null {
  if (typeof window === 'undefined') return null
  const Ctor =
    window.AudioContext ||
    (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext
  if (!Ctor) return null
  if (!sharedAudioCtx) {
    try {
      sharedAudioCtx = new Ctor()
    } catch {
      return null
    }
  }
  if (sharedAudioCtx.state === 'suspended') {
    void sharedAudioCtx.resume().catch(() => {})
  }
  return sharedAudioCtx
}

export function playRobotSfx(
  kind: RobotSfxKind,
  persona: RobotPersona = 'boy',
  enabled = true,
): void {
  if (!enabled) return
  const nowMs = typeof performance !== 'undefined' ? performance.now() : Date.now()
  const minGap = kind === 'click' || kind === 'type' ? 95 : 65
  if (nowMs - lastPlayedMs < minGap) return
  lastPlayedMs = nowMs

  const ctx = getAudioContext()
  if (!ctx) return

  const notes = persona === 'girl' ? GIRL_NOTES[kind] : BOY_NOTES[kind]
  const t0 = ctx.currentTime + 0.005

  for (const note of notes) {
    try {
      const start = t0 + note.start
      const end = start + note.dur

      // Primary sine fundamental + subtle soft 2nd harmonic bell shimmer
      const osc1 = ctx.createOscillator()
      const osc2 = ctx.createOscillator()
      const gain1 = ctx.createGain()
      const gain2 = ctx.createGain()

      osc1.type = 'sine'
      osc1.frequency.setValueAtTime(note.f0, start)
      osc1.frequency.exponentialRampToValueAtTime(Math.max(80, note.f1), end)

      osc2.type = 'triangle'
      osc2.frequency.setValueAtTime(note.f0 * 2, start)
      osc2.frequency.exponentialRampToValueAtTime(Math.max(160, note.f1 * 2), end)

      gain1.gain.setValueAtTime(0.0001, start)
      gain1.gain.linearRampToValueAtTime(note.gain, start + note.dur * 0.18)
      gain1.gain.exponentialRampToValueAtTime(0.0001, end)

      gain2.gain.setValueAtTime(0.0001, start)
      gain2.gain.linearRampToValueAtTime(note.gain * 0.22, start + note.dur * 0.16)
      gain2.gain.exponentialRampToValueAtTime(0.0001, end)

      osc1.connect(gain1)
      osc2.connect(gain2)
      gain1.connect(ctx.destination)
      gain2.connect(ctx.destination)

      osc1.start(start)
      osc2.start(start)
      osc1.stop(end + 0.015)
      osc2.stop(end + 0.015)
    } catch {
      // Ignore autoplay-blocked AudioContext errors silently
    }
  }
}
