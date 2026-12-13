import {
  AlertTriangle,
  ArrowUp,
  Bot,
  ChevronLeft,
  ChevronRight,
  Clock,
  Copy,
  Crosshair,
  ExternalLink,
  Globe,
  Hand,
  Laptop,
  Maximize2,
  Moon,
  MoreHorizontal,
  Pencil,
  Plus,
  RotateCw,
  Send,
  Shield,
  Smartphone,
  Sparkles,
  Tablet,
  TerminalSquare,
  Trash2,
  X,
} from 'lucide-react'
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent as ReactClipboardEvent,
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type WheelEvent as ReactWheelEvent,
} from 'react'

import { BrowserAnnotator } from '@/components/browser-annotator'
import { BrowserGhostHud } from '@/components/browser-ghost-hud'
import { BrowserPasswordPopover } from '@/components/browser-password-popover'
import {
  appendCdpStreamPrefsQuery,
  computeCdpStreamReconnectDelayMs,
  resolveCdpStreamPrefs,
  rewriteRemoteHostLocalUrl,
} from '@/lib/apps-cdp-browser'
import {
  mergeActionTrail,
  type BrowserAgentActionEvent,
} from '@/lib/browser-collab'
import {
  getWorkbenchNativeWorkspace,
  saveWorkbenchNativeWorkspace,
} from '@/lib/workbench-browser-store'
import {
  activeRuntimeBaseUrl,
  activeSpaceSummary,
  apiUrl,
  isTauriDesktop,
  websocketUrl,
} from '@/server-base'

const DEFAULT_BROWSER_AGENT_ID = 'intelligence-hub'

function normalizeBrowserAgentId(raw?: string | null): string {
  const trimmed = (raw ?? '').trim()
  if (
    !trimmed ||
    trimmed.toLowerCase() === 'default' ||
    trimmed.toLowerCase() === DEFAULT_BROWSER_AGENT_ID
  ) {
    return DEFAULT_BROWSER_AGENT_ID
  }
  let sanitized = ''
  let prevUnderscore = false
  for (const ch of trimmed) {
    const mapped = /[a-zA-Z0-9_-]/.test(ch) ? ch : '_'
    if (mapped === '_') {
      if (prevUnderscore) continue
      prevUnderscore = true
    } else {
      prevUnderscore = false
    }
    sanitized += mapped
    if (sanitized.length >= 48) break
  }
  const cleaned = sanitized.replace(/^_+|_+$/g, '')
  if (
    !cleaned ||
    cleaned.toLowerCase() === 'default' ||
    cleaned.toLowerCase() === DEFAULT_BROWSER_AGENT_ID
  ) {
    return DEFAULT_BROWSER_AGENT_ID
  }
  return cleaned
}

function browserApiUrl(path: string, agentKey: string): string {
  const sep = path.includes('?') ? '&' : '?'
  return apiUrl(`${path}${sep}agent_id=${encodeURIComponent(agentKey)}`)
}

function browserWsUrl(path: string, agentKey: string): string {
  const sep = path.includes('?') ? '&' : '?'
  return websocketUrl(`${path}${sep}agent_id=${encodeURIComponent(agentKey)}`)
}

type BrowserTabSummary = {
  id: string
  url: string
  title: string
  active: boolean
  consoleErrors?: number
  networkFailed?: number
}

/**
 * `desktop_panel_browser` never reports a silent no-op as success: when the target child
 * WebView is missing it resolves with `{ ok: false, code, label, hint }`.
 */
type PanelActionFailure = {
  ok: false
  code?: string
  action?: string
  label?: string
  hint?: string
  detail?: string
}

const PANEL_NOT_READY_HINT = '标签页尚未就绪，请重试'

const isPanelActionFailure = (result: unknown): result is PanelActionFailure =>
  Boolean(
    result &&
      typeof result === 'object' &&
      (result as { ok?: unknown }).ok === false,
  )

/** Visible Chinese hint for a failed panel action — never swallow it silently. */
const panelFailureHint = (result: unknown, fallback = PANEL_NOT_READY_HINT): string => {
  if (isPanelActionFailure(result)) {
    if (typeof result.hint === 'string' && result.hint.trim()) return result.hint
    if (result.code === 'tab_gone') return '标签页视图已关闭或被回收，请重新打开'
    return PANEL_NOT_READY_HINT
  }
  return fallback
}

type ViewportInfo = {
  width: number
  height: number
  dpr: number
  target?: string
}

type ViewportMode = 'auto' | 'desktop' | 'tablet' | 'mobile'

type ControlMode = 'agent' | 'human' | 'human_requested'

type ControlState = {
  mode: ControlMode
  owner: string
  reason: string
  active_action?: string | null
  updated_at_ms?: number
}

type BackendMode = 'managed' | 'external' | 'native'

type BackendState = {
  mode: BackendMode
  cdp_url: string
  connected: boolean
}

type PolicyMode = 'auto' | 'local_only' | 'read_only'

type TelemetrySummary = {
  consoleErrors: number
  consoleWarnings: number
  consoleTotal: number
  networkFailed: number
  networkTotal: number
}

type ConsoleLogEntry = {
  ts_ms: number
  level: string
  text: string
  source: string
  url: string
  line?: number | null
}

type NetworkLogEntry = {
  request_id: string
  ts_ms: number
  method: string
  url: string
  resource_type: string
  status?: number | null
  status_text: string
  duration_ms?: number | null
  failed: boolean
  error_text: string
}

type InspectedElement = {
  tag: string
  id: string
  classes: string[]
  role: string
  ariaLabel: string
  selector: string
  parentSelector?: string
  text: string
  outerHtml: string
  rect: { x: number; y: number; width: number; height: number }
  boxModel?: {
    pt: number
    pr: number
    pb: number
    pl: number
    mt: number
    mr: number
    mb: number
    ml: number
  }
  styles?: Record<string, string>
  url: string
  title: string
  consoleErrors?: Array<{ level: string; text: string; url?: string; line?: number | null }>
}

type NativeBrowserTab = {
  id: string
  url: string
  label: string
  /**
   * #34 passive-lifecycle state: `true` means the backend reclaimed this tab's native
   * view (alive-cap eviction / idle reclaim). The card stays visible as a restorable
   * "已休眠" tab — the URL/history is user property and must never silently vanish.
   */
  dormant?: boolean
}

type HistoryCursor = {
  stack: string[]
  index: number
}

type RecentUrlEntry = {
  url: string
  label: string
}

type TauriInvoke = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>

const MAX_NATIVE_TABS = 8
/** Active native WebView cap enforced by the Rust backend (`MAX_ALIVE_WEBVIEWS`). */
const MAX_ALIVE_NATIVE_TABS = 4
/** Only passive close reasons flip a card to the restorable dormant state (#34). */
const NATIVE_TAB_CLOSED_REASONS = ['evicted_over_limit', 'idle_reclaim'] as const
const NATIVE_PREF_KEY = 'astmora-browser-native-webview'
const RECENT_URLS_KEY = 'astmora-browser-recent-urls'
// Overlay watchdog: poll interval while in native mode, and how long an overlay may keep the
// native view collapsed before its causing element is surfaced for troubleshooting.
const OVERLAY_POLL_MS = 500
const OVERLAY_STUCK_MS = 8000
// Native-bridge WebSocket: on initial connect, after this many failed attempts / duration without
// ever reaching OPEN, fall back to managed (CDP) mode for the current session (without overwriting
// the saved Desktop native preference). Once connected, transient WAN/Mesh blips keep reconnecting
// silently so Desktop stays on 60fps native WebView.
const NATIVE_BRIDGE_MAX_ATTEMPTS = 6
const NATIVE_BRIDGE_GIVE_UP_MS = 15000
const NATIVE_STREAM_INTERVAL_MS = 350
const NATIVE_STREAM_MAX_WIDTH = 1440

function decodeDataUrlBytes(dataUrl: string): ArrayBuffer | null {
  const comma = dataUrl.indexOf(',')
  if (comma < 0) return null
  try {
    const raw = atob(dataUrl.slice(comma + 1))
    const out = new Uint8Array(raw.length)
    for (let i = 0; i < raw.length; i += 1) {
      out[i] = raw.charCodeAt(i)
    }
    return out.buffer
  } catch {
    return null
  }
}

async function encodeNativeSnapshotFrame(
  dataUrl: string,
  canvas: HTMLCanvasElement,
): Promise<ArrayBuffer | null> {
  try {
    const img = await new Promise<HTMLImageElement>((resolve, reject) => {
      const el = new Image()
      el.onload = () => resolve(el)
      el.onerror = () => reject(new Error('decode failed'))
      el.src = dataUrl
    })
    const srcW = img.naturalWidth || img.width
    const srcH = img.naturalHeight || img.height
    if (srcW < 2 || srcH < 2) return decodeDataUrlBytes(dataUrl)
    const scale = srcW > NATIVE_STREAM_MAX_WIDTH ? NATIVE_STREAM_MAX_WIDTH / srcW : 1
    const dstW = Math.max(2, Math.round(srcW * scale))
    const dstH = Math.max(2, Math.round(srcH * scale))
    if (canvas.width !== dstW) canvas.width = dstW
    if (canvas.height !== dstH) canvas.height = dstH
    const ctx = canvas.getContext('2d')
    if (!ctx) return decodeDataUrlBytes(dataUrl)
    ctx.drawImage(img, 0, 0, dstW, dstH)
    const blob = await new Promise<Blob | null>((resolve) =>
      canvas.toBlob((b) => resolve(b), 'image/jpeg', 0.78),
    )
    if (blob && blob.size > 0) {
      return await blob.arrayBuffer()
    }
  } catch {
    // Fall back to original PNG bytes below.
  }
  return decodeDataUrlBytes(dataUrl)
}

const QUICK_LAUNCH_URLS: RecentUrlEntry[] = [
  { label: 'localhost:3000', url: 'http://localhost:3000' },
  { label: 'localhost:5173', url: 'http://localhost:5173' },
  { label: '百度', url: 'https://www.baidu.com' },
  { label: 'GitHub', url: 'https://github.com' },
]

function readRecentUrls(): RecentUrlEntry[] {
  if (typeof window === 'undefined') return []
  try {
    const raw = localStorage.getItem(RECENT_URLS_KEY)
    if (!raw) return []
    const parsed = JSON.parse(raw) as unknown
    if (!Array.isArray(parsed)) return []
    return parsed
      .filter(
        (item): item is RecentUrlEntry =>
          Boolean(item) &&
          typeof item === 'object' &&
          typeof (item as RecentUrlEntry).url === 'string' &&
          Boolean((item as RecentUrlEntry).url),
      )
      .slice(0, 6)
  } catch {
    return []
  }
}

function writeRecentUrls(entries: RecentUrlEntry[]) {
  try {
    localStorage.setItem(RECENT_URLS_KEY, JSON.stringify(entries.slice(0, 6)))
  } catch {
    // Ignore storage quota errors.
  }
}

