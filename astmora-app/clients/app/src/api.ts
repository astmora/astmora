import { deviceId, suggestedDeviceName } from './device'
import { setAgentAvatarUrl, syncAgentAvatars } from './lib/agent-avatars'
import type { GitDiffFile, GitDiffHunk, GitDiffLine } from './lib/git-diff'
import { buildAroundSeqWindow } from './lib/group-chat-search'
import { randomUuid } from './lib/random-id'
import {
  mapSseRunEvent,
  mapWsRunEvent,
  parseLlmProtocol,
  type LlmProtocol,
  type RunEvent,
  type TokenUsage,
} from './lib/runtime-stream'
import {
  apiUrl,
  getConnectionProfile,
  isTauriDesktop,
  resolveLocalOriginDevice,
  websocketUrl,
} from './server-base'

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
  updatedAt?: string
  status: string
  workClient?: string
  acpDevice?: string
  acpAgent?: string
  acpMode?: string
  acpModel?: string
  model?: string
  windowType?: string
  parentSessionId?: string
  sessionKind?: string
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
  scanning?: boolean
}

export type LlmProviderOAuthSummary = {
  connected: boolean
  vendor: string
  accountEmail?: string
  accountName?: string
  hasDirectUsage: boolean
  expiresAt?: string
  needsReauth: boolean
}

export type LlmProviderAuthMode = 'api_key' | 'oauth' | 'none'

export type LlmProviderView = {
  id: string
  vendor: string
  baseUrl: string
  hasApiKey: boolean
  authMode: LlmProviderAuthMode
  oauth?: LlmProviderOAuthSummary
  defaultProtocol: LlmProtocol
  enabled: boolean
}

export type StartOpenAiOAuthResult = {
  flowId: string
  providerId: string
  authorizeUrl: string
  redirectUri: string
  expiresInSecs: number
}

export type OpenAiOAuthFlowStatus =
  | 'pending'
  | 'succeeded'
  | 'failed'
  | 'expired'
  | 'cancelled'

export type OpenAiOAuthStatusReport = {
  flowId: string
  providerId: string
  status: OpenAiOAuthFlowStatus
  error: string
  oauth?: LlmProviderOAuthSummary
  provider?: LlmProviderView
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
  plugins: string[]
  trigger: string
  default_tags: string[]
}

export type EmpowermentCatalog = {
  presets: EmpowermentPresetOption[]
  axes: {
    persona: EmpowermentAxisOption[]
    workflow: EmpowermentAxisOption[]
    trigger: EmpowermentAxisOption[]
  }
}

export type Agent = {
  id: string
  name: string
  nickname: string
  avatarUrl?: string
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

export type JournalEntry = {
  id: string
  kind: 'user' | 'assistant' | 'tool' | 'compression'
  text: string
  at: string
  detail: string
  /** Tool rows only. False when the call was rejected. */
  ok?: boolean
  /** Assistant rows only. True when this message also invoked tool calls (intermediate round, not a closing reply). */
  hasToolCalls?: boolean
  /** Optional provenance tag for out-of-band entries (`proactive`, `fork_callback`, `voice_fast`). */
  origin?: string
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
  if (text) {
    try {
      const parsed = JSON.parse(text) as { message?: unknown; error?: unknown }
      const msg =
        (typeof parsed.message === 'string' && parsed.message.trim()) ||
        (typeof parsed.error === 'string' && parsed.error.trim()) ||
        ''
      if (msg) return msg
    } catch {
      // plain-text error body
    }
    return text
  }
  return fallback
}

async function fetchWithTimeout(
  url: string,
  init: RequestInit,
  timeoutMs = 15_000,
  timeoutMessage = '请求超时，请检查本地服务或 Mesh 连接状态后重试',
): Promise<Response> {
  const controller = new AbortController()
  const timer = globalThis.setTimeout(() => controller.abort(), timeoutMs)
  try {
    return await fetch(url, { ...init, signal: controller.signal })
  } catch (err) {
    if (err instanceof DOMException && err.name === 'AbortError') {
      throw new Error(timeoutMessage)
    }
    throw err
  } finally {
    globalThis.clearTimeout(timer)
  }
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
    updatedAt: typeof row.updated_at === 'string' ? row.updated_at : '',
    status: typeof row.status === 'string' ? row.status : '',
    workClient: typeof row.work_client === 'string' ? row.work_client : '',
    acpAgent: typeof row.acp_agent === 'string' ? row.acp_agent : '',
    acpMode: typeof row.acp_mode === 'string' ? row.acp_mode : '',
    acpModel: typeof row.acp_model === 'string' ? row.acp_model : '',
    model: typeof row.model === 'string' ? row.model : '',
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
  const explicitTitle = typeof row.title === 'string' ? row.title.trim() : ''
  const goalText = typeof row.goal === 'string' ? row.goal.trim() : ''
  const isBackBrain = id === 'brain-ops'
  const fallbackSessionTitle = id.startsWith('chat-')
    ? `会话 ${id.slice(5, 11)}`
    : id.startsWith('fork-')
      ? `分叉 ${id.slice(5, 11)}`
      : id
  const title =
    id === 'main'
      ? '主会话'
      : isBackBrain
        ? '后台'
        : explicitTitle ||
          goalText ||
          (typeof row.capability === 'string' && row.capability ? `[${row.capability}] ${id}` : '') ||
          fallbackSessionTitle
  const windowType = isBackBrain
    ? '后台'
    : kind === 'fork'
      ? '子窗'
      : kind === 'background'
        ? '后台'
        : undefined
  return {
    id,
    title,
    closedAt:
      status === 'closed' || status === 'retired'
        ? typeof row.updated_at === 'string'
          ? row.updated_at
          : status
        : '',
    updatedAt: typeof row.updated_at === 'string' ? row.updated_at : '',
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
    model: typeof row.model === 'string' ? row.model : '',
    windowType,
    parentSessionId: isBackBrain
      ? undefined
      : typeof row.parent_session_id === 'string' && row.parent_session_id.trim()
        ? row.parent_session_id.trim()
        : undefined,
    sessionKind: kind || undefined,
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
  const empowerment: EmpowermentSpec | null = rawEmp
    ? {
        preset: typeof rawEmp.preset === 'string' ? rawEmp.preset : '',
        persona: typeof rawEmp.persona === 'string' ? rawEmp.persona : '',
        workflow: typeof rawEmp.workflow === 'string' ? rawEmp.workflow : '',
        trigger: typeof rawEmp.trigger === 'string' ? rawEmp.trigger : '',
        tags: Array.isArray(rawEmp.tags)
          ? rawEmp.tags.filter((item): item is string => typeof item === 'string')
          : [],
      }
    : typeof row.persona === 'string' || typeof row.workflow === 'string' || typeof row.trigger === 'string'
      ? {
          preset: '',
          persona: typeof row.persona === 'string' ? row.persona : '',
          workflow: typeof row.workflow === 'string' ? row.workflow : '',
          trigger: typeof row.trigger === 'string' ? row.trigger : 'event_only',
          tags: Array.isArray(row.extra_skills)
            ? row.extra_skills.filter((item): item is string => typeof item === 'string')
            : [],
        }
      : null
  const rawAvatarUrl = typeof row.avatar_url === 'string' ? row.avatar_url.trim() : ''
  return {
    id,
    name: typeof row.name === 'string' ? row.name : '',
    nickname: typeof row.nickname === 'string' ? row.nickname.trim() : '',
    ...(rawAvatarUrl ? { avatarUrl: apiUrl(rawAvatarUrl) } : {}),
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
      const name = id === 'env-default' && rawName === 'env-default' ? '默认渠道' : rawName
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

export type ComputeSharePeer = {
  nodeId: string
  name: string
  os: string
  online: boolean
  computeOnly: boolean
  grantId: string
  providers: Array<{
    id: string
    vendor: string
    protocol: string
    modelCount: number
  }>
  acpAgents: Array<{ id: string; name: string; available: boolean }>
}

export type ComputeShareBoundPeer = {
  nodeId: string
  name: string
  online: boolean
  boundAt: string
}

export type ComputeShareRecord = {
  id: string
  name: string
  enabled: boolean
  providerIds: string[]
  acpIds: string[]
  key: string
  keyCode: string
  keyExpiresAt: string
  keyExpired: boolean
  boundPeers: ComputeShareBoundPeer[]
  createdAt: string
  updatedAt: string
}

export type ComputeShareState = {
  records: ComputeShareRecord[]
  providerIds: string[]
  acpIds: string[]
  updatedAt: string
  providers: Array<{
    id: string
    vendor: string
    baseUrl: string
    hasApiKey: boolean
    enabled: boolean
    modelCount: number
    protocol: string
  }>
  acpAgents: Array<{ id: string; name: string; available: boolean }>
  peers: ComputeSharePeer[]
}

export type ComputeShareKey = {
  code: string
  pairUri: string
  expiresAt: string
  scopes: string[]
}

function parseComputeShareRecord(item: unknown): ComputeShareRecord | null {
  if (!item || typeof item !== 'object') return null
  const row = item as Row
  const id = typeof row.id === 'string' ? row.id : ''
  if (!id) return null
  const rawBound = Array.isArray(row.bound_peers) ? row.bound_peers : []
  return {
    id,
    name: typeof row.name === 'string' && row.name ? row.name : id,
    enabled: row.enabled !== false,
    providerIds: stringList(row.provider_ids),
    acpIds: stringList(row.acp_ids),
    key: typeof row.key === 'string' ? row.key : '',
    keyCode: typeof row.key_code === 'string' ? row.key_code : '',
    keyExpiresAt: typeof row.key_expires_at === 'string' ? row.key_expires_at : '',
    keyExpired: row.key_expired === true,
    boundPeers: rawBound.flatMap((bp) => {
      if (!bp || typeof bp !== 'object') return []
      const bpr = bp as Row
      const nodeId = typeof bpr.node_id === 'string' ? bpr.node_id : ''
      if (!nodeId) return []
      return [
        {
          nodeId,
          name: typeof bpr.name === 'string' && bpr.name ? bpr.name : nodeId.slice(0, 10),
          online: bpr.online === true,
          boundAt: typeof bpr.bound_at === 'string' ? bpr.bound_at : '',
        },
      ]
    }),
    createdAt: typeof row.created_at === 'string' ? row.created_at : '',
    updatedAt: typeof row.updated_at === 'string' ? row.updated_at : '',
  }
}

export async function getComputeShare(options?: { refresh?: boolean }): Promise<ComputeShareState> {
  const path = options?.refresh ? '/api/compute-share?refresh=1' : '/api/compute-share'
  const response = await fetch(apiUrl(path), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '算力分享没有读到'))
  const body = (await response.json()) as Row
  const rawRecords = Array.isArray(body.records) ? body.records : []
  const providers = Array.isArray(body.providers) ? body.providers : []
  const acpAgents = Array.isArray(body.acp_agents) ? body.acp_agents : []
  const peers = Array.isArray(body.peers) ? body.peers : []
  return {
    records: rawRecords
      .map(parseComputeShareRecord)
      .filter((r): r is ComputeShareRecord => r !== null),
    providerIds: stringList(body.provider_ids),
    acpIds: stringList(body.acp_ids),
    updatedAt: typeof body.updated_at === 'string' ? body.updated_at : '',
    providers: providers.flatMap((item) => {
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
          enabled: row.enabled !== false,
          modelCount: typeof row.model_count === 'number' ? row.model_count : 0,
          protocol: typeof row.protocol === 'string' ? row.protocol : '',
        },
      ]
    }),
    acpAgents: acpAgents.flatMap((item) => {
      if (!item || typeof item !== 'object') return []
      const row = item as Row
      const id = typeof row.id === 'string' ? row.id : ''
      if (!id) return []
      return [
        {
          id,
          name: typeof row.name === 'string' && row.name ? row.name : id,
          available: row.available === true,
        },
      ]
    }),
    peers: peers.flatMap((item) => {
      if (!item || typeof item !== 'object') return []
      const row = item as Row
      const nodeId = typeof row.node_id === 'string' ? row.node_id : ''
      if (!nodeId) return []
      const peerProviders = Array.isArray(row.providers) ? row.providers : []
      const peerAcps = Array.isArray(row.acp_agents) ? row.acp_agents : []
      return [
        {
          nodeId,
          name: typeof row.name === 'string' && row.name ? row.name : '共享设备',
          os: typeof row.os === 'string' ? row.os : '',
          online: row.online === true,
          computeOnly: row.compute_only === true,
          grantId: typeof row.grant_id === 'string' ? row.grant_id : '',
          providers: peerProviders.flatMap((p) => {
            if (!p || typeof p !== 'object') return []
            const pr = p as Row
            const pid = typeof pr.id === 'string' ? pr.id : ''
            if (!pid) return []
            return [
              {
                id: pid,
                vendor: typeof pr.vendor === 'string' ? pr.vendor : '',
                protocol: typeof pr.protocol === 'string' ? pr.protocol : '',
                modelCount: typeof pr.model_count === 'number' ? pr.model_count : 0,
              },
            ]
          }),
          acpAgents: peerAcps.flatMap((a) => {
            if (!a || typeof a !== 'object') return []
            const ar = a as Row
            const aid = typeof ar.id === 'string' ? ar.id : ''
            if (!aid) return []
            return [
              {
                id: aid,
                name: typeof ar.name === 'string' && ar.name ? ar.name : aid,
                available: ar.available === true,
              },
            ]
          }),
        },
      ]
    }),
  }
}

export async function saveComputeShare(providerIds: string[], acpIds: string[]): Promise<void> {
  const response = await fetch(apiUrl('/api/compute-share'), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ provider_ids: providerIds, acp_ids: acpIds }),
  })
  if (!response.ok) throw new Error(await readError(response, '保存算力分享失败'))
}

