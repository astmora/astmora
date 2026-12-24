import { useSyncExternalStore } from 'react'

export type ControlActionSummary = {
  name: string
  description?: string
}

export type ScreenAssetSource = 'control' | 'control_session'

export type ControlScreenAsset = {
  id: string
  kind: string
  name: string
  alias: string
  host_platform?: string | null
  online: boolean
  actions: ControlActionSummary[]
  source?: ScreenAssetSource
  is_local?: boolean
  h264_supported?: boolean
  relation?: string
  requires_approval?: boolean
  auth_mode?: string
}

export function normalizeScreenAssets(controlDevices: ControlScreenAsset[]): ControlScreenAsset[] {
  const deduped: ControlScreenAsset[] = []
  const seenIds = new Set<string>()
  for (const dev of controlDevices) {
    if (seenIds.has(dev.id)) continue
    deduped.push({ ...dev, source: dev.source ?? 'control' })
    seenIds.add(dev.id)
  }
  return deduped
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
  last_ai_action?: string | null
  last_ai_display_id?: number
  updated_at?: string | null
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

export type VirtualScreenAssetHint = {
  id: string
  name?: string
  platform?: string
  source?: ScreenAssetSource
  isPhone?: boolean
}

export type VirtualScreenState = {
  assetId: string
  assetHint: VirtualScreenAssetHint | null
  display: string
  displayId: number
  streamEnabled: boolean
  pipOpen: boolean
  pipMinimized: boolean
  pipPosition: PipPosition | null
  pipSize: PipSize
  desktopPipSize: PipSize
  phonePipSize: PipSize
  fps: number
  quality: number
  interactive: boolean
}

export const VIRTUAL_SCREEN_STORAGE_KEY = 'astmora-virtual-screen-state'
export const OPEN_WORKBENCH_VIRTUAL_SCREEN_EVENT = 'astmora:open-workbench-virtual-screen'

const PIP_MIN_WIDTH = 240
const PIP_MAX_WIDTH = 1440
const PIP_MIN_HEIGHT = 180
const PIP_MAX_HEIGHT = 960
const PIP_MARGIN = 12
export const DEFAULT_DESKTOP_PIP_SIZE: PipSize = { width: 720, height: 450 }
export const DEFAULT_PHONE_PIP_SIZE: PipSize = { width: 340, height: 620 }

export function isScreenCapableAsset(
  asset: Pick<ControlScreenAsset, 'online' | 'actions'> | null | undefined,
): boolean {
  if (!asset || !asset.online || !Array.isArray(asset.actions)) return false
  return asset.actions.some((a) => a.name === 'screen.capture')
}

export function isPhoneAsset(
  asset: Pick<ControlScreenAsset, 'kind' | 'host_platform'> | null | undefined,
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
  fitMode: 'contain' | 'cover' | 'stretch' = 'stretch',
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
  const maxX = Math.max(0, Math.round(screenWidth) - 1)
  const maxY = Math.max(0, Math.round(screenHeight) - 1)
  let relX: number
  let relY: number
  if (fitMode === 'cover' || fitMode === 'contain') {
    const scaleX = rect.width / screenWidth
    const scaleY = rect.height / screenHeight
    const scale = fitMode === 'cover' ? Math.max(scaleX, scaleY) : Math.min(scaleX, scaleY)
    const renderedW = screenWidth * scale
    const renderedH = screenHeight * scale
    const offsetX = (rect.width - renderedW) / 2
    const offsetY = (rect.height - renderedH) / 2
    relX = Math.max(0, Math.min(1, (clientX - rect.left - offsetX) / renderedW))
    relY = Math.max(0, Math.min(1, (clientY - rect.top - offsetY) / renderedH))
  } else {
    relX = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width))
    relY = Math.max(0, Math.min(1, (clientY - rect.top) / rect.height))
  }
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
  const label = String(obj.label ?? obj.appName ?? obj.name ?? (pkg || `隔离屏 #${displayId}`)).trim()
  const muted = typeof obj.muted === 'boolean' ? obj.muted : Boolean(obj.audioMuted)
  return { displayId, pkg, label, muted }
}

