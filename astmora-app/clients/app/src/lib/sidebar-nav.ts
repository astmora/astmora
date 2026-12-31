import { useSyncExternalStore } from 'react'

import type { AppRouteSearch } from './route-search.ts'

export type SidebarNavSource = 'app' | 'web'

export type SidebarNavIconKind = 'auto' | 'favicon' | 'image' | 'lucide' | 'text'

export type SidebarAppNavItem = {
  /** Globally unique entry key: `app:<appId>` (workbench app) or `web:<appItemId>` (pinned shortcut) */
  entryKey: string
  source: SidebarNavSource
  sourceId: string
  uiKind: 'url' | 'html' | 'native'
  uiModule?: string
  htmlEntry?: string
  bridgeScopes?: string[]
  title: string
  subtitle?: string
  url: string
  lanUrl: string
  openMode: 'embed' | 'external'
  appChrome: boolean
  iconKind: SidebarNavIconKind
  iconValue: string
  accentColor: string
  dot?: 'online' | 'running' | 'warning'
  badge?: number
  category?: string
  appKind?: 'web' | 'local' | 'route' | 'agent'
  rawTarget?: string
}

export type PluginRecordLike = {
  manifest: {
    id: string
    name: string
    version?: string
    category: string
    icon: string
    icon_url?: string
    description: string
    origin?: string
    has_bundled_ui?: boolean
    has_native_ui?: boolean
  }
  status: {
    enabled: boolean
    tone: 'online' | 'warning' | 'detected' | 'idle'
    attention_count: number
    nav_entry?: {
      url: string
      ui_module?: string
      html_entry?: string
      bridge_scopes?: string[]
      lan_url?: string
      title?: string
      icon?: string
      open_mode: 'embed' | 'external'
      show_in_sidebar: boolean
      app_chrome: boolean
      accent_color?: string
    }
  }
}

export type AppItemLike = {
  id: string
  title: string
  subtitle: string
  kind: 'web' | 'local' | 'route' | 'agent'
  target: string
  lan_url: string
  open_mode: 'embed' | 'external'
  icon_kind: SidebarNavIconKind
  icon_value: string
  accent_color: string
  pin_to_sidebar?: boolean
  sort_order: number
}

const KNOWN_LUCIDE_ICON_KEYS = new Set([
  'message-circle',
  'message-square',
  'send',
  'github',
  'sparkles',
  'brain',
  'tv',
  'folder',
  'folder-kanban',
  'book-open',
  'monitor-smartphone',
  'globe',
  'terminal',
  'code',
  'code-2',
  'mail',
  'music',
  'video',
  'cloud',
  'server',
  'database',
  'shield',
  'compass',
  'bot',
  'layout-grid',
  'app-window',
  'star',
  'bookmark',
  'wrench',
  'cpu',
  'hard-drive',
  'home',
  'briefcase',
  'flame',
  'zap',
  'activity',
  'file-text',
  'film',
  'puzzle',
  'newspaper',
  'radar',
])

export function isSafeHttpUrl(raw: unknown): raw is string {
  if (typeof raw !== 'string') return false
  const trimmed = raw.trim()
  if (!trimmed || trimmed.length > 2048) return false
  if (/[\u0000-\u001f\u007f\s]/.test(trimmed)) return false
  if (trimmed.startsWith('/api/plugins/') && !trimmed.startsWith('//') && !trimmed.includes('..') && !trimmed.includes('\\')) {
    return true
  }
  try {
    const parsed = new URL(trimmed)
    return (parsed.protocol === 'http:' || parsed.protocol === 'https:') && Boolean(parsed.hostname)
  } catch {
    return false
  }
}

export function isSafeHtmlEntryPath(raw: unknown): raw is string {
  if (typeof raw !== 'string') return false
  const trimmed = raw.trim()
  if (!trimmed || trimmed.length > 512) return false
  if (
    trimmed.startsWith('/') ||
    trimmed.startsWith('\\') ||
    trimmed.includes('\\') ||
    /[\u0000-\u001f\u007f\s]/.test(trimmed)
  ) {
    return false
  }
  const stripped = trimmed.startsWith('ui/') ? trimmed.slice(3) : trimmed
  if (!stripped) return false
  const segments = stripped.split('/')
  if (segments.some((seg) => !seg || seg === '.' || seg === '..' || !/^[A-Za-z0-9_.-]+$/.test(seg))) {
    return false
  }
  return /\.(?:html|htm)$/i.test(stripped)
}

