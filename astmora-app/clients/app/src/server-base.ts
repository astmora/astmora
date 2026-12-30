export type ConnectionMode = 'local' | 'server'

export type ConnectionProfile = {
  mode: ConnectionMode
  localUrl: string
  serverUrl: string
  workspace?: string
  readOnly?: boolean
  deviceId?: string
  deviceName?: string
  meshNodeId?: string
  meshHubUrl?: string
}

export const DEFAULT_MESH_HUB_URL = 'https://hub.astmora.ai'
export const AUTH_STATE_CHANGED_EVENT = 'astmora:auth-state-changed'
export const LOCAL_SERVER_READY_EVENT = 'astmora:local-server-ready'

export function notifyAuthStateChanged() {
  if (typeof window === 'undefined' || typeof window.dispatchEvent !== 'function' || typeof CustomEvent !== 'function') return
  window.dispatchEvent(new CustomEvent(AUTH_STATE_CHANGED_EVENT))
}

export function notifyLocalServerReady() {
  if (typeof window === 'undefined' || typeof window.dispatchEvent !== 'function' || typeof CustomEvent !== 'function') return
  window.dispatchEvent(new CustomEvent(LOCAL_SERVER_READY_EVENT))
}

const PROFILE_STORAGE_KEY = 'astmora.connection-profile'
const DEFAULT_LOCAL_URL = 'http://127.0.0.1:8000'

type TauriGlobals = {
  __TAURI_INTERNALS__?: {
    invoke?: unknown
    metadata?: {
      currentWindow?: { label?: unknown }
      currentWebview?: { label?: unknown }
    }
  }
  __TAURI__?: { core?: { invoke?: unknown } }
}

function tauriGlobals(): TauriGlobals | null {
  if (typeof window === 'undefined') return null
  return window as unknown as TauriGlobals
}

/**
 * 桌面控制命令（`get_desktop_web_access_state` / `list_shared_hosts` / `desktop_window_control` …）
 * 只在 `capabilities/default.json` 授权的 webview label 上可用。
 * 面板浏览器（`panel-*` 子 webview）、宠物窗等受限上下文同样注入了 Tauri 桥，但命令会被 ACL 拒绝，
 * 因此「有桥」不等于「已授权」，必须分开判断。
 */
const DESKTOP_CONTROL_WEBVIEW_LABELS = new Set(['main'])

function isAuthorizedDesktopLabel(label: string): boolean {
  return DESKTOP_CONTROL_WEBVIEW_LABELS.has(label) || label.startsWith('remote-')
}

let desktopCommandsDenied = false
let cachedDesktopLocalServerReady: boolean | null = null

/** 桥是否存在（不保证命令被授权）。 */
export function isTauriBridgePresent(): boolean {
  const win = tauriGlobals()
  if (!win) return false
  return (
    typeof win.__TAURI_INTERNALS__?.invoke === 'function' ||
    typeof win.__TAURI__?.core?.invoke === 'function'
  )
}

/** 当前 webview label（Tauri 主框架初始化脚本注入，未注入时为空串）。 */
export function desktopWebviewLabel(): string {
  const meta = tauriGlobals()?.__TAURI_INTERNALS__?.metadata
  const webviewLabel = meta?.currentWebview?.label
  if (typeof webviewLabel === 'string' && webviewLabel) return webviewLabel
  const windowLabel = meta?.currentWindow?.label
  return typeof windowLabel === 'string' ? windowLabel : ''
}

export type DesktopBridgeState = 'none' | 'restricted' | 'authorized'

/**
 * 桌面桥状态：
 * - `none`：普通浏览器，没有 Tauri 注入；
 * - `restricted`：有桥但当前上下文未获授权（面板浏览器 / 受限子 webview / iframe / 已被 ACL 拒绝）；
 * - `authorized`：宿主桌面主窗口，可安全调用桌面命令。
 */
export function desktopBridgeState(): DesktopBridgeState {
  if (!isTauriBridgePresent()) return 'none'
  if (desktopCommandsDenied) return 'restricted'
  if (typeof window !== 'undefined' && window.top && window.top !== window) return 'restricted'
  const label = desktopWebviewLabel()
  // 老版本外壳没有 metadata 时退回「有桥即视为可用」，仍由运行时 ACL 探测兜底。
  if (!label) return 'authorized'
  return isAuthorizedDesktopLabel(label) ? 'authorized' : 'restricted'
}

/** 当前上下文是否被授权调用桌面控制命令。 */
export function isTauriDesktopAuthorized(): boolean {
  return desktopBridgeState() === 'authorized'
}

/** 一旦某条命令被 ACL 拒绝，后续所有桌面命令直接短路，避免 IPC 失败风暴。 */
export function markDesktopCommandsDenied() {
  desktopCommandsDenied = true
}

export function isDesktopCommandsDenied(): boolean {
  return desktopCommandsDenied
}

/** 仅供测试 / 重新连接宿主时复位授权缓存。 */
export function resetDesktopAuthCache() {
  desktopCommandsDenied = false
  cachedDesktopLocalServerReady = null
}

/** 标记本机桌面端后台服务已就绪（由 `desktop://local-server-ready` 或 IPC 状态更新）。 */
export function markDesktopLocalServerReady() {
  const wasNotReady = cachedDesktopLocalServerReady === false
  cachedDesktopLocalServerReady = true
  if (wasNotReady) {
    notifyLocalServerReady()
  }
}

/** 返回本机桌面端后台服务是否已确认就绪（旧版桌面端未上报该字段时默认视为就绪）。 */
export function isDesktopLocalServerReady(): boolean {
  return cachedDesktopLocalServerReady !== false
}

/**
 * 在原生桌面端启动早期，如果当前连接依赖本机 daemon（主机模式或 Mesh 回环隧道）且
 * Rust 侧明确报告 `local_server_ready === false`，前端应短暂等待就绪事件 / IPC，
 * 避免在 Windows 端口尚未监听时并发发出 15+ 请求撞上 2s/次的 TCP 连接拒绝队列风暴。
 */
export function shouldWaitForLocalDesktopServer(): boolean {
  if (!isTauriDesktop()) return false
  if (cachedDesktopLocalServerReady !== false) return false
  const profile = getConnectionProfile()
  if (!profile || profile.mode === 'local') return true
  return Boolean(resolveActiveMeshTarget())
}

/**
 * 历史 API：语义收紧为「桌面控制能力已授权」。
 * 受限上下文返回 false，让所有桌面专属卡片统一走 Web 降级分支。
 */
export function isTauriDesktop(): boolean {
  return isTauriDesktopAuthorized()
}

/**
 * 是否处于「纯 Web 浏览器」上下文（远程/局域网浏览器打开工作台）。
 *
 * 服务端 `web_access.rs` 的 `is_forbidden_web_control_route` 在 Web 访问模式下
 * 对 `/api/pair/devices` 与 `/api/mesh/*`（除 `/api/mesh/status`）一律 403 —— 这是有意的
 * 安全设计。前端在明知不可用的上下文里发请求只会产生注定失败的网络噪音（每次页面
 * 加载 3 条 console error），因此控制类调用必须先经本守卫短路：
 *
 * - 授权桌面上下文（`isTauriDesktop()` 为 true，含主窗口）：照常请求；
 * - 受限 Tauri 上下文（面板浏览器子 webview 等，`desktopBridgeState()==='restricted'`）：
 *   同样无权访问控制类路由，短路；
 * - 纯浏览器 / SSR / node 测试环境：短路。
 *
 * 注意这与 `components/apps/api.ts` 的 `isLocalBrowserContext` 语义相反（那个判定
 * 「可扫描本机应用」），不要混用。
 */
export function isWebBrowserContext(): boolean {
  return !isTauriDesktop()
}

/**
 * 当前上下文是否允许向服务端发起设备控制 / Mesh 节点管理类请求。
 *
 * 服务端 `web_access.rs::is_trusted_web_control_allowed` 已放开本机/内网/Mesh 同源浏览器
 * 以及通过 Web 访问口令认证的远程会话，仅拒绝跨站 CSRF、DNS 重绑定和未认证公网来源。
 * 因此前端仅对以下上下文短路零请求：
 * - 受限 Tauri 面板浏览器子 webview（`desktopBridgeState() === 'restricted'`）；
 * - 无真实浏览器 `http:`/`https:` 页面的 SSR / 裸 Node 环境。
 */
export function isDeviceControlAllowedInContext(): boolean {
  if (desktopBridgeState() === 'restricted') return false
  if (isTauriDesktopAuthorized()) return true
  if (typeof window === 'undefined') return false
  const proto = window.location?.protocol
  return proto === 'http:' || proto === 'https:'
}

/**
 * 设备控制类 API 在浏览器上下文的统一降级文案（与 403 语义保持一致，
 * 不暴露服务端内部路由细节）。
 */
export const DEVICE_CONTROL_WEB_ONLY_HINT =
  '设备控制仅限宿主机器本机、内网同源浏览器或原生桌面端查看，当前上下文已自动跳过该请求'

function assertDesktopControlContext(caller: string): void {
  if (!isDeviceControlAllowedInContext()) {
    // 与服务端 403 的中文语义保持一致（见 listPairedDevices 的 403 分支）。
    throw new ApiHttpError(403, `${caller}：${DEVICE_CONTROL_WEB_ONLY_HINT}`)
  }
}

export class DesktopCommandDeniedError extends Error {
  readonly code = 'desktop-command-denied'

  constructor(message = '当前上下文不允许执行桌面控制命令') {
    super(message)
    this.name = 'DesktopCommandDeniedError'
  }
}

export class DesktopCommandUnsupportedError extends Error {
  readonly code = 'desktop-command-unsupported'

  constructor(message = '当前桌面客户端版本暂不支持该功能，请更新桌面端后重试') {
    super(message)
    this.name = 'DesktopCommandUnsupportedError'
  }
}

const ACL_DENIED_PATTERN =
  /not allowed by ACL|not allowed on any window|not allowed on window|not allowed on origin|Command .* not allowed|not allowed\.\s*Command not found/i

export function errorText(caught: unknown): string {
  if (typeof caught === 'string') return caught
  if (caught instanceof Error) return caught.message || ''
  if (caught && typeof caught === 'object' && 'message' in caught) {
    return String((caught as { message?: unknown }).message ?? '')
  }
  return String(caught ?? '')
}

/** 错误是否属于「命令未被授权」（ACL 拒绝 / 受限上下文短路）。 */
export function isDesktopCommandDenied(caught: unknown): boolean {
  if (caught instanceof DesktopCommandDeniedError) return true
  if (caught instanceof DesktopCommandUnsupportedError) return false
  return ACL_DENIED_PATTERN.test(errorText(caught))
}

export function isDesktopCommandUnsupported(caught: unknown): boolean {
  return caught instanceof DesktopCommandUnsupportedError
}

const INTERNAL_NOISE_PATTERNS: RegExp[] = [
  /Command\s+\S+\s+not allowed by ACL/gi,
  /not allowed by ACL/gi,
  /panicked at[^\n]*/gi,
  /called `[^`]*` on an? `[^`]*`/gi,
  /(?<![:\w])(?:\/[\w.@+-]+){2,}\/?/g,
]

/** 抹掉内部实现细节（Rust 命令名、绝对路径、panic 文本），只留下可读的简短原因。 */
export function sanitizeErrorText(raw: string, max = 60): string {
  let text = (raw ?? '').split('\n')[0] ?? ''
  for (const pattern of INTERNAL_NOISE_PATTERNS) {
    text = text.replace(pattern, '')
  }
  text = text.replace(/\s{2,}/g, ' ').replace(/^[\s:：,，-]+|[\s:：,，-]+$/g, '')
  if (text.length > max) text = `${text.slice(0, max)}…`
  return text
}

/** 把任意 IPC / 网络异常归一化为可展示的中文短句，绝不外露内部报错原文。 */
export function describeDesktopError(caught: unknown, fallback = '操作失败'): string {
  if (isDesktopCommandDenied(caught)) {
    return '当前上下文不允许执行该桌面操作，请在宿主机器的原生桌面端进行'
  }
  const brief = sanitizeErrorText(errorText(caught))
  return brief ? `${fallback}：${brief}` : fallback
}

function normalizeBase(raw?: string | null): string {
  const trimmed = (raw ?? '').trim().replace(/\/+$/, '')
  if (!trimmed) return ''
  if (trimmed.startsWith('http://') || trimmed.startsWith('https://')) {
    return trimmed
  }
  return ''
}

export function isLoopbackUrl(raw?: string | null): boolean {
  const norm = normalizeBase(raw)
  if (!norm) return false
  try {
    const hostname = new URL(norm).hostname.toLowerCase().replace(/^\[|\]$/g, '')
    return hostname === 'localhost' || hostname === '::1' || hostname.startsWith('127.')
  } catch {
    return false
  }
}

export function getConnectionProfile(): ConnectionProfile | null {
  try {
    const raw = localStorage.getItem(PROFILE_STORAGE_KEY)
    if (!raw) return null
    const parsed = JSON.parse(raw) as Partial<ConnectionProfile>
    const mode: ConnectionMode = parsed.mode === 'local' ? 'local' : 'server'
    return {
      mode,
      localUrl: normalizeBase(parsed.localUrl) || (isTauriBridgePresent() ? DEFAULT_LOCAL_URL : ''),
      serverUrl: normalizeBase(parsed.serverUrl) || '',
      workspace: typeof parsed.workspace === 'string' ? parsed.workspace : undefined,
      readOnly: parsed.readOnly === true,
      deviceId: typeof parsed.deviceId === 'string' ? parsed.deviceId : undefined,
      deviceName: typeof parsed.deviceName === 'string' ? parsed.deviceName : undefined,
      meshNodeId: typeof parsed.meshNodeId === 'string' ? parsed.meshNodeId : undefined,
      meshHubUrl: typeof parsed.meshHubUrl === 'string' ? parsed.meshHubUrl : undefined,
    }
  } catch {
    return null
  }
}

export function saveConnectionProfile(profile: ConnectionProfile) {
  try {
    localStorage.setItem(PROFILE_STORAGE_KEY, JSON.stringify(profile))
  } catch {
    // ignore storage quota errors
  }
}

export function clearConnectionProfile() {
  try {
    localStorage.removeItem(PROFILE_STORAGE_KEY)
  } catch {
    // ignore
  }
}

export function activeRuntimeBaseUrl(): string {
  const profile = getConnectionProfile()
  if (profile) {
    if (profile.mode === 'local') {
      const local = normalizeBase(profile.localUrl)
      if (local) return local
      const envBase = normalizeBase(import.meta.env?.VITE_API_BASE_URL)
      if (envBase) return envBase
      return isTauriBridgePresent() ? DEFAULT_LOCAL_URL : ''
    }
    const server = normalizeBase(profile.serverUrl)
    if (server) return server
  }
  const envBase = normalizeBase(import.meta.env?.VITE_API_BASE_URL)
  if (envBase) return envBase
  // Embedded Tauri desktop builds load from tauri://localhost or http://tauri.localhost
  // (no Vite /api proxy), so default directly to the local runtime before profile hydration.
  if (isTauriBridgePresent()) {
    return DEFAULT_LOCAL_URL
  }
  return ''
}

export function localRuntimeBaseUrl(): string {
  const profile = getConnectionProfile()
  const local = normalizeBase(profile?.localUrl)
  if (local) return local
  const envBase = normalizeBase(import.meta.env?.VITE_API_BASE_URL)
  if (envBase) return envBase
  if (isTauriBridgePresent()) return DEFAULT_LOCAL_URL
  return ''
}

export function localApiUrl(path: string): string {
  return localRuntimeBaseUrl() + path
}

/**
 * True when the current UI context has a real loopback local Astmora daemon on
 * this client computer (either Tauri desktop, an explicit loopback `localUrl`,
 * or a browser loaded directly from `http://127.0.0.1:*` / `http://localhost:*`).
 * Remote browsers on LAN/WAN hosts return `false` so they never spoof Host A's
 * `node_id` or write client caches to Host A's disk.
 */
