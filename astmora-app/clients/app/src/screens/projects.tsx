import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate, useSearch } from '@tanstack/react-router'
import {
  Activity,
  ArrowLeft,
  BarChart3,
  Bot,
  Calendar,
  CheckSquare,
  Filter,
  FolderOpen,
  GanttChartSquare,
  Kanban,
  List,
  Plus,
  RefreshCw,
  Search,
  Settings,
  Sparkles,
  Star,
  Trash2,
  X,
} from 'lucide-react'
import { useMemo, useState, type ReactNode } from 'react'

import { listAgents } from '@/api'

import { PhoneBar } from '@/components/phone-bar'
import { ProjectActivityView } from '@/components/projects/ProjectActivityView'
import { ProjectAnalysisView } from '@/components/projects/ProjectAnalysisView'
import { ProjectBoardView } from '@/components/projects/ProjectBoardView'
import { ProjectCalendarView } from '@/components/projects/ProjectCalendarView'
import { ProjectFilesView } from '@/components/projects/ProjectFilesView'
import { ProjectGanttView } from '@/components/projects/ProjectGanttView'
import { ProjectHubView } from '@/components/projects/ProjectHubView'
import { ProjectListView } from '@/components/projects/ProjectListView'
import { ProjectSettingsDialog } from '@/components/projects/ProjectSettingsDialog'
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
  type ProjectTaskRecord,
} from '@/lib/project-api'

