import { deviceId, suggestedDeviceName } from './device'
import type { GitDiffFile, GitDiffHunk, GitDiffLine } from './lib/git-diff'
import { randomUuid } from './lib/random-id'
import {
  mapSseRunEvent,
  mapWsRunEvent,
  parseLlmProtocol,
  type LlmProtocol,
  type RunEvent,
  type TokenUsage,
} from './lib/runtime-stream'
import { apiUrl, getConnectionProfile, isTauriDesktop, websocketUrl } from './server-base'

export type { GitDiffFile, GitDiffHunk, GitDiffLine, LlmProtocol, RunEvent, TokenUsage }

function clientType(): 'browser' | 'desktop' {
  return isTauriDesktop() ? 'desktop' : 'browser'
}

function isWindowVisible(): boolean {
  if (typeof document === 'undefined') return false
  return !document.hidden
}

function isWindowFocused(): boolean {
  if (typeof document === 'undefined') return false
  if (document.hidden) return false
  return typeof document.hasFocus !== 'function' || document.hasFocus()
}

export type WorkStatus = 'pending' | 'doing' | 'done'

export type WindowGoal = {
  text: string
  status: 'active' | 'done'
  expected: string
}

export type WindowTask = {
  id: string
  title: string
  status: WorkStatus
  window: string
  result: string
}

export type WindowBranch = {
  id: string
  goal: string
  expected: string
  tasks: WindowTask[]
  window: string
  status: WorkStatus
  result: string
}

export type AgentWindow = {
  id: string
  title: string
  closedAt: string
  status: string
  workClient?: string
  acpDevice?: string
  acpAgent?: string
  acpMode?: string
  acpModel?: string
  windowType?: string
  taskRef?: { ownerAgentId: string; taskId: string }
  goal: WindowGoal | null
  tasks: WindowTask[]
  branches: WindowBranch[]
}

export type AcpOptionItem = {
  id: string
  name: string
}

export type ApiProviderGroup = {
  id: string
  name: string
  vendor?: string
  models: string[]
}

export type ApiModelMeta = {
  id: string
  providerId: string
  upstreamModel: string
  protocol: string
  contextTokens: number
  vendor: string
}

export type AcpAgentOption = {
  id: string
  name: string
  available: boolean
  modes: AcpOptionItem[]
  models: AcpOptionItem[]
  currentMode: string
  currentModel: string
}

export type ModelCatalog = {
  defaultModel: string
  models: string[]
  apiModels: ApiModelMeta[]
  apiProviders: ApiProviderGroup[]
  acpAgents: AcpAgentOption[]
}

export type LlmProviderView = {
  id: string
  vendor: string
  baseUrl: string
  hasApiKey: boolean
  defaultProtocol: LlmProtocol
  enabled: boolean
}

export type LlmProviderInput = {
  id: string
  vendor: string
  base_url: string
  api_key: string
  default_protocol: LlmProtocol
  enabled: boolean
}

export type LlmProviderProbeInput = {
  id?: string
  vendor?: string
  base_url: string
  api_key?: string
  default_protocol: LlmProtocol
}

export type LlmProviderScanReport = {
  ok: boolean
  url: string
  statusCode: number | null
  latencyMs: number
  discoveredCount: number
  modelIds: string[]
  error: string
}

export type LlmProviderTestReport = {
  ok: boolean
  protocol: LlmProtocol
  endpointUrl: string
  model: string
  statusCode: number | null
  latencyMs: number
  replyPreview: string
  discoveredModels: string[]
  error: string
}

export type LlmModelConfig = {
  id: string
  providerId: string
  upstreamModel: string
  protocol: LlmProtocol
  endpointPath: string
  contextTokens: number
  enabled: boolean
}

export type EmpowermentSpec = {
  preset: string
  persona: string
  workflow: string
  skillPacks: string[]
  trigger: string
  tags: string[]
}

export type EmpowermentAxisOption = {
  id: string
  label: string
  summary: string
}

export type EmpowermentPresetOption = {
  id: string
  label: string
  summary: string
  persona: string
  workflow: string
  skill_packs: string[]
  trigger: string
  default_tags: string[]
}

export type EmpowermentCatalog = {
  presets: EmpowermentPresetOption[]
  axes: {
    persona: EmpowermentAxisOption[]
    workflow: EmpowermentAxisOption[]
    skill_packs: EmpowermentAxisOption[]
    trigger: EmpowermentAxisOption[]
  }
}

export type Agent = {
  id: string
  name: string
  status: string
  workspace: string
  category: string
  deviceId: string
  deviceName: string
  ownedProjects: string[]
  plugins: string[]
  empowerment: EmpowermentSpec | null
  model: string
  reasoningEffort: string
  coordinatorEnabled: boolean
  coordinatorWakeAt: string
  roleName: string
  updatedAt: string
  windows: AgentWindow[]
}

export type MoraLinkStatus = {
  enabled: boolean
  installed: boolean
  supported?: boolean
  cli_path?: string
  local_node_running: boolean
  local_profile_detected: boolean
  local_device_id?: string
  local_device_name?: string
  configured: boolean
  credential_saved: boolean
  source?: string
  server_url?: string
  releases_url?: string
  connected: boolean
  total_assets: number
  online_assets: number
  hands_assets: number
  error?: string
}

export type JournalEntry = {
  id: string
  kind: 'user' | 'assistant' | 'tool' | 'compression'
  text: string
  at: string
  detail: string
  /** Tool rows only. False when the call was rejected. */
  ok?: boolean
  /** Set when this row is a window-inbox receipt, so the chat can skip it. */
  stop: string
  deviceId: string
  deviceName: string
  deviceKind: string
}

/** One run event as the shared socket carries it. */
export type RunFrame = {
  agentId: string
  session: string
  /** The number of the frame inside the run. The same frame always has it. */
  seq: number
  /** The part of one frame, so a frame with two events stays two events. */
  part: number
  /** True when the server sends this frame again out of its replay copy. */
  replay: boolean
  event: RunEvent
}

/** The mark that opens or closes one replay batch. */
export type RunReplayMark = {
  agentId: string
  session: string
  phase: 'begin' | 'end'
  uptoSeq: number
}

function frameText(value: unknown) {
  return typeof value === 'string' ? value : ''
}

function frameNumber(value: unknown) {
  return typeof value === 'number' ? value : 0
}

/**
 * The socket carries one run as an agent stream frame. It names the agent,
 * the session, and the same event kinds the chat stream sends, so a page
 * that reloads mid-run can fold the rest of that turn.
 */
function asRunFrame(row: Record<string, unknown>): RunFrame | null {
  if (row.type !== 'session') return null
  const message = row.message
  if (!message || typeof message !== 'object') return null
  const body = message as Record<string, unknown>
  if (body.type !== 'agent_stream') return null
  const payload = body.payload
  if (!payload || typeof payload !== 'object') return null
  const box = payload as Record<string, unknown>
  const agentId = frameText(box.agentId)
  const session = frameText(box.session)
  if (!agentId || !session) return null
  const event = box.event
  if (!event || typeof event !== 'object') return null
  const run = mapWsRunEvent(event as Record<string, unknown>)
  if (!run) return null
  return {
    agentId,
    session,
    seq: frameNumber(box.seq),
    part: frameNumber(box.part),
    replay: box.replay === true,
    event: run,
  }
}

/** The mark of one replay batch, so the client knows the batch it asked for. */
export function asReplayMark(row: Record<string, unknown>): RunReplayMark | null {
  const message = row.type === 'session' ? row.message : row
  if (!message || typeof message !== 'object') return null
  const body = message as Record<string, unknown>
  if (body.type !== 'run_replay') return null
  const payload = body.payload
  if (!payload || typeof payload !== 'object') return null
  const box = payload as Record<string, unknown>
  const agentId = frameText(box.agentId)
  const session = frameText(box.session)
  if (!agentId || !session) return null
  const phase = frameText(box.phase)
  return {
    agentId,
    session,
    phase: phase === 'end' ? 'end' : 'begin',
    uptoSeq: frameNumber(box.uptoSeq),
  }
}

type Row = Record<string, unknown>

const jsonHeaders = { accept: 'application/json' }

async function readError(response: Response, fallback: string) {
  const text = (await response.text()).trim()
  return text || fallback
}

function asWorkStatus(value: unknown): WorkStatus {
  return value === 'doing' || value === 'done' ? value : 'pending'
}

function asWindowTask(value: unknown): WindowTask | null {
  if (!value || typeof value !== 'object') return null
  const row = value as Row
  const id = typeof row.id === 'string' ? row.id : ''
  const title = typeof row.title === 'string' ? row.title : ''
  if (!id || !title) return null
  return {
    id,
    title,
    status: asWorkStatus(row.status),
    window: typeof row.window === 'string' ? row.window : '',
    result: typeof row.result === 'string' ? row.result : '',
  }
}

function asWindowGoal(value: unknown): WindowGoal | null {
  if (!value || typeof value !== 'object') return null
  const row = value as Row
  const text = typeof row.text === 'string' ? row.text.trim() : ''
  if (!text) return null
  return {
    text,
    status: row.status === 'done' ? 'done' : 'active',
    expected: typeof row.expected === 'string' ? row.expected : '',
  }
}

function asWindowBranch(value: unknown): WindowBranch | null {
  if (!value || typeof value !== 'object') return null
  const row = value as Row
  const id = typeof row.id === 'string' ? row.id : ''
  const goal = typeof row.goal === 'string' ? row.goal.trim() : ''
  if (!id || !goal) return null
  return {
    id,
    goal,
    expected: typeof row.expected === 'string' ? row.expected : '',
    tasks: Array.isArray(row.tasks)
      ? row.tasks.map(asWindowTask).filter((item): item is WindowTask => item !== null)
      : [],
    window: typeof row.window === 'string' ? row.window : '',
    status: asWorkStatus(row.status),
    result: typeof row.result === 'string' ? row.result : '',
  }
}

function asWindow(value: unknown): AgentWindow | null {
  if (!value || typeof value !== 'object') return null
  const row = value as Row
  const id = typeof row.id === 'string' ? row.id : ''
  if (!id) return null
  return {
    id,
    title: typeof row.title === 'string' ? row.title : '',
    closedAt: typeof row.closed_at === 'string' ? row.closed_at : '',
    status: typeof row.status === 'string' ? row.status : '',
    workClient: typeof row.work_client === 'string' ? row.work_client : '',
    acpAgent: typeof row.acp_agent === 'string' ? row.acp_agent : '',
    acpMode: typeof row.acp_mode === 'string' ? row.acp_mode : '',
    acpModel: typeof row.acp_model === 'string' ? row.acp_model : '',
    windowType: typeof row.work_stage === 'string' ? row.work_stage : undefined,
    taskRef: row.task_ref && typeof row.task_ref === 'object'
      ? { ownerAgentId: String((row.task_ref as Record<string, unknown>).owner_agent_id ?? ''), taskId: String((row.task_ref as Record<string, unknown>).task_id ?? '') }
      : undefined,
    goal: asWindowGoal(row.goal),
    tasks: Array.isArray(row.tasks)
      ? row.tasks.map(asWindowTask).filter((item): item is WindowTask => item !== null)
      : [],
    branches: Array.isArray(row.branches)
      ? row.branches.map(asWindowBranch).filter((item): item is WindowBranch => item !== null)
      : [],
  }
}

function normalizeSessionForNext(agentId: string, session?: string): string {
  const trimmed = (session ?? '').trim()
  if (!trimmed || trimmed === `user:${agentId}`) return 'main'
  return trimmed
}

function asSessionWindow(value: unknown): AgentWindow | null {
  if (!value || typeof value !== 'object') return null
  const row = value as Row
  const id = typeof row.id === 'string' ? row.id : ''
  if (!id) return null
  const kind = typeof row.kind === 'string' ? row.kind : ''
  if (kind === 'compact') return null
  const status = typeof row.status === 'string' ? row.status : 'active'
  const engine = row.engine && typeof row.engine === 'object' ? (row.engine as Row) : null
  const acpAgent =
    engine && engine.type === 'acp' && typeof engine.agent_id === 'string' ? engine.agent_id : ''
  const goalText = typeof row.goal === 'string' ? row.goal.trim() : ''
  const title =
    id === 'main'
      ? '主会话'
      : goalText || (typeof row.capability === 'string' && row.capability ? `[${row.capability}] ${id}` : id)
  const windowType =
    kind === 'fork' ? '子窗' : kind === 'background' ? '后台' : undefined
  return {
    id,
    title,
    closedAt: status === 'closed' ? (typeof row.updated_at === 'string' ? row.updated_at : 'closed') : '',
    status,
    workClient: typeof row.target_device === 'string' ? row.target_device : '',
    acpDevice:
      typeof row.acp_device === 'string' && row.acp_device
        ? row.acp_device
        : typeof row.target_device === 'string'
          ? row.target_device
          : '',
    acpAgent,
    acpMode: typeof row.acp_mode === 'string' ? row.acp_mode : '',
    acpModel: typeof row.acp_model === 'string' ? row.acp_model : '',
    windowType,
    goal: goalText ? { text: goalText, status: status === 'closed' ? 'done' : 'active', expected: '' } : null,
    tasks: [],
    branches: [],
  }
}

