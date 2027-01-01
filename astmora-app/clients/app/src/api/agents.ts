import { setAgentAvatarUrl, syncAgentAvatars } from '../lib/agent-avatars'
import { parseLlmProtocol } from '../lib/runtime-stream'
import { apiUrl } from '../server-base'
import { compactToolArgSummary, displayToolName, isGovernanceAgentId } from './chat'
import { asStringList, fetchWithTimeout, jsonHeaders, readError, type Row } from './shared'
import {
  asAgent,
  normalizeSessionForNext,
  type AcpAgentOption,
  type AcpOptionItem,
  type Agent,
  type ApiModelMeta,
  type ApiProviderGroup,
  type EmpowermentCatalog,
  type EmpowermentPresetOption,
  type JournalEntry,
  type ModelCatalog,
} from './types'

export async function archiveAgent(agentId: string): Promise<{ ok: boolean; archived: boolean }> {
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agentId)}/archive`), {
    method: 'POST',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(`归档智能体失败 (${response.status})`)
  return (await response.json()) as { ok: boolean; archived: boolean }
}

export async function unarchiveAgent(agentId: string): Promise<{ ok: boolean; archived: boolean }> {
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agentId)}/unarchive`), {
    method: 'POST',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(`唤醒智能体失败 (${response.status})`)
  return (await response.json()) as { ok: boolean; archived: boolean }
}