export function isSafeUiModulePath(raw: unknown): raw is string {
  if (typeof raw !== 'string') return false
  const trimmed = raw.trim()
  if (!trimmed || trimmed.length > 512) return false
  if (
    trimmed.startsWith('/') ||
    trimmed.startsWith('\\') ||
    trimmed.includes('\\') ||
    /[\u0000-\u001f\u007f\s]/.test(trimmed)
  ) {
    return false
  }
  const stripped = trimmed.startsWith('ui/') ? trimmed.slice(3) : trimmed
  if (!stripped) return false
  const segments = stripped.split('/')
  if (segments.some((seg) => !seg || seg === '.' || seg === '..' || !/^[A-Za-z0-9_.-]+$/.test(seg))) {
    return false
  }
  return /\.(?:mjs|js)$/i.test(stripped)
}

export function makeSidebarEntryKey(source: SidebarNavSource, sourceId: string): string {
  return `${source}:${sourceId.trim()}`
}

export function parseSidebarEntryKey(
  entryKey: string | undefined | null,
): { source: SidebarNavSource; sourceId: string } | null {
  if (!entryKey) return null
  const trimmed = entryKey.trim()
  if (trimmed.startsWith('app:')) {
    const sourceId = trimmed.slice('app:'.length).trim()
    return sourceId ? { source: 'app', sourceId } : null
  }
  if (trimmed.startsWith('web:')) {
    const sourceId = trimmed.slice('web:'.length).trim()
    return sourceId ? { source: 'web', sourceId } : null
  }
  return null
}

export function toAppRouteSearch(source: SidebarNavSource, sourceId: string): AppRouteSearch {
  const id = sourceId.trim()
  if (!id) return {}
  return source === 'web' ? { id, type: 'web' } : { id }
}

export function entryKeyFromAppRouteSearch(search: { id?: unknown; type?: unknown }): string {
  const id = typeof search.id === 'string' ? search.id.trim() : ''
  if (!id) return ''
  return makeSidebarEntryKey(search.type === 'web' ? 'web' : 'app', id)
}

/**
 * Generates a valid plugin ID slug (`^[a-z0-9][a-z0-9_-]{1,62}$`) from a human name or URL host.
 */
export function suggestPluginSlug(name: string, url = ''): string {
  const fromName = name
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
  if (fromName.length >= 2) {
    return fromName.slice(0, 48)
  }
  if (url.trim()) {
    try {
      const parsed = new URL(url.trim().includes('://') ? url.trim() : `https://${url.trim()}`)
      const hostSlug = parsed.hostname
        .toLowerCase()
        .replace(/^www\./, '')
        .replace(/[^a-z0-9]+/g, '-')
        .replace(/^-+|-+$/g, '')
      if (hostSlug.length >= 2) {
        return `nav-${hostSlug}`.slice(0, 48)
      }
    } catch {
      // Fall through to timestamp-based slug
    }
  }
  return `nav-app-${Date.now().toString(36).slice(-4)}`
}

export function inferPluginIconSpec(rawIcon: string | undefined): {
  iconKind: SidebarNavIconKind
  iconValue: string
} {
  const trimmed = (rawIcon ?? '').trim()
  if (!trimmed) {
    return { iconKind: 'auto', iconValue: '' }
  }
  if (/^(https?:\/\/|data:image\/|\/api\/apps\/)/i.test(trimmed)) {
    return { iconKind: 'image', iconValue: trimmed }
  }
  const lowered = trimmed.toLowerCase()
  if (KNOWN_LUCIDE_ICON_KEYS.has(lowered)) {
    const normalized =
      lowered === 'code-2'
        ? 'code'
        : lowered === 'activity'
          ? 'zap'
          : lowered === 'file-text'
            ? 'book-open'
            : lowered === 'film'
              ? 'video'
              : lowered === 'puzzle'
                ? 'app-window'
                : lowered
    return { iconKind: 'lucide', iconValue: normalized }
  }
  // Short emoji or 1-2 CJK/Latin characters -> render as monogram/emoji badge
  const chars = Array.from(trimmed)
  if (chars.length <= 2) {
    return { iconKind: 'text', iconValue: trimmed }
  }
  return { iconKind: 'auto', iconValue: '' }
}