function asAgent(value: unknown): Agent | null {
  if (!value || typeof value !== 'object') return null
  const row = value as Row
  const id = typeof row.id === 'string' ? row.id : ''
  if (!id) return null
  const role = row.role
  const roleName =
    typeof role === 'string'
      ? role
      : role && typeof role === 'object' && typeof (role as Row).name === 'string'
        ? ((role as Row).name as string)
        : typeof row.description === 'string' && row.description.trim()
          ? row.description.trim()
          : row.is_hub === true
            ? '智能中枢'
            : ''
  const rawSessions = Array.isArray(row.sessions)
    ? row.sessions.map(asSessionWindow).filter((item): item is AgentWindow => item !== null)
    : []
  const rawWindows = Array.isArray(row.windows)
    ? row.windows.map(asWindow).filter((item): item is AgentWindow => item !== null)
    : []
  const agentEngine = row.engine && typeof row.engine === 'object' ? (row.engine as Row) : null
  const defaultAcpAgent =
    agentEngine && agentEngine.type === 'acp' && typeof agentEngine.agent_id === 'string'
      ? agentEngine.agent_id
      : ''
  let windows: AgentWindow[]
  if (rawSessions.length > 0) {
    windows = rawSessions.map((w) =>
      w.id === 'main' && !w.acpAgent && defaultAcpAgent ? { ...w, acpAgent: defaultAcpAgent } : w,
    )
  } else if (rawWindows.length > 0) {
    windows = rawWindows
  } else {
    windows = [
      {
        id: 'main',
        title: '主会话',
        closedAt: '',
        status: 'active',
        acpAgent: defaultAcpAgent,
        goal: null,
        tasks: [],
        branches: [],
      },
    ]
  }
  const ownedProjects = Array.isArray(row.owned_projects)
    ? row.owned_projects.filter((item): item is string => typeof item === 'string' && item.trim().length > 0)
    : []
  const rawEmp = row.empowerment && typeof row.empowerment === 'object' ? (row.empowerment as Row) : null
  const capPacks = Array.isArray(row.capability_packs)
    ? row.capability_packs.filter((item): item is string => typeof item === 'string')
    : []
  const empowerment: EmpowermentSpec | null = rawEmp
    ? {
        preset: typeof rawEmp.preset === 'string' ? rawEmp.preset : '',
        persona: typeof rawEmp.persona === 'string' ? rawEmp.persona : '',
        workflow: typeof rawEmp.workflow === 'string' ? rawEmp.workflow : '',
        skillPacks: Array.isArray(rawEmp.skill_packs)
          ? rawEmp.skill_packs.filter((item): item is string => typeof item === 'string')
          : capPacks,
        trigger: typeof rawEmp.trigger === 'string' ? rawEmp.trigger : '',
        tags: Array.isArray(rawEmp.tags)
          ? rawEmp.tags.filter((item): item is string => typeof item === 'string')
          : [],
      }
    : typeof row.persona === 'string' || typeof row.workflow === 'string' || capPacks.length > 0 || typeof row.trigger === 'string'
      ? {
          preset: '',
          persona: typeof row.persona === 'string' ? row.persona : '',
          workflow: typeof row.workflow === 'string' ? row.workflow : '',
          skillPacks: capPacks,
          trigger: typeof row.trigger === 'string' ? row.trigger : 'event_only',
          tags: Array.isArray(row.extra_skills)
            ? row.extra_skills.filter((item): item is string => typeof item === 'string')
            : [],
        }
      : null
  return {
    id,
    name: typeof row.name === 'string' ? row.name : '',
    status: typeof row.status === 'string' ? row.status : 'idle',
    workspace: typeof row.workspace === 'string' ? row.workspace : '',
    category: typeof row.category === 'string' ? row.category : row.is_hub === true ? 'hub' : 'specialist',
    deviceId: typeof row.device_id === 'string' ? row.device_id : '',
    deviceName: typeof row.device_name === 'string' ? row.device_name : '',
    ownedProjects,
    plugins: Array.isArray(row.plugins)
      ? row.plugins.filter((item): item is string => typeof item === 'string')
      : [],
    empowerment,
    model: typeof row.model === 'string' ? row.model : '',
    reasoningEffort:
      typeof row.reasoning_effort === 'string' ? row.reasoning_effort : 'low',
    coordinatorEnabled: row.coordinator_enabled === true || row.trigger === 'proactive_pulse',
    coordinatorWakeAt:
      typeof row.coordinator_wake_at === 'string' ? row.coordinator_wake_at : '',
    roleName,
    updatedAt: typeof row.updated_at === 'string' ? row.updated_at : '',
    windows,
  }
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
  const [bpRes, packsRes] = await Promise.all([
    fetch(apiUrl('/api/capabilities/blueprints'), { headers: jsonHeaders }),
    fetch(apiUrl('/api/capabilities/packs'), { headers: jsonHeaders }),
  ])
  const bpBody = bpRes.ok ? ((await bpRes.json()) as Row) : {}
  const packsBody = packsRes.ok ? ((await packsRes.json()) as Row) : {}
  const rawBlueprints = Array.isArray(bpBody.blueprints) ? bpBody.blueprints : []
  const rawPacks = Array.isArray(packsBody.packs) ? packsBody.packs : []

  const presets: EmpowermentPresetOption[] = rawBlueprints
    .filter((item): item is Row => Boolean(item && typeof item === 'object'))
    .map((item) => ({
      id: typeof item.id === 'string' ? item.id : '',
      label: typeof item.name === 'string' && item.name ? item.name : String(item.id ?? ''),
      summary: typeof item.description === 'string' ? item.description : '',
      persona: typeof item.persona === 'string' ? item.persona : 'pragmatic_owner',
      workflow: typeof item.workflow === 'string' ? item.workflow : 'default',
      skill_packs: asStringList(item.capability_packs),
      trigger: typeof item.trigger === 'string' ? item.trigger : 'event_only',
      default_tags: asStringList(item.extra_skills),
    }))
    .filter((item) => Boolean(item.id))

  const skillPacks: EmpowermentAxisOption[] = rawPacks
    .filter((item): item is Row => Boolean(item && typeof item === 'object'))
    .map((item) => ({
      id: typeof item.id === 'string' ? item.id : '',
      label: typeof item.name === 'string' && item.name ? item.name : String(item.id ?? ''),
      summary: typeof item.description === 'string' ? item.description : '',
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
      skill_packs: skillPacks,
      trigger: [
        { id: 'event_only', label: '事件触发 (EventOnly)', summary: '仅在对话、协作或定时闹钟触发时唤醒' },
        { id: 'condition_probe', label: '条件探针 (ConditionProbe)', summary: '0-Token 巡检达标阈值后才唤醒' },
        { id: 'proactive_pulse', label: '主动脉冲 (ProactivePulse)', summary: '按周期主动思考巡检与跟进' },
      ],
    },
  }
}

export type EmpowerPayload = {
  preset?: string
  category?: string
  persona?: string
  workflow?: string
  skill_packs?: string[]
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
      capability_packs: payload.empowerment.skill_packs ?? [],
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
  const response = await fetch(apiUrl('/api/agent'), { headers: jsonHeaders })
  if (!response.ok) throw new Error(await readError(response, '名单没有读到'))
  const body: unknown = await response.json()
  const rawList = Array.isArray(body)
    ? body
    : body && typeof body === 'object' && Array.isArray((body as Row).agents)
      ? ((body as Row).agents as unknown[])
      : null
  if (!rawList) throw new Error('名单没有读到')
  return rawList.map(asAgent).filter((item): item is Agent => item !== null)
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
    if (role === 'user') {
      entries.push({
        id: seq,
        kind: 'user',
        text: content,
        at,
        detail: '',
        stop: '',
        deviceId: '',
        deviceName: '',
        deviceKind: '',
      })
    } else if (role === 'assistant') {
      if (content.trim()) {
        entries.push({
          id: seq,
          kind: 'assistant',
          text: content,
          at,
          detail: typeof row.thinking === 'string' ? row.thinking : '',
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
  const apiModels: ApiModelMeta[] = Array.isArray(body.api_models)
    ? body.api_models.flatMap((item) => {
        if (!item || typeof item !== 'object') return []
        const row = item as Row
        const id = typeof row.id === 'string' ? row.id : ''
        if (!id) return []
        return [
          {
            id,
            providerId: typeof row.provider_id === 'string' ? row.provider_id : '',
            upstreamModel: typeof row.upstream_model === 'string' ? row.upstream_model : id,
            protocol: parseLlmProtocol(row.protocol),
            contextTokens: typeof row.context_tokens === 'number' ? row.context_tokens : 0,
            vendor: typeof row.vendor === 'string' ? row.vendor : '',
          },
        ]
      })
    : []
  let apiProviders: ApiProviderGroup[] = []
  if (Array.isArray(body.api_providers)) {
    apiProviders = body.api_providers.flatMap((item) => {
      if (!item || typeof item !== 'object') return []
      const row = item as Row
      const id = typeof row.id === 'string' ? row.id.trim() : ''
      if (!id) return []
      const name = typeof row.name === 'string' && row.name.trim() ? row.name.trim() : id
      const vendor = typeof row.vendor === 'string' ? row.vendor : ''
      const groupModels = Array.isArray(row.models)
        ? row.models.filter((m): m is string => typeof m === 'string' && m.length > 0)
        : []
      if (groupModels.length === 0) return []
      return [{ id, name, vendor, models: groupModels }]
    })
  }
  if (apiProviders.length === 0 && models.length > 0) {
    apiProviders = [{ id: 'default', name: '默认', models }]
  }
  const acpAgents = Array.isArray(body.acp_agents)
    ? body.acp_agents
        .map(asAcpAgentOption)
        .filter((item): item is AcpAgentOption => item !== null)
    : []
  return { defaultModel, models, apiModels, apiProviders, acpAgents }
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

export async function getMoraLinkStatus(): Promise<MoraLinkStatus | null> {
  try {
    const response = await fetch(apiUrl('/api/moralink/status'), {
      headers: jsonHeaders,
      cache: 'no-store',
    })
    if (!response.ok) return null
    return (await response.json()) as MoraLinkStatus
  } catch {
    return null
  }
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

export async function listLlmProviders(): Promise<LlmProviderView[]> {
  const response = await fetch(apiUrl('/api/llm/providers'), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '模型渠道列表没有读到'))
  const body = (await response.json()) as Row
  const list = Array.isArray(body.providers) ? body.providers : []
  return list.flatMap((item) => {
    if (!item || typeof item !== 'object') return []
    const row = item as Row
    const id = typeof row.id === 'string' ? row.id : ''
    if (!id) return []
    return [
      {
        id,
        vendor: typeof row.vendor === 'string' ? row.vendor : '',
        baseUrl: typeof row.base_url === 'string' ? row.base_url : '',
        hasApiKey: row.has_api_key === true,
        defaultProtocol: parseLlmProtocol(row.default_protocol),
        enabled: row.enabled !== false,
      },
    ]
  })
}

export async function upsertLlmProvider(input: LlmProviderInput): Promise<LlmProviderView> {
  const response = await fetch(apiUrl('/api/llm/providers'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) throw new Error(await readError(response, '保存渠道失败'))
  const body = (await response.json()) as Row
  const row = (body.provider ?? body) as Row
  return {
    id: typeof row.id === 'string' ? row.id : input.id,
    vendor: typeof row.vendor === 'string' ? row.vendor : input.vendor,
    baseUrl: typeof row.base_url === 'string' ? row.base_url : input.base_url,
    hasApiKey: row.has_api_key === true,
    defaultProtocol: parseLlmProtocol(row.default_protocol),
    enabled: row.enabled !== false,
  }
}

export async function deleteLlmProvider(id: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/llm/providers/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok && response.status !== 404) {
    throw new Error(await readError(response, '删除渠道失败'))
  }
}

export async function scanLlmProviders(): Promise<{ discoveredCount: number; modelIds: string[] }> {
  const response = await fetch(apiUrl('/api/llm/providers/scan'), {
    method: 'POST',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '扫描模型失败'))
  const body = (await response.json()) as Row
  const modelIds = Array.isArray(body.model_ids)
    ? body.model_ids.filter((m): m is string => typeof m === 'string')
    : []
  return {
    discoveredCount:
      typeof body.discovered_count === 'number' ? body.discovered_count : modelIds.length,
    modelIds,
  }
}

export async function probeLlmProvider(input: LlmProviderProbeInput): Promise<LlmProviderScanReport> {
  const response = await fetch(apiUrl('/api/llm/providers/probe'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) throw new Error(await readError(response, '扫描渠道模型失败'))
  const body = (await response.json()) as Row
  const modelIds = Array.isArray(body.model_ids)
    ? body.model_ids.filter((m): m is string => typeof m === 'string')
    : []
  return {
    ok: body.ok === true,
    url: typeof body.url === 'string' ? body.url : '',
    statusCode: typeof body.status_code === 'number' ? body.status_code : null,
    latencyMs: typeof body.latency_ms === 'number' ? body.latency_ms : 0,
    discoveredCount:
      typeof body.discovered_count === 'number' ? body.discovered_count : modelIds.length,
    modelIds,
    error: typeof body.error === 'string' ? body.error : '',
  }
}

export async function testLlmProvider(
  input: LlmProviderProbeInput & { model?: string },
): Promise<LlmProviderTestReport> {
  const response = await fetch(apiUrl('/api/llm/providers/test'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) throw new Error(await readError(response, '测试渠道失败'))
  const body = (await response.json()) as Row
  const discoveredModels = Array.isArray(body.discovered_models)
    ? body.discovered_models.filter((m): m is string => typeof m === 'string')
    : []
  return {
    ok: body.ok === true,
    protocol: parseLlmProtocol(body.protocol),
    endpointUrl: typeof body.endpoint_url === 'string' ? body.endpoint_url : '',
    model: typeof body.model === 'string' ? body.model : '',
    statusCode: typeof body.status_code === 'number' ? body.status_code : null,
    latencyMs: typeof body.latency_ms === 'number' ? body.latency_ms : 0,
    replyPreview: typeof body.reply_preview === 'string' ? body.reply_preview : '',
    discoveredModels,
    error: typeof body.error === 'string' ? body.error : '',
  }
}

export async function listLlmModels(): Promise<{ defaultModel: string; models: LlmModelConfig[] }> {
  const response = await fetch(apiUrl('/api/llm/models'), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '模型路由没有读到'))
  const body = (await response.json()) as Row
  const raw = Array.isArray(body.models) ? body.models : []
  const models: LlmModelConfig[] = raw.flatMap((item) => {
    if (!item || typeof item !== 'object') return []
    const row = item as Row
    const id = typeof row.id === 'string' ? row.id : ''
    if (!id) return []
    return [
      {
        id,
        providerId: typeof row.provider_id === 'string' ? row.provider_id : '',
        upstreamModel: typeof row.upstream_model === 'string' ? row.upstream_model : id,
        protocol: parseLlmProtocol(row.protocol),
        endpointPath: typeof row.endpoint_path === 'string' ? row.endpoint_path : '',
        contextTokens: typeof row.context_tokens === 'number' ? row.context_tokens : 128000,
        enabled: row.enabled !== false,
      },
    ]
  })
  return {
    defaultModel: typeof body.default_model === 'string' ? body.default_model : '',
    models,
  }
}

export async function upsertLlmModel(input: {
  id: string
  provider_id: string
  upstream_model: string
  protocol: LlmProtocol
  endpoint_path?: string
  context_tokens: number
  enabled: boolean
}): Promise<void> {
  const response = await fetch(apiUrl('/api/llm/models'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      ...input,
      endpoint_path: input.endpoint_path?.trim() ? input.endpoint_path.trim() : null,
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '保存模型路由失败'))
}

export async function deleteLlmModel(id: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/llm/models/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok && response.status !== 404) {
    throw new Error(await readError(response, '删除模型路由失败'))
  }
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
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/sessions`), {
    method: 'POST',
    headers: { accept: 'application/json', 'content-type': 'application/json' },
    body: JSON.stringify({
      title,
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

function extractUploadedImagePaths(message: string): string[] {
  const paths: string[] = []
  const pattern = /!\[[^\]]*]\(\/api\/files\/download\?path=([^)\s]+)\)/g
  for (const match of message.matchAll(pattern)) {
    const raw = match[1]
    if (!raw) continue
    try {
      const decoded = decodeURIComponent(raw)
      if (decoded && !paths.includes(decoded)) paths.push(decoded)
    } catch {
      // ignore malformed URI sequence
    }
  }
  return paths
}

export async function sendChat(
  agent: string,
  message: string,
  session: string,
  onEvent: (event: RunEvent) => void,
  signal?: AbortSignal,
  interrupt = false,
  steer = false,
) {
  const sessionId = normalizeSessionForNext(agent, session)
  const attachmentPaths = extractUploadedImagePaths(message)
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/chat`), {
    method: 'POST',
    headers: {
      accept: 'text/event-stream',
      'content-type': 'application/json',
      'x-astmora-device': deviceId(),
    },
    body: JSON.stringify({
      message,
      session_id: sessionId,
      interrupt,
      ...(steer ? { steer: true } : {}),
      ...(attachmentPaths.length > 0 ? { attachment_paths: attachmentPaths } : {}),
    }),
    signal,
  })
  if (!response.ok || !response.body) {
    throw new Error(await readError(response, '没有发出去'))
  }
  const reader = response.body.getReader()
  const decoder = new TextDecoder()
  let pending = ''
  while (true) {
    const { value, done } = await reader.read()
    if (done) break
    pending += decoder.decode(value, { stream: true })
    const frames = pending.split('\n\n')
    pending = frames.pop() ?? ''
    for (const frame of frames) {
      const line = frame.split('\n').find((item) => item.startsWith('data:'))
      if (!line) continue
      const payload = line.slice(5).trim()
      if (!payload || payload === '[DONE]') continue
      const parsed = JSON.parse(payload) as Row
      const mapped = mapSseRunEvent(parsed)
      if (mapped) onEvent(mapped)
    }
  }
}

const CHAT_UPLOAD_DIR = 'projects/astmora'
const IMAGE_BYTES = 8 * 1024 * 1024
const SERVER_FILE_BYTES = 20 * 1024 * 1024

export type UploadedChatFile = {
  name: string
  path: string
  url: string
  mime: string
}

/** Local guard before the 20 MB server limit. Images stay at the 8 MB chat cap. */
export function attachmentLimitMessage(file: File) {
  if (file.type.startsWith('image/') && file.size > IMAGE_BYTES) return '图片超过 8 MB'
  if (file.size > SERVER_FILE_BYTES) return '一次最多 20 MB'
  return ''
}

export function composeAttachmentMessage(text: string, files: UploadedChatFile[]) {
  const lines: string[] = []
  const body = text.trim()
  if (body) lines.push(body)
  for (const file of files) {
    const label = file.name.trim().replace(/[\r\n"]/g, '_') || '附件'
    const ref = file.url || file.path
    lines.push(ref ? `附件 ${label} ${ref}` : `附件 ${label}`)
    if (file.mime.startsWith('image/') && file.url) {
      const alt = label.replace(/[[\]]/g, '') || '图片'
      lines.push(`![${alt}](${file.url})`)
    }
  }
  return lines.join('\n').trim()
}

function displayToolName(raw: string): string {
  const trimmed = raw.trim() || 'tool'
  return trimmed.startsWith('mcp__astmora-core__')
    ? trimmed.slice('mcp__astmora-core__'.length) || trimmed
    : trimmed
}

function compactToolArgSummary(args: unknown): string {
  if (!args || typeof args !== 'object') return ''
  if (!Array.isArray(args)) {
    const obj = args as Record<string, unknown>
    for (const key of ['command', 'path', 'file_path', 'pattern', 'action', 'goal', 'query', 'url']) {
      const val = obj[key]
      if (typeof val === 'string') {
        const compact = val.replace(/\s+/g, ' ').trim()
        if (compact) return compact.slice(0, 120)
      }
    }
    if (Object.keys(obj).length === 0) return ''
  }
  const raw = JSON.stringify(args)
  if (!raw || raw === '{}' || raw === '[]') return ''
  return raw.slice(0, 120)
}

export function imageExtensionForMime(mime?: string): string {
  const clean = (mime ?? '').split(';')[0].trim().toLowerCase()
  switch (clean) {
    case 'image/png':
      return 'png'
    case 'image/jpeg':
    case 'image/jpg':
      return 'jpg'
    case 'image/webp':
      return 'webp'
    case 'image/gif':
      return 'gif'
    case 'image/bmp':
      return 'bmp'
    case 'image/svg+xml':
      return 'svg'
    default:
      if (clean.startsWith('image/')) {
        const sub = clean.slice('image/'.length).replace(/[^a-z0-9]/g, '')
        if (sub) return sub
      }
      return ''
  }
}

function safeUploadFileName(value: string, mime?: string) {
  const raw = value.trim().replaceAll('\\', '/').split('/').pop() ?? ''
  const cleaned = raw
    .replace(/[\u0000-\u001f/\\:"]/g, '')
    .replace(/\s+/g, '_')
    .replace(/^_+|_+$/g, '')
  const fallbackExt = imageExtensionForMime(mime) || 'bin'
  const base = cleaned || `attachment-${Date.now()}.${fallbackExt}`
  const dot = base.lastIndexOf('.')
  const stem = (dot <= 0 ? base : base.slice(0, dot)).slice(0, 120)
  const rawExt = dot <= 0 || dot === base.length - 1 ? '' : base.slice(dot + 1, dot + 21)
  const extension = rawExt || imageExtensionForMime(mime)
  const suffix = extension ? `.${extension}` : ''
  const id = randomUuid().replaceAll('-', '').slice(0, 8)
  return `${Date.now()}-${id}-${stem}${suffix}`
}

export async function uploadChatFile(file: File): Promise<UploadedChatFile> {
  const stored = safeUploadFileName(file.name, file.type)
  const key = randomUuid()
  const response = await fetch(
    apiUrl(
      `/api/files/upload?path=${encodeURIComponent(CHAT_UPLOAD_DIR)}&name=${encodeURIComponent(stored)}&idempotency_key=${encodeURIComponent(key)}`,
    ),
    {
      method: 'POST',
      headers: { 'content-type': 'application/octet-stream', accept: 'application/json' },
      body: file,
    },
  )
  if (!response.ok) {
    const detail = await readError(response, '附件没有传上去')
    if (response.status === 413 || detail.includes('file_too_large')) throw new Error('一次最多 20 MB')
    throw new Error(detail || '附件没有传上去')
  }
  const body = (await response.json()) as { entry?: { path?: unknown; size?: unknown } }
  const storedPath = typeof body.entry?.path === 'string' ? body.entry.path : ''
  if (!storedPath) throw new Error('附件没有传上去')
  return {
    name: file.name.trim() || stored,
    path: storedPath,
    url: apiUrl(`/api/files/download?path=${encodeURIComponent(storedPath)}`),
    mime: file.type || 'application/octet-stream',
  }
}

export async function stopChat(agent: string, session: string) {
  const sessionId = normalizeSessionForNext(agent, session)
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/stop`), {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ session_id: sessionId }),
  })
  if (!response.ok) throw new Error(await readError(response, '没有停下来'))
}

export type SteerResult = {
  ok: boolean
  queued: boolean
  queueLen: number
}

export async function steerChat(
  agent: string,
  message: string,
  session: string,
): Promise<SteerResult> {
  const sessionId = normalizeSessionForNext(agent, session)
  const attachmentPaths = extractUploadedImagePaths(message)
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/steer`), {
    method: 'POST',
    headers: {
      ...jsonHeaders,
      'content-type': 'application/json',
      'x-astmora-device': deviceId(),
    },
    body: JSON.stringify({
      message,
      session_id: sessionId,
      ...(attachmentPaths.length > 0 ? { attachment_paths: attachmentPaths } : {}),
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '插队纠偏没有发出去'))
  const body = (await response.json()) as Row
  const queueLen = typeof body.queue_len === 'number' ? body.queue_len : 0
  return {
    ok: body.ok !== false,
    queued: body.queued === true || queueLen > 0,
    queueLen,
  }
}

/** The sockets that carry the run frames of this page. */
const liveSockets = new Set<WebSocket>()

export function closeAllLiveSockets() {
  const sockets = Array.from(liveSockets)
  liveSockets.clear()
  for (const socket of sockets) {
    try {
      if (socket.readyState === WebSocket.CONNECTING) {
        socket.onopen = () => socket.close()
      } else if (
        socket.readyState === WebSocket.OPEN ||
        socket.readyState === WebSocket.CLOSING
      ) {
        socket.close()
      }
    } catch {
      // ignore socket shutdown errors
    }
  }
}

/**
 * Ask the server for the copy it keeps of the run that is running now. The
 * thinking of a turn lives in that copy, so a page that reloads mid-turn gets
 * the part it missed back instead of an empty thinking block.
 */
export function requestRunReplay(agentId: string, session: string) {
  if (!agentId || !session) return
  const text = replayRequest(agentId, session)
  for (const socket of liveSockets) {
    if (socket.readyState === WebSocket.OPEN) socket.send(text)
  }
}

function replayRequest(agentId: string, session: string) {
  return JSON.stringify({
    type: 'session',
    message: {
      type: 'replay_run_request',
      requestId: `replay-${agentId}-${Date.now()}`,
      agentId,
      session,
    },
  })
}

export type ChoiceOption = {
  id: string
  label: string
  desc?: string
  recommended?: boolean
}

export type ChoiceCard = {
  id: string
  agent_id: string
  agent_name?: string
  session_id: string
  title: string
  prompt?: string
  mode: 'single' | 'multi'
  options: ChoiceOption[]
  allow_custom: boolean
  delivery: 'auto' | 'chat' | 'overlay'
  status: 'pending' | 'answered' | 'cancelled'
  selected_ids?: string[]
  selected_labels?: string[]
  custom_text?: string
  created_at: string
  answered_at?: string
}

export async function listChoices(params?: {
  agent?: string
  session?: string
  pending?: boolean
}): Promise<{ items: ChoiceCard[]; pending_count: number }> {
  const qs = new URLSearchParams()
  if (params?.agent) qs.set('agent', params.agent)
  if (params?.session) qs.set('session', params.session)
  if (params?.pending) qs.set('pending', 'true')
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const response = await fetch(apiUrl(`/api/choices${suffix}`), { headers: jsonHeaders })
  if (!response.ok) return { items: [], pending_count: 0 }
  return (await response.json()) as { items: ChoiceCard[]; pending_count: number }
}

export async function answerChoice(
  id: string,
  payload: { selected_ids: string[]; custom_text?: string },
): Promise<ChoiceCard> {
  const response = await fetch(apiUrl(`/api/choices/${encodeURIComponent(id)}/answer`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!response.ok) throw new Error(await readError(response, '提交选择失败'))
  return (await response.json()) as ChoiceCard
}

export async function cancelChoice(id: string): Promise<ChoiceCard> {
  const response = await fetch(apiUrl(`/api/choices/${encodeURIComponent(id)}/cancel`), {
    method: 'POST',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '关闭卡片失败'))
  return (await response.json()) as ChoiceCard
}

export type SecurityPermissionMode = 'read_only' | 'workspace_write' | 'danger_full_access'

export type SecurityPolicy = {
  mode: SecurityPermissionMode
  extra_writable_roots: string[]
  protect_runtime_data: boolean
  protect_sensitive_paths: boolean
  enable_os_sandbox: boolean
  allow_interactive_approvals: boolean
  approval_timeout_secs: number
  allow_approval_keys?: string[]
  deny_rules?: string[]
}

export type ProjectHookRule = {
  id: string
  event: 'pre_tool_use' | 'post_tool_use' | 'turn_complete'
  tools?: string[]
  path_globs?: string[]
  command: string
  timeout_secs: number
  blocking?: boolean
  only_on_ok?: boolean
  description?: string
}

export type SecurityPolicySnapshot = {
  policy: SecurityPolicy
  sandbox: SandboxStatus
  project_policy_path?: string
  loaded_files?: string[]
  hooks?: ProjectHookRule[]
  warnings?: string[]
}

export type SandboxStatus = {
  backend: string
  abi_version?: number
  enforced: boolean
  note?: string
}

export type SecurityApprovalDecision =
  | 'allow_once'
  | 'allow_session'
  | 'allow_project'
  | 'downgrade'
  | 'deny'

export type SecurityApprovalRequest = {
  id: string
  agent_id: string
  session_id: string
  tool_name: string
  risk: 'low' | 'medium' | 'high' | 'critical'
  reason: string
  summary: string
  approval_key: string
  created_at: string
  source?: string
  category?: string
  title?: string
  flow?: string
  stage_index?: number
  stage_total?: number
  stage_label?: string
  details?: Record<string, unknown> | null
  allowed_decisions?: SecurityApprovalDecision[]
  downgrade_label?: string
}

export type ReviewTicket = {
  id: string
  agent_id: string
  session_id: string
  tool_name: string
  source: string
  category: string
  flow: string
  risk: string
  title: string
  summary: string
  reason: string
  approval_key: string
  stage_index: number
  stage_total: number
  stage_label: string
  details: Record<string, unknown> | null
  allowed_decisions: SecurityApprovalDecision[]
  stages_history: Array<Record<string, unknown>>
  status: string
  final_decision?: string | null
  decision_reason?: string | null
  created_at: string
  updated_at: string
  resolved_at?: string | null
}

export async function getSecurityPolicy(): Promise<SecurityPolicySnapshot | null> {
  const response = await fetch(apiUrl('/api/security/policy'), { headers: jsonHeaders })
  if (!response.ok) return null
  return (await response.json()) as SecurityPolicySnapshot
}

export async function reloadSecurityPolicy(): Promise<SecurityPolicySnapshot> {
  const response = await fetch(apiUrl('/api/security/policy/reload'), {
    method: 'POST',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '重载项目安全策略失败'))
  return (await response.json()) as SecurityPolicySnapshot
}

export async function updateSecurityPolicy(payload: {
  mode?: SecurityPermissionMode
  allow_interactive_approvals?: boolean
  enable_os_sandbox?: boolean
  allow_approval_keys?: string[]
  deny_rules?: string[]
}): Promise<SecurityPolicySnapshot> {
  const response = await fetch(apiUrl('/api/security/policy'), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!response.ok) throw new Error(await readError(response, '更新安全策略失败'))
  return (await response.json()) as SecurityPolicySnapshot
}

export async function listPendingApprovals(params?: {
  agent?: string
  session?: string
}): Promise<{ items: SecurityApprovalRequest[]; pending_count: number }> {
  const qs = new URLSearchParams()
  if (params?.agent) qs.set('agent', params.agent)
  if (params?.session) qs.set('session', params.session)
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const response = await fetch(apiUrl(`/api/security/approvals${suffix}`), { headers: jsonHeaders })
  if (!response.ok) return { items: [], pending_count: 0 }
  return (await response.json()) as { items: SecurityApprovalRequest[]; pending_count: number }
}

export async function resolveSecurityApproval(
  id: string,
  decision: SecurityApprovalDecision,
  reason?: string,
): Promise<{ ok: boolean; approval_id: string; delivered: boolean }> {
  const response = await fetch(apiUrl(`/api/security/approvals/${encodeURIComponent(id)}/resolve`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ decision, reason }),
  })
  if (!response.ok) throw new Error(await readError(response, '提交审批决策失败'))
  return (await response.json()) as { ok: boolean; approval_id: string; delivered: boolean }
}

export async function listReviewTickets(params?: {
  agent?: string
  status?: string
  limit?: number
}): Promise<{ ok: boolean; items: ReviewTicket[]; count: number }> {
  const qs = new URLSearchParams()
  if (params?.agent) qs.set('agent', params.agent)
  if (params?.status) qs.set('status', params.status)
  if (params?.limit) qs.set('limit', String(params.limit))
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const response = await fetch(apiUrl(`/api/security/reviews${suffix}`), { headers: jsonHeaders })
  if (!response.ok) return { ok: false, items: [], count: 0 }
  return (await response.json()) as { ok: boolean; items: ReviewTicket[]; count: number }
}

export type AttentionItem = {
  id: string
  title: string
  detail?: string
  dag_id?: string
  dag_node_id?: string
  started_at: string
  switched_at?: string
}

export type WindowAttentionView = {
  agent_id: string
  agent_name: string
  session_id: string
  session_kind: 'main' | 'fork' | 'background' | string
  running: boolean
  goal?: string
  current_focus?: AttentionItem | null
  deferred_stack: AttentionItem[]
  updated_at: string
}

export type DagStatus = 'active' | 'archived'
export type DagNodeStatus = 'pending' | 'ready' | 'running' | 'completed' | 'failed' | 'cancelled'

export type DagNode = {
  dag_id: string
  id: string
  title: string
  detail?: string
  depends_on: string[]
  status: DagNodeStatus
  window_agent_id?: string
  window_session_id?: string
  started_at?: string
  finished_at?: string
  result_summary?: string
  created_at: string
  updated_at: string
}

export type BoardDag = {
  id: string
  title: string
  detail?: string
  owner_agent_id: string
  session_id: string
  status: DagStatus
  nodes: DagNode[]
  created_at: string
  started_at?: string
  finished_at?: string
  archived_at?: string
  updated_at: string
}

export type BoardScheduleItem = {
  id: string
  agent_id: string
  content: string
  cron?: string
  next_fire_at: string
}

export type BoardCounts = {
  busy_windows: number
  suspended_total: number
  active_dags: number
  archived_dags: number
  running_nodes: number
  upcoming_schedules: number
}

export type BoardSnapshot = {
  windows: WindowAttentionView[]
  active_dags: BoardDag[]
  archived_dags: BoardDag[]
  schedules: BoardScheduleItem[]
  counts: BoardCounts
  generated_at: string
}

export async function getBoardSnapshot(params?: { agent?: string }): Promise<BoardSnapshot> {
  const qs = new URLSearchParams()
  if (params?.agent) qs.set('agent', params.agent)
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const response = await fetch(apiUrl(`/api/board${suffix}`), { headers: jsonHeaders })
  if (!response.ok) throw new Error(await readError(response, '读取看板失败'))
  return (await response.json()) as BoardSnapshot
}

export async function mutateWindowAttention(payload: {
  agent_id?: string
  session_id?: string
  action: 'focus' | 'switch' | 'complete' | 'clear_all'
  title?: string
  detail?: string
  dag_id?: string
  dag_node_id?: string
  summary?: string
}): Promise<{ ok: boolean; action: string; attention: unknown; resumed_next?: AttentionItem | null }> {
  const response = await fetch(apiUrl('/api/board/attention'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!response.ok) throw new Error(await readError(response, '更新窗口注意力失败'))
  return (await response.json()) as {
    ok: boolean
    action: string
    attention: unknown
    resumed_next?: AttentionItem | null
  }
}

export async function createBoardDag(payload: {
  id?: string
  title: string
  detail?: string
  owner_agent_id?: string
  session_id?: string
  nodes: Array<{ id?: string; title: string; detail?: string; depends_on?: string[] }>
}): Promise<{ ok: boolean; dag: BoardDag }> {
  const response = await fetch(apiUrl('/api/board/dags'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!response.ok) throw new Error(await readError(response, '创建 DAG 失败'))
  return (await response.json()) as { ok: boolean; dag: BoardDag }
}

export async function startBoardDagNode(
  dagId: string,
  nodeId: string,
  payload?: { window_agent_id?: string; window_session_id?: string },
): Promise<{ ok: boolean; dag: BoardDag; node: DagNode }> {
  const response = await fetch(
    apiUrl(`/api/board/dags/${encodeURIComponent(dagId)}/nodes/${encodeURIComponent(nodeId)}/start`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify(payload ?? {}),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '启动 DAG 节点失败'))
  return (await response.json()) as { ok: boolean; dag: BoardDag; node: DagNode }
}

export async function completeBoardDagNode(
  dagId: string,
  nodeId: string,
  payload?: { status?: DagNodeStatus; failed?: boolean; result_summary?: string },
): Promise<{
  ok: boolean
  dag: BoardDag
  node: DagNode
  unlocked_node_ids: string[]
  dag_auto_archived: boolean
}> {
  const response = await fetch(
    apiUrl(`/api/board/dags/${encodeURIComponent(dagId)}/nodes/${encodeURIComponent(nodeId)}/complete`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify(payload ?? {}),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '结束 DAG 节点失败'))
  return (await response.json()) as {
    ok: boolean
    dag: BoardDag
    node: DagNode
    unlocked_node_ids: string[]
    dag_auto_archived: boolean
  }
}

export async function archiveBoardDag(dagId: string): Promise<{ ok: boolean; dag: BoardDag }> {
  const response = await fetch(apiUrl(`/api/board/dags/${encodeURIComponent(dagId)}/archive`), {
    method: 'POST',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '归档 DAG 失败'))
  return (await response.json()) as { ok: boolean; dag: BoardDag }
}

export async function deleteBoardDag(dagId: string): Promise<{ ok: boolean; deleted: boolean }> {
  const response = await fetch(apiUrl(`/api/board/dags/${encodeURIComponent(dagId)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '删除 DAG 失败'))
  return (await response.json()) as { ok: boolean; deleted: boolean }
}

export type BrowserOpenEvent = {
  agentId: string
  sessionId: string
  url: string
  displayUrl: string
  title: string
}

export type GroupSignalEvent = {
  event: string
  groupId: string
  seq?: number
  agentId?: string
  agentName?: string
  typing?: boolean
  error?: string
  groupName?: string
  senderName?: string
  preview?: string
  mentionedMe?: boolean
  muted?: boolean
  selfSent?: boolean
  routing?: DecisionRouting
}

export type DecisionRouting = {
  mode: 'focused' | 'unfocused_fallback' | 'broadcast_fallback'
  focused_device_id?: string | null
  popup_device_ids: string[]
  notify_device_ids: string[]
  should_popup: boolean
  should_notify: boolean
}

export type DecisionPushDetail = {
  kind: 'approval' | 'choice' | 'credential'
  action: 'created' | 'resolved'
  id: string
  agentId: string
  sessionId: string
  title: string
  summary: string
  risk?: string
  routing?: DecisionRouting
}

function parseDecisionRouting(raw: unknown): DecisionRouting | undefined {
  if (!raw || typeof raw !== 'object') return undefined
  const obj = raw as Record<string, unknown>
  const rawMode = obj.mode
  const mode: DecisionRouting['mode'] =
    rawMode === 'focused' || rawMode === 'unfocused_fallback' || rawMode === 'broadcast_fallback'
      ? rawMode
      : 'broadcast_fallback'
  const toStrArray = (v: unknown): string[] =>
    Array.isArray(v) ? v.filter((item): item is string => typeof item === 'string') : []
  return {
    mode,
    focused_device_id: typeof obj.focused_device_id === 'string' ? obj.focused_device_id : null,
    popup_device_ids: toStrArray(obj.popup_device_ids),
    notify_device_ids: toStrArray(obj.notify_device_ids),
    should_popup: obj.should_popup === true,
    should_notify: obj.should_notify === true,
  }
}

type WatchOptions = {
  /** Report window focus/visibility presence and emit global decision events (`astmora:decision-event`). */
  presence?: boolean
  /** The run this page shows, so the socket asks for it once it is open. */
  replay?: () => { agentId: string; session: string } | null
  /** Fired when the server signals broadcast lag (`resync`) or after a socket reconnects. */
  onResync?: () => void
  /** Fired when service notifications change on the server. */
  onServiceNotices?: () => void
  /** Fired when an interactive user-choice card is created or answered. */
  onChoice?: () => void
  /** Fired when a security tool-approval request is created or resolved. */
  onApproval?: () => void
  /** Fired when an agent requests the user to fill in a missing external credential. */
  onCredentialRequest?: () => void
  /** Fired when the unified Window Attention / DAG / Schedule board changes. */
  onBoard?: () => void
  /** Fired when an Agent opens a URL or local HTML preview in the built-in Workbench Browser. */
  onBrowserOpen?: (ev: BrowserOpenEvent) => void
  /** Fired when a host-level E2EE group chat event (message/read/join_request/updated) arrives. */
  onGroup?: (ev: GroupSignalEvent) => void
}

function isResyncMessage(row: Record<string, unknown>): boolean {
  if (row.type !== 'session') return false
  const message = row.message
  if (!message || typeof message !== 'object') return false
  return (message as Record<string, unknown>).type === 'resync'
}

/**
 * Refresh when the socket is there. A failed first connection retries with
 * backoff, so a page that opened before the server was listening still
 * receives later runs. Run events arrive on the same socket.
 */
export function watchEvents(
  onFrame: (frame: RunFrame | null) => void,
  options: WatchOptions = {},
) {
  let socket: WebSocket | null = null
  let stopped = false
  let attempt = 0
  let timer = 0
  let hadConnected = false
  let lastPresenceKey = ''

  const syncPresence = () => {
    if (!options.presence || !socket || socket.readyState !== WebSocket.OPEN) return
    const focused = isWindowFocused()
    const visible = isWindowVisible()
    const key = `${focused}:${visible}`
    if (key === lastPresenceKey) return
    lastPresenceKey = key
    socket.send(
      JSON.stringify({
        type: 'presence',
        focused,
        visible,
        interactive: true,
      }),
    )
  }

  if (options.presence && typeof window !== 'undefined' && typeof document !== 'undefined') {
    window.addEventListener('focus', syncPresence)
    window.addEventListener('blur', syncPresence)
    document.addEventListener('visibilitychange', syncPresence)
  }

  const connect = () => {
    const next = new WebSocket(websocketUrl('/ws'))
    socket = next
    liveSockets.add(next)
    next.onopen = () => {
      const reconnected = hadConnected
      hadConnected = true
      attempt = 0
      const trackPresence = options.presence === true
      const focused = trackPresence && isWindowFocused()
      const visible = trackPresence && isWindowVisible()
      lastPresenceKey = trackPresence ? `${focused}:${visible}` : ''
      const profile = isTauriDesktop() ? getConnectionProfile() : null
      const activeClientId = profile?.deviceId?.trim() || deviceId()
      const activeName = profile?.deviceName?.trim() || suggestedDeviceName()
      next.send(
        JSON.stringify({
          type: 'hello',
          clientId: activeClientId,
          clientType: clientType(),
          ...(isTauriDesktop() ? { kind: 'desktop' } : {}),
          protocolVersion: 1,
          name: activeName,
          interactive: trackPresence,
          focused,
          visible,
        }),
      )
      // The run this page shows is asked for again, so the part of the turn
      // that came before the reload comes back with the rest of it.
      const target = options.replay?.()
      if (target && next.readyState === WebSocket.OPEN) {
        next.send(replayRequest(target.agentId, target.session))
      }
      if (reconnected) {
        options.onResync?.()
      }
    }
    next.onmessage = (event) => {
      let frame: RunFrame | null = null
      let resync = false
      let noticesChanged = false
      let choiceChanged = false
      let approvalChanged = false
      let credentialRequestChanged = false
      let decisionPush: DecisionPushDetail | null = null
      let boardChanged = false
      let browserOpen: BrowserOpenEvent | null = null
      let groupSignal: GroupSignalEvent | null = null
      try {
        const raw: unknown = JSON.parse(String(event.data))
        if (raw && typeof raw === 'object') {
          const row = raw as Record<string, unknown>
          if (isResyncMessage(row)) {
            resync = true
          } else if (row.type === 'service_notices') {
            noticesChanged = true
          } else if (row.type === 'choice') {
            choiceChanged = true
            const ch =
              row.choice && typeof row.choice === 'object'
                ? (row.choice as Record<string, unknown>)
                : undefined
            const action: 'created' | 'resolved' = row.event === 'created' ? 'created' : 'resolved'
            const id =
              (typeof row.id === 'string' && row.id.trim()) ||
              (typeof ch?.id === 'string' ? ch.id.trim() : '')
            if (id) {
              decisionPush = {
                kind: 'choice',
                action,
                id,
                agentId: typeof ch?.agent_id === 'string' ? ch.agent_id : '',
                sessionId: typeof ch?.session_id === 'string' ? ch.session_id : 'main',
                title:
                  typeof ch?.title === 'string' && ch.title.trim() ? ch.title.trim() : '待你选择',
                summary: typeof ch?.prompt === 'string' ? ch.prompt.trim() : '',
                routing: action === 'created' ? parseDecisionRouting(row.routing) : undefined,
              }
            }
          } else if (row.type === 'approval') {
            approvalChanged = true
            const ev =
              row.event && typeof row.event === 'object'
                ? (row.event as Record<string, unknown>)
                : undefined
            const evType = typeof ev?.type === 'string' ? ev.type : ''
            const action: 'created' | 'resolved' =
              evType === 'approval_resolved' ? 'resolved' : 'created'
            const id = typeof ev?.approval_id === 'string' ? ev.approval_id.trim() : ''
            const toolName = typeof ev?.tool_name === 'string' ? ev.tool_name.trim() : ''
            if (id) {
              const title =
                typeof ev?.title === 'string' && ev.title.trim()
                  ? ev.title.trim()
                  : toolName
                    ? `安全操作审批 · ${toolName}`
                    : '待你审批'
              const summary =
                (typeof ev?.summary === 'string' && ev.summary.trim()) ||
                (typeof ev?.reason === 'string' ? ev.reason.trim() : '') ||
                ''
              decisionPush = {
                kind: 'approval',
                action,
                id,
                agentId: typeof row.agent_id === 'string' ? row.agent_id : '',
                sessionId: typeof ev?.session_id === 'string' ? ev.session_id : 'main',
                title,
                summary,
                risk: typeof ev?.risk === 'string' ? ev.risk : undefined,
                routing: action === 'created' ? parseDecisionRouting(row.routing) : undefined,
              }
            }
          } else if (row.type === 'credential_request') {
            credentialRequestChanged = true
            const ev =
              row.event && typeof row.event === 'object'
                ? (row.event as Record<string, unknown>)
                : undefined
            const evType = typeof ev?.type === 'string' ? ev.type : ''
            const action: 'created' | 'resolved' =
              evType === 'credential_resolved' ? 'resolved' : 'created'
            const id = typeof ev?.request_id === 'string' ? ev.request_id.trim() : ''
            const rawName =
              (typeof ev?.name === 'string' && ev.name.trim()) ||
              (typeof ev?.credential_id === 'string' ? ev.credential_id.trim() : '') ||
              '外部凭证'
            if (id) {
              decisionPush = {
                kind: 'credential',
                action,
                id,
                agentId: typeof row.agent_id === 'string' ? row.agent_id : '',
                sessionId: typeof ev?.session_id === 'string' ? ev.session_id : 'main',
                title: `需要填写凭证 · ${rawName}`,
                summary: typeof ev?.reason === 'string' ? ev.reason.trim() : '',
                routing: action === 'created' ? parseDecisionRouting(row.routing) : undefined,
              }
            }
          } else if (row.type === 'board') {
            boardChanged = true
          } else if (row.type === 'group') {
            groupSignal = {
              event: typeof row.event === 'string' ? row.event : 'updated',
              groupId: typeof row.group_id === 'string' ? row.group_id : '',
              seq: typeof row.seq === 'number' ? row.seq : undefined,
              agentId: typeof row.agent_id === 'string' ? row.agent_id : undefined,
              agentName: typeof row.agent_name === 'string' ? row.agent_name : undefined,
              typing: typeof row.typing === 'boolean' ? row.typing : undefined,
              error: typeof row.error === 'string' ? row.error : undefined,
              groupName: typeof row.group_name === 'string' ? row.group_name : undefined,
              senderName: typeof row.sender_name === 'string' ? row.sender_name : undefined,
              preview: typeof row.preview === 'string' ? row.preview : undefined,
              mentionedMe: typeof row.mentioned_me === 'boolean' ? row.mentioned_me : undefined,
              muted: typeof row.muted === 'boolean' ? row.muted : undefined,
              selfSent: typeof row.self_sent === 'boolean' ? row.self_sent : undefined,
              routing: parseDecisionRouting(row.routing),
            }
          } else if (row.type === 'browser' && typeof row.url === 'string' && row.url.trim()) {
            browserOpen = {
              agentId: typeof row.agent_id === 'string' ? row.agent_id : '',
              sessionId: typeof row.session_id === 'string' ? row.session_id : '',
              url: row.url.trim(),
              displayUrl:
                typeof row.display_url === 'string' && row.display_url.trim()
                  ? row.display_url.trim()
                  : row.url.trim(),
              title: typeof row.title === 'string' ? row.title.trim() : '',
            }
          } else {
            frame = asRunFrame(row)
          }
        }
      } catch {
        frame = null
      }
      if (groupSignal) {
        if (options.presence && typeof window !== 'undefined') {
          window.dispatchEvent(
            new CustomEvent<GroupSignalEvent>('astmora:group-signal', {
              detail: groupSignal,
            }),
          )
        }
        options.onGroup?.(groupSignal)
        return
      }
      if (browserOpen) {
        options.onBrowserOpen?.(browserOpen)
        return
      }
      if (boardChanged) {
        options.onBoard?.()
        return
      }
      if (approvalChanged) {
        options.onApproval?.()
        options.onBoard?.()
        if (options.presence && decisionPush) {
          window.dispatchEvent(
            new CustomEvent<DecisionPushDetail>('astmora:decision-event', {
              detail: decisionPush,
            }),
          )
        }
        return
      }
      if (credentialRequestChanged) {
        options.onCredentialRequest?.()
        if (options.presence) {
          window.dispatchEvent(
            new CustomEvent<DecisionPushDetail | null>('astmora:credential-request', {
              detail: decisionPush,
            }),
          )
          if (decisionPush) {
            window.dispatchEvent(
              new CustomEvent<DecisionPushDetail>('astmora:decision-event', {
                detail: decisionPush,
              }),
            )
          }
        }
        return
      }
      if (choiceChanged) {
        options.onChoice?.()
        if (options.presence && decisionPush) {
          window.dispatchEvent(
            new CustomEvent<DecisionPushDetail>('astmora:decision-event', {
              detail: decisionPush,
            }),
          )
        }
        return
      }
      if (noticesChanged) {
        options.onServiceNotices?.()
        return
      }
      if (resync) {
        const target = options.replay?.()
        if (target && next.readyState === WebSocket.OPEN) {
          next.send(replayRequest(target.agentId, target.session))
        }
        options.onResync?.()
        return
      }
      onFrame(frame)
    }
    next.onclose = () => {
      liveSockets.delete(next)
      if (stopped) return
      attempt += 1
      const delay = Math.min(15000, 1000 * 2 ** Math.min(attempt - 1, 4))
      timer = window.setTimeout(connect, delay)
    }
  }
  connect()
  return () => {
    stopped = true
    window.clearTimeout(timer)
    if (options.presence && typeof window !== 'undefined' && typeof document !== 'undefined') {
      window.removeEventListener('focus', syncPresence)
      window.removeEventListener('blur', syncPresence)
      document.removeEventListener('visibilitychange', syncPresence)
    }
    if (!socket) return
    liveSockets.delete(socket)
    if (socket.readyState === WebSocket.CONNECTING) {
      socket.onopen = () => socket?.close()
      return
    }
    socket.close()
  }
}

export type WorkIssue = {
  id: number
  kind: string
  status: string
  title: string
  detail: string
  project: string
  source: string
  windowId: string
  handler: string
  note: string
  duplicateOf: number | null
  blockedBy: number | null
  createdAt: string
}

export type WorkIssueEvent = {
  id: number
  issueId: number
  actor: string
  verb: string
  fromStatus: string
  toStatus: string
  note: string
  relatedId: number | null
  createdAt: string
}

function asId(value: unknown): number | null {
  return typeof value === 'number' && Number.isInteger(value) && value > 0 ? value : null
}

function asWorkIssue(value: unknown): WorkIssue | null {
  if (!value || typeof value !== 'object') return null
  const row = value as Row
  const id = asId(row.id)
  if (!id) return null
  return {
    id,
    kind: typeof row.kind === 'string' ? row.kind : '',
    status: typeof row.status === 'string' ? row.status : '',
    title: typeof row.title === 'string' ? row.title : '',
    detail: typeof row.detail === 'string' ? row.detail : '',
    project: typeof row.project === 'string' ? row.project : '',
    source: typeof row.source === 'string' ? row.source : '',
    windowId: typeof row.window_id === 'string' ? row.window_id : '',
    handler: typeof row.handler === 'string' ? row.handler : '',
    note: typeof row.note === 'string' ? row.note : '',
    duplicateOf: asId(row.duplicate_of),
    blockedBy: asId(row.blocked_by),
    createdAt: typeof row.created_at === 'string' ? row.created_at : '',
  }
}

function asWorkIssueEvent(value: unknown): WorkIssueEvent | null {
  if (!value || typeof value !== 'object') return null
  const row = value as Row
  const id = asId(row.id)
  const issueId = asId(row.issue_id)
  if (!id || !issueId) return null
  return {
    id,
    issueId,
    actor: typeof row.actor === 'string' ? row.actor : '',
    verb: typeof row.verb === 'string' ? row.verb : '',
    fromStatus: typeof row.from_status === 'string' ? row.from_status : '',
    toStatus: typeof row.to_status === 'string' ? row.to_status : '',
    note: typeof row.note === 'string' ? row.note : '',
    relatedId: asId(row.related_id),
    createdAt: typeof row.created_at === 'string' ? row.created_at : '',
  }
}

async function readIssueError(response: Response, fallback: string) {
  const text = (await response.text()).trim()
  if (!text) return fallback
  try {
    const body = JSON.parse(text) as { error?: unknown }
    if (body.error === 'work_issues_unavailable') return '问题库没有数据库连接，这一页暂时列不出来。'
    if (typeof body.error === 'string' && body.error.trim()) return body.error
  } catch {
    return text
  }
  return text
}

export async function listWorkIssues(query: {
  status?: string
  kind?: string
  limit?: number
} = {}): Promise<WorkIssue[]> {
  const params = new URLSearchParams()
  if (query.kind) params.set('kind', query.kind)
  if (query.status) params.set('status', query.status)
  params.set('limit', String(query.limit ?? 100))
  const response = await fetch(apiUrl(`/api/work-issues?${params}`), { headers: jsonHeaders })
  if (response.status === 404) return []
  if (!response.ok) throw new Error(await readIssueError(response, '问题和优化没有读到'))
  const body: unknown = await response.json()
  if (!body || typeof body !== 'object') return []
  const items = (body as Row).items
  if (!Array.isArray(items)) return []
  return items.map(asWorkIssue).filter((item): item is WorkIssue => item !== null)
}

export async function fileWorkIssue(input: {
  kind: string
  title: string
  detail: string
  project: string
}): Promise<WorkIssue> {
  const response = await fetch(apiUrl('/api/work-issues'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) throw new Error(await readIssueError(response, '没有记下'))
  const item = asWorkIssue(await response.json())
  if (!item) throw new Error('没有记下')
  return item
}

export async function readWorkIssue(id: number): Promise<{ item: WorkIssue; events: WorkIssueEvent[] }> {
  const response = await fetch(apiUrl(`/api/work-issues/${id}`), { headers: jsonHeaders })
  if (!response.ok) throw new Error(await readIssueError(response, '这条没有读到'))
  const body: unknown = await response.json()
  if (!body || typeof body !== 'object') throw new Error('这条没有读到')
  const row = body as Row
  const item = asWorkIssue(row.item)
  if (!item) throw new Error('这条没有读到')
  const events = Array.isArray(row.events)
    ? row.events.map(asWorkIssueEvent).filter((event): event is WorkIssueEvent => event !== null)
    : []
  return { item, events }
}

export async function relateWorkIssue(
  id: number,
  action: 'duplicate' | 'block' | 'unblock',
  relatedId?: number,
): Promise<WorkIssue> {
  const response = await fetch(apiUrl(`/api/work-issues/${id}`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ action, related_id: relatedId ?? null }),
  })
  if (!response.ok) throw new Error(await readIssueError(response, '关系没有记下'))
  const item = asWorkIssue(await response.json())
  if (!item) throw new Error('关系没有记下')
  return item
}

export async function reviseWorkIssue(
  id: number,
  input: { title: string; detail: string; kind: string; project: string; handler: string },
): Promise<WorkIssue> {
  const response = await fetch(apiUrl(`/api/work-issues/${id}`), {
    method: 'PATCH',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) throw new Error(await readIssueError(response, '没有保存'))
  const item = asWorkIssue(await response.json())
  if (!item) throw new Error('没有保存')
  return item
}

export type CapabilityPackSummary = {
  id: string
  name: string
  version: string
  category: string
  tags: string[]
  description: string
  mainSkills: string[]
  forkSkills: string[]
  skillCount: number
  reserved: boolean
}

export type CapabilityPackSkill = {
  id: string
  name: string
  description: string
  body: string
  tools: string[]
}

export type CapabilityPackDetail = {
  id: string
  name: string
  version: string
  category: string
  tags: string[]
  description: string
  rootDir: string
  source: 'core' | 'app'
  mainSkills: string[]
  forkSkills: string[]
  requiredTools: string[]
  scripts: string[]
  promptMd: string
  qualityBarMd: string
  skills: CapabilityPackSkill[]
  reserved: boolean
}

export type CapabilityBlueprint = {
  id: string
  name: string
  category: string
  description: string
  persona: string
  workflow: string
  trigger: string
  capabilityPacks: string[]
}

export type McpServerSummary = {
  id: string
  name: string
  transport: string
  command: string
  url: string
  enabled: boolean
  capabilities: string[]
}

export type AgentSkills = {
  id: string
  name: string
  category: string
  grantedSkills: string[]
  mainSkills: string[]
}

export type CapabilityCatalog = {
  packs: CapabilityPackSummary[]
  blueprints: CapabilityBlueprint[]
  mcpServers: McpServerSummary[]
  agents: AgentSkills[]
}

const RESERVED_PACK_IDS = new Set(['session-compact'])

function asStringList(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : []
}

export async function listCapabilityCatalog(): Promise<CapabilityCatalog> {
  const [packsRes, blueprintsRes, mcpRes, agentsList] = await Promise.all([
    fetch(apiUrl('/api/capabilities/packs'), { headers: jsonHeaders, cache: 'no-store' }),
    fetch(apiUrl('/api/capabilities/blueprints'), { headers: jsonHeaders, cache: 'no-store' }),
    fetch(apiUrl('/api/capabilities/mcp'), { headers: jsonHeaders, cache: 'no-store' }),
    listAgents(),
  ])
  if (!packsRes.ok) throw new Error(await readIssueError(packsRes, '能力包列表没有读到'))
  const packsBody = (await packsRes.json()) as Row
  const rawPacks = Array.isArray(packsBody.packs) ? (packsBody.packs as Row[]) : []
  const packs: CapabilityPackSummary[] = rawPacks
    .map((p) => {
      const id = typeof p.id === 'string' ? p.id : ''
      const mainSkills = asStringList(p.main_skills)
      const forkSkills = asStringList(p.fork_skills)
      const skillCount =
        typeof p.skill_count === 'number' && Number.isFinite(p.skill_count)
          ? p.skill_count
          : mainSkills.length + forkSkills.length
      return {
        id,
        name: typeof p.name === 'string' && p.name.trim() ? p.name.trim() : id,
        version: typeof p.version === 'string' && p.version.trim() ? p.version.trim() : '0.1.0',
        category: typeof p.category === 'string' && p.category.trim() ? p.category.trim() : RESERVED_PACK_IDS.has(id) ? 'meta' : 'engineering',
        tags: asStringList(p.tags),
        description: typeof p.description === 'string' ? p.description : '',
        mainSkills,
        forkSkills,
        skillCount,
        reserved: RESERVED_PACK_IDS.has(id),
      }
    })
    .filter((item) => Boolean(item.id))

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
        capabilityPacks: asStringList(bp.capability_packs),
      }
    })
    .filter((item) => Boolean(item.id))

  const mcpBody = mcpRes.ok ? ((await mcpRes.json()) as Row) : {}
  const rawMcp = Array.isArray(mcpBody.mcp_servers) ? (mcpBody.mcp_servers as Row[]) : []
  const mcpServers: McpServerSummary[] = rawMcp
    .map((m) => {
      const id = typeof m.id === 'string' ? m.id : ''
      const commandArr = Array.isArray(m.args) ? asStringList(m.args) : []
      const cmd = typeof m.command === 'string' ? [m.command, ...commandArr].join(' ').trim() : ''
      return {
        id,
        name: typeof m.name === 'string' && m.name.trim() ? m.name.trim() : id,
        transport: typeof m.transport === 'string' ? m.transport : cmd ? 'stdio' : 'http',
        command: cmd,
        url: typeof m.url === 'string' ? m.url : '',
        enabled: m.enabled !== false,
        capabilities: asStringList(m.capabilities),
      }
    })
    .filter((item) => Boolean(item.id))

  const agents: AgentSkills[] = agentsList.map((a) => ({
    id: a.id,
    name: a.name || a.id,
    category: a.category,
    grantedSkills: a.empowerment?.skillPacks ?? [],
    mainSkills: [],
  }))

  return { packs, blueprints, mcpServers, agents }
}

export async function readCapabilityPack(id: string): Promise<CapabilityPackDetail> {
  const response = await fetch(apiUrl(`/api/capabilities/packs/${encodeURIComponent(id)}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readIssueError(response, '这份能力包没有读到'))
  const body = (await response.json()) as Row
  const pack = (body.pack ?? body) as Row
  const manifest = (pack.manifest ?? {}) as Row
  const rootDir = typeof pack.root_dir === 'string' ? pack.root_dir : ''
  const source: 'core' | 'app' = rootDir.includes('/astmora-core/') ? 'core' : 'app'
  const rawSkills = Array.isArray(pack.skills) ? (pack.skills as Row[]) : []
  const skills: CapabilityPackSkill[] = rawSkills
    .map((s) => {
      const sid = typeof s.id === 'string' ? s.id : ''
      return {
        id: sid,
        name: typeof s.name === 'string' && s.name.trim() ? s.name.trim() : sid,
        description: typeof s.description === 'string' ? s.description : '',
        body: typeof s.body === 'string' ? s.body : '',
        tools: asStringList(s.tools),
      }
    })
    .filter((item) => Boolean(item.id))

  const packId = typeof manifest.id === 'string' && manifest.id ? manifest.id : id
  return {
    id: packId,
    name: typeof manifest.name === 'string' && manifest.name.trim() ? manifest.name.trim() : packId,
    version: typeof manifest.version === 'string' && manifest.version ? manifest.version : '0.1.0',
    category:
      typeof manifest.category === 'string' && manifest.category.trim()
        ? manifest.category.trim()
        : RESERVED_PACK_IDS.has(packId)
          ? 'meta'
          : 'engineering',
    tags: asStringList(manifest.tags),
    description: typeof manifest.description === 'string' ? manifest.description : '',
    rootDir,
    source,
    mainSkills: asStringList(manifest.main_skills),
    forkSkills: asStringList(manifest.fork_skills),
    requiredTools: asStringList(manifest.required_tools),
    scripts: asStringList(pack.scripts),
    promptMd: typeof pack.prompt_md === 'string' ? pack.prompt_md : '',
    qualityBarMd: typeof pack.quality_bar_md === 'string' ? pack.quality_bar_md : '',
    skills,
    reserved: RESERVED_PACK_IDS.has(packId),
  }
}

export async function probeMcpServer(id: string): Promise<{ ok: boolean; toolsCount: number; error: string }> {
  const response = await fetch(apiUrl(`/api/capabilities/mcp/${encodeURIComponent(id)}/probe`), {
    method: 'POST',
    headers: jsonHeaders,
  })
  const body = (await response.json().catch(() => ({}))) as Row
  if (!response.ok) {
    return {
      ok: false,
      toolsCount: 0,
      error: typeof body.error === 'string' ? body.error : `HTTP ${response.status}`,
    }
  }
  const tools = Array.isArray(body.tools) ? body.tools.length : typeof body.tool_count === 'number' ? body.tool_count : 0
  return {
    ok: body.ok !== false,
    toolsCount: tools,
    error: typeof body.error === 'string' ? body.error : '',
  }
}

export async function grantSkills(agent: string, skills: string[]): Promise<string[]> {
  const updated = await saveAgentEmpowerment(agent, { skill_packs: skills })
  return updated.empowerment?.skillPacks ?? skills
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

export type CredentialKind =
  | 'api_key'
  | 'bearer_token'
  | 'basic_auth'
  | 'oauth2'
  | 'ssh_key'
  | 'database'
  | 'cookie'
  | 'custom'

export type CredentialAuthPlacement = 'auto' | 'header' | 'query' | 'basic' | 'cookie' | 'none'

export type CredentialAuthSpec = {
  placement: CredentialAuthPlacement
  header_name?: string
  header_prefix?: string
  query_param?: string
  secret_field?: string
}

export type CredentialView = {
  id: string
  name: string
  kind: CredentialKind
  system: string
  baseUrl: string
  allowedHosts: string[]
  tags: string[]
  description: string
  scope: string
  publicFields: Record<string, string>
  fieldKeys: string[]
  secretPreviews: Record<string, string>
  envMapping: Record<string, string>
  authSpec: CredentialAuthSpec
  requireApproval: boolean
  enabled: boolean
  expiresAt: string
  isExpired: boolean
  lastUsedAt: string
  useCount: number
  createdBy: string
  createdAt: string
  updatedAt: string
}

export type CredentialSummary = {
  total: number
  enabled: number
  disabled: number
  expired: number
  requireApproval: number
  totalUses: number
}

export type CredentialKindMeta = {
  id: CredentialKind
  label: string
}

export type CredentialListSnapshot = {
  items: CredentialView[]
  summary: CredentialSummary
  kinds: CredentialKindMeta[]
}

export type UpsertCredentialInput = {
  id: string
  name?: string
  kind?: CredentialKind
  system?: string
  base_url?: string
  allowed_hosts?: string[]
  tags?: string[]
  description?: string
  scope?: string
  public_fields?: Record<string, string>
  secrets?: Record<string, string>
  merge_secrets?: boolean
  remove_secret_fields?: string[]
  env_mapping?: Record<string, string>
  auth_spec?: CredentialAuthSpec
  require_approval?: boolean
  enabled?: boolean
  expires_at?: string | null
}

export type CredentialAuditEntry = {
  id: number
  credentialId: string
  actor: string
  sessionId: string
  action: string
  target: string
  ok: boolean
  detail: string
  createdAt: string
}

export type CredentialTestResult = {
  ok: boolean
  status?: number
  latencyMs: number
  url?: string
  body?: string
  error?: string
}

function asStringRecord(raw: unknown): Record<string, string> {
  if (!raw || typeof raw !== 'object') return {}
  const out: Record<string, string> = {}
  for (const [k, v] of Object.entries(raw as Row)) {
    if (typeof v === 'string') out[k] = v
  }
  return out
}

function asStringArray(raw: unknown): string[] {
  return Array.isArray(raw) ? raw.filter((v): v is string => typeof v === 'string') : []
}

function parseCredentialView(raw: unknown): CredentialView | null {
  if (!raw || typeof raw !== 'object') return null
  const row = raw as Row
  const id = typeof row.id === 'string' ? row.id : ''
  if (!id) return null
  const kindRaw = typeof row.kind === 'string' ? row.kind : 'custom'
  const validKinds: CredentialKind[] = [
    'api_key',
    'bearer_token',
    'basic_auth',
    'oauth2',
    'ssh_key',
    'database',
    'cookie',
    'custom',
  ]
  const kind: CredentialKind = validKinds.includes(kindRaw as CredentialKind)
    ? (kindRaw as CredentialKind)
    : 'custom'
  const rawAuth = (row.auth_spec && typeof row.auth_spec === 'object' ? row.auth_spec : {}) as Row
  const placementRaw = typeof rawAuth.placement === 'string' ? rawAuth.placement : 'auto'
  const validPlacements: CredentialAuthPlacement[] = [
    'auto',
    'header',
    'query',
    'basic',
    'cookie',
    'none',
  ]
  const authSpec: CredentialAuthSpec = {
    placement: validPlacements.includes(placementRaw as CredentialAuthPlacement)
      ? (placementRaw as CredentialAuthPlacement)
      : 'auto',
    ...(typeof rawAuth.header_name === 'string' && rawAuth.header_name
      ? { header_name: rawAuth.header_name }
      : {}),
    ...(typeof rawAuth.header_prefix === 'string'
      ? { header_prefix: rawAuth.header_prefix }
      : {}),
    ...(typeof rawAuth.query_param === 'string' && rawAuth.query_param
      ? { query_param: rawAuth.query_param }
      : {}),
    ...(typeof rawAuth.secret_field === 'string' && rawAuth.secret_field
      ? { secret_field: rawAuth.secret_field }
      : {}),
  }
  return {
    id,
    name: typeof row.name === 'string' ? row.name : id,
    kind,
    system: typeof row.system === 'string' ? row.system : '',
    baseUrl: typeof row.base_url === 'string' ? row.base_url : '',
    allowedHosts: asStringArray(row.allowed_hosts),
    tags: asStringArray(row.tags),
    description: typeof row.description === 'string' ? row.description : '',
    scope: typeof row.scope === 'string' ? row.scope : 'global',
    publicFields: asStringRecord(row.public_fields),
    fieldKeys: asStringArray(row.field_keys),
    secretPreviews: asStringRecord(row.secret_previews),
    envMapping: asStringRecord(row.env_mapping),
    authSpec,
    requireApproval: row.require_approval === true,
    enabled: row.enabled !== false,
    expiresAt: typeof row.expires_at === 'string' ? row.expires_at : '',
    isExpired: row.is_expired === true,
    lastUsedAt: typeof row.last_used_at === 'string' ? row.last_used_at : '',
    useCount: typeof row.use_count === 'number' ? row.use_count : 0,
    createdBy: typeof row.created_by === 'string' ? row.created_by : 'user',
    createdAt: typeof row.created_at === 'string' ? row.created_at : '',
    updatedAt: typeof row.updated_at === 'string' ? row.updated_at : '',
  }
}

export async function listCredentials(filters?: {
  kind?: string
  system?: string
  scope?: string
  q?: string
  includeDisabled?: boolean
}): Promise<CredentialListSnapshot> {
  const params = new URLSearchParams()
  if (filters?.kind && filters.kind !== 'all') params.set('kind', filters.kind)
  if (filters?.system) params.set('system', filters.system)
  if (filters?.scope) params.set('scope', filters.scope)
  if (filters?.q) params.set('q', filters.q)
  if (filters?.includeDisabled === false) params.set('include_disabled', 'false')
  const qs = params.toString() ? `?${params.toString()}` : ''
  const response = await fetch(apiUrl(`/api/credentials${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '凭证列表读取失败'))
  const body = (await response.json()) as Row
  const items = Array.isArray(body.items)
    ? body.items.flatMap((entry) => {
        const parsed = parseCredentialView(entry)
        return parsed ? [parsed] : []
      })
    : []
  const s = (body.summary && typeof body.summary === 'object' ? body.summary : {}) as Row
  const kinds: CredentialKindMeta[] = Array.isArray(body.kinds)
    ? body.kinds.flatMap((entry) => {
        if (!entry || typeof entry !== 'object') return []
        const r = entry as Row
        if (typeof r.id !== 'string') return []
        return [{ id: r.id as CredentialKind, label: typeof r.label === 'string' ? r.label : r.id }]
      })
    : []
  return {
    items,
    summary: {
      total: typeof s.total === 'number' ? s.total : items.length,
      enabled: typeof s.enabled === 'number' ? s.enabled : 0,
      disabled: typeof s.disabled === 'number' ? s.disabled : 0,
      expired: typeof s.expired === 'number' ? s.expired : 0,
      requireApproval: typeof s.require_approval === 'number' ? s.require_approval : 0,
      totalUses: typeof s.total_uses === 'number' ? s.total_uses : 0,
    },
    kinds,
  }
}

export async function upsertCredential(
  input: UpsertCredentialInput,
  editingId?: string,
): Promise<CredentialView> {
  const url = editingId
    ? apiUrl(`/api/credentials/${encodeURIComponent(editingId)}`)
    : apiUrl('/api/credentials')
  const response = await fetch(url, {
    method: editingId ? 'PUT' : 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) throw new Error(await readError(response, '凭证保存失败'))
  const body = (await response.json()) as Row
  const parsed = parseCredentialView(body.credential)
  if (!parsed) throw new Error('凭证返回格式异常')
  return parsed
}

export async function deleteCredential(id: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/credentials/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok && response.status !== 404) {
    throw new Error(await readError(response, '删除凭证失败'))
  }
}

export async function revealCredential(id: string): Promise<Record<string, string>> {
  const response = await fetch(apiUrl(`/api/credentials/${encodeURIComponent(id)}/reveal`), {
    method: 'POST',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '解密读取凭证失败'))
  const body = (await response.json()) as Row
  return asStringRecord(body.secrets)
}

export async function testCredential(
  id: string,
  opts?: { method?: string; url?: string; timeout_sec?: number },
): Promise<CredentialTestResult> {
  const response = await fetch(apiUrl(`/api/credentials/${encodeURIComponent(id)}/test`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(opts ?? {}),
  })
  const body = (await response.json().catch(() => ({}))) as Row
  if (!response.ok) {
    throw new Error(typeof body.error === 'string' ? body.error : '凭证连通性测试失败')
  }
  return {
    ok: body.ok === true,
    status: typeof body.status === 'number' ? body.status : undefined,
    latencyMs: typeof body.latency_ms === 'number' ? body.latency_ms : 0,
    url: typeof body.url === 'string' ? body.url : undefined,
    body: typeof body.body === 'string' ? body.body : undefined,
    error: typeof body.error === 'string' ? body.error : undefined,
  }
}

export async function listCredentialAudit(
  credentialId?: string,
  limit = 60,
): Promise<CredentialAuditEntry[]> {
  const path = credentialId
    ? `/api/credentials/${encodeURIComponent(credentialId)}/audit?limit=${limit}`
    : `/api/credentials/audit?limit=${limit}`
  const response = await fetch(apiUrl(path), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '审计日志读取失败'))
  const body = (await response.json()) as Row
  const rawList = Array.isArray(body.items) ? body.items : []
  return rawList.flatMap((entry) => {
    if (!entry || typeof entry !== 'object') return []
    const r = entry as Row
    return [
      {
        id: typeof r.id === 'number' ? r.id : 0,
        credentialId: typeof r.credential_id === 'string' ? r.credential_id : '',
        actor: typeof r.actor === 'string' ? r.actor : '',
        sessionId: typeof r.session_id === 'string' ? r.session_id : '',
        action: typeof r.action === 'string' ? r.action : '',
        target: typeof r.target === 'string' ? r.target : '',
        ok: r.ok !== false,
        detail: typeof r.detail === 'string' ? r.detail : '',
        createdAt: typeof r.created_at === 'string' ? r.created_at : '',
      },
    ]
  })
}

export type CredentialFieldSpec = {
  key: string
  label: string
  secret: boolean
  required: boolean
  multiline: boolean
  defaultValue?: string
  placeholder?: string
  envVar?: string
}

export type PendingCredentialRequest = {
  id: string
  agentId: string
  agentName: string
  sessionId: string
  credentialId: string
  name: string
  kind: CredentialKind
  system: string
  baseUrl: string
  allowedHosts: string[]
  scope: string
  reason: string
  fields: CredentialFieldSpec[]
  envMapping: Record<string, string>
  allowChooseExisting: boolean
  createdAt: string
}

export type CredentialRequestListResponse = {
  items: PendingCredentialRequest[]
  pendingCount: number
}

function parseCredentialRequest(raw: unknown): PendingCredentialRequest | null {
  if (!raw || typeof raw !== 'object') return null
  const r = raw as Row
  const id = typeof r.id === 'string' ? r.id : ''
  if (!id) return null
  const kindRaw = typeof r.kind === 'string' ? r.kind : 'custom'
  const validKinds: CredentialKind[] = [
    'api_key',
    'bearer_token',
    'basic_auth',
    'oauth2',
    'ssh_key',
    'database',
    'cookie',
    'custom',
  ]
  const kind: CredentialKind = validKinds.includes(kindRaw as CredentialKind)
    ? (kindRaw as CredentialKind)
    : 'custom'
  const fields: CredentialFieldSpec[] = Array.isArray(r.fields)
    ? r.fields.flatMap((f) => {
        if (!f || typeof f !== 'object') return []
        const fr = f as Row
        const key = typeof fr.key === 'string' ? fr.key : ''
        if (!key) return []
        return [
          {
            key,
            label: typeof fr.label === 'string' && fr.label ? fr.label : key,
            secret: fr.secret === true,
            required: fr.required === true,
            multiline: fr.multiline === true,
            ...(typeof fr.default_value === 'string' ? { defaultValue: fr.default_value } : {}),
            ...(typeof fr.placeholder === 'string' ? { placeholder: fr.placeholder } : {}),
            ...(typeof fr.env_var === 'string' ? { envVar: fr.env_var } : {}),
          },
        ]
      })
    : []
  return {
    id,
    agentId: typeof r.agent_id === 'string' ? r.agent_id : '',
    agentName: typeof r.agent_name === 'string' ? r.agent_name : '',
    sessionId: typeof r.session_id === 'string' ? r.session_id : '',
    credentialId: typeof r.credential_id === 'string' ? r.credential_id : '',
    name: typeof r.name === 'string' ? r.name : '',
    kind,
    system: typeof r.system === 'string' ? r.system : '',
    baseUrl: typeof r.base_url === 'string' ? r.base_url : '',
    allowedHosts: asStringArray(r.allowed_hosts),
    scope: typeof r.scope === 'string' ? r.scope : 'global',
    reason: typeof r.reason === 'string' ? r.reason : '',
    fields,
    envMapping: asStringRecord(r.env_mapping),
    allowChooseExisting: r.allow_choose_existing !== false,
    createdAt: typeof r.created_at === 'string' ? r.created_at : '',
  }
}

export async function listCredentialRequests(
  agent?: string,
  session?: string,
): Promise<CredentialRequestListResponse> {
  const params = new URLSearchParams()
  if (agent) params.set('agent', agent)
  if (session) params.set('session', session)
  const qs = params.toString() ? `?${params.toString()}` : ''
  const response = await fetch(apiUrl(`/api/credentials/requests${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) return { items: [], pendingCount: 0 }
  const body = (await response.json()) as Row
  const items = Array.isArray(body.items)
    ? body.items.flatMap((entry) => {
        const parsed = parseCredentialRequest(entry)
        return parsed ? [parsed] : []
      })
    : []
  return {
    items,
    pendingCount: typeof body.pending_count === 'number' ? body.pending_count : items.length,
  }
}

export async function submitCredentialRequest(
  requestId: string,
  payload: { use_existing_id?: string; credential?: UpsertCredentialInput },
): Promise<CredentialView> {
  const response = await fetch(
    apiUrl(`/api/credentials/requests/${encodeURIComponent(requestId)}/submit`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify(payload),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '提交凭证失败'))
  const body = (await response.json()) as Row
  const parsed = parseCredentialView(body.credential)
  if (!parsed) throw new Error('提交返回格式异常')
  return parsed
}

export async function cancelCredentialRequest(requestId: string, reason?: string): Promise<void> {
  const response = await fetch(
    apiUrl(`/api/credentials/requests/${encodeURIComponent(requestId)}/cancel`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({ ...(reason ? { reason } : {}) }),
    },
  )
  if (!response.ok && response.status !== 404) {
    throw new Error(await readError(response, '取消凭证请求失败'))
  }
}

export type WorktreeStatus = 'active' | 'ready_for_review' | 'merged' | 'discarded'

export type WorktreeRecord = {
  id: string
  session_id: string
  agent_id: string
  repo_root: string
  path: string
  branch: string
  base_branch: string
  base_commit: string
  goal: string
  status: WorktreeStatus
  changed_files: string[]
  additions: number
  deletions: number
  created_at: string
  updated_at: string
}

export type WorktreeMergeResult = {
  worktree_id: string
  branch: string
  changed_files: string[]
  summary: string
}

export type WorktreeRemoveResult = {
  worktree_id: string
  had_dirty_changes: boolean
  snapshot_patch?: string
}

export type CheckpointSummary = {
  id: string
  engine: string
  user_prompt: string
  pre_turn_max_seq: number
  created_at: string
  file_paths: string[]
  before_tree?: string
  after_tree?: string
}

export type RewindReport = {
  checkpoint_id: string
  rolled_back_checkpoints: number
  restored_files: string[]
  deleted_files: string[]
  pre_turn_max_seq: number
  chat_rewound: boolean
}

export async function listWorktrees(agentId?: string): Promise<WorktreeRecord[]> {
  const qs = agentId ? `?agent_id=${encodeURIComponent(agentId)}` : ''
  const response = await fetch(apiUrl(`/api/worktrees${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, 'Worktree 列表没有读到'))
  const body = (await response.json()) as { worktrees?: unknown }
  return Array.isArray(body.worktrees) ? (body.worktrees as WorktreeRecord[]) : []
}

export async function getWorktreeDiff(
  id: string,
): Promise<{ worktree: WorktreeRecord; files: GitDiffFile[] }> {
  const response = await fetch(apiUrl(`/api/worktrees/${encodeURIComponent(id)}/diff`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '读取 Worktree 差异失败'))
  const body = (await response.json()) as { worktree: WorktreeRecord; files?: GitDiffFile[] }
  return {
    worktree: body.worktree,
    files: Array.isArray(body.files) ? body.files : [],
  }
}

export async function mergeWorktree(
  id: string,
  squash = true,
): Promise<WorktreeMergeResult> {
  const response = await fetch(apiUrl(`/api/worktrees/${encodeURIComponent(id)}/merge`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ squash }),
  })
  if (!response.ok) throw new Error(await readError(response, '合并 Worktree 失败'))
  const body = (await response.json()) as { result: WorktreeMergeResult }
  return body.result
}

export async function discardWorktree(
  id: string,
  force = false,
): Promise<WorktreeRemoveResult> {
  const response = await fetch(apiUrl(`/api/worktrees/${encodeURIComponent(id)}/discard`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ force }),
  })
  if (!response.ok) throw new Error(await readError(response, '丢弃 Worktree 失败'))
  const body = (await response.json()) as { result: WorktreeRemoveResult }
  return body.result
}

export async function listCheckpoints(
  agentId: string,
  sessionId: string,
): Promise<CheckpointSummary[]> {
  const sid = normalizeSessionForNext(agentId, sessionId)
  const response = await fetch(
    apiUrl(`/api/agent/${encodeURIComponent(agentId)}/checkpoints?session_id=${encodeURIComponent(sid)}`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '回合快照没有读到'))
  const body = (await response.json()) as { checkpoints?: unknown }
  return Array.isArray(body.checkpoints) ? (body.checkpoints as CheckpointSummary[]) : []
}

export async function getCheckpointDiff(
  agentId: string,
  checkpointId: string,
  sessionId: string,
): Promise<{ checkpoint: CheckpointSummary; files: GitDiffFile[] }> {
  const sid = normalizeSessionForNext(agentId, sessionId)
  const response = await fetch(
    apiUrl(
      `/api/agent/${encodeURIComponent(agentId)}/checkpoints/${encodeURIComponent(checkpointId)}/diff?session_id=${encodeURIComponent(sid)}`,
    ),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '读取回合差异失败'))
  const body = (await response.json()) as { checkpoint: CheckpointSummary; files?: GitDiffFile[] }
  return {
    checkpoint: body.checkpoint,
    files: Array.isArray(body.files) ? body.files : [],
  }
}

export async function rewindCheckpoint(
  agentId: string,
  opts: { sessionId: string; checkpointId?: string; rewindConversation?: boolean },
): Promise<RewindReport> {
  const sid = normalizeSessionForNext(agentId, opts.sessionId)
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agentId)}/rewind`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      session_id: sid,
      ...(opts.checkpointId ? { checkpoint_id: opts.checkpointId } : {}),
      rewind_conversation: Boolean(opts.rewindConversation),
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '回滚回合快照失败'))
  const body = (await response.json()) as { report: RewindReport }
  return body.report
}

// ---------------------------------------------------------------------------
// End-to-End Encrypted Group Chat API (host-scoped: local OR attached host)
// ---------------------------------------------------------------------------

export const GROUP_CHAT_PREFIX = 'group:'

export function makeGroupAgentParam(groupId: string): string {
  return `${GROUP_CHAT_PREFIX}${groupId}`
}

export function parseGroupChatId(agentParam: string): string {
  if (!agentParam || !agentParam.startsWith(GROUP_CHAT_PREFIX)) return ''
  return agentParam.slice(GROUP_CHAT_PREFIX.length).trim()
}

export type GroupVisibility = 'invite_only' | 'public'
export type GroupMemberRole = 'owner' | 'admin' | 'member'
export type JoinRequestStatus = 'pending' | 'approved' | 'rejected'

export type GroupView = {
  id: string
  name: string
  description: string
  visibility: GroupVisibility
  require_approval: boolean
  is_default?: boolean
  owner_node_id: string
  owner_account_id: string
  latest_seq: number
  last_summary_seq: number
  created_at: string
  updated_at: string
  member_count: number
}

export function computeGroupUnreadSummary(data?: GroupListMeta): {
  loudUnread: number
  totalUnread: number
  hasMutedUnread: boolean
} {
  if (!data?.groups?.length) {
    return { loudUnread: 0, totalUnread: 0, hasMutedUnread: false }
  }
  const readSeqs = data.readSeqs ?? {}
  const mutedSet = new Set(data.mutedGroups ?? [])
  let loudUnread = 0
  let totalUnread = 0
  let hasMutedUnread = false
  for (const g of data.groups) {
    const unread = Math.max(0, (g.latest_seq ?? 0) - (readSeqs[g.id] ?? 0))
    if (unread <= 0) continue
    totalUnread += unread
    if (mutedSet.has(g.id)) {
      hasMutedUnread = true
    } else {
      loudUnread += unread
    }
  }
  return { loudUnread, totalUnread, hasMutedUnread }
}

export type GroupListMeta = {
  groups: GroupView[]
  selfNodeId: string
  selfDeviceName: string
  hubUrl: string
  readSeqs: Record<string, number>
  e2eeGroups: string[]
  pinnedGroups: string[]
  mutedGroups: string[]
}

export type LocalGroupPolicy = {
  speak_policy: 'mention_only' | 'manual' | 'proactive' | 'free' | string
  daily_wake_limit: number
  wakes_today: number
  wakes_date: string
  approval_timeout_secs: number
  auto_upload_exports: boolean
  custom_space_dir?: string | null
  pinned: boolean
  muted: boolean
}

export type GroupSettingsOverview = {
  group: GroupView
  policy: LocalGroupPolicy
  my_role?: 'owner' | 'admin' | 'member' | string | null
  self_node_id: string
  self_device_name: string
  has_key: boolean
  space_dir: string
  default_space_dir: string
  local_cache_files: number
  local_cache_bytes: number
  cloud_files: number
  cloud_bytes: number
}

export type GroupCacheClearResult = {
  cleared_files: number
  cleared_bytes: number
  space_dir: string
}

export type GroupMemberView = {
  group_id: string
  node_id: string
  account_id: string
  device_name: string
  role: GroupMemberRole
  speak_policy: string
  online: boolean
  joined_at: string
  last_seen_at: string
}

export type GroupAgentView = {
  group_id: string
  node_id: string
  agent_id: string
  agent_name: string
  role: string
  device_name: string
  online: boolean
  added_by_node_id: string
  created_at: string
}

export type GroupJoinRequestView = {
  id: string
  group_id: string
  node_id: string
  account_id: string
  device_name: string
  message: string
  status: JoinRequestStatus
  created_at: string
  reviewed_by_node_id?: string | null
  reviewed_at?: string | null
}

export type GroupMentionInput = {
  node_id: string
  agent_id?: string | null
}

export type GroupEventView = {
  group_id: string
  seq: number
  kind: string
  sender_node_id: string
  sender_name: string
  task_id?: string | null
  body: string
  payload: Record<string, unknown>
  mentions: GroupMentionInput[]
  created_at: string
}

export type GroupFailedTurn = {
  group_id: string
  agent_id: string
  agent_name: string
  trigger_seq: number
  error: string
  attempts: number
  failed_at: string
}

export type GroupPendingTurn = {
  group_id: string
  agent_id: string
  agent_name: string
  trigger_seq: number
  attempts: number
  created_at: string
  last_error?: string | null
}

export type GroupBackgroundTask = {
  group_id: string
  agent_id: string
  agent_name: string
  session_id: string
  goal: string
  trigger_seq?: number | null
  started_at: string
}

export type GroupEventsPage = {
  groupId: string
  selfNodeId: string
  selfDeviceName: string
  hasKey: boolean
  latestSeq: number
  readSeq: number
  hasMore: boolean
  events: GroupEventView[]
  failedTurns: GroupFailedTurn[]
  pendingTurns: GroupPendingTurn[]
  backgroundTasks: GroupBackgroundTask[]
}

export type GroupInviteView = {
  groupId: string
  groupName: string
  hubUrl: string
  hasKey: boolean
  inviteUri: string
  qrSvg: string
}

export type JoinInviteOutcome = {
  groupId: string
  keyImported: boolean
  alreadyMember: boolean
  joinRequest?: GroupJoinRequestView | null
}

export async function listGroups(scope?: 'mine' | 'public'): Promise<GroupListMeta> {
  const qs = scope === 'public' ? '?scope=public' : ''
  const response = await fetch(apiUrl(`/api/groups${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (response.status === 404 || response.status === 502) {
    return {
      groups: [],
      selfNodeId: '',
      selfDeviceName: '',
      hubUrl: '',
      readSeqs: {},
      e2eeGroups: [],
      pinnedGroups: [],
      mutedGroups: [],
    }
  }
  if (!response.ok) throw new Error(await readError(response, '读取群聊列表失败'))
  const body = (await response.json()) as Record<string, unknown>
  const rawReadSeqs =
    body.read_seqs && typeof body.read_seqs === 'object'
      ? (body.read_seqs as Record<string, number>)
      : {}
  return {
    groups: Array.isArray(body.groups) ? (body.groups as GroupView[]) : [],
    selfNodeId: typeof body.self_node_id === 'string' ? body.self_node_id : '',
    selfDeviceName: typeof body.self_device_name === 'string' ? body.self_device_name : '',
    hubUrl: typeof body.hub_url === 'string' ? body.hub_url : '',
    readSeqs: rawReadSeqs,
    e2eeGroups: Array.isArray(body.e2ee_groups) ? (body.e2ee_groups as string[]) : [],
    pinnedGroups: Array.isArray(body.pinned_groups) ? (body.pinned_groups as string[]) : [],
    mutedGroups: Array.isArray(body.muted_groups) ? (body.muted_groups as string[]) : [],
  }
}

export async function createGroup(input: {
  name: string
  description?: string
  visibility?: GroupVisibility
  requireApproval?: boolean
}): Promise<GroupView> {
  const response = await fetch(apiUrl('/api/groups'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      name: input.name.trim(),
      description: (input.description ?? '').trim(),
      visibility: input.visibility ?? 'invite_only',
      require_approval: input.requireApproval ?? true,
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '创建群聊失败'))
  return (await response.json()) as GroupView
}

export async function getGroupEvents(
  groupId: string,
  afterSeq = 0,
  limit = 200,
): Promise<GroupEventsPage> {
  const params = new URLSearchParams({
    after_seq: String(Math.max(0, afterSeq)),
    limit: String(limit),
  })
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/events?${params.toString()}`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '读取群消息失败'))
  const body = (await response.json()) as Record<string, unknown>
  return {
    groupId: typeof body.group_id === 'string' ? body.group_id : groupId,
    selfNodeId: typeof body.self_node_id === 'string' ? body.self_node_id : '',
    selfDeviceName: typeof body.self_device_name === 'string' ? body.self_device_name : '',
    hasKey: body.has_key === true,
    latestSeq: typeof body.latest_seq === 'number' ? body.latest_seq : 0,
    readSeq: typeof body.read_seq === 'number' ? body.read_seq : 0,
    hasMore: body.has_more === true,
    events: Array.isArray(body.events) ? (body.events as GroupEventView[]) : [],
    failedTurns: Array.isArray(body.failed_turns) ? (body.failed_turns as GroupFailedTurn[]) : [],
    pendingTurns: Array.isArray(body.pending_turns) ? (body.pending_turns as GroupPendingTurn[]) : [],
    backgroundTasks: Array.isArray(body.background_tasks)
      ? (body.background_tasks as GroupBackgroundTask[])
      : [],
  }
}

export async function stopGroupAgent(
  groupId: string,
  agentId: string,
  sessionId?: string,
): Promise<{ ok: boolean; stopped: boolean }> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/agents/${encodeURIComponent(agentId)}/stop`,
    ),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify(sessionId ? { session_id: sessionId } : {}),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '停止智能体任务失败'))
  const body = (await response.json()) as Record<string, unknown>
  return {
    ok: body.ok === true,
    stopped: body.stopped === true,
  }
}

export async function retryGroupEvent(
  groupId: string,
  seq: number,
  agentId?: string,
): Promise<{ ok: boolean; seq: number; retriedAgents: string[] }> {
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/events/${seq}/retry`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify(agentId ? { agent_id: agentId } : {}),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '重试智能体回复失败'))
  const body = (await response.json()) as Record<string, unknown>
  return {
    ok: body.ok === true,
    seq: typeof body.seq === 'number' ? body.seq : seq,
    retriedAgents: Array.isArray(body.retried_agents)
      ? body.retried_agents.filter((x): x is string => typeof x === 'string')
      : [],
  }
}

export async function postGroupMessage(
  groupId: string,
  bodyText: string,
  mentions: GroupMentionInput[] = [],
  payload: Record<string, unknown> = {},
): Promise<GroupEventView> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/events`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      kind: 'message',
      body: bodyText,
      payload,
      mentions,
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '发送群消息失败'))
  return (await response.json()) as GroupEventView
}

export async function markGroupRead(groupId: string, seq: number): Promise<number> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/read`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ seq }),
  })
  if (!response.ok) return seq
  const body = (await response.json().catch(() => null)) as { read_seq?: number } | null
  return typeof body?.read_seq === 'number' ? body.read_seq : seq
}

export async function getGroupInvite(groupId: string): Promise<GroupInviteView> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/invite`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '生成群邀请链接失败'))
  const body = (await response.json()) as Record<string, unknown>
  return {
    groupId: typeof body.group_id === 'string' ? body.group_id : groupId,
    groupName: typeof body.group_name === 'string' ? body.group_name : '',
    hubUrl: typeof body.hub_url === 'string' ? body.hub_url : '',
    hasKey: body.has_key === true,
    inviteUri: typeof body.invite_uri === 'string' ? body.invite_uri : '',
    qrSvg: typeof body.qr_svg === 'string' ? body.qr_svg : '',
  }
}

export async function joinGroupByInvite(uri: string, message = ''): Promise<JoinInviteOutcome> {
  const response = await fetch(apiUrl('/api/groups/join-invite'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ uri: uri.trim(), message: message.trim() }),
  })
  if (!response.ok) throw new Error(await readError(response, '加入群聊失败'))
  const body = (await response.json()) as Record<string, unknown>
  return {
    groupId: typeof body.group_id === 'string' ? body.group_id : '',
    keyImported: body.key_imported === true,
    alreadyMember: body.already_member === true,
    joinRequest: (body.join_request as GroupJoinRequestView | null | undefined) ?? null,
  }
}

export async function importGroupKey(groupId: string, key: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/key`), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ key: key.trim() }),
  })
  if (!response.ok) throw new Error(await readError(response, '导入群密钥失败'))
}