export function resolvePipSizeForKind(size: PipSize | null | undefined, isPhone: boolean): PipSize {
  const fallback = isPhone ? DEFAULT_PHONE_PIP_SIZE : DEFAULT_DESKTOP_PIP_SIZE
  if (!size || !Number.isFinite(size.width) || !Number.isFinite(size.height)) {
    return { ...fallback }
  }
  const width = Math.min(PIP_MAX_WIDTH, Math.max(PIP_MIN_WIDTH, Math.round(size.width)))
  const height = Math.min(PIP_MAX_HEIGHT, Math.max(PIP_MIN_HEIGHT, Math.round(size.height)))
  // Auto-heal mismatched orientation (e.g. a Desktop inheriting a tall 280x500 Phone box, or a Phone inheriting a wide Desktop box).
  if (!isPhone && width < height) {
    return { ...DEFAULT_DESKTOP_PIP_SIZE }
  }
  if (isPhone && width > height) {
    return { ...DEFAULT_PHONE_PIP_SIZE }
  }
  return { width, height }
}

export function buildRemoteControlWindowUrl(
  opts: {
    assetId: string
    name?: string
    isPhone?: boolean
    platform?: string
    source?: ScreenAssetSource
    display?: string
    displayId?: number
  },
  baseOrigin?: string,
  basePath = '/',
): string {
  const sp = new URLSearchParams()
  sp.set('remote_window', '1')
  sp.set('assetId', opts.assetId.trim())
  if (opts.name?.trim()) sp.set('name', opts.name.trim())
  sp.set('isPhone', opts.isPhone ? '1' : '0')
  if (opts.platform?.trim()) sp.set('platform', opts.platform.trim())
  sp.set('source', opts.source ?? 'control')
  if (opts.isPhone) {
    if (typeof opts.displayId === 'number' && Number.isFinite(opts.displayId) && opts.displayId > 0) {
      sp.set('displayId', String(Math.floor(opts.displayId)))
    }
  } else if (opts.display?.trim() && opts.display.trim() !== 'auto') {
    sp.set('display', opts.display.trim())
  }
  const origin =
    baseOrigin ?? (typeof window !== 'undefined' && window.location ? window.location.origin : '')
  const cleanPath = basePath.startsWith('/') ? basePath : `/${basePath}`
  return `${origin}${cleanPath}?${sp.toString()}`
}