/**
 * Builds the ordered list of extended left-sidebar navigation items from:
 * 1. Enabled workbench apps declaring a valid `nav_entry` with `show_in_sidebar: true` (`app:<id>`)
 * 2. Launchpad items pinned to the left sidebar (`pin_to_sidebar: true`, `web:<id>`)
 */
export function buildSidebarNavItems(
  plugins: readonly PluginRecordLike[],
  appItems: readonly AppItemLike[] = [],
  options: { includeHiddenPlugins?: boolean } = {},
): SidebarAppNavItem[] {
  const out: SidebarAppNavItem[] = []
  const seen = new Set<string>()

  for (const rec of plugins) {
    if (!rec.status.enabled) continue
    const nav = rec.status.nav_entry
    if (!nav) continue
    if (!options.includeHiddenPlugins && !nav.show_in_sidebar) continue
    const hasNative = isSafeUiModulePath(nav.ui_module)
    const hasHtml = isSafeHtmlEntryPath(nav.html_entry)
    const hasUrl = isSafeHttpUrl(nav.url)
    if (!hasNative && !hasHtml && !hasUrl) continue

    const entryKey = makeSidebarEntryKey('app', rec.manifest.id)
    if (seen.has(entryKey)) continue
    seen.add(entryKey)

    const { iconKind, iconValue } = inferPluginIconSpec(rec.manifest.icon_url || nav.icon)
    const isBundledUi = hasNative || hasHtml
    out.push({
      entryKey,
      source: 'app',
      sourceId: rec.manifest.id,
      uiKind: hasNative ? 'native' : hasHtml ? 'html' : 'url',
      ...(hasNative
        ? { uiModule: nav.ui_module!.trim(), bridgeScopes: nav.bridge_scopes ?? [] }
        : hasHtml
          ? { htmlEntry: nav.html_entry!.trim(), bridgeScopes: nav.bridge_scopes ?? [] }
          : {}),
      title: nav.title?.trim() || rec.manifest.name || rec.manifest.id,
      subtitle: rec.manifest.description || undefined,
      url: isBundledUi ? '' : nav.url.trim(),
      lanUrl: isBundledUi ? '' : isSafeHttpUrl(nav.lan_url) ? nav.lan_url.trim() : '',
      openMode: isBundledUi ? 'embed' : nav.open_mode === 'external' ? 'external' : 'embed',
      appChrome: nav.app_chrome !== false,
      iconKind,
      iconValue,
      accentColor: nav.accent_color?.trim() || '',
      dot: rec.status.tone === 'warning' ? 'warning' : undefined,
      badge: rec.status.attention_count > 0 ? rec.status.attention_count : undefined,
      category: rec.manifest.category,
    })
  }

  const pinnedApps = appItems
    .filter((item) => Boolean(item.pin_to_sidebar))
    .slice()
    .sort((a, b) => a.sort_order - b.sort_order)

  for (const item of pinnedApps) {
    if (item.kind === 'web' && !isSafeHttpUrl(item.target) && !isSafeHttpUrl(item.lan_url)) {
      continue
    }
    const entryKey = makeSidebarEntryKey('web', item.id)
    if (seen.has(entryKey)) continue
    seen.add(entryKey)

    out.push({
      entryKey,
      source: 'web',
      sourceId: item.id,
      uiKind: 'url',
      title: item.title || item.target,
      subtitle: item.subtitle || undefined,
      url: item.kind === 'web' ? item.target.trim() : '',
      lanUrl: item.kind === 'web' ? item.lan_url.trim() : '',
      openMode: item.open_mode === 'external' ? 'external' : 'embed',
      appChrome: true,
      iconKind: item.icon_kind || 'auto',
      iconValue: item.icon_value || '',
      accentColor: item.accent_color || '',
      appKind: item.kind,
      rawTarget: item.target,
    })
  }

  return out
}

