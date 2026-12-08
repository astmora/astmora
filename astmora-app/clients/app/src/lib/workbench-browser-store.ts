export type PersistedNativeBrowserTab = {
  id: string
  url: string
  label: string
  dormant?: boolean
}

export type WorkbenchNativeWorkspaceState<
  THistory = unknown,
  TLoad = unknown,
  TLogs = unknown,
> = {
  tabs: PersistedNativeBrowserTab[]
  activeId: string
  history: Record<string, THistory>
  loadByTab: Record<string, TLoad>
  zoomByTab: Record<string, number>
  logsByTab: Record<string, TLogs>
}

export const WORKBENCH_NATIVE_TABS_STORAGE_KEY = 'astmora.workbench.nativeTabs.v1'

const NATIVE_TAB_ID_RE = /^t\d{1,8}$/
const SPACE_SWITCHED_EVENT_NAME = 'astmora:space-switched'
const MAX_STORED_WORKSPACES = 16

type StorageLike = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>

type StoredWorkspaceMap = Record<
  string,
  {
    tabs: PersistedNativeBrowserTab[]
    activeId: string
  }
>

function getSessionStorage(): StorageLike | null {
  if (typeof window === 'undefined') return null
  try {
    return window.sessionStorage
  } catch {
    return null
  }
}

export function createDefaultWorkbenchNativeWorkspace<
  THistory = unknown,
  TLoad = unknown,
  TLogs = unknown,
>(): WorkbenchNativeWorkspaceState<THistory, TLoad, TLogs> {
  return {
    tabs: [{ id: 't1', url: '', label: '标签 1' }],
    activeId: 't1',
    history: {},
    loadByTab: {},
    zoomByTab: {},
    logsByTab: {},
  }
}

export function sanitizeNativeBrowserTab(raw: unknown): PersistedNativeBrowserTab | null {
  if (!raw || typeof raw !== 'object') return null
  const entry = raw as Partial<PersistedNativeBrowserTab>
  if (typeof entry.id !== 'string' || !NATIVE_TAB_ID_RE.test(entry.id)) return null
  const url = typeof entry.url === 'string' ? entry.url.trim() : ''
  const label =
    typeof entry.label === 'string' && entry.label.trim()
      ? entry.label.trim()
      : url || '标签 1'
  return {
    id: entry.id,
    url,
    label,
    ...(entry.dormant === true ? { dormant: true } : {}),
  }
}

export function normalizeStoredWorkbenchWorkspace(raw: unknown): {
  tabs: PersistedNativeBrowserTab[]
  activeId: string
} {
  const fallback = createDefaultWorkbenchNativeWorkspace()
  if (!raw || typeof raw !== 'object') {
    return { tabs: fallback.tabs, activeId: fallback.activeId }
  }
  const parsed = raw as { tabs?: unknown; activeId?: unknown }
  const seen = new Set<string>()
  const tabs: PersistedNativeBrowserTab[] = []
  if (Array.isArray(parsed.tabs)) {
    for (const candidate of parsed.tabs) {
      const clean = sanitizeNativeBrowserTab(candidate)
      if (!clean || seen.has(clean.id)) continue
      seen.add(clean.id)
      tabs.push(clean)
    }
  }
  if (tabs.length === 0) {
    return { tabs: fallback.tabs, activeId: fallback.activeId }
  }
  const activeId =
    typeof parsed.activeId === 'string' && tabs.some((tab) => tab.id === parsed.activeId)
      ? parsed.activeId
      : tabs[0].id
  return { tabs, activeId }
}

export function readStoredWorkbenchWorkspaces(
  storage: StorageLike | null = getSessionStorage(),
): StoredWorkspaceMap {
  if (!storage) return {}
  try {
    const raw = storage.getItem(WORKBENCH_NATIVE_TABS_STORAGE_KEY)
    if (!raw) return {}
    const parsed = JSON.parse(raw) as unknown
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {}
    const out: StoredWorkspaceMap = {}
    for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (!key.trim()) continue
      const normalized = normalizeStoredWorkbenchWorkspace(value)
      if (normalized.tabs.some((tab) => Boolean(tab.url))) {
        out[key] = normalized
      }
    }
    return out
  } catch {
    return {}
  }
}

export function writeStoredWorkbenchWorkspaces(
  map: StoredWorkspaceMap,
  storage: StorageLike | null = getSessionStorage(),
): void {
  if (!storage) return
  try {
    const entries = Object.entries(map)
      .filter(([, ws]) => ws.tabs.some((tab) => Boolean(tab.url)))
      .slice(-MAX_STORED_WORKSPACES)
    if (entries.length === 0) {
      storage.removeItem(WORKBENCH_NATIVE_TABS_STORAGE_KEY)
      return
    }
    storage.setItem(WORKBENCH_NATIVE_TABS_STORAGE_KEY, JSON.stringify(Object.fromEntries(entries)))
  } catch {
    // Ignore storage quota or privacy restrictions.
  }
}

const memoryWorkspaces = new Map<string, WorkbenchNativeWorkspaceState>()
let spaceListenerInstalled = false

function ensureSpaceResetListener() {
  if (spaceListenerInstalled || typeof window === 'undefined') return
  spaceListenerInstalled = true
  window.addEventListener(SPACE_SWITCHED_EVENT_NAME, () => {
    resetWorkbenchNativeWorkspaces()
  })
}

export function getWorkbenchNativeWorkspace<
  THistory = unknown,
  TLoad = unknown,
  TLogs = unknown,
>(agentKey: string): WorkbenchNativeWorkspaceState<THistory, TLoad, TLogs> {
  ensureSpaceResetListener()
  const cached = memoryWorkspaces.get(agentKey)
  if (cached) {
    return cached as WorkbenchNativeWorkspaceState<THistory, TLoad, TLogs>
  }
  const stored = readStoredWorkbenchWorkspaces()[agentKey]
  if (stored) {
    const hydrated: WorkbenchNativeWorkspaceState<THistory, TLoad, TLogs> = {
      tabs: stored.tabs,
      activeId: stored.activeId,
      history: {},
      loadByTab: {},
      zoomByTab: {},
      logsByTab: {},
    }
    memoryWorkspaces.set(agentKey, hydrated)
    return hydrated
  }
  return createDefaultWorkbenchNativeWorkspace<THistory, TLoad, TLogs>()
}

export function saveWorkbenchNativeWorkspace<
  THistory = unknown,
  TLoad = unknown,
  TLogs = unknown,
>(agentKey: string, snapshot: WorkbenchNativeWorkspaceState<THistory, TLoad, TLogs>): void {
  ensureSpaceResetListener()
  memoryWorkspaces.set(agentKey, snapshot as WorkbenchNativeWorkspaceState)
  const persisted = readStoredWorkbenchWorkspaces()
  if (snapshot.tabs.some((tab) => Boolean(tab.url))) {
    persisted[agentKey] = {
      tabs: snapshot.tabs,
      activeId: snapshot.activeId,
    }
  } else {
    delete persisted[agentKey]
  }
  writeStoredWorkbenchWorkspaces(persisted)
}

export function resetWorkbenchNativeWorkspaces(): void {
  memoryWorkspaces.clear()
  writeStoredWorkbenchWorkspaces({})
}
