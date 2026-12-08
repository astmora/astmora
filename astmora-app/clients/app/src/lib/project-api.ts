import { apiUrl } from '@/server-base'

export type ProjectAppType =
  | 'board'
  | 'list'
  | 'gantt'
  | 'calendar'
  | 'file'
  | 'testcase'
  | 'analysis'
  | 'roadmap'
  | 'activity'

export type FinishType = 'taskCheck' | 'taskStatus' | 'taskBug' | 'custom'
export type TaskPriority = 'very-low' | 'low' | 'normal' | 'high' | 'very-high'
export type CustomFieldType =
  | 'text'
  | 'number'
  | 'date'
  | 'select'
  | 'multi_select'
  | 'user'
  | 'file'
export type LinkType = 'FS' | 'SS' | 'FF' | 'SF'

export const DEFAULT_WORKSPACE_ID = 'ws_personal'
export const COMPANY_WORKSPACE_ID = 'ws_company'

export type ProjectWorkspace = {
  id: string
  name: string
  description: string
  icon: string
  color: string
  is_default: boolean
  sort_order: number
  project_count: number
  created_at: string
  updated_at: string
}

export const WORKSPACE_COLORS: Record<
  string,
  { label: string; badge: string; dot: string; ring: string }
> = {
  blue: {
    label: '海蓝',
    badge: 'bg-sky-500/15 text-sky-400 border-sky-500/35',
    dot: 'bg-sky-400',
    ring: 'ring-sky-500/40',
  },
  purple: {
    label: '靛紫',
    badge: 'bg-purple-500/15 text-purple-400 border-purple-500/35',
    dot: 'bg-purple-400',
    ring: 'ring-purple-500/40',
  },
  green: {
    label: '翠绿',
    badge: 'bg-emerald-500/15 text-emerald-400 border-emerald-500/35',
    dot: 'bg-emerald-400',
    ring: 'ring-emerald-500/40',
  },
  orange: {
    label: '琥珀',
    badge: 'bg-amber-500/15 text-amber-400 border-amber-500/35',
    dot: 'bg-amber-400',
    ring: 'ring-amber-500/40',
  },
  cyan: {
    label: '青色',
    badge: 'bg-cyan-500/15 text-cyan-400 border-cyan-500/35',
    dot: 'bg-cyan-400',
    ring: 'ring-cyan-500/40',
  },
  rose: {
    label: '玫瑰',
    badge: 'bg-rose-500/15 text-rose-400 border-rose-500/35',
    dot: 'bg-rose-400',
    ring: 'ring-rose-500/40',
  },
}

export function workspaceColorStyle(color: string) {
  return WORKSPACE_COLORS[color] ?? WORKSPACE_COLORS.blue
}

export type ProjectGroup = {
  id: string
  workspace_id: string
  name: string
  description: string
  parent_id: string
  sort_order: number
  created_at: string
  updated_at: string
}

export type ProjectAppConfig = {
  app_type: ProjectAppType
  label: string
}

export type ProjectTag = {
  id: string
  name: string
  color: string
}

export type StatusOption = {
  id: string
  name: string
  color: string
  is_default: boolean
  is_done: boolean
}

export type CustomFieldOption = {
  id: string
  label: string
  color: string
}

export type CustomFieldDef = {
  id: string
  name: string
  field_type: CustomFieldType
  description: string
  show_card: boolean
  suffix: string
  options: CustomFieldOption[]
  enabled: boolean
}

export type CustomProp = {
  id: string
  name: string
  value: string
  description: string
}

export type ProjectMeta = {
  apps: ProjectAppConfig[]
  finish_type: FinishType
  custom_statuses: StatusOption[]
  tags: ProjectTag[]
  custom_fields: CustomFieldDef[]
  card_open_type: 'dialog' | 'drawer'
  enable_level: boolean
  enable_comments: boolean
  custom_props: CustomProp[]
  list_columns: string[]
}

export type ProjectRecord = {
  id: string
  workspace_id: string
  name: string
  description: string
  group_id: string
  status: 'active' | 'archived' | 'recycle'
  is_todo: boolean
  is_template: boolean
  template_category: string
  starred: boolean
  workspace_dir: string
  git_url: string
  cover: string
  background: string
  owner_agent_id: string
  reviewer_agent_id: string
  chat_group_id: string
  meta: ProjectMeta
  created_at: string
  updated_at: string
  task_total: number
  task_done: number
}

export type ProjectListRecord = {
  id: string
  project_id: string
  name: string
  color: string
  workflow_stage: string
  sort_order: number
  collapsed: boolean
  status: 'active' | 'archived' | 'recycle'
  created_at: string
  updated_at: string
}

export type ProjectTaskRecord = {
  id: string
  seq: number
  project_id: string
  project_name: string
  project_slug: string
  list_id: string
  parent_id: string
  title: string
  description: string
  status: 'active' | 'archived' | 'recycle'
  kind: string
  workflow_status: string
  source: string
  handler: string
  window_id: string
  note: string
  blocked_by: number | null
  duplicate_of: number | null
  completed: boolean
  finish_status: string
  priority: TaskPriority
  owner: string
  participants: string[]
  start_date: string
  due_date: string
  plan_hours: number
  actual_hours: number
  progress: number
  tags: string[]
  custom_values: Record<string, unknown>
  cover_file: string
  sort_order: number
  linked_agent_id: string
  linked_session_id: string
  created_at: string
  updated_at: string
  completed_at: string
  subtask_total: number
  subtask_done: number
  attachment_count: number
  comment_count: number
}

export type ProjectTaskEventRecord = {
  id: number
  task_id: string
  task_seq: number
  actor: string
  verb: string
  from_status: string
  to_status: string
  note: string
  related_seq: number | null
  created_at: string
}

export type TaskLinkRecord = {
  id: string
  project_id: string
  source_task_id: string
  target_task_id: string
  link_type: LinkType
  created_at: string
}

export type TaskAttachmentRecord = {
  id: string
  project_id: string
  task_id: string
  file_path: string
  file_name: string
  file_size: number
  is_cover: boolean
  created_at: string
}

