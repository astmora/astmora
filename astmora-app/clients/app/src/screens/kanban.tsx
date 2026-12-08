import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  Filter,
  Kanban,
  PanelLeftClose,
  PanelLeftOpen,
  Plus,
  Search,
  Sparkles,
  X,
} from 'lucide-react'
import { useCallback, useMemo, useRef, useState, type FormEvent } from 'react'

import {
  fetchRuntimeOverview,
  fileWorkIssue,
  getHubAutonomy,
  listWorkIssues,
  pulseAutonomy,
  readWorkIssue,
  type RuntimeLiveRun,
} from '@/api'
import { NeuralTopologyView } from '@/components/kanban/neural-topology-view'
import {
  GlobalIssueListView,
  GlobalObservabilityView,
  GlobalRuntimeStrip,
  IssueFlowBoard,
  IssueSplitInspector,
  LiveRunSplitInspector,
  MobileProjectStrip,
  ModeTabs,
  ProjectSwitcherRail,
} from '@/components/kanban/runtime-cockpit'
import { PhoneBar } from '@/components/phone-bar'
import { SidebarTrigger } from '@/components/ui/sidebar'
import { fetchProjectHubApi } from '@/lib/project-api'
import type { KanbanMode } from '@/lib/route-search'
import { useTabRouteSearch } from '@/lib/tab-route-context'
import { useTheme, type Theme } from '@/theme'
import {
  BOARD_LIMIT,
  KIND_FILTERS,
  LANE_FILTERS,
  UNBOUND,
  active as isIssueActive,
  canonicalProjectSlug,
  classifyFlowColumn,
  computeSystemHealth,
  isSyntheticFixtureIssue,
  matches as issueMatches,
} from '@/lib/work-issues'

const RAIL_STORAGE_KEY = 'astmora_kanban_rail_open'

function readStoredRailOpen(): boolean {
  try {
    return localStorage.getItem(RAIL_STORAGE_KEY) !== '0'
  } catch {
    return true
  }
}