function defaultState(): VirtualScreenState {
  return {
    assetId: '',
    assetHint: null,
    display: 'auto',
    displayId: 0,
    streamEnabled: false,
    pipOpen: false,
    pipMinimized: false,
    pipPosition: null,
    pipSize: { ...DEFAULT_DESKTOP_PIP_SIZE },
    desktopPipSize: { ...DEFAULT_DESKTOP_PIP_SIZE },
    phonePipSize: { ...DEFAULT_PHONE_PIP_SIZE },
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
    const rawPipSize =
      parsed.pipSize &&
      typeof parsed.pipSize.width === 'number' &&
      typeof parsed.pipSize.height === 'number'
        ? {
            width: Math.min(PIP_MAX_WIDTH, Math.max(PIP_MIN_WIDTH, Math.round(parsed.pipSize.width))),
            height: Math.min(PIP_MAX_HEIGHT, Math.max(PIP_MIN_HEIGHT, Math.round(parsed.pipSize.height))),
          }
        : null
    const desktopPipSize = resolvePipSizeForKind(
      parsed.desktopPipSize ?? (rawPipSize && rawPipSize.width >= rawPipSize.height ? rawPipSize : null),
      false,
    )
    const phonePipSize = resolvePipSizeForKind(
      parsed.phonePipSize ?? (rawPipSize && rawPipSize.width < rawPipSize.height ? rawPipSize : null),
      true,
    )
    const pipSize = rawPipSize ?? desktopPipSize
    const pipPosition =
      parsed.pipPosition &&
      typeof parsed.pipPosition.x === 'number' &&
      typeof parsed.pipPosition.y === 'number'
        ? { x: Math.round(parsed.pipPosition.x), y: Math.round(parsed.pipPosition.y) }
        : null
    return {
      assetId: typeof parsed.assetId === 'string' ? parsed.assetId : '',
      assetHint: null,
      display: typeof parsed.display === 'string' && parsed.display.trim() ? parsed.display : 'auto',
      displayId: typeof parsed.displayId === 'number' && parsed.displayId >= 0 ? Math.floor(parsed.displayId) : 0,
      streamEnabled: false,
      pipOpen: Boolean(parsed.pipOpen),
      pipMinimized: Boolean(parsed.pipMinimized),
      pipPosition,
      pipSize,
      desktopPipSize,
      phonePipSize,
      fps: typeof parsed.fps === 'number' ? Math.min(60, Math.max(1, Math.round(parsed.fps))) : 5,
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
const listeners = new Set<() => void>()

function persistState(next: VirtualScreenState) {
  if (typeof window === 'undefined' || typeof localStorage === 'undefined') return
  try {
    const { streamEnabled: _streamEnabled, assetHint: _assetHint, ...persisted } = next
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
    ...(patch.fps !== undefined ? { fps: Math.min(60, Math.max(1, Math.round(patch.fps))) } : {}),
    ...(patch.quality !== undefined ? { quality: Math.min(95, Math.max(30, Math.round(patch.quality))) } : {}),
    ...(patch.interactive !== undefined ? { interactive: patch.interactive } : {}),
  }))
}

function openInlineVirtualScreenPip(opts?: {
  assetId?: string
  name?: string
  platform?: string
  source?: ScreenAssetSource
  display?: string
  displayId?: number
  isPhone?: boolean
}) {
  updateState((prev) => {
    const targetIsPhone =
      typeof opts?.isPhone === 'boolean'
        ? opts.isPhone
        : opts?.platform
          ? opts.platform.trim().toLowerCase() === 'android' ||
            opts.platform.trim().toLowerCase() === 'harmonyos'
          : prev.assetHint?.isPhone ?? false
    const preferredSize = targetIsPhone ? prev.phonePipSize : prev.desktopPipSize
    const nextSize = resolvePipSizeForKind(preferredSize, targetIsPhone)
    const vpW = typeof window !== 'undefined' ? window.innerWidth : 1280
    const vpH = typeof window !== 'undefined' ? window.innerHeight : 800
    const nextPos = prev.pipPosition
      ? clampPipRect(prev.pipPosition, nextSize, vpW, vpH).position
      : null
    const nextAssetId = opts?.assetId ?? prev.assetId
    const nextHint: VirtualScreenAssetHint | null = nextAssetId
      ? {
          id: nextAssetId,
          name: opts?.name ?? (prev.assetHint?.id === nextAssetId ? prev.assetHint.name : undefined),
          platform:
            opts?.platform ??
            (prev.assetHint?.id === nextAssetId ? prev.assetHint.platform : undefined),
          source:
            opts?.source ??
            (prev.assetHint?.id === nextAssetId ? prev.assetHint.source : undefined),
          isPhone: targetIsPhone,
        }
      : prev.assetHint
    return {
      ...prev,
      ...(opts?.assetId !== undefined ? { assetId: opts.assetId } : {}),
      assetHint: nextHint,
      ...(opts?.display !== undefined ? { display: opts.display || 'auto' } : {}),
      ...(opts?.displayId !== undefined ? { displayId: Math.max(0, Math.floor(opts.displayId)) } : {}),
      streamEnabled: true,
      pipOpen: true,
      pipMinimized: false,
      pipPosition: nextPos,
      pipSize: nextSize,
      ...(targetIsPhone ? { phonePipSize: nextSize } : { desktopPipSize: nextSize }),
    }
  })
}

export function tryOpenWebRemoteWindow(opts: {
  assetId: string
  name?: string
  isPhone?: boolean
  platform?: string
  source?: ScreenAssetSource
  display?: string
  displayId?: number
}): boolean {
  if (typeof window === 'undefined' || typeof window.open !== 'function' || !opts.assetId.trim()) {
    return false
  }
  const proto = window.location?.protocol
  if (proto !== 'http:' && proto !== 'https:') return false
  const url = buildRemoteControlWindowUrl(opts)
  const targetSuffix = opts.isPhone
    ? `d${opts.displayId ?? 0}`
    : (opts.display && opts.display !== 'auto' ? opts.display : 'auto').replace(/[^a-zA-Z0-9_-]/g, '_')
  const safeId = opts.assetId.replace(/[^a-zA-Z0-9_-]/g, '').slice(0, 32) || 'device'
  const targetName = `astmora-remote-${safeId}-${targetSuffix}`
  try {
    // Do NOT pass 'noopener' for same-origin studio windows, because HTML spec requires
    // window.open(..., 'noopener') to return null even on success (which would trigger PiP fallback).
    const opened = window.open(url, targetName)
    if (!opened) return false
    try {
      opened.focus()
    } catch {
      // Ignore focus restriction errors.
    }
    return true
  } catch {
    return false
  }
}

function isTauriNativeWindowSupported(): boolean {
  if (typeof window === 'undefined') return false
  if (window.top && window.top !== window) return false
  const win = window as unknown as {
    __TAURI__?: { core?: { invoke?: unknown } }
    __TAURI_INTERNALS__?: {
      invoke?: unknown
      metadata?: {
        currentWindow?: { label?: unknown }
        currentWebview?: { label?: unknown }
      }
    }
  }
  const hasInvoke =
    typeof win.__TAURI__?.core?.invoke === 'function' ||
    typeof win.__TAURI_INTERNALS__?.invoke === 'function'
  if (!hasInvoke) return false
  const meta = win.__TAURI_INTERNALS__?.metadata
  const label =
    (typeof meta?.currentWebview?.label === 'string' && meta.currentWebview.label) ||
    (typeof meta?.currentWindow?.label === 'string' && meta.currentWindow.label) ||
    ''
  return !label || label === 'main' || label.startsWith('remote-')
}

async function tryOpenNativeRemoteWindow(opts: {
  assetId: string
  title?: string
  isPhone?: boolean
  platform?: string
  source?: ScreenAssetSource
  display?: string
  displayId?: number
  alwaysOnTop?: boolean
  focus?: boolean
  compactPip?: boolean
}): Promise<boolean> {
  if (!isTauriNativeWindowSupported() || !opts.assetId.trim()) return false
  const win = window as unknown as {
    __TAURI__?: { core?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> } }
    __TAURI_INTERNALS__?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> }
  }
  const invoke = win.__TAURI__?.core?.invoke ?? win.__TAURI_INTERNALS__?.invoke
  if (typeof invoke !== 'function') return false
  try {
    await invoke('open_remote_control_window', {
      assetId: opts.assetId,
      title: opts.title ?? null,
      isPhone: opts.isPhone ?? false,
      platform: opts.platform ?? null,
      source: opts.source ?? null,
      display: opts.display ?? null,
      displayId: typeof opts.displayId === 'number' ? opts.displayId : null,
      alwaysOnTop: typeof opts.alwaysOnTop === 'boolean' ? opts.alwaysOnTop : null,
      focus: typeof opts.focus === 'boolean' ? opts.focus : null,
      compactPip: typeof opts.compactPip === 'boolean' ? opts.compactPip : null,
    })
    return true
  } catch {
    return false
  }
}

