export type CompactSessionLabel = {
  badge?: string
  text: string
  full: string
}

export type WindowLike = {
  id: string
  title?: string | null
  status?: string | null
  windowType?: string | null
  parentSessionId?: string | null
  sessionKind?: string | null
  taskRef?: unknown
  closedAt?: string | null
  updatedAt?: string | null
}

export const HUB_MIND_SESSION_IDS = ['brain-ops'] as const

const ISSUE_PREFIX_RE =
  /^\[(?:Issue|Task|工单|任务)\s*(#?\d+)(?:\s*[·•|/-][^\]]*)?\]\s*(?:\[[^\]]+\]\s*)*(.*)$/i

const GROUP_PREFIX_RE =
  /^(?:(群聊接待主窗口)|(对外群聊)|(\[群聊\])|(企业微信|飞书|钉钉|Telegram|Slack|Discord|微信)\s*[·•]\s*group:)\s*(?:[·•|/-]\s*)?(.*)$/i

const GROUP_ID_PREFIXES = [
  'group-',
  'wecom-group-',
  'wechat-group-',
  'feishu-group-',
  'tg-group-',
  'telegram-group-',
  'discord-group-',
  'slack-group-',
  'dingtalk-group-',
]

const GROUP_TITLE_RE =
  /^(?:\[群聊\]|群聊接待主窗口|对外群聊|(?:企业微信|飞书|钉钉|Telegram|Slack|Discord|微信)\s*[·•]\s*group:)/i

const SYSTEM_ID_PREFIXES = [
  'auto:',
  'bg-',
  'job-',
  'schedule-',
  'cron-',
  'compact-',
  'fork-',
  'subagent-',
  'task-',
  'issue-',
  'plan-',
]

const SYSTEM_WINDOW_TYPES = new Set([
  'task',
  'issue',
  'background',
  'schedule',
  'coordinator',
  'subagent',
  'delegation',
  'system',
  'review',
])

const SYSTEM_TITLE_RE =
  /^(?:\[(?:Issue|Task|工单|任务|Plan Deduction|计划推演|自治|定时|背景|System)\b|进化复核|复盘复核)/i

/** Strip noisy `[Issue #N] [M1-E1]` / `[Task #N · server]` or group prefixes into a compact badge + concise label. */
export function formatCompactSessionLabel(rawTitle: string, isMain = false): CompactSessionLabel {
  const trimmed = rawTitle.trim()
  if (!trimmed) {
    const fallback = isMain ? '主会话' : '会话'
    return { text: fallback, full: fallback }
  }
  const match = ISSUE_PREFIX_RE.exec(trimmed)
  if (match) {
    const digits = match[1].replace(/^#/, '')
    const badge = `#${digits}`
    const rest = match[2].trim()
    return {
      badge,
      text: rest || `工单 ${badge}`,
      full: trimmed,
    }
  }
  const groupMatch = GROUP_PREFIX_RE.exec(trimmed)
  if (groupMatch) {
    const [, reception, external, bracket, channelName, restRaw] = groupMatch
    const rest = (restRaw ?? '').trim()
    if (reception || external || bracket) {
      return {
        badge: '群聊',
        text: rest || '群聊',
        full: trimmed,
      }
    }
    if (channelName) {
      const shortChannel = channelName === '企业微信' ? '企微群' : `${channelName}群`
      return {
        badge: shortChannel,
        text: rest || shortChannel,
        full: trimmed,
      }
    }
  }
  return { text: trimmed, full: trimmed }
}

/** Identify the Intelligence Hub's permanent fixed-brain windows. */
export function isHubMindWindow(item: WindowLike): boolean {
  return (HUB_MIND_SESSION_IDS as readonly string[]).includes(item.id.trim())
}

/** Identify group-chat reception / external group windows so they can be folded separately. */
export function isGroupChatWindow(item: WindowLike, agentId = ''): boolean {
  const id = item.id.trim()
  if (!id || id === 'main' || (agentId && id === `user:${agentId}`)) {
    return false
  }
  const lowerId = id.toLowerCase()
  if (GROUP_ID_PREFIXES.some((prefix) => lowerId.startsWith(prefix))) {
    return true
  }
  const wtype = (item.windowType ?? '').trim().toLowerCase()
  if (wtype === 'group') {
    return true
  }
  const title = (item.title ?? '').trim()
  if (title && GROUP_TITLE_RE.test(title)) {
    return true
  }
  return false
}

/** Identify system/automation-created windows (excluding group chat windows) so they can be folded out of the main tab bar. */
export function isSystemCreatedWindow(item: WindowLike, agentId = ''): boolean {
  const id = item.id.trim()
  if (!id || id === 'main' || (agentId && id === `user:${agentId}`)) {
    return false
  }
  if (isGroupChatWindow(item, agentId)) {
    return false
  }
  if (isHubMindWindow(item)) {
    return true
  }
  if (SYSTEM_ID_PREFIXES.some((prefix) => id.startsWith(prefix))) {
    return true
  }
  const wtype = (item.windowType ?? '').trim().toLowerCase()
  if (wtype && wtype !== 'main' && wtype !== 'chat' && SYSTEM_WINDOW_TYPES.has(wtype)) {
    return true
  }
  if (item.taskRef) {
    return true
  }
  const title = (item.title ?? '').trim()
  if (title && SYSTEM_TITLE_RE.test(title)) {
    return true
  }
  return false
}

/** Identify the canonical main session of an agent. */
export function isMainSessionWindow(item: WindowLike, agentId = ''): boolean {
  const id = item.id.trim()
  return id === 'main' || (Boolean(agentId) && id === `user:${agentId}`)
}

function parseTimestampMs(raw?: string | null): number {
  if (!raw) return 0
  const ms = Date.parse(raw)
  return Number.isFinite(ms) ? ms : 0
}

function compareRunningThenNewest<T extends WindowLike>(a: T, b: T): number {
  const ar = a.status === 'running' ? 1 : 0
  const br = b.status === 'running' ? 1 : 0
  if (ar !== br) return br - ar
  const at = parseTimestampMs(a.updatedAt ?? a.closedAt)
  const bt = parseTimestampMs(b.updatedAt ?? b.closedAt)
  return bt - at
}

function hubMindOrder(item: WindowLike): number {
  const idx = HUB_MIND_SESSION_IDS.indexOf(item.id.trim() as (typeof HUB_MIND_SESSION_IDS)[number])
  return idx === -1 ? Number.MAX_SAFE_INTEGER : idx
}

function compareSystemWindows<T extends WindowLike>(a: T, b: T): number {
  const oa = hubMindOrder(a)
  const ob = hubMindOrder(b)
  if (oa !== ob) return oa - ob
  return compareRunningThenNewest(a, b)
}

export type SystemInjectedMessageMeta = {
  badge: string
  preview: string
}

const SYSTEM_INJECTED_RULES: ReadonlyArray<{ prefixes: readonly string[]; badge: string }> = [
  { prefixes: ['[主脑调度指令'], badge: '任务派发' },
  { prefixes: ['[事件 · 执行脑回报汇总]'], badge: '后台任务汇报' },
  { prefixes: ['[Delegation Completed]'], badge: '协作任务完成' },
  { prefixes: ['[Background Fork Completed]'], badge: '后台任务完成' },
  { prefixes: ['[Escalation from '], badge: '专家上报协商' },
  { prefixes: ['[Collab message from '], badge: '协作消息' },
  {
    prefixes: [
      '[Scheduled Wake',
      '[Scheduled Task]',
      '[Scheduled Reminder]',
      '[定时任务]',
      '[Schedule Triggered]',
    ],
    badge: '定时任务触发',
  },
  { prefixes: ['[Soul Takeover '], badge: '重启接管恢复' },
  {
    prefixes: [
      '[System continuation]',
      '[System wrap-up]',
      '[System focus]',
      '[Attention Gate]',
      '[Triad wrap-up]',
    ],
    badge: '系统调度提示',
  },
]

function extractSystemMessagePreview(trimmed: string, matchedPrefix: string): string {
  const rawRest = trimmed.slice(matchedPrefix.length)
  const closeBracket = rawRest.indexOf(']')
  const body =
    !matchedPrefix.endsWith(']') && closeBracket !== -1
      ? rawRest.slice(closeBracket + 1).trim()
      : rawRest.trim()
  if (!body) return matchedPrefix
  const lines = body
    .split(/\r?\n/)
    .map((line) => line.replace(/^#{1,6}\s*/, '').replace(/^[-*]\s*/, '').trim())
    .filter((line) => line.length > 0 && !line.startsWith(']'))
  let digestBatchCount: number | null = null
  if (matchedPrefix === '[事件 · 执行脑回报汇总]') {
    const countMatch = lines[0]?.match(/^以下\s*(\d+)\s*项后台执行脑结果待你向主人消化汇报/)
    if (countMatch) {
      const parsed = Number.parseInt(countMatch[1], 10)
      if (Number.isFinite(parsed) && parsed > 1) digestBatchCount = parsed
    }
  }
  const rawCandidate =
    lines.find(
      (line) =>
        !line.startsWith('原任务：') &&
        !line.startsWith('目标：') &&
        !/^以下\s*\d+\s*项后台执行脑结果待你向主人消化汇报/.test(line),
    ) ??
    lines[0] ??
    body
  let candidate = rawCandidate
    .replace(/\*\*(.+?)\*\*/g, '$1')
    .replace(/\s*\(`(?:dir|fb|sched)_[a-zA-Z0-9_-]+`\)/g, '')
    .trim()
  if (digestBatchCount !== null && candidate) {
    candidate = `${candidate} 等 ${digestBatchCount} 项`
  }
  return candidate.length > 90 ? `${candidate.slice(0, 89)}…` : candidate
}

export type SystemHandoverCard = {
  badge: string
  status: 'done' | 'failed' | 'running' | 'info'
  statusLabel: string
  actor: string
  title: string
}

const INTERNAL_HANDOVER_ID_RE =
  /\s*(?:\[(?:fb|dir|sched|task|job|run|req)_[a-zA-Z0-9_-]+\]|\(`?(?:fb|dir|sched|task|job|run|req)_[a-zA-Z0-9_-]+`?\))/gi

/**
 * Turns raw runtime-injected callback metadata (e.g.
 * `[proj-astmora:brain-ops · done] [Astmora 项目负责人 · 后脑直派] 反馈修复 [fb_8b34741b7ab5]: ...`)
 * into a clean, human-readable handover card model free of internal IDs and bracket noise.
 */
export function parseSystemHandoverCard(meta: SystemInjectedMessageMeta): SystemHandoverCard {
  let rest = meta.preview.trim()
  const tokens: string[] = []
  while (rest.startsWith('[')) {
    const close = rest.indexOf(']')
    if (close === -1) break
    const content = rest.slice(1, close).trim()
    if (content) tokens.push(content)
    rest = rest.slice(close + 1).trim()
  }

  let status: SystemHandoverCard['status'] = 'info'
  let statusLabel = meta.badge
  let actor = ''

  for (const token of tokens) {
    const parts = token
      .split(/\s*[·•|]\s*/)
      .map((part) => part.trim())
      .filter(Boolean)
    for (const part of parts) {
      const lower = part.toLowerCase()
      if (lower === 'done' || lower === 'completed' || lower === 'ok' || lower === 'success' || part === '已完成') {
        status = 'done'
        statusLabel = '已完成'
        continue
      }
      if (lower === 'failed' || lower === 'error' || lower === 'timeout' || part === '失败' || part === '执行失败') {
        status = 'failed'
        statusLabel = '执行异常'
        continue
      }
      if (lower === 'running' || lower === 'in_progress' || part === '运行中') {
        status = 'running'
        statusLabel = '执行中'
        continue
      }
      if (part === '后脑直派' || part === '后台直派' || part === '直派') {
        continue
      }
      if (part === '后台') {
        if (!actor) actor = '后台执行'
        continue
      }
      const hasCjk = /[\u4e00-\u9fff]/.test(part)
      const looksLikeInternalId = /^[a-z0-9_-]+(?::[a-z0-9_-]+)+$/i.test(part)
      if (hasCjk) {
        actor = part
      } else if (!actor && !looksLikeInternalId) {
        actor = part
      }
    }
  }

  const cleanedTitle = rest
    .replace(INTERNAL_HANDOVER_ID_RE, '')
    .replace(/^\s*[:：\-·]\s*/, '')
    .replace(/\s*[:：]\s*/g, '：')
    .replace(/\s{2,}/g, ' ')
    .trim()

  return {
    badge: meta.badge,
    status,
    statusLabel,
    actor,
    title: cleanedTitle || meta.preview,
  }
}

/**
 * Recognizes runtime-injected callbacks/wakes stored with `role: "user"` in session
 * history (e.g. legacy `[Delegation Completed]` entries) so the chat view renders
 * them as muted collapsible system notices instead of right-aligned human bubbles.
 */
export function classifySystemInjectedMessage(text: string): SystemInjectedMessageMeta | null {
  const trimmed = text.trimStart()
  if (!trimmed.startsWith('[')) return null
  for (const rule of SYSTEM_INJECTED_RULES) {
    const hit = rule.prefixes.find((prefix) => trimmed.startsWith(prefix))
    if (hit) {
      return {
        badge: rule.badge,
        preview: extractSystemMessagePreview(trimmed, hit),
      }
    }
  }
  return null
}

export type WindowChildEntry<T extends WindowLike> = {
  item: T
  parentId: string
  depth: number
}

export type FlatWindowTab<T extends WindowLike> = {
  window: T
  isMain: boolean
  isBackBrain: boolean
  children: WindowChildEntry<T>[]
  activeChild: WindowChildEntry<T> | null
  runningChildCount: number
}

/**
 * Tile all top-level open windows flat in order (main first, then running/newest), while folding
 * child/fork windows under their respective `parentSessionId` parent tab (routing background
 * workers under `brain-ops` when present).
 *
 * Under Single-Brain v6, `brain-ops` is shared transparently across all tabs and is hidden from
 * the top tab bar by default unless the user is actively inspecting `brain-ops` or one of its
 * child windows (e.g. via the bottom floating activity pill).
 */
export function buildFlatWindowTabs<T extends WindowLike>(
  openWindows: T[],
  archivedWindows: T[],
  activeSessionId: string,
  agentId = '',
): {
  tabs: FlatWindowTab<T>[]
  archivedList: T[]
  activeArchivedWindow: T | null
  backBrainTab: FlatWindowTab<T> | null
} {
  const openById = new Map<string, T>()
  let mainWindow: T | null = null
  let backBrainWindow: T | null = null
  for (const item of openWindows) {
    const id = item.id.trim()
    if (!id) continue
    if (!openById.has(id)) {
      openById.set(id, item)
    }
    if (!mainWindow && isMainSessionWindow(item, agentId)) {
      mainWindow = item
    }
    if (!backBrainWindow && (HUB_MIND_SESSION_IDS as readonly string[]).includes(id)) {
      backBrainWindow = item
    }
  }
  const mainId = mainWindow ? mainWindow.id.trim() : ''
  const backBrainId = backBrainWindow ? backBrainWindow.id.trim() : ''

  const resolveDirectParentId = (item: T): string | null => {
    const id = item.id.trim()
    if (!id || isMainSessionWindow(item, agentId)) {
      return null
    }
    if ((HUB_MIND_SESSION_IDS as readonly string[]).includes(id)) {
      return null
    }
    const raw = item.parentSessionId?.trim() ?? ''
    if (
      backBrainId &&
      backBrainId !== id &&
      (id.startsWith('bg-') || id.startsWith('job-')) &&
      (!raw || raw === 'main' || (agentId && raw === `user:${agentId}`))
    ) {
      return backBrainId
    }
    if (raw) {
      const candidate =
        (raw === 'main' || (agentId && raw === `user:${agentId}`)) && mainId ? mainId : raw
      if (candidate !== id && openById.has(candidate)) {
        return candidate
      }
      return null
    }
    if (
      item.sessionKind === 'fork' ||
      id.startsWith('fork-') ||
      id.startsWith('subagent-')
    ) {
      return mainId || null
    }
    return null
  }

  const directParentMap = new Map<string, string | null>()
  for (const item of openWindows) {
    const id = item.id.trim()
    if (!id || directParentMap.has(id)) continue
    directParentMap.set(id, resolveDirectParentId(item))
  }

  // Guard against malformed parent cycles so every window stays reachable.
  for (const id of directParentMap.keys()) {
    const visited = new Set<string>([id])
    let cur = id
    while (true) {
      const parentId = directParentMap.get(cur) ?? null
      if (!parentId) break
      if (visited.has(parentId)) {
        directParentMap.set(cur, null)
        break
      }
      visited.add(parentId)
      cur = parentId
    }
  }

  const topLevelWindows: T[] = []
  const childrenByParent = new Map<string, T[]>()
  for (const item of openWindows) {
    const id = item.id.trim()
    if (!id) continue
    const parentId = directParentMap.get(id) ?? null
    if (!parentId) {
      topLevelWindows.push(item)
    } else {
      const bucket = childrenByParent.get(parentId)
      if (bucket) {
        bucket.push(item)
      } else {
        childrenByParent.set(parentId, [item])
      }
    }
  }

  const topLevelRank = (item: T): number => {
    if (isMainSessionWindow(item, agentId)) return 0
    if ((HUB_MIND_SESSION_IDS as readonly string[]).includes(item.id.trim())) return 1
    return 2
  }
  topLevelWindows.sort((a, b) => {
    const ra = topLevelRank(a)
    const rb = topLevelRank(b)
    if (ra !== rb) return ra - rb
    return compareRunningThenNewest(a, b)
  })
  for (const siblings of childrenByParent.values()) {
    siblings.sort(compareSystemWindows)
  }

  const collectChildren = (parentId: string, depth: number, out: WindowChildEntry<T>[]) => {
    const kids = childrenByParent.get(parentId)
    if (!kids) return
    for (const kid of kids) {
      out.push({ item: kid, parentId, depth })
      collectChildren(kid.id.trim(), depth + 1, out)
    }
  }

  const allTabs: FlatWindowTab<T>[] = topLevelWindows.map((win) => {
    const children: WindowChildEntry<T>[] = []
    collectChildren(win.id.trim(), 1, children)
    const activeChild = activeSessionId
      ? (children.find((entry) => entry.item.id === activeSessionId) ?? null)
      : null
    const runningChildCount = children.filter((entry) => entry.item.status === 'running').length
    const wid = win.id.trim()
    return {
      window: win,
      isMain: isMainSessionWindow(win, agentId),
      isBackBrain: (HUB_MIND_SESSION_IDS as readonly string[]).includes(wid),
      children,
      activeChild,
      runningChildCount,
    }
  })

  const backBrainTab = allTabs.find((tab) => tab.isBackBrain) ?? null
  const normalizedActiveId = activeSessionId.trim()
  const tabs = allTabs.filter(
    (tab) =>
      !tab.isBackBrain ||
      (Boolean(normalizedActiveId) && tab.window.id.trim() === normalizedActiveId) ||
      tab.activeChild !== null,
  )

  const archivedList = [...archivedWindows].sort(compareRunningThenNewest)
  const activeArchivedWindow = activeSessionId
    ? (archivedList.find((item) => item.id === activeSessionId) ?? null)
    : null

  return {
    tabs,
    archivedList,
    activeArchivedWindow,
    backBrainTab,
  }
}