export async function createComputeShareKey(
  providerIds: string[],
  acpIds: string[],
): Promise<ComputeShareKey> {
  const response = await fetch(apiUrl('/api/compute-share/key'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ provider_ids: providerIds, acp_ids: acpIds }),
  })
  if (!response.ok) throw new Error(await readError(response, '生成算力分享密钥失败'))
  const body = (await response.json()) as Row
  return {
    code: typeof body.code === 'string' ? body.code : '',
    pairUri: typeof body.pair_uri === 'string' ? body.pair_uri : '',
    expiresAt: typeof body.expires_at === 'string' ? body.expires_at : '',
    scopes: stringList(body.scopes),
  }
}

export async function createComputeShareRecord(input: {
  name?: string
  providerIds: string[]
  acpIds: string[]
  enabled?: boolean
}): Promise<ComputeShareRecord> {
  const response = await fetchWithTimeout(
    apiUrl('/api/compute-share/records'),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({
        name: input.name?.trim() || undefined,
        provider_ids: input.providerIds,
        acp_ids: input.acpIds,
        enabled: input.enabled ?? true,
      }),
    },
    15_000,
    '生成算力分享密钥超时，请检查 Mesh 连接状态后重试',
  )
  if (!response.ok) throw new Error(await readError(response, '新增算力分享失败'))
  const body = (await response.json()) as Row
  const parsed = parseComputeShareRecord(body.record)
  if (!parsed) throw new Error('新增算力分享返回数据无效')
  return parsed
}

export async function updateComputeShareRecord(
  id: string,
  patch: {
    name?: string
    enabled?: boolean
    providerIds?: string[]
    acpIds?: string[]
  },
): Promise<ComputeShareRecord> {
  const response = await fetchWithTimeout(
    apiUrl(`/api/compute-share/records/${encodeURIComponent(id)}`),
    {
      method: 'PATCH',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({
        ...(patch.name !== undefined ? { name: patch.name } : {}),
        ...(patch.enabled !== undefined ? { enabled: patch.enabled } : {}),
        ...(patch.providerIds !== undefined ? { provider_ids: patch.providerIds } : {}),
        ...(patch.acpIds !== undefined ? { acp_ids: patch.acpIds } : {}),
      }),
    },
    10_000,
    '保存算力分享超时，请稍后重试',
  )
  if (!response.ok) throw new Error(await readError(response, '更新算力分享失败'))
  const body = (await response.json()) as Row
  const parsed = parseComputeShareRecord(body.record)
  if (!parsed) throw new Error('更新算力分享返回数据无效')
  return parsed
}

export async function rotateComputeShareRecordKey(id: string): Promise<ComputeShareRecord> {
  const response = await fetchWithTimeout(
    apiUrl(`/api/compute-share/records/${encodeURIComponent(id)}/rotate-key`),
    {
      method: 'POST',
      headers: jsonHeaders,
    },
    15_000,
    '刷新分享密钥超时，请检查 Mesh 连接状态后重试',
  )
  if (!response.ok) throw new Error(await readError(response, '刷新分享密钥失败'))
  const body = (await response.json()) as Row
  const parsed = parseComputeShareRecord(body.record)
  if (!parsed) throw new Error('刷新分享密钥返回数据无效')
  return parsed
}

export async function deleteComputeShareRecord(id: string): Promise<void> {
  const response = await fetchWithTimeout(
    apiUrl(`/api/compute-share/records/${encodeURIComponent(id)}`),
    {
      method: 'DELETE',
      headers: jsonHeaders,
    },
    10_000,
    '删除算力分享超时，请稍后重试',
  )
  if (!response.ok) throw new Error(await readError(response, '删除算力分享失败'))
}

export async function revokeComputeShare(): Promise<void> {
  const response = await fetch(apiUrl('/api/compute-share'), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '关闭算力分享失败'))
}

function stringList(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string' && item.length > 0) : []
}

function parseProviderOAuthSummary(raw: unknown): LlmProviderOAuthSummary | undefined {
  if (!raw || typeof raw !== 'object') return undefined
  const row = raw as Row
  if (typeof row.connected !== 'boolean') return undefined
  return {
    connected: row.connected,
    vendor: typeof row.vendor === 'string' ? row.vendor : 'openai',
    accountEmail: typeof row.account_email === 'string' && row.account_email ? row.account_email : undefined,
    accountName: typeof row.account_name === 'string' && row.account_name ? row.account_name : undefined,
    hasDirectUsage: row.has_direct_usage === true,
    expiresAt: typeof row.expires_at === 'string' && row.expires_at ? row.expires_at : undefined,
    needsReauth: row.needs_reauth === true,
  }
}

function parseLlmProviderView(row: Row, fallback?: Partial<LlmProviderInput>): LlmProviderView | null {
  const id = typeof row.id === 'string' && row.id ? row.id : fallback?.id ?? ''
  if (!id) return null
  const hasApiKey = row.has_api_key === true
  const oauth = parseProviderOAuthSummary(row.oauth)
  const rawMode = typeof row.auth_mode === 'string' ? row.auth_mode : ''
  const authMode: LlmProviderAuthMode =
    rawMode === 'api_key' || rawMode === 'oauth' || rawMode === 'none'
      ? rawMode
      : hasApiKey
        ? 'api_key'
        : oauth?.connected
          ? 'oauth'
          : 'none'
  return {
    id,
    vendor: typeof row.vendor === 'string' ? row.vendor : fallback?.vendor ?? '',
    baseUrl: typeof row.base_url === 'string' ? row.base_url : fallback?.base_url ?? '',
    hasApiKey,
    authMode,
    oauth,
    defaultProtocol: parseLlmProtocol(row.default_protocol ?? fallback?.default_protocol),
    enabled: row.enabled !== false,
  }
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
    const parsed = parseLlmProviderView(item as Row)
    return parsed ? [parsed] : []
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
  return (
    parseLlmProviderView(row, input) ?? {
      id: input.id,
      vendor: input.vendor,
      baseUrl: input.base_url,
      hasApiKey: Boolean(input.api_key),
      authMode: input.api_key ? 'api_key' : 'none',
      defaultProtocol: input.default_protocol,
      enabled: input.enabled,
    }
  )
}

export async function startOpenAiOAuth(input?: {
  provider_id?: string
  base_url?: string
  default_protocol?: LlmProtocol
  enabled?: boolean
}): Promise<StartOpenAiOAuthResult> {
  const response = await fetch(apiUrl('/api/llm/providers/oauth/openai/start'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input ?? {}),
  })
  if (!response.ok) throw new Error(await readError(response, '发起 OpenAI 登录失败'))
  const body = (await response.json()) as Row
  return {
    flowId: typeof body.flow_id === 'string' ? body.flow_id : '',
    providerId: typeof body.provider_id === 'string' ? body.provider_id : 'openai',
    authorizeUrl: typeof body.authorize_url === 'string' ? body.authorize_url : '',
    redirectUri: typeof body.redirect_uri === 'string' ? body.redirect_uri : '',
    expiresInSecs: typeof body.expires_in_secs === 'number' ? body.expires_in_secs : 300,
  }
}

function parseOpenAiOAuthStatus(body: Row): OpenAiOAuthStatusReport {
  const rawStatus = typeof body.status === 'string' ? body.status : 'failed'
  const status: OpenAiOAuthFlowStatus =
    rawStatus === 'pending' ||
    rawStatus === 'succeeded' ||
    rawStatus === 'failed' ||
    rawStatus === 'expired' ||
    rawStatus === 'cancelled'
      ? rawStatus
      : 'failed'
  return {
    flowId: typeof body.flow_id === 'string' ? body.flow_id : '',
    providerId: typeof body.provider_id === 'string' ? body.provider_id : 'openai',
    status,
    error: typeof body.error === 'string' ? body.error : '',
    oauth: parseProviderOAuthSummary(body.oauth),
    provider:
      body.provider && typeof body.provider === 'object'
        ? parseLlmProviderView(body.provider as Row) ?? undefined
        : undefined,
  }
}

