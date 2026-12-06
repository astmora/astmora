import type { PluginBadge, PluginStatusTone } from '@/components/plugins/plugin-card-shell'
import { apiUrl } from '@/server-base'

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

export type PluginManifest = {
  schema_version: number
  id: string
  name: string
  version: string
  category: string
  icon: string
  description: string
  capabilities: PluginCapability[]
  credential_id?: string
  removable: boolean
  config_schema: PluginConfigField[]
  origin: PluginOrigin
  sops?: string[]
  tools?: string[]
  scripts?: string[]
  has_skill_doc?: boolean
  has_remote_service?: boolean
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
  config_values: Record<string, unknown>
  error?: string
}

export type PluginRecord = {
  manifest: PluginManifest
  status: PluginStatusSnapshot
  skill_body?: string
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
  last_synced_at?: string
  last_error?: string
}

export type MarketPluginEntry = {
  id: string
  source_id: string
  source_name: string
  name: string
  version: string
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
}

export type MarketSopEntry = {
  id: string
  source_id: string
  source_name: string
  name: string
  version: string
  category: string
  tags: string[]
  description: string
  main_plugins: string[]
  fork_plugins: string[]
  requires_plugins: string[]
  missing_plugins: string[]
  installed: boolean
}

export type MarketBlueprintEntry = {
  id: string
  source_id: string
  source_name: string
  name: string
  version: string
  category: string
  description: string
  requires_sops: string[]
  requires_plugins: string[]
  permission_mode?: string
  installed: boolean
}

export type PluginMarketResponse = {
  ok: boolean
  sources: PluginMarketSource[]
  plugins: MarketPluginEntry[]
  sops: MarketSopEntry[]
  blueprints: MarketBlueprintEntry[]
}

export type UpsertSkillPluginPayload = {
  id: string
  name?: string
  version?: string
  category?: string
  icon?: string
  description: string
  tools: string[]
  body: string
  config_schema?: PluginConfigField[]
}

export type UpsertSopPackPayload = {
  id: string
  name?: string
  version?: string
  category?: string
  tags?: string[]
  description?: string
  main_plugins?: string[]
  fork_plugins?: string[]
  required_tools?: string[]
  sop_md?: string
  quality_bar_md?: string
}

export async function fetchPlugins(): Promise<PluginsListResponse> {
  const response = await fetch(apiUrl('/api/plugins'), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    throw new Error('无法读取插件列表')
  }
  return (await response.json()) as PluginsListResponse
}

export async function fetchPluginDetail(id: string): Promise<PluginRecord> {
  const response = await fetch(apiUrl(`/api/plugins/${encodeURIComponent(id)}`), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  const payload = (await response.json().catch(() => null)) as
    | { ok?: boolean; plugin?: PluginRecord; error?: string }
    | null
  if (!response.ok || !payload?.plugin) {
    throw new Error(payload?.error || '读取插件详情失败')
  }
  return payload.plugin
}

export async function updateUnifiedPluginConfig(
  id: string,
  body: { enabled?: boolean; values?: Record<string, unknown> },
): Promise<{ ok: boolean; plugin: PluginRecord }> {
  const response = await fetch(apiUrl(`/api/plugins/${encodeURIComponent(id)}/config`), {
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
  const response = await fetch(apiUrl('/api/plugins/skill'), {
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
  const response = await fetch(apiUrl(`/api/plugins/${encodeURIComponent(id)}`), {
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
  const response = await fetch(apiUrl('/api/plugins/external'), {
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
  const response = await fetch(apiUrl(`/api/plugins/external/${encodeURIComponent(id)}/refresh`), {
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
  const response = await fetch(apiUrl('/api/plugins/market'), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    throw new Error('无法加载插件市场索引')
  }
  return (await response.json()) as PluginMarketResponse
}

export async function syncPluginMarket(): Promise<PluginMarketResponse> {
  const response = await fetch(apiUrl('/api/plugins/market/sync'), {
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
  const response = await fetch(apiUrl('/api/plugins/market/sources'), {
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
}): Promise<PluginRecord> {
  const response = await fetch(apiUrl('/api/plugins/market/install/plugin'), {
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

export async function installMarketSop(body: {
  source_id?: string
  id: string
}): Promise<{ installed_plugins: string[] }> {
  const response = await fetch(apiUrl('/api/plugins/market/install/sop'), {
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
    throw new Error(payload?.error || '安装技能包失败')
  }
  return { installed_plugins: payload?.installed_plugins ?? [] }
}

export async function installMarketBlueprint(body: {
  source_id?: string
  id: string
}): Promise<{ installed_sops: string[]; installed_plugins: string[] }> {
  const response = await fetch(apiUrl('/api/plugins/market/install/blueprint'), {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify(body),
  })
  const payload = (await response.json().catch(() => null)) as
    | { installed_sops?: string[]; installed_plugins?: string[]; error?: string }
    | null
  if (!response.ok) {
    throw new Error(payload?.error || '安装角色模板失败')
  }
  return {
    installed_sops: payload?.installed_sops ?? [],
    installed_plugins: payload?.installed_plugins ?? [],
  }
}

export async function createSopPack(payload: UpsertSopPackPayload): Promise<void> {
  const response = await fetch(apiUrl('/api/capabilities/packs'), {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify(payload),
  })
  const body = (await response.json().catch(() => null)) as { error?: string } | null
  if (!response.ok) {
    throw new Error(body?.error || '创建 SOP 技能包失败')
  }
}

export async function updateSopPack(id: string, payload: UpsertSopPackPayload): Promise<void> {
  const response = await fetch(apiUrl(`/api/capabilities/packs/${encodeURIComponent(id)}`), {
    method: 'PUT',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify(payload),
  })
  const body = (await response.json().catch(() => null)) as { error?: string } | null
  if (!response.ok) {
    throw new Error(body?.error || '更新 SOP 技能包失败')
  }
}

export async function deleteSopPack(id: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/capabilities/packs/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: { accept: 'application/json' },
  })
  const body = (await response.json().catch(() => null)) as { error?: string } | null
  if (!response.ok) {
    throw new Error(body?.error || '删除 SOP 技能包失败')
  }
}
