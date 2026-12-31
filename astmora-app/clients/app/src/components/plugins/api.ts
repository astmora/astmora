import type { PluginBadge, PluginStatusTone } from '@/components/plugins/plugin-card-shell'
import type { PluginKind } from '@/lib/plugin-kind'
import {
  syncAndFetchNativePluginModule,
  type NativePluginModulePayload,
} from '@/lib/plugin-native-host'
import { ensureInitialPeerPluginSync, syncPluginPeerWithActiveHost } from '@/lib/plugin-sync'
import { fetchPluginUiBundleWithCache } from '@/lib/plugin-ui-cache'
import {
  activePluginRuntimeBaseUrl,
  apiUrl,
  getPluginRuntimeLocation,
  hasLocalDaemonEndpoint,
  isConnectedToRemoteHost,
  localApiUrl,
  pluginApiUrl,
  setPluginRuntimeLocationLocalCache,
  syncPluginRuntimeLocations,
  type PluginRuntimeLocation,
} from '@/server-base'

export type { PluginKind }
export type PluginCapability = 'tools' | 'prompt' | 'guard' | 'channel' | 'ui'
export type PluginFieldType = 'url' | 'secret' | 'text' | 'boolean' | 'select'
export type PluginOrigin = 'builtin' | 'custom' | 'market' | 'external'

export type PluginConfigField = {
  key: string
  label: string
  field_type: PluginFieldType
  required?: boolean
  secret?: boolean
  placeholder?: string
  help?: string
  default_value?: unknown
  options?: { value: string; label: string }[]
}

export type PluginActionType =
  | 'open_ui'
  | 'open_panel'
  | 'run_prompt'
  | 'emit_event'
  | 'rpc'
  | 'open_url'

export type PluginActionSpec = {
  type: PluginActionType | string
  target?: string
  prompt?: string
  submit?: boolean
  event_type?: string
  method?: string
  params?: Record<string, unknown>
  url?: string
}

export type PluginCommandContribution = {
  id: string
  title: string
  category?: string
  description?: string
  icon?: string
  shortcut?: string
  action: PluginActionSpec
}

export type PluginSlashCommandContribution = {
  name: string
  title: string
  description: string
  arg_hint?: string
  action: PluginActionSpec
}

export type PluginWorkbenchPanelContribution = {
  id: string
  title: string
  icon?: string
  ui_module?: string
  html_entry?: string
  url?: string
  bridge_scopes?: string[]
  default_width?: number
}

export type PluginStatusBarContribution = {
  id: string
  side: 'left' | 'right' | string
  priority?: number
  label: string
  title?: string
  badge?: string
  tone?: 'default' | 'brand' | 'ok' | 'warn' | 'danger' | string
  command?: string
}

export type PluginComposerActionContribution = {
  id: string
  label: string
  title?: string
  icon?: string
  command?: string
  action?: PluginActionSpec
}

export type PluginContributes = {
  commands?: PluginCommandContribution[]
  slash_commands?: PluginSlashCommandContribution[]
  workbench_panels?: PluginWorkbenchPanelContribution[]
  status_bar?: PluginStatusBarContribution[]
  composer_actions?: PluginComposerActionContribution[]
}

export type PluginRuntimeSnapshot = {
  kind: string
  state: 'running' | 'starting' | 'preparing' | 'stopped' | 'error' | 'on_demand' | string
  pid?: number
  port?: number
  base_url?: string
  rpc_available?: boolean
  mcp_url?: string
  error?: string
  restarts?: number
  started_at?: string
  runtime_source?: 'managed' | 'bundled' | 'system' | 'system_legacy' | 'plugin_local' | string
  runtime_version?: string
  status_message?: string
  progress_percent?: number
}

export type ManagedRuntimeStatus = {
  name: string
  available: boolean
  state: 'ready' | 'preparing' | 'missing' | 'error' | string
  source?: string
  version?: string
  min_version?: string
  managed_version?: string
  path?: string
  auto_download_enabled: boolean
  progress_percent?: number
  downloaded_bytes?: number
  total_bytes?: number
  message?: string
  error?: string
}

export type PluginManifest = {
  schema_version: number
  id: string
  name: string
  version: string
  kind?: PluginKind
  category: string
  icon: string
  icon_url?: string
  description: string
  capabilities: PluginCapability[]
  credential_id?: string
  removable: boolean
  config_schema: PluginConfigField[]
  origin: PluginOrigin
  tools?: string[]
  scripts?: string[]
  has_skill_doc?: boolean
  has_remote_service?: boolean
  has_bundled_ui?: boolean
  has_native_ui?: boolean
  has_managed_runtime?: boolean
  has_rpc?: boolean
  has_cli?: boolean
  cli_entry?: string
  cli_command?: string
  declared_mcp_count?: number
  contributes?: PluginContributes
  storage_root?: 'apps' | 'plugins' | string
  manifest_file?: string
}

