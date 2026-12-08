import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  Activity,
  AlertTriangle,
  ArrowUpRight,
  Bot,
  ChevronDown,
  ChevronRight,
  CircleCheck,
  CircleDot,
  Clock,
  Cpu,
  ExternalLink,
  FolderKanban,
  GitBranch,
  Layers,
  LayoutGrid,
  Link2,
  Network,
  PanelLeftClose,
  Pause,
  Pencil,
  Play,
  Plus,
  Radio,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Square,
  Terminal,
  TicketPlus,
  X,
  Zap,
} from 'lucide-react'
import { useEffect, useState, type ReactNode } from 'react'

import {
  fetchIssueRuntime,
  fetchSessionTraces,
  fileWorkIssue,
  pulseAutonomy,
  relateWorkIssue,
  reviseWorkIssue,
  setRuntimeDrain,
  stopChat,
  type HubAutonomyStatusResponse,
  type IssueRuntimeSummary,
  type RuntimeLiveRun,
  type RuntimeOverview,
  type RuntimeProjectSummary,
  type WorkIssue,
  type WorkIssueAction,
  type WorkIssueEvent,
} from '@/api'
import { Face } from '@/face'
import type { KanbanMode } from '@/lib/route-search'
import {
  STATUS,
  UNBOUND,
  active,
  canonicalProjectSlug,
  classifyFlowColumn,
  computeSystemHealth,
  formatDurationMs,
  formatRelativeAge,
  isProductReviewerHandler,
  kindGroup,
  kindText,
  laneLabel,
  projectMonogram,
  projectName,
  sourceLabel,
  statusText,
  type FlowColumn,
} from '@/lib/work-issues'
import { DETAIL_LIMIT, RichBody, RichText, looksRich, toEditorHtml } from '@/rich-text'

