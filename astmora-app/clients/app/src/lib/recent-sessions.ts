import {
  isGroupChatWindow,
  isHubMindWindow,
  isMainSessionWindow,
  isSystemCreatedWindow,
  type WindowLike,
} from './chat-chrome.ts'
import {
  buildProjectLabelMap,
  resolveAgentProjectTeam,
  type AgentProjectTeamBadge,
} from './project-badges.ts'

export type RecentSessionAgentLike = {
  id: string
  name?: string
  nickname?: string
  roleName?: string
  status?: string
  archived?: boolean
  ownedProjects?: string[]
  updatedAt?: string
  workspace?: string
  windows?: Array<WindowLike & { id: string; title?: string | null; status?: string | null }>
}

export type CleanRecentSession = {
  key: string
  agentId: string
  agentLabel: string
  windowId: string
  title: string
  running: boolean
  pendingDecision?: boolean
  isMain?: boolean
  isSystem?: boolean
  closable: boolean
  updatedAt: string
}

export type AgentDirectoryEntry = {
  agentId: string
  label: string
  /** Role-focused short label when paired with a `projectTeam` badge (e.g. `专职 QA`). */
  compactLabel: string
  roleName: string
  projectTeam: AgentProjectTeamBadge | null
  isHub: boolean
  running: boolean
  pendingDecision: boolean
  updatedAt: string
  windows: CleanRecentSession[]
  openWindowCount: number
  runningWindowCount: number
  pendingWindowCount: number
}

export type AgentDirectorySnapshot = {
  hubEntry: AgentDirectoryEntry | null
  expertEntries: AgentDirectoryEntry[]
  totalAgents: number
}

export type FocusedConversationBuckets = {
  hubAgentId: string
  hubLabel: string
  hubThreads: CleanRecentSession[]
  expertThreads: CleanRecentSession[]
  totalAgents: number
}

const INTERNAL_SESSION_KINDS = new Set([
  'background',
  'fork',
  'review',
  'external',
  'system',
  'schedule',
  'subagent',
  'delegation',
  'coordinator',
])

const INTERNAL_SESSION_IDS = new Set([
  'brain-ops',
  'review',
  'guardian',
  'builder',
  'coach',
])

const EXTERNAL_CHANNEL_ID_PREFIXES = [
  'wecom-',
  'wechat-',
  'feishu-',
  'dingtalk-',
  'telegram-',
  'tg-',
  'slack-',
  'discord-',
  'qq-',
  'channel-',
  'bridge-',
]

const EXTERNAL_CHANNEL_TITLE_RE =
  /^(?:企业微信|飞书|钉钉|Telegram|Slack|Discord|微信)(?:\(|（|[\s·•:：])/i

const AUTOMATED_BENCH_TITLE_RE =
  /^\[(?:Plan Deduction|bench-[A-Z0-9_-]+|live-proof[^\]]*)\]/i

/**
 * Returns true only for human-facing conversation windows — excluding closed,
 * background/brain-ops, triad review, fork/subagent, external IM bridge
 * (WeCom/Feishu/Telegram/...), group reception, and automated benchmark windows.
 */
export function isCleanHumanSessionWindow(item: WindowLike, agentId = ''): boolean {
  if (item.closedAt) return false
  const id = (item.id || '').trim()
  if (!id) return false
  const lowerId = id.toLowerCase()

  if (INTERNAL_SESSION_IDS.has(lowerId)) return false
  if (isHubMindWindow(item)) return false
  if (isGroupChatWindow(item, agentId)) return false
  if (isSystemCreatedWindow(item, agentId)) return false

  const kind = (item.sessionKind || '').trim().toLowerCase()
  if (kind && INTERNAL_SESSION_KINDS.has(kind)) return false

  const wtype = (item.windowType || '').trim()
  if (wtype === '后台' || wtype === '子窗') return false

  if (EXTERNAL_CHANNEL_ID_PREFIXES.some((prefix) => lowerId.startsWith(prefix))) {
    return false
  }

  const title = (item.title || '').trim()
  if (title === '后台') return false
  if (title && EXTERNAL_CHANNEL_TITLE_RE.test(title)) return false
  if (title && AUTOMATED_BENCH_TITLE_RE.test(title)) return false

  return true
}

