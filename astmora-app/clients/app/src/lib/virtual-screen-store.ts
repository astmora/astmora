import { useSyncExternalStore } from 'react'

export type MoraLinkActionSummary = {
  name: string
  description?: string
}

export type MoraLinkScreenAsset = {
  id: string
  kind: string
  name: string
  alias: string
  host_platform?: string | null
  online: boolean
  actions: MoraLinkActionSummary[]
}

export type DesktopDisplayInfo = {
  name: string
  left: number
  top: number
  width: number
  height: number
  is_virtual: boolean
  primary: boolean
}

export type DesktopControlState = {
  active_display?: string | null
  agent_display?: string | null
  human_takeover?: boolean
  owner?: string
  pause_reason?: string | null
  stream_active?: boolean
  virtual_displays?: unknown[]
}

export type AndroidVirtualSession = {
  displayId: number
  pkg: string
  label: string
  muted: boolean
}

export type PipPosition = {
  x: number
  y: number
}

export type PipSize = {
  width: number
  height: number
}

export type VirtualScreenState = {
  assetId: string
  display: string
  displayId: number
  streamEnabled: boolean
  pipOpen: boolean
  pipMinimized: boolean
  pipPosition: PipPosition | null
  pipSize: PipSize
  fps: number
  quality: number
  interactive: boolean
}

export const VIRTUAL_SCREEN_STORAGE_KEY = 'astmora-virtual-screen-state'
export const OPEN_WORKBENCH_VIRTUAL_SCREEN_EVENT = 'astmora:open-workbench-virtual-screen'

const PIP_MIN_WIDTH = 240
const PIP_MAX_WIDTH = 960
const PIP_MIN_HEIGHT = 180
const PIP_MAX_HEIGHT = 760
const PIP_MARGIN = 12
const DEFAULT_DESKTOP_PIP_SIZE: PipSize = { width: 460, height: 300 }
const DEFAULT_PHONE_PIP_SIZE: PipSize = { width: 280, height: 500 }

export function isScreenCapableAsset(asset: Pick<MoraLinkScreenAsset, 'online' | 'actions'> | null | undefined): boolean {
  if (!asset || !asset.online || !Array.isArray(asset.actions)) return false
  return asset.actions.some((a) => a.name === 'screen.capture')
}

export function isPhoneAsset(
  asset: Pick<MoraLinkScreenAsset, 'kind' | 'host_platform'> | null | undefined,
): boolean {
  if (!asset) return false
  const kind = (asset.kind || '').trim().toLowerCase()
  const platform = (asset.host_platform || '').trim().toLowerCase()
  return kind === 'phone' || kind === 'tablet' || platform === 'android' || platform === 'harmonyos'
}

export function mapClientPointToScreen(
  clientX: number,
  clientY: number,
  rect: { left: number; top: number; width: number; height: number },
  screenWidth: number,
  screenHeight: number,
): { x: number; y: number } | null {
  if (
    !Number.isFinite(clientX) ||
    !Number.isFinite(clientY) ||
    !Number.isFinite(rect.left) ||
    !Number.isFinite(rect.top) ||
    !Number.isFinite(rect.width) ||
    !Number.isFinite(rect.height) ||
    rect.width <= 0 ||
    rect.height <= 0 ||
    !Number.isFinite(screenWidth) ||
    !Number.isFinite(screenHeight) ||
    screenWidth <= 0 ||
    screenHeight <= 0
  ) {
    return null
  }
  const relX = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width))
  const relY = Math.max(0, Math.min(1, (clientY - rect.top) / rect.height))
  const maxX = Math.max(0, Math.round(screenWidth) - 1)
  const maxY = Math.max(0, Math.round(screenHeight) - 1)
  return {
    x: Math.min(maxX, Math.max(0, Math.round(relX * maxX))),
    y: Math.min(maxY, Math.max(0, Math.round(relY * maxY))),
  }
}

export function clampPipSize(size: PipSize, viewportW: number, viewportH: number): PipSize {
  const maxAllowedW = Math.max(PIP_MIN_WIDTH, Math.min(PIP_MAX_WIDTH, Math.floor(viewportW - PIP_MARGIN * 2)))
  const maxAllowedH = Math.max(PIP_MIN_HEIGHT, Math.min(PIP_MAX_HEIGHT, Math.floor(viewportH - PIP_MARGIN * 2)))
  return {
    width: Math.min(maxAllowedW, Math.max(PIP_MIN_WIDTH, Math.round(Number.isFinite(size.width) ? size.width : DEFAULT_DESKTOP_PIP_SIZE.width))),
    height: Math.min(maxAllowedH, Math.max(PIP_MIN_HEIGHT, Math.round(Number.isFinite(size.height) ? size.height : DEFAULT_DESKTOP_PIP_SIZE.height))),
  }
}