export async function archiveProjectTeam(slug: string): Promise<{ ok: boolean; archived: boolean }> {
  const response = await fetch(apiUrl(`/api/projects/${encodeURIComponent(slug)}/archive`), {
    method: 'POST',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(`归档项目组失败 (${response.status})`)
  return (await response.json()) as { ok: boolean; archived: boolean }
}

export async function unarchiveProjectTeam(slug: string): Promise<{ ok: boolean; archived: boolean }> {
  const response = await fetch(apiUrl(`/api/projects/${encodeURIComponent(slug)}/unarchive`), {
    method: 'POST',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(`唤醒项目组失败 (${response.status})`)
  return (await response.json()) as { ok: boolean; archived: boolean }
}

export type ActiveProjectOption = {
  name: string
  path: string
}

export async function listActiveProjects(): Promise<ActiveProjectOption[]> {
  const response = await fetch(apiUrl('/api/files?path=projects'), { headers: jsonHeaders })
  if (!response.ok) return []
  const body = (await response.json()) as Row
  const items = Array.isArray(body.items) ? body.items : []
  return items
    .filter((item): item is Row => Boolean(item && typeof item === 'object'))
    .filter(
      (item) =>
        item.kind === 'directory' &&
        typeof item.name === 'string' &&
        !item.name.startsWith('_') &&
        !item.name.startsWith('.'),
    )
    .map((item) => ({
      name: String(item.name),
      path: typeof item.path === 'string' ? item.path : `projects/${String(item.name)}`,
    }))
    .sort((a, b) => a.name.localeCompare(b.name))
}

export async function loadEmpowermentCatalog(): Promise<EmpowermentCatalog> {
  const bpRes = await fetch(apiUrl('/api/capabilities/blueprints'), { headers: jsonHeaders })
  const bpBody = bpRes.ok ? ((await bpRes.json()) as Row) : {}
  const rawBlueprints = Array.isArray(bpBody.blueprints) ? bpBody.blueprints : []

  const presets: EmpowermentPresetOption[] = rawBlueprints
    .filter((item): item is Row => Boolean(item && typeof item === 'object'))
    .map((item) => ({
      id: typeof item.id === 'string' ? item.id : '',
      label: typeof item.name === 'string' && item.name ? item.name : String(item.id ?? ''),
      summary: typeof item.description === 'string' ? item.description : '',
      persona: typeof item.persona === 'string' ? item.persona : 'pragmatic_owner',
      workflow: typeof item.workflow === 'string' ? item.workflow : 'default',
      plugins: asStringList(item.plugins),
      trigger: typeof item.trigger === 'string' ? item.trigger : 'event_only',
      default_tags: asStringList(item.extra_skills),
    }))
    .filter((item) => Boolean(item.id))

  return {
    presets,
    axes: {
      persona: [
        { id: 'pragmatic_owner', label: '务实负责人', summary: '以真实结果和实测交付为导向' },
        { id: 'warm_companion', label: '贴身生活搭档', summary: '自然温暖、主动记日程与提醒' },
        { id: 'skeptic_auditor', label: '严谨审计官', summary: '零猜测、先查证后下结论' },
        { id: 'creative_director', label: '创意总监', summary: '强视觉/内容结构把控与多方案提案' },
      ],
      workflow: [
        { id: 'plan_implement_verify', label: '规划-实现-实测', summary: '先摸底再改码，实跑验证后交付' },
        { id: 'companion_fast_slow', label: '轻快响应 + 异步跟进', summary: '主窗秒回、长事进 schedule/后台' },
        { id: 'outline_draft_audit', label: '提纲-成稿-复核', summary: '结构化写作与事实一致性审校' },
        { id: 'probe_verify_report', label: '探针-校验-汇报', summary: '先跑确定性脚本再输出精炼状态' },
      ],
      trigger: [
        { id: 'event_only', label: '事件触发 (EventOnly)', summary: '仅在对话、协作或定时闹钟触发时唤醒' },
        { id: 'condition_probe', label: '条件探针 (ConditionProbe)', summary: '0-Token 巡检达标阈值后才唤醒' },
        { id: 'proactive_pulse', label: '主动脉冲 (ProactivePulse)', summary: '按周期主动思考巡检与跟进' },
      ],
    },
  }
}

export type EmpowerPayload = {
  nickname?: string
  preset?: string
  category?: string
  persona?: string
  workflow?: string
  trigger?: string
  tags?: string[]
  plugins?: string[]
  description?: string
  owned_projects?: string[]
  device_id?: string
  workspace?: string
}

export async function createEmpoweredAgent(payload: {
  id: string
  name: string
  nickname?: string
  description: string
  category?: string
  device_id?: string
  acp_device?: string
  workspace?: string
  engine?: string
  model?: string
  owned_projects?: string[]
  empowerment: EmpowerPayload
}): Promise<Agent> {
  const response = await fetch(apiUrl('/api/agent'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      id: payload.id,
      name: payload.name,
      ...(payload.nickname !== undefined ? { nickname: payload.nickname } : {}),
      description: payload.description,
      category: payload.category ?? payload.empowerment.category,
      device_id: payload.device_id ?? payload.empowerment.device_id,
      ...(payload.acp_device ? { acp_device: payload.acp_device } : {}),
      workspace: payload.workspace ?? payload.empowerment.workspace,
      ...(payload.engine ? { engine: payload.engine } : {}),
      ...(payload.model ? { model: payload.model } : {}),
      owned_projects: payload.owned_projects ?? [],
      persona: payload.empowerment.persona,
      workflow: payload.empowerment.workflow,
      extra_skills: payload.empowerment.tags ?? [],
      plugins: payload.empowerment.plugins ?? [],
      trigger: payload.empowerment.trigger,
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '创建负责人失败'))
  const body = (await response.json()) as Row
  const created = asAgent(body.agent ?? body)
  if (!created) throw new Error('返回数据异常')
  return created
}

export async function saveAgentEmpowerment(agentId: string, payload: EmpowerPayload): Promise<Agent> {
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agentId)}/empowerment`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!response.ok) throw new Error(await readError(response, '更新赋能配置失败'))
  const body = (await response.json()) as Row
  const updated = asAgent(body.agent ?? body)
  if (!updated) throw new Error('返回数据异常')
  return updated
}

export async function listAgents(): Promise<Agent[]> {
  const response = await fetchWithTimeout(apiUrl('/api/agent'), { headers: jsonHeaders }, 12_000)
  if (!response.ok) throw new Error(await readError(response, '名单没有读到'))
  const body: unknown = await response.json()
  const rawList = Array.isArray(body)
    ? body
    : body && typeof body === 'object' && Array.isArray((body as Row).agents)
      ? ((body as Row).agents as unknown[])
      : null
  if (!rawList) throw new Error('名单没有读到')
  const allParsed = rawList.map(asAgent).filter((item): item is Agent => item !== null)
  syncAgentAvatars(allParsed)
  return allParsed.filter((item) => !isGovernanceAgentId(item.id))
}

export async function uploadAgentAvatar(
  agentId: string,
  file: File,
): Promise<{ avatarUrl: string }> {
  const form = new FormData()
  form.append('file', file, file.name || 'avatar.png')
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agentId)}/avatar`), {
    method: 'POST',
    body: form,
  })
  if (!response.ok) {
    throw new Error(await readError(response, '上传智能体头像失败'))
  }
  const body = (await response.json()) as Row
  const raw = typeof body.avatar_url === 'string' ? body.avatar_url.trim() : ''
  const resolved = raw ? apiUrl(raw) : ''
  setAgentAvatarUrl(agentId, resolved || null)
  return { avatarUrl: resolved }
}