function resolveAgentDisplayLabel(agent: RecentSessionAgentLike): string {
  const nick = (agent.nickname || '').trim()
  if (nick) return nick
  const name = (agent.name || '').trim()
  if (name) return name
  return agent.id
}

function parseTs(iso?: string | null): number {
  if (!iso) return 0
  const ms = Date.parse(iso)
  return Number.isFinite(ms) ? ms : 0
}

function compareSessions(a: CleanRecentSession, b: CleanRecentSession): number {
  if (a.running !== b.running) return a.running ? -1 : 1
  if (Boolean(a.pendingDecision) !== Boolean(b.pendingDecision)) {
    return a.pendingDecision ? -1 : 1
  }
  return parseTs(b.updatedAt) - parseTs(a.updatedAt)
}

/**
 * Selects a quiet, noise-free list of recent human sessions.
 * Prioritizes explicitly opened chat threads (`chat-*`) and actively running sessions,
 * omitting all idle default `main` placeholders across specialist agents unless no
 * explicit threads exist yet.
 */
export function selectCleanRecentSessions(
  agents: ReadonlyArray<RecentSessionAgentLike>,
  limit = 8,
): CleanRecentSession[] {
  const explicit: CleanRecentSession[] = []
  let hubFallback: CleanRecentSession | null = null

  for (const agent of agents) {
    const agentLabel = resolveAgentDisplayLabel(agent)
    const windows = agent.windows ?? []

    for (const win of windows) {
      if (!isCleanHumanSessionWindow(win, agent.id)) continue
      const isMain = isMainSessionWindow(win, agent.id)
      const isRunning = win.status === 'running'
      const rawTitle = (win.title || '').trim()
      const displayTitle = isMain || !rawTitle || rawTitle === '主会话' ? agentLabel : rawTitle
      const entry: CleanRecentSession = {
        key: `${agent.id}::${isMain ? 'main' : win.id}`,
        agentId: agent.id,
        agentLabel,
        windowId: isMain ? '' : win.id,
        title: displayTitle,
        running: isRunning,
        closable: !isMain,
        updatedAt: win.updatedAt || agent.updatedAt || '',
      }

      if (isMain) {
        if (isRunning) {
          explicit.push(entry)
        } else if (agent.id === 'intelligence-hub' && !hubFallback) {
          hubFallback = entry
        }
        continue
      }

      explicit.push(entry)
    }
  }

  explicit.sort(compareSessions)

  if (explicit.length > 0) {
    return explicit.slice(0, limit)
  }
  return hubFallback ? [hubFallback] : []
}

/**
 * Organizes open sessions into the v3 Dual-Tier Focused conversation buckets:
 * 1) `hubThreads`: Primary Intelligence Hub threads (clean human chats, or all when `includeSystem` is on)
 * 2) `expertThreads`: Active specialist/project threads across other agents
 */
