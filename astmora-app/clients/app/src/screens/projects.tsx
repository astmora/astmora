import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { useTabRouteSearch } from '@/lib/tab-route-context'
import {
  Activity,
  BarChart3,
  Bot,
  Calendar,
  Check,
  CheckSquare,
  ChevronDown,
  ExternalLink,
  Filter,
  FlaskConical,
  FolderOpen,
  GanttChartSquare,
  Kanban,
  LayoutGrid,
  List,
  Map,
  MessageSquare,
  Plus,
  RefreshCw,
  Search,
  Settings,
  Sparkles,
  Star,
  Trash2,
  X,
} from 'lucide-react'
import { useEffect, useMemo, useState, type ReactNode } from 'react'

import { fetchRuntimeOverview, listAgents, listGroups } from '@/api'

import { PhoneBar } from '@/components/phone-bar'
import { ProjectActivityView } from '@/components/projects/ProjectActivityView'
import { ProjectAnalysisView } from '@/components/projects/ProjectAnalysisView'
import { ProjectBoardView } from '@/components/projects/ProjectBoardView'
import { ProjectCalendarView } from '@/components/projects/ProjectCalendarView'
import { ProjectFilesView } from '@/components/projects/ProjectFilesView'
import { ProjectGanttView } from '@/components/projects/ProjectGanttView'
import { ProjectGroupChatDock } from '@/components/projects/ProjectGroupChatDock'
import { ProjectHubView } from '@/components/projects/ProjectHubView'
import { ProjectListView } from '@/components/projects/ProjectListView'
import { ProjectRoadmapView } from '@/components/projects/ProjectRoadmapView'
import { ProjectSettingsDialog } from '@/components/projects/ProjectSettingsDialog'
import { ProjectTestCaseView } from '@/components/projects/ProjectTestCaseView'
import { TaskDetailPanel } from '@/components/projects/TaskDetailPanel'
import { SidebarTrigger } from '@/components/ui/sidebar'
import {
  DEFAULT_WORKSPACE_ID,
  bootstrapProjectOwnerApi,
  createProjectApi,
  createProjectOwnerWindowApi,
  fetchProjectHubApi,
  getProjectSnapshotApi,
  initProjectOwnerApi,
  localTodayIso,
  updateProjectApi,
  updateProjectTaskApi,
  workspaceColorStyle,
  type ProjectAppType,
  type ProjectChatDraftRef,
  type ProjectTaskRecord,
} from '@/lib/project-api'

const VIEW_ICON: Record<ProjectAppType, ReactNode> = {
  board: <Kanban size={13.5} />,
  list: <List size={13.5} />,
  gantt: <GanttChartSquare size={13.5} />,
  calendar: <Calendar size={13.5} />,
  file: <FolderOpen size={13.5} />,
  testcase: <FlaskConical size={13.5} />,
  analysis: <BarChart3 size={13.5} />,
  roadmap: <Map size={13.5} />,
  activity: <Activity size={13.5} />,
}

const PRIO_WEIGHT: Record<string, number> = {
  'very-high': 5,
  high: 4,
  normal: 3,
  low: 2,
  'very-low': 1,
}

const WORKSPACE_STORAGE_KEY = 'astmora_projects_workspace'
const CHAT_OPEN_STORAGE_KEY = 'astmora_project_chat_open'
const CHAT_WIDTH_STORAGE_KEY = 'astmora_project_chat_width'

function readStoredWorkspace(): string {
  try {
    return localStorage.getItem(WORKSPACE_STORAGE_KEY) || DEFAULT_WORKSPACE_ID
  } catch {
    return DEFAULT_WORKSPACE_ID
  }
}

function readStoredChatOpen(): boolean {
  try {
    return localStorage.getItem(CHAT_OPEN_STORAGE_KEY) === '1'
  } catch {
    return false
  }
}

function readStoredChatWidth(): number {
  try {
    const n = Number(localStorage.getItem(CHAT_WIDTH_STORAGE_KEY))
    return Number.isFinite(n) && n >= 320 && n <= 640 ? n : 380
  } catch {
    return 380
  }
}