export async function listGroupMembers(groupId: string): Promise<GroupMemberView[]> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/members`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '读取群成员失败'))
  const body = (await response.json()) as { members?: GroupMemberView[] }
  return Array.isArray(body.members) ? body.members : []
}

export async function removeGroupMember(groupId: string, nodeId: string): Promise<void> {
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/members/${encodeURIComponent(nodeId)}`),
    { method: 'DELETE', headers: jsonHeaders },
  )
  if (!response.ok) throw new Error(await readError(response, '移除成员失败'))
}

export async function getGroupSettings(groupId: string): Promise<GroupSettingsOverview> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/settings`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '读取群设置失败'))
  return (await response.json()) as GroupSettingsOverview
}

export async function updateGroup(
  groupId: string,
  patch: {
    name?: string
    description?: string
    visibility?: 'private' | 'public'
    require_approval?: boolean
  },
): Promise<GroupView> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}`), {
    method: 'PATCH',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(patch),
  })
  if (!response.ok) throw new Error(await readError(response, '更新群设置失败'))
  return (await response.json()) as GroupView
}

export async function updateGroupPolicy(
  groupId: string,
  policy: LocalGroupPolicy,
): Promise<LocalGroupPolicy> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/policy`), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(policy),
  })
  if (!response.ok) throw new Error(await readError(response, '保存本机偏好失败'))
  return (await response.json()) as LocalGroupPolicy
}

export async function clearGroupCache(groupId: string): Promise<GroupCacheClearResult> {
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/cache/clear`),
    { method: 'POST', headers: jsonHeaders },
  )
  if (!response.ok) throw new Error(await readError(response, '清理本机缓存失败'))
  return (await response.json()) as GroupCacheClearResult
}