export function hasLocalDaemonEndpoint(): boolean {
  if (isTauriBridgePresent()) return true
  const localBase = localRuntimeBaseUrl()
  if (localBase) return isLoopbackUrl(localBase)
  if (typeof window !== 'undefined' && window.location?.origin) {
    return isLoopbackUrl(window.location.origin)
  }
  return false
}

/**
 * Dual-Track Plugin Execution (`server_proxied` default vs `client_local` opt-in):
 * - In pure Local mode, plugins run on the local daemon as usual.
 * - In Attach / Server mode (`isConnectedToRemoteHost()`), plugins default to `server_proxied`
 *   (stateless frontend + backend proxied through the connected Host Server with cookie/WS/SSE
 *   rewriting so attached clients need zero local Python/Node deps and avoid SQLite conflicts).
 * - Individual plugins explicitly marked `client_local` (e.g. direct-LAN ops tools) execute on
 *   the local daemon and sync state/files via `Astmora Sync Protocol v1`.
 */
export type PluginRuntimeLocation = 'server_proxied' | 'client_local'

const pluginRuntimeLocationMap = new Map<string, PluginRuntimeLocation>()

export function syncPluginRuntimeLocations(
  plugins: Array<{
    manifest?: { id?: string; runtime_location?: string }
    runtime_location?: string
  }>,
): void {
  for (const item of plugins) {
    const id = item.manifest?.id?.trim()
    if (!id) continue
    const raw = (item.runtime_location || item.manifest?.runtime_location || '').trim().toLowerCase()
    pluginRuntimeLocationMap.set(
      id,
      raw === 'client_local' || raw === 'client' || raw === 'local'
        ? 'client_local'
        : 'server_proxied',
    )
  }
}

export function setPluginRuntimeLocationLocalCache(
  pluginId: string,
  location: PluginRuntimeLocation,
): void {
  const id = pluginId.trim()
  if (id) pluginRuntimeLocationMap.set(id, location)
}

export function getPluginRuntimeLocation(pluginId?: string | null): PluginRuntimeLocation {
  const id = pluginId?.trim()
  if (!id) return 'server_proxied'
  return pluginRuntimeLocationMap.get(id) ?? 'server_proxied'
}