export function findSidebarNavItemByKey(
  entryKey: string | undefined | null,
  plugins: readonly PluginRecordLike[],
  appItems: readonly AppItemLike[] = [],
): SidebarAppNavItem | null {
  if (!entryKey) return null
  const all = buildSidebarNavItems(plugins, appItems, { includeHiddenPlugins: true })
  const direct = all.find((item) => item.entryKey === entryKey)
  if (direct) return direct

  // Also allow opening an unpinned web app directly by `web:<id>` if navigated via link/tab
  const parsed = parseSidebarEntryKey(entryKey)
  if (parsed?.source === 'web') {
    const matched = appItems.find((item) => item.id === parsed.sourceId)
    if (matched && matched.kind === 'web' && (isSafeHttpUrl(matched.target) || isSafeHttpUrl(matched.lan_url))) {
      return {
        entryKey,
        source: 'web',
        sourceId: matched.id,
        uiKind: 'url',
        title: matched.title || matched.target,
        subtitle: matched.subtitle || undefined,
        url: matched.target.trim(),
        lanUrl: matched.lan_url.trim(),
        openMode: matched.open_mode === 'external' ? 'external' : 'embed',
        appChrome: true,
        iconKind: matched.icon_kind || 'auto',
        iconValue: matched.icon_value || '',
        accentColor: matched.accent_color || '',
        appKind: matched.kind,
        rawTarget: matched.target,
      }
    }
  }
  return null
}

// ---------------------------------------------------------------------------
// Bounded LRU Keep-Alive Pool for Embedded Sidebar Apps
// Uses tabId range a900001..a9999999 so Tauri's `panel_browser.rs` `^a\d{1,8}$`
// validator accepts them cleanly without colliding with `/apps` tabs (`a1..aN`).
// ---------------------------------------------------------------------------

export const MAX_SIDEBAR_EMBED_ALIVE = 3
export const SIDEBAR_EMBED_TAB_BASE = 900000

export type SidebarEmbedInstance = {
  entryKey: string
  tabId: string
  cdpTabId?: string
  title: string
  initialUrl: string
  url: string
  viaLan: boolean
  canGoBack?: boolean
  canGoForward?: boolean
  lastActiveAt: number
}

export type SidebarEmbedPoolState = {
  instances: SidebarEmbedInstance[]
  nextSeq: number
}

const INITIAL_POOL_STATE: SidebarEmbedPoolState = {
  instances: [],
  nextSeq: SIDEBAR_EMBED_TAB_BASE + 1,
}

export function activateSidebarEmbedInPool(
  state: SidebarEmbedPoolState,
  opts: {
    entryKey: string
    title: string
    url: string
    viaLan: boolean
    now?: number
  },
  maxAlive = MAX_SIDEBAR_EMBED_ALIVE,
): { state: SidebarEmbedPoolState; evictedTabIds: string[]; tabId: string } {
  const now = opts.now ?? Date.now()
  const existing = state.instances.find((inst) => inst.entryKey === opts.entryKey)
  if (existing) {
    const urlConfigChanged = existing.initialUrl !== opts.url || existing.viaLan !== opts.viaLan
    const nextInstances = state.instances.map((inst) =>
      inst.entryKey === opts.entryKey
        ? {
            ...inst,
            title: opts.title,
            initialUrl: opts.url,
            url: urlConfigChanged ? opts.url : inst.url,
            viaLan: opts.viaLan,
            lastActiveAt: now,
          }
        : inst,
    )
    return {
      state: { ...state, instances: nextInstances },
      evictedTabIds: [],
      tabId: existing.tabId,
    }
  }

  const tabId = `a${state.nextSeq}`
  const created: SidebarEmbedInstance = {
    entryKey: opts.entryKey,
    tabId,
    title: opts.title,
    initialUrl: opts.url,
    url: opts.url,
    viaLan: opts.viaLan,
    lastActiveAt: now,
  }

  let nextInstances = [...state.instances, created]
  const evictedTabIds: string[] = []
  const cap = Math.max(1, maxAlive)
  while (nextInstances.length > cap) {
    let oldestIdx = -1
    let oldestAt = Number.POSITIVE_INFINITY
    for (let i = 0; i < nextInstances.length; i += 1) {
      const candidate = nextInstances[i]
      if (candidate.entryKey === opts.entryKey) continue
      if (candidate.lastActiveAt < oldestAt) {
        oldestAt = candidate.lastActiveAt
        oldestIdx = i
      }
    }
    if (oldestIdx < 0) break
    evictedTabIds.push(nextInstances[oldestIdx].tabId)
    nextInstances = nextInstances.filter((_, idx) => idx !== oldestIdx)
  }

  return {
    state: {
      instances: nextInstances,
      nextSeq: state.nextSeq + 1,
    },
    evictedTabIds,
    tabId,
  }
}