export type TaskCommentRecord = {
  id: string
  project_id: string
  task_id: string
  author: string
  content: string
  created_at: string
  updated_at: string
}

export type TaskDescVersionRecord = {
  id: string
  task_id: string
  content: string
  author: string
  created_at: string
}

export type ProjectActivityRecord = {
  id: string
  project_id: string
  task_id: string
  actor: string
  action_type: string
  summary: string
  detail_json: Record<string, unknown>
  created_at: string
}

export type ProjectHubResponse = {
  workspaces: ProjectWorkspace[]
  todo: ProjectRecord | null
  fav: ProjectRecord[]
  active: ProjectRecord[]
  archived: ProjectRecord[]
  recycle: ProjectRecord[]
  templates: ProjectRecord[]
  groups: ProjectGroup[]
}

export type ProjectSnapshot = {
  project: ProjectRecord
  lists: ProjectListRecord[]
  tasks: ProjectTaskRecord[]
  links: TaskLinkRecord[]
  attachments: TaskAttachmentRecord[]
}

export type TaskDetailResponse = {
  task: ProjectTaskRecord
  subtasks: ProjectTaskRecord[]
  attachments: TaskAttachmentRecord[]
  comments: TaskCommentRecord[]
  desc_versions: TaskDescVersionRecord[]
  activities: ProjectActivityRecord[]
  links: TaskLinkRecord[]
  events?: ProjectTaskEventRecord[]
}

export type MyTaskItem = ProjectTaskRecord & {
  project_name: string
  list_name: string
  project_is_todo: boolean
}

export type MyTasksResponse = {
  stats: {
    total: number
    todo: number
    done: number
    today: number
    overdue: number
  }
  items: MyTaskItem[]
}

export type AnalyticsBucket = {
  key: string
  label: string
  color: string
  total: number
  done: number
}

export type ProjectAnalytics = {
  total: number
  done: number
  open: number
  overdue: number
  done_overdue: number
  due_today: number
  no_date: number
  no_owner: number
  by_list: AnalyticsBucket[]
  by_priority: AnalyticsBucket[]
  by_owner: AnalyticsBucket[]
  by_tag: AnalyticsBucket[]
  burndown: Array<{ date: string; ideal: number; actual: number }>
  daily_trend: Array<{ date: string; created: number; completed: number }>
}

export const TAG_COLORS: Record<
  string,
  { label: string; bg: string; text: string; dot: string; border: string }
> = {
  blue: {
    label: '蓝色',
    bg: 'bg-sky-500/15',
    text: 'text-sky-300',
    dot: 'bg-sky-400',
    border: 'border-sky-500/35',
  },
  green: {
    label: '绿色',
    bg: 'bg-emerald-500/15',
    text: 'text-emerald-300',
    dot: 'bg-emerald-400',
    border: 'border-emerald-500/35',
  },
  orange: {
    label: '橙色',
    bg: 'bg-amber-500/15',
    text: 'text-amber-300',
    dot: 'bg-amber-400',
    border: 'border-amber-500/35',
  },
  red: {
    label: '红色',
    bg: 'bg-rose-500/15',
    text: 'text-rose-300',
    dot: 'bg-rose-400',
    border: 'border-rose-500/35',
  },
  purple: {
    label: '紫色',
    bg: 'bg-violet-500/15',
    text: 'text-violet-300',
    dot: 'bg-violet-400',
    border: 'border-violet-500/35',
  },
  yellow: {
    label: '黄色',
    bg: 'bg-yellow-500/15',
    text: 'text-yellow-300',
    dot: 'bg-yellow-400',
    border: 'border-yellow-500/35',
  },
  cyan: {
    label: '青色',
    bg: 'bg-cyan-500/15',
    text: 'text-cyan-300',
    dot: 'bg-cyan-400',
    border: 'border-cyan-500/35',
  },
  pink: {
    label: '粉色',
    bg: 'bg-pink-500/15',
    text: 'text-pink-300',
    dot: 'bg-pink-400',
    border: 'border-pink-500/35',
  },
  grey: {
    label: '灰色',
    bg: 'bg-zinc-500/15',
    text: 'text-zinc-300',
    dot: 'bg-zinc-400',
    border: 'border-zinc-500/35',
  },
}

export function tagStyle(color: string) {
  return TAG_COLORS[color] ?? TAG_COLORS.blue
}

export const PRIORITY_OPTIONS: Array<{
  id: TaskPriority
  label: string
  badgeClass: string
  dotClass: string
}> = [
  {
    id: 'very-high',
    label: '非常紧急',
    badgeClass: 'bg-rose-500/15 text-rose-300 border-rose-500/35',
    dotClass: 'bg-rose-400',
  },
  {
    id: 'high',
    label: '紧急',
    badgeClass: 'bg-amber-500/15 text-amber-300 border-amber-500/35',
    dotClass: 'bg-amber-400',
  },
  {
    id: 'normal',
    label: '普通',
    badgeClass: 'bg-sky-500/15 text-sky-300 border-sky-500/35',
    dotClass: 'bg-sky-400',
  },
  {
    id: 'low',
    label: '较低',
    badgeClass: 'bg-cyan-500/15 text-cyan-300 border-cyan-500/35',
    dotClass: 'bg-cyan-400',
  },
  {
    id: 'very-low',
    label: '最低',
    badgeClass: 'bg-zinc-500/15 text-zinc-400 border-zinc-500/30',
    dotClass: 'bg-zinc-400',
  },
]

export function priorityInfo(p: string) {
  return PRIORITY_OPTIONS.find((o) => o.id === p) ?? PRIORITY_OPTIONS[2]
}

export const TASK_STATUS_OPTIONS: Array<{
  id: string
  name: string
  color: string
  is_done: boolean
}> = [
  { id: 'ready', name: '未开始', color: 'grey', is_done: false },
  { id: 'doing', name: '进行中', color: 'blue', is_done: false },
  { id: 'finished', name: '已完成', color: 'green', is_done: true },
  { id: 'closed', name: '已关闭', color: 'purple', is_done: true },
]

