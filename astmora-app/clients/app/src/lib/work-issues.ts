import type { IssueRuntimeSummary, RuntimeOverview, WorkIssue } from '@/api'

// 服务端可能返回的种类都要有中文标签；未知取值显示「其他」而不是英文原值。
export const KIND: Record<string, string> = {
  requirement: '需求',
  problem: '问题',
  optimization: '优化',
  bug: '问题',
  feature: '需求',
}

export const KIND_FILTERS: { value: string; label: string }[] = [
  { value: 'requirement', label: '需求' },
  { value: 'problem', label: '问题' },
  { value: 'optimization', label: '优化' },
  { value: 'other', label: '其他' },
]

// 服务端可能返回的状态（含 backlog / review 及关系动作写入的 duplicate / blocked / fixed）。
export const STATUS: Record<string, string> = {
  backlog: '规划池',
  open: '待分派',
  handling: '执行中',
  review: '待验收',
  reviewing: '待验收',
  done: '已收口',
  dismissed: '已放下',
  duplicate: '重复',
  blocked: '被挡住',
  fixed: '已修复',
  closed: '已关闭',
}

export const LANE_LABELS: Record<string, string> = {
  android: 'Android',
  web: 'Web 前端',
  server: '服务端',
  desktop: '桌面端',
  plugins: '插件',
  general: '综合',
}

export const LANE_FILTERS: { value: string; label: string }[] = [
  { value: 'android', label: 'Android' },
  { value: 'web', label: 'Web 前端' },
  { value: 'server', label: '服务端' },
  { value: 'desktop', label: '桌面端' },
  { value: 'plugins', label: '插件' },
  { value: 'general', label: '综合' },
]

export type FlowColumn = 'todo' | 'in_progress' | 'in_review' | 'done'

export const UNBOUND = '__unbound__'
export const BOARD_LIMIT = 500

export function sourceLabel(source: string) {
  if (source === 'user') return '你'
  return source || '未知'
}

export function projectName(path: string) {
  return path.startsWith('projects/') ? path.slice('projects/'.length) : path
}

