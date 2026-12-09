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
  taskRef?: unknown
  closedAt?: string | null
  updatedAt?: string | null
}

export const HUB_MIND_SESSION_IDS = ['mind-tactical', 'mind-ops', 'mind-strategy'] as const

const HUB_MIND_TITLE_RE = /^(统筹调度脑|守门自愈脑|战略反思脑)(?:\s*[·•]\s*(.*))?$/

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
  const mindMatch = HUB_MIND_TITLE_RE.exec(trimmed)
  if (mindMatch) {
    const [, brainName, restRaw] = mindMatch
    const rest = (restRaw ?? '').trim()
    return {
      badge: '常驻脑',
      text: rest ? `${brainName} · ${rest}` : brainName,
      full: trimmed,
    }
  }
  return { text: trimmed, full: trimmed }
}

/** Identify the Intelligence Hub's permanent fixed-brain windows. */
export function isHubMindWindow(item: WindowLike): boolean {
  const id = item.id.trim()
  return (HUB_MIND_SESSION_IDS as readonly string[]).includes(id)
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
  const idx = HUB_MIND_SESSION_IDS.indexOf(
    item.id.trim() as (typeof HUB_MIND_SESSION_IDS)[number],
  )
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
  { prefixes: ['[Delegation Completed]'], badge: '后台委派回调' },
  { prefixes: ['[Background Fork Completed]'], badge: '后台子任务回调' },
  { prefixes: ['[Escalation from '], badge: '专家上报协商' },
  { prefixes: ['[Collab message from '], badge: '协作消息' },
  {
    prefixes: ['[Scheduled Task]', '[Scheduled Reminder]', '[定时任务]', '[Schedule Triggered]'],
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
  const candidate = lines.find((line) => !line.startsWith('原任务：') && !line.startsWith('目标：')) ?? lines[0] ?? body
  return candidate.length > 90 ? `${candidate.slice(0, 89)}…` : candidate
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

export function partitionSessionWindows<T extends WindowLike>(
  openWindows: T[],
  archivedWindows: T[],
  activeSessionId: string,
  agentId = '',
): {
  mainWindow: T | null
  manualWindows: T[]
  userWindows: T[]
  activeSystemWindows: T[]
  groupWindows: T[]
  archivedList: T[]
  activeMainChild: { item: T; bucket: 'system_active' } | null
  activeGroupWindow: T | null
  activeUserWindow: T | null
  activeArchivedWindow: T | null
  activeCollapsedWindow: { item: T; bucket: 'system_active' | 'group' | 'archived' } | null
} {
  let mainWindow: T | null = null
  const userWindows: T[] = []
  const activeSystemWindows: T[] = []
  const groupWindows: T[] = []
  for (const item of openWindows) {
    if (isMainSessionWindow(item, agentId)) {
      if (!mainWindow) mainWindow = item
    } else if (isGroupChatWindow(item, agentId)) {
      groupWindows.push(item)
    } else if (isSystemCreatedWindow(item, agentId)) {
      activeSystemWindows.push(item)
    } else {
      userWindows.push(item)
    }
  }
  activeSystemWindows.sort(compareSystemWindows)
  groupWindows.sort(compareRunningThenNewest)
  userWindows.sort(compareRunningThenNewest)

  const archivedList = [...archivedWindows].sort(compareRunningThenNewest)
  const manualWindows = mainWindow ? [mainWindow, ...userWindows] : [...userWindows]

  let activeMainChild: { item: T; bucket: 'system_active' } | null = null
  let activeGroupWindow: T | null = null
  let activeUserWindow: T | null = null
  let activeArchivedWindow: T | null = null
  let activeCollapsedWindow: { item: T; bucket: 'system_active' | 'group' | 'archived' } | null =
    null

  if (activeSessionId) {
    const activeSys = activeSystemWindows.find((item) => item.id === activeSessionId)
    if (activeSys) {
      activeMainChild = { item: activeSys, bucket: 'system_active' }
      activeCollapsedWindow = { item: activeSys, bucket: 'system_active' }
    } else {
      const groupHit = groupWindows.find((item) => item.id === activeSessionId)
      if (groupHit) {
        activeGroupWindow = groupHit
        activeCollapsedWindow = { item: groupHit, bucket: 'group' }
      } else {
        const userHit = userWindows.find((item) => item.id === activeSessionId)
        if (userHit) {
          activeUserWindow = userHit
        } else {
          const archivedHit = archivedList.find((item) => item.id === activeSessionId)
          if (archivedHit) {
            activeArchivedWindow = archivedHit
            activeCollapsedWindow = { item: archivedHit, bucket: 'archived' }
          }
        }
      }
    }
  }

  return {
    mainWindow,
    manualWindows,
    userWindows,
    activeSystemWindows,
    groupWindows,
    archivedList,
    activeMainChild,
    activeGroupWindow,
    activeUserWindow,
    activeArchivedWindow,
    activeCollapsedWindow,
  }
}
