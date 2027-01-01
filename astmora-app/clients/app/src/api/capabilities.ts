import { randomUuid } from '../lib/random-id'
import { apiUrl } from '../server-base'
import { listAgents } from './agents'
import { asStringList, jsonHeaders, readError, readIssueError, type Row } from './shared'

export type CapabilityBlueprint = {
  id: string
  name: string
  category: string
  description: string
  persona: string
  workflow: string
  trigger: string
  plugins: string[]
}

export type McpServerSummary = {
  id: string
  name: string
  description: string
  transport: string
  command: string
  rawCommand: string
  args: string[]
  url: string
  envKeys: string[]
  pluginId: string | null
  enabled: boolean
  capabilities: string[]
}

export type McpProbeToolSummary = {
  name: string
  description: string
}

export type AgentCapabilitySummary = {
  id: string
  name: string
  nickname?: string
  category: string
  plugins: string[]
}

export type CapabilityCatalog = {
  blueprints: CapabilityBlueprint[]
  mcpServers: McpServerSummary[]
  agents: AgentCapabilitySummary[]
}

export async function listCapabilityCatalog(): Promise<CapabilityCatalog> {
  const [blueprintsRes, mcpRes, agentsList] = await Promise.all([
    fetch(apiUrl('/api/capabilities/blueprints'), { headers: jsonHeaders, cache: 'no-store' }),
    fetch(apiUrl('/api/capabilities/mcp'), { headers: jsonHeaders, cache: 'no-store' }),
    listAgents(),
  ])

  const bpBody = blueprintsRes.ok ? ((await blueprintsRes.json()) as Row) : {}
  const rawBlueprints = Array.isArray(bpBody.blueprints) ? (bpBody.blueprints as Row[]) : []
  const blueprints: CapabilityBlueprint[] = rawBlueprints
    .map((bp) => {
      const id = typeof bp.id === 'string' ? bp.id : ''
      return {
        id,
        name: typeof bp.name === 'string' && bp.name.trim() ? bp.name.trim() : id,
        category: typeof bp.category === 'string' && bp.category.trim() ? bp.category.trim() : 'engineering',
        description: typeof bp.description === 'string' ? bp.description : '',
        persona: typeof bp.persona === 'string' ? bp.persona : '',
        workflow: typeof bp.workflow === 'string' ? bp.workflow : '',
        trigger: typeof bp.trigger === 'string' ? bp.trigger : 'event_only',
        plugins: asStringList(bp.plugins),
      }
    })
    .filter((item) => Boolean(item.id))

  const mcpBody = mcpRes.ok ? ((await mcpRes.json()) as Row) : {}
  const rawMcp = Array.isArray(mcpBody.mcp_servers) ? (mcpBody.mcp_servers as Row[]) : []
  const mcpServers: McpServerSummary[] = rawMcp
    .map((m) => {
      const id = typeof m.id === 'string' ? m.id : ''
      const commandArr = Array.isArray(m.args) ? asStringList(m.args) : []
      const rawCommand = typeof m.command === 'string' ? m.command.trim() : ''
      const cmd = rawCommand ? [rawCommand, ...commandArr].join(' ').trim() : ''
      const pluginId =
        typeof m.plugin_id === 'string' && m.plugin_id.trim() ? m.plugin_id.trim() : null
      return {
        id,
        name: typeof m.name === 'string' && m.name.trim() ? m.name.trim() : id,
        description: typeof m.description === 'string' ? m.description.trim() : '',
        transport: typeof m.transport === 'string' ? m.transport : cmd ? 'stdio' : 'http',
        command: cmd,
        rawCommand,
        args: commandArr,
        url: typeof m.url === 'string' ? m.url : '',
        envKeys: Array.isArray(m.env_keys) ? asStringList(m.env_keys) : [],
        pluginId,
        enabled: m.enabled !== false,
        capabilities: asStringList(m.capabilities),
      }
    })
    .filter((item) => Boolean(item.id))

  const agents: AgentCapabilitySummary[] = agentsList.map((a) => ({
    id: a.id,
    name: a.name || a.id,
    nickname: a.nickname || '',
    category: a.category,
    plugins: a.plugins ?? [],
  }))

  return { blueprints, mcpServers, agents }
}