export async function deleteAgentAvatar(agentId: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agentId)}/avatar`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok) {
    throw new Error(await readError(response, '恢复默认头像失败'))
  }
  setAgentAvatarUrl(agentId, null)
}

export type RetireSummary = {
  ok: boolean
  retiredAgentId: string
  preservedDomains: string[]
  cancelledSchedules: number
  closedDirectLinks: number
}

/** `DELETE /api/agent/{id}` — drops `.data/agents/<id>/`; domains, experience cards and SQLite history stay. */
export async function retireAgent(agentId: string): Promise<RetireSummary> {
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agentId)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (response.status === 409) throw new Error('该智能体受系统保护，不能退役')
  if (!response.ok) {
    throw new Error(await readError(response, '退役失败'))
  }
  const body = (await response.json()) as Row
  return {
    ok: body.ok === true,
    retiredAgentId:
      typeof body.retired_agent_id === 'string' ? body.retired_agent_id : agentId,
    preservedDomains: Array.isArray(body.preserved_domains)
      ? body.preserved_domains.filter((item): item is string => typeof item === 'string')
      : [],
    cancelledSchedules:
      typeof body.cancelled_schedules === 'number' ? body.cancelled_schedules : 0,
    closedDirectLinks:
      typeof body.closed_direct_links === 'number' ? body.closed_direct_links : 0,
  }
}

/** Roster projection from `GET /api/agent/{id}`, including windows and session rows. */
export async function loadAgentDocument(agent: string): Promise<unknown> {
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}`), {
    headers: jsonHeaders,
  })
  if (response.status === 404) throw new Error('没有这个人')
  if (!response.ok) throw new Error(await readError(response, '这个人没有读到'))
  return response.json()
}

/** On-disk `agent.json` text derived from `GET /api/agent/{id}`. */
export async function loadAgentDefinition(agent: string): Promise<string> {
  const doc = (await loadAgentDocument(agent)) as Row
  const rawAgent = doc && typeof doc === 'object' && doc.agent ? doc.agent : doc
  return JSON.stringify(rawAgent, null, 2)
}

export type JournalPage = {
  entries: JournalEntry[]
  hasMore: boolean
}

