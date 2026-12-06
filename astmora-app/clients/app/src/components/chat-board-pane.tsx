import { useQuery, useQueryClient } from '@tanstack/react-query'
import {
  AlarmClock,
  ArrowRight,
  Check,
  ChevronDown,
  ChevronRight,
  Play,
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
import { DagGraphCard } from '@/components/dag-graph'

const PROCESS_TASKS_COLLAPSED_KEY = 'astmora-process-tasks-collapsed'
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
  return dt.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit', hour12: false })
}

function clampSplitRatio(value: number): number {
  if (!Number.isFinite(value)) return 0.38
  return Math.min(MAX_SPLIT_RATIO, Math.max(MIN_SPLIT_RATIO, value))
}

function readTasksCollapsed(): boolean {
  if (typeof window === 'undefined') return false
  try {
    return localStorage.getItem(PROCESS_TASKS_COLLAPSED_KEY) === '1'
  } catch {
    return false
  }
}

function writeTasksCollapsed(collapsed: boolean): void {
  try {
    localStorage.setItem(PROCESS_TASKS_COLLAPSED_KEY, collapsed ? '1' : '0')
  } catch {
    // ignore storage errors
  }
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
  defaultContextOpen = false,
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
  children: ReactNode
}) {
  const queryClient = useQueryClient()
  const [collapsed, setCollapsed] = useState<boolean>(readTasksCollapsed)
  const [splitRatio, setSplitRatio] = useState<number | null>(readSplitRatio)
  const [activeTab, setActiveTab] = useState<BoardTab>('all')
  const [showContextDetails, setShowContextDetails] = useState(defaultContextOpen)
  const [showArchived, setShowArchived] = useState(false)
  const [expandedPlanIds, setExpandedPlanIds] = useState<Record<string, boolean>>({})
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
    setShowContextDetails(defaultContextOpen)
  }, [agentId, defaultContextOpen, normSid])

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

  if (!agentId) {
    return <div className="flex min-h-0 flex-1 flex-col">{children}</div>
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
  const activeDags = isMainSession ? (snap?.active_dags ?? []) : []
  const archivedDags = isMainSession ? (snap?.archived_dags ?? []) : []
  const schedules = isMainSession ? (snap?.schedules ?? []) : []

  const inProgressCount =
    (activeGoalText ? 1 : 0) + activeDags.length + otherBusyWindows.length
  const pendingCount = stack.length + schedules.length

  const budget = ctxQuery.data?.budget
  const ratio = budget ? Math.max(0, Math.min(1, budget.usageRatio)) : 0
  const pct = Math.round(ratio * 100)
  const barTone = budget?.hardExceeded
    ? 'bg-destructive'
    : budget?.softExceeded
      ? 'bg-amber-500'
      : 'bg-brand-bright/85'
  const ringTone = budget?.hardExceeded
    ? 'text-destructive'
    : budget?.softExceeded
      ? 'text-amber-500'
      : 'text-brand-bright'
  const pctTone = budget?.hardExceeded
    ? 'text-destructive'
    : budget?.softExceeded
      ? 'text-amber-600 dark:text-amber-400'
      : 'text-foreground/85'
  const pctBadgeTone = budget?.hardExceeded
    ? 'bg-destructive/15 text-destructive'
    : budget?.softExceeded
      ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
      : 'bg-muted text-foreground/85'

  const toggleCollapsed = (next: boolean) => {
    setCollapsed(next)
    writeTasksCollapsed(next)
  }

  const invalidateBoard = () => {
    void queryClient.invalidateQueries({ queryKey: ['board', agentId] })
    void queryClient.invalidateQueries({ queryKey: ['board', ''] })
    void queryClient.invalidateQueries({ queryKey: ['schedules'] })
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

  const hasTaskListItems =
    activeDags.length > 0 ||
    otherBusyWindows.length > 0 ||
    reversedStack.length > 0 ||
    schedules.length > 0 ||
    archivedDags.length > 0
  const isExpandable = hasTaskListItems || showContextDetails

  const allTabCount =
    activeDags.length + stack.length + otherBusyWindows.length + schedules.length
  const plansTabCount = activeDags.length + otherBusyWindows.length

  const showPlans = !isMainSession ? false : activeTab === 'all' || activeTab === 'plans'
  const showStack = activeTab === 'all'
  const showSchedules = isMainSession && (activeTab === 'all' || activeTab === 'schedules')

  const hasVisibleActiveRows =
    (showPlans && (activeDags.length > 0 || otherBusyWindows.length > 0)) ||
    (showStack && reversedStack.length > 0) ||
    (showSchedules && schedules.length > 0)

  const contextTooltip = budget
    ? `上下文用量：${fmtTokens(budget.totalTokens)} / ${fmtTokens(budget.contextTokens)} (${pct}%) · 消息 ${ctxQuery.data?.messageCount ?? 0} · 工具 ${ctxQuery.data?.toolNames.length ?? 0}`
    : '正在采样上下文用量'

  const topPaneStyle = !isExpandable
    ? undefined
    : splitRatio === null
      ? { maxHeight: '42%' }
      : {
          height: `${Math.round(splitRatio * 1000) / 10}%`,
          minHeight: MIN_TOP_PX,
          maxHeight: `calc(100% - ${MIN_BOTTOM_PX}px)`,
        }

  const statusDotClass = activeGoalText
    ? 'bg-amber-500 dark:bg-amber-400 animate-pulse'
    : activeDags.length > 0
      ? 'bg-status-running animate-pulse'
      : 'bg-muted-foreground/50'

  return (
    <div ref={splitRef} className="flex min-h-0 flex-1 flex-col overflow-hidden">
      {collapsed ? (
        <div className="flex h-9 shrink-0 items-center justify-between gap-2 border-b border-border/75 bg-panel/25 px-2.5">
          <button
            type="button"
            onClick={() => toggleCollapsed(false)}
            title="展开状态面板"
            className="flex min-w-0 flex-1 items-center gap-1.5 text-left transition-colors hover:text-foreground"
          >
            <ChevronRight size={13} className="shrink-0 text-muted-foreground" />
            <span className={`size-1.5 shrink-0 rounded-full ${statusDotClass}`} />
            <span className="truncate text-[12px] font-medium text-foreground/90">
              {activeGoalText || '状态面板'}
            </span>
            {!isMainSession && !activeGoalText ? (
              <span className="max-w-[76px] shrink-0 truncate rounded bg-muted px-1 py-0.5 font-mono text-[9.5px] text-muted-foreground uppercase">
                {normSid}
              </span>
            ) : null}
          </button>

          <div className="flex shrink-0 items-center gap-1.5">
            {inProgressCount > 0 ? (
              <span className="rounded-full bg-status-running/15 px-1.5 py-0.5 text-[10px] font-medium text-status-running tabular-nums">
                {inProgressCount} 进行中
              </span>
            ) : null}
            {pendingCount > 0 ? (
              <span className="rounded-full bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 tabular-nums dark:text-amber-400">
                {pendingCount} 待处理
              </span>
            ) : null}
            {budget ? (
              <button
                type="button"
                title={contextTooltip}
                onClick={() => {
                  toggleCollapsed(false)
                  setShowContextDetails(true)
                }}
                className="inline-flex h-6 items-center gap-1.5 rounded-full border border-border/80 bg-card/75 px-2 text-[10.5px] transition-colors hover:border-border-accent hover:bg-card"
              >
                <ContextRing ratio={ratio} toneClass={ringTone} />
                <span className={`font-mono font-medium tabular-nums ${pctTone}`}>{pct}%</span>
              </button>
            ) : null}
          </div>
        </div>
      ) : (
        <>
          <section
            ref={topPaneRef}
            aria-label="会话状态面板"
            style={topPaneStyle}
            className={`flex shrink-0 flex-col bg-panel/25 ${
              hasTaskListItems ? 'overflow-hidden' : 'overflow-y-auto'
            } ${isExpandable ? '' : 'border-b border-border/75'}`}
          >
            {/* Layer 1: Compact Header */}
            <div
              className={`flex shrink-0 items-center justify-between gap-2 px-2.5 ${
                !activeGoalText && !showContextDetails && !hasTaskListItems ? 'py-2' : 'pt-2 pb-1.5'
              }`}
            >
              <div className="flex min-w-0 items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => toggleCollapsed(true)}
                  title="折叠为单行"
                  className="inline-flex min-w-0 items-center gap-1.5 rounded-md px-1 py-0.5 text-[11.5px] font-medium text-foreground/90 transition-colors hover:bg-muted/70"
                >
                  <ChevronDown size={13} className="shrink-0 text-muted-foreground" />
                  <span className={`size-1.5 shrink-0 rounded-full ${statusDotClass}`} />
                  <span className="truncate">状态面板</span>
                </button>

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

              <div className="flex shrink-0 items-center gap-1">
                <button
                  type="button"
                  title={contextTooltip}
                  aria-label="展开或收起上下文详情"
                  aria-expanded={showContextDetails}
                  onClick={() => setShowContextDetails((prev) => !prev)}
                  className={`inline-flex h-6 items-center gap-1.5 rounded-full border px-2 text-[10.5px] transition-colors ${
                    showContextDetails
                      ? 'border-border-accent bg-card text-foreground shadow-2xs'
                      : 'border-border/80 bg-card/65 hover:border-border-accent hover:bg-card'
                  }`}
                >
                  <ContextRing ratio={ratio} toneClass={ringTone} />
                  <span className="text-muted-foreground">上下文</span>
                  <span className={`font-mono font-medium tabular-nums ${pctTone}`}>
                    {budget ? `${pct}%` : '—'}
                  </span>
                </button>

                <button
                  type="button"
                  title="刷新状态与上下文"
                  aria-label="刷新状态与上下文"
                  onClick={() => {
                    void boardQuery.refetch()
                    void ctxQuery.refetch()
                  }}
                  className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted/70 hover:text-foreground"
                >
                  <RefreshCw
                    size={12}
                    strokeWidth={1.75}
                    className={boardQuery.isFetching || ctxQuery.isFetching ? 'animate-spin' : ''}
                  />
                </button>
              </div>
            </div>

            {/* Optional On-Demand Context Telemetry Card */}
            {showContextDetails ? (
              <div className="shrink-0 px-2.5 pb-2.5">
                {budget ? (
                  <div className="rounded-xl border border-border/80 bg-card/75 p-3 shadow-2xs">
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-[11px] font-medium text-foreground/85">上下文窗口</span>
                      <div className="flex items-center gap-1.5 font-mono text-[11px] tabular-nums">
                        <span className="text-foreground/90">
                          {fmtTokens(budget.totalTokens)}
                          <span className="text-muted-foreground">
                            {' '}
                            / {fmtTokens(budget.contextTokens)}
                          </span>
                        </span>
                        <span
                          className={`rounded px-1.5 py-px text-[10px] font-medium ${pctBadgeTone}`}
                        >
                          {pct}%
                        </span>
                      </div>
                    </div>

                    <div className="mt-2 h-[3px] w-full overflow-hidden rounded-full bg-muted">
                      <div
                        className={`h-full rounded-full transition-all duration-300 ${barTone}`}
                        style={{ width: `${Math.max(3, pct)}%` }}
                      />
                    </div>

                    <div className="mt-2.5 grid grid-cols-3 gap-1.5 border-t border-border/50 pt-2.5">
                      <div className="rounded-lg border border-border/45 bg-muted/50 px-2 py-1.5 dark:bg-muted/35">
                        <div className="text-[10px] text-muted-foreground">消息</div>
                        <div className="mt-0.5 font-mono text-[12px] font-medium text-foreground tabular-nums">
                          {ctxQuery.data?.messageCount ?? 0} 条
                        </div>
                      </div>
                      <div className="rounded-lg border border-border/45 bg-muted/50 px-2 py-1.5 dark:bg-muted/35">
                        <div className="text-[10px] text-muted-foreground">工具</div>
                        <div className="mt-0.5 font-mono text-[12px] font-medium text-foreground tabular-nums">
                          {ctxQuery.data?.toolNames.length ?? 0} 个
                        </div>
                      </div>
                      <div className="rounded-lg border border-border/45 bg-muted/50 px-2 py-1.5 dark:bg-muted/35">
                        <div className="text-[10px] text-muted-foreground">热记忆</div>
                        <div className="mt-0.5 font-mono text-[12px] font-medium text-foreground tabular-nums">
                          {budget.hotMemoryTokens > 0 ? fmtTokens(budget.hotMemoryTokens) : '—'}
                        </div>
                      </div>
                    </div>

                    {budget.prunedSavedTokens > 0 ? (
                      <div className="mt-2 flex items-center justify-between gap-2 rounded-lg bg-brand/10 px-2.5 py-1 text-[10.5px] text-brand-bright">
                        <span className="inline-flex items-center gap-1">
                          <Sparkles size={10.5} />
                          已净化节省
                        </span>
                        <span className="font-mono font-medium tabular-nums">
                          -{fmtTokens(budget.prunedSavedTokens)}
                        </span>
                      </div>
                    ) : null}
                  </div>
                ) : (
                  <p className="rounded-xl border border-border/80 bg-card/60 py-2.5 text-center text-[11px] text-muted-foreground">
                    正在采样上下文…
                  </p>
                )}
              </div>
            ) : null}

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
                          className="inline-flex items-center gap-0.5 rounded-md bg-status-online/12 px-1.5 py-0.5 text-[10.5px] font-medium text-status-online transition-colors hover:bg-status-online/20 disabled:opacity-45"
                        >
                          <Check size={10.5} strokeWidth={2.2} />
                          <span>完成</span>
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
                  {focus?.dag_node_id ? (
                    <p className="mt-1 font-mono text-[10px] text-status-running">
                      关联步骤 · {focus.dag_node_id}
                    </p>
                  ) : null}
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
                      {/* Active Task Plans */}
                      {showPlans && activeDags.length > 0 ? (
                        <div className="space-y-1">
                          <GroupDivider label="任务计划" />
                          {activeDags.map((dag) => {
                            const totalNodes = dag.nodes.length
                            const doneNodes = dag.nodes.filter(
                              (n) => n.status === 'completed',
                            ).length
                            const pctDone =
                              totalNodes > 0 ? Math.round((doneNodes / totalNodes) * 100) : 0
                            const isPlanOpen = Boolean(expandedPlanIds[dag.id])
                            return (
                              <div key={dag.id} className="space-y-1.5">
                                <button
                                  type="button"
                                  onClick={() =>
                                    setExpandedPlanIds((prev) => ({
                                      ...prev,
                                      [dag.id]: !prev[dag.id],
                                    }))
                                  }
                                  className="group flex w-full items-center justify-between gap-2 rounded-lg px-1.5 py-1 text-left transition-colors hover:bg-menu-hover/65"
                                >
                                  <span className="flex min-w-0 flex-1 items-center gap-2">
                                    <span className="size-1.5 shrink-0 rounded-full bg-status-running" />
                                    <span className="inline-flex size-4 shrink-0 items-center justify-center rounded-[5px] border border-status-running/55 text-status-running">
                                      {isPlanOpen ? (
                                        <ChevronDown size={10} />
                                      ) : (
                                        <Play size={8.5} />
                                      )}
                                    </span>
                                    <span className="truncate text-[12px] text-foreground/95">
                                      {dag.title}
                                    </span>
                                  </span>
                                  <span
                                    className={`shrink-0 text-[11.5px] font-semibold tabular-nums ${
                                      pctDone >= 100
                                        ? 'text-status-online'
                                        : 'text-rose-600 dark:text-rose-400'
                                    }`}
                                  >
                                    {pctDone}%
                                  </span>
                                </button>

                                {isPlanOpen ? (
                                  <div className="pl-2">
                                    <DagGraphCard
                                      dag={dag}
                                      compact
                                      onInspectWindow={onInspectWindow}
                                    />
                                  </div>
                                ) : null}
                              </div>
                            )
                          })}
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
                                  className="hidden rounded-md bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 transition-colors hover:bg-amber-500/25 group-hover:inline-flex dark:text-amber-300"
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
                                  className="hidden items-center justify-center rounded-md p-0.5 text-muted-foreground transition-colors hover:bg-destructive/15 hover:text-destructive group-hover:inline-flex"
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

                      {/* Completed / Archived Plans */}
                      {activeTab === 'all' && archivedDags.length > 0 ? (
                        <div className="space-y-1.5 pt-0.5">
                          <button
                            type="button"
                            onClick={() => setShowArchived((v) => !v)}
                            className="inline-flex items-center gap-1 text-[11px] text-muted-foreground transition-colors hover:text-foreground"
                          >
                            {showArchived ? (
                              <ChevronDown size={11.5} />
                            ) : (
                              <ChevronRight size={11.5} />
                            )}
                            <span>
                              {showArchived
                                ? '收起已完成计划'
                                : `展开已完成计划 (${archivedDags.length})`}
                            </span>
                          </button>

                          {showArchived ? (
                            <div className="space-y-2">
                              {archivedDags.map((dag) => (
                                <DagGraphCard
                                  key={dag.id}
                                  dag={dag}
                                  compact
                                  onInspectWindow={onInspectWindow}
                                />
                              ))}
                            </div>
                          ) : null}
                        </div>
                      ) : null}
                    </>
                  )}
                </div>
              </div>
            ) : null}
          </section>

          {/* Draggable Horizontal Splitter when upper task list or context drawer is expandable */}
          {isExpandable ? (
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
        </>
      )}

      {/* Lower Pane: Execution Trajectory */}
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
    </div>
  )
}

function ContextRing({ ratio, toneClass }: { ratio: number; toneClass: string }) {
  const clamped = Math.max(0, Math.min(1, ratio))
  const radius = 5.5
  const circumference = 2 * Math.PI * radius
  const dashOffset = circumference * (1 - (clamped > 0 ? Math.max(0.04, clamped) : 0))

  return (
    <svg viewBox="0 0 16 16" className="size-3.5 shrink-0 -rotate-90" aria-hidden>
      <circle
        cx="8"
        cy="8"
        r={radius}
        fill="none"
        stroke="currentColor"
        strokeWidth="1.8"
        className="text-muted-foreground/25"
      />
      <circle
        cx="8"
        cy="8"
        r={radius}
        fill="none"
        stroke="currentColor"
        strokeWidth="1.8"
        strokeDasharray={circumference}
        strokeDashoffset={dashOffset}
        strokeLinecap="round"
        className={`transition-all duration-300 ${toneClass}`}
      />
    </svg>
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
