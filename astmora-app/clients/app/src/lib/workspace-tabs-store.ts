import { useSyncExternalStore } from 'react'

import {
  resolveKeepAliveRouteKey,
  type KeepAliveRouteKey,
} from './route-search.ts'
import { migrateStoredTabLocation, resolveSettingsTabTitle } from './settings-tabs.ts'

export const WORKSPACE_TABS_STORAGE_KEY = 'astmora.workspace.tabs.v1'
export const MAX_WORKSPACE_TABS = 12
export const MAX_KEEP_ALIVE_SLOTS = 6

const PENDING_NAV_TTL_MS = 600

export type WorkspaceTab = {
  id: string
  pathname: string
  search: Record<string, unknown>
  title: string
  agentId?: string
}

export type KeepAliveSlot = {
  key: string
  tabId: string
  routeKey: KeepAliveRouteKey
  pathname: string
  search: Record<string, unknown>
  lastActiveAt: number
}

export type WorkspaceTabsStoreState = {
  activeId: string
  tabs: WorkspaceTab[]
  keepAliveSlots: KeepAliveSlot[]
  activeSlotKey: string | null
}

type StoredTabsPayload = {
  activeId: string
  tabs: WorkspaceTab[]
}

type StorageLike = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>

type PendingNavTarget = {
  token: number
  tabId: string
  pathname: string
  searchKey: string
  expiresAt: number
}

export type RouteDisplayResolver = (
  pathname: string,
  search: Record<string, unknown>,
) => { title: string; agentId?: string }

function getSessionStorage(): StorageLike | null {
  if (typeof window === 'undefined') return null
  try {
    return window.sessionStorage
  } catch {
    return null
  }
}

export function normalizeWorkspaceSearch(raw: unknown): Record<string, unknown> {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {}
  const out: Record<string, unknown> = {}
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
    if (v !== undefined && v !== null && v !== '') {
      out[k] = v
    }
  }
  return out
}

export function serializeWorkspaceSearch(search: Record<string, unknown>): string {
  const keys = Object.keys(search).sort()
  if (keys.length === 0) return '{}'
  const ordered: Record<string, unknown> = {}
  for (const key of keys) {
    ordered[key] = search[key]
  }
  return JSON.stringify(ordered)
}

export function defaultRouteDisplayInfo(
  pathname: string,
  search: Record<string, unknown>,
): { title: string; agentId?: string } {
  if (pathname === '/' || pathname === '') {
    const agentId = typeof search.agent === 'string' ? search.agent.trim() : ''
    const file = typeof search.file === 'string' ? search.file.trim() : ''
    if (file) {
      const base = file.split('/').pop() || file
      return { title: base, agentId: agentId || undefined }
    }
    if (agentId) {
      return { title: agentId, agentId }
    }
    return { title: '消息工作台' }
  }
  if (pathname.startsWith('/home')) {
    const groupId = typeof search.group === 'string' ? search.group.trim() : ''
    if (groupId) return { title: `群聊 ${groupId.slice(0, 8)}` }
    const agentId = typeof search.agent === 'string' ? search.agent.trim() : ''
    return agentId ? { title: agentId, agentId } : { title: '指挥台' }
  }
  if (pathname.startsWith('/apps')) return { title: '应用' }
  if (pathname.startsWith('/remote-control')) return { title: '远程控制' }
  if (pathname.startsWith('/ext')) {
    const rawId = typeof search.id === 'string' ? search.id.trim() : ''
    const label = rawId.includes(':') ? rawId.slice(rawId.indexOf(':') + 1) : rawId
    return { title: label || '导航应用' }
  }
  if (pathname.startsWith('/contacts')) return { title: '通讯录' }
  if (pathname.startsWith('/files')) {
    const p = typeof search.path === 'string' ? search.path.trim() : ''
    const leaf = p ? p.split('/').filter(Boolean).pop() : ''
    return { title: leaf ? `文件 · ${leaf}` : '文件管理' }
  }
  if (pathname.startsWith('/kanban')) {
    const mode = typeof search.mode === 'string' ? search.mode : ''
    if (mode === 'topology') return { title: '全局看板 · 神经拓扑' }
    if (mode === 'runtime') return { title: '全局看板 · 全局态势' }
    return { title: '全局看板' }
  }
  if (pathname.startsWith('/world')) return { title: '数字世界' }
  if (pathname.startsWith('/projects')) return { title: '项目管理' }
  if (pathname.startsWith('/library')) return { title: '资料库' }
  if (pathname.startsWith('/plugins') || pathname.startsWith('/capabilities')) return { title: '能力中心' }
  if (pathname.startsWith('/triggers')) return { title: '触发器' }
  if (pathname.startsWith('/credentials')) return { title: '凭证管理' }
  if (pathname.startsWith('/devices')) return { title: '设置 · 设备管理' }
  if (pathname.startsWith('/settings')) return { title: resolveSettingsTabTitle(search) }
  return { title: 'Astmora' }
}

