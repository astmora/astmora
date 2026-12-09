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
import { useEffect, useMemo, useState, type CSSProperties } from 'react'

import type { HubAutonomyStatusResponse, RuntimeOverview, WorkIssue } from '@/api'
import {
  TopologyChatPane,
  type TopologyChatTargetOption,
} from '@/components/kanban/topology-chat-pane'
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
  companionD: string
  vias: ReadonlyArray<readonly [number, number]>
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
    d: 'M 600 315 L 510 225 L 470 225 L 363 118 L 340 118',
    companionD: 'M 600 307 L 514 218 L 473 218 L 366 111 L 340 111',
    vias: [
      [510, 225],
      [470, 225],
      [363, 118],
    ],
    gradId: 'cyber-grad-cyan',
    endX: 340,
    endY: 118,
    dotColor: '#22d3ee',
    durationSec: '2.5s',
    delaySec: '0s',
  },
  {
    id: 'projects',
    d: 'M 600 315 L 518 315 L 498 295 L 424 295 L 404 315 L 340 315',
    companionD: 'M 600 323 L 515 323 L 495 303 L 427 303 L 407 323 L 340 323',
    vias: [
      [498, 295],
      [424, 295],
    ],
    gradId: 'cyber-grad-emerald',
    endX: 340,
    endY: 315,
    dotColor: '#2dd4bf',
    durationSec: '2.9s',
    delaySec: '-0.8s',
  },
  {
    id: 'agents',
    d: 'M 600 315 L 508 407 L 468 407 L 357 518 L 340 518',
    companionD: 'M 600 323 L 504 414 L 465 414 L 354 525 L 340 525',
    vias: [
      [508, 407],
      [468, 407],
      [357, 518],
    ],
    gradId: 'cyber-grad-sky',
    endX: 340,
    endY: 518,
    dotColor: '#38bdf8',
    durationSec: '2.7s',
    delaySec: '-1.4s',
  },
  {
    id: 'guardrail',
    d: 'M 600 315 L 690 225 L 730 225 L 837 118 L 860 118',
    companionD: 'M 600 307 L 686 218 L 727 218 L 834 111 L 860 111',
    vias: [
      [690, 225],
      [730, 225],
      [837, 118],
    ],
    gradId: 'cyber-grad-amber',
    endX: 860,
    endY: 118,
    dotColor: 'var(--status-warning)',
    durationSec: '2.6s',
    delaySec: '-0.4s',
  },
  {
    id: 'pipeline',
    d: 'M 600 315 L 682 315 L 702 295 L 776 295 L 796 315 L 860 315',
    companionD: 'M 600 323 L 685 323 L 705 303 L 773 303 L 793 323 L 860 323',
    vias: [
      [702, 295],
      [776, 295],
    ],
    gradId: 'cyber-grad-violet',
    endX: 860,
    endY: 315,
    dotColor: '#a855f7',
    durationSec: '2.4s',
    delaySec: '-1.1s',
  },
  {
    id: 'llm',
    d: 'M 600 315 L 692 407 L 732 407 L 843 518 L 860 518',
    companionD: 'M 600 323 L 696 414 L 735 414 L 846 525 L 860 525',
    vias: [
      [692, 407],
      [732, 407],
      [843, 518],
    ],
    gradId: 'cyber-grad-rose',
    endX: 860,
    endY: 518,
    dotColor: '#f472b6',
    durationSec: '3.1s',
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
  const [chatTarget, setChatTarget] = useState<{ agentId: string; sessionId: string }>({
    agentId: 'intelligence-hub',
    sessionId: 'main',
  })
  const [chatOpen, setChatOpen] = useState(false)
  const [hasOpenedChat, setHasOpenedChat] = useState(false)
  const [chatExpanded, setChatExpanded] = useState(false)
  const [chatStreaming, setChatStreaming] = useState(false)
  const [autoFocusTick, setAutoFocusTick] = useState(0)
  const [prefillRequest, setPrefillRequest] = useState<{ text: string; nonce: number } | null>(null)

  // Docked = chat occupies the center column in-flow (never overlays side modules).
  const chatDocked = hasOpenedChat && chatOpen && !chatExpanded

  useEffect(() => {
    if (!chatOpen) return
    const onKeyDown = (e: globalThis.KeyboardEvent) => {
      if (e.key !== 'Escape') return
      if (chatExpanded) setChatExpanded(false)
      else setChatOpen(false)
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [chatOpen, chatExpanded])

  const wakeChat = (
    nextTarget?: { agentId: string; sessionId: string },
    prefillText?: string,
  ) => {
    if (nextTarget) {
      setChatTarget(nextTarget)
    }
    setHasOpenedChat(true)
    setChatOpen(true)
    if (prefillText && prefillText.trim()) {
      setPrefillRequest({ text: prefillText, nonce: Date.now() })
    } else {
      setAutoFocusTick((n) => n + 1)
    }
  }

  const energizedTrunkId = useMemo(() => {
    if (!chatOpen) return ''
    if (chatTarget.agentId === 'intelligence-hub') {
      return chatTarget.sessionId.startsWith('mind-') ? 'minds' : ''
    }
    return 'agents'
  }, [chatOpen, chatTarget.agentId, chatTarget.sessionId])

  const hudDegreeTicks = useMemo(
    () => Array.from({ length: 36 }, (_, idx) => idx * 10),
    [],
  )

  const chatTargetOptions = useMemo<TopologyChatTargetOption[]>(() => {
    const opts: TopologyChatTargetOption[] = [
      {
        key: 'intelligence-hub::main',
        agentId: 'intelligence-hub',
        sessionId: 'main',
        label: '智能中枢 · 主对话',
        badge: hubAgent?.model,
      },
      {
        key: 'intelligence-hub::mind-tactical',
        agentId: 'intelligence-hub',
        sessionId: 'mind-tactical',
        label: '统筹调度脑',
        badge: '计划/派发',
      },
      {
        key: 'intelligence-hub::mind-ops',
        agentId: 'intelligence-hub',
        sessionId: 'mind-ops',
        label: '守门自愈脑',
        badge: '审批/自愈',
      },
      {
        key: 'intelligence-hub::mind-strategy',
        agentId: 'intelligence-hub',
        sessionId: 'mind-strategy',
        label: '战略反思脑',
        badge: '架构反思',
      },
    ]
    for (const ag of overview?.agents ?? []) {
      if (ag.id === 'intelligence-hub') continue
      opts.push({
        key: `${ag.id}::main`,
        agentId: ag.id,
        sessionId: 'main',
        label: ag.nickname?.trim() || ag.name,
        badge: ag.model,
      })
    }
    return opts
  }, [hubAgent?.model, overview?.agents])

  const activeAgentObj = (overview?.agents ?? []).find((a) => a.id === chatTarget.agentId)
  const activeAgentLabel =
    chatTarget.agentId === 'intelligence-hub'
      ? BRAIN_WINDOWS.find((b) => b.id === chatTarget.sessionId)?.label ?? '智能中枢'
      : activeAgentObj?.nickname?.trim() || activeAgentObj?.name || chatTarget.agentId
  const activeSessionLabel =
    chatTarget.sessionId === 'main'
      ? '主对话'
      : BRAIN_WINDOWS.find((b) => b.id === chatTarget.sessionId)?.label ?? chatTarget.sessionId
  const activeModelLabel = activeAgentObj?.model || hubAgent?.model || overview?.default_model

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
          viewBox="0 0 1200 680"
          preserveAspectRatio="none"
          className="pointer-events-none absolute inset-0 hidden h-full w-full lg:block"
        >
          <defs>
            <filter id="cyber-glow" x="-30%" y="-30%" width="160%" height="160%">
              <feGaussianBlur stdDeviation="5" result="blur" />
              <feMerge>
                <feMergeNode in="blur" />
                <feMergeNode in="SourceGraphic" />
              </feMerge>
            </filter>
            <linearGradient id="cyber-grad-cyan" x1="100%" y1="50%" x2="0%" y2="0%">
              <stop offset="0%" stopColor="#38bdf8" />
              <stop offset="100%" stopColor="#22d3ee" />
            </linearGradient>
            <linearGradient id="cyber-grad-emerald" x1="100%" y1="50%" x2="0%" y2="50%">
              <stop offset="0%" stopColor="#22d3ee" />
              <stop offset="100%" stopColor="#2dd4bf" />
            </linearGradient>
            <linearGradient id="cyber-grad-sky" x1="100%" y1="0%" x2="0%" y2="100%">
              <stop offset="0%" stopColor="#a855f7" />
              <stop offset="100%" stopColor="#38bdf8" />
            </linearGradient>
            <linearGradient id="cyber-grad-amber" x1="0%" y1="50%" x2="100%" y2="0%">
              <stop offset="0%" stopColor="#22d3ee" />
              <stop offset="100%" stopColor={freezeActive ? '#fbbf24' : '#2dd4bf'} />
            </linearGradient>
            <linearGradient id="cyber-grad-violet" x1="0%" y1="50%" x2="100%" y2="50%">
              <stop offset="0%" stopColor="#38bdf8" />
              <stop offset="100%" stopColor="#a855f7" />
            </linearGradient>
            <linearGradient id="cyber-grad-rose" x1="0%" y1="0%" x2="100%" y2="100%">
              <stop offset="0%" stopColor="#a855f7" />
              <stop offset="100%" stopColor="#f472b6" />
            </linearGradient>
          </defs>

          {/* Concentric HUD Radar Reticle Rings around Central Reactor */}
          <g opacity="0.28">
            <circle
              cx={600}
              cy={315}
              r={150}
              fill="none"
              stroke="var(--brand)"
              strokeWidth={1}
              strokeDasharray="6 6"
            />
            <circle
              cx={600}
              cy={315}
              r={210}
              fill="none"
              stroke="#38bdf8"
              strokeWidth={1}
              strokeDasharray="2 8"
            />
            <circle
              cx={600}
              cy={315}
              r={275}
              fill="none"
              stroke="#a855f7"
              strokeOpacity={0.65}
              strokeWidth={1}
              strokeDasharray="10 12"
            />
            <line x1={600} y1={165} x2={600} y2={176} stroke="var(--brand)" strokeWidth={1.5} />
            <line x1={600} y1={454} x2={600} y2={465} stroke="#a855f7" strokeWidth={1.5} />
            <line x1={390} y1={315} x2={402} y2={315} stroke="#2dd4bf" strokeWidth={1.5} />
            <line x1={798} y1={315} x2={810} y2={315} stroke="#a855f7" strokeWidth={1.5} />
          </g>

          {/* Vertical Center Spines */}
          <path
            d="M 600 315 L 600 38"
            fill="none"
            stroke="#22d3ee"
            strokeOpacity={chatStreaming ? 0.65 : 0.4}
            strokeWidth={1.6}
            strokeDasharray="5 6"
          />
          <path
            d="M 600 315 L 600 615"
            fill="none"
            stroke="#a855f7"
            strokeOpacity={chatStreaming ? 0.65 : 0.4}
            strokeWidth={1.6}
            strokeDasharray="5 6"
          />
          <circle cx={600} cy={38} r={5} fill="#22d3ee" filter="url(#cyber-glow)" />
          <circle cx={600} cy={615} r={5} fill="#a855f7" filter="url(#cyber-glow)" />

          {CIRCUIT_TRUNKS.map((trunk) => {
            const isEnergized = chatStreaming || energizedTrunkId === trunk.id
            const resolvedColor =
              trunk.id === 'guardrail' && !freezeActive ? '#2dd4bf' : trunk.dotColor
            return (
              <g key={trunk.id} className={isEnergized ? 'cyber-trunk-energized' : ''}>
                <path
                  d={trunk.d}
                  fill="none"
                  stroke={`url(#${trunk.gradId})`}
                  strokeWidth={12}
                  strokeLinecap="round"
                  className="cyber-trunk-bloom"
                  filter="url(#cyber-glow)"
                />
                <path
                  d={trunk.d}
                  fill="none"
                  stroke={`url(#${trunk.gradId})`}
                  strokeWidth={2.4}
                  strokeLinecap="round"
                  className="cyber-trunk-line"
                />
                <path
                  d={trunk.companionD}
                  fill="none"
                  stroke={resolvedColor}
                  strokeWidth={1}
                  strokeOpacity={isEnergized ? 0.62 : 0.36}
                  strokeLinecap="round"
                />
                {trunk.vias.map(([vx, vy]) => (
                  <circle
                    key={`${trunk.id}-${vx}-${vy}`}
                    cx={vx}
                    cy={vy}
                    r={2.5}
                    fill={resolvedColor}
                    opacity={0.75}
                  />
                ))}
                <path
                  d={trunk.d}
                  fill="none"
                  stroke={resolvedColor}
                  strokeWidth={3}
                  strokeLinecap="round"
                  strokeDasharray="18 162"
                  className={isEnergized ? 'cyber-beam-fast' : 'cyber-beam-animate'}
                  style={{
                    animationDuration: isEnergized ? '1.4s' : trunk.durationSec,
                    animationDelay: trunk.delaySec,
                  }}
                />
                <path
                  d={trunk.d}
                  fill="none"
                  stroke="#eef6ff"
                  strokeOpacity={0.7}
                  strokeWidth={1.8}
                  strokeLinecap="round"
                  strokeDasharray="8 172"
                  className={isEnergized ? 'cyber-beam-fast' : 'cyber-beam-animate'}
                  style={{
                    animationDuration: isEnergized ? '1.4s' : trunk.durationSec,
                    animationDelay: `calc(${trunk.delaySec} - 1.1s)`,
                  }}
                />
                <circle
                  cx={trunk.endX}
                  cy={trunk.endY}
                  r={8}
                  fill="none"
                  stroke={resolvedColor}
                  strokeOpacity={0.55}
                  strokeWidth={1.2}
                />
                <circle
                  cx={trunk.endX}
                  cy={trunk.endY}
                  r={4.2}
                  fill={resolvedColor}
                  filter="url(#cyber-glow)"
                />
              </g>
            )
          })}
        </svg>

        {/* 3-Column Balanced Topology Grid */}
        <div
          className={`relative grid items-center gap-5 transition-[grid-template-columns] duration-300 ${
            chatDocked
              ? 'lg:grid-cols-[minmax(250px,0.88fr)_minmax(400px,1.3fr)_minmax(250px,0.88fr)] lg:gap-6'
              : 'lg:grid-cols-[minmax(280px,1fr)_minmax(310px,1.06fr)_minmax(280px,1fr)] lg:gap-7'
          }`}
        >
          {/* LEFT DOMAIN CLUSTERS */}
          <div className="space-y-4">
            {/* 1. Three Mind Cores */}
            <section
              aria-label="三常驻脑节点"
              style={{ '--node-accent': '#22d3ee' } as CSSProperties}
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
                  const isSelectedChat =
                    chatOpen &&
                    chatTarget.agentId === 'intelligence-hub' &&
                    chatTarget.sessionId === brain.id
                  return (
                    <button
                      key={brain.id}
                      type="button"
                      onClick={() => wakeChat({ agentId: 'intelligence-hub', sessionId: brain.id })}
                      className={`group flex flex-col items-start rounded-xl border px-2.5 py-2 text-left transition-all ${
                        isSelectedChat
                          ? 'border-brand/75 bg-brand/16 ring-1 ring-brand/40 shadow-xs'
                          : isActiveBrain
                            ? 'border-brand/55 bg-brand/10'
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
              style={{ '--node-accent': '#2dd4bf' } as CSSProperties}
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
              style={{ '--node-accent': '#38bdf8' } as CSSProperties}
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
                  const isSelectedChat =
                    chatOpen && chatTarget.agentId === ag.id && chatTarget.sessionId === 'main'
                  return (
                    <button
                      key={ag.id}
                      type="button"
                      onClick={() => wakeChat({ agentId: ag.id, sessionId: 'main' })}
                      title={`${label} · ${ag.model}（点击在中央栏唤醒对话）`}
                      className={`inline-flex max-w-full items-center gap-1.5 rounded-lg border px-2 py-1 text-[11px] transition-all ${
                        isSelectedChat
                          ? 'border-brand/75 bg-brand/16 text-foreground ring-1 ring-brand/40 shadow-xs'
                          : isLive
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

          {/* CENTER: DRAMATIC CYBERPUNK NEURAL REACTOR CORE + HOLOGRAPHIC WAKE DOCK */}
          <div className="flex min-w-0 flex-col items-center justify-center gap-4 py-2">
            {/* Top Telemetry Strip */}
            <div className="flex flex-wrap items-center justify-center gap-2 text-[10.5px]">
              <span
                className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 font-medium backdrop-blur-md ${
                  health.level === 'running'
                    ? 'border-status-online/45 bg-status-online/15 text-status-online'
                    : health.level === 'degraded' || health.level === 'stalled'
                      ? 'border-status-warning/45 bg-status-warning/15 text-status-warning'
                      : 'border-brand/40 bg-brand/12 text-brand'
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
              <span className="rounded-full border border-border/80 bg-panel/75 px-2.5 py-0.5 font-mono tabular-nums text-foreground backdrop-blur-md">
                泳道 {overview?.autonomy.active_lanes.length ?? 0}/
                {overview?.autonomy.max_parallel_engineering ?? 3}
              </span>
              <span className="rounded-full border border-border/80 bg-panel/75 px-2.5 py-0.5 font-mono tabular-nums text-muted-foreground backdrop-blur-md">
                回合 {overview?.runtime.active_turns ?? 0}
              </span>
            </div>

            {!chatDocked ? (
            <>
            {/* Massive Interactive Reactor Core Orb */}
            <div className="group relative flex size-56 shrink-0 items-center justify-center">
              {/* Multi-color Radial Plasma Aura */}
              <div
                className="cyber-core-pulse pointer-events-none absolute -inset-4 rounded-full blur-2xl"
                style={{
                  background:
                    chatOpen || chatStreaming
                      ? 'radial-gradient(circle, rgba(34,211,238,0.42) 0%, rgba(168,85,247,0.22) 48%, transparent 74%)'
                      : 'radial-gradient(circle, color-mix(in srgb, var(--brand) 36%, transparent) 0%, rgba(168,85,247,0.14) 50%, transparent 74%)',
                }}
              />

              {/* Expanding Sonar Halo Ring */}
              <div
                className={`cyber-sonar-ring pointer-events-none absolute inset-4 rounded-full border border-brand/50 transition-opacity duration-300 ${
                  chatOpen || chatStreaming ? 'opacity-90' : 'opacity-0 group-hover:opacity-80'
                }`}
              />

              {/* Outer Rotating HUD Calibration Ring */}
              <svg
                aria-hidden="true"
                viewBox="0 0 240 240"
                className="cyber-orbit-spin pointer-events-none absolute inset-0 size-full"
              >
                <defs>
                  <linearGradient id="cyber-hero-outer-grad" x1="0%" y1="0%" x2="100%" y2="100%">
                    <stop offset="0%" stopColor="#22d3ee" />
                    <stop offset="50%" stopColor="#38bdf8" />
                    <stop offset="100%" stopColor="#a855f7" />
                  </linearGradient>
                </defs>
                {hudDegreeTicks.map((deg) => {
                  const rad = (deg * Math.PI) / 180
                  const r1 = deg % 30 === 0 ? 110 : 113
                  const r2 = 117
                  return (
                    <line
                      key={deg}
                      x1={120 + r1 * Math.cos(rad)}
                      y1={120 + r1 * Math.sin(rad)}
                      x2={120 + r2 * Math.cos(rad)}
                      y2={120 + r2 * Math.sin(rad)}
                      stroke={deg % 90 === 0 ? '#22d3ee' : 'var(--brand)'}
                      strokeOpacity={deg % 30 === 0 ? 0.72 : 0.28}
                      strokeWidth={deg % 30 === 0 ? 1.8 : 1}
                    />
                  )
                })}
                <circle
                  cx="120"
                  cy="120"
                  r="104"
                  fill="none"
                  stroke="url(#cyber-hero-outer-grad)"
                  strokeWidth="2"
                  strokeDasharray="36 14 10 18 52 16"
                  opacity="0.88"
                />
              </svg>

              {/* Middle Counter-Rotating Plasma Arc Ring */}
              <svg
                aria-hidden="true"
                viewBox="0 0 200 200"
                className="cyber-orbit-spin-rev pointer-events-none absolute inset-5 size-[calc(100%-2.5rem)]"
              >
                <circle
                  cx="100"
                  cy="100"
                  r="86"
                  fill="none"
                  stroke="#a855f7"
                  strokeOpacity="0.6"
                  strokeWidth="1.5"
                  strokeDasharray="24 14 6 12"
                />
                <circle cx="100" cy="14" r="3.2" fill="#22d3ee" />
                <circle cx="186" cy="100" r="2.6" fill="#2dd4bf" />
                <circle cx="100" cy="186" r="3" fill="#a855f7" />
              </svg>

              {/* Clickable Inner Neural Core Sphere */}
              <button
                type="button"
                data-testid="cyber-core-wake-btn"
                aria-label="唤醒中枢对话"
                onClick={() => wakeChat({ agentId: 'intelligence-hub', sessionId: 'main' })}
                data-awake={chatOpen ? 'true' : 'false'}
                data-streaming={chatStreaming ? 'true' : 'false'}
                title="点击唤醒智能中枢对话（停靠在中央栏，不遮挡两侧模块）"
                className="cyber-core-sphere relative flex size-36 flex-col items-center justify-center rounded-full border border-brand/60 px-2 text-center transition-transform duration-200 hover:scale-[1.04] active:scale-[0.98]"
              >
                <span className="text-[8.5px] font-bold tracking-[0.18em] text-brand uppercase">
                  CENTRAL AI ENGINE
                </span>
                <span className="mt-0.5 text-[15px] font-bold tracking-wide text-foreground">
                  智能中枢
                </span>

                {/* 5-Bar Animated Neural Equalizer Waveform */}
                <div aria-hidden="true" className="mt-1.5 flex h-3.5 items-end justify-center gap-1">
                  {[
                    { h: 'h-2', delay: '0s' },
                    { h: 'h-3.5', delay: '0.18s' },
                    { h: 'h-3', delay: '0.36s' },
                    { h: 'h-3.5', delay: '0.52s' },
                    { h: 'h-2', delay: '0.7s' },
                  ].map((bar, i) => (
                    <span
                      key={i}
                      style={{
                        animationDelay: bar.delay,
                        animationDuration: chatStreaming ? '0.65s' : chatOpen ? '1s' : '1.4s',
                      }}
                      className={`cyber-eq-bar w-1 rounded-full bg-gradient-to-t from-brand to-status-running ${bar.h}`}
                    />
                  ))}
                </div>

                {/* Glowing Interactive Callout Pill */}
                <span
                  className={`mt-2 inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[9.5px] font-medium ${
                    chatStreaming
                      ? 'border-brand/65 bg-brand/20 text-brand-bright'
                      : chatOpen
                        ? 'border-status-online/55 bg-status-online/18 text-status-online'
                        : 'border-brand/45 bg-brand/14 text-brand'
                  }`}
                >
                  {chatStreaming
                    ? '⚡ 思考输出中…'
                    : chatOpen
                      ? '● 对话已唤醒'
                      : '✦ 点击唤醒对话'}
                </span>
              </button>
            </div>

            {/* Compact Holographic Command Wake Dock */}
            <div className="flex w-full max-w-[330px] flex-col items-center gap-2.5">
              <button
                type="button"
                aria-label="打开中枢对话"
                onClick={() => wakeChat()}
                className="cyber-wake-pill flex h-10 w-full items-center gap-2 rounded-full border border-brand/40 px-3.5 text-left text-xs transition-all"
              >
                <Sparkles size={13} className="shrink-0 text-brand" />
                <span className="min-w-0 flex-1 truncate text-foreground/90">
                  {chatOpen ? '中枢对话已唤醒 · 点击聚焦' : `向 ${activeAgentLabel} 下达指令…`}
                </span>
                <span className="shrink-0 rounded-full border border-brand/45 bg-brand/16 px-2 py-0.5 text-[10px] font-semibold text-brand">
                  {chatOpen ? '聚焦' : '唤醒'}
                </span>
              </button>

              {/* 1-Row Quick Control Pills */}
              <div className="flex flex-wrap items-center justify-center gap-1.5">
                <button
                  type="button"
                  disabled={pulsePending || overview?.runtime.draining}
                  onClick={() => onPulseAutonomy(false)}
                  className="inline-flex h-6 items-center gap-1 rounded-full border border-brand/40 bg-brand/12 px-2.5 text-[10.5px] font-medium text-brand backdrop-blur-md transition-colors hover:bg-brand/22 disabled:opacity-45"
                >
                  <Zap size={10} />
                  <span>{pulsePending ? '调度中…' : '唤醒调度'}</span>
                </button>
                <button
                  type="button"
                  disabled={pulsePending || overview?.runtime.draining}
                  onClick={() => onPulseAutonomy(true)}
                  className="inline-flex h-6 items-center gap-1 rounded-full border border-violet-500/35 bg-violet-500/12 px-2.5 text-[10.5px] font-medium text-violet-600 backdrop-blur-md transition-colors hover:bg-violet-500/22 disabled:opacity-45 dark:text-violet-300"
                >
                  <Sparkles size={10} />
                  <span>推演计划</span>
                </button>
                <button
                  type="button"
                  onClick={() => onOpenMode('board')}
                  className="inline-flex h-6 items-center gap-1 rounded-full border border-border bg-panel/80 px-2.5 text-[10.5px] text-foreground backdrop-blur-md transition-colors hover:border-brand/45 hover:bg-accent"
                >
                  <Kanban size={10} />
                  <span>流转看板</span>
                </button>
              </div>

              {/* 2 Compact Quick-Wake Starter Chips */}
              <div className="flex flex-wrap items-center justify-center gap-1.5">
                {['盘点当前阻塞', '检查门禁与脏树'].map((starter) => (
                  <button
                    key={starter}
                    type="button"
                    onClick={() => wakeChat(undefined, starter)}
                    className="inline-flex h-5 items-center rounded-full border border-border/80 bg-panel/70 px-2.5 text-[10px] text-muted-foreground backdrop-blur-sm transition-colors hover:border-brand/50 hover:text-foreground"
                  >
                    {starter}
                  </button>
                ))}
              </div>
            </div>
            </>
            ) : null}

            {/* Spotlight backdrop (only when expanded) */}
            {hasOpenedChat && chatOpen && chatExpanded ? (
              <div
                aria-hidden="true"
                onClick={() => setChatExpanded(false)}
                className="fixed inset-0 z-40 bg-black/45 backdrop-blur-[3px]"
              />
            ) : null}

            {/* Persistent chat: docked in center column / expanded spotlight / hidden (stays mounted) */}
            {hasOpenedChat ? (
              <div
                aria-hidden={!chatOpen}
                className={
                  !chatOpen
                    ? 'hidden'
                    : chatExpanded
                      ? 'fixed top-1/2 left-1/2 z-50 h-[min(680px,82vh)] w-[min(760px,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2'
                      : 'relative h-[min(600px,calc(100vh-240px))] min-h-[400px] w-full'
                }
              >
                <TopologyChatPane
                  agentId={chatTarget.agentId}
                  sessionId={chatTarget.sessionId}
                  agentLabel={activeAgentLabel}
                  sessionLabel={activeSessionLabel}
                  modelLabel={activeModelLabel}
                  targetOptions={chatTargetOptions}
                  selectedProject={selectedProject}
                  selectedIssueId={selectedIssueId}
                  enabled={chatOpen}
                  autoFocusTick={autoFocusTick}
                  prefillRequest={prefillRequest}
                  isExpanded={chatExpanded}
                  onSelectTarget={(nextAgent, nextSession) =>
                    setChatTarget({ agentId: nextAgent, sessionId: nextSession })
                  }
                  onOpenFullChat={onJumpSession}
                  onToggleExpand={() => setChatExpanded((prev) => !prev)}
                  onClose={() => {
                    setChatExpanded(false)
                    setChatOpen(false)
                  }}
                  onStreamingChange={setChatStreaming}
                />
              </div>
            ) : null}
          </div>

          {/* RIGHT DOMAIN CLUSTERS */}
          <div className="space-y-4">
            {/* 4. Guardrail & Feature Freeze */}
            <section
              aria-label="架构防弯路门禁"
              style={{ '--node-accent': freezeActive ? '#fbbf24' : '#2dd4bf' } as CSSProperties}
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
              style={{ '--node-accent': '#a855f7' } as CSSProperties}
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
              style={{ '--node-accent': '#38bdf8' } as CSSProperties}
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
