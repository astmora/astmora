import { apiUrl } from '@/server-base'

const jsonHeaders: Record<string, string> = { Accept: 'application/json' }

async function readError(resp: Response, fallback: string): Promise<string> {
  try {
    const text = await resp.text()
    if (!text.trim()) return fallback
    const parsed = JSON.parse(text) as { error?: unknown; message?: unknown }
    if (typeof parsed.error === 'string' && parsed.error.trim()) return parsed.error
    if (typeof parsed.message === 'string' && parsed.message.trim()) return parsed.message
    return text.slice(0, 240)
  } catch {
    return fallback
  }
}

export type WorkTaskKind = 'delivery' | 'bugfix' | 'evolution' | 'ops'
export type WorkTaskStatus = 'queued' | 'running' | 'blocked' | 'review' | 'done' | 'cancelled'
export type WorkTaskStepStatus =
  | 'pending'
  | 'running'
  | 'blocked'
  | 'review'
  | 'done'
  | 'failed'
  | 'skipped'
export type WorkTaskExecutorKind = 'current_window' | 'ephemeral_window' | 'delegate_agent'

export type WorkTaskRecord = {
  id: string
  code: string
  kind: WorkTaskKind | string
  source: string
  title: string
  goal: string
  acceptance_criteria: string
  status: WorkTaskStatus | string
  priority: string
  risk_level: string
  approval_state: 'not_required' | 'pending' | 'approved' | 'rejected' | string
  owner_agent_id: string
  origin_agent_id: string
  origin_session_id: string
  work_dir: string
  parent_task_id?: string | null
  parent_step_id?: string | null
  blocks_parent: boolean
  fingerprint: string
  hit_count: number
  supersedes_gene_id?: string | null
  legacy_ref?: string | null
  summary: string
  metadata: Record<string, unknown>
  created_at: string
  updated_at: string
  completed_at?: string | null
}

export type WorkTaskStepRecord = {
  id: string
  task_id: string
  seq: number
  title: string
  detail: string
  executor_kind: WorkTaskExecutorKind | string
  target_agent_id: string
  executor_role: string
  use_worktree: boolean
  depends_on: string[]
  status: WorkTaskStepStatus | string
  bound_session_id?: string | null
  bound_directive_id?: string | null
  bound_job_id?: string | null
  bound_worktree_id?: string | null
  child_task_id?: string | null
  output_summary: string
  verification_summary: string
  error_message: string
  started_at?: string | null
  finished_at?: string | null
  created_at: string
  updated_at: string
}

export type WorkTaskEventRecord = {
  id: number
  task_id: string
  step_id?: string | null
  event_type: string
  actor_kind: string
  actor_id: string
  actor_label: string
  message: string
  payload: Record<string, unknown>
  created_at: string
}

export type WorkTaskRetrospectiveRecord = {
  id: string
  task_id: string
  step_id?: string | null
  kind: 'error' | 'friction' | 'optimization' | 'lesson' | string
  severity: string
  title: string
  detail: string
  evidence: Record<string, unknown>
  auto_captured: boolean
  evolved_gene_id?: string | null
  spawned_task_id?: string | null
  consumed_at?: string | null
  created_at: string
}

export type WorkTaskStepSummary = {
  id: string
  seq: number
  title: string
  executor_kind: string
  target_agent_id: string
  status: string
  bound_session_id?: string | null
  bound_worktree_id?: string | null
}

export type WorkTaskListItem = WorkTaskRecord & {
  steps_total: number
  steps_done: number
  steps_running: number
  steps_review: number
  steps_failed: number
  children_count: number
  retrospectives_count: number
  worktree_ids: string[]
  active_step?: WorkTaskStepSummary | null
}

export type WorkTaskCounts = {
  total: number
  queued: number
  running: number
  blocked: number
  review: number
  done: number
  cancelled: number
  needs_attention: number
  pending_approval: number
}

export type WorkTaskSummaryRef = {
  id: string
  code: string
  kind: string
  title: string
  status: string
  owner_agent_id: string
  blocks_parent: boolean
  updated_at: string
}

export type TaskWorktreeRecord = {
  id: string
  session_id: string
  agent_id: string
  repo_root: string
  path: string
  branch: string
  base_branch: string
  base_commit: string
  goal: string
  status: 'active' | 'ready_for_review' | 'merged_to_dev' | 'merged' | 'discarded' | string
  changed_files: string[]
  additions: number
  deletions: number
  created_at: string
  updated_at: string
}

export type TaskDiffLine = {
  kind: 'context' | 'add' | 'delete' | string
  old_line?: number | null
  new_line?: number | null
  text: string
}

export type TaskDiffHunk = {
  header: string
  old_start?: number
  old_count?: number
  new_start?: number
  new_count?: number
  lines: TaskDiffLine[]
}