export const BUG_STATUS_OPTIONS: Array<{
  id: string
  name: string
  color: string
  is_done: boolean
}> = [
  { id: 'new', name: '待处理', color: 'red', is_done: false },
  { id: 'open', name: '已确认', color: 'orange', is_done: false },
  { id: 'reopened', name: '仍存在', color: 'pink', is_done: false },
  { id: 'fixed', name: '已处理', color: 'blue', is_done: true },
  { id: 'closed', name: '已修复-关闭', color: 'green', is_done: true },
  { id: 'reject', name: '不是问题', color: 'grey', is_done: false },
  { id: 'hold', name: '暂不处理', color: 'yellow', is_done: false },
]

export function resolveStatusOptions(meta: ProjectMeta): StatusOption[] {
  if (meta.finish_type === 'taskStatus') {
    return TASK_STATUS_OPTIONS.map((o, idx) => ({ ...o, is_default: idx === 0 }))
  }
  if (meta.finish_type === 'taskBug') {
    return BUG_STATUS_OPTIONS.map((o, idx) => ({ ...o, is_default: idx === 0 }))
  }
  if (meta.finish_type === 'custom' && meta.custom_statuses.length > 0) {
    return meta.custom_statuses
  }
  return []
}

export const PROJECT_COVERS: Array<{ id: string; label: string; css: string }> = [
  {
    id: 'cover-ocean',
    label: '深海蓝',
    css: 'linear-gradient(135deg, #0f172a 0%, #1d4ed8 55%, #06b6d4 100%)',
  },
  {
    id: 'cover-aurora',
    label: '极光紫',
    css: 'linear-gradient(135deg, #1e1b4b 0%, #6d28d9 52%, #10b981 100%)',
  },
  {
    id: 'cover-emerald',
    label: '翠林绿',
    css: 'linear-gradient(135deg, #064e3b 0%, #059669 55%, #22d3ee 100%)',
  },
  {
    id: 'cover-sunset',
    label: '落日橙',
    css: 'linear-gradient(135deg, #431407 0%, #ea580c 55%, #facc15 100%)',
  },
  {
    id: 'cover-crimson',
    label: '赤焰红',
    css: 'linear-gradient(135deg, #450a0a 0%, #be123c 55%, #fb7185 100%)',
  },
  {
    id: 'cover-slate',
    label: '石墨灰',
    css: 'linear-gradient(135deg, #09090b 0%, #27272a 58%, #52525b 100%)',
  },
  {
    id: 'cover-indigo',
    label: '星云靛',
    css: 'linear-gradient(135deg, #172554 0%, #4338ca 55%, #ec4899 100%)',
  },
  {
    id: 'cover-amber',
    label: '琥珀金',
    css: 'linear-gradient(135deg, #292524 0%, #b45309 55%, #f59e0b 100%)',
  },
]

export function projectCoverStyle(cover: string): string {
  const found = PROJECT_COVERS.find((c) => c.id === cover)
  if (found) return found.css
  if (cover.startsWith('http') || cover.startsWith('/')) {
    return `url("${cover}") center/cover no-repeat`
  }
  return PROJECT_COVERS[0].css
}

export const APP_VIEW_META: Record<ProjectAppType, { defaultLabel: string; description: string }> = {
  board: { defaultLabel: '看板', description: '按列表分栏与拖拽排序' },
  list: { defaultLabel: '列表', description: '分组表格与子任务树视图' },
  gantt: { defaultLabel: '甘特图', description: '时间线排期、拖拽与依赖连线' },
  calendar: { defaultLabel: '日历', description: '按日/周/月跨度查看与改期' },
  file: { defaultLabel: '文件', description: '项目绑定工作区目录浏览与编辑' },
  testcase: {
    defaultLabel: '测试',
    description: '结构化测试用例库、回归轮次执行、AI 生成代跑与失败转缺陷',
  },
  analysis: { defaultLabel: '概况', description: '燃尽图、趋势、工作量与项目属性' },
  roadmap: { defaultLabel: '路线图', description: 'ROADMAP.md 里程碑、Epic 收口进度与 Exit Criteria' },
  activity: { defaultLabel: '动态', description: '项目与任务操作日志流' },
}

export function localTodayIso(): string {
  const now = new Date()
  const y = now.getFullYear()
  const m = String(now.getMonth() + 1).padStart(2, '0')
  const d = String(now.getDate()).padStart(2, '0')
  return `${y}-${m}-${d}`
}

async function reqJson<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(apiUrl(path), {
    cache: 'no-store',
    ...init,
    headers: {
      ...(init?.body ? { 'Content-Type': 'application/json' } : {}),
      ...(init?.headers ?? {}),
    },
  })
  const text = await res.text()
  let parsed: unknown = {}
  try {
    parsed = text ? JSON.parse(text) : {}
  } catch {
    parsed = {}
  }
  if (!res.ok) {
    const err =
      parsed && typeof parsed === 'object' && typeof (parsed as { error?: unknown }).error === 'string'
        ? (parsed as { error: string }).error
        : `请求失败 (${res.status})`
    throw new Error(err)
  }
  return parsed as T
}

function workspaceQs(workspaceId?: string) {
  if (!workspaceId || workspaceId === 'all') return ''
  return `?workspace_id=${encodeURIComponent(workspaceId)}`
}

export function fetchProjectHubApi(workspaceId?: string) {
  return reqJson<ProjectHubResponse>(`/api/projects${workspaceQs(workspaceId)}`)
}

export function fetchProjectWorkspacesApi() {
  return reqJson<{ items: ProjectWorkspace[] }>('/api/projects/workspaces').then((r) => r.items)
}

export function createProjectWorkspaceApi(body: {
  name: string
  description?: string
  icon?: string
  color?: string
}) {
  return reqJson<ProjectWorkspace>('/api/projects/workspaces', {
    method: 'POST',
    body: JSON.stringify(body),
  })
}