export function makeWorkspaceTabId(): string {
  return `tab-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`
}

export function makeKeepAliveSlotKey(tabId: string, routeKey: KeepAliveRouteKey): string {
  return `${tabId}::${routeKey}`
}

/**
 * Inserts or updates a Keep-Alive slot while preserving existing element order in the array
 * (so React does not unnecessarily reorder `<Activity>` children) and enforces an LRU cap
 * strictly across inactive slots.
 */
export function upsertKeepAliveSlot(
  slots: readonly KeepAliveSlot[],
  next: KeepAliveSlot,
  maxSlots = MAX_KEEP_ALIVE_SLOTS,
): KeepAliveSlot[] {
  const idx = slots.findIndex((slot) => slot.key === next.key)
  let updated: KeepAliveSlot[]
  if (idx >= 0) {
    updated = slots.slice()
    updated[idx] = next
  } else {
    updated = [...slots, next]
  }
  if (updated.length <= maxSlots) return updated

  const overflow = updated.length - maxSlots
  const candidates = updated
    .filter((slot) => slot.key !== next.key)
    .sort((a, b) => a.lastActiveAt - b.lastActiveAt)
  const evictKeys = new Set(candidates.slice(0, overflow).map((slot) => slot.key))
  return updated.filter((slot) => !evictKeys.has(slot.key))
}

export function pruneKeepAliveSlotsForTab(
  slots: readonly KeepAliveSlot[],
  tabId: string,
): KeepAliveSlot[] {
  return slots.filter((slot) => slot.tabId !== tabId)
}

export function readStoredWorkspaceTabs(
  initialPathname: string,
  initialSearch: Record<string, unknown>,
  storage: StorageLike | null = getSessionStorage(),
  resolveInfo: RouteDisplayResolver = defaultRouteDisplayInfo,
): StoredTabsPayload {
  if (storage) {
    try {
      const raw = storage.getItem(WORKSPACE_TABS_STORAGE_KEY)
      if (raw) {
        const parsed = JSON.parse(raw) as Partial<StoredTabsPayload>
        if (Array.isArray(parsed.tabs) && parsed.tabs.length > 0 && typeof parsed.activeId === 'string') {
          const valid = parsed.tabs
            .filter(
              (t): t is WorkspaceTab =>
                Boolean(t && typeof t.id === 'string' && typeof t.pathname === 'string'),
            )
            .slice(0, MAX_WORKSPACE_TABS)
            .map((t) => {
              const normalizedSearch = normalizeWorkspaceSearch(t.search)
              const migrated = migrateStoredTabLocation(t.pathname, normalizedSearch)
              if (migrated.pathname === t.pathname) {
                return { ...t, search: normalizedSearch }
              }
              return {
                ...t,
                pathname: migrated.pathname,
                search: migrated.search,
                title: resolveInfo(migrated.pathname, migrated.search).title,
              }
            })
          if (valid.length > 0) {
            const activeId = valid.some((t) => t.id === parsed.activeId)
              ? parsed.activeId
              : valid[0].id
            return { activeId, tabs: valid }
          }
        }
      }
    } catch {
      // Ignore storage read errors.
    }
  }
  const id = makeWorkspaceTabId()
  const migratedInitial = migrateStoredTabLocation(initialPathname || '/', initialSearch)
  const info = resolveInfo(migratedInitial.pathname, migratedInitial.search)
  return {
    activeId: id,
    tabs: [
      {
        id,
        pathname: migratedInitial.pathname,
        search: migratedInitial.search,
        title: info.title,
        agentId: info.agentId,
      },
    ],
  }
}

