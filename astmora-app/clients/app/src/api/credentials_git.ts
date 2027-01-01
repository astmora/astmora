import type { GitDiffFile } from '../lib/git-diff'
import { apiUrl } from '../server-base'
import { asStringArray, asStringRecord, jsonHeaders, readError, type Row } from './shared'
import { normalizeSessionForNext } from './types'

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

