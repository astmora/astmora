import { useSyncExternalStore } from 'react'

const avatarMap = new Map<string, string>()
const listeners = new Set<() => void>()

function emitChange() {
  for (const listener of listeners) {
    listener()
  }
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

/** Sync custom avatar URLs from a fresh agent list response. */
export function syncAgentAvatars(
  agents: ReadonlyArray<{ id: string; avatarUrl?: string | null }>,
): void {
  let changed = false
  const seen = new Set<string>()
  for (const agent of agents) {
    const id = agent.id.trim()
    if (!id) continue
    seen.add(id)
    const next = (agent.avatarUrl ?? '').trim()
    const prev = avatarMap.get(id) ?? ''
    if (next) {
      if (prev !== next) {
        avatarMap.set(id, next)
        changed = true
      }
    } else if (prev) {
      avatarMap.delete(id)
      changed = true
    }
  }
  for (const id of Array.from(avatarMap.keys())) {
    if (!seen.has(id)) {
      avatarMap.delete(id)
      changed = true
    }
  }
  if (changed) emitChange()
}

/** Update or clear a single agent's avatar URL immediately across all mounted Face avatars. */
export function setAgentAvatarUrl(agentId: string, avatarUrl?: string | null): void {
  const id = agentId.trim()
  if (!id) return
  const next = (avatarUrl ?? '').trim()
  const prev = avatarMap.get(id) ?? ''
  if (next) {
    if (prev !== next) {
      avatarMap.set(id, next)
      emitChange()
    }
  } else if (prev) {
    avatarMap.delete(id)
    emitChange()
  }
}

export function getAgentAvatarUrl(seed: string): string | undefined {
  const key = seed.trim()
  if (!key) return undefined
  return avatarMap.get(key)
}

export function useAgentAvatarUrl(seed: string): string | undefined {
  const key = seed.trim()
  return useSyncExternalStore(
    subscribe,
    () => (key ? avatarMap.get(key) : undefined),
    () => undefined,
  )
}