export function writeStoredWorkspaceTabs(
  payload: StoredTabsPayload,
  storage: StorageLike | null = getSessionStorage(),
): void {
  if (!storage) return
  try {
    storage.setItem(WORKSPACE_TABS_STORAGE_KEY, JSON.stringify(payload))
  } catch {
    // Ignore storage write errors.
  }
}

let lruClock = 1
function nextLruTick(): number {
  lruClock += 1
  return lruClock
}

let navTokenSeq = 1
function nextNavToken(): number {
  navTokenSeq += 1
  return navTokenSeq
}

export function clearPendingWorkspaceNav(token: number): void {
  if (pendingNav && pendingNav.token === token) {
    pendingNav = null
  }
}

let initialized = false
let pendingNav: PendingNavTarget | null = null
let storeState: WorkspaceTabsStoreState = {
  activeId: '',
  tabs: [],
  keepAliveSlots: [],
  activeSlotKey: null,
}

const listeners = new Set<() => void>()

function emitChange() {
  for (const listener of listeners) {
    listener()
  }
}

function commitState(next: WorkspaceTabsStoreState, persistTabs = true) {
  if (next === storeState) return
  storeState = next
  if (persistTabs && next.tabs.length > 0) {
    writeStoredWorkspaceTabs({ activeId: next.activeId, tabs: next.tabs })
  }
  emitChange()
}

function buildInitialState(
  pathname: string,
  rawSearch: unknown,
  resolveInfo: RouteDisplayResolver = defaultRouteDisplayInfo,
): WorkspaceTabsStoreState {
  const cleanSearch = normalizeWorkspaceSearch(rawSearch)
  const migrated = migrateStoredTabLocation(pathname || '/', cleanSearch)
  const stored = readStoredWorkspaceTabs(migrated.pathname, migrated.search, getSessionStorage(), resolveInfo)
  const info = resolveInfo(migrated.pathname, migrated.search)
  const tabs = stored.tabs.map((tab) =>
    tab.id === stored.activeId
      ? {
          ...tab,
          pathname: migrated.pathname,
          search: migrated.search,
          title: info.title,
          agentId: info.agentId,
        }
      : tab,
  )
  const routeKey = resolveKeepAliveRouteKey(migrated.pathname)
  const activeSlotKey = routeKey ? makeKeepAliveSlotKey(stored.activeId, routeKey) : null
  const keepAliveSlots: KeepAliveSlot[] = routeKey
    ? [
        {
          key: activeSlotKey!,
          tabId: stored.activeId,
          routeKey,
          pathname: migrated.pathname,
          search: migrated.search,
          lastActiveAt: nextLruTick(),
        },
      ]
    : []
  return {
    activeId: stored.activeId,
    tabs,
    keepAliveSlots,
    activeSlotKey,
  }
}

/**
 * Ensures the store is synchronously initialized before first render of `KeepAliveOutlet`
 * or `DesktopTitlebar`. Safe to call during render (does not notify subscribers).
 */
export function ensureWorkspaceTabsInitialized(
  pathname: string,
  rawSearch: unknown,
  resolveInfo: RouteDisplayResolver = defaultRouteDisplayInfo,
): WorkspaceTabsStoreState {
  if (!initialized || storeState.tabs.length === 0) {
    initialized = true
    storeState = buildInitialState(pathname, rawSearch, resolveInfo)
    writeStoredWorkspaceTabs({ activeId: storeState.activeId, tabs: storeState.tabs })
  }
  return storeState
}

