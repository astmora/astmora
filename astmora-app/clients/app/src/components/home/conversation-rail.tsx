import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate, useRouterState } from '@tanstack/react-router'
import {
  Bell,
  BellOff,
  Check,
  ChevronDown,
  ChevronRight,
  Filter,
  Lock,
  MessageSquare,
  PanelLeftClose,
  Plus,
  Search,
  Sparkles,
  UserPlus,
  Users,
  X,
} from 'lucide-react'
import { useEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent } from 'react'

import {
  closeWindow,
  computeGroupUnreadSummary,
  effectiveGroupKind,
  listAgents,
  listChoices,
  listGroups,
  listPendingApprovals,
  listServiceNotices,
  makeGroupAgentParam,
  openWindow,
  unarchiveAgent,
  type GroupKind,
  type GroupView,
} from '@/api'
import { CreateGroupDialog, JoinGroupDialog } from '@/components/group-chat-pane'
import { GROUP_MENTIONS_EVENT, getMentionedGroupIds } from '@/components/group-notifier'
import { ensureMessagesRoster } from '@/components/layout/app-sidebar'
import { Face, GroupAvatar } from '@/face'
import {
  buildAgentDirectoryEntries,
  formatRelativeSessionTime,
  type AgentDirectoryEntry,
  type CleanRecentSession,
} from '@/lib/recent-sessions'
import { collectProjectTeams } from '@/lib/project-badges'

type RailTab = 'agents' | 'groups'

function normSessionKey(agentId: string, sessionId?: string | null): string {
  const clean = (sessionId || '').trim()
  const norm = !clean || clean === 'main' || clean === `user:${agentId}` ? 'main' : clean
  return `${agentId}::${norm}`
}