export async function getOpenAiOAuthStatus(flowId: string): Promise<OpenAiOAuthStatusReport> {
  const response = await fetch(
    apiUrl(`/api/llm/providers/oauth/openai/status/${encodeURIComponent(flowId)}`),
    {
      headers: jsonHeaders,
      cache: 'no-store',
    },
  )
  if (!response.ok) throw new Error(await readError(response, '查询 OpenAI 登录状态失败'))
  return parseOpenAiOAuthStatus((await response.json()) as Row)
}

export async function completeOpenAiOAuth(
  flowId: string,
  callbackUrl: string,
): Promise<OpenAiOAuthStatusReport> {
  const response = await fetch(apiUrl('/api/llm/providers/oauth/openai/complete'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ flow_id: flowId, callback_url: callbackUrl }),
  })
  if (!response.ok) throw new Error(await readError(response, '提交 OpenAI 回调链接失败'))
  return parseOpenAiOAuthStatus((await response.json()) as Row)
}

export async function cancelOpenAiOAuth(flowId: string): Promise<void> {
  await fetch(apiUrl(`/api/llm/providers/oauth/openai/cancel/${encodeURIComponent(flowId)}`), {
    method: 'POST',
    headers: jsonHeaders,
  }).catch(() => {})
}

export async function logoutProviderOAuth(
  providerId: string,
): Promise<{ loggedOut: boolean; provider?: LlmProviderView }> {
  const response = await fetch(
    apiUrl(`/api/llm/providers/${encodeURIComponent(providerId)}/oauth/logout`),
    {
      method: 'POST',
      headers: jsonHeaders,
    },
  )
  if (!response.ok) throw new Error(await readError(response, '退出 OpenAI 登录失败'))
  const body = (await response.json()) as Row
  return {
    loggedOut: body.logged_out === true,
    provider:
      body.provider && typeof body.provider === 'object'
        ? parseLlmProviderView(body.provider as Row) ?? undefined
        : undefined,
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

export type LlmModelGroup = {
  id: string
  name: string
  description: string
  members: string[]
  capability_tags: string[]
  fallback_policy: 'same_group_only' | 'allow_cross_group' | 'fallback_group'
  fallback_group: string
  enabled: boolean
}

export type LlmModelGroupInput = {
  id: string
  name: string
  description: string
  members: string[]
  capability_tags: string[]
  fallback_policy: LlmModelGroup['fallback_policy']
  fallback_group: string
  enabled: boolean
}

export async function listLlmModelGroups(): Promise<LlmModelGroup[]> {
  const response = await fetch(apiUrl('/api/llm/model-groups'), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '能力分组没有读到'))
  const body = (await response.json()) as Row
  const raw = Array.isArray(body.groups) ? body.groups : []
  return raw.flatMap((item) => {
    if (!item || typeof item !== 'object') return []
    const row = item as Row
    const id = typeof row.id === 'string' ? row.id : ''
    if (!id) return []
    const policyRaw = typeof row.fallback_policy === 'string' ? row.fallback_policy : ''
    const policy: LlmModelGroup['fallback_policy'] =
      policyRaw === 'allow_cross_group' || policyRaw === 'fallback_group' ? policyRaw : 'same_group_only'
    return [
      {
        id,
        name: typeof row.name === 'string' ? row.name : id,
        description: typeof row.description === 'string' ? row.description : '',
        members: Array.isArray(row.members)
          ? row.members.filter((m): m is string => typeof m === 'string')
          : [],
        capability_tags: Array.isArray(row.capability_tags)
          ? row.capability_tags.filter((t): t is string => typeof t === 'string')
          : [],
        fallback_policy: policy,
        fallback_group: typeof row.fallback_group === 'string' ? row.fallback_group : '',
        enabled: row.enabled !== false,
      },
    ]
  })
}

export async function upsertLlmModelGroup(input: LlmModelGroupInput): Promise<void> {
  const response = await fetch(apiUrl('/api/llm/model-groups'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) throw new Error(await readError(response, '保存能力分组失败'))
}

export async function deleteLlmModelGroup(id: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/llm/model-groups/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok && response.status !== 404) {
    throw new Error(await readError(response, '删除能力分组失败'))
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
  images?: Array<{ mime_type: string; data_base64: string }>,
) {
  const sessionId = normalizeSessionForNext(agent, session)
  const attachmentPaths = extractUploadedImagePaths(message)
  const originDevice = await resolveLocalOriginDevice().catch(() => null)
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/chat`), {
    method: 'POST',
    headers: {
      accept: 'text/event-stream',
      'content-type': 'application/json',
      'x-astmora-device': deviceId(),
      ...(originDevice?.deviceId ? { 'x-astmora-origin-device-id': originDevice.deviceId } : {}),
      ...(originDevice?.platform ? { 'x-astmora-origin-platform': originDevice.platform } : {}),
    },
    body: JSON.stringify({
      message,
      session_id: sessionId,
      interrupt,
      ...(steer ? { steer: true } : {}),
      ...(attachmentPaths.length > 0 ? { attachment_paths: attachmentPaths } : {}),
      ...(images && images.length > 0 ? { images } : {}),
      ...(originDevice?.deviceId ? { origin_device_id: originDevice.deviceId } : {}),
      ...(originDevice?.deviceName ? { origin_device_name: originDevice.deviceName } : {}),
      ...(originDevice?.platform ? { origin_platform: originDevice.platform } : {}),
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
  const originDevice = await resolveLocalOriginDevice().catch(() => null)
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/steer`), {
    method: 'POST',
    headers: {
      ...jsonHeaders,
      'content-type': 'application/json',
      'x-astmora-device': deviceId(),
      ...(originDevice?.deviceId ? { 'x-astmora-origin-device-id': originDevice.deviceId } : {}),
      ...(originDevice?.platform ? { 'x-astmora-origin-platform': originDevice.platform } : {}),
    },
    body: JSON.stringify({
      message,
      session_id: sessionId,
      ...(attachmentPaths.length > 0 ? { attachment_paths: attachmentPaths } : {}),
      ...(originDevice?.deviceId ? { origin_device_id: originDevice.deviceId } : {}),
      ...(originDevice?.deviceName ? { origin_device_name: originDevice.deviceName } : {}),
      ...(originDevice?.platform ? { origin_platform: originDevice.platform } : {}),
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

export const GOVERNANCE_AGENT_IDS = ['audit-officer', 'gate-officer', 'build-officer'] as const

const LEGACY_GOVERNANCE_ALIASES: Record<string, (typeof GOVERNANCE_AGENT_IDS)[number]> = {
  'audit-officer': 'audit-officer',
  'triad:reviewer': 'audit-officer',
  'triad-reviewer': 'audit-officer',
  'gate-officer': 'gate-officer',
  'triad:guardian': 'gate-officer',
  'triad-guardian': 'gate-officer',
  'build-officer': 'build-officer',
  'triad:builder': 'build-officer',
  'triad-builder': 'build-officer',
}

export function canonicalGovernanceAgentId(id?: string | null): string | null {
  if (!id) return null
  return LEGACY_GOVERNANCE_ALIASES[id.trim().toLowerCase()] ?? null
}

export function isGovernanceAgentId(id?: string | null): boolean {
  return canonicalGovernanceAgentId(id) !== null
}

export type GatekeeperState = 'direct_to_user' | 'hub_reviewing' | 'hub_resolved' | 'escalated_to_user'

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
  gatekeeper_state?: GatekeeperState
  hub_summary?: string | null
  hub_recommendation?: string | null
  resolved_by?: string | null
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
  gatekeeper_state?: GatekeeperState
  hub_summary?: string | null
  hub_recommendation?: string | null
  resolved_by?: string | null
}

export type HubGatekeeperPolicy = {
  enabled: boolean
  intercept_choices: boolean
  choice_timeout_secs: number
  intercept_approvals: boolean
  max_auto_approve_risk: 'low' | 'medium' | 'high'
  intercept_incidents: boolean
  notify_on_auto_decision: boolean
  approval_timeout_secs?: number
  incident_timeout_secs?: number
}

export type HubGatekeeperResponse = {
  policy: HubGatekeeperPolicy
  pending_choices_count: number
  pending_approvals_count: number
  recent_auto_count: number
}

export type HubDecisionRecord = {
  id: string
  kind: 'choice' | 'approval' | 'incident' | 'evolution' | string
  target_id: string
  source_agent_id: string
  summary: string
  status: 'auto_resolved' | 'escalated' | 'timed_out' | string
  decision_json: Record<string, unknown> | unknown
  rationale: string
  user_overridable: boolean
  created_at: string
  resolved_at?: string | null
}

export async function getHubGatekeeper(): Promise<HubGatekeeperResponse> {
  const response = await fetch(apiUrl('/api/hub/gatekeeper'), { headers: jsonHeaders, cache: 'no-store' })
  if (!response.ok) throw new Error(await readError(response, '读取中枢守护策略失败'))
  return (await response.json()) as HubGatekeeperResponse
}

export async function updateHubGatekeeper(
  patch: Partial<HubGatekeeperPolicy>,
): Promise<{ policy: HubGatekeeperPolicy }> {
  const response = await fetch(apiUrl('/api/hub/gatekeeper'), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(patch),
  })
  if (!response.ok) throw new Error(await readError(response, '保存中枢守护策略失败'))
  return (await response.json()) as { policy: HubGatekeeperPolicy }
}

export async function listHubDecisions(params?: {
  limit?: number
  kind?: string
}): Promise<{ items: HubDecisionRecord[]; total: number }> {
  const qs = new URLSearchParams()
  if (typeof params?.limit === 'number') qs.set('limit', String(params.limit))
  if (params?.kind) qs.set('kind', params.kind)
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const response = await fetch(apiUrl(`/api/hub/decisions${suffix}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) return { items: [], total: 0 }
  return (await response.json()) as { items: HubDecisionRecord[]; total: number }
}

export type HubAutonomyPolicy = {
  enabled: boolean
  fixed_brain_windows?: boolean
  sensor_interval_secs: number
  self_heal_cooldown_secs?: number
  cycle_timeout_secs: number
  max_dirty_files_before_freeze?: number
  allow_self_evolution?: boolean
  auto_promote_long_term?: boolean
  proactive_patrol_enabled?: boolean
  proactive_patrol_idle_mins?: number
  proactive_patrol_daily_cap?: number
  research_model?: string | null
  dispatch_model?: string | null
  action_model?: string | null
  forge_model?: string | null
  ops_model?: string | null
  brain_max_hot_entries?: number
}

export type HubBrainStatus = {
  session_id: string
  role: 'research' | 'dispatch' | 'action' | 'forge' | 'ops' | string | null
  label: string
  goal: string
  exists: boolean
  running: boolean
  queued_count: number
  active_directive: {
    id: string
    title: string
    status: string
    started_at?: string | null
  } | null
  engine: Record<string, unknown>
  policy_model?: string | null
  session_model?: string | null
  entry_count: number
}

export type HubForkStatus = {
  session_id: string
  parent_session_id: string
  role: 'research' | 'action' | 'forge' | 'general' | string | null
  label: string
  capability?: string | null
  goal: string
  status: 'running' | 'completed' | 'failed' | 'cancelled' | string
  running: boolean
  summary?: string | null
  error?: string | null
  started_at: string
  finished_at?: string | null
}

export type HubBranchFact = {
  key: string
  value: string
  durable: boolean
}

export type HubBranchMergeRecord = {
  id: string
  agent_id: string
  parent_session_id: string
  branch_session_id: string
  role: string
  status: 'done' | 'failed' | 'waiting_decision' | string
  merge_mode: 'report' | 'silent' | string
  summary: string
  facts: HubBranchFact[]
  artifacts: string[]
  consolidated: boolean
  consolidation_reason: string
  created_at: string
}

export type HubSharedFactRecord = {
  id: string
  scope: string
  fact_key: string
  value: string
  source_session_id: string
  durable: boolean
  updated_at: string
}

export type HubDirectiveRecord = {
  id: string
  target_brain: string
  title: string
  goal: string
  priority: number
  status: string
  summary?: string | null
  artifacts?: string[]
  error?: string | null
  source?: string | null
  created_at: string
  started_at?: string | null
  finished_at?: string | null
  updated_at: string
}

export type HubBrainsStatusResponse = {
  agent_id?: string
  brains: HubBrainStatus[]
  forks?: HubForkStatus[]
  recent_merges?: HubBranchMergeRecord[]
  shared_facts?: HubSharedFactRecord[]
  unconsolidated_merges?: number
  active_count: number
  active_directives: HubDirectiveRecord[]
  pending_events_count: number
}

export type HubMainEventRecord = {
  id: string
  kind: string
  source_brain: string
  directive_id: string
  title: string
  summary: string
  severity: string
  status: string
  created_at: string
  digested_at?: string | null
}

export type HubAutonomyStatusResponse = {
  policy: HubAutonomyPolicy
  brains?: HubBrainStatus[]
  active_directives?: HubDirectiveRecord[]
  pending_events_count?: number
  sensor: {
    llm_all_degraded: boolean
    llm_healthy_models: string[]
    recent_incident_timeouts: number
    recent_friction_count: number
    health_alerts: string[]
    dirty_repo_debts?: Array<{ repo: string; dirty_files: number }>
    feature_freeze_active?: boolean
    feature_freeze_reasons?: string[]
    actionable_self_heal_alerts?: string[]
  }
  mind_files: Array<{
    name: string
    size_bytes: number
    updated_at: string
    canonical: boolean
  }>
}

export type AutonomyGeneRecord = {
  gene_id: string
  kind: string
  target_scope: string
  target_ref: string
  title: string
  summary: string
  content_markdown: string
  tags: string[]
  status: string
  inject_count: number
  positive_hits: number
  negative_hits: number
  created_at: string
  updated_at: string
}

export type AutonomyEvolutionRunRecord = {
  id: string
  trigger_reason: string
  proposal_kind: string
  proposal_title: string
  guardian_verdict: string
  guardian_note: string
  gene_id?: string | null
  staging_job_id?: string | null
  status: string
  duration_ms: number
  created_at: string
  updated_at: string
}

export type AutonomyDailyFitness = {
  day: string
  jobs_total: number
  jobs_done: number
  jobs_first_pass: number
  jobs_self_healed: number
  jobs_failed: number
  jobs_suspended: number
  first_pass_rate: number
  self_heal_rate: number
  friction_events: number
  tool_calls: number
  friction_rate: number
  genes_promoted: number
  genes_active: number
  genes_demoted: number
  learning_roi: number
  updated_at: string
}

export type EvolutionProposalRecord = {
  id: string
  category: string
  title: string
  summary: string
  evidence_markdown: string
  action_plan: string
  target_agent_id: string
  work_dir: string
  expected_benefit: string
  risk_level: 'low' | 'medium' | 'high' | string
  source_brain: string
  dedup_key: string
  status:
    | 'pending'
    | 'approved'
    | 'executed'
    | 'verified'
    | 'verification_failed'
    | 'failed'
    | 'dismissed'
    | 'deferred'
    | string
  linked_job_id?: string | null
  decision_note: string
  supersedes_gene_id?: string | null
  outcome_summary?: string
  completed_at?: string | null
  verified_at?: string | null
  verification_note?: string
  created_at: string
  updated_at: string
}

export type AutonomyPatrolStats = {
  enabled: boolean
  idle_mins: number
  daily_cap: number
  today_count: number
  last_patrol_at?: string | null
}

export type AutonomyOverviewResponse = {
  sensor: {
    energy: 'green' | 'yellow' | 'red' | 'draining' | string
    energy_reason: string
    recent_friction_6h: number
    active_genes: number
    queues?: {
      immediate_queued?: number
      scheduled_queued?: number
      long_term_queued?: number
      running?: number
      suspended?: number
      golden_unharvested?: number
    }
  }
  today_fitness: AutonomyDailyFitness | null
  recent_evolution_runs: AutonomyEvolutionRunRecord[]
  active_genes: AutonomyGeneRecord[]
  pending_proposals?: EvolutionProposalRecord[]
  recently_executed_proposals?: EvolutionProposalRecord[]
  patrol?: AutonomyPatrolStats
}

export async function getAutonomyOverview(): Promise<AutonomyOverviewResponse> {
  const response = await fetch(apiUrl('/api/autonomy/overview'), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '自治总览没有读到'))
  return (await response.json()) as AutonomyOverviewResponse
}

export async function triggerAutonomyEvolution(
  reason = 'manual_ui_trigger',
): Promise<{ run: AutonomyEvolutionRunRecord }> {
  const response = await fetch(apiUrl('/api/autonomy/evolution/run'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
    body: JSON.stringify({ reason }),
  })
  if (!response.ok) throw new Error(await readError(response, '自治总览没有读到'))
  return (await response.json()) as { run: AutonomyEvolutionRunRecord }
}

export async function triggerBackbrainPatrol(
  reason = 'manual_ui_patrol',
  force = true,
): Promise<{ ok: boolean; dispatched: boolean; reason?: string; directive_id?: string }> {
  const response = await fetch(apiUrl('/api/autonomy/evolution/patrol'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
    body: JSON.stringify({ reason, force }),
  })
  if (!response.ok) throw new Error(await readError(response, '触发后脑动态巡检失败'))
  return (await response.json()) as {
    ok: boolean
    dispatched: boolean
    reason?: string
    directive_id?: string
  }
}

export async function approveEvolutionProposal(
  proposalId: string,
  note?: string,
): Promise<{ ok: boolean; proposal: EvolutionProposalRecord }> {
  const response = await fetch(
    apiUrl(`/api/autonomy/proposals/${encodeURIComponent(proposalId)}/approve`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
      body: JSON.stringify({ note }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '批准建设建议失败'))
  return (await response.json()) as { ok: boolean; proposal: EvolutionProposalRecord }
}

export async function dismissEvolutionProposal(
  proposalId: string,
  options?: { defer?: boolean; note?: string },
): Promise<{ ok: boolean; proposal: EvolutionProposalRecord }> {
  const response = await fetch(
    apiUrl(`/api/autonomy/proposals/${encodeURIComponent(proposalId)}/dismiss`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
      body: JSON.stringify({ defer: options?.defer ?? false, note: options?.note }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '忽略建设建议失败'))
  return (await response.json()) as { ok: boolean; proposal: EvolutionProposalRecord }
}

export async function verifyEvolutionProposal(
  proposalId: string,
  options?: { verified?: boolean; note?: string },
): Promise<{ ok: boolean; proposal: EvolutionProposalRecord }> {
  const response = await fetch(
    apiUrl(`/api/autonomy/proposals/${encodeURIComponent(proposalId)}/verify`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
      body: JSON.stringify({ verified: options?.verified ?? true, note: options?.note }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '验收建设建议失败'))
  return (await response.json()) as { ok: boolean; proposal: EvolutionProposalRecord }
}

export async function rollbackAutonomyGene(geneId: string): Promise<{ gene: AutonomyGeneRecord }> {
  const response = await fetch(
    apiUrl(`/api/autonomy/genes/${encodeURIComponent(geneId)}/rollback`),
    {
      method: 'POST',
      headers: jsonHeaders,
    },
  )
  if (!response.ok) throw new Error(await readError(response, '自治总览没有读到'))
  return (await response.json()) as { gene: AutonomyGeneRecord }
}

export async function getHubAutonomy(): Promise<HubAutonomyStatusResponse> {
  const response = await fetch(apiUrl('/api/hub/autonomy'), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '读取中枢自主大脑状态失败'))
  return (await response.json()) as HubAutonomyStatusResponse
}

export async function updateHubAutonomy(
  patch: Partial<HubAutonomyPolicy>,
): Promise<{ policy: HubAutonomyPolicy }> {
  const response = await fetch(apiUrl('/api/hub/autonomy'), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(patch),
  })
  if (!response.ok) throw new Error(await readError(response, '保存中枢自主大脑策略失败'))
  return (await response.json()) as { policy: HubAutonomyPolicy }
}

export async function pulseHubAutonomy(body?: {
  mode?:
    | 'ops'
    | 'dispatch'
    | 'research'
    | 'evolve'
    | 'self_heal'
    | 'tactical_plan'
    | 'self_reflect'
    | 'strategic_explore'
  force?: boolean
  wait?: boolean
  reason?: string
}): Promise<Record<string, unknown>> {
  const response = await fetch(apiUrl('/api/hub/autonomy/pulse'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(body ?? {}),
  })
  if (!response.ok) throw new Error(await readError(response, '触发中枢自主脉冲失败'))
  return (await response.json()) as Record<string, unknown>
}

export async function getHubBrains(agentId?: string): Promise<HubBrainsStatusResponse> {
  const aid = agentId?.trim()
  const qs = aid && aid !== 'intelligence-hub' ? `?agent_id=${encodeURIComponent(aid)}` : ''
  const response = await fetch(apiUrl(`/api/hub/brains${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '读取执行脑状态失败'))
  return (await response.json()) as HubBrainsStatusResponse
}

export async function stopHubBrain(
  brainId: string,
  reason?: string,
  agentId?: string,
): Promise<Record<string, unknown>> {
  const body: Record<string, string> = {}
  if (reason) body.reason = reason
  const aid = agentId?.trim()
  if (aid && aid !== 'intelligence-hub') body.agent_id = aid
  const response = await fetch(apiUrl(`/api/hub/brains/${encodeURIComponent(brainId)}/stop`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(body),
  })
  if (!response.ok) throw new Error(await readError(response, '停止执行脑失败'))
  return (await response.json()) as Record<string, unknown>
}

export async function listHubDirectives(params?: {
  brain?: string
  status?: string
  limit?: number
}): Promise<{ items: HubDirectiveRecord[]; total: number }> {
  const qs = new URLSearchParams()
  if (params?.brain) qs.set('brain', params.brain)
  if (params?.status) qs.set('status', params.status)
  if (typeof params?.limit === 'number') qs.set('limit', String(params.limit))
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const response = await fetch(apiUrl(`/api/hub/directives${suffix}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) return { items: [], total: 0 }
  return (await response.json()) as { items: HubDirectiveRecord[]; total: number }
}

export async function cancelHubDirective(
  id: string,
  reason?: string,
): Promise<Record<string, unknown>> {
  const response = await fetch(apiUrl(`/api/hub/directives/${encodeURIComponent(id)}/cancel`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(reason ? { reason } : {}),
  })
  if (!response.ok) throw new Error(await readError(response, '取消中枢指令失败'))
  return (await response.json()) as Record<string, unknown>
}

export async function listHubInbox(params?: {
  status?: string
  includeSilent?: boolean
  limit?: number
}): Promise<{ items: HubMainEventRecord[]; total: number }> {
  const qs = new URLSearchParams()
  if (params?.status) qs.set('status', params.status)
  if (typeof params?.includeSilent === 'boolean') {
    qs.set('include_silent', String(params.includeSilent))
  }
  if (typeof params?.limit === 'number') qs.set('limit', String(params.limit))
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const response = await fetch(apiUrl(`/api/hub/inbox${suffix}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) return { items: [], total: 0 }
  return (await response.json()) as { items: HubMainEventRecord[]; total: number }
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
  nodeId?: string
  agentId?: string
  agentName?: string
  typing?: boolean
  expiresAt?: string
  error?: string
  groupName?: string
  senderName?: string
  preview?: string
  mentionedMe?: boolean
  muted?: boolean
  selfSent?: boolean
  searchCount?: number
  toolCount?: number
  activeTool?: string
  toolPreview?: string
  startedAt?: string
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
  /** Fired when Intelligence Hub gatekeeper policy or decision state updates. */
  onHubGatekeeper?: () => void
  /** Fired when Intelligence Hub execution brains or directive bus state updates. */
  onHubBrains?: (payload: HubBrainsStatusResponse) => void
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
      let hubGatekeeperChanged = false
      let hubBrainsChanged = false
      let hubBrainsPayload: HubBrainsStatusResponse | undefined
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
          } else if (row.type === 'hub_gatekeeper') {
            hubGatekeeperChanged = true
          } else if (row.type === 'hub_brains') {
            hubBrainsChanged = true
            if (row.payload && typeof row.payload === 'object') {
              hubBrainsPayload = row.payload as HubBrainsStatusResponse
            }
          } else if (row.type === 'group') {
            groupSignal = {
              event: typeof row.event === 'string' ? row.event : 'updated',
              groupId: typeof row.group_id === 'string' ? row.group_id : '',
              seq: typeof row.seq === 'number' ? row.seq : undefined,
              nodeId: typeof row.node_id === 'string' ? row.node_id : undefined,
              agentId: typeof row.agent_id === 'string' ? row.agent_id : undefined,
              agentName: typeof row.agent_name === 'string' ? row.agent_name : undefined,
              typing: typeof row.typing === 'boolean' ? row.typing : undefined,
              expiresAt: typeof row.expires_at === 'string' ? row.expires_at : undefined,
              error: typeof row.error === 'string' ? row.error : undefined,
              groupName: typeof row.group_name === 'string' ? row.group_name : undefined,
              senderName: typeof row.sender_name === 'string' ? row.sender_name : undefined,
              preview: typeof row.preview === 'string' ? row.preview : undefined,
              mentionedMe: typeof row.mentioned_me === 'boolean' ? row.mentioned_me : undefined,
              muted: typeof row.muted === 'boolean' ? row.muted : undefined,
              selfSent: typeof row.self_sent === 'boolean' ? row.self_sent : undefined,
              searchCount: typeof row.search_count === 'number' ? row.search_count : undefined,
              toolCount: typeof row.tool_count === 'number' ? row.tool_count : undefined,
              activeTool: typeof row.active_tool === 'string' ? row.active_tool : undefined,
              toolPreview: typeof row.tool_preview === 'string' ? row.tool_preview : undefined,
              startedAt: typeof row.started_at === 'string' ? row.started_at : undefined,
              routing: parseDecisionRouting(row.routing),
            }
          } else if (row.type === 'voice_call' && row.call && typeof row.call === 'object') {
            if (typeof window !== 'undefined') {
              window.dispatchEvent(
                new CustomEvent('astmora:voice-call', {
                  detail: row.call,
                }),
              )
            }
          } else if (row.type === 'device_control' && row.payload && typeof row.payload === 'object') {
            if (typeof window !== 'undefined') {
              window.dispatchEvent(
                new CustomEvent('astmora:device-control', {
                  detail: row.payload,
                }),
              )
            }
          } else if (row.type === 'robot_profile' && row.profile && typeof row.profile === 'object') {
            if (typeof window !== 'undefined') {
              window.dispatchEvent(
                new CustomEvent('astmora:robot-profile', {
                  detail: row.profile,
                }),
              )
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
      if (hubGatekeeperChanged) {
        if (typeof window !== 'undefined') {
          window.dispatchEvent(new CustomEvent('astmora:hub-gatekeeper'))
        }
        options.onHubGatekeeper?.()
        return
      }
      if (hubBrainsChanged) {
        if (typeof window !== 'undefined') {
          window.dispatchEvent(
            new CustomEvent('astmora:hub-brains', { detail: hubBrainsPayload ?? null }),
          )
        }
        if (hubBrainsPayload) {
          options.onHubBrains?.(hubBrainsPayload)
        }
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
  taskId?: string
  projectId?: string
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
  updatedAt: string
}

export type WorkIssueEvent = {
  id: number
  issueId: number
  taskId?: string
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
  const id = asId(row.seq) ?? asId(row.id)
  const taskId = typeof row.id === 'string' && row.id ? row.id : undefined
  if (!id) return null
  const project =
    (typeof row.project_slug === 'string' && row.project_slug) ||
    (typeof row.project_name === 'string' && row.project_name) ||
    (typeof row.project === 'string' ? row.project : '')
  return {
    id,
    taskId,
    projectId: typeof row.project_id === 'string' && row.project_id ? row.project_id : undefined,
    kind: typeof row.kind === 'string' ? row.kind : '',
    status:
      (typeof row.workflow_status === 'string' && row.workflow_status) ||
      (typeof row.status === 'string' ? row.status : ''),
    title: typeof row.title === 'string' ? row.title : '',
    detail:
      typeof row.description === 'string'
        ? row.description
        : typeof row.detail === 'string'
          ? row.detail
          : '',
    project,
    source: typeof row.source === 'string' ? row.source : '',
    windowId: typeof row.window_id === 'string' ? row.window_id : '',
    handler: typeof row.handler === 'string' ? row.handler : '',
    note: typeof row.note === 'string' ? row.note : '',
    duplicateOf: asId(row.duplicate_of),
    blockedBy: asId(row.blocked_by),
    createdAt: typeof row.created_at === 'string' ? row.created_at : '',
    updatedAt:
      typeof row.updated_at === 'string' && row.updated_at
        ? row.updated_at
        : typeof row.created_at === 'string'
          ? row.created_at
          : '',
  }
}

function asWorkIssueEvent(value: unknown): WorkIssueEvent | null {
  if (!value || typeof value !== 'object') return null
  const row = value as Row
  const id = asId(row.id)
  const issueId = asId(row.task_seq) ?? asId(row.issue_id)
  if (!id || !issueId) return null
  return {
    id,
    issueId,
    taskId: typeof row.task_id === 'string' && row.task_id ? row.task_id : undefined,
    actor: typeof row.actor === 'string' ? row.actor : '',
    verb: typeof row.verb === 'string' ? row.verb : '',
    fromStatus: typeof row.from_status === 'string' ? row.from_status : '',
    toStatus: typeof row.to_status === 'string' ? row.to_status : '',
    note: typeof row.note === 'string' ? row.note : '',
    relatedId: asId(row.related_seq) ?? asId(row.related_id),
    createdAt: typeof row.created_at === 'string' ? row.created_at : '',
  }
}

async function readIssueError(response: Response, fallback: string) {
  const text = (await response.text()).trim()
  if (!text) return fallback
  try {
    const body = JSON.parse(text) as { error?: unknown; message?: unknown }
    if (typeof body.error === 'string' && body.error.trim()) return body.error
    if (typeof body.message === 'string' && body.message.trim()) return body.message
  } catch {
    return text
  }
  return text
}

export async function listWorkIssues(query: {
  status?: string
  kind?: string
  project?: string
  limit?: number
} = {}): Promise<WorkIssue[]> {
  const params = new URLSearchParams()
  if (query.kind) params.set('kind', query.kind)
  if (query.status) params.set('status', query.status)
  if (query.project) params.set('project', query.project)
  params.set('limit', String(query.limit ?? 200))
  const response = await fetch(apiUrl(`/api/projects/tasks?${params}`), { headers: jsonHeaders })
  if (response.status === 404) return []
  if (!response.ok) throw new Error(await readIssueError(response, '问题和任务没有读到'))
  const body: unknown = await response.json()
  if (!body || typeof body !== 'object') return []
  const items = (body as Row).tasks ?? (body as Row).items
  if (!Array.isArray(items)) return []
  return items.map(asWorkIssue).filter((item): item is WorkIssue => item !== null)
}

export async function fileWorkIssue(input: {
  kind: string
  title: string
  detail: string
  project: string
  windowId?: string
}): Promise<WorkIssue> {
  const payload = {
    kind: input.kind,
    title: input.title,
    description: input.detail,
    project: input.project,
    ...(input.windowId ? { window_id: input.windowId } : {}),
  }
  const response = await fetch(apiUrl('/api/projects/tasks'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!response.ok) throw new Error(await readIssueError(response, '没有记下'))
  const body: unknown = await response.json()
  const rawTask = body && typeof body === 'object' && 'task' in body ? (body as Row).task : body
  const item = asWorkIssue(rawTask)
  if (!item) throw new Error('没有记下')
  return item
}

export async function readWorkIssue(id: number | string): Promise<{ item: WorkIssue; events: WorkIssueEvent[] }> {
  const response = await fetch(apiUrl(`/api/projects/tasks/${encodeURIComponent(String(id))}`), {
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readIssueError(response, '这条没有读到'))
  const body: unknown = await response.json()
  if (!body || typeof body !== 'object') throw new Error('这条没有读到')
  const row = body as Row
  const item = asWorkIssue(row.task ?? row.item)
  if (!item) throw new Error('这条没有读到')
  const events = Array.isArray(row.events)
    ? row.events.map(asWorkIssueEvent).filter((event): event is WorkIssueEvent => event !== null)
    : []
  return { item, events }
}

export type WorkIssueAction = 'duplicate' | 'block' | 'unblock' | 'close' | 'reopen' | 'comment'

export async function relateWorkIssue(
  id: number | string,
  action: WorkIssueAction,
  relatedId?: number,
  note?: string,
): Promise<WorkIssue> {
  const response = await fetch(
    apiUrl(`/api/projects/tasks/${encodeURIComponent(String(id))}/relate`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({
        action,
        related_seq: relatedId ?? null,
        note: note && note.trim() ? note.trim() : null,
      }),
    },
  )
  if (!response.ok) throw new Error(await readIssueError(response, '关系没有记下'))
  const body: unknown = await response.json()
  const rawTask = body && typeof body === 'object' && 'task' in body ? (body as Row).task : body
  const item = asWorkIssue(rawTask)
  if (!item) throw new Error('关系没有记下')
  return item
}

export async function reviseWorkIssue(
  id: number | string,
  input: {
    title: string
    detail: string
    kind: string
    project: string
    handler: string
    status?: string
    note?: string
    actor?: string
  },
): Promise<WorkIssue> {
  const payload = {
    title: input.title,
    description: input.detail,
    kind: input.kind,
    handler: input.handler,
    ...(input.status ? { workflow_status: input.status } : {}),
    ...(input.note !== undefined ? { note: input.note } : {}),
    ...(input.actor ? { actor: input.actor } : {}),
  }
  const response = await fetch(apiUrl(`/api/projects/tasks/${encodeURIComponent(String(id))}`), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!response.ok) throw new Error(await readIssueError(response, '没有保存'))
  const body: unknown = await response.json()
  const rawTask = body && typeof body === 'object' && 'task' in body ? (body as Row).task : body
  const item = asWorkIssue(rawTask)
  if (!item) throw new Error('没有保存')
  return item
}

export type RuntimeStatusSnapshot = {
  draining: boolean
  active_turns: number
  active_forks: number
  active_background_jobs: number
  inflight_compacts: number
  idle_for_upgrade: boolean
  panic_count: number
  pid: number
  version: string
  git_sha: string
  started_at: string
  slot?: string
  shadow_mode?: boolean
}

export type AutonomyLaneIssue = {
  id: number
  status: string
  lane: string
  handler: string
  handler_category?: string
  active_session: boolean
  session_id?: string | null
  last_error?: string | null
  consecutive_failures?: number
  title: string
}

export type AutonomySnapshot = {
  max_parallel_engineering: number
  max_parallel_product: number
  target_pipeline_depth: number
  plan_deduction_cooldown_secs: number
  watchdog_interval_secs?: number
  draining: boolean
  active_lanes: AutonomyLaneIssue[]
  queued_issues: AutonomyLaneIssue[]
  active_pipeline_count: number
  needs_plan_deduction: boolean
}

export type IssueRuntimeSummary = {
  lane: string
  project_slug?: string | null
  handler_category: string
  agent_name: string
  model: string
  active: boolean
  session_id: string | null
  session_agent_id: string | null
  last_activity_at: string
  last_tool: string | null
  last_tool_status: string | null
  event_count: number
  reject_count: number
  consecutive_failures: number
  last_error: string | null
}

export type RuntimeProjectSummary = {
  slug: string
  project_id: string | null
  name: string
  workspace_dir: string
  owner_agent_id: string | null
  reviewer_agent_id: string | null
  starred: boolean
  open_issue_count: number
  backlog_issue_count: number
  done_issue_count: number
  total_issue_count: number
  active_issue_count: number
  active_live_run_count: number
  active_run_count: number
  open_task_count: number
  total_task_count: number
}

export type RuntimeLiveRun = {
  id: string
  kind: 'session' | 'plan' | 'group' | 'evolution_run' | string
  project_slug: string
  project_name: string
  agent_id: string
  agent_name: string
  agent_category: string
  model: string
  session_id: string | null
  title: string
  goal?: string | null
  last_tool: string | null
  last_tool_status: string | null
  last_trace_at: string | null
  updated_at: string
}

export type RuntimeAgentOverview = {
  id: string
  name: string
  nickname?: string | null
  category: string
  model: string
  owned_projects?: string[]
  running: boolean
  active_sessions: {
    id: string
    goal?: string | null
    updated_at: string
    last_tool?: string | null
    last_tool_status?: string | null
    last_trace_at?: string | null
  }[]
}

export type RuntimeModelHealth = {
  model_id: string
  total_1h: number
  ok_1h: number
  error_1h: number
  total_24h: number
  ok_24h: number
  error_24h: number
  avg_latency_ms_1h: number | null
  degraded: boolean
  last_error: string | null
  last_error_at: string | null
  last_ok_at: string | null
}

export type RuntimeEvolutionRunItem = {
  id: string
  trigger_reason: string
  proposal_kind: string
  proposal_title: string
  guardian_verdict: string
  guardian_note: string
  gene_id: string | null
  staging_job_id: string | null
  status: string
  duration_ms: number
  created_at: string
  updated_at: string
}

export type RuntimeActivityFeedItem = {
  id: string
  kind: 'issue_event' | 'evolution_run' | string
  issue_id?: number
  project_slug?: string | null
  actor: string
  verb: string
  from_status?: string
  to_status?: string
  title?: string
  note?: string
  proposal_kind?: string
  related_id?: number | null
  ts: string
  tone: 'ok' | 'warn' | 'info' | string
}

export type RuntimeOverview = {
  ok: boolean
  generated_at: string
  default_model: string
  runtime: RuntimeStatusSnapshot
  autonomy: AutonomySnapshot
  projects?: RuntimeProjectSummary[]
  live_runs?: RuntimeLiveRun[]
  agents: RuntimeAgentOverview[]
  issue_runtime: Record<string, IssueRuntimeSummary>
  llm_health: {
    models: RuntimeModelHealth[]
  }
  evolution?: {
    last_24h: {
      committed: number
      staging_queued: number
      rejected: number
      noop: number
      running: number
      failed: number
    }
    active_genes: number
    recent_runs: RuntimeEvolutionRunItem[]
  }
  background: {
    compacts: {
      total_24h: number
      failed_24h: number
      recent: {
        id: string
        status: string
        agent_id: string
        session_id: string
        error: string | null
        created_at: string
        updated_at: string
      }[]
    }
    schedules: {
      id: string
      agent_id: string
      kind: string
      status: string
      cron: string | null
      next_fire_at: string | null
      last_fired_at: string | null
      fire_count: number
      last_error: string | null
      content: string
    }[]
    notices: {
      unread_count: number
      items: {
        id: string
        level: string
        category: string
        title: string
        detail: string
        agent_id?: string
        agent_name?: string
        session_id?: string
        count?: number
        updated_at: string
      }[]
    }
    browser_profiles?: {
      profiles?: {
        agent_id: string
        chrome_running?: boolean
        cdp_connected?: boolean
        tab_count?: number
        in_memory?: boolean
      }[]
    }
  }
  activity_feed: RuntimeActivityFeedItem[]
}

export type IssueRuntimeDetail = {
  ok: boolean
  issue_id: number
  lane: string
  handler_category: string
  reject_count: number
  sessions: {
    agent_id: string
    agent_name: string
    category: string
    model: string
    session_id: string
    goal: string | null
    active: boolean
    updated_at: string
  }[]
  traces: {
    span_id: string
    agent_id: string
    session_id: string
    round: number
    kind: string
    name: string
    status: string
    duration_ms: number | null
    error_code: string | null
    created_at: string
  }[]
}

export async function fetchRuntimeOverview(): Promise<RuntimeOverview | null> {
  const response = await fetchWithTimeout(
    apiUrl('/api/runtime/overview'),
    { headers: jsonHeaders },
    12_000,
  )
  if (response.status === 404) return null
  if (!response.ok) throw new Error(await readIssueError(response, '运行态势没有读到'))
  return (await response.json()) as RuntimeOverview
}

export type SessionTracesDetail = {
  ok: boolean
  agent_id: string
  agent_name: string
  model: string
  session_id: string
  goal: string | null
  active: boolean
  traces: IssueRuntimeDetail['traces']
}

export async function fetchIssueRuntime(id: number | string): Promise<IssueRuntimeDetail | null> {
  const response = await fetch(apiUrl(`/api/runtime/tasks/${encodeURIComponent(String(id))}`), {
    headers: jsonHeaders,
  })
  if (response.status === 404) return null
  if (!response.ok) throw new Error(await readIssueError(response, '执行轨迹没有读到'))
  return (await response.json()) as IssueRuntimeDetail
}

export async function fetchSessionTraces(
  agentId: string,
  sessionId: string,
  limit = 40,
): Promise<SessionTracesDetail | null> {
  const params = new URLSearchParams({
    agent_id: agentId,
    session_id: sessionId,
    limit: String(limit),
  })
  const response = await fetch(apiUrl(`/api/runtime/session-traces?${params.toString()}`), {
    headers: jsonHeaders,
  })
  if (response.status === 404) return null
  if (!response.ok) throw new Error(await readIssueError(response, '会话轨迹没有读到'))
  return (await response.json()) as SessionTracesDetail
}

export async function pulseAutonomy(forcePlan = false): Promise<{
  ok: boolean
  outcome?: {
    dispatched_issue_ids: number[]
    resumed_issue_ids: number[]
    plan_deduction_triggered: string[]
  }
}> {
  const response = await fetch(apiUrl('/api/hub/autonomy/pulse'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ force_plan: forcePlan }),
  })
  if (!response.ok) throw new Error(await readIssueError(response, '调度唤醒失败'))
  return await response.json()
}

export async function setRuntimeDrain(draining: boolean): Promise<{ ok: boolean; status?: RuntimeStatusSnapshot }> {
  const response = await fetch(apiUrl('/api/runtime/drain'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ draining }),
  })
  if (!response.ok) throw new Error(await readIssueError(response, '切换排空状态失败'))
  return await response.json()
}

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

function asStringList(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : []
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
  undo_available?: boolean
}

export type RewindUndoSummary = {
  rewound_checkpoint_id: string
  created_at: string
  checkpoint_count: number
  file_count: number
}

export type UndoRewindReport = {
  rewound_checkpoint_id: string
  restored_checkpoints: number
  restored_files: string[]
  deleted_files: string[]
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

export async function listCheckpointsState(
  agentId: string,
  sessionId: string,
): Promise<{ checkpoints: CheckpointSummary[]; rewindUndo: RewindUndoSummary | null }> {
  const sid = normalizeSessionForNext(agentId, sessionId)
  const response = await fetch(
    apiUrl(`/api/agent/${encodeURIComponent(agentId)}/checkpoints?session_id=${encodeURIComponent(sid)}`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '回合快照没有读到'))
  const body = (await response.json()) as {
    checkpoints?: unknown
    rewind_undo?: RewindUndoSummary | null
  }
  return {
    checkpoints: Array.isArray(body.checkpoints) ? (body.checkpoints as CheckpointSummary[]) : [],
    rewindUndo: body.rewind_undo ?? null,
  }
}

export async function listCheckpoints(
  agentId: string,
  sessionId: string,
): Promise<CheckpointSummary[]> {
  const state = await listCheckpointsState(agentId, sessionId)
  return state.checkpoints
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

export async function undoLastRewind(
  agentId: string,
  sessionId: string,
): Promise<UndoRewindReport> {
  const sid = normalizeSessionForNext(agentId, sessionId)
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agentId)}/rewind/undo`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ session_id: sid }),
  })
  if (!response.ok) throw new Error(await readError(response, '恢复回滚前文件失败'))
  const body = (await response.json()) as { report: UndoRewindReport }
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

export type GroupKind = 'mesh_e2ee' | 'local_chat' | 'state_machine'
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
  group_kind?: GroupKind
  state_machine_kind?: string | null
  target_agent_id?: string | null
  owner_node_id: string
  owner_account_id: string
  latest_seq: number
  last_summary_seq: number
  created_at: string
  updated_at: string
  member_count: number
}

export function effectiveGroupKind(group?: Pick<GroupView, 'group_kind' | 'id'> | null): GroupKind {
  if (group?.group_kind === 'local_chat' || group?.group_kind === 'state_machine' || group?.group_kind === 'mesh_e2ee') {
    return group.group_kind
  }
  if (group?.id?.startsWith('smgrp_')) return 'state_machine'
  if (group?.id?.startsWith('lgrp_')) return 'local_chat'
  return 'mesh_e2ee'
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

export type GroupAvatarMemberMeta = {
  id: string
  name: string
  kind?: string
  agentId?: string
  isSelf?: boolean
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
  groupAvatars: Record<string, GroupAvatarMemberMeta[]>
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
  account_handle?: string | null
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
  nickname?: string | null
  role: string
  device_name: string
  online: boolean
  added_by_node_id: string
  created_at: string
}

export type GroupAgentTriggerMode = 'mention_only' | 'subscribed' | 'all' | 'muted'

export type GroupSubscriptionRule =
  | { kind: 'member'; node_id: string; label?: string }
  | { kind: 'agent'; node_id: string; agent_id: string; label?: string }
  | { kind: 'any_human' }
  | { kind: 'any_agent' }
  | { kind: 'keyword'; pattern: string }
  | { kind: 'has_attachment' }

export type GroupAgentSettings = {
  group_id: string
  agent_id: string
  trigger_mode: GroupAgentTriggerMode
  reply_on_reply_to_me: boolean
  allow_silent_skip: boolean
  subscriptions: GroupSubscriptionRule[]
  cooldown_secs: number
  daily_wake_limit: number
  wakes_today: number
  wakes_date: string
  max_chain_depth: number
  updated_at: string
}

export type GroupAgentCursor = {
  group_id: string
  agent_id: string
  delivered_seq: number
  last_replied_seq: number
  seen_file_ids: string[]
  last_triggered_at: string
}

export type GroupAgentSettingsWithCursor = {
  settings: GroupAgentSettings
  cursor: GroupAgentCursor
}

export type GroupSearchContextLine = {
  seq: number
  sender: string
  sender_type: string
  body: string
  created_at: string
}

export type GroupSearchHit = {
  group_id: string
  group_name: string
  seq: number
  sender: string
  sender_type: string
  agent_id?: string | null
  body: string
  created_at: string
  file_ids: string[]
  reply_to_seq?: number | null
  context_before: GroupSearchContextLine[]
  context_after: GroupSearchContextLine[]
}

export type GroupSearchResponse = {
  total_hits: number
  searched_groups: { group_id: string; group_name: string }[]
  hits: GroupSearchHit[]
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
  node_id?: string | null
  agent_id: string
  agent_name: string
  trigger_seq: number
  attempts: number
  created_at: string
  last_error?: string | null
  search_count?: number
  tool_count?: number
  active_tool?: string | null
  tool_preview?: string | null
  started_at?: string | null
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
      groupAvatars: {},
    }
  }
  if (!response.ok) throw new Error(await readError(response, '读取群聊列表失败'))
  const body = (await response.json()) as Record<string, unknown>
  const rawReadSeqs =
    body.read_seqs && typeof body.read_seqs === 'object'
      ? (body.read_seqs as Record<string, number>)
      : {}
  const rawAvatars =
    body.group_avatars && typeof body.group_avatars === 'object'
      ? (body.group_avatars as Record<string, unknown>)
      : {}
  const groupAvatars: Record<string, GroupAvatarMemberMeta[]> = {}
  for (const [gid, rawArr] of Object.entries(rawAvatars)) {
    if (!Array.isArray(rawArr)) continue
    const items: GroupAvatarMemberMeta[] = []
    for (const entry of rawArr) {
      if (!entry || typeof entry !== 'object') continue
      const row = entry as Record<string, unknown>
      const id = typeof row.id === 'string' ? row.id.trim() : ''
      if (!id) continue
      const name = typeof row.name === 'string' && row.name.trim() ? row.name.trim() : id
      const agentId =
        typeof row.agent_id === 'string' && row.agent_id.trim() ? row.agent_id.trim() : undefined
      const kind = typeof row.kind === 'string' ? row.kind : undefined
      const isSelf = row.is_self === true ? true : undefined
      items.push({ id, name, kind, agentId, isSelf })
    }
    groupAvatars[gid] = items
  }
  return {
    groups: Array.isArray(body.groups) ? (body.groups as GroupView[]) : [],
    selfNodeId: typeof body.self_node_id === 'string' ? body.self_node_id : '',
    selfDeviceName: typeof body.self_device_name === 'string' ? body.self_device_name : '',
    hubUrl: typeof body.hub_url === 'string' ? body.hub_url : '',
    readSeqs: rawReadSeqs,
    e2eeGroups: Array.isArray(body.e2ee_groups) ? (body.e2ee_groups as string[]) : [],
    pinnedGroups: Array.isArray(body.pinned_groups) ? (body.pinned_groups as string[]) : [],
    mutedGroups: Array.isArray(body.muted_groups) ? (body.muted_groups as string[]) : [],
    groupAvatars,
  }
}

export async function createGroup(input: {
  name: string
  description?: string
  visibility?: GroupVisibility
  requireApproval?: boolean
  groupKind?: GroupKind
  stateMachineKind?: string
  targetAgentId?: string
  initialAgentIds?: string[]
}): Promise<GroupView> {
  const response = await fetch(apiUrl('/api/groups'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      name: input.name.trim(),
      description: (input.description ?? '').trim(),
      visibility: input.visibility ?? 'invite_only',
      require_approval: input.requireApproval ?? true,
      ...(input.groupKind ? { group_kind: input.groupKind } : {}),
      ...(input.stateMachineKind ? { state_machine_kind: input.stateMachineKind } : {}),
      ...(input.targetAgentId ? { target_agent_id: input.targetAgentId } : {}),
      ...(input.initialAgentIds && input.initialAgentIds.length > 0
        ? { initial_agent_ids: input.initialAgentIds }
        : {}),
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '创建群聊失败'))
  return (await response.json()) as GroupView
}

export async function getGroupEvents(
  groupId: string,
  afterSeq = 0,
  limit = 200,
  beforeSeq?: number,
  aroundSeq?: number,
): Promise<GroupEventsPage> {
  const params = new URLSearchParams({
    limit: String(limit),
  })
  if (typeof aroundSeq === 'number' && Number.isFinite(aroundSeq) && aroundSeq > 0) {
    const win = buildAroundSeqWindow(aroundSeq, limit)
    params.set('after_seq', String(win.afterSeq))
    params.set('before_seq', String(win.beforeSeq))
    params.set('around_seq', String(Math.floor(aroundSeq)))
  } else {
    params.set('after_seq', String(Math.max(0, afterSeq)))
    if (typeof beforeSeq === 'number' && beforeSeq > 0) {
      params.set('before_seq', String(beforeSeq))
    }
  }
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

export type GroupVoiceTransport = 'local' | 'p2p_direct' | 'p2p_relay' | 'connecting'

export type GroupVoiceParticipantView = {
  participant_id: string
  node_id: string
  account_id?: string | null
  display_name: string
  kind: 'human' | 'agent'
  agent_id?: string | null
  status: 'joined' | 'ringing' | 'declined'
  muted: boolean
  speaking: boolean
  level: number
  transport: GroupVoiceTransport
  rtt_ms?: number | null
  is_self: boolean
}

export type GroupScreenShareState = {
  sharer_node_id: string
  sharer_account_id?: string | null
  sharer_name: string
  sharer_client_id?: string | null
  width: number
  height: number
  codec: number
  started_at: string
}

export type GroupVoiceRoomSnapshot = {
  group_id: string
  group_name: string
  room_id: string
  initiator_node_id: string
  initiator_account_id?: string | null
  initiator_name: string
  started_at: string
  max_participants: number
  e2ee_enabled: boolean
  joined_count: number
  self_joined: boolean
  self_ringing: boolean
  participants: GroupVoiceParticipantView[]
  screen_share?: GroupScreenShareState | null
}

export type GroupVoiceLevelView = {
  participant_id: string
  speaking: boolean
  level: number
  transport: GroupVoiceTransport
  rtt_ms?: number | null
}

export type IncomingVoiceCallPayload = {
  call_id: string
  kind?: 'hub' | 'group'
  agent_id: string
  agent_name: string
  session_id: string
  reason: string
  opening_line?: string
  urgency?: 'normal' | 'urgent'
  status: 'ringing' | 'answered' | 'declined' | 'missed' | 'cancelled'
  group_id?: string | null
  group_name?: string | null
  room_id?: string | null
  participant_count?: number | null
}

export async function listActiveGroupVoiceRooms(): Promise<GroupVoiceRoomSnapshot[]> {
  const response = await fetch(apiUrl('/api/groups/voice/active'), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) return []
  const body = (await response.json()) as { rooms?: GroupVoiceRoomSnapshot[] }
  return Array.isArray(body.rooms) ? body.rooms : []
}

export async function getGroupVoiceRoom(groupId: string): Promise<GroupVoiceRoomSnapshot | null> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/voice/room`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) return null
  const body = (await response.json()) as { room?: GroupVoiceRoomSnapshot | null }
  return body.room ?? null
}

export async function startGroupVoiceCall(
  groupId: string,
  invitedAccountIds: string[] = [],
  invitedNodeIds: string[] = [],
): Promise<GroupVoiceRoomSnapshot> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/voice/start`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      invited_account_ids: invitedAccountIds,
      invited_node_ids: invitedNodeIds,
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '发起群语音通话失败'))
  const body = (await response.json()) as { room: GroupVoiceRoomSnapshot }
  return body.room
}

export async function inviteGroupVoiceMembers(
  groupId: string,
  invitedAccountIds: string[],
  invitedNodeIds: string[] = [],
): Promise<GroupVoiceRoomSnapshot> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/voice/invite`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      invited_account_ids: invitedAccountIds,
      invited_node_ids: invitedNodeIds,
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '邀请成员失败'))
  const body = (await response.json()) as { room: GroupVoiceRoomSnapshot }
  return body.room
}

export async function declineGroupVoiceCall(groupId: string): Promise<void> {
  await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/voice/decline`), {
    method: 'POST',
    headers: jsonHeaders,
  })
}

export async function leaveGroupVoiceCall(groupId: string): Promise<void> {
  await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/voice/leave`), {
    method: 'POST',
    headers: jsonHeaders,
  })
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
  input: { agentId: string; agentName?: string; nickname?: string; role?: string },
): Promise<GroupAgentView> {
  const response = await fetch(apiUrl(`/api/groups/${encodeURIComponent(groupId)}/agents`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      agent_id: input.agentId,
      ...(input.agentName ? { agent_name: input.agentName } : {}),
      ...(input.nickname ? { nickname: input.nickname } : {}),
      ...(input.role ? { role: input.role } : {}),
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '添加群智能体失败'))
  return (await response.json()) as GroupAgentView
}

