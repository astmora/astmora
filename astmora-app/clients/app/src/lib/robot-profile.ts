import { useSyncExternalStore } from 'react'

import { playRobotSfx, type RobotPersona } from '@/lib/robot-sfx'
import { apiUrl } from '@/server-base'

export type RobotVoiceStyle = 'cute_robot' | 'natural'

export type RobotProfileState = {
  persona: RobotPersona
  sfx_enabled: boolean
  voice_style: RobotVoiceStyle
  tts_voice: string
  accent_hex: string
  label: string
}

const STORAGE_KEY = 'astmora.robot.profile.v1'

const DEFAULT_PROFILE: RobotProfileState = {
  persona: 'boy',
  sfx_enabled: true,
  voice_style: 'cute_robot',
  tts_voice: 'Dylan',
  accent_hex: '#38BDF8',
  label: '小墨 · 男款冰蓝',
}

function normalizeProfile(raw: Partial<RobotProfileState> | null | undefined): RobotProfileState {
  const persona: RobotPersona =
    raw?.persona === 'girl' ? 'girl' : 'boy'
  const voice_style: RobotVoiceStyle =
    raw?.voice_style === 'natural' ? 'natural' : 'cute_robot'
  const sfx_enabled =
    typeof raw?.sfx_enabled === 'boolean' ? raw.sfx_enabled : true
  const tts_voice =
    (typeof raw?.tts_voice === 'string' && raw.tts_voice.trim()) ||
    (persona === 'girl' ? 'Serena' : 'Dylan')
  return {
    persona,
    sfx_enabled,
    voice_style,
    tts_voice,
    accent_hex: persona === 'girl' ? '#FB7185' : '#38BDF8',
    label: persona === 'girl' ? '小柠 · 女款猫耳' : '小墨 · 男款冰蓝',
  }
}

function readCached(): RobotProfileState {
  if (typeof window === 'undefined') return DEFAULT_PROFILE
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY)
    if (!raw) return DEFAULT_PROFILE
    return normalizeProfile(JSON.parse(raw) as Partial<RobotProfileState>)
  } catch {
    return DEFAULT_PROFILE
  }
}

let currentProfile: RobotProfileState = readCached()
let fetchedOnce = false
const listeners = new Set<() => void>()

if (typeof window !== 'undefined') {
  window.addEventListener('astmora:robot-profile', (ev) => {
    const detail = (ev as CustomEvent<Partial<RobotProfileState>>).detail
    if (detail) applyRemoteRobotProfile(detail)
  })
}

function emitChange() {
  if (typeof window !== 'undefined') {
    try {
      window.localStorage.setItem(STORAGE_KEY, JSON.stringify(currentProfile))
    } catch {
      // ignore storage quota
    }
  }
  for (const l of listeners) {
    l()
  }
}

export function getRobotProfileSnapshot(): RobotProfileState {
  return currentProfile
}

export function applyRemoteRobotProfile(raw: Partial<RobotProfileState> | null | undefined): void {
  if (!raw) return
  const next = normalizeProfile({ ...currentProfile, ...raw })
  if (
    next.persona === currentProfile.persona &&
    next.sfx_enabled === currentProfile.sfx_enabled &&
    next.voice_style === currentProfile.voice_style &&
    next.tts_voice === currentProfile.tts_voice
  ) {
    return
  }
  currentProfile = next
  emitChange()
}

export async function refreshRobotProfile(): Promise<RobotProfileState> {
  try {
    const res = await fetch(apiUrl('/api/robot/profile'), { credentials: 'include' })
    if (res.ok) {
      const data = (await res.json()) as Partial<RobotProfileState>
      applyRemoteRobotProfile(data)
    }
  } catch {
    // keep cached profile offline
  }
  return currentProfile
}

export async function updateRobotProfile(patch: {
  persona?: RobotPersona
  sfx_enabled?: boolean
  voice_style?: RobotVoiceStyle
  tts_voice?: string
  sync_voice?: boolean
}): Promise<RobotProfileState> {
  // Optimistic local update for zero-latency UI response
  const optimisticNext = normalizeProfile({
    ...currentProfile,
    ...patch,
    tts_voice:
      patch.tts_voice ??
      (patch.persona && patch.sync_voice !== false
        ? patch.persona === 'girl'
          ? 'Serena'
          : 'Dylan'
        : currentProfile.tts_voice),
  })
  currentProfile = optimisticNext
  emitChange()

  if (patch.persona || patch.sfx_enabled === true) {
    playRobotSfx('greet', currentProfile.persona, currentProfile.sfx_enabled)
  }

  try {
    const res = await fetch(apiUrl('/api/robot/profile'), {
      method: 'POST',
      credentials: 'include',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ sync_voice: true, ...patch }),
    })
    if (res.ok) {
      const data = (await res.json()) as { profile?: Partial<RobotProfileState> }
      if (data.profile) {
        applyRemoteRobotProfile(data.profile)
      }
    }
  } catch {
    // keep optimistic local state
  }
  return currentProfile
}

function subscribe(cb: () => void): () => void {
  listeners.add(cb)
  if (!fetchedOnce && typeof window !== 'undefined') {
    fetchedOnce = true
    void refreshRobotProfile()
  }
  return () => {
    listeners.delete(cb)
  }
}

export function useRobotProfile(): RobotProfileState {
  return useSyncExternalStore(subscribe, getRobotProfileSnapshot, () => DEFAULT_PROFILE)
}