export function extractPluginIdFromPath(path: string): string | null {
  const wbMatch = path.match(/^\/api\/apps\/workbench\/([^/?#]+)(?:\/|$|\?)/)
  if (wbMatch) {
    return decodeURIComponent(wbMatch[1])
  }
  const match = path.match(/^\/api\/plugins\/([^/?#]+)(?:\/|$|\?)/)
  if (!match) return null
  const seg = decodeURIComponent(match[1])
  if (
    seg === 'events' ||
    seg === 'skill' ||
    seg === 'local-modules' ||
    seg === 'sync' ||
    seg === 'external' ||
    seg === 'market'
  ) {
    return null
  }
  return seg
}

export function shouldRunPluginsLocally(pluginId?: string | null): boolean {
  if (!hasLocalDaemonEndpoint()) return false
  if (!isConnectedToRemoteHost()) return true
  if (!pluginId) return false
  return getPluginRuntimeLocation(pluginId) === 'client_local'
}

export function activePluginRuntimeBaseUrl(pluginId?: string | null): string {
  return shouldRunPluginsLocally(pluginId) ? localRuntimeBaseUrl() : activeRuntimeBaseUrl()
}

export function pluginApiUrl(path: string, pluginId?: string | null): string {
  const resolvedId = pluginId ?? extractPluginIdFromPath(path)
  return shouldRunPluginsLocally(resolvedId) ? localApiUrl(path) : apiUrl(path)
}

export function pluginWebsocketUrl(path: string, pluginId?: string | null): string {
  const resolvedId = pluginId ?? extractPluginIdFromPath(path)
  return shouldRunPluginsLocally(resolvedId) ? localWebsocketUrl(path) : websocketUrl(path)
}

/**
 * True when this client has a local Astmora daemon AND is currently connected to a
 * different remote Host A (LAN / WAN / Mesh P2P tunnel), so bidirectional P2P plugin
 * pack + data sync should run between this local daemon and Host A.
 */
export function isConnectedToRemoteHost(): boolean {
  if (!hasLocalDaemonEndpoint()) return false
  const activeBase = activeRuntimeBaseUrl()
  if (!activeBase) return false
  const localBase = localRuntimeBaseUrl()
  if (localBase) return activeBase !== localBase
  if (typeof window !== 'undefined' && window.location?.origin) {
    return normalizeBase(activeBase) !== normalizeBase(window.location.origin)
  }
  return true
}

export function apiUrl(path: string): string {
  return activeRuntimeBaseUrl() + path
}

/**
 * Appends `?device_token=<token>` for `<img>` / media URLs targeting a token-protected
 * remote Attach host (since HTML element requests bypass `window.fetch` header injection).
 */
export function appendActiveDeviceToken(rawUrl: string): string {
  const trimmed = rawUrl.trim()
  if (!trimmed) return trimmed
  const token = activeDeviceToken()
  if (!token) return trimmed
  try {
    const origin =
      typeof window !== 'undefined' && window.location?.origin
        ? window.location.origin
        : 'http://127.0.0.1'
    const parsed = new URL(trimmed, origin)
    if (!parsed.pathname.startsWith('/api/')) return trimmed
    const activeBase = activeRuntimeBaseUrl()
    const matchesActive = activeBase
      ? trimmed.startsWith(activeBase)
      : parsed.origin === origin
    if (!matchesActive) return trimmed
    if (!parsed.searchParams.has('device_token') && !parsed.searchParams.has('token')) {
      parsed.searchParams.set('device_token', token)
    }
    return trimmed.startsWith('/') ? `${parsed.pathname}${parsed.search}` : parsed.toString()
  } catch {
    return trimmed
  }
}

function configuredWebSocketBase(): string {
  const runtimeBase = activeRuntimeBaseUrl()
  if (runtimeBase) {
    return runtimeBase.replace(/^http/, 'ws')
  }
  const raw = import.meta.env.VITE_WS_BASE_URL?.trim() ?? ''
  if (!raw) return ''
  return raw.replace(/\/+$/, '').replace(/^http/, 'ws')
}

export function websocketUrl(path: string): string {
  const base = configuredWebSocketBase()
  if (base) {
    const url = new URL(path, base)
    url.protocol = url.protocol === 'https:' ? 'wss' : 'ws'
    const token = activeDeviceToken()
    if (token && !url.searchParams.has('token') && !url.searchParams.has('device_token')) {
      url.searchParams.set('token', token)
    }
    return url.toString()
  }
  const protocol = location.protocol === 'https:' ? 'wss' : 'ws'
  const url = new URL(`${protocol}://${location.host}${path}`)
  const token = activeDeviceToken()
  if (token && !url.searchParams.has('token') && !url.searchParams.has('device_token')) {
    url.searchParams.set('token', token)
  }
  return url.toString()
}

export function localWebsocketUrl(path: string): string {
  const localBase = localRuntimeBaseUrl()
  if (localBase) {
    const url = new URL(path, localBase.replace(/^http/, 'ws'))
    url.protocol = url.protocol === 'https:' ? 'wss' : 'ws'
    return url.toString()
  }
  const protocol = location.protocol === 'https:' ? 'wss' : 'ws'
  return new URL(`${protocol}://${location.host}${path}`).toString()
}

export type DesktopConnectionState = {
  mode: ConnectionMode
  active_base_url: string
  local_url: string
  server_url: string
  workspace: string | null
  read_only: boolean
  full_disk?: boolean
  device_id: string
  device_name: string
  mesh_node_id?: string | null
  mesh_hub_url?: string | null
  node_running: boolean
  local_server_ready?: boolean
  local_acp_agents: Array<{ id: string; name: string; available: boolean }>
}

async function tauriInvoke<T>(
  cmd: string,
  args?: Record<string, unknown>,
  opts?: { isolateAclDenial?: boolean },
): Promise<T> {
  // 受限上下文（面板浏览器 / 受限子 webview / 已被 ACL 拒绝）一律短路：不发 IPC、不产生 console error。
  if (!isTauriDesktopAuthorized()) {
    throw new DesktopCommandDeniedError()
  }
  const win = window as unknown as {
    __TAURI__?: { core?: { invoke?: (c: string, a?: Record<string, unknown>) => Promise<T> } }
    __TAURI_INTERNALS__?: { invoke?: (c: string, a?: Record<string, unknown>) => Promise<T> }
  }
  const invoke = win.__TAURI__?.core?.invoke ?? win.__TAURI_INTERNALS__?.invoke
  if (typeof invoke !== 'function') {
    throw new DesktopCommandDeniedError('Tauri IPC 不可用')
  }
  try {
    return await invoke(cmd, args)
  } catch (caught) {
    if (isDesktopCommandDenied(caught)) {
      const label = desktopWebviewLabel()
      // Optional / newer desktop commands invoked from an authorized main window on an older
      // desktop binary must NOT globally poison `desktopCommandsDenied` and break titlebar/core IPC.
      if (opts?.isolateAclDenial && label && isAuthorizedDesktopLabel(label)) {
        throw new DesktopCommandUnsupportedError()
      }
      markDesktopCommandsDenied()
      throw new DesktopCommandDeniedError()
    }
    throw caught
  }
}

export async function openNativeRemoteControlWindow(opts: {
  assetId: string
  title?: string
  isPhone?: boolean
  platform?: string
  source?: string
  display?: string
  displayId?: number
  preferChromium?: boolean
}): Promise<boolean> {
  if (!isTauriDesktop() || !opts.assetId.trim()) return false
  try {
    await tauriInvoke<string>('open_remote_control_window', {
      assetId: opts.assetId,
      title: opts.title ?? null,
      isPhone: opts.isPhone ?? false,
      platform: opts.platform ?? null,
      source: opts.source ?? null,
      display: opts.display ?? null,
      displayId: typeof opts.displayId === 'number' ? opts.displayId : null,
      preferChromium: typeof opts.preferChromium === 'boolean' ? opts.preferChromium : null,
    })
    return true
  } catch {
    return false
  }
}

function rawTauriInvoke<T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> | null {
  if (typeof window === 'undefined') return null
  const win = window as unknown as {
    __TAURI__?: { core?: { invoke?: (c: string, a?: Record<string, unknown>) => Promise<T> } }
    __TAURI_INTERNALS__?: { invoke?: (c: string, a?: Record<string, unknown>) => Promise<T> }
  }
  const invoke = win.__TAURI__?.core?.invoke ?? win.__TAURI_INTERNALS__?.invoke
  if (typeof invoke !== 'function') return null
  return invoke(cmd, args)
}

export async function resizeCurrentRemoteControlWindow(
  width: number,
  anchorRight = false,
): Promise<boolean> {
  if (!isTauriBridgePresent() || !Number.isFinite(width) || width < 280) return false
  const label = desktopWebviewLabel()
  if (label && !isAuthorizedDesktopLabel(label)) return false
  try {
    const call = rawTauriInvoke<void>('resize_remote_control_window', {
      width: Math.round(width),
      anchorRight,
    })
    if (!call) return false
    await call
    return true
  } catch {
    return false
  }
}

export async function setRemoteWindowPipMode(compact: boolean): Promise<boolean> {
  if (!isTauriBridgePresent()) return false
  const label = desktopWebviewLabel()
  if (label && !isAuthorizedDesktopLabel(label)) return false
  try {
    const call = rawTauriInvoke<void>('set_remote_window_pip_mode', {
      compact,
    })
    if (!call) return false
    await call
    return true
  } catch {
    return false
  }
}

export async function setRemoteKeyboardGrab(enabled: boolean): Promise<boolean> {
  if (!isTauriBridgePresent()) return false
  const label = desktopWebviewLabel()
  if (label && !isAuthorizedDesktopLabel(label)) return false
  try {
    const call = rawTauriInvoke<boolean>('set_remote_keyboard_grab', { enabled })
    if (!call) return false
    return Boolean(await call)
  } catch {
    return false
  }
}

export async function launchNativeRdp(
  host: string,
  port: number,
  title?: string,
  username?: string,
): Promise<{ ok: boolean; message: string }> {
  if (!isTauriBridgePresent()) {
    return { ok: false, message: '仅桌面客户端支持直接拉起原生 RDP' }
  }
  const label = desktopWebviewLabel()
  if (label && !isAuthorizedDesktopLabel(label)) {
    return { ok: false, message: '受限上下文禁止拉起外部客户端' }
  }
  try {
    const call = rawTauriInvoke<string>('launch_native_rdp', {
      host,
      port,
      title,
      username,
    })
    if (!call) return { ok: false, message: 'Tauri IPC 不可用' }
    const msg = await call
    return { ok: true, message: msg || `已拉起原生 RDP (${host}:${port})` }
  } catch (err) {
    return {
      ok: false,
      message: err instanceof Error ? err.message : String(err),
    }
  }
}

export async function controlCurrentDesktopWindow(
  action:
    | 'minimize'
    | 'toggle_maximize'
    | 'is_maximized'
    | 'start_dragging'
    | 'start_resize_se'
    | 'pin'
    | 'unpin'
    | 'toggle_always_on_top'
    | 'is_always_on_top'
    | 'close',
): Promise<Record<string, unknown> | null> {
  if (!isTauriBridgePresent()) return null
  const label = desktopWebviewLabel()
  if (label && !isAuthorizedDesktopLabel(label)) return null
  try {
    const call = rawTauriInvoke<Record<string, unknown>>('desktop_window_control', { action })
    if (call) {
      return await call
    }
  } catch {
    // Fall back to core Tauri window plugin commands below so window controls stay resilient.
  }
  try {
    if (action === 'start_dragging') {
      await rawTauriInvoke<void>('plugin:window|start_dragging')
      return { ok: true }
    }
    if (action === 'start_resize_se') {
      await rawTauriInvoke<void>('plugin:window|start_resize_dragging', { value: 'SouthEast' })
      return { ok: true }
    }
    if (action === 'minimize') {
      await rawTauriInvoke<void>('plugin:window|minimize')
      return { ok: true }
    }
    if (action === 'close') {
      await rawTauriInvoke<void>('plugin:window|close')
      return { ok: true }
    }
    if (action === 'toggle_maximize') {
      await rawTauriInvoke<void>('plugin:window|toggle_maximize')
      const maximized = Boolean(await rawTauriInvoke<boolean>('plugin:window|is_maximized'))
      return { ok: true, maximized }
    }
    if (action === 'is_maximized') {
      const maximized = Boolean(await rawTauriInvoke<boolean>('plugin:window|is_maximized'))
      return { maximized }
    }
    if (action === 'pin' || action === 'unpin') {
      const value = action === 'pin'
      await rawTauriInvoke<void>('plugin:window|set_always_on_top', { value })
      return { ok: true, always_on_top: value }
    }
    if (action === 'toggle_always_on_top') {
      const cur = Boolean(await rawTauriInvoke<boolean>('plugin:window|is_always_on_top'))
      const next = !cur
      await rawTauriInvoke<void>('plugin:window|set_always_on_top', { value: next })
      return { ok: true, always_on_top: next }
    }
    if (action === 'is_always_on_top') {
      const pinned = Boolean(await rawTauriInvoke<boolean>('plugin:window|is_always_on_top'))
      return { always_on_top: pinned }
    }
  } catch {
    return null
  }
  return null
}

export async function readDesktopClipboardText(): Promise<string | null> {
  if (isTauriDesktop()) {
    try {
      const text = await tauriInvoke<string | null>('read_clipboard_text')
      if (typeof text === 'string') return text
    } catch {
      // Fall back to Web Clipboard API below.
    }
  }
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.readText) {
      return await navigator.clipboard.readText()
    }
  } catch {
    // Ignore permission errors.
  }
  return null
}

export async function writeDesktopClipboardText(text: string): Promise<boolean> {
  if (isTauriDesktop()) {
    try {
      await tauriInvoke<void>('write_clipboard_text', { text })
      return true
    } catch {
      // Fall back to Web Clipboard API below.
    }
  }
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text)
      return true
    }
  } catch {
    // Fall back to legacy execCommand copy for non-HTTPS LAN HTTP contexts.
  }
  if (typeof document !== 'undefined' && document.body) {
    try {
      const ta = document.createElement('textarea')
      ta.value = text
      ta.setAttribute('readonly', '')
      ta.style.position = 'fixed'
      ta.style.top = '-9999px'
      ta.style.left = '-9999px'
      ta.style.opacity = '0'
      document.body.appendChild(ta)
      ta.focus()
      ta.select()
      ta.setSelectionRange(0, text.length)
      const copied = document.execCommand('copy')
      document.body.removeChild(ta)
      if (copied) return true
    } catch {
      // Ignore legacy clipboard fallback errors.
    }
  }
  return false
}

export async function hydrateDesktopConnectionProfile(timeoutMs = 2000): Promise<void> {
  if (!isTauriDesktop()) return
  await Promise.race([
    fetchDesktopConnectionState().then(() => undefined),
    new Promise<void>((resolve) => window.setTimeout(resolve, timeoutMs)),
  ])
}

export type DesktopWebAccessState = {
  enabled: boolean
  running: boolean
  port: number
  allow_lan: boolean
  require_token: boolean
  access_token: string
  session_ttl_secs?: number
  active_sessions_count?: number
  bind_address: string
  backend_base_url: string
  urls: string[]
  last_error: string | null
}

export type DesktopWebSession = {
  id: string
  ip: string
  device_label: string
  user_agent: string
  auth_mode: 'token' | 'open' | string
  created_at: number
  last_seen_at: number
  expires_at: number | null
  active: boolean
  is_local_desktop: boolean
}

export type SetDesktopWebAccessInput = {
  enabled: boolean
  port?: number
  allow_lan?: boolean
  require_token?: boolean
  access_token?: string
  session_ttl_secs?: number
  regenerate_token?: boolean
}

export async function fetchDesktopWebAccessState(): Promise<DesktopWebAccessState | null> {
  if (!isTauriDesktop()) return null
  return tauriInvoke<DesktopWebAccessState>('get_desktop_web_access_state')
}

export async function setDesktopWebAccess(
  input: SetDesktopWebAccessInput,
): Promise<DesktopWebAccessState> {
  if (!isTauriDesktop()) {
    throw new Error('Web 访问开关仅可在 Linux / Windows 原生桌面端操作')
  }
  return tauriInvoke<DesktopWebAccessState>('set_desktop_web_access', { input })
}

export async function fetchDesktopWebSessions(): Promise<DesktopWebSession[]> {
  if (!isTauriDesktop()) return []
  return tauriInvoke<DesktopWebSession[]>('list_desktop_web_sessions')
}

export async function revokeDesktopWebSession(sessionId: string): Promise<DesktopWebSession[]> {
  if (!isTauriDesktop()) {
    throw new Error('下线浏览器会话仅可在 Linux / Windows 原生桌面端操作')
  }
  return tauriInvoke<DesktopWebSession[]>('revoke_desktop_web_session', { sessionId })
}

export async function revokeAllDesktopWebSessions(): Promise<DesktopWebSession[]> {
  if (!isTauriDesktop()) {
    throw new Error('批量下线浏览器会话仅可在 Linux / Windows 原生桌面端操作')
  }
  return tauriInvoke<DesktopWebSession[]>('revoke_all_desktop_web_sessions')
}

export type DesktopPetState = {
  enabled: boolean
  visible: boolean
  native: boolean
}

export async function fetchDesktopPetState(): Promise<DesktopPetState | null> {
  if (!isTauriDesktop()) return null
  return tauriInvoke<DesktopPetState>('get_desktop_pet_state', undefined, {
    isolateAclDenial: true,
  })
}

export async function setDesktopPetEnabled(enabled: boolean): Promise<DesktopPetState> {
  if (!isTauriDesktop()) {
    throw new Error('桌宠开关仅可在原生桌面端操作')
  }
  return tauriInvoke<DesktopPetState>(
    'set_desktop_pet_enabled',
    { input: { enabled } },
    { isolateAclDenial: true },
  )
}

export async function fetchDesktopConnectionState(): Promise<DesktopConnectionState | null> {
  if (!isTauriDesktop()) return null
  try {
    const prevProfile = getConnectionProfile()
    const prevActiveBase = normalizeBase(activeRuntimeBaseUrl())
    const prevReady = cachedDesktopLocalServerReady
    const state = await tauriInvoke<DesktopConnectionState>('get_desktop_connection_state')
    const nextReady =
      typeof state.local_server_ready === 'boolean' ? state.local_server_ready : true
    cachedDesktopLocalServerReady = nextReady
    saveConnectionProfile({
      mode: state.mode,
      localUrl: state.local_url,
      serverUrl: state.server_url,
      workspace: state.workspace ?? undefined,
      readOnly: state.read_only,
      deviceId: state.device_id,
      deviceName: state.device_name,
      meshNodeId: state.mesh_node_id ?? undefined,
      meshHubUrl: state.mesh_hub_url ?? undefined,
    })
    if (prevReady === false && nextReady) {
      notifyLocalServerReady()
    }
    const nextActiveBase = normalizeBase(activeRuntimeBaseUrl())
    const spaceChanged =
      prevActiveBase !== nextActiveBase ||
      (prevProfile !== null &&
        (prevProfile.mode !== state.mode ||
          (prevProfile.meshNodeId || '') !== (state.mesh_node_id || '')))
    if (spaceChanged) {
      notifySpaceSwitched()
    }
    return state
  } catch {
    return null
  }
}

async function probeLocalHealthDirect(timeoutMs = 800): Promise<boolean> {
  if (typeof window === 'undefined' || typeof window.fetch !== 'function') return false
  const localUrl =
    getConnectionProfile()?.localUrl?.trim().replace(/\/+$/, '') || DEFAULT_LOCAL_URL
  const controller = new AbortController()
  const timer = globalThis.setTimeout(() => controller.abort(), timeoutMs)
  try {
    const resp = await window.fetch(`${localUrl}/health`, {
      method: 'GET',
      cache: 'no-store',
      signal: controller.signal,
    })
    return resp.ok
  } catch {
    return false
  } finally {
    globalThis.clearTimeout(timer)
  }
}

export async function pollDesktopLocalServerReady(): Promise<boolean> {
  if (!isTauriDesktop()) return true
  if (cachedDesktopLocalServerReady === true) return true
  const state = await fetchDesktopConnectionState()
  if (!state) return cachedDesktopLocalServerReady !== false
  if (typeof state.local_server_ready !== 'boolean' || state.local_server_ready) {
    cachedDesktopLocalServerReady = true
    return true
  }
  // Direct `/health` fallback unblocks the boot screen immediately if the local daemon (or
  // Windows SYSTEM task) is already healthy before Rust finishes flipping `local_server_ready`.
  if (await probeLocalHealthDirect(800)) {
    cachedDesktopLocalServerReady = true
    return true
  }
  return false
}

export async function switchDesktopConnectionMode(input: {
  mode: ConnectionMode
  server_url?: string
  local_url?: string
  workspace?: string
  read_only?: boolean
  full_disk?: boolean
  mesh_node_id?: string
  mesh_hub_url?: string
}): Promise<DesktopConnectionState | null> {
  if (isTauriDesktop()) {
    let timer: ReturnType<typeof setTimeout> | null = null
    const state = await Promise.race([
      tauriInvoke<DesktopConnectionState>('switch_desktop_connection_mode', {
        input,
      }),
      new Promise<never>((_, reject) => {
        timer = globalThis.setTimeout(
          () => reject(new Error('切换桌面连接模式超时，请重试')),
          10_000,
        )
      }),
    ]).finally(() => {
      if (timer != null) globalThis.clearTimeout(timer)
    })
    if (typeof state.local_server_ready === 'boolean') {
      cachedDesktopLocalServerReady = state.local_server_ready
    }
    saveConnectionProfile({
      mode: state.mode,
      localUrl: state.local_url,
      serverUrl: state.server_url,
      workspace: state.workspace ?? undefined,
      readOnly: state.read_only,
      deviceId: state.device_id,
      deviceName: state.device_name,
      meshNodeId: state.mesh_node_id ?? undefined,
      meshHubUrl: state.mesh_hub_url ?? undefined,
    })
    return state
  }
  const prev = getConnectionProfile()
  const nextLocalUrl =
    input.local_url !== undefined
      ? normalizeBase(input.local_url)
      : input.mode === 'local'
        ? ''
        : prev?.localUrl || ''
  const nextServerUrl =
    input.server_url !== undefined
      ? normalizeBase(input.server_url)
      : prev?.serverUrl || ''
  const nextIsMeshLoopback =
    input.mode === 'server' &&
    Boolean(nextServerUrl) &&
    isLoopbackUrl(nextServerUrl) &&
    nextServerUrl !== nextLocalUrl
  saveConnectionProfile({
    mode: input.mode,
    localUrl: nextLocalUrl,
    serverUrl: nextServerUrl,
    workspace: input.workspace ?? prev?.workspace,
    readOnly: input.read_only ?? prev?.readOnly ?? false,
    meshNodeId:
      input.mode === 'local'
        ? undefined
        : input.mesh_node_id !== undefined
          ? input.mesh_node_id || undefined
          : nextIsMeshLoopback
            ? prev?.meshNodeId
            : undefined,
    meshHubUrl:
      input.mode === 'local'
        ? undefined
        : input.mesh_hub_url !== undefined
          ? input.mesh_hub_url || undefined
          : nextIsMeshLoopback
            ? prev?.meshHubUrl
            : undefined,
  })
  return null
}

export type DaemonEndpointView = {
  url: string
  kind: string
  label: string
}

export type DaemonInfoView = {
  daemon_id: string
  name: string
  version: string
  os: string
  arch: string
  bind_addr: string
  port: number
  workspace_root: string
  endpoints: DaemonEndpointView[]
  acp_agents: string[]
  web_access_running: boolean
  web_access_urls: string[]
  require_remote_auth: boolean
  paired_devices_count: number
  node_id?: string
  hub_url?: string | null
  account_handle?: string | null
  mesh_status?: string
  mesh_relay_url?: string | null
}

export type MeshTunStatusView = {
  enabled: boolean
  running: boolean
  interface_name: string
  mesh_ip?: string | null
  cidr: string
  mtu: number
  peer_count: number
  tx_packets: number
  rx_packets: number
  tx_bytes: number
  rx_bytes: number
  last_error?: string | null
}

export type AuthProvidersInfo = {
  password: boolean
  email_code: boolean
  google: boolean
  github: boolean
  require_email_register?: boolean
}

export type AccountAuthStatusView = {
  require_auth: boolean
  authenticated: boolean
  account_id?: string | null
  account_handle?: string | null
  account_email?: string | null
  account_display_name?: string | null
  account_avatar_url?: string | null
  hub_url: string
  default_hub_url: string
  mesh_status: string
  node_id?: string
  device_name?: string
}

export type AuthProvidersResponse = {
  hub_url: string
  reachable: boolean
  allow_register: boolean
  auth_providers: AuthProvidersInfo
  error?: string
}

export type SendEmailCodeResult = {
  ok: boolean
  expires_in_secs: number
  cooldown_secs: number
  debug_code?: string | null
}

export type OAuthStartResult = {
  hub_url: string
  provider: 'google' | 'github' | string
  auth_url: string
  poll_id: string
  poll_secret: string
  expires_in_secs: number
}

export type OAuthPollResult = {
  status: 'pending' | 'completed' | 'failed' | 'expired' | string
  mesh?: MeshStatusView
  error?: string | null
}

export type HubNetConfigView = {
  enabled: boolean
  domain_suffix: string
  allow_self_claim_domain: boolean
}

export type MeshStatusView = {
  node_id: string
  device_name: string
  hub_url: string
  account_id?: string | null
  account_handle?: string | null
  account_email?: string | null
  account_display_name?: string | null
  account_avatar_url?: string | null
  auth_mode?: 'account' | 'none'
  status: string
  relay_url?: string | null
  mesh_ip?: string | null
  mesh_domain?: string | null
  hubnet?: HubNetConfigView
  hubnet_allow_inbound?: boolean
  web_remote_url?: string | null
  tun?: MeshTunStatusView | null
  last_error?: string | null
  active_tunnels: Array<{
    node_id: string
    local_url: string
    ws_url: string
    opened_at: string
  }>
}

export type MeshNodeSummary = {
  node_id: string
  account_id: string
  name: string
  mesh_ip?: string | null
  mesh_domain?: string | null
  direct_addrs?: string[]
  relay_url?: string | null
  os: string
  arch: string
  online: boolean
  last_seen_at: string
  capabilities: {
    hands?: boolean
    full_disk?: boolean
    acp_agents?: string[]
  }
  relation: 'self' | 'mesh_group' | 'peer' | 'group_peer'
  scopes: string[]
  mesh_group_ids?: string[]
}

export type MeshGroupRole = 'owner' | 'admin' | 'member'

export type MeshGroupMemberView = {
  group_id: string
  node_id: string
  account_id: string
  device_name?: string
  name?: string
  mesh_ip?: string | null
  direct_addrs?: string[]
  relay_url?: string | null
  os: string
  arch: string
  role: MeshGroupRole
  online: boolean
  joined_at: string
  last_seen_at: string
}

export type MeshGroupInviteView = {
  id: string
  group_id: string
  code?: string | null
  code_sealed?: string | null
  invite_uri?: string | null
  qr_svg?: string | null
  max_uses?: number | null
  used_count: number
  expires_at?: string | null
  created_at: string
  revoked_at?: string | null
}

export type MeshGroupView = {
  id: string
  name: string
  description: string
  is_account_default: boolean
  owner_node_id: string
  owner_account_id: string
  my_role: MeshGroupRole
  member_count: number
  online_count: number
  members: MeshGroupMemberView[]
  active_invite?: MeshGroupInviteView | null
  created_at: string
  updated_at: string
}

export type ControlInviteKind = 'one_time' | 'permanent'

export type ControlInviteView = {
  id: string
  host_node_id: string
  kind: ControlInviteKind
  code?: string | null
  code_sealed?: string | null
  version: number
  enabled: boolean
  used_count: number
  last_used_at?: string | null
  created_at: string
}

export type ControlInvitesResponse = {
  one_time?: ControlInviteView | null
  permanent?: ControlInviteView | null
}

export type OutboundControlSessionView = {
  session_id: string
  host_node_id: string
  host_name: string
  host_os: string
  host_arch: string
  invite_kind: ControlInviteKind
  created_at: string
}

export type InboundControlSessionView = {
  session_id: string
  controller_node_id: string
  controller_name: string
  invite_kind: ControlInviteKind
  invite_version: number
  connected_at: string
  active_streams: number
}

export type HubControlSessionView = {
  session_id: string
  host_node_id: string
  controller_node_id: string
  controller_name: string
  invite_kind: ControlInviteKind
  invite_version: number
  status: string
  created_at: string
  expires_at: string
}

export type ControlSessionsListResponse = {
  inbound: InboundControlSessionView[]
  outbound: OutboundControlSessionView[]
  hub_sessions: HubControlSessionView[]
}

export type MeshGrantView = {
  id: string
  owner_node_id: string
  owner_account_id: string
  peer_node_id: string
  peer_account_id: string
  scopes: string[]
  mode?: 'peer_grant' | 'same_owner'
  created_at: string
  revoked_at?: string | null
}

export type MeshPairInviteView = {
  code: string
  expires_at: string
  scopes: string[]
  mode?: 'peer_grant' | 'same_owner'
  pair_uri: string
  qr_svg: string
  qr_ascii: string
}

export type MeshPingReport = {
  rtt_ms: number
  path_kind: { Direct: string } | { Relay: string } | 'Unknown'
  server_observed_path: string
}

export type MeshTunnelView = {
  node_id: string
  local_url: string
  ws_url: string
}

export type PairingTicketView = {
  daemon_id: string
  name: string
  code: string
  expires_at: string
  ttl_secs: number
  endpoints: DaemonEndpointView[]
  pair_uri: string
  qr_svg: string
  qr_ascii: string
}

export type PairedDeviceView = {
  id: string
  name: string
  client_type: string
  os: string
  created_at: string
  last_seen_at: string
  revoked: boolean
}

export type PairExchangeResponse = {
  daemon_id: string
  daemon_name: string
  device_id: string
  device_token: string
  endpoints: DaemonEndpointView[]
}

export type ParsedPairingUri = {
  daemonId: string
  name: string
  code: string
  urls: string[]
}

export type SavedHostProfile = {
  id: string
  daemonId: string
  name: string
  activeUrl: string
  endpoints: DaemonEndpointView[]
  deviceId?: string
  deviceToken?: string
  nodeId?: string
  hubUrl?: string
  transport?: 'mesh' | 'direct_url'
  meshPathKind?: 'direct' | 'relay'
  lastLatencyMs?: number
  addedAt: string
  updatedAt: string
}

export type SharedEndpointDto = {
  url: string
  kind: string
  label: string
}

export type SharedHostDto = {
  id: string
  daemon_id: string
  name: string
  endpoints: SharedEndpointDto[]
  device_id?: string | null
  device_token?: string | null
  last_working_url?: string | null
  node_id?: string | null
  hub_url?: string | null
  transport?: string | null
  last_path_kind?: string | null
  last_rtt_ms?: number | null
  updated_at: string
}

export type SharedHostStoreDto = {
  active_host?: string | null
  hosts: SharedHostDto[]
}

export type ActiveSpaceSummary = {
  isRemote: boolean
  name: string
  daemonId?: string
  url: string
  host?: SavedHostProfile
}

export const SPACE_SWITCHED_EVENT = 'astmora:space-switched'
export const HOSTS_UPDATED_EVENT = 'astmora:hosts-updated'
export const OPEN_SPACE_SWITCHER_EVENT = 'astmora:open-space-switcher'

export function notifySpaceSwitched() {
  if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function' && typeof CustomEvent === 'function') {
    window.dispatchEvent(new CustomEvent(SPACE_SWITCHED_EVENT))
  }
}