export async function leaveGroup(groupId: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/leave`), {
    method: 'POST',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '退出群聊失败'))
}

export async function deleteGroup(groupId: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '解散群聊失败'))
}

export async function listGroupAgents(groupId: string): Promise<GroupAgentView[]> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/agents`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (response.status === 404 || response.status === 502) return []
  if (!response.ok) throw new Error(await readError(response, '读取群智能体失败'))
  const body = (await response.json()) as { agents?: GroupAgentView[] }
  return Array.isArray(body.agents) ? body.agents : []
}

export async function addGroupAgent(
  groupId: string,
  input: { agentId: string; agentName?: string; role?: string },
): Promise<GroupAgentView> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/agents`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      agent_id: input.agentId,
      ...(input.agentName ? { agent_name: input.agentName } : {}),
      ...(input.role ? { role: input.role } : {}),
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '添加群智能体失败'))
  return (await response.json()) as GroupAgentView
}

export async function removeGroupAgent(
  groupId: string,
  nodeId: string,
  agentId: string,
): Promise<void> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}`,
    ),
    { method: 'DELETE', headers: jsonHeaders },
  )
  if (!response.ok) throw new Error(await readError(response, '移出群智能体失败'))
}

export async function listGroupJoinRequests(groupId: string): Promise<GroupJoinRequestView[]> {
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/join-requests`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (response.status === 403 || response.status === 502) return []
  if (!response.ok) throw new Error(await readError(response, '读取入群申请失败'))
  const body = (await response.json()) as { requests?: GroupJoinRequestView[] }
  return Array.isArray(body.requests) ? body.requests : []
}

export async function reviewGroupJoinRequest(
  groupId: string,
  requestId: string,
  approve: boolean,
  role: GroupMemberRole = 'member',
): Promise<GroupJoinRequestView> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/join-requests/${encodeURIComponent(requestId)}/review`,
    ),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({ approve, role }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '审核入群申请失败'))
  return (await response.json()) as GroupJoinRequestView
}