function whenShort(value: string) {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return ''
  return date.toLocaleString('zh-CN', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' })
}

function stripMarkup(raw: string) {
  return raw
    .replace(/<[^>]+>/g, ' ')
    .replace(/[#>*`[\]]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
}

function eventDescription(event: WorkIssueEvent) {
  const who = sourceLabel(event.actor)
  if (event.verb === 'filed' || event.verb === 'opened') return `${who} 记下`
  if (event.verb === 'duplicate' || event.verb === 'duplicated') {
    return `${who} 标成与 #${event.relatedId ?? ''} 重复`
  }
  if (event.verb === 'blocked') return `${who} 标成被 #${event.relatedId ?? ''} 挡住`
  if (event.verb === 'unblocked') return `${who} 解开挡住`
  if (event.verb === 'done') return `${who} 收口了这一条`
  if (event.verb === 'reopened') return `${who} 重新打开`
  if (event.verb === 'commented') return `${who} 追加了备注`
  if (event.verb === 'status' || STATUS[event.verb]) {
    return `${who} 将状态从「${statusText(event.fromStatus)}」改为「${statusText(event.toStatus)}」`
  }
  if (event.verb === 'revised') return `${who} 更新了流转信息`
  return `${who} ${event.verb}`
}

function PulsingDots({ className = '' }: { className?: string }) {
  return (
    <span className={`inline-flex items-center gap-0.5 ${className}`} aria-hidden="true">
      <span className="size-1.5 animate-pulse rounded-full bg-current [animation-delay:0ms]" />
      <span className="size-1.5 animate-pulse rounded-full bg-current [animation-delay:180ms]" />
      <span className="size-1.5 animate-pulse rounded-full bg-current [animation-delay:360ms]" />
    </span>
  )
}

function LaneBadge({ lane }: { lane?: string | null }) {
  const tone =
    lane === 'android'
      ? 'bg-emerald-500/10 text-emerald-700 dark:text-emerald-300 border-emerald-500/20'
      : lane === 'web'
        ? 'bg-sky-500/10 text-sky-700 dark:text-sky-300 border-sky-500/20'
        : lane === 'desktop'
          ? 'bg-violet-500/10 text-violet-700 dark:text-violet-300 border-violet-500/20'
          : lane === 'server'
            ? 'bg-amber-500/10 text-amber-700 dark:text-amber-300 border-amber-500/20'
            : lane === 'plugins'
              ? 'bg-pink-500/10 text-pink-700 dark:text-pink-300 border-pink-500/20'
              : 'bg-muted text-muted-foreground border-border'
  return (
    <span className={`inline-flex h-5 shrink-0 items-center rounded border px-1.5 text-[10.5px] font-normal ${tone}`}>
      {laneLabel(lane)}
    </span>
  )
}

function KindPill({ kind }: { kind: string }) {
  const group = kindGroup(kind)
  const dot =
    group === 'problem'
      ? 'bg-destructive'
      : group === 'optimization'
        ? 'bg-status-running'
        : 'bg-brand'
  return (
    <span className="inline-flex h-5 shrink-0 items-center gap-1 rounded border border-border bg-background px-1.5 text-[10.5px] text-muted-foreground">
      <span className={`size-1.5 rounded-full ${dot}`} aria-hidden="true" />
      {kindText(kind)}
    </span>
  )
}

function StatusPill({ status, inReview }: { status: string; inReview?: boolean }) {
  const dot =
    status === 'review'
      ? 'bg-violet-500'
      : status === 'handling'
        ? inReview
          ? 'bg-violet-500'
          : 'bg-status-warning'
        : status === 'open'
          ? 'bg-status-running'
          : status === 'backlog'
            ? 'bg-muted-foreground/70'
            : status === 'done' || status === 'fixed'
              ? 'bg-status-online'
              : status === 'blocked'
                ? 'bg-destructive'
                : 'bg-muted-foreground'
  const label = status === 'handling' && inReview ? '待验收' : statusText(status)
  return (
    <span className="inline-flex h-6 items-center gap-1.5 rounded-md border border-border bg-muted/60 px-2 text-xs text-foreground">
      <span className={`size-1.5 rounded-full ${dot}`} aria-hidden="true" />
      {label}
    </span>
  )
}

function liveRunKindMeta(kind: string): { label: string; className: string } {
  if (kind === 'plan') {
    return {
      label: '计划推演',
      className: 'border-violet-500/30 bg-violet-500/10 text-violet-700 dark:text-violet-300',
    }
  }
  if (kind === 'triad') {
    return {
      label: 'Triad 进化',
      className: 'border-amber-500/30 bg-amber-500/10 text-amber-700 dark:text-amber-300',
    }
  }
  if (kind === 'group') {
    return {
      label: '群协作',
      className: 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300',
    }
  }
  return {
    label: '实时会话',
    className: 'border-sky-500/30 bg-sky-500/10 text-sky-700 dark:text-sky-300',
  }
}

export function ProjectSwitcherRail({
  projects,
  selectedProject,
  hasUnbound,
  totalOpenIssues,
  totalActiveRuns,
  onSelectProject,
  onManageProjects,
  onCollapse,
}: {
  projects: RuntimeProjectSummary[]
  selectedProject: string
  hasUnbound: boolean
  totalOpenIssues: number
  totalActiveRuns: number
  onSelectProject: (slug: string) => void
  onManageProjects: () => void
  onCollapse?: () => void
}) {
  const orderedProjects = [...projects].sort((a, b) => {
    if (b.active_run_count !== a.active_run_count) return b.active_run_count - a.active_run_count
    if (b.open_issue_count !== a.open_issue_count) return b.open_issue_count - a.open_issue_count
    if (b.open_task_count !== a.open_task_count) return b.open_task_count - a.open_task_count
    return (a.name || a.slug).localeCompare(b.name || b.slug, 'zh-CN')
  })
  return (
    <nav
      aria-label="项目切换栏"
      className="hidden w-48 shrink-0 flex-col border-e border-border bg-panel/45 lg:flex xl:w-52"
    >
      <div className="flex h-9 shrink-0 items-center justify-between border-b border-border px-3">
        <span className="text-[11px] font-medium tracking-wide text-muted-foreground">项目视角</span>
        <div className="flex items-center gap-1">
          <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] tabular-nums text-muted-foreground">
            {projects.length}
          </span>
          {onCollapse ? (
            <button
              type="button"
              onClick={onCollapse}
              title="收起项目栏"
              aria-label="收起项目栏"
              className="inline-flex size-5 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              <PanelLeftClose size={12} />
            </button>
          ) : null}
        </div>
      </div>

      <div className="min-h-0 flex-1 space-y-0.5 overflow-y-auto p-2">
        <button
          type="button"
          aria-pressed={selectedProject === ''}
          onClick={() => onSelectProject('')}
          className={`flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-xs transition-colors ${
            selectedProject === ''
              ? 'bg-card font-medium text-foreground shadow-2xs ring-1 ring-border'
              : 'text-muted-foreground hover:bg-muted/70 hover:text-foreground'
          }`}
        >
          <span
            className={`inline-flex size-6 shrink-0 items-center justify-center rounded-md border text-[11px] ${
              selectedProject === ''
                ? 'border-brand/40 bg-brand/10 text-brand'
                : 'border-border bg-background text-muted-foreground'
            }`}
          >
            <LayoutGrid size={12} />
          </span>
          <span className="min-w-0 flex-1 truncate">全部项目</span>
          {totalActiveRuns > 0 ? (
            <span className="inline-flex shrink-0 items-center gap-1 rounded-full bg-status-online/15 px-1.5 py-0.5 text-[10px] font-medium tabular-nums text-status-online">
              <span className="size-1.5 animate-pulse rounded-full bg-status-online" />
              {totalActiveRuns}
            </span>
          ) : totalOpenIssues > 0 ? (
            <span className="shrink-0 text-[10.5px] tabular-nums text-muted-foreground">
              {totalOpenIssues}
            </span>
          ) : null}
        </button>

        {projects.length > 0 ? (
          <div className="my-1.5 border-t border-border/70" />
        ) : null}

        {orderedProjects.map((p) => {
          const isSelected = selectedProject !== '' && canonicalProjectSlug(selectedProject) === canonicalProjectSlug(p.slug)
          const isLive = p.active_run_count > 0
          const count = p.open_issue_count > 0 ? p.open_issue_count : p.open_task_count
          return (
            <button
              key={p.slug}
              type="button"
              aria-pressed={isSelected}
              title={[
                p.name,
                p.workspace_dir ? `工作区: ${p.workspace_dir}` : '',
                p.owner_agent_id ? `工程负责: ${p.owner_agent_id}` : '',
                p.reviewer_agent_id ? `验收负责: ${p.reviewer_agent_id}` : '',
                `活跃运行 ${p.active_run_count} · 工单 ${p.open_issue_count} · 规划任务 ${p.open_task_count}`,
              ]
                .filter(Boolean)
                .join('\n')}
              onClick={() => onSelectProject(p.slug)}
              className={`group flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-xs transition-colors ${
                isSelected
                  ? 'bg-card font-medium text-foreground shadow-2xs ring-1 ring-border'
                  : 'text-muted-foreground hover:bg-muted/70 hover:text-foreground'
              }`}
            >
              <span
                className={`relative inline-flex size-6 shrink-0 items-center justify-center rounded-md border font-mono text-[10px] font-semibold ${
                  isSelected
                    ? 'border-brand/45 bg-brand/12 text-brand'
                    : isLive
                      ? 'border-status-online/45 bg-status-online/10 text-status-online'
                      : 'border-border bg-background text-muted-foreground group-hover:text-foreground'
                }`}
              >
                {projectMonogram(p.name || p.slug)}
                {isLive ? (
                  <span
                    className="absolute -end-0.5 -top-0.5 size-2 rounded-full bg-status-online ring-2 ring-panel"
                    aria-hidden="true"
                  />
                ) : null}
              </span>
              <span className="min-w-0 flex-1 truncate">{p.name || p.slug}</span>
              {isLive ? (
                <span className="inline-flex shrink-0 items-center gap-0.5 rounded-full bg-status-online/12 px-1.5 py-0.5 text-[10px] font-medium tabular-nums text-status-online">
                  {p.active_run_count}
                </span>
              ) : count > 0 ? (
                <span className="shrink-0 text-[10.5px] tabular-nums text-muted-foreground/85">
                  {count}
                </span>
              ) : null}
            </button>
          )
        })}

        {hasUnbound ? (
          <button
            type="button"
            aria-pressed={selectedProject === UNBOUND}
            onClick={() => onSelectProject(UNBOUND)}
            className={`flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-xs transition-colors ${
              selectedProject === UNBOUND
                ? 'bg-card font-medium text-foreground shadow-2xs ring-1 ring-border'
                : 'text-muted-foreground hover:bg-muted/70 hover:text-foreground'
            }`}
          >
            <span className="inline-flex size-6 shrink-0 items-center justify-center rounded-md border border-dashed border-border bg-background text-[10px] text-muted-foreground">
              ?
            </span>
            <span className="min-w-0 flex-1 truncate">未归属项目</span>
          </button>
        ) : null}
      </div>

      <div className="shrink-0 border-t border-border p-2">
        <button
          type="button"
          onClick={onManageProjects}
          className="flex w-full items-center justify-between rounded-md px-2 py-1.5 text-[11.5px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
        >
          <span className="inline-flex items-center gap-1.5">
            <FolderKanban size={12} />
            项目管理与规划
          </span>
          <ArrowUpRight size={11} />
        </button>
      </div>
    </nav>
  )
}

export function MobileProjectStrip({
  projects,
  selectedProject,
  totalActiveRuns,
  onSelectProject,
}: {
  projects: RuntimeProjectSummary[]
  selectedProject: string
  totalActiveRuns: number
  onSelectProject: (slug: string) => void
}) {
  if (projects.length === 0) return null
  return (
    <div
      aria-label="快捷切换项目"
      className="flex items-center gap-1.5 overflow-x-auto border-b border-border bg-panel/40 px-3 py-1.5 lg:hidden"
    >
      <button
        type="button"
        aria-pressed={selectedProject === ''}
        onClick={() => onSelectProject('')}
        className={`inline-flex h-6 shrink-0 items-center gap-1 rounded-full border px-2.5 text-[11.5px] transition-colors ${
          selectedProject === ''
            ? 'border-brand/40 bg-brand/10 font-medium text-brand'
            : 'border-border bg-background text-muted-foreground'
        }`}
      >
        <span>全部</span>
        {totalActiveRuns > 0 ? (
          <span className="size-1.5 animate-pulse rounded-full bg-status-online" />
        ) : null}
      </button>
      {projects.map((p) => {
        const isSelected = selectedProject !== '' && canonicalProjectSlug(selectedProject) === canonicalProjectSlug(p.slug)
        return (
          <button
            key={p.slug}
            type="button"
            aria-pressed={isSelected}
            onClick={() => onSelectProject(p.slug)}
            className={`inline-flex h-6 shrink-0 items-center gap-1 rounded-full border px-2.5 text-[11.5px] transition-colors ${
              isSelected
                ? 'border-brand/40 bg-brand/10 font-medium text-brand'
                : 'border-border bg-background text-muted-foreground'
            }`}
          >
            {p.active_run_count > 0 ? (
              <span className="size-1.5 animate-pulse rounded-full bg-status-online" />
            ) : null}
            <span className="max-w-[7.5rem] truncate">{p.name || p.slug}</span>
          </button>
        )
      })}
    </div>
  )
}

export function GlobalRuntimeStrip({
  overview,
  hubAutonomy,
  loading,
  onOpenObservability,
  onRefresh,
}: {
  overview: RuntimeOverview | null | undefined
  hubAutonomy?: HubAutonomyStatusResponse | null
  loading: boolean
  onOpenObservability: () => void
  onRefresh: () => void
}) {
  const queryClient = useQueryClient()
  const [feedback, setFeedback] = useState('')
  const health = computeSystemHealth(overview)

  const pulse = useMutation({
    mutationFn: (forcePlan: boolean) => pulseAutonomy(forcePlan),
    onSuccess: async (res, forcePlan) => {
      const dispatched = res.outcome?.dispatched_issue_ids?.length ?? 0
      const resumed = res.outcome?.resumed_issue_ids?.length ?? 0
      const planned = res.outcome?.plan_deduction_triggered?.length ?? 0
      if (forcePlan && planned > 0) {
        setFeedback('已触发新一轮计划推演')
      } else if (dispatched + resumed > 0) {
        setFeedback(`已唤醒 ${dispatched + resumed} 条任务`)
      } else {
        setFeedback('已扫描队列，当前无需新增唤醒')
      }
      await queryClient.invalidateQueries({ queryKey: ['runtime-overview'] })
      await queryClient.invalidateQueries({ queryKey: ['work-issues'] })
    },
    onError: (err) => {
      setFeedback(err instanceof Error ? err.message : '唤醒失败')
    },
  })

  const toggleDrain = useMutation({
    mutationFn: (nextDraining: boolean) => setRuntimeDrain(nextDraining),
    onSuccess: async (_, nextDraining) => {
      setFeedback(nextDraining ? '已开启排空模式，暂停新任务唤醒' : '已解除排空，恢复自动调度')
      await queryClient.invalidateQueries({ queryKey: ['runtime-overview'] })
    },
    onError: (err) => {
      setFeedback(err instanceof Error ? err.message : '切换排空失败')
    },
  })

  useEffect(() => {
    if (!feedback) return
    const timer = window.setTimeout(() => setFeedback(''), 4000)
    return () => window.clearTimeout(timer)
  }, [feedback])

  const healthTone =
    health.level === 'running'
      ? 'border-status-online/30 bg-status-online/10 text-status-online'
      : health.level === 'draining'
        ? 'border-status-warning/35 bg-status-warning/10 text-status-warning'
        : health.level === 'stalled' || health.level === 'degraded'
          ? 'border-destructive/35 bg-destructive/10 text-destructive'
          : 'border-border bg-muted/60 text-muted-foreground'

  const dotColor =
    health.level === 'running'
      ? 'bg-status-online animate-pulse'
      : health.level === 'draining'
        ? 'bg-status-warning animate-pulse'
        : health.level === 'stalled' || health.level === 'degraded'
          ? 'bg-destructive animate-pulse'
          : 'bg-muted-foreground'

  const degradedModels = overview?.llm_health.models.filter((m) => m.degraded) ?? []
  const primaryModel = overview?.llm_health.models.find((m) => !m.degraded && m.total_1h > 0)
  const draining = overview?.runtime.draining ?? false
  const freezeActive = Boolean(hubAutonomy?.sensor.feature_freeze_active)
  const freezeReasons = hubAutonomy?.sensor.feature_freeze_reasons ?? []
  const topDirty = hubAutonomy?.sensor.dirty_repo_debts?.[0]

  return (
    <div
      className="flex flex-wrap items-center gap-x-2.5 gap-y-1.5 border-b border-border bg-panel/60 px-3 py-1.5 text-xs md:px-5"
      aria-label="全局运行状态栏"
    >
      <button
        type="button"
        onClick={onOpenObservability}
        title={health.detail}
        className={`inline-flex h-6 items-center gap-1.5 rounded-full border px-2.5 text-[11.5px] font-medium transition-opacity hover:opacity-85 ${healthTone}`}
      >
        <span className={`size-1.5 rounded-full ${dotColor}`} aria-hidden="true" />
        <span>{health.label}</span>
      </button>

      {freezeActive ? (
        <button
          type="button"
          onClick={onOpenObservability}
          title={freezeReasons.join('\n') || '检测到代码脏树或紧急故障超阈，已触发新特性冻结门禁'}
          className="inline-flex h-6 items-center gap-1 rounded-full border border-status-warning/40 bg-status-warning/15 px-2.5 text-[11px] font-medium text-status-warning transition-opacity hover:opacity-85"
        >
          <ShieldAlert size={11} />
          <span>
            {topDirty
              ? `冻结门禁 · ${topDirty.repo} ${topDirty.dirty_files} 脏文件`
              : '冻结门禁 · 修债优先'}
          </span>
        </button>
      ) : null}

      {overview ? (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[11.5px] text-muted-foreground">
          <span className="inline-flex items-center gap-1 tabular-nums">
            <Activity size={12} className="text-status-running" />
            <span>
              运行泳道 <strong className="font-medium text-foreground">{overview.autonomy.active_lanes.length}</strong>/
              {overview.autonomy.max_parallel_engineering}
            </span>
          </span>
          <span className="inline-flex items-center gap-1 tabular-nums">
            <Cpu size={12} className="text-muted-foreground" />
            <span>
              活跃回合 <strong className="font-medium text-foreground">{overview.runtime.active_turns}</strong>
            </span>
          </span>
          <span className="hidden items-center gap-1 tabular-nums sm:inline-flex">
            <Sparkles size={12} className="text-brand" />
            <span>
              Triad 24h 晋升 <strong className="font-medium text-foreground">{overview.triad.last_24h.promoted}</strong>
            </span>
          </span>
          {primaryModel ? (
            <button
              type="button"
              onClick={onOpenObservability}
              className="hidden items-center gap-1 rounded border border-border bg-background px-1.5 py-0.5 text-[11px] text-foreground transition-colors hover:border-border-accent lg:inline-flex"
            >
              <span className="size-1.5 rounded-full bg-status-online" />
              <span>{primaryModel.model_id}</span>
              <span className="tabular-nums text-muted-foreground">
                {primaryModel.total_1h > 0
                  ? `${Math.round((primaryModel.ok_1h / primaryModel.total_1h) * 100)}%`
                  : 'ok'}
              </span>
            </button>
          ) : null}
          {degradedModels.map((m) => (
            <button
              key={m.model_id}
              type="button"
              onClick={onOpenObservability}
              title={m.last_error ?? '模型调用失败'}
              className="inline-flex items-center gap-1 rounded border border-destructive/35 bg-destructive/10 px-1.5 py-0.5 text-[11px] text-destructive transition-opacity hover:opacity-85"
            >
              <AlertTriangle size={11} />
              <span>{m.model_id} 报错</span>
            </button>
          ))}
        </div>
      ) : (
        <span className="text-[11.5px] text-muted-foreground">{loading ? '正在同步运行态…' : '未连接到运行观测接口'}</span>
      )}

      {feedback ? (
        <span className="rounded bg-brand/10 px-2 py-0.5 text-[11px] text-brand">{feedback}</span>
      ) : null}

      <div className="ms-auto flex items-center gap-1.5">
        <button
          type="button"
          disabled={pulse.isPending || draining}
          onClick={() => pulse.mutate(false)}
          title={draining ? '排空模式下无法唤醒调度' : '立即触发一轮自治并发调度，拉起空闲泳道或停滞任务'}
          className="inline-flex h-6 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11.5px] text-foreground transition-colors hover:bg-muted disabled:opacity-45"
        >
          <Zap size={11} className="text-status-warning" />
          <span>{pulse.isPending ? '调度中…' : '唤醒调度'}</span>
        </button>
        <button
          type="button"
          disabled={pulse.isPending || draining}
          onClick={() => pulse.mutate(true)}
          title="唤醒体验官复盘 PLAN.md 并推演下一波并行任务"
          className="hidden h-6 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11.5px] text-foreground transition-colors hover:bg-muted disabled:opacity-45 sm:inline-flex"
        >
          <Sparkles size={11} className="text-brand" />
          <span>推演计划</span>
        </button>
        <button
          type="button"
          disabled={toggleDrain.isPending}
          onClick={() => toggleDrain.mutate(!draining)}
          title={draining ? '恢复自动调度' : '进入排空模式（等待当前会话完成，暂停新任务派发）'}
          className={`hidden h-6 items-center gap-1 rounded-md border px-2 text-[11.5px] transition-colors disabled:opacity-45 md:inline-flex ${
            draining
              ? 'border-status-warning/40 bg-status-warning/15 text-status-warning hover:bg-status-warning/20'
              : 'border-border bg-background text-muted-foreground hover:bg-muted hover:text-foreground'
          }`}
        >
          {draining ? <Play size={10} /> : <Pause size={10} />}
          <span>{draining ? '恢复调度' : '排空'}</span>
        </button>
        <button
          type="button"
          aria-label="刷新运行状态"
          onClick={onRefresh}
          className="inline-flex size-6 items-center justify-center rounded-md border border-border bg-background text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
        >
          <RefreshCw size={11} />
        </button>
      </div>
    </div>
  )
}

const FLOW_COLUMNS: {
  id: FlowColumn
  label: string
  dotClass: string
  emptyText: string
}[] = [
  { id: 'todo', label: '待分派', dotClass: 'bg-status-running', emptyText: '队列已清空' },
  { id: 'in_progress', label: '执行中', dotClass: 'bg-status-warning', emptyText: '暂无执行中工单或会话' },
  { id: 'in_review', label: '待验收', dotClass: 'bg-violet-500', emptyText: '无待验收任务' },
  { id: 'done', label: '已收口', dotClass: 'bg-status-online', emptyText: '暂无已收口记录' },
]

export function IssueFlowBoard({
  items,
  liveRuns = [],
  issueRuntimeMap,
  selectedId,
  selectedLiveRunId = '',
  showProjectBadge = true,
  onSelect,
  onSelectLiveRun,
  onCreate,
  onJumpSession,
}: {
  items: WorkIssue[]
  liveRuns?: RuntimeLiveRun[]
  issueRuntimeMap: Record<string, IssueRuntimeSummary>
  selectedId: number
  selectedLiveRunId?: string
  showProjectBadge?: boolean
  onSelect: (id: number) => void
  onSelectLiveRun?: (run: RuntimeLiveRun) => void
  onCreate: () => void
  onJumpSession: (agentId: string, sessionId: string) => void
}) {
  const grouped: Record<FlowColumn, WorkIssue[]> = {
    todo: [],
    in_progress: [],
    in_review: [],
    done: [],
  }

  for (const item of items) {
    const rt = issueRuntimeMap[String(item.id)]
    grouped[classifyFlowColumn(item, rt)].push(item)
  }

  // Sort active running cards to the top inside each column, then by newest updated_at.
  for (const col of ['todo', 'in_progress', 'in_review', 'done'] as FlowColumn[]) {
    grouped[col].sort((a, b) => {
      const aActive = issueRuntimeMap[String(a.id)]?.active ? 1 : 0
      const bActive = issueRuntimeMap[String(b.id)]?.active ? 1 : 0
      if (aActive !== bActive) return bActive - aActive
      return b.updatedAt.localeCompare(a.updatedAt) || b.id - a.id
    })
  }

  return (
    <div
      className="flex min-h-0 flex-1 overflow-x-auto bg-panel/35"
      aria-label="任务流转看板"
    >
      <div className="grid min-h-full min-w-[920px] flex-1 grid-cols-4 divide-x divide-border">
        {FLOW_COLUMNS.map((col) => {
          const colItems = grouped[col.id]
          const colLiveRuns = col.id === 'in_progress' ? liveRuns : []
          const totalColCount = colItems.length + colLiveRuns.length
          const runningCount =
            colItems.filter((it) => issueRuntimeMap[String(it.id)]?.active).length + colLiveRuns.length
          return (
            <section
              key={col.id}
              aria-label={col.label}
              className="flex min-h-0 min-w-0 flex-col"
            >
              <header className="sticky top-0 z-10 flex h-9 shrink-0 items-center gap-2 border-b border-border bg-panel/95 px-3 backdrop-blur-xs">
                <span className={`size-2 shrink-0 rounded-full ${col.dotClass}`} aria-hidden="true" />
                <span className="text-xs font-medium text-foreground">{col.label}</span>
                <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] tabular-nums text-muted-foreground">
                  {totalColCount}
                </span>
                {runningCount > 0 ? (
                  <span className="inline-flex items-center gap-1 rounded-full bg-status-online/12 px-1.5 py-0.5 text-[10px] font-medium text-status-online">
                    <PulsingDots />
                    {runningCount}
                  </span>
                ) : null}
                {col.id === 'todo' ? (
                  <button
                    type="button"
                    aria-label="新增待分派工单"
                    onClick={onCreate}
                    className="ms-auto inline-flex size-5 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  >
                    <Plus size={13} />
                  </button>
                ) : null}
              </header>

              <div className="min-h-0 flex-1 space-y-2 overflow-y-auto p-2.5">
                {colLiveRuns.map((run) => {
                  const meta = liveRunKindMeta(run.kind)
                  const isSelectedRun = selectedLiveRunId === run.id
                  return (
                    <article
                      key={run.id}
                      role="button"
                      tabIndex={0}
                      onClick={() => onSelectLiveRun?.(run)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' || e.key === ' ') {
                          e.preventDefault()
                          onSelectLiveRun?.(run)
                        }
                      }}
                      className={`group cursor-pointer rounded-lg border bg-card p-3 transition-all ${
                        isSelectedRun
                          ? 'border-brand/70 ring-1 ring-brand/40 shadow-xs'
                          : 'border-status-online/40 bg-status-online/[0.03] hover:border-status-online/75'
                      }`}
                    >
                      <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
                        <span className={`inline-flex h-5 items-center gap-1 rounded border px-1.5 text-[10.5px] font-medium ${meta.className}`}>
                          <Radio size={10} className="animate-pulse" />
                          {meta.label}
                        </span>
                        {showProjectBadge && run.project_name ? (
                          <span className="inline-flex h-5 max-w-[9rem] items-center truncate rounded border border-border bg-muted/70 px-1.5 text-[10.5px] text-foreground/85">
                            {run.project_name}
                          </span>
                        ) : null}
                      </div>

                      <h3 className="mt-1.5 line-clamp-2 text-[13px] leading-snug font-medium text-foreground">
                        {run.title}
                      </h3>

                      <div className="mt-2 flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
                        <span className="inline-flex min-w-0 items-center gap-1.5">
                          <Face name={run.agent_name} seed={run.agent_id} className="size-4.5 text-[9px]" />
                          <span className="truncate text-foreground/85">{run.agent_name}</span>
                        </span>
                        <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
                          {run.model}
                        </span>
                      </div>

                      <div className="mt-2 flex items-center justify-between gap-2 rounded-md border border-status-online/30 bg-status-online/10 px-2 py-1 text-[11px]">
                        <div className="flex min-w-0 items-center gap-1.5">
                          <PulsingDots className="text-status-online" />
                          <span className="truncate font-medium text-foreground">
                            {run.last_tool || run.triad_phase || '实时运行中'}
                          </span>
                        </div>
                        <span className="shrink-0 tabular-nums text-[10.5px] text-status-online">
                          {formatRelativeAge(run.last_trace_at || run.updated_at)}
                        </span>
                      </div>
                    </article>
                  )
                })}

                {totalColCount === 0 ? (
                  <p className="rounded-lg border border-dashed border-border/80 px-3 py-6 text-center text-xs text-muted-foreground">
                    {col.emptyText}
                  </p>
                ) : (
                  colItems.map((item) => {
                    const rt = issueRuntimeMap[String(item.id)]
                    const isSelected = item.id === selectedId
                    const isRunning = Boolean(rt?.active)
                    const isStalled = (item.status === 'handling' || item.status === 'review') && !isRunning
                    const isBlocked = item.status === 'blocked'
                    const preview = stripMarkup(item.note || item.detail)
                    const handlerName = rt?.agent_name || (item.handler ? sourceLabel(item.handler) : '')

                    return (
                      <article
                        key={item.id}
                        onClick={() => onSelect(item.id)}
                        role="button"
                        tabIndex={0}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter' || e.key === ' ') {
                            e.preventDefault()
                            onSelect(item.id)
                          }
                        }}
                        className={`group cursor-pointer rounded-lg border bg-card p-3 transition-all ${
                          isSelected
                            ? 'border-brand/70 ring-1 ring-brand/40 shadow-xs'
                            : isRunning
                              ? 'border-status-running/40 hover:border-status-running/70'
                              : 'border-border hover:border-border-accent'
                        }`}
                      >
                        {/* Top metadata row: #ID + Lane + Kind + Backlog/Rejects/Blocked */}
                        <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
                          <span className="font-mono text-[11px] font-medium tabular-nums text-muted-foreground">
                            #{item.id}
                          </span>
                          {item.status === 'backlog' ? (
                            <span className="inline-flex h-5 items-center rounded border border-border bg-muted px-1.5 text-[10px] text-muted-foreground">
                              规划池
                            </span>
                          ) : null}
                          <LaneBadge lane={rt?.lane} />
                          <KindPill kind={item.kind} />
                          {rt && rt.reject_count > 0 ? (
                            <span className="inline-flex h-5 items-center rounded border border-status-warning/35 bg-status-warning/10 px-1.5 text-[10px] text-status-warning">
                              打回×{rt.reject_count}
                            </span>
                          ) : null}
                          {isBlocked ? (
                            <span className="inline-flex h-5 items-center rounded border border-destructive/30 bg-destructive/10 px-1.5 text-[10px] text-destructive">
                              被挡住
                            </span>
                          ) : item.status === 'duplicate' ? (
                            <span className="inline-flex h-5 items-center rounded border border-border bg-muted px-1.5 text-[10px] text-muted-foreground">
                              重复
                            </span>
                          ) : null}
                        </div>

                        {/* Title */}
                        <h3 className="mt-1.5 line-clamp-2 text-[13px] leading-snug font-medium text-foreground">
                          {item.title}
                        </h3>

                        {/* 2-line preview */}
                        {preview ? (
                          <p className="mt-1 line-clamp-2 text-[11.5px] leading-4 text-muted-foreground">
                            {preview}
                          </p>
                        ) : null}

                        {/* Bottom footer: project + handler avatar + relative time */}
                        <div className="mt-2.5 flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
                          <div className="flex min-w-0 items-center gap-1.5">
                            {showProjectBadge && item.project ? (
                              <span className="truncate rounded bg-muted/80 px-1.5 py-0.5 text-[10.5px] text-foreground/80">
                                {projectName(item.project)}
                              </span>
                            ) : null}
                            <span className="shrink-0 tabular-nums">
                              {formatRelativeAge(rt?.last_activity_at || item.updatedAt)}
                            </span>
                          </div>
                          {handlerName ? (
                            <span className="inline-flex min-w-0 items-center gap-1.5" title={handlerName}>
                              <Face name={handlerName} seed={item.handler || handlerName} className="size-4.5 text-[9px]" />
                              <span className="max-w-[6.5rem] truncate text-[11px] text-foreground/80">
                                {handlerName}
                              </span>
                            </span>
                          ) : (
                            <span className="text-[10.5px] text-muted-foreground/70">未分派</span>
                          )}
                        </div>

                        {/* Vibe Kanban Signature Embedded Live Execution Sub-Card */}
                        {isRunning ? (
                          <div
                            onClick={(e) => {
                              if (rt?.session_id && (rt.session_agent_id || item.handler)) {
                                e.stopPropagation()
                                onJumpSession(rt.session_agent_id || item.handler, rt.session_id)
                              }
                            }}
                            className="mt-2.5 flex items-center justify-between gap-2 rounded-md border border-status-online/30 bg-status-online/8 px-2 py-1.5 text-[11px] transition-colors hover:bg-status-online/14"
                          >
                            <div className="flex min-w-0 items-center gap-1.5">
                              <PulsingDots className="text-status-online" />
                              <span className="truncate font-medium text-foreground">
                                {rt?.last_tool ? rt.last_tool : '执行中'}
                              </span>
                              {rt?.model ? (
                                <span className="hidden shrink-0 rounded bg-background/80 px-1 py-0.5 font-mono text-[10px] text-muted-foreground 2xl:inline">
                                  {rt.model}
                                </span>
                              ) : null}
                            </div>
                            <span className="inline-flex shrink-0 items-center gap-0.5 text-[10.5px] text-status-online">
                              {formatRelativeAge(rt?.last_activity_at)}
                              <ArrowUpRight size={11} />
                            </span>
                          </div>
                        ) : isStalled ? (
                          <div className="mt-2.5 rounded-md border border-status-warning/35 bg-status-warning/10 px-2 py-1.5 text-[11px] text-status-warning">
                            <div className="flex items-center justify-between gap-2">
                              <span className="inline-flex items-center gap-1 font-medium">
                                <AlertTriangle size={11} />
                                {rt?.last_error ? '上次执行报错 · 待重试' : '无活跃会话 · 待续跑'}
                              </span>
                              {rt?.model ? (
                                <span className="font-mono text-[10px] opacity-80">{rt.model}</span>
                              ) : null}
                            </div>
                            {rt?.last_error ? (
                              <p className="mt-0.5 line-clamp-1 text-[10.5px] opacity-85">{rt.last_error}</p>
                            ) : null}
                          </div>
                        ) : null}
                      </article>
                    )
                  })
                )}
              </div>
            </section>
          )
        })}
      </div>
    </div>
  )
}