export async function updateGroupAgent(
  groupId: string,
  nodeId: string,
  agentId: string,
  input: { nickname?: string; role?: string; agentName?: string },
): Promise<GroupAgentView> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}`,
    ),
    {
      method: 'PATCH',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({
        ...(input.nickname !== undefined ? { nickname: input.nickname } : {}),
        ...(input.role !== undefined ? { role: input.role } : {}),
        ...(input.agentName !== undefined ? { agent_name: input.agentName } : {}),
      }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '更新群智能体资料失败'))
  return (await response.json()) as GroupAgentView
}

export async function listGroupAgentSettings(
  groupId: string,
): Promise<GroupAgentSettingsWithCursor[]> {
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/agent-settings`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (response.status === 404 || response.status === 502) return []
  if (!response.ok) throw new Error(await readError(response, '读取群智能体触发配置失败'))
  const body = (await response.json()) as { items?: GroupAgentSettingsWithCursor[] }
  return Array.isArray(body.items) ? body.items : []
}

export async function getGroupAgentSettings(
  groupId: string,
  agentId: string,
): Promise<GroupAgentSettingsWithCursor> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/agents/${encodeURIComponent(agentId)}/settings`,
    ),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '读取智能体订阅配置失败'))
  return (await response.json()) as GroupAgentSettingsWithCursor
}

export async function putGroupAgentSettings(
  groupId: string,
  agentId: string,
  settings: GroupAgentSettings,
): Promise<GroupAgentSettingsWithCursor> {
  const response = await fetch(
    apiUrl(
      `/api/groups/${encodeURIComponent(groupId)}/agents/${encodeURIComponent(agentId)}/settings`,
    ),
    {
      method: 'PUT',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify(settings),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '保存智能体订阅配置失败'))
  return (await response.json()) as GroupAgentSettingsWithCursor
}

export async function searchGroupMessages(
  groupId: string,
  input: {
    q?: string
    senders?: string[]
    senderType?: 'agent' | 'human' | 'all'
    since?: string
    until?: string
    hasFiles?: boolean
    contextLines?: number
    limit?: number
  },
): Promise<GroupSearchResponse> {
  const params = new URLSearchParams()
  if (input.q?.trim()) params.set('q', input.q.trim())
  if (input.senders && input.senders.length > 0) params.set('senders', input.senders.join(','))
  if (input.senderType) params.set('sender_type', input.senderType)
  if (input.since?.trim()) params.set('since', input.since.trim())
  if (input.until?.trim()) params.set('until', input.until.trim())
  if (input.hasFiles !== undefined) params.set('has_files', String(input.hasFiles))
  if (input.contextLines !== undefined) params.set('context_lines', String(input.contextLines))
  if (input.limit !== undefined) params.set('limit', String(input.limit))
  const response = await fetch(
    apiUrl(`/api/groups/${encodeURIComponent(groupId)}/search?${params.toString()}`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '搜索群聊天记录失败'))
  return (await response.json()) as GroupSearchResponse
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

// ---------------------------------------------------------------------------
// Same-Account Mesh Agent Discovery & Zero-Space-Switch Direct Chat (M1)
// ---------------------------------------------------------------------------

export const MESH_AGENT_PREFIX = 'mesh:'

export function makeMeshAgentParam(nodeId: string, agentId: string): string {
  return `${MESH_AGENT_PREFIX}${nodeId.trim()}:${agentId.trim()}`
}

export function parseMeshAgentParam(
  agentParam?: string | null,
): { nodeId: string; agentId: string } | null {
  if (!agentParam || !agentParam.startsWith(MESH_AGENT_PREFIX)) return null
  const rest = agentParam.slice(MESH_AGENT_PREFIX.length)
  const idx = rest.indexOf(':')
  if (idx <= 0 || idx >= rest.length - 1) return null
  const nodeId = rest.slice(0, idx).trim()
  const agentId = rest.slice(idx + 1).trim()
  if (!nodeId || !agentId) return null
  return { nodeId, agentId }
}

export type MeshRemoteAgentCard = {
  id: string
  name: string
  nickname?: string | null
  description: string
  category: string
  is_hub?: boolean
  avatar_url?: string | null
  workspace?: string | null
  bound_device_id?: string | null
  engine?: string
  busy?: boolean
  status?: string
  updated_at?: string
}

export type MeshPeerAgentsGroup = {
  node_id: string
  device_name: string
  os: string
  arch: string
  node_online: boolean
  stale?: boolean
  error?: string | null
  fetched_at: string
  agents: MeshRemoteAgentCard[]
}

export type MeshAgentsDiscoveryResponse = {
  ok: boolean
  self_node_id: string
  self_device_name: string
  local_sharing: Record<string, boolean>
  peers: MeshPeerAgentsGroup[]
}

export type RemoteAgentSessionItem = {
  id: string
  title?: string
  status?: string
  updated_at?: string
}

export type RemoteAgentHistoryMessage = {
  seq?: number
  role: 'user' | 'assistant' | 'system' | string
  text: string
  createdAt?: string
}

export async function listMeshAgents(refresh = false): Promise<MeshAgentsDiscoveryResponse> {
  const qs = refresh ? '?refresh=true' : ''
  const response = await fetch(apiUrl(`/api/mesh/agents${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '拉取同账号组内智能体失败'))
  return (await response.json()) as MeshAgentsDiscoveryResponse
}

