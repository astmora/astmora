import { useSyncExternalStore } from 'react'

export type OpenWebAppTabIconMeta = {
  title: string
  kind: 'web' | 'local' | 'route' | 'agent'
  target: string
  lan_url: string
  icon_kind: 'auto' | 'favicon' | 'image' | 'lucide' | 'text'
  icon_value: string
  accent_color: string
}

export type OpenWebAppTab = {
  tabId: string
  cdpTabId?: string
  itemId?: string
  title: string
  url: string
  viaLan: boolean
  canGoBack?: boolean
  canGoForward?: boolean
  iconMeta?: OpenWebAppTabIconMeta
}

export type AppsTabsState = {
  openTabs: OpenWebAppTab[]
  activeTabId: string
  selectedGroupId: string
}

export const APPS_TABS_STORAGE_KEY = 'astmora.apps.openTabs.v1'
export const LAUNCHPAD_TAB_ID = 'launchpad'

const APP_TAB_ID_RE = /^a(\d{1,8})$/
const SPACE_SWITCHED_EVENT_NAME = 'astmora:space-switched'

type StorageLike = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>

const DEFAULT_APPS_TABS_STATE: AppsTabsState = {
  openTabs: [],
  activeTabId: LAUNCHPAD_TAB_ID,
  selectedGroupId: 'all',
}

function getSessionStorage(): StorageLike | null {
  if (typeof window === 'undefined') return null
  try {
    return window.sessionStorage
  } catch {
    return null
  }
}

export function isValidAppTabId(value: unknown): value is string {
  return typeof value === 'string' && APP_TAB_ID_RE.test(value)
}

export function sanitizeOpenWebAppTab(raw: unknown): OpenWebAppTab | null {
  if (!raw || typeof raw !== 'object') return null
  const entry = raw as Partial<OpenWebAppTab>
  if (!isValidAppTabId(entry.tabId)) return null
  const url = typeof entry.url === 'string' ? entry.url.trim() : ''
  if (!url) return null
  const title = typeof entry.title === 'string' && entry.title.trim() ? entry.title.trim() : url
  const cdpTabId =
    typeof entry.cdpTabId === 'string' && entry.cdpTabId.trim() ? entry.cdpTabId.trim() : undefined
  const itemId = typeof entry.itemId === 'string' && entry.itemId.trim() ? entry.itemId.trim() : undefined
  const iconMeta =
    entry.iconMeta && typeof entry.iconMeta === 'object'
      ? (entry.iconMeta as OpenWebAppTabIconMeta)
      : undefined
  return {
    tabId: entry.tabId,
    ...(cdpTabId ? { cdpTabId } : {}),
    ...(itemId ? { itemId } : {}),
    title,
    url,
    viaLan: Boolean(entry.viaLan),
    ...(typeof entry.canGoBack === 'boolean' ? { canGoBack: entry.canGoBack } : {}),
    ...(typeof entry.canGoForward === 'boolean' ? { canGoForward: entry.canGoForward } : {}),
    ...(iconMeta ? { iconMeta } : {}),
  }
}

export function normalizeAppsTabsState(raw: unknown): AppsTabsState {
  if (!raw || typeof raw !== 'object') {
    return { ...DEFAULT_APPS_TABS_STATE, openTabs: [] }
  }
  const parsed = raw as Partial<AppsTabsState>
  const seen = new Set<string>()
  const openTabs: OpenWebAppTab[] = []
  if (Array.isArray(parsed.openTabs)) {
    for (const candidate of parsed.openTabs) {
      const clean = sanitizeOpenWebAppTab(candidate)
      if (!clean || seen.has(clean.tabId)) continue
      seen.add(clean.tabId)
      openTabs.push(clean)
    }
  }
  const rawActive = typeof parsed.activeTabId === 'string' ? parsed.activeTabId : LAUNCHPAD_TAB_ID
  const activeTabId =
    rawActive !== LAUNCHPAD_TAB_ID && openTabs.some((tab) => tab.tabId === rawActive)
      ? rawActive
      : LAUNCHPAD_TAB_ID
  const selectedGroupId =
    typeof parsed.selectedGroupId === 'string' && parsed.selectedGroupId.trim()
      ? parsed.selectedGroupId.trim()
      : 'all'
  return {
    openTabs,
    activeTabId,
    selectedGroupId,
  }
}

export function maxAppTabSeq(tabs: readonly Pick<OpenWebAppTab, 'tabId'>[]): number {
  let max = 0
  for (const tab of tabs) {
    const match = APP_TAB_ID_RE.exec(tab.tabId)
    if (!match) continue
    const num = Number.parseInt(match[1], 10)
    if (Number.isFinite(num) && num > max) {
      max = num
    }
  }
  return max
}

export function allocateNextAppTabId(
  tabs: readonly Pick<OpenWebAppTab, 'tabId'>[],
  lastAllocatedSeq = 0,
): { tabId: string; nextSeq: number } {
  const nextSeq = Math.max(lastAllocatedSeq, maxAppTabSeq(tabs)) + 1
  return { tabId: `a${nextSeq}`, nextSeq }
}