export function GlobalIssueListView({
  items,
  liveRuns = [],
  issueRuntimeMap,
  selectedId,
  selectedLiveRunId = '',
  showProjectBadge = true,
  onSelect,
  onSelectLiveRun,
  onCreate,
  onJumpSession,
}: {
  items: WorkIssue[]
  liveRuns?: RuntimeLiveRun[]
  issueRuntimeMap: Record<string, IssueRuntimeSummary>
  selectedId: number
  selectedLiveRunId?: string
  showProjectBadge?: boolean
  onSelect: (id: number) => void
  onSelectLiveRun?: (run: RuntimeLiveRun) => void
  onCreate: () => void
  onJumpSession: (agentId: string, sessionId: string) => void
}) {
  const ordered = [...items].sort((a, b) => {
    const aActive = issueRuntimeMap[String(a.id)]?.active ? 1 : 0
    const bActive = issueRuntimeMap[String(b.id)]?.active ? 1 : 0
    if (aActive !== bActive) return bActive - aActive
    return b.updatedAt.localeCompare(a.updatedAt) || b.id - a.id
  })

  if (ordered.length === 0 && liveRuns.length === 0) {
    return (
      <div className="flex flex-col items-center justify-center gap-3 rounded-xl border border-dashed border-border bg-card/40 px-6 py-12 text-center text-xs text-muted-foreground">
        <p>当前筛选条件下没有工单或活跃运行会话</p>
        <button
          type="button"
          onClick={onCreate}
          className="inline-flex h-7 items-center gap-1 rounded-md bg-primary px-3 font-medium text-primary-foreground hover:bg-primary/90"
        >
          <Plus size={13} />
          <span>记一笔</span>
        </button>
      </div>
    )
  }

  return (
    <div className="overflow-hidden rounded-xl border border-border bg-card/70" aria-label="全局工单列表">
      <div className="overflow-x-auto">
        <table className="w-full min-w-[780px] border-collapse text-left text-xs">
          <thead>
            <tr className="border-b border-border bg-panel/75 text-[11px] font-medium text-muted-foreground">
              <th className="w-16 px-3 py-2">#</th>
              <th className="w-24 px-2 py-2">状态</th>
              {showProjectBadge ? <th className="w-28 px-2 py-2">项目</th> : null}
              <th className="w-20 px-2 py-2">泳道</th>
              <th className="w-20 px-2 py-2">种类</th>
              <th className="px-3 py-2">标题</th>
              <th className="w-32 px-2 py-2">负责人</th>
              <th className="w-40 px-2 py-2">实时态</th>
              <th className="w-20 px-3 py-2 text-right">更新</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-border/70">
            {liveRuns.map((run) => {
              const meta = liveRunKindMeta(run.kind)
              const isSelectedRun = selectedLiveRunId === run.id
              return (
                <tr
                  key={run.id}
                  onClick={() => onSelectLiveRun?.(run)}
                  className={`cursor-pointer transition-colors ${
                    isSelectedRun
                      ? 'bg-brand/10'
                      : 'bg-status-online/[0.03] hover:bg-status-online/[0.07]'
                  }`}
                >
                  <td className="px-3 py-2 font-mono text-[11px] text-status-online">LIVE</td>
                  <td className="px-2 py-2">
                    <span className={`inline-flex h-5 items-center gap-1 rounded border px-1.5 text-[10.5px] font-medium ${meta.className}`}>
                      <Radio size={10} className="animate-pulse" />
                      {meta.label}
                    </span>
                  </td>
                  {showProjectBadge ? (
                    <td className="px-2 py-2">
                      {run.project_name ? (
                        <span className="inline-flex max-w-[6.5rem] truncate rounded bg-muted/80 px-1.5 py-0.5 text-[10.5px] text-foreground/85">
                          {run.project_name}
                        </span>
                      ) : (
                        <span className="text-muted-foreground/50">—</span>
                      )}
                    </td>
                  ) : null}
                  <td className="px-2 py-2">
                    <LaneBadge lane="general" />
                  </td>
                  <td className="px-2 py-2 text-[11px] text-muted-foreground">运行会话</td>
                  <td className="max-w-xs truncate px-3 py-2 font-medium text-foreground">
                    {run.title}
                  </td>
                  <td className="px-2 py-2">
                    <span className="inline-flex items-center gap-1.5">
                      <Face name={run.agent_name} seed={run.agent_id} className="size-4 text-[9px]" />
                      <span className="truncate text-[11px] text-foreground/85">{run.agent_name}</span>
                    </span>
                  </td>
                  <td className="px-2 py-2">
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation()
                        if (run.session_id) {
                          onJumpSession(run.agent_id, run.session_id)
                        } else {
                          onSelectLiveRun?.(run)
                        }
                      }}
                      className="inline-flex max-w-[9.5rem] items-center gap-1 rounded border border-status-online/30 bg-status-online/10 px-1.5 py-0.5 text-[10.5px] text-status-online hover:bg-status-online/20"
                    >
                      <PulsingDots />
                      <span className="truncate">{run.last_tool || run.triad_phase || '实时运行中'}</span>
                    </button>
                  </td>
                  <td className="px-3 py-2 text-right tabular-nums text-[11px] text-muted-foreground">
                    {formatRelativeAge(run.last_trace_at || run.updated_at)}
                  </td>
                </tr>
              )
            })}
            {ordered.map((item) => {
              const rt = issueRuntimeMap[String(item.id)]
              const isSelected = item.id === selectedId
              const isRunning = Boolean(rt?.active)
              const handlerName = rt?.agent_name || (item.handler ? sourceLabel(item.handler) : '')
              const inReview = isProductReviewerHandler(item.handler, rt)
              return (
                <tr
                  key={item.id}
                  onClick={() => onSelect(item.id)}
                  className={`cursor-pointer transition-colors ${
                    isSelected ? 'bg-brand/10' : 'hover:bg-accent/55'
                  }`}
                >
                  <td className="px-3 py-2 font-mono text-[11px] font-medium tabular-nums text-muted-foreground">
                    #{item.id}
                  </td>
                  <td className="px-2 py-2">
                    <StatusPill status={item.status} inReview={inReview} />
                  </td>
                  {showProjectBadge ? (
                    <td className="px-2 py-2">
                      {item.project ? (
                        <span className="inline-flex max-w-[6.5rem] truncate rounded bg-muted/80 px-1.5 py-0.5 text-[10.5px] text-foreground/85">
                          {projectName(item.project)}
                        </span>
                      ) : (
                        <span className="text-muted-foreground/50">—</span>
                      )}
                    </td>
                  ) : null}
                  <td className="px-2 py-2">
                    <LaneBadge lane={rt?.lane} />
                  </td>
                  <td className="px-2 py-2">
                    <KindPill kind={item.kind} />
                  </td>
                  <td className="max-w-md px-3 py-2">
                    <div className="flex items-center gap-1.5">
                      <span className="truncate font-medium text-foreground">{item.title}</span>
                      {rt && rt.reject_count > 0 ? (
                        <span className="shrink-0 rounded border border-status-warning/35 bg-status-warning/10 px-1 text-[10px] text-status-warning">
                          打回×{rt.reject_count}
                        </span>
                      ) : null}
                    </div>
                  </td>
                  <td className="px-2 py-2">
                    {handlerName ? (
                      <span className="inline-flex max-w-[7.5rem] items-center gap-1.5">
                        <Face name={handlerName} seed={item.handler || handlerName} className="size-4 text-[9px]" />
                        <span className="truncate text-[11px] text-foreground/85">{handlerName}</span>
                      </span>
                    ) : (
                      <span className="text-[11px] text-muted-foreground/60">未分派</span>
                    )}
                  </td>
                  <td className="px-2 py-2">
                    {isRunning ? (
                      <button
                        type="button"
                        onClick={(e) => {
                          if (rt?.session_id && (rt.session_agent_id || item.handler)) {
                            e.stopPropagation()
                            onJumpSession(rt.session_agent_id || item.handler, rt.session_id)
                          }
                        }}
                        className="inline-flex max-w-[9.5rem] items-center gap-1 rounded border border-status-online/30 bg-status-online/10 px-1.5 py-0.5 text-[10.5px] text-status-online hover:bg-status-online/20"
                      >
                        <PulsingDots />
                        <span className="truncate">{rt?.last_tool || '执行中'}</span>
                        <ArrowUpRight size={10} className="shrink-0" />
                      </button>
                    ) : rt?.last_error ? (
                      <span className="line-clamp-1 text-[10.5px] text-status-warning" title={rt.last_error}>
                        {rt.last_error}
                      </span>
                    ) : (
                      <span className="text-[11px] text-muted-foreground/55">空闲</span>
                    )}
                  </td>
                  <td className="px-3 py-2 text-right tabular-nums text-[11px] text-muted-foreground">
                    {formatRelativeAge(rt?.last_activity_at || item.updatedAt)}
                  </td>
                </tr>
              )
            })}
          </tbody>
        </table>
      </div>
    </div>
  )
}