export type TaskWorktreeDiffFile = {
  path: string
  old_path?: string | null
  status?: string
  kind?: string
  staged?: boolean
  additions?: number
  deletions?: number
  is_binary?: boolean
  diff?: string
  hunks?: TaskDiffHunk[] | string
}

export type WorkTaskDetail = {
  task: WorkTaskRecord
  steps: WorkTaskStepRecord[]
  parent?: WorkTaskSummaryRef | null
  children: WorkTaskSummaryRef[]
  events: WorkTaskEventRecord[]
  retrospectives: WorkTaskRetrospectiveRecord[]
}

export type WorkTaskDetailResponse = {
  ok: boolean
  detail: WorkTaskDetail
  worktrees: TaskWorktreeRecord[]
}

export const WORK_TASKS_UPDATED_EVENT = 'astmora:work-tasks'

export async function listWorkTasks(params?: {
  status?: string
  kind?: string
  owner_agent_id?: string
  session_id?: string
  parent_task_id?: string
  attention_only?: boolean
  q?: string
  limit?: number
}): Promise<{ ok: boolean; counts: WorkTaskCounts; items: WorkTaskListItem[] }> {
  const qs = new URLSearchParams()
  if (params?.status) qs.set('status', params.status)
  if (params?.kind) qs.set('kind', params.kind)
  if (params?.owner_agent_id) qs.set('owner_agent_id', params.owner_agent_id)
  if (params?.session_id) qs.set('session_id', params.session_id)
  if (params?.parent_task_id) qs.set('parent_task_id', params.parent_task_id)
  if (params?.attention_only) qs.set('attention_only', 'true')
  if (params?.q) qs.set('q', params.q)
  if (params?.limit) qs.set('limit', String(params.limit))
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const resp = await fetch(apiUrl(`/api/tasks${suffix}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!resp.ok) throw new Error(await readError(resp, '任务列表加载失败'))
  return (await resp.json()) as { ok: boolean; counts: WorkTaskCounts; items: WorkTaskListItem[] }
}

export async function getWorkTaskCounts(): Promise<WorkTaskCounts> {
  const resp = await fetch(apiUrl('/api/tasks/counts'), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!resp.ok) throw new Error(await readError(resp, '任务统计加载失败'))
  const body = (await resp.json()) as { counts: WorkTaskCounts }
  return body.counts
}

export async function getWorkTaskDetail(taskId: string): Promise<WorkTaskDetailResponse> {
  const resp = await fetch(apiUrl(`/api/tasks/${encodeURIComponent(taskId)}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!resp.ok) throw new Error(await readError(resp, '任务详情加载失败'))
  return (await resp.json()) as WorkTaskDetailResponse
}

export async function createWorkTask(payload: {
  title: string
  goal?: string
  acceptance_criteria?: string
  kind?: string
  priority?: string
  risk_level?: string
  owner_agent_id?: string
  origin_agent_id?: string
  origin_session_id?: string
  parent_task_id?: string
  parent_step_id?: string
  blocks_parent?: boolean
  steps?: Array<{
    title: string
    detail?: string
    executor_kind?: string
    target_agent_id?: string
    executor_role?: string
    use_worktree?: boolean
  }>
}): Promise<WorkTaskDetailResponse> {
  const resp = await fetch(apiUrl('/api/tasks'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!resp.ok) throw new Error(await readError(resp, '创建任务失败'))
  return (await resp.json()) as WorkTaskDetailResponse
}

export async function updateWorkTask(
  taskId: string,
  patch: Partial<{
    title: string
    goal: string
    acceptance_criteria: string
    status: string
    priority: string
    risk_level: string
    owner_agent_id: string
    summary: string
  }>,
): Promise<{ ok: boolean; task: WorkTaskRecord }> {
  const resp = await fetch(apiUrl(`/api/tasks/${encodeURIComponent(taskId)}`), {
    method: 'PATCH',
    headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
    body: JSON.stringify(patch),
  })
  if (!resp.ok) throw new Error(await readError(resp, '更新任务失败'))
  return (await resp.json()) as { ok: boolean; task: WorkTaskRecord }
}

export async function approveWorkTask(
  taskId: string,
  options?: { note?: string; auto_dispatch?: boolean },
): Promise<{ ok: boolean; task: WorkTaskRecord }> {
  const resp = await fetch(apiUrl(`/api/tasks/${encodeURIComponent(taskId)}/approve`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
    body: JSON.stringify(options ?? { auto_dispatch: true }),
  })
  if (!resp.ok) throw new Error(await readError(resp, '批准任务失败'))
  return (await resp.json()) as { ok: boolean; task: WorkTaskRecord }
}

export async function cancelWorkTask(
  taskId: string,
  summary?: string,
): Promise<{ ok: boolean; task: WorkTaskRecord }> {
  const resp = await fetch(apiUrl(`/api/tasks/${encodeURIComponent(taskId)}/cancel`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
    body: JSON.stringify({ summary }),
  })
  if (!resp.ok) throw new Error(await readError(resp, '取消任务失败'))
  return (await resp.json()) as { ok: boolean; task: WorkTaskRecord }
}

export async function addWorkTaskStep(
  taskId: string,
  step: {
    title: string
    detail?: string
    executor_kind?: string
    target_agent_id?: string
    executor_role?: string
    use_worktree?: boolean
  },
): Promise<{ ok: boolean; steps: WorkTaskStepRecord[] }> {
  const resp = await fetch(apiUrl(`/api/tasks/${encodeURIComponent(taskId)}/steps`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
    body: JSON.stringify(step),
  })
  if (!resp.ok) throw new Error(await readError(resp, '新增步骤失败'))
  return (await resp.json()) as { ok: boolean; steps: WorkTaskStepRecord[] }
}

export async function updateWorkTaskStep(
  taskId: string,
  stepId: string,
  patch: Partial<{
    title: string
    detail: string
    executor_kind: string
    target_agent_id: string
    executor_role: string
    use_worktree: boolean
    status: string
    output_summary: string
    verification_summary: string
    error_message: string
  }>,
): Promise<{ ok: boolean; step: WorkTaskStepRecord; task: WorkTaskRecord }> {
  const resp = await fetch(
    apiUrl(`/api/tasks/${encodeURIComponent(taskId)}/steps/${encodeURIComponent(stepId)}`),
    {
      method: 'PATCH',
      headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
      body: JSON.stringify(patch),
    },
  )
  if (!resp.ok) throw new Error(await readError(resp, '更新步骤失败'))
  return (await resp.json()) as { ok: boolean; step: WorkTaskStepRecord; task: WorkTaskRecord }
}

export async function dispatchWorkTaskStep(
  taskId: string,
  stepId: string,
): Promise<{ ok: boolean; step: WorkTaskStepRecord; task: WorkTaskRecord }> {
  const resp = await fetch(
    apiUrl(`/api/tasks/${encodeURIComponent(taskId)}/steps/${encodeURIComponent(stepId)}/dispatch`),
    {
      method: 'POST',
      headers: jsonHeaders,
    },
  )
  if (!resp.ok) throw new Error(await readError(resp, '派发步骤失败'))
  return (await resp.json()) as { ok: boolean; step: WorkTaskStepRecord; task: WorkTaskRecord }
}

export async function getWorkTaskWorktreeDiff(
  taskId: string,
  wtId: string,
): Promise<{ ok: boolean; worktree: TaskWorktreeRecord; files: TaskWorktreeDiffFile[] }> {
  const resp = await fetch(
    apiUrl(`/api/tasks/${encodeURIComponent(taskId)}/worktrees/${encodeURIComponent(wtId)}/diff`),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!resp.ok) throw new Error(await readError(resp, '加载分支 Diff 失败'))
  return (await resp.json()) as {
    ok: boolean
    worktree: TaskWorktreeRecord
    files: TaskWorktreeDiffFile[]
  }
}

export type DevBranchCommit = {
  sha: string
  short_sha: string
  subject: string
  author: string
  date: string
}

export type DevBranchStatus = {
  repo_root: string
  dev_branch: string
  base_branch: string
  exists: boolean
  dev_worktree_path?: string | null
  head_commit?: string | null
  base_commit?: string | null
  ahead_count: number
  behind_count: number
  commits: DevBranchCommit[]
  changed_files: string[]
  additions: number
  deletions: number
  main_dirty_files: number
}

export type DevBranchStatusResponse = {
  ok: boolean
  evolution_mode?: 'client' | 'maintainer'
  status?: DevBranchStatus
  error?: string
}

export async function getDevBranchStatus(repoDir?: string): Promise<DevBranchStatusResponse> {
  const qs = repoDir ? `?repo_dir=${encodeURIComponent(repoDir)}` : ''
  const resp = await fetch(apiUrl(`/api/tasks/dev-branch/status${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!resp.ok) throw new Error(await readError(resp, '读取开发分支状态失败'))
  return (await resp.json()) as DevBranchStatusResponse
}

export async function getDevBranchDiff(repoDir?: string): Promise<{
  ok: boolean
  status: DevBranchStatus
  files: TaskWorktreeDiffFile[]
}> {
  const qs = repoDir ? `?repo_dir=${encodeURIComponent(repoDir)}` : ''
  const resp = await fetch(apiUrl(`/api/tasks/dev-branch/diff${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!resp.ok) throw new Error(await readError(resp, '读取开发分支 Diff 失败'))
  return (await resp.json()) as {
    ok: boolean
    status: DevBranchStatus
    files: TaskWorktreeDiffFile[]
  }
}

export async function mergeDevBranchToMain(options?: {
  repo_dir?: string
  squash?: boolean
}): Promise<{ ok: boolean; merge: { branch: string; changed_files: string[]; summary: string } }> {
  const resp = await fetch(apiUrl('/api/tasks/dev-branch/merge-main'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
    body: JSON.stringify(options ?? {}),
  })
  if (!resp.ok) throw new Error(await readError(resp, '开发分支合入 main 失败'))
  return (await resp.json()) as {
    ok: boolean
    merge: { branch: string; changed_files: string[]; summary: string }
  }
}

export async function mergeWorkTaskWorktreeToDev(
  taskId: string,
  wtId: string,
  reviewNote?: string,
): Promise<{
  ok: boolean
  dev_branch: string
  task: WorkTaskRecord
  retired_gene_id?: string | null
}> {
  const resp = await fetch(
    apiUrl(
      `/api/tasks/${encodeURIComponent(taskId)}/worktrees/${encodeURIComponent(wtId)}/merge-dev`,
    ),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
      body: JSON.stringify({ review_note: reviewNote }),
    },
  )
  if (!resp.ok) throw new Error(await readError(resp, '合入开发分支失败'))
  return (await resp.json()) as {
    ok: boolean
    dev_branch: string
    task: WorkTaskRecord
    retired_gene_id?: string | null
  }
}

export async function requestHubWorktreeReview(
  taskId: string,
  wtId: string,
): Promise<{ ok: boolean; dev_branch: string; directive?: { id: string } | null }> {
  const resp = await fetch(
    apiUrl(
      `/api/tasks/${encodeURIComponent(taskId)}/worktrees/${encodeURIComponent(wtId)}/request-hub-review`,
    ),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
      body: '{}',
    },
  )
  if (!resp.ok) throw new Error(await readError(resp, '派发智能中枢审查失败'))
  return (await resp.json()) as {
    ok: boolean
    dev_branch: string
    directive?: { id: string } | null
  }
}

export async function mergeWorkTaskWorktree(
  taskId: string,
  wtId: string,
  squash = true,
): Promise<{ ok: boolean; task: WorkTaskRecord; retired_gene_id?: string | null }> {
  const resp = await fetch(
    apiUrl(`/api/tasks/${encodeURIComponent(taskId)}/worktrees/${encodeURIComponent(wtId)}/merge`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
      body: JSON.stringify({ squash }),
    },
  )
  if (!resp.ok) throw new Error(await readError(resp, '合入分支失败'))
  return (await resp.json()) as {
    ok: boolean
    task: WorkTaskRecord
    retired_gene_id?: string | null
  }
}

export async function discardWorkTaskWorktree(
  taskId: string,
  wtId: string,
  options?: { force?: boolean; rework_note?: string },
): Promise<{ ok: boolean; task: WorkTaskRecord }> {
  const resp = await fetch(
    apiUrl(
      `/api/tasks/${encodeURIComponent(taskId)}/worktrees/${encodeURIComponent(wtId)}/discard`,
    ),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
      body: JSON.stringify(options ?? {}),
    },
  )
  if (!resp.ok) throw new Error(await readError(resp, '丢弃分支失败'))
  return (await resp.json()) as { ok: boolean; task: WorkTaskRecord }
}

export async function addWorkTaskRetrospective(
  taskId: string,
  payload: {
    step_id?: string
    kind?: string
    severity?: string
    title: string
    detail?: string
  },
): Promise<{ ok: boolean; retrospective: WorkTaskRetrospectiveRecord }> {
  const resp = await fetch(apiUrl(`/api/tasks/${encodeURIComponent(taskId)}/retrospectives`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!resp.ok) throw new Error(await readError(resp, '记录复盘失败'))
  return (await resp.json()) as { ok: boolean; retrospective: WorkTaskRetrospectiveRecord }
}

export async function spawnTaskFromRetrospective(
  taskId: string,
  retId: string,
  ownerAgentId?: string,
): Promise<WorkTaskDetailResponse> {
  const resp = await fetch(
    apiUrl(
      `/api/tasks/${encodeURIComponent(taskId)}/retrospectives/${encodeURIComponent(retId)}/spawn-task`,
    ),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
      body: JSON.stringify({ owner_agent_id: ownerAgentId }),
    },
  )
  if (!resp.ok) throw new Error(await readError(resp, '派生改进任务失败'))
  return (await resp.json()) as WorkTaskDetailResponse
}