export function openVirtualScreenPip(opts?: {
  assetId?: string
  name?: string
  platform?: string
  source?: ScreenAssetSource
  display?: string
  displayId?: number
  isPhone?: boolean
  forceInlinePip?: boolean
  alwaysOnTop?: boolean
  focus?: boolean
  compactPip?: boolean
  interactive?: boolean
}) {
  const targetAssetId = opts?.assetId ?? storeState.assetId
  if (!opts?.forceInlinePip && targetAssetId && isTauriNativeWindowSupported()) {
    updateState((prev) => ({
      ...prev,
      assetId: targetAssetId,
      ...(opts?.display !== undefined ? { display: opts.display || 'auto' } : {}),
      ...(opts?.displayId !== undefined ? { displayId: Math.max(0, Math.floor(opts.displayId)) } : {}),
      pipOpen: false,
      pipMinimized: false,
    }))
    void tryOpenNativeRemoteWindow({
      assetId: targetAssetId,
      title: opts?.name,
      isPhone: opts?.isPhone,
      platform: opts?.platform,
      source: opts?.source,
      display: opts?.display,
      displayId: opts?.displayId,
      alwaysOnTop: opts?.alwaysOnTop,
      focus: opts?.focus,
      compactPip: opts?.compactPip,
    }).then((opened) => {
      if (!opened) {
        if (typeof opts?.interactive === 'boolean') {
          updateVirtualScreenPrefs({ interactive: opts.interactive })
        }
        openInlineVirtualScreenPip({
          assetId: targetAssetId,
          name: opts?.name,
          platform: opts?.platform,
          source: opts?.source,
          display: opts?.display,
          displayId: opts?.displayId,
          isPhone: opts?.isPhone,
        })
      }
    })
    return
  }
  if (typeof opts?.interactive === 'boolean') {
    updateVirtualScreenPrefs({ interactive: opts.interactive })
  }
  if (!opts?.forceInlinePip && targetAssetId) {
    const openedWeb = tryOpenWebRemoteWindow({
      assetId: targetAssetId,
      name: opts?.name,
      isPhone: opts?.isPhone,
      platform: opts?.platform,
      source: opts?.source,
      display: opts?.display,
      displayId: opts?.displayId,
    })
    if (openedWeb) {
      updateState((prev) => ({
        ...prev,
        assetId: targetAssetId,
        ...(opts?.display !== undefined ? { display: opts.display || 'auto' } : {}),
        ...(opts?.displayId !== undefined ? { displayId: Math.max(0, Math.floor(opts.displayId)) } : {}),
        pipOpen: false,
        pipMinimized: false,
      }))
      return
    }
  }
  openInlineVirtualScreenPip(opts)
}