export type GroupFileView = {
  id: string
  group_id: string
  uploader_node_id: string
  uploader_name: string
  file_name: string
  mime_type: string
  size_bytes: number
  sha256: string
  storage_backend: string
  message_seq?: number | null
  created_at: string
  is_image: boolean
  encrypted: boolean
  locked: boolean
}

export type GroupFilesPage = {
  groupId: string
  storageBackend: string
  files: GroupFileView[]
}

export function groupFileContentUrl(
  groupId: string,
  fileId: string,
  download = false,
): string {
  const qs = download ? '?download=true' : ''
  return apiUrl(
    `/api/groups/${encodeURIComponent(groupId)}/files/${encodeURIComponent(fileId)}/content${qs}`,
  )
}

export async function listGroupFiles(
  groupId: string,
  limit = 200,
): Promise<GroupFilesPage> {
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/files?limit=${limit}`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (response.status === 404 || response.status === 502) {
    return { groupId, storageBackend: 'local', files: [] }
  }
  if (!response.ok) throw new Error(await readError(response, '读取群空间文件失败'))
  const body = (await response.json()) as Record<string, unknown>
  return {
    groupId: typeof body.group_id === 'string' ? body.group_id : groupId,
    storageBackend:
      typeof body.storage_backend === 'string' ? body.storage_backend : 'local',
    files: Array.isArray(body.files) ? (body.files as GroupFileView[]) : [],
  }
}

export async function uploadGroupFile(
  groupId: string,
  file: File,
  messageSeq?: number,
): Promise<GroupFileView> {
  const params = new URLSearchParams({
    name: file.name || 'file.bin',
    mime: file.type || 'application/octet-stream',
  })
  if (typeof messageSeq === 'number' && messageSeq > 0) {
    params.set('message_seq', String(messageSeq))
  }
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/files?${params.toString()}`),
    {
      method: 'POST',
      headers: {
        'content-type': file.type || 'application/octet-stream',
      },
      body: file,
    },
  )
  if (!response.ok) throw new Error(await readError(response, '上传群文件失败'))
  return (await response.json()) as GroupFileView
}

