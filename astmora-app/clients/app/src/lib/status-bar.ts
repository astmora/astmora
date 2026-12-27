import { useSyncExternalStore } from 'react'

export const DESKTOP_STATUSBAR_HEIGHT_PX = 26
export const STATUSBAR_VISIBLE_KEY = 'astmora.statusbar.visible'
export const STATUSBAR_VISIBILITY_EVENT = 'astmora:statusbar-visibility-changed'

export type StatusBarSide = 'left' | 'right'
export type StatusBarTone = 'default' | 'brand' | 'ok' | 'warn' | 'danger'

export type StatusBarContribution = {
  id: string
  side: StatusBarSide
  priority?: number
  label: string
  title?: string
  badge?: string
  tone?: StatusBarTone
  pulse?: boolean
  onClick?: () => void
}

const itemMap = new Map<string, StatusBarContribution>()
const itemListeners = new Set<() => void>()
let itemSnapshot: StatusBarContribution[] = []

function emitItems() {
  itemSnapshot = Array.from(itemMap.values()).sort((a, b) => {
    const pa = a.priority ?? 100
    const pb = b.priority ?? 100
    if (pa !== pb) return pa - pb
    return a.id.localeCompare(b.id)
  })
  for (const listener of itemListeners) {
    listener()
  }
}

/**
 * Register or update a cross-window bottom status bar contribution.
 * Plugins and screens can attach lightweight status pills to either side
 * without injecting fixed corner overlays that overlap page controls.
 */
export function registerStatusBarItem(item: StatusBarContribution): () => void {
  const id = item.id.trim()
  if (!id) return () => {}
  itemMap.set(id, { ...item, id })
  emitItems()
  return () => unregisterStatusBarItem(id)
}

export function unregisterStatusBarItem(id: string): void {
  if (itemMap.delete(id)) {
    emitItems()
  }
}

export function listStatusBarItems(side?: StatusBarSide): StatusBarContribution[] {
  if (!side) return itemSnapshot
  return itemSnapshot.filter((item) => item.side === side)
}

export function clearStatusBarItems(): void {
  if (itemMap.size === 0) return
  itemMap.clear()
  emitItems()
}

export function subscribeStatusBarItems(listener: () => void): () => void {
  itemListeners.add(listener)
  return () => {
    itemListeners.delete(listener)
  }
}

export function useStatusBarItems(side?: StatusBarSide): StatusBarContribution[] {
  const all = useSyncExternalStore(subscribeStatusBarItems, () => itemSnapshot, () => itemSnapshot)
  return side ? all.filter((item) => item.side === side) : all
}

// ---------------------------------------------------------------------------
// Visibility preference (desktop only; mobile always uses MobileTabBar)
// ---------------------------------------------------------------------------

const visibilityListeners = new Set<() => void>()
let cachedVisible: boolean | null = null

export function readStatusBarVisible(): boolean {
  if (cachedVisible !== null) return cachedVisible
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem(STATUSBAR_VISIBLE_KEY)
      if (raw === '0' || raw === 'false') {
        cachedVisible = false
        return false
      }
    }
  } catch {
    // Ignore storage read errors.
  }
  cachedVisible = true
  return true
}

export function setStatusBarVisible(visible: boolean): void {
  cachedVisible = visible
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(STATUSBAR_VISIBLE_KEY, visible ? '1' : '0')
    }
  } catch {
    // Ignore storage write errors.
  }
  for (const listener of visibilityListeners) {
    listener()
  }
  if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function') {
    window.dispatchEvent(new CustomEvent(STATUSBAR_VISIBILITY_EVENT, { detail: { visible } }))
  }
}

export function toggleStatusBarVisible(): boolean {
  const next = !readStatusBarVisible()
  setStatusBarVisible(next)
  return next
}

export function resetStatusBarVisibleCache(): void {
  cachedVisible = null
}

function subscribeVisibility(listener: () => void): () => void {
  visibilityListeners.add(listener)
  return () => {
    visibilityListeners.delete(listener)
  }
}

export function useStatusBarVisible(): boolean {
  return useSyncExternalStore(subscribeVisibility, readStatusBarVisible, () => true)
}

// ---------------------------------------------------------------------------
// Pure cross-window summary helpers (unit-testable without DOM)
// ---------------------------------------------------------------------------

export type StatusBarRunSummaryItem = {
  id: string
  agentId: string
  agentName: string
  sessionId: string
  title: string
  model: string
  lastTool: string
}

export type StatusBarRuntimeSummary = {
  activeRuns: StatusBarRunSummaryItem[]
  activeCount: number
  draining: boolean
  defaultModel: string
  label: string
  tone: StatusBarTone
}