export function readStoredAppsTabs(storage: StorageLike | null = getSessionStorage()): AppsTabsState {
  if (!storage) return { ...DEFAULT_APPS_TABS_STATE, openTabs: [] }
  try {
    const raw = storage.getItem(APPS_TABS_STORAGE_KEY)
    if (!raw) return { ...DEFAULT_APPS_TABS_STATE, openTabs: [] }
    return normalizeAppsTabsState(JSON.parse(raw))
  } catch {
    return { ...DEFAULT_APPS_TABS_STATE, openTabs: [] }
  }
}

export function writeStoredAppsTabs(
  state: AppsTabsState,
  storage: StorageLike | null = getSessionStorage(),
): void {
  if (!storage) return
  try {
    if (state.openTabs.length === 0 && state.selectedGroupId === 'all') {
      storage.removeItem(APPS_TABS_STORAGE_KEY)
      return
    }
    storage.setItem(APPS_TABS_STORAGE_KEY, JSON.stringify(state))
  } catch {
    // Ignore storage quota or privacy restrictions.
  }
}

export function openAppWebTabInState(
  state: AppsTabsState,
  opts: {
    itemId?: string
    title: string
    url: string
    viaLan: boolean
    iconMeta?: OpenWebAppTabIconMeta
  },
  lastAllocatedSeq: number,
): { state: AppsTabsState; nextSeq: number; tabId: string } {
  const existing = opts.itemId
    ? state.openTabs.find((tab) => tab.itemId === opts.itemId)
    : state.openTabs.find((tab) => tab.url === opts.url)
  if (existing) {
    return {
      state:
        state.activeTabId === existing.tabId
          ? state
          : { ...state, activeTabId: existing.tabId },
      nextSeq: lastAllocatedSeq,
      tabId: existing.tabId,
    }
  }
  const { tabId, nextSeq } = allocateNextAppTabId(state.openTabs, lastAllocatedSeq)
  const nextTab: OpenWebAppTab = {
    tabId,
    itemId: opts.itemId,
    title: opts.title,
    url: opts.url,
    viaLan: opts.viaLan,
    iconMeta: opts.iconMeta,
  }
  return {
    state: {
      ...state,
      openTabs: [...state.openTabs, nextTab],
      activeTabId: tabId,
    },
    nextSeq,
    tabId,
  }
}

export function dropAppWebTabInState(state: AppsTabsState, tabId: string): AppsTabsState {
  const idx = state.openTabs.findIndex((tab) => tab.tabId === tabId)
  if (idx < 0) return state
  const nextTabs = state.openTabs.filter((tab) => tab.tabId !== tabId)
  let nextActive = state.activeTabId
  if (state.activeTabId === tabId) {
    const fallback = nextTabs[Math.max(0, idx - 1)]
    nextActive = fallback ? fallback.tabId : LAUNCHPAD_TAB_ID
  }
  return {
    ...state,
    openTabs: nextTabs,
    activeTabId: nextActive,
  }
}

export function updateAppWebTabInState(
  state: AppsTabsState,
  tabId: string,
  patch: { url?: string; title?: string; canGoBack?: boolean; canGoForward?: boolean; cdpTabId?: string },
): AppsTabsState {
  let changed = false
  const nextTabs = state.openTabs.map((tab) => {
    if (tab.tabId !== tabId) return tab
    const nextUrl = patch.url && patch.url.trim() ? patch.url.trim() : tab.url
    const nextTitle = patch.title && patch.title.trim() ? patch.title.trim() : tab.title
    const nextCanGoBack =
      typeof patch.canGoBack === 'boolean' ? patch.canGoBack : tab.canGoBack
    const nextCanGoForward =
      typeof patch.canGoForward === 'boolean' ? patch.canGoForward : tab.canGoForward
    const nextCdpTabId =
      patch.cdpTabId === undefined
        ? tab.cdpTabId
        : patch.cdpTabId.trim()
          ? patch.cdpTabId.trim()
          : undefined
    if (
      nextUrl === tab.url &&
      nextTitle === tab.title &&
      nextCanGoBack === tab.canGoBack &&
      nextCanGoForward === tab.canGoForward &&
      nextCdpTabId === tab.cdpTabId
    ) {
      return tab
    }
    changed = true
    const updated: OpenWebAppTab = {
      ...tab,
      url: nextUrl,
      title: nextTitle,
      ...(typeof nextCanGoBack === 'boolean' ? { canGoBack: nextCanGoBack } : {}),
      ...(typeof nextCanGoForward === 'boolean' ? { canGoForward: nextCanGoForward } : {}),
    }
    if (nextCdpTabId) {
      updated.cdpTabId = nextCdpTabId
    } else {
      delete updated.cdpTabId
    }
    return updated
  })
  return changed ? { ...state, openTabs: nextTabs } : state
}

let storeState: AppsTabsState = readStoredAppsTabs()
let allocatedSeq = maxAppTabSeq(storeState.openTabs)
const listeners = new Set<() => void>()
let invokeProvider: (() => ((cmd: string, args?: Record<string, unknown>) => Promise<unknown>) | null) | null = null

