import type {
  PluginMarketSource,
  PluginRecord,
  PluginRuntimeSnapshot,
  PluginSummaryStats,
  UpsertSkillPluginPayload,
} from '@/components/plugins/api'

export type UpdateWorkbenchAppConfigPayload = {
  enabled?: boolean
  values: Record<string, unknown>
}
import { apiUrl, pluginApiUrl, syncPluginRuntimeLocations } from '@/server-base'

export const WORKBENCH_APPS_QUERY_KEY = ['workbench-apps'] as const
export const APP_STORE_QUERY_KEY = ['app-store'] as const

export type WorkbenchAppsListResponse = {
  schema_version: number
  summary: PluginSummaryStats
  apps: PluginRecord[]
}

export type AppStoreItem = {
  id: string
  source_id: string
  source_name: string
  name: string
  version: string
  icon?: string
  icon_url?: string
  accent_color?: string
  category: string
  tags: string[]
  description: string
  license: string
  app_type?: 'native' | 'service' | string
  has_native_ui: boolean
  has_agent_bridge: boolean
  has_config_schema: boolean
  runtime_kind: string
  tree_sha256?: string
  installed: boolean
  installed_version?: string
  installed_root?: 'apps' | 'plugins' | string
  available_versions?: string[]
}

export type AppStoreResponse = {
  sources: PluginMarketSource[]
  apps: AppStoreItem[]
}

export type PublishAppStoreResult = {
  id: string
  name: string
  version: string
  source_id: string
  source_name: string
  tree_sha256: string
  store_path: string
  manifest_file: string
}

async function readErrorMessage(res: Response, fallback: string): Promise<string> {
  const data = (await res.json().catch(() => ({}))) as { error?: string; detail?: string }
  return data.error || data.detail || `${fallback} (HTTP ${res.status})`
}

export async function fetchWorkbenchApps(): Promise<WorkbenchAppsListResponse> {
  const res = await fetch(apiUrl('/api/apps/workbench'), { headers: { accept: 'application/json' } })
  if (!res.ok) throw new Error(await readErrorMessage(res, '加载工作台应用失败'))
  const data = (await res.json()) as WorkbenchAppsListResponse
  if (Array.isArray(data.apps)) {
    syncPluginRuntimeLocations(
      data.apps.map((a) => ({
        manifest: a.manifest,
        runtime_location: a.runtime_location,
      })),
    )
  }
  return data
}

export async function fetchWorkbenchAppDetail(id: string): Promise<PluginRecord> {
  const res = await fetch(
    apiUrl(`/api/apps/workbench/${encodeURIComponent(id)}?include_body=true`),
    { headers: { accept: 'application/json' } },
  )
  if (!res.ok) throw new Error(await readErrorMessage(res, '加载应用详情失败'))
  const data = (await res.json()) as { app: PluginRecord }
  return data.app
}

export async function upsertWorkbenchApp(
  payload: UpsertSkillPluginPayload,
): Promise<{ ok: boolean; app: PluginRecord }> {
  const res = await fetch(apiUrl('/api/apps/workbench'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!res.ok) throw new Error(await readErrorMessage(res, '保存工作台应用失败'))
  return (await res.json()) as { ok: boolean; app: PluginRecord }
}

export async function updateWorkbenchAppConfig(
  id: string,
  payload: UpdateWorkbenchAppConfigPayload,
): Promise<{ ok: boolean; app: PluginRecord }> {
  const res = await fetch(apiUrl(`/api/apps/workbench/${encodeURIComponent(id)}/config`), {
    method: 'PUT',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!res.ok) throw new Error(await readErrorMessage(res, '更新应用配置失败'))
  return (await res.json()) as { ok: boolean; app: PluginRecord }
}

export async function removeWorkbenchApp(id: string): Promise<void> {
  const res = await fetch(apiUrl(`/api/apps/workbench/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: { accept: 'application/json' },
  })
  if (!res.ok) throw new Error(await readErrorMessage(res, '删除工作台应用失败'))
}

export async function restartWorkbenchAppRuntime(id: string): Promise<PluginRuntimeSnapshot> {
  const res = await fetch(
    pluginApiUrl(`/api/apps/workbench/${encodeURIComponent(id)}/runtime/restart`, id),
    {
      method: 'POST',
      headers: { accept: 'application/json' },
    },
  )
  if (!res.ok) throw new Error(await readErrorMessage(res, '重启应用托管服务失败'))
  const data = (await res.json()) as { runtime: PluginRuntimeSnapshot }
  return data.runtime
}

export async function fetchAppStore(): Promise<AppStoreResponse> {
  const res = await fetch(apiUrl('/api/apps/store'), { headers: { accept: 'application/json' } })
  if (!res.ok) throw new Error(await readErrorMessage(res, '加载应用商店失败'))
  return (await res.json()) as AppStoreResponse
}

export async function syncAppStore(): Promise<AppStoreResponse> {
  const res = await fetch(apiUrl('/api/apps/store/sync'), {
    method: 'POST',
    headers: { accept: 'application/json' },
  })
  if (!res.ok) throw new Error(await readErrorMessage(res, '同步应用商店索引失败'))
  return (await res.json()) as AppStoreResponse
}

export async function addAppStoreSource(payload: {
  id: string
  name?: string
  location: string
  branch?: string
}): Promise<PluginMarketSource[]> {
  const res = await fetch(apiUrl('/api/apps/store/sources'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!res.ok) throw new Error(await readErrorMessage(res, '添加应用商店源失败'))
  const data = (await res.json()) as { sources: PluginMarketSource[] }
  return data.sources
}

export async function removeAppStoreSource(id: string): Promise<PluginMarketSource[]> {
  const res = await fetch(apiUrl(`/api/apps/store/sources/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: { accept: 'application/json' },
  })
  if (!res.ok) throw new Error(await readErrorMessage(res, '移除应用商店源失败'))
  const data = (await res.json()) as { sources: PluginMarketSource[] }
  return data.sources
}

export async function installAppStoreItem(payload: {
  source_id?: string
  id: string
  version?: string
}): Promise<{ ok: boolean; version: string; app: PluginRecord }> {
  const res = await fetch(apiUrl('/api/apps/store/install'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!res.ok) throw new Error(await readErrorMessage(res, '安装应用失败'))
  return (await res.json()) as { ok: boolean; version: string; app: PluginRecord }
}

export async function uninstallAppStoreItem(id: string): Promise<void> {
  const res = await fetch(apiUrl('/api/apps/store/uninstall'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({ id }),
  })
  if (!res.ok) throw new Error(await readErrorMessage(res, '卸载应用失败'))
}

export async function publishAppStoreItem(payload: {
  id: string
  source_id?: string
  version?: string
}): Promise<PublishAppStoreResult> {
  const res = await fetch(apiUrl('/api/apps/store/publish'), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!res.ok) throw new Error(await readErrorMessage(res, '发布应用到商店失败'))
  const data = (await res.json()) as { published: PublishAppStoreResult }
  return data.published
}