export async function loadJournal(
  agent: string,
  session?: string,
  page?: { limit?: number; before?: string },
): Promise<JournalPage> {
  const normSession = normalizeSessionForNext(agent, session)
  const limit = page?.limit ?? 80
  const params = new URLSearchParams()
  params.set('session_id', normSession)
  params.set('limit', String(limit))
  if (page?.before) {
    const seqNum = Number(page.before)
    if (Number.isInteger(seqNum) && seqNum > 0) params.set('before_seq', String(seqNum))
  }
  const response = await fetch(
    apiUrl(`/api/agent/${encodeURIComponent(agent)}/history?${params.toString()}`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '对话没有读到'))
  const body = (await response.json()) as Row
  const rawRows = Array.isArray(body.history) ? (body.history as Row[]) : []
  const ordered = [...rawRows].sort((a, b) => Number(a.seq ?? 0) - Number(b.seq ?? 0))
  const callArgsById = new Map<string, unknown>()
  for (const row of ordered) {
    if (!Array.isArray(row.tool_calls)) continue
    for (const tc of row.tool_calls as Row[]) {
      const cid = typeof tc?.id === 'string' ? tc.id.trim() : ''
      if (cid && tc?.arguments !== undefined) {
        callArgsById.set(cid, tc.arguments)
      }
    }
  }
  const entries: JournalEntry[] = []
  for (const row of ordered) {
    const role = typeof row.role === 'string' ? row.role : ''
    const seq = row.seq !== undefined ? String(row.seq) : ''
    const at = typeof row.created_at === 'string' ? row.created_at : ''
    const content = typeof row.content === 'string' ? row.content : ''
    const origin =
      typeof row.origin === 'string' && row.origin.trim() ? row.origin.trim() : undefined
    if (role === 'user') {
      entries.push({
        id: seq,
        kind: 'user',
        text: content,
        at,
        detail: '',
        ...(origin ? { origin } : {}),
        stop: '',
        deviceId: '',
        deviceName: '',
        deviceKind: '',
      })
    } else if (role === 'assistant') {
      const hasToolCalls = Array.isArray(row.tool_calls) && row.tool_calls.length > 0
      if (content.trim()) {
        entries.push({
          id: seq,
          kind: 'assistant',
          text: content,
          at,
          detail: typeof row.thinking === 'string' ? row.thinking : '',
          ...(hasToolCalls ? { hasToolCalls: true } : {}),
          ...(origin ? { origin } : {}),
          stop: '',
          deviceId: '',
          deviceName: '',
          deviceKind: '',
        })
      }
    } else if (role === 'tool') {
      let ok = true
      try {
        const parsed = JSON.parse(content) as Row
        if (typeof parsed.ok === 'boolean') ok = parsed.ok
      } catch {
        // non-JSON tool output
      }
      const rawToolName = typeof row.tool_name === 'string' ? row.tool_name : 'tool'
      const toolLabel = displayToolName(rawToolName)
      const toolPath = typeof row.tool_path === 'string' ? row.tool_path.trim() : ''
      const callId = typeof row.tool_call_id === 'string' ? row.tool_call_id.trim() : ''
      const args = callId ? callArgsById.get(callId) : undefined
      const argSummary = compactToolArgSummary(args)
      const summary = toolPath || argSummary
      const detail = summary ? `${toolLabel} · ${summary}` : toolLabel
      const hasArgs =
        args !== undefined &&
        args !== null &&
        (typeof args !== 'object' ||
          Array.isArray(args) ||
          Object.keys(args as Record<string, unknown>).length > 0)
      const receiptText = hasArgs
        ? content
          ? `${toolLabel}\n${JSON.stringify(args)}\n${content}`
          : `${toolLabel}\n${JSON.stringify(args)}`
        : content
      entries.push({
        id: seq,
        kind: 'tool',
        text: receiptText,
        at,
        detail,
        ok,
        stop: '',
        deviceId: '',
        deviceName: '',
        deviceKind: '',
      })
    }
  }
  return {
    hasMore: rawRows.length >= limit,
    entries,
  }
}

export type SessionContextBudget = {
  contextTokens: number
  totalTokens: number
  usageRatio: number
  softExceeded: boolean
  hardExceeded: boolean
  hotMemoryTokens: number
  toolsTokens: number
  prunedSavedTokens: number
}

export type SessionContextSummary = {
  agentId: string
  sessionId: string
  budget: SessionContextBudget
  toolNames: string[]
  messageCount: number
}

export type AgentForkRecord = {
  sessionId: string
  agentId: string
  parentSessionId: string
  engine: string
  capability: string
  goal: string
  background: boolean
  status: string
  summary: string
  startedAt: string
  finishedAt: string
}