export function getWorkspaceTabsState(): WorkspaceTabsStoreState {
  return storeState
}

export function subscribeWorkspaceTabsState(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

export function useWorkspaceTabsState(): WorkspaceTabsStoreState {
  return useSyncExternalStore(
    subscribeWorkspaceTabsState,
    getWorkspaceTabsState,
    getWorkspaceTabsState,
  )
}

export function syncActiveTabLocation(
  pathname: string,
  rawSearch: unknown,
  resolveInfo: RouteDisplayResolver = defaultRouteDisplayInfo,
): void {
  if (!initialized || storeState.tabs.length === 0) {
    commitState(buildInitialState(pathname, rawSearch, resolveInfo))
    initialized = true
    return
  }
  const cleanSearch = normalizeWorkspaceSearch(rawSearch)
  const cleanSearchKey = serializeWorkspaceSearch(cleanSearch)

  if (pendingNav) {
    const expired = Date.now() > pendingNav.expiresAt
    const matchesTarget =
      pendingNav.pathname === pathname && pendingNav.searchKey === cleanSearchKey
    const targetRoute = resolveKeepAliveRouteKey(pendingNav.pathname)
    const landedRoute = resolveKeepAliveRouteKey(pathname)
    // Allow redirects (e.g. /devices -> /settings?tab=devices) once they land on a valid route.
    if (matchesTarget || expired || (targetRoute === null && landedRoute !== null)) {
      pendingNav = null
    } else if (pendingNav.tabId === storeState.activeId) {
      // Stale router location from a superseded tab switch: ignore until the latest navigate lands.
      return
    }
  }

  const info = resolveInfo(pathname, cleanSearch)
  const routeKey = resolveKeepAliveRouteKey(pathname)
  const nextSlotKey = routeKey ? makeKeepAliveSlotKey(storeState.activeId, routeKey) : null

  let tabChanged = false
  const nextTabs = storeState.tabs.map((tab) => {
    if (tab.id !== storeState.activeId) return tab
    const samePath = tab.pathname === pathname
    const sameSearch = serializeWorkspaceSearch(tab.search) === cleanSearchKey
    if (samePath && sameSearch && tab.title === info.title && tab.agentId === info.agentId) {
      return tab
    }
    tabChanged = true
    return {
      ...tab,
      pathname,
      search: cleanSearch,
      title: info.title,
      agentId: info.agentId,
    }
  })

  const currentSlot = nextSlotKey
    ? storeState.keepAliveSlots.find((slot) => slot.key === nextSlotKey)
    : undefined
  const slotUnchanged =
    storeState.activeSlotKey === nextSlotKey &&
    (!nextSlotKey ||
      (currentSlot !== undefined &&
        currentSlot.pathname === pathname &&
        serializeWorkspaceSearch(currentSlot.search) === cleanSearchKey))

  if (!tabChanged && slotUnchanged) return

  const nextSlots =
    routeKey && nextSlotKey
      ? upsertKeepAliveSlot(
          storeState.keepAliveSlots,
          {
            key: nextSlotKey,
            tabId: storeState.activeId,
            routeKey,
            pathname,
            search: cleanSearch,
            lastActiveAt: nextLruTick(),
          },
          MAX_KEEP_ALIVE_SLOTS,
        )
      : storeState.keepAliveSlots

  commitState({
    activeId: storeState.activeId,
    tabs: nextTabs,
    keepAliveSlots: nextSlots,
    activeSlotKey: nextSlotKey,
  })
}

export function refreshWorkspaceTabTitles(resolveInfo: RouteDisplayResolver): void {
  if (!initialized || storeState.tabs.length === 0) return
  let changed = false
  const nextTabs = storeState.tabs.map((tab) => {
    const info = resolveInfo(tab.pathname, tab.search)
    if (info.title === tab.title && info.agentId === tab.agentId) return tab
    changed = true
    return {
      ...tab,
      title: info.title,
      agentId: info.agentId,
    }
  })
  if (!changed) return
  commitState({ ...storeState, tabs: nextTabs })
}

export function activateWorkspaceTab(
  tabId: string,
): { tab: WorkspaceTab; navToken: number } | null {
  const target = storeState.tabs.find((tab) => tab.id === tabId)
  if (!target) return null

  const cleanSearch = normalizeWorkspaceSearch(target.search)
  const routeKey = resolveKeepAliveRouteKey(target.pathname)
  const nextSlotKey = routeKey ? makeKeepAliveSlotKey(target.id, routeKey) : null
  if (storeState.activeId === target.id && storeState.activeSlotKey === nextSlotKey) {
    return { tab: target, navToken: 0 }
  }
  const nextSlots =
    routeKey && nextSlotKey
      ? upsertKeepAliveSlot(
          storeState.keepAliveSlots,
          {
            key: nextSlotKey,
            tabId: target.id,
            routeKey,
            pathname: target.pathname,
            search: cleanSearch,
            lastActiveAt: nextLruTick(),
          },
          MAX_KEEP_ALIVE_SLOTS,
        )
      : storeState.keepAliveSlots

  const navToken = nextNavToken()
  pendingNav = {
    token: navToken,
    tabId: target.id,
    pathname: target.pathname,
    searchKey: serializeWorkspaceSearch(cleanSearch),
    expiresAt: Date.now() + PENDING_NAV_TTL_MS,
  }

  commitState({
    activeId: target.id,
    tabs: storeState.tabs,
    keepAliveSlots: nextSlots,
    activeSlotKey: nextSlotKey,
  })
  return { tab: target, navToken }
}

export function createWorkspaceTab(
  targetPath: string,
  resolveInfo: RouteDisplayResolver = defaultRouteDisplayInfo,
): { tab: WorkspaceTab; navToken: number } {
  const id = makeWorkspaceTabId()
  const info = resolveInfo(targetPath, {})
  const newTab: WorkspaceTab = {
    id,
    pathname: targetPath,
    search: {},
    title: info.title,
    agentId: info.agentId,
  }

  let baseTabs = storeState.tabs
  let baseSlots = storeState.keepAliveSlots
  if (baseTabs.length >= MAX_WORKSPACE_TABS) {
    const evicted = baseTabs[0]
    baseTabs = baseTabs.slice(1)
    if (evicted) {
      baseSlots = pruneKeepAliveSlotsForTab(baseSlots, evicted.id)
    }
  }

  const routeKey = resolveKeepAliveRouteKey(targetPath)
  const nextSlotKey = routeKey ? makeKeepAliveSlotKey(id, routeKey) : null
  const nextSlots =
    routeKey && nextSlotKey
      ? upsertKeepAliveSlot(
          baseSlots,
          {
            key: nextSlotKey,
            tabId: id,
            routeKey,
            pathname: targetPath,
            search: {},
            lastActiveAt: nextLruTick(),
          },
          MAX_KEEP_ALIVE_SLOTS,
        )
      : baseSlots

  const navToken = nextNavToken()
  pendingNav = {
    token: navToken,
    tabId: id,
    pathname: targetPath,
    searchKey: '{}',
    expiresAt: Date.now() + PENDING_NAV_TTL_MS,
  }

  commitState({
    activeId: id,
    tabs: [...baseTabs, newTab],
    keepAliveSlots: nextSlots,
    activeSlotKey: nextSlotKey,
  })
  return { tab: newTab, navToken }
}

export function closeWorkspaceTab(
  tabId: string,
): { navigateTo: WorkspaceTab | null; navToken: number } {
  const prev = storeState
  if (prev.tabs.length <= 1) {
    const freshId = makeWorkspaceTabId()
    const freshTab: WorkspaceTab = {
      id: freshId,
      pathname: '/home',
      search: {},
      title: '指挥台',
    }
    const freshKey = makeKeepAliveSlotKey(freshId, '/home')
    const navToken = nextNavToken()
    pendingNav = {
      token: navToken,
      tabId: freshId,
      pathname: '/home',
      searchKey: '{}',
      expiresAt: Date.now() + PENDING_NAV_TTL_MS,
    }
    commitState({
      activeId: freshId,
      tabs: [freshTab],
      keepAliveSlots: [
        {
          key: freshKey,
          tabId: freshId,
          routeKey: '/home',
          pathname: '/home',
          search: {},
          lastActiveAt: nextLruTick(),
        },
      ],
      activeSlotKey: freshKey,
    })
    return { navigateTo: freshTab, navToken }
  }

  const idx = prev.tabs.findIndex((tab) => tab.id === tabId)
  if (idx < 0) return { navigateTo: null, navToken: 0 }

  const nextTabs = prev.tabs.filter((tab) => tab.id !== tabId)
  const prunedSlots = pruneKeepAliveSlotsForTab(prev.keepAliveSlots, tabId)

  if (prev.activeId !== tabId) {
    commitState({
      ...prev,
      tabs: nextTabs,
      keepAliveSlots: prunedSlots,
    })
    return { navigateTo: null, navToken: 0 }
  }

  const nextActive = nextTabs[Math.min(idx, nextTabs.length - 1)]
  const cleanSearch = normalizeWorkspaceSearch(nextActive.search)
  const routeKey = resolveKeepAliveRouteKey(nextActive.pathname)
  const nextSlotKey = routeKey ? makeKeepAliveSlotKey(nextActive.id, routeKey) : null
  const nextSlots =
    routeKey && nextSlotKey
      ? upsertKeepAliveSlot(
          prunedSlots,
          {
            key: nextSlotKey,
            tabId: nextActive.id,
            routeKey,
            pathname: nextActive.pathname,
            search: cleanSearch,
            lastActiveAt: nextLruTick(),
          },
          MAX_KEEP_ALIVE_SLOTS,
        )
      : prunedSlots

  const navToken = nextNavToken()
  pendingNav = {
    token: navToken,
    tabId: nextActive.id,
    pathname: nextActive.pathname,
    searchKey: serializeWorkspaceSearch(cleanSearch),
    expiresAt: Date.now() + PENDING_NAV_TTL_MS,
  }

  commitState({
    activeId: nextActive.id,
    tabs: nextTabs,
    keepAliveSlots: nextSlots,
    activeSlotKey: nextSlotKey,
  })
  return { navigateTo: nextActive, navToken }
}

export function resetWorkspaceTabs(
  pathname = '/',
  rawSearch: unknown = {},
  resolveInfo: RouteDisplayResolver = defaultRouteDisplayInfo,
): void {
  pendingNav = null
  initialized = true
  const cleanSearch = normalizeWorkspaceSearch(rawSearch)
  const migrated = migrateStoredTabLocation(pathname || '/', cleanSearch)
  const info = resolveInfo(migrated.pathname, migrated.search)
  const id = makeWorkspaceTabId()
  const routeKey = resolveKeepAliveRouteKey(migrated.pathname)
  const activeSlotKey = routeKey ? makeKeepAliveSlotKey(id, routeKey) : null
  commitState({
    activeId: id,
    tabs: [
      {
        id,
        pathname: migrated.pathname,
        search: migrated.search,
        title: info.title,
        agentId: info.agentId,
      },
    ],
    keepAliveSlots:
      routeKey && activeSlotKey
        ? [
            {
              key: activeSlotKey,
              tabId: id,
              routeKey,
              pathname: migrated.pathname,
              search: migrated.search,
              lastActiveAt: nextLruTick(),
            },
          ]
        : [],
    activeSlotKey,
  })
}