export function IssueSplitInspector({
  item,
  events,
  projects,
  issueRuntime,
  loading,
  error,
  onClose,
  onOpenIssue,
  onJumpSession,
}: {
  item: WorkIssue | null
  events: WorkIssueEvent[] | null
  projects: string[]
  issueRuntime?: IssueRuntimeSummary | null
  loading: boolean
  error: string
  onClose: () => void
  onOpenIssue: (id: number) => void
  onJumpSession: (agentId: string, sessionId: string) => void
}) {
  const queryClient = useQueryClient()
  const [editing, setEditing] = useState(false)
  const [draft, setDraft] = useState({ title: '', detail: '', kind: 'requirement', project: '', handler: '' })
  const [noteText, setNoteText] = useState('')
  const [relatedText, setRelatedText] = useState('')
  const [notice, setNotice] = useState('')
  const [actionError, setActionError] = useState('')
  const [showTraces, setShowTraces] = useState(true)

  const runtimeDetailQuery = useQuery({
    queryKey: ['work-issue-runtime', item?.id ?? 0],
    queryFn: () => fetchIssueRuntime(item!.id),
    enabled: Boolean(item?.id),
    refetchInterval: issueRuntime?.active ? 4_000 : 12_000,
  })

  useEffect(() => {
    setEditing(false)
    setNoteText('')
    setRelatedText('')
    setNotice('')
    setActionError('')
  }, [item?.id])

  const act = useMutation({
    mutationFn: async (input: { action: WorkIssueAction; note?: string }) => {
      if (!item) throw new Error('这条没有读到')
      const needsRelated = input.action === 'duplicate' || input.action === 'block'
      const related = Number(relatedText.trim())
      if (needsRelated && (!Number.isInteger(related) || related <= 0)) {
        throw new Error('另一条编号要是正整数')
      }
      const note = (input.note ?? '').trim()
      if (input.action === 'comment' && !note) throw new Error('备注不能为空')
      return relateWorkIssue(item.id, input.action, needsRelated ? related : undefined, note || undefined)
    },
    onSuccess: async (next, vars) => {
      setActionError('')
      setNotice(vars.action === 'comment' ? '已追加备注' : '状态已更新')
      if (vars.action === 'comment') setNoteText('')
      await queryClient.invalidateQueries({ queryKey: ['work-issues'] })
      await queryClient.invalidateQueries({ queryKey: ['work-issue', next.id] })
      await queryClient.invalidateQueries({ queryKey: ['runtime-overview'] })
    },
    onError: (err) => {
      setNotice('')
      setActionError(err instanceof Error ? err.message : '操作失败')
    },
  })

  const revise = useMutation({
    mutationFn: async () => {
      if (!item) throw new Error('这条没有读到')
      const title = draft.title.trim()
      if (!title) throw new Error('标题不能为空')
      if ([...draft.detail].length > DETAIL_LIMIT) throw new Error(`说明超过 ${DETAIL_LIMIT} 字`)
      return reviseWorkIssue(item.id, {
        title,
        detail: draft.detail,
        kind: draft.kind,
        project: draft.project.trim(),
        handler: draft.handler.trim(),
      })
    },
    onSuccess: async () => {
      setEditing(false)
      setActionError('')
      setNotice('已保存')
      await queryClient.invalidateQueries({ queryKey: ['work-issues'] })
      if (item) await queryClient.invalidateQueries({ queryKey: ['work-issue', item.id] })
      await queryClient.invalidateQueries({ queryKey: ['runtime-overview'] })
    },
    onError: (err) => {
      setNotice('')
      setActionError(err instanceof Error ? err.message : '保存失败')
    },
  })

  const wake = useMutation({
    mutationFn: () => pulseAutonomy(false),
    onSuccess: async () => {
      setNotice('已触发自治调度检查')
      await queryClient.invalidateQueries({ queryKey: ['runtime-overview'] })
      if (item) await queryClient.invalidateQueries({ queryKey: ['work-issue-runtime', item.id] })
    },
    onError: (err) => setActionError(err instanceof Error ? err.message : '唤醒失败'),
  })

  const stop = useMutation({
    mutationFn: ({ agentId, sessionId }: { agentId: string; sessionId: string }) =>
      stopChat(agentId, sessionId),
    onSuccess: async () => {
      setNotice('已发送停止指令')
      await queryClient.invalidateQueries({ queryKey: ['runtime-overview'] })
      if (item) await queryClient.invalidateQueries({ queryKey: ['work-issue-runtime', item.id] })
    },
    onError: (err) => setActionError(err instanceof Error ? err.message : '停止失败'),
  })

  function beginEdit() {
    if (!item) return
    setDraft({
      title: item.title,
      detail: toEditorHtml(item.detail),
      kind: item.kind || 'requirement',
      project: item.project,
      handler: item.handler,
    })
    setEditing(true)
  }

  async function copyLink() {
    if (!item) return
    try {
      const url = new URL(window.location.href)
      url.search = ''
      url.searchParams.set('id', String(item.id))
      await navigator.clipboard.writeText(url.toString())
      setNotice('已复制链接')
    } catch {
      setActionError('复制失败')
    }
  }

  const sessions = runtimeDetailQuery.data?.sessions ?? []
  const traces = runtimeDetailQuery.data?.traces ?? []
  const lane = runtimeDetailQuery.data?.lane ?? issueRuntime?.lane
  const inReview =
    item?.status === 'review' ||
    (item?.status === 'handling' &&
      (runtimeDetailQuery.data?.handler_category === 'product' || issueRuntime?.handler_category === 'product'))

  return (
    <aside
      aria-label="工单运行检视面板"
      className="flex h-full min-h-0 w-full flex-col border-s border-border bg-background lg:w-[24rem] xl:w-[27rem]"
    >
      {/* Top inspector header */}
      <header className="flex h-10 shrink-0 items-center justify-between gap-2 border-b border-border px-3.5">
        <div className="flex min-w-0 items-center gap-2">
          <span className="font-mono text-xs font-medium text-foreground">
            {item ? `#${item.id}` : '加载中'}
          </span>
          <button
            type="button"
            aria-label="复制链接"
            onClick={() => void copyLink()}
            className="inline-flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
          >
            <Link2 size={12} />
          </button>
        </div>
        <div className="flex items-center gap-1">
          {editing ? (
            <>
              <button
                type="button"
                onClick={() => setEditing(false)}
                className="h-6 rounded px-2 text-xs text-muted-foreground hover:bg-muted hover:text-foreground"
              >
                取消
              </button>
              <button
                type="button"
                disabled={revise.isPending}
                onClick={() => revise.mutate()}
                className="h-6 rounded bg-foreground px-2.5 text-xs text-background disabled:opacity-40"
              >
                {revise.isPending ? '保存中…' : '保存'}
              </button>
            </>
          ) : item ? (
            <button
              type="button"
              onClick={beginEdit}
              className="inline-flex h-6 items-center gap-1 rounded border border-border px-2 text-xs text-foreground hover:bg-muted"
            >
              <Pencil size={11} />
              编辑
            </button>
          ) : null}
          <button
            type="button"
            aria-label="关闭检视面板"
            onClick={onClose}
            className="inline-flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
          >
            <X size={14} />
          </button>
        </div>
      </header>

      {loading && !item ? (
        <p className="p-4 text-xs text-muted-foreground">正在读取工单详情…</p>
      ) : !item ? (
        <p className="p-4 text-xs text-destructive">{error || '这条记录未找到'}</p>
      ) : (
        <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-4">
          {/* Status & Metadata Chips */}
          <div className="flex flex-wrap items-center gap-1.5">
            <StatusPill status={item.status} inReview={inReview} />
            <LaneBadge lane={lane} />
            <KindPill kind={editing ? draft.kind : item.kind} />
            {item.project ? (
              <span className="inline-flex h-6 items-center rounded-md border border-border bg-card px-2 text-xs text-muted-foreground">
                {projectName(item.project)}
              </span>
            ) : null}
            {item.handler ? (
              <span className="inline-flex h-6 items-center gap-1.5 rounded-md border border-border bg-card px-2 text-xs text-foreground">
                <Face name={sourceLabel(item.handler)} seed={item.handler} className="size-4 text-[9px]" />
                <span>{issueRuntime?.agent_name || sourceLabel(item.handler)}</span>
              </span>
            ) : null}
          </div>

          {notice ? <p className="rounded-md bg-status-online/10 px-2.5 py-1.5 text-xs text-status-online">{notice}</p> : null}
          {actionError || error ? (
            <p className="rounded-md bg-destructive/10 px-2.5 py-1.5 text-xs text-destructive" role="alert">
              {actionError || error}
            </p>
          ) : null}

          {/* Title & Description */}
          {editing ? (
            <div className="space-y-2.5">
              <input
                aria-label="标题"
                value={draft.title}
                maxLength={120}
                onChange={(e) => setDraft((c) => ({ ...c, title: e.target.value }))}
                className="h-9 w-full rounded-md border border-border bg-card px-2.5 text-sm outline-none focus:border-border-accent"
              />
              <div className="grid grid-cols-2 gap-2">
                <select
                  aria-label="种类"
                  value={draft.kind}
                  onChange={(e) => setDraft((c) => ({ ...c, kind: e.target.value }))}
                  className="h-8 rounded-md border border-border bg-card px-2 text-xs"
                >
                  <option value="requirement">需求</option>
                  <option value="problem">问题</option>
                  <option value="optimization">优化</option>
                </select>
                <input
                  aria-label="处理人"
                  value={draft.handler}
                  placeholder="处理人 Agent ID"
                  onChange={(e) => setDraft((c) => ({ ...c, handler: e.target.value }))}
                  className="h-8 rounded-md border border-border bg-card px-2 text-xs outline-none"
                />
              </div>
              <input
                aria-label="项目"
                value={draft.project}
                list="inspector-projects"
                placeholder="projects/名称"
                onChange={(e) => setDraft((c) => ({ ...c, project: e.target.value }))}
                className="h-8 w-full rounded-md border border-border bg-card px-2 text-xs outline-none"
              />
              <datalist id="inspector-projects">
                {projects.map((p) => (
                  <option key={p} value={p} />
                ))}
              </datalist>
              <RichText
                label="说明"
                value={draft.detail}
                onChange={(detail) => setDraft((c) => ({ ...c, detail }))}
              />
            </div>
          ) : (
            <div>
              <h2 className="text-[15px] leading-snug font-semibold text-foreground">{item.title}</h2>
              <p className="mt-1 text-[11.5px] text-muted-foreground">
                由 {sourceLabel(item.source)} 于 {whenShort(item.createdAt)} 创建 · 最近更新 {formatRelativeAge(item.updatedAt)}
              </p>
              <div className="mt-2.5 max-h-48 overflow-y-auto rounded-lg border border-border bg-card p-3 text-xs leading-5 text-foreground/90">
                {looksRich(item.detail) ? (
                  <RichBody value={item.detail} />
                ) : item.detail.trim() ? (
                  <p className="whitespace-pre-wrap">{item.detail}</p>
                ) : (
                  <p className="text-muted-foreground">暂无详细说明。</p>
                )}
              </div>
            </div>
          )}

          {/* Workspaces / Live Agent Sessions Block (Vibe Kanban signature) */}
          <section className="rounded-lg border border-border bg-card">
            <header className="flex items-center justify-between border-b border-border px-3 py-2">
              <span className="inline-flex items-center gap-1.5 text-xs font-medium text-foreground">
                <Terminal size={12} className="text-status-running" />
                执行会话
                <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] tabular-nums text-muted-foreground">
                  {sessions.length}
                </span>
              </span>
              {active(item.status) && !sessions.some((s) => s.active) ? (
                <button
                  type="button"
                  disabled={wake.isPending}
                  onClick={() => wake.mutate()}
                  className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[11px] text-foreground hover:bg-muted disabled:opacity-45"
                >
                  <Zap size={10} className="text-status-warning" />
                  唤醒续跑
                </button>
              ) : null}
            </header>
            <div className="divide-y divide-border">
              {sessions.length === 0 ? (
                <p className="px-3 py-3 text-xs text-muted-foreground">
                  {active(item.status) ? '尚未拉起专属执行会话，点击「唤醒续跑」可立即分配泳道。' : '未关联活跃会话。'}
                </p>
              ) : (
                sessions.map((s) => (
                  <div key={`${s.agent_id}:${s.session_id}`} className="flex items-center justify-between gap-2 px-3 py-2.5">
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span
                          className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px] font-medium ${
                            s.active
                              ? 'bg-status-online/15 text-status-online'
                              : 'bg-muted text-muted-foreground'
                          }`}
                        >
                          {s.active ? <PulsingDots /> : null}
                          {s.active ? 'Active' : 'Idle'}
                        </span>
                        <span className="truncate text-xs font-medium text-foreground">{s.agent_name}</span>
                        <span className="shrink-0 rounded bg-muted px-1 py-0.5 font-mono text-[10px] text-muted-foreground">
                          {s.model}
                        </span>
                      </div>
                      <p className="mt-1 truncate font-mono text-[10.5px] text-muted-foreground">
                        {s.session_id} · {formatRelativeAge(s.updated_at)}
                      </p>
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      {s.active ? (
                        <button
                          type="button"
                          title="停止当前执行"
                          disabled={stop.isPending}
                          onClick={() => stop.mutate({ agentId: s.agent_id, sessionId: s.session_id })}
                          className="inline-flex h-6 items-center gap-1 rounded border border-destructive/35 bg-destructive/10 px-2 text-[11px] text-destructive hover:bg-destructive/15"
                        >
                          <Square size={9} />
                          停止
                        </button>
                      ) : null}
                      <button
                        type="button"
                        onClick={() => onJumpSession(s.agent_id, s.session_id)}
                        className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[11px] text-foreground hover:bg-muted"
                      >
                        会话
                        <ExternalLink size={10} />
                      </button>
                    </div>
                  </div>
                ))
              )}
            </div>
          </section>

          {/* Trace Spans Waterfall (collapsible) */}
          {traces.length > 0 ? (
            <section className="rounded-lg border border-border bg-card">
              <button
                type="button"
                onClick={() => setShowTraces((v) => !v)}
                className="flex w-full items-center justify-between px-3 py-2 text-left text-xs font-medium text-foreground hover:bg-muted/40"
              >
                <span className="inline-flex items-center gap-1.5">
                  <Layers size={12} className="text-brand" />
                  最近执行轨迹（Trace Spans）
                  <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] tabular-nums text-muted-foreground">
                    {traces.length}
                  </span>
                </span>
                {showTraces ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
              </button>
              {showTraces ? (
                <ul className="max-h-52 divide-y divide-border/70 overflow-y-auto border-t border-border text-[11px]">
                  {traces.slice(0, 18).map((sp) => {
                    const ok = sp.status === 'ok' || sp.status === 'completed'
                    const err = sp.status === 'error' || sp.status === 'failed' || Boolean(sp.error_code)
                    return (
                      <li key={sp.span_id} className="flex items-center gap-2 px-3 py-1.5">
                        <span
                          className={`size-1.5 shrink-0 rounded-full ${
                            err ? 'bg-destructive' : ok ? 'bg-status-online' : 'bg-status-running'
                          }`}
                        />
                        <span className="w-8 shrink-0 font-mono text-[10px] text-muted-foreground">
                          R{sp.round}
                        </span>
                        <span className="min-w-0 flex-1 truncate font-mono text-foreground">
                          {sp.name}
                        </span>
                        <span className="shrink-0 tabular-nums text-muted-foreground">
                          {formatDurationMs(sp.duration_ms)}
                        </span>
                      </li>
                    )
                  })}
                </ul>
              ) : null}
            </section>
          ) : null}

          {/* Flow Timeline (work_issue_events) */}
          <section className="rounded-lg border border-border bg-card">
            <header className="flex items-center justify-between border-b border-border px-3 py-2">
              <span className="inline-flex items-center gap-1.5 text-xs font-medium text-foreground">
                <GitBranch size={12} className="text-muted-foreground" />
                任务流转时间轴
              </span>
              <div className="flex items-center gap-1.5">
                {active(item.status) ? (
                  <button
                    type="button"
                    disabled={act.isPending}
                    onClick={() => act.mutate({ action: 'close' })}
                    className="h-6 rounded border border-border bg-background px-2 text-[11px] text-foreground hover:bg-muted disabled:opacity-45"
                  >
                    收口
                  </button>
                ) : (
                  <button
                    type="button"
                    disabled={act.isPending}
                    onClick={() => act.mutate({ action: 'reopen' })}
                    className="h-6 rounded border border-border bg-background px-2 text-[11px] text-foreground hover:bg-muted disabled:opacity-45"
                  >
                    重新打开
                  </button>
                )}
              </div>
            </header>
            <div className="max-h-64 space-y-2.5 overflow-y-auto p-3">
              {events === null ? (
                <p className="text-xs text-muted-foreground">正在加载流转记录…</p>
              ) : events.length === 0 ? (
                <p className="text-xs text-muted-foreground">暂无流转事件。</p>
              ) : (
                events.map((ev) => {
                  const isReject = ev.note.includes('打回')
                  const isPass = ev.verb === 'done' || ev.note.includes('复测通过')
                  return (
                    <div key={ev.id} className="relative flex gap-2.5 text-xs">
                      <span
                        className={`mt-1.5 size-2 shrink-0 rounded-full ${
                          isReject
                            ? 'bg-status-warning'
                            : isPass
                              ? 'bg-status-online'
                              : 'bg-border-accent'
                        }`}
                      />
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center justify-between gap-2">
                          <span className="truncate font-medium text-foreground">{eventDescription(ev)}</span>
                          <time className="shrink-0 text-[10.5px] tabular-nums text-muted-foreground">
                            {whenShort(ev.createdAt)}
                          </time>
                        </div>
                        {ev.note ? (
                          <p className="mt-1 whitespace-pre-wrap rounded bg-muted/50 px-2 py-1.5 text-[11.5px] leading-5 text-foreground/85">
                            {ev.note}
                          </p>
                        ) : null}
                      </div>
                    </div>
                  )
                })
              )}
            </div>
            <div className="border-t border-border p-2.5">
              <div className="flex gap-1.5">
                <input
                  value={noteText}
                  onChange={(e) => setNoteText(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && noteText.trim() && !act.isPending) {
                      e.preventDefault()
                      act.mutate({ action: 'comment', note: noteText })
                    }
                  }}
                  placeholder="追加流转备注或人工指示…"
                  className="h-7 min-w-0 flex-1 rounded-md border border-border bg-background px-2 text-xs outline-none focus:border-border-accent"
                />
                <button
                  type="button"
                  disabled={act.isPending || !noteText.trim()}
                  onClick={() => act.mutate({ action: 'comment', note: noteText })}
                  className="h-7 shrink-0 rounded-md bg-foreground px-2.5 text-xs text-background disabled:opacity-40"
                >
                  发送
                </button>
              </div>
            </div>
          </section>

          {/* Relationships Block */}
          <section className="rounded-lg border border-border bg-card p-3 text-xs">
            <h3 className="font-medium text-foreground">关联关系</h3>
            <div className="mt-1.5 space-y-1">
              {item.blockedBy ? (
                <button
                  type="button"
                  onClick={() => onOpenIssue(item.blockedBy!)}
                  className="block text-link hover:underline"
                >
                  被 #{item.blockedBy} 挡住
                </button>
              ) : null}
              {item.duplicateOf ? (
                <button
                  type="button"
                  onClick={() => onOpenIssue(item.duplicateOf!)}
                  className="block text-link hover:underline"
                >
                  与 #{item.duplicateOf} 重复
                </button>
              ) : null}
              {!item.blockedBy && !item.duplicateOf ? (
                <p className="text-muted-foreground">暂无阻塞或重复关联</p>
              ) : null}
            </div>
            <div className="mt-2.5 flex flex-wrap items-center gap-1.5">
              <input
                aria-label="关联编号"
                inputMode="numeric"
                value={relatedText}
                onChange={(e) => setRelatedText(e.target.value)}
                placeholder="编号"
                className="h-7 w-20 rounded border border-border bg-background px-2 text-xs outline-none"
              />
              <button
                type="button"
                disabled={act.isPending}
                onClick={() => act.mutate({ action: 'block' })}
                className="h-7 rounded border border-border bg-background px-2 text-[11px] hover:bg-muted disabled:opacity-45"
              >
                标成被挡住
              </button>
              <button
                type="button"
                disabled={act.isPending}
                onClick={() => act.mutate({ action: 'duplicate' })}
                className="h-7 rounded border border-border bg-background px-2 text-[11px] hover:bg-muted disabled:opacity-45"
              >
                标成重复
              </button>
              {item.blockedBy ? (
                <button
                  type="button"
                  disabled={act.isPending}
                  onClick={() => act.mutate({ action: 'unblock' })}
                  className="h-7 rounded border border-status-online/40 bg-status-online/10 px-2 text-[11px] text-status-online hover:bg-status-online/15 disabled:opacity-45"
                >
                  解除阻塞
                </button>
              ) : null}
            </div>
          </section>
        </div>
      )}
    </aside>
  )
}

export function LiveRunSplitInspector({
  run,
  onClose,
  onJumpSession,
  onPromotedIssue,
}: {
  run: RuntimeLiveRun
  onClose: () => void
  onJumpSession: (agentId: string, sessionId: string) => void
  onPromotedIssue: (issueId: number) => void
}) {
  const queryClient = useQueryClient()
  const [feedback, setFeedback] = useState('')
  const [errorText, setErrorText] = useState('')
  const meta = liveRunKindMeta(run.kind)

  const tracesQuery = useQuery({
    queryKey: ['session-traces', run.agent_id, run.session_id ?? ''],
    queryFn: () => fetchSessionTraces(run.agent_id, run.session_id!, 40),
    enabled: Boolean(run.session_id),
    refetchInterval: 4_000,
  })

  useEffect(() => {
    setFeedback('')
    setErrorText('')
  }, [run.id])

  const stop = useMutation({
    mutationFn: () => {
      if (!run.session_id) throw new Error('当前运行项没有可停止的会话 ID')
      return stopChat(run.agent_id, run.session_id)
    },
    onSuccess: async () => {
      setErrorText('')
      setFeedback('已发送停止指令')
      await queryClient.invalidateQueries({ queryKey: ['runtime-overview'] })
      await queryClient.invalidateQueries({ queryKey: ['session-traces', run.agent_id, run.session_id ?? ''] })
    },
    onError: (err) => setErrorText(err instanceof Error ? err.message : '停止失败'),
  })

  const promote = useMutation({
    mutationFn: async () => {
      const cleanTitle = run.title.replace(/^\[Plan Deduction\]\s*/i, '').trim().slice(0, 110) || `${run.agent_name} 实时会话任务`
      const projectSlug = run.project_slug && run.project_slug !== 'system' ? run.project_slug : ''
      const detail = [
        `由看板实时运行会话一键沉淀为正式工单：`,
        `- 智能体：${run.agent_name} (${run.agent_id})`,
        `- 模型：${run.model}`,
        run.session_id ? `- 会话窗口：${run.session_id}` : '',
        run.goal ? `- 会话目标：${run.goal}` : '',
        run.last_tool ? `- 沉淀时工具活动：${run.last_tool}` : '',
      ]
        .filter(Boolean)
        .join('\n')
      return fileWorkIssue({
        kind: 'requirement',
        title: cleanTitle,
        detail,
        project: projectSlug,
        windowId: run.session_id ?? '',
      })
    },
    onSuccess: async (created) => {
      setErrorText('')
      await queryClient.invalidateQueries({ queryKey: ['work-issues'] })
      await queryClient.invalidateQueries({ queryKey: ['runtime-overview'] })
      onPromotedIssue(created.id)
    },
    onError: (err) => setErrorText(err instanceof Error ? err.message : '沉淀为工单失败'),
  })

  const traces = tracesQuery.data?.traces ?? []

  return (
    <aside
      aria-label="实时运行检视面板"
      className="flex h-full min-h-0 w-full flex-col border-s border-border bg-background lg:w-[24rem] xl:w-[27rem]"
    >
      <header className="flex h-10 shrink-0 items-center justify-between gap-2 border-b border-border px-3.5">
        <div className="flex min-w-0 items-center gap-2">
          <span className={`inline-flex h-5 items-center gap-1 rounded border px-1.5 text-[10.5px] font-medium ${meta.className}`}>
            <Radio size={10} className="animate-pulse" />
            {meta.label}
          </span>
          <span className="truncate text-xs font-medium text-foreground">{run.project_name}</span>
        </div>
        <button
          type="button"
          aria-label="关闭实时检视面板"
          onClick={onClose}
          className="inline-flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
        >
          <X size={14} />
        </button>
      </header>

      <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-4">
        <div>
          <h2 className="text-[15px] leading-snug font-semibold text-foreground">{run.title}</h2>
          <div className="mt-2 flex flex-wrap items-center gap-1.5 text-xs">
            <span className="inline-flex h-6 items-center gap-1.5 rounded-md border border-border bg-card px-2 text-foreground">
              <Face name={run.agent_name} seed={run.agent_id} className="size-4 text-[9px]" />
              <span>{run.agent_name}</span>
            </span>
            <span className="inline-flex h-6 items-center rounded-md border border-border bg-muted/60 px-2 font-mono text-[11px] text-muted-foreground">
              {run.model}
            </span>
            <span className="inline-flex h-6 items-center gap-1 rounded-md border border-status-online/30 bg-status-online/10 px-2 text-[11px] text-status-online">
              <PulsingDots />
              实时运行中
            </span>
          </div>
          {run.session_id ? (
            <p className="mt-1.5 font-mono text-[11px] text-muted-foreground">
              会话 ID: {run.session_id} · 更新于 {formatRelativeAge(run.last_trace_at || run.updated_at)}
            </p>
          ) : null}
        </div>

        {feedback ? <p className="rounded-md bg-status-online/10 px-2.5 py-1.5 text-xs text-status-online">{feedback}</p> : null}
        {errorText ? (
          <p className="rounded-md bg-destructive/10 px-2.5 py-1.5 text-xs text-destructive" role="alert">
            {errorText}
          </p>
        ) : null}

        {/* Action controls */}
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={() => onJumpSession(run.agent_id, run.session_id ?? '')}
            className="inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90"
          >
            <ExternalLink size={12} />
            进入对话窗口
          </button>
          <button
            type="button"
            disabled={promote.isPending}
            onClick={() => promote.mutate()}
            className="inline-flex h-8 items-center gap-1.5 rounded-md border border-brand/40 bg-brand/10 px-3 text-xs font-medium text-brand transition-colors hover:bg-brand/15 disabled:opacity-45"
          >
            <TicketPlus size={12} />
            {promote.isPending ? '沉淀中…' : '沉淀为工单'}
          </button>
          {run.session_id ? (
            <button
              type="button"
              disabled={stop.isPending}
              onClick={() => stop.mutate()}
              className="inline-flex h-8 items-center gap-1 rounded-md border border-destructive/35 bg-destructive/10 px-2.5 text-xs text-destructive hover:bg-destructive/15 disabled:opacity-45"
            >
              <Square size={10} />
              {stop.isPending ? '停止中…' : '停止'}
            </button>
          ) : null}
        </div>

        {/* Live trace spans */}
        <section className="rounded-lg border border-border bg-card">
          <header className="flex items-center justify-between border-b border-border px-3 py-2">
            <span className="inline-flex items-center gap-1.5 text-xs font-medium text-foreground">
              <Terminal size={12} className="text-status-running" />
              实时执行轨迹（{traces.length}）
            </span>
            <span className="text-[10.5px] text-muted-foreground">每 4s 自动刷新</span>
          </header>
          <div className="max-h-96 divide-y divide-border overflow-y-auto">
            {!run.session_id ? (
              <p className="px-3 py-4 text-xs text-muted-foreground">
                Triad 后台演化循环正在 {run.triad_phase || '运行'} 阶段推进，可在「全局态势」查看 24h 提案记录。
              </p>
            ) : tracesQuery.isLoading && traces.length === 0 ? (
              <p className="px-3 py-4 text-xs text-muted-foreground">正在读取执行轨迹…</p>
            ) : traces.length === 0 ? (
              <p className="px-3 py-4 text-xs text-muted-foreground">
                会话已启动，等待第一条工具或模型调用落盘。
              </p>
            ) : (
              traces.map((sp) => (
                <div key={sp.span_id} className="flex items-center justify-between gap-2 px-3 py-1.5 text-[11px]">
                  <div className="flex min-w-0 items-center gap-1.5">
                    <span
                      className={`size-1.5 shrink-0 rounded-full ${
                        sp.status === 'error' ? 'bg-destructive' : 'bg-status-online'
                      }`}
                    />
                    <span className="shrink-0 rounded bg-muted px-1 py-0.5 font-mono text-[9.5px] text-muted-foreground">
                      {sp.kind}
                    </span>
                    <span className="truncate font-mono text-foreground">{sp.name}</span>
                  </div>
                  <span className="shrink-0 tabular-nums text-muted-foreground">
                    {formatDurationMs(sp.duration_ms) || formatRelativeAge(sp.created_at)}
                  </span>
                </div>
              ))
            )}
          </div>
        </section>
      </div>
    </aside>
  )
}

export function GlobalObservabilityView({
  overview,
  hubAutonomy,
  loading,
  selectedProject = '',
  onSelectIssue,
  onJumpSession,
}: {
  overview: RuntimeOverview | null | undefined
  hubAutonomy?: HubAutonomyStatusResponse | null
  loading: boolean
  selectedProject?: string
  onSelectIssue: (id: number) => void
  onJumpSession: (agentId: string, sessionId: string) => void
}) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const stop = useMutation({
    mutationFn: ({ agentId, sessionId }: { agentId: string; sessionId: string }) =>
      stopChat(agentId, sessionId),
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: ['runtime-overview'] })
    },
  })

  if (loading && !overview) {
    return <p className="p-6 text-sm text-muted-foreground">正在加载全局运行态势…</p>
  }
  if (!overview) {
    return <p className="p-6 text-sm text-muted-foreground">当前服务端版本暂不支持全局运行观测接口。</p>
  }

  const targetProjSlug =
    selectedProject && selectedProject !== UNBOUND ? canonicalProjectSlug(selectedProject) : ''
  const scopedAgents = targetProjSlug
    ? overview.agents.filter((a) =>
        (a.owned_projects ?? []).some((p) => canonicalProjectSlug(p) === targetProjSlug),
      )
    : overview.agents
  const displayAgents = scopedAgents.length > 0 ? scopedAgents : overview.agents
  const runningAgents = displayAgents.filter((a) => a.running || a.triad_active)
  const idleAgents = displayAgents.filter((a) => !a.running && !a.triad_active)
  const orderedAgents = [...runningAgents, ...idleAgents]
  const filteredActivityFeed = targetProjSlug
    ? overview.activity_feed.filter((ev) => canonicalProjectSlug(ev.project_slug) === targetProjSlug)
    : overview.activity_feed
  const profiles = overview.background.browser_profiles?.profiles ?? []
  const runningBrowsers = profiles.filter((p) => p.chrome_running).length

  let totalCalls1h = 0
  let okCalls1h = 0
  for (const m of overview.llm_health.models) {
    totalCalls1h += m.total_1h
    okCalls1h += m.ok_1h
  }
  const modelSuccessPct = totalCalls1h > 0 ? Math.round((okCalls1h / totalCalls1h) * 100) : 100
  const modelDegraded = overview.llm_health.models.some((m) => m.degraded)

  const dailyCycles = hubAutonomy?.state.cycles_today ?? 0
  const maxDailyCycles = hubAutonomy?.policy.max_daily_cycles ?? 64
  const quotaPct =
    maxDailyCycles > 0 ? Math.min(100, Math.round((dailyCycles / maxDailyCycles) * 100)) : 0

  const dirtyLimit = hubAutonomy?.policy.max_dirty_files_before_freeze ?? 50
  const topDirtyRepo = hubAutonomy?.sensor.dirty_repo_debts?.[0]
  const freezeActive = Boolean(hubAutonomy?.sensor.feature_freeze_active)
  const dirtyPct = topDirtyRepo
    ? Math.min(100, Math.round((topDirtyRepo.dirty_files / Math.max(1, dirtyLimit)) * 100))
    : 100

  const progressProjects = [...(overview.projects ?? [])]
    .sort((a, b) => {
      if (b.active_run_count !== a.active_run_count) return b.active_run_count - a.active_run_count
      if (b.open_issue_count !== a.open_issue_count) return b.open_issue_count - a.open_issue_count
      return (a.name || a.slug).localeCompare(b.name || b.slug, 'zh-CN')
    })
    .slice(0, 6)

  return (
    <div className="min-h-0 flex-1 overflow-y-auto px-3 py-4 pb-[calc(env(safe-area-inset-bottom)+5rem)] md:px-6 md:py-5 md:pb-8">
      <div className="mx-auto max-w-7xl space-y-5">
        {/* Neon Luminous Telemetry Rings */}
        <div className="grid gap-3 md:grid-cols-3" aria-label="核心运行态霓虹环形仪表">
          <NeonRingGauge
            id="quota"
            label="自主大脑日配额"
            valueText={`${dailyCycles}/${maxDailyCycles}`}
            sub={
              hubAutonomy
                ? `连续故障退避 ${hubAutonomy.state.consecutive_error_cycles ?? 0} 次`
                : '同步自主调度策略'
            }
            percent={quotaPct}
            colorFrom="var(--brand)"
            colorTo="var(--status-running)"
          />
          <NeonRingGauge
            id="model"
            label="模型 1h 可用率"
            valueText={`${modelSuccessPct}%`}
            sub={`近 1h 请求 ${okCalls1h}/${totalCalls1h} · ${modelDegraded ? '存在异常降级' : '全路健康'}`}
            percent={modelSuccessPct}
            colorFrom={modelDegraded ? 'var(--destructive)' : 'var(--status-online)'}
            colorTo={modelDegraded ? 'var(--status-warning)' : 'var(--status-running)'}
          />
          <NeonRingGauge
            id="debt"
            label="架构脏树与门禁"
            valueText={topDirtyRepo ? `${topDirtyRepo.dirty_files}/${dirtyLimit}` : '洁净'}
            sub={
              freezeActive && topDirtyRepo
                ? `${topDirtyRepo.repo} 超阈值触发 FEATURE FREEZE`
                : '工作区处于健康阈值内'
            }
            percent={dirtyPct}
            colorFrom={freezeActive ? 'var(--status-warning)' : 'var(--status-online)'}
            colorTo={freezeActive ? 'var(--destructive)' : 'var(--brand)'}
          />
        </div>

        {/* Top KPI cards */}
        <div className="grid grid-cols-2 gap-3 lg:grid-cols-5">
          <MetricCard
            label="活跃执行回合"
            value={String(overview.runtime.active_turns)}
            sub={`泳道 ${overview.autonomy.active_lanes.length}/${overview.autonomy.max_parallel_engineering} · 排队 ${overview.autonomy.queued_issues.length}`}
            tone={overview.runtime.active_turns > 0 ? 'ok' : 'muted'}
          />
          <MetricCard
            label="Triad 24h 晋升"
            value={String(overview.triad.last_24h.promoted)}
            sub={`放弃 ${overview.triad.last_24h.dropped} · 无提案 ${overview.triad.last_24h.noop}`}
            tone={overview.triad.last_24h.promoted > 0 ? 'ok' : 'muted'}
          />
          <MetricCard
            label="模型 1h 健康"
            value={
              overview.llm_health.models.some((m) => m.degraded)
                ? `${overview.llm_health.models.filter((m) => m.degraded).length} 异常`
                : '全部正常'
            }
            sub={`活跃模型 ${overview.llm_health.models.filter((m) => m.total_1h > 0).length} 个`}
            tone={overview.llm_health.models.some((m) => m.degraded) ? 'error' : 'ok'}
          />
          <MetricCard
            label="上下文整理 24h"
            value={`${overview.background.compacts.total_24h - overview.background.compacts.failed_24h}/${overview.background.compacts.total_24h}`}
            sub={overview.background.compacts.failed_24h > 0 ? `${overview.background.compacts.failed_24h} 次失败` : '运行正常'}
            tone={overview.background.compacts.failed_24h > 0 ? 'warn' : 'muted'}
          />
          <MetricCard
            label="隔离浏览器池"
            value={`${runningBrowsers}/${profiles.length}`}
            sub={`未读告警 ${overview.background.notices.unread_count} · Panic ${overview.runtime.panic_count}`}
            tone={overview.runtime.panic_count > 0 ? 'error' : 'muted'}
          />
        </div>

        {/* Hub Autonomy & Architecture Anti-Detour Debt Brake */}
        {hubAutonomy ? (
          <section
            aria-label="中枢自主大脑与架构防弯路门禁"
            className="rounded-xl border border-border bg-card p-4"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2">
                {hubAutonomy.sensor.feature_freeze_active ? (
                  <ShieldAlert size={15} className="text-status-warning" />
                ) : (
                  <ShieldCheck size={15} className="text-status-online" />
                )}
                <h3 className="text-xs font-semibold text-foreground">
                  中枢自主大脑与架构防弯路门禁
                </h3>
                <span
                  className={`rounded-full border px-2 py-0.5 text-[10.5px] font-medium ${
                    hubAutonomy.sensor.feature_freeze_active
                      ? 'border-status-warning/40 bg-status-warning/15 text-status-warning'
                      : 'border-status-online/35 bg-status-online/10 text-status-online'
                  }`}
                >
                  {hubAutonomy.sensor.feature_freeze_active ? 'FEATURE FREEZE · 已冻结新探索' : '门禁正常 · 放行推进'}
                </span>
                <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                  {hubAutonomy.policy.enabled ? '自主循环已开启' : '自主循环已关闭'}
                </span>
              </div>

              <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
                {(
                  [
                    ['mind-tactical', '统筹调度脑'],
                    ['mind-ops', '守门自愈脑'],
                    ['mind-strategy', '战略反思脑'],
                  ] as const
                ).map(([sid, label]) => (
                  <button
                    key={sid}
                    type="button"
                    onClick={() => onJumpSession('intelligence-hub', sid)}
                    className="inline-flex items-center gap-1 rounded-md border border-border bg-background px-2 py-1 text-foreground transition-colors hover:border-border-accent hover:bg-accent"
                  >
                    <span>{label}</span>
                    <ArrowUpRight size={10} className="text-muted-foreground" />
                  </button>
                ))}
              </div>
            </div>

            <div className="mt-3 flex flex-wrap items-center gap-x-4 gap-y-1.5 text-[11.5px] text-muted-foreground">
              <span className="tabular-nums">
                今日配额{' '}
                <strong className="font-medium text-foreground">
                  {hubAutonomy.state.cycles_today}/{hubAutonomy.policy.max_daily_cycles}
                </strong>
              </span>
              <span className="tabular-nums">
                连续报错退避{' '}
                <strong
                  className={`font-medium ${
                    (hubAutonomy.state.consecutive_error_cycles ?? 0) > 0
                      ? 'text-status-warning'
                      : 'text-foreground'
                  }`}
                >
                  {hubAutonomy.state.consecutive_error_cycles ?? 0}
                </strong>
                {hubAutonomy.state.backoff_until ? ` (退避至 ${whenShort(hubAutonomy.state.backoff_until)})` : ''}
              </span>
              <span className="tabular-nums">
                紧急 Bug{' '}
                <strong
                  className={`font-medium ${
                    (hubAutonomy.sensor.open_urgent_bugs_count ?? 0) > 0
                      ? 'text-destructive'
                      : 'text-foreground'
                  }`}
                >
                  {hubAutonomy.sensor.open_urgent_bugs_count ?? 0}
                </strong>
              </span>
              {hubAutonomy.state.last_cycle_mode ? (
                <span>
                  最近轮次{' '}
                  <strong className="font-medium text-foreground">
                    {hubAutonomy.state.last_cycle_mode} ({hubAutonomy.state.last_cycle_status || 'ok'})
                  </strong>
                </span>
              ) : null}
            </div>

            {(hubAutonomy.sensor.feature_freeze_reasons?.length ||
              hubAutonomy.sensor.dirty_repo_debts?.length) ? (
              <div className="mt-2.5 flex flex-col gap-2 border-t border-border/70 pt-2.5 text-[11px]">
                {hubAutonomy.sensor.feature_freeze_reasons?.length ? (
                  <p className="text-status-warning">
                    冻结原因：{hubAutonomy.sensor.feature_freeze_reasons.join('；')}
                  </p>
                ) : null}
                {hubAutonomy.sensor.dirty_repo_debts?.length ? (
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="text-muted-foreground">工作区脏树监控（阈值 {hubAutonomy.policy.max_dirty_files_before_freeze ?? 50}）：</span>
                    {hubAutonomy.sensor.dirty_repo_debts.map((d) => {
                      const limit = hubAutonomy.policy.max_dirty_files_before_freeze ?? 50
                      const over = d.dirty_files > limit
                      return (
                        <span
                          key={d.repo}
                          className={`inline-flex items-center rounded border px-1.5 py-0.5 font-mono text-[10.5px] tabular-nums ${
                            over
                              ? 'border-status-warning/40 bg-status-warning/15 text-status-warning'
                              : 'border-border bg-background text-muted-foreground'
                          }`}
                        >
                          {d.repo}: {d.dirty_files}/{limit}
                        </span>
                      )
                    })}
                  </div>
                ) : null}
              </div>
            ) : null}
          </section>
        ) : null}

        {/* Project Active & Issue Neon Progress */}
        {progressProjects.length > 0 ? (
          <section
            aria-label="项目活跃与工单进度"
            className="rounded-xl border border-border bg-card p-4"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex items-center gap-2 text-xs font-semibold text-foreground">
                <FolderKanban size={14} className="text-brand" />
                <span>项目活跃与工单进度</span>
              </span>
              <span className="text-[11px] text-muted-foreground">
                共 {overview.projects?.length ?? 0} 个项目工作区
              </span>
            </div>
            <div className="mt-3 grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
              {progressProjects.map((proj) => {
                const count = proj.open_issue_count > 0 ? proj.open_issue_count : proj.open_task_count
                const pct = Math.min(100, Math.max(8, count * 6))
                const live = proj.active_run_count > 0
                return (
                  <div
                    key={proj.slug}
                    className="rounded-lg border border-border/80 bg-background/55 px-3 py-2.5"
                  >
                    <div className="flex items-center justify-between gap-2 text-xs">
                      <span className="truncate font-medium text-foreground">{proj.name || proj.slug}</span>
                      <span
                        className={`shrink-0 rounded-full px-1.5 py-0.5 text-[10px] font-medium tabular-nums ${
                          live
                            ? 'bg-status-online/15 text-status-online'
                            : 'bg-muted text-muted-foreground'
                        }`}
                      >
                        {live ? `活跃 ${proj.active_run_count}` : `${count} 待办`}
                      </span>
                    </div>
                    <div className="mt-2 h-1.5 overflow-hidden rounded-full bg-muted">
                      <div
                        className="h-full rounded-full bg-gradient-to-r from-brand to-status-running transition-all"
                        style={{ width: `${pct}%` }}
                      />
                    </div>
                  </div>
                )
              })}
            </div>
          </section>
        ) : null}

        <div className="grid gap-5 lg:grid-cols-[minmax(0,1.25fr)_minmax(0,1fr)]">
          {/* Left column: All Agents + LLM Health */}
          <div className="space-y-5">
            {/* All Agents Live Grid */}
            <section className="rounded-xl border border-border bg-card">
              <header className="flex items-center justify-between border-b border-border px-4 py-2.5">
                <span className="inline-flex items-center gap-2 text-xs font-medium text-foreground">
                  <Bot size={14} className="text-status-running" />
                  {targetProjSlug ? `项目智能体实时态（${runningAgents.length}/${displayAgents.length} 活跃）` : `全员智能体实时态（${runningAgents.length}/${overview.agents.length} 活跃）`}
                </span>
                <button
                  type="button"
                  onClick={() => void navigate({ to: '/contacts', search: { agent: '' } })}
                  className="text-[11px] text-muted-foreground hover:text-foreground"
                >
                  管理模型 →
                </button>
              </header>
              <div className="divide-y divide-border">
                {orderedAgents.map((agent) => {
                  const agentLabel = agent.nickname?.trim() || agent.name
                  return (
                  <div key={agent.id} className="flex items-start justify-between gap-2 overflow-hidden px-4 py-2.5">
                    <div className="flex min-w-0 flex-1 items-start gap-2.5">
                      <Face name={agentLabel} seed={agent.id} className="mt-0.5 size-7 shrink-0 text-[11px]" />
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="truncate text-xs font-medium text-foreground">{agentLabel}</span>
                          <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                            {agent.model}
                          </span>
                          {(agent.owned_projects ?? []).map((proj) => (
                            <span
                              key={proj}
                              className="rounded border border-border bg-background px-1.5 py-0.5 text-[10px] text-muted-foreground"
                            >
                              {projectName(proj)}
                            </span>
                          ))}
                          {agent.running ? (
                            <span className="inline-flex items-center gap-1 rounded-full bg-status-online/15 px-1.5 py-0.5 text-[10px] text-status-online">
                              <PulsingDots />
                              执行中
                            </span>
                          ) : null}
                          {agent.triad_active ? (
                            <span className="rounded-full bg-violet-500/15 px-1.5 py-0.5 text-[10px] text-violet-600 dark:text-violet-300">
                              Triad · {agent.triad_phase || '运行中'}
                            </span>
                          ) : null}
                        </div>
                        {agent.active_sessions.length > 0 ? (
                          <div className="mt-1 space-y-1">
                            {agent.active_sessions.map((sess) => (
                              <div key={sess.id} className="flex min-w-0 items-center gap-1.5 text-[11px] text-muted-foreground">
                                <button
                                  type="button"
                                  onClick={() => onJumpSession(agent.id, sess.id)}
                                  className="min-w-0 flex-1 truncate text-left text-link hover:underline"
                                >
                                  {sess.goal || sess.id}
                                </button>
                                {sess.last_tool ? (
                                  <span className="hidden shrink-0 rounded bg-muted px-1 font-mono text-[10px] sm:inline">
                                    {sess.last_tool}
                                  </span>
                                ) : null}
                                <button
                                  type="button"
                                  disabled={stop.isPending}
                                  onClick={() => stop.mutate({ agentId: agent.id, sessionId: sess.id })}
                                  className="shrink-0 text-[10.5px] text-destructive hover:underline"
                                >
                                  停止
                                </button>
                              </div>
                            ))}
                          </div>
                        ) : (
                          <p className="truncate text-[11px] text-muted-foreground">
                            {agent.id} · {agent.category} · 空闲
                          </p>
                        )}
                      </div>
                    </div>
                    <button
                      type="button"
                      onClick={() => onJumpSession(agent.id, '')}
                      className="h-6 shrink-0 rounded border border-border bg-background px-2 text-[11px] text-foreground hover:bg-muted"
                    >
                      对话
                    </button>
                  </div>
                  )
                })}
              </div>
            </section>

            {/* LLM Model Health */}
            <section className="rounded-xl border border-border bg-card">
              <header className="flex items-center justify-between border-b border-border px-4 py-2.5">
                <span className="inline-flex items-center gap-2 text-xs font-medium text-foreground">
                  <Cpu size={14} className="text-brand" />
                  模型调用健康（近 1h / 24h）
                </span>
                <button
                  type="button"
                  onClick={() => void navigate({ to: '/settings', search: { tab: 'models' } })}
                  className="text-[11px] text-muted-foreground hover:text-foreground"
                >
                  模型设置 →
                </button>
              </header>
              <div className="divide-y divide-border">
                {overview.llm_health.models.length === 0 ? (
                  <p className="px-4 py-4 text-xs text-muted-foreground">近 24 小时无 LLM 调用记录。</p>
                ) : (
                  overview.llm_health.models.map((m) => {
                    const rate1h = m.total_1h > 0 ? Math.round((m.ok_1h / m.total_1h) * 100) : null
                    const rate24h = m.total_24h > 0 ? Math.round((m.ok_24h / m.total_24h) * 100) : null
                    return (
                      <div key={m.model_id} className="space-y-1 px-4 py-2.5 text-xs">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex items-center gap-2">
                            <span
                              className={`size-2 rounded-full ${
                                m.degraded
                                  ? 'bg-destructive'
                                  : m.error_1h > 0
                                    ? 'bg-status-warning'
                                    : 'bg-status-online'
                              }`}
                            />
                            <span className="font-mono font-medium text-foreground">{m.model_id}</span>
                          </div>
                          <div className="flex items-center gap-3 text-[11px] tabular-nums text-muted-foreground">
                            <span>
                              1h: <strong className="text-foreground">{m.ok_1h}/{m.total_1h}</strong>
                              {rate1h !== null ? ` (${rate1h}%)` : ''}
                            </span>
                            <span>
                              24h: <strong className="text-foreground">{m.ok_24h}/{m.total_24h}</strong>
                              {rate24h !== null ? ` (${rate24h}%)` : ''}
                            </span>
                            {m.avg_latency_ms_1h !== null ? (
                              <span>均耗 {formatDurationMs(m.avg_latency_ms_1h)}</span>
                            ) : null}
                          </div>
                        </div>
                        {m.last_error ? (
                          <p className="rounded bg-destructive/8 px-2 py-1 text-[11px] text-destructive">
                            最近报错（{formatRelativeAge(m.last_error_at)}）：{m.last_error}
                          </p>
                        ) : null}
                      </div>
                    )
                  })
                )}
              </div>
            </section>
          </div>

          {/* Right column: Live Activity Feed + Triad + Schedules */}
          <div className="space-y-5">
            {/* Unified Live Activity Feed */}
            <section className="rounded-xl border border-border bg-card">
              <header className="flex items-center justify-between border-b border-border px-4 py-2.5">
                <span className="inline-flex items-center gap-2 text-xs font-medium text-foreground">
                  <Activity size={14} className="text-status-online" />
                  {targetProjSlug ? `项目流转与自进化活动流` : `全局流转与自进化活动流`}
                </span>
                <span className="text-[11px] text-muted-foreground">实时同步</span>
              </header>
              <ul className="max-h-80 divide-y divide-border/70 overflow-y-auto text-xs">
                {filteredActivityFeed.length === 0 ? (
                  <li className="px-4 py-4 text-muted-foreground">暂无近期事件。</li>
                ) : (
                  filteredActivityFeed.map((ev) => (
                    <li key={ev.id} className="px-4 py-2.5">
                      <div className="flex items-start justify-between gap-2">
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span
                              className={`size-1.5 shrink-0 rounded-full ${
                                ev.tone === 'ok'
                                  ? 'bg-status-online'
                                  : ev.tone === 'warn'
                                    ? 'bg-status-warning'
                                    : 'bg-status-running'
                              }`}
                            />
                            <span className="font-medium text-foreground">{sourceLabel(ev.actor)}</span>
                            <span className="rounded bg-muted px-1 py-0.5 text-[10px] text-muted-foreground">
                              {ev.kind === 'triad_run' ? `Triad · ${ev.verb}` : ev.verb}
                            </span>
                            {ev.issue_id ? (
                              <button
                                type="button"
                                onClick={() => onSelectIssue(ev.issue_id!)}
                                className="font-mono text-[11px] text-link hover:underline"
                              >
                                #{ev.issue_id}
                              </button>
                            ) : null}
                          </div>
                          {ev.title ? (
                            <p className="mt-0.5 line-clamp-1 text-foreground/90">{ev.title}</p>
                          ) : null}
                          {ev.note ? (
                            <p className="mt-0.5 line-clamp-2 text-[11px] text-muted-foreground">{ev.note}</p>
                          ) : null}
                        </div>
                        <time className="shrink-0 text-[10.5px] tabular-nums text-muted-foreground">
                          {formatRelativeAge(ev.ts)}
                        </time>
                      </div>
                    </li>
                  ))
                )}
              </ul>
            </section>

            {/* Triad Recent Runs */}
            <section className="rounded-xl border border-border bg-card">
              <header className="flex items-center justify-between border-b border-border px-4 py-2.5">
                <span className="inline-flex items-center gap-2 text-xs font-medium text-foreground">
                  <Sparkles size={14} className="text-violet-500" />
                  Triad 自进化近期记录
                </span>
              </header>
              <ul className="max-h-64 divide-y divide-border/70 overflow-y-auto text-xs">
                {overview.triad.recent_runs.length === 0 ? (
                  <li className="px-4 py-4 text-muted-foreground">暂无 Triad 记录。</li>
                ) : (
                  overview.triad.recent_runs.slice(0, 10).map((run) => (
                    <li key={run.id} className="px-4 py-2">
                      <div className="flex items-center justify-between gap-2">
                        <div className="flex min-w-0 items-center gap-1.5">
                          <span
                            className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                              run.status === 'promoted'
                                ? 'bg-status-online/15 text-status-online'
                                : run.status === 'dropped'
                                  ? 'bg-status-warning/15 text-status-warning'
                                  : 'bg-muted text-muted-foreground'
                            }`}
                          >
                            {run.status}
                          </span>
                          <span className="truncate font-medium text-foreground">{run.agent_id}</span>
                          {run.proposal_kind ? (
                            <span className="rounded bg-muted px-1 text-[10px] text-muted-foreground">
                              {run.proposal_kind}
                            </span>
                          ) : null}
                        </div>
                        <span className="shrink-0 text-[10.5px] tabular-nums text-muted-foreground">
                          {formatRelativeAge(run.updated_at)}
                        </span>
                      </div>
                      <p className="mt-0.5 line-clamp-1 text-[11.5px] text-foreground/85">
                        {run.proposal_title || run.outcome_reason || run.phase}
                      </p>
                    </li>
                  ))
                )}
              </ul>
            </section>

            {/* Active Schedules */}
            <section className="rounded-xl border border-border bg-card">
              <header className="flex items-center justify-between border-b border-border px-4 py-2.5">
                <span className="inline-flex items-center gap-2 text-xs font-medium text-foreground">
                  <Clock size={14} className="text-muted-foreground" />
                  定时调度任务（{overview.background.schedules.length} 个活跃）
                </span>
              </header>
              <ul className="divide-y divide-border/70 text-xs">
                {overview.background.schedules.length === 0 ? (
                  <li className="px-4 py-3 text-muted-foreground">当前仅由事件驱动与自治 Watchdog 驱动，无活跃定时巡检。</li>
                ) : (
                  overview.background.schedules.map((sc) => (
                    <li key={sc.id} className="px-4 py-2">
                      <div className="flex items-center justify-between gap-2">
                        <span className="font-medium text-foreground">{sc.agent_id}</span>
                        <span className="font-mono text-[10.5px] text-muted-foreground">
                          {sc.cron || sc.kind} · 下次 {sc.next_fire_at ? whenShort(sc.next_fire_at) : '-'}
                        </span>
                      </div>
                      <p className="mt-0.5 line-clamp-1 text-[11px] text-muted-foreground">{sc.content}</p>
                    </li>
                  ))
                )}
              </ul>
            </section>
          </div>
        </div>
      </div>
    </div>
  )
}