export function updateSidebarEmbedInPool(
  state: SidebarEmbedPoolState,
  tabId: string,
  patch: {
    url?: string
    title?: string
    canGoBack?: boolean
    canGoForward?: boolean
    cdpTabId?: string
  },
): SidebarEmbedPoolState {
  let changed = false
  const nextInstances = state.instances.map((inst) => {
    if (inst.tabId !== tabId) return inst
    const nextUrl = patch.url && patch.url.trim() ? patch.url.trim() : inst.url
    const nextTitle = patch.title && patch.title.trim() ? patch.title.trim() : inst.title
    const nextBack = typeof patch.canGoBack === 'boolean' ? patch.canGoBack : inst.canGoBack
    const nextFwd = typeof patch.canGoForward === 'boolean' ? patch.canGoForward : inst.canGoForward
    const nextCdp =
      patch.cdpTabId === undefined
        ? inst.cdpTabId
        : patch.cdpTabId.trim()
          ? patch.cdpTabId.trim()
          : undefined
    if (
      nextUrl === inst.url &&
      nextTitle === inst.title &&
      nextBack === inst.canGoBack &&
      nextFwd === inst.canGoForward &&
      nextCdp === inst.cdpTabId
    ) {
      return inst
    }
    changed = true
    return {
      ...inst,
      url: nextUrl,
      title: nextTitle,
      ...(typeof nextBack === 'boolean' ? { canGoBack: nextBack } : {}),
      ...(typeof nextFwd === 'boolean' ? { canGoForward: nextFwd } : {}),
      ...(nextCdp ? { cdpTabId: nextCdp } : { cdpTabId: undefined }),
    }
  })
  return changed ? { ...state, instances: nextInstances } : state
}

export function dropSidebarEmbedInPool(
  state: SidebarEmbedPoolState,
  tabIdOrEntryKey: string,
): { state: SidebarEmbedPoolState; removedTabIds: string[] } {
  const removedTabIds: string[] = []
  const nextInstances = state.instances.filter((inst) => {
    const hit = inst.tabId === tabIdOrEntryKey || inst.entryKey === tabIdOrEntryKey
    if (hit) removedTabIds.push(inst.tabId)
    return !hit
  })
  if (removedTabIds.length === 0) {
    return { state, removedTabIds }
  }
  return {
    state: { ...state, instances: nextInstances },
    removedTabIds,
  }
}

let poolState: SidebarEmbedPoolState = INITIAL_POOL_STATE
const poolListeners = new Set<() => void>()

function commitPool(next: SidebarEmbedPoolState) {
  if (next === poolState) return
  poolState = next
  for (const listener of poolListeners) {
    listener()
  }
}

export function getSidebarEmbedPoolState(): SidebarEmbedPoolState {
  return poolState
}

export function subscribeSidebarEmbedPool(listener: () => void): () => void {
  poolListeners.add(listener)
  return () => {
    poolListeners.delete(listener)
  }
}

export function useSidebarEmbedPoolState(): SidebarEmbedPoolState {
  return useSyncExternalStore(
    subscribeSidebarEmbedPool,
    getSidebarEmbedPoolState,
    getSidebarEmbedPoolState,
  )
}

export function activateSidebarEmbedInstance(
  opts: { entryKey: string; title: string; url: string; viaLan: boolean },
  closeNativeTab?: (tabId: string) => void,
): string {
  const res = activateSidebarEmbedInPool(poolState, opts)
  commitPool(res.state)
  if (closeNativeTab) {
    for (const evicted of res.evictedTabIds) {
      closeNativeTab(evicted)
    }
  }
  return res.tabId
}

