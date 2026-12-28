import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  AlarmClock,
  ArrowRight,
  Check,
  ClipboardList,
  RefreshCw,
  Sparkles,
  Star,
  X,
} from 'lucide-react'
import {
  useEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from 'react'

import {
  deleteSchedule,
  getBoardSnapshot,
  getSessionContext,
  mutateWindowAttention,
  type BoardSnapshot,
  type WindowAttentionView,
} from '@/api'
import {
  listWorkTasks,
  WORK_TASKS_UPDATED_EVENT,
  type WorkTaskListItem,
} from '@/lib/tasks-api'

const PROCESS_SPLIT_RATIO_KEY = 'astmora-process-split-ratio'
const MIN_SPLIT_RATIO = 0.16
const MAX_SPLIT_RATIO = 0.72
const MIN_TOP_PX = 88
const MIN_BOTTOM_PX = 160

type BoardTab = 'all' | 'plans' | 'schedules'

export function normalizeBoardSession(agentId: string, sessionId: string): string {
  if (!sessionId || sessionId === `user:${agentId}`) return 'main'
  return sessionId
}

function fmtTokens(n: number): string {
  if (n >= 1000) return `${(n / 1000).toFixed(1)}k`
  return String(n)
}

function formatCountdown(iso: string): string {
  const target = new Date(iso).getTime()
  if (Number.isNaN(target)) return ''
  const diffSec = Math.round((target - Date.now()) / 1000)
  if (diffSec <= 0) return '即将触发'
  if (diffSec < 60) return `${diffSec}s 后`
  const min = Math.floor(diffSec / 60)
  if (min < 60) return `${min}m 后`
  const hr = Math.floor(min / 60)
  if (hr < 24) return `${hr}h${min % 60}m 后`
  return `${Math.floor(hr / 24)}d 后`
}

function formatClock(iso?: string): string {
  if (!iso) return ''
  const dt = new Date(iso)
  if (Number.isNaN(dt.getTime())) return ''
  const now = new Date()
  const time = dt.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit', hour12: false })
  const sameDay =
    dt.getFullYear() === now.getFullYear() &&
    dt.getMonth() === now.getMonth() &&
    dt.getDate() === now.getDate()
  if (sameDay) return time
  const mm = String(dt.getMonth() + 1).padStart(2, '0')
  const dd = String(dt.getDate()).padStart(2, '0')
  return `${mm}-${dd} ${time}`
}

function clampSplitRatio(value: number): number {
  if (!Number.isFinite(value)) return 0.38
  return Math.min(MAX_SPLIT_RATIO, Math.max(MIN_SPLIT_RATIO, value))
}

function readSplitRatio(): number | null {
  if (typeof window === 'undefined') return null
  try {
    const raw = localStorage.getItem(PROCESS_SPLIT_RATIO_KEY)
    if (!raw) return null
    const parsed = Number(raw)
    if (!Number.isFinite(parsed)) return null
    return clampSplitRatio(parsed)
  } catch {
    return null
  }
}

function writeSplitRatio(ratio: number | null): void {
  try {
    if (ratio === null) {
      localStorage.removeItem(PROCESS_SPLIT_RATIO_KEY)
    } else {
      localStorage.setItem(PROCESS_SPLIT_RATIO_KEY, clampSplitRatio(ratio).toFixed(3))
    }
  } catch {
    // ignore storage errors
  }
}

export function ProcessBoardSplit({
  agentId,
  sessionId,
  isMainSession,
  live = false,
  runsCount = 0,
  liveUsageText = '',
  board,
  defaultContextOpen: _defaultContextOpen = false,
  onInspectWindow,
  children,
}: {
  agentId: string
  sessionId: string
  isMainSession: boolean
  live?: boolean
  runsCount?: number
  liveUsageText?: string
  board?: BoardSnapshot
  defaultContextOpen?: boolean
  onInspectWindow: (agentId: string, sessionId: string) => void
  children?: ReactNode
}) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const [splitRatio, setSplitRatio] = useState<number | null>(readSplitRatio)
  const [activeTab, setActiveTab] = useState<BoardTab>('all')
  const [manualRefreshing, setManualRefreshing] = useState(false)
  const [mutatingGoal, setMutatingGoal] = useState(false)
  const [goalError, setGoalError] = useState<string | null>(null)
  const [cancelingScheduleId, setCancelingScheduleId] = useState<string | null>(null)

  const splitRef = useRef<HTMLDivElement | null>(null)
  const topPaneRef = useRef<HTMLDivElement | null>(null)

  const normSid = normalizeBoardSession(agentId, sessionId)

  // Reset per-window transient filter and error state when switching agent/window.
  useEffect(() => {
    setActiveTab('all')
    setGoalError(null)
  }, [agentId, normSid])

  const boardQuery = useQuery({
    queryKey: ['board', agentId],
    queryFn: () => getBoardSnapshot({ agent: agentId }),
    enabled: Boolean(agentId),
    initialData: board,
    staleTime: 3_000,
    refetchInterval: live ? 3_000 : 8_000,
  })

  const ctxQuery = useQuery({
    queryKey: ['session-context', agentId, normSid],
    queryFn: () => getSessionContext(agentId, normSid),
    enabled: Boolean(agentId && normSid),
    staleTime: 4_000,
    refetchInterval: live ? 3_000 : 12_000,
  })

  const tasksQuery = useQuery({
    queryKey: ['board-work-tasks', agentId],
    queryFn: () => listWorkTasks({ owner_agent_id: agentId, limit: 20 }),
    enabled: Boolean(agentId && isMainSession),
    staleTime: 8_000,
    refetchInterval: live ? 6_000 : 20_000,
    retry: false,
  })

  useEffect(() => {
    if (!agentId || !isMainSession) return
    const onTasksUpdated = () => {
      void queryClient.invalidateQueries({ queryKey: ['board-work-tasks', agentId] })
    }
    window.addEventListener(WORK_TASKS_UPDATED_EVENT, onTasksUpdated)
    return () => window.removeEventListener(WORK_TASKS_UPDATED_EVENT, onTasksUpdated)
  }, [agentId, isMainSession, queryClient])

  if (!agentId) {
    return children ? (
      <div className="flex min-h-0 flex-1 flex-col">{children}</div>
    ) : (
      <div className="flex min-h-0 flex-1 items-center justify-center p-4 text-xs text-muted-foreground/75">
        暂无会话状态
      </div>
    )
  }

  const snap = boardQuery.data ?? board
  const currentWindow: WindowAttentionView | undefined = snap?.windows.find(
    (w) => w.agent_id === agentId && normalizeBoardSession(w.agent_id, w.session_id) === normSid,
  )
  const otherBusyWindows = isMainSession
    ? (snap?.windows ?? []).filter(
        (w) =>
          !(
            w.agent_id === agentId &&
            normalizeBoardSession(w.agent_id, w.session_id) === normSid
          ) &&
          (w.current_focus || w.deferred_stack.length > 0 || w.running),
      )
    : []

  const focus = currentWindow?.current_focus ?? null
  const activeGoalText = focus?.title || currentWindow?.goal?.trim() || ''
  const stack = currentWindow?.deferred_stack ?? []
  const reversedStack = [...stack].reverse()
  const allAgentTasks: WorkTaskListItem[] = isMainSession ? (tasksQuery.data?.items ?? []) : []
  const activeTasks = allAgentTasks.filter(
    (t) => t.status !== 'done' && t.status !== 'cancelled',
  )
  const completedTasks = allAgentTasks.filter((t) => t.status === 'done').slice(0, 6)
  const schedules = isMainSession ? (snap?.schedules ?? []) : []

  const inProgressCount =
    (activeGoalText ? 1 : 0) + activeTasks.length + otherBusyWindows.length
  const pendingCount = stack.length + schedules.length

  const budget = ctxQuery.data?.budget
  const ratio = budget ? Math.max(0, Math.min(1, budget.usageRatio)) : 0
  const pct = Math.round(ratio * 100)
  const barTone = budget?.hardExceeded
    ? 'bg-destructive'
    : budget?.softExceeded
      ? 'bg-amber-500'
      : 'bg-brand-bright/85'
  const pctBadgeTone = budget?.hardExceeded
    ? 'bg-destructive/15 text-destructive'
    : budget?.softExceeded
      ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
      : 'bg-muted text-foreground/85'

  const invalidateBoard = () => {
    void queryClient.invalidateQueries({ queryKey: ['board', agentId] })
    void queryClient.invalidateQueries({ queryKey: ['board', ''] })
    void queryClient.invalidateQueries({ queryKey: ['board-work-tasks', agentId] })
    void queryClient.invalidateQueries({ queryKey: ['schedules'] })
    void queryClient.invalidateQueries({ queryKey: ['triggers'] })
  }

  const handleSetGoal = async (rawTitle: string) => {
    const title = rawTitle.trim()
    if (!title || mutatingGoal) return
    setMutatingGoal(true)
    setGoalError(null)
    try {
      await mutateWindowAttention({
        agent_id: agentId,
        session_id: normSid,
        action: 'focus',
        title,
      })
      invalidateBoard()
    } catch (err) {
      setGoalError((err as Error).message)
    } finally {
      setMutatingGoal(false)
    }
  }

  const handleCompleteGoal = async () => {
    if (mutatingGoal) return
    setMutatingGoal(true)
    setGoalError(null)
    try {
      await mutateWindowAttention({
        agent_id: agentId,
        session_id: normSid,
        action: 'complete',
      })
      invalidateBoard()
    } catch (err) {
      setGoalError((err as Error).message)
    } finally {
      setMutatingGoal(false)
    }
  }

  const handleClearGoals = async () => {
    if (mutatingGoal) return
    setMutatingGoal(true)
    setGoalError(null)
    try {
      await mutateWindowAttention({
        agent_id: agentId,
        session_id: normSid,
        action: 'clear_all',
      })
      invalidateBoard()
    } catch (err) {
      setGoalError((err as Error).message)
    } finally {
      setMutatingGoal(false)
    }
  }

  const handleCancelSchedule = async (id: string) => {
    if (cancelingScheduleId) return
    setCancelingScheduleId(id)
    try {
      await deleteSchedule(id)
      invalidateBoard()
    } catch {
      // keep board resilient; next poll reconciles
    } finally {
      setCancelingScheduleId(null)
    }
  }

  const onSplitterPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    event.preventDefault()
    const handle = event.currentTarget
    const split = splitRef.current
    const topPane = topPaneRef.current
    if (!split || !topPane) return
    const totalH = split.getBoundingClientRect().height
    if (totalH <= 0) return
    const startY = event.clientY
    const startH = topPane.getBoundingClientRect().height
    const maxH = Math.max(MIN_TOP_PX, totalH - MIN_BOTTOM_PX)

    handle.setPointerCapture(event.pointerId)
    let latestRatio: number | null = null

    const onMove = (ev: PointerEvent) => {
      const nextH = Math.min(maxH, Math.max(MIN_TOP_PX, startH + (ev.clientY - startY)))
      const nextRatio = clampSplitRatio(nextH / totalH)
      latestRatio = nextRatio
      setSplitRatio(nextRatio)
    }
    const onUp = () => {
      handle.removeEventListener('pointermove', onMove)
      handle.removeEventListener('pointerup', onUp)
      handle.removeEventListener('pointercancel', onUp)
      if (latestRatio !== null) writeSplitRatio(latestRatio)
    }
    handle.addEventListener('pointermove', onMove)
    handle.addEventListener('pointerup', onUp)
    handle.addEventListener('pointercancel', onUp)
  }

  const onSplitterKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const current = splitRatio ?? 0.38
    let next: number | null
    if (event.key === 'ArrowUp') next = clampSplitRatio(current - 0.05)
    else if (event.key === 'ArrowDown') next = clampSplitRatio(current + 0.05)
    else if (event.key === 'Home') next = 0.2
    else if (event.key === 'End') next = 0.65
    else if (event.key === 'Enter' || event.key === '0') next = null
    else return
    event.preventDefault()
    setSplitRatio(next)
    writeSplitRatio(next)
  }

  const hasTrajectoryPane = Boolean(children)
  const hasTaskListItems =
    activeTasks.length > 0 ||
    otherBusyWindows.length > 0 ||
    reversedStack.length > 0 ||
    schedules.length > 0 ||
    completedTasks.length > 0
  const hasResizableTasks = hasTrajectoryPane && hasTaskListItems

  const allTabCount =
    activeTasks.length + stack.length + otherBusyWindows.length + schedules.length
  const plansTabCount = activeTasks.length + otherBusyWindows.length + completedTasks.length

  const showPlans = !isMainSession ? false : activeTab === 'all' || activeTab === 'plans'
  const showStack = activeTab === 'all'
  const showSchedules = isMainSession && (activeTab === 'all' || activeTab === 'schedules')

  const hasVisibleActiveRows =
    (showPlans &&
      (activeTasks.length > 0 || otherBusyWindows.length > 0 || completedTasks.length > 0)) ||
    (showStack && reversedStack.length > 0) ||
    (showSchedules && schedules.length > 0)

  const topPaneStyle = !hasResizableTasks
    ? undefined
    : splitRatio === null
      ? { maxHeight: '38%' }
      : {
          height: `${Math.round(splitRatio * 1000) / 10}%`,
          minHeight: MIN_TOP_PX,
          maxHeight: `calc(100% - ${MIN_BOTTOM_PX}px)`,
        }

  const statusDotClass = activeGoalText
    ? 'bg-amber-500 dark:bg-amber-400 animate-pulse'
    : activeTasks.length > 0
      ? 'bg-status-running animate-pulse'
      : 'bg-muted-foreground/50'

  const handleManualRefresh = async () => {
    if (manualRefreshing) return
    setManualRefreshing(true)
    try {
      await Promise.allSettled([boardQuery.refetch(), ctxQuery.refetch()])
    } finally {
      setManualRefreshing(false)
    }
  }

  return (
    <div ref={splitRef} className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <section
        ref={topPaneRef}
        aria-label="会话状态面板"
        style={topPaneStyle}
        className={`flex flex-col bg-panel/25 ${
          !hasTrajectoryPane
            ? 'min-h-0 flex-1 overflow-hidden'
            : hasResizableTasks
              ? 'shrink-0 overflow-hidden'
              : 'shrink-0 overflow-y-auto border-b border-border/75'
        }`}
      >
        {/* Layer 1: Fixed Header */}
        <div className="flex shrink-0 items-center justify-between gap-2 px-2.5 pt-2 pb-1.5">
          <div className="flex min-w-0 items-center gap-1.5">
            <span className={`size-1.5 shrink-0 rounded-full ${statusDotClass}`} />
            <span className="truncate text-[11.5px] font-medium text-foreground/90">状态面板</span>

            {!isMainSession ? (
              <span className="max-w-[84px] shrink-0 truncate rounded bg-muted px-1 py-0.5 font-mono text-[9.5px] text-muted-foreground uppercase">
                {normSid}
              </span>
            ) : null}

            {inProgressCount > 0 || pendingCount > 0 ? (
              <div className="flex shrink-0 items-center gap-1 text-[10.5px] tabular-nums">
                {inProgressCount > 0 ? (
                  <span className="rounded-full bg-status-running/12 px-1.5 py-px font-medium text-status-running">
                    {inProgressCount} 进行中
                  </span>
                ) : null}
                {pendingCount > 0 ? (
                  <span className="rounded-full bg-amber-500/12 px-1.5 py-px font-medium text-amber-700 dark:text-amber-300">
                    {pendingCount} 待处理
                  </span>
                ) : null}
              </div>
            ) : null}
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            {!hasTrajectoryPane && live && liveUsageText ? (
              <span className="font-mono text-[10.5px] text-muted-foreground/85 tabular-nums">
                {liveUsageText}
              </span>
            ) : null}
            <button
              type="button"
              title="刷新状态与上下文"
              aria-label="刷新状态与上下文"
              disabled={manualRefreshing}
              onClick={() => void handleManualRefresh()}
              className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted/70 hover:text-foreground disabled:opacity-50"
            >
              <RefreshCw
                size={12}
                strokeWidth={1.75}
                className={manualRefreshing ? 'animate-spin' : ''}
              />
            </button>
          </div>
        </div>

        {/* Permanent Compact Context Telemetry Strip */}
        <div className="shrink-0 px-2.5 pb-2">
          <div className="rounded-lg border border-border/70 bg-card/70 px-2.5 py-1.5 shadow-2xs">
            {budget ? (
              <>
                <div className="flex items-center gap-2">
                  <span className="shrink-0 text-[10.5px] font-medium text-muted-foreground">
                    上下文
                  </span>
                  <div className="h-1 min-w-0 flex-1 overflow-hidden rounded-full bg-muted">
                    <div
                      className={`h-full rounded-full transition-all duration-300 ${barTone}`}
                      style={{ width: `${Math.max(3, pct)}%` }}
                    />
                  </div>
                  <span className="shrink-0 font-mono text-[10.5px] text-foreground/85 tabular-nums">
                    {fmtTokens(budget.totalTokens)}
                    <span className="text-muted-foreground">/{fmtTokens(budget.contextTokens)}</span>
                  </span>
                  <span
                    className={`shrink-0 rounded px-1.5 py-px font-mono text-[10px] font-medium tabular-nums ${pctBadgeTone}`}
                  >
                    {pct}%
                  </span>
                </div>
                <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[10px] text-muted-foreground tabular-nums">
                  <span>消息 {ctxQuery.data?.messageCount ?? 0} 条</span>
                  <span>·</span>
                  <span>工具 {ctxQuery.data?.toolNames.length ?? 0} 个</span>
                  {budget.hotMemoryTokens > 0 ? (
                    <>
                      <span>·</span>
                      <span>热记忆 {fmtTokens(budget.hotMemoryTokens)}</span>
                    </>
                  ) : null}
                  {budget.prunedSavedTokens > 0 ? (
                    <span className="ms-auto inline-flex items-center gap-0.5 rounded bg-brand/10 px-1.5 py-px font-mono text-brand-bright">
                      <Sparkles size={9.5} />
                      已净化 -{fmtTokens(budget.prunedSavedTokens)}
                    </span>
                  ) : null}
                </div>
              </>
            ) : (
              <div className="flex h-[32px] items-center justify-between text-[10.5px] text-muted-foreground">
                <span>上下文</span>
                <span>采样中…</span>
              </div>
            )}
          </div>
        </div>

            {/* Layer 2: Current Goal Spotlight (auto-displayed when present) */}
            {activeGoalText ? (
              <div className="shrink-0 px-2.5 pb-2.5">
                <div className="rounded-xl border border-border/80 bg-card/85 p-2.5 shadow-2xs">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-1.5">
                      <span className="inline-flex items-center gap-1 rounded-full bg-amber-500/12 px-1.5 py-px text-[10.5px] font-medium text-amber-700 dark:text-amber-300">
                        <Star
                          size={10}
                          className="fill-amber-500 text-amber-500 dark:fill-amber-400 dark:text-amber-400"
                        />
                        <span>当前目标</span>
                      </span>
                      {focus?.started_at ? (
                        <span className="truncate font-mono text-[10px] text-muted-foreground">
                          始于 {formatClock(focus.started_at)}
                        </span>
                      ) : null}
                    </div>

                    <div className="flex shrink-0 items-center gap-1">
                      {focus ? (
                        <button
                          type="button"
                          disabled={mutatingGoal}
                          onClick={() => void handleCompleteGoal()}
                          title="手动标记当前目标为已完成"
                          className="inline-flex items-center gap-0.5 rounded-md border border-border/80 bg-background/80 px-1.5 py-0.5 text-[10.5px] font-medium text-muted-foreground transition-colors hover:border-status-online/50 hover:bg-status-online/12 hover:text-status-online disabled:opacity-45"
                        >
                          <Check size={10.5} strokeWidth={2.2} />
                          <span>标记完成</span>
                        </button>
                      ) : null}
                      {!hasTaskListItems && (focus || stack.length > 0) ? (
                        <button
                          type="button"
                          disabled={mutatingGoal}
                          onClick={() => void handleClearGoals()}
                          className="rounded-md px-1.5 py-0.5 text-[10.5px] text-muted-foreground transition-colors hover:bg-destructive/10 hover:text-destructive disabled:opacity-45"
                        >
                          清空
                        </button>
                      ) : null}
                    </div>
                  </div>

                  <p className="mt-1.5 text-[12.5px] font-medium leading-snug text-foreground">
                    {activeGoalText}
                  </p>
                  {goalError ? (
                    <p className="mt-1 text-[10.5px] text-destructive">{goalError}</p>
                  ) : null}
                </div>
              </div>
            ) : goalError ? (
              <p className="shrink-0 px-2.5 pb-1.5 text-[10.5px] text-destructive">{goalError}</p>
            ) : null}

            {/* Layer 3: Dynamic Task Area (Only rendered when there are tasks/plans/schedules) */}
            {hasTaskListItems ? (
              <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
                {isMainSession ? (
                  <div className="flex shrink-0 items-center justify-between gap-1.5 border-t border-border/60 px-2.5 py-1">
                    <div className="flex min-w-0 items-center gap-1">
                      <FilterPillTab
                        active={activeTab === 'all'}
                        label="全部"
                        count={allTabCount}
                        tone="brand"
                        onClick={() => setActiveTab('all')}
                      />
                      <FilterPillTab
                        active={activeTab === 'plans'}
                        label="计划"
                        count={plansTabCount}
                        tone="running"
                        onClick={() => setActiveTab('plans')}
                      />
                      <FilterPillTab
                        active={activeTab === 'schedules'}
                        label="定时"
                        count={schedules.length}
                        tone="online"
                        onClick={() => setActiveTab('schedules')}
                      />
                    </div>

                    {focus || stack.length > 0 ? (
                      <button
                        type="button"
                        disabled={mutatingGoal}
                        onClick={() => void handleClearGoals()}
                        className="shrink-0 text-[10.5px] text-muted-foreground transition-colors hover:text-destructive disabled:opacity-45"
                      >
                        清空目标
                      </button>
                    ) : null}
                  </div>
                ) : null}

                <div className="min-h-0 flex-1 space-y-2.5 overflow-y-auto px-2.5 py-2">
                  {!hasVisibleActiveRows && activeTab !== 'all' ? (
                    <div className="py-4 text-center text-[11px] text-muted-foreground">
                      {activeTab === 'schedules'
                        ? '当前没有待触发的定时提醒'
                        : '当前没有进行中的任务计划或并行窗口'}
                    </div>
                  ) : (
                    <>
                      {/* Active Work Tasks */}
                      {showPlans && activeTasks.length > 0 ? (
                        <div className="space-y-1">
                          <GroupDivider label="进行中任务" />
                          {activeTasks.map((t) => (
                            <button
                              key={t.id}
                              type="button"
                              onClick={() =>
                                void navigate({ to: '/tasks', search: { id: t.id } as never })
                              }
                              className="group flex w-full items-center justify-between gap-2 rounded-lg px-1.5 py-1 text-left transition-colors hover:bg-menu-hover/65"
                            >
                              <span className="flex min-w-0 flex-1 items-center gap-2">
                                <span
                                  className={`size-1.5 shrink-0 rounded-full ${
                                    t.status === 'review'
                                      ? 'bg-emerald-500'
                                      : t.status === 'blocked'
                                        ? 'bg-amber-500'
                                        : 'bg-status-running animate-pulse'
                                  }`}
                                />
                                <ClipboardList size={12} className="shrink-0 text-muted-foreground" />
                                <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
                                  {t.code}
                                </span>
                                <span className="truncate text-[12px] text-foreground/95">
                                  {t.title}
                                </span>
                              </span>
                              <span className="shrink-0 font-mono text-[10.5px] tabular-nums text-muted-foreground">
                                {t.steps_total > 0 ? `${t.steps_done}/${t.steps_total}` : t.status}
                              </span>
                            </button>
                          ))}
                        </div>
                      ) : null}

                      {/* Parallel Active Windows */}
                      {showPlans && otherBusyWindows.length > 0 ? (
                        <div className="space-y-1">
                          <GroupDivider label="并行窗口" />
                          {otherBusyWindows.map((win) => (
                            <button
                              key={`${win.agent_id}:${win.session_id}`}
                              type="button"
                              onClick={() => onInspectWindow(win.agent_id, win.session_id)}
                              className="group flex w-full items-center justify-between gap-2 rounded-lg px-1.5 py-1 text-left transition-colors hover:bg-menu-hover/65"
                            >
                              <span className="flex min-w-0 flex-1 items-center gap-2">
                                <span
                                  className={`size-1.5 shrink-0 rounded-full ${
                                    win.running
                                      ? 'bg-status-running animate-pulse'
                                      : 'bg-status-running/75'
                                  }`}
                                />
                                <span className="inline-flex size-4 shrink-0 items-center justify-center rounded-[5px] border border-status-running/50 text-status-running">
                                  <ArrowRight size={9.5} />
                                </span>
                                <span className="truncate text-[12px] text-foreground/95">
                                  {win.current_focus?.title || win.goal || win.agent_name}
                                </span>
                              </span>
                              <span className="shrink-0 text-[11px] font-medium text-status-running">
                                {win.running ? '运行中' : win.agent_name}
                              </span>
                            </button>
                          ))}
                        </div>
                      ) : null}

                      {/* Pending / Deferred Goals */}
                      {showStack && reversedStack.length > 0 ? (
                        <div className="space-y-1">
                          <GroupDivider
                            label="待续目标"
                            action={
                              !isMainSession && (focus || stack.length > 0) ? (
                                <button
                                  type="button"
                                  disabled={mutatingGoal}
                                  onClick={() => void handleClearGoals()}
                                  className="shrink-0 text-[10.5px] text-muted-foreground transition-colors hover:text-destructive disabled:opacity-45"
                                >
                                  清空目标
                                </button>
                              ) : undefined
                            }
                          />
                          {reversedStack.map((item, idx) => (
                            <div
                              key={item.id}
                              className="group flex items-center justify-between gap-2 rounded-lg px-1.5 py-1 transition-colors hover:bg-menu-hover/65"
                            >
                              <span className="flex min-w-0 flex-1 items-center gap-2">
                                <span className="size-1.5 shrink-0 rounded-full bg-orange-500 dark:bg-orange-400" />
                                <span className="inline-flex size-4 shrink-0 items-center justify-center rounded-[5px] border border-orange-500/55 dark:border-orange-400/55" />
                                <span className="truncate text-[12px] text-foreground/95">
                                  {item.title}
                                </span>
                              </span>

                              <div className="flex shrink-0 items-center gap-1.5">
                                <button
                                  type="button"
                                  disabled={mutatingGoal}
                                  onClick={() => void handleSetGoal(item.title)}
                                  className="inline-flex rounded-md bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 opacity-0 transition-opacity hover:bg-amber-500/25 focus-visible:opacity-100 group-hover:opacity-100 dark:text-amber-300"
                                >
                                  切换
                                </button>
                                <span
                                  className={`text-[11px] font-medium tabular-nums ${
                                    idx === 0
                                      ? 'text-orange-600 dark:text-orange-400'
                                      : 'text-muted-foreground'
                                  }`}
                                >
                                  {idx === 0 ? '下一个' : `#${idx + 1}`}
                                </span>
                              </div>
                            </div>
                          ))}
                        </div>
                      ) : null}

                      {/* Scheduled Reminders */}
                      {showSchedules && schedules.length > 0 ? (
                        <div className="space-y-1">
                          <GroupDivider label="定时提醒" />
                          {schedules.map((item) => (
                            <div
                              key={item.id}
                              className="group flex items-center justify-between gap-2 rounded-lg px-1.5 py-1 transition-colors hover:bg-menu-hover/65"
                            >
                              <span className="flex min-w-0 flex-1 items-center gap-2">
                                <span className="size-1.5 shrink-0 rounded-full bg-status-online" />
                                <span className="inline-flex size-4 shrink-0 items-center justify-center rounded-[5px] border border-status-online/50 text-status-online">
                                  <AlarmClock size={9.5} />
                                </span>
                                <span className="truncate text-[12px] text-foreground/95">
                                  {item.content}
                                </span>
                              </span>

                              <div className="flex shrink-0 items-center gap-1.5">
                                <button
                                  type="button"
                                  disabled={cancelingScheduleId === item.id}
                                  onClick={() => void handleCancelSchedule(item.id)}
                                  title="取消这条定时提醒"
                                  className="inline-flex items-center justify-center rounded-md p-0.5 text-muted-foreground opacity-0 transition-opacity hover:bg-destructive/15 hover:text-destructive focus-visible:opacity-100 group-hover:opacity-100"
                                >
                                  <X size={11.5} />
                                </button>
                                <span className="font-mono text-[10.5px] font-medium text-status-online tabular-nums">
                                  {formatCountdown(item.next_fire_at) ||
                                    formatClock(item.next_fire_at)}
                                </span>
                              </div>
                            </div>
                          ))}
                        </div>
                      ) : null}

                      {/* Completed Tasks */}
                      {showPlans && completedTasks.length > 0 ? (
                        <div className="space-y-1 pt-0.5">
                          <GroupDivider label={`已完成任务 (${completedTasks.length})`} />
                          {completedTasks.map((t) => (
                            <button
                              key={t.id}
                              type="button"
                              onClick={() =>
                                void navigate({ to: '/tasks', search: { id: t.id } as never })
                              }
                              className="group flex w-full items-center justify-between gap-2 rounded-lg px-1.5 py-1 text-left opacity-80 transition-colors hover:bg-menu-hover/65 hover:opacity-100"
                            >
                              <span className="flex min-w-0 flex-1 items-center gap-2">
                                <Check size={11.5} className="shrink-0 text-emerald-500" />
                                <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
                                  {t.code}
                                </span>
                                <span className="truncate text-[11.5px] text-muted-foreground">
                                  {t.title}
                                </span>
                              </span>
                            </button>
                          ))}
                        </div>
                      ) : null}
                    </>
                  )}
                </div>
              </div>
            ) : !hasTrajectoryPane && !activeGoalText ? (
              <div className="flex min-h-0 flex-1 items-center justify-center px-4 py-8 text-center text-xs text-muted-foreground/75">
                暂无进行中的目标、计划或定时任务
              </div>
            ) : null}
          </section>

          {/* Draggable Horizontal Splitter when upper task list is present */}
          {hasResizableTasks ? (
            <div
              role="separator"
              aria-orientation="horizontal"
              aria-label="调整状态面板与执行轨迹高度"
              aria-valuemin={Math.round(MIN_SPLIT_RATIO * 100)}
              aria-valuemax={Math.round(MAX_SPLIT_RATIO * 100)}
              aria-valuenow={Math.round((splitRatio ?? 0.38) * 100)}
              tabIndex={0}
              title="上下拖动调整高度，双击复位"
              onPointerDown={onSplitterPointerDown}
              onKeyDown={onSplitterKeyDown}
              onDoubleClick={() => {
                setSplitRatio(null)
                writeSplitRatio(null)
              }}
              className="group relative flex h-2.5 shrink-0 cursor-row-resize touch-none items-center justify-center focus-visible:outline-none"
            >
              <span className="h-px w-full bg-border/75" />
              <span className="absolute h-[3px] w-7 rounded-full bg-border-accent/80 transition-all group-hover:w-10 group-hover:bg-foreground/40 group-focus-visible:bg-foreground/50" />
            </div>
          ) : null}

      {/* Lower Pane: Execution Trajectory (legacy standalone mode) */}
      {hasTrajectoryPane ? (
        <div className="flex min-h-0 flex-1 flex-col">
          <div className="flex h-8 shrink-0 items-center justify-between gap-2 border-b border-border/50 bg-background px-3 text-[11px] text-muted-foreground">
            <div className="flex min-w-0 items-center gap-1.5">
              <span className="font-medium text-foreground/85">执行轨迹</span>
              {live ? (
                <span className="inline-flex items-center gap-1 rounded-full bg-status-running/12 px-1.5 py-px text-[10px] font-medium text-status-running">
                  <span className="size-1.5 animate-pulse rounded-full bg-status-running" />
                  <span>运行中</span>
                </span>
              ) : runsCount > 0 ? (
                <span className="rounded-full bg-muted/75 px-1.5 py-px text-[10px] text-muted-foreground tabular-nums">
                  {runsCount} 轮
                </span>
              ) : null}
            </div>
            {live && liveUsageText ? (
              <span className="shrink-0 font-mono text-[10.5px] text-muted-foreground/85 tabular-nums">
                {liveUsageText}
              </span>
            ) : null}
          </div>
          {children}
        </div>
      ) : null}
    </div>
  )
}

function GroupDivider({ label, action }: { label: string; action?: ReactNode }) {
  return (
    <div className="flex items-center gap-2 text-[10.5px] text-muted-foreground/85">
      <span className="shrink-0">{label}</span>
      <span className="h-px flex-1 bg-border/80" />
      {action}
    </div>
  )
}

function FilterPillTab({
  active,
  label,
  count,
  tone,
  onClick,
}: {
  active: boolean
  label: string
  count: number
  tone: 'brand' | 'running' | 'online'
  onClick: () => void
}) {
  const pillClass =
    tone === 'running'
      ? 'bg-status-running/15 text-status-running'
      : tone === 'online'
        ? 'bg-status-online/15 text-status-online'
        : 'bg-brand/15 text-link'

  return (
    <button
      type="button"
      onClick={onClick}
      className={`inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] transition-colors ${
        active
          ? 'bg-muted font-medium text-foreground'
          : 'text-muted-foreground hover:bg-muted/50 hover:text-foreground'
      }`}
    >
      <span>{label}</span>
      <span
        className={`inline-flex h-3.5 min-w-3.5 items-center justify-center rounded-full px-1 text-[9.5px] font-medium tabular-nums ${pillClass}`}
      >
        {count}
      </span>
    </button>
  )
}