export type PluginNavEntry = {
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

export type PluginStatusSnapshot = {
  enabled: boolean
  configured: boolean
  credential_saved: boolean
  connected: boolean
  detected: boolean
  tone: PluginStatusTone
  summary: string
  subtitle?: string
  badges: PluginBadge[]
  attention_count: number
  quick_enable_supported: boolean
  external_links?: { label: string; url: string }[]
  nav_entry?: PluginNavEntry
  config_values: Record<string, unknown>
  runtime?: PluginRuntimeSnapshot
  error?: string
}

export type PluginRecord = {
  manifest: PluginManifest
  status: PluginStatusSnapshot
  runtime_location?: PluginRuntimeLocation
  runtime_location_overridden?: boolean
  skill_body?: string
  html_body?: string
}

export type BundledPluginUiResponse = {
  ok: boolean
  plugin_id: string
  entry: string
  html: string
  sha256: string
  bridge_scopes: string[]
  from_cache?: boolean
}

export type PluginSummaryStats = {
  total: number
  enabled: number
  online: number
  attention_total: number
}

export type PluginsListResponse = {
  ok: boolean
  schema_version: number
  summary: PluginSummaryStats
  plugins: PluginRecord[]
}

export type PluginMarketSource = {
  id: string
  name: string
  location: string
  branch: string
  builtin: boolean
  writable?: boolean
  last_synced_at?: string
  /** 面向用户的中文说明（不含本机路径与 git 原始报错）。 */
  last_error?: string
  /** not_synced | stale_lock | network | auth | parse | config | unknown */
  last_error_code?: string
}

export type MarketPluginEntry = {
  id: string
  source_id: string
  source_name: string
  name: string
  version: string
  kind?: PluginKind
  icon?: string
  category: string
  tags: string[]
  description: string
  capabilities: PluginCapability[]
  required_tools: string[]
  has_config_schema: boolean
  has_adapter: boolean
  tree_sha256?: string
  trained_target_count: number
  installed: boolean
  installed_version?: string
  /** All published versions, ascending. Present when the source exposes them. */
  available_versions?: string[]
}

export type MarketBlueprintEntry = {
  id: string
  source_id: string
  source_name: string
  name: string
  version: string
  category: string
  description: string
  requires_plugins: string[]
  permission_mode?: string
  installed: boolean
}

export type PluginMarketResponse = {
  ok: boolean
  sources: PluginMarketSource[]
  plugins: MarketPluginEntry[]
  blueprints: MarketBlueprintEntry[]
}

export type PublishMarketPluginRequest = {
  id: string
  source_id?: string
  version?: string
}

export type PublishMarketPluginResult = {
  id: string
  name: string
  version: string
  kind: PluginKind
  source_id: string
  source_name: string
  tree_sha256: string
  market_path: string
}

export type UpsertSkillPluginPayload = {
  id: string
  name?: string
  version?: string
  kind?: PluginKind
  category?: string
  icon?: string
  description: string
  tools: string[]
  body: string
  config_schema?: PluginConfigField[]
  nav_entry?: PluginNavEntry
  html_body?: string
}

export async function fetchPlugins(): Promise<PluginsListResponse> {
  const response = await fetch(pluginApiUrl('/api/plugins'), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    throw new Error('无法读取插件列表')
  }
  const data = (await response.json()) as PluginsListResponse
  syncPluginRuntimeLocations(data.plugins ?? [])
  return data
}

export async function updatePluginRuntimeLocation(
  id: string,
  runtimeLocation: PluginRuntimeLocation | null,
): Promise<{ ok: boolean; plugin_id: string; runtime_location: PluginRuntimeLocation; overridden: boolean }> {
  const response = await fetch(apiUrl(`/api/plugins/${encodeURIComponent(id)}/runtime-location`), {
    method: 'PUT',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify({ runtime_location: runtimeLocation }),
  })
  const payload = (await response.json().catch(() => null)) as
    | { ok?: boolean; plugin_id?: string; runtime_location?: PluginRuntimeLocation; overridden?: boolean; message?: string; error?: string }
    | null
  if (!response.ok || !payload?.runtime_location) {
    throw new Error(payload?.message || payload?.error || '更新插件运行位置失败')
  }
  setPluginRuntimeLocationLocalCache(id, payload.runtime_location)
  if (payload.runtime_location === 'client_local' && isConnectedToRemoteHost()) {
    void syncPluginPeerWithActiveHost({ syncNow: true, pluginIds: [id], force: true }).catch(
      () => null,
    )
  }
  return {
    ok: true,
    plugin_id: id,
    runtime_location: payload.runtime_location,
    overridden: Boolean(payload.overridden),
  }
}

export async function fetchPluginDetail(id: string): Promise<PluginRecord> {
  if (getPluginRuntimeLocation(id) === 'client_local') {
    await ensureInitialPeerPluginSync()
  }
  let response = await fetch(pluginApiUrl(`/api/plugins/${encodeURIComponent(id)}`, id), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (response.status === 404 && isConnectedToRemoteHost() && getPluginRuntimeLocation(id) === 'client_local') {
    await syncPluginPeerWithActiveHost({ syncNow: true, pluginIds: [id], force: true }).catch(() => null)
    response = await fetch(pluginApiUrl(`/api/plugins/${encodeURIComponent(id)}`, id), {
      headers: { accept: 'application/json' },
      cache: 'no-store',
    })
  }
  const payload = (await response.json().catch(() => null)) as
    | { ok?: boolean; plugin?: PluginRecord; error?: string }
    | null
  if (!response.ok || !payload?.plugin) {
    throw new Error(payload?.error || '读取插件详情失败')
  }
  syncPluginRuntimeLocations([payload.plugin])
  return payload.plugin
}

export async function fetchPluginUiBundle(
  id: string,
  entry?: string,
  options?: { forceRefresh?: boolean },
): Promise<BundledPluginUiResponse> {
  const isClientLocal = getPluginRuntimeLocation(id) === 'client_local'
  if (isClientLocal) {
    await ensureInitialPeerPluginSync()
  }
  const qs = entry && entry.trim() ? `?entry=${encodeURIComponent(entry.trim())}` : ''
  const req = {
    url: pluginApiUrl(`/api/plugins/${encodeURIComponent(id)}/ui${qs}`, id),
    hostBase: activePluginRuntimeBaseUrl(id),
    pluginId: id,
    entry,
    forceRefresh: options?.forceRefresh,
  }
  try {
    return await fetchPluginUiBundleWithCache(req)
  } catch (err) {
    if (isConnectedToRemoteHost() && isClientLocal) {
      await syncPluginPeerWithActiveHost({ syncNow: true, pluginIds: [id], force: true }).catch(() => null)
      return fetchPluginUiBundleWithCache({ ...req, forceRefresh: true })
    }
    throw err
  }
}

export async function fetchPluginUiModule(
  id: string,
  entry?: string,
  options?: { forceRefresh?: boolean },
): Promise<NativePluginModulePayload> {
  const isClientLocal = getPluginRuntimeLocation(id) === 'client_local'
  if (isClientLocal) {
    await ensureInitialPeerPluginSync()
  }
  const trimmedEntry = entry?.trim() ?? ''
  const qs = trimmedEntry ? `?entry=${encodeURIComponent(trimmedEntry)}` : ''
  const canUseLocalDaemon = hasLocalDaemonEndpoint()
  const fetchParams = {
    hostModuleUrl: pluginApiUrl(`/api/plugins/${encodeURIComponent(id)}/module${qs}`, id),
    hostBase: activePluginRuntimeBaseUrl(id),
    pluginId: id,
    entry: trimmedEntry || undefined,
    localModuleGetUrl: canUseLocalDaemon
      ? localApiUrl(`/api/plugins/local-modules/${encodeURIComponent(id)}${qs}`)
      : null,
    localModuleSyncUrl: canUseLocalDaemon ? localApiUrl('/api/plugins/local-modules/sync') : null,
    forceRefresh: options?.forceRefresh,
  }
  try {
    return await syncAndFetchNativePluginModule(fetchParams)
  } catch (err) {
    if (isConnectedToRemoteHost() && isClientLocal) {
      await syncPluginPeerWithActiveHost({ syncNow: true, pluginIds: [id], force: true }).catch(() => null)
      return syncAndFetchNativePluginModule({ ...fetchParams, forceRefresh: true })
    }
    throw err
  }
}

export async function callPluginRpc(
  id: string,
  method: string,
  params: Record<string, unknown> = {},
): Promise<unknown> {
  const response = await fetch(pluginApiUrl(`/api/plugins/${encodeURIComponent(id)}/rpc`), {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify({ method, params }),
  })
  const payload = (await response.json().catch(() => null)) as
    | { ok?: boolean; result?: unknown; error?: string }
    | null
  if (!response.ok || payload?.ok === false) {
    throw new Error(payload?.error || `插件 RPC 失败 (HTTP ${response.status})`)
  }
  return payload?.result
}

export async function restartPluginRuntime(id: string): Promise<PluginRuntimeSnapshot> {
  const response = await fetch(pluginApiUrl(`/api/plugins/${encodeURIComponent(id)}/runtime/restart`), {
    method: 'POST',
    headers: { accept: 'application/json' },
  })
  const payload = (await response.json().catch(() => null)) as
    | { ok?: boolean; runtime?: PluginRuntimeSnapshot; error?: string }
    | null
  if (!response.ok || !payload?.runtime) {
    throw new Error(payload?.error || '重启插件托管服务失败')
  }
  return payload.runtime
}

export async function fetchPluginRuntimes(): Promise<ManagedRuntimeStatus[]> {
  const response = await fetch(pluginApiUrl('/api/plugins/runtimes'), {
    headers: { accept: 'application/json' },
  })
  const payload = (await response.json().catch(() => null)) as
    | { ok?: boolean; runtimes?: ManagedRuntimeStatus[]; error?: string }
    | null
  if (!response.ok || !Array.isArray(payload?.runtimes)) {
    throw new Error(payload?.error || '获取运行时状态失败')
  }
  return payload.runtimes
}

export async function ensurePluginRuntime(name: string): Promise<ManagedRuntimeStatus> {
  const response = await fetch(
    pluginApiUrl(`/api/plugins/runtimes/${encodeURIComponent(name)}/ensure`),
    {
      method: 'POST',
      headers: { accept: 'application/json' },
    },
  )
  const payload = (await response.json().catch(() => null)) as
    | { ok?: boolean; runtime?: ManagedRuntimeStatus; error?: string }
    | null
  if (!response.ok || !payload?.runtime) {
    throw new Error(payload?.error || `准备 ${name} 运行时失败`)
  }
  return payload.runtime
}

export async function updateUnifiedPluginConfig(
  id: string,
  body: { enabled?: boolean; values?: Record<string, unknown> },
): Promise<{ ok: boolean; plugin: PluginRecord }> {
  const response = await fetch(pluginApiUrl(`/api/plugins/${encodeURIComponent(id)}/config`), {
    method: 'PUT',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify(body),
  })
  const payload = (await response.json().catch(() => null)) as
    | { ok?: boolean; plugin?: PluginRecord; error?: string }
    | null
  if (!response.ok || !payload?.plugin) {
    throw new Error(payload?.error || '保存插件配置失败')
  }
  return { ok: true, plugin: payload.plugin }
}

export async function upsertSkillPlugin(
  body: UpsertSkillPluginPayload,
): Promise<{ ok: boolean; plugin: PluginRecord }> {
  const response = await fetch(pluginApiUrl('/api/plugins/skill'), {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify(body),
  })
  const payload = (await response.json().catch(() => null)) as
    | { ok?: boolean; plugin?: PluginRecord; error?: string }
    | null
  if (!response.ok || !payload?.plugin) {
    throw new Error(payload?.error || '保存 Skill 插件失败')
  }
  return { ok: true, plugin: payload.plugin }
}

export async function removePlugin(id: string): Promise<void> {
  const response = await fetch(pluginApiUrl(`/api/plugins/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: { accept: 'application/json' },
  })
  const payload = (await response.json().catch(() => null)) as { error?: string } | null
  if (!response.ok) {
    throw new Error(payload?.error || '移除插件失败')
  }
}

export async function registerExternalPlugin(
  url: string,
): Promise<{ ok: boolean; plugin: PluginRecord }> {
  const response = await fetch(pluginApiUrl('/api/plugins/external'), {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify({ url }),
  })
  const payload = (await response.json().catch(() => null)) as
    | { ok?: boolean; plugin?: PluginRecord; error?: string }
    | null
  if (!response.ok || !payload?.plugin) {
    throw new Error(payload?.error || '接入插件失败')
  }
  return { ok: true, plugin: payload.plugin }
}

export async function refreshExternalPlugin(
  id: string,
): Promise<{ ok: boolean; plugin: PluginRecord }> {
  const response = await fetch(pluginApiUrl(`/api/plugins/external/${encodeURIComponent(id)}/refresh`), {
    method: 'POST',
    headers: { accept: 'application/json' },
  })
  const payload = (await response.json().catch(() => null)) as
    | { ok?: boolean; plugin?: PluginRecord; error?: string }
    | null
  if (!response.ok || !payload?.plugin) {
    throw new Error(payload?.error || '刷新插件清单失败')
  }
  return { ok: true, plugin: payload.plugin }
}

export async function fetchPluginMarket(): Promise<PluginMarketResponse> {
  const response = await fetch(pluginApiUrl('/api/plugins/market'), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    throw new Error('无法加载插件市场索引')
  }
  return (await response.json()) as PluginMarketResponse
}

export async function syncPluginMarket(): Promise<PluginMarketResponse> {
  const response = await fetch(pluginApiUrl('/api/plugins/market/sync'), {
    method: 'POST',
    headers: { accept: 'application/json' },
  })
  if (!response.ok) {
    throw new Error('同步插件市场索引失败')
  }
  return (await response.json()) as PluginMarketResponse
}

export async function addMarketSource(body: {
  id: string
  name?: string
  location: string
  branch?: string
}): Promise<PluginMarketSource[]> {
  const response = await fetch(pluginApiUrl('/api/plugins/market/sources'), {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify(body),
  })
  const payload = (await response.json().catch(() => null)) as
    | { sources?: PluginMarketSource[]; error?: string }
    | null
  if (!response.ok || !payload?.sources) {
    throw new Error(payload?.error || '添加市场软件源失败')
  }
  return payload.sources
}

export async function installMarketPlugin(body: {
  source_id?: string
  id: string
  version?: string
}): Promise<PluginRecord> {
  const response = await fetch(pluginApiUrl('/api/plugins/market/install/plugin'), {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify(body),
  })
  const payload = (await response.json().catch(() => null)) as
    | { plugin?: PluginRecord; error?: string }
    | null
  if (!response.ok || !payload?.plugin) {
    throw new Error(payload?.error || '安装插件失败')
  }
  return payload.plugin
}

export async function uninstallMarketPlugin(id: string): Promise<void> {
  const response = await fetch(pluginApiUrl('/api/plugins/market/uninstall/plugin'), {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify({ id }),
  })
  const payload = (await response.json().catch(() => null)) as { error?: string } | null
  if (!response.ok) {
    throw new Error(payload?.error || '卸载插件失败')
  }
}

export async function installMarketBlueprint(body: {
  source_id?: string
  id: string
}): Promise<{ installed_plugins: string[] }> {
  const response = await fetch(pluginApiUrl('/api/plugins/market/install/blueprint'), {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify(body),
  })
  const payload = (await response.json().catch(() => null)) as
    | { installed_plugins?: string[]; error?: string }
    | null
  if (!response.ok) {
    throw new Error(payload?.error || '安装角色模板失败')
  }
  return {
    installed_plugins: payload?.installed_plugins ?? [],
  }
}

export async function publishMarketPlugin(
  body: PublishMarketPluginRequest,
): Promise<PublishMarketPluginResult> {
  const response = await fetch(pluginApiUrl('/api/plugins/market/publish'), {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify(body),
  })
  const payload = (await response.json().catch(() => null)) as
    | { published?: PublishMarketPluginResult; error?: string }
    | null
  if (!response.ok || !payload?.published) {
    throw new Error(payload?.error || '发布到市场源失败')
  }
  return payload.published
}

export type AppPublishScope = 'personal' | 'hubnet'
export type AppAccessMode = 'open' | 'passcode' | 'allowlist'

export type AppPublishEntryView = {
  plugin_id: string
  plugin_name: string
  publishable: boolean
  publish_blocked_reason?: string | null
  enabled: boolean
  subdomain: string
  scope: AppPublishScope
  access_mode: AppAccessMode
  has_passcode: boolean
  allowed_accounts: string[]
  default_role: string
  hubnet_url?: string | null
  personal_url?: string | null
  updated_at: string
}

export type AppGatewayBriefView = {
  running: boolean
  listen_addr?: string | null
  port?: number | null
  last_error?: string | null
  tun_running: boolean
  self_mesh_ip?: string | null
  self_mesh_domain?: string | null
  hubnet_enabled: boolean
  hubnet_domain_suffix: string
  hubnet_allow_inbound: boolean
}

export type HubMarketAppView = {
  id: string
  plugin_id: string
  owner_account_id: string
  owner_handle: string
  owner_display_name?: string | null
  owner_avatar_url?: string | null
  host_node_id: string
  host_device_name: string
  host_mesh_domain?: string | null
  host_mesh_ip?: string | null
  host_online: boolean
  host_hubnet_allow_inbound: boolean
  subdomain: string
  port: number
  access_url?: string | null
  name: string
  description: string
  category: string
  icon: string
  tags: string[]
  access_mode: string
  default_role: string
  review_account?: string | null
  review_instructions?: string | null
  review_status: 'pending' | 'approved' | 'rejected' | 'suspended' | string
  review_note?: string | null
  reviewed_at?: string | null
  created_at: string
  updated_at: string
}

export type HubStorePackagePermissions = {
  network_domains: string[]
  filesystem_write: boolean
  exec_scripts: boolean
  credential_kinds: string[]
  bridge_scopes: string[]
}

export type HubStorePackageView = {
  id: string
  app_id: string
  version: string
  owner_account_id: string
  owner_handle: string
  owner_display_name?: string | null
  host_node_id?: string | null
  name: string
  description: string
  category: string
  icon: string
  tags: string[]
  runtime_kind: string
  has_native_ui: boolean
  permissions: HubStorePackagePermissions
  min_core_version?: string | null
  package_sha256: string
  package_size_bytes: number
  changelog: string
  review_status: 'pending' | 'approved' | 'rejected' | 'suspended' | string
  review_note?: string | null
  reviewed_at?: string | null
  created_at: string
  updated_at: string
}

export type HubMarketAppsResponse = {
  apps: HubMarketAppView[]
  hubnet: {
    enabled: boolean
    domain_suffix: string
    allow_self_claim_domain: boolean
  }
  mesh_ready: boolean
  tun_running: boolean
  self_node_id?: string | null
  self_account_id?: string | null
}

export type PluginPublishDetailResponse = {
  entry: AppPublishEntryView
  market_listing?: HubMarketAppView | null
  package_listings?: HubStorePackageView[]
  gateway: AppGatewayBriefView
}

export type UpsertAppPublishInput = {
  enabled: boolean
  subdomain: string
  scope: AppPublishScope
  access_mode: AppAccessMode
  passcode?: string
  allowed_accounts: string[]
  default_role: string
}

export type SubmitPluginMarketInput = {
  subdomain?: string
  name?: string
  description?: string
  category?: string
  tags?: string[]
  review_account?: string
  review_instructions?: string
  auto_enable_inbound?: boolean
  auto_claim_domain?: boolean
}

export async function fetchPluginPublish(id: string): Promise<PluginPublishDetailResponse> {
  const response = await fetch(apiUrl(`/api/plugins/${encodeURIComponent(id)}/publish`), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  const payload = (await response.json().catch(() => null)) as
    | (PluginPublishDetailResponse & { error?: string; message?: string })
    | null
  if (!response.ok || !payload?.entry) {
    throw new Error(payload?.message || payload?.error || '读取应用发布配置失败')
  }
  return {
    entry: payload.entry,
    market_listing: payload.market_listing ?? null,
    package_listings: payload.package_listings ?? [],
    gateway: payload.gateway,
  }
}

export async function savePluginPublish(
  id: string,
  input: UpsertAppPublishInput,
): Promise<PluginPublishDetailResponse> {
  const response = await fetch(apiUrl(`/api/plugins/${encodeURIComponent(id)}/publish`), {
    method: 'PUT',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify(input),
  })
  const payload = (await response.json().catch(() => null)) as
    | (PluginPublishDetailResponse & { error?: string; message?: string })
    | null
  if (!response.ok || !payload?.entry) {
    throw new Error(payload?.message || payload?.error || '保存应用私网发布配置失败')
  }
  return {
    entry: payload.entry,
    market_listing: payload.market_listing ?? null,
    gateway: payload.gateway,
  }
}

export async function fetchHubMarketApps(): Promise<HubMarketAppsResponse> {
  const response = await fetch(apiUrl('/api/plugins/hub-market'), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  const payload = (await response.json().catch(() => null)) as
    | (HubMarketAppsResponse & { error?: string; message?: string })
    | null
  if (!response.ok || !payload) {
    throw new Error(payload?.message || payload?.error || '读取 Hub 组网应用市场失败')
  }
  return payload
}

export async function submitPluginToHubMarket(
  id: string,
  input: SubmitPluginMarketInput,
): Promise<PluginPublishDetailResponse> {
  const response = await fetch(apiUrl(`/api/plugins/${encodeURIComponent(id)}/publish/market`), {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify(input),
  })
  const payload = (await response.json().catch(() => null)) as
    | (PluginPublishDetailResponse & { error?: string; message?: string })
    | null
  if (!response.ok || !payload?.market_listing) {
    throw new Error(payload?.message || payload?.error || '提交在线应用审核失败')
  }
  return {
    entry: payload.entry,
    market_listing: payload.market_listing,
    gateway: payload.gateway,
  }
}

export async function withdrawPluginFromHubMarket(id: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/plugins/${encodeURIComponent(id)}/publish/market`), {
    method: 'DELETE',
    headers: { accept: 'application/json' },
  })
  if (!response.ok) {
    const payload = (await response.json().catch(() => null)) as
      | { error?: string; message?: string }
      | null
    throw new Error(payload?.message || payload?.error || '撤回在线应用申请失败')
  }
}

export async function uploadPluginPackageToHub(
  id: string,
  changelog = '',
): Promise<{ package: HubStorePackageView; package_listings: HubStorePackageView[] }> {
  const response = await fetch(apiUrl(`/api/plugins/${encodeURIComponent(id)}/publish/package`), {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify({ changelog }),
  })
  const payload = (await response.json().catch(() => null)) as
    | {
        package?: HubStorePackageView
        package_listings?: HubStorePackageView[]
        error?: string
        message?: string
      }
    | null
  if (!response.ok || !payload?.package) {
    throw new Error(payload?.message || payload?.error || '上传应用包到 Hub 审核失败')
  }
  return {
    package: payload.package,
    package_listings: payload.package_listings ?? [payload.package],
  }
}

export async function withdrawPluginPackageFromHub(id: string, pkgId: string): Promise<void> {
  const response = await fetch(
    apiUrl(`/api/plugins/${encodeURIComponent(id)}/publish/package/${encodeURIComponent(pkgId)}`),
    {
      method: 'DELETE',
      headers: { accept: 'application/json' },
    },
  )
  if (!response.ok) {
    const payload = (await response.json().catch(() => null)) as
      | { error?: string; message?: string }
      | null
    throw new Error(payload?.message || payload?.error || '撤回应用包提交失败')
  }
}

export type ExternalSkillSyncState = 'not_installed' | 'up_to_date' | 'outdated'

export type ExternalSkillTargetView = {
  id: string
  name: string
  short_path: string
  skills_dir: string
  skill_file: string
  detected: boolean
  installed: boolean
  state: ExternalSkillSyncState
  installed_sha256?: string
  installed_updated_at?: string
}

export type ExternalSkillStatusResponse = {
  ok: boolean
  plugin_id: string
  plugin_name: string
  source_version: string
  source_sha256: string
  has_skill_doc: boolean
  detected_count: number
  installed_count: number
  outdated_count: number
  targets: ExternalSkillTargetView[]
}

export type ExternalSkillOpItem = {
  target_id: string
  target_name: string
  action: 'installed' | 'updated' | 'unchanged' | 'uninstalled' | 'not_found' | string
  skill_file: string
}

export type ExternalSkillOpResponse = {
  ok: boolean
  plugin_id: string
  results: ExternalSkillOpItem[]
  status: ExternalSkillStatusResponse
}

export type InstallExternalSkillInput = {
  targets?: string[]
  all_detected?: boolean
  update_installed?: boolean
  custom_dir?: string
}

export type UninstallExternalSkillInput = {
  targets?: string[]
  all_installed?: boolean
  custom_dir?: string
}

export type ExternalSkillTargetHost = 'local' | 'remote'

export type ExternalSkillSourcePayload = {
  plugin_id: string
  plugin_name?: string
  description?: string
  version?: string
  skill_body?: string
}

export type ExternalSkillRequestOptions = {
  targetHost?: ExternalSkillTargetHost
  source?: ExternalSkillSourcePayload
}

function shouldUseLocalDirectExternalSkills(options?: ExternalSkillRequestOptions): boolean {
  return (
    options?.targetHost === 'local' &&
    isConnectedToRemoteHost() &&
    hasLocalDaemonEndpoint()
  )
}

function formatExternalSkillHttpError(
  response: Response,
  payload: { error?: string; message?: string } | null,
  fallback: string,
  useLocalDirect: boolean,
): string {
  if (payload?.message) return payload.message
  if (payload?.error) return payload.error
  if (response.status === 404) {
    return useLocalDirect
      ? '本机 Astmora 后台服务版本过旧（404），尚未支持本机直写外部 Skill，请先升级本机客户端或切换为「远端主机」'
      : '目标主机上的 Astmora 服务版本过旧（404），尚未支持外部 Skill 分发接口，请先升级该主机的 Astmora 服务'
  }
  if (response.status === 403) {
    return '无权访问目标主机的外部 Skill 分发接口（403），请确认已使用本机或同账号可信终端连接'
  }
  return `${fallback}（HTTP ${response.status}）`
}

export async function fetchPluginExternalSkills(
  id: string,
  options?: ExternalSkillRequestOptions,
): Promise<ExternalSkillStatusResponse> {
  const useLocalDirect = shouldUseLocalDirectExternalSkills(options)
  let response: Response
  try {
    response = useLocalDirect
      ? await fetch(localApiUrl('/api/plugins/external-skills/inspect'), {
          method: 'POST',
          headers: {
            'content-type': 'application/json',
            accept: 'application/json',
          },
          body: JSON.stringify({
            plugin_id: options?.source?.plugin_id || id,
            plugin_name: options?.source?.plugin_name ?? '',
            description: options?.source?.description ?? '',
            version: options?.source?.version ?? '',
            skill_body: options?.source?.skill_body ?? null,
          }),
          cache: 'no-store',
        })
      : await fetch(apiUrl(`/api/plugins/${encodeURIComponent(id)}/external-skills`), {
          headers: { accept: 'application/json' },
          cache: 'no-store',
        })
  } catch {
    throw new Error(
      useLocalDirect
        ? '无法连接本机 Astmora 后台服务，请确认本机服务已启动，或切换为「远端主机」'
        : '无法连接目标主机的 Astmora 服务，请检查网络连接后重试',
    )
  }
  const payload = (await response.json().catch(() => null)) as
    | (ExternalSkillStatusResponse & { error?: string; message?: string })
    | null
  if (!response.ok || !payload?.ok) {
    throw new Error(
      formatExternalSkillHttpError(
        response,
        payload,
        '读取外部 AI 工具 Skill 状态失败',
        useLocalDirect,
      ),
    )
  }
  return payload
}

export async function installPluginExternalSkills(
  id: string,
  input: InstallExternalSkillInput,
  options?: ExternalSkillRequestOptions,
): Promise<ExternalSkillOpResponse> {
  const useLocalDirect = shouldUseLocalDirectExternalSkills(options)
  let response: Response
  try {
    response = useLocalDirect
      ? await fetch(localApiUrl('/api/plugins/external-skills/install'), {
          method: 'POST',
          headers: {
            'content-type': 'application/json',
            accept: 'application/json',
          },
          body: JSON.stringify({
            plugin_id: options?.source?.plugin_id || id,
            plugin_name: options?.source?.plugin_name ?? '',
            description: options?.source?.description ?? '',
            version: options?.source?.version ?? '',
            skill_body: options?.source?.skill_body ?? null,
            ...input,
          }),
        })
      : await fetch(apiUrl(`/api/plugins/${encodeURIComponent(id)}/external-skills/install`), {
          method: 'POST',
          headers: {
            'content-type': 'application/json',
            accept: 'application/json',
          },
          body: JSON.stringify(input),
        })
  } catch {
    throw new Error(
      useLocalDirect
        ? '无法连接本机 Astmora 后台服务，请确认本机服务已启动，或切换为「远端主机」'
        : '无法连接目标主机的 Astmora 服务，请检查网络连接后重试',
    )
  }
  const payload = (await response.json().catch(() => null)) as
    | (ExternalSkillOpResponse & { error?: string; message?: string })
    | null
  if (!response.ok || !payload?.ok) {
    throw new Error(
      formatExternalSkillHttpError(
        response,
        payload,
        '安装或更新外部 AI 工具 Skill 失败',
        useLocalDirect,
      ),
    )
  }
  return payload
}

export async function uninstallPluginExternalSkills(
  id: string,
  input: UninstallExternalSkillInput,
  options?: ExternalSkillRequestOptions,
): Promise<ExternalSkillOpResponse> {
  const useLocalDirect = shouldUseLocalDirectExternalSkills(options)
  let response: Response
  try {
    response = useLocalDirect
      ? await fetch(localApiUrl('/api/plugins/external-skills/uninstall'), {
          method: 'POST',
          headers: {
            'content-type': 'application/json',
            accept: 'application/json',
          },
          body: JSON.stringify({
            plugin_id: options?.source?.plugin_id || id,
            plugin_name: options?.source?.plugin_name ?? '',
            description: options?.source?.description ?? '',
            version: options?.source?.version ?? '',
            skill_body: options?.source?.skill_body ?? null,
            ...input,
          }),
        })
      : await fetch(apiUrl(`/api/plugins/${encodeURIComponent(id)}/external-skills/uninstall`), {
          method: 'POST',
          headers: {
            'content-type': 'application/json',
            accept: 'application/json',
          },
          body: JSON.stringify(input),
        })
  } catch {
    throw new Error(
      useLocalDirect
        ? '无法连接本机 Astmora 后台服务，请确认本机服务已启动，或切换为「远端主机」'
        : '无法连接目标主机的 Astmora 服务，请检查网络连接后重试',
    )
  }
  const payload = (await response.json().catch(() => null)) as
    | (ExternalSkillOpResponse & { error?: string; message?: string })
    | null
  if (!response.ok || !payload?.ok) {
    throw new Error(
      formatExternalSkillHttpError(
        response,
        payload,
        '卸载外部 AI 工具 Skill 失败',
        useLocalDirect,
      ),
    )
  }
  return payload
}

/** 同步按钮与空态指引共用的可见文案（保持完全一致）。 */
export const MARKET_SYNC_LABEL = '同步市场索引'
export const MARKET_SYNCING_LABEL = '同步中…'

/** 尚未同步（缓存为空）属于引导态，而不是错误态。 */
export function isNotSyncedSource(source: PluginMarketSource): boolean {
  return source.last_error_code === 'not_synced'
}

/** 真正同步失败的源（排除「尚未同步」引导态）。 */
export function failedMarketSources(data?: PluginMarketResponse): PluginMarketSource[] {
  return (data?.sources ?? []).filter((s) => Boolean(s.last_error) && !isNotSyncedSource(s))
}

/** 成功提示：明确给出同步到的数量，便于与「成功但 0 条」区分。 */
export function marketSyncSuccessMessage(data: PluginMarketResponse): string {
  return `市场索引已同步：插件 ${data.plugins.length} / 模板 ${data.blueprints.length}`
}

/** 失败提示：只展示服务端分级后的中文说明，不含本机路径与 git 原始报错。 */
export function marketSyncFailureMessage(data: PluginMarketResponse): string {
  const failed = failedMarketSources(data)
  if (failed.length === 0) return ''
  return failed.map((s) => `${s.name}：${s.last_error}`).join('；')
}