export async function updateSelfAgentMeshShare(
  agentId: string,
  meshShared: boolean,
): Promise<{ ok: boolean; agent_id: string; mesh_shared: boolean }> {
  const response = await fetch(
    apiUrl(`/api/mesh/agents/self/${encodeURIComponent(agentId)}`),
    {
      method: 'PATCH',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({ mesh_shared: meshShared }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '更新智能体组内共享设置失败'))
  return (await response.json()) as { ok: boolean; agent_id: string; mesh_shared: boolean }
}

export async function listRemoteAgentSessions(
  nodeId: string,
  agentId: string,
): Promise<RemoteAgentSessionItem[]> {
  const response = await fetch(
    apiUrl(
      `/api/mesh/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}/sessions`,
    ),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '读取远端智能体会话列表失败'))
  const body = (await response.json()) as { sessions?: unknown[] } | unknown[]
  const rows = Array.isArray(body) ? body : Array.isArray(body?.sessions) ? body.sessions : []
  const items: RemoteAgentSessionItem[] = []
  for (const row of rows) {
    if (!row || typeof row !== 'object') continue
    const r = row as Record<string, unknown>
    const id = String(r.id ?? r.session_id ?? '').trim()
    if (!id) continue
    items.push({
      id,
      title: typeof r.title === 'string' ? r.title : undefined,
      status: typeof r.status === 'string' ? r.status : undefined,
      updated_at: typeof r.updated_at === 'string' ? r.updated_at : undefined,
    })
  }
  return items
}