export function updateSidebarEmbedInstance(
  tabId: string,
  patch: {
    url?: string
    title?: string
    canGoBack?: boolean
    canGoForward?: boolean
    cdpTabId?: string
  },
): void {
  commitPool(updateSidebarEmbedInPool(poolState, tabId, patch))
}

export function dropSidebarEmbedInstance(
  tabIdOrEntryKey: string,
  closeNativeTab?: (tabId: string) => void,
): void {
  const res = dropSidebarEmbedInPool(poolState, tabIdOrEntryKey)
  commitPool(res.state)
  if (closeNativeTab) {
    for (const removed of res.removedTabIds) {
      closeNativeTab(removed)
    }
  }
}

export function resetSidebarEmbedPool(closeNativeTab?: (tabId: string) => void): void {
  const prev = poolState.instances
  commitPool({ ...INITIAL_POOL_STATE, instances: [] })
  if (closeNativeTab) {
    for (const inst of prev) {
      closeNativeTab(inst.tabId)
    }
  }
}

// ---------------------------------------------------------------------------
// Sidebar Ordering & Optional Built-in Item Visibility Preferences
// ---------------------------------------------------------------------------

export const SIDEBAR_NAV_PREFS_STORAGE_KEY = 'astmora.sidebar.prefs.v1'

export type HideableBuiltinNavId =
  | 'contacts'
  | 'files'
  | 'world'
  | 'library'
  | 'triggers'
  | 'credentials'

export const HIDEABLE_BUILTIN_NAV_META: ReadonlyArray<{
  id: HideableBuiltinNavId
  label: string
}> = [
  { id: 'contacts', label: '通讯录' },
  { id: 'files', label: '文件管理' },
  { id: 'world', label: '数字世界' },
  { id: 'library', label: '资料库' },
  { id: 'triggers', label: '触发器' },
  { id: 'credentials', label: '凭证管理' },
]

const VALID_HIDEABLE_BUILTIN_IDS = new Set<string>(
  HIDEABLE_BUILTIN_NAV_META.map((item) => item.id),
)

export type SidebarNavPrefs = {
  order: string[]
  hiddenBuiltins: HideableBuiltinNavId[]
}

const DEFAULT_SIDEBAR_NAV_PREFS: SidebarNavPrefs = {
  order: [],
  hiddenBuiltins: ['contacts', 'files', 'world', 'triggers', 'credentials'],
}

type StorageLike = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>

function getLocalStorageSafe(): StorageLike | null {
  if (typeof window === 'undefined') return null
  try {
    return window.localStorage
  } catch {
    return null
  }
}

export function normalizeSidebarNavPrefs(raw: unknown): SidebarNavPrefs {
  if (!raw || typeof raw !== 'object') {
    return { order: [], hiddenBuiltins: [] }
  }
  const obj = raw as Partial<SidebarNavPrefs>
  const order: string[] = []
  const seenOrder = new Set<string>()
  if (Array.isArray(obj.order)) {
    for (const key of obj.order) {
      if (typeof key !== 'string') continue
      const trimmed = key.trim()
      if (!trimmed || seenOrder.has(trimmed)) continue
      seenOrder.add(trimmed)
      order.push(trimmed)
    }
  }
  const hiddenBuiltins: HideableBuiltinNavId[] = []
  const seenHidden = new Set<string>()
  if (Array.isArray(obj.hiddenBuiltins)) {
    for (const id of obj.hiddenBuiltins) {
      if (typeof id !== 'string' || !VALID_HIDEABLE_BUILTIN_IDS.has(id) || seenHidden.has(id)) {
        continue
      }
      seenHidden.add(id)
      hiddenBuiltins.push(id as HideableBuiltinNavId)
    }
  }
  return { order, hiddenBuiltins }
}