export function setVirtualScreenPipMinimized(minimized: boolean) {
  updateState((prev) => ({
    ...prev,
    pipMinimized: minimized,
  }))
}

export function setVirtualScreenPipPosition(pos: PipPosition | null) {
  updateState((prev) => ({
    ...prev,
    pipPosition: pos,
  }))
}

export function setVirtualScreenPipGeometry(pos: PipPosition | null, size: PipSize, isPhone?: boolean) {
  updateState((prev) => {
    const resolvedIsPhone = typeof isPhone === 'boolean' ? isPhone : size.width < size.height
    return {
      ...prev,
      pipPosition: pos,
      pipSize: size,
      ...(resolvedIsPhone ? { phonePipSize: size } : { desktopPipSize: size }),
    }
  })
}

export function ensureVirtualScreenPipOrientation(isPhone: boolean) {
  updateState((prev) => {
    const mismatch = (!isPhone && prev.pipSize.width < prev.pipSize.height) || (isPhone && prev.pipSize.width > prev.pipSize.height)
    if (!mismatch) return prev
    const target = resolvePipSizeForKind(isPhone ? prev.phonePipSize : prev.desktopPipSize, isPhone)
    const vpW = typeof window !== 'undefined' ? window.innerWidth : 1280
    const vpH = typeof window !== 'undefined' ? window.innerHeight : 800
    const nextPos = prev.pipPosition ? clampPipRect(prev.pipPosition, target, vpW, vpH).position : null
    return {
      ...prev,
      pipSize: target,
      pipPosition: nextPos,
      ...(isPhone ? { phonePipSize: target } : { desktopPipSize: target }),
    }
  })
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
