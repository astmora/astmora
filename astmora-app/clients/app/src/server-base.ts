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

export const DEFAULT_MESH_HUB_URL = ''

const PROFILE_STORAGE_KEY = 'astmora.connection-profile'
const DEFAULT_LOCAL_URL = 'http://127.0.0.1:8000'

export function isTauriDesktop(): boolean {
  if (typeof window === 'undefined') return false
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { invoke?: unknown }
    __TAURI__?: { core?: { invoke?: unknown } }
  }
  return Boolean(win.__TAURI_INTERNALS__?.invoke || win.__TAURI__?.core?.invoke)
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
      localUrl: normalizeBase(parsed.localUrl) || (isTauriDesktop() ? DEFAULT_LOCAL_URL : ''),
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
      const envBase = normalizeBase(import.meta.env.VITE_API_BASE_URL)
      if (envBase) return envBase
      return isTauriDesktop() ? DEFAULT_LOCAL_URL : ''
    }
    const server = normalizeBase(profile.serverUrl)
    if (server) return server
  }
  const envBase = normalizeBase(import.meta.env.VITE_API_BASE_URL)
  if (envBase) return envBase
  // Embedded Tauri desktop builds load from tauri://localhost or http://tauri.localhost
  // (no Vite /api proxy), so default directly to the local runtime before profile hydration.
  if (isTauriDesktop()) {
    return DEFAULT_LOCAL_URL
  }
  return ''
}

export function localRuntimeBaseUrl(): string {
  const profile = getConnectionProfile()
  const local = normalizeBase(profile?.localUrl)
  if (local) return local
  const envBase = normalizeBase(import.meta.env.VITE_API_BASE_URL)
  if (envBase) return envBase
  if (isTauriDesktop()) return DEFAULT_LOCAL_URL
  return ''
}

export function localApiUrl(path: string): string {
  return localRuntimeBaseUrl() + path
}

export function apiUrl(path: string): string {
  return activeRuntimeBaseUrl() + path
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
  local_acp_agents: Array<{ id: string; name: string; available: boolean }>
}

async function tauriInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const win = window as unknown as {
    __TAURI__?: { core?: { invoke?: (c: string, a?: Record<string, unknown>) => Promise<T> } }
    __TAURI_INTERNALS__?: { invoke?: (c: string, a?: Record<string, unknown>) => Promise<T> }
  }
  const invoke = win.__TAURI__?.core?.invoke ?? win.__TAURI_INTERNALS__?.invoke
  if (!invoke) {
    throw new Error('Tauri IPC 不可用')
  }
  return invoke(cmd, args)
}

export async function hydrateDesktopConnectionProfile(timeoutMs = 600): Promise<void> {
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
  bind_address: string
  backend_base_url: string
  urls: string[]
  last_error: string | null
}

