import { mapWsRunEvent, type LlmProtocol, type RunEvent } from '../lib/runtime-stream'
import { apiUrl } from '../server-base'
import type { Row } from './shared'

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

export const OFFICIAL_GATEWAY_PROVIDER_ID = 'astmora-official'

export function isOfficialProviderId(id: string): boolean {
  return id.trim().toLowerCase() === OFFICIAL_GATEWAY_PROVIDER_ID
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
  builtin: boolean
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
  base_url?: string
  api_key?: string
  default_protocol?: LlmProtocol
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
  archived?: boolean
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

export function frameText(value: unknown) {
  return typeof value === 'string' ? value : ''
}

export function frameNumber(value: unknown) {
  return typeof value === 'number' ? value : 0
}

/**
 * The socket carries one run as an agent stream frame. It names the agent,
 * the session, and the same event kinds the chat stream sends, so a page
 * that reloads mid-run can fold the rest of that turn.
 */
export function asRunFrame(row: Record<string, unknown>): RunFrame | null {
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


export function asWorkStatus(value: unknown): WorkStatus {
  return value === 'doing' || value === 'done' ? value : 'pending'
}

export function asWindowTask(value: unknown): WindowTask | null {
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

export function asWindowGoal(value: unknown): WindowGoal | null {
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

export function asWindowBranch(value: unknown): WindowBranch | null {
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

export function asWindow(value: unknown): AgentWindow | null {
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

export function normalizeSessionForNext(agentId: string, session?: string): string {
  const trimmed = (session ?? '').trim()
  if (!trimmed || trimmed === `user:${agentId}`) return 'main'
  return trimmed
}

export function asSessionWindow(value: unknown): AgentWindow | null {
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
  const isPrimaryBrain = id === 'brain-ops'
  const fallbackSessionTitle = id.startsWith('chat-')
    ? `会话 ${id.slice(5, 11)}`
    : id.startsWith('fork-')
      ? `分支 ${id.slice(5, 11)}`
      : id
  const title =
    id === 'main'
      ? '主会话'
      : isPrimaryBrain
        ? '后台记录'
        : explicitTitle ||
          goalText ||
          (typeof row.capability === 'string' && row.capability ? `[${row.capability}] ${id}` : '') ||
          fallbackSessionTitle
  const windowType = isPrimaryBrain
    ? '后台'
    : kind === 'fork'
      ? '任务'
      : kind === 'background'
        ? '巡检'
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
    parentSessionId: isPrimaryBrain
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

export function asAgent(value: unknown): Agent | null {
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
    archived: row.archived === true,
    updatedAt: typeof row.updated_at === 'string' ? row.updated_at : '',
    windows,
  }
}