export function canonicalProjectSlug(raw?: string | null) {
  const cleaned = (raw ?? '')
    .trim()
    .replace(/^projects\//, '')
    .trim()
    .replace(/[/\\]+$/, '')
  if (!cleaned) return ''
  const lastSeg = cleaned.split(/[/\\]/).pop()?.trim() ?? cleaned
  const ascii = lastSeg
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
  if (ascii && /[a-z0-9]/.test(ascii)) return ascii
  return lastSeg.toLowerCase()
}

export function projectMonogram(name: string) {
  const trimmed = name.trim()
  if (!trimmed) return 'PR'
  const words = trimmed.split(/[\s\-_/]+/).filter(Boolean)
  if (words.length >= 2 && /^[a-z0-9]/i.test(words[0]) && /^[a-z0-9]/i.test(words[1])) {
    return (words[0][0] + words[1][0]).toUpperCase()
  }
  const chars = [...trimmed.replace(/\s+/g, '')]
  if (chars.length === 1) return chars[0].toUpperCase()
  const first = chars[0]
  if (/[\u4e00-\u9fff]/.test(first)) return first
  return (chars[0] + (chars[1] ?? '')).toUpperCase()
}

export function statusText(status: string) {
  return STATUS[status] ?? '其他'
}

export function kindText(kind: string) {
  return KIND[kind] ?? '其他'
}

export function laneLabel(lane?: string | null) {
  if (!lane) return '综合'
  return LANE_LABELS[lane] ?? lane
}

// 种类归组：存量 bug / feature 与新枚举归到同一个筛选桶里。
export function kindGroup(kind: string) {
  if (kind === 'requirement' || kind === 'feature') return 'requirement'
  if (kind === 'problem' || kind === 'bug') return 'problem'
  if (kind === 'optimization') return 'optimization'
  return 'other'
}

// open / handling / review 算活跃流转中；backlog 属规划池；其余进「已关闭」。
export function active(status: string) {
  return status === 'open' || status === 'handling' || status === 'review' || status === 'reviewing'
}

export function isSyntheticFixtureIssue(title: string) {
  const t = title.trim()
  return (
    t.includes('验收夹具') ||
    t.includes('复测夹具') ||
    t.includes('回归夹具') ||
    t.startsWith('[UI复测') ||
    t.startsWith('[复测#') ||
    t.startsWith('[验证#') ||
    t.startsWith('[体验走查]')
  )
}

export function isProductReviewerHandler(handler: string, runtime?: Pick<IssueRuntimeSummary, 'handler_category'> | null) {
  if (runtime?.handler_category === 'product') return true
  const h = handler.trim().toLowerCase()
  return h.includes('product-experience') || h.includes('reviewer')
}

export function classifyFlowColumn(
  item: Pick<WorkIssue, 'status' | 'handler'>,
  runtime?: Pick<IssueRuntimeSummary, 'handler_category'> | null,
): FlowColumn {
  if (item.status === 'open' || item.status === 'backlog') return 'todo'
  if (item.status === 'review' || item.status === 'reviewing') return 'in_review'
  if (item.status === 'handling') {
    return isProductReviewerHandler(item.handler, runtime) ? 'in_review' : 'in_progress'
  }
  return 'done'
}

export type SystemHealthSummary = {
  level: 'running' | 'idle' | 'draining' | 'stalled' | 'degraded'
  label: string
  detail: string
}

export function computeSystemHealth(overview?: RuntimeOverview | null): SystemHealthSummary {
  if (!overview) {
    return { level: 'idle', label: '连接中', detail: '正在获取运行态势' }
  }
  if (overview.runtime.draining) {
    return {
      level: 'draining',
      label: '排空重启中',
      detail: `等待 ${overview.runtime.active_turns} 个活跃回合收尾`,
    }
  }
  const degradedModels = overview.llm_health.models.filter((m) => m.degraded)
  const activeLanes = overview.autonomy.active_lanes.length
  const queued = overview.autonomy.queued_issues.length
  const turns = overview.runtime.active_turns
  if (degradedModels.length > 0 && activeLanes === 0 && queued > 0) {
    return {
      level: 'degraded',
      label: '模型异常停滞',
      detail: `${degradedModels.map((m) => m.model_id).join(', ')} 近 1h 持续报错，${queued} 条工单滞留`,
    }
  }
  if (queued > 0 && activeLanes === 0 && turns === 0) {
    return {
      level: 'stalled',
      label: '队列停滞',
      detail: `${queued} 条在途工单无活跃进程，可点击唤醒调度`,
    }
  }
  if (degradedModels.length > 0) {
    return {
      level: 'degraded',
      label: '部分模型异常',
      detail: `${degradedModels.map((m) => m.model_id).join(', ')} 近 1h 报错`,
    }
  }
  if (activeLanes > 0 || turns > 0) {
    return {
      level: 'running',
      label: '自运行中',
      detail: `${activeLanes} 条泳道运行 · ${turns} 个活跃回合`,
    }
  }
  return {
    level: 'idle',
    label: '空闲待命',
    detail: '当前无在途执行任务',
  }
}

export function formatRelativeAge(iso?: string | null, nowMs = Date.now()) {
  if (!iso) return ''
  const ts = Date.parse(iso)
  if (Number.isNaN(ts)) return ''
  const diffSec = Math.max(0, Math.floor((nowMs - ts) / 1000))
  if (diffSec < 45) return '刚刚'
  const diffMin = Math.floor(diffSec / 60)
  if (diffMin < 60) return `${diffMin} 分钟前`
  const diffHour = Math.floor(diffMin / 60)
  if (diffHour < 24) return `${diffHour} 小时前`
  const diffDay = Math.floor(diffHour / 24)
  return `${diffDay} 天前`
}

export function formatDurationMs(ms?: number | null) {
  if (ms == null || !Number.isFinite(ms) || ms < 0) return ''
  if (ms < 1000) return `${Math.round(ms)}ms`
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)}s`
  const mins = Math.floor(ms / 60_000)
  const secs = Math.round((ms % 60_000) / 1000)
  return `${mins}m${secs}s`
}

export function inProject(item: WorkIssue, project: string) {
  if (!project) return true
  if (project === UNBOUND) return !item.project
  const itemRaw = projectName(item.project.trim())
  if (itemRaw === project) return true
  const itemSlug = canonicalProjectSlug(item.project)
  const targetSlug = canonicalProjectSlug(project)
  return Boolean(itemSlug && targetSlug && itemSlug === targetSlug)
}

export function matches(item: WorkIssue, project: string, kind: string, needle: string) {
  if (!inProject(item, project)) return false
  if (kind && kindGroup(item.kind) !== kind) return false
  const query = needle.trim().toLowerCase()
  if (!query) return true
  // 搜索词按列表里实际展示的写法去匹配：编号在界面上是「#12」，关联是「与 #7 重复」「被 #7 挡住」，
  // 只把裸数字塞进匹配串会让最自然的输入「#12」搜不到这条自己（提示语却写着可以按编号搜）。
  return [
    item.title,
    item.detail,
    item.project,
    projectName(item.project),
    item.source,
    sourceLabel(item.source),
    item.handler,
    item.note,
    String(item.id),
    `#${item.id}`,
    item.duplicateOf ? `与 #${item.duplicateOf} 重复` : '',
    item.blockedBy ? `被 #${item.blockedBy} 挡住` : '',
    kindText(item.kind),
    statusText(item.status),
  ]
    .join('\n')
    .toLowerCase()
    .includes(query)
}
