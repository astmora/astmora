import {
  Activity,
  ArrowUpRight,
  Bot,
  BrainCircuit,
  Cpu,
  FolderKanban,
  Kanban,
  Layers,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Zap,
} from 'lucide-react'
import { useMemo } from 'react'

import type { HubAutonomyStatusResponse, RuntimeOverview, WorkIssue } from '@/api'
import { Face } from '@/face'
import type { KanbanMode } from '@/lib/route-search'
import {
  active as isIssueActive,
  canonicalProjectSlug,
  classifyFlowColumn,
  computeSystemHealth,
  laneLabel,
  projectMonogram,
  projectName,
} from '@/lib/work-issues'

type TrunkSpec = {
  id: string
  d: string
  gradId: string
  endX: number
  endY: number
  dotColor: string
  durationSec: string
  delaySec: string
}

const CIRCUIT_TRUNKS: TrunkSpec[] = [
  {
    id: 'minds',
    d: 'M 600 330 C 510 330, 490 120, 355 120',
    gradId: 'cyber-grad-cyan',
    endX: 355,
    endY: 120,
    dotColor: 'var(--brand)',
    durationSec: '2.6s',
    delaySec: '0s',
  },
  {
    id: 'projects',
    d: 'M 600 330 L 505 330 L 485 314 L 420 314 L 400 330 L 355 330',
    gradId: 'cyber-grad-emerald',
    endX: 355,
    endY: 330,
    dotColor: 'var(--status-online)',
    durationSec: '3.1s',
    delaySec: '-0.8s',
  },
  {
    id: 'agents',
    d: 'M 600 330 C 510 330, 490 540, 355 540',
    gradId: 'cyber-grad-sky',
    endX: 355,
    endY: 540,
    dotColor: 'var(--status-running)',
    durationSec: '2.9s',
    delaySec: '-1.4s',
  },
  {
    id: 'guardrail',
    d: 'M 600 330 C 690 330, 710 120, 845 120',
    gradId: 'cyber-grad-amber',
    endX: 845,
    endY: 120,
    dotColor: 'var(--status-warning)',
    durationSec: '2.7s',
    delaySec: '-0.4s',
  },
  {
    id: 'pipeline',
    d: 'M 600 330 L 695 330 L 715 314 L 780 314 L 800 330 L 845 330',
    gradId: 'cyber-grad-violet',
    endX: 845,
    endY: 330,
    dotColor: '#8b5cf6',
    durationSec: '2.5s',
    delaySec: '-1.1s',
  },
  {
    id: 'llm',
    d: 'M 600 330 C 690 330, 710 540, 845 540',
    gradId: 'cyber-grad-rose',
    endX: 845,
    endY: 540,
    dotColor: 'var(--brand-bright)',
    durationSec: '3.3s',
    delaySec: '-1.8s',
  },
]

const BRAIN_WINDOWS = [
  { id: 'mind-tactical', label: '统筹调度脑', role: '计划与工单派发', accent: 'text-brand' },
  { id: 'mind-ops', label: '守门自愈脑', role: '审批与故障自愈', accent: 'text-status-online' },
  {
    id: 'mind-strategy',
    label: '战略反思脑',
    role: '架构反弯路复盘',
    accent: 'text-violet-600 dark:text-violet-300',
  },
] as const

