import type {
  Dispatch,
  KeyboardEvent as ReactKeyboardEvent,
  MouseEvent as ReactMouseEvent,
  PointerEvent as ReactPointerEvent,
  RefObject,
  SetStateAction,
} from 'react'
import {
  Bell, BellOff, Check, CheckCheck, ChevronDown, ChevronRight, Filter, Laptop, Lock,
  PanelLeftClose, Pin, Plus, RefreshCw, Search, Sparkles, UserPlus, Users, X, Zap,
} from 'lucide-react'

import { PhoneBar } from '@/components/phone-bar'
import { SidebarTrigger } from '@/components/ui/sidebar'
import {
  buildAgentDirectoryEntries,
  formatRelativeSessionTime,
  type AgentDirectoryEntry,
  type CleanRecentSession,
} from '@/lib/recent-sessions'
import { ROSTER_MAX, ROSTER_MIN } from '@/lib/roster-width'
import {
  effectiveGroupKind,
  makeGroupAgentParam,
  makeMeshAgentParam,
  SERVICE_NOTICES_ID,
  type Agent,
  type GroupKind,
  type GroupView,
  type listGroups,
  type listMeshAgents,
} from '../../api'
import type { listClients } from '../../client'
import { Face, GroupAvatar, inferAvatarActivity } from '../../face'
import { cleanAgentName, resolvedDeviceName, subtitle } from '../../people'
import { apiUrl } from '../../server-base'
import type { RosterMenuState } from './context-menus'
import {
  isRestartInterruptedPreview,
  LAUNCHER_AGENT_ID,
  listTime,
  type RosterPreview,
} from './turn-utils'

export interface RosterGroupRow {
  group: GroupView
  kind: GroupKind
  pinned: boolean
  muted: boolean
  encrypted: boolean
  mentioned: boolean
  unread: number
}

export interface RosterLiveBgMeta {
  action: string
  round: number
  startedAt: number
  toolName?: string
  searchCount: number
  toolCount: number
  toolPreview?: string
  overrideAction?: string
}

export interface RosterSidebarProps {
  rosterAsideRef: RefObject<HTMLElement | null>
  rosterFilterRef: RefObject<HTMLDivElement | null>
  isMobile: boolean
  rosterWidth: number
  rosterOpen: boolean
  resizingRoster: boolean
  agentId: string
  chatAgentId: string
  normalizedRouteWindow: string
  groupChatId: string
  isLauncherView: boolean
  isServiceNotices: boolean
  isMacPlatform: boolean
  agentsCount: number | undefined
  agentsLoading: boolean
  agentsError: boolean
  agentsById: Map<string, Agent>
  handsList: Awaited<ReturnType<typeof listClients>>
  previewsMap: Record<string, RosterPreview> | undefined
  liveBgMeta: Record<string, RosterLiveBgMeta>
  rosterTab: 'agents' | 'groups'
  setRosterTab: (tab: 'agents' | 'groups') => void
  query: string
  setQuery: (q: string) => void
  groupQuery: string
  setGroupQuery: (q: string) => void
  rosterFilterOpen: boolean
  setRosterFilterOpen: Dispatch<SetStateAction<boolean>>
  rosterRunningOnly: boolean
  setRosterRunningOnly: Dispatch<SetStateAction<boolean>>
  rosterIncludeSystem: boolean
  setRosterIncludeSystem: Dispatch<SetStateAction<boolean>>
  directory: ReturnType<typeof buildAgentDirectoryEntries>
  activeExpertEntries: AgentDirectoryEntry[]
  idleExpertEntries: AgentDirectoryEntry[]
  interruptedEntries: AgentDirectoryEntry[]
  dismissedInterruptBanner: boolean
  setDismissedInterruptBanner: (v: boolean) => void
  resumingInterrupted: boolean
  handleResumeAllInterrupted: () => Promise<void>
  expandedAgents: Record<string, boolean>
  toggleAgentExpanded: (e: ReactMouseEvent, targetAgentId: string) => void
  creatingWindowForAgent: string
  handleRosterNewWindow: (e: ReactMouseEvent, targetAgentId: string) => Promise<void>
  closingRosterWindowKey: string
  handleRosterCloseWindow: (e: ReactMouseEvent, item: CleanRecentSession) => Promise<void>
  meshPeers: Awaited<ReturnType<typeof listMeshAgents>>['peers']
  meshFetching: boolean
  onRefetchMesh: () => void
  groupsList: RosterGroupRow[]
  pinnedGroups: RosterGroupRow[]
  regularGroups: RosterGroupRow[]
  totalGroupUnread: number
  groupsError: boolean
  groupAvatars: NonNullable<Awaited<ReturnType<typeof listGroups>>['groupAvatars']>
  rosterMenu: RosterMenuState | null
  setRosterMenu: (menu: RosterMenuState | null) => void
  noticeUnread: number
  urgentNoticeUnread: number
  markAllNoticesReadFromMenu: () => Promise<void>
  agentTitle: (agent: Agent) => string
  openAgent: (agent: string, window?: string) => void
  openAgentCreator: (blueprintId?: string) => void
  openGroupCreator: (kind: GroupKind) => void
  onOpenGroupJoin: () => void
  onCollapseRoster: () => void
  onNavigateContacts: () => void
  onRosterResizeDown: (e: ReactPointerEvent<HTMLDivElement>) => void
  resetRosterWidth: () => void
  onRosterResizeKey: (e: ReactKeyboardEvent<HTMLDivElement>) => void
}

