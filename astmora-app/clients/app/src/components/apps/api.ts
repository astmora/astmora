import { activeRuntimeBaseUrl, apiUrl, appendActiveDeviceToken, isLoopbackUrl, isTauriDesktop } from '@/server-base'

export type AppKind = 'web' | 'local' | 'route' | 'agent'
export type AppOpenMode = 'embed' | 'external'
export type AppIconKind = 'auto' | 'favicon' | 'image' | 'lucide' | 'text'
export type AppOsHint = 'all' | 'linux' | 'windows' | 'macos'
export type AppNetworkMode = 'auto' | 'lan' | 'wan'
export type AppViewMode = 'card' | 'icon'
export type AppWallpaperId = 'none' | 'pine' | 'aurora' | 'midnight' | 'warm' | 'custom'

export type AppGroup = {
  id: string
  name: string
  icon: string
  sort_order: number
  created_at: string
  updated_at: string
}

export type AppItem = {
  id: string
  group_id: string
  title: string
  subtitle: string
  kind: AppKind
  target: string
  lan_url: string
  open_mode: AppOpenMode
  icon_kind: AppIconKind
  icon_value: string
  accent_color: string
  os_hint: AppOsHint
  pinned: boolean
  pin_to_sidebar: boolean
  sort_order: number
  launch_count: number
  last_launched_at: string
  created_at: string
  updated_at: string
}

export type AppPrefs = {
  network_mode: AppNetworkMode
  view_mode: AppViewMode
  wallpaper: AppWallpaperId
  wallpaper_url: string
  wallpaper_blur: number
  card_opacity: number
  show_clock: boolean
}

export type AppsStateSnapshot = {
  groups: AppGroup[]
  items: AppItem[]
  prefs: AppPrefs
  host_os: string
}

export type DiscoveredLocalApp = {
  id: string
  name: string
  subtitle: string
  target: string
  category: string
  icon_data_url: string
  os: string
}

export type UpsertGroupInput = {
  name: string
  icon?: string
  sort_order?: number
}

export type UpsertAppItemInput = {
  group_id: string
  title: string
  subtitle?: string
  kind?: AppKind
  target: string
  lan_url?: string
  open_mode?: AppOpenMode
  icon_kind?: AppIconKind
  icon_value?: string
  accent_color?: string
  os_hint?: AppOsHint
  pinned?: boolean
  pin_to_sidebar?: boolean
  sort_order?: number
}

export type UpdatePrefsInput = Partial<AppPrefs>

export type ReorderItemEntry = {
  id: string
  group_id: string
  sort_order: number
}

export type DiscoveredBookmark = {
  id: string
  title: string
  url: string
  folder: string
  folder_path: string
}

export type DiscoveredBookmarkSource = {
  id: string
  browser: string
  profile: string
  source_path: string
  bookmark_count: number
  folders: string[]
  bookmarks: DiscoveredBookmark[]
}

export type ImportBookmarkEntry = {
  title: string
  url: string
  folder: string
  folder_path: string
}

export type ImportBookmarksRequest = {
  items: ImportBookmarkEntry[]
  group_mode: 'by_folder' | 'single'
  target_group_id?: string
  fallback_group_name?: string
  open_mode?: AppOpenMode
  skip_duplicates?: boolean
}

export type ImportBookmarksResult = {
  ok: boolean
  imported_count: number
  skipped_count: number
  created_groups: AppGroup[]
  state: AppsStateSnapshot
}

export const APPS_QUERY_KEY = ['apps-state'] as const

export const DEFAULT_APP_PREFS: AppPrefs = {
  network_mode: 'auto',
  view_mode: 'card',
  wallpaper: 'none',
  wallpaper_url: '',
  wallpaper_blur: 6,
  card_opacity: 92,
  show_clock: true,
}

type TauriInvoke = <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>