export function NeuralTopologyView({
  overview,
  hubAutonomy,
  issues,
  selectedProject,
  selectedIssueId,
  onSelectProject,
  onSelectIssue,
  onOpenMode,
  onJumpSession,
  onPulseAutonomy,
  pulsePending = false,
}: {
  overview: RuntimeOverview | null | undefined
  hubAutonomy?: HubAutonomyStatusResponse | null
  issues: WorkIssue[]
  selectedProject: string
  selectedIssueId: number
  onSelectProject: (slug: string) => void
  onSelectIssue: (id: number) => void
  onOpenMode: (mode: KanbanMode) => void
  onJumpSession: (agentId: string, sessionId: string) => void
  onPulseAutonomy: (forcePlan: boolean) => void
  pulsePending?: boolean
}) {
  const health = computeSystemHealth(overview)
  const freezeActive = Boolean(hubAutonomy?.sensor.feature_freeze_active)
  const freezeReasons = hubAutonomy?.sensor.feature_freeze_reasons ?? []
  const dirtyLimit = hubAutonomy?.policy.max_dirty_files_before_freeze ?? 50
  const dirtyDebts = hubAutonomy?.sensor.dirty_repo_debts ?? []

  const orderedProjects = useMemo(() => {
    return [...(overview?.projects ?? [])]
      .sort((a, b) => {
        if (b.active_run_count !== a.active_run_count) return b.active_run_count - a.active_run_count
        if (b.open_issue_count !== a.open_issue_count) return b.open_issue_count - a.open_issue_count
        if (b.open_task_count !== a.open_task_count) return b.open_task_count - a.open_task_count
        return (a.name || a.slug).localeCompare(b.name || b.slug, 'zh-CN')
      })
      .slice(0, 5)
  }, [overview?.projects])

  const orderedAgents = useMemo(() => {
    const list = overview?.agents ?? []
    return [...list]
      .sort((a, b) => {
        const aLive = a.running || a.triad_active ? 1 : 0
        const bLive = b.running || b.triad_active ? 1 : 0
        if (bLive !== aLive) return bLive - aLive
        if (a.id === 'intelligence-hub') return -1
        if (b.id === 'intelligence-hub') return 1
        return a.name.localeCompare(b.name, 'zh-CN')
      })
      .slice(0, 5)
  }, [overview?.agents])

  const flowStats = useMemo(() => {
    const rtMap = overview?.issue_runtime ?? {}
    let todo = 0
    let inProgress = overview?.live_runs?.length ?? 0
    let inReview = 0
    let done = 0
    const activeItems: WorkIssue[] = []
    for (const item of issues) {
      const col = classifyFlowColumn(item, rtMap[String(item.id)])
      if (col === 'todo') todo += 1
      else if (col === 'in_progress') inProgress += 1
      else if (col === 'in_review') inReview += 1
      else done += 1
      if (isIssueActive(item.status)) activeItems.push(item)
    }
    activeItems.sort((a, b) => {
      const aActive = rtMap[String(a.id)]?.active ? 1 : 0
      const bActive = rtMap[String(b.id)]?.active ? 1 : 0
      if (aActive !== bActive) return bActive - aActive
      return b.updatedAt.localeCompare(a.updatedAt) || b.id - a.id
    })
    return {
      todo,
      inProgress,
      inReview,
      done,
      spotlight: activeItems.slice(0, 3),
    }
  }, [issues, overview?.issue_runtime, overview?.live_runs?.length])

  const modelStats = useMemo(() => {
    const models = overview?.llm_health.models ?? []
    let total = 0
    let ok = 0
    for (const m of models) {
      total += m.total_1h
      ok += m.ok_1h
    }
    const successPct = total > 0 ? Math.round((ok / total) * 100) : 100
    const degraded = models.filter((m) => m.degraded).length
    return { models: models.slice(0, 4), total, ok, successPct, degraded }
  }, [overview?.llm_health.models])

  const totalAgents = overview?.agents.length ?? 0
  const runningAgentsCount = (overview?.agents ?? []).filter((a) => a.running || a.triad_active).length
  const hubAgent = (overview?.agents ?? []).find((a) => a.id === 'intelligence-hub')
  const ringCircumference = 2 * Math.PI * 22
  const ringOffset = ringCircumference * (1 - Math.max(0, Math.min(100, modelStats.successPct)) / 100)

  return (
    <div
      className="cyber-stage relative flex min-h-0 flex-1 overflow-y-auto px-4 py-5 text-foreground md:px-6"
      aria-label="神经电路拓扑视图"
    >
      <div className="relative mx-auto flex min-h-[640px] w-full max-w-[1380px] flex-col justify-center">
        {/* Background Live SVG PCB Circuit Layer (Desktop 3-col layout) */}
        <svg
          aria-hidden="true"
          viewBox="0 0 1200 660"
          preserveAspectRatio="none"
          className="pointer-events-none absolute inset-0 hidden h-full w-full lg:block"
        >
          <defs>
            <filter id="cyber-glow" x="-25%" y="-25%" width="150%" height="150%">
              <feGaussianBlur stdDeviation="4.5" result="blur" />
              <feMerge>
                <feMergeNode in="blur" />
                <feMergeNode in="SourceGraphic" />
              </feMerge>
            </filter>
            <linearGradient id="cyber-grad-cyan" x1="100%" y1="50%" x2="0%" y2="0%">
              <stop offset="0%" stopColor="var(--status-running)" />
              <stop offset="100%" stopColor="var(--brand)" />
            </linearGradient>
            <linearGradient id="cyber-grad-emerald" x1="100%" y1="50%" x2="0%" y2="50%">
              <stop offset="0%" stopColor="var(--brand)" />
              <stop offset="100%" stopColor="var(--status-online)" />
            </linearGradient>
            <linearGradient id="cyber-grad-sky" x1="100%" y1="0%" x2="0%" y2="100%">
              <stop offset="0%" stopColor="var(--brand-bright)" />
              <stop offset="100%" stopColor="var(--status-running)" />
            </linearGradient>
            <linearGradient id="cyber-grad-amber" x1="0%" y1="50%" x2="100%" y2="0%">
              <stop offset="0%" stopColor="var(--brand)" />
              <stop offset="100%" stopColor="var(--status-warning)" />
            </linearGradient>
            <linearGradient id="cyber-grad-violet" x1="0%" y1="50%" x2="100%" y2="50%">
              <stop offset="0%" stopColor="var(--status-running)" />
              <stop offset="100%" stopColor="#8b5cf6" />
            </linearGradient>
            <linearGradient id="cyber-grad-rose" x1="0%" y1="0%" x2="100%" y2="100%">
              <stop offset="0%" stopColor="#8b5cf6" />
              <stop offset="100%" stopColor="var(--brand)" />
            </linearGradient>
          </defs>

          {/* Vertical Center Spines */}
          <path
            d="M 600 330 L 600 84"
            fill="none"
            stroke="var(--brand)"
            strokeOpacity={0.35}
            strokeWidth={1.5}
            strokeDasharray="4 6"
          />
          <path
            d="M 600 330 L 600 578"
            fill="none"
            stroke="#8b5cf6"
            strokeOpacity={0.35}
            strokeWidth={1.5}
            strokeDasharray="4 6"
          />
          <circle cx={600} cy={84} r={4.5} fill="var(--brand)" filter="url(#cyber-glow)" />
          <circle cx={600} cy={578} r={4.5} fill="#8b5cf6" filter="url(#cyber-glow)" />

          {CIRCUIT_TRUNKS.map((trunk) => (
            <g key={trunk.id}>
              <path
                d={trunk.d}
                fill="none"
                stroke={`url(#${trunk.gradId})`}
                strokeWidth={9}
                strokeLinecap="round"
                className="cyber-trunk-bloom"
                filter="url(#cyber-glow)"
              />
              <path
                d={trunk.d}
                fill="none"
                stroke={`url(#${trunk.gradId})`}
                strokeWidth={2}
                strokeLinecap="round"
                className="cyber-trunk-line"
              />
              <path
                d={trunk.d}
                fill="none"
                stroke={trunk.dotColor}
                strokeWidth={2.8}
                strokeLinecap="round"
                strokeDasharray="16 164"
                className="cyber-beam-animate"
                style={{
                  animationDuration: trunk.durationSec,
                  animationDelay: trunk.delaySec,
                }}
              />
              <circle cx={trunk.endX} cy={trunk.endY} r={4.5} fill={trunk.dotColor} filter="url(#cyber-glow)" />
            </g>
          ))}
        </svg>

        {/* 3-Column Balanced Topology Grid */}
        <div className="relative z-10 grid items-center gap-4 lg:grid-cols-[minmax(0,1fr)_300px_minmax(0,1fr)] lg:gap-6">
          {/* LEFT DOMAIN CLUSTERS */}
          <div className="space-y-4">
            {/* 1. Three Mind Cores */}
            <section
              aria-label="三常驻脑节点"
              className="cyber-card rounded-2xl border border-brand/25 p-3.5"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <span className="inline-flex size-6 items-center justify-center rounded-lg border border-brand/35 bg-brand/12 text-brand">
                    <BrainCircuit size={14} />
                  </span>
                  <h2 className="text-xs font-semibold tracking-wide text-foreground">
                    三常驻脑 · MIND CORES
                  </h2>
                </div>
                {hubAutonomy ? (
                  <span className="rounded-full border border-brand/30 bg-brand/10 px-2 py-0.5 font-mono text-[10.5px] tabular-nums text-brand">
                    配额 {hubAutonomy.state.cycles_today}/{hubAutonomy.policy.max_daily_cycles}
                  </span>
                ) : null}
              </div>

              <div className="mt-2.5 grid gap-1.5 sm:grid-cols-3 lg:grid-cols-1 xl:grid-cols-3">
                {BRAIN_WINDOWS.map((brain) => {
                  const isActiveBrain = hubAutonomy?.active_run?.session_id === brain.id
                  return (
                    <button
                      key={brain.id}
                      type="button"
                      onClick={() => onJumpSession('intelligence-hub', brain.id)}
                      className={`group flex flex-col items-start rounded-xl border px-2.5 py-2 text-left transition-all ${
                        isActiveBrain
                          ? 'border-brand/60 bg-brand/12 shadow-xs'
                          : 'border-border bg-background/75 hover:border-brand/45 hover:bg-accent/70'
                      }`}
                    >
                      <div className="flex w-full items-center justify-between gap-1">
                        <span className={`text-[11.5px] font-medium ${brain.accent}`}>{brain.label}</span>
                        {isActiveBrain ? (
                          <span className="size-2 animate-ping rounded-full bg-brand" />
                        ) : (
                          <ArrowUpRight size={11} className="text-muted-foreground transition-colors group-hover:text-brand" />
                        )}
                      </div>
                      <span className="mt-0.5 text-[10px] text-muted-foreground">{brain.role}</span>
                    </button>
                  )
                })}
              </div>
            </section>

            {/* 2. Active Project Matrix */}
            <section
              aria-label="活跃项目矩阵"
              className="cyber-card rounded-2xl border border-status-online/25 p-3.5"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <span className="inline-flex size-6 items-center justify-center rounded-lg border border-status-online/35 bg-status-online/12 text-status-online">
                    <FolderKanban size={14} />
                  </span>
                  <h2 className="text-xs font-semibold tracking-wide text-foreground">
                    活跃项目矩阵 · PROJECTS
                  </h2>
                </div>
                <span className="font-mono text-[10.5px] tabular-nums text-status-online">
                  {overview?.projects?.length ?? 0} 个工作区
                </span>
              </div>

              <div className="mt-2.5 space-y-1.5">
                {orderedProjects.length === 0 ? (
                  <p className="py-2 text-center text-[11px] text-muted-foreground">等待项目摘要同步…</p>
                ) : (
                  orderedProjects.map((p) => {
                    const isSelected =
                      selectedProject !== '' &&
                      canonicalProjectSlug(selectedProject) === canonicalProjectSlug(p.slug)
                    const count = p.open_issue_count > 0 ? p.open_issue_count : p.open_task_count
                    const ratio = Math.min(100, Math.max(8, count * 6))
                    return (
                      <button
                        key={p.slug}
                        type="button"
                        onClick={() => onSelectProject(isSelected ? '' : p.slug)}
                        className={`flex w-full items-center gap-2.5 rounded-xl border px-2.5 py-1.5 text-left transition-all ${
                          isSelected
                            ? 'border-status-online/65 bg-status-online/12 shadow-xs'
                            : 'border-border bg-background/75 hover:border-status-online/45 hover:bg-accent/70'
                        }`}
                      >
                        <span className="inline-flex size-6 shrink-0 items-center justify-center rounded-md border border-status-online/30 bg-status-online/10 font-mono text-[10px] font-semibold text-status-online">
                          {projectMonogram(p.name || p.slug)}
                        </span>
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center justify-between gap-2 text-[11.5px]">
                            <span className="truncate font-medium text-foreground">{p.name || p.slug}</span>
                            <span className="shrink-0 font-mono text-[10.5px] tabular-nums text-status-online">
                              {p.active_run_count > 0 ? `LIVE ${p.active_run_count}` : `${count} 工单`}
                            </span>
                          </div>
                          <div className="mt-1 h-1 overflow-hidden rounded-full bg-muted">
                            <div
                              className="h-full rounded-full bg-gradient-to-r from-brand to-status-running"
                              style={{ width: `${ratio}%` }}
                            />
                          </div>
                        </div>
                      </button>
                    )
                  })
                )}
              </div>
            </section>

            {/* 3. Agent Fleet */}
            <section
              aria-label="智能体舰队"
              className="cyber-card rounded-2xl border border-status-running/25 p-3.5"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <span className="inline-flex size-6 items-center justify-center rounded-lg border border-status-running/35 bg-status-running/12 text-status-running">
                    <Bot size={14} />
                  </span>
                  <h2 className="text-xs font-semibold tracking-wide text-foreground">
                    智能体舰队 · AGENTS
                  </h2>
                </div>
                <span className="font-mono text-[10.5px] tabular-nums text-status-running">
                  {runningAgentsCount}/{totalAgents} 活跃
                </span>
              </div>

              <div className="mt-2.5 flex flex-wrap gap-1.5">
                {orderedAgents.map((ag) => {
                  const label = ag.nickname?.trim() || ag.name
                  const isLive = ag.running || ag.triad_active
                  return (
                    <button
                      key={ag.id}
                      type="button"
                      onClick={() => onJumpSession(ag.id, 'main')}
                      title={`${label} · ${ag.model}`}
                      className={`inline-flex max-w-full items-center gap-1.5 rounded-lg border px-2 py-1 text-[11px] transition-all ${
                        isLive
                          ? 'border-status-running/60 bg-status-running/12 text-foreground shadow-xs'
                          : 'border-border bg-background/75 text-foreground/90 hover:border-status-running/45 hover:bg-accent/70'
                      }`}
                    >
                      <Face name={label} seed={ag.id} className="size-4 text-[8px]" />
                      <span className="max-w-[6.5rem] truncate font-medium">{label}</span>
                      <span className="rounded bg-muted px-1 font-mono text-[9.5px] text-muted-foreground">
                        {ag.model}
                      </span>
                    </button>
                  )
                })}
              </div>
            </section>
          </div>

          {/* CENTER: CENTRAL AI ENGINE CORE */}
          <div className="flex flex-col items-center justify-center py-3">
            <div className="relative flex size-56 items-center justify-center">
              <div
                className="cyber-core-pulse pointer-events-none absolute inset-2 rounded-full blur-xl"
                style={{
                  background:
                    'radial-gradient(circle, color-mix(in srgb, var(--brand) 28%, transparent) 0%, color-mix(in srgb, var(--status-running) 14%, transparent) 60%, transparent 100%)',
                }}
              />

              <svg
                aria-hidden="true"
                viewBox="0 0 220 220"
                className="cyber-orbit-spin pointer-events-none absolute inset-0 size-full"
              >
                <defs>
                  <linearGradient id="cyber-ring-grad" x1="0%" y1="0%" x2="100%" y2="100%">
                    <stop offset="0%" stopColor="var(--brand)" />
                    <stop offset="50%" stopColor="var(--status-running)" />
                    <stop offset="100%" stopColor="#8b5cf6" />
                  </linearGradient>
                </defs>
                <circle
                  cx="110"
                  cy="110"
                  r="102"
                  fill="none"
                  stroke="url(#cyber-ring-grad)"
                  strokeWidth="1.5"
                  strokeDasharray="12 8 3 8"
                  opacity="0.72"
                />
              </svg>

              <svg
                aria-hidden="true"
                viewBox="0 0 220 220"
                className="cyber-orbit-spin-rev pointer-events-none absolute inset-0 size-full"
              >
                <circle
                  cx="110"
                  cy="110"
                  r="86"
                  fill="none"
                  stroke="var(--status-running)"
                  strokeWidth="2"
                  strokeDasharray="38 22 10 22"
                  opacity="0.52"
                />
              </svg>

              <button
                type="button"
                onClick={() => onJumpSession('intelligence-hub', 'main')}
                title="点击打开智能中枢主对话"
                className="cyber-core-sphere group relative flex size-36 flex-col items-center justify-center rounded-full border border-brand/45 p-3 text-center transition-transform hover:scale-[1.03]"
              >
                <span className="text-[9.5px] font-semibold tracking-[0.2em] text-brand">
                  CENTRAL ENGINE
                </span>
                <span className="mt-0.5 text-sm font-bold tracking-wide text-foreground">
                  智能中枢
                </span>
                <span
                  className={`mt-1.5 inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10px] font-medium ${
                    health.level === 'running'
                      ? 'border-status-online/40 bg-status-online/15 text-status-online'
                      : health.level === 'degraded' || health.level === 'stalled'
                        ? 'border-status-warning/40 bg-status-warning/15 text-status-warning'
                        : 'border-brand/35 bg-brand/10 text-brand'
                  }`}
                >
                  <span
                    className={`size-1.5 rounded-full ${
                      health.level === 'running'
                        ? 'animate-pulse bg-status-online'
                        : health.level === 'degraded' || health.level === 'stalled'
                          ? 'animate-pulse bg-status-warning'
                          : 'bg-brand'
                    }`}
                  />
                  {health.label}
                </span>
                <span className="mt-1 font-mono text-[9.5px] text-muted-foreground">
                  {hubAgent?.model ?? overview?.default_model ?? 'astmora-hub'}
                </span>
              </button>
            </div>

            <div className="mt-1 flex flex-wrap items-center justify-center gap-2 text-[11px]">
              <span className="rounded-full border border-border bg-card/85 px-2.5 py-0.5 font-mono tabular-nums text-foreground">
                泳道 {overview?.autonomy.active_lanes.length ?? 0}/
                {overview?.autonomy.max_parallel_engineering ?? 3}
              </span>
              <span className="rounded-full border border-border bg-card/85 px-2.5 py-0.5 font-mono tabular-nums text-muted-foreground">
                回合 {overview?.runtime.active_turns ?? 0}
              </span>
            </div>

            <div className="mt-3 flex flex-wrap items-center justify-center gap-1.5">
              <button
                type="button"
                disabled={pulsePending || overview?.runtime.draining}
                onClick={() => onPulseAutonomy(false)}
                className="inline-flex h-7 items-center gap-1 rounded-full border border-brand/40 bg-brand/12 px-3 text-[11px] font-medium text-brand transition-colors hover:bg-brand/20 disabled:opacity-45"
              >
                <Zap size={11} />
                <span>{pulsePending ? '调度中…' : '唤醒调度'}</span>
              </button>
              <button
                type="button"
                disabled={pulsePending || overview?.runtime.draining}
                onClick={() => onPulseAutonomy(true)}
                className="inline-flex h-7 items-center gap-1 rounded-full border border-violet-500/35 bg-violet-500/12 px-3 text-[11px] font-medium text-violet-600 transition-colors hover:bg-violet-500/20 disabled:opacity-45 dark:text-violet-300"
              >
                <Sparkles size={11} />
                <span>推演计划</span>
              </button>
              <button
                type="button"
                onClick={() => onOpenMode('board')}
                className="inline-flex h-7 items-center gap-1 rounded-full border border-border bg-card px-2.5 text-[11px] text-foreground transition-colors hover:border-brand/45 hover:bg-accent"
              >
                <Kanban size={11} />
                <span>看板</span>
              </button>
            </div>
          </div>

          {/* RIGHT DOMAIN CLUSTERS */}
          <div className="space-y-4">
            {/* 4. Guardrail & Feature Freeze */}
            <section
              aria-label="架构防弯路门禁"
              className={`cyber-card rounded-2xl border p-3.5 ${
                freezeActive ? 'border-status-warning/40' : 'border-status-online/25'
              }`}
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <span
                    className={`inline-flex size-6 items-center justify-center rounded-lg border ${
                      freezeActive
                        ? 'border-status-warning/40 bg-status-warning/15 text-status-warning'
                        : 'border-status-online/35 bg-status-online/12 text-status-online'
                    }`}
                  >
                    {freezeActive ? <ShieldAlert size={14} /> : <ShieldCheck size={14} />}
                  </span>
                  <h2 className="text-xs font-semibold tracking-wide text-foreground">
                    架构防弯路门禁 · GUARDRAIL
                  </h2>
                </div>
                <button
                  type="button"
                  onClick={() => onOpenMode('runtime')}
                  className={`rounded-full border px-2 py-0.5 text-[10px] font-semibold transition-opacity hover:opacity-85 ${
                    freezeActive
                      ? 'border-status-warning/45 bg-status-warning/15 text-status-warning'
                      : 'border-status-online/40 bg-status-online/12 text-status-online'
                  }`}
                >
                  {freezeActive ? 'FEATURE FREEZE' : '门禁正常'}
                </button>
              </div>

              <div className="mt-2.5 space-y-2 text-[11px]">
                {freezeReasons.length > 0 ? (
                  <p className="line-clamp-2 text-status-warning">{freezeReasons.join('；')}</p>
                ) : (
                  <p className="text-muted-foreground">未检测到高危脏树或阻断级故障，探索链路正常放行。</p>
                )}

                <div className="flex flex-wrap items-center gap-1.5">
                  {dirtyDebts.slice(0, 4).map((d) => {
                    const over = d.dirty_files > dirtyLimit
                    return (
                      <span
                        key={d.repo}
                        className={`rounded-md border px-1.5 py-0.5 font-mono text-[10px] tabular-nums ${
                          over
                            ? 'border-status-warning/45 bg-status-warning/15 text-status-warning'
                            : 'border-border bg-background/75 text-muted-foreground'
                        }`}
                      >
                        {d.repo}: {d.dirty_files}/{dirtyLimit}
                      </span>
                    )
                  })}
                  <span className="ms-auto font-mono text-[10px] text-muted-foreground">
                    连续退避 {hubAutonomy?.state.consecutive_error_cycles ?? 0}
                  </span>
                </div>
              </div>
            </section>

            {/* 5. Live Issue Pipeline */}
            <section
              aria-label="任务流转漏斗"
              className="cyber-card rounded-2xl border border-violet-500/25 p-3.5"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <span className="inline-flex size-6 items-center justify-center rounded-lg border border-violet-500/35 bg-violet-500/12 text-violet-600 dark:text-violet-300">
                    <Layers size={14} />
                  </span>
                  <h2 className="text-xs font-semibold tracking-wide text-foreground">
                    任务流转漏斗 · PIPELINE
                  </h2>
                </div>
                <button
                  type="button"
                  onClick={() => onOpenMode('list')}
                  className="text-[10.5px] text-violet-600 hover:underline dark:text-violet-300"
                >
                  列表视图 →
                </button>
              </div>

              <div className="mt-2.5 grid grid-cols-4 gap-1.5 text-center">
                {[
                  ['待分派', flowStats.todo, 'text-status-running border-status-running/25 bg-status-running/10'],
                  ['执行中', flowStats.inProgress, 'text-status-warning border-status-warning/25 bg-status-warning/10'],
                  ['待验收', flowStats.inReview, 'text-violet-600 dark:text-violet-300 border-violet-500/30 bg-violet-500/10'],
                  ['已收口', flowStats.done, 'text-status-online border-status-online/25 bg-status-online/10'],
                ].map(([label, val, cls]) => (
                  <button
                    key={String(label)}
                    type="button"
                    onClick={() => onOpenMode('board')}
                    className={`rounded-lg border px-1.5 py-1.5 transition-transform hover:scale-[1.02] ${cls}`}
                  >
                    <div className="font-mono text-sm font-semibold tabular-nums">{val}</div>
                    <div className="text-[10px] opacity-85">{label}</div>
                  </button>
                ))}
              </div>

              <div className="mt-2.5 space-y-1.5">
                {flowStats.spotlight.length === 0 ? (
                  <p className="py-1 text-center text-[11px] text-muted-foreground">当前无在途工单</p>
                ) : (
                  flowStats.spotlight.map((item) => {
                    const rt = overview?.issue_runtime[String(item.id)]
                    const isSel = selectedIssueId === item.id
                    return (
                      <button
                        key={item.id}
                        type="button"
                        onClick={() => onSelectIssue(item.id)}
                        className={`flex w-full items-center gap-2 rounded-xl border px-2.5 py-1.5 text-left text-[11px] transition-all ${
                          isSel
                            ? 'border-violet-500/65 bg-violet-500/15 shadow-xs'
                            : 'border-border bg-background/75 hover:border-violet-500/45 hover:bg-accent/70'
                        }`}
                      >
                        <span className="shrink-0 font-mono text-[10.5px] font-semibold text-violet-600 dark:text-violet-300">
                          #{item.id}
                        </span>
                        <span className="shrink-0 rounded border border-violet-500/25 bg-violet-500/10 px-1 py-0.2 text-[9.5px] text-violet-700 dark:text-violet-200">
                          {laneLabel(rt?.lane)}
                        </span>
                        <span className="min-w-0 flex-1 truncate text-foreground">{item.title}</span>
                        {item.project ? (
                          <span className="hidden shrink-0 text-[10px] text-muted-foreground sm:inline">
                            {projectName(item.project)}
                          </span>
                        ) : null}
                      </button>
                    )
                  })
                )}
              </div>
            </section>

            {/* 6. Model Health & Triad Evolution */}
            <section
              aria-label="模型健康与 Triad 进化"
              className="cyber-card rounded-2xl border border-brand-bright/25 p-3.5"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <span className="inline-flex size-6 items-center justify-center rounded-lg border border-brand/35 bg-brand/12 text-brand">
                    <Cpu size={14} />
                  </span>
                  <h2 className="text-xs font-semibold tracking-wide text-foreground">
                    模型健康与进化 · TELEMETRY
                  </h2>
                </div>
                <span className="inline-flex items-center gap-1 rounded-full border border-brand/30 bg-brand/10 px-2 py-0.5 font-mono text-[10px] text-brand">
                  <Activity size={10} />
                  Triad 24h +{overview?.triad.last_24h.promoted ?? 0}
                </span>
              </div>

              <div className="mt-2.5 flex items-center gap-3">
                <div className="relative flex size-14 shrink-0 items-center justify-center">
                  <svg viewBox="0 0 56 56" className="size-full -rotate-90">
                    <defs>
                      <linearGradient id="cyber-mini-ring" x1="0%" y1="0%" x2="100%" y2="100%">
                        <stop
                          offset="0%"
                          stopColor={modelStats.degraded > 0 ? 'var(--destructive)' : 'var(--status-online)'}
                        />
                        <stop
                          offset="100%"
                          stopColor={modelStats.degraded > 0 ? 'var(--status-warning)' : 'var(--status-running)'}
                        />
                      </linearGradient>
                    </defs>
                    <circle
                      cx="28"
                      cy="28"
                      r="22"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="5"
                      className="text-muted/80"
                    />
                    <circle
                      cx="28"
                      cy="28"
                      r="22"
                      fill="none"
                      stroke="url(#cyber-mini-ring)"
                      strokeWidth="5"
                      strokeLinecap="round"
                      strokeDasharray={ringCircumference}
                      strokeDashoffset={ringOffset}
                    />
                  </svg>
                  <span className="absolute font-mono text-[11px] font-bold tabular-nums text-foreground">
                    {modelStats.successPct}%
                  </span>
                </div>

                <div className="flex min-w-0 flex-1 flex-wrap gap-1.5">
                  {modelStats.models.length === 0 ? (
                    <span className="text-[11px] text-muted-foreground">近 1h 暂无模型调用采样</span>
                  ) : (
                    modelStats.models.map((m) => {
                      const pct = m.total_1h > 0 ? Math.round((m.ok_1h / m.total_1h) * 100) : 100
                      return (
                        <span
                          key={m.model_id}
                          title={m.last_error || `${m.ok_1h}/${m.total_1h} 成功`}
                          className={`inline-flex items-center gap-1 rounded-lg border px-2 py-1 font-mono text-[10.5px] ${
                            m.degraded
                              ? 'border-destructive/45 bg-destructive/12 text-destructive'
                              : 'border-border bg-background/75 text-foreground'
                          }`}
                        >
                          <span
                            className={`size-1.5 rounded-full ${
                              m.degraded ? 'bg-destructive' : 'bg-status-online'
                            }`}
                          />
                          <span>{m.model_id}</span>
                          <span className="text-muted-foreground">{pct}%</span>
                        </span>
                      )
                    })
                  )}
                </div>
              </div>
            </section>
          </div>
        </div>
      </div>
    </div>
  )
}