export type SetDesktopWebAccessInput = {
  enabled: boolean
  port?: number
  allow_lan?: boolean
  require_token?: boolean
  access_token?: string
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

export async function fetchDesktopConnectionState(): Promise<DesktopConnectionState | null> {
  if (!isTauriDesktop()) return null
  try {
    const state = await tauriInvoke<DesktopConnectionState>('get_desktop_connection_state')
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
  } catch {
    return null
  }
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
    const state = await tauriInvoke<DesktopConnectionState>('switch_desktop_connection_mode', {
      input,
    })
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
          : prev?.meshNodeId,
    meshHubUrl:
      input.mode === 'local'
        ? undefined
        : input.mesh_hub_url !== undefined
          ? input.mesh_hub_url || undefined
          : prev?.meshHubUrl,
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
  moralink_asset_id?: string | null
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

export type MeshStatusView = {
  node_id: string
  device_name: string
  hub_url: string
  account_id?: string | null
  account_handle?: string | null
  auth_mode?: 'anonymous' | 'account' | 'none'
  status: string
  relay_url?: string | null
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
  os: string
  arch: string
  online: boolean
  last_seen_at: string
  capabilities: {
    hands?: boolean
    full_disk?: boolean
    acp_agents?: string[]
  }
  relation: 'self' | 'peer' | 'group_peer'
  scopes: string[]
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
  moralink_asset_id?: string | null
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
  if (typeof window !== 'undefined') {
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
    moralink_asset_id: null,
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
  const endpoints = sanitizeRemoteEndpoints(rawEndpoints, host.activeUrl)
  const normalizedActive = normalizeBase(host.activeUrl)
  const hasNonLoopback = endpoints.some((ep) => ep.kind !== 'loopback' && !isLoopbackUrl(ep.url))
  const activeUrl =
    normalizedActive && (!hasNonLoopback || !isLoopbackUrl(normalizedActive))
      ? normalizedActive
      : endpoints[0]?.url || normalizedActive
  const transport =
    host.transport ?? (host.nodeId ? 'mesh' : 'direct_url')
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

export async function hydrateDesktopEnvironment(timeoutMs = 600): Promise<void> {
  if (!isTauriDesktop()) return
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

  const matchedHost = hosts.find(
    (host) =>
      (profile.meshNodeId && host.nodeId === profile.meshNodeId) ||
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

  window.fetch = (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    try {
      const rawUrl =
        typeof input === 'string' ? input : input instanceof URL ? input.href : input.url
      const origin = typeof window !== 'undefined' ? window.location.origin : 'http://localhost'
      const parsedUrl = new URL(rawUrl, origin)

      if (!isRemoteAuthExemptPath(parsedUrl.pathname)) {
        const activeBase = activeRuntimeBaseUrl()
        const matchesActiveBase = activeBase
          ? rawUrl.startsWith(activeBase)
          : parsedUrl.origin === origin && parsedUrl.pathname.startsWith('/api/')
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
              return originalFetch(new Request(input, { ...init, headers: mergedHeaders }))
            }
            return originalFetch(input, { ...init, headers: mergedHeaders })
          }
        }
      }
    } catch {
      // fall through to original fetch on malformed URLs
    }
    return originalFetch(input, init)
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

export async function fetchMeshStatus(): Promise<MeshStatusView> {
  const response = await fetch(localApiUrl('/api/mesh/status'), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    throw await readDaemonError(response, '读取 Astmora Mesh 状态失败')
  }
  return (await response.json()) as MeshStatusView
}

export async function connectMeshAnonymous(input?: {
  hub_url?: string
  device_name?: string
  access_key?: string
}): Promise<MeshStatusView> {
  const response = await fetch(localApiUrl('/api/mesh/hub/connect'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({
      hub_url: input?.hub_url?.trim() || DEFAULT_MESH_HUB_URL || undefined,
      device_name: input?.device_name?.trim() || undefined,
      access_key: input?.access_key?.trim() || undefined,
    }),
  })
  if (!response.ok) {
    throw await readDaemonError(response, '免账号接入 Astmora Mesh 失败')
  }
  return (await response.json()) as MeshStatusView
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
  return (await response.json()) as MeshStatusView
}

export async function logoutMeshHub(): Promise<MeshStatusView> {
  const response = await fetch(localApiUrl('/api/mesh/hub/logout'), {
    method: 'POST',
    headers: { accept: 'application/json' },
  })
  if (!response.ok) {
    throw await readDaemonError(response, '退出 Hub 登录失败')
  }
  return (await response.json()) as MeshStatusView
}

export async function listMeshNodes(): Promise<MeshNodeSummary[]> {
  const response = await fetch(localApiUrl('/api/mesh/nodes'), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    throw await readDaemonError(response, '读取 Mesh 节点列表失败')
  }
  const data = (await response.json()) as { nodes?: MeshNodeSummary[] }
  return data.nodes ?? []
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

export async function openMeshTunnel(nodeId: string): Promise<MeshTunnelView> {
  const response = await fetch(localApiUrl('/api/mesh/tunnels/open'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({ node_id: nodeId }),
  })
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
  saveHostProfile({
    id: existing?.id || node.daemonId || node.nodeId,
    daemonId: existing?.daemonId || node.daemonId || node.nodeId,
    name: node.name || existing?.name || node.nodeId,
    activeUrl: tunnelUrl,
    endpoints: existing?.endpoints ?? [],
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
  })
  if (isTauriDesktop()) {
    void tauriInvoke('set_active_shared_host', { activeHost: cleanHost.daemonId }).catch(() => undefined)
  }
  notifySpaceSwitched()
  return targetUrl
}