export function getTauriInvoke(): TauriInvoke | null {
  if (typeof window === 'undefined') return null
  // 受限上下文（面板浏览器等）没有桌面命令授权，直接短路。
  if (!isTauriDesktop()) return null
  const win = window as unknown as {
    __TAURI__?: { core?: { invoke?: TauriInvoke } }
    __TAURI_INTERNALS__?: { invoke?: TauriInvoke }
  }
  const fn = win.__TAURI__?.core?.invoke ?? win.__TAURI_INTERNALS__?.invoke
  return typeof fn === 'function' ? fn : null
}

export function isLocalBrowserContext(): boolean {
  if (isTauriDesktop()) return true
  if (typeof window === 'undefined') return false
  const runtime = activeRuntimeBaseUrl()
  if (runtime) return isLoopbackUrl(runtime)
  const host = window.location.hostname.toLowerCase().replace(/^\[|\]$/g, '')
  return host === 'localhost' || host === '::1' || host.startsWith('127.')
}

export function isLikelyLanContext(): boolean {
  if (typeof window === 'undefined') return false
  const runtime = activeRuntimeBaseUrl()
  const rawHost = (() => {
    if (runtime) {
      try {
        return new URL(runtime).hostname.toLowerCase().replace(/^\[|\]$/g, '')
      } catch {
        // ignore
      }
    }
    return window.location.hostname.toLowerCase().replace(/^\[|\]$/g, '')
  })()
  if (!rawHost) return false
  if (rawHost === 'localhost' || rawHost === '::1' || rawHost === 'tauri.localhost') return true
  if (rawHost.startsWith('127.') || rawHost.startsWith('10.') || rawHost.startsWith('192.168.')) {
    return true
  }
  if (rawHost.startsWith('172.')) {
    const second = Number(rawHost.split('.')[1])
    if (Number.isInteger(second) && second >= 16 && second <= 31) return true
  }
  return rawHost.endsWith('.local') || rawHost.endsWith('.lan')
}

export function resolveWebAppUrl(
  item: Pick<AppItem, 'target' | 'lan_url'>,
  networkMode: AppNetworkMode,
): { url: string; viaLan: boolean } {
  const wan = item.target.trim()
  const lan = item.lan_url.trim()
  if (!lan) {
    return { url: normalizeWebUrl(wan), viaLan: false }
  }
  if (networkMode === 'lan') {
    return { url: normalizeWebUrl(lan), viaLan: true }
  }
  if (networkMode === 'wan') {
    return { url: normalizeWebUrl(wan || lan), viaLan: !wan }
  }
  // auto: use LAN URL when running locally or inside RFC1918 LAN
  if (isLikelyLanContext()) {
    return { url: normalizeWebUrl(lan), viaLan: true }
  }
  return { url: normalizeWebUrl(wan || lan), viaLan: !wan }
}