export function summarizeStatusBarRuntime(
  overview: {
    default_model?: string
    runtime?: {
      draining?: boolean
      active_turns?: number
      active_forks?: number
      active_background_jobs?: number
      inflight_compacts?: number
    }
    live_runs?: Array<{
      id?: string
      agent_id?: string
      agent_name?: string
      session_id?: string | null
      title?: string
      model?: string
      last_tool?: string | null
    }>
  } | null | undefined,
): StatusBarRuntimeSummary {
  if (!overview) {
    return {
      activeRuns: [],
      activeCount: 0,
      draining: false,
      defaultModel: '',
      label: '',
      tone: 'default',
    }
  }
  const rt = overview.runtime ?? {}
  const draining = rt.draining === true
  const rawRuns = Array.isArray(overview.live_runs) ? overview.live_runs : []
  const seen = new Set<string>()
  const activeRuns: StatusBarRunSummaryItem[] = []
  for (const run of rawRuns) {
    const id = typeof run.id === 'string' && run.id.trim() ? run.id.trim() : ''
    const agentId = typeof run.agent_id === 'string' ? run.agent_id.trim() : ''
    const dedupeKey = id || `${agentId}:${run.session_id ?? 'main'}`
    if (!dedupeKey || seen.has(dedupeKey)) continue
    seen.add(dedupeKey)
    activeRuns.push({
      id: dedupeKey,
      agentId,
      agentName: (run.agent_name ?? '').trim() || agentId || '智能体',
      sessionId: (run.session_id ?? '').trim() || 'main',
      title: (run.title ?? '').trim() || '正在运行',
      model: (run.model ?? '').trim(),
      lastTool: (run.last_tool ?? '').trim(),
    })
  }
  const runtimeBusy =
    (rt.active_turns ?? 0) +
    (rt.active_forks ?? 0) +
    (rt.active_background_jobs ?? 0) +
    (rt.inflight_compacts ?? 0)
  const activeCount = Math.max(activeRuns.length, runtimeBusy)
  const defaultModel = (overview.default_model ?? '').trim()

  if (draining) {
    return {
      activeRuns,
      activeCount,
      draining: true,
      defaultModel,
      label: activeCount > 0 ? `排空中 · ${activeCount} 运行中` : '维护排空中',
      tone: 'warn',
    }
  }
  if (activeCount > 0) {
    return {
      activeRuns,
      activeCount,
      draining: false,
      defaultModel,
      label: `${activeCount} 运行中`,
      tone: 'ok',
    }
  }
  return {
    activeRuns,
    activeCount: 0,
    draining: false,
    defaultModel,
    label: '',
    tone: 'default',
  }
}

export type StatusBarMeshSummary = {
  online: boolean
  label: string
  title: string
  tone: StatusBarTone
}

export function summarizeStatusBarMesh(
  meshStatus:
    | { status?: string; device_name?: string; last_error?: string | null; active_tunnels?: unknown[] }
    | null
    | undefined,
  shareState: {
    providerIds?: string[]
    acpIds?: string[]
    peers?: Array<{ online?: boolean; providers?: unknown[]; acpAgents?: unknown[] }>
  } | null | undefined,
): StatusBarMeshSummary {
  const rawStatus = (meshStatus?.status ?? '').trim().toLowerCase()
  const ready = rawStatus === 'ready'
  const connecting = rawStatus === 'connecting' || rawStatus === 'starting'
  const peers = shareState?.peers ?? []
  const onlinePeers = peers.filter((p) => p.online === true).length
  const sharedOut = (shareState?.providerIds?.length ?? 0) + (shareState?.acpIds?.length ?? 0)

  if (!ready && peers.length === 0 && sharedOut === 0) {
    if (connecting) {
      return {
        online: false,
        label: 'Mesh 连接中…',
        title: '正在连接 Astmora Mesh 组网…',
        tone: 'warn',
      }
    }
    const errDetail = (meshStatus?.last_error ?? '').trim()
    return {
      online: false,
      label: 'Mesh 未连接',
      title: errDetail ? `尚未连接 Mesh 组网：${errDetail}` : '尚未连接 Mesh 组网',
      tone: 'default',
    }
  }

  const parts: string[] = []
  if (ready) parts.push('Mesh')
  if (peers.length > 0) {
    parts.push(`共享算力 ${onlinePeers}/${peers.length}`)
  } else if (sharedOut > 0) {
    parts.push(`已开放 ${sharedOut}`)
  }
  const detailParts: string[] = []
  if (meshStatus?.device_name) detailParts.push(`本机节点：${meshStatus.device_name}`)
  if (peers.length > 0) detailParts.push(`已接入 ${peers.length} 台共享设备（${onlinePeers} 台在线）`)
  if (sharedOut > 0) detailParts.push(`本机已开放 ${sharedOut} 项算力`)
  return {
    online: ready,
    label: parts.join(' · ') || 'Mesh',
    title: detailParts.length > 0 ? detailParts.join(' · ') : 'Mesh 组网在线',
    tone: peers.length > 0 || sharedOut > 0 ? 'ok' : 'default',
  }
}