export async function getSessionContext(
  agent: string,
  session?: string,
): Promise<SessionContextSummary | null> {
  const sid = normalizeSessionForNext(agent, session)
  const response = await fetch(
    apiUrl(`/api/agent/${encodeURIComponent(agent)}/sessions/${encodeURIComponent(sid)}/context`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) return null
  const body = (await response.json()) as Row
  const b = body.budget && typeof body.budget === 'object' ? (body.budget as Row) : null
  if (!b) return null
  return {
    agentId: typeof body.agent_id === 'string' ? body.agent_id : agent,
    sessionId: typeof body.session_id === 'string' ? body.session_id : sid,
    budget: {
      contextTokens: typeof b.context_tokens === 'number' ? b.context_tokens : 128000,
      totalTokens: typeof b.total_tokens === 'number' ? b.total_tokens : 0,
      usageRatio: typeof b.usage_ratio === 'number' ? b.usage_ratio : 0,
      softExceeded: b.soft_exceeded === true,
      hardExceeded: b.hard_exceeded === true,
      hotMemoryTokens: typeof b.hot_memory_tokens === 'number' ? b.hot_memory_tokens : 0,
      toolsTokens: typeof b.tools_tokens === 'number' ? b.tools_tokens : 0,
      prunedSavedTokens: typeof b.pruned_saved_tokens === 'number' ? b.pruned_saved_tokens : 0,
    },
    toolNames: asStringList(body.tool_names),
    messageCount: typeof body.message_count === 'number' ? body.message_count : 0,
  }
}

export async function listAgentForks(agent: string): Promise<AgentForkRecord[]> {
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/forks`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) return []
  const body = (await response.json()) as Row
  const raw = Array.isArray(body.forks) ? (body.forks as Row[]) : []
  return raw
    .map((f) => ({
      sessionId: typeof f.session_id === 'string' ? f.session_id : '',
      agentId: typeof f.agent_id === 'string' ? f.agent_id : agent,
      parentSessionId: typeof f.parent_session_id === 'string' ? f.parent_session_id : '',
      engine: typeof f.engine === 'string' ? f.engine : 'api',
      capability: typeof f.capability === 'string' ? f.capability : '',
      goal: typeof f.goal === 'string' ? f.goal : '',
      background: f.background === true,
      status: typeof f.status === 'string' ? f.status : 'running',
      summary: typeof f.summary === 'string' ? f.summary : '',
      startedAt: typeof f.started_at === 'string' ? f.started_at : '',
      finishedAt: typeof f.finished_at === 'string' ? f.finished_at : '',
    }))
    .filter((f) => Boolean(f.sessionId))
}

function asAcpOptionList(value: unknown): AcpOptionItem[] {
  if (!Array.isArray(value)) return []
  return value.flatMap((item) => {
    if (!item || typeof item !== 'object') return []
    const row = item as Row
    const id = typeof row.id === 'string' ? row.id : ''
    if (!id) return []
    return [{ id, name: typeof row.name === 'string' && row.name ? row.name : id }]
  })
}

function asAcpAgentOption(value: unknown): AcpAgentOption | null {
  if (!value || typeof value !== 'object') return null
  const row = value as Row
  const id = typeof row.id === 'string' ? row.id : ''
  if (!id) return null
  return {
    id,
    name: typeof row.name === 'string' && row.name ? row.name : id,
    available: row.available === true,
    modes: asAcpOptionList(row.modes),
    models: asAcpOptionList(row.models),
    currentMode: typeof row.current_mode === 'string' ? row.current_mode : '',
    currentModel: typeof row.current_model === 'string' ? row.current_model : '',
  }
}

export async function loadModelCatalog(options?: {
  probe?: string
  refresh?: boolean
}): Promise<ModelCatalog> {
  const params = new URLSearchParams()
  if (options?.probe) params.set('probe', options.probe)
  if (options?.refresh) params.set('refresh', 'true')
  const qs = params.toString() ? `?${params.toString()}` : ''
  const response = await fetch(apiUrl(`/api/agent/models${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) {
    return { defaultModel: '', models: [], apiModels: [], apiProviders: [], acpAgents: [] }
  }
  const body = (await response.json()) as Row
  const defaultModel = typeof body.default_model === 'string' ? body.default_model : ''
  const models = Array.isArray(body.models)
    ? body.models.filter((item): item is string => typeof item === 'string' && item.length > 0)
    : []
  const apiModelsMap = new Map<string, ApiModelMeta>()
  if (Array.isArray(body.api_models)) {
    for (const item of body.api_models) {
      if (!item || typeof item !== 'object') continue
      const row = item as Row
      const id = typeof row.id === 'string' ? row.id : ''
      if (!id) continue
      const next: ApiModelMeta = {
        id,
        providerId: typeof row.provider_id === 'string' ? row.provider_id : '',
        upstreamModel: typeof row.upstream_model === 'string' ? row.upstream_model : id,
        protocol: parseLlmProtocol(row.protocol),
        contextTokens: typeof row.context_tokens === 'number' ? row.context_tokens : 0,
        vendor: typeof row.vendor === 'string' ? row.vendor : '',
      }
      const prev = apiModelsMap.get(id)
      // Prefer richer metadata (non-empty vendor / contextTokens) if duplicate IDs arrive from older servers.
      if (!prev || (!prev.vendor && next.vendor) || (prev.contextTokens === 0 && next.contextTokens > 0)) {
        apiModelsMap.set(id, next)
      }
    }
  }
  const apiModels: ApiModelMeta[] = Array.from(apiModelsMap.values())
  let apiProviders: ApiProviderGroup[] = []
  if (Array.isArray(body.api_providers)) {
    const providerMap = new Map<string, ApiProviderGroup>()
    for (const item of body.api_providers) {
      if (!item || typeof item !== 'object') continue
      const row = item as Row
      const id = typeof row.id === 'string' ? row.id.trim() : ''
      if (!id) continue
      const rawName = typeof row.name === 'string' && row.name.trim() ? row.name.trim() : id
      const name =
        id === 'astmora-official'
          ? '官方渠道'
          : id === 'env-default' && rawName === 'env-default'
            ? '默认渠道'
            : rawName
      const vendor = typeof row.vendor === 'string' ? row.vendor : ''
      const groupModels = Array.isArray(row.models)
        ? row.models.filter((m): m is string => typeof m === 'string' && m.length > 0)
        : []
      if (groupModels.length === 0) continue
      const prev = providerMap.get(id)
      if (!prev) {
        providerMap.set(id, { id, name, vendor, models: Array.from(new Set(groupModels)) })
      } else {
        const mergedModels = Array.from(new Set([...prev.models, ...groupModels]))
        const prevIsRaw = prev.name === prev.id || prev.name.startsWith('share.')
        const nextIsFriendly = name !== id && !name.startsWith('share.')
        providerMap.set(id, {
          id,
          name: prevIsRaw && nextIsFriendly ? name : prev.name,
          vendor: prev.vendor || vendor,
          models: mergedModels,
        })
      }
    }
    apiProviders = Array.from(providerMap.values())
  }
  if (apiProviders.length === 0 && models.length > 0) {
    apiProviders = [{ id: 'default', name: '默认', models }]
  }
  const acpAgents = Array.isArray(body.acp_agents)
    ? body.acp_agents
        .map(asAcpAgentOption)
        .filter((item): item is AcpAgentOption => item !== null)
    : []
  const scanning = body.scanning === true
  return { defaultModel, models, apiModels, apiProviders, acpAgents, scanning }
}

export async function probeAcpAgent(
  id: string,
  refresh = false,
  deviceId?: string,
): Promise<AcpAgentOption | null> {
  const params = new URLSearchParams()
  if (refresh) params.set('refresh', 'true')
  const trimmedDevice = (deviceId ?? '').trim()
  if (trimmedDevice && trimmedDevice !== 'server' && trimmedDevice !== 'local') {
    params.set('device_id', trimmedDevice)
  }
  const qs = params.toString() ? `?${params.toString()}` : ''
  const response = await fetch(
    apiUrl(`/api/llm/acp/agents/${encodeURIComponent(id)}/probe${qs}`),
    { method: 'POST', headers: jsonHeaders },
  )
  if (!response.ok) return null
  return asAcpAgentOption(await response.json())
}

export async function listDeviceAcpAgents(
  deviceId?: string,
  refresh = false,
): Promise<AcpAgentOption[]> {
  const trimmedDevice = (deviceId ?? '').trim()
  const params = new URLSearchParams()
  if (trimmedDevice && trimmedDevice !== 'server' && trimmedDevice !== 'local') {
    params.set('device_id', trimmedDevice)
  }
  if (refresh) params.set('refresh', 'true')
  const qs = params.toString() ? `?${params.toString()}` : ''
  const response = await fetch(apiUrl(`/api/llm/acp/agents${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) return []
  const body = (await response.json()) as Row
  return Array.isArray(body.agents)
    ? body.agents
        .map(asAcpAgentOption)
        .filter((item): item is AcpAgentOption => item !== null)
    : []
}

export async function listModels(): Promise<string[]> {
  return (await loadModelCatalog()).models
}

export async function listApiProviders(): Promise<ApiProviderGroup[]> {
  return (await loadModelCatalog()).apiProviders
}

export async function listAcpAgents(probe?: string): Promise<AcpAgentOption[]> {
  return (await loadModelCatalog(probe && probe !== 'api' ? { probe } : undefined)).acpAgents
}


async function saveSetting(
  agent: string,
  path: 'model' | 'reasoning-effort' | 'coordinator',
  body: Record<string, string | boolean>,
) {
  if (path === 'coordinator') {
    const trigger = body.enabled === true ? 'proactive_pulse' : 'event_only'
    const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/trigger`), {
      method: 'PUT',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ trigger }),
    })
    if (!response.ok) throw new Error(await readError(response, '设置没有保存'))
    const raw = (await response.json()) as Row
    const next = asAgent(raw.agent ?? raw)
    if (!next) throw new Error('设置没有保存')
    return next
  }
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/${path}`), {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  })
  if (!response.ok) throw new Error(await readError(response, '设置没有保存'))
  const raw = (await response.json()) as Row
  const next = asAgent(raw.agent ?? raw)
  if (!next) throw new Error('设置没有保存')
  return next
}

export function saveModel(agent: string, model: string) {
  return saveSetting(agent, 'model', { model })
}

export function saveReasoning(agent: string, reasoningEffort: string) {
  return saveSetting(agent, 'reasoning-effort', { reasoning_effort: reasoningEffort })
}

export function saveCoordinator(agent: string, enabled: boolean) {
  return saveSetting(agent, 'coordinator', { enabled, wake: false })
}

export type AgentTriggerMode = 'event_only' | 'condition_probe' | 'proactive_pulse'

/** `PUT /api/agent/{id}/trigger` — full three-valued trigger mode (broader than `saveCoordinator`). */
export async function saveAgentTrigger(
  agent: string,
  trigger: AgentTriggerMode,
): Promise<void> {
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/trigger`), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ trigger }),
  })
  if (!response.ok) {
    throw new Error(await readError(response, '触发模式没有保存'))
  }
}