function commitState(next: AppsTabsState) {
  if (next === storeState) return
  storeState = next
  writeStoredAppsTabs(next)
  for (const listener of listeners) {
    listener()
  }
}

export function getAppsTabsState(): AppsTabsState {
  return storeState
}

export function subscribeAppsTabsState(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

export function useAppsTabsState(): AppsTabsState {
  return useSyncExternalStore(subscribeAppsTabsState, getAppsTabsState, getAppsTabsState)
}

export function setAppsActiveTabId(tabId: string): void {
  const valid =
    tabId === LAUNCHPAD_TAB_ID || storeState.openTabs.some((tab) => tab.tabId === tabId)
  const resolved = valid ? tabId : LAUNCHPAD_TAB_ID
  if (storeState.activeTabId === resolved) return
  commitState({ ...storeState, activeTabId: resolved })
}

export function setAppsSelectedGroupId(groupId: string): void {
  const clean = groupId.trim() || 'all'
  if (storeState.selectedGroupId === clean) return
  commitState({ ...storeState, selectedGroupId: clean })
}

export function openAppsWebTab(opts: {
  itemId?: string
  title: string
  url: string
  viaLan: boolean
  iconMeta?: OpenWebAppTabIconMeta
}): string {
  const res = openAppWebTabInState(storeState, opts, allocatedSeq)
  allocatedSeq = res.nextSeq
  commitState(res.state)
  return res.tabId
}

export function dropAppsWebTab(tabId: string): void {
  commitState(dropAppWebTabInState(storeState, tabId))
}

export function updateAppsWebTab(
  tabId: string,
  patch: { url?: string; title?: string; canGoBack?: boolean; canGoForward?: boolean; cdpTabId?: string },
): void {
  commitState(updateAppWebTabInState(storeState, tabId, patch))
}

export function resetAppsTabsStore(options: { closeNativeViews?: boolean } = {}): void {
  const prevTabs = storeState.openTabs
  if (options.closeNativeViews && invokeProvider && prevTabs.length > 0) {
    const invoke = invokeProvider()
    if (invoke) {
      for (const tab of prevTabs) {
        void invoke('desktop_panel_browser', { action: 'close', tabId: tab.tabId }).catch(() => {})
      }
    }
  }
  allocatedSeq = 0
  commitState({ ...DEFAULT_APPS_TABS_STATE, openTabs: [] })
}

let backgroundBindingsInstalled = false

/**
 * Keeps stored `/apps` web tabs synced with host-space switches and background Tauri
 * navigation / tab-close events even while `AppsScreen` is unmounted (e.g. while viewing
 * `/home` or `/` in another desktop tab).
 */
export function ensureAppsTabsBackgroundSync(options?: {
  getInvoke?: () => ((cmd: string, args?: Record<string, unknown>) => Promise<unknown>) | null
}): void {
  if (options?.getInvoke) {
    invokeProvider = options.getInvoke
  }
  if (backgroundBindingsInstalled || typeof window === 'undefined') return
  backgroundBindingsInstalled = true

  window.addEventListener(SPACE_SWITCHED_EVENT_NAME, () => {
    resetAppsTabsStore({ closeNativeViews: true })
  })

  const win = window as Window & {
    __TAURI__?: {
      event?: {
        listen?: <T = unknown>(
          event: string,
          cb: (ev: { payload?: T }) => void,
        ) => Promise<() => void>
      }
    }
  }
  const listen = win.__TAURI__?.event?.listen
  if (typeof listen !== 'function') return

  void listen<{
    agentId?: string
    tabId?: string
    url?: string
    title?: string
    canGoBack?: boolean
    canGoForward?: boolean
  }>('panel-browser:navigated', (ev) => {
    if (ev.payload?.agentId) return
    const tid = ev.payload?.tabId
    if (!tid || !isValidAppTabId(tid)) return
    const nextUrl = ev.payload?.url?.trim()
    const nextTitle = ev.payload?.title?.trim()
    updateAppsWebTab(tid, {
      ...(nextUrl ? { url: nextUrl } : {}),
      ...(nextTitle ? { title: nextTitle } : {}),
      ...(typeof ev.payload?.canGoBack === 'boolean' ? { canGoBack: ev.payload.canGoBack } : {}),
      ...(typeof ev.payload?.canGoForward === 'boolean'
        ? { canGoForward: ev.payload.canGoForward }
        : {}),
    })
  }).catch(() => {})

  void listen<{
    agentId?: string
    tabId?: string
    url?: string
    reason?: string
  }>('panel-browser:tab_closed', (ev) => {
    if (ev.payload?.agentId) return
    const tid = ev.payload?.tabId
    if (!tid || !isValidAppTabId(tid)) return
    const reason = ev.payload?.reason ?? ''
    if (reason === 'user_close') {
      dropAppsWebTab(tid)
      return
    }
    // Passive close (idle_reclaim / evicted_over_limit): keep the tab card with its latest
    // URL intact so switching back to `/apps` transparently rebuilds the native view.
    const closedUrl = ev.payload?.url?.trim()
    if (closedUrl) {
      updateAppsWebTab(tid, { url: closedUrl })
    }
  }).catch(() => {})
}