function NeonRingGauge({
  id,
  label,
  valueText,
  sub,
  percent,
  colorFrom,
  colorTo,
}: {
  id: string
  label: string
  valueText: string
  sub: string
  percent: number
  colorFrom: string
  colorTo: string
}) {
  const clamped = Math.max(0, Math.min(100, percent))
  const r = 24
  const circumference = 2 * Math.PI * r
  const offset = circumference * (1 - clamped / 100)
  const gradId = `cyber-gauge-${id}`
  return (
    <div className="flex items-center gap-3.5 rounded-xl border border-border bg-card px-4 py-3">
      <div className="relative flex size-16 shrink-0 items-center justify-center">
        <svg viewBox="0 0 60 60" className="size-full -rotate-90">
          <defs>
            <linearGradient id={gradId} x1="0%" y1="0%" x2="100%" y2="100%">
              <stop offset="0%" stopColor={colorFrom} />
              <stop offset="100%" stopColor={colorTo} />
            </linearGradient>
          </defs>
          <circle
            cx="30"
            cy="30"
            r={r}
            fill="none"
            stroke="currentColor"
            strokeWidth="5"
            className="text-muted/75"
          />
          <circle
            cx="30"
            cy="30"
            r={r}
            fill="none"
            stroke={`url(#${gradId})`}
            strokeWidth="5"
            strokeLinecap="round"
            strokeDasharray={circumference}
            strokeDashoffset={offset}
          />
        </svg>
        <span className="absolute font-mono text-[11px] font-semibold tabular-nums text-foreground">
          {clamped}%
        </span>
      </div>
      <div className="min-w-0 flex-1">
        <p className="text-[11px] text-muted-foreground">{label}</p>
        <p className="mt-0.5 text-lg font-semibold tracking-tight tabular-nums text-foreground">
          {valueText}
        </p>
        <p className="mt-0.5 truncate text-[11px] text-muted-foreground">{sub}</p>
      </div>
    </div>
  )
}