function renderRosterGroupBadge(group: GroupView) {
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

export function RosterSidebar({
  rosterAsideRef, rosterFilterRef, isMobile, rosterWidth, rosterOpen, resizingRoster,
  agentId, chatAgentId, normalizedRouteWindow, groupChatId, isLauncherView, isServiceNotices,
  isMacPlatform, agentsCount, agentsLoading, agentsError, agentsById, handsList, previewsMap,
  liveBgMeta, rosterTab, setRosterTab, query, setQuery, groupQuery, setGroupQuery,
  rosterFilterOpen, setRosterFilterOpen, rosterRunningOnly, setRosterRunningOnly,
  rosterIncludeSystem, setRosterIncludeSystem, directory, activeExpertEntries, idleExpertEntries,
  interruptedEntries, dismissedInterruptBanner, setDismissedInterruptBanner, resumingInterrupted,
  handleResumeAllInterrupted, expandedAgents, toggleAgentExpanded, creatingWindowForAgent,
  handleRosterNewWindow, closingRosterWindowKey, handleRosterCloseWindow, meshPeers, meshFetching,
  onRefetchMesh, groupsList, pinnedGroups, regularGroups, totalGroupUnread, groupsError,
  groupAvatars, rosterMenu, setRosterMenu, noticeUnread, urgentNoticeUnread,
  markAllNoticesReadFromMenu, agentTitle, openAgent, openAgentCreator, openGroupCreator,
  onOpenGroupJoin, onCollapseRoster, onNavigateContacts, onRosterResizeDown, resetRosterWidth,
  onRosterResizeKey,
}: RosterSidebarProps) {
  const renderRosterAgentItem = (entry: AgentDirectoryEntry) => {
    const agentObj = agentsById.get(entry.agentId)
    const peer = agentObj?.deviceId
      ? handsList.find((c) => c.id === agentObj.deviceId)
      : undefined
    const deviceLabel = agentObj ? resolvedDeviceName(agentObj, peer?.name) : ''
    const deviceOnline = peer?.online ?? false
    const baseTitle = agentObj ? cleanAgentName(agentObj, peer?.name) : entry.label
    const preview = previewsMap?.[entry.agentId]
    const previewTimeIso = preview?.at || entry.updatedAt || agentObj?.updatedAt || ''
    const previewTimeLabel = previewTimeIso ? listTime(previewTimeIso) : ''
    const tooltipTitle = agentObj
      ? [agentTitle(agentObj), entry.roleName, deviceLabel ? `设备：${deviceLabel}` : '']
          .filter(Boolean)
          .join(' · ')
      : entry.roleName
        ? `${entry.label} · ${entry.roleName}`
        : entry.label
    const agentMeta =
      liveBgMeta[`${entry.agentId}:main`] ??
      liveBgMeta[`${entry.agentId}:user:${entry.agentId}`] ??
      Object.entries(liveBgMeta).find(([k]) => k.startsWith(`${entry.agentId}:`))?.[1]
    const liveActionText = entry.running && agentMeta?.action ? agentMeta.action : ''
    const isRestartInterrupted = !liveActionText && isRestartInterruptedPreview(preview?.text)
    const latestMessageText =
      liveActionText ||
      (isRestartInterrupted ? '因重启暂停 · 点击续接' : preview?.text) ||
      (agentObj ? subtitle(agentObj) : '') ||
      entry.roleName ||
      '暂无消息'
    const avatarActivity = inferAvatarActivity({
      status: agentObj?.status ?? (entry.running ? 'running' : 'idle'),
      toolName: agentMeta?.toolName,
      actionText: agentMeta?.action,
    })
    const isAgentSelected = chatAgentId === entry.agentId
    const isMenuTarget = rosterMenu?.kind === 'agent' && rosterMenu.agent.id === entry.agentId
    const hasMultipleWindows = entry.openWindowCount > 1
    const needle = query.trim().toLowerCase()
    const windowQueryMatched =
      Boolean(needle) &&
      entry.windows.some((w) => !w.isMain && w.title.toLowerCase().includes(needle))
    const isExpanded = Boolean(expandedAgents[entry.agentId]) || windowQueryMatched

    return (
      <div key={entry.agentId} className="flex flex-col">
        <div
          onContextMenu={(event) => {
            if (!agentObj) return
            event.preventDefault()
            event.stopPropagation()
            setRosterMenu({
              kind: 'agent',
              agent: agentObj,
              title: baseTitle,
              x: event.clientX,
              y: event.clientY,
            })
          }}
          className={`group/agent relative flex min-h-[48px] w-full items-center rounded-[10px] transition-colors ${
            isMenuTarget
              ? 'bg-sidebar-hover ring-1 ring-brand/50'
              : isAgentSelected
                ? 'bg-[var(--list-selected)] text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.03)] ring-1 ring-[var(--list-selected-border)] dark:shadow-none'
                : 'text-foreground/85 hover:bg-sidebar-accent/55 hover:text-foreground'
          }`}
        >
          <button
            type="button"
            title={
              isRestartInterrupted && preview?.text
                ? `${tooltipTitle}\n${preview.text}`
                : tooltipTitle
            }
            aria-current={isAgentSelected ? 'page' : undefined}
            onClick={() =>
              openAgent(
                entry.agentId,
                isAgentSelected && normalizedRouteWindow ? normalizedRouteWindow : '',
              )
            }
            className="flex min-w-0 flex-1 items-center gap-2.5 py-1.5 pl-2 pr-1 text-left"
          >
            <span className="relative shrink-0">
              <Face
                name={baseTitle}
                seed={entry.agentId}
                motion="lazy"
                status={agentObj?.status}
                activity={avatarActivity}
                muted={
                  !entry.isHub && !isAgentSelected && !entry.running && !entry.pendingDecision
                }
                className="size-[28px] text-[10.5px]"
              />
              {entry.running ? (
                <span className="absolute -right-0.5 -bottom-0.5 size-[8px] rounded-full bg-status-running ring-[1.5px] ring-sidebar" />
              ) : entry.pendingDecision ? (
                <span className="absolute -right-0.5 -bottom-0.5 size-[8px] rounded-full bg-amber-500 ring-[1.5px] ring-sidebar" />
              ) : null}
            </span>
            <span className="flex min-w-0 flex-1 flex-col gap-0.5">
              <span className="flex min-w-0 items-center gap-1">
                <span
                  className={`min-w-0 flex-1 truncate text-[12.5px] leading-[17px] tracking-[-0.008em] ${
                    isAgentSelected ? 'font-medium text-foreground' : 'font-normal'
                  }`}
                >
                  {baseTitle}
                </span>
                {deviceLabel && (
                  <span
                    title={`${deviceLabel}（${deviceOnline ? '在线' : '离线'}）`}
                    className={`inline-flex shrink-0 items-center gap-0.5 rounded px-1 py-px text-[10px] ${
                      deviceOnline
                        ? 'text-muted-foreground/80'
                        : 'text-muted-foreground/45'
                    }`}
                  >
                    <span
                      className={`size-1.5 rounded-full ${
                        deviceOnline ? 'bg-emerald-500' : 'bg-muted-foreground/45'
                      }`}
                    />
                    <Laptop size={10} strokeWidth={1.6} />
                  </span>
                )}
              </span>
              <span
                className={`block truncate text-[11px] leading-[15px] font-normal ${
                  liveActionText
                    ? 'text-status-running/90'
                    : isRestartInterrupted
                      ? 'text-amber-600/80 dark:text-amber-400/75'
                      : 'text-muted-foreground/70'
                }`}
              >
                {latestMessageText}
              </span>
            </span>
          </button>

          {/* Right side: timestamp / live status on row 1, multi-window toggle on row 2 */}
          <div className="flex shrink-0 flex-col items-end justify-center gap-0.5 py-1.5 pr-2 pl-0.5">
            <div className="flex h-[18px] items-center justify-end">
              {entry.running ? (
                <span className="text-[10.5px] font-normal text-status-running group-hover/agent:hidden">
                  运行中
                </span>
              ) : entry.pendingDecision ? (
                <span className="text-[10.5px] font-normal text-amber-600 dark:text-amber-400 group-hover/agent:hidden">
                  待审批
                </span>
              ) : previewTimeLabel ? (
                <span className="text-[10.5px] font-normal tabular-nums text-muted-foreground/60 group-hover/agent:hidden">
                  {previewTimeLabel}
                </span>
              ) : null}

              <button
                type="button"
                aria-label={`为 ${baseTitle} 新建窗口`}
                title={`为 ${baseTitle} 新建独立窗口`}
                disabled={creatingWindowForAgent === entry.agentId}
                onClick={(e) => void handleRosterNewWindow(e, entry.agentId)}
                className="hidden size-[18px] items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-background/80 hover:text-foreground group-hover/agent:inline-flex disabled:opacity-40"
              >
                <Plus size={12} strokeWidth={2} />
              </button>
            </div>

            {hasMultipleWindows ? (
              <button
                type="button"
                aria-label={`${isExpanded ? '收起' : '展开'} ${baseTitle} 的 ${entry.openWindowCount} 个窗口`}
                aria-expanded={isExpanded}
                title={`查看 ${baseTitle} 的 ${entry.openWindowCount} 个打开窗口`}
                onClick={(e) => toggleAgentExpanded(e, entry.agentId)}
                className={`inline-flex h-[17px] items-center gap-0.5 rounded px-1 text-[10px] tabular-nums transition-colors ${
                  isExpanded
                    ? 'bg-background/80 text-foreground'
                    : 'text-muted-foreground/75 hover:bg-background/70 hover:text-foreground'
                }`}
              >
                <span>{entry.openWindowCount}窗</span>
                {isExpanded ? (
                  <ChevronDown size={9.5} strokeWidth={2} />
                ) : (
                  <ChevronRight size={9.5} strokeWidth={2} />
                )}
              </button>
            ) : (
              <span className="h-[15px]" aria-hidden />
            )}
          </div>
        </div>

        {/* Expandable per-agent multi-window sub-tree */}
        {isExpanded && hasMultipleWindows && (
          <div
            aria-label={`${baseTitle} 的窗口列表`}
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
                      ? 'bg-[var(--list-selected)] font-medium text-foreground ring-1 ring-[var(--list-selected-border)]'
                      : 'text-muted-foreground hover:bg-sidebar-accent/45 hover:text-foreground'
                  }`}
                >
                  <button
                    type="button"
                    title={win.title}
                    aria-current={winSelected ? 'page' : undefined}
                    onClick={() => openAgent(win.agentId, win.windowId)}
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
                      disabled={closingRosterWindowKey === win.key}
                      onClick={(e) => void handleRosterCloseWindow(e, win)}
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
      ref={rosterAsideRef}
      aria-label="指挥台与会话列表"
      style={isMobile ? undefined : { width: rosterWidth }}
      className={
        isMobile
          ? `${agentId ? 'hidden' : 'flex'} h-full min-h-0 w-full shrink-0 flex-col bg-background select-none`
          : `${rosterOpen ? 'flex' : 'hidden'} relative h-full min-h-0 min-w-[240px] max-w-[50%] shrink-0 flex-col border-e border-sidebar-border/75 bg-sidebar select-none`
      }
    >
      <PhoneBar
        navigation={<SidebarTrigger />}
        title="指挥台"
        actions={
          <div className="flex items-center gap-1.5">
            <span className="text-xs text-muted-foreground tabular-nums">
              {agentsCount !== undefined ? `${agentsCount} 人` : ''}
            </span>
            <button
              type="button"
              aria-label="创建智能体"
              title="创建智能体"
              className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              onClick={() => openAgentCreator()}
            >
              <Plus size={15} strokeWidth={1.6} />
            </button>
          </div>
        }
      />

      {/* Top CTA: Unified Command Launcher + Create Agent + Collapse Sidebar */}
      <div className="flex shrink-0 items-center gap-1 px-2 pt-2 pb-2">
        <button
          type="button"
          aria-current={isLauncherView ? 'page' : undefined}
          onClick={() => openAgent(isMobile ? LAUNCHER_AGENT_ID : '')}
          className={`flex h-[34px] min-w-0 flex-1 items-center justify-between rounded-[10px] px-2.5 text-[13px] font-medium tracking-[-0.01em] transition-all ${
            isLauncherView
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
          <span className="hidden shrink-0 font-mono text-[10.5px] font-normal text-muted-foreground/60 md:inline">
            {isMacPlatform ? '⌘N' : '^N'}
          </span>
        </button>
        <button
          type="button"
          aria-label="创建智能体"
          title="创建智能体 (/create)"
          onClick={() => openAgentCreator()}
          className="hidden size-[32px] shrink-0 items-center justify-center rounded-[9px] text-muted-foreground transition-colors hover:bg-sidebar-accent hover:text-foreground md:inline-flex"
        >
          <Plus size={14.5} strokeWidth={1.7} />
        </button>
        <button
          type="button"
          aria-label="收起会话栏"
          title="收起会话栏"
          onClick={onCollapseRoster}
          className="hidden size-[32px] shrink-0 items-center justify-center rounded-[9px] text-muted-foreground transition-colors hover:bg-sidebar-accent hover:text-foreground md:inline-flex"
        >
          <PanelLeftClose size={14.5} strokeWidth={1.65} />
        </button>
      </div>

      {/* Borderless Tonal Segmented Switcher: 智能体 | 群聊 */}
      <div className="px-2 pb-2">
        <div
          role="tablist"
          aria-label="切换智能体或群聊"
          className="grid shrink-0 grid-cols-2 gap-0.5 rounded-[9px] bg-foreground/[0.035] p-[3px] dark:bg-white/[0.035]"
        >
          <button
            type="button"
            role="tab"
            aria-selected={rosterTab === 'agents'}
            onClick={() => setRosterTab('agents')}
            className={`flex h-[26px] items-center justify-center gap-1 rounded-[6.5px] text-[12px] transition-all ${
              rosterTab === 'agents'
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
            aria-selected={rosterTab === 'groups'}
            onClick={() => setRosterTab('groups')}
            className={`flex h-[26px] items-center justify-center gap-1.5 rounded-[6.5px] text-[12px] transition-all ${
              rosterTab === 'groups'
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
      </div>

      {/* Main Scrollable Directory */}
      {rosterTab === 'agents' ? (
        <>
          <div className="mb-2 flex shrink-0 items-center gap-1.5 px-2">
            <label className="flex h-[29px] min-w-0 flex-1 items-center gap-1.5 rounded-[8.5px] bg-foreground/[0.035] px-2 text-muted-foreground transition-colors focus-within:bg-foreground/[0.06] dark:bg-white/[0.035] dark:focus-within:bg-white/[0.06]">
              <Search size={12.5} className="shrink-0 opacity-70" />
              <input
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="搜索智能体或窗口…"
                className="w-full min-w-0 bg-transparent text-[12px] text-foreground placeholder:text-muted-foreground/65 focus:outline-none"
              />
              {query && (
                <button
                  type="button"
                  aria-label="清空搜索"
                  onClick={() => setQuery('')}
                  className="inline-flex size-4 shrink-0 items-center justify-center rounded text-muted-foreground hover:text-foreground"
                >
                  <X size={11} />
                </button>
              )}
            </label>
            <div ref={rosterFilterRef} className="relative shrink-0">
              <button
                type="button"
                aria-label="筛选智能体与窗口"
                aria-expanded={rosterFilterOpen}
                title="筛选活跃智能体或系统窗口"
                onClick={() => setRosterFilterOpen((v) => !v)}
                className={`inline-flex size-[29px] items-center justify-center rounded-[8.5px] transition-colors ${
                  rosterIncludeSystem || rosterRunningOnly || rosterFilterOpen
                    ? 'bg-sidebar-accent text-foreground'
                    : 'bg-foreground/[0.035] text-muted-foreground/75 hover:bg-sidebar-accent/70 hover:text-foreground dark:bg-white/[0.035]'
                }`}
              >
                <Filter size={12} strokeWidth={1.75} />
              </button>
              {rosterFilterOpen && (
                <div
                  role="menu"
                  className="absolute top-full right-0 z-50 mt-1.5 w-48 rounded-xl border border-border-accent/90 bg-popover p-1 text-popover-foreground shadow-[var(--shadow-popover)]"
                >
                  <button
                    type="button"
                    onClick={() => setRosterRunningOnly((v) => !v)}
                    className="flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-left text-[12px] hover:bg-menu-hover"
                  >
                    <span>仅看运行中 / 待审批</span>
                    {rosterRunningOnly && (
                      <Check size={13} className="text-brand dark:text-brand-bright" />
                    )}
                  </button>
                  <button
                    type="button"
                    onClick={() => setRosterIncludeSystem((v) => !v)}
                    className="flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-left text-[12px] hover:bg-menu-hover"
                  >
                    <span>展开含后台 / 企微窗</span>
                    {rosterIncludeSystem && (
                      <Check size={13} className="text-brand dark:text-brand-bright" />
                    )}
                  </button>
                </div>
              )}
            </div>
          </div>

          {interruptedEntries.length > 0 && !dismissedInterruptBanner && (
            <div className="mx-2 mb-2 flex items-center justify-between gap-1.5 rounded-[9px] border border-amber-500/25 bg-amber-500/[0.07] px-2.5 py-1.5 text-[11px]">
              <span className="flex min-w-0 items-center gap-1.5 text-amber-700 dark:text-amber-300/90">
                <Zap size={11.5} className="shrink-0" />
                <span className="truncate">
                  {interruptedEntries.length} 个任务因重启暂停
                </span>
              </span>
              <span className="flex shrink-0 items-center gap-1">
                <button
                  type="button"
                  disabled={resumingInterrupted}
                  onClick={() => void handleResumeAllInterrupted()}
                  className="rounded-md bg-amber-500/18 px-1.5 py-0.5 text-[10.5px] font-medium text-amber-800 transition-colors hover:bg-amber-500/28 disabled:opacity-50 dark:text-amber-200"
                >
                  {resumingInterrupted ? '续跑中…' : '一键续跑'}
                </button>
                <button
                  type="button"
                  aria-label="收起重启暂停提示"
                  onClick={() => setDismissedInterruptBanner(true)}
                  className="inline-flex size-4 items-center justify-center rounded text-amber-700/65 hover:bg-amber-500/15 hover:text-amber-800 dark:text-amber-300/65 dark:hover:text-amber-200"
                >
                  <X size={10.5} />
                </button>
              </span>
            </div>
          )}

          <div
            aria-label="智能体列表"
            onContextMenu={(event) => {
              event.preventDefault()
              setRosterMenu({ kind: 'background', x: event.clientX, y: event.clientY })
            }}
            className="no-scrollbar flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-2 pb-2"
          >
            {directory.hubEntry && (
              <section>
                <div className="mb-1 px-2 text-[11px] font-medium text-muted-foreground/65">
                  中枢主脑
                </div>
                {renderRosterAgentItem(directory.hubEntry)}
              </section>
            )}

            {activeExpertEntries.length > 0 && (
              <section>
                <div className="mb-1 flex items-center gap-1.5 px-2 text-[11px] font-medium text-muted-foreground/75">
                  <span
                    className="size-1.5 animate-pulse rounded-full bg-status-running"
                    aria-hidden
                  />
                  <span>进行中 · {activeExpertEntries.length}</span>
                </div>
                <div className="flex flex-col gap-0.5">
                  {activeExpertEntries.map(renderRosterAgentItem)}
                </div>
              </section>
            )}

            <section>
              <div className="mb-1 flex items-center justify-between px-2 text-[11px] font-medium text-muted-foreground/65">
                <span>专家与项目 · {idleExpertEntries.length}</span>
              </div>
              <div className="flex flex-col gap-0.5">
                {idleExpertEntries.length > 0 ? (
                  idleExpertEntries.map(renderRosterAgentItem)
                ) : activeExpertEntries.length === 0 && !agentsLoading && !agentsError ? (
                  <p className="px-2.5 py-3 text-center text-[11.5px] text-muted-foreground/60">
                    {rosterRunningOnly
                      ? '当前没有运行中的智能体'
                      : query.trim()
                        ? '未找到匹配的智能体或窗口'
                        : '暂无其他专家智能体'}
                  </p>
                ) : null}
              </div>
            </section>

            {meshPeers.some((p) => p.agents.length > 0) &&
              (() => {
                const qLower = query.trim().toLowerCase()
                const visiblePeers = meshPeers
                  .map((peer) => ({
                    peer,
                    agents: peer.agents.filter((ra) => {
                      if (rosterRunningOnly && !ra.busy) return false
                      if (!qLower) return true
                      return (
                        ra.name.toLowerCase().includes(qLower) ||
                        (ra.nickname || '').toLowerCase().includes(qLower) ||
                        ra.id.toLowerCase().includes(qLower) ||
                        peer.device_name.toLowerCase().includes(qLower)
                      )
                    }),
                  }))
                  .filter((entry) => entry.agents.length > 0)
                if (visiblePeers.length === 0) return null
                return (
                  <section className="border-t border-sidebar-border/60 pt-2">
                    <div className="mb-1 flex items-center justify-between px-2">
                      <span className="inline-flex items-center gap-1 text-[11px] font-medium text-muted-foreground/65">
                        <Laptop size={11} />
                        <span>同账号其他设备</span>
                      </span>
                      <button
                        type="button"
                        title="刷新同账号设备智能体"
                        onClick={onRefetchMesh}
                        className="rounded p-0.5 text-muted-foreground hover:bg-sidebar-accent hover:text-foreground"
                      >
                        <RefreshCw
                          size={11}
                          className={meshFetching ? 'animate-spin' : ''}
                        />
                      </button>
                    </div>
                    {visiblePeers.map(({ peer, agents: peerAgents }) => (
                      <div key={peer.node_id} className="mb-1">
                        <div className="flex items-center gap-1.5 px-2 py-0.5 text-[10px] text-muted-foreground/75">
                          <span
                            className={`size-1.5 rounded-full ${
                              peer.node_online ? 'bg-emerald-500' : 'bg-muted-foreground/40'
                            }`}
                          />
                          <span className="truncate">{peer.device_name}</span>
                        </div>
                        <div className="flex flex-col gap-0.5">
                          {peerAgents.map((ra) => {
                            const param = makeMeshAgentParam(peer.node_id, ra.id)
                            const active = agentId === param
                            const label = ra.nickname?.trim() || ra.name || ra.id
                            return (
                              <button
                                key={param}
                                type="button"
                                onClick={() => openAgent(param, '')}
                                className={`flex h-[34px] w-full items-center gap-2 rounded-[9px] px-2 text-left text-[12.5px] transition-colors ${
                                  active
                                    ? 'bg-[var(--list-selected)] font-medium text-foreground ring-1 ring-[var(--list-selected-border)]'
                                    : 'text-foreground/85 hover:bg-sidebar-accent/55 hover:text-foreground'
                                }`}
                              >
                                <span className="relative shrink-0">
                                  <Face
                                    name={label}
                                    seed={`${peer.node_id}:${ra.id}`}
                                    avatarUrl={ra.avatar_url ? apiUrl(ra.avatar_url) : undefined}
                                    className="size-[21px] text-[9.5px]"
                                  />
                                  {ra.busy && (
                                    <span className="absolute -end-0.5 -bottom-0.5 size-[7px] rounded-full bg-status-running ring-[1.5px] ring-sidebar" />
                                  )}
                                </span>
                                <span className="min-w-0 flex-1 truncate">{label}</span>
                              </button>
                            )
                          })}
                        </div>
                      </div>
                    ))}
                  </section>
                )
              })()}

            {agentsLoading && (
              <p className="px-2.5 py-2 text-xs text-muted-foreground">正在读取…</p>
            )}
            {agentsError && (
              <p className="px-2.5 py-2 text-xs text-destructive">名单没有读到</p>
            )}
          </div>
        </>
      ) : (
        <div
          aria-label="协作群聊列表"
          onContextMenu={(event) => {
            event.preventDefault()
            setRosterMenu({ kind: 'background', x: event.clientX, y: event.clientY })
          }}
          className="no-scrollbar flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-2 pb-2"
        >
          <div className="space-y-1.5">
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
                className="h-[29px] w-full rounded-[8.5px] bg-foreground/[0.035] pe-6 ps-7 text-[12px] text-foreground outline-none transition-colors placeholder:text-muted-foreground/65 focus:bg-foreground/[0.06] dark:bg-white/[0.035] dark:focus:bg-white/[0.06]"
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
                onClick={onOpenGroupJoin}
                className="inline-flex h-[27px] items-center justify-center gap-1 rounded-[8px] bg-foreground/[0.04] px-1.5 text-[11px] font-medium text-foreground/85 transition-colors hover:bg-sidebar-accent hover:text-foreground dark:bg-white/[0.04]"
              >
                <UserPlus size={11} strokeWidth={1.9} />
                <span>加入</span>
              </button>
            </div>
          </div>

          {groupsError && (
            <p className="rounded-lg border border-destructive/25 bg-destructive/5 px-2.5 py-2 text-[11px] text-destructive">
              群聊列表加载失败，请检查本机服务连接
            </p>
          )}

          {(() => {
            const renderGroupRow = ({
              group: g,
              kind,
              pinned,
              muted,
              encrypted,
              mentioned,
              unread,
            }: RosterGroupRow) => {
              const selected = groupChatId === g.id
              const isMenuTarget = rosterMenu?.kind === 'group' && rosterMenu.group.id === g.id
              const label = g.name || `群聊 ${g.id.slice(0, 6)}`
              return (
                <button
                  key={g.id}
                  type="button"
                  aria-current={selected ? 'page' : undefined}
                  onClick={() => openAgent(makeGroupAgentParam(g.id))}
                  onContextMenu={(event) => {
                    event.preventDefault()
                    event.stopPropagation()
                    setRosterMenu({
                      kind: 'group',
                      group: g,
                      groupKind: kind,
                      pinned,
                      muted,
                      unread,
                      x: event.clientX,
                      y: event.clientY,
                    })
                  }}
                  className={`flex h-9 w-full items-center justify-between gap-1.5 rounded-[8.5px] px-2 text-left text-[12.5px] transition-colors ${
                    isMenuTarget
                      ? 'bg-sidebar-hover ring-1 ring-brand/50'
                      : selected
                        ? 'bg-[var(--list-selected)] font-medium text-foreground ring-1 ring-[var(--list-selected-border)]'
                        : 'text-foreground/80 hover:bg-sidebar-accent/55 hover:text-foreground'
                  }`}
                >
                  <span className="flex min-w-0 flex-1 items-center gap-2">
                    <GroupAvatar
                      members={groupAvatars[g.id] ?? []}
                      fallbackName={label}
                      fallbackSeed={g.id}
                      size={22}
                      className="shrink-0"
                    />
                    <span className="flex min-w-0 flex-1 items-center gap-1">
                      {mentioned && unread > 0 && !selected && (
                        <span className="shrink-0 text-[10.5px] font-semibold text-destructive">
                          [@我]
                        </span>
                      )}
                      <span className="truncate">{label}</span>
                      {renderRosterGroupBadge(g)}
                      {kind === 'mesh_e2ee' && encrypted && (
                        <Lock
                          size={10.5}
                          className="shrink-0 text-emerald-600 dark:text-emerald-400"
                        />
                      )}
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
                    {unread > 0 && !selected && (!muted || mentioned) ? (
                      <span className="inline-flex h-[15px] min-w-[15px] items-center justify-center rounded-full bg-brand/12 px-1 text-[10px] font-semibold text-brand tabular-nums dark:bg-brand/18 dark:text-brand-bright">
                        {unread > 99 ? '99+' : unread}
                      </span>
                    ) : unread > 0 && !selected && muted ? (
                      <span
                        title={`${unread} 条未读（免打扰）`}
                        className="size-1.5 rounded-full bg-muted-foreground/60"
                      />
                    ) : g.updated_at ? (
                      <span className="text-[10.5px] tabular-nums text-muted-foreground/60">
                        {listTime(g.updated_at)}
                      </span>
                    ) : null}
                  </span>
                </button>
              )
            }

            return (
              <>
                {pinnedGroups.length > 0 && (
                  <section>
                    <div className="mb-1 flex items-center justify-between px-2 text-[11px] font-medium text-muted-foreground/65">
                      <span className="inline-flex items-center gap-1">
                        <Pin size={10} className="text-amber-500 dark:text-amber-400" />
                        <span>置顶群聊</span>
                      </span>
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
                      {pinnedGroups.map(renderGroupRow)}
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
                      regularGroups.map(renderGroupRow)
                    ) : pinnedGroups.length === 0 ? (
                      <p className="px-2.5 py-2 text-[11.5px] text-muted-foreground/55">
                        {groupQuery.trim()
                          ? `未找到包含「${groupQuery.trim()}」的群聊`
                          : '暂无协作群聊，点击上方「本地群」「加密群」或「加入」'}
                      </p>
                    ) : null}
                  </div>
                </section>
              </>
            )
          })()}
        </div>
      )}

      {/* Unified Footer: Service Notices + Contacts */}
      <div className="mt-auto shrink-0 space-y-0.5 border-t border-sidebar-border/60 px-2 pt-2 pb-[calc(env(safe-area-inset-bottom)+4.5rem)] md:pb-2">
        <div
          onContextMenu={(event) => {
            event.preventDefault()
            event.stopPropagation()
            setRosterMenu({
              kind: 'notices',
              unread: noticeUnread,
              x: event.clientX,
              y: event.clientY,
            })
          }}
          className={`group/notice flex h-8 w-full items-center rounded-[8.5px] transition-colors ${
            rosterMenu?.kind === 'notices'
              ? 'bg-sidebar-hover text-foreground ring-1 ring-brand/50'
              : isServiceNotices
                ? 'bg-[var(--list-selected)] font-medium text-foreground ring-1 ring-[var(--list-selected-border)]'
                : 'text-muted-foreground/85 hover:bg-sidebar-accent/65 hover:text-foreground'
          }`}
        >
          <button
            type="button"
            aria-current={isServiceNotices ? 'page' : undefined}
            onClick={() => openAgent(SERVICE_NOTICES_ID)}
            className="flex h-full min-w-0 flex-1 items-center gap-1.5 pl-2.5 pr-1 text-left text-[12px]"
          >
            <Bell size={12.5} strokeWidth={1.7} className="shrink-0" />
            <span className="truncate">服务通知</span>
            {urgentNoticeUnread > 0 ? (
              <span
                title={`${urgentNoticeUnread} 条紧急错误通知（共 ${noticeUnread} 条未读）`}
                className="inline-flex h-[15px] min-w-[15px] shrink-0 items-center justify-center rounded-full bg-destructive/85 px-1 text-[10px] font-semibold text-white tabular-nums"
              >
                {urgentNoticeUnread > 99 ? '99+' : urgentNoticeUnread}
              </span>
            ) : noticeUnread > 0 ? (
              <span
                title={`${noticeUnread} 条未读动态通知`}
                className="inline-flex h-[15px] min-w-[15px] shrink-0 items-center justify-center rounded-full bg-muted px-1 text-[10px] font-medium text-muted-foreground tabular-nums"
              >
                {noticeUnread > 99 ? '99+' : noticeUnread}
              </span>
            ) : null}
          </button>
          {noticeUnread > 0 && (
            <button
              type="button"
              aria-label="全部标为已读"
              title="全部标为已读"
              onClick={(event) => {
                event.stopPropagation()
                void markAllNoticesReadFromMenu()
              }}
              className="mr-1 hidden size-5.5 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-background/80 hover:text-foreground group-hover/notice:inline-flex"
            >
              <CheckCheck size={12} strokeWidth={1.8} />
            </button>
          )}
          <ChevronRight
            size={13}
            strokeWidth={1.8}
            className={`mr-2 shrink-0 opacity-55 ${noticeUnread > 0 ? 'group-hover/notice:hidden' : ''}`}
          />
        </div>
        <button
          type="button"
          onClick={onNavigateContacts}
          className="flex h-8 w-full items-center justify-between rounded-[8.5px] px-2.5 text-[12px] text-muted-foreground/75 transition-colors hover:bg-sidebar-accent/65 hover:text-foreground"
        >
          <span className="inline-flex items-center gap-1.5">
            <Users size={12.5} strokeWidth={1.7} />
            <span>通讯录 · 管理智能体</span>
          </span>
          <ChevronRight size={13} strokeWidth={1.8} className="opacity-65" />
        </button>
      </div>

      {!isMobile && rosterOpen && (
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="调整消息列表宽度"
          aria-valuemin={ROSTER_MIN}
          aria-valuemax={ROSTER_MAX}
          aria-valuenow={Math.round(rosterWidth)}
          tabIndex={0}
          title="拖动调整宽度，双击恢复默认"
          className={`absolute inset-y-0 -end-1.5 z-20 w-2 cursor-col-resize touch-none select-none after:absolute after:inset-y-0 after:start-0.5 after:transition-colors focus-visible:outline-none focus-visible:after:w-0.5 focus-visible:after:bg-foreground/50 ${
            resizingRoster
              ? 'after:w-0.5 after:bg-foreground/50'
              : 'after:w-px hover:after:w-0.5 hover:after:bg-foreground/40'
          }`}
          onPointerDown={onRosterResizeDown}
          onDoubleClick={resetRosterWidth}
          onKeyDown={onRosterResizeKey}
        />
      )}
    </aside>
  )
}