export function readSidebarNavPrefs(storage: StorageLike | null = getLocalStorageSafe()): SidebarNavPrefs {
  if (!storage) {
    return {
      order: [],
      hiddenBuiltins: [...DEFAULT_SIDEBAR_NAV_PREFS.hiddenBuiltins],
    }
  }
  try {
    const raw = storage.getItem(SIDEBAR_NAV_PREFS_STORAGE_KEY)
    if (!raw) {
      return {
        order: [],
        hiddenBuiltins: [...DEFAULT_SIDEBAR_NAV_PREFS.hiddenBuiltins],
      }
    }
    return normalizeSidebarNavPrefs(JSON.parse(raw))
  } catch {
    return {
      order: [],
      hiddenBuiltins: [...DEFAULT_SIDEBAR_NAV_PREFS.hiddenBuiltins],
    }
  }
}

export function writeSidebarNavPrefs(
  prefs: SidebarNavPrefs,
  storage: StorageLike | null = getLocalStorageSafe(),
): void {
  if (!storage) return
  try {
    storage.setItem(SIDEBAR_NAV_PREFS_STORAGE_KEY, JSON.stringify(prefs))
  } catch {
    // Ignore storage quota errors.
  }
}

export function applySidebarNavOrder(
  items: readonly SidebarAppNavItem[],
  order: readonly string[],
): SidebarAppNavItem[] {
  if (order.length === 0 || items.length <= 1) return items.slice()
  const rank = new Map<string, number>()
  order.forEach((key, idx) => rank.set(key, idx))
  return items
    .map((item, idx) => ({ item, idx, pos: rank.has(item.entryKey) ? rank.get(item.entryKey)! : Number.MAX_SAFE_INTEGER }))
    .sort((a, b) => (a.pos !== b.pos ? a.pos - b.pos : a.idx - b.idx))
    .map((entry) => entry.item)
}

export function moveSidebarNavEntry(
  items: readonly SidebarAppNavItem[],
  currentOrder: readonly string[],
  entryKey: string,
  delta: -1 | 1,
): string[] {
  const orderedKeys = applySidebarNavOrder(items, currentOrder).map((item) => item.entryKey)
  const idx = orderedKeys.indexOf(entryKey)
  if (idx < 0) return orderedKeys
  const target = idx + delta
  if (target < 0 || target >= orderedKeys.length) return orderedKeys
  const next = orderedKeys.slice()
  const [moved] = next.splice(idx, 1)
  next.splice(target, 0, moved)
  return next
}

export function toggleHiddenBuiltinInList(
  hidden: readonly HideableBuiltinNavId[],
  id: HideableBuiltinNavId,
): HideableBuiltinNavId[] {
  if (hidden.includes(id)) {
    return hidden.filter((item) => item !== id)
  }
  return [...hidden, id]
}

let prefsState: SidebarNavPrefs = readSidebarNavPrefs()
const prefsListeners = new Set<() => void>()

function commitPrefs(next: SidebarNavPrefs) {
  prefsState = next
  writeSidebarNavPrefs(next)
  for (const listener of prefsListeners) {
    listener()
  }
}

export function getSidebarNavPrefs(): SidebarNavPrefs {
  return prefsState
}

export function subscribeSidebarNavPrefs(listener: () => void): () => void {
  prefsListeners.add(listener)
  return () => {
    prefsListeners.delete(listener)
  }
}

export function useSidebarNavPrefs(): SidebarNavPrefs {
  return useSyncExternalStore(subscribeSidebarNavPrefs, getSidebarNavPrefs, getSidebarNavPrefs)
}

export function moveSidebarNavItemOrder(
  items: readonly SidebarAppNavItem[],
  entryKey: string,
  delta: -1 | 1,
): void {
  const nextOrder = moveSidebarNavEntry(items, prefsState.order, entryKey, delta)
  commitPrefs({ ...prefsState, order: nextOrder })
}

export function toggleSidebarBuiltinHidden(id: HideableBuiltinNavId): void {
  commitPrefs({
    ...prefsState,
    hiddenBuiltins: toggleHiddenBuiltinInList(prefsState.hiddenBuiltins, id),
  })
}

export function restoreAllSidebarBuiltins(): void {
  if (prefsState.hiddenBuiltins.length === 0) return
  commitPrefs({ ...prefsState, hiddenBuiltins: [] })
}