export function buildFocusedConversationBuckets(
  agents: ReadonlyArray<RecentSessionAgentLike>,
  options: {
    includeSystem?: boolean
    runningOnly?: boolean
    pendingSessionKeys?: ReadonlySet<string>
    hubLimit?: number
    expertLimit?: number
  } = {},
): FocusedConversationBuckets {
  const includeSystem = options.includeSystem ?? false
  const runningOnly = options.runningOnly ?? false
  const pendingKeys = options.pendingSessionKeys
  const hubLimit = options.hubLimit ?? 6
  const expertLimit = options.expertLimit ?? 6

  const hubAgent =
    agents.find((a) => a.id === 'intelligence-hub') ?? agents[0] ?? null
  const hubAgentId = hubAgent?.id ?? 'intelligence-hub'
  const hubLabel = hubAgent ? resolveAgentDisplayLabel(hubAgent) : '主脑'

  const hubThreads: CleanRecentSession[] = []
  let hubMainFallback: CleanRecentSession | null = null
  const expertThreads: CleanRecentSession[] = []

  for (const agent of agents) {
    const isHub = agent.id === hubAgentId
    const agentLabel = resolveAgentDisplayLabel(agent)
    const windows = agent.windows ?? []

    for (const win of windows) {
      if (win.closedAt) continue
      const isClean = isCleanHumanSessionWindow(win, agent.id)
      if (!isClean && !includeSystem) continue

      const isMain = isMainSessionWindow(win, agent.id)
      const isRunning = win.status === 'running'
      const normKey = `${agent.id}::${isMain ? 'main' : win.id}`
      const isPending = Boolean(pendingKeys?.has(normKey))

      if (runningOnly && !isRunning && !isPending) continue

      const rawTitle = (win.title || '').trim()
      const baseTitle = isMain || !rawTitle || rawTitle === '主会话' ? agentLabel : rawTitle
      const compactAgent =
        agentLabel.length > 8 ? `${agentLabel.slice(0, 7)}…` : agentLabel
      const displayTitle =
        !isHub && baseTitle !== agentLabel && baseTitle.length <= 3
          ? `${compactAgent} · ${baseTitle}`
          : baseTitle

      const entry: CleanRecentSession = {
        key: normKey,
        agentId: agent.id,
        agentLabel,
        windowId: isMain ? '' : win.id,
        title: displayTitle,
        running: isRunning,
        pendingDecision: isPending,
        isSystem: !isClean,
        closable: !isMain && !isHubMindWindow(win),
        updatedAt: win.updatedAt || agent.updatedAt || '',
      }

      if (isHub) {
        if (isMain && !isRunning && !isPending && !includeSystem) {
          hubMainFallback = entry
        } else {
          hubThreads.push(entry)
        }
      } else {
        // For non-hub agents, omit untouched idle `main` placeholders unless running/pending
        if (isMain && !isRunning && !isPending) continue
        expertThreads.push(entry)
      }
    }
  }

  hubThreads.sort(compareSessions)
  expertThreads.sort(compareSessions)

  const finalHub =
    hubThreads.length > 0
      ? hubThreads.slice(0, hubLimit)
      : !runningOnly && hubMainFallback
        ? [hubMainFallback]
        : []

  return {
    hubAgentId,
    hubLabel,
    hubThreads: finalHub,
    expertThreads: expertThreads.slice(0, expertLimit),
    totalAgents: agents.length,
  }
}

/**
 * Organizes the workspace around **Agents as first-class subjects** (each Agent owning
 * its main window plus parallel task windows).
 * - Hub agent (`intelligence-hub`) is returned as `hubEntry`
 * - Specialist / project agents are returned in `expertEntries` ordered by:
 *   running -> pending decision -> most recently active
 * - Each agent carries its ordered open `windows` list (`主会话` first, then active windows)
 */