export function HomeConversationRail() {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const location = useRouterState({ select: (state) => state.location })
  const search = (location.search ?? {}) as {
    agent?: unknown
    window?: unknown
    group?: unknown
  }
  const routeAgent = typeof search.agent === 'string' ? search.agent : ''
  const routeWindow = typeof search.window === 'string' ? search.window : ''
  const routeGroup = typeof search.group === 'string' ? search.group : ''
  const normalizedRouteWindow =
    !routeWindow || routeWindow === 'main' || routeWindow === `user:${routeAgent}`
      ? ''
      : routeWindow

  const [activeTab, setActiveTab] = useState<RailTab>(() => (routeGroup ? 'groups' : 'agents'))
  const [agentQuery, setAgentQuery] = useState('')
  const [groupQuery, setGroupQuery] = useState('')
  const [includeSystem, setIncludeSystem] = useState(false)
  const [runningOnly, setRunningOnly] = useState(false)
  const [projectFilter, setProjectFilter] = useState('')
  const [archivedSectionOpen, setArchivedSectionOpen] = useState(false)
  const [wakingAgentId, setWakingAgentId] = useState('')
  const [filterOpen, setFilterOpen] = useState(false)
  const [expandedAgents, setExpandedAgents] = useState<Record<string, boolean>>({})
  const [closingKey, setClosingKey] = useState('')
  const [creatingForAgent, setCreatingForAgent] = useState('')
  const [createGroupOpen, setCreateGroupOpen] = useState(false)
  const [createGroupKind, setCreateGroupKind] = useState<GroupKind>('local_chat')
  const [joinGroupOpen, setJoinGroupOpen] = useState(false)
  const [mentionedGroupIds, setMentionedGroupIds] = useState<Set<string>>(() =>
    getMentionedGroupIds(),
  )

  useEffect(() => {
    const sync = () => setMentionedGroupIds(getMentionedGroupIds())
    window.addEventListener(GROUP_MENTIONS_EVENT, sync)
    return () => window.removeEventListener(GROUP_MENTIONS_EVENT, sync)
  }, [])

  const openGroupCreator = (kind: GroupKind) => {
    setCreateGroupKind(kind)
    setCreateGroupOpen(true)
  }

  const filterRef = useRef<HTMLDivElement | null>(null)
  const prevRouteGroupRef = useRef(routeGroup)

  useEffect(() => {
    const prevGroup = prevRouteGroupRef.current
    prevRouteGroupRef.current = routeGroup
    if (routeGroup) {
      setActiveTab('groups')
    } else if (routeAgent || prevGroup) {
      setActiveTab('agents')
    }
  }, [routeAgent, routeGroup])

  useEffect(() => {
    if (!filterOpen) return
    const onPointerDown = (ev: PointerEvent) => {
      const target = ev.target as Node | null
      if (!target) return
      if (!filterRef.current?.contains(target)) setFilterOpen(false)
    }
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') setFilterOpen(false)
    }
    window.addEventListener('pointerdown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    return () => {
      window.removeEventListener('pointerdown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
    }
  }, [filterOpen])

  const agentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    staleTime: 15_000,
  })
  const groupsQuery = useQuery({
    queryKey: ['groups'],
    queryFn: () => listGroups('mine'),
    staleTime: 10_000,
    refetchInterval: 20_000,
    retry: false,
  })
  const noticesQuery = useQuery({
    queryKey: ['service-notices'],
    queryFn: () => listServiceNotices(50),
    staleTime: 15_000,
    retry: false,
  })
  const pendingApprovalsQuery = useQuery({
    queryKey: ['approvals', 'all-pending'],
    queryFn: () => listPendingApprovals(),
    staleTime: 10_000,
    refetchInterval: 15_000,
    retry: false,
  })
  const pendingChoicesQuery = useQuery({
    queryKey: ['choices', 'all-pending'],
    queryFn: () => listChoices({ pending: true }),
    staleTime: 10_000,
    refetchInterval: 15_000,
    retry: false,
  })

  const pendingSessionKeys = useMemo(() => {
    const set = new Set<string>()
    for (const item of pendingApprovalsQuery.data?.items ?? []) {
      const aid = item.agent_id || ''
      const sid = item.session_id || 'main'
      if (aid) set.add(normSessionKey(aid, sid))
    }
    for (const item of pendingChoicesQuery.data?.items ?? []) {
      const aid = item.agent_id || ''
      const sid = item.session_id || 'main'
      if (aid) set.add(normSessionKey(aid, sid))
    }
    return set
  }, [pendingApprovalsQuery.data?.items, pendingChoicesQuery.data?.items])

  const projectTeams = useMemo(
    () => collectProjectTeams(agentsQuery.data ?? []),
    [agentsQuery.data],
  )

  const activeProjectTeam = useMemo(
    () => projectTeams.find((t) => t.slug === projectFilter) ?? null,
    [projectTeams, projectFilter],
  )

  const directory = useMemo(
    () =>
      buildAgentDirectoryEntries(agentsQuery.data ?? [], {
        includeSystem,
        runningOnly,
        query: agentQuery,
        projectSlug: projectFilter,
        pendingSessionKeys,
      }),
    [agentQuery, agentsQuery.data, includeSystem, pendingSessionKeys, projectFilter, runningOnly],
  )

  const archivedAgents = useMemo(
    () =>
      (agentsQuery.data ?? []).filter(
        (a) => a.archived === true && a.id !== 'intelligence-hub',
      ),
    [agentsQuery.data],
  )

  const groupUnreadSummary = computeGroupUnreadSummary(groupsQuery.data)
  const totalGroupUnread = groupUnreadSummary.loudUnread
  const noticeUnread = noticesQuery.data?.unreadCount ?? 0

  const groupsList = useMemo(() => {
    const raw = (groupsQuery.data?.groups ?? []).filter(
      (g) => effectiveGroupKind(g) !== 'state_machine',
    )
    const readSeqs = groupsQuery.data?.readSeqs ?? {}
    const pinnedSet = new Set(groupsQuery.data?.pinnedGroups ?? [])
    const mutedSet = new Set(groupsQuery.data?.mutedGroups ?? [])
    const avatars = groupsQuery.data?.groupAvatars ?? {}
    const q = groupQuery.trim().toLowerCase()
    return [...raw]
      .filter((g) => {
        if (!q) return true
        return `${g.name || ''} ${g.description || ''} ${g.id}`.toLowerCase().includes(q)
      })
      .map((g) => ({
        group: g,
        pinned: pinnedSet.has(g.id) || Boolean(g.is_account_mesh_all),
        muted: mutedSet.has(g.id),
        mentioned: mentionedGroupIds.has(g.id),
        avatarMembers: avatars[g.id] ?? [],
        unread: Math.max(0, (g.latest_seq ?? 0) - (readSeqs[g.id] ?? 0)),
      }))
      .sort((a, b) => {
        const aMeshAll = Boolean(a.group.is_account_mesh_all)
        const bMeshAll = Boolean(b.group.is_account_mesh_all)
        if (aMeshAll !== bMeshAll) return aMeshAll ? -1 : 1
        if (a.pinned !== b.pinned) return a.pinned ? -1 : 1
        return (b.group.updated_at || b.group.created_at || '').localeCompare(
          a.group.updated_at || a.group.created_at || '',
        )
      })
  }, [groupsQuery.data, groupQuery, mentionedGroupIds])

  const renderGroupBadge = (group: GroupView) => {
    if (group.is_account_mesh_all) {
      return (
        <span className="shrink-0 rounded bg-brand/12 px-1 py-0.5 text-[9.5px] font-medium leading-none text-brand dark:bg-brand/18 dark:text-brand-bright">
          组网全员
        </span>
      )
    }
    const kind = effectiveGroupKind(group)
    if (kind === 'local_chat') {
      return (
        <span className="shrink-0 rounded bg-emerald-500/12 px-1 py-0.5 text-[9.5px] font-medium leading-none text-emerald-600 dark:text-emerald-400">
          本地群
        </span>
      )
    }
    if (group.is_default) {
      return (
        <span className="shrink-0 rounded bg-sky-500/12 px-1 py-0.5 text-[9.5px] font-medium leading-none text-sky-600 dark:text-sky-400">
          官方群
        </span>
      )
    }
    return (
      <span className="shrink-0 rounded bg-muted px-1 py-0.5 text-[9.5px] font-medium leading-none text-muted-foreground">
        加密群
      </span>
    )
  }

  const pinnedGroups = useMemo(() => groupsList.filter((g) => g.pinned), [groupsList])
  const regularGroups = useMemo(() => groupsList.filter((g) => !g.pinned), [groupsList])

  const isLauncherActive = !routeAgent && !routeGroup
  const isMac =
    typeof navigator !== 'undefined' && /mac|iphone|ipad/i.test(navigator.platform || '')

  const toggleAgentExpanded = (e: ReactMouseEvent, agentId: string) => {
    e.preventDefault()
    e.stopPropagation()
    setExpandedAgents((prev) => ({ ...prev, [agentId]: !prev[agentId] }))
  }

  const handleNewWindowForAgent = async (e: ReactMouseEvent, agentId: string) => {
    e.preventDefault()
    e.stopPropagation()
    if (creatingForAgent) return
    setCreatingForAgent(agentId)
    try {
      const updated = await openWindow(agentId, '')
      const created = updated.windows.filter((w) => !w.closedAt).at(-1)
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      ensureMessagesRoster()
      void navigate({
        to: '/',
        search: {
          agent: agentId,
          window: created?.id && created.id !== 'main' ? created.id : '',
        },
      })
    } catch {
      ensureMessagesRoster()
      void navigate({ to: '/', search: { agent: agentId, window: '' } })
    } finally {
      setCreatingForAgent('')
    }
  }

  const handleCloseWindow = async (e: ReactMouseEvent, item: CleanRecentSession) => {
    e.preventDefault()
    e.stopPropagation()
    if (!item.windowId || closingKey) return
    setClosingKey(item.key)
    try {
      await closeWindow(item.agentId, item.windowId)
      await queryClient.invalidateQueries({ queryKey: ['agents'] })
      if (routeAgent === item.agentId && normalizedRouteWindow === item.windowId) {
        void navigate({ to: '/home', search: { agent: item.agentId, window: 'main' } })
      }
    } catch {
      // ignore transient close error
    } finally {
      setClosingKey('')
    }
  }

  const renderAgentItem = (entry: AgentDirectoryEntry) => {
    const isAgentSelected = Boolean(routeAgent) && !routeGroup && routeAgent === entry.agentId
    const hasMultipleWindows = entry.openWindowCount > 1
    const needle = agentQuery.trim().toLowerCase()
    const windowQueryMatched =
      Boolean(needle) &&
      entry.windows.some((w) => !w.isMain && w.title.toLowerCase().includes(needle))
    const isExpanded = Boolean(expandedAgents[entry.agentId]) || windowQueryMatched

    return (
      <div key={entry.agentId} className="flex flex-col">
        <div
          className={`group/agent relative flex h-[36px] w-full items-center rounded-[9px] transition-colors ${
            isAgentSelected
              ? 'bg-sidebar-accent font-medium text-foreground'
              : 'text-foreground/85 hover:bg-sidebar-accent/55 hover:text-foreground'
          }`}
        >
          <button
            type="button"
            title={
              entry.projectTeam
                ? `${entry.label} · 项目组：${entry.projectTeam.label}`
                : entry.roleName
                  ? `${entry.label} · ${entry.roleName}`
                  : entry.label
            }
            aria-current={isAgentSelected ? 'page' : undefined}
            onClick={() => {
              ensureMessagesRoster()
              void navigate({
                to: '/',
                search: {
                  agent: entry.agentId,
                  window: isAgentSelected && normalizedRouteWindow ? normalizedRouteWindow : '',
                },
              })
            }}
            className="flex h-full min-w-0 flex-1 items-center gap-2 pl-2 pr-1 text-left text-[12.5px] tracking-[-0.008em]"
          >
            <span className="relative shrink-0">
              <Face
                name={entry.label}
                seed={entry.agentId}
                className="size-[21px] text-[9.5px]"
              />
              {entry.running ? (
                <span className="absolute -right-0.5 -bottom-0.5 size-[7px] rounded-full bg-status-running ring-[1.5px] ring-sidebar" />
              ) : entry.pendingDecision ? (
                <span className="absolute -right-0.5 -bottom-0.5 size-[7px] rounded-full bg-amber-500 ring-[1.5px] ring-sidebar" />
              ) : null}
            </span>
            <span className="min-w-0 flex-1 truncate">{entry.compactLabel}</span>
          </button>

          {/* Right side: project-team badge + live status / multi-window toggle + hover quick new window */}
          <div className="flex shrink-0 items-center gap-1 pr-1.5">
            {entry.projectTeam && !entry.running && !entry.pendingDecision && (
              <button
                type="button"
                title={`项目组：${entry.projectTeam.label}（点击${projectFilter === entry.projectTeam.slug ? '取消' : ''}筛选）`}
                onClick={(e) => {
                  e.preventDefault()
                  e.stopPropagation()
                  const slug = entry.projectTeam!.slug
                  setProjectFilter((prev) => (prev === slug ? '' : slug))
                }}
                className={`max-w-[82px] truncate rounded border px-1.5 py-[1px] text-[10px] font-medium leading-[15px] transition-all hover:opacity-85 group-hover/agent:max-w-[62px] ${entry.projectTeam.tone.badgeClass}`}
              >
                {entry.projectTeam.label}
              </button>
            )}

            {entry.running ? (
              <span className="px-1 text-[10.5px] font-normal text-status-running group-hover/agent:hidden">
                运行中
              </span>
            ) : entry.pendingDecision ? (
              <span className="px-1 text-[10.5px] font-normal text-amber-600 dark:text-amber-400 group-hover/agent:hidden">
                待审批
              </span>
            ) : null}

            {hasMultipleWindows && (
              <button
                type="button"
                aria-label={`${isExpanded ? '收起' : '展开'} ${entry.label} 的 ${entry.openWindowCount} 个窗口`}
                aria-expanded={isExpanded}
                title={`查看 ${entry.label} 的 ${entry.openWindowCount} 个打开窗口`}
                onClick={(e) => toggleAgentExpanded(e, entry.agentId)}
                className={`inline-flex h-[20px] items-center gap-0.5 rounded-md px-1.5 text-[10.5px] tabular-nums transition-colors ${
                  isExpanded
                    ? 'bg-background/80 text-foreground'
                    : 'text-muted-foreground/75 hover:bg-background/70 hover:text-foreground'
                }`}
              >
                <span>{entry.openWindowCount}窗</span>
                {isExpanded ? (
                  <ChevronDown size={10} strokeWidth={2} />
                ) : (
                  <ChevronRight size={10} strokeWidth={2} />
                )}
              </button>
            )}

            <button
              type="button"
              aria-label={`为 ${entry.label} 新建窗口`}
              title={`为 ${entry.label} 新建独立窗口`}
              disabled={creatingForAgent === entry.agentId}
              onClick={(e) => void handleNewWindowForAgent(e, entry.agentId)}
              className="hidden size-5 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-background/80 hover:text-foreground group-hover/agent:inline-flex disabled:opacity-40"
            >
              <Plus size={12} strokeWidth={2} />
            </button>
          </div>
        </div>

        {/* Optional expandable per-agent multi-window sub-tree */}
        {isExpanded && hasMultipleWindows && (
          <div
            aria-label={`${entry.label} 的窗口列表`}
            className="mt-0.5 mb-1 ml-[17px] flex flex-col gap-0.5 border-l border-border/65 pl-2"
          >
            {entry.windows.map((win) => {
              const winSelected = isAgentSelected && normalizedRouteWindow === win.windowId
              const meta = win.running
                ? '运行中'
                : win.pendingDecision
                  ? '待审批'
                  : formatRelativeSessionTime(win.updatedAt)
              return (
                <div
                  key={win.key}
                  className={`group/win relative flex h-7 w-full items-center rounded-[7.5px] transition-colors ${
                    winSelected
                      ? 'bg-sidebar-accent/85 font-medium text-foreground'
                      : 'text-muted-foreground hover:bg-sidebar-accent/45 hover:text-foreground'
                  }`}
                >
                  <button
                    type="button"
                    title={win.title}
                    aria-current={winSelected ? 'page' : undefined}
                    onClick={() => {
                      ensureMessagesRoster()
                      void navigate({
                        to: '/',
                        search: {
                          agent: win.agentId,
                          window: win.windowId && win.windowId !== 'main' ? win.windowId : '',
                        },
                      })
                    }}
                    className="flex h-full min-w-0 flex-1 items-center justify-between gap-1.5 px-2 text-left text-[12px]"
                  >
                    <span className="flex min-w-0 items-center gap-1.5">
                      {win.running ? (
                        <span className="size-1.5 shrink-0 rounded-full bg-status-running" />
                      ) : win.pendingDecision ? (
                        <span className="size-1.5 shrink-0 rounded-full bg-amber-500" />
                      ) : null}
                      <span className="truncate">{win.title}</span>
                      {win.isSystem && (
                        <span className="shrink-0 rounded bg-muted px-1 py-px text-[9.5px] font-normal text-muted-foreground/85">
                          系统
                        </span>
                      )}
                    </span>
                    <span
                      className={`shrink-0 text-[10px] ${
                        win.pendingDecision
                          ? 'text-amber-600 dark:text-amber-400'
                          : 'text-muted-foreground/60'
                      } ${win.closable ? 'group-hover/win:hidden' : ''}`}
                    >
                      {meta}
                    </span>
                  </button>
                  {win.closable && (
                    <button
                      type="button"
                      aria-label={`归档窗口 ${win.title}`}
                      title="归档此窗口"
                      disabled={closingKey === win.key}
                      onClick={(e) => void handleCloseWindow(e, win)}
                      className="mr-1 hidden size-4.5 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-background/80 hover:text-foreground group-hover/win:inline-flex disabled:opacity-40"
                    >
                      <X size={10.5} strokeWidth={1.8} />
                    </button>
                  )}
                </div>
              )
            })}
          </div>
        )}
      </div>
    )
  }

  return (
    <aside
      aria-label="智能体与协作群聊"
      className="hidden h-full w-[240px] shrink-0 flex-col bg-sidebar pt-1 pr-3 pb-2.5 pl-1.5 select-none md:flex"
    >
      {/* Top CTA: Quick Command Launcher + Collapse Rail */}
      <div className="mb-2.5 flex shrink-0 items-center gap-1">
        <button
          type="button"
          aria-current={isLauncherActive ? 'page' : undefined}
          onClick={() => {
            setActiveTab('agents')
            void navigate({ to: '/home', search: {} })
          }}
          className={`flex h-[34px] min-w-0 flex-1 items-center justify-between rounded-[10px] px-2.5 text-[13px] font-medium tracking-[-0.01em] transition-all ${
            isLauncherActive
              ? 'border border-border/80 bg-card text-foreground shadow-[0_1px_3px_rgba(15,23,42,0.06)] dark:bg-card'
              : 'bg-sidebar-accent/70 text-foreground/90 hover:bg-sidebar-accent'
          }`}
        >
          <span className="inline-flex min-w-0 items-center gap-1.5">
            <Sparkles
              size={13.5}
              strokeWidth={1.9}
              className="shrink-0 text-brand dark:text-brand-bright"
            />
            <span className="truncate">指挥台 · 新发起</span>
          </span>
          <span className="shrink-0 font-mono text-[10.5px] font-normal text-muted-foreground/60">
            {isMac ? '⌘N' : '^N'}
          </span>
        </button>
        <button
          type="button"
          aria-label="收起会话栏"
          title="收起会话栏"
          onClick={() => window.dispatchEvent(new CustomEvent('astmora:close-home-rail'))}
          className="inline-flex size-[34px] shrink-0 items-center justify-center rounded-[10px] text-muted-foreground transition-colors hover:bg-sidebar-accent hover:text-foreground"
        >
          <PanelLeftClose size={14.5} strokeWidth={1.65} />
        </button>
      </div>

      {/* Borderless Tonal Segmented Switcher: 智能体 | 群聊 */}
      <div
        role="tablist"
        aria-label="切换智能体或群聊"
        className="mb-2.5 grid shrink-0 grid-cols-2 gap-0.5 rounded-[9px] bg-foreground/[0.035] p-[3px] dark:bg-white/[0.035]"
      >
        <button
          type="button"
          role="tab"
          aria-selected={activeTab === 'agents'}
          onClick={() => setActiveTab('agents')}
          className={`flex h-[25px] items-center justify-center gap-1 rounded-[6.5px] text-[12px] transition-all ${
            activeTab === 'agents'
              ? 'bg-card/90 font-medium text-foreground shadow-[0_1px_2px_rgba(15,23,42,0.06)] dark:bg-sidebar-accent dark:shadow-none'
              : 'text-muted-foreground/75 hover:text-foreground'
          }`}
        >
          <span>智能体</span>
          <span className="text-[10.5px] font-normal text-muted-foreground/70 tabular-nums">
            {directory.totalAgents}
          </span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={activeTab === 'groups'}
          onClick={() => setActiveTab('groups')}
          className={`flex h-[25px] items-center justify-center gap-1.5 rounded-[6.5px] text-[12px] transition-all ${
            activeTab === 'groups'
              ? 'bg-card/90 font-medium text-foreground shadow-[0_1px_2px_rgba(15,23,42,0.06)] dark:bg-sidebar-accent dark:shadow-none'
              : 'text-muted-foreground/75 hover:text-foreground'
          }`}
        >
          <span>群聊</span>
          {totalGroupUnread > 0 ? (
            <span className="inline-flex h-[15px] min-w-[15px] items-center justify-center rounded-full bg-brand/12 px-1 text-[10px] font-semibold text-brand tabular-nums dark:bg-brand/18 dark:text-brand-bright">
              {totalGroupUnread > 99 ? '99+' : totalGroupUnread}
            </span>
          ) : groupsList.length > 0 ? (
            <span className="text-[10.5px] font-normal text-muted-foreground/70 tabular-nums">
              {groupsList.length}
            </span>
          ) : null}
        </button>
      </div>

      {/* Main Scrollable Directory */}
      {activeTab === 'agents' ? (
        <>
          {/* Compact Search + Filter Row */}
          <div className="mb-2.5 flex shrink-0 items-center gap-1.5">
            <label className="flex h-[29px] min-w-0 flex-1 items-center gap-1.5 rounded-[8.5px] bg-foreground/[0.035] px-2 text-muted-foreground transition-colors focus-within:bg-foreground/[0.06] dark:bg-white/[0.035] dark:focus-within:bg-white/[0.06]">
              <Search size={12.5} className="shrink-0 opacity-70" />
              <input
                value={agentQuery}
                onChange={(e) => setAgentQuery(e.target.value)}
                placeholder="搜索智能体或窗口…"
                className="w-full min-w-0 bg-transparent text-[12px] text-foreground placeholder:text-muted-foreground/65 focus:outline-none"
              />
              {agentQuery && (
                <button
                  type="button"
                  aria-label="清空搜索"
                  onClick={() => setAgentQuery('')}
                  className="inline-flex size-4 shrink-0 items-center justify-center rounded text-muted-foreground hover:text-foreground"
                >
                  <X size={11} />
                </button>
              )}
            </label>
            <div ref={filterRef} className="relative shrink-0">
              <button
                type="button"
                aria-label="筛选智能体与窗口"
                aria-expanded={filterOpen}
                title="按状态或项目组筛选"
                onClick={() => setFilterOpen((v) => !v)}
                className={`inline-flex size-[29px] items-center justify-center rounded-[8.5px] transition-colors ${
                  includeSystem || runningOnly || Boolean(projectFilter) || filterOpen
                    ? 'bg-sidebar-accent text-foreground'
                    : 'bg-foreground/[0.035] text-muted-foreground/75 hover:bg-sidebar-accent/70 hover:text-foreground dark:bg-white/[0.035]'
                }`}
              >
                <Filter size={12} strokeWidth={1.75} />
              </button>
              {filterOpen && (
                <div
                  role="menu"
                  className="absolute top-full right-0 z-50 mt-1.5 max-h-80 w-52 overflow-y-auto rounded-xl border border-border-accent/90 bg-popover p-1 text-popover-foreground shadow-[var(--shadow-popover)]"
                >
                  <button
                    type="button"
                    onClick={() => setRunningOnly((v) => !v)}
                    className="flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-left text-[12px] hover:bg-menu-hover"
                  >
                    <span>仅看运行中 / 待审批</span>
                    {runningOnly && (
                      <Check size={13} className="text-brand dark:text-brand-bright" />
                    )}
                  </button>
                  <button
                    type="button"
                    onClick={() => setIncludeSystem((v) => !v)}
                    className="flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-left text-[12px] hover:bg-menu-hover"
                  >
                    <span>展开含后台 / 企微窗</span>
                    {includeSystem && (
                      <Check size={13} className="text-brand dark:text-brand-bright" />
                    )}
                  </button>
                  {projectTeams.length > 0 && (
                    <>
                      <div className="my-1 border-t border-border/60" />
                      <div className="px-2.5 py-1 text-[10.5px] font-medium text-muted-foreground/75">
                        按项目组筛选
                      </div>
                      <button
                        type="button"
                        onClick={() => {
                          setProjectFilter('')
                          setFilterOpen(false)
                        }}
                        className="flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-left text-[12px] hover:bg-menu-hover"
                      >
                        <span>全部项目组</span>
                        {!projectFilter && (
                          <Check size={13} className="text-brand dark:text-brand-bright" />
                        )}
                      </button>
                      {projectTeams.map((team) => {
                        const active = projectFilter === team.slug
                        return (
                          <button
                            key={team.slug}
                            type="button"
                            onClick={() => {
                              setProjectFilter(active ? '' : team.slug)
                              setFilterOpen(false)
                            }}
                            className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left text-[12px] hover:bg-menu-hover"
                          >
                            <span className="flex min-w-0 items-center gap-1.5">
                              <span
                                className={`size-1.5 shrink-0 rounded-full ${team.tone.dotClass}`}
                              />
                              <span className="truncate">{team.label}</span>
                            </span>
                            <span className="flex shrink-0 items-center gap-1 text-[11px] text-muted-foreground tabular-nums">
                              <span>{team.count}</span>
                              {active && (
                                <Check size={12} className="text-brand dark:text-brand-bright" />
                              )}
                            </span>
                          </button>
                        )
                      })}
                    </>
                  )}
                </div>
              )}
            </div>
          </div>

          {activeProjectTeam && (
            <div className="mb-2 flex shrink-0 items-center justify-between gap-1.5 px-0.5">
              <span
                className={`inline-flex max-w-full items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] ${activeProjectTeam.tone.activeFilterClass}`}
              >
                <span className={`size-1.5 shrink-0 rounded-full ${activeProjectTeam.tone.dotClass}`} />
                <span className="truncate">项目组：{activeProjectTeam.label}</span>
                <button
                  type="button"
                  aria-label="清除项目组筛选"
                  onClick={() => setProjectFilter('')}
                  className="inline-flex size-3.5 shrink-0 items-center justify-center rounded-full opacity-75 hover:opacity-100"
                >
                  <X size={10} />
                </button>
              </span>
            </div>
          )}

          <div
            aria-label="智能体列表"
            className="no-scrollbar flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto"
          >
            {directory.hubEntry && (
              <section>
                <div className="mb-1 px-2 text-[11px] font-medium text-muted-foreground/65">
                  智能中枢
                </div>
                {renderAgentItem(directory.hubEntry)}
              </section>
            )}

            <section>
              <div className="mb-1 flex items-center justify-between px-2 text-[11px] font-medium text-muted-foreground/65">
                <span>专家与项目 · {directory.expertEntries.length}</span>
              </div>
              <div className="flex flex-col gap-0.5">
                {directory.expertEntries.length > 0 ? (
                  directory.expertEntries.map(renderAgentItem)
                ) : (
                  <p className="px-2.5 py-3 text-center text-[11.5px] text-muted-foreground/60">
                    {runningOnly
                      ? '当前没有运行中的智能体'
                      : agentQuery.trim()
                        ? '未找到匹配的智能体或窗口'
                        : '暂无其他专家智能体'}
                  </p>
                )}
              </div>
              {archivedAgents.length > 0 && (
                <div className="mt-2 border-t border-border/50 pt-1.5">
                  <button
                    type="button"
                    onClick={() => setArchivedSectionOpen((v) => !v)}
                    className="flex w-full items-center justify-between rounded-md px-1.5 py-1 text-[11px] font-medium text-muted-foreground transition-colors hover:bg-muted/60 hover:text-foreground"
                  >
                    <span className="inline-flex items-center gap-1">
                      {archivedSectionOpen ? (
                        <ChevronDown size={11.5} />
                      ) : (
                        <ChevronRight size={11.5} />
                      )}
                      <span>已归档项目成员（{archivedAgents.length}）</span>
                    </span>
                  </button>
                  {archivedSectionOpen && (
                    <div className="mt-1 space-y-1 px-0.5">
                      {archivedAgents.map((a) => (
                        <div
                          key={a.id}
                          className="flex items-center justify-between gap-2 rounded-md border border-border/50 bg-muted/25 px-2 py-1 text-[11px]"
                        >
                          <span className="min-w-0 flex-1 truncate text-muted-foreground">
                            {a.nickname || a.name || a.id}
                          </span>
                          <button
                            type="button"
                            disabled={wakingAgentId === a.id}
                            onClick={() => {
                              setWakingAgentId(a.id)
                              void unarchiveAgent(a.id)
                                .then(() => queryClient.invalidateQueries({ queryKey: ['agents'] }))
                                .finally(() => setWakingAgentId(''))
                            }}
                            className="shrink-0 rounded border border-border bg-background px-1.5 py-0.5 text-[10.5px] text-foreground transition-colors hover:bg-muted disabled:opacity-45"
                          >
                            {wakingAgentId === a.id ? '唤醒中…' : '唤醒'}
                          </button>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </section>
          </div>
        </>
      ) : (
        <div
          aria-label="协作群聊列表"
          className="no-scrollbar flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto"
        >
          <div className="space-y-1.5 px-0.5">
            <div className="relative">
              <Search
                size={12.5}
                className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-muted-foreground/65"
              />
              <input
                type="text"
                value={groupQuery}
                onChange={(e) => setGroupQuery(e.target.value)}
                placeholder="搜索群聊…"
                aria-label="搜索群聊"
                className="h-7 w-full rounded-[8px] border border-border/60 bg-background/70 pe-6 ps-7 text-[11.5px] text-foreground outline-none transition-colors placeholder:text-muted-foreground/60 focus:border-brand/50"
              />
              {groupQuery && (
                <button
                  type="button"
                  aria-label="清空群聊搜索"
                  onClick={() => setGroupQuery('')}
                  className="absolute end-1.5 top-1/2 inline-flex size-4 -translate-y-1/2 items-center justify-center rounded text-muted-foreground hover:text-foreground"
                >
                  <X size={11} />
                </button>
              )}
            </div>
            <div className="grid shrink-0 grid-cols-3 gap-1">
              <button
                type="button"
                onClick={() => openGroupCreator('local_chat')}
                className="inline-flex h-[27px] items-center justify-center gap-1 rounded-[8px] bg-foreground/[0.04] px-1.5 text-[11px] font-medium text-foreground/85 transition-colors hover:bg-sidebar-accent hover:text-foreground dark:bg-white/[0.04]"
              >
                <Plus size={11.5} strokeWidth={2} />
                <span>本地群</span>
              </button>
              <button
                type="button"
                onClick={() => openGroupCreator('mesh_e2ee')}
                className="inline-flex h-[27px] items-center justify-center gap-1 rounded-[8px] bg-foreground/[0.04] px-1.5 text-[11px] font-medium text-foreground/85 transition-colors hover:bg-sidebar-accent hover:text-foreground dark:bg-white/[0.04]"
              >
                <Lock size={10.5} strokeWidth={1.9} />
                <span>加密群</span>
              </button>
              <button
                type="button"
                onClick={() => setJoinGroupOpen(true)}
                className="inline-flex h-[27px] items-center justify-center gap-1 rounded-[8px] bg-foreground/[0.04] px-1.5 text-[11px] font-medium text-foreground/85 transition-colors hover:bg-sidebar-accent hover:text-foreground dark:bg-white/[0.04]"
              >
                <UserPlus size={11} strokeWidth={1.9} />
                <span>加入</span>
              </button>
            </div>
          </div>

          {groupsQuery.isError && (
            <p className="rounded-lg border border-destructive/25 bg-destructive/5 px-2.5 py-2 text-[11px] text-destructive">
              群聊列表加载失败，请检查本机服务连接
            </p>
          )}

          {pinnedGroups.length > 0 && (
            <section>
              <div className="mb-1 flex items-center justify-between px-2 text-[11px] font-medium text-muted-foreground/65">
                <span>置顶群聊</span>
                <button
                  type="button"
                  aria-label="新建协作群聊"
                  title="新建协作群聊"
                  onClick={() => openGroupCreator('local_chat')}
                  className="inline-flex size-5 items-center justify-center rounded-md text-muted-foreground/70 transition-colors hover:bg-sidebar-accent hover:text-foreground"
                >
                  <Plus size={12.5} strokeWidth={1.9} />
                </button>
              </div>
              <div className="flex flex-col gap-0.5">
                {pinnedGroups.map(({ group, unread, muted, mentioned, avatarMembers }) => {
                  const selected = routeGroup === group.id
                  const label = group.name || `群聊 ${group.id.slice(0, 6)}`
                  return (
                    <button
                      key={group.id}
                      type="button"
                      aria-current={selected ? 'page' : undefined}
                      onClick={() => {
                        ensureMessagesRoster()
                        void navigate({
                          to: '/',
                          search: { agent: makeGroupAgentParam(group.id), window: '' },
                        })
                      }}
                      className={`flex h-9 w-full items-center justify-between gap-1.5 rounded-[8.5px] px-2 text-left text-[12.5px] transition-colors ${
                        selected
                          ? 'bg-sidebar-accent font-medium text-foreground'
                          : 'text-muted-foreground hover:bg-sidebar-accent/55 hover:text-foreground'
                      }`}
                    >
                      <span className="flex min-w-0 flex-1 items-center gap-2">
                        <GroupAvatar
                          members={avatarMembers}
                          fallbackName={label}
                          fallbackSeed={group.id}
                          size={22}
                          className="shrink-0"
                        />
                        <span className="flex min-w-0 flex-1 items-center gap-1">
                          {mentioned && (
                            <span className="shrink-0 text-[10.5px] font-semibold text-destructive">
                              [@我]
                            </span>
                          )}
                          <span className="truncate">{label}</span>
                          {renderGroupBadge(group)}
                        </span>
                      </span>
                      <span className="flex shrink-0 items-center gap-1">
                        {muted && (
                          <BellOff
                            size={11}
                            strokeWidth={1.7}
                            className="text-muted-foreground/55"
                          />
                        )}
                        {unread > 0 && (!muted || mentioned) ? (
                          <span className="inline-flex h-[15px] min-w-[15px] items-center justify-center rounded-full bg-brand/12 px-1 text-[10px] font-semibold text-brand tabular-nums dark:bg-brand/18 dark:text-brand-bright">
                            {unread > 99 ? '99+' : unread}
                          </span>
                        ) : unread > 0 && muted ? (
                          <span
                            title={`${unread} 条未读（免打扰）`}
                            className="size-1.5 rounded-full bg-muted-foreground/60"
                          />
                        ) : (
                          <span className="text-[10.5px] text-muted-foreground/60">
                            {formatRelativeSessionTime(group.updated_at || group.created_at)}
                          </span>
                        )}
                      </span>
                    </button>
                  )
                })}
              </div>
            </section>
          )}

          <section>
            <div className="mb-1 flex items-center justify-between px-2 text-[11px] font-medium text-muted-foreground/65">
              <span>协作群聊 · {groupsList.length}</span>
              {pinnedGroups.length === 0 && (
                <button
                  type="button"
                  aria-label="新建协作群聊"
                  title="新建协作群聊"
                  onClick={() => openGroupCreator('local_chat')}
                  className="inline-flex size-5 items-center justify-center rounded-md text-muted-foreground/70 transition-colors hover:bg-sidebar-accent hover:text-foreground"
                >
                  <Plus size={12.5} strokeWidth={1.9} />
                </button>
              )}
            </div>
            <div className="flex flex-col gap-0.5">
              {regularGroups.length > 0 ? (
                regularGroups.map(({ group, unread, muted, mentioned, avatarMembers }) => {
                  const selected = routeGroup === group.id
                  const label = group.name || `群聊 ${group.id.slice(0, 6)}`
                  return (
                    <button
                      key={group.id}
                      type="button"
                      aria-current={selected ? 'page' : undefined}
                      onClick={() => {
                        ensureMessagesRoster()
                        void navigate({
                          to: '/',
                          search: { agent: makeGroupAgentParam(group.id), window: '' },
                        })
                      }}
                      className={`flex h-9 w-full items-center justify-between gap-1.5 rounded-[8.5px] px-2 text-left text-[12.5px] transition-colors ${
                        selected
                          ? 'bg-sidebar-accent font-medium text-foreground'
                          : 'text-muted-foreground hover:bg-sidebar-accent/55 hover:text-foreground'
                      }`}
                    >
                      <span className="flex min-w-0 flex-1 items-center gap-2">
                        <GroupAvatar
                          members={avatarMembers}
                          fallbackName={label}
                          fallbackSeed={group.id}
                          size={22}
                          className="shrink-0"
                        />
                        <span className="flex min-w-0 flex-1 items-center gap-1">
                          {mentioned && (
                            <span className="shrink-0 text-[10.5px] font-semibold text-destructive">
                              [@我]
                            </span>
                          )}
                          <span className="truncate">{label}</span>
                          {renderGroupBadge(group)}
                        </span>
                      </span>
                      <span className="flex shrink-0 items-center gap-1">
                        {muted && (
                          <BellOff
                            size={11}
                            strokeWidth={1.7}
                            className="text-muted-foreground/55"
                          />
                        )}
                        {unread > 0 && (!muted || mentioned) ? (
                          <span className="inline-flex h-[15px] min-w-[15px] items-center justify-center rounded-full bg-brand/12 px-1 text-[10px] font-semibold text-brand tabular-nums dark:bg-brand/18 dark:text-brand-bright">
                            {unread > 99 ? '99+' : unread}
                          </span>
                        ) : unread > 0 && muted ? (
                          <span
                            title={`${unread} 条未读（免打扰）`}
                            className="size-1.5 rounded-full bg-muted-foreground/60"
                          />
                        ) : (
                          <span className="text-[10.5px] text-muted-foreground/60">
                            {formatRelativeSessionTime(group.updated_at || group.created_at)}
                          </span>
                        )}
                      </span>
                    </button>
                  )
                })
              ) : pinnedGroups.length === 0 ? (
                <p className="px-2.5 py-2 text-[11.5px] text-muted-foreground/55">
                  {groupQuery.trim()
                    ? `未找到包含「${groupQuery.trim()}」的群聊`
                    : '暂无协作群聊，点击上方「本地群」「加密群」或「加入」'}
                </p>
              ) : null}
            </div>
          </section>
        </div>
      )}

      {/* Consistent Footer Links: Service Notices + Full Messages Workbench + Contacts */}
      <div className="mt-auto space-y-0.5 border-t border-sidebar-border/60 pt-2">
        <button
          type="button"
          onClick={() => {
            ensureMessagesRoster()
            void navigate({
              to: '/',
              search: { agent: '__service_notices__', window: '' },
            })
          }}
          className="flex h-8 w-full items-center justify-between rounded-[8.5px] px-2.5 text-[12px] text-muted-foreground/85 transition-colors hover:bg-sidebar-accent/65 hover:text-foreground"
        >
          <span className="inline-flex items-center gap-1.5">
            <Bell size={12.5} strokeWidth={1.7} />
            <span>服务通知</span>
            {noticeUnread > 0 && (
              <span className="inline-flex h-[15px] min-w-[15px] items-center justify-center rounded-full bg-destructive/90 px-1 text-[10px] font-semibold text-white tabular-nums">
                {noticeUnread > 99 ? '99+' : noticeUnread}
              </span>
            )}
          </span>
          <ChevronRight size={13} strokeWidth={1.8} className="opacity-65" />
        </button>
        <button
          type="button"
          onClick={() => {
            ensureMessagesRoster()
            void navigate({ to: '/', search: { agent: '', window: '' } })
          }}
          className="flex h-8 w-full items-center justify-between rounded-[8.5px] px-2.5 text-[12px] text-muted-foreground/75 transition-colors hover:bg-sidebar-accent/65 hover:text-foreground"
        >
          <span className="inline-flex items-center gap-1.5">
            <MessageSquare size={12.5} strokeWidth={1.7} />
            <span>消息工作台</span>
          </span>
          <ChevronRight size={13} strokeWidth={1.8} className="opacity-65" />
        </button>
        <button
          type="button"
          onClick={() => void navigate({ to: '/contacts', search: { agent: '' } })}
          className="flex h-8 w-full items-center justify-between rounded-[8.5px] px-2.5 text-[12px] text-muted-foreground/75 transition-colors hover:bg-sidebar-accent/65 hover:text-foreground"
        >
          <span className="inline-flex items-center gap-1.5">
            <Users size={12.5} strokeWidth={1.7} />
            <span>通讯录 · 管理智能体</span>
          </span>
          <ChevronRight size={13} strokeWidth={1.8} className="opacity-65" />
        </button>
      </div>

      <CreateGroupDialog
        open={createGroupOpen}
        onOpenChange={setCreateGroupOpen}
        initialKind={createGroupKind}
        onCreated={(group) => {
          void queryClient.invalidateQueries({ queryKey: ['groups'] })
          ensureMessagesRoster()
          void navigate({
            to: '/',
            search: { agent: makeGroupAgentParam(group.id), window: '' },
          })
        }}
      />
      <JoinGroupDialog
        open={joinGroupOpen}
        onOpenChange={setJoinGroupOpen}
        onJoined={(groupId) => {
          void queryClient.invalidateQueries({ queryKey: ['groups'] })
          ensureMessagesRoster()
          void navigate({
            to: '/',
            search: { agent: makeGroupAgentParam(groupId), window: '' },
          })
        }}
      />
    </aside>
  )
}