export function updateProjectWorkspaceApi(
  workspaceId: string,
  body: { name?: string; description?: string; icon?: string; color?: string },
) {
  return reqJson<ProjectWorkspace>(
    `/api/projects/workspaces/${encodeURIComponent(workspaceId)}`,
    {
      method: 'PUT',
      body: JSON.stringify(body),
    },
  )
}

export function deleteProjectWorkspaceApi(workspaceId: string) {
  return reqJson<{ ok: boolean }>(`/api/projects/workspaces/${encodeURIComponent(workspaceId)}`, {
    method: 'DELETE',
  })
}

export type ProjectCreateResult = ProjectRecord & {
  owner_agent?: { id: string; name: string }
  reviewer_agent?: { id: string; name: string }
  chat_group?: { id: string; name: string }
  init_session_id?: string
}

export type BootstrapOwnerResult = {
  project: ProjectRecord
  owner_agent: { id: string; name: string }
  created_new: boolean
  init_session_id?: string | null
}

export type DispatchTaskResult = {
  project_id: string
  task_id: string
  agent_id: string
  agent_name: string
  session_id: string
  reused_session: boolean
  started: boolean
}

export function createProjectApi(body: {
  name: string
  workspace_id?: string
  description?: string
  group_id?: string
  workspace_dir?: string
  git_url?: string
  git_branch?: string
  clone_git_repo?: boolean
  init_workspace_dir?: boolean
  cover?: string
  from_template_id?: string
  is_template?: boolean
  template_category?: string
  owner_agent_id?: string
  reviewer_agent_id?: string
  chat_group_id?: string
  auto_create_owner?: boolean
  auto_init_owner?: boolean
  owner_name?: string
  owner_model?: string
  owner_engine?: string
  auto_create_reviewer?: boolean
  reviewer_name?: string
  reviewer_model?: string
  reviewer_engine?: string
  auto_create_group?: boolean
  chat_group_name?: string
  skip_template_tasks?: boolean
  meta?: ProjectMeta
}) {
  return reqJson<ProjectCreateResult>('/api/projects', {
    method: 'POST',
    body: JSON.stringify(body),
  })
}

export function bootstrapProjectOwnerApi(
  projectId: string,
  body: {
    existing_owner_id?: string
    owner_name?: string
    owner_model?: string
    owner_engine?: string
    auto_init?: boolean
  } = {},
) {
  return reqJson<BootstrapOwnerResult>(
    `/api/projects/${encodeURIComponent(projectId)}/owner/bootstrap`,
    {
      method: 'POST',
      body: JSON.stringify(body),
    },
  )
}

export function initProjectOwnerApi(projectId: string) {
  return reqJson<{
    ok: boolean
    project_id: string
    owner_agent_id: string
    session_id: string
  }>(`/api/projects/${encodeURIComponent(projectId)}/owner/init`, {
    method: 'POST',
    body: JSON.stringify({}),
  })
}

export function createProjectOwnerWindowApi(
  projectId: string,
  body: {
    title?: string
    worktree?: boolean
    initial_prompt?: string
  } = {},
) {
  return reqJson<{
    ok: boolean
    project_id: string
    agent_id: string
    session_id: string
  }>(`/api/projects/${encodeURIComponent(projectId)}/owner/window`, {
    method: 'POST',
    body: JSON.stringify(body),
  })
}

export function dispatchProjectTaskApi(
  projectId: string,
  taskId: string,
  body: {
    agent_id?: string
    worktree?: boolean
    force_new_window?: boolean
    auto_start?: boolean
    extra_instruction?: string
  } = {},
) {
  return reqJson<DispatchTaskResult>(
    `/api/projects/${encodeURIComponent(projectId)}/tasks/${encodeURIComponent(taskId)}/dispatch`,
    {
      method: 'POST',
      body: JSON.stringify(body),
    },
  )
}

export function getProjectSnapshotApi(projectId: string, includeInactive = false) {
  const qs = includeInactive ? '?include_inactive=true' : ''
  return reqJson<ProjectSnapshot>(`/api/projects/${encodeURIComponent(projectId)}${qs}`)
}

// ---------------------------------------------------------------------------
// 路线图（工单 #45 · M2-E1）：/api/projects/:id/roadmap → ROADMAP.md 结构化视图
// ---------------------------------------------------------------------------

export type RoadmapIssueRef = {
  id: number
  task_id?: string
  status: string
  kind: string
  title: string
  handler: string
  updated_at: string
}

export type RoadmapEpic = {
  tag: string
  title: string
  description: string
  done: number
  total: number
  open_issues: RoadmapIssueRef[]
  /** `done / total`；无关联工单时为 null（按 ROADMAP 文本呈现）。 */
  progress: number | null
}

export type RoadmapExitCriterion = {
  text: string
  marked_done: boolean
}

export type RoadmapMilestone = {
  id: string
  title: string
  status: 'done' | 'active' | 'later' | 'planned'
  marker: string
  closed_at: string
  goal: string
  review: string
  order: number
  epics: RoadmapEpic[]
  exit_criteria: RoadmapExitCriterion[]
}

export type RoadmapDoc = {
  available: boolean
  reason: string
  active_id: string
  source: string
  milestones: RoadmapMilestone[]
}

export function fetchProjectRoadmapApi(projectId: string) {
  return reqJson<RoadmapDoc>(`/api/projects/${encodeURIComponent(projectId)}/roadmap`)
}

export function updateProjectApi(
  projectId: string,
  body: Partial<Omit<ProjectRecord, 'id' | 'created_at' | 'updated_at' | 'task_total' | 'task_done'>> & {
    init_workspace_dir?: boolean
  },
) {
  return reqJson<ProjectRecord>(`/api/projects/${encodeURIComponent(projectId)}`, {
    method: 'PUT',
    body: JSON.stringify(body),
  })
}

export function deleteProjectApi(projectId: string, force = false) {
  const qs = force ? '?force=true' : ''
  return reqJson<{ ok: boolean }>(`/api/projects/${encodeURIComponent(projectId)}${qs}`, {
    method: 'DELETE',
  })
}