export async function deleteGroupFile(
  groupId: string,
  fileId: string,
): Promise<void> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/files/${encodeURIComponent(fileId)}`,
    ),
    { method: 'DELETE', headers: jsonHeaders },
  )
  if (!response.ok) throw new Error(await readError(response, '删除群文件失败'))
}

export type GroupFilePreviewSheet = {
  name: string
  rows: string[][]
  total_rows: number
  truncated?: boolean
}

export type GroupFilePreviewDocxBlock =
  | { type: 'heading'; level: number; text: string }
  | { type: 'paragraph'; text: string }
  | { type: 'table'; rows: string[][] }

export type GroupFilePreviewPptxSlide = {
  index: number
  title: string
  bullets: string[]
}

export type GroupFilePreviewArchiveEntry = {
  path: string
  name: string
  is_dir: boolean
  size: number
}

export type GroupFilePreviewResponse = {
  kind: 'image' | 'pdf' | 'office' | 'markdown' | 'html' | 'text' | 'archive' | 'binary' | 'error'
  file: GroupFileView
  text?: string
  language?: string
  truncated?: boolean
  error?: string
  entries?: GroupFilePreviewArchiveEntry[]
  office?:
    | { kind: 'xlsx'; sheets: GroupFilePreviewSheet[] }
    | { kind: 'docx'; blocks: GroupFilePreviewDocxBlock[] }
    | { kind: 'pptx'; slides: GroupFilePreviewPptxSlide[] }
}

export async function getGroupFilePreview(
  groupId: string,
  fileId: string,
): Promise<GroupFilePreviewResponse> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/files/${encodeURIComponent(fileId)}/preview`,
    ),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '读取文件预览失败'))
  return (await response.json()) as GroupFilePreviewResponse
}