export function notifyHostsUpdated() {
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(HOSTS_UPDATED_EVENT))
  }
}

export function openSpaceSwitcher() {
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(OPEN_SPACE_SWITCHER_EVENT))
  }
}

function toSharedHostDto(host: SavedHostProfile): SharedHostDto {
  return {
    id: host.id || host.daemonId,
    daemon_id: host.daemonId,
    name: host.name,
    endpoints: host.endpoints.map((ep) => ({
      url: ep.url,
      kind: ep.kind || '',
      label: ep.label || '',
    })),
    device_id: host.deviceId ?? null,
    device_token: host.deviceToken ?? null,
    last_working_url: normalizeBase(host.activeUrl) || null,
    node_id: host.nodeId ?? null,
    hub_url: host.hubUrl ?? null,
    transport: host.transport ?? (host.nodeId ? 'mesh' : 'direct_url'),
    last_path_kind: host.meshPathKind ?? null,
    last_rtt_ms: host.lastLatencyMs ?? null,
    updated_at: host.updatedAt || new Date().toISOString(),
  }
}

export function sanitizeRemoteEndpoints(
  endpoints: DaemonEndpointView[],
  fallbackUrl?: string,
): DaemonEndpointView[] {
  const deduped: DaemonEndpointView[] = []
  const seen = new Set<string>()
  const pushUnique = (ep: DaemonEndpointView) => {
    const url = normalizeBase(ep.url)
    if (!url) return
    const key = url.toLowerCase()
    if (seen.has(key)) return
    seen.add(key)
    deduped.push({
      url,
      kind: ep.kind || '',
      label: ep.label || '',
    })
  }
  for (const ep of endpoints) {
    pushUnique(ep)
  }
  const fallback = normalizeBase(fallbackUrl)
  if (fallback) {
    pushUnique({
      url: fallback,
      kind: isLoopbackUrl(fallback) ? 'loopback' : 'lan',
      label: fallback,
    })
  }
  const nonLoopback = deduped.filter(
    (ep) => ep.kind !== 'loopback' && !isLoopbackUrl(ep.url),
  )
  return nonLoopback.length > 0 ? nonLoopback : deduped
}

function sanitizeSavedHost(host: SavedHostProfile): SavedHostProfile {
  const rawEndpoints = Array.isArray(host.endpoints) ? host.endpoints : []
  const transport =
    host.transport ?? (host.nodeId ? 'mesh' : 'direct_url')
  const normalizedActive = normalizeBase(host.activeUrl)
  // Ephemeral Mesh loopback ports change on every daemon restart; never accumulate stale
  // dead `127.0.0.1:<port>` entries across reconnects.
  const prunedRaw =
    transport === 'mesh' && normalizedActive && isLoopbackUrl(normalizedActive)
      ? rawEndpoints.filter((ep) => ep.kind !== 'loopback' && !isLoopbackUrl(ep.url))
      : rawEndpoints
  const endpoints = sanitizeRemoteEndpoints(prunedRaw, normalizedActive)
  const hasNonLoopback = endpoints.some((ep) => ep.kind !== 'loopback' && !isLoopbackUrl(ep.url))
  const activeUrl =
    normalizedActive && (!hasNonLoopback || !isLoopbackUrl(normalizedActive))
      ? normalizedActive
      : endpoints[0]?.url || normalizedActive
  return {
    ...host,
    activeUrl,
    endpoints,
    transport,
  }
}

function fromSharedHostDto(
  dto: SharedHostDto,
  prev?: SavedHostProfile,
): SavedHostProfile | null {
  const rawEndpoints: DaemonEndpointView[] = Array.isArray(dto.endpoints)
    ? dto.endpoints
        .map((ep) => ({
          url: normalizeBase(ep.url),
          kind: ep.kind || '',
          label: ep.label || '',
        }))
        .filter((ep) => Boolean(ep.url))
    : []
  const endpoints = sanitizeRemoteEndpoints(
    rawEndpoints,
    normalizeBase(dto.last_working_url) || prev?.activeUrl,
  )
  const rawLastWorking = normalizeBase(dto.last_working_url)
  const hasNonLoopback = endpoints.some((ep) => ep.kind !== 'loopback' && !isLoopbackUrl(ep.url))
  const activeUrl =
    (rawLastWorking && (!hasNonLoopback || !isLoopbackUrl(rawLastWorking)) ? rawLastWorking : '') ||
    endpoints[0]?.url ||
    prev?.activeUrl ||
    ''
  const nodeId = dto.node_id ?? prev?.nodeId
  const transport =
    dto.transport === 'mesh' || nodeId
      ? 'mesh'
      : dto.transport === 'direct_url'
        ? 'direct_url'
        : prev?.transport
  if (!activeUrl && endpoints.length === 0 && !nodeId) return null
  const updated = dto.updated_at || new Date().toISOString()
  return sanitizeSavedHost({
    id: dto.id || dto.daemon_id || nodeId || '',
    daemonId: dto.daemon_id || dto.id || nodeId || '',
    name: dto.name || dto.daemon_id || dto.id || nodeId || 'Mesh Host',
    activeUrl,
    endpoints,
    deviceId: dto.device_id ?? prev?.deviceId,
    deviceToken: dto.device_token ?? prev?.deviceToken,
    nodeId,
    hubUrl: dto.hub_url ?? prev?.hubUrl,
    transport,
    meshPathKind:
      dto.last_path_kind === 'direct' || dto.last_path_kind === 'relay'
        ? dto.last_path_kind
        : prev?.meshPathKind,
    lastLatencyMs: dto.last_rtt_ms ?? prev?.lastLatencyMs,
    addedAt: prev?.addedAt || updated,
    updatedAt: updated,
  })
}

const SAVED_HOSTS_KEY = 'astmora.saved-hosts'

export function listSavedHosts(): SavedHostProfile[] {
  try {
    const raw = localStorage.getItem(SAVED_HOSTS_KEY)
    if (!raw) return []
    const parsed = JSON.parse(raw)
    if (!Array.isArray(parsed)) return []
    const valid = parsed.filter(
      (item): item is SavedHostProfile =>
        Boolean(item) &&
        typeof item === 'object' &&
        typeof item.daemonId === 'string' &&
        typeof item.activeUrl === 'string',
    )
    let healed = false
    const sanitized = valid.map((item) => {
      const next = sanitizeSavedHost(item)
      const prevLen = Array.isArray(item.endpoints) ? item.endpoints.length : 0
      if (next.activeUrl !== item.activeUrl || next.endpoints.length !== prevLen) {
        healed = true
      }
      return next
    })
    if (healed) {
      writeSavedHosts(sanitized)
    }
    return sanitized
  } catch {
    return []
  }
}

function writeSavedHosts(hosts: SavedHostProfile[]) {
  try {
    localStorage.setItem(SAVED_HOSTS_KEY, JSON.stringify(hosts))
  } catch {
    // ignore storage quota errors
  }
}

export async function hydrateSharedHosts(): Promise<SavedHostProfile[]> {
  const localHosts = listSavedHosts()
  if (!isTauriDesktop()) return localHosts
  const store = await tauriInvoke<SharedHostStoreDto>('list_shared_hosts')
  const localByDaemon = new Map(localHosts.map((h) => [h.daemonId, h]))
  const merged: SavedHostProfile[] = []
  const seenDaemonIds = new Set<string>()

  for (const dto of store.hosts ?? []) {
    const prev = localByDaemon.get(dto.daemon_id)
    const converted = fromSharedHostDto(dto, prev)
    if (!converted) continue
    merged.push(converted)
    seenDaemonIds.add(converted.daemonId)
  }

  for (const local of localHosts) {
    if (!seenDaemonIds.has(local.daemonId)) {
      merged.push(local)
      seenDaemonIds.add(local.daemonId)
      void tauriInvoke('upsert_shared_host', {
        host: toSharedHostDto(local),
      }).catch(() => undefined)
    }
  }

  writeSavedHosts(merged)
  notifyHostsUpdated()
  return merged
}

export async function hydrateDesktopEnvironment(timeoutMs = 2000): Promise<void> {
  if (isTauriDesktop()) {
    await Promise.all([
      hydrateDesktopConnectionProfile(timeoutMs),
      Promise.race([
        hydrateSharedHosts().catch(() => []),
        new Promise<SavedHostProfile[]>((resolve) =>
          window.setTimeout(() => resolve([]), timeoutMs),
        ),
      ]),
    ])
  }
  if (resolveActiveMeshTarget() && !shouldWaitForLocalDesktopServer()) {
    const healBudgetMs = Math.max(timeoutMs, 1500)
    await Promise.race([
      healActiveMeshTunnelIfStale({ probeTimeoutMs: 1200, notify: false }).catch(() => 'pending'),
      new Promise<void>((resolve) => window.setTimeout(resolve, healBudgetMs)),
    ])
  }
}

export function saveHostProfile(host: SavedHostProfile): SavedHostProfile[] {
  const cleanHost = sanitizeSavedHost(host)
  const existing = listSavedHosts()
  const idx = existing.findIndex(
    (item) => item.daemonId === cleanHost.daemonId || item.id === cleanHost.id,
  )
  const next = [...existing]
  if (idx >= 0) {
    next[idx] = cleanHost
  } else {
    next.unshift(cleanHost)
  }
  writeSavedHosts(next)
  notifyHostsUpdated()
  if (isTauriDesktop()) {
    void tauriInvoke('upsert_shared_host', {
      host: toSharedHostDto(cleanHost),
    }).catch(() => undefined)
  }
  return next
}

export function removeSavedHost(daemonIdOrId: string): SavedHostProfile[] {
  const next = listSavedHosts().filter(
    (item) => item.daemonId !== daemonIdOrId && item.id !== daemonIdOrId,
  )
  writeSavedHosts(next)
  notifyHostsUpdated()
  if (isTauriDesktop()) {
    void tauriInvoke('remove_shared_host', { id: daemonIdOrId }).catch(() => undefined)
  }
  return next
}

export function activeSpaceSummary(): ActiveSpaceSummary {
  const profile = getConnectionProfile()
  const runtimeUrl = normalizeBase(activeRuntimeBaseUrl())
  const hosts = listSavedHosts()
  const localUrl = normalizeBase(profile?.localUrl) || (isTauriDesktop() ? DEFAULT_LOCAL_URL : '')
  const originUrl =
    typeof window !== 'undefined' && window.location?.origin
      ? normalizeBase(window.location.origin)
      : ''

  if (!profile || profile.mode === 'local' || !runtimeUrl) {
    return {
      isRemote: false,
      name: '主机模式（本机）',
      url: runtimeUrl || localUrl || originUrl || DEFAULT_LOCAL_URL,
    }
  }

  // Only trust `profile.meshNodeId` when the active runtime URL is actually an ephemeral
  // Mesh loopback tunnel (`127.0.0.1:<port>` != localUrl). If `serverUrl` points to a direct
  // LAN/VPN/WAN URL (e.g. `http://10.126.126.88:8000`), never mislabel it with a stale Mesh node name.
  const isMeshLoopbackRuntime = isLoopbackUrl(runtimeUrl) && runtimeUrl !== localUrl
  const matchedHost = hosts.find(
    (host) =>
      (isMeshLoopbackRuntime && Boolean(profile.meshNodeId) && host.nodeId === profile.meshNodeId) ||
      (Boolean(host.activeUrl) && normalizeBase(host.activeUrl) === runtimeUrl) ||
      host.endpoints.some((ep) => normalizeBase(ep.url) === runtimeUrl),
  )
  if (matchedHost) {
    return {
      isRemote: true,
      name: matchedHost.name,
      daemonId: matchedHost.daemonId,
      url: runtimeUrl,
      host: matchedHost,
    }
  }

  if (localUrl && runtimeUrl === localUrl) {
    return {
      isRemote: false,
      name: '主机模式（本机）',
      url: runtimeUrl,
    }
  }

  let fallbackName = runtimeUrl
  try {
    fallbackName = new URL(runtimeUrl).host || runtimeUrl
  } catch {
    // keep raw url
  }
  return {
    isRemote: true,
    name: fallbackName,
    url: runtimeUrl,
  }
}

export async function switchToLocalSpace(): Promise<void> {
  await switchDesktopConnectionMode({ mode: 'local' })
  if (isTauriDesktop()) {
    void tauriInvoke('set_active_shared_host', { activeHost: null }).catch(() => undefined)
  }
  notifySpaceSwitched()
}

export function activeDeviceToken(baseUrl?: string): string {
  const target =
    normalizeBase(baseUrl ?? activeRuntimeBaseUrl()) ||
    (typeof window !== 'undefined' ? normalizeBase(window.location.origin) : '')
  if (!target) return ''
  for (const host of listSavedHosts()) {
    const token = (host.deviceToken ?? '').trim()
    if (!token) continue
    if (normalizeBase(host.activeUrl) === target) {
      return token
    }
    if (host.endpoints.some((ep) => normalizeBase(ep.url) === target)) {
      return token
    }
  }
  return ''
}

export function authHeaders(baseUrl?: string): Record<string, string> {
  const token = activeDeviceToken(baseUrl)
  return token ? { Authorization: `Bearer ${token}` } : {}
}

let authInterceptorInstalled = false

function isRemoteAuthExemptPath(pathname: string): boolean {
  return (
    pathname === '/health' ||
    pathname === '/api/daemon/info' ||
    pathname === '/api/pair/exchange' ||
    pathname === '/install.sh' ||
    pathname === '/install.ps1' ||
    pathname.startsWith('/install/')
  )
}