export function copyProjectApi(
  projectId: string,
  body: {
    name?: string
    workspace_id?: string
    description?: string
    group_id?: string
    workspace_dir?: string
    git_url?: string
    as_template?: boolean
    template_category?: string
  },
) {
  return reqJson<ProjectRecord>(`/api/projects/${encodeURIComponent(projectId)}/copy`, {
    method: 'POST',
    body: JSON.stringify(body),
  })
}

export function createGroupApi(body: {
  name: string
  workspace_id?: string
  description?: string
  parent_id?: string
}) {
  return reqJson<ProjectGroup>('/api/projects/groups', {
    method: 'POST',
    body: JSON.stringify(body),
  })
}

export function updateGroupApi(
  groupId: string,
  body: { name?: string; description?: string; parent_id?: string },
) {
  return reqJson<ProjectGroup>(`/api/projects/groups/${encodeURIComponent(groupId)}`, {
    method: 'PUT',
    body: JSON.stringify(body),
  })
}

export function deleteGroupApi(groupId: string) {
  return reqJson<{ ok: boolean }>(`/api/projects/groups/${encodeURIComponent(groupId)}`, {
    method: 'DELETE',
  })
}

export function createProjectListApi(
  projectId: string,
  body: { name: string; color?: string; workflow_stage?: string },
) {
  return reqJson<ProjectListRecord>(`/api/projects/${encodeURIComponent(projectId)}/lists`, {
    method: 'POST',
    body: JSON.stringify(body),
  })
}

export function updateProjectListApi(
  listId: string,
  body: {
    name?: string
    color?: string
    workflow_stage?: string
    collapsed?: boolean
    status?: string
  },
) {
  return reqJson<ProjectListRecord>(`/api/projects/lists/${encodeURIComponent(listId)}`, {
    method: 'PUT',
    body: JSON.stringify(body),
  })
}

export function deleteProjectListApi(listId: string, force = false) {
  const qs = force ? '?force=true' : ''
  return reqJson<{ ok: boolean }>(`/api/projects/lists/${encodeURIComponent(listId)}${qs}`, {
    method: 'DELETE',
  })
}

export function reorderProjectListsApi(projectId: string, listIds: string[]) {
  return reqJson<{ ok: boolean }>(`/api/projects/${encodeURIComponent(projectId)}/lists/reorder`, {
    method: 'POST',
    body: JSON.stringify({ list_ids: listIds }),
  })
}

export function createProjectTaskApi(
  projectId: string,
  body: {
    list_id: string
    parent_id?: string
    title: string
    description?: string
    priority?: TaskPriority
    owner?: string
    start_date?: string
    due_date?: string
    plan_hours?: number
    tags?: string[]
    kind?: string
    workflow_status?: string
    handler?: string
    note?: string
    linked_agent_id?: string
  },
) {
  return reqJson<ProjectTaskRecord>(`/api/projects/${encodeURIComponent(projectId)}/tasks`, {
    method: 'POST',
    body: JSON.stringify(body),
  })
}

export function updateProjectTaskApi(
  taskId: string,
  body: Partial<{
    list_id: string
    title: string
    description: string
    status: 'active' | 'archived' | 'recycle'
    kind: string
    workflow_status: string
    handler: string
    note: string
    board_reopen: boolean
    /**
     * #72 裁决（写侧活跃态降级复核闸门 opt-in）：把 handling/review/reviewing
     * 任务降级回 open/backlog/blocked 时，人工路径（面板下拉、确认弹窗后重发）
     * 显式传 true =「已实时复核」；智能体路径不带此字段会被闸门拒绝并记
     * update_skipped_stale 审计事件（防回归，不可放宽）。
     */
    allow_demote: boolean
    completed: boolean
    finish_status: string
    priority: TaskPriority
    owner: string
    participants: string[]
    start_date: string
    due_date: string
    plan_hours: number
    actual_hours: number
    progress: number
    tags: string[]
    custom_values: Record<string, unknown>
    cover_file: string
    linked_agent_id: string
    linked_session_id: string
  }>,
) {
  return reqJson<ProjectTaskRecord>(`/api/projects/tasks/${encodeURIComponent(taskId)}`, {
    method: 'PUT',
    body: JSON.stringify(body),
  })
}

export function deleteProjectTaskApi(taskId: string, force = false) {
  const qs = force ? '?force=true' : ''
  return reqJson<{ ok: boolean }>(`/api/projects/tasks/${encodeURIComponent(taskId)}${qs}`, {
    method: 'DELETE',
  })
}

export function reorderProjectTasksApi(
  projectId: string,
  targetListId: string,
  taskIds: string[],
  opts?: { allowDemote?: boolean },
) {
  return reqJson<{ ok: boolean }>(`/api/projects/${encodeURIComponent(projectId)}/tasks/reorder`, {
    method: 'POST',
    body: JSON.stringify({
      target_list_id: targetListId,
      task_ids: taskIds,
      allow_demote: opts?.allowDemote ?? false,
    }),
  })
}

export function batchProjectTasksApi(
  projectId: string,
  body: {
    task_ids: string[]
    action:
      | 'move'
      | 'complete'
      | 'uncomplete'
      | 'priority'
      | 'owner'
      | 'tag'
      | 'archive'
      | 'recycle'
      | 'restore'
      | 'delete'
    target_list_id?: string
    priority?: string
    owner?: string
    tag_id?: string
    allow_demote?: boolean
  },
) {
  return reqJson<{ ok: boolean; updated: number }>(
    `/api/projects/${encodeURIComponent(projectId)}/tasks/batch`,
    {
      method: 'POST',
      body: JSON.stringify(body),
    },
  )
}

export function convertProjectTaskApi(taskId: string, parentId: string | null) {
  return reqJson<ProjectTaskRecord>(`/api/projects/tasks/${encodeURIComponent(taskId)}/convert`, {
    method: 'POST',
    body: JSON.stringify({ parent_id: parentId }),
  })
}

export function getTaskDetailApi(taskId: string) {
  return reqJson<TaskDetailResponse>(`/api/projects/tasks/${encodeURIComponent(taskId)}`)
}