function encodeFsPreviewUrl(localPath: string): string {
  const clean = localPath.trim().replace(/^file:\/\//i, '').replace(/\\/g, '/')
  const encoded = clean
    .replace(/^\/+/, '')
    .split('/')
    .map((seg) => encodeURIComponent(seg))
    .join('/')
  return new URL(apiUrl(`/api/preview/fs/${encoded}`), window.location.origin).toString()
}

function resolveNativeBrowserUrl(raw: string): string {
  const normalized = normalizeBrowserAddress(raw)
  if (!normalized) return ''
  if (/^https?:\/\//i.test(normalized)) {
    return rewriteRemoteHostLocalUrl(normalized, {
      isRemoteHost: activeSpaceSummary().isRemote,
      serverBaseUrl: activeRuntimeBaseUrl(),
      apiUrlBuilder: (path) => new URL(apiUrl(path), window.location.origin).toString(),
    })
  }
  if (normalized.startsWith('/api/')) {
    return new URL(apiUrl(normalized), window.location.origin).toString()
  }
  if (/^file:\/\//i.test(normalized) || normalized.startsWith('/')) {
    return encodeFsPreviewUrl(normalized)
  }
  return ''
}

const VIEWPORT_PRESETS = [
  { id: 'desktop', label: '桌面', width: 1280, height: 800, mobile: false, dpr: 1 },
  { id: 'tablet', label: '平板', width: 768, height: 1024, mobile: true, dpr: 2 },
  { id: 'mobile', label: '手机', width: 390, height: 844, mobile: true, dpr: 2 },
] as const

const POLICY_OPTIONS: Array<{ id: PolicyMode; label: string; desc: string }> = [
  { id: 'auto', label: '全部自动', desc: '本地与公网均允许 Agent 操作' },
  { id: 'local_only', label: '仅本地可写', desc: '公网只读，localhost/内网可写' },
  { id: 'read_only', label: '全局只读', desc: '仅允许查看快照与日志' },
]

const SPECIAL_KEY_MAP: Record<string, string> = {
  Enter: 'enter',
  Escape: 'escape',
  Tab: 'tab',
  Backspace: 'backspace',
  Delete: 'delete',
  PageUp: 'page_up',
  PageDown: 'page_down',
  Home: 'home',
  End: 'end',
  ArrowUp: 'up',
  ArrowDown: 'down',
  ArrowLeft: 'left',
  ArrowRight: 'right',
}

function getTauriInvoke(): TauriInvoke | null {
  if (typeof window === 'undefined') return null
  // 受限上下文（面板浏览器等）没有桌面命令授权：降级为服务端 CDP 流式模式，不发 IPC。
  if (!isTauriDesktop()) return null
  const win = window as Window & {
    __TAURI__?: { core?: { invoke?: TauriInvoke } }
    __TAURI_INTERNALS__?: { invoke?: TauriInvoke }
  }
  if (typeof win.__TAURI__?.core?.invoke === 'function') {
    return win.__TAURI__.core.invoke.bind(win.__TAURI__.core)
  }
  if (typeof win.__TAURI_INTERNALS__?.invoke === 'function') {
    return win.__TAURI_INTERNALS__.invoke.bind(win.__TAURI_INTERNALS__)
  }
  return null
}

function nextNativeTab(existing: NativeBrowserTab[]): NativeBrowserTab {
  const used = new Set(existing.map((tab) => tab.id))
  const takenByDormant = new Set(existing.filter((tab) => tab.dormant).map((tab) => tab.id))
  for (let index = 1; index <= MAX_NATIVE_TABS; index += 1) {
    const id = `t${index}`
    // A dormant card only holds UI state; its id may be reused by the fresh view.
    if (!used.has(id) || takenByDormant.has(id)) {
      return { id, url: '', label: `标签 ${index}` }
    }
  }
  return { id: `t${Date.now()}`.slice(0, 9), url: '', label: '新标签页' }
}

// Only "truly visible" overlays count: a currently open Radix dialog, or this pane's own "more"
// menu. `[data-native-overlay]` anywhere else (e.g. the fork menu on the messages screen) must not
// keep the native view collapsed, nor may hidden / detached / zero-size leftover nodes.
function isNodeVisiblyRendered(node: Element): boolean {
  if (!node.isConnected) return false
  const style = window.getComputedStyle(node)
  if (style.display === 'none') return false
  if (style.visibility === 'hidden' || style.visibility === 'collapse') return false
  const rect = node.getBoundingClientRect()
  return rect.width > 0 && rect.height > 0
}

function findVisibleOverlays(): Element[] {
  if (typeof document === 'undefined') return []
  return Array.from(
    document.querySelectorAll(
      '[role="dialog"][data-state="open"], [data-native-overlay="browser-menu"], [data-native-overlay="menu"]',
    ),
  ).filter(isNodeVisiblyRendered)
}

function describeOverlayElement(node: Element): string {
  const tag = node.tagName.toLowerCase()
  const nativeOverlay = node.getAttribute('data-native-overlay')
  if (nativeOverlay !== null) return `<${tag} data-native-overlay="${nativeOverlay}">`
  return `<${tag} role="${node.getAttribute('role') ?? ''}" data-state="${node.getAttribute('data-state') ?? ''}">`
}

function hasVisibleOverlay() {
  return findVisibleOverlays().length > 0
}

function mouseButtonName(button: number): 'left' | 'middle' | 'right' {
  if (button === 2) return 'right'
  if (button === 1) return 'middle'
  return 'left'
}

export function normalizeBrowserAddress(raw: string): string {
  const trimmed = raw.trim()
  if (!trimmed) return ''
  if (/^https?:\/\//i.test(trimmed)) return trimmed
  if (/^file:\/\//i.test(trimmed)) return trimmed
  if (trimmed.startsWith('/')) return trimmed
  if (/^:\d{2,5}(?:[/?#].*)?$/.test(trimmed)) return `http://127.0.0.1${trimmed}`
  if (/^[a-z][a-z0-9+.-]*:/i.test(trimmed)) return ''
  const hostPort = trimmed.split(/[/?#]/, 1)[0]?.toLowerCase() ?? ''
  const host = hostPort.startsWith('[')
    ? hostPort.slice(0, hostPort.indexOf(']') + 1)
    : hostPort.split(':', 1)[0] ?? ''
  const isLocalHost =
    host === 'localhost' ||
    host === '127.0.0.1' ||
    host === '0.0.0.0' ||
    host === '[::1]' ||
    host.endsWith('.local') ||
    host.startsWith('10.') ||
    host.startsWith('192.168.') ||
    /^172\.(1[6-9]|2\d|3[01])\./.test(host)
  if (isLocalHost) return `http://${trimmed}`
  const hasWhitespace = /\s/.test(trimmed)
  const looksLikeDomain =
    !hasWhitespace &&
    host.includes('.') &&
    !/^\./.test(host) &&
    !/\.$/.test(host) &&
    /^[a-z0-9.-]+(?::\d{1,5})?$/i.test(hostPort)
  if (!looksLikeDomain) {
    return `https://www.bing.com/search?q=${encodeURIComponent(trimmed)}`
  }
  return `https://${trimmed}`
}

function tabHostLabel(url: string, title: string) {
  const cleanTitle = title.trim()
  if (cleanTitle && cleanTitle !== 'about:blank') return cleanTitle
  try {
    return new URL(url).host || url
  } catch {
    return url || '新标签页'
  }
}

function pushHistoryEntry(current: HistoryCursor | undefined, url: string): HistoryCursor {
  if (!current || current.stack.length === 0) {
    return { stack: [url], index: 0 }
  }
  if (current.stack[current.index] === url) {
    return current
  }
  const nextStack = current.stack.slice(0, current.index + 1)
  nextStack.push(url)
  return { stack: nextStack, index: nextStack.length - 1 }
}

function formatKeyCombo(event: ReactKeyboardEvent<HTMLCanvasElement>): string | null {
  const mods: string[] = []
  if (event.ctrlKey) mods.push('Control')
  if (event.metaKey) mods.push('Meta')
  if (event.altKey) mods.push('Alt')
  if (event.shiftKey) mods.push('Shift')

  const special = SPECIAL_KEY_MAP[event.key]
  if (special) {
    return mods.length > 0 ? `${mods.join('+')}+${special}` : special
  }
  if (mods.length > 0 && event.key.length === 1 && (event.ctrlKey || event.metaKey || event.altKey)) {
    return `${mods.join('+')}+${event.key}`
  }
  return null
}

function formatActionLabel(action?: string | null): string {
  if (!action) return ''
  const labels: Record<string, string> = {
    browser_open: '打开页面',
    browser_click: '点击元素',
    browser_fill: '填写表单',
    browser_type: '输入文本',
    browser_key: '发送按键',
    browser_hover: '悬停元素',
    browser_select: '选择下拉项',
    browser_upload: '上传文件',
    browser_scroll: '滚动页面',
    browser_navigate: '页面导航',
    browser_resize: '调整视口',
    browser_evaluate: '执行脚本',
  }
  return labels[action] ?? action
}

export function WorkbenchBrowserPane({
  agentId,
  visible,
  onInsertContext,
  onQuickReply,
}: {
  agentId: string
  visible: boolean
  onInsertContext?: (text: string, files?: File[]) => void
  onQuickReply?: (text: string) => void
}) {
  const tauriInvoke = useMemo(() => getTauriInvoke(), [])
  const hasDesktopShell = Boolean(tauriInvoke)
  const agentKey = useMemo(() => normalizeBrowserAgentId(agentId), [agentId])
  const invokePanelBrowser = useCallback(
    (params: Record<string, unknown>) => {
      if (!tauriInvoke) return Promise.resolve(null)
      return tauriInvoke('desktop_panel_browser', {
        ...params,
        ...(agentKey !== DEFAULT_BROWSER_AGENT_ID ? { agentId: agentKey } : {}),
      })
    },
    [agentKey, tauriInvoke],
  )
  // Desktop (Tauri) defaults to crisp native child WebView;
  // Web clients use lossless server Chromium CDP streaming.
  const [preferNativeWebview, setPreferNativeWebview] = useState<boolean>(() => {
    if (!hasDesktopShell) return false
    try {
      const saved = localStorage.getItem(NATIVE_PREF_KEY)
      if (saved === '0' || saved === 'false') return false
    } catch {
      // Default to native WebView on Desktop when storage is unavailable.
    }
    return true
  })
  const toggleDesktopBrowserMode = useCallback(() => {
    setPreferNativeWebview((cur) => {
      const next = !cur
      try {
        localStorage.setItem(NATIVE_PREF_KEY, next ? '1' : '0')
      } catch {
        // Ignore storage errors.
      }
      return next
    })
  }, [])
  const inNativeMode = hasDesktopShell && preferNativeWebview
  const [nativeFallbackNotice, setNativeFallbackNotice] = useState('')
  const pendingManagedHandoffRef = useRef(false)
  // Native bridge gave up -> fall back to managed (CDP) mode for this session only,
  // preserving the user's persisted Desktop native preference across reloads/host switches.
  const fallbackToManagedMode = useCallback(() => {
    pendingManagedHandoffRef.current = true
    setPreferNativeWebview(false)
    setNativeFallbackNotice('原生视图桥接暂未就绪，已临时切换为托管模式')
  }, [])
  const [statusErrorExpanded, setStatusErrorExpanded] = useState(false)

  const initialNativeWorkspaceRef = useRef<ReturnType<
    typeof getWorkbenchNativeWorkspace<
      HistoryCursor,
      { loading: boolean; progress: number; canGoBack?: boolean; canGoForward?: boolean },
      { console: ConsoleLogEntry[]; network: NetworkLogEntry[] }
    >
  > | null>(null)
  if (initialNativeWorkspaceRef.current === null) {
    initialNativeWorkspaceRef.current = getWorkbenchNativeWorkspace(agentKey)
  }
  const initialNativeWorkspace = initialNativeWorkspaceRef.current

  const [addressDraft, setAddressDraft] = useState(
    () =>
      initialNativeWorkspace.tabs.find((tab) => tab.id === initialNativeWorkspace.activeId)?.url ??
      '',
  )
  const [addressFocused, setAddressFocused] = useState(false)
  const [pendingNewTab, setPendingNewTab] = useState(false)
  const [openMenu, setOpenMenu] = useState<'more' | null>(null)
  const toolbarRef = useRef<HTMLDivElement>(null)
  const addressInputRef = useRef<HTMLInputElement>(null)
  const stageRef = useRef<HTMLDivElement>(null)

  const [nativeTabs, setNativeTabs] = useState<NativeBrowserTab[]>(() => initialNativeWorkspace.tabs)
  const [activeNativeId, setActiveNativeId] = useState(() => initialNativeWorkspace.activeId)
  const [nativeHistory, setNativeHistory] = useState<Record<string, HistoryCursor>>(
    () => initialNativeWorkspace.history,
  )
  const [nativeLoadByTab, setNativeLoadByTab] = useState<
    Record<string, { loading: boolean; progress: number; canGoBack?: boolean; canGoForward?: boolean }>
  >(() => initialNativeWorkspace.loadByTab)
  const [nativeZoomByTab, setNativeZoomByTab] = useState<Record<string, number>>(
    () => initialNativeWorkspace.zoomByTab,
  )
  const [nativeNavSeq, setNativeNavSeq] = useState(0)
  const [nativeShowRetrySeq, setNativeShowRetrySeq] = useState(0)
  const [nativeError, setNativeError] = useState('')
  const [nativeTabsNotice, setNativeTabsNotice] = useState('')
  const [overlayOpen, setOverlayOpen] = useState(hasVisibleOverlay)
  const [overlayCause, setOverlayCause] = useState('')
  const overlaySinceRef = useRef(0)
  const nativeHostRef = useRef<HTMLDivElement>(null)
  const nudgeNativeStreamRef = useRef<(delayMs?: number, force?: boolean) => void>(() => {})
  const forceNavigateRef = useRef(false)
  const needsShowOnBoundsRef = useRef(false)
  const nativePlaceRafRef = useRef(0)
  const nativeBridgeWsRef = useRef<WebSocket | null>(null)
  const nativeSnapshotRef = useRef<{
    dataUrl: string
    width: number
    height: number
    logicalWidth: number
    logicalHeight: number
  } | null>(null)
  const [nativeLogsByTab, setNativeLogsByTab] = useState<
    Record<string, { console: ConsoleLogEntry[]; network: NetworkLogEntry[] }>
  >(() => initialNativeWorkspace.logsByTab)
  // #34: normalize a tab into the dormant (restorable) state — passive reclaim
  // reconciliation. Returns true when the tab actually flipped (for notices).
  const markNativeTabDormant = useCallback((tabId: string, fallbackUrl?: string) => {
    let flipped = false
    setNativeTabs((prev) => {
      const target = prev.find((tab) => tab.id === tabId)
      if (!target || target.dormant) return prev
      flipped = true
      const nextUrl = target.url || fallbackUrl?.trim() || ''
      return prev.map((tab) =>
        tab.id === tabId
          ? { ...tab, dormant: true, url: nextUrl, label: tabHostLabel(nextUrl, '') }
          : tab,
      )
    })
    return flipped
  }, [])

  // #34: remove a tab card AND its per-tab state (logs / history / load / zoom).
  // Used by the `user_close` broadcast so every surface holding the tab drops it.
  const dropNativeTabState = useCallback((tabId: string) => {
    setNativeLogsByTab((prev) => {
      if (!prev[tabId]) return prev
      const next = { ...prev }
      delete next[tabId]
      return next
    })
    setNativeHistory((prev) => {
      if (!prev[tabId]) return prev
      const next = { ...prev }
      delete next[tabId]
      return next
    })
    setNativeLoadByTab((prev) => {
      if (!prev[tabId]) return prev
      const next = { ...prev }
      delete next[tabId]
      return next
    })
    setNativeZoomByTab((prev) => {
      if (prev[tabId] === undefined) return prev
      const next = { ...prev }
      delete next[tabId]
      return next
    })
    setNativeTabs((prev) => {
      if (!prev.some((tab) => tab.id === tabId)) return prev
      if (prev.length <= 1) {
        setAddressDraft('')
        return [{ id: tabId, url: '', label: '标签 1' }]
      }
      const remaining = prev.filter((tab) => tab.id !== tabId)
      if (activeNativeIdRef.current === tabId) {
        setActiveNativeId(remaining[remaining.length - 1].id)
      }
      return remaining
    })
  }, [])
  const [scopedAgentKey, setScopedAgentKey] = useState(agentKey)
  const nativeTabsRef = useRef(nativeTabs)
  nativeTabsRef.current = nativeTabs
  const activeNativeIdRef = useRef(activeNativeId)
  activeNativeIdRef.current = activeNativeId
  const nativeHistoryRef = useRef(nativeHistory)
  nativeHistoryRef.current = nativeHistory
  const nativeLoadByTabRef = useRef(nativeLoadByTab)
  nativeLoadByTabRef.current = nativeLoadByTab
  const nativeZoomByTabRef = useRef(nativeZoomByTab)
  nativeZoomByTabRef.current = nativeZoomByTab
  const nativeLogsByTabRef = useRef(nativeLogsByTab)
  nativeLogsByTabRef.current = nativeLogsByTab
  const prevAgentKeyRef = useRef(agentKey)
  // #34: distinguishes "native mode just turned on" (force navigate) from a plain
  // tab switch or route remount (show only — never reload the page).
  const prevInNativeModeRef = useRef(inNativeMode)

  const [tabs, setTabs] = useState<BrowserTabSummary[]>([])
  const [activeTab, setActiveTab] = useState<BrowserTabSummary | null>(null)
  const [fallbackIframeUrl, setFallbackIframeUrl] = useState('')
  const [iframeReloadSeq, setIframeReloadSeq] = useState(0)
  const [cdpMessage, setCdpMessage] = useState('')
  const [streamStatus, setStreamStatus] = useState<'idle' | 'connecting' | 'live' | 'error'>('idle')
  const [viewportMode, setViewportMode] = useState<ViewportMode>('auto')
  const [viewport, setViewport] = useState<ViewportInfo>({ width: 1280, height: 800, dpr: 1 })
  const [opening, setOpening] = useState(false)

  const [control, setControl] = useState<ControlState>({
    mode: 'agent',
    owner: '',
    reason: '',
    active_action: null,
  })
  const [backend, setBackend] = useState<BackendState>({
    mode: 'managed',
    cdp_url: 'http://127.0.0.1:9322',
    connected: false,
  })
  const [externalCdpInput, setExternalCdpInput] = useState('http://127.0.0.1:9222')
  const [policyMode, setPolicyMode] = useState<PolicyMode>('auto')
  const [telemetry, setTelemetry] = useState<TelemetrySummary>({
    consoleErrors: 0,
    consoleWarnings: 0,
    consoleTotal: 0,
    networkFailed: 0,
    networkTotal: 0,
  })

  const [pickMode, setPickMode] = useState(false)
  const [hoveredElement, setHoveredElement] = useState<InspectedElement | null>(null)
  const [pickedElement, setPickedElement] = useState<InspectedElement | null>(null)
  const [latestAgentAction, setLatestAgentAction] = useState<BrowserAgentActionEvent | null>(null)
  const [agentActionTrail, setAgentActionTrail] = useState<BrowserAgentActionEvent[]>([])
  const [pendingApproval, setPendingApproval] = useState<BrowserAgentActionEvent | null>(null)
  const [resolvingApprovalId, setResolvingApprovalId] = useState<string | null>(null)
  const [recentUrls, setRecentUrls] = useState<RecentUrlEntry[]>(readRecentUrls)
  const [streamReconnectSeq, setStreamReconnectSeq] = useState(0)
  const [annotatingFrame, setAnnotatingFrame] = useState<{
    dataUrl: string
    width: number
    height: number
  } | null>(null)

  const [devtoolsTab, setDevtoolsTab] = useState<'console' | 'network' | null>(null)
  const [consoleLogs, setConsoleLogs] = useState<ConsoleLogEntry[]>([])
  const [networkLogs, setNetworkLogs] = useState<NetworkLogEntry[]>([])
  const [logsLoading, setLogsLoading] = useState(false)
  const [actionFeedback, setActionFeedback] = useState('')

  const canvasRef = useRef<HTMLCanvasElement>(null)
  const streamRef = useRef<WebSocket | null>(null)
  const streamRetryRef = useRef(0)
  const streamRetryTimerRef = useRef<number | null>(null)
  const hoverInspectTimerRef = useRef<number | null>(null)
  const hoverInspectInFlightRef = useRef(false)
  const frameCounterRef = useRef(0)
  const decodingFrameRef = useRef(false)
  const pendingFrameRef = useRef<ArrayBuffer | null>(null)
  const latestMoveRef = useRef<{ x: number; y: number; buttons: number } | null>(null)
  const moveRafRef = useRef(0)
  const wheelAccumRef = useRef<{ x: number; y: number; deltaX: number; deltaY: number } | null>(null)
  const wheelRafRef = useRef(0)
  const lastAutoResizeRef = useRef<string>('')
  const resizeTimerRef = useRef<number | null>(null)

  const recordRecentUrl = useCallback((url: string, title = '') => {
    const clean = url.trim()
    if (!clean || clean === 'about:blank' || clean.includes('/api/preview/fs/')) return
    setRecentUrls((prev) => {
      const label = tabHostLabel(clean, title)
      const next = [{ url: clean, label }, ...prev.filter((item) => item.url !== clean)].slice(0, 6)
      writeRecentUrls(next)
      return next
    })
  }, [])

  const activeNativeTab = useMemo(
    () => nativeTabs.find((tab) => tab.id === activeNativeId) ?? nativeTabs[0],
    [activeNativeId, nativeTabs],
  )
  const activeNativeUrl = activeNativeTab?.url ?? ''
  const activeNativeTabId = activeNativeTab?.id ?? 't1'

  useEffect(() => {
    setOpenMenu(null)
  }, [agentId, visible])

  // Persist native tabs/workspace across route switches and right-workbench collapse/expand.
  useEffect(() => {
    if (scopedAgentKey !== agentKey) return
    saveWorkbenchNativeWorkspace(agentKey, {
      tabs: nativeTabs,
      activeId: activeNativeId,
      history: nativeHistory,
      loadByTab: nativeLoadByTab,
      zoomByTab: nativeZoomByTab,
      logsByTab: nativeLogsByTab,
    })
  }, [
    activeNativeId,
    agentKey,
    nativeHistory,
    nativeLoadByTab,
    nativeLogsByTab,
    nativeTabs,
    nativeZoomByTab,
    scopedAgentKey,
  ])

  // Isolate native tabs, history, logs, zoom, and CDP view state cleanly per agent_id so
  // switching chats never mixes tabs or triggers one agent's URL inside another agent's WebView.
  useEffect(() => {
    const prevKey = prevAgentKeyRef.current
    if (prevKey === agentKey) return
    saveWorkbenchNativeWorkspace(prevKey, {
      tabs: nativeTabsRef.current,
      activeId: activeNativeIdRef.current,
      history: nativeHistoryRef.current,
      loadByTab: nativeLoadByTabRef.current,
      zoomByTab: nativeZoomByTabRef.current,
      logsByTab: nativeLogsByTabRef.current,
    })
    const restored = getWorkbenchNativeWorkspace<
      HistoryCursor,
      { loading: boolean; progress: number; canGoBack?: boolean; canGoForward?: boolean },
      { console: ConsoleLogEntry[]; network: NetworkLogEntry[] }
    >(agentKey)
    prevAgentKeyRef.current = agentKey
    nativeTabsRef.current = restored.tabs
    activeNativeIdRef.current = restored.activeId
    nativeHistoryRef.current = restored.history
    nativeLoadByTabRef.current = restored.loadByTab
    nativeZoomByTabRef.current = restored.zoomByTab
    nativeLogsByTabRef.current = restored.logsByTab
    setNativeTabs(restored.tabs)
    setActiveNativeId(restored.activeId)
    setNativeHistory(restored.history)
    setNativeLoadByTab(restored.loadByTab)
    setNativeZoomByTab(restored.zoomByTab)
    setNativeLogsByTab(restored.logsByTab)
    setPickMode(false)
    setPickedElement(null)
    setHoveredElement(null)
    setNativeError('')
    setCdpMessage('')
    setFallbackIframeUrl('')
    nativeSnapshotRef.current = null
    lastAutoResizeRef.current = ''
    setTabs([])
    setActiveTab(null)
    setConsoleLogs([])
    setNetworkLogs([])
    setTelemetry({
      consoleErrors: 0,
      consoleWarnings: 0,
      consoleTotal: 0,
      networkFailed: 0,
      networkTotal: 0,
    })
    setControl({
      mode: 'agent',
      owner: '',
      reason: '',
      active_action: null,
    })
    setPolicyMode('auto')
    setScopedAgentKey(agentKey)
    setNativeTabsNotice('')
    if (restored.tabs.find((t) => t.id === restored.activeId)?.url) {
      setNativeNavSeq((s) => s + 1)
    }
  }, [agentKey])

  useEffect(() => {
    if (!actionFeedback) return
    const timer = window.setTimeout(() => setActionFeedback(''), 2600)
    return () => window.clearTimeout(timer)
  }, [actionFeedback])

  // #34: the dormant-tab notice is dismissible and auto-expires; it never outlives its subject.
  useEffect(() => {
    if (!nativeTabsNotice) return
    const timer = window.setTimeout(() => setNativeTabsNotice(''), 6000)
    return () => window.clearTimeout(timer)
  }, [nativeTabsNotice])

  useEffect(() => {
    if (!openMenu) return
    const onPointerDown = (event: PointerEvent) => {
      if (!toolbarRef.current?.contains(event.target as Node)) {
        setOpenMenu(null)
      }
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setOpenMenu(null)
    }
    window.addEventListener('pointerdown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    return () => {
      window.removeEventListener('pointerdown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
    }
  }, [openMenu])

  useEffect(() => {
    if (!inNativeMode || !visible || typeof document === 'undefined') {
      setOverlayOpen(false)
      setOverlayCause('')
      return
    }
    const check = () => {
      const overlays = findVisibleOverlays()
      const open = overlays.length > 0
      setOverlayOpen(open)
      if (!open) {
        overlaySinceRef.current = 0
        setOverlayCause('')
        return
      }
      if (overlaySinceRef.current === 0) overlaySinceRef.current = Date.now()
      // Still collapsed after N seconds: surface WHICH element keeps it collapsed so a
      // misjudgement is easy to trace instead of leaving a blank pane with no information.
      if (Date.now() - overlaySinceRef.current >= OVERLAY_STUCK_MS) {
        const cause = overlays.map(describeOverlayElement).join('、')
        setOverlayCause((cur) => (cur === cause ? cur : cause))
      } else {
        setOverlayCause('')
      }
    }
    let rafId = 0
    const scheduleCheck = () => {
      if (rafId !== 0) return
      rafId = window.requestAnimationFrame(() => {
        rafId = 0
        check()
      })
    }
    check()
    const observer = new MutationObserver(scheduleCheck)
    observer.observe(document.body, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ['data-state', 'data-native-overlay'],
    })
    // Safety net: visibility flips driven by class/style (or a hidden ancestor) are not matched by
    // the attribute filter above, so poll at low frequency so the view always comes back.
    const pollTimer = window.setInterval(check, OVERLAY_POLL_MS)
    return () => {
      if (rafId !== 0) window.cancelAnimationFrame(rafId)
      observer.disconnect()
      window.clearInterval(pollTimer)
    }
  }, [inNativeMode, visible])

  // Switching (back) to "原生" must remount the WebView AND re-navigate: the Rust `show` action
  // only reveals an existing view without navigating, so force one `navigate` through the
  // existing forceNavigateRef / nativeNavSeq path. Activating a #34 dormant tab forces the
  // same rebuild (its view was reclaimed); a plain tab switch must NOT reload the page.
  useEffect(() => {
    const wasNative = prevInNativeModeRef.current
    prevInNativeModeRef.current = inNativeMode
    if (!inNativeMode) return
    const curTab = nativeTabsRef.current.find((tab) => tab.id === activeNativeIdRef.current)
    const curUrl = curTab?.url ?? ''
    if (!curUrl) return
    if (!wasNative || curTab?.dormant) {
      forceNavigateRef.current = true
      setNativeNavSeq((seq) => seq + 1)
    }
  }, [inNativeMode, activeNativeId])

  const shouldShowNative =
    inNativeMode &&
    scopedAgentKey === agentKey &&
    visible &&
    Boolean(activeNativeUrl) &&
    !overlayOpen &&
    !openMenu &&
    !annotatingFrame

  const measureNativeBounds = useCallback(() => {
    const node = nativeHostRef.current
    if (!node) return null
    const rect = node.getBoundingClientRect()
    if (rect.width < 20 || rect.height < 20) return null
    return {
      x: Math.round(rect.left),
      y: Math.round(rect.top),
      width: Math.round(rect.width),
      height: Math.round(rect.height),
      viewportWidth: window.innerWidth,
      viewportHeight: window.innerHeight,
    }
  }, [])

  useEffect(() => {
    if (!tauriInvoke) return
    if (!shouldShowNative) {
      needsShowOnBoundsRef.current = false
      void invokePanelBrowser({ action: 'hide' }).catch(() => {})
      return
    }
    let cancelled = false
    const frame = requestAnimationFrame(() => {
      if (cancelled) return
      const bounds = measureNativeBounds()
      if (!bounds) {
        needsShowOnBoundsRef.current = true
        return
      }
      needsShowOnBoundsRef.current = false
      const action = forceNavigateRef.current ? 'navigate' : 'show'
      forceNavigateRef.current = false
      void invokePanelBrowser({
        action,
        tabId: activeNativeTabId,
        url: activeNativeUrl,
        bounds,
      })
        .then((result: unknown) => {
          if (cancelled) return
          if (isPanelActionFailure(result)) {
            // #34 reconciliation backstop: the view was really reclaimed -> the card
            // becomes dormant (click to restore) instead of a dead card with a raw
            // error banner the user cannot act on.
            if (result.code === 'tab_gone') {
              markNativeTabDormant(activeNativeTabId, activeNativeUrl)
              setNativeTabsNotice('标签页视图已被回收，点击标签即可恢复')
              setNativeError('')
            } else {
              setNativeError(panelFailureHint(result, '原生浏览器视图打开失败'))
            }
            return
          }
          // The view is alive again (recreated transparently): clear the dormant marker.
          if ((result as { recreated?: unknown } | null)?.recreated === true) {
            setNativeTabs((prev) =>
              prev.map((tab) =>
                tab.id === activeNativeTabId ? { ...tab, dormant: undefined } : tab,
              ),
            )
          }
          setNativeError('')
        })
        .catch((error: unknown) => {
          if (!cancelled) {
            setNativeError(typeof error === 'string' ? error : '原生浏览器视图打开失败')
          }
        })
    })
    return () => {
      cancelled = true
      cancelAnimationFrame(frame)
    }
  }, [
    activeNativeTabId,
    activeNativeUrl,
    invokePanelBrowser,
    markNativeTabDormant,
    measureNativeBounds,
    nativeNavSeq,
    nativeShowRetrySeq,
    shouldShowNative,
    tauriInvoke,
  ])

  useEffect(() => {
    if (!tauriInvoke || !shouldShowNative) return
    const node = nativeHostRef.current
    if (!node) return

    const syncPlacement = () => {
      cancelAnimationFrame(nativePlaceRafRef.current)
      nativePlaceRafRef.current = requestAnimationFrame(() => {
        const bounds = measureNativeBounds()
        if (!bounds) return
        if (needsShowOnBoundsRef.current) {
          needsShowOnBoundsRef.current = false
          setNativeShowRetrySeq((n) => n + 1)
          return
        }
        void invokePanelBrowser({
          action: 'place',
          tabId: activeNativeTabId,
          bounds,
        }).catch(() => {})
      })
    }

    const resizeObserver = new ResizeObserver(syncPlacement)
    resizeObserver.observe(node)
    window.addEventListener('resize', syncPlacement)
    return () => {
      cancelAnimationFrame(nativePlaceRafRef.current)
      resizeObserver.disconnect()
      window.removeEventListener('resize', syncPlacement)
    }
  }, [activeNativeTabId, invokePanelBrowser, measureNativeBounds, shouldShowNative, tauriInvoke])

  useEffect(() => {
    if (!tauriInvoke) return
    return () => {
      needsShowOnBoundsRef.current = false
      void tauriInvoke('desktop_panel_browser', { action: 'hide' }).catch(() => {})
    }
  }, [tauriInvoke])

  // Keep Desktop native WebView tab URLs, picked elements, Console/Network logs, and Agent results synced.
  useEffect(() => {
    if (!inNativeMode || typeof window === 'undefined') return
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
    const unlisteners: Array<() => void> = []
    let cancelled = false

    const register = (promise: Promise<() => void>) => {
      void promise
        .then((fn) => {
          if (cancelled) fn()
          else unlisteners.push(fn)
        })
        .catch(() => {})
    }

    register(
      listen<{
        agentId?: string
        tabId?: string
        url?: string
        title?: string
        canGoBack?: boolean
        canGoForward?: boolean
      }>('panel-browser:navigated', (ev) => {
        if (normalizeBrowserAgentId(ev.payload?.agentId) !== agentKey) return
        const tabId = ev.payload?.tabId
        const url = ev.payload?.url
        const title = ev.payload?.title ?? ''
        if (!tabId || !tabId.startsWith('t') || !url) return
        setNativeTabs((prev) =>
          prev.map((tab) =>
            tab.id === tabId
              ? { ...tab, url, label: tabHostLabel(url, title || (tab.url === url ? tab.label : '')) }
              : tab,
          ),
        )
        setNativeHistory((prev) => ({
          ...prev,
          [tabId]: pushHistoryEntry(prev[tabId], url),
        }))
        if (typeof ev.payload?.canGoBack === 'boolean' || typeof ev.payload?.canGoForward === 'boolean') {
          setNativeLoadByTab((prev) => {
            const cur = prev[tabId] ?? { loading: false, progress: 1 }
            return {
              ...prev,
              [tabId]: {
                ...cur,
                ...(typeof ev.payload?.canGoBack === 'boolean' ? { canGoBack: ev.payload.canGoBack } : {}),
                ...(typeof ev.payload?.canGoForward === 'boolean'
                  ? { canGoForward: ev.payload.canGoForward }
                  : {}),
              },
            }
          })
        }
        recordRecentUrl(url, title)
        nudgeNativeStreamRef.current(180, true)
      }),
    )

    register(
      listen<{
        agentId?: string
        tabId?: string
        loading?: boolean
        progress?: number
        canGoBack?: boolean
        canGoForward?: boolean
        error?: string
      }>('panel-browser:load', (ev) => {
        if (normalizeBrowserAgentId(ev.payload?.agentId) !== agentKey) return
        const tabId = ev.payload?.tabId
        if (!tabId || !tabId.startsWith('t')) return
        const loading = ev.payload?.loading === true
        const progress = typeof ev.payload?.progress === 'number' ? ev.payload.progress : loading ? 0.25 : 1
        setNativeLoadByTab((prev) => {
          const cur = prev[tabId] ?? { loading: false, progress: 0 }
          return {
            ...prev,
            [tabId]: {
              loading,
              progress,
              canGoBack:
                typeof ev.payload?.canGoBack === 'boolean' ? ev.payload.canGoBack : cur.canGoBack,
              canGoForward:
                typeof ev.payload?.canGoForward === 'boolean'
                  ? ev.payload.canGoForward
                  : cur.canGoForward,
            },
          }
        })
        if (tabId === activeNativeIdRef.current) {
          if (ev.payload?.error) {
            setNativeError(ev.payload.error)
          } else if (loading) {
            setNativeError('')
          }
        }
      }),
    )

    register(
      listen<{ agentId?: string; tabId?: string; url?: string; title?: string }>(
        'panel-browser:new_tab',
        (ev) => {
          if (normalizeBrowserAgentId(ev.payload?.agentId) !== agentKey) return
          const srcTab = ev.payload?.tabId
          if (srcTab && !srcTab.startsWith('t')) return
          const url = ev.payload?.url?.trim()
          if (!url) return
          forceNavigateRef.current = true
          setNativeError('')
          setPickMode(false)
          setPickedElement(null)
          nativeSnapshotRef.current = null
          setAddressDraft(url)

          const prev = nativeTabsRef.current
          const existing = prev.find((t) => t.url === url)
          let targetTabId = activeNativeIdRef.current
          let nextTabs = prev
          if (existing) {
            targetTabId = existing.id
          } else {
            const empty = prev.find((t) => !t.url)
            if (empty) {
              targetTabId = empty.id
              nextTabs = prev.map((t) =>
                t.id === empty.id ? { ...t, url, label: tabHostLabel(url, '') } : t,
              )
            } else if (prev.length < MAX_NATIVE_TABS) {
              const added = nextNativeTab(prev)
              added.url = url
              added.label = tabHostLabel(url, '')
              targetTabId = added.id
              nextTabs = [...prev, added]
            } else {
              const curId = activeNativeIdRef.current
              targetTabId = curId
              nextTabs = prev.map((t) =>
                t.id === curId ? { ...t, url, label: tabHostLabel(url, '') } : t,
              )
            }
          }
          nativeTabsRef.current = nextTabs
          setNativeTabs(nextTabs)
          setActiveNativeId(targetTabId)
          setNativeHistory((hist) => ({
            ...hist,
            [targetTabId]: pushHistoryEntry(hist[targetTabId], url),
          }))
          recordRecentUrl(url)
          setNativeNavSeq((s) => s + 1)
        },
      ),
    )

    register(
      listen<{ agentId?: string; tabId?: string; type?: string; payload?: Record<string, unknown> }>(
        'panel-browser:bridge',
        (ev) => {
          if (normalizeBrowserAgentId(ev.payload?.agentId) !== agentKey) return
          const kind = ev.payload?.type
          const data = ev.payload?.payload
          if (!kind || !data) return
          if (kind === 'picked' && data.element && typeof data.element === 'object') {
            const el = data.element as InspectedElement
            const hostRect = nativeHostRef.current?.getBoundingClientRect()
            const logicalW = hostRect && hostRect.width > 0 ? hostRect.width : 0
            const logicalH = hostRect && hostRect.height > 0 ? hostRect.height : 0
            setPickMode(false)
            setPickedElement(el)
            // Capture crisp native snapshot immediately with its exact logical viewport dimensions
            // BEFORE the picked-element footer bar resizes nativeHostRef!
            if (tauriInvoke) {
              void invokePanelBrowser({
                action: 'snapshot',
                tabId: ev.payload?.tabId || activeNativeIdRef.current,
              })
                .then((snap) => {
                  const s = snap as { dataUrl?: string; width?: number; height?: number } | null
                  if (s?.dataUrl && s.width && s.height) {
                    nativeSnapshotRef.current = {
                      dataUrl: s.dataUrl,
                      width: s.width,
                      height: s.height,
                      logicalWidth: logicalW || s.width,
                      logicalHeight: logicalH || s.height,
                    }
                  }
                })
                .catch(() => {})
            }
          } else if (kind === 'pick_exit') {
            setPickMode(false)
          } else if (kind === 'console' && data.entry && typeof data.entry === 'object') {
            const entry = data.entry as ConsoleLogEntry
            const tabKey = ev.payload?.tabId || activeNativeIdRef.current
            setNativeLogsByTab((prev) => {
              const cur = prev[tabKey] ?? { console: [], network: [] }
              return {
                ...prev,
                [tabKey]: { ...cur, console: [...cur.console.slice(-199), entry] },
              }
            })
          } else if (kind === 'network' && data.entry && typeof data.entry === 'object') {
            const entry = data.entry as NetworkLogEntry
            const tabKey = ev.payload?.tabId || activeNativeIdRef.current
            setNativeLogsByTab((prev) => {
              const cur = prev[tabKey] ?? { console: [], network: [] }
              return {
                ...prev,
                [tabKey]: { ...cur, network: [...cur.network.slice(-199), entry] },
              }
            })
          } else if (kind === 'action_result') {
            const ws = nativeBridgeWsRef.current
            if (ws && ws.readyState === WebSocket.OPEN) {
              ws.send(
                JSON.stringify({
                  type: 'result',
                  req_id: String(data.reqId ?? ''),
                  ok: data.ok === true,
                  result: data.result ?? {},
                  error: typeof data.error === 'string' ? data.error : undefined,
                }),
              )
            }
            nudgeNativeStreamRef.current(90, true)
          }
        },
      ),
    )

    // #34 passive lifecycle reconciliation: every real tab close (alive-cap eviction /
    // idle reclaim / user close) is broadcast, so the tab strip mirrors the backend
    // instead of silently drifting into dead cards.
    register(
      listen<{
        agentId?: string
        tabId?: string
        label?: string
        url?: string
        reason?: string
      }>('panel-browser:tab_closed', (ev) => {
        if (normalizeBrowserAgentId(ev.payload?.agentId) !== agentKey) return
        const tabId = ev.payload?.tabId
        if (!tabId || !tabId.startsWith('t')) return
        const reason = ev.payload?.reason ?? ''
        const closedUrl = ev.payload?.url?.trim() ?? ''
        if (reason === 'user_close') {
          // The user asked for it: drop the card (and its per-tab state) everywhere.
          dropNativeTabState(tabId)
          return
        }
        if (!NATIVE_TAB_CLOSED_REASONS.includes(reason as never)) return
        // Passive close: keep the card + URL/history as a restorable dormant tab and
        // surface a dismissible notice — never a silent drift nor a dead error card.
        setNativeTabs((prev) => {
          if (!prev.some((tab) => tab.id === tabId)) return prev
          return prev.map((tab) => {
            if (tab.id !== tabId) return tab
            // Prefer the URL we already track (the page may have navigated further
            // than the backend's last-known); fall back to the broadcast payload.
            const nextUrl = tab.url || closedUrl
            return { ...tab, dormant: true, url: nextUrl, label: tabHostLabel(nextUrl, '') }
          })
        })
        if (tabId === activeNativeIdRef.current) {
          nativeSnapshotRef.current = null
        }
        setNativeTabsNotice(
          reason === 'evicted_over_limit'
            ? `已达 ${MAX_ALIVE_NATIVE_TABS} 个活跃标签上限，最早未使用的标签已转入休眠`
            : '隐藏标签长时间未使用已转入休眠，点击标签即可恢复',
        )
        nudgeNativeStreamRef.current(180, true)
      }),
    )

    return () => {
      cancelled = true
      for (const fn of unlisteners) fn()
    }
  }, [
    agentKey,
    dropNativeTabState,
    inNativeMode,
    invokePanelBrowser,
    recordRecentUrl,
    tauriInvoke,
  ])

  // Bidirectional Native WebView Bridge WS so Agent `browser_control` drives & visually highlights
  // actions directly inside this agent's isolated Desktop Native WebView.
  useEffect(() => {
    if (!inNativeMode || !tauriInvoke || scopedAgentKey !== agentKey) return
    let disposed = false
    let reconnectTimer: number | null = null
    // Consecutive failed attempts since the last successful open (see fallbackToManagedMode).
    let attempts = 0
    let failSince = 0
    let hasEverOpened = false
    // Live frame streaming to remote viewers (Android / Web `/api/browser/stream`) on demand.
    let streamActive = false
    let streamTimer: number | null = null
    let streamCapturing = false
    let lastFrameFingerprint = ''
    let lastViewportKey = ''
    let streamCanvas: HTMLCanvasElement | null = null

    const clearStreamTimer = () => {
      if (streamTimer !== null) {
        window.clearTimeout(streamTimer)
        streamTimer = null
      }
    }

    const scheduleNativeFrame = (delayMs: number) => {
      clearStreamTimer()
      if (disposed || !streamActive) return
      streamTimer = window.setTimeout(() => {
        streamTimer = null
        void captureAndPushNativeFrame()
      }, delayMs)
    }

    const captureAndPushNativeFrame = async () => {
      if (disposed || !streamActive || streamCapturing) return
      const ws = nativeBridgeWsRef.current
      if (!ws || ws.readyState !== WebSocket.OPEN) return
      const tabId = activeNativeIdRef.current
      const activeTab = nativeTabsRef.current.find((t) => t.id === tabId)
      if (!activeTab?.url) {
        scheduleNativeFrame(500)
        return
      }
      streamCapturing = true
      try {
        const snap = (await invokePanelBrowser({
          action: 'snapshot',
          tabId,
        })) as {
          dataUrl?: string
          width?: number
          height?: number
          cssWidth?: number
          cssHeight?: number
          dpr?: number
        } | null
        if (disposed || !streamActive || ws.readyState !== WebSocket.OPEN) return
        if (snap?.dataUrl) {
          const hostRect = nativeHostRef.current?.getBoundingClientRect()
          const vpW = Math.round(snap.cssWidth || hostRect?.width || snap.width || 0)
          const vpH = Math.round(snap.cssHeight || hostRect?.height || snap.height || 0)
          const vpDpr = Number(snap.dpr || window.devicePixelRatio || 1)
          if (vpW > 0 && vpH > 0) {
            const vpKey = `${tabId}:${vpW}x${vpH}@${vpDpr.toFixed(2)}`
            if (vpKey !== lastViewportKey) {
              lastViewportKey = vpKey
              ws.send(
                JSON.stringify({
                  type: 'viewport',
                  width: vpW,
                  height: vpH,
                  dpr: vpDpr,
                  target: tabId,
                }),
              )
            }
          }
          const raw = snap.dataUrl
          const mid = Math.floor(raw.length / 2)
          const fingerprint = `${tabId}:${raw.length}:${raw.slice(0, 64)}:${raw.slice(mid, mid + 64)}:${raw.slice(-64)}`
          if (fingerprint !== lastFrameFingerprint) {
            if (!streamCanvas) streamCanvas = document.createElement('canvas')
            const encoded = await encodeNativeSnapshotFrame(raw, streamCanvas)
            if (
              !disposed &&
              streamActive &&
              ws.readyState === WebSocket.OPEN &&
              encoded &&
              encoded.byteLength > 0
            ) {
              ws.send(encoded)
              lastFrameFingerprint = fingerprint
            }
          }
        }
      } catch {
        // Ignore transient capture errors while webview is hidden or navigating.
      } finally {
        streamCapturing = false
        if (!disposed && streamActive) {
          scheduleNativeFrame(NATIVE_STREAM_INTERVAL_MS)
        }
      }
    }

    nudgeNativeStreamRef.current = (delayMs = 120, force = false) => {
      if (force) lastFrameFingerprint = ''
      if (streamActive) scheduleNativeFrame(delayMs)
    }

    const pushStateSnapshot = (ws: WebSocket) => {
      if (ws.readyState !== WebSocket.OPEN) return
      const curTabs = nativeTabsRef.current
        .filter((t) => Boolean(t.url))
        .map((t) => ({
          id: t.id,
          url: t.url,
          title: t.label,
          active: t.id === activeNativeIdRef.current,
        }))
      const curActive = curTabs.find((t) => t.active) ?? null
      ws.send(
        JSON.stringify({
          type: 'state',
          tabs: curTabs,
          active: curActive,
        }),
      )
    }

    const connect = () => {
      if (disposed) return
      attempts += 1
      const ws = new WebSocket(browserWsUrl('/api/browser/native-bridge', agentKey))
      nativeBridgeWsRef.current = ws
      ws.onopen = () => {
        if (disposed) return
        attempts = 0
        failSince = 0
        hasEverOpened = true
        pushStateSnapshot(ws)
      }
      ws.onmessage = (event) => {
        if (disposed || typeof event.data !== 'string') return
        try {
          const msg = JSON.parse(event.data) as {
            type?: string
            active?: boolean
            control?: ControlState
            policy?: { mode?: PolicyMode }
            req_id?: string
            action?: string
            params?: Record<string, unknown>
          }
          if (msg.type === 'control' && msg.control) {
            setControl(msg.control)
          } else if (msg.type === 'policy' && msg.policy?.mode) {
            setPolicyMode(msg.policy.mode)
          } else if (msg.type === 'stream_control') {
            const nextActive = msg.active === true
            streamActive = nextActive
            if (nextActive) {
              lastFrameFingerprint = ''
              lastViewportKey = ''
              scheduleNativeFrame(30)
            } else {
              clearStreamTimer()
            }
          } else if (msg.type === 'exec' && msg.req_id && msg.action) {
            const reqId = msg.req_id
            const act = msg.action
            const params = msg.params ?? {}
            const reply = (ok: boolean, result: unknown = {}, error?: string) => {
              if (ws.readyState === WebSocket.OPEN) {
                ws.send(JSON.stringify({ type: 'result', req_id: reqId, ok, result, error }))
              }
            }
            if (act === 'open') {
              const raw = String(params.url ?? params.path ?? '')
              const resolved = resolveNativeBrowserUrl(raw)
              if (!resolved) {
                reply(false, {}, 'invalid URL for native browser')
                return
              }
              forceNavigateRef.current = true
              setNativeError('')
              setAddressDraft(resolved)
              const openNew = params.new_tab === true
              setNativeTabs((prev) => {
                const existing = prev.find((t) => t.url === resolved)
                if (existing) {
                  setActiveNativeId(existing.id)
                  return prev
                }
                const empty = prev.find((t) => !t.url)
                if (empty) {
                  setActiveNativeId(empty.id)
                  return prev.map((t) =>
                    t.id === empty.id ? { ...t, url: resolved, label: tabHostLabel(resolved, '') } : t,
                  )
                }
                if (openNew && prev.length < MAX_NATIVE_TABS) {
                  const added = nextNativeTab(prev)
                  added.url = resolved
                  added.label = tabHostLabel(resolved, '')
                  setActiveNativeId(added.id)
                  return [...prev, added]
                }
                const curId = activeNativeIdRef.current
                return prev.map((t) =>
                  t.id === curId ? { ...t, url: resolved, label: tabHostLabel(resolved, '') } : t,
                )
              })
              setNativeNavSeq((s) => s + 1)
              reply(true, { ok: true, url: resolved, tab_id: activeNativeIdRef.current })
              nudgeNativeStreamRef.current(220, true)
            } else if (act === 'navigate') {
              const nav = String(params.nav_action ?? 'reload')
              if (nav === 'back' || nav === 'forward' || nav === 'reload') {
                void invokePanelBrowser({
                  action: nav,
                  tabId: activeNativeIdRef.current,
                })
                  .then((result: unknown) => {
                    if (isPanelActionFailure(result)) {
                      const hint = panelFailureHint(result)
                      setNativeError(hint)
                      reply(false, {}, hint)
                      return
                    }
                    reply(true, { ok: true, nav_action: nav })
                    nudgeNativeStreamRef.current(220, true)
                  })
                  .catch((err: unknown) => reply(false, {}, String(err)))
              } else {
                reply(false, {}, `unsupported navigate action: ${nav}`)
              }
            } else if (act === 'clear_logs') {
              const curTab = activeNativeIdRef.current
              setNativeLogsByTab((prev) => ({
                ...prev,
                [curTab]: { console: [], network: [] },
              }))
              reply(true, { ok: true })
            } else if (act === 'screenshot') {
              const targetTab = String(params.tab_id ?? '') || activeNativeIdRef.current
              void invokePanelBrowser({
                action: 'snapshot',
                tabId: targetTab,
              })
                .then((snap) => reply(true, snap ?? {}))
                .catch((err: unknown) =>
                  reply(false, {}, typeof err === 'string' ? err : '截取原生视图失败'),
                )
            } else if (act === 'switch_tab') {
              const tid = String(params.tab_id ?? '').trim()
              const matched = nativeTabsRef.current.find((t) => t.id === tid)
              if (!matched) {
                reply(false, {}, `未找到原生标签页: ${tid}`)
              } else {
                setPickMode(false)
                setPickedElement(null)
                setActiveNativeId(matched.id)
                reply(true, { ok: true, tab_id: matched.id, url: matched.url })
                nudgeNativeStreamRef.current(140, true)
              }
            } else if (act === 'close_tab') {
              const tid = String(params.tab_id ?? '').trim() || activeNativeIdRef.current
              const dropTabUi = () => {
                setPickMode(false)
                setPickedElement(null)
                nativeSnapshotRef.current = null
                setNativeLogsByTab((prev) => {
                  if (!prev[tid]) return prev
                  const next = { ...prev }
                  delete next[tid]
                  return next
                })
                setNativeHistory((prev) => {
                  if (!prev[tid]) return prev
                  const next = { ...prev }
                  delete next[tid]
                  return next
                })
                setNativeTabs((prev) => {
                  if (prev.length <= 1) {
                    setAddressDraft('')
                    return [{ id: tid, url: '', label: '标签 1' }]
                  }
                  const remaining = prev.filter((tab) => tab.id !== tid)
                  if (activeNativeIdRef.current === tid && remaining.length > 0) {
                    setActiveNativeId(remaining[remaining.length - 1].id)
                  }
                  return remaining
                })
              }
              // Only drop the UI tab once the backend confirms the native view is really
              // closed (or already gone); otherwise report the failure instead of pretending.
              void invokePanelBrowser({ action: 'close', tabId: tid })
                .then((result: unknown) => {
                  if (isPanelActionFailure(result) && result.code !== 'tab_gone') {
                    const hint = panelFailureHint(result, '关闭标签页失败，请重试')
                    setNativeError(hint)
                    reply(false, {}, hint)
                    return
                  }
                  dropTabUi()
                  reply(true, { ok: true, closed: tid })
                })
                .catch((err: unknown) => {
                  const hint = typeof err === 'string' ? err : '关闭标签页失败，请重试'
                  setNativeError(hint)
                  reply(false, {}, hint)
                })
            } else {
              void invokePanelBrowser({
                action: 'agent_action',
                tabId: activeNativeIdRef.current,
                reqId,
                agentAction: act,
                payload: params,
              }).catch((err: unknown) => {
                reply(false, {}, typeof err === 'string' ? err : '原生视图执行动作失败')
              })
            }
          }
        } catch {
          // Ignore malformed bridge frames.
        }
      }
      ws.onclose = () => {
        if (nativeBridgeWsRef.current === ws) nativeBridgeWsRef.current = null
        streamActive = false
        clearStreamTimer()
        if (disposed) return
        if (failSince === 0) failSince = Date.now()
        // Only fall back to managed (CDP) mode if initial bridge handshake never succeeded.
        // Once opened, transient remote/Mesh drops silently reconnect with capped backoff so
        // Desktop keeps 60fps native WebView rendering.
        if (
          !hasEverOpened &&
          (attempts >= NATIVE_BRIDGE_MAX_ATTEMPTS ||
            Date.now() - failSince >= NATIVE_BRIDGE_GIVE_UP_MS)
        ) {
          fallbackToManagedMode()
          return
        }
        const delay = hasEverOpened ? computeCdpStreamReconnectDelayMs(attempts) : 2000
        reconnectTimer = window.setTimeout(connect, delay)
      }
    }

    const handleOnline = () => {
      if (disposed) return
      const cur = nativeBridgeWsRef.current
      if (!cur || cur.readyState === WebSocket.CLOSED) {
        if (reconnectTimer !== null) {
          window.clearTimeout(reconnectTimer)
          reconnectTimer = null
        }
        attempts = 0
        connect()
      }
    }
    window.addEventListener('online', handleOnline)

    connect()
    return () => {
      disposed = true
      window.removeEventListener('online', handleOnline)
      streamActive = false
      clearStreamTimer()
      nudgeNativeStreamRef.current = () => {}
      if (reconnectTimer !== null) window.clearTimeout(reconnectTimer)
      const ws = nativeBridgeWsRef.current
      nativeBridgeWsRef.current = null
      if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) {
        ws.close()
      }
    }
  }, [agentKey, fallbackToManagedMode, inNativeMode, invokePanelBrowser, scopedAgentKey, tauriInvoke])

  // Derive per-tab native Console/Network logs & telemetry cleanly so switching tabs isolates logs.
  useEffect(() => {
    if (!inNativeMode) return
    const bucket = nativeLogsByTab[activeNativeTabId] ?? { console: [], network: [] }
    setConsoleLogs(bucket.console)
    setNetworkLogs(bucket.network)
    const consoleErrors = bucket.console.filter(
      (c) => c.level === 'error' || c.level === 'exception',
    ).length
    const consoleWarnings = bucket.console.filter(
      (c) => c.level === 'warning' || c.level === 'warn',
    ).length
    const networkFailed = bucket.network.filter((n) => n.failed).length
    const nextSummary: TelemetrySummary = {
      consoleErrors,
      consoleWarnings,
      consoleTotal: bucket.console.length,
      networkFailed,
      networkTotal: bucket.network.length,
    }
    setTelemetry(nextSummary)

    const ws = nativeBridgeWsRef.current
    if (!ws || ws.readyState !== WebSocket.OPEN) return
    const curTabs = nativeTabs
      .filter((t) => Boolean(t.url))
      .map((t) => {
        const b = nativeLogsByTab[t.id]
        const errs = b
          ? b.console.filter((c) => c.level === 'error' || c.level === 'exception').length
          : 0
        const fails = b ? b.network.filter((n) => n.failed).length : 0
        return {
          id: t.id,
          url: t.url,
          title: t.label,
          active: t.id === activeNativeTabId,
          consoleErrors: errs,
          networkFailed: fails,
        }
      })
    const curActive = curTabs.find((t) => t.active) ?? null
    ws.send(
      JSON.stringify({
        type: 'state',
        tabs: curTabs,
        active: curActive,
        console: bucket.console.slice(-80),
        network: bucket.network.slice(-80),
        summary: nextSummary,
      }),
    )
  }, [activeNativeTabId, inNativeMode, nativeLogsByTab, nativeTabs])

  const fetchCdpState = useCallback(async () => {
    if (inNativeMode) return
    try {
      const response = await fetch(browserApiUrl('/api/browser/state', agentKey), {
        cache: 'no-store',
      })
      const body = (await response.json().catch(() => null)) as {
        tabs?: unknown
        active?: unknown
        control?: ControlState
        backend?: BackendState
        policy?: { mode?: PolicyMode }
        telemetry?: TelemetrySummary
      } | null
      if (!response.ok || !body) {
        setTabs([])
        setActiveTab(null)
        return
      }
      if (body.control) setControl(body.control)
      if (body.backend) {
        setBackend(body.backend)
        if (body.backend.mode === 'external' && body.backend.cdp_url) {
          setExternalCdpInput(body.backend.cdp_url)
        }
      }
      if (body.policy?.mode) setPolicyMode(body.policy.mode)
      if (body.telemetry) setTelemetry(body.telemetry)

      const nextTabs: BrowserTabSummary[] = Array.isArray(body.tabs)
        ? body.tabs.flatMap((row) => {
            if (!row || typeof row !== 'object') return []
            const item = row as Record<string, unknown>
            const url = String(item.url ?? '')
            if (!url || url === 'about:blank') return []
            return [
              {
                id: String(item.id ?? ''),
                url,
                title: String(item.title ?? ''),
                active: item.active === true,
                consoleErrors: Number(item.consoleErrors ?? 0),
                networkFailed: Number(item.networkFailed ?? 0),
              },
            ]
          })
        : []
      const rawActive =
        nextTabs.find((tab) => tab.active) ??
        (body.active && typeof body.active === 'object'
          ? {
              id: String((body.active as Record<string, unknown>).id ?? ''),
              url: String((body.active as Record<string, unknown>).url ?? ''),
              title: String((body.active as Record<string, unknown>).title ?? ''),
              active: true,
            }
          : null)
      const cleanActive =
        rawActive && rawActive.url && rawActive.url !== 'about:blank' ? rawActive : null
      setTabs(nextTabs)
      setActiveTab(cleanActive)
    } catch {
      setTabs([])
      setActiveTab(null)
    }
  }, [agentKey, inNativeMode])

  const fetchDevtoolsLogs = useCallback(
    async (clear = false) => {
      if (inNativeMode) return
      setLogsLoading(true)
      try {
        const params = new URLSearchParams()
        params.set('agent_id', agentKey)
        if (activeTab?.id) params.set('tab_id', activeTab.id)
        if (clear) params.set('clear', 'true')
        const qs = params.toString()
        const response = await fetch(apiUrl(`/api/browser/logs${qs ? `?${qs}` : ''}`), {
          cache: 'no-store',
        })
        const body = (await response.json().catch(() => null)) as {
          console?: ConsoleLogEntry[]
          network?: NetworkLogEntry[]
          summary?: TelemetrySummary
        } | null
        if (response.ok && body) {
          setConsoleLogs(Array.isArray(body.console) ? body.console : [])
          setNetworkLogs(Array.isArray(body.network) ? body.network : [])
          if (body.summary) setTelemetry(body.summary)
        }
      } catch {
        // Ignore transient fetch errors.
      } finally {
        setLogsLoading(false)
      }
    },
    [activeTab?.id, agentKey, inNativeMode],
  )

  useEffect(() => {
    if (inNativeMode || !visible) return
    void fetchCdpState()
  }, [fetchCdpState, inNativeMode, visible])

  // Immediately sync whenever this Agent opens a page via `workbench_browser` or `browser_control`.
  useEffect(() => {
    const timers: number[] = []
    const onAgentOpen = (event: Event) => {
      const detail = (
        event as CustomEvent<{
          agentId?: string
          url?: string
          display_url?: string
          title?: string
        }>
      ).detail
      if (detail?.agentId && normalizeBrowserAgentId(detail.agentId) !== agentKey) {
        return
      }
      if (inNativeMode) {
        const raw = detail?.url || detail?.display_url || ''
        const resolved = resolveNativeBrowserUrl(raw)
        if (!resolved) return
        forceNavigateRef.current = true
        setNativeError('')
        setAddressDraft(resolved)
        const title = detail?.title?.trim() || ''
        setNativeTabs((prev) => {
          const existing = prev.find((t) => t.url === resolved)
          if (existing) {
            setActiveNativeId(existing.id)
            return prev
          }
          const empty = prev.find((t) => !t.url)
          if (empty) {
            setActiveNativeId(empty.id)
            return prev.map((t) =>
              t.id === empty.id
                ? { ...t, url: resolved, label: tabHostLabel(resolved, title) }
                : t,
            )
          }
          if (prev.length < MAX_NATIVE_TABS) {
            const added = nextNativeTab(prev)
            added.url = resolved
            added.label = tabHostLabel(resolved, title)
            setActiveNativeId(added.id)
            return [...prev, added]
          }
          return prev.map((t) =>
            t.id === activeNativeTabId
              ? { ...t, url: resolved, label: tabHostLabel(resolved, title) }
              : t,
          )
        })
        setNativeNavSeq((seq) => seq + 1)
        return
      }
      void fetchCdpState()
      timers.push(window.setTimeout(() => void fetchCdpState(), 400))
      timers.push(window.setTimeout(() => void fetchCdpState(), 1100))
    }
    window.addEventListener('astmora:browser-open', onAgentOpen)
    return () => {
      window.removeEventListener('astmora:browser-open', onAgentOpen)
      for (const t of timers) window.clearTimeout(t)
    }
  }, [activeNativeTabId, agentKey, fetchCdpState, inNativeMode])

  useEffect(() => {
    if (!devtoolsTab || inNativeMode || !visible) return
    void fetchDevtoolsLogs(false)
  }, [devtoolsTab, fetchDevtoolsLogs, inNativeMode, telemetry.consoleTotal, telemetry.networkTotal, visible])

  useEffect(() => {
    if (addressFocused || pendingNewTab) return
    if (inNativeMode) {
      setAddressDraft(activeNativeUrl)
    } else if (fallbackIframeUrl) {
      setAddressDraft(fallbackIframeUrl)
    } else if (activeTab?.url) {
      setAddressDraft(activeTab.url)
    } else {
      setAddressDraft('')
    }
  }, [activeNativeUrl, activeTab?.url, addressFocused, fallbackIframeUrl, inNativeMode, pendingNewTab])

  const sendInput = useCallback((payload: Record<string, unknown>) => {
    const ws = streamRef.current
    if (!ws || ws.readyState !== WebSocket.OPEN) return
    ws.send(JSON.stringify(payload))
  }, [])

  const syncAutoFitViewport = useCallback(
    (force = false) => {
      if (inNativeMode || viewportMode !== 'auto') return
      const stage = stageRef.current
      if (!stage) return
      const rect = stage.getBoundingClientRect()
      const width = Math.max(320, Math.min(2560, Math.round(rect.width)))
      const height = Math.max(240, Math.min(2400, Math.round(rect.height)))
      if (rect.width < 100 || rect.height < 100) return
      // Match the display's exact physical pixel ratio locally, and cap DPR + use JPEG on remote hosts
      // so cross-NAT/Mesh streaming stays responsive instead of saturating WAN upload with multi-MB PNGs.
      const streamPrefs = resolveCdpStreamPrefs(activeSpaceSummary().isRemote)
      const dpr = Math.min(
        streamPrefs.maxDpr,
        Math.max(1, Number((window.devicePixelRatio || 1).toFixed(2))),
      )
      const key = `${activeTab?.id ?? ''}:${width}x${height}@${dpr}:${streamPrefs.format ?? 'png'}`
      if (!force && lastAutoResizeRef.current === key) return
      lastAutoResizeRef.current = key

      const ws = streamRef.current
      if (ws && ws.readyState === WebSocket.OPEN) {
        ws.send(
          JSON.stringify({
            type: 'resize',
            width,
            height,
            dpr,
            mobile: false,
            ...(streamPrefs.format ? { format: streamPrefs.format, quality: streamPrefs.quality } : {}),
          }),
        )
      } else if (activeTab?.id) {
        void fetch(browserApiUrl('/api/browser/resize', agentKey), {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ width, height, dpr, mobile: false, tab_id: activeTab.id }),
        }).catch(() => {})
      }
    },
    [activeTab?.id, agentKey, inNativeMode, viewportMode],
  )

  const navigateNative = useCallback(
    (url: string, recordHistory = true) => {
      forceNavigateRef.current = true
      setNativeError('')
      setAddressDraft(url)
      setNativeTabs((prev) =>
        prev.map((tab) =>
          tab.id === activeNativeTabId ? { ...tab, url, label: tabHostLabel(url, '') } : tab,
        ),
      )
      if (recordHistory) {
        setNativeHistory((prev) => ({
          ...prev,
          [activeNativeTabId]: pushHistoryEntry(prev[activeNativeTabId], url),
        }))
      }
      setNativeNavSeq((seq) => seq + 1)
    },
    [activeNativeTabId],
  )

  const openNativeUrl = useCallback(
    (raw: string) => {
      const resolved = resolveNativeBrowserUrl(raw)
      if (!resolved) return
      recordRecentUrl(resolved)
      navigateNative(resolved, true)
    },
    [navigateNative, recordRecentUrl],
  )

  const handleAddNativeTab = () => {
    setOpenMenu(null)
    if (nativeTabs.length >= MAX_NATIVE_TABS) return
    const next = nextNativeTab(nativeTabs)
    setNativeTabs((prev) => [...prev, next])
    setActiveNativeId(next.id)
    setAddressDraft('')
    requestAnimationFrame(() => addressInputRef.current?.focus())
  }

  const handleCloseNativeTab = (tabId: string) => {
    setOpenMenu(null)
    setPickMode(false)
    setPickedElement(null)
    nativeSnapshotRef.current = null
    const dropTabUi = () => {
      setNativeLogsByTab((prev) => {
        if (!prev[tabId]) return prev
        const next = { ...prev }
        delete next[tabId]
        return next
      })
      setNativeHistory((prev) => {
        if (!prev[tabId]) return prev
        const next = { ...prev }
        delete next[tabId]
        return next
      })
      setNativeLoadByTab((prev) => {
        if (!prev[tabId]) return prev
        const next = { ...prev }
        delete next[tabId]
        return next
      })
      setNativeZoomByTab((prev) => {
        if (prev[tabId] === undefined) return prev
        const next = { ...prev }
        delete next[tabId]
        return next
      })
      if (nativeTabs.length <= 1) {
        setNativeTabs([{ id: tabId, url: '', label: '标签 1' }])
        setAddressDraft('')
        return
      }
      setNativeTabs((prev) => {
        const remaining = prev.filter((tab) => tab.id !== tabId)
        if (activeNativeTabId === tabId && remaining.length > 0) {
          setActiveNativeId(remaining[remaining.length - 1].id)
        }
        return remaining
      })
    }
    const invoke = tauriInvoke
    if (!invoke) {
      dropTabUi()
      return
    }
    // The backend only reports `ok: true` when the native view was really closed.
    // `tab_gone` means it was already reclaimed (safe to drop the UI tab); any other
    // failure keeps the tab so the UI never diverges from the live WebView.
    void invokePanelBrowser({ action: 'close', tabId })
      .then((result: unknown) => {
        if (isPanelActionFailure(result) && result.code !== 'tab_gone') {
          setNativeError(panelFailureHint(result, '关闭标签页失败，请重试'))
          return
        }
        setNativeError('')
        dropTabUi()
      })
      .catch((error: unknown) => {
        setNativeError(typeof error === 'string' ? error : '关闭标签页失败，请重试')
      })
  }

  const openCdpUrl = useCallback(
    async (raw: string, newTab = false) => {
      const url = normalizeBrowserAddress(raw)
      if (!url) return
      setOpening(true)
      setCdpMessage('')
      setFallbackIframeUrl('')
      setPickedElement(null)
      lastAutoResizeRef.current = ''
      try {
        const response = await fetch(browserApiUrl('/api/browser/open', agentKey), {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ url, new_tab: newTab }),
        })
        const body = (await response.json().catch(() => null)) as { error?: string; url?: string } | null
        if (response.status === 503 && backend.mode === 'managed') {
          setFallbackIframeUrl(url)
          return
        }
        if (!response.ok) {
          setCdpMessage(body?.error || '打开网页失败')
          return
        }
        const finalUrl = body?.url || url
        setAddressDraft(finalUrl)
        recordRecentUrl(finalUrl)
        await fetchCdpState()
        window.setTimeout(() => syncAutoFitViewport(true), 120)
      } catch {
        if (backend.mode === 'managed') {
          setFallbackIframeUrl(url)
        } else {
          setCdpMessage('连接外接 Chrome 失败')
        }
      } finally {
        setOpening(false)
      }
    },
    [agentKey, backend.mode, fetchCdpState, recordRecentUrl, syncAutoFitViewport],
  )

  // After the automatic native -> managed fallback, re-open the current native URL in the managed
  // browser so the user is not left staring at an empty pane.
  useEffect(() => {
    if (inNativeMode || !pendingManagedHandoffRef.current) return
    pendingManagedHandoffRef.current = false
    const url =
      nativeTabsRef.current.find((tab) => tab.id === activeNativeIdRef.current)?.url ?? ''
    if (url) void openCdpUrl(url, false)
  }, [inNativeMode, openCdpUrl])

  const handleActivateCdpTab = useCallback(
    async (tabId: string) => {
      setOpenMenu(null)
      setPickedElement(null)
      setCdpMessage('')
      lastAutoResizeRef.current = ''
      try {
        const response = await fetch(
          browserApiUrl(`/api/browser/tabs/${encodeURIComponent(tabId)}/activate`, agentKey),
          {
            method: 'POST',
          },
        )
        if (!response.ok) {
          const body = (await response.json().catch(() => null)) as { error?: string } | null
          setCdpMessage(body?.error || '切换标签页失败')
          return
        }
        await fetchCdpState()
        window.setTimeout(() => syncAutoFitViewport(true), 100)
      } catch {
        setCdpMessage('切换标签页失败')
      }
    },
    [agentKey, fetchCdpState, syncAutoFitViewport],
  )

  const handleCloseCdpTab = useCallback(
    async (tabId: string) => {
      setPickedElement(null)
      try {
        const response = await fetch(
          browserApiUrl(`/api/browser/tabs/${encodeURIComponent(tabId)}`, agentKey),
          {
            method: 'DELETE',
          },
        )
        if (response.ok) {
          lastAutoResizeRef.current = ''
          await fetchCdpState()
        }
      } catch {
        setCdpMessage('关闭标签页失败')
      }
    },
    [agentKey, fetchCdpState],
  )

  const handleCdpNavigate = useCallback(
    async (action: 'back' | 'forward' | 'reload') => {
      setCdpMessage('')
      setPickedElement(null)
      try {
        const response = await fetch(browserApiUrl('/api/browser/navigate', agentKey), {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ action, tab_id: activeTab?.id }),
        })
        const body = (await response.json().catch(() => null)) as { error?: string } | null
        if (!response.ok) {
          setCdpMessage(body?.error || '导航失败')
          return
        }
        window.setTimeout(() => void fetchCdpState(), 250)
      } catch {
        setCdpMessage('导航请求失败')
      }
    },
    [activeTab?.id, agentKey, fetchCdpState],
  )

  const handleSelectViewportMode = useCallback(
    async (mode: ViewportMode) => {
      setOpenMenu(null)
      setCdpMessage('')
      setViewportMode(mode)
      if (mode === 'auto') {
        lastAutoResizeRef.current = ''
        requestAnimationFrame(() => syncAutoFitViewport(true))
        return
      }
      const preset = VIEWPORT_PRESETS.find((p) => p.id === mode)
      if (!preset) return
      const ws = streamRef.current
      if (ws && ws.readyState === WebSocket.OPEN) {
        ws.send(
          JSON.stringify({
            type: 'resize',
            width: preset.width,
            height: preset.height,
            mobile: preset.mobile,
            dpr: preset.dpr,
          }),
        )
        return
      }
      try {
        const response = await fetch(browserApiUrl('/api/browser/resize', agentKey), {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({
            width: preset.width,
            height: preset.height,
            mobile: preset.mobile,
            dpr: preset.dpr,
            tab_id: activeTab?.id,
          }),
        })
        const body = (await response.json().catch(() => null)) as {
          error?: string
          viewport?: ViewportInfo
        } | null
        if (!response.ok) {
          setCdpMessage(body?.error || '调整视口失败')
          return
        }
        if (body?.viewport) setViewport(body.viewport)
      } catch {
        setCdpMessage('调整视口失败')
      }
    },
    [activeTab?.id, agentKey, syncAutoFitViewport],
  )

  const handleSetControlMode = useCallback(
    async (mode: 'agent' | 'human', reason = '') => {
      setOpenMenu(null)
      try {
        const response = await fetch(browserApiUrl('/api/browser/control', agentKey), {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ mode, reason }),
        })
        const body = (await response.json().catch(() => null)) as { control?: ControlState } | null
        if (response.ok && body?.control) {
          setControl(body.control)
          setActionFeedback(mode === 'human' ? '已接管浏览器，Agent 操作已暂停' : '已交还控制权给 Agent')
        }
      } catch {
        setCdpMessage('更新控制权状态失败')
      }
    },
    [agentKey],
  )

  const handleSwitchBackend = useCallback(
    async (mode: BackendMode, cdpUrl?: string) => {
      setCdpMessage('')
      try {
        const response = await fetch(browserApiUrl('/api/browser/backend', agentKey), {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ mode, cdp_url: cdpUrl }),
        })
        const body = (await response.json().catch(() => null)) as {
          error?: string
          backend?: BackendState
        } | null
        if (!response.ok) {
          setCdpMessage(body?.error || '切换浏览器后端失败')
          return
        }
        if (body?.backend) setBackend(body.backend)
        setOpenMenu(null)
        lastAutoResizeRef.current = ''
        setIframeReloadSeq((s) => s + 1)
        await fetchCdpState()
        setActionFeedback(mode === 'external' ? '已切换至外接本机 Chrome' : '已切换至托管浏览器')
      } catch {
        setCdpMessage('切换浏览器后端失败')
      }
    },
    [agentKey, fetchCdpState],
  )

  const handleSetPolicy = useCallback(
    async (mode: PolicyMode) => {
      try {
        const response = await fetch(browserApiUrl('/api/browser/policy', agentKey), {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ mode }),
        })
        if (response.ok) {
          setPolicyMode(mode)
          const label = POLICY_OPTIONS.find((p) => p.id === mode)?.label ?? mode
          setActionFeedback(`权限策略已更新为：${label}`)
        }
      } catch {
        setCdpMessage('更新权限策略失败')
      }
    },
    [agentKey],
  )

  const hasLiveCdpPage =
    !inNativeMode && !fallbackIframeUrl && Boolean(activeTab?.url && activeTab.url !== 'about:blank')

  // Lightly poll while open & idle so Agent-opened pages appear automatically.
  useEffect(() => {
    if (inNativeMode || !visible || hasLiveCdpPage || fallbackIframeUrl) return
    const timer = window.setInterval(() => {
      void fetchCdpState()
    }, 2000)
    return () => window.clearInterval(timer)
  }, [fallbackIframeUrl, fetchCdpState, hasLiveCdpPage, inNativeMode, visible])

  // Auto-fit Chromium viewport 1:1 to the stage container (zero black letterbox bars).
  useEffect(() => {
    if (inNativeMode || !visible || !hasLiveCdpPage || viewportMode !== 'auto') return
    const stage = stageRef.current
    if (!stage) return

    const scheduleSync = () => {
      if (resizeTimerRef.current !== null) window.clearTimeout(resizeTimerRef.current)
      resizeTimerRef.current = window.setTimeout(() => {
        resizeTimerRef.current = null
        syncAutoFitViewport(false)
      }, 80)
    }

    scheduleSync()
    const observer = new ResizeObserver(scheduleSync)
    observer.observe(stage)
    window.addEventListener('resize', scheduleSync)
    return () => {
      if (resizeTimerRef.current !== null) {
        window.clearTimeout(resizeTimerRef.current)
        resizeTimerRef.current = null
      }
      observer.disconnect()
      window.removeEventListener('resize', scheduleSync)
    }
  }, [devtoolsTab, hasLiveCdpPage, inNativeMode, streamStatus, syncAutoFitViewport, viewportMode, visible])

  useEffect(() => {
    if (inNativeMode || !visible || !hasLiveCdpPage) {
      setStreamStatus('idle')
      return
    }

    let disposed = false
    setStreamStatus('connecting')
    const streamPath = appendCdpStreamPrefsQuery(
      '/api/browser/stream',
      activeSpaceSummary().isRemote,
    )
    const ws = new WebSocket(browserWsUrl(streamPath, agentKey))
    ws.binaryType = 'arraybuffer'
    streamRef.current = ws

    ws.onopen = () => {
      if (disposed) return
      streamRetryRef.current = 0
      lastAutoResizeRef.current = ''
      requestAnimationFrame(() => syncAutoFitViewport(true))
    }

    const paintNextFrame = (buffer: ArrayBuffer) => {
      if (disposed) return
      if (decodingFrameRef.current) {
        // Drop stale intermediate frame; always decode the newest frame only.
        pendingFrameRef.current = buffer
        return
      }
      decodingFrameRef.current = true
      const bytes = new Uint8Array(buffer, 0, Math.min(4, buffer.byteLength))
      const mime = bytes[0] === 0x89 && bytes[1] === 0x50 ? 'image/png' : 'image/jpeg'
      const blob = new Blob([buffer], { type: mime })
      void createImageBitmap(blob)
        .then((bitmap) => {
          if (disposed) {
            bitmap.close()
            return
          }
          const canvas = canvasRef.current
          if (canvas) {
            if (canvas.width !== bitmap.width || canvas.height !== bitmap.height) {
              canvas.width = bitmap.width
              canvas.height = bitmap.height
            }
            const ctx = canvas.getContext('2d')
            if (ctx) {
              ctx.imageSmoothingEnabled = false
              ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height)
            }
            frameCounterRef.current += 1
            canvas.dataset.astmoraFrame = String(frameCounterRef.current)
          }
          bitmap.close()
          setStreamStatus('live')
        })
        .catch(() => {})
        .finally(() => {
          decodingFrameRef.current = false
          const queued = pendingFrameRef.current
          if (queued && !disposed) {
            pendingFrameRef.current = null
            paintNextFrame(queued)
          }
        })
    }

    ws.onmessage = (event) => {
      if (disposed) return
      if (event.data instanceof ArrayBuffer) {
        paintNextFrame(event.data)
        return
      }
      if (typeof event.data !== 'string') return
      try {
        const msg = JSON.parse(event.data) as {
          type?: string
          width?: number
          height?: number
          dpr?: number
          target?: string
          message?: string
          control?: ControlState
          telemetry?: TelemetrySummary
          action?: BrowserAgentActionEvent
        }
        if (msg.type === 'viewport' && msg.width && msg.height) {
          const nextViewport = {
            width: msg.width,
            height: msg.height,
            dpr: msg.dpr || 1,
            target: msg.target,
          }
          setViewport(nextViewport)
          if (canvasRef.current) {
            canvasRef.current.dataset.astmoraViewport = JSON.stringify({
              width: nextViewport.width,
              height: nextViewport.height,
            })
          }
        } else if (msg.type === 'agent_action' && msg.action) {
          const ev = msg.action
          setLatestAgentAction(ev)
          setAgentActionTrail((prev) => mergeActionTrail(prev, ev, 5))
          if (ev.status === 'awaiting_approval' && ev.approval_id) {
            setPendingApproval(ev)
          } else if (
            ev.status === 'approved' ||
            ev.status === 'rejected' ||
            ev.status === 'done'
          ) {
            setPendingApproval((cur) => {
              if (!cur) return null
              if (ev.approval_id && cur.approval_id !== ev.approval_id) return cur
              return null
            })
          }
        } else if (msg.type === 'control' && msg.control) {
          setControl(msg.control)
        } else if (msg.type === 'telemetry' && msg.telemetry) {
          setTelemetry(msg.telemetry)
        } else if (msg.type === 'resync') {
          void fetchCdpState()
        } else if (msg.type === 'error' || msg.type === 'input_error') {
          setCdpMessage(msg.message || '浏览器流中断')
          if (msg.type === 'error') setStreamStatus('error')
        }
      } catch {
        // Ignore non-JSON text frames.
      }
    }

    ws.onclose = () => {
      if (disposed) return
      if (streamRef.current === ws) streamRef.current = null
      const delay = computeCdpStreamReconnectDelayMs(streamRetryRef.current)
      streamRetryRef.current = Math.min(streamRetryRef.current + 1, 12)
      setStreamStatus('connecting')
      streamRetryTimerRef.current = window.setTimeout(() => {
        streamRetryTimerRef.current = null
        setStreamReconnectSeq((s) => s + 1)
      }, delay)
    }

    ws.onerror = () => {
      if (disposed) return
      setStreamStatus('connecting')
    }

    const handleOnline = () => {
      if (disposed) return
      if (!streamRef.current || streamRef.current.readyState === WebSocket.CLOSED) {
        if (streamRetryTimerRef.current !== null) {
          window.clearTimeout(streamRetryTimerRef.current)
          streamRetryTimerRef.current = null
        }
        streamRetryRef.current = 0
        setStreamReconnectSeq((s) => s + 1)
      }
    }
    window.addEventListener('online', handleOnline)

    return () => {
      disposed = true
      window.removeEventListener('online', handleOnline)
      if (streamRetryTimerRef.current !== null) {
        window.clearTimeout(streamRetryTimerRef.current)
        streamRetryTimerRef.current = null
      }
      decodingFrameRef.current = false
      pendingFrameRef.current = null
      cancelAnimationFrame(moveRafRef.current)
      cancelAnimationFrame(wheelRafRef.current)
      wheelAccumRef.current = null
      if (streamRef.current === ws) streamRef.current = null
      if (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING) {
        ws.close()
      }
    }
  }, [
    agentKey,
    fetchCdpState,
    hasLiveCdpPage,
    iframeReloadSeq,
    inNativeMode,
    streamReconnectSeq,
    syncAutoFitViewport,
    visible,
  ])

  const canvasCoords = useCallback(
    (clientX: number, clientY: number) => {
      const canvas = canvasRef.current
      if (!canvas) return null
      const rect = canvas.getBoundingClientRect()
      if (rect.width <= 0 || rect.height <= 0) return null
      const x = Math.max(0, Math.min(viewport.width, ((clientX - rect.left) * viewport.width) / rect.width))
      const y = Math.max(0, Math.min(viewport.height, ((clientY - rect.top) * viewport.height) / rect.height))
      return { x: Math.round(x * 10) / 10, y: Math.round(y * 10) / 10 }
    },
    [viewport.height, viewport.width],
  )

  const handleInspectClick = async (x: number, y: number) => {
    setCdpMessage('')
    setHoveredElement(null)
    try {
      const response = await fetch(browserApiUrl('/api/browser/inspect', agentKey), {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ x, y, tab_id: activeTab?.id }),
      })
      const body = (await response.json().catch(() => null)) as {
        error?: string
        element?: InspectedElement
      } | null
      if (!response.ok || !body?.element) {
        setCdpMessage(body?.error || '未拾取到元素')
        return
      }
      setPickedElement(body.element)
    } catch {
      setCdpMessage('拾取元素失败')
    }
  }

  const handleStepToParent = async () => {
    const parentSel = pickedElement?.parentSelector?.trim()
    if (!parentSel) return
    if (inNativeMode && tauriInvoke) {
      try {
        await invokePanelBrowser({
          action: 'agent_action',
          tabId: activeNativeTabId,
          reqId: `step_${Date.now()}`,
          agentAction: 'pick_selector',
          payload: { selector: parentSel },
        })
      } catch {
        setNativeError('向上选择父元素失败')
      }
      return
    }
    try {
      const response = await fetch(browserApiUrl('/api/browser/inspect', agentKey), {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ selector: parentSel, tab_id: activeTab?.id }),
      })
      const body = (await response.json().catch(() => null)) as {
        element?: InspectedElement
      } | null
      if (response.ok && body?.element) {
        setPickedElement(body.element)
      }
    } catch {
      setCdpMessage('向上选择父元素失败')
    }
  }

  const captureHighlightedCanvasFile = async (highlightRect?: {
    x: number
    y: number
    width: number
    height: number
  }): Promise<File | undefined> => {
    if (inNativeMode) {
      let snap = nativeSnapshotRef.current
      if (!snap && tauriInvoke) {
        try {
          const hostRect = nativeHostRef.current?.getBoundingClientRect()
          const fresh = (await invokePanelBrowser({
            action: 'snapshot',
            tabId: activeNativeTabId,
          })) as { dataUrl?: string; width?: number; height?: number } | null
          if (fresh?.dataUrl && fresh.width && fresh.height) {
            snap = {
              dataUrl: fresh.dataUrl,
              width: fresh.width,
              height: fresh.height,
              logicalWidth: hostRect && hostRect.width > 0 ? hostRect.width : fresh.width,
              logicalHeight: hostRect && hostRect.height > 0 ? hostRect.height : fresh.height,
            }
          }
        } catch {
          // Ignore snapshot capture failure; still insert text context cleanly.
        }
      }
      if (!snap) return undefined
      const img = await new Promise<HTMLImageElement | null>((resolve) => {
        const el = new Image()
        el.onload = () => resolve(el)
        el.onerror = () => resolve(null)
        el.src = snap!.dataUrl
      })
      if (!img) return undefined
      const out = document.createElement('canvas')
      out.width = snap.width
      out.height = snap.height
      const ctx = out.getContext('2d')
      if (!ctx) return undefined
      ctx.drawImage(img, 0, 0, out.width, out.height)
      if (highlightRect) {
        const sx = out.width / (snap.logicalWidth || out.width)
        const sy = out.height / (snap.logicalHeight || out.height)
        ctx.strokeStyle = '#3b82f6'
        ctx.lineWidth = Math.max(3, Math.round(out.width / 320))
        ctx.fillStyle = 'rgba(59, 130, 246, 0.14)'
        ctx.fillRect(
          highlightRect.x * sx,
          highlightRect.y * sy,
          highlightRect.width * sx,
          highlightRect.height * sy,
        )
        ctx.strokeRect(
          highlightRect.x * sx,
          highlightRect.y * sy,
          highlightRect.width * sx,
          highlightRect.height * sy,
        )
      }
      return new Promise((resolve) => {
        out.toBlob((blob) => {
          if (!blob) {
            resolve(undefined)
            return
          }
          resolve(new File([blob], `browser-element-${Date.now()}.png`, { type: 'image/png' }))
        }, 'image/png')
      })
    }

    const src = canvasRef.current
    if (!src || src.width === 0 || src.height === 0) return undefined
    const out = document.createElement('canvas')
    out.width = src.width
    out.height = src.height
    const ctx = out.getContext('2d')
    if (!ctx) return undefined
    ctx.drawImage(src, 0, 0)
    if (highlightRect && viewport.width > 0 && viewport.height > 0) {
      const sx = src.width / viewport.width
      const sy = src.height / viewport.height
      ctx.strokeStyle = '#3b82f6'
      ctx.lineWidth = Math.max(3, Math.round(src.width / 320))
      ctx.fillStyle = 'rgba(59, 130, 246, 0.14)'
      ctx.fillRect(
        highlightRect.x * sx,
        highlightRect.y * sy,
        highlightRect.width * sx,
        highlightRect.height * sy,
      )
      ctx.strokeRect(
        highlightRect.x * sx,
        highlightRect.y * sy,
        highlightRect.width * sx,
        highlightRect.height * sy,
      )
    }
    return new Promise((resolve) => {
      out.toBlob((blob) => {
        if (!blob) {
          resolve(undefined)
          return
        }
        resolve(new File([blob], `browser-element-${Date.now()}.png`, { type: 'image/png' }))
      }, 'image/png')
    })
  }

  const buildPickedElementContext = (el: InspectedElement, intro?: string): string => {
    const lines: string[] = []
    if (intro) lines.push(intro)
    lines.push(
      `[浏览器拾取元素]`,
      `- 页面：${el.url}`,
      `- 选择器：\`${el.selector}\``,
      `- 元素：\`<${el.tag}>\`${el.text ? ` 文本：「${el.text}」` : ''}`,
      `- 位置尺寸：${el.rect.width}×${el.rect.height} @ (${el.rect.x}, ${el.rect.y})`,
    )
    if (el.styles) {
      const summary = [
        el.styles.display && `display:${el.styles.display}`,
        el.styles.fontSize && `font:${el.styles.fontSize}`,
        el.styles.color && `color:${el.styles.color}`,
        el.styles.backgroundColor &&
          el.styles.backgroundColor !== 'rgba(0, 0, 0, 0)' &&
          `bg:${el.styles.backgroundColor}`,
        el.styles.padding && el.styles.padding !== '0px' && `padding:${el.styles.padding}`,
        el.styles.borderRadius &&
          el.styles.borderRadius !== '0px' &&
          `radius:${el.styles.borderRadius}`,
      ].filter(Boolean)
      if (summary.length > 0) {
        lines.push(`- 关键计算样式：${summary.join(' · ')}`)
      }
    }
    const recentErrs =
      el.consoleErrors && el.consoleErrors.length > 0
        ? el.consoleErrors
        : consoleLogs.filter((c) => c.level === 'error' || c.level === 'exception').slice(-5)
    if (recentErrs.length > 0) {
      lines.push(
        `- 近期 Console 报错：\n${recentErrs.map((e) => `  - [${e.level}] ${e.text}`).join('\n')}`,
      )
    }
    return lines.join('\n')
  }

  const handleInsertPickedElement = async (mode: 'context' | 'style_fix' = 'context') => {
    if (!pickedElement) return
    const intro =
      mode === 'style_fix'
        ? '请帮我优化或修复下面这个页面元素的样式/布局：'
        : undefined
    const file = await captureHighlightedCanvasFile(pickedElement.rect)
    const context = buildPickedElementContext(pickedElement, intro)
    if (onInsertContext) {
      onInsertContext(context, file ? [file] : undefined)
      setActionFeedback(
        mode === 'style_fix'
          ? '已将样式修改请求与高亮图填入左侧对话'
          : '已将元素上下文与标记截图插入左侧对话',
      )
    } else {
      void navigator.clipboard?.writeText(context).catch(() => {})
      setActionFeedback('已复制元素上下文到剪贴板')
    }
    nativeSnapshotRef.current = null
    setPickMode(false)
    setHoveredElement(null)
    setPickedElement(null)
  }

  const handleTogglePickMode = useCallback(() => {
    setPickMode((prev) => {
      const next = !prev
      setHoveredElement(null)
      setPickedElement(null)
      nativeSnapshotRef.current = null
      if (inNativeMode && tauriInvoke) {
        void invokePanelBrowser({
          action: next ? 'pick_start' : 'pick_stop',
          tabId: activeNativeTabId,
        })
          .then((result: unknown) => {
            if (isPanelActionFailure(result)) {
              setNativeError(panelFailureHint(result, '切换元素拾取模式失败'))
            }
          })
          .catch((err: unknown) => {
            setNativeError(typeof err === 'string' ? err : '切换元素拾取模式失败')
          })
      }
      return next
    })
  }, [activeNativeTabId, inNativeMode, invokePanelBrowser, tauriInvoke])

  const handleStartAnnotate = async () => {
    if (inNativeMode) {
      if (!tauriInvoke || !activeNativeUrl) {
        setNativeError('当前没有可标注的网页画面')
        return
      }
      try {
        const snap = (await invokePanelBrowser({
          action: 'snapshot',
          tabId: activeNativeTabId,
        })) as { dataUrl?: string; width?: number; height?: number } | null
        if (!snap?.dataUrl || !snap.width || !snap.height) {
          setNativeError('截取当前原生画面失败')
          return
        }
        setPickMode(false)
        setPickedElement(null)
        setAnnotatingFrame({
          dataUrl: snap.dataUrl,
          width: snap.width,
          height: snap.height,
        })
      } catch (err: unknown) {
        setNativeError(typeof err === 'string' ? err : '截取当前原生画面失败')
      }
      return
    }
    const canvas = canvasRef.current
    if (!canvas || canvas.width === 0 || canvas.height === 0) {
      setCdpMessage('当前没有可标注的网页画面')
      return
    }
    try {
      const dataUrl = canvas.toDataURL('image/png')
      setPickMode(false)
      setPickedElement(null)
      setAnnotatingFrame({
        dataUrl,
        width: canvas.width,
        height: canvas.height,
      })
    } catch {
      setCdpMessage('截取当前画面失败')
    }
  }

  const handleConfirmAnnotation = (file: File, shapeCount: number) => {
    setAnnotatingFrame(null)
    const lines = [
      `[浏览器画面标注]`,
      `- 页面：${activeTab?.url || addressDraft}`,
      `- 视口：${viewport.width}×${viewport.height}（${shapeCount} 处标注）`,
    ]
    if (telemetry.consoleErrors > 0 || telemetry.networkFailed > 0) {
      lines.push(
        `- 当前调试信号：Console 错误 ${telemetry.consoleErrors} 条，Network 失败 ${telemetry.networkFailed} 条`,
      )
    }
    if (onInsertContext) {
      onInsertContext(lines.join('\n'), [file])
      setActionFeedback('已将标注截图插入左侧对话输入框')
    }
  }

  const handleSendDevtoolsErrorsToAgent = () => {
    const errs = consoleLogs.filter((c) => c.level === 'error' || c.level === 'exception').slice(-8)
    const failed = networkLogs.filter((n) => n.failed).slice(-8)
    const parts = [`请排查并修复当前页面的前端报错（${activeTab?.url || addressDraft}）：`]
    if (errs.length > 0) {
      parts.push(
        `\n### Console 错误\n${errs
          .map((e) => `- [${e.level}] ${e.text}${e.url ? ` (${e.url}${e.line ? `:${e.line}` : ''})` : ''}`)
          .join('\n')}`,
      )
    }
    if (failed.length > 0) {
      parts.push(
        `\n### Network 失败请求\n${failed
          .map((n) => `- ${n.method} ${n.status ?? 'FAILED'} ${n.url}${n.error_text ? ` (${n.error_text})` : ''}`)
          .join('\n')}`,
      )
    }
    const payload = parts.join('\n')
    if (onInsertContext) {
      onInsertContext(payload)
      setActionFeedback('已将页面报错填入对话输入框')
    } else if (onQuickReply) {
      onQuickReply(payload)
    }
  }

  const handlePointerMove = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    const pos = canvasCoords(event.clientX, event.clientY)
    if (!pos) return
    if (pickMode) {
      if (hoverInspectTimerRef.current !== null) {
        window.clearTimeout(hoverInspectTimerRef.current)
      }
      hoverInspectTimerRef.current = window.setTimeout(() => {
        hoverInspectTimerRef.current = null
        if (hoverInspectInFlightRef.current) return
        hoverInspectInFlightRef.current = true
        void fetch(browserApiUrl('/api/browser/inspect', agentKey), {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ x: pos.x, y: pos.y, tab_id: activeTab?.id }),
        })
          .then((r) => (r.ok ? r.json() : null))
          .then((body: { element?: InspectedElement } | null) => {
            if (body?.element) setHoveredElement(body.element)
          })
          .catch(() => {})
          .finally(() => {
            hoverInspectInFlightRef.current = false
          })
      }, 85)
      return
    }
    latestMoveRef.current = { ...pos, buttons: event.buttons }
    if (moveRafRef.current) return
    moveRafRef.current = requestAnimationFrame(() => {
      moveRafRef.current = 0
      const pending = latestMoveRef.current
      if (pending) sendInput({ type: 'pointermove', ...pending })
    })
  }

  const handlePointerLeave = () => {
    if (hoverInspectTimerRef.current !== null) {
      window.clearTimeout(hoverInspectTimerRef.current)
      hoverInspectTimerRef.current = null
    }
    if (pickMode) setHoveredElement(null)
  }

  const handlePointerDown = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    event.currentTarget.focus()
    const pos = canvasCoords(event.clientX, event.clientY)
    if (!pos) return
    if (pickMode) {
      event.preventDefault()
      void handleInspectClick(pos.x, pos.y)
      return
    }
    try {
      event.currentTarget.setPointerCapture(event.pointerId)
    } catch {
      // Synthetic pointer events may have no active capture id.
    }
    sendInput({
      type: 'pointerdown',
      ...pos,
      button: mouseButtonName(event.button),
      buttons: event.buttons || 1,
      click_count: Math.max(1, Math.min(3, event.detail || 1)),
    })
  }

  const handlePointerUp = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    if (pickMode) return
    try {
      if (event.currentTarget.hasPointerCapture(event.pointerId)) {
        event.currentTarget.releasePointerCapture(event.pointerId)
      }
    } catch {
      // Ignore release failures.
    }
    const pos = canvasCoords(event.clientX, event.clientY)
    if (!pos) return
    sendInput({
      type: 'pointerup',
      ...pos,
      button: mouseButtonName(event.button),
      buttons: event.buttons,
      click_count: Math.max(1, Math.min(3, event.detail || 1)),
    })
  }

  const handleWheel = (event: ReactWheelEvent<HTMLCanvasElement>) => {
    event.preventDefault()
    const pos = canvasCoords(event.clientX, event.clientY) ?? {
      x: viewport.width / 2,
      y: viewport.height / 2,
    }
    const prev = wheelAccumRef.current
    wheelAccumRef.current = {
      x: pos.x,
      y: pos.y,
      deltaX: (prev?.deltaX ?? 0) + event.deltaX,
      deltaY: (prev?.deltaY ?? 0) + event.deltaY,
    }
    if (wheelRafRef.current) return
    wheelRafRef.current = requestAnimationFrame(() => {
      wheelRafRef.current = 0
      const pending = wheelAccumRef.current
      wheelAccumRef.current = null
      if (pending) {
        sendInput({
          type: 'scroll',
          x: pending.x,
          y: pending.y,
          deltaX: pending.deltaX,
          deltaY: pending.deltaY,
        })
      }
    })
  }

  const handleKeyDown = (event: ReactKeyboardEvent<HTMLCanvasElement>) => {
    if (pickMode) {
      if (event.key === 'Escape') {
        setPickMode(false)
        setPickedElement(null)
      }
      return
    }
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'v') return
    const combo = formatKeyCombo(event)
    if (combo) {
      event.preventDefault()
      sendInput({ type: 'key', key: combo })
      return
    }
    if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault()
      sendInput({ type: 'type', text: event.key })
    }
  }

  const handlePaste = (event: ReactClipboardEvent<HTMLCanvasElement>) => {
    const pasted = event.clipboardData.getData('text/plain')
    if (!pasted) return
    event.preventDefault()
    sendInput({ type: 'type', text: pasted })
  }

  const currentExternalUrl = useMemo(() => {
    if (inNativeMode) return activeNativeUrl
    if (fallbackIframeUrl) return fallbackIframeUrl
    return activeTab?.url && activeTab.url !== 'about:blank' ? activeTab.url : ''
  }, [activeNativeUrl, activeTab?.url, fallbackIframeUrl, inNativeMode])

  const activeNativeHistory = nativeHistory[activeNativeTabId]
  const activeNativeLoad = nativeLoadByTab[activeNativeTabId]
  const activeNativeLoading = inNativeMode && Boolean(activeNativeLoad?.loading)
  const activeNativeProgress = activeNativeLoad?.progress ?? 0
  const activeNativeZoom = nativeZoomByTab[activeNativeTabId] ?? 1
  const canBack = inNativeMode
    ? activeNativeLoad?.canGoBack !== undefined
      ? activeNativeLoad.canGoBack
      : Boolean(activeNativeUrl)
    : Boolean(hasLiveCdpPage)
  const canForward = inNativeMode
    ? activeNativeLoad?.canGoForward !== undefined
      ? activeNativeLoad.canGoForward
      : Boolean(activeNativeHistory && activeNativeHistory.index < activeNativeHistory.stack.length - 1)
    : Boolean(hasLiveCdpPage)
  const canReload = Boolean(currentExternalUrl)

  const handleSetNativeZoom = useCallback(
    (nextScale: number) => {
      if (!inNativeMode || !tauriInvoke || !activeNativeUrl) return
      const clamped = Math.round(Math.min(2.5, Math.max(0.5, nextScale)) * 100) / 100
      setNativeZoomByTab((prev) => ({ ...prev, [activeNativeTabId]: clamped }))
      void invokePanelBrowser({
        action: 'zoom',
        tabId: activeNativeTabId,
        zoom: clamped,
      })
        .then((result: unknown) => {
          if (isPanelActionFailure(result)) {
            setNativeError(panelFailureHint(result, '缩放原生视图失败，请重试'))
          }
        })
        .catch((error: unknown) => {
          setNativeError(typeof error === 'string' ? error : '缩放原生视图失败，请重试')
        })
    },
    [activeNativeTabId, activeNativeUrl, inNativeMode, invokePanelBrowser, tauriInvoke],
  )

  const handleBack = () => {
    if (inNativeMode) {
      if (!activeNativeUrl || !tauriInvoke) return
      const cur = activeNativeHistory
      const targetIndex = cur && cur.index > 0 ? cur.index - 1 : -1
      void invokePanelBrowser({
        action: 'back',
        tabId: activeNativeTabId,
      })
        .then((result: unknown) => {
          // `ok: false` means the native view was not there: never fake the history move.
          if (isPanelActionFailure(result)) {
            setNativeError(panelFailureHint(result, '后退失败，请重试'))
            return
          }
          setNativeError('')
          if (targetIndex >= 0 && cur) {
            const targetUrl = cur.stack[targetIndex]
            setNativeHistory((prev) => ({
              ...prev,
              [activeNativeTabId]: { stack: cur.stack, index: targetIndex },
            }))
            setNativeTabs((prev) =>
              prev.map((tab) =>
                tab.id === activeNativeTabId
                  ? { ...tab, url: targetUrl, label: tabHostLabel(targetUrl, '') }
                  : tab,
              ),
            )
            setAddressDraft(targetUrl)
          }
        })
        .catch((error: unknown) => {
          setNativeError(typeof error === 'string' ? error : '后退失败，请重试')
          if (targetIndex >= 0 && cur) {
            setNativeHistory((prev) => ({
              ...prev,
              [activeNativeTabId]: { stack: cur.stack, index: targetIndex },
            }))
            navigateNative(cur.stack[targetIndex], false)
          }
        })
      return
    }
    void handleCdpNavigate('back')
  }

  const handleForward = () => {
    if (inNativeMode) {
      const cur = activeNativeHistory
      if (!cur || cur.index >= cur.stack.length - 1 || !tauriInvoke) return
      const nextIndex = cur.index + 1
      const targetUrl = cur.stack[nextIndex]
      void invokePanelBrowser({
        action: 'forward',
        tabId: activeNativeTabId,
      })
        .then((result: unknown) => {
          if (isPanelActionFailure(result)) {
            setNativeError(panelFailureHint(result, '前进失败，请重试'))
            return
          }
          setNativeError('')
          setNativeHistory((prev) => ({
            ...prev,
            [activeNativeTabId]: { stack: cur.stack, index: nextIndex },
          }))
          setNativeTabs((prev) =>
            prev.map((tab) =>
              tab.id === activeNativeTabId
                ? { ...tab, url: targetUrl, label: tabHostLabel(targetUrl, '') }
                : tab,
            ),
          )
          setAddressDraft(targetUrl)
        })
        .catch((error: unknown) => {
          setNativeError(typeof error === 'string' ? error : '前进失败，请重试')
          setNativeHistory((prev) => ({
            ...prev,
            [activeNativeTabId]: { stack: cur.stack, index: nextIndex },
          }))
          navigateNative(targetUrl, false)
        })
      return
    }
    void handleCdpNavigate('forward')
  }

  const handleRefresh = () => {
    if (inNativeMode) {
      if (!activeNativeUrl || !tauriInvoke) return
      if (activeNativeLoading) {
        void invokePanelBrowser({
          action: 'stop',
          tabId: activeNativeTabId,
        })
          .then((result: unknown) => {
            if (isPanelActionFailure(result)) {
              setNativeError(panelFailureHint(result, '停止加载失败，请重试'))
            }
          })
          .catch((error: unknown) => {
            setNativeError(typeof error === 'string' ? error : '停止加载失败，请重试')
          })
        return
      }
      setNativeError('')
      void invokePanelBrowser({
        action: 'reload',
        tabId: activeNativeTabId,
      })
        .then((result: unknown) => {
          if (isPanelActionFailure(result)) {
            setNativeError(panelFailureHint(result, '刷新原生视图失败'))
          }
        })
        .catch((error: unknown) => {
          setNativeError(typeof error === 'string' ? error : '刷新原生视图失败')
        })
      return
    }
    if (fallbackIframeUrl) {
      setIframeReloadSeq((seq) => seq + 1)
      return
    }
    if (activeTab?.url) {
      void handleCdpNavigate('reload')
    } else {
      void fetchCdpState()
    }
  }

  const handleSubmitAddress = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    addressInputRef.current?.blur()
    if (inNativeMode) {
      openNativeUrl(addressDraft)
    } else {
      const openInNew = pendingNewTab
      setPendingNewTab(false)
      void openCdpUrl(addressDraft, openInNew)
    }
  }

  const handleStartNewTab = () => {
    if (inNativeMode) {
      handleAddNativeTab()
      return
    }
    setPendingNewTab(true)
    setAddressDraft('')
    requestAnimationFrame(() => addressInputRef.current?.focus())
  }

  const totalIssueCount = telemetry.consoleErrors + telemetry.networkFailed
  const statusError = inNativeMode ? nativeError : cdpMessage
  const hasActivePage = inNativeMode ? Boolean(activeNativeUrl) : Boolean(hasLiveCdpPage)
  const canAnnotate = inNativeMode ? Boolean(activeNativeUrl) : Boolean(hasLiveCdpPage && streamStatus === 'live')
  // Only show the control strip when human takeover / request / live Agent action is active (0 vertical bloat when idle).
  const showControlBanner = control.mode !== 'agent' || Boolean(control.active_action)

  // Browser ergonomic keyboard shortcuts while the pane is visible:
  // Ctrl/Cmd+L (address bar), Ctrl/Cmd+Shift+C (element picker), Alt+Left/Right (history nav).
  const shortcutsRef = useRef({
    hasActivePage,
    canBack,
    canForward,
    inNativeMode,
    activeNativeZoom,
    handleTogglePickMode,
    handleBack,
    handleForward,
    handleSetNativeZoom,
  })
  shortcutsRef.current = {
    hasActivePage,
    canBack,
    canForward,
    inNativeMode,
    activeNativeZoom,
    handleTogglePickMode,
    handleBack,
    handleForward,
    handleSetNativeZoom,
  }
  useEffect(() => {
    if (!visible) return
    const onKeyDown = (event: KeyboardEvent) => {
      const mod = event.ctrlKey || event.metaKey
      if (mod && !event.shiftKey && !event.altKey && event.key.toLowerCase() === 'l') {
        event.preventDefault()
        addressInputRef.current?.focus()
        addressInputRef.current?.select()
      } else if (
        mod &&
        event.shiftKey &&
        !event.altKey &&
        event.key.toLowerCase() === 'c' &&
        shortcutsRef.current.hasActivePage
      ) {
        event.preventDefault()
        shortcutsRef.current.handleTogglePickMode()
      } else if (event.altKey && !mod && event.key === 'ArrowLeft' && shortcutsRef.current.canBack) {
        event.preventDefault()
        shortcutsRef.current.handleBack()
      } else if (event.altKey && !mod && event.key === 'ArrowRight' && shortcutsRef.current.canForward) {
        event.preventDefault()
        shortcutsRef.current.handleForward()
      } else if (
        mod &&
        !event.altKey &&
        shortcutsRef.current.inNativeMode &&
        shortcutsRef.current.hasActivePage &&
        (event.key === '=' || event.key === '+')
      ) {
        event.preventDefault()
        shortcutsRef.current.handleSetNativeZoom(shortcutsRef.current.activeNativeZoom + 0.1)
      } else if (
        mod &&
        !event.altKey &&
        shortcutsRef.current.inNativeMode &&
        shortcutsRef.current.hasActivePage &&
        event.key === '-'
      ) {
        event.preventDefault()
        shortcutsRef.current.handleSetNativeZoom(shortcutsRef.current.activeNativeZoom - 0.1)
      } else if (
        mod &&
        !event.altKey &&
        shortcutsRef.current.inNativeMode &&
        shortcutsRef.current.hasActivePage &&
        event.key === '0'
      ) {
        event.preventDefault()
        shortcutsRef.current.handleSetNativeZoom(1.0)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [visible])

  const renderPickedElementCard = (floating: boolean) => {
    if (!pickedElement) return null
    const st = pickedElement.styles ?? {}
    const bgChip =
      st.backgroundColor &&
      st.backgroundColor !== 'rgba(0, 0, 0, 0)' &&
      st.backgroundColor !== 'transparent'
        ? st.backgroundColor
        : ''
    return (
      <div
        className={
          floating
            ? 'absolute inset-x-3 bottom-3 z-10 rounded-xl border border-border-accent bg-popover/95 p-2.5 text-xs text-popover-foreground shadow-xl backdrop-blur-xs'
            : 'shrink-0 border-t border-border-accent bg-popover p-2.5 text-xs text-popover-foreground'
        }
      >
        <div className="flex items-start justify-between gap-2">
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-1.5">
              <span className="shrink-0 rounded bg-primary/15 px-1.5 py-0.5 font-mono text-[10.5px] text-primary">
                &lt;{pickedElement.tag}&gt;
              </span>
              <span
                className="min-w-0 flex-1 truncate font-mono text-[11px] text-foreground"
                title={pickedElement.selector}
              >
                {pickedElement.selector}
              </span>
              {pickedElement.parentSelector ? (
                <button
                  type="button"
                  title={`向上选择父元素 (${pickedElement.parentSelector})`}
                  onClick={() => void handleStepToParent()}
                  className="inline-flex h-5 shrink-0 items-center gap-0.5 rounded border border-border/80 bg-muted/60 px-1.5 text-[10px] text-foreground hover:bg-muted"
                >
                  <ArrowUp size={10} />
                  <span>父元素</span>
                </button>
              ) : null}
            </div>
            {pickedElement.text ? (
              <p className="mt-1 line-clamp-1 text-[11px] text-muted-foreground">
                「{pickedElement.text}」
              </p>
            ) : null}
            <div className="mt-1.5 flex flex-wrap items-center gap-1 text-[10px] text-muted-foreground">
              <span className="rounded bg-muted/70 px-1.5 py-0.5 tabular-nums">
                {pickedElement.rect.width}×{pickedElement.rect.height}
              </span>
              {st.fontSize ? (
                <span className="rounded bg-muted/70 px-1.5 py-0.5 tabular-nums">
                  {st.fontSize}
                  {st.fontWeight && st.fontWeight !== '400' ? `/${st.fontWeight}` : ''}
                </span>
              ) : null}
              {st.color ? (
                <span className="inline-flex items-center gap-1 rounded bg-muted/70 px-1.5 py-0.5">
                  <span
                    className="inline-block size-2 rounded-xs border border-white/25"
                    style={{ background: st.color }}
                  />
                  <span>{st.color}</span>
                </span>
              ) : null}
              {bgChip ? (
                <span className="inline-flex items-center gap-1 rounded bg-muted/70 px-1.5 py-0.5">
                  <span
                    className="inline-block size-2 rounded-xs border border-white/25"
                    style={{ background: bgChip }}
                  />
                  <span>bg</span>
                </span>
              ) : null}
              {st.padding && st.padding !== '0px' ? (
                <span className="rounded bg-muted/70 px-1.5 py-0.5">pad {st.padding}</span>
              ) : null}
              {st.borderRadius && st.borderRadius !== '0px' ? (
                <span className="rounded bg-muted/70 px-1.5 py-0.5">r:{st.borderRadius}</span>
              ) : null}
              {st.display ? (
                <span className="rounded bg-muted/70 px-1.5 py-0.5">{st.display}</span>
              ) : null}
            </div>
          </div>
          <button
            type="button"
            onClick={() => {
              setPickedElement(null)
              nativeSnapshotRef.current = null
            }}
            className="text-muted-foreground hover:text-foreground"
          >
            <X size={13} />
          </button>
        </div>
        <div className="mt-2 flex flex-wrap items-center justify-end gap-1.5">
          <button
            type="button"
            onClick={() => {
              void navigator.clipboard?.writeText(pickedElement.selector).catch(() => {})
              setActionFeedback('已复制 CSS 选择器')
            }}
            className="inline-flex h-6 items-center gap-1 rounded-md border border-border/80 bg-muted/60 px-2 text-[11px] text-foreground hover:bg-muted"
          >
            <Copy size={10.5} />
            <span>复制选择器</span>
          </button>
          <button
            type="button"
            onClick={() => void handleInsertPickedElement('style_fix')}
            className="inline-flex h-6 items-center gap-1 rounded-md border border-primary/40 bg-primary/10 px-2 text-[11px] font-medium text-primary hover:bg-primary/20"
          >
            <Sparkles size={10.5} />
            <span>让 Agent 改样式</span>
          </button>
          <button
            type="button"
            onClick={() => void handleInsertPickedElement('context')}
            className="inline-flex h-6 items-center gap-1 rounded-md bg-primary px-2.5 text-[11px] font-medium text-primary-foreground hover:opacity-90"
          >
            <Send size={11} />
            <span>插入对话（含高亮图）</span>
          </button>
        </div>
      </div>
    )
  }

  const renderCdpBoxOverlay = () => {
    const targetEl = pickedElement ?? (pickMode ? hoveredElement : null)
    if (!targetEl || viewport.width <= 0 || viewport.height <= 0) return null
    const isPicked = Boolean(pickedElement)
    const r = targetEl.rect
    const bm = targetEl.boxModel
    const topPct = (r.y / viewport.height) * 100
    const leftPct = (r.x / viewport.width) * 100
    const widthPct = (r.width / viewport.width) * 100
    const heightPct = (r.height / viewport.height) * 100
    const showHudBelow = r.y < 32
    const tagDesc = `<${targetEl.tag}${targetEl.id ? `#${targetEl.id}` : ''}${
      targetEl.classes?.[0] ? `.${targetEl.classes[0]}` : ''
    }>`
    return (
      <>
        {bm && (bm.mt > 0 || bm.mr > 0 || bm.mb > 0 || bm.ml > 0) && (
          <div
            className="pointer-events-none absolute border border-dashed border-amber-400/75 bg-amber-400/15"
            style={{
              left: `${((r.x - bm.ml) / viewport.width) * 100}%`,
              top: `${((r.y - bm.mt) / viewport.height) * 100}%`,
              width: `${((r.width + bm.ml + bm.mr) / viewport.width) * 100}%`,
              height: `${((r.height + bm.mt + bm.mb) / viewport.height) * 100}%`,
            }}
          />
        )}
        <div
          className={`pointer-events-none absolute box-border transition-all duration-75 ${
            isPicked
              ? 'border-2 border-blue-500 bg-blue-500/15 shadow-[0_0_0_2px_rgba(59,130,246,0.22)]'
              : 'border-2 border-blue-400 bg-blue-400/12'
          }`}
          style={{
            left: `${leftPct}%`,
            top: `${topPct}%`,
            width: `${widthPct}%`,
            height: `${heightPct}%`,
          }}
        />
        {!isPicked && (
          <div
            className="pointer-events-none absolute z-10 flex items-center gap-1.5 rounded-md border border-blue-400/60 bg-slate-950/92 px-2 py-0.5 font-mono text-[10.5px] whitespace-nowrap text-slate-100 shadow-lg"
            style={{
              left: `${Math.min(72, Math.max(1, leftPct))}%`,
              top: showHudBelow
                ? `${Math.min(92, ((r.y + r.height + 6) / viewport.height) * 100)}%`
                : `${Math.max(1, ((r.y - 26) / viewport.height) * 100)}%`,
            }}
          >
            <span className="font-semibold text-blue-300">{tagDesc}</span>
            <span className="text-slate-300 tabular-nums">
              {r.width}×{r.height}
            </span>
            {targetEl.styles?.fontSize ? (
              <span className="text-slate-400">{targetEl.styles.fontSize}</span>
            ) : null}
          </div>
        )}
      </>
    )
  }

  const renderEmptyState = (isNative: boolean) => {
    const launch = (url: string) => {
      if (isNative) openNativeUrl(url)
      else void openCdpUrl(url, false)
    }
    return (
      <div className="m-auto flex max-w-sm flex-col items-center gap-3 px-6 py-10 text-center select-none">
        <Globe size={40} strokeWidth={1.25} className="text-muted-foreground/45" />
        <div>
          <p className="text-[13.5px] font-medium text-foreground/90">
            {isNative ? '桌面原生浏览器' : '实时受控浏览器'}
          </p>
          <p className="mt-0.5 text-xs text-muted-foreground">
            输入网址或 localhost:端口 打开实时页面；支持元素拾取、标注与 Agent 联动。
          </p>
        </div>

        <div className="flex flex-wrap items-center justify-center gap-1.5">
          {QUICK_LAUNCH_URLS.map((item) => (
            <button
              key={item.url}
              type="button"
              onClick={() => launch(item.url)}
              className="inline-flex h-6.5 items-center gap-1 rounded-full border border-border/80 bg-muted/45 px-2.5 text-[11px] text-foreground/85 transition-colors hover:border-primary/50 hover:bg-muted"
            >
              <span>{item.label}</span>
            </button>
          ))}
        </div>

        {recentUrls.length > 0 && (
          <div className="w-full pt-1">
            <div className="mb-1.5 flex items-center justify-center gap-1 text-[10.5px] text-muted-foreground">
              <Clock size={10.5} />
              <span>最近访问</span>
            </div>
            <div className="flex flex-wrap items-center justify-center gap-1.5">
              {recentUrls.map((entry) => (
                <button
                  key={entry.url}
                  type="button"
                  title={entry.url}
                  onClick={() => launch(entry.url)}
                  className="max-w-44 truncate rounded-md border border-border/60 bg-card/60 px-2 py-1 text-[11px] text-muted-foreground transition-colors hover:border-primary/40 hover:text-foreground"
                >
                  {entry.label}
                </button>
              ))}
            </div>
          </div>
        )}

        <p className="pt-1 text-[10.5px] text-muted-foreground/75">
          快捷键：Ctrl/⌘+L 地址栏 · Ctrl/⌘+Shift+C 拾取元素 · Alt+←/→ 前进后退
        </p>
        {statusError ? <p className="text-xs text-destructive">{statusError}</p> : null}
      </div>
    )
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      {/* Row 1: Native-style Browser Tab Strip */}
      {(inNativeMode ? nativeTabs.length > 0 : tabs.length > 0) && (
        <div className="flex h-8 shrink-0 items-center gap-1 border-b border-border/60 bg-background px-1.5">
          <div className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto">
            {inNativeMode
              ? nativeTabs.map((tab) => {
                  const active = tab.id === activeNativeTabId
                  // #34: a dormant card keeps the URL visible (greyed, restorable) —
                  // passive reclaim must never delete user tabs or their history.
                  const dormant = Boolean(tab.dormant) && Boolean(tab.url)
                  const bucket = nativeLogsByTab[tab.id]
                  const errCount = bucket
                    ? bucket.console.filter((c) => c.level === 'error' || c.level === 'exception')
                        .length + bucket.network.filter((n) => n.failed).length
                    : 0
                  return (
                    <div
                      key={tab.id}
                      className={`group flex h-6.5 max-w-44 min-w-24 shrink-0 items-center gap-1.5 rounded-md px-2 text-[11.5px] transition-colors ${
                        active
                          ? 'bg-muted text-foreground'
                          : 'text-muted-foreground hover:bg-muted/50 hover:text-foreground'
                      }`}
                    >
                      {dormant ? (
                        <button
                          type="button"
                          onClick={() => {
                            // Restore path: re-activate the card and force a navigate,
                            // so the Rust side transparently rebuilds the view (#20 path).
                            if (pickMode && tauriInvoke) {
                              void invokePanelBrowser({
                                action: 'pick_stop',
                                tabId: activeNativeTabId,
                              }).catch(() => {})
                            }
                            setPickMode(false)
                            setPickedElement(null)
                            nativeSnapshotRef.current = null
                            setNativeError('')
                            setActiveNativeId(tab.id)
                          }}
                          className="flex min-w-0 flex-1 items-center gap-1 text-left opacity-60 hover:opacity-100"
                          title={`已休眠 · ${tab.url}（点击恢复）`}
                        >
                          <Moon size={10.5} strokeWidth={1.7} className="shrink-0" />
                          <span className="min-w-0 truncate">{tab.label}</span>
                          <span className="shrink-0 text-[10px] text-muted-foreground">
                            已休眠·点击恢复
                          </span>
                        </button>
                      ) : (
                        <button
                          type="button"
                          onClick={() => {
                            if (pickMode && tauriInvoke) {
                              void invokePanelBrowser({
                                action: 'pick_stop',
                                tabId: activeNativeTabId,
                              }).catch(() => {})
                            }
                            setPickMode(false)
                            setPickedElement(null)
                            nativeSnapshotRef.current = null
                            setActiveNativeId(tab.id)
                          }}
                          className="min-w-0 flex-1 truncate text-left"
                          title={tab.url || tab.label}
                        >
                          {tab.url ? tab.label : `${tab.label}`}
                        </button>
                      )}
                      {errCount > 0 ? (
                        <span className="size-1.5 shrink-0 rounded-full bg-destructive" title={`${errCount} 条异常`} />
                      ) : null}
                      <button
                        type="button"
                        aria-label={`关闭 ${tab.label}`}
                        onClick={() => handleCloseNativeTab(tab.id)}
                        className="inline-flex size-4 shrink-0 items-center justify-center rounded opacity-60 hover:bg-background/60 hover:opacity-100"
                      >
                        <X size={10.5} strokeWidth={1.7} />
                      </button>
                    </div>
                  )
                })
              : tabs.map((tab) => {
                  const errCount = (tab.consoleErrors ?? 0) + (tab.networkFailed ?? 0)
                  return (
                    <div
                      key={tab.id}
                      className={`group flex h-6.5 max-w-48 min-w-24 shrink-0 items-center gap-1.5 rounded-md px-2 text-[11.5px] transition-colors ${
                        tab.active
                          ? 'bg-muted text-foreground'
                          : 'text-muted-foreground hover:bg-muted/50 hover:text-foreground'
                      }`}
                    >
                      <button
                        type="button"
                        onClick={() => void handleActivateCdpTab(tab.id)}
                        title={tab.url}
                        className="min-w-0 flex-1 truncate text-left"
                      >
                        {tabHostLabel(tab.url, tab.title)}
                      </button>
                      {errCount > 0 ? (
                        <span className="size-1.5 shrink-0 rounded-full bg-destructive" title={`${errCount} 条异常`} />
                      ) : null}
                      <button
                        type="button"
                        aria-label="关闭标签页"
                        onClick={() => void handleCloseCdpTab(tab.id)}
                        className="inline-flex size-4 shrink-0 items-center justify-center rounded opacity-60 hover:bg-background/60 hover:opacity-100"
                      >
                        <X size={10.5} strokeWidth={1.7} />
                      </button>
                    </div>
                  )
                })}

            <button
              type="button"
              aria-label="新建标签页"
              title="新建标签页"
              disabled={inNativeMode && nativeTabs.length >= MAX_NATIVE_TABS}
              onClick={handleStartNewTab}
              className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-35"
            >
              <Plus size={13} strokeWidth={1.7} />
            </button>
          </div>
        </div>
      )}

      {/* Row 2: Compact Chrome-like Address & Action Toolbar */}
      <div
        ref={toolbarRef}
        className="relative flex h-9 shrink-0 items-center gap-0.5 border-b border-border/70 bg-background px-1.5"
      >
        <button
          type="button"
          aria-label="后退"
          title="后退"
          disabled={!canBack}
          onClick={handleBack}
          className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground outline-none transition-colors hover:bg-muted hover:text-foreground disabled:pointer-events-none disabled:opacity-30"
        >
          <ChevronLeft size={15} strokeWidth={1.6} />
        </button>
        <button
          type="button"
          aria-label="前进"
          title="前进"
          disabled={!canForward}
          onClick={handleForward}
          className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground outline-none transition-colors hover:bg-muted hover:text-foreground disabled:pointer-events-none disabled:opacity-30"
        >
          <ChevronRight size={15} strokeWidth={1.6} />
        </button>
        <button
          type="button"
          aria-label={activeNativeLoading ? '停止加载' : '刷新页面'}
          title={activeNativeLoading ? '停止加载' : '刷新'}
          disabled={opening || !canReload}
          onClick={handleRefresh}
          className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground outline-none transition-colors hover:bg-muted hover:text-foreground disabled:pointer-events-none disabled:opacity-30"
        >
          {activeNativeLoading ? (
            <X size={13.5} strokeWidth={1.8} />
          ) : (
            <RotateCw size={13.5} strokeWidth={1.6} className={opening ? 'animate-spin' : ''} />
          )}
        </button>

        <form onSubmit={handleSubmitAddress} className="min-w-0 flex-1 px-1">
          <input
            ref={addressInputRef}
            type="text"
            value={addressDraft}
            aria-label="浏览器地址"
            placeholder={pendingNewTab ? '在新标签页打开网址或搜索词，回车确认' : '输入网址、localhost:端口 或关键词搜索'}
            onChange={(event) => setAddressDraft(event.target.value)}
            onFocus={(event) => {
              setAddressFocused(true)
              if (event.currentTarget.value) event.currentTarget.select()
            }}
            onBlur={() => {
              setAddressFocused(false)
              if (!addressDraft.trim()) setPendingNewTab(false)
            }}
            className="h-6.5 w-full rounded-full border border-border-accent/70 bg-muted/45 px-3 text-center text-[12px] text-foreground outline-none transition-colors placeholder:text-muted-foreground focus:border-muted-foreground/55 focus:bg-card focus:text-left"
          />
        </form>

        {inNativeMode && activeNativeUrl && Math.abs(activeNativeZoom - 1) > 0.01 && (
          <button
            type="button"
            title="点击恢复 100% 缩放 (Ctrl+0)"
            onClick={() => handleSetNativeZoom(1.0)}
            className="inline-flex h-6 shrink-0 items-center rounded border border-border/70 bg-muted/50 px-1.5 font-mono text-[10.5px] text-muted-foreground tabular-nums hover:bg-muted hover:text-foreground"
          >
            {Math.round(activeNativeZoom * 100)}%
          </button>
        )}

        <button
          type="button"
          aria-label="控制台与网络日志"
          title={
            statusError
              ? `${statusError}（点击展开/收起完整错误）`
              : `Console (${telemetry.consoleErrors} 错) / Network (${telemetry.networkFailed} 失败)`
          }
          disabled={!hasActivePage}
          onClick={() => {
            if (statusError) {
              setStatusErrorExpanded((cur) => !cur)
              return
            }
            setDevtoolsTab((cur) => (cur ? null : 'console'))
          }}
          className={`relative inline-flex size-7 shrink-0 items-center justify-center rounded-md outline-none transition-colors disabled:pointer-events-none disabled:opacity-30 ${
            devtoolsTab
              ? 'bg-muted text-foreground'
              : 'text-muted-foreground hover:bg-muted hover:text-foreground'
          }`}
        >
          <TerminalSquare size={13.5} strokeWidth={1.6} />
          <span
            className={`pointer-events-none absolute end-0.5 bottom-0.5 rounded px-0.5 text-[9px] leading-none font-medium tabular-nums ${
              totalIssueCount > 0 || statusError
                ? 'bg-destructive text-destructive-foreground'
                : 'bg-background/90 text-muted-foreground'
            }`}
          >
            {statusError && totalIssueCount === 0 ? '!' : totalIssueCount}
          </span>
        </button>

        <BrowserPasswordPopover
          url={activeTab?.url ?? ''}
          agentId={agentKey}
          tabId={activeTab?.id}
          enabled={!inNativeMode && visible && hasLiveCdpPage}
          onFeedback={(msg) => setActionFeedback(msg)}
        />

        <button
          type="button"
          aria-label="拾取页面元素"
          title={pickMode ? '退出元素拾取 (Esc)' : '拾取页面元素并插入对话'}
          disabled={!hasActivePage}
          onClick={handleTogglePickMode}
          className={`inline-flex size-7 shrink-0 items-center justify-center rounded-md outline-none transition-colors disabled:pointer-events-none disabled:opacity-30 ${
            pickMode
              ? 'bg-primary text-primary-foreground'
              : 'text-muted-foreground hover:bg-muted hover:text-foreground'
          }`}
        >
          <Crosshair size={13.5} strokeWidth={1.7} />
        </button>

        <button
          type="button"
          aria-label="截图标注"
          title="截图标注发给 Agent"
          disabled={!canAnnotate}
          onClick={() => void handleStartAnnotate()}
          className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground outline-none transition-colors hover:bg-muted hover:text-foreground disabled:pointer-events-none disabled:opacity-30"
        >
          <Pencil size={13} strokeWidth={1.7} />
        </button>

        {hasDesktopShell && (
          <button
            type="button"
            title={
              inNativeMode
                ? '当前为桌面原生 WebView（点击切换为 Agent 共享受控模式）'
                : '当前为 Agent 共享受控模式（点击切回桌面原生 WebView）'
            }
            onClick={toggleDesktopBrowserMode}
            className={`inline-flex h-6.5 shrink-0 items-center gap-1 rounded-md border px-2 text-[11px] font-medium transition-colors ${
              inNativeMode
                ? 'border-border bg-muted/60 text-foreground hover:bg-muted'
                : 'border-primary/40 bg-primary/10 text-primary hover:bg-primary/15'
            }`}
          >
            {inNativeMode ? <Globe size={11.5} /> : <Bot size={11.5} />}
            <span>{inNativeMode ? '原生' : '受控'}</span>
          </button>
        )}

        <button
          type="button"
          aria-label="更多操作"
          title="视口、接管控制、权限与 Chrome 连接"
          aria-expanded={openMenu === 'more'}
          onClick={() => setOpenMenu((cur) => (cur === 'more' ? null : 'more'))}
          className={`inline-flex size-7 shrink-0 items-center justify-center rounded-md outline-none transition-colors ${
            openMenu === 'more'
              ? 'bg-muted text-foreground'
              : 'text-muted-foreground hover:bg-muted hover:text-foreground'
          }`}
        >
          <MoreHorizontal size={14.5} strokeWidth={1.6} />
        </button>

        {/* More / Settings Popover */}
        {openMenu === 'more' && (
          <div
            data-native-overlay="browser-menu"
            onContextMenu={(e) => e.preventDefault()}
            className="absolute end-2 top-full z-30 mt-1 w-64 rounded-xl border border-border-accent bg-popover p-1.5 text-popover-foreground shadow-[var(--shadow-popover)]"
          >
            <button
              type="button"
              onClick={() =>
                void handleSetControlMode(
                  control.mode === 'human' ? 'agent' : 'human',
                  control.mode === 'human' ? '' : '用户手动接管',
                )
              }
              className="mb-1 flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-menu-hover"
            >
              <span className="inline-flex items-center gap-2">
                {control.mode === 'human' ? <Bot size={13} /> : <Hand size={13} />}
                <span>{control.mode === 'human' ? '交还控制权给 Agent' : '人工接管（暂停 Agent）'}</span>
              </span>
            </button>

            <div className="my-1 border-t border-border/60" />
            <div className="flex items-center gap-1 px-2 py-1 text-[10.5px] font-medium text-muted-foreground">
              <Shield size={11} />
              <span>Agent 写入权限策略</span>
            </div>
            <div className="mb-1.5 flex flex-col gap-0.5 px-1">
              {POLICY_OPTIONS.map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  onClick={() => void handleSetPolicy(opt.id)}
                  className={`flex items-center justify-between rounded-md px-2 py-1 text-left text-[11.5px] transition-colors hover:bg-menu-hover ${
                    policyMode === opt.id ? 'bg-menu-hover font-medium text-foreground' : 'text-muted-foreground'
                  }`}
                  title={opt.desc}
                >
                  <span>{opt.label}</span>
                  {policyMode === opt.id ? <span className="text-[10px] text-primary">当前</span> : null}
                </button>
              ))}
            </div>

            {!inNativeMode && (
              <>
                <div className="my-1 border-t border-border/60" />
                <div className="px-2 py-1 text-[10.5px] font-medium text-muted-foreground">
                  画面视口模式
                </div>
                <div className="mb-1.5 grid grid-cols-2 gap-1 px-1">
                  <button
                    type="button"
                    disabled={!hasLiveCdpPage}
                    onClick={() => void handleSelectViewportMode('auto')}
                    className={`flex items-center justify-center gap-1 rounded-md border px-1.5 py-1 text-[11px] disabled:opacity-40 ${
                      viewportMode === 'auto'
                        ? 'border-primary/60 bg-primary/10 font-medium text-foreground'
                        : 'border-border/70 text-muted-foreground hover:bg-menu-hover'
                    }`}
                  >
                    <Maximize2 size={11} />
                    <span>自适应铺满</span>
                  </button>
                  {VIEWPORT_PRESETS.map((preset) => (
                    <button
                      key={preset.id}
                      type="button"
                      disabled={!hasLiveCdpPage}
                      onClick={() => void handleSelectViewportMode(preset.id)}
                      className={`flex items-center justify-center gap-1 rounded-md border px-1.5 py-1 text-[11px] disabled:opacity-40 ${
                        viewportMode === preset.id
                          ? 'border-primary/60 bg-primary/10 font-medium text-foreground'
                          : 'border-border/70 text-muted-foreground hover:bg-menu-hover'
                      }`}
                    >
                      {preset.id === 'desktop' ? (
                        <Laptop size={11} />
                      ) : preset.id === 'tablet' ? (
                        <Tablet size={11} />
                      ) : (
                        <Smartphone size={11} />
                      )}
                      <span>{preset.label}</span>
                    </button>
                  ))}
                </div>

                <div className="my-1 border-t border-border/60" />
                <div className="px-2 py-1 text-[10.5px] font-medium text-muted-foreground">
                  浏览器后端连接
                </div>
                <div className="mb-1.5 flex flex-col gap-1 px-1.5">
                  <div className="grid grid-cols-2 gap-1">
                    <button
                      type="button"
                      onClick={() => void handleSwitchBackend('managed')}
                      className={`rounded-md border px-2 py-1 text-[11px] ${
                        backend.mode === 'managed'
                          ? 'border-primary/60 bg-primary/10 font-medium text-foreground'
                          : 'border-border/70 text-muted-foreground hover:bg-menu-hover'
                      }`}
                    >
                      托管浏览器
                    </button>
                    <button
                      type="button"
                      onClick={() => void handleSwitchBackend('external', externalCdpInput)}
                      className={`rounded-md border px-2 py-1 text-[11px] ${
                        backend.mode === 'external'
                          ? 'border-primary/60 bg-primary/10 font-medium text-foreground'
                          : 'border-border/70 text-muted-foreground hover:bg-menu-hover'
                      }`}
                    >
                      本机 Chrome
                    </button>
                  </div>
                  <input
                    type="text"
                    value={externalCdpInput}
                    onChange={(e) => setExternalCdpInput(e.target.value)}
                    placeholder="http://127.0.0.1:9222"
                    className="h-6.5 w-full rounded border border-border/80 bg-muted/40 px-2 text-[11px] text-foreground outline-none focus:border-primary/60"
                  />
                </div>
              </>
            )}
            <div className="my-1 border-t border-border/60" />

            <button
              type="button"
              disabled={!currentExternalUrl}
              onClick={() => {
                if (currentExternalUrl) {
                  void navigator.clipboard?.writeText(currentExternalUrl).catch(() => {})
                  setActionFeedback('已复制当前网址')
                }
                setOpenMenu(null)
              }}
              className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-menu-hover disabled:opacity-40"
            >
              <Copy size={13} strokeWidth={1.5} />
              <span>复制当前网址</span>
            </button>

            {currentExternalUrl ? (
              <a
                href={currentExternalUrl}
                target="_blank"
                rel="noreferrer"
                onClick={() => setOpenMenu(null)}
                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-menu-hover"
              >
                <ExternalLink size={13} strokeWidth={1.5} />
                <span>在外部浏览器打开</span>
              </a>
            ) : null}

            {hasDesktopShell && (
              <button
                type="button"
                onClick={() => {
                  setOpenMenu(null)
                  toggleDesktopBrowserMode()
                }}
                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-menu-hover"
              >
                <Globe size={13} strokeWidth={1.5} />
                <span>{preferNativeWebview ? '切回共享受控浏览器' : '切换到桌面原生 WebView'}</span>
              </button>
            )}
          </div>
        )}
        {activeNativeLoading && (
          <div className="pointer-events-none absolute inset-x-0 bottom-0 h-[2px] overflow-hidden bg-transparent">
            <div
              className="h-full bg-primary transition-[width] duration-150 ease-out"
              style={{ width: `${Math.max(8, Math.min(98, Math.round(activeNativeProgress * 100)))}%` }}
            />
          </div>
        )}
      </div>

      {/* Contextual Control Banner — ONLY shown when Agent is actively acting or Human Takeover is active */}
      {showControlBanner && (
        <div
          className={`flex shrink-0 items-center justify-between gap-2 border-b px-2.5 py-1 text-[11.5px] ${
            control.mode === 'human_requested'
              ? 'border-amber-500/40 bg-amber-500/15 text-amber-200'
              : control.mode === 'human'
                ? 'border-amber-500/30 bg-amber-500/10 text-foreground'
                : 'border-primary/25 bg-primary/10 text-foreground'
          }`}
        >
          <div className="flex min-w-0 items-center gap-1.5">
            {control.mode === 'human_requested' ? (
              <AlertTriangle size={13} className="shrink-0 text-amber-400" />
            ) : control.mode === 'human' ? (
              <Hand size={13} className="shrink-0 text-amber-400" />
            ) : (
              <Bot size={13} className="shrink-0 text-primary" />
            )}
            <span className="truncate">
              {control.mode === 'human_requested'
                ? `Agent 请求人工介入：${control.reason || '请完成登录或验证后交还'}`
                : control.mode === 'human'
                  ? '人工接管中（Agent 写入操作已暂停）'
                  : `Agent 正在${formatActionLabel(control.active_action)}…`}
            </span>
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            {control.mode === 'agent' ? (
              <button
                type="button"
                onClick={() => void handleSetControlMode('human', '用户手动接管')}
                className="inline-flex h-5.5 items-center gap-1 rounded border border-border/80 bg-background/80 px-2 text-[11px] font-medium text-foreground hover:bg-muted"
              >
                <Hand size={11} />
                <span>接管</span>
              </button>
            ) : (
              <button
                type="button"
                onClick={() => void handleSetControlMode('agent')}
                className="inline-flex h-5.5 items-center gap-1 rounded bg-primary px-2 text-[11px] font-medium text-primary-foreground hover:opacity-90"
              >
                <Bot size={11} />
                <span>交还给 Agent</span>
              </button>
            )}
          </div>
        </div>
      )}

      {actionFeedback && (
        <div className="border-b border-border/50 bg-primary/10 px-3 py-1 text-[11px] text-foreground">
          {actionFeedback}
        </div>
      )}

      {nativeTabsNotice && (
        <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border/50 bg-muted/60 px-3 py-1 text-[11px] text-foreground">
          <span className="flex min-w-0 items-center gap-1.5">
            <Moon size={12} className="shrink-0 text-muted-foreground" />
            <span className="truncate">{nativeTabsNotice}</span>
          </span>
          <button
            type="button"
            aria-label="关闭提示"
            onClick={() => setNativeTabsNotice('')}
            className="shrink-0 text-muted-foreground hover:text-foreground"
          >
            <X size={12} />
          </button>
        </div>
      )}

      {nativeFallbackNotice && (
        <div className="flex shrink-0 items-center justify-between gap-2 border-b border-amber-500/40 bg-amber-500/10 px-3 py-1 text-[11px] text-foreground">
          <span className="flex min-w-0 items-center gap-1.5">
            <AlertTriangle size={12} className="shrink-0 text-amber-400" />
            <span className="truncate">{nativeFallbackNotice}</span>
          </span>
          <button
            type="button"
            aria-label="关闭提示"
            onClick={() => setNativeFallbackNotice('')}
            className="shrink-0 text-muted-foreground hover:text-foreground"
          >
            <X size={12} />
          </button>
        </div>
      )}

      {statusError && statusErrorExpanded && (
        <div className="shrink-0 border-b border-destructive/40 bg-destructive/10 px-3 py-1.5 text-[11px] text-destructive">
          <div className="flex items-center justify-between gap-2">
            <span className="font-medium">浏览器状态错误</span>
            <button
              type="button"
              aria-label="收起错误详情"
              onClick={() => setStatusErrorExpanded(false)}
              className="shrink-0 text-muted-foreground hover:text-foreground"
            >
              <X size={12} />
            </button>
          </div>
          <p className="mt-0.5 max-h-24 overflow-y-auto whitespace-pre-wrap break-all select-text">
            {statusError}
          </p>
          <div className="mt-1 flex items-center justify-end gap-2">
            <button
              type="button"
              disabled={!hasActivePage}
              onClick={() => {
                setStatusErrorExpanded(false)
                setDevtoolsTab('console')
              }}
              className="rounded border border-border/80 bg-background/70 px-1.5 py-0.5 text-[10.5px] text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-40"
            >
              查看 Console / Network 日志
            </button>
          </div>
        </div>
      )}

      {/* Main 100% Full-Bleed Viewport Stage */}
      {inNativeMode ? (
        activeNativeUrl ? (
          <div className="relative flex min-h-0 flex-1 flex-col bg-background">
            {nativeError ? (
              <div className="flex shrink-0 items-center justify-between border-b border-border/60 bg-panel/60 px-3 py-1.5 text-xs text-destructive">
                <span className="truncate">{nativeError}</span>
                <button
                  type="button"
                  onClick={() => setNativeError('')}
                  className="ms-2 shrink-0 text-muted-foreground hover:text-foreground"
                >
                  <X size={12} />
                </button>
              </div>
            ) : null}

            {pickMode && (
              <div className="flex shrink-0 items-center justify-between border-b border-primary/30 bg-primary/10 px-2.5 py-1 text-[11px] text-foreground">
                <span>元素拾取模式：悬停预览蓝框，点击页面任意元素获取选择器与截图</span>
                <button
                  type="button"
                  onClick={handleTogglePickMode}
                  className="text-muted-foreground hover:text-foreground"
                >
                  退出
                </button>
              </div>
            )}

            {overlayOpen || openMenu ? (
              <div className="m-auto px-4 text-center text-xs text-muted-foreground">
                <p>菜单或弹窗打开期间已暂时收起原生视图</p>
                {overlayOpen && !openMenu && overlayCause ? (
                  <p className="mt-1.5 text-[11px] text-amber-300">
                    已持续收起 {Math.round(OVERLAY_STUCK_MS / 1000)} 秒，遮挡元素：
                    <code className="ms-1 rounded bg-muted/70 px-1 py-0.5 font-mono text-[10.5px]">
                      {overlayCause}
                    </code>
                  </p>
                ) : null}
              </div>
            ) : annotatingFrame ? (
              <div className="relative min-h-0 flex-1">
                <BrowserAnnotator
                  baseDataUrl={annotatingFrame.dataUrl}
                  width={annotatingFrame.width}
                  height={annotatingFrame.height}
                  onCancel={() => setAnnotatingFrame(null)}
                  onConfirm={handleConfirmAnnotation}
                />
              </div>
            ) : (
              <div ref={nativeHostRef} className="min-h-0 flex-1" />
            )}

            {/* Non-overlapping Picked Element confirmation bar (stays visible below native GTK overlay) */}
            {pickedElement && !annotatingFrame && renderPickedElementCard(false)}

            {/* Collapsible Bottom DevTools Drawer in Native Mode (flex sibling so native view resizes cleanly above it) */}
            {devtoolsTab && !annotatingFrame && (
              <div className="flex h-48 shrink-0 flex-col border-t border-border bg-card/95">
                <div className="flex h-8 shrink-0 items-center justify-between border-b border-border/70 px-2 text-[11px]">
                  <div className="flex items-center gap-1">
                    <button
                      type="button"
                      onClick={() => setDevtoolsTab('console')}
                      className={`rounded px-2 py-0.5 font-medium ${
                        devtoolsTab === 'console'
                          ? 'bg-muted text-foreground'
                          : 'text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      Console ({consoleLogs.length})
                      {telemetry.consoleErrors > 0 ? (
                        <span className="ms-1 text-destructive tabular-nums">· {telemetry.consoleErrors} 错</span>
                      ) : null}
                    </button>
                    <button
                      type="button"
                      onClick={() => setDevtoolsTab('network')}
                      className={`rounded px-2 py-0.5 font-medium ${
                        devtoolsTab === 'network'
                          ? 'bg-muted text-foreground'
                          : 'text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      Network ({networkLogs.length})
                      {telemetry.networkFailed > 0 ? (
                        <span className="ms-1 text-destructive tabular-nums">· {telemetry.networkFailed} 失败</span>
                      ) : null}
                    </button>
                  </div>
                  <div className="flex items-center gap-1">
                    {totalIssueCount > 0 && (
                      <button
                        type="button"
                        onClick={handleSendDevtoolsErrorsToAgent}
                        className="inline-flex h-5.5 items-center gap-1 rounded bg-destructive/15 px-2 text-[10.5px] font-medium text-destructive hover:bg-destructive/25"
                      >
                        <Send size={10.5} />
                        <span>发给 Agent 修复</span>
                      </button>
                    )}
                    <button
                      type="button"
                      title="清空日志"
                      onClick={() => {
                        setNativeLogsByTab((prev) => ({
                          ...prev,
                          [activeNativeTabId]: { console: [], network: [] },
                        }))
                      }}
                      className="inline-flex size-5.5 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                    >
                      <Trash2 size={11.5} />
                    </button>
                    <button
                      type="button"
                      title="收起面板"
                      onClick={() => setDevtoolsTab(null)}
                      className="inline-flex size-5.5 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                    >
                      <X size={12} />
                    </button>
                  </div>
                </div>
                <div className="min-h-0 flex-1 overflow-y-auto px-2 py-1 font-mono text-[11px]">
                  {devtoolsTab === 'console' ? (
                    consoleLogs.length === 0 ? (
                      <p className="py-4 text-center text-muted-foreground">暂无 Console 日志</p>
                    ) : (
                      <div className="flex flex-col gap-1">
                        {consoleLogs
                          .slice(-80)
                          .reverse()
                          .map((entry, idx) => (
                            <div
                              key={`${entry.ts_ms}-${idx}`}
                              className={`rounded px-1.5 py-0.5 break-all ${
                                entry.level === 'error' || entry.level === 'exception'
                                  ? 'bg-destructive/10 text-destructive'
                                  : entry.level === 'warning'
                                    ? 'bg-amber-500/10 text-amber-300'
                                    : 'text-foreground/85'
                              }`}
                            >
                              <span className="me-1.5 opacity-70">[{entry.level}]</span>
                              <span>{entry.text}</span>
                            </div>
                          ))}
                      </div>
                    )
                  ) : networkLogs.length === 0 ? (
                    <p className="py-4 text-center text-muted-foreground">暂无 Network 请求</p>
                  ) : (
                    <div className="flex flex-col gap-1">
                      {networkLogs
                        .slice(-80)
                        .reverse()
                        .map((entry) => (
                          <div
                            key={entry.request_id}
                            className={`flex items-center gap-2 rounded px-1.5 py-0.5 ${
                              entry.failed ? 'bg-destructive/10 text-destructive' : 'text-foreground/85'
                            }`}
                          >
                            <span className="w-10 shrink-0 font-semibold">{entry.method}</span>
                            <span className="w-11 shrink-0 tabular-nums">
                              {entry.status ?? (entry.failed ? 'ERR' : '...')}
                            </span>
                            <span className="min-w-0 flex-1 truncate" title={entry.url}>
                              {entry.url}
                            </span>
                            <span className="shrink-0 opacity-60 tabular-nums">
                              {entry.duration_ms != null ? `${entry.duration_ms}ms` : ''}
                            </span>
                          </div>
                        ))}
                    </div>
                  )}
                </div>
              </div>
            )}
          </div>
        ) : (
          renderEmptyState(true)
        )
      ) : fallbackIframeUrl ? (
        <div className="flex min-h-0 flex-1">
          <iframe
            key={`${fallbackIframeUrl}:${iframeReloadSeq}`}
            src={fallbackIframeUrl}
            title="页面预览"
            className="h-full w-full border-0 bg-white"
          />
        </div>
      ) : hasLiveCdpPage ? (
        <div className="relative flex min-h-0 flex-1 flex-col">
          {cdpMessage ? (
            <div className="flex items-center justify-between border-b border-border/60 bg-panel/60 px-3 py-1 text-[11px] text-destructive">
              <span className="truncate">{cdpMessage}</span>
              <button
                type="button"
                onClick={() => setCdpMessage('')}
                className="ms-2 shrink-0 text-muted-foreground hover:text-foreground"
              >
                <X size={12} />
              </button>
            </div>
          ) : null}

          {pickMode && (
            <div className="flex items-center justify-between border-b border-primary/30 bg-primary/10 px-2.5 py-1 text-[11px] text-foreground">
              <span>元素拾取模式：悬停实时预览盒模型与尺寸，点击锁定元素并发送给 Agent</span>
              <button
                type="button"
                onClick={() => {
                  setPickMode(false)
                  setHoveredElement(null)
                  setPickedElement(null)
                }}
                className="text-muted-foreground hover:text-foreground"
              >
                退出
              </button>
            </div>
          )}

          <div
            ref={stageRef}
            onContextMenu={(e) => e.preventDefault()}
            className={`relative flex min-h-0 flex-1 overflow-hidden ${
              viewportMode === 'auto'
                ? 'bg-white'
                : 'items-center justify-center bg-panel/30 p-3'
            }`}
          >
            {viewportMode === 'auto' ? (
              <div className="relative h-full w-full">
                <canvas
                  ref={canvasRef}
                  tabIndex={0}
                  aria-label="受控浏览器画布"
                  onContextMenu={(e) => e.preventDefault()}
                  onPointerMove={handlePointerMove}
                  onPointerLeave={handlePointerLeave}
                  onPointerDown={handlePointerDown}
                  onPointerUp={handlePointerUp}
                  onWheel={handleWheel}
                  onKeyDown={handleKeyDown}
                  onPaste={handlePaste}
                  className={`block h-full w-full bg-white outline-none ${
                    pickMode ? 'cursor-crosshair' : ''
                  }`}
                />
                {renderCdpBoxOverlay()}
                <BrowserGhostHud
                  viewport={viewport}
                  latestAction={latestAgentAction}
                  actionTrail={agentActionTrail}
                  pendingApproval={pendingApproval}
                  resolvingApprovalId={resolvingApprovalId}
                  onApprove={(id) => {
                    setResolvingApprovalId(id)
                    void fetch(apiUrl(`/api/browser/approvals/${encodeURIComponent(id)}`), {
                      method: 'POST',
                      headers: { 'content-type': 'application/json' },
                      body: JSON.stringify({ approved: true }),
                    })
                      .then((r) => {
                        if (r.ok) setPendingApproval((cur) => (cur?.approval_id === id ? null : cur))
                      })
                      .catch(() => {})
                      .finally(() => setResolvingApprovalId((c) => (c === id ? null : c)))
                  }}
                  onReject={(id) => {
                    setResolvingApprovalId(id)
                    void fetch(apiUrl(`/api/browser/approvals/${encodeURIComponent(id)}`), {
                      method: 'POST',
                      headers: { 'content-type': 'application/json' },
                      body: JSON.stringify({ approved: false }),
                    })
                      .then((r) => {
                        if (r.ok) setPendingApproval((cur) => (cur?.approval_id === id ? null : cur))
                      })
                      .catch(() => {})
                      .finally(() => setResolvingApprovalId((c) => (c === id ? null : c)))
                  }}
                />
              </div>
            ) : (
              <>
                <div
                  className="relative flex max-h-full max-w-full items-center justify-center"
                  style={{ aspectRatio: `${viewport.width} / ${viewport.height}` }}
                >
                  <canvas
                    ref={canvasRef}
                    tabIndex={0}
                    aria-label="受控浏览器画布"
                    style={{ aspectRatio: `${viewport.width} / ${viewport.height}` }}
                    onContextMenu={(e) => e.preventDefault()}
                    onPointerMove={handlePointerMove}
                    onPointerLeave={handlePointerLeave}
                    onPointerDown={handlePointerDown}
                    onPointerUp={handlePointerUp}
                    onWheel={handleWheel}
                    onKeyDown={handleKeyDown}
                    onPaste={handlePaste}
                    className={`max-h-full max-w-full rounded-md border border-border/70 bg-white shadow-lg outline-none ${
                      pickMode ? 'cursor-crosshair border-primary/70' : ''
                    }`}
                  />
                  {renderCdpBoxOverlay()}
                  <BrowserGhostHud
                    viewport={viewport}
                    latestAction={latestAgentAction}
                    actionTrail={agentActionTrail}
                    pendingApproval={pendingApproval}
                    resolvingApprovalId={resolvingApprovalId}
                    onApprove={(id) => {
                      setResolvingApprovalId(id)
                      void fetch(apiUrl(`/api/browser/approvals/${encodeURIComponent(id)}`), {
                        method: 'POST',
                        headers: { 'content-type': 'application/json' },
                        body: JSON.stringify({ approved: true }),
                      })
                        .then((r) => {
                          if (r.ok) setPendingApproval((cur) => (cur?.approval_id === id ? null : cur))
                        })
                        .catch(() => {})
                        .finally(() => setResolvingApprovalId((c) => (c === id ? null : c)))
                    }}
                    onReject={(id) => {
                      setResolvingApprovalId(id)
                      void fetch(apiUrl(`/api/browser/approvals/${encodeURIComponent(id)}`), {
                        method: 'POST',
                        headers: { 'content-type': 'application/json' },
                        body: JSON.stringify({ approved: false }),
                      })
                        .then((r) => {
                          if (r.ok) setPendingApproval((cur) => (cur?.approval_id === id ? null : cur))
                        })
                        .catch(() => {})
                        .finally(() => setResolvingApprovalId((c) => (c === id ? null : c)))
                    }}
                  />
                </div>
                <button
                  type="button"
                  onClick={() => void handleSelectViewportMode('auto')}
                  className="absolute top-2 right-2 z-10 inline-flex items-center gap-1.5 rounded-full border border-border bg-popover/90 px-2.5 py-1 text-[11px] text-popover-foreground shadow backdrop-blur-xs hover:bg-muted"
                >
                  <span className="tabular-nums">
                    {viewport.width}×{viewport.height}
                  </span>
                  <span className="text-primary">恢复铺满</span>
                </button>
              </>
            )}

            {renderPickedElementCard(true)}
          </div>

          {/* Collapsible Bottom DevTools Drawer (0 height when closed) */}
          {devtoolsTab && (
            <div className="flex h-52 shrink-0 flex-col border-t border-border bg-card/95">
              <div className="flex h-8 shrink-0 items-center justify-between border-b border-border/70 px-2 text-[11px]">
                <div className="flex items-center gap-1">
                  <button
                    type="button"
                    onClick={() => setDevtoolsTab('console')}
                    className={`rounded px-2 py-0.5 font-medium ${
                      devtoolsTab === 'console'
                        ? 'bg-muted text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    Console ({consoleLogs.length})
                    {telemetry.consoleErrors > 0 ? (
                      <span className="ms-1 text-destructive tabular-nums">· {telemetry.consoleErrors} 错</span>
                    ) : null}
                  </button>
                  <button
                    type="button"
                    onClick={() => setDevtoolsTab('network')}
                    className={`rounded px-2 py-0.5 font-medium ${
                      devtoolsTab === 'network'
                        ? 'bg-muted text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    Network ({networkLogs.length})
                    {telemetry.networkFailed > 0 ? (
                      <span className="ms-1 text-destructive tabular-nums">· {telemetry.networkFailed} 失败</span>
                    ) : null}
                  </button>
                </div>
                <div className="flex items-center gap-1">
                  {totalIssueCount > 0 && (
                    <button
                      type="button"
                      onClick={handleSendDevtoolsErrorsToAgent}
                      className="inline-flex h-5.5 items-center gap-1 rounded bg-destructive/15 px-2 text-[10.5px] font-medium text-destructive hover:bg-destructive/25"
                    >
                      <Send size={10.5} />
                      <span>发给 Agent 修复</span>
                    </button>
                  )}
                  <button
                    type="button"
                    title="清空日志"
                    onClick={() => void fetchDevtoolsLogs(true)}
                    className="inline-flex size-5.5 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                  >
                    <Trash2 size={11.5} />
                  </button>
                  <button
                    type="button"
                    title="收起面板"
                    onClick={() => setDevtoolsTab(null)}
                    className="inline-flex size-5.5 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                  >
                    <X size={12} />
                  </button>
                </div>
              </div>

              <div className="min-h-0 flex-1 overflow-y-auto px-2 py-1 font-mono text-[11px]">
                {logsLoading && consoleLogs.length === 0 && networkLogs.length === 0 ? (
                  <p className="py-4 text-center text-muted-foreground">读取调试日志中…</p>
                ) : devtoolsTab === 'console' ? (
                  consoleLogs.length === 0 ? (
                    <p className="py-4 text-center text-muted-foreground">暂无 Console 日志</p>
                  ) : (
                    <div className="flex flex-col gap-1">
                      {consoleLogs
                        .slice(-80)
                        .reverse()
                        .map((entry, idx) => (
                          <div
                            key={`${entry.ts_ms}-${idx}`}
                            className={`rounded px-1.5 py-0.5 break-all ${
                              entry.level === 'error' || entry.level === 'exception'
                                ? 'bg-destructive/10 text-destructive'
                                : entry.level === 'warning'
                                  ? 'bg-amber-500/10 text-amber-300'
                                  : 'text-foreground/85'
                            }`}
                          >
                            <span className="me-1.5 opacity-70">[{entry.level}]</span>
                            <span>{entry.text}</span>
                            {entry.url ? (
                              <span className="ms-1.5 opacity-55">
                                {entry.url}
                                {entry.line ? `:${entry.line}` : ''}
                              </span>
                            ) : null}
                          </div>
                        ))}
                    </div>
                  )
                ) : networkLogs.length === 0 ? (
                  <p className="py-4 text-center text-muted-foreground">暂无 Network 请求</p>
                ) : (
                  <div className="flex flex-col gap-1">
                    {networkLogs
                      .slice(-80)
                      .reverse()
                      .map((entry) => (
                        <div
                          key={entry.request_id}
                          className={`flex items-center gap-2 rounded px-1.5 py-0.5 ${
                            entry.failed ? 'bg-destructive/10 text-destructive' : 'text-foreground/85'
                          }`}
                        >
                          <span className="w-10 shrink-0 font-semibold">{entry.method}</span>
                          <span className="w-11 shrink-0 tabular-nums">
                            {entry.status ?? (entry.failed ? 'ERR' : '...')}
                          </span>
                          <span className="min-w-0 flex-1 truncate" title={entry.url}>
                            {entry.url}
                          </span>
                          <span className="shrink-0 opacity-60 tabular-nums">
                            {entry.duration_ms != null ? `${entry.duration_ms}ms` : ''}
                          </span>
                        </div>
                      ))}
                  </div>
                )}
              </div>
            </div>
          )}

          {annotatingFrame && (
            <BrowserAnnotator
              baseDataUrl={annotatingFrame.dataUrl}
              width={annotatingFrame.width}
              height={annotatingFrame.height}
              onCancel={() => setAnnotatingFrame(null)}
              onConfirm={handleConfirmAnnotation}
            />
          )}
        </div>
      ) : (
        renderEmptyState(false)
      )}
    </div>
  )
}