export function normalizeWebUrl(raw: string): string {
  const trimmed = raw.trim()
  if (!trimmed) return ''
  if (trimmed.startsWith('/api/plugins/') && !trimmed.startsWith('//') && !trimmed.includes('..')) {
    return apiUrl(trimmed)
  }
  if (/^https?:\/\//i.test(trimmed)) return trimmed
  if (/^[a-z0-9.-]+(:\d+)?(\/.*)?$/i.test(trimmed)) {
    const isLocal =
      trimmed.startsWith('localhost') ||
      trimmed.startsWith('127.') ||
      trimmed.startsWith('10.') ||
      trimmed.startsWith('192.168.') ||
      /^172\.(1[6-9]|2\d|3[0-1])\./.test(trimmed)
    return `${isLocal ? 'http' : 'https'}://${trimmed}`
  }
  return trimmed
}

export function appFaviconUrl(targetUrl: string): string {
  const normalized = normalizeWebUrl(targetUrl)
  if (!/^https?:\/\//i.test(normalized)) return ''
  return appendActiveDeviceToken(apiUrl(`/api/apps/favicon?url=${encodeURIComponent(normalized)}`))
}

export function extractDisplayHost(rawUrl: string): string {
  try {
    const parsed = new URL(normalizeWebUrl(rawUrl))
    return parsed.host
  } catch {
    return rawUrl
  }
}

async function readJson<T>(url: string, init?: RequestInit): Promise<T> {
  const response = await fetch(url, {
    ...init,
    headers: {
      Accept: 'application/json',
      ...(init?.body ? { 'Content-Type': 'application/json' } : {}),
      ...(init?.headers ?? {}),
    },
  })
  const text = await response.text()
  let parsed: unknown = null
  if (text) {
    try {
      parsed = JSON.parse(text)
    } catch {
      parsed = null
    }
  }
  if (!response.ok) {
    const errMsg =
      parsed && typeof parsed === 'object' && 'error' in parsed && typeof parsed.error === 'string'
        ? parsed.error
        : text.trim() || `请求失败 (HTTP ${response.status})`
    throw new Error(errMsg)
  }
  return parsed as T
}

export async function fetchAppsState(): Promise<AppsStateSnapshot> {
  return readJson<AppsStateSnapshot>(apiUrl('/api/apps/state'))
}

export async function updateAppsPrefs(input: UpdatePrefsInput): Promise<AppPrefs> {
  const res = await readJson<{ ok: boolean; prefs: AppPrefs }>(apiUrl('/api/apps/prefs'), {
    method: 'PUT',
    body: JSON.stringify(input),
  })
  return res.prefs
}

export async function createAppGroup(input: UpsertGroupInput): Promise<AppGroup> {
  const res = await readJson<{ ok: boolean; group: AppGroup }>(apiUrl('/api/apps/groups'), {
    method: 'POST',
    body: JSON.stringify(input),
  })
  return res.group
}

export async function updateAppGroup(id: string, input: UpsertGroupInput): Promise<AppGroup> {
  const res = await readJson<{ ok: boolean; group: AppGroup }>(
    apiUrl(`/api/apps/groups/${encodeURIComponent(id)}`),
    {
      method: 'PUT',
      body: JSON.stringify(input),
    },
  )
  return res.group
}

export async function deleteAppGroup(id: string): Promise<void> {
  await readJson(apiUrl(`/api/apps/groups/${encodeURIComponent(id)}`), {
    method: 'DELETE',
  })
}

export async function reorderAppGroups(ids: string[]): Promise<void> {
  await readJson(apiUrl('/api/apps/groups/reorder'), {
    method: 'POST',
    body: JSON.stringify({ ids }),
  })
}

export async function createAppItem(input: UpsertAppItemInput): Promise<AppItem> {
  const res = await readJson<{ ok: boolean; item: AppItem }>(apiUrl('/api/apps/items'), {
    method: 'POST',
    body: JSON.stringify(input),
  })
  return res.item
}

export async function updateAppItem(
  id: string,
  input: Partial<UpsertAppItemInput>,
): Promise<AppItem> {
  const res = await readJson<{ ok: boolean; item: AppItem }>(
    apiUrl(`/api/apps/items/${encodeURIComponent(id)}`),
    {
      method: 'PUT',
      body: JSON.stringify(input),
    },
  )
  return res.item
}

export async function deleteAppItem(id: string): Promise<void> {
  await readJson(apiUrl(`/api/apps/items/${encodeURIComponent(id)}`), {
    method: 'DELETE',
  })
}

export async function reorderAppItems(entries: ReorderItemEntry[]): Promise<void> {
  await readJson(apiUrl('/api/apps/items/reorder'), {
    method: 'POST',
    body: JSON.stringify({ entries }),
  })
}

export async function recordAppLaunch(id: string): Promise<void> {
  await readJson(apiUrl(`/api/apps/items/${encodeURIComponent(id)}/launch`), {
    method: 'POST',
  }).catch(() => undefined)
}

export async function discoverLocalDesktopApps(): Promise<DiscoveredLocalApp[]> {
  const invoke = getTauriInvoke()
  if (invoke) {
    try {
      const list = await invoke<DiscoveredLocalApp[]>('list_local_desktop_apps')
      if (Array.isArray(list)) return list
    } catch {
      // Fall back to loopback backend endpoint if desktop binary has not been rebuilt yet
    }
  }
  const res = await readJson<{ apps: DiscoveredLocalApp[] }>(apiUrl('/api/apps/local/discover'))
  return Array.isArray(res.apps) ? res.apps : []
}

export async function discoverLocalBrowserBookmarks(): Promise<DiscoveredBookmarkSource[]> {
  const res = await readJson<{ sources: DiscoveredBookmarkSource[] }>(
    apiUrl('/api/apps/bookmarks/discover'),
  )
  return Array.isArray(res.sources) ? res.sources : []
}

export async function parseBookmarkFileContent(
  content: string,
  filename?: string,
): Promise<{ bookmarks: DiscoveredBookmark[]; folders: string[]; bookmark_count: number }> {
  const res = await readJson<{
    ok: boolean
    bookmarks: DiscoveredBookmark[]
    folders: string[]
    bookmark_count: number
  }>(apiUrl('/api/apps/bookmarks/parse-file'), {
    method: 'POST',
    body: JSON.stringify({ content, filename }),
  })
  return {
    bookmarks: Array.isArray(res.bookmarks) ? res.bookmarks : [],
    folders: Array.isArray(res.folders) ? res.folders : [],
    bookmark_count: typeof res.bookmark_count === 'number' ? res.bookmark_count : 0,
  }
}

export async function importAppBookmarks(
  input: ImportBookmarksRequest,
): Promise<ImportBookmarksResult> {
  return readJson<ImportBookmarksResult>(apiUrl('/api/apps/bookmarks/import'), {
    method: 'POST',
    body: JSON.stringify(input),
  })
}

export async function launchLocalDesktopApp(target: string): Promise<string> {
  const clean = target.trim()
  if (!clean) throw new Error('启动目标不能为空')
  const invoke = getTauriInvoke()
  if (invoke) {
    try {
      return await invoke<string>('launch_local_app', { target: clean })
    } catch (err) {
      // If command not found in older desktop binary, fall back to local backend when loopback
      const msg = typeof err === 'string' ? err : err instanceof Error ? err.message : ''
      if (!msg.includes('not found') && !msg.includes('not allowed') && !isLocalBrowserContext()) {
        throw new Error(msg || '启动本机应用失败')
      }
    }
  }
  if (isLocalBrowserContext()) {
    const res = await readJson<{ ok: boolean; message?: string }>(apiUrl('/api/apps/local/launch'), {
      method: 'POST',
      body: JSON.stringify({ target: clean }),
    })
    return res.message || clean
  }
  // Remote browser fallback: custom URI schemes can still trigger OS protocol handler
  if (/^[a-z][a-z0-9+.-]*:/i.test(clean) && !clean.startsWith('desktop:')) {
    window.location.href = clean
    return clean
  }
  throw new Error('远程网页暂无法直接拉起本机桌面程序，请使用 Astmora 原生桌面端或本机访问')
}

export async function openExternalUrl(rawUrl: string): Promise<void> {
  const url = normalizeWebUrl(rawUrl)
  if (!/^https?:\/\//i.test(url)) {
    throw new Error('仅支持打开 http:// 或 https:// 网址')
  }
  const invoke = getTauriInvoke()
  if (invoke) {
    try {
      await invoke('open_external_url', { url })
      return
    } catch {
      // Fall through to browser open
    }
  }
  window.open(url, '_blank', 'noopener,noreferrer')
}

export type AppPreset = {
  title: string
  subtitle: string
  kind: AppKind
  target: string
  lan_url?: string
  open_mode: AppOpenMode
  icon_kind: AppIconKind
  icon_value: string
  accent_color: string
  category: 'local' | 'web' | 'selfhosted' | 'workspace'
}

export const APP_PRESETS: AppPreset[] = [
  {
    title: 'VS Code',
    subtitle: '本机代码编辑器',
    kind: 'local',
    target: 'code',
    open_mode: 'external',
    icon_kind: 'lucide',
    icon_value: 'code',
    accent_color: '#007acc',
    category: 'local',
  },
  {
    title: 'GitHub',
    subtitle: '代码仓库与 Pull Request',
    kind: 'web',
    target: 'https://github.com/',
    open_mode: 'embed',
    icon_kind: 'auto',
    icon_value: '',
    accent_color: '#8b949e',
    category: 'web',
  },
  {
    title: '本地开发服务',
    subtitle: '快速打开本机 Web 预览端口',
    kind: 'web',
    target: 'http://127.0.0.1:3000/',
    open_mode: 'embed',
    icon_kind: 'lucide',
    icon_value: 'globe',
    accent_color: '#0ea5e9',
    category: 'web',
  },
  {
    title: 'NAS / 自托管服务',
    subtitle: '支持内外网双地址自动切换',
    kind: 'web',
    target: 'https://nas.example.com',
    lan_url: 'http://192.168.1.10:5000',
    open_mode: 'embed',
    icon_kind: 'lucide',
    icon_value: 'hard-drive',
    accent_color: '#0ea5e9',
    category: 'selfhosted',
  },
  {
    title: '路由器 / HomeLab',
    subtitle: '局域网服务面板快速访问',
    kind: 'web',
    target: 'http://192.168.1.1',
    lan_url: 'http://192.168.1.1',
    open_mode: 'embed',
    icon_kind: 'lucide',
    icon_value: 'server',
    accent_color: '#10b981',
    category: 'selfhosted',
  },
]

export const ACCENT_SWATCHES = [
  '#07c160',
  '#3370ff',
  '#4e6ef2',
  '#0ea5e9',
  '#10b981',
  '#14b8a6',
  '#f59e0b',
  '#f97316',
  '#fb7299',
  '#a855f7',
  '#ef4444',
  '#64748b',
] as const

export const WALLPAPER_PRESETS: Array<{
  id: AppWallpaperId
  label: string
  preview: string
  background: string
}> = [
  {
    id: 'none',
    label: '纯净默认',
    preview: 'linear-gradient(135deg, #16181d 0%, #1d2027 100%)',
    background: '',
  },
  {
    id: 'pine',
    label: '松墨微光',
    preview: 'radial-gradient(circle at 20% 20%, #1a3c34 0%, #0d1414 68%)',
    background:
      'radial-gradient(900px circle at 16% 12%, rgba(20, 128, 96, 0.24), transparent 58%), radial-gradient(760px circle at 86% 24%, rgba(56, 189, 248, 0.14), transparent 52%), radial-gradient(840px circle at 50% 100%, rgba(16, 185, 129, 0.10), transparent 55%)',
  },
  {
    id: 'aurora',
    label: '极光靛蓝',
    preview: 'radial-gradient(circle at 25% 20%, #243b7a 0%, #101522 70%)',
    background:
      'radial-gradient(920px circle at 18% 10%, rgba(59, 130, 246, 0.24), transparent 56%), radial-gradient(760px circle at 84% 18%, rgba(139, 92, 246, 0.20), transparent 54%), radial-gradient(780px circle at 52% 96%, rgba(14, 165, 233, 0.12), transparent 58%)',
  },
  {
    id: 'midnight',
    label: '曜石深空',
    preview: 'radial-gradient(circle at 30% 20%, #27272a 0%, #09090b 75%)',
    background:
      'radial-gradient(860px circle at 22% 8%, rgba(148, 163, 184, 0.14), transparent 55%), radial-gradient(760px circle at 82% 88%, rgba(71, 85, 105, 0.16), transparent 55%)',
  },
  {
    id: 'warm',
    label: '暖砂暮色',
    preview: 'radial-gradient(circle at 25% 20%, #5c3424 0%, #171212 72%)',
    background:
      'radial-gradient(860px circle at 18% 14%, rgba(245, 158, 11, 0.18), transparent 56%), radial-gradient(760px circle at 84% 22%, rgba(244, 63, 94, 0.14), transparent 54%)',
  },
]