export function restoreTaskDescVersionApi(taskId: string, verId: string) {
  return reqJson<ProjectTaskRecord>(
    `/api/projects/tasks/${encodeURIComponent(taskId)}/desc-versions/${encodeURIComponent(verId)}/restore`,
    { method: 'POST' },
  )
}

export function addTaskLinkApi(
  projectId: string,
  sourceTaskId: string,
  targetTaskId: string,
  linkType: LinkType = 'FS',
) {
  return reqJson<TaskLinkRecord>(`/api/projects/${encodeURIComponent(projectId)}/links`, {
    method: 'POST',
    body: JSON.stringify({
      source_task_id: sourceTaskId,
      target_task_id: targetTaskId,
      link_type: linkType,
    }),
  })
}

export function deleteTaskLinkApi(linkId: string) {
  return reqJson<{ ok: boolean }>(`/api/projects/links/${encodeURIComponent(linkId)}`, {
    method: 'DELETE',
  })
}

export function addTaskAttachmentApi(
  taskId: string,
  body: { file_path: string; file_name?: string; file_size?: number; is_cover?: boolean },
) {
  return reqJson<TaskAttachmentRecord>(
    `/api/projects/tasks/${encodeURIComponent(taskId)}/attachments`,
    {
      method: 'POST',
      body: JSON.stringify(body),
    },
  )
}

export function updateTaskAttachmentApi(attId: string, isCover: boolean) {
  return reqJson<TaskAttachmentRecord>(`/api/projects/attachments/${encodeURIComponent(attId)}`, {
    method: 'PUT',
    body: JSON.stringify({ is_cover: isCover }),
  })
}

export function deleteTaskAttachmentApi(attId: string) {
  return reqJson<{ ok: boolean }>(`/api/projects/attachments/${encodeURIComponent(attId)}`, {
    method: 'DELETE',
  })
}

export function addTaskCommentApi(taskId: string, content: string, author = '你') {
  return reqJson<TaskCommentRecord>(`/api/projects/tasks/${encodeURIComponent(taskId)}/comments`, {
    method: 'POST',
    body: JSON.stringify({ content, author }),
  })
}

export function updateTaskCommentApi(commentId: string, content: string) {
  return reqJson<TaskCommentRecord>(`/api/projects/comments/${encodeURIComponent(commentId)}`, {
    method: 'PUT',
    body: JSON.stringify({ content }),
  })
}

export function deleteTaskCommentApi(commentId: string) {
  return reqJson<{ ok: boolean }>(`/api/projects/comments/${encodeURIComponent(commentId)}`, {
    method: 'DELETE',
  })
}

export function fetchMyTasksApi(workspaceId?: string) {
  return reqJson<MyTasksResponse>(`/api/projects/my-tasks${workspaceQs(workspaceId)}`)
}

export function fetchGlobalCalendarApi(workspaceId?: string) {
  return reqJson<{ items: MyTaskItem[] }>(`/api/projects/calendar${workspaceQs(workspaceId)}`).then(
    (r) => r.items,
  )
}

export function fetchProjectAnalyticsApi(projectId: string) {
  return reqJson<ProjectAnalytics>(`/api/projects/${encodeURIComponent(projectId)}/analytics`)
}

export function fetchProjectActivitiesApi(projectId: string, limit = 100) {
  return reqJson<{ items: ProjectActivityRecord[] }>(
    `/api/projects/${encodeURIComponent(projectId)}/activities?limit=${limit}`,
  ).then((r) => r.items)
}

export function exportProjectHref(projectId: string, format: 'json' | 'csv') {
  return apiUrl(`/api/projects/${encodeURIComponent(projectId)}/export?format=${format}`)
}

export function importProjectTasksApi(projectId: string, format: 'json' | 'csv', data: string) {
  return reqJson<{ created_lists: number; imported_tasks: number; errors: string[] }>(
    `/api/projects/${encodeURIComponent(projectId)}/import`,
    {
      method: 'POST',
      body: JSON.stringify({ format, data }),
    },
  )
}

export type ProbeDirResult = {
  path: string
  suggested_name: string
  is_git: boolean
  git_branch: string
  git_url?: string
  subdirs: string[]
  docs_dir: string
  doc_count: number
  suggested_description: string
}

export function extractGitRepoName(raw: string): string {
  const trimmed = raw.trim().replace(/\/+$/, '')
  if (!trimmed) return ''
  // Standard HTTP(S)/SSH URL with host + at least owner/repo
  if (/^(https?|ssh):\/\//i.test(trimmed)) {
    try {
      const u = new URL(trimmed)
      const segs = u.pathname.split('/').filter(Boolean)
      if (segs.length < 2) return ''
      return segs[segs.length - 1].replace(/\.git$/i, '').trim()
    } catch {
      return ''
    }
  }
  // SCP-style SSH URL: git@host:owner/repo(.git)
  const scp = /^[^/\s@]+@[^/\s:]+:(.+)$/.exec(trimmed)
  if (scp) {
    const segs = scp[1].split('/').filter(Boolean)
    if (segs.length === 0) return ''
    return segs[segs.length - 1].replace(/\.git$/i, '').trim()
  }
  return ''
}

export function formatGitRepoLabel(raw: string): string {
  const trimmed = raw.trim().replace(/\/+$/, '')
  if (!trimmed) return ''
  if (/^(https?|ssh):\/\//i.test(trimmed)) {
    try {
      const u = new URL(trimmed)
      const path = u.pathname.replace(/^\/+/, '').replace(/\.git$/i, '')
      return path || u.host
    } catch {
      return trimmed
    }
  }
  const scp = /^[^/\s@]+@([^/\s:]+):(.+)$/.exec(trimmed)
  if (scp) {
    return scp[2].replace(/\.git$/i, '') || scp[1]
  }
  return trimmed
}