export function installAuthFetchInterceptor() {
  if (authInterceptorInstalled) return
  if (typeof window === 'undefined' || typeof window.fetch !== 'function') return
  authInterceptorInstalled = true
  const originalFetch = window.fetch.bind(window)

  let webKickReloadScheduled = false
  let lastAccountGateNotifyAt = 0
  const watchWebSessionRevoked = (promise: Promise<Response>, sameOriginApi: boolean): Promise<Response> => {
    return promise.then((resp) => {
      if (resp.status === 401 || resp.status === 403) {
        void resp
          .clone()
          .json()
          .then((body: unknown) => {
            const err =
              body && typeof body === 'object' && 'error' in body
                ? String((body as { error?: unknown }).error ?? '')
                : ''
            if (err === 'account_login_required') {
              const now = Date.now()
              if (now - lastAccountGateNotifyAt > 800) {
                lastAccountGateNotifyAt = now
                notifyAuthStateChanged()
              }
              return
            }
            if (
              sameOriginApi &&
              !isTauriDesktop() &&
              !webKickReloadScheduled &&
              (err === 'web_access_token_required' || err === 'web_session_revoked')
            ) {
              webKickReloadScheduled = true
              window.location.reload()
            }
          })
          .catch(() => {})
      }
      return resp
    })
  }

  window.fetch = (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    let sameOriginApi = false
    try {
      const rawUrl =
        typeof input === 'string' ? input : input instanceof URL ? input.href : input.url
      const origin = typeof window !== 'undefined' ? window.location.origin : 'http://localhost'
      const parsedUrl = new URL(rawUrl, origin)
      sameOriginApi = parsedUrl.origin === origin && parsedUrl.pathname.startsWith('/api/')

      if (!isRemoteAuthExemptPath(parsedUrl.pathname)) {
        const activeBase = activeRuntimeBaseUrl()
        const matchesActiveBase = activeBase
          ? rawUrl.startsWith(activeBase)
          : sameOriginApi
        const token = activeDeviceToken(activeBase ? parsedUrl.origin : undefined) || activeDeviceToken()
        if (matchesActiveBase && token) {
          const mergedHeaders = new Headers(
            input instanceof Request ? input.headers : undefined,
          )
          if (init?.headers) {
            new Headers(init.headers).forEach((value, key) => {
              mergedHeaders.set(key, value)
            })
          }
          if (!mergedHeaders.has('Authorization')) {
            mergedHeaders.set('Authorization', `Bearer ${token}`)
            if (input instanceof Request) {
              return watchWebSessionRevoked(
                originalFetch(new Request(input, { ...init, headers: mergedHeaders })),
                sameOriginApi,
              )
            }
            return watchWebSessionRevoked(
              originalFetch(input, { ...init, headers: mergedHeaders }),
              sameOriginApi,
            )
          }
        }
      }
    } catch {
      // fall through to original fetch on malformed URLs
    }
    return watchWebSessionRevoked(originalFetch(input, init), sameOriginApi)
  }
}

export class ApiHttpError extends Error {
  status: number
  constructor(status: number, message: string) {
    super(message)
    this.status = status
  }
}

async function readDaemonError(response: Response, fallback: string): Promise<ApiHttpError> {
  const text = await response.text().catch(() => '')
  if (text) {
    try {
      const json = JSON.parse(text) as { message?: string; error?: string }
      const msg = (json.message || json.error || '').trim()
      if (msg) return new ApiHttpError(response.status, msg)
    } catch {
      return new ApiHttpError(response.status, text.slice(0, 200))
    }
  }
  return new ApiHttpError(response.status, `${fallback} (HTTP ${response.status})`)
}

function decodeBase64UrlUtf8(raw: string): string {
  const normalized = raw.replace(/-/g, '+').replace(/_/g, '/')
  const padded = normalized.padEnd(normalized.length + ((4 - (normalized.length % 4)) % 4), '=')
  const binary = atob(padded)
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i)
  }
  return new TextDecoder().decode(bytes)
}

export function parsePairingUri(raw: string): ParsedPairingUri {
  const trimmed = raw.trim()
  const lower = trimmed.toLowerCase()
  if (!lower.startsWith('astmora://pair?')) {
    throw new Error('配对链接必须以 astmora://pair? 开头')
  }
  const query = trimmed.slice('astmora://pair?'.length)
  const params = new URLSearchParams(query)
  const daemonId = (params.get('id') ?? '').trim()
  const name = (params.get('name') ?? '').trim() || daemonId
  const code = (params.get('code') ?? '').trim()
  const urlsParam = (params.get('urls') ?? '').trim()

  if (!daemonId || !code || !urlsParam) {
    throw new Error('配对链接缺少必要参数 (id / code / urls)')
  }

  let decodedUrls: unknown
  try {
    decodedUrls = JSON.parse(decodeBase64UrlUtf8(urlsParam))
  } catch {
    throw new Error('配对链接中的地址列表无法解码')
  }
  if (!Array.isArray(decodedUrls)) {
    throw new Error('配对链接中的地址列表格式无效')
  }
  const urls: string[] = []
  const seen = new Set<string>()
  for (const candidate of decodedUrls) {
    if (typeof candidate !== 'string') continue
    const norm = normalizeBase(candidate)
    if (norm && !seen.has(norm.toLowerCase())) {
      seen.add(norm.toLowerCase())
      urls.push(norm)
    }
  }
  if (urls.length === 0) {
    throw new Error('配对链接中未包含可用的 HTTP/HTTPS 地址')
  }
  return { daemonId, name, code, urls }
}

export type EndpointProbeResult = {
  url: string
  ok: boolean
  latencyMs: number
  daemonId?: string
  mismatch?: boolean
}

export async function probeEndpointHealth(
  url: string,
  timeoutMs = 2500,
  expectedDaemonId?: string,
): Promise<EndpointProbeResult> {
  const base = normalizeBase(url) || url.replace(/\/+$/, '')
  const controller = new AbortController()
  const timer = globalThis.setTimeout(() => controller.abort(), timeoutMs)
  const started = performance.now()
  try {
    if (expectedDaemonId) {
      const response = await fetch(`${base}/api/daemon/info`, {
        headers: { accept: 'application/json' },
        cache: 'no-store',
        signal: controller.signal,
      })
      const latencyMs = Math.max(1, Math.round(performance.now() - started))
      if (response.ok) {
        const body = (await response.json().catch(() => null)) as { daemon_id?: unknown } | null
        const actualDaemonId = typeof body?.daemon_id === 'string' ? body.daemon_id.trim() : ''
        if (actualDaemonId) {
          if (actualDaemonId === expectedDaemonId) {
            return { url: base, ok: true, latencyMs, daemonId: actualDaemonId }
          }
          return { url: base, ok: false, latencyMs, daemonId: actualDaemonId, mismatch: true }
        }
        return { url: base, ok: false, latencyMs }
      }
      if (response.status === 404 && !isLoopbackUrl(base)) {
        const healthRes = await fetch(`${base}/health`, {
          cache: 'no-store',
          signal: controller.signal,
        })
        const healthLatencyMs = Math.max(1, Math.round(performance.now() - started))
        return { url: base, ok: healthRes.ok, latencyMs: healthLatencyMs }
      }
      return { url: base, ok: false, latencyMs }
    }

    const response = await fetch(`${base}/health`, {
      cache: 'no-store',
      signal: controller.signal,
    })
    const latencyMs = Math.max(1, Math.round(performance.now() - started))
    return { url: base, ok: response.ok, latencyMs }
  } catch {
    const latencyMs = Math.max(1, Math.round(performance.now() - started))
    return { url: base, ok: false, latencyMs }
  } finally {
    globalThis.clearTimeout(timer)
  }
}

export async function probeBestEndpoint(
  endpoints: DaemonEndpointView[],
  timeoutMs = 2500,
  expectedDaemonId?: string,
): Promise<{
  results: Array<{
    endpoint: DaemonEndpointView
    ok: boolean
    latencyMs: number
    daemonId?: string
    mismatch?: boolean
  }>
  best: {
    endpoint: DaemonEndpointView
    ok: boolean
    latencyMs: number
    daemonId?: string
    mismatch?: boolean
  } | null
}> {
  const candidates = sanitizeRemoteEndpoints(endpoints)
  const probes = await Promise.all(
    candidates.map(async (endpoint) => {
      const probe = await probeEndpointHealth(endpoint.url, timeoutMs, expectedDaemonId)
      return {
        endpoint,
        ok: probe.ok,
        latencyMs: probe.latencyMs,
        ...(probe.daemonId ? { daemonId: probe.daemonId } : {}),
        ...(probe.mismatch ? { mismatch: true } : {}),
      }
    }),
  )
  const sorted = [...probes].sort((a, b) => {
    if (a.ok !== b.ok) return a.ok ? -1 : 1
    return a.latencyMs - b.latencyMs
  })
  return {
    results: sorted,
    best: sorted.find((item) => item.ok) ?? null,
  }
}