export async function createRemoteAgentSession(
  nodeId: string,
  agentId: string,
  title?: string,
): Promise<RemoteAgentSessionItem> {
  const response = await fetch(
    apiUrl(
      `/api/mesh/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}/sessions`,
    ),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify(title ? { title } : {}),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '新建远端会话窗口失败'))
  const body = (await response.json()) as Record<string, unknown>
  const sess = (body.session && typeof body.session === 'object' ? body.session : body) as Record<
    string,
    unknown
  >
  return {
    id: String(sess.id ?? sess.session_id ?? 'main'),
    title: typeof sess.title === 'string' ? sess.title : title,
    status: typeof sess.status === 'string' ? sess.status : 'idle',
  }
}

export async function loadRemoteAgentHistory(
  nodeId: string,
  agentId: string,
  sessionId = 'main',
  limit = 60,
): Promise<RemoteAgentHistoryMessage[]> {
  const params = new URLSearchParams({ session_id: sessionId, limit: String(limit) })
  const response = await fetch(
    apiUrl(
      `/api/mesh/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}/history?${params.toString()}`,
    ),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '读取远端对话记录失败'))
  const body = (await response.json()) as Record<string, unknown>
  const raw = Array.isArray(body.entries)
    ? body.entries
    : Array.isArray(body.messages)
      ? body.messages
      : Array.isArray(body.items)
        ? body.items
        : []
  const out: RemoteAgentHistoryMessage[] = []
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue
    const r = item as Record<string, unknown>
    const role = String(r.role ?? r.kind ?? '').toLowerCase()
    if (role !== 'user' && role !== 'assistant') continue
    const text =
      typeof r.content === 'string'
        ? r.content
        : typeof r.text === 'string'
          ? r.text
          : ''
    if (!text.trim()) continue
    out.push({
      seq: typeof r.seq === 'number' ? r.seq : undefined,
      role,
      text,
      createdAt:
        typeof r.created_at === 'string'
          ? r.created_at
          : typeof r.timestamp === 'string'
            ? r.timestamp
            : undefined,
    })
  }
  return out
}