export function Projects() {
  const navigate = useNavigate()
  const qc = useQueryClient()
  const {
    workspace: workspaceParam,
    project: projectId,
    view: viewParam,
    task: taskId,
    section: sectionParam,
  } = useTabRouteSearch('/projects')

  const activeWorkspace = workspaceParam || readStoredWorkspace()

  const [searchText, setSearchText] = useState('')
  const [quickFilter, setQuickFilter] = useState<'all' | 'mine' | 'open' | 'today' | 'overdue'>('all')
  const [prioFilter, setPrioFilter] = useState('')
  const [tagFilter, setTagFilter] = useState('')
  const [sortBy, setSortBy] = useState<'manual' | 'due' | 'priority' | 'updated'>('manual')
  const [showFilterBar, setShowFilterBar] = useState(false)
  const [showArchivedOrRecycle, setShowArchivedOrRecycle] = useState(false)
  const [multiSelect, setMultiSelect] = useState(false)
  const [selectedIds, setSelectedIds] = useState<Set<string>>(() => new Set())
  const [settingsOpen, setSettingsOpen] = useState(false)
  const [ownerBusy, setOwnerBusy] = useState(false)
  const [ownerMenuOpen, setOwnerMenuOpen] = useState(false)

  // Quick Project Switcher Dropdown (replaces redundant [← 项目中心] button)
  const [switcherOpen, setSwitcherOpen] = useState(false)
  const [switcherQuery, setSwitcherQuery] = useState('')

  // Right-hand Project Group Chat Dock
  const [chatOpen, setChatOpen] = useState<boolean>(readStoredChatOpen)
  const [chatWidth, setChatWidth] = useState<number>(readStoredChatWidth)
  const [chatWide, setChatWide] = useState(false)
  const [chatDraftRef, setChatDraftRef] = useState<ProjectChatDraftRef | null>(null)

  const toggleChatOpen = (next?: boolean) => {
    setChatOpen((cur) => {
      const val = typeof next === 'boolean' ? next : !cur
      try {
        localStorage.setItem(CHAT_OPEN_STORAGE_KEY, val ? '1' : '0')
      } catch {
        // ignore
      }
      return val
    })
  }

  const handleChangeChatWidth = (w: number) => {
    setChatWidth(w)
    try {
      localStorage.setItem(CHAT_WIDTH_STORAGE_KEY, String(w))
    } catch {
      // ignore
    }
  }

  // Keyboard shortcut Ctrl/Cmd + J toggles Project Group Chat when inside a project
  useEffect(() => {
    if (!projectId) return
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'j') {
        e.preventDefault()
        toggleChatOpen()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [projectId])

  const agentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    staleTime: 30_000,
  })
  const hubQuery = useQuery({
    queryKey: ['projects-hub', 'all'],
    queryFn: () => fetchProjectHubApi('all'),
    staleTime: 15_000,
  })
  const groupsQuery = useQuery({
    queryKey: ['groups'],
    queryFn: () => listGroups('mine'),
    enabled: Boolean(projectId),
    staleTime: 10_000,
    refetchInterval: projectId ? 20_000 : false,
  })
  const snapQuery = useQuery({
    queryKey: ['project-snapshot', projectId ?? '', showArchivedOrRecycle],
    queryFn: () => getProjectSnapshotApi(projectId!, showArchivedOrRecycle),
    enabled: Boolean(projectId),
    staleTime: 8_000,
  })
  const runtimeOverviewQuery = useQuery({
    queryKey: ['runtime-overview'],
    queryFn: fetchRuntimeOverview,
    enabled: Boolean(projectId),
    staleTime: 10_000,
    refetchInterval: projectId ? 20_000 : false,
    retry: false,
  })

  const snap = snapQuery.data
  const project = snap?.project
  const projectWorkspace = useMemo(
    () => (hubQuery.data?.workspaces ?? []).find((w) => w.id === project?.workspace_id),
    [hubQuery.data?.workspaces, project?.workspace_id],
  )
  const ownerAgent = useMemo(
    () =>
      project?.owner_agent_id
        ? (agentsQuery.data ?? []).find((a) => a.id === project.owner_agent_id)
        : undefined,
    [agentsQuery.data, project?.owner_agent_id],
  )

  const chatUnreadCount = useMemo(() => {
    const gid = project?.chat_group_id?.trim()
    if (!gid || !groupsQuery.data) return 0
    const g = groupsQuery.data.groups.find((x) => x.id === gid)
    if (!g) return 0
    const read = groupsQuery.data.readSeqs[gid] ?? 0
    return Math.max(0, (g.latest_seq ?? 0) - read)
  }, [groupsQuery.data, project?.chat_group_id])

  const activeView: ProjectAppType = useMemo(() => {
    const apps = project?.meta.apps ?? []
    if (viewParam && apps.some((a) => a.app_type === viewParam)) {
      return viewParam as ProjectAppType
    }
    return apps[0]?.app_type ?? 'board'
  }, [project?.meta.apps, viewParam])

  const isTaskCentricView =
    activeView === 'board' ||
    activeView === 'list' ||
    activeView === 'gantt' ||
    activeView === 'calendar'

  const setProjectRoute = (next: {
    workspace?: string
    project?: string
    view?: string
    task?: string
    section?: string
  }) => {
    const ws = next.workspace ?? activeWorkspace
    void navigate({
      to: '/projects',
      search: {
        ...(ws ? { workspace: ws } : {}),
        ...(next.project ? { project: next.project } : {}),
        ...(next.view ? { view: next.view } : {}),
        ...(next.task ? { task: next.task } : {}),
        ...(next.section ? { section: next.section } : {}),
      },
    })
  }

  const handleChangeWorkspace = (wsId: string) => {
    try {
      localStorage.setItem(WORKSPACE_STORAGE_KEY, wsId)
    } catch {
      // ignore
    }
    setProjectRoute({ workspace: wsId })
  }

  const refreshAll = () => {
    void qc.invalidateQueries({ queryKey: ['agents'] })
    void qc.invalidateQueries({ queryKey: ['projects-hub'] })
    void qc.invalidateQueries({ queryKey: ['project-snapshot'] })
    void qc.invalidateQueries({ queryKey: ['project-analytics'] })
    void qc.invalidateQueries({ queryKey: ['project-activities'] })
    void qc.invalidateQueries({ queryKey: ['project-test-overview'] })
    void qc.invalidateQueries({ queryKey: ['project-test-run'] })
    void qc.invalidateQueries({ queryKey: ['projects-my-tasks'] })
    void qc.invalidateQueries({ queryKey: ['projects-global-cal'] })
  }

  const openChatWithRef = (ref: ProjectChatDraftRef) => {
    setChatDraftRef(ref)
    toggleChatOpen(true)
  }

  const switcherGroups = useMemo(() => {
    const allProjects = hubQuery.data?.active ?? []
    const workspaces = hubQuery.data?.workspaces ?? []
    const kw = switcherQuery.trim().toLowerCase()
    const matched = kw
      ? allProjects.filter(
          (p) =>
            p.name.toLowerCase().includes(kw) ||
            p.workspace_dir.toLowerCase().includes(kw),
        )
      : allProjects

    return workspaces
      .map((ws) => ({
        ws,
        items: matched.filter((p) => p.workspace_id === ws.id),
      }))
      .filter((g) => g.items.length > 0)
  }, [hubQuery.data?.active, hubQuery.data?.workspaces, switcherQuery])

  const today = localTodayIso()

  const filteredTasks = useMemo<ProjectTaskRecord[]>(() => {
    const base = snap?.tasks ?? []
    const needle = searchText.trim().toLowerCase()
    const filtered = base.filter((t) => {
      if (!showArchivedOrRecycle && t.status !== 'active') return false
      if (needle) {
        const match =
          t.title.toLowerCase().includes(needle) ||
          t.description.toLowerCase().includes(needle) ||
          t.owner.toLowerCase().includes(needle)
        if (!match) return false
      }
      if (prioFilter && t.priority !== prioFilter) return false
      if (tagFilter && !t.tags.includes(tagFilter)) return false
      if (quickFilter === 'mine' && t.owner !== '你') return false
      if (quickFilter === 'open' && t.completed) return false
      if (quickFilter === 'today' && (t.completed || t.due_date !== today)) return false
      if (quickFilter === 'overdue' && (t.completed || !t.due_date || t.due_date >= today)) {
        return false
      }
      return true
    })

    if (sortBy === 'manual') return filtered
    return [...filtered].sort((a, b) => {
      if (sortBy === 'due') {
        if (!a.due_date && !b.due_date) return a.sort_order - b.sort_order
        if (!a.due_date) return 1
        if (!b.due_date) return -1
        return a.due_date.localeCompare(b.due_date)
      }
      if (sortBy === 'priority') {
        return (PRIO_WEIGHT[b.priority] ?? 0) - (PRIO_WEIGHT[a.priority] ?? 0)
      }
      return b.updated_at.localeCompare(a.updated_at)
    })
  }, [prioFilter, quickFilter, searchText, showArchivedOrRecycle, snap?.tasks, sortBy, tagFilter, today])

  const orderedTaskIds = useMemo(
    () => filteredTasks.filter((t) => !t.parent_id).map((t) => t.id),
    [filteredTasks],
  )

  const isGlobalKanbanRedirect =
    !projectId && (sectionParam === 'board' || sectionParam === 'runtime')

  useEffect(() => {
    if (!isGlobalKanbanRedirect) return
    void navigate({
      to: '/kanban',
      search: {
        mode: sectionParam === 'runtime' ? 'runtime' : 'board',
        ...(taskId ? { task: taskId } : {}),
      },
      replace: true,
    })
  }, [isGlobalKanbanRedirect, navigate, sectionParam, taskId])

  if (!projectId) {
    if (isGlobalKanbanRedirect) {
      return (
        <main className="flex h-full min-h-0 flex-col items-center justify-center bg-background text-xs text-muted-foreground">
          正在前往全局看板…
        </main>
      )
    }
    return (
      <main className="flex h-full min-h-0 flex-col bg-background pb-[calc(env(safe-area-inset-bottom)+4.5rem)] md:pb-0">
        <PhoneBar navigation={<SidebarTrigger />} title="项目管理" subtitle="项目空间 · 甘特 · 日程" />
        <ProjectHubView
          workspaceId={activeWorkspace}
          onChangeWorkspace={handleChangeWorkspace}
          onOpenProject={(pid, view) => setProjectRoute({ workspace: activeWorkspace, project: pid, view })}
          onOpenTask={(pid, tid) => setProjectRoute({ workspace: activeWorkspace, project: pid, task: tid })}
        />
      </main>
    )
  }

  return (
    <main className="flex h-full min-h-0 flex-col bg-background pb-[calc(env(safe-area-inset-bottom)+4.5rem)] md:pb-0">
      <PhoneBar
        navigation={<SidebarTrigger />}
        title={project?.name ?? '项目管理'}
        subtitle={project?.is_template ? '项目模板预览' : undefined}
      />

      {/* Sleek Single-Row Project Header (No redundant [← 项目中心] button) */}
      <header className="flex shrink-0 flex-wrap items-center gap-2 border-b border-border bg-card/55 px-3.5 py-2 text-xs">
        {/* Left: Workspace + Project Quick Switcher Pill */}
        <div className="relative flex min-w-0 items-center gap-1">
          <button
            type="button"
            onClick={() => {
              setSwitcherQuery('')
              setSwitcherOpen((v) => !v)
            }}
            title="快速切换项目或返回项目大厅"
            className="inline-flex h-7 max-w-[260px] items-center gap-1.5 rounded-lg border border-border bg-background/80 px-2.5 text-left transition-colors hover:border-border-accent hover:bg-accent/60"
          >
            {projectWorkspace && !project?.is_template && (
              <span className="inline-flex shrink-0 items-center gap-1 text-[11px] text-muted-foreground">
                <span
                  className={`size-1.5 rounded-full ${
                    workspaceColorStyle(projectWorkspace.color).dot
                  }`}
                />
                <span>{projectWorkspace.name}</span>
                <span className="opacity-45">/</span>
              </span>
            )}
            <span className="truncate text-[13px] font-semibold text-foreground">
              {project?.name ?? '加载中…'}
            </span>
            <ChevronDown size={13} className="shrink-0 text-muted-foreground" />
          </button>

          {switcherOpen && (
            <>
              <div className="fixed inset-0 z-30" onClick={() => setSwitcherOpen(false)} />
              <div className="absolute left-0 top-8 z-40 flex w-72 flex-col overflow-hidden rounded-xl border border-border-accent bg-popover text-xs shadow-2xl">
                <div className="border-b border-border p-2">
                  <div className="flex h-7 items-center gap-1.5 rounded-md border border-border bg-background px-2">
                    <Search size={12} className="text-muted-foreground" />
                    <input
                      autoFocus
                      value={switcherQuery}
                      onChange={(e) => setSwitcherQuery(e.target.value)}
                      placeholder="搜索切换项目…"
                      className="w-full bg-transparent text-xs outline-none"
                    />
                  </div>
                </div>

                <div className="max-h-72 space-y-2 overflow-y-auto p-1.5">
                  {switcherGroups.map(({ ws, items }) => (
                    <div key={ws.id} className="space-y-0.5">
                      <div className="flex items-center gap-1.5 px-2 py-0.5 text-[10.5px] font-semibold text-muted-foreground">
                        <span className={`size-1.5 rounded-full ${workspaceColorStyle(ws.color).dot}`} />
                        <span>{ws.name}空间</span>
                      </div>
                      {items.map((p) => {
                        const active = p.id === project?.id
                        return (
                          <button
                            key={p.id}
                            type="button"
                            onClick={() => {
                              setSwitcherOpen(false)
                              setProjectRoute({
                                workspace: p.workspace_id,
                                project: p.id,
                                view: activeView,
                              })
                            }}
                            className={`flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left transition-colors ${
                              active
                                ? 'bg-accent font-medium text-foreground'
                                : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                            }`}
                          >
                            <span className="truncate">{p.name}</span>
                            <div className="flex shrink-0 items-center gap-1">
                              {p.starred && (
                                <Star size={11} className="fill-amber-400 text-amber-400" />
                              )}
                              {active && <Check size={12.5} className="text-primary" />}
                            </div>
                          </button>
                        )
                      })}
                    </div>
                  ))}
                </div>

                <div className="border-t border-border bg-muted/25 p-1">
                  <button
                    type="button"
                    onClick={() => {
                      setSwitcherOpen(false)
                      setProjectRoute({})
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-muted-foreground hover:bg-accent hover:text-foreground"
                  >
                    <LayoutGrid size={12.5} />
                    <span>查看全部项目大厅 / 模板库</span>
                  </button>
                </div>
              </div>
            </>
          )}

          {project && (
            <button
              type="button"
              onClick={async () => {
                await updateProjectApi(project.id, { starred: !project.starred })
                refreshAll()
              }}
              className="rounded p-1 text-muted-foreground hover:bg-accent"
              title={project.starred ? '取消收藏' : '收藏'}
            >
              <Star
                size={13.5}
                className={project.starred ? 'fill-amber-400 text-amber-400' : ''}
              />
            </button>
          )}

          {project?.is_template && (
            <button
              type="button"
              onClick={async () => {
                const created = await createProjectApi({
                  name: project.name.replace(/（模板）$/, ''),
                  workspace_id: activeWorkspace === 'all' ? DEFAULT_WORKSPACE_ID : activeWorkspace,
                  from_template_id: project.id,
                  init_workspace_dir: true,
                  auto_create_owner: true,
                  auto_init_owner: true,
                  skip_template_tasks: true,
                })
                refreshAll()
                setProjectRoute({ workspace: created.workspace_id, project: created.id })
              }}
              className="inline-flex h-7 items-center gap-1 rounded-md bg-primary px-2.5 text-[11px] font-medium text-primary-foreground"
            >
              <Sparkles size={12} />
              <span>使用此模板</span>
            </button>
          )}

          {/* Compact Owner Quick Menu */}
          {project && !project.is_template && !project.is_todo && (
            project.owner_agent_id ? (
              <div className="relative">
                <button
                  type="button"
                  onClick={() => setOwnerMenuOpen((v) => !v)}
                  title={`项目负责人：${ownerAgent?.name ?? project.owner_agent_id}`}
                  className="inline-flex h-7 items-center gap-1 rounded-md border border-violet-500/35 bg-violet-500/10 px-2 text-[11px] font-medium text-violet-300 hover:bg-violet-500/20"
                >
                  <Bot size={12} />
                  <span className="hidden max-w-[96px] truncate xl:inline">
                    {ownerAgent?.name ?? project.owner_agent_id}
                  </span>
                  <ChevronDown size={11} className="opacity-75" />
                </button>
                {ownerMenuOpen && (
                  <>
                    <div className="fixed inset-0 z-30" onClick={() => setOwnerMenuOpen(false)} />
                    <div className="absolute left-0 top-8 z-40 w-48 rounded-xl border border-border-accent bg-popover p-1 text-xs shadow-xl">
                      <button
                        type="button"
                        onClick={() => {
                          setOwnerMenuOpen(false)
                          void navigate({
                            to: '/',
                            search: { agent: project.owner_agent_id, window: '' },
                          })
                        }}
                        className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left hover:bg-accent"
                      >
                        <ExternalLink size={12.5} />
                        <span>负责人私聊窗口</span>
                      </button>
                      <button
                        type="button"
                        disabled={ownerBusy}
                        onClick={async () => {
                          setOwnerMenuOpen(false)
                          setOwnerBusy(true)
                          try {
                            const res = await createProjectOwnerWindowApi(project.id, {
                              title: `${project.name} · 并行工作`,
                            })
                            void navigate({
                              to: '/',
                              search: { agent: res.agent_id, window: res.session_id },
                            })
                          } finally {
                            setOwnerBusy(false)
                          }
                        }}
                        className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left hover:bg-accent"
                      >
                        <Plus size={12.5} />
                        <span>新开并行子窗口</span>
                      </button>
                      <button
                        type="button"
                        disabled={ownerBusy}
                        onClick={async () => {
                          setOwnerMenuOpen(false)
                          setOwnerBusy(true)
                          try {
                            const res = await initProjectOwnerApi(project.id)
                            void navigate({
                              to: '/',
                              search: { agent: res.owner_agent_id, window: res.session_id },
                            })
                          } finally {
                            setOwnerBusy(false)
                          }
                        }}
                        className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left hover:bg-accent"
                      >
                        <RefreshCw size={12.5} />
                        <span>重新扫描初始化项目</span>
                      </button>
                    </div>
                  </>
                )}
              </div>
            ) : (
              <button
                type="button"
                disabled={ownerBusy}
                onClick={async () => {
                  setOwnerBusy(true)
                  try {
                    const res = await bootstrapProjectOwnerApi(project.id, { auto_init: true })
                    refreshAll()
                    if (res.init_session_id) {
                      void navigate({
                        to: '/',
                        search: { agent: res.owner_agent.id, window: res.init_session_id },
                      })
                    }
                  } finally {
                    setOwnerBusy(false)
                  }
                }}
                className="inline-flex h-7 items-center gap-1 rounded-md border border-violet-500/40 bg-violet-500/15 px-2 text-[11px] font-medium text-violet-300 hover:bg-violet-500/25 disabled:opacity-50"
              >
                <Bot size={12} />
                <span>{ownerBusy ? '创建中…' : '创建负责人'}</span>
              </button>
            )
          )}
        </div>

        {/* Center: Multi-view Switcher */}
        {project && (
          <nav className="flex max-w-full items-center gap-0.5 overflow-x-auto rounded-lg border border-border bg-background/70 p-0.5">
            {project.meta.apps.map((app) => (
              <button
                key={app.app_type}
                type="button"
                onClick={() =>
                  setProjectRoute({ project: project.id, view: app.app_type, task: taskId })
                }
                className={`inline-flex h-6 shrink-0 items-center gap-1 rounded-md px-2 text-[11.5px] transition-colors ${
                  activeView === app.app_type
                    ? 'bg-accent font-medium text-foreground'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                {VIEW_ICON[app.app_type]}
                <span>{app.label || app.app_type}</span>
              </button>
            ))}
          </nav>
        )}

        {/* Right: Contextual Task Actions + Project Group Chat Toggle + Settings */}
        <div className="ms-auto flex flex-wrap items-center gap-1.5">
          {isTaskCentricView && (
            <>
              <div className="flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2">
                <Search size={12.5} className="text-muted-foreground" />
                <input
                  value={searchText}
                  onChange={(e) => setSearchText(e.target.value)}
                  placeholder="搜索任务…"
                  className="w-24 bg-transparent text-xs outline-none lg:w-32"
                />
                {searchText && (
                  <button type="button" onClick={() => setSearchText('')}>
                    <X size={12} className="text-muted-foreground hover:text-foreground" />
                  </button>
                )}
              </div>

              <button
                type="button"
                onClick={() => setShowFilterBar((v) => !v)}
                className={`inline-flex h-7 items-center gap-1 rounded-md border px-2 transition-colors ${
                  showFilterBar || quickFilter !== 'all' || prioFilter || tagFilter
                    ? 'border-primary bg-primary/15 text-primary'
                    : 'border-border text-muted-foreground hover:bg-accent hover:text-foreground'
                }`}
                title="筛选与排序"
              >
                <Filter size={12.5} />
                <span className="hidden xl:inline">筛选</span>
              </button>

              {activeView === 'board' && (
                <button
                  type="button"
                  onClick={() => {
                    setMultiSelect((v) => !v)
                    setSelectedIds(new Set())
                  }}
                  className={`inline-flex h-7 items-center gap-1 rounded-md border px-2 transition-colors ${
                    multiSelect
                      ? 'border-primary bg-primary/15 text-primary'
                      : 'border-border text-muted-foreground hover:bg-accent hover:text-foreground'
                  }`}
                  title="多选批量操作"
                >
                  <CheckSquare size={12.5} />
                </button>
              )}

              <button
                type="button"
                onClick={() => setShowArchivedOrRecycle((v) => !v)}
                className={`inline-flex h-7 items-center gap-1 rounded-md border px-2 transition-colors ${
                  showArchivedOrRecycle
                    ? 'border-amber-500/40 bg-amber-500/15 text-amber-300'
                    : 'border-border text-muted-foreground hover:bg-accent hover:text-foreground'
                }`}
                title="显示已归档和已删除任务"
              >
                <Trash2 size={12.5} />
              </button>
            </>
          )}

          {/* Primary Collaboration Entry: Project Group Chat Dock Toggle */}
          {project && !project.is_template && (
            <button
              type="button"
              onClick={() => toggleChatOpen()}
              title="展开/收起右侧项目群聊 (Ctrl/⌘ + J)"
              className={`relative inline-flex h-7 items-center gap-1.5 rounded-md border px-2.5 text-[11.5px] font-medium transition-colors ${
                chatOpen
                  ? 'border-primary bg-primary text-primary-foreground'
                  : 'border-primary/40 bg-primary/10 text-primary hover:bg-primary/20'
              }`}
            >
              <MessageSquare size={13} />
              <span>项目群</span>
              {!chatOpen && chatUnreadCount > 0 && (
                <span className="inline-flex min-w-[16px] items-center justify-center rounded-full bg-rose-500 px-1 text-[10px] font-bold text-white">
                  {chatUnreadCount > 99 ? '99+' : chatUnreadCount}
                </span>
              )}
            </button>
          )}

          {project && (
            <button
              type="button"
              onClick={() => setSettingsOpen(true)}
              title="项目设置"
              className="inline-flex size-7 items-center justify-center rounded-md border border-border text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <Settings size={13.5} />
            </button>
          )}
        </div>
      </header>

      {/* Expandable Task Filter & Sort Strip (Task views only) */}
      {isTaskCentricView && showFilterBar && project && (
        <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-border bg-card/30 px-4 py-2 text-xs">
          {(
            [
              ['all', '全部'],
              ['mine', '我负责的'],
              ['open', '未完成'],
              ['today', '今日到期'],
              ['overdue', '已逾期'],
            ] as const
          ).map(([id, lbl]) => (
            <button
              key={id}
              type="button"
              onClick={() => setQuickFilter(id)}
              className={`rounded-md border px-2 py-0.5 ${
                quickFilter === id
                  ? 'border-primary bg-primary/15 font-medium text-primary'
                  : 'border-border text-muted-foreground hover:bg-accent'
              }`}
            >
              {lbl}
            </button>
          ))}

          <select
            value={prioFilter}
            onChange={(e) => setPrioFilter(e.target.value)}
            className="h-7 rounded border border-border bg-background px-2 outline-none"
          >
            <option value="">全部优先级</option>
            <option value="very-high">非常紧急</option>
            <option value="high">紧急</option>
            <option value="normal">普通</option>
            <option value="low">较低</option>
            <option value="very-low">最低</option>
          </select>

          <select
            value={tagFilter}
            onChange={(e) => setTagFilter(e.target.value)}
            className="h-7 rounded border border-border bg-background px-2 outline-none"
          >
            <option value="">全部标签</option>
            {project.meta.tags.map((tg) => (
              <option key={tg.id} value={tg.id}>
                {tg.name}
              </option>
            ))}
          </select>

          <select
            value={sortBy}
            onChange={(e) => setSortBy(e.target.value as typeof sortBy)}
            className="h-7 rounded border border-border bg-background px-2 outline-none"
          >
            <option value="manual">手动排序</option>
            <option value="due">按截止时间</option>
            <option value="priority">按优先级</option>
            <option value="updated">按更新时间</option>
          </select>

          {(quickFilter !== 'all' || prioFilter || tagFilter || sortBy !== 'manual') && (
            <button
              type="button"
              onClick={() => {
                setQuickFilter('all')
                setPrioFilter('')
                setTagFilter('')
                setSortBy('manual')
              }}
              className="text-brand hover:underline"
            >
              重置筛选
            </button>
          )}
        </div>
      )}

      {/* Archived/Recycle Banner when enabled */}
      {isTaskCentricView && showArchivedOrRecycle && snap && (
        <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-amber-500/30 bg-amber-500/10 px-4 py-1.5 text-xs">
          <span className="font-medium text-amber-200">
            正在查看含归档/回收站任务（点击下列标签可一键恢复）：
          </span>
          {snap.tasks
            .filter((t) => t.status !== 'active')
            .slice(0, 8)
            .map((t) => (
              <button
                key={t.id}
                type="button"
                onClick={async () => {
                  await updateProjectTaskApi(t.id, { status: 'active' })
                  refreshAll()
                }}
                className="inline-flex items-center gap-1 rounded border border-amber-400/40 bg-background/80 px-2 py-0.5 text-[11px] hover:bg-accent"
              >
                <Plus size={10} />
                <span>还原：{t.title}</span>
              </button>
            ))}
        </div>
      )}

      {/* Split Workspace: Left Active Project View + Right Resizable Project Group Chat Dock */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
          {snapQuery.isLoading ? (
            <p className="p-6 text-sm text-muted-foreground">正在加载项目看板…</p>
          ) : snapQuery.isError || !project || !snap ? (
            <div className="p-6 text-sm text-destructive">项目不存在或加载失败。</div>
          ) : activeView === 'board' ? (
            <ProjectBoardView
              project={project}
              lists={snap.lists.filter((l) => l.status === 'active')}
              tasks={filteredTasks}
              runtimeMap={runtimeOverviewQuery.data?.issue_runtime}
              multiSelect={multiSelect}
              selectedIds={selectedIds}
              onToggleSelect={(tid) =>
                setSelectedIds((prev) => {
                  const next = new Set(prev)
                  if (next.has(tid)) next.delete(tid)
                  else next.add(tid)
                  return next
                })
              }
              onClearSelect={() => setSelectedIds(new Set())}
              onOpenTask={(tid) => setProjectRoute({ project: project.id, view: activeView, task: tid })}
              onDiscussTask={(t) =>
                openChatWithRef({ kind: 'task', id: t.id, title: t.title })
              }
              onChanged={refreshAll}
            />
          ) : activeView === 'list' ? (
            <ProjectListView
              project={project}
              lists={snap.lists.filter((l) => l.status === 'active')}
              tasks={filteredTasks}
              onOpenTask={(tid) => setProjectRoute({ project: project.id, view: activeView, task: tid })}
              onChanged={refreshAll}
            />
          ) : activeView === 'gantt' ? (
            <ProjectGanttView
              project={project}
              lists={snap.lists.filter((l) => l.status === 'active')}
              tasks={filteredTasks}
              links={snap.links}
              onOpenTask={(tid) => setProjectRoute({ project: project.id, view: activeView, task: tid })}
              onChanged={refreshAll}
            />
          ) : activeView === 'calendar' ? (
            <ProjectCalendarView
              project={project}
              lists={snap.lists.filter((l) => l.status === 'active')}
              tasks={filteredTasks}
              onOpenTask={(tid) => setProjectRoute({ project: project.id, view: activeView, task: tid })}
              onChanged={refreshAll}
            />
          ) : activeView === 'file' ? (
            <ProjectFilesView project={project} onProjectUpdated={refreshAll} />
          ) : activeView === 'testcase' ? (
            <ProjectTestCaseView
              project={project}
              tasks={snap.tasks.filter((t) => t.status === 'active')}
              onOpenTask={(tid) => setProjectRoute({ project: project.id, view: activeView, task: tid })}
              onDiscussCase={(tc) =>
                openChatWithRef({
                  kind: 'testcase',
                  id: tc.id,
                  code: tc.code,
                  title: tc.title,
                })
              }
              onChanged={refreshAll}
            />
          ) : activeView === 'analysis' ? (
            <ProjectAnalysisView project={project} onChanged={refreshAll} />
          ) : activeView === 'roadmap' ? (
            <ProjectRoadmapView
              projectId={project.id}
              onOpenTask={(tid) => setProjectRoute({ project: project.id, view: activeView, task: tid })}
            />
          ) : (
            <ProjectActivityView
              projectId={project.id}
              onOpenTask={(tid) => setProjectRoute({ project: project.id, view: activeView, task: tid })}
            />
          )}
        </div>

        {project && !project.is_template && (
          <ProjectGroupChatDock
            project={project}
            routeProjectId={projectId}
            key={project.id}
            open={chatOpen}
            width={chatWidth}
            wideMode={chatWide}
            onChangeWidth={handleChangeChatWidth}
            onToggleWide={() => setChatWide((v) => !v)}
            onClose={() => toggleChatOpen(false)}
            draftRefItem={chatDraftRef}
            onClearDraftRef={() => setChatDraftRef(null)}
            onOpenTask={(tid) =>
              setProjectRoute({ project: project.id, view: activeView, task: tid })
            }
            onOpenTestView={() =>
              setProjectRoute({ project: project.id, view: 'testcase' })
            }
            onProjectUpdated={refreshAll}
          />
        )}
      </div>

      {/* Task Detail Dialog / Drawer */}
      {taskId && project && snap && (
        <TaskDetailPanel
          project={project}
          lists={snap.lists.filter((l) => l.status === 'active')}
          allTasks={snap.tasks}
          taskId={taskId}
          orderedTaskIds={orderedTaskIds}
          onSelectTask={(tid) => setProjectRoute({ project: project.id, view: activeView, task: tid })}
          onClose={() => setProjectRoute({ project: project.id, view: activeView })}
          onChanged={refreshAll}
        />
      )}

      {/* Project Settings Modal */}
      {settingsOpen && project && (
        <ProjectSettingsDialog
          project={project}
          workspaces={hubQuery.data?.workspaces ?? []}
          groups={hubQuery.data?.groups ?? []}
          onClose={() => setSettingsOpen(false)}
          onUpdated={refreshAll}
          onDeleted={() => {
            refreshAll()
            setProjectRoute({})
          }}
          onOpenProject={(pid) => setProjectRoute({ project: pid })}
        />
      )}
    </main>
  )
}