export function clampPipRect(
  pos: PipPosition,
  size: PipSize,
  viewportW: number,
  viewportH: number,
): { position: PipPosition; size: PipSize } {
  const clampedSize = clampPipSize(size, viewportW, viewportH)
  const maxX = Math.max(PIP_MARGIN, Math.floor(viewportW - clampedSize.width - PIP_MARGIN))
  const maxY = Math.max(PIP_MARGIN, Math.floor(viewportH - clampedSize.height - PIP_MARGIN))
  return {
    position: {
      x: Math.min(maxX, Math.max(PIP_MARGIN, Math.round(Number.isFinite(pos.x) ? pos.x : maxX))),
      y: Math.min(maxY, Math.max(PIP_MARGIN, Math.round(Number.isFinite(pos.y) ? pos.y : maxY))),
    },
    size: clampedSize,
  }
}

export function normalizeVirtualSession(raw: unknown): AndroidVirtualSession | null {
  if (!raw || typeof raw !== 'object') return null
  const obj = raw as Record<string, unknown>
  const rawId = obj.displayId ?? obj.display_id
  const displayId = typeof rawId === 'number' ? rawId : Number(rawId)
  if (!Number.isInteger(displayId) || displayId < 0) return null
  const pkg = String(obj.pkg ?? obj.packageName ?? obj.package ?? '').trim()
  const label = String(obj.label ?? obj.appName ?? obj.name ?? (pkg || `虚拟屏 #${displayId}`)).trim()
  const muted = typeof obj.muted === 'boolean' ? obj.muted : Boolean(obj.audioMuted)
  return { displayId, pkg, label, muted }
}

function defaultState(): VirtualScreenState {
  return {
    assetId: '',
    display: 'auto',
    displayId: 0,
    streamEnabled: false,
    pipOpen: false,
    pipMinimized: false,
    pipPosition: null,
    pipSize: { ...DEFAULT_DESKTOP_PIP_SIZE },
    fps: 5,
    quality: 72,
    interactive: true,
  }
}

function loadInitialState(): VirtualScreenState {
  const fallback = defaultState()
  if (typeof window === 'undefined' || typeof localStorage === 'undefined') {
    return fallback
  }
  try {
    const raw = localStorage.getItem(VIRTUAL_SCREEN_STORAGE_KEY)
    if (!raw) return fallback
    const parsed = JSON.parse(raw) as Partial<VirtualScreenState> | null
    if (!parsed || typeof parsed !== 'object') return fallback
    const pipSize =
      parsed.pipSize &&
      typeof parsed.pipSize.width === 'number' &&
      typeof parsed.pipSize.height === 'number'
        ? {
            width: Math.min(PIP_MAX_WIDTH, Math.max(PIP_MIN_WIDTH, Math.round(parsed.pipSize.width))),
            height: Math.min(PIP_MAX_HEIGHT, Math.max(PIP_MIN_HEIGHT, Math.round(parsed.pipSize.height))),
          }
        : fallback.pipSize
    const pipPosition =
      parsed.pipPosition &&
      typeof parsed.pipPosition.x === 'number' &&
      typeof parsed.pipPosition.y === 'number'
        ? { x: Math.round(parsed.pipPosition.x), y: Math.round(parsed.pipPosition.y) }
        : null
    return {
      assetId: typeof parsed.assetId === 'string' ? parsed.assetId : '',
      display: typeof parsed.display === 'string' && parsed.display.trim() ? parsed.display : 'auto',
      displayId: typeof parsed.displayId === 'number' && parsed.displayId >= 0 ? Math.floor(parsed.displayId) : 0,
      streamEnabled: false,
      pipOpen: Boolean(parsed.pipOpen),
      pipMinimized: Boolean(parsed.pipMinimized),
      pipPosition,
      pipSize,
      fps: typeof parsed.fps === 'number' ? Math.min(15, Math.max(1, Math.round(parsed.fps))) : 5,
      quality:
        typeof parsed.quality === 'number'
          ? Math.min(95, Math.max(30, Math.round(parsed.quality)))
          : 72,
      interactive: typeof parsed.interactive === 'boolean' ? parsed.interactive : true,
    }
  } catch {
    return fallback
  }
}