export async function saveWindowWorkClient(agent: string, windowId: string, client: string) {
  const sessionId = normalizeSessionForNext(agent, windowId)
  const trimmed = client.trim()
  const targetDevice =
    !trimmed || trimmed.toLowerCase() === 'server' ? null : trimmed
  const response = await fetch(
    apiUrl(
      `/api/agent/${encodeURIComponent(agent)}/sessions/${encodeURIComponent(sessionId)}/target`,
    ),
    {
      method: 'PUT',
      headers: { accept: 'application/json', 'content-type': 'application/json' },
      body: JSON.stringify({ target_device: targetDevice }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '工作设备没有换过去'))
  return reloadAgentWithSessions(agent)
}

async function reloadAgentWithSessions(agent: string, pinLastSessionId?: string): Promise<Agent> {
  const doc = (await loadAgentDocument(agent)) as Row
  const rawAgent = doc && typeof doc === 'object' && doc.agent && typeof doc.agent === 'object'
    ? ({ ...(doc.agent as Row), sessions: doc.sessions } as Row)
    : doc
  const next = asAgent(rawAgent)
  if (!next) throw new Error('未能读取更新后的智能体状态')
  if (pinLastSessionId) {
    const idx = next.windows.findIndex((w) => w.id === pinLastSessionId)
    if (idx >= 0 && idx < next.windows.length - 1) {
      const [picked] = next.windows.splice(idx, 1)
      next.windows.push(picked)
    }
  }
  return next
}

export async function saveWindowAcp(
  agent: string,
  windowId: string,
  acpAgent: string,
  options?: { mode?: string; model?: string; acpDevice?: string | null },
) {
  const sessionId = normalizeSessionForNext(agent, windowId)
  const trimmed = acpAgent.trim()
  const engine = trimmed ? (trimmed.toLowerCase().startsWith('acp:') ? trimmed : `acp:${trimmed}`) : 'api'
  const payload: Record<string, string> = { engine }
  if (options?.mode !== undefined) payload.mode = options.mode
  if (options?.model !== undefined) payload.model = options.model
  if (options?.acpDevice !== undefined) payload.acp_device = options.acpDevice ?? ''
  const response = await fetch(
    apiUrl(
      `/api/agent/${encodeURIComponent(agent)}/sessions/${encodeURIComponent(sessionId)}/engine`,
    ),
    {
      method: 'PUT',
      headers: { accept: 'application/json', 'content-type': 'application/json' },
      body: JSON.stringify(payload),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '对话引擎没有切换成功'))
  return reloadAgentWithSessions(agent)
}

export async function openWindow(
  agent: string,
  title: string,
  opts?: { worktree?: boolean },
) {
  const cleanTitle = title.trim()
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/sessions`), {
    method: 'POST',
    headers: { accept: 'application/json', 'content-type': 'application/json' },
    body: JSON.stringify({
      ...(cleanTitle ? { title: cleanTitle } : {}),
      ...(opts?.worktree ? { worktree: true } : {}),
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '新建会话失败'))
  const body = (await response.json()) as Row
  const createdId =
    body.session && typeof body.session === 'object' && typeof (body.session as Row).id === 'string'
      ? ((body.session as Row).id as string)
      : undefined
  return reloadAgentWithSessions(agent, createdId)
}

export async function forkWindow(agent: string, windowId: string, through: string) {
  const fromSessionId = normalizeSessionForNext(agent, windowId)
  const throughSeq = Number(through)
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/sessions`), {
    method: 'POST',
    headers: { accept: 'application/json', 'content-type': 'application/json' },
    body: JSON.stringify({
      from_session_id: fromSessionId,
      ...(Number.isInteger(throughSeq) && throughSeq > 0 ? { through_seq: throughSeq } : {}),
    }),
  })
  if (!response.ok) {
    const text = await readError(response, '不能从这条消息分叉')
    if (/not found/i.test(text)) throw new Error('这条消息不能分叉')
    throw new Error(text)
  }
  const body = (await response.json()) as Row
  const createdId =
    body.session && typeof body.session === 'object' && typeof (body.session as Row).id === 'string'
      ? ((body.session as Row).id as string)
      : undefined
  return reloadAgentWithSessions(agent, createdId)
}

export async function closeWindow(agent: string, windowId: string) {
  const sessionId = normalizeSessionForNext(agent, windowId)
  const response = await fetch(
    apiUrl(`/api/agent/${encodeURIComponent(agent)}/sessions/${encodeURIComponent(sessionId)}`),
    { method: 'DELETE', headers: jsonHeaders },
  )
  if (!response.ok) throw new Error(await readError(response, '关闭会话失败'))
  return reloadAgentWithSessions(agent)
}