function MetricCard({
  label,
  value,
  sub,
  tone,
}: {
  label: string
  value: string
  sub: string
  tone: 'ok' | 'warn' | 'error' | 'muted'
}) {
  const valueClass =
    tone === 'ok'
      ? 'text-status-online'
      : tone === 'warn'
        ? 'text-status-warning'
        : tone === 'error'
          ? 'text-destructive'
          : 'text-foreground'
  return (
    <div className="rounded-xl border border-border bg-card px-3.5 py-3">
      <p className="text-[11px] text-muted-foreground">{label}</p>
      <p className={`mt-1 text-xl font-semibold tracking-tight tabular-nums ${valueClass}`}>{value}</p>
      <p className="mt-0.5 truncate text-[11px] text-muted-foreground">{sub}</p>
    </div>
  )
}

export function ModeTabs({
  mode,
  onChange,
  healthDot,
}: {
  mode: KanbanMode
  onChange: (next: KanbanMode) => void
  healthDot?: 'running' | 'warn' | 'error' | null
}) {
  const items: { id: KanbanMode; label: string; icon: ReactNode }[] = [
    { id: 'topology', label: '神经拓扑', icon: <Network size={12} /> },
    { id: 'board', label: '流转看板', icon: <CircleDot size={12} /> },
    { id: 'list', label: '列表', icon: <CircleCheck size={12} /> },
    { id: 'runtime', label: '全局态势', icon: <Activity size={12} /> },
  ]
  return (
    <div className="inline-flex h-7 items-center rounded-md border border-border bg-muted/60 p-0.5">
      {items.map((it) => {
        const activeTab = mode === it.id
        return (
          <button
            key={it.id}
            type="button"
            aria-pressed={activeTab}
            onClick={() => onChange(it.id)}
            className={`inline-flex h-6 items-center gap-1 rounded px-2 text-xs transition-colors ${
              activeTab
                ? 'bg-background font-medium text-foreground shadow-2xs'
                : 'text-muted-foreground hover:text-foreground'
            }`}
          >
            {it.icon}
            <span>{it.label}</span>
            {it.id === 'runtime' && healthDot ? (
              <span
                className={`size-1.5 rounded-full ${
                  healthDot === 'error'
                    ? 'bg-destructive'
                    : healthDot === 'warn'
                      ? 'bg-status-warning'
                      : 'bg-status-online animate-pulse'
                }`}
              />
            ) : null}
          </button>
        )
      })}
    </div>
  )
}