export function buildAgentDirectoryEntries(
  agents: ReadonlyArray<RecentSessionAgentLike>,
  options: {
    includeSystem?: boolean
    includeArchived?: boolean
    runningOnly?: boolean
    query?: string
    projectSlug?: string
    pendingSessionKeys?: ReadonlySet<string>
  } = {},
): AgentDirectorySnapshot {
  const includeSystem = options.includeSystem ?? false
  const includeArchived = options.includeArchived ?? false
  const runningOnly = options.runningOnly ?? false
  const needle = (options.query ?? '').trim().toLowerCase()
  const projectSlugFilter = (options.projectSlug ?? '').trim().toLowerCase()
  const pendingKeys = options.pendingSessionKeys
  const projectLabelMap = buildProjectLabelMap(agents)

  const hubId =
    agents.find((a) => a.id === 'intelligence-hub')?.id ?? agents[0]?.id ?? 'intelligence-hub'

  let hubEntry: AgentDirectoryEntry | null = null
  const expertEntries: AgentDirectoryEntry[] = []

  for (const agent of agents) {
    const isHub = agent.id === hubId
    if (!isHub && agent.archived && !includeArchived) continue
    const label = resolveAgentDisplayLabel(agent)
    const roleName = (agent.roleName || '').trim()
    const projectTeam = isHub ? null : resolveAgentProjectTeam(agent, projectLabelMap)
    const compactLabel = projectTeam?.roleSuffix || label
    const rawWindows = agent.windows ?? []

    let mainWin: CleanRecentSession | null = null
    const extraWins: CleanRecentSession[] = []
    let latestTs = parseTs(agent.updatedAt)
    let latestIso = agent.updatedAt || ''

    for (const win of rawWindows) {
      if (win.closedAt) continue
      const isClean = isCleanHumanSessionWindow(win, agent.id)
      if (!isClean && !includeSystem) continue

      const isMain = isMainSessionWindow(win, agent.id)
      const isRunning = win.status === 'running'
      const normKey = `${agent.id}::${isMain ? 'main' : win.id}`
      const isPending = Boolean(pendingKeys?.has(normKey))
      const rawTitle = (win.title || '').trim()
      const displayTitle = isMain ? '主会话' : rawTitle || win.id
      const winUpdatedAt = win.updatedAt || agent.updatedAt || ''
      const ts = parseTs(winUpdatedAt)
      if (ts > latestTs) {
        latestTs = ts
        latestIso = winUpdatedAt
      }

      const session: CleanRecentSession = {
        key: normKey,
        agentId: agent.id,
        agentLabel: label,
        windowId: isMain ? '' : win.id,
        title: displayTitle,
        running: isRunning,
        pendingDecision: isPending,
        isMain,
        isSystem: !isClean,
        closable: !isMain && !isHubMindWindow(win),
        updatedAt: winUpdatedAt,
      }

      if (isMain) {
        if (!mainWin) mainWin = session
      } else {
        extraWins.push(session)
      }
    }

    if (!mainWin) {
      const mainKey = `${agent.id}::main`
      mainWin = {
        key: mainKey,
        agentId: agent.id,
        agentLabel: label,
        windowId: '',
        title: '主会话',
        running: agent.status === 'running' && extraWins.every((w) => !w.running),
        pendingDecision: Boolean(pendingKeys?.has(mainKey)),
        isMain: true,
        isSystem: false,
        closable: false,
        updatedAt: agent.updatedAt || '',
      }
    }

    extraWins.sort(compareSessions)
    const allWindows = [mainWin, ...extraWins]
    const runningWindowCount = allWindows.filter((w) => w.running).length
    const pendingWindowCount = allWindows.filter((w) => w.pendingDecision).length
    const isAgentRunning = agent.status === 'running' || runningWindowCount > 0
    const isAgentPending = pendingWindowCount > 0

    if (runningOnly && !isAgentRunning && !isAgentPending) continue

    if (!isHub && projectSlugFilter && projectTeam?.slug !== projectSlugFilter) continue

    if (needle) {
      const agentMatches =
        `${label} ${agent.id} ${roleName} ${projectTeam?.label ?? ''} ${projectTeam?.slug ?? ''}`
          .toLowerCase()
          .includes(needle)
      const matchedWindows = allWindows.filter((w) => w.title.toLowerCase().includes(needle))
      if (!agentMatches && matchedWindows.length === 0) continue
    }

    const entry: AgentDirectoryEntry = {
      agentId: agent.id,
      label,
      compactLabel,
      roleName,
      projectTeam,
      isHub,
      running: isAgentRunning,
      pendingDecision: isAgentPending,
      updatedAt: latestIso,
      windows: allWindows,
      openWindowCount: allWindows.length,
      runningWindowCount,
      pendingWindowCount,
    }

    if (isHub) {
      hubEntry = entry
    } else {
      expertEntries.push(entry)
    }
  }

  expertEntries.sort((a, b) => {
    if (a.running !== b.running) return a.running ? -1 : 1
    if (a.pendingDecision !== b.pendingDecision) return a.pendingDecision ? -1 : 1
    const delta = parseTs(b.updatedAt) - parseTs(a.updatedAt)
    if (delta !== 0) return delta
    return a.label.localeCompare(b.label, 'zh')
  })

  const visibleTotalAgents = agents.filter(
    (agent) => agent.id === hubId || includeArchived || !agent.archived,
  ).length

  return {
    hubEntry,
    expertEntries,
    totalAgents: visibleTotalAgents,
  }
}

/** Formats an ISO timestamp into a compact Chinese relative label for sidebar rows. */
export function formatRelativeSessionTime(iso?: string | null, nowMs = Date.now()): string {
  const ms = parseTs(iso)
  if (!ms) return ''
  const diffSec = Math.max(0, Math.floor((nowMs - ms) / 1000))
  if (diffSec < 60) return '刚刚'
  const diffMin = Math.floor(diffSec / 60)
  if (diffMin < 60) return `${diffMin}分钟前`
  const diffHour = Math.floor(diffMin / 60)
  if (diffHour < 24) return `${diffHour}小时前`
  const diffDay = Math.floor(diffHour / 24)
  if (diffDay === 1) return '昨天'
  if (diffDay < 7) return `${diffDay}天前`
  const d = new Date(ms)
  return `${d.getMonth() + 1}月${d.getDate()}日`
}