const VIEW_ICON: Record<ProjectAppType, ReactNode> = {
  board: <Kanban size={13.5} />,
  list: <List size={13.5} />,
  gantt: <GanttChartSquare size={13.5} />,
  calendar: <Calendar size={13.5} />,
  file: <FolderOpen size={13.5} />,
  analysis: <BarChart3 size={13.5} />,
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

function readStoredWorkspace(): string {
  try {
    return localStorage.getItem(WORKSPACE_STORAGE_KEY) || DEFAULT_WORKSPACE_ID
  } catch {
    return DEFAULT_WORKSPACE_ID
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
  } = useSearch({ from: '/projects' })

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
  const snapQuery = useQuery({
    queryKey: ['project-snapshot', projectId ?? '', showArchivedOrRecycle],
    queryFn: () => getProjectSnapshotApi(projectId!, showArchivedOrRecycle),
    enabled: Boolean(projectId),
    staleTime: 8_000,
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

  const activeView: ProjectAppType = useMemo(() => {
    const apps = project?.meta.apps ?? []
    if (viewParam && apps.some((a) => a.app_type === viewParam)) {
      return viewParam as ProjectAppType
    }
    return apps[0]?.app_type ?? 'board'
  }, [project?.meta.apps, viewParam])

  const setProjectRoute = (next: {
    workspace?: string
    project?: string
    view?: string
    task?: string
  }) => {
    const ws = next.workspace ?? activeWorkspace
    void navigate({
      to: '/projects',
      search: {
        ...(ws ? { workspace: ws } : {}),
        ...(next.project ? { project: next.project } : {}),
        ...(next.view ? { view: next.view } : {}),
        ...(next.task ? { task: next.task } : {}),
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
    void qc.invalidateQueries({ queryKey: ['projects-my-tasks'] })
    void qc.invalidateQueries({ queryKey: ['projects-global-cal'] })
  }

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

  if (!projectId) {
    return (
      <main className="flex h-full min-h-0 flex-col bg-background pb-[calc(env(safe-area-inset-bottom)+4.5rem)] md:pb-0">
        <PhoneBar navigation={<SidebarTrigger />} title="项目管理" subtitle="看板 · 甘特 · 日历" />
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

      {/* Project Top Header */}
      <header className="flex shrink-0 flex-wrap items-center gap-2 border-b border-border bg-card/55 px-3.5 py-2 text-xs">
        <button
          type="button"
          onClick={() => setProjectRoute({})}
          className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <ArrowLeft size={13} />
          <span>项目中心</span>
        </button>

        <div className="flex min-w-0 items-center gap-1.5">
          {projectWorkspace && !project?.is_template && (
            <button
              type="button"
              onClick={() => handleChangeWorkspace(projectWorkspace.id)}
              title={`切换到「${projectWorkspace.name}」工作空间`}
              className={`hidden shrink-0 items-center gap-1 rounded border px-1.5 py-0.5 text-[10.5px] sm:inline-flex ${
                workspaceColorStyle(projectWorkspace.color).badge
              }`}
            >
              <span
                className={`size-1.5 rounded-full ${
                  workspaceColorStyle(projectWorkspace.color).dot
                }`}
              />
              <span>{projectWorkspace.name}</span>
            </button>
          )}
          <h1 className="max-w-[200px] truncate text-sm font-semibold text-foreground">
            {project?.name ?? '加载中…'}
          </h1>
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
              <span>使用此模板创建项目</span>
            </button>
          )}
          {project && !project.is_template && !project.is_todo && (
            project.owner_agent_id ? (
              <div className="inline-flex h-7 items-center overflow-hidden rounded-md border border-violet-500/35 bg-violet-500/10 text-[11px]">
                <button
                  type="button"
                  title="打开项目负责人主对话"
                  onClick={() =>
                    void navigate({
                      to: '/',
                      search: { agent: project.owner_agent_id, window: '' },
                    })
                  }
                  className="inline-flex h-full items-center gap-1 px-2 font-medium text-violet-300 hover:bg-violet-500/20"
                >
                  <Bot size={12} />
                  <span className="max-w-[120px] truncate">
                    {ownerAgent?.name ?? project.owner_agent_id}
                  </span>
                </button>
                <button
                  type="button"
                  disabled={ownerBusy}
                  title="为项目负责人新开一个并行工作窗口（一人成军多线推进）"
                  onClick={async () => {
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
                  className="inline-flex h-full items-center gap-0.5 border-s border-violet-500/25 px-1.5 text-violet-200 hover:bg-violet-500/20 disabled:opacity-50"
                >
                  <Plus size={11.5} />
                  <span className="hidden md:inline">新窗口</span>
                </button>
                <button
                  type="button"
                  disabled={ownerBusy}
                  title="让负责人重新扫描项目仓库并初始化项目档案"
                  onClick={async () => {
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
                  className="inline-flex h-full items-center border-s border-violet-500/25 px-1.5 text-violet-200 hover:bg-violet-500/20 disabled:opacity-50"
                >
                  <RefreshCw size={11} className={ownerBusy ? 'animate-spin' : ''} />
                </button>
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
                <span>{ownerBusy ? '创建中…' : '一键创建项目负责人'}</span>
              </button>
            )
          )}
        </div>

        {/* Multi-view Switcher */}
        {project && (
          <nav className="flex items-center gap-1 overflow-x-auto rounded-lg border border-border bg-background/70 p-0.5">
            {project.meta.apps.map((app) => (
              <button
                key={app.app_type}
                type="button"
                onClick={() =>
                  setProjectRoute({ project: project.id, view: app.app_type, task: taskId })
                }
                className={`inline-flex h-6 shrink-0 items-center gap-1.5 rounded-md px-2.5 text-[11.5px] transition-colors ${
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

        {/* Search & Toolbar Actions */}
        <div className="ms-auto flex flex-wrap items-center gap-1.5">
          <div className="flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2">
            <Search size={12.5} className="text-muted-foreground" />
            <input
              value={searchText}
              onChange={(e) => setSearchText(e.target.value)}
              placeholder="搜索任务…"
              className="w-28 bg-transparent text-xs outline-none sm:w-36"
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
          >
            <Filter size={12.5} />
            <span className="hidden sm:inline">筛选</span>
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
              <span className="hidden lg:inline">多选</span>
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
            <span className="hidden lg:inline">归档/回收</span>
          </button>

          {project && (
            <button
              type="button"
              onClick={() => setSettingsOpen(true)}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <Settings size={13} />
              <span className="hidden sm:inline">设置</span>
            </button>
          )}
        </div>
      </header>

      {/* Expandable Filter & Sort Strip */}
      {showFilterBar && project && (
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
                  ? 'border-primary bg-primary/15 text-primary font-medium'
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
      {showArchivedOrRecycle && snap && (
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

      {/* Active View Body */}
      {snapQuery.isLoading ? (
        <p className="p-6 text-sm text-muted-foreground">正在加载项目看板…</p>
      ) : snapQuery.isError || !project || !snap ? (
        <div className="p-6 text-sm text-destructive">项目不存在或加载失败。</div>
      ) : activeView === 'board' ? (
        <ProjectBoardView
          project={project}
          lists={snap.lists.filter((l) => l.status === 'active')}
          tasks={filteredTasks}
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
      ) : activeView === 'analysis' ? (
        <ProjectAnalysisView project={project} onChanged={refreshAll} />
      ) : (
        <ProjectActivityView
          projectId={project.id}
          onOpenTask={(tid) => setProjectRoute({ project: project.id, view: activeView, task: tid })}
        />
      )}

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