export async function fetchDaemonInfo(baseUrl?: string): Promise<DaemonInfoView> {
  const target = baseUrl ? `${normalizeBase(baseUrl)}/api/daemon/info` : apiUrl('/api/daemon/info')
  const response = await fetch(target, {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    throw await readDaemonError(response, '读取 Daemon 信息失败')
  }
  return (await response.json()) as DaemonInfoView
}

export async function createPairingTicket(ttlSecs?: number): Promise<PairingTicketView> {
  const qs = ttlSecs ? `?ttl=${encodeURIComponent(String(ttlSecs))}` : ''
  const response = await fetch(apiUrl(`/api/pair/create${qs}`), {
    method: 'POST',
    headers: {
      accept: 'application/json',
      ...authHeaders(),
    },
  })
  if (!response.ok) {
    if (response.status === 403) {
      throw new ApiHttpError(
        403,
        '仅允许宿主机器的原生端 (CLI / TUI / 桌面端) 生成配对二维码',
      )
    }
    throw await readDaemonError(response, '创建配对二维码失败')
  }
  return (await response.json()) as PairingTicketView
}

function defaultWebDeviceName(): string {
  const desktop = isTauriDesktop()
  const platform =
    typeof navigator !== 'undefined' && navigator.platform ? navigator.platform : 'Browser'
  return desktop ? `Astmora Desktop (${platform})` : `Astmora Web (${platform})`
}

function detectClientOs(): string {
  if (typeof navigator === 'undefined') return 'unknown'
  const ua = navigator.userAgent.toLowerCase()
  if (ua.includes('windows')) return 'windows'
  if (ua.includes('mac os') || ua.includes('macintosh')) return 'macos'
  if (ua.includes('android')) return 'android'
  if (ua.includes('linux')) return 'linux'
  return 'unknown'
}

export function parseMeshPairingUri(raw: string): {
  hubUrl: string
  nodeId: string
  code: string
  name: string
} {
  const trimmed = raw.trim()
  if (!trimmed.toLowerCase().startsWith('astmora://mesh-pair?')) {
    throw new Error('Mesh 配对链接必须以 astmora://mesh-pair? 开头')
  }
  const query = trimmed.slice('astmora://mesh-pair?'.length)
  const params = new URLSearchParams(query)
  const hubUrl = normalizeBase(params.get('hub'))
  const nodeId = (params.get('node') ?? '').trim()
  const code = (params.get('code') ?? '').trim()
  const name = (params.get('name') ?? '').trim() || nodeId
  if (!hubUrl || !nodeId || !code) {
    throw new Error('Mesh 配对链接缺少必要参数 (hub / node / code)')
  }
  return { hubUrl, nodeId, code, name }
}

async function fetchLocalWithTimeout(
  url: string,
  init: RequestInit,
  timeoutMs = 10_000,
): Promise<Response> {
  const controller = typeof AbortController === 'function' ? new AbortController() : null
  const timer =
    controller && typeof globalThis.setTimeout === 'function'
      ? globalThis.setTimeout(() => controller.abort(), timeoutMs)
      : null
  try {
    return await fetch(url, {
      ...init,
      ...(controller && !init.signal ? { signal: controller.signal } : {}),
    })
  } finally {
    if (timer != null && typeof globalThis.clearTimeout === 'function') {
      globalThis.clearTimeout(timer)
    }
  }
}

export async function fetchMeshStatus(): Promise<MeshStatusView> {
  const response = await fetchLocalWithTimeout(
    localApiUrl('/api/mesh/status'),
    {
      headers: { accept: 'application/json' },
      cache: 'no-store',
    },
    10_000,
  )
  if (!response.ok) {
    throw await readDaemonError(response, '读取 Astmora Mesh 状态失败')
  }
  const view = (await response.json()) as MeshStatusView
  if (view.node_id?.trim()) {
    cachedLocalOrigin = {
      deviceId: view.node_id.trim(),
      deviceName: view.device_name?.trim() || undefined,
      platform: detectClientOs(),
    }
    cachedLocalOriginAt = Date.now()
  }
  return view
}

export type LocalOriginDevice = {
  deviceId: string
  deviceName?: string
  platform?: string
}

let cachedLocalOrigin: LocalOriginDevice | null = null
let cachedLocalOriginAt = 0
let inFlightOriginProbe: Promise<LocalOriginDevice | null> | null = null

/**
 * Resolves the current client computer's own Mesh `node_id` / device name / OS
 * so every outgoing chat turn tells the remote host which computer sent the message
 * (allowing `device_control` / browser open to execute on the sender's machine).
 */
export async function resolveLocalOriginDevice(): Promise<LocalOriginDevice | null> {
  const now = Date.now()
  if (cachedLocalOrigin && now - cachedLocalOriginAt < 60_000) {
    return cachedLocalOrigin
  }
  if (!hasLocalDaemonEndpoint()) {
    return cachedLocalOrigin
  }
  if (inFlightOriginProbe) return inFlightOriginProbe
  inFlightOriginProbe = (async () => {
    try {
      const controller = typeof AbortController !== 'undefined' ? new AbortController() : null
      const timer = controller ? window.setTimeout(() => controller.abort(), 900) : null
      try {
        const res = await fetch(localApiUrl('/api/mesh/status'), {
          headers: { accept: 'application/json' },
          cache: 'no-store',
          signal: controller?.signal,
        })
        if (!res.ok) return cachedLocalOrigin
        const view = (await res.json().catch(() => null)) as Partial<MeshStatusView> | null
        const nid = typeof view?.node_id === 'string' ? view.node_id.trim() : ''
        if (!nid) return cachedLocalOrigin
        cachedLocalOrigin = {
          deviceId: nid,
          deviceName: typeof view?.device_name === 'string' && view.device_name.trim()
            ? view.device_name.trim()
            : undefined,
          platform: detectClientOs(),
        }
        cachedLocalOriginAt = Date.now()
        return cachedLocalOrigin
      } finally {
        if (timer !== null) window.clearTimeout(timer)
      }
    } catch {
      return cachedLocalOrigin
    } finally {
      inFlightOriginProbe = null
    }
  })()
  return inFlightOriginProbe
}

export async function setMeshTunEnabled(
  enabled: boolean,
  interfaceName?: string,
): Promise<MeshTunStatusView> {
  assertDesktopControlContext(enabled ? '开启虚拟网卡 (TUN)' : '关闭虚拟网卡 (TUN)')
  const response = await fetch(localApiUrl('/api/mesh/tun'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({
      enabled,
      ...(interfaceName?.trim() ? { interface_name: interfaceName.trim() } : {}),
    }),
  })
  if (!response.ok) {
    throw await readDaemonError(
      response,
      enabled ? '开启虚拟网卡 (TUN) 失败' : '关闭虚拟网卡 (TUN) 失败',
    )
  }
  return (await response.json()) as MeshTunStatusView
}

export async function fetchAccountAuthStatus(): Promise<AccountAuthStatusView> {
  const response = await fetchLocalWithTimeout(
    localApiUrl('/api/auth/status'),
    {
      headers: { accept: 'application/json' },
      cache: 'no-store',
    },
    8_000,
  )
  if (!response.ok) {
    throw await readDaemonError(response, '获取账号登录状态失败')
  }
  return (await response.json()) as AccountAuthStatusView
}

export async function fetchAuthProviders(hubUrl?: string): Promise<AuthProvidersResponse> {
  const q = hubUrl?.trim() ? `?hub_url=${encodeURIComponent(hubUrl.trim())}` : ''
  const response = await fetch(localApiUrl(`/api/auth/providers${q}`), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    throw await readDaemonError(response, '获取认证方式配置失败')
  }
  return (await response.json()) as AuthProvidersResponse
}

export async function sendHubEmailCode(input: {
  hub_url?: string
  email: string
  purpose?: 'login' | 'register'
}): Promise<SendEmailCodeResult> {
  const response = await fetch(localApiUrl('/api/mesh/hub/email/send-code'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({
      hub_url: input.hub_url?.trim() || DEFAULT_MESH_HUB_URL || undefined,
      email: input.email.trim(),
      purpose: input.purpose || 'login',
    }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '发送邮箱验证码失败')
  }
  return (await response.json()) as SendEmailCodeResult
}

export async function loginWithHubEmailCode(input: {
  hub_url?: string
  email: string
  code: string
  handle?: string
  password?: string
  device_name?: string
}): Promise<MeshStatusView> {
  const response = await fetch(localApiUrl('/api/mesh/hub/email/login'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({
      hub_url: input.hub_url?.trim() || DEFAULT_MESH_HUB_URL || undefined,
      email: input.email.trim(),
      code: input.code.trim(),
      handle: input.handle?.trim() || undefined,
      password: input.password || undefined,
      device_name: input.device_name?.trim() || undefined,
    }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '邮箱验证码登录失败')
  }
  const view = (await response.json()) as MeshStatusView
  notifyAuthStateChanged()
  return view
}

export async function registerHubAccount(input: {
  hub_url?: string
  email?: string
  code?: string
  handle?: string
  password: string
  display_name?: string
  device_name?: string
}): Promise<MeshStatusView> {
  const response = await fetch(localApiUrl('/api/mesh/hub/register'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({
      hub_url: input.hub_url?.trim() || DEFAULT_MESH_HUB_URL || undefined,
      email: input.email?.trim() || undefined,
      code: input.code?.trim() || undefined,
      handle: input.handle?.trim() || '',
      password: input.password,
      display_name: input.display_name?.trim() || undefined,
      device_name: input.device_name?.trim() || undefined,
    }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '注册账号失败')
  }
  const view = (await response.json()) as MeshStatusView
  notifyAuthStateChanged()
  return view
}

export async function startHubOAuth(input: {
  hub_url?: string
  provider: 'google' | 'github'
  client_kind?: 'desktop' | 'web' | 'android' | 'cli'
}): Promise<OAuthStartResult> {
  const response = await fetch(localApiUrl('/api/mesh/hub/oauth/start'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({
      hub_url: input.hub_url?.trim() || DEFAULT_MESH_HUB_URL || undefined,
      provider: input.provider,
      client_kind: input.client_kind || (isTauriDesktop() ? 'desktop' : 'web'),
    }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '发起第三方登录失败')
  }
  return (await response.json()) as OAuthStartResult
}

export async function pollHubOAuth(input: {
  hub_url?: string
  poll_id: string
  poll_secret: string
  device_name?: string
}): Promise<OAuthPollResult> {
  const response = await fetch(localApiUrl('/api/mesh/hub/oauth/poll'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({
      hub_url: input.hub_url?.trim() || DEFAULT_MESH_HUB_URL || undefined,
      poll_id: input.poll_id,
      poll_secret: input.poll_secret,
      device_name: input.device_name?.trim() || undefined,
    }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '查询第三方登录状态失败')
  }
  const res = (await response.json()) as OAuthPollResult
  if (res.status === 'completed') {
    notifyAuthStateChanged()
  }
  return res
}

export async function authenticateMeshHub(input: {
  register?: boolean
  hub_url?: string
  handle: string
  password: string
  device_name?: string
}): Promise<MeshStatusView> {
  const endpoint = input.register ? '/api/mesh/hub/register' : '/api/mesh/hub/login'
  const response = await fetch(localApiUrl(endpoint), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({
      hub_url: input.hub_url?.trim() || DEFAULT_MESH_HUB_URL || undefined,
      handle: input.handle.trim(),
      password: input.password,
      device_name: input.device_name?.trim() || undefined,
    }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, input.register ? '注册 Hub 账号失败' : '登录 Hub 账号失败')
  }
  const view = (await response.json()) as MeshStatusView
  notifyAuthStateChanged()
  return view
}

export async function logoutMeshHub(): Promise<MeshStatusView> {
  const response = await fetch(localApiUrl('/api/mesh/hub/logout'), {
    method: 'POST',
    headers: { accept: 'application/json' },
  })
  if (!response.ok) {
    throw await readDaemonError(response, '退出 Hub 登录失败')
  }
  const view = (await response.json()) as MeshStatusView
  notifyAuthStateChanged()
  return view
}

export async function unbindMeshHubAccount(): Promise<MeshStatusView> {
  const response = await fetch(localApiUrl('/api/mesh/hub/unbind'), {
    method: 'POST',
    headers: { accept: 'application/json' },
  })
  if (!response.ok) {
    throw await readDaemonError(response, '解绑账号失败')
  }
  const view = (await response.json()) as MeshStatusView
  notifyAuthStateChanged()
  return view
}

// ----------------------------------------------------------------------------
// Multi-Group Device Mesh API
// ----------------------------------------------------------------------------

export async function listMeshGroups(): Promise<MeshGroupView[]> {
  assertDesktopControlContext('读取 Mesh 分组列表')
  const response = await fetch(localApiUrl('/api/mesh/groups'), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    throw await readDaemonError(response, '读取 Mesh 分组列表失败')
  }
  const data = (await response.json()) as { groups?: MeshGroupView[] }
  return data.groups ?? []
}

export async function updateMeshGroup(
  groupId: string,
  input: { name?: string; description?: string },
): Promise<MeshGroupView> {
  const response = await fetch(localApiUrl(`/api/mesh/groups/${encodeURIComponent(groupId)}`), {
    method: 'PATCH',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '更新 Mesh 分组失败')
  }
  return (await response.json()) as MeshGroupView
}

export async function createMeshGroupInvite(
  groupId: string,
  input?: { max_uses?: number; ttl_secs?: number; revoke_existing?: boolean },
): Promise<MeshGroupInviteView> {
  const response = await fetch(
    localApiUrl(`/api/mesh/groups/${encodeURIComponent(groupId)}/invites`),
    {
      method: 'POST',
      headers: { 'content-type': 'application/json', accept: 'application/json' },
      body: JSON.stringify(input ?? { revoke_existing: true }),
    },
  )
  if (!response.ok) {
    throw await readDaemonError(response, '生成 Mesh 分组邀请码失败')
  }
  return (await response.json()) as MeshGroupInviteView
}

export async function revokeMeshGroupInvite(groupId: string, inviteId: string): Promise<void> {
  const response = await fetch(
    localApiUrl(
      `/api/mesh/groups/${encodeURIComponent(groupId)}/invites/${encodeURIComponent(inviteId)}`,
    ),
    {
      method: 'DELETE',
      headers: { accept: 'application/json' },
    },
  )
  if (!response.ok) {
    throw await readDaemonError(response, '撤销分组邀请码失败')
  }
}

export async function joinMeshGroupByCode(code: string): Promise<MeshGroupView> {
  const response = await fetch(localApiUrl('/api/mesh/groups/join'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({ code: code.trim() }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '加入 Mesh 分组失败')
  }
  return (await response.json()) as MeshGroupView
}

export async function updateMeshGroupMemberRole(
  groupId: string,
  nodeId: string,
  role: MeshGroupRole,
): Promise<MeshGroupMemberView> {
  const response = await fetch(
    localApiUrl(
      `/api/mesh/groups/${encodeURIComponent(groupId)}/members/${encodeURIComponent(nodeId)}`,
    ),
    {
      method: 'PATCH',
      headers: { 'content-type': 'application/json', accept: 'application/json' },
      body: JSON.stringify({ role }),
    },
  )
  if (!response.ok) {
    throw await readDaemonError(response, '调整分组成员角色失败')
  }
  return (await response.json()) as MeshGroupMemberView
}

export async function removeMeshGroupMember(groupId: string, nodeId: string): Promise<void> {
  const response = await fetch(
    localApiUrl(
      `/api/mesh/groups/${encodeURIComponent(groupId)}/members/${encodeURIComponent(nodeId)}`,
    ),
    {
      method: 'DELETE',
      headers: { accept: 'application/json' },
    },
  )
  if (!response.ok) {
    throw await readDaemonError(response, '移除或退出 Mesh 分组失败')
  }
}

// ----------------------------------------------------------------------------
// Standalone Remote Control (Dual Invite Codes + Zero Mesh Discovery)
// ----------------------------------------------------------------------------

export async function getControlInvites(): Promise<ControlInvitesResponse> {
  const response = await fetch(localApiUrl('/api/control/invites'), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    throw await readDaemonError(response, '读取远控邀请码失败')
  }
  return (await response.json()) as ControlInvitesResponse
}

export async function refreshControlInvite(kind: ControlInviteKind): Promise<ControlInviteView> {
  const response = await fetch(localApiUrl('/api/control/invites/refresh'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({ kind }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '刷新远控邀请码失败')
  }
  return (await response.json()) as ControlInviteView
}

export async function setControlInviteEnabled(
  kind: ControlInviteKind,
  enabled: boolean,
): Promise<ControlInviteView> {
  const response = await fetch(localApiUrl('/api/control/invites'), {
    method: 'PATCH',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({ kind, enabled }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '更新远控邀请码状态失败')
  }
  return (await response.json()) as ControlInviteView
}

export async function connectControlByCode(code: string): Promise<OutboundControlSessionView> {
  const response = await fetch(localApiUrl('/api/control/connect-code'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({ code: code.trim() }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '远控邀请码连接失败')
  }
  const data = (await response.json()) as { session: OutboundControlSessionView }
  return data.session
}

export async function listControlSessions(): Promise<ControlSessionsListResponse> {
  const response = await fetch(localApiUrl('/api/control/sessions'), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    throw await readDaemonError(response, '读取远控会话列表失败')
  }
  return (await response.json()) as ControlSessionsListResponse
}

export async function closeControlSession(sessionId: string): Promise<void> {
  const response = await fetch(
    localApiUrl(`/api/control/sessions/${encodeURIComponent(sessionId)}`),
    {
      method: 'DELETE',
      headers: { accept: 'application/json' },
    },
  )
  if (!response.ok) {
    throw await readDaemonError(response, '断开远控会话失败')
  }
}

export async function invokeControlSessionAction(
  sessionId: string,
  action: string,
  params: Record<string, unknown> = {},
): Promise<Record<string, unknown>> {
  const response = await fetch(
    localApiUrl(`/api/control/sessions/${encodeURIComponent(sessionId)}/invoke`),
    {
      method: 'POST',
      headers: { 'content-type': 'application/json', accept: 'application/json' },
      body: JSON.stringify({ action, params, ai: false }),
    },
  )
  const body = (await response.json().catch(() => null)) as {
    result?: Record<string, unknown>
    error?: string
  } | null
  if (!response.ok) {
    throw new Error(body?.error || `执行远控指令 ${action} 失败`)
  }
  return body?.result ?? {}
}

export function controlEventsSseUrl(): string {
  return localApiUrl('/api/control/events')
}

export async function listMeshNodes(timeoutMs = 8_000): Promise<MeshNodeSummary[]> {
  assertDesktopControlContext('读取 Mesh 节点列表')
  const response = await fetchLocalWithTimeout(
    localApiUrl('/api/mesh/nodes'),
    {
      headers: { accept: 'application/json' },
      cache: 'no-store',
    },
    timeoutMs,
  )
  if (!response.ok) {
    throw await readDaemonError(response, '读取 Mesh 节点列表失败')
  }
  const data = (await response.json()) as { nodes?: MeshNodeSummary[] }
  return data.nodes ?? []
}

export type MeshRenameDeviceResult = {
  node_id: string
  name: string
  is_self: boolean
  synced_to_hub: boolean
}

async function syncRenamedDeviceLocally(result: MeshRenameDeviceResult): Promise<void> {
  const cleanName = result.name.trim()
  if (!cleanName) return
  if (result.node_id) {
    const saved = listSavedHosts()
    for (const host of saved) {
      if (
        (host.nodeId && host.nodeId.toLowerCase() === result.node_id.toLowerCase()) ||
        host.daemonId.toLowerCase() === `mesh:${result.node_id.toLowerCase()}`
      ) {
        if (host.name !== cleanName) {
          saveHostProfile({
            ...host,
            name: cleanName,
            updatedAt: new Date().toISOString(),
          })
        }
      }
    }
  }
  if (result.is_self) {
    const current = getConnectionProfile()
    if (current && current.deviceName !== cleanName) {
      saveConnectionProfile({
        ...current,
        deviceName: cleanName,
      })
    }
    if (isTauriDesktop()) {
      await tauriInvoke<DesktopConnectionState>('set_desktop_device_name', {
        name: cleanName,
      }).catch(() => null)
    }
  }
}

export type MeshDomainUpdateResult = {
  node_id: string
  name: string
  mesh_ip?: string | null
  mesh_domain?: string | null
}

export async function setMeshNodeDomain(
  nodeId: string,
  meshDomain: string | null,
): Promise<MeshDomainUpdateResult> {
  assertDesktopControlContext('设置设备私网域名')
  const normalized = meshDomain ? meshDomain.trim().toLowerCase() : null
  const response = await fetch(
    localApiUrl(`/api/mesh/nodes/${encodeURIComponent(nodeId)}/domain`),
    {
      method: 'PATCH',
      headers: { 'content-type': 'application/json', accept: 'application/json' },
      body: JSON.stringify({ mesh_domain: normalized || null }),
    },
  )
  if (!response.ok) {
    throw await readDaemonError(response, '设置设备私网域名失败')
  }
  return (await response.json()) as MeshDomainUpdateResult
}

export async function renameMeshNode(
  nodeId: string,
  name: string,
): Promise<MeshRenameDeviceResult> {
  assertDesktopControlContext('修改设备名称')
  const trimmed = name.trim()
  if (!trimmed) {
    throw new Error('设备名称不能为空')
  }
  const response = await fetch(
    localApiUrl(`/api/mesh/nodes/${encodeURIComponent(nodeId)}/name`),
    {
      method: 'PATCH',
      headers: { 'content-type': 'application/json', accept: 'application/json' },
      body: JSON.stringify({ name: trimmed }),
    },
  )
  if (!response.ok) {
    throw await readDaemonError(response, '修改设备名称失败')
  }
  const res = (await response.json()) as MeshRenameDeviceResult
  await syncRenamedDeviceLocally(res)
  return res
}

export async function renameSelfDevice(name: string): Promise<MeshRenameDeviceResult> {
  assertDesktopControlContext('修改本机设备名称')
  const trimmed = name.trim()
  if (!trimmed) {
    throw new Error('设备名称不能为空')
  }
  const response = await fetch(localApiUrl('/api/mesh/self/name'), {
    method: 'PATCH',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({ name: trimmed }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '修改本机设备名称失败')
  }
  const res = (await response.json()) as MeshRenameDeviceResult
  await syncRenamedDeviceLocally(res)
  return res
}

export async function setMeshNodeIp(
  nodeId: string,
  meshIp: string,
  swap = true,
): Promise<{ device: { node_id: string; mesh_ip?: string | null }; swapped_device?: { node_id: string; name?: string; mesh_ip?: string | null } | null }> {
  assertDesktopControlContext('修改设备虚拟组网 IP')
  const response = await fetch(localApiUrl(`/api/mesh/nodes/${encodeURIComponent(nodeId)}/ip`), {
    method: 'PATCH',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({ mesh_ip: meshIp, swap }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '修改设备虚拟组网 IP 失败')
  }
  return (await response.json()) as {
    device: { node_id: string; mesh_ip?: string | null }
    swapped_device?: { node_id: string; name?: string; mesh_ip?: string | null } | null
  }
}

export async function compactMeshNodeIps(): Promise<{
  updated_count: number
  changes: Array<{ node_id: string; name: string; old_ip?: string | null; new_ip: string }>
}> {
  assertDesktopControlContext('连号整理虚拟组网 IP')
  const response = await fetch(localApiUrl('/api/mesh/nodes/compact-ips'), {
    method: 'POST',
    headers: { accept: 'application/json' },
  })
  if (!response.ok) {
    throw await readDaemonError(response, '连号整理虚拟组网 IP 失败')
  }
  return (await response.json()) as {
    updated_count: number
    changes: Array<{ node_id: string; name: string; old_ip?: string | null; new_ip: string }>
  }
}

export async function pingMeshNode(nodeId: string): Promise<MeshPingReport> {
  const response = await fetch(
    localApiUrl(`/api/mesh/ping/${encodeURIComponent(nodeId)}`),
    {
      method: 'POST',
      headers: { accept: 'application/json' },
    },
  )
  if (!response.ok) {
    throw await readDaemonError(response, 'Mesh Ping 探测失败')
  }
  return (await response.json()) as MeshPingReport
}

export async function createMeshPairInvite(
  scopes: string[] = ['workbench', 'xfer'],
  ttlSecs = 300,
  mode: 'peer_grant' | 'same_owner' = 'peer_grant',
): Promise<MeshPairInviteView> {
  const response = await fetch(localApiUrl('/api/mesh/pair/create'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({ scopes, ttl_secs: ttlSecs, mode }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '生成 Mesh 配对码失败')
  }
  return (await response.json()) as MeshPairInviteView
}

export async function redeemMeshPairInvite(codeOrUri: string): Promise<MeshGrantView> {
  const response = await fetch(localApiUrl('/api/mesh/pair/redeem'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({ code_or_uri: codeOrUri.trim() }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '兑换 Mesh 配对码失败')
  }
  return (await response.json()) as MeshGrantView
}

export async function listMeshGrants(): Promise<MeshGrantView[]> {
  assertDesktopControlContext('读取 Mesh 授权列表')
  const response = await fetch(localApiUrl('/api/mesh/grants'), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    throw await readDaemonError(response, '读取 Mesh 授权列表失败')
  }
  const data = (await response.json()) as { grants?: MeshGrantView[] }
  return data.grants ?? []
}

export async function revokeMeshGrant(grantId: string): Promise<void> {
  const response = await fetch(
    localApiUrl(`/api/mesh/grants/${encodeURIComponent(grantId)}`),
    {
      method: 'DELETE',
      headers: { accept: 'application/json' },
    },
  )
  if (!response.ok) {
    throw await readDaemonError(response, '吊销 Mesh 授权失败')
  }
}

export async function openMeshTunnel(
  nodeId: string,
  timeoutMs = 15_000,
): Promise<MeshTunnelView> {
  let response: Response
  try {
    response = await fetchLocalWithTimeout(
      localApiUrl('/api/mesh/tunnels/open'),
      {
        method: 'POST',
        headers: { 'content-type': 'application/json', accept: 'application/json' },
        body: JSON.stringify({ node_id: nodeId }),
      },
      timeoutMs,
    )
  } catch (caught) {
    if (caught instanceof DOMException && caught.name === 'AbortError') {
      throw new Error('打开 Mesh 工作台隧道超时，请确认目标主机在线或稍后重试')
    }
    throw caught
  }
  if (!response.ok) {
    throw await readDaemonError(response, '打开 Mesh 工作台隧道失败')
  }
  return (await response.json()) as MeshTunnelView
}

export async function switchToMeshNode(node: {
  nodeId: string
  name: string
  hubUrl?: string
  daemonId?: string
  meshPathKind?: 'direct' | 'relay'
  lastLatencyMs?: number
}): Promise<string> {
  const tunnel = await openMeshTunnel(node.nodeId)
  const tunnelUrl = normalizeBase(tunnel.local_url)
  const now = new Date().toISOString()
  const existing = listSavedHosts().find(
    (h) => h.nodeId === node.nodeId || h.daemonId === (node.daemonId || node.nodeId),
  )
  const nonLoopbackEndpoints = (existing?.endpoints ?? []).filter(
    (ep) => ep.kind !== 'loopback' && !isLoopbackUrl(ep.url),
  )
  saveHostProfile({
    id: existing?.id || node.daemonId || node.nodeId,
    daemonId: existing?.daemonId || node.daemonId || node.nodeId,
    name: node.name || existing?.name || node.nodeId,
    activeUrl: tunnelUrl,
    endpoints: nonLoopbackEndpoints,
    deviceId: existing?.deviceId,
    deviceToken: existing?.deviceToken,
    nodeId: node.nodeId,
    hubUrl: node.hubUrl || existing?.hubUrl || DEFAULT_MESH_HUB_URL,
    transport: 'mesh',
    meshPathKind: node.meshPathKind ?? existing?.meshPathKind,
    lastLatencyMs: node.lastLatencyMs ?? existing?.lastLatencyMs,
    addedAt: existing?.addedAt || now,
    updatedAt: now,
  })
  await switchDesktopConnectionMode({
    mode: 'server',
    server_url: tunnelUrl,
    mesh_node_id: node.nodeId,
    mesh_hub_url: node.hubUrl || existing?.hubUrl || DEFAULT_MESH_HUB_URL,
  })
  if (isTauriDesktop()) {
    void tauriInvoke('set_active_shared_host', {
      activeHost: existing?.daemonId || node.nodeId,
    }).catch(() => undefined)
  }
  notifySpaceSwitched()
  return tunnelUrl
}

export type ActiveMeshTarget = {
  nodeId: string
  serverUrl: string
  name: string
  hubUrl: string
  daemonId: string
}

export type MeshTunnelHealStatus = 'not_mesh' | 'healthy' | 'healed' | 'pending'

/**
 * Resolves the currently active Mesh loopback target when the workbench is in Join Mode
 * (`mode === 'server'`) pointing at an ephemeral local loopback tunnel (`127.0.0.1:<port>`)
 * hosted by the local daemon's MeshManager.
 */
export function resolveActiveMeshTarget(): ActiveMeshTarget | null {
  const profile = getConnectionProfile()
  if (!profile || profile.mode !== 'server') return null
  if (!hasLocalDaemonEndpoint()) return null

  const serverUrl = normalizeBase(profile.serverUrl)
  const localUrl = normalizeBase(localRuntimeBaseUrl())
  const isNonLocalLoopback = !serverUrl || (isLoopbackUrl(serverUrl) && serverUrl !== localUrl)
  if (!isNonLocalLoopback) return null

  const hosts = listSavedHosts()
  const matchedHost = hosts.find(
    (h) =>
      (Boolean(profile.meshNodeId) && h.nodeId === profile.meshNodeId) ||
      (Boolean(serverUrl) && normalizeBase(h.activeUrl) === serverUrl),
  )
  const nodeId = (profile.meshNodeId || matchedHost?.nodeId || '').trim()
  if (!nodeId) return null

  return {
    nodeId,
    serverUrl,
    name: matchedHost?.name || nodeId,
    hubUrl: profile.meshHubUrl || matchedHost?.hubUrl || DEFAULT_MESH_HUB_URL,
    daemonId: matchedHost?.daemonId || nodeId,
  }
}

async function probeUrlHealth(baseUrl: string, timeoutMs: number): Promise<boolean> {
  const clean = normalizeBase(baseUrl)
  if (!clean) return false
  const controller = typeof AbortController === 'function' ? new AbortController() : null
  const timer =
    controller && typeof globalThis.setTimeout === 'function'
      ? globalThis.setTimeout(() => controller.abort(), timeoutMs)
      : null
  try {
    const response = await fetch(`${clean}/health`, {
      headers: { accept: 'application/json' },
      cache: 'no-store',
      signal: controller?.signal,
    })
    return response.ok
  } catch {
    return false
  } finally {
    if (timer != null && typeof globalThis.clearTimeout === 'function') {
      globalThis.clearTimeout(timer)
    }
  }
}

async function fetchLocalMeshStatusWithTimeout(timeoutMs: number): Promise<MeshStatusView | null> {
  const controller = typeof AbortController === 'function' ? new AbortController() : null
  const timer =
    controller && typeof globalThis.setTimeout === 'function'
      ? globalThis.setTimeout(() => controller.abort(), timeoutMs)
      : null
  try {
    const response = await fetch(localApiUrl('/api/mesh/status'), {
      headers: { accept: 'application/json' },
      cache: 'no-store',
      signal: controller?.signal,
    })
    if (!response.ok) return null
    return (await response.json()) as MeshStatusView
  } catch {
    return null
  } finally {
    if (timer != null && typeof globalThis.clearTimeout === 'function') {
      globalThis.clearTimeout(timer)
    }
  }
}

let activeMeshHealPromise: Promise<MeshTunnelHealStatus> | null = null
let activeMeshHealNotify = false

/**
 * Checks whether the active Mesh loopback tunnel (`127.0.0.1:<ephemeral_port>`) is stale
 * (e.g. after desktop reinstall, app restart, or local daemon restart) and seamlessly
 * re-opens the tunnel via the local daemon, persists the fresh URL, and optionally fires
 * `SPACE_SWITCHED_EVENT` so live queries and sockets reconnect automatically.
 */
export function healActiveMeshTunnelIfStale(opts?: {
  probeTimeoutMs?: number
  notify?: boolean
}): Promise<MeshTunnelHealStatus> {
  if (opts?.notify !== false) {
    activeMeshHealNotify = true
  }
  if (activeMeshHealPromise) {
    return activeMeshHealPromise
  }

  activeMeshHealNotify = opts?.notify !== false
  const probeTimeoutMs = opts?.probeTimeoutMs ?? 1500

  const task = (async (): Promise<MeshTunnelHealStatus> => {
    const target = resolveActiveMeshTarget()
    if (!target) return 'not_mesh'

    const meshStatus = await fetchLocalMeshStatusWithTimeout(probeTimeoutMs)
    if (!meshStatus || meshStatus.status !== 'ready') {
      if (target.serverUrl && (await probeUrlHealth(target.serverUrl, probeTimeoutMs))) {
        return 'healthy'
      }
      return 'pending'
    }

    const existingTunnel = (meshStatus.active_tunnels ?? []).find(
      (item) => item.node_id === target.nodeId,
    )
    if (
      existingTunnel &&
      target.serverUrl &&
      normalizeBase(existingTunnel.local_url) === target.serverUrl
    ) {
      if (await probeUrlHealth(target.serverUrl, probeTimeoutMs)) {
        return 'healthy'
      }
    }

    let tunnelUrl = ''
    try {
      const opened = await openMeshTunnel(target.nodeId)
      tunnelUrl = normalizeBase(opened.local_url)
    } catch {
      return 'pending'
    }
    if (!tunnelUrl) return 'pending'

    // Guard against clobbering a manual host switch that happened while healing.
    const latestTarget = resolveActiveMeshTarget()
    if (!latestTarget || latestTarget.nodeId !== target.nodeId) {
      return 'not_mesh'
    }

    const now = new Date().toISOString()
    const existingHost = listSavedHosts().find(
      (h) => h.nodeId === target.nodeId || h.daemonId === target.daemonId,
    )
    const nonLoopbackEndpoints = (existingHost?.endpoints ?? []).filter(
      (ep) => ep.kind !== 'loopback' && !isLoopbackUrl(ep.url),
    )
    saveHostProfile({
      id: existingHost?.id || target.daemonId,
      daemonId: existingHost?.daemonId || target.daemonId,
      name: existingHost?.name || target.name,
      activeUrl: tunnelUrl,
      endpoints: nonLoopbackEndpoints,
      deviceId: existingHost?.deviceId,
      deviceToken: existingHost?.deviceToken,
      nodeId: target.nodeId,
      hubUrl: target.hubUrl || existingHost?.hubUrl || DEFAULT_MESH_HUB_URL,
      transport: 'mesh',
      meshPathKind: existingHost?.meshPathKind,
      lastLatencyMs: existingHost?.lastLatencyMs,
      addedAt: existingHost?.addedAt || now,
      updatedAt: now,
    })

    if (isTauriDesktop()) {
      const desktopState = await tauriInvoke<DesktopConnectionState>(
        'get_desktop_connection_state',
      ).catch(() => null)
      const tauriAlreadyMatches =
        desktopState &&
        desktopState.mode === 'server' &&
        normalizeBase(desktopState.server_url) === tunnelUrl &&
        (desktopState.mesh_node_id || '') === target.nodeId
      if (tauriAlreadyMatches) {
        saveConnectionProfile({
          mode: 'server',
          localUrl: desktopState.local_url,
          serverUrl: tunnelUrl,
          workspace: desktopState.workspace ?? undefined,
          readOnly: desktopState.read_only,
          deviceId: desktopState.device_id,
          deviceName: desktopState.device_name,
          meshNodeId: target.nodeId,
          meshHubUrl: desktopState.mesh_hub_url ?? target.hubUrl,
        })
      } else {
        await switchDesktopConnectionMode({
          mode: 'server',
          server_url: tunnelUrl,
          mesh_node_id: target.nodeId,
          mesh_hub_url: target.hubUrl,
        })
      }
    } else {
      await switchDesktopConnectionMode({
        mode: 'server',
        server_url: tunnelUrl,
        mesh_node_id: target.nodeId,
        mesh_hub_url: target.hubUrl,
      })
    }

    if (activeMeshHealNotify) {
      notifySpaceSwitched()
    }
    return 'healed'
  })().finally(() => {
    activeMeshHealPromise = null
    activeMeshHealNotify = false
  })

  activeMeshHealPromise = task
  return task
}

export async function syncHealedMeshTunnelFromDesktop(payload?: {
  node_id?: string
  server_url?: string
}): Promise<boolean> {
  const prevUrl = normalizeBase(activeRuntimeBaseUrl())
  if (isTauriDesktop()) {
    await Promise.all([
      fetchDesktopConnectionState().catch(() => null),
      hydrateSharedHosts().catch(() => []),
    ])
  }
  const hintedUrl = normalizeBase(payload?.server_url)
  const hintedNodeId = (payload?.node_id || '').trim()
  if (hintedUrl && hintedNodeId) {
    const existingHost = listSavedHosts().find(
      (h) => h.nodeId === hintedNodeId || h.daemonId === hintedNodeId,
    )
    if (existingHost && normalizeBase(existingHost.activeUrl) !== hintedUrl) {
      saveHostProfile({
        ...existingHost,
        activeUrl: hintedUrl,
        updatedAt: new Date().toISOString(),
      })
    }
  }
  const nextUrl = normalizeBase(activeRuntimeBaseUrl())
  if (nextUrl && nextUrl !== prevUrl) {
    notifySpaceSwitched()
    return true
  }
  return false
}

export async function exchangePairingUri(
  rawUri: string,
  opts?: { alias?: string; deviceName?: string },
): Promise<SavedHostProfile> {
  if (rawUri.trim().toLowerCase().startsWith('astmora://mesh-pair?')) {
    const parsed = parseMeshPairingUri(rawUri)
    await redeemMeshPairInvite(rawUri)
    const now = new Date().toISOString()
    const profile: SavedHostProfile = {
      id: parsed.nodeId,
      daemonId: parsed.nodeId,
      name: opts?.alias?.trim() || parsed.name,
      activeUrl: '',
      endpoints: [],
      nodeId: parsed.nodeId,
      hubUrl: parsed.hubUrl,
      transport: 'mesh',
      addedAt: now,
      updatedAt: now,
    }
    saveHostProfile(profile)
    return profile
  }
  const parsed = parsePairingUri(rawUri)
  const candidateEndpoints = sanitizeRemoteEndpoints(
    parsed.urls.map((url) => ({
      url,
      kind: isLoopbackUrl(url) ? 'loopback' : '',
      label: '',
    })),
  )
  const probes = await probeBestEndpoint(candidateEndpoints, 2000, parsed.daemonId)
  const matchingResults = probes.results.filter((r) => !r.mismatch)
  const orderedUrls = (matchingResults.length > 0 ? matchingResults : probes.results).map(
    (r) => r.endpoint.url,
  )
  const latencyByUrl = new Map(probes.results.map((r) => [r.endpoint.url, r]))

  let lastError: Error | null = null
  for (const url of orderedUrls) {
    try {
      const response = await fetch(`${url}/api/pair/exchange`, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          accept: 'application/json',
        },
        body: JSON.stringify({
          code: parsed.code,
          device_name: opts?.deviceName?.trim() || defaultWebDeviceName(),
          client_type: isTauriDesktop() ? 'desktop' : 'web',
          os: detectClientOs(),
        }),
      })
      if (!response.ok) {
        const err = await readDaemonError(response, '兑换配对码失败')
        if (response.status === 401 || response.status === 400 || response.status === 404) {
          throw err
        }
        lastError = err
        continue
      }
      const data = (await response.json()) as PairExchangeResponse
      if (data.daemon_id && parsed.daemonId && data.daemon_id !== parsed.daemonId) {
        lastError = new Error(`地址 ${url} 响应的主机 ID (${data.daemon_id}) 与配对码不匹配`)
        continue
      }
      const now = new Date().toISOString()
      const rawEndpoints =
        data.endpoints && data.endpoints.length > 0
          ? data.endpoints
          : parsed.urls.map((u) => ({
              url: u,
              kind: isLoopbackUrl(u) ? 'loopback' : 'lan',
              label: u,
            }))
      const endpoints = sanitizeRemoteEndpoints(rawEndpoints, url)
      const profile = sanitizeSavedHost({
        id: data.daemon_id || parsed.daemonId,
        daemonId: data.daemon_id || parsed.daemonId,
        name: opts?.alias?.trim() || data.daemon_name || parsed.name,
        activeUrl: url,
        endpoints,
        deviceId: data.device_id,
        deviceToken: data.device_token,
        lastLatencyMs: latencyByUrl.get(url)?.ok ? latencyByUrl.get(url)?.latencyMs : undefined,
        addedAt: now,
        updatedAt: now,
      })
      saveHostProfile(profile)
      return profile
    } catch (caught) {
      if (caught instanceof ApiHttpError && (caught.status === 401 || caught.status === 400)) {
        throw caught
      }
      lastError = caught instanceof Error ? caught : new Error(String(caught))
    }
  }

  throw lastError ?? new Error('无法连接配对链接中的任何地址')
}

export async function listPairedDevices(): Promise<{
  require_remote_auth: boolean
  devices: PairedDeviceView[]
}> {
  assertDesktopControlContext('读取已配对设备')
  const response = await fetch(apiUrl('/api/pair/devices'), {
    headers: {
      accept: 'application/json',
      ...authHeaders(),
    },
    cache: 'no-store',
  })
  if (!response.ok) {
    if (response.status === 403) {
      throw new ApiHttpError(403, '仅允许宿主机器本机查看或管理已配对设备')
    }
    throw await readDaemonError(response, '读取已配对设备失败')
  }
  return (await response.json()) as {
    require_remote_auth: boolean
    devices: PairedDeviceView[]
  }
}

export async function revokePairedDevice(id: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/pair/devices/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: {
      accept: 'application/json',
      ...authHeaders(),
    },
  })
  if (!response.ok) {
    throw await readDaemonError(response, '吊销配对设备失败')
  }
}

export async function updateDaemonAuth(input: {
  require_remote_auth?: boolean
  name?: string
  public_urls?: string[]
}): Promise<{
  daemon_id: string
  name: string
  public_urls: string[]
  require_remote_auth: boolean
}> {
  const response = await fetch(apiUrl('/api/daemon/auth'), {
    method: 'PUT',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
      ...authHeaders(),
    },
    body: JSON.stringify(input),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '更新 Daemon 认证设置失败')
  }
  return (await response.json()) as {
    daemon_id: string
    name: string
    public_urls: string[]
    require_remote_auth: boolean
  }
}

export async function switchToSavedHost(
  host: SavedHostProfile,
  preferredUrl?: string,
): Promise<string> {
  const cleanHost = sanitizeSavedHost(host)
  if ((cleanHost.transport === 'mesh' || cleanHost.nodeId) && cleanHost.nodeId && !preferredUrl) {
    return switchToMeshNode({
      nodeId: cleanHost.nodeId,
      name: cleanHost.name,
      hubUrl: cleanHost.hubUrl,
      daemonId: cleanHost.daemonId,
      meshPathKind: cleanHost.meshPathKind,
      lastLatencyMs: cleanHost.lastLatencyMs,
    })
  }
  let targetUrl = normalizeBase(preferredUrl)
  let latencyMs = cleanHost.lastLatencyMs
  if (!targetUrl) {
    const probed = await probeBestEndpoint(cleanHost.endpoints, 2500, cleanHost.daemonId)
    if (probed.best) {
      targetUrl = normalizeBase(probed.best.endpoint.url)
      latencyMs = probed.best.latencyMs
    } else {
      const hadMismatch = probed.results.some((item) => item.mismatch)
      if (hadMismatch) {
        throw new Error(
          `目标地址响应的主机身份与「${cleanHost.name}」不匹配，请检查主机地址或重新配对`,
        )
      }
      const tried = cleanHost.endpoints.map((ep) => ep.url).filter(Boolean).join('、')
      throw new Error(
        `无法连接到主机「${cleanHost.name}」（${tried || cleanHost.activeUrl || '无可用地址'}），请确认目标主机在线且网络可达`,
      )
    }
  }
  saveHostProfile({
    ...cleanHost,
    activeUrl: targetUrl,
    lastLatencyMs: latencyMs,
    updatedAt: new Date().toISOString(),
  })
  await switchDesktopConnectionMode({
    mode: 'server',
    server_url: targetUrl,
    mesh_node_id: '',
    mesh_hub_url: '',
  })
  if (isTauriDesktop()) {
    void tauriInvoke('set_active_shared_host', { activeHost: cleanHost.daemonId }).catch(() => undefined)
  }
  notifySpaceSwitched()
  return targetUrl
}

// ============================================================================
// Mesh Network Management (Exit Node, Subnet Router & Jump Port Forwards)
// ============================================================================

export type MeshTrafficSnapshot = {
  active_connections: number
  total_connections: number
  bytes_tx: number
  bytes_rx: number
  last_error?: string | null
}

export type ExitNetworkConfig = {
  advertise_exit: boolean
  advertise_routes: string[]
  accept_routes: boolean
  allow_jump_lan: boolean
  hubnet_allow_inbound?: boolean
  exit_proxy_enabled: boolean
  system_proxy_enabled?: boolean
  tun_exit_enabled?: boolean
  exit_proxy_bind: string
  exit_proxy_port: number
  exit_node_id?: string | null
  auto_select_exit: boolean
  exit_health_failover?: boolean
  exit_rtt_threshold_ms?: number
  bypass_lan: boolean
  bypass_china_ips: boolean
  exclude_routes: string[]
}

export type ExitNetworkPatch = {
  advertise_exit?: boolean
  advertise_routes?: string[]
  accept_routes?: boolean
  allow_jump_lan?: boolean
  hubnet_allow_inbound?: boolean
  exit_proxy_enabled?: boolean
  system_proxy_enabled?: boolean
  tun_exit_enabled?: boolean
  exit_proxy_bind?: string
  exit_proxy_port?: number
  exit_node_id?: string | null
  auto_select_exit?: boolean
  exit_health_failover?: boolean
  exit_rtt_threshold_ms?: number
  bypass_lan?: boolean
  bypass_china_ips?: boolean
  exclude_routes?: string[]
}

export type ExitNodeCandidateView = {
  node_id: string
  name: string
  mesh_ip?: string | null
  os: string
  arch: string
  online: boolean
  advertise_exit: boolean
  allow_jump_lan: boolean
  advertise_routes: string[]
  active: boolean
}

export type ExitNodeHealthView = {
  node_id: string
  name: string
  ok: boolean
  rtt_ms?: number | null
  path?: string | null
  error?: string | null
  last_probe_at: string
  consecutive_bad: number
  unhealthy_secs?: number | null
}

export type ExitHealthView = {
  failover_enabled: boolean
  rtt_threshold_ms: number
  probe_interval_secs: number
  min_bad_probes: number
  sustain_secs: number
  recover_good_probes: number
  cooldown_secs: number
  degraded: boolean
  degraded_node_id?: string | null
  degraded_reason?: string | null
  degraded_at?: string | null
  cooldown_until?: string | null
  nodes: ExitNodeHealthView[]
}

export type ActiveSubnetRouteView = {
  cidr: string
  node_id: string
  node_name: string
  active: boolean
  skipped_local_conflict: boolean
}

export type JumpRuleKind = 'tcp_forward' | 'proxy'

export type MeshJumpRuleView = {
  id: string
  name: string
  kind: JumpRuleKind
  jump_node_id: string
  jump_node_name: string
  local_bind: string
  local_port: number
  remote_host?: string | null
  remote_port?: number | null
  enabled: boolean
  created_at: string
  jump_node_online: boolean
  active: boolean
  bound_addr?: string | null
  traffic: MeshTrafficSnapshot
  start_error?: string | null
}

export type MeshNetworkStatusView = {
  ok: boolean
  mesh_ready: boolean
  self_node_id: string
  host_os?: string
  is_desktop_host?: boolean
  is_root?: boolean
  system_proxy_supported?: boolean
  system_proxy_backend?: string | null
  system_proxy_active?: boolean
  system_proxy_error?: string | null
  tun_exit_supported?: boolean
  tun_exit_unavailable_reason?: string | null
  config: ExitNetworkConfig
  effective_exit_node_id?: string | null
  effective_exit_node_name?: string | null
  proxy_active: boolean
  proxy_addr?: string | null
  proxy_traffic: MeshTrafficSnapshot
  tun_exit_active?: boolean
  tun_exit_error?: string | null
  tun_exit_traffic?: MeshTrafficSnapshot
  inbound_traffic: MeshTrafficSnapshot
  local_physical_subnets: string[]
  available_exit_nodes: ExitNodeCandidateView[]
  exit_health?: ExitHealthView
  active_subnet_routes: ActiveSubnetRouteView[]
  jump_rules: MeshJumpRuleView[]
  bypass_rule_errors?: string[]
  last_error?: string | null
}

export type CreateJumpRuleInput = {
  name?: string
  kind: JumpRuleKind
  jump_node_id: string
  jump_node_name?: string
  local_bind?: string
  local_port?: number
  remote_host?: string
  remote_port?: number
  enabled?: boolean
}

export type UpdateJumpRuleInput = {
  name?: string
  jump_node_id?: string
  jump_node_name?: string
  local_bind?: string
  local_port?: number
  remote_host?: string
  remote_port?: number
  enabled?: boolean
}

export type MeshNetworkProbeResult = {
  ok: boolean
  rtt_ms: number
  resolved_addr?: string | null
}

export async function fetchMeshNetworkStatus(): Promise<MeshNetworkStatusView> {
  assertDesktopControlContext('读取网络管理状态')
  const response = await fetch(localApiUrl('/api/mesh/network/status'), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    throw await readDaemonError(response, '读取网络管理状态失败')
  }
  return (await response.json()) as MeshNetworkStatusView
}

export async function updateMeshExitNetwork(
  patch: ExitNetworkPatch,
): Promise<MeshNetworkStatusView> {
  assertDesktopControlContext('更新出口网络配置')
  const response = await fetch(localApiUrl('/api/mesh/network/exit'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify(patch),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '更新出口网络配置失败')
  }
  return (await response.json()) as MeshNetworkStatusView
}

export async function createMeshJumpRule(
  input: CreateJumpRuleInput,
): Promise<MeshNetworkStatusView> {
  assertDesktopControlContext('创建内网跳板规则')
  const response = await fetch(localApiUrl('/api/mesh/network/jump'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '创建跳板规则失败')
  }
  return (await response.json()) as MeshNetworkStatusView
}

export async function updateMeshJumpRule(
  id: string,
  input: UpdateJumpRuleInput,
): Promise<MeshNetworkStatusView> {
  assertDesktopControlContext('更新内网跳板规则')
  const response = await fetch(localApiUrl(`/api/mesh/network/jump/${encodeURIComponent(id)}`), {
    method: 'PATCH',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '更新跳板规则失败')
  }
  return (await response.json()) as MeshNetworkStatusView
}

export async function deleteMeshJumpRule(id: string): Promise<MeshNetworkStatusView> {
  assertDesktopControlContext('删除内网跳板规则')
  const response = await fetch(localApiUrl(`/api/mesh/network/jump/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: { accept: 'application/json' },
  })
  if (!response.ok) {
    throw await readDaemonError(response, '删除跳板规则失败')
  }
  return (await response.json()) as MeshNetworkStatusView
}

export async function probeMeshNetworkTarget(input: {
  jump_node_id: string
  host: string
  port: number
  purpose?: 'jump' | 'exit'
}): Promise<MeshNetworkProbeResult> {
  assertDesktopControlContext('探测跳板连通性')
  const response = await fetch(localApiUrl('/api/mesh/network/probe'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({
      jump_node_id: input.jump_node_id,
      host: input.host.trim(),
      port: input.port,
      purpose: input.purpose ?? 'jump',
    }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '跳板连通性测试失败')
  }
  return (await response.json()) as MeshNetworkProbeResult
}

// ============================================================================
// Dual-Edition Billing & Personal SaaS Entitlements (Free-All / Subscription)
// ============================================================================

export type HubEdition = 'personal_saas' | 'enterprise'
export type BillingMode = 'free_all' | 'subscription'

export interface BillingPublicInfo {
  edition: HubEdition
  billing_mode: BillingMode
  subscriptions_enabled: boolean
  default_plan_id: string
  free_all_effective_plan_id: string
  self_serve_checkout_enabled: boolean
  notice?: string | null
}

export interface PlanLimitsView {
  max_devices: number
  max_groups: number
  max_mesh_groups: number
  max_domain_routes: number
  max_file_bytes: number
  monthly_credits: number
}

export interface BillingPlanView {
  id: string
  edition: HubEdition
  name: string
  description: string
  price_monthly_cents: number
  price_yearly_cents: number
  currency: string
  limits: PlanLimitsView
  features: string[]
  sort_order: number
  is_public: boolean
  updated_at: string
}

export interface AccountSubscriptionView {
  account_id: string
  plan_id: string
  plan_name: string
  status: string
  source: string
  current_period_start?: string | null
  current_period_end?: string | null
  cancel_at_period_end: boolean
  updated_at: string
}

export interface AccountUsageSummaryView {
  active_devices: number
  owned_groups: number
  owned_mesh_groups: number
  domain_routes: number
  credits_balance: number
  credits_used_30d: number
}

export interface EntitlementSnapshotView {
  account_id: string
  edition: HubEdition
  billing_mode: BillingMode
  billing_enforced: boolean
  assigned_plan_id: string
  effective_plan_id: string
  effective_plan_name: string
  subscription: AccountSubscriptionView
  limits: PlanLimitsView
  usage: AccountUsageSummaryView
  features: string[]
  notice?: string | null
  issued_at: number
  expires_at: number
}

export interface BillingGatewaySummaryView {
  enabled: boolean
  provider_id: string
  public_base_url: string
  key_prefix: string
  default_model: string
  models: string[]
  credits_balance: number
  monthly_credits: number
  credits_used_30d: number
  depleted: boolean
  web_search_supported: boolean
  updated_at: string
}

export interface BillingStatusView {
  hub_url: string
  hub_reachable: boolean
  edition: HubEdition
  billing: BillingPublicInfo
  plans: BillingPlanView[]
  entitlement?: EntitlementSnapshotView | null
  gateway?: BillingGatewaySummaryView | null
  signature_verified: boolean
  offline_grace_active: boolean
  cached_at?: string | null
  error?: string | null
}

export interface BillingCheckoutResult {
  ok: boolean
  mode: string
  message: string
  checkout_url?: string | null
}

export async function fetchBillingStatus(refresh = false): Promise<BillingStatusView> {
  const qs = refresh ? '?refresh=true' : ''
  const response = await fetchLocalWithTimeout(
    localApiUrl(`/api/billing/status${qs}`),
    {
      headers: { accept: 'application/json' },
      cache: 'no-store',
    },
    10_000,
  )
  if (!response.ok) {
    throw await readDaemonError(response, '读取账号订阅与权益状态失败')
  }
  return (await response.json()) as BillingStatusView
}

export async function requestBillingCheckout(
  planId: string,
  billingCycle: 'monthly' | 'yearly' = 'monthly',
): Promise<BillingCheckoutResult> {
  const response = await fetchLocalWithTimeout(
    localApiUrl('/api/billing/checkout'),
    {
      method: 'POST',
      headers: { 'content-type': 'application/json', accept: 'application/json' },
      body: JSON.stringify({ plan_id: planId, billing_cycle: billingCycle }),
    },
    12_000,
  )
  if (!response.ok) {
    throw await readDaemonError(response, '提交订阅变更请求失败')
  }
  return (await response.json()) as BillingCheckoutResult
}