export function KanbanScreen() {
  const navigate = useNavigate()
  const qc = useQueryClient()
  const { theme, setTheme } = useTheme()
  const prevThemeRef = useRef<Theme>(theme === 'cyber' ? 'system' : theme)
  const { mode: modeParam, project: projectParam, task: taskParam } = useTabRouteSearch('/kanban')

  const toggleCyberTheme = () => {
    if (theme === 'cyber') {
      const restore = prevThemeRef.current === 'cyber' ? 'system' : prevThemeRef.current
      setTheme(restore)
    } else {
      prevThemeRef.current = theme
      setTheme('cyber')
    }
  }

  const pulseMutation = useMutation({
    mutationFn: (forcePlan: boolean) => pulseAutonomy(forcePlan),
    onSuccess: async () => {
      await qc.invalidateQueries({ queryKey: ['runtime-overview'] })
      await qc.invalidateQueries({ queryKey: ['work-issues'] })
      await qc.invalidateQueries({ queryKey: ['hub-autonomy'] })
    },
  })

  const activeMode: KanbanMode = modeParam ?? 'board'
  const projectFilter = (projectParam ?? '').trim()

  const [railOpen, setRailOpen] = useState<boolean>(readStoredRailOpen)
  const [kindFilter, setKindFilter] = useState('')
  const [laneFilter, setLaneFilter] = useState('')
  const [statusTab, setStatusTab] = useState<'active' | 'closed' | 'all'>('active')
  const [needle, setNeedle] = useState('')
  const [hideFixtures, setHideFixtures] = useState(true)
  const [selectedLiveRun, setSelectedLiveRun] = useState<RuntimeLiveRun | null>(null)

  const [composeOpen, setComposeOpen] = useState(false)
  const [composeKind, setComposeKind] = useState('requirement')
  const [composeProject, setComposeProject] = useState('')
  const [composeTitle, setComposeTitle] = useState('')
  const [composeDetail, setComposeDetail] = useState('')
  const [composeBusy, setComposeBusy] = useState(false)
  const [composeErr, setComposeErr] = useState('')

  const setKanbanRoute = useCallback(
    (patch: { mode?: KanbanMode; project?: string; task?: string }) => {
      const nextMode = 'mode' in patch ? patch.mode : modeParam
      const nextProject = 'project' in patch ? (patch.project ?? '').trim() : projectFilter
      const nextTask = 'task' in patch ? (patch.task ?? '').trim() : (taskParam ?? '').trim()
      void navigate({
        to: '/kanban',
        search: {
          ...(nextMode && nextMode !== 'board' ? { mode: nextMode } : {}),
          ...(nextProject ? { project: nextProject } : {}),
          ...(nextTask ? { task: nextTask } : {}),
        },
      })
    },
    [modeParam, navigate, projectFilter, taskParam],
  )

  const toggleRail = () => {
    setRailOpen((cur) => {
      const next = !cur
      try {
        localStorage.setItem(RAIL_STORAGE_KEY, next ? '1' : '0')
      } catch {
        // ignore storage failure
      }
      return next
    })
  }

  const runtimeOverviewQuery = useQuery({
    queryKey: ['runtime-overview'],
    queryFn: fetchRuntimeOverview,
    staleTime: 10_000,
    refetchInterval: 12_000,
    retry: false,
  })

  const globalIssuesQuery = useQuery({
    queryKey: ['work-issues', 'unified'],
    queryFn: () => listWorkIssues({ limit: BOARD_LIMIT }),
    staleTime: 8_000,
    refetchInterval: activeMode === 'runtime' ? 30_000 : 15_000,
  })

  const hubAutonomyQuery = useQuery({
    queryKey: ['hub-autonomy'],
    queryFn: getHubAutonomy,
    staleTime: 10_000,
    refetchInterval: 20_000,
    retry: false,
  })

  const projectsHubQuery = useQuery({
    queryKey: ['projects-hub', 'all'],
    queryFn: () => fetchProjectHubApi('all'),
    staleTime: 30_000,
    retry: false,
  })

  const runtimeOverview = runtimeOverviewQuery.data
  const hubAutonomy = hubAutonomyQuery.data
  const runtimeHealth = computeSystemHealth(runtimeOverview)
  const globalIssues = globalIssuesQuery.data ?? []

  const openedSeq = useMemo(() => {
    const raw = (taskParam ?? '').trim().replace(/^#/, '')
    if (!raw) return 0
    const asNum = Number(raw)
    if (Number.isInteger(asNum) && asNum > 0) return asNum
    const matched = globalIssues.find((it) => it.taskId === raw)
    return matched?.id ?? 0
  }, [globalIssues, taskParam])

  const openedIssueQuery = useQuery({
    queryKey: ['work-issue-detail', openedSeq],
    queryFn: () => readWorkIssue(openedSeq),
    enabled: openedSeq > 0,
    staleTime: 5_000,
  })

  const projectChoices = useMemo(() => {
    const set = new Set<string>()
    for (const p of projectsHubQuery.data?.active ?? []) {
      const slug = canonicalProjectSlug(p.workspace_dir || p.name)
      if (slug) set.add(slug)
    }
    for (const p of runtimeOverview?.projects ?? []) {
      if (p.slug) set.add(p.slug)
    }
    for (const it of globalIssues) {
      const slug = canonicalProjectSlug(it.project)
      if (slug) set.add(slug)
    }
    return Array.from(set).sort((a, b) => a.localeCompare(b))
  }, [globalIssues, projectsHubQuery.data?.active, runtimeOverview?.projects])

  const fixtureCount = useMemo(
    () => globalIssues.filter((it) => isSyntheticFixtureIssue(it.title)).length,
    [globalIssues],
  )

  const filteredIssues = useMemo(() => {
    const issueRt = runtimeOverview?.issue_runtime ?? {}
    return globalIssues.filter((item) => {
      if (hideFixtures && isSyntheticFixtureIssue(item.title)) return false
      if (!issueMatches(item, projectFilter, kindFilter, needle)) return false
      if (laneFilter) {
        const lane = issueRt[String(item.id)]?.lane || 'general'
        if (lane !== laneFilter) return false
      }
      if (statusTab === 'active') return isIssueActive(item.status)
      if (statusTab === 'closed') return !isIssueActive(item.status)
      return true
    })
  }, [globalIssues, hideFixtures, kindFilter, laneFilter, needle, projectFilter, runtimeOverview?.issue_runtime, statusTab])

  const filteredLiveRuns = useMemo(() => {
    const runs = runtimeOverview?.live_runs ?? []
    if (!projectFilter) return runs
    if (projectFilter === UNBOUND) {
      return runs.filter((r) => !canonicalProjectSlug(r.project_slug || r.project_name))
    }
    const target = canonicalProjectSlug(projectFilter)
    return runs.filter((r) => canonicalProjectSlug(r.project_slug || r.project_name) === target)
  }, [projectFilter, runtimeOverview?.live_runs])

  const stats = useMemo(() => {
    const issueRt = runtimeOverview?.issue_runtime ?? {}
    let activeCount = 0
    let inProgressCount = filteredLiveRuns.length
    let inReviewCount = 0
    for (const item of globalIssues) {
      if (hideFixtures && isSyntheticFixtureIssue(item.title)) continue
      if (projectFilter && !issueMatches(item, projectFilter, '', '')) continue
      if (!isIssueActive(item.status)) continue
      activeCount += 1
      const col = classifyFlowColumn(item, issueRt[String(item.id)])
      if (col === 'in_progress') inProgressCount += 1
      else if (col === 'in_review') inReviewCount += 1
    }
    return { activeCount, inProgressCount, inReviewCount }
  }, [filteredLiveRuns.length, globalIssues, hideFixtures, projectFilter, runtimeOverview?.issue_runtime])

  const railProjects = runtimeOverview?.projects ?? []
  const hasUnbound = useMemo(
    () => globalIssues.some((it) => isIssueActive(it.status) && !canonicalProjectSlug(it.project)),
    [globalIssues],
  )
  const totalOpenIssues = useMemo(
    () => globalIssues.filter((it) => isIssueActive(it.status)).length,
    [globalIssues],
  )
  const totalActiveRuns =
    runtimeOverview?.runtime.active_turns ??
    railProjects.reduce((sum, p) => sum + p.active_run_count, 0)

  const healthDot =
    runtimeHealth.level === 'degraded'
      ? ('error' as const)
      : runtimeHealth.level === 'stalled' || runtimeHealth.level === 'draining'
        ? ('warn' as const)
        : runtimeHealth.level === 'running'
          ? ('running' as const)
          : null

  const activeProjectLabel = useMemo(() => {
    if (!projectFilter) return ''
    if (projectFilter === UNBOUND) return '未归属项目'
    const found = railProjects.find(
      (p) => canonicalProjectSlug(p.slug) === canonicalProjectSlug(projectFilter),
    )
    return found?.name || projectFilter
  }, [projectFilter, railProjects])

  const openComposeModal = () => {
    setComposeErr('')
    setComposeProject(projectFilter === UNBOUND ? '' : projectFilter)
    setComposeOpen(true)
  }

  const handleComposeSubmit = async (e: FormEvent) => {
    e.preventDefault()
    if (!composeTitle.trim()) {
      setComposeErr('请填写任务标题')
      return
    }
    setComposeBusy(true)
    setComposeErr('')
    try {
      const created = await fileWorkIssue({
        kind: composeKind,
        title: composeTitle.trim(),
        detail: composeDetail.trim(),
        project: composeProject,
      })
      setComposeTitle('')
      setComposeDetail('')
      setComposeOpen(false)
      void qc.invalidateQueries({ queryKey: ['work-issues'] })
      void qc.invalidateQueries({ queryKey: ['runtime-overview'] })
      void qc.invalidateQueries({ queryKey: ['projects-hub'] })
      setSelectedLiveRun(null)
      setKanbanRoute({ task: String(created.id) })
    } catch (err) {
      setComposeErr(err instanceof Error ? err.message : '创建任务失败')
    } finally {
      setComposeBusy(false)
    }
  }

  return (
    <main className="flex h-full min-h-0 flex-col bg-background pb-[calc(env(safe-area-inset-bottom)+4.5rem)] md:pb-0">
      <PhoneBar navigation={<SidebarTrigger />} title="全局看板" subtitle="跨项目流转 · 实时运行态" />

      {/* Top Command Header */}
      <header className="flex h-12 shrink-0 items-center gap-3 border-b border-border bg-card/55 px-3 md:px-4">
        <div className="flex min-w-0 items-center gap-2">
          <button
            type="button"
            onClick={toggleRail}
            aria-label={railOpen ? '收起项目栏' : '展开项目栏'}
            title={railOpen ? '收起项目栏' : '展开项目栏'}
            className="hidden size-7 items-center justify-center rounded-md border border-border bg-background text-muted-foreground transition-colors hover:bg-accent hover:text-foreground lg:inline-flex"
          >
            {railOpen ? <PanelLeftClose size={14} /> : <PanelLeftOpen size={14} />}
          </button>
          <Kanban size={16} className="shrink-0 text-indigo-400" />
          <h1 className="truncate text-sm font-semibold text-foreground">全局看板</h1>
          {activeProjectLabel ? (
            <span className="inline-flex h-6 items-center gap-1 rounded-full border border-brand/35 bg-brand/10 ps-2.5 pe-1 text-[11px] font-medium text-brand">
              <span className="max-w-[8rem] truncate">{activeProjectLabel}</span>
              <button
                type="button"
                aria-label="清除项目筛选"
                onClick={() => {
                  setSelectedLiveRun(null)
                  setKanbanRoute({ project: '', task: '' })
                }}
                className="inline-flex size-4 items-center justify-center rounded-full hover:bg-brand/20"
              >
                <X size={11} />
              </button>
            </span>
          ) : null}
        </div>

        <div className="mx-auto">
          <ModeTabs
            mode={activeMode}
            healthDot={healthDot}
            onChange={(nextMode) => setKanbanRoute({ mode: nextMode })}
          />
        </div>

        <div className="flex shrink-0 items-center gap-2">
          <div className="hidden items-center gap-1.5 text-[11px] text-muted-foreground xl:flex">
            <span className="rounded bg-muted px-1.5 py-0.5 tabular-nums">
              在途 <strong className="font-medium text-foreground">{stats.activeCount}</strong>
            </span>
            <span className="rounded bg-status-warning/12 px-1.5 py-0.5 tabular-nums text-status-warning">
              执行中 <strong>{stats.inProgressCount}</strong>
            </span>
            <span className="rounded bg-violet-500/12 px-1.5 py-0.5 tabular-nums text-violet-600 dark:text-violet-300">
              待验收 <strong>{stats.inReviewCount}</strong>
            </span>
          </div>
          <button
            type="button"
            aria-label="切换赛博霓虹主题"
            aria-pressed={theme === 'cyber'}
            onClick={toggleCyberTheme}
            title={theme === 'cyber' ? '退出赛博霓虹主题' : '切换为赛博霓虹深空玻璃主题'}
            className={`inline-flex h-7 items-center gap-1 rounded-md border px-2 text-xs font-medium transition-all ${
              theme === 'cyber'
                ? 'border-cyan-400/60 bg-gradient-to-r from-cyan-500/20 to-violet-500/20 text-cyan-200 shadow-[0_0_16px_rgba(34,211,238,0.28)]'
                : 'border-border bg-background text-muted-foreground hover:border-border-accent hover:text-foreground'
            }`}
          >
            <Sparkles size={12} className={theme === 'cyber' ? 'text-cyan-300' : ''} />
            <span className="hidden sm:inline">赛博霓虹</span>
          </button>
          <button
            type="button"
            onClick={openComposeModal}
            className="inline-flex h-7 items-center gap-1 rounded-md bg-primary px-2.5 text-xs font-medium text-primary-foreground transition-colors hover:bg-primary/90"
          >
            <Plus size={13} />
            <span>记一笔</span>
          </button>
        </div>
      </header>

      {/* Live Runtime Strip */}
      <GlobalRuntimeStrip
        overview={runtimeOverview}
        hubAutonomy={hubAutonomy}
        loading={runtimeOverviewQuery.isLoading}
        onOpenObservability={() => setKanbanRoute({ mode: 'runtime' })}
        onRefresh={() => {
          void qc.invalidateQueries({ queryKey: ['runtime-overview'] })
          void qc.invalidateQueries({ queryKey: ['work-issues'] })
          void qc.invalidateQueries({ queryKey: ['hub-autonomy'] })
        }}
      />

      {/* Mobile Project Strip */}
      <MobileProjectStrip
        projects={railProjects}
        selectedProject={projectFilter}
        totalActiveRuns={totalActiveRuns}
        onSelectProject={(slug) => {
          setSelectedLiveRun(null)
          setKanbanRoute({ project: slug, task: '' })
        }}
      />

      {/* Main Split Workspace */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {railOpen ? (
          <ProjectSwitcherRail
            projects={railProjects}
            selectedProject={projectFilter}
            hasUnbound={hasUnbound}
            totalOpenIssues={totalOpenIssues}
            totalActiveRuns={totalActiveRuns}
            onSelectProject={(slug) => {
              setSelectedLiveRun(null)
              setKanbanRoute({ project: slug, task: '' })
            }}
            onManageProjects={() => void navigate({ to: '/projects', search: {} })}
            onCollapse={toggleRail}
          />
        ) : null}

        {activeMode === 'runtime' ? (
          <GlobalObservabilityView
            overview={runtimeOverview}
            hubAutonomy={hubAutonomy}
            loading={runtimeOverviewQuery.isLoading}
            selectedProject={projectFilter}
            onSelectIssue={(id) => {
              setSelectedLiveRun(null)
              setKanbanRoute({ mode: 'board', task: String(id) })
            }}
            onJumpSession={(agentId, sessionId) =>
              void navigate({ to: '/', search: { agent: agentId, window: sessionId } })
            }
          />
        ) : activeMode === 'topology' ? (
          <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
            <NeuralTopologyView
              overview={runtimeOverview}
              hubAutonomy={hubAutonomy}
              issues={filteredIssues}
              selectedProject={projectFilter}
              selectedIssueId={openedSeq}
              onSelectProject={(slug) => {
                setSelectedLiveRun(null)
                setKanbanRoute({ project: slug, task: '' })
              }}
              onSelectIssue={(id) => {
                setSelectedLiveRun(null)
                setKanbanRoute({ task: String(id) })
              }}
              onOpenMode={(nextMode) => setKanbanRoute({ mode: nextMode })}
              onJumpSession={(agentId, sessionId) =>
                void navigate({ to: '/', search: { agent: agentId, window: sessionId } })
              }
              onPulseAutonomy={(forcePlan) => pulseMutation.mutate(forcePlan)}
              pulsePending={pulseMutation.isPending}
            />
            {(selectedLiveRun || openedSeq > 0) ? (
              <aside className="flex h-full w-full shrink-0 flex-col border-s border-border bg-card/45 md:w-[440px]">
                {selectedLiveRun ? (
                  <LiveRunSplitInspector
                    run={selectedLiveRun}
                    onClose={() => setSelectedLiveRun(null)}
                    onJumpSession={(agentId, sessionId) =>
                      void navigate({ to: '/', search: { agent: agentId, window: sessionId } })
                    }
                    onPromotedIssue={(id) => {
                      setSelectedLiveRun(null)
                      setKanbanRoute({ task: String(id) })
                    }}
                  />
                ) : (
                  <IssueSplitInspector
                    item={openedIssueQuery.data?.item ?? null}
                    events={openedIssueQuery.data?.events ?? null}
                    projects={projectChoices}
                    issueRuntime={runtimeOverview?.issue_runtime[String(openedSeq)]}
                    loading={openedIssueQuery.isLoading}
                    error={
                      openedIssueQuery.error instanceof Error ? openedIssueQuery.error.message : ''
                    }
                    onClose={() => setKanbanRoute({ task: '' })}
                    onOpenIssue={(id) => setKanbanRoute({ task: String(id) })}
                    onJumpSession={(agentId, sessionId) =>
                      void navigate({ to: '/', search: { agent: agentId, window: sessionId } })
                    }
                  />
                )}
              </aside>
            ) : null}
          </div>
        ) : (
          <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
            {/* Compact Filter Toolbar */}
            <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-border bg-card/35 px-3 py-2 text-xs md:px-4">
              <div className="flex flex-wrap items-center gap-1">
                <button
                  type="button"
                  onClick={() => setKindFilter('')}
                  className={`rounded-md border px-2 py-0.5 transition-colors ${
                    kindFilter === ''
                      ? 'border-primary bg-primary/15 font-medium text-primary'
                      : 'border-border text-muted-foreground hover:bg-accent'
                  }`}
                >
                  全部种类
                </button>
                {KIND_FILTERS.map((kf) => (
                  <button
                    key={kf.value}
                    type="button"
                    onClick={() => setKindFilter(kf.value)}
                    className={`rounded-md border px-2 py-0.5 transition-colors ${
                      kindFilter === kf.value
                        ? 'border-primary bg-primary/15 font-medium text-primary'
                        : 'border-border text-muted-foreground hover:bg-accent'
                    }`}
                  >
                    {kf.label}
                  </button>
                ))}
              </div>

              <select
                aria-label="按泳道筛选"
                value={laneFilter}
                onChange={(e) => setLaneFilter(e.target.value)}
                className="h-7 rounded-md border border-border bg-background px-2 text-xs outline-none"
              >
                <option value="">全部泳道</option>
                {LANE_FILTERS.map((lf) => (
                  <option key={lf.value} value={lf.value}>
                    {lf.label}
                  </option>
                ))}
              </select>

              <div className="flex items-center rounded-md border border-border bg-background p-0.5">
                {(
                  [
                    ['active', '在途'],
                    ['closed', '已闭环'],
                    ['all', '全部'],
                  ] as const
                ).map(([key, label]) => (
                  <button
                    key={key}
                    type="button"
                    onClick={() => setStatusTab(key)}
                    className={`rounded px-2 py-0.5 text-[11px] transition-colors ${
                      statusTab === key
                        ? 'bg-accent font-medium text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    {label}
                  </button>
                ))}
              </div>

              <div className="flex h-7 min-w-[160px] flex-1 items-center gap-1.5 rounded-md border border-border bg-background px-2 sm:max-w-xs">
                <Search size={12} className="shrink-0 text-muted-foreground" />
                <input
                  value={needle}
                  onChange={(e) => setNeedle(e.target.value)}
                  placeholder="按 #编号、标题、负责人筛选…"
                  className="w-full bg-transparent text-xs outline-none"
                />
                {needle ? (
                  <button
                    type="button"
                    aria-label="清空搜索"
                    onClick={() => setNeedle('')}
                    className="text-muted-foreground hover:text-foreground"
                  >
                    <X size={11} />
                  </button>
                ) : null}
              </div>

              {fixtureCount > 0 ? (
                <button
                  type="button"
                  aria-pressed={hideFixtures}
                  onClick={() => setHideFixtures((v) => !v)}
                  title="隐藏自动验收/回归夹具测试工单"
                  className={`ms-auto inline-flex h-7 items-center gap-1 rounded-md border px-2 text-[11px] transition-colors ${
                    hideFixtures
                      ? 'border-border bg-background text-muted-foreground hover:text-foreground'
                      : 'border-brand/40 bg-brand/10 text-brand'
                  }`}
                >
                  <Filter size={11} />
                  <span>{hideFixtures ? `已隐藏夹具 (${fixtureCount})` : `含夹具 (${fixtureCount})`}</span>
                </button>
              ) : null}
            </div>

            <div className="flex min-h-0 flex-1 overflow-hidden">
              {globalIssuesQuery.isLoading ? (
                <div className="flex-1 p-6 text-sm text-muted-foreground">正在加载全局看板…</div>
              ) : activeMode === 'list' ? (
                <div className="min-h-0 min-w-0 flex-1 overflow-y-auto p-3 md:p-4">
                  <GlobalIssueListView
                    items={filteredIssues}
                    liveRuns={filteredLiveRuns}
                    issueRuntimeMap={runtimeOverview?.issue_runtime ?? {}}
                    selectedId={openedSeq}
                    selectedLiveRunId={selectedLiveRun?.id ?? ''}
                    showProjectBadge={!projectFilter}
                    onSelect={(id) => {
                      setSelectedLiveRun(null)
                      setKanbanRoute({ task: String(id) })
                    }}
                    onSelectLiveRun={(run) => {
                      setKanbanRoute({ task: '' })
                      setSelectedLiveRun(run)
                    }}
                    onCreate={openComposeModal}
                    onJumpSession={(agentId, sessionId) =>
                      void navigate({ to: '/', search: { agent: agentId, window: sessionId } })
                    }
                  />
                </div>
              ) : (
                <IssueFlowBoard
                  items={filteredIssues}
                  liveRuns={filteredLiveRuns}
                  issueRuntimeMap={runtimeOverview?.issue_runtime ?? {}}
                  selectedId={openedSeq}
                  selectedLiveRunId={selectedLiveRun?.id ?? ''}
                  showProjectBadge={!projectFilter}
                  onSelect={(id) => {
                    setSelectedLiveRun(null)
                    setKanbanRoute({ task: String(id) })
                  }}
                  onSelectLiveRun={(run) => {
                    setKanbanRoute({ task: '' })
                    setSelectedLiveRun(run)
                  }}
                  onCreate={openComposeModal}
                  onJumpSession={(agentId, sessionId) =>
                    void navigate({ to: '/', search: { agent: agentId, window: sessionId } })
                  }
                />
              )}

              {(selectedLiveRun || openedSeq > 0) ? (
                <aside className="flex h-full w-full shrink-0 flex-col border-s border-border bg-card/45 md:w-[440px]">
                  {selectedLiveRun ? (
                    <LiveRunSplitInspector
                      run={selectedLiveRun}
                      onClose={() => setSelectedLiveRun(null)}
                      onJumpSession={(agentId, sessionId) =>
                        void navigate({ to: '/', search: { agent: agentId, window: sessionId } })
                      }
                      onPromotedIssue={(id) => {
                        setSelectedLiveRun(null)
                        setKanbanRoute({ task: String(id) })
                      }}
                    />
                  ) : (
                    <IssueSplitInspector
                      item={openedIssueQuery.data?.item ?? null}
                      events={openedIssueQuery.data?.events ?? null}
                      projects={projectChoices}
                      issueRuntime={runtimeOverview?.issue_runtime[String(openedSeq)]}
                      loading={openedIssueQuery.isLoading}
                      error={
                        openedIssueQuery.error instanceof Error ? openedIssueQuery.error.message : ''
                      }
                      onClose={() => setKanbanRoute({ task: '' })}
                      onOpenIssue={(id) => setKanbanRoute({ task: String(id) })}
                      onJumpSession={(agentId, sessionId) =>
                        void navigate({ to: '/', search: { agent: agentId, window: sessionId } })
                      }
                    />
                  )}
                </aside>
              ) : null}
            </div>
          </div>
        )}
      </div>

      {composeOpen ? (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4"
          onClick={(e) => {
            if (!composeBusy && e.target === e.currentTarget) setComposeOpen(false)
          }}
        >
          <form
            onSubmit={(e) => void handleComposeSubmit(e)}
            className="w-full max-w-md space-y-3 rounded-2xl border border-border-accent bg-popover p-5 text-xs shadow-2xl"
          >
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold text-foreground">记一条统一任务</h3>
              <button
                type="button"
                onClick={() => setComposeOpen(false)}
                className="rounded p-1 text-muted-foreground hover:text-foreground"
              >
                <X size={14} />
              </button>
            </div>
            <div className="grid grid-cols-2 gap-2">
              <label className="space-y-1">
                <span className="text-muted-foreground">种类</span>
                <select
                  value={composeKind}
                  onChange={(e) => setComposeKind(e.target.value)}
                  className="h-8 w-full rounded-md border border-border bg-background px-2 outline-none"
                >
                  <option value="requirement">需求</option>
                  <option value="problem">问题</option>
                  <option value="optimization">优化</option>
                  <option value="task">普通任务</option>
                </select>
              </label>
              <label className="space-y-1">
                <span className="text-muted-foreground">归属项目</span>
                <select
                  value={composeProject}
                  onChange={(e) => setComposeProject(e.target.value)}
                  className="h-8 w-full rounded-md border border-border bg-background px-2 outline-none"
                >
                  <option value="">不归属项目（收件箱）</option>
                  {projectChoices.map((slug) => (
                    <option key={slug} value={slug}>
                      {slug}
                    </option>
                  ))}
                </select>
              </label>
            </div>
            <label className="block space-y-1">
              <span className="text-muted-foreground">标题 *</span>
              <input
                autoFocus
                value={composeTitle}
                onChange={(e) => setComposeTitle(e.target.value)}
                placeholder="简洁描述需求或现象…"
                className="h-8 w-full rounded-md border border-border bg-background px-2.5 text-sm outline-none"
              />
            </label>
            <label className="block space-y-1">
              <span className="text-muted-foreground">详细说明</span>
              <textarea
                rows={4}
                value={composeDetail}
                onChange={(e) => setComposeDetail(e.target.value)}
                placeholder="背景、复现步骤或验收标准…"
                className="w-full rounded-md border border-border bg-background p-2.5 outline-none"
              />
            </label>
            {composeErr ? <p className="text-destructive">{composeErr}</p> : null}
            <div className="flex justify-end gap-2 pt-1">
              <button
                type="button"
                disabled={composeBusy}
                onClick={() => setComposeOpen(false)}
                className="h-8 rounded-lg border border-border px-3 text-muted-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="submit"
                disabled={composeBusy || !composeTitle.trim()}
                className="h-8 rounded-lg bg-primary px-4 font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-45"
              >
                {composeBusy ? '提交中…' : '创建'}
              </button>
            </div>
          </form>
        </div>
      ) : null}
    </main>
  )
}