let storeState: VirtualScreenState = loadInitialState()
let hasCustomPipSize = Boolean(
  storeState.pipSize.width !== DEFAULT_DESKTOP_PIP_SIZE.width ||
    storeState.pipSize.height !== DEFAULT_DESKTOP_PIP_SIZE.height,
)
const listeners = new Set<() => void>()

function persistState(next: VirtualScreenState) {
  if (typeof window === 'undefined' || typeof localStorage === 'undefined') return
  try {
    const { streamEnabled: _streamEnabled, ...persisted } = next
    localStorage.setItem(VIRTUAL_SCREEN_STORAGE_KEY, JSON.stringify(persisted))
  } catch {
    // Ignore storage quota / privacy errors.
  }
}

function updateState(updater: (prev: VirtualScreenState) => VirtualScreenState) {
  const next = updater(storeState)
  if (next === storeState) return
  storeState = next
  persistState(next)
  for (const listener of listeners) {
    listener()
  }
}

export function getVirtualScreenState(): VirtualScreenState {
  return storeState
}

export function subscribeVirtualScreenState(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

export function useVirtualScreenState(): VirtualScreenState {
  return useSyncExternalStore(subscribeVirtualScreenState, getVirtualScreenState, getVirtualScreenState)
}

export function setVirtualScreenTarget(patch: {
  assetId?: string
  display?: string
  displayId?: number
}) {
  updateState((prev) => ({
    ...prev,
    ...(patch.assetId !== undefined ? { assetId: patch.assetId } : {}),
    ...(patch.display !== undefined ? { display: patch.display || 'auto' } : {}),
    ...(patch.displayId !== undefined ? { displayId: Math.max(0, Math.floor(patch.displayId)) } : {}),
  }))
}

export function startVirtualScreen() {
  updateState((prev) => ({
    ...prev,
    streamEnabled: true,
  }))
}

export function stopVirtualScreen() {
  updateState((prev) => ({
    ...prev,
    streamEnabled: false,
    pipOpen: false,
    pipMinimized: false,
  }))
}

export function updateVirtualScreenPrefs(patch: {
  fps?: number
  quality?: number
  interactive?: boolean
}) {
  updateState((prev) => ({
    ...prev,
    ...(patch.fps !== undefined ? { fps: Math.min(15, Math.max(1, Math.round(patch.fps))) } : {}),
    ...(patch.quality !== undefined ? { quality: Math.min(95, Math.max(30, Math.round(patch.quality))) } : {}),
    ...(patch.interactive !== undefined ? { interactive: patch.interactive } : {}),
  }))
}

export function openVirtualScreenPip(opts?: {
  assetId?: string
  display?: string
  displayId?: number
  isPhone?: boolean
}) {
  updateState((prev) => {
    const nextSize = !hasCustomPipSize
      ? opts?.isPhone
        ? { ...DEFAULT_PHONE_PIP_SIZE }
        : { ...DEFAULT_DESKTOP_PIP_SIZE }
      : prev.pipSize
    const vpW = typeof window !== 'undefined' ? window.innerWidth : 1280
    const vpH = typeof window !== 'undefined' ? window.innerHeight : 800
    const nextPos = prev.pipPosition
      ? clampPipRect(prev.pipPosition, nextSize, vpW, vpH).position
      : null
    return {
      ...prev,
      ...(opts?.assetId !== undefined ? { assetId: opts.assetId } : {}),
      ...(opts?.display !== undefined ? { display: opts.display || 'auto' } : {}),
      ...(opts?.displayId !== undefined ? { displayId: Math.max(0, Math.floor(opts.displayId)) } : {}),
      streamEnabled: true,
      pipOpen: true,
      pipMinimized: false,
      pipPosition: nextPos,
      pipSize: nextSize,
    }
  })
}

export function setVirtualScreenPipMinimized(minimized: boolean) {
  updateState((prev) => ({
    ...prev,
    pipMinimized: minimized,
  }))
}

export function setVirtualScreenPipGeometry(pos: PipPosition | null, size: PipSize) {
  hasCustomPipSize = true
  updateState((prev) => ({
    ...prev,
    pipPosition: pos,
    pipSize: size,
  }))
}

export function closeVirtualScreenPip() {
  updateState((prev) => ({
    ...prev,
    pipOpen: false,
    pipMinimized: false,
    streamEnabled: false,
  }))
}

export function dockVirtualScreenToWorkbench() {
  updateState((prev) => ({
    ...prev,
    pipOpen: false,
    pipMinimized: false,
    streamEnabled: true,
  }))
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(OPEN_WORKBENCH_VIRTUAL_SCREEN_EVENT))
  }
}