export async function streamRemoteAgentChat(
  nodeId: string,
  agentId: string,
  opts: {
    message: string
    sessionId?: string
    steer?: boolean
    interrupt?: boolean
    signal?: AbortSignal
    onEvent: (ev: Record<string, unknown>) => void
  },
): Promise<void> {
  const response = await fetch(
    apiUrl(`/api/mesh/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}/chat`),
    {
      method: 'POST',
      headers: {
        ...jsonHeaders,
        'content-type': 'application/json',
        accept: 'text/event-stream',
      },
      body: JSON.stringify({
        message: opts.message,
        session_id: opts.sessionId || 'main',
        steer: Boolean(opts.steer),
        interrupt: Boolean(opts.interrupt),
      }),
      signal: opts.signal,
    },
  )
  if (!response.ok) throw new Error(await readError(response, '发送远端消息失败'))
  const reader = response.body?.getReader()
  if (!reader) return
  const decoder = new TextDecoder()
  let buffer = ''
  while (true) {
    const { done, value } = await reader.read()
    if (done) break
    buffer += decoder.decode(value, { stream: true })
    let nlIdx = buffer.indexOf('\n')
    while (nlIdx !== -1) {
      const line = buffer.slice(0, nlIdx).trim()
      buffer = buffer.slice(nlIdx + 1)
      if (line.startsWith('data:')) {
        const raw = line.slice(5).trim()
        if (raw) {
          try {
            const parsed = JSON.parse(raw) as Record<string, unknown>
            opts.onEvent(parsed)
          } catch {
            // ignore non-json SSE keepalive frames
          }
        }
      }
      nlIdx = buffer.indexOf('\n')
    }
  }
}

export async function stopRemoteAgent(
  nodeId: string,
  agentId: string,
  sessionId = 'main',
): Promise<void> {
  const response = await fetch(
    apiUrl(`/api/mesh/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}/stop`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({ session_id: sessionId }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '停止远端智能体失败'))
}