export async function upsertMcpServer(payload: {
  id: string
  transport: 'http' | 'stdio'
  description?: string
  url?: string
  command?: string
  args?: string[]
  env_keys?: string[]
  enabled?: boolean
}): Promise<void> {
  const response = await fetch(apiUrl('/api/capabilities/mcp'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!response.ok) {
    throw new Error(await readIssueError(response, '保存 MCP 服务失败'))
  }
}

export async function patchMcpServer(
  id: string,
  payload: {
    enabled?: boolean
    description?: string
    url?: string
    command?: string
    args?: string[]
    env_keys?: string[]
  },
): Promise<void> {
  const response = await fetch(apiUrl(`/api/capabilities/mcp/${encodeURIComponent(id)}`), {
    method: 'PATCH',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!response.ok) {
    throw new Error(await readIssueError(response, '更新 MCP 服务失败'))
  }
}

export async function deleteMcpServer(id: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/capabilities/mcp/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok) {
    throw new Error(await readIssueError(response, '删除 MCP 服务失败'))
  }
}

export async function probeMcpServer(id: string): Promise<{
  ok: boolean
  toolsCount: number
  tools: McpProbeToolSummary[]
  protocolVersion: string
  error: string
}> {
  const response = await fetch(apiUrl(`/api/capabilities/mcp/${encodeURIComponent(id)}/probe`), {
    method: 'POST',
    headers: jsonHeaders,
  })
  const body = (await response.json().catch(() => ({}))) as Row
  if (!response.ok) {
    return {
      ok: false,
      toolsCount: 0,
      tools: [],
      protocolVersion: '',
      error: typeof body.error === 'string' ? body.error : `HTTP ${response.status}`,
    }
  }
  const probeObj = (body.probe && typeof body.probe === 'object' ? body.probe : body) as Row
  const rawTools = Array.isArray(probeObj.tools) ? (probeObj.tools as Row[]) : []
  const tools: McpProbeToolSummary[] = rawTools
    .map((t) => ({
      name: typeof t.name === 'string' ? t.name : '',
      description: typeof t.description === 'string' ? t.description : '',
    }))
    .filter((t) => Boolean(t.name))
  const toolsCount =
    tools.length > 0
      ? tools.length
      : typeof probeObj.tool_count === 'number'
        ? probeObj.tool_count
        : 0
  return {
    ok: body.ok !== false,
    toolsCount,
    tools,
    protocolVersion:
      typeof probeObj.protocol_version === 'string' ? probeObj.protocol_version : '',
    error: typeof body.error === 'string' ? body.error : '',
  }
}

export const SERVICE_NOTICES_ID = '__service_notices__'

export type ServiceNoticeLevel = 'error' | 'warning' | 'info'

export type ServiceNotice = {
  id: string
  level: ServiceNoticeLevel
  category: string
  title: string
  detail: string
  agentId: string
  agentName: string
  sessionId: string
  count: number
  createdAt: string
  updatedAt: string
  read: boolean
}

export type ServiceNoticeList = {
  items: ServiceNotice[]
  unreadCount: number
  total: number
}

function asServiceNotice(value: unknown): ServiceNotice | null {
  if (!value || typeof value !== 'object') return null
  const row = value as Row
  const id = typeof row.id === 'string' ? row.id : ''
  if (!id) return null
  const rawLevel = row.level
  const level: ServiceNoticeLevel =
    rawLevel === 'error' || rawLevel === 'warning' || rawLevel === 'info' ? rawLevel : 'error'
  const count =
    typeof row.count === 'number' && Number.isFinite(row.count) && row.count >= 1
      ? Math.floor(row.count)
      : 1
  return {
    id,
    level,
    category: typeof row.category === 'string' ? row.category : 'system',
    title: typeof row.title === 'string' ? row.title : '服务异常',
    detail: typeof row.detail === 'string' ? row.detail : '',
    agentId: typeof row.agent_id === 'string' ? row.agent_id : '',
    agentName: typeof row.agent_name === 'string' ? row.agent_name : '',
    sessionId: typeof row.session_id === 'string' ? row.session_id : '',
    count,
    createdAt: typeof row.created_at === 'string' ? row.created_at : '',
    updatedAt: typeof row.updated_at === 'string' ? row.updated_at : '',
    read: row.read === true,
  }
}

export async function listServiceNotices(limit = 100): Promise<ServiceNoticeList> {
  const params = new URLSearchParams({ limit: String(limit) })
  const response = await fetch(apiUrl(`/api/service-notices?${params.toString()}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (response.status === 404) return { items: [], unreadCount: 0, total: 0 }
  if (!response.ok) throw new Error(await readError(response, '服务通知没有读到'))
  const body = (await response.json()) as Row
  const items = Array.isArray(body.items)
    ? body.items.map(asServiceNotice).filter((item): item is ServiceNotice => item !== null)
    : []
  const unreadCount =
    typeof body.unread_count === 'number' && Number.isFinite(body.unread_count)
      ? body.unread_count
      : items.filter((item) => !item.read).length
  const total =
    typeof body.total === 'number' && Number.isFinite(body.total) ? body.total : items.length
  return { items, unreadCount, total }
}

export async function markServiceNoticesRead(
  opts: { ids?: string[]; all?: boolean } = {},
): Promise<{ updated: number; unreadCount: number }> {
  const response = await fetch(apiUrl('/api/service-notices/read'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      ids: opts.ids ?? [],
      all: opts.all ?? (!opts.ids || opts.ids.length === 0),
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '没有标为已读'))
  const body = (await response.json()) as Row
  return {
    updated: typeof body.updated === 'number' ? body.updated : 0,
    unreadCount: typeof body.unread_count === 'number' ? body.unread_count : 0,
  }
}

export async function deleteServiceNotice(id: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/service-notices/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok && response.status !== 404) {
    throw new Error(await readError(response, '没有删掉这条通知'))
  }
}

export async function clearServiceNotices(
  onlyRead = false,
): Promise<{ removed: number; unreadCount: number }> {
  const response = await fetch(apiUrl('/api/service-notices/clear'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ only_read: onlyRead }),
  })
  if (!response.ok) throw new Error(await readError(response, '没有清空服务通知'))
  const body = (await response.json()) as Row
  return {
    removed: typeof body.removed === 'number' ? body.removed : 0,
    unreadCount: typeof body.unread_count === 'number' ? body.unread_count : 0,
  }
}

export type ScheduleDelay = {
  amount: number
  unit: 'minute' | 'hour' | 'day'
}

export type ScheduleItem = {
  id: string
  agentId: string
  cron: string
  delay: ScheduleDelay | null
  content: string
  createdAt: string
  nextFireAt: string
}

export type ScheduleList = {
  timezone: string
  items: ScheduleItem[]
}

function asScheduleItem(raw: unknown): ScheduleItem | null {
  if (!raw || typeof raw !== 'object') return null
  const row = raw as Row
  const id = typeof row.id === 'string' ? row.id : ''
  const agentId = typeof row.agent_id === 'string' ? row.agent_id : ''
  if (!id || !agentId) return null
  let delay: ScheduleDelay | null = null
  if (row.delay && typeof row.delay === 'object') {
    const d = row.delay as Row
    const amount = typeof d.amount === 'number' ? d.amount : 0
    const unit = d.unit === 'minute' || d.unit === 'hour' || d.unit === 'day' ? d.unit : null
    if (amount > 0 && unit) delay = { amount, unit }
  }
  return {
    id,
    agentId,
    cron: typeof row.cron === 'string' ? row.cron : '',
    delay,
    content: typeof row.content === 'string' ? row.content : '',
    createdAt: typeof row.created_at === 'string' ? row.created_at : '',
    nextFireAt: typeof row.next_fire_at === 'string' ? row.next_fire_at : '',
  }
}

export async function listSchedules(): Promise<ScheduleList> {
  const response = await fetch(apiUrl('/api/schedules'), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '定时提醒没有读到'))
  const body = (await response.json()) as Row
  const rawList = Array.isArray(body.schedules) ? body.schedules : Array.isArray(body.items) ? body.items : []
  const items = rawList.map(asScheduleItem).filter((item): item is ScheduleItem => item !== null)
  return {
    timezone: typeof body.timezone === 'string' ? body.timezone : 'Asia/Shanghai',
    items,
  }
}

export async function createSchedule(input: {
  agentId: string
  cron?: string
  delay?: ScheduleDelay
  content: string
}): Promise<ScheduleList> {
  const response = await fetch(apiUrl('/api/schedules'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      agent_id: input.agentId,
      ...(input.cron ? { cron: input.cron } : {}),
      ...(input.delay ? { delay: input.delay } : {}),
      content: input.content,
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '定时提醒没有建好'))
  return listSchedules()
}

export async function deleteSchedule(id: string): Promise<ScheduleList> {
  const response = await fetch(apiUrl(`/api/schedules/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok && response.status !== 404) {
    throw new Error(await readError(response, '没有取消这条提醒'))
  }
  return listSchedules()
}

export type WorkspaceTextPreview = {
  content: string
  revision: string
  writable: boolean
}

export async function readWorkspacePreview(path: string): Promise<WorkspaceTextPreview | null> {
  const params = new URLSearchParams({ path })
  const response = await fetch(apiUrl(`/api/files/preview?${params.toString()}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (response.status === 404 || response.status === 400) return null
  if (!response.ok) throw new Error(await readError(response, '文件没有读到'))
  const body = (await response.json()) as Row
  return {
    content: typeof body.content === 'string' ? body.content : '',
    revision: typeof body.revision === 'string' ? body.revision : '',
    writable: body.writable === true,
  }
}

export async function saveWorkspaceText(
  path: string,
  content: string,
  expectedRevision: string,
): Promise<{ revision: string }> {
  const response = await fetch(apiUrl('/api/files/text'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      path,
      content,
      expected_revision: expectedRevision,
      idempotency_key: randomUuid(),
    }),
  })
  const body = (await response.json().catch(() => null)) as {
    error?: string
    entry?: { revision?: string }
  } | null
  if (!response.ok) {
    const code = body?.error ?? ''
    if (code === 'file_revision_conflict') {
      throw new Error('文件刚刚被更新过，请刷新后再试')
    }
    throw new Error(code || '文件没有保存')
  }
  return {
    revision: typeof body?.entry?.revision === 'string' ? body.entry.revision : '',
  }
}

export type ConfigEffect = 'immediate' | 'restart_required'
export type ConfigSource = 'database' | 'env_override' | 'env_only' | 'default' | 'unset'

export type ConfigItemView = {
  key: string
  category: string
  label: string
  description: string
  value: string
  hasValue: boolean
  defaultValue: string
  isSecret: boolean
  isBuiltin: boolean
  injectEnv: boolean
  enabled: boolean
  effect: ConfigEffect
  source: ConfigSource
  activeInEnv: boolean
  restartPending: boolean
  updatedAt: string
}

export type ConfigCategoryMeta = {
  id: string
  label: string
  description: string
}

export type ConfigSummary = {
  total: number
  configuredCount: number
  injectedCount: number
  envOverrideCount: number
  secretCount: number
  customCount: number
  restartPendingCount: number
}

export type SecurityPolicyView = {
  mode: 'read_only' | 'workspace_write' | 'danger_full_access'
  allowInteractiveApprovals: boolean
  enableOsSandbox: boolean
  extraWritableRoots: string[]
}

export type ConfigCenterSnapshot = {
  items: ConfigItemView[]
  categories: ConfigCategoryMeta[]
  summary: ConfigSummary
  providersCount: number
  modelsCount: number
  defaultModel: string
  securityPolicy: SecurityPolicyView
}

export type UpsertConfigItemInput = {
  key: string
  value: string
  category?: string
  description?: string
  is_secret?: boolean
  inject_env?: boolean
  enabled?: boolean
  preserve_secret_if_empty?: boolean
}

function parseConfigItem(raw: unknown): ConfigItemView | null {
  if (!raw || typeof raw !== 'object') return null
  const row = raw as Row
  const key = typeof row.key === 'string' ? row.key : ''
  if (!key) return null
  const sourceRaw = typeof row.source === 'string' ? row.source : 'unset'
  const source: ConfigSource =
    sourceRaw === 'database' ||
    sourceRaw === 'env_override' ||
    sourceRaw === 'env_only' ||
    sourceRaw === 'default'
      ? sourceRaw
      : 'unset'
  const effect: ConfigEffect =
    row.effect === 'restart_required' ? 'restart_required' : 'immediate'
  return {
    key,
    category: typeof row.category === 'string' ? row.category : 'custom',
    label: typeof row.label === 'string' ? row.label : key,
    description: typeof row.description === 'string' ? row.description : '',
    value: typeof row.value === 'string' ? row.value : '',
    hasValue: row.has_value === true,
    defaultValue: typeof row.default_value === 'string' ? row.default_value : '',
    isSecret: row.is_secret === true,
    isBuiltin: row.is_builtin === true,
    injectEnv: row.inject_env !== false,
    enabled: row.enabled !== false,
    effect,
    source,
    activeInEnv: row.active_in_env === true,
    restartPending: row.restart_pending === true,
    updatedAt: typeof row.updated_at === 'string' ? row.updated_at : '',
  }
}

function parseSecurityPolicy(raw: unknown): SecurityPolicyView {
  const row = raw && typeof raw === 'object' ? (raw as Row) : {}
  const modeRaw = typeof row.mode === 'string' ? row.mode : 'workspace_write'
  const mode: SecurityPolicyView['mode'] =
    modeRaw === 'read_only' || modeRaw === 'danger_full_access' ? modeRaw : 'workspace_write'
  return {
    mode,
    allowInteractiveApprovals: row.allow_interactive_approvals !== false,
    enableOsSandbox: row.enable_os_sandbox !== false,
    extraWritableRoots: Array.isArray(row.extra_writable_roots)
      ? row.extra_writable_roots.filter((r): r is string => typeof r === 'string')
      : [],
  }
}

export async function loadConfigCenter(category?: string): Promise<ConfigCenterSnapshot> {
  const qs = category && category !== 'all' ? `?category=${encodeURIComponent(category)}` : ''
  const response = await fetch(apiUrl(`/api/config${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '配置中心数据没有读到'))
  const body = (await response.json()) as Row
  const items = Array.isArray(body.items)
    ? body.items.flatMap((entry) => {
        const parsed = parseConfigItem(entry)
        return parsed ? [parsed] : []
      })
    : []
  const categories: ConfigCategoryMeta[] = Array.isArray(body.categories)
    ? body.categories.flatMap((entry) => {
        if (!entry || typeof entry !== 'object') return []
        const row = entry as Row
        const id = typeof row.id === 'string' ? row.id : ''
        if (!id) return []
        return [
          {
            id,
            label: typeof row.label === 'string' ? row.label : id,
            description: typeof row.description === 'string' ? row.description : '',
          },
        ]
      })
    : []
  const s = (body.summary && typeof body.summary === 'object' ? body.summary : {}) as Row
  return {
    items,
    categories,
    summary: {
      total: typeof s.total === 'number' ? s.total : items.length,
      configuredCount: typeof s.configured_count === 'number' ? s.configured_count : 0,
      injectedCount: typeof s.injected_count === 'number' ? s.injected_count : 0,
      envOverrideCount: typeof s.env_override_count === 'number' ? s.env_override_count : 0,
      secretCount: typeof s.secret_count === 'number' ? s.secret_count : 0,
      customCount: typeof s.custom_count === 'number' ? s.custom_count : 0,
      restartPendingCount: typeof s.restart_pending_count === 'number' ? s.restart_pending_count : 0,
    },
    providersCount: typeof body.providers_count === 'number' ? body.providers_count : 0,
    modelsCount: typeof body.models_count === 'number' ? body.models_count : 0,
    defaultModel: typeof body.default_model === 'string' ? body.default_model : '',
    securityPolicy: parseSecurityPolicy(body.security_policy),
  }
}

export async function upsertConfigItem(input: UpsertConfigItemInput): Promise<ConfigItemView> {
  const response = await fetch(apiUrl('/api/config'), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) throw new Error(await readError(response, '配置项保存失败'))
  const body = (await response.json()) as Row
  const parsed = parseConfigItem(body.item)
  if (!parsed) throw new Error('配置项返回格式异常')
  return parsed
}

export async function batchUpsertConfigItems(
  items: UpsertConfigItemInput[],
): Promise<{ updatedCount: number }> {
  const response = await fetch(apiUrl('/api/config/batch'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ items }),
  })
  if (!response.ok) throw new Error(await readError(response, '批量保存配置失败'))
  const body = (await response.json()) as Row
  return {
    updatedCount: typeof body.updated_count === 'number' ? body.updated_count : items.length,
  }
}

export type CapabilityRunMode = 'local' | 'cloud' | 'disabled'
export type CapabilityToggleValue = 'auto' | 'true' | 'false'

export type CapabilityStatusItem = {
  enabled: boolean
  toggle: CapabilityToggleValue
  configured: boolean
  available: boolean
  mode: CapabilityRunMode
  endpointHost: string | null
  model: string | null
  fallback?: string
}

export type VoiceCapabilityStatus = CapabilityStatusItem & {
  asrConfigured: boolean
  ttsConfigured: boolean
  asrMode: 'auto' | 'http' | 'stream_ws'
  transport: 'stream_ws' | 'http' | 'tts_only' | null
  asrModel: string | null
  asrEndpointHost: string | null
  ttsModel: string | null
  ttsVoice: string | null
  ttsEndpointHost: string | null
  fastLane: string
  reasoningEffort: string
}

export type SystemCapabilitiesSnapshot = {
  localModelsMode: 'auto' | 'cloud_only'
  capabilities: {
    voice: VoiceCapabilityStatus
    decisionRouter: CapabilityStatusItem
    embedding: CapabilityStatusItem
    reranker: CapabilityStatusItem
    screenVlm: CapabilityStatusItem
    visualMotor: CapabilityStatusItem
  }
}

function parseCapabilityMode(raw: unknown): CapabilityRunMode {
  return raw === 'local' || raw === 'cloud' ? raw : 'disabled'
}

function parseCapabilityToggle(raw: unknown): CapabilityToggleValue {
  return raw === 'true' || raw === 'false' ? raw : 'auto'
}

function parseCapabilityItem(raw: unknown): CapabilityStatusItem {
  const row = (raw && typeof raw === 'object' ? raw : {}) as Row
  return {
    enabled: Boolean(row.enabled),
    toggle: parseCapabilityToggle(row.toggle),
    configured: Boolean(row.configured),
    available: Boolean(row.available),
    mode: parseCapabilityMode(row.mode),
    endpointHost: typeof row.endpoint_host === 'string' ? row.endpoint_host : null,
    model: typeof row.model === 'string' ? row.model : null,
    fallback: typeof row.fallback === 'string' ? row.fallback : undefined,
  }
}

export async function loadSystemCapabilities(probe = false): Promise<SystemCapabilitiesSnapshot> {
  const qs = probe ? '?probe=true' : ''
  const response = await fetch(apiUrl(`/api/system/capabilities${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '系统能力状态读取失败'))
  const body = (await response.json()) as Row
  const caps = (body.capabilities && typeof body.capabilities === 'object' ? body.capabilities : {}) as Row
  const v = (caps.voice && typeof caps.voice === 'object' ? caps.voice : {}) as Row
  const asrModeRaw = typeof v.asr_mode === 'string' ? v.asr_mode : 'auto'
  const asrMode: VoiceCapabilityStatus['asrMode'] =
    asrModeRaw === 'http' || asrModeRaw === 'stream_ws' ? asrModeRaw : 'auto'
  const transportRaw = typeof v.transport === 'string' ? v.transport : null
  const transport: VoiceCapabilityStatus['transport'] =
    transportRaw === 'stream_ws' || transportRaw === 'http' || transportRaw === 'tts_only'
      ? transportRaw
      : null
  return {
    localModelsMode: body.local_models_mode === 'cloud_only' ? 'cloud_only' : 'auto',
    capabilities: {
      voice: {
        ...parseCapabilityItem(v),
        asrConfigured: Boolean(v.asr_configured),
        ttsConfigured: Boolean(v.tts_configured),
        asrMode,
        transport,
        asrModel: typeof v.asr_model === 'string' ? v.asr_model : null,
        asrEndpointHost: typeof v.asr_endpoint_host === 'string' ? v.asr_endpoint_host : null,
        ttsModel: typeof v.tts_model === 'string' ? v.tts_model : null,
        ttsVoice: typeof v.tts_voice === 'string' ? v.tts_voice : null,
        ttsEndpointHost: typeof v.tts_endpoint_host === 'string' ? v.tts_endpoint_host : null,
        fastLane: typeof v.fast_lane === 'string' ? v.fast_lane : 'greeting_only',
        reasoningEffort: typeof v.reasoning_effort === 'string' ? v.reasoning_effort : 'low',
      },
      decisionRouter: parseCapabilityItem(caps.decision_router),
      embedding: parseCapabilityItem(caps.embedding),
      reranker: parseCapabilityItem(caps.reranker),
      screenVlm: parseCapabilityItem(caps.screen_vlm),
      visualMotor: parseCapabilityItem(caps.visual_motor),
    },
  }
}

export async function importConfigDotenv(input: {
  dotenv: string
  category?: string
  overwrite?: boolean
}): Promise<{ imported: number; updatedKeys: string[]; skipped: string[] }> {
  const response = await fetch(apiUrl('/api/config/batch'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) throw new Error(await readError(response, '导入环境变量失败'))
  const body = (await response.json()) as Row
  const dotenv = (body.dotenv && typeof body.dotenv === 'object' ? body.dotenv : {}) as Row
  return {
    imported: typeof dotenv.imported === 'number' ? dotenv.imported : 0,
    updatedKeys: Array.isArray(dotenv.updated_keys)
      ? dotenv.updated_keys.filter((k): k is string => typeof k === 'string')
      : [],
    skipped: Array.isArray(dotenv.skipped)
      ? dotenv.skipped.filter((k): k is string => typeof k === 'string')
      : [],
  }
}

export async function deleteConfigItem(key: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/config/${encodeURIComponent(key)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok && response.status !== 404) {
    throw new Error(await readError(response, '删除配置项失败'))
  }
}

export async function exportConfigSnapshot(includeSecrets = false): Promise<{ dotenv: string }> {
  const qs = includeSecrets ? '?include_secrets=true' : ''
  const response = await fetch(apiUrl(`/api/config/export${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '导出配置失败'))
  const body = (await response.json()) as Row
  return {
    dotenv: typeof body.dotenv === 'string' ? body.dotenv : '',
  }
}