export function safeExternalGitHref(raw: string): string | null {
  const trimmed = raw.trim()
  if (!/^https?:\/\//i.test(trimmed)) return null
  try {
    const u = new URL(trimmed)
    if (u.protocol !== 'http:' && u.protocol !== 'https:') return null
    if (u.username || u.password) return null
    return trimmed.replace(/\.git$/i, '')
  } catch {
    return null
  }
}

export function isExternalProjectDir(dir: string): boolean {
  const t = dir.trim()
  return t.startsWith('/') || t.startsWith('~') || /^[A-Za-z]:/.test(t)
}

export function probeProjectDirApi(path: string) {
  return reqJson<ProbeDirResult>('/api/projects/probe-dir', {
    method: 'POST',
    body: JSON.stringify({ path }),
  })
}

export function listProjectFilesApi(
  projectId: string,
  subpath = '',
  sort = 'name',
  descending = false,
) {
  const qs = new URLSearchParams({
    path: subpath,
    sort,
    descending: descending ? 'true' : 'false',
  })
  return reqJson<{
    root_path: string
    path: string
    is_external: boolean
    items: Array<{
      name: string
      path: string
      kind: 'file' | 'directory'
      size: number
      modified_at: string
      revision: string
      starred: boolean
      tags: string[]
      locked_by: string | null
    }>
  }>(`/api/projects/${encodeURIComponent(projectId)}/files?${qs.toString()}`)
}

export function readProjectFileContentApi(projectId: string, subpath: string) {
  return reqJson<{
    path: string
    name: string
    size: number
    mime: string
    is_binary: boolean
    too_large: boolean
    content: string
  }>(
    `/api/projects/${encodeURIComponent(projectId)}/files/content?path=${encodeURIComponent(subpath)}`,
  )
}

export function projectFileRawHref(projectId: string, subpath: string, download = false) {
  const qs = new URLSearchParams({ path: subpath })
  if (download) qs.set('download', 'true')
  return apiUrl(`/api/projects/${encodeURIComponent(projectId)}/files/raw?${qs.toString()}`)
}

export function writeProjectFileApi(projectId: string, path: string, content: string) {
  return reqJson<{ ok: boolean; path: string }>(
    `/api/projects/${encodeURIComponent(projectId)}/files/write`,
    {
      method: 'POST',
      body: JSON.stringify({ path, content }),
    },
  )
}

export function mkdirProjectFileApi(projectId: string, path: string) {
  return reqJson<{ ok: boolean; path: string }>(
    `/api/projects/${encodeURIComponent(projectId)}/files/mkdir`,
    {
      method: 'POST',
      body: JSON.stringify({ path }),
    },
  )
}

export function renameProjectFileApi(projectId: string, from: string, to: string) {
  return reqJson<{ ok: boolean; from: string; to: string }>(
    `/api/projects/${encodeURIComponent(projectId)}/files/rename`,
    {
      method: 'POST',
      body: JSON.stringify({ from, to }),
    },
  )
}

export function syncDirToLibraryApi(collectionId: string, dir: string, name?: string) {
  return (async () => {
    await reqJson('/api/library/kb/collections', {
      method: 'POST',
      body: JSON.stringify({
        id: collectionId,
        name: name || collectionId,
        description: '从项目目录同步的文档集合',
        scope: 'user',
      }),
    }).catch(() => undefined)
    return reqJson<{ ok: boolean; report: { added_or_updated?: number; unchanged?: number } }>(
      '/api/library/kb/sync-dir',
      {
        method: 'POST',
        body: JSON.stringify({ collection_id: collectionId, dir }),
      },
    )
  })()
}

export type ProjectChatDraftRef = {
  kind: 'task' | 'testcase'
  id: string
  code?: string
  title: string
}

// ---------------------------------------------------------------------------
// Test Case & Test Run Management API
// ---------------------------------------------------------------------------

export type TestCasePriority = 'P0' | 'P1' | 'P2' | 'P3'
export type TestCaseType = 'functional' | 'api' | 'e2e' | 'unit' | 'security' | 'performance'
export type TestAutomationMode = 'manual' | 'agent' | 'command'
export type TestExecStatus = 'untested' | 'pending' | 'passed' | 'failed' | 'blocked' | 'skipped'

export type TestCaseStep = {
  step: string
  expected: string
}

export type TestCaseRecord = {
  id: string
  project_id: string
  seq_num: number
  code: string
  module: string
  title: string
  priority: TestCasePriority
  case_type: TestCaseType
  automation: TestAutomationMode
  automation_cmd: string
  preconditions: string
  steps: TestCaseStep[]
  tags: string[]
  linked_task_id: string
  last_status: TestExecStatus
  last_run_at: string
  status: 'active' | 'archived'
  sort_order: number
  created_by: string
  created_at: string
  updated_at: string
}

export type TestModuleStat = {
  name: string
  total: number
  passed: number
  failed: number
  blocked: number
  untested: number
}

export type TestSummary = {
  total_cases: number
  p0_cases: number
  automated_cases: number
  passed_cases: number
  failed_cases: number
  blocked_cases: number
  untested_cases: number
  pass_rate: number
  open_runs: number
}

export type TestRunSummary = {
  id: string
  project_id: string
  name: string
  description: string
  environment: string
  status: 'open' | 'completed' | 'archived'
  owner: string
  linked_session_id: string
  total: number
  passed: number
  failed: number
  blocked: number
  skipped: number
  pending: number
  pass_rate: number
  created_at: string
  updated_at: string
  completed_at: string
}

export type TestRunItemView = {
  id: string
  run_id: string
  case_id: string
  code: string
  module: string
  title: string
  priority: TestCasePriority
  case_type: TestCaseType
  automation: TestAutomationMode
  automation_cmd: string
  preconditions: string
  steps: TestCaseStep[]
  linked_task_id: string
  result: 'pending' | 'passed' | 'failed' | 'blocked' | 'skipped'
  actual_result: string
  evidence: string
  executed_by: string
  executed_at: string
  bug_task_id: string
  bug_task_title: string
  bug_task_completed: boolean
  bug_task_seq: number | null
}

export type TestRunDetail = {
  run: TestRunSummary
  items: TestRunItemView[]
}

export type TestOverviewResponse = {
  summary: TestSummary
  modules: TestModuleStat[]
  cases: TestCaseRecord[]
  runs: TestRunSummary[]
}

export function fetchProjectTestOverviewApi(projectId: string, includeArchived = false) {
  const qs = includeArchived ? '?include_archived=true' : ''
  return reqJson<TestOverviewResponse>(
    `/api/projects/${encodeURIComponent(projectId)}/test-overview${qs}`,
  )
}

export function createProjectTestCaseApi(
  projectId: string,
  payload: {
    module?: string
    title: string
    priority?: string
    case_type?: string
    automation?: string
    automation_cmd?: string
    preconditions?: string
    steps?: TestCaseStep[]
    tags?: string[]
    linked_task_id?: string
  },
) {
  return reqJson<TestCaseRecord>(`/api/projects/${encodeURIComponent(projectId)}/test-cases`, {
    method: 'POST',
    body: JSON.stringify(payload),
  })
}

export function updateProjectTestCaseApi(
  projectId: string,
  caseId: string,
  payload: Partial<{
    module: string
    title: string
    priority: string
    case_type: string
    automation: string
    automation_cmd: string
    preconditions: string
    steps: TestCaseStep[]
    tags: string[]
    linked_task_id: string
    last_status: string
    status: string
  }>,
) {
  return reqJson<TestCaseRecord>(
    `/api/projects/${encodeURIComponent(projectId)}/test-cases/${encodeURIComponent(caseId)}`,
    {
      method: 'PUT',
      body: JSON.stringify(payload),
    },
  )
}

export function deleteProjectTestCaseApi(projectId: string, caseId: string, force = false) {
  const qs = force ? '?force=true' : ''
  return reqJson<{ ok: boolean }>(
    `/api/projects/${encodeURIComponent(projectId)}/test-cases/${encodeURIComponent(caseId)}${qs}`,
    { method: 'DELETE' },
  )
}

export function exportProjectTestCasesApi(projectId: string, format: 'markdown' | 'json') {
  return reqJson<{ format: string; data: string }>(
    `/api/projects/${encodeURIComponent(projectId)}/test-cases/export?format=${format}`,
  )
}

export function importProjectTestCasesApi(projectId: string, data: string) {
  return reqJson<{ ok: boolean; imported: number }>(
    `/api/projects/${encodeURIComponent(projectId)}/test-cases/import`,
    {
      method: 'POST',
      body: JSON.stringify({ data }),
    },
  )
}

export function aiGenerateProjectTestCasesApi(
  projectId: string,
  payload: { module?: string; task_id?: string; focus_prompt?: string },
) {
  return reqJson<{ ok: boolean; agent_id: string; session_id: string }>(
    `/api/projects/${encodeURIComponent(projectId)}/test-cases/ai-generate`,
    {
      method: 'POST',
      body: JSON.stringify(payload),
    },
  )
}

export function createProjectTestRunApi(
  projectId: string,
  payload: {
    name: string
    description?: string
    environment?: string
    case_ids?: string[]
    module?: string
    priorities?: string[]
    only_failed_or_untested?: boolean
  },
) {
  return reqJson<TestRunDetail>(`/api/projects/${encodeURIComponent(projectId)}/test-runs`, {
    method: 'POST',
    body: JSON.stringify(payload),
  })
}

export function fetchProjectTestRunDetailApi(projectId: string, runId: string) {
  return reqJson<TestRunDetail>(
    `/api/projects/${encodeURIComponent(projectId)}/test-runs/${encodeURIComponent(runId)}`,
  )
}

export function updateProjectTestRunApi(
  projectId: string,
  runId: string,
  payload: Partial<{
    name: string
    description: string
    environment: string
    status: 'open' | 'completed' | 'archived'
  }>,
) {
  return reqJson<TestRunSummary>(
    `/api/projects/${encodeURIComponent(projectId)}/test-runs/${encodeURIComponent(runId)}`,
    {
      method: 'PUT',
      body: JSON.stringify(payload),
    },
  )
}

export function deleteProjectTestRunApi(projectId: string, runId: string) {
  return reqJson<{ ok: boolean }>(
    `/api/projects/${encodeURIComponent(projectId)}/test-runs/${encodeURIComponent(runId)}`,
    { method: 'DELETE' },
  )
}

export function recordProjectTestRunItemApi(
  projectId: string,
  runId: string,
  caseId: string,
  payload: {
    result: 'pending' | 'passed' | 'failed' | 'blocked' | 'skipped'
    actual_result?: string
    evidence?: string
  },
) {
  return reqJson<TestRunItemView>(
    `/api/projects/${encodeURIComponent(projectId)}/test-runs/${encodeURIComponent(runId)}/items/${encodeURIComponent(caseId)}`,
    {
      method: 'PUT',
      body: JSON.stringify(payload),
    },
  )
}

export function createBugFromTestCaseApi(
  projectId: string,
  caseId: string,
  payload: { run_id?: string; actual_result?: string; evidence?: string },
) {
  const path = payload.run_id
    ? `/api/projects/${encodeURIComponent(projectId)}/test-runs/${encodeURIComponent(payload.run_id)}/items/${encodeURIComponent(caseId)}/bug`
    : `/api/projects/${encodeURIComponent(projectId)}/test-cases/${encodeURIComponent(caseId)}/bug`
  return reqJson<{ ok: boolean; task: ProjectTaskRecord }>(path, {
    method: 'POST',
    body: JSON.stringify({
      actual_result: payload.actual_result,
      evidence: payload.evidence,
    }),
  })
}

export function dispatchProjectTestRunApi(
  projectId: string,
  runId: string,
  payload: { agent_id?: string; extra_instructions?: string },
) {
  return reqJson<{
    ok: boolean
    agent_id: string
    agent_name: string
    session_id: string
    reused_session: boolean
  }>(
    `/api/projects/${encodeURIComponent(projectId)}/test-runs/${encodeURIComponent(runId)}/dispatch`,
    {
      method: 'POST',
      body: JSON.stringify(payload),
    },
  )
}
