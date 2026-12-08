import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  Archive,
  ArrowRightLeft,
  ArrowUpRight,
  Bot,
  Briefcase,
  Building2,
  Calendar as CalendarIcon,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Circle,
  Clock,
  Copy,
  Edit3,
  ExternalLink,
  Folder,
  FolderInput,
  FolderKanban,
  FolderPlus,
  GitBranch,
  Globe,
  Kanban,
  Layers,
  LayoutTemplate,
  ListTodo,
  MessageSquare,
  MoreHorizontal,
  Plus,
  Rocket,
  RotateCcw,
  Search,
  ShieldCheck,
  Sparkles,
  Star,
  Trash2,
  User,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import {
  DEFAULT_WORKSPACE_ID,
  WORKSPACE_COLORS,
  copyProjectApi,
  createGroupApi,
  createProjectApi,
  createProjectTaskApi,
  createProjectWorkspaceApi,
  deleteGroupApi,
  deleteProjectApi,
  deleteProjectWorkspaceApi,
  extractGitRepoName,
  fetchGlobalCalendarApi,
  fetchMyTasksApi,
  fetchProjectHubApi,
  formatGitRepoLabel,
  getProjectSnapshotApi,
  isExternalProjectDir,
  localTodayIso,
  priorityInfo,
  probeProjectDirApi,
  PROJECT_COVERS,
  projectCoverStyle,
  safeExternalGitHref,
  updateGroupApi,
  updateProjectApi,
  updateProjectTaskApi,
  updateProjectWorkspaceApi,
  workspaceColorStyle,
  type MyTaskItem,
  type ProbeDirResult,
  type ProjectGroup,
  type ProjectRecord,
  type ProjectWorkspace,
} from '@/lib/project-api'
import {
  CREATE_PROJECT_DIALOG_TITLE_ID,
  DIALOG_FOCUSABLE_SELECTOR,
  dialogAriaProps,
  isBackdropClick,
  isFocusableElement,
  nextFocusableIndex,
  shouldDismissOnEscape,
} from '@/lib/modal-dismiss'

type HubSection =
  | { kind: 'all' }
  | { kind: 'fav' }
  | { kind: 'group'; groupId: string }
  | { kind: 'archived' }
  | { kind: 'recycle' }
  | { kind: 'my-tasks' }
  | { kind: 'calendar' }
  | { kind: 'templates' }

const WS_ICON_OPTIONS = [
  { id: 'user', label: '个人', Icon: User },
  { id: 'building', label: '公司', Icon: Building2 },
  { id: 'briefcase', label: '业务', Icon: Briefcase },
  { id: 'rocket', label: '实验', Icon: Rocket },
  { id: 'globe', label: '外部', Icon: Globe },
  { id: 'layers', label: '综合', Icon: Layers },
] as const

function WorkspaceIcon({ icon, size = 14 }: { icon: string; size?: number }) {
  const found = WS_ICON_OPTIONS.find((x) => x.id === icon)
  const IconComp = found?.Icon ?? Layers
  return <IconComp size={size} />
}

export function ProjectHubView({
  workspaceId,
  onChangeWorkspace,
  onOpenProject,
  onOpenTask,
}: {
  workspaceId: string
  onChangeWorkspace: (wsId: string) => void
  onOpenProject: (projectId: string, view?: string) => void
  onOpenTask: (projectId: string, taskId: string) => void
}) {
  const qc = useQueryClient()
  const navigate = useNavigate()
  const [section, setSection] = useState<HubSection>({ kind: 'all' })
  const selectSection = setSection
  const [taskFilter, setTaskFilter] = useState<'all' | 'todo' | 'today' | 'overdue' | 'done'>('todo')
  const [tplCat, setTplCat] = useState('全部')
  const [quickTodoTitle, setQuickTodoTitle] = useState('')
  const [quickBusy, setQuickBusy] = useState(false)
  const [createOpen, setCreateOpen] = useState(false)
  const [createName, setCreateName] = useState('')
  const [createDesc, setCreateDesc] = useState('')
  const [createWsId, setCreateWsId] = useState(DEFAULT_WORKSPACE_ID)
  const [createGroupId, setCreateGroupId] = useState('')
  const [createTplId, setCreateTplId] = useState('')
  const [createCover, setCreateCover] = useState(PROJECT_COVERS[0].id)
  const [createDirMode, setCreateDirMode] = useState<'auto' | 'local' | 'none'>('auto')
  const [createLocalPath, setCreateLocalPath] = useState('')
  const [createGitUrl, setCreateGitUrl] = useState('')
  const [createGitBranch, setCreateGitBranch] = useState('')
  const [createCloneGit, setCreateCloneGit] = useState(true)
  const [createAutoOwner, setCreateAutoOwner] = useState(true)
  const [createAutoInit, setCreateAutoInit] = useState(true)
  const [createOwnerName, setCreateOwnerName] = useState('')
  const [createAutoReviewer, setCreateAutoReviewer] = useState(true)
  const [createAutoGroup, setCreateAutoGroup] = useState(true)
  const [probeLoading, setProbeLoading] = useState(false)
  const [probeResult, setProbeResult] = useState<ProbeDirResult | null>(null)
  const [probeErr, setProbeErr] = useState('')
  const [createBusy, setCreateBusy] = useState(false)
  const [createErr, setCreateErr] = useState('')
  /** Element that opened the create dialog, so focus can return to it on close (工单 #17). */
  const createTriggerRef = useRef<HTMLElement | null>(null)
  const createDialogRef = useRef<HTMLDivElement | null>(null)
  const createOpenPrevRef = useRef(false)
  const [menuProjId, setMenuProjId] = useState<string | null>(null)
  const [groupDraft, setGroupDraft] = useState<{ mode: 'add' | 'edit'; id?: string; name: string } | null>(null)
  const [wsMenuOpen, setWsMenuOpen] = useState(false)
  const [wsDraft, setWsDraft] = useState<{
    mode: 'add' | 'edit'
    id?: string
    name: string
    description: string
    icon: string
    color: string
  } | null>(null)
  const [wsBusy, setWsBusy] = useState(false)
  const [wsErr, setWsErr] = useState('')
  const [calCursor, setCalCursor] = useState(() => {
    const d = new Date()
    return new Date(d.getFullYear(), d.getMonth(), 1)
  })

  const hubQuery = useQuery({
    queryKey: ['projects-hub', workspaceId],
    queryFn: () => fetchProjectHubApi(workspaceId),
    staleTime: 10_000,
  })
  const allGroupsQuery = useQuery({
    queryKey: ['projects-groups-all'],
    queryFn: () => fetchProjectHubApi('all').then((r) => r.groups),
    enabled: createOpen,
    staleTime: 10_000,
  })
  const myTasksQuery = useQuery({
    queryKey: ['projects-my-tasks', workspaceId],
    queryFn: () => fetchMyTasksApi(workspaceId),
    enabled: section.kind === 'my-tasks',
    staleTime: 8_000,
  })
  const calQuery = useQuery({
    queryKey: ['projects-global-cal', workspaceId],
    queryFn: () => fetchGlobalCalendarApi(workspaceId),
    enabled: section.kind === 'calendar',
    staleTime: 10_000,
  })

  const hub = hubQuery.data
  const workspaces = hub?.workspaces ?? []
  const groups = hub?.groups ?? []
  const today = localTodayIso()

  const activeWorkspaceObj = useMemo(
    () => workspaces.find((w) => w.id === workspaceId) ?? null,
    [workspaces, workspaceId],
  )
  const workspaceMap = useMemo(() => {
    const m = new Map<string, ProjectWorkspace>()
    workspaces.forEach((w) => m.set(w.id, w))
    return m
  }, [workspaces])

  const totalWorkspaceProjects = useMemo(
    () => workspaces.reduce((sum, w) => sum + w.project_count, 0),
    [workspaces],
  )

  const invalidateHub = () => {
    void qc.invalidateQueries({ queryKey: ['projects-hub'] })
    void qc.invalidateQueries({ queryKey: ['projects-groups-all'] })
    void qc.invalidateQueries({ queryKey: ['projects-my-tasks'] })
    void qc.invalidateQueries({ queryKey: ['projects-global-cal'] })
  }

  const switchWorkspace = (wsId: string) => {
    setWsMenuOpen(false)
    if (section.kind === 'group') {
      selectSection({ kind: 'all' })
    }
    onChangeWorkspace(wsId)
  }

  const displayedProjects = useMemo<ProjectRecord[]>(() => {
    if (!hub) return []
    switch (section.kind) {
      case 'fav':
        return hub.fav
      case 'archived':
        return hub.archived
      case 'recycle':
        return hub.recycle
      case 'group':
        return hub.active.filter((p) => p.group_id === section.groupId)
      case 'all':
      default:
        return hub.active
    }
  }, [hub, section])

  const filteredMyTasks = useMemo<MyTaskItem[]>(() => {
    const all = myTasksQuery.data?.items ?? []
    switch (taskFilter) {
      case 'todo':
        return all.filter((it) => !it.completed)
      case 'done':
        return all.filter((it) => it.completed)
      case 'today':
        return all.filter((it) => !it.completed && it.due_date === today)
      case 'overdue':
        return all.filter((it) => !it.completed && Boolean(it.due_date) && it.due_date < today)
      default:
        return all
    }
  }, [myTasksQuery.data?.items, taskFilter, today])

  const templateCategories = useMemo(() => {
    const cats = new Set<string>(['全部'])
    for (const tpl of hub?.templates ?? []) {
      cats.add(tpl.template_category || '自定义')
    }
    return Array.from(cats)
  }, [hub?.templates])

  const openCreateModal = (
    fromTplId = '',
    tplTitle = '',
    dirMode: 'auto' | 'local' | 'none' = 'auto',
  ) => {
    const targetWs = workspaceId === 'all' ? DEFAULT_WORKSPACE_ID : workspaceId
    setCreateTplId(fromTplId)
    setCreateName(tplTitle ? `${tplTitle}` : '')
    setCreateDesc('')
    setCreateWsId(targetWs)
    setCreateGroupId(section.kind === 'group' ? section.groupId : '')
    setCreateCover(PROJECT_COVERS[Math.floor(Math.random() * PROJECT_COVERS.length)].id)
    setCreateDirMode(dirMode)
    setCreateLocalPath('')
    setCreateGitUrl('')
    setCreateGitBranch('')
    setCreateCloneGit(true)
    setCreateAutoOwner(true)
    setCreateAutoInit(true)
    setCreateOwnerName('')
    setCreateAutoReviewer(true)
    setCreateAutoGroup(true)
    setProbeResult(null)
    setProbeErr('')
    setCreateErr('')
    setCreateOpen(true)
  }

  /** Remember the button that opened the dialog (called from its onClick). */
  const rememberCreateTrigger = (el: EventTarget | null) => {
    createTriggerRef.current = el instanceof HTMLElement ? el : null
  }

  /** Close the create dialog and hand focus back to the trigger button. */
  const closeCreateModal = useCallback(() => {
    setCreateOpen(false)
  }, [])

  // Escape closes the dialog (unless creating/cloning) and Tab is trapped inside it.
  useEffect(() => {
    if (!createOpen) return
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return
      if (shouldDismissOnEscape(e.key, createBusy)) {
        e.preventDefault()
        e.stopPropagation()
        closeCreateModal()
        return
      }
      if (e.key !== 'Tab') return
      const root = createDialogRef.current
      if (!root) return
      const nodes = Array.from(root.querySelectorAll<HTMLElement>(DIALOG_FOCUSABLE_SELECTOR)).filter(
        isFocusableElement,
      )
      const next = nextFocusableIndex(
        nodes.indexOf(document.activeElement as HTMLElement),
        nodes.length,
        e.shiftKey,
      )
      if (next < 0) return
      e.preventDefault()
      nodes[next].focus()
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [createOpen, createBusy, closeCreateModal])

  // Focus returns to the trigger button once the dialog is dismissed.
  useEffect(() => {
    if (createOpenPrevRef.current && !createOpen) {
      const trigger = createTriggerRef.current
      if (trigger && document.contains(trigger)) trigger.focus()
    }
    createOpenPrevRef.current = createOpen
  }, [createOpen])

  const handleProbeLocalDir = async () => {
    const path = createLocalPath.trim()
    if (!path) {
      setProbeErr('请输入本机目录路径')
      return
    }
    setProbeLoading(true)
    setProbeErr('')
    try {
      const res = await probeProjectDirApi(path)
      setProbeResult(res)
      setCreateLocalPath(res.path)
      if (!createName.trim()) setCreateName(res.suggested_name)
      if (!createDesc.trim()) setCreateDesc(res.suggested_description)
      if (!createGitUrl.trim() && res.git_url) setCreateGitUrl(res.git_url)
    } catch (e) {
      setProbeResult(null)
      setProbeErr(e instanceof Error ? e.message : '扫描目录失败')
    } finally {
      setProbeLoading(false)
    }
  }

  const submitCreate = async () => {
    const name = createName.trim()
    if (!name) {
      setCreateErr('请输入项目名称')
      return
    }
    if (createDirMode === 'local' && !createLocalPath.trim()) {
      setCreateErr('请输入要绑定的本机目录路径（例如 /path/to/workspace/projects/my-app）')
      return
    }
    setCreateBusy(true)
    setCreateErr('')
    const gitUrlTrimmed = createGitUrl.trim()
    const shouldCloneGit = createDirMode === 'auto' && createCloneGit && Boolean(gitUrlTrimmed)
    try {
      const created = await createProjectApi({
        name,
        workspace_id: createWsId,
        description: createDesc.trim(),
        group_id: createGroupId,
        workspace_dir: createDirMode === 'local' ? createLocalPath.trim() : undefined,
        git_url: gitUrlTrimmed || undefined,
        git_branch: shouldCloneGit && createGitBranch.trim() ? createGitBranch.trim() : undefined,
        clone_git_repo: shouldCloneGit,
        cover: createCover,
        from_template_id: createTplId,
        init_workspace_dir: createDirMode === 'auto',
        auto_create_owner: createAutoOwner,
        auto_init_owner: createAutoOwner && createAutoInit,
        owner_name: createAutoOwner && createOwnerName.trim() ? createOwnerName.trim() : undefined,
        auto_create_reviewer: createAutoReviewer,
        auto_create_group: createAutoGroup,
        skip_template_tasks: createAutoOwner,
      })
      invalidateHub()
      void qc.invalidateQueries({ queryKey: ['agents'] })
      void qc.invalidateQueries({ queryKey: ['groups'] })
      // Navigating away: do not pull focus back to the trigger button.
      createTriggerRef.current = null
      setCreateOpen(false)
      onOpenProject(created.id, createDirMode === 'local' ? 'file' : undefined)
    } catch (e) {
      setCreateErr(e instanceof Error ? e.message : '创建项目失败')
    } finally {
      setCreateBusy(false)
    }
  }

  const submitWorkspace = async () => {
    if (!wsDraft) return
    const name = wsDraft.name.trim()
    if (!name) {
      setWsErr('请输入工作空间名称')
      return
    }
    setWsBusy(true)
    setWsErr('')
    try {
      if (wsDraft.mode === 'edit' && wsDraft.id) {
        await updateProjectWorkspaceApi(wsDraft.id, {
          name,
          description: wsDraft.description.trim(),
          icon: wsDraft.icon,
          color: wsDraft.color,
        })
      } else {
        const created = await createProjectWorkspaceApi({
          name,
          description: wsDraft.description.trim(),
          icon: wsDraft.icon,
          color: wsDraft.color,
        })
        onChangeWorkspace(created.id)
      }
      setWsDraft(null)
      invalidateHub()
    } catch (e) {
      setWsErr(e instanceof Error ? e.message : '保存工作空间失败')
    } finally {
      setWsBusy(false)
    }
  }

  const quickCreateTodo = async () => {
    const title = quickTodoTitle.trim()
    const todoProj = hub?.todo
    if (!title || !todoProj || quickBusy) return
    setQuickBusy(true)
    try {
      const snap = await getProjectSnapshotApi(todoProj.id)
      const listId = snap.lists[0]?.id
      if (!listId) return
      await createProjectTaskApi(todoProj.id, {
        list_id: listId,
        title,
        owner: '你',
        due_date: taskFilter === 'today' ? today : '',
      })
      setQuickTodoTitle('')
      invalidateHub()
    } finally {
      setQuickBusy(false)
    }
  }

  const calDays = useMemo(() => {
    const y = calCursor.getFullYear()
    const m = calCursor.getMonth()
    const first = new Date(y, m, 1)
    const startOffset = (first.getDay() + 6) % 7 // Monday first
    const cells: Array<{ date: string; day: number; inMonth: boolean }> = []
    const cur = new Date(y, m, 1 - startOffset)
    for (let i = 0; i < 42; i++) {
      const iso = `${cur.getFullYear()}-${String(cur.getMonth() + 1).padStart(2, '0')}-${String(
        cur.getDate(),
      ).padStart(2, '0')}`
      cells.push({ date: iso, day: cur.getDate(), inMonth: cur.getMonth() === m })
      cur.setDate(cur.getDate() + 1)
    }
    return cells
  }, [calCursor])

  const groupNameMap = useMemo(() => {
    const m = new Map<string, string>()
    groups.forEach((g) => m.set(g.id, g.name))
    return m
  }, [groups])

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col md:flex-row">
      {/* Left Project Hub Sidebar */}
      <aside className="flex shrink-0 flex-col border-b border-border bg-panel/70 md:h-full md:w-64 md:border-b-0 md:border-e">
        {/* Workspace Switcher Header */}
        <div className="relative flex h-12 shrink-0 items-center justify-between gap-2 border-b border-border px-3">
          <button
            type="button"
            onClick={() => setWsMenuOpen((v) => !v)}
            className="flex min-w-0 flex-1 items-center gap-2 rounded-lg px-1.5 py-1 text-left transition-colors hover:bg-accent/70"
            title="切换或管理工作空间"
          >
            <span
              className={`inline-flex size-6 shrink-0 items-center justify-center rounded-md border ${
                activeWorkspaceObj
                  ? workspaceColorStyle(activeWorkspaceObj.color).badge
                  : 'border-border bg-muted text-foreground'
              }`}
            >
              <WorkspaceIcon icon={activeWorkspaceObj?.icon ?? 'layers'} size={13.5} />
            </span>
            <span className="min-w-0 flex-1 truncate text-[13.5px] font-semibold text-foreground">
              {activeWorkspaceObj ? activeWorkspaceObj.name : '全部空间'}
            </span>
            <ChevronDown size={13.5} className="shrink-0 text-muted-foreground" />
          </button>

          <button
            type="button"
            onClick={(e) => {
              rememberCreateTrigger(e.currentTarget)
              openCreateModal()
            }}
            className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md bg-primary px-2.5 text-xs font-medium text-primary-foreground hover:bg-primary/90"
          >
            <Plus size={13} />
            <span>新建</span>
          </button>

          {wsMenuOpen && (
            <>
              <div className="fixed inset-0 z-30" onClick={() => setWsMenuOpen(false)} />
              <div className="absolute left-2.5 right-2.5 top-11 z-40 rounded-xl border border-border-accent bg-popover p-1.5 text-xs shadow-2xl">
                <div className="px-2 py-1 text-[10.5px] font-medium uppercase tracking-wider text-muted-foreground">
                  切换工作空间
                </div>
                <div className="max-h-60 space-y-0.5 overflow-y-auto">
                  {workspaces.map((ws) => {
                    const active = workspaceId === ws.id
                    const st = workspaceColorStyle(ws.color)
                    return (
                      <div
                        key={ws.id}
                        className={`group flex items-center gap-2 rounded-lg px-2 py-1.5 transition-colors ${
                          active ? 'bg-accent text-foreground' : 'hover:bg-muted/70'
                        }`}
                      >
                        <button
                          type="button"
                          onClick={() => switchWorkspace(ws.id)}
                          className="flex min-w-0 flex-1 items-center gap-2 text-left"
                        >
                          <span
                            className={`inline-flex size-5 shrink-0 items-center justify-center rounded border ${st.badge}`}
                          >
                            <WorkspaceIcon icon={ws.icon} size={11.5} />
                          </span>
                          <span className="min-w-0 flex-1 truncate font-medium">{ws.name}</span>
                          <span className="text-[10.5px] tabular-nums text-muted-foreground">
                            {ws.project_count}
                          </span>
                          {active && <Check size={12.5} className="shrink-0 text-primary" />}
                        </button>
                        <div className="flex shrink-0 items-center gap-0.5 opacity-65 transition-opacity group-hover:opacity-100">
                          <button
                            type="button"
                            title="编辑工作空间名称/图标"
                            onClick={(ev) => {
                              ev.stopPropagation()
                              setWsMenuOpen(false)
                              setWsErr('')
                              setWsDraft({
                                mode: 'edit',
                                id: ws.id,
                                name: ws.name,
                                description: ws.description,
                                icon: ws.icon,
                                color: ws.color,
                              })
                            }}
                            className="rounded p-1 text-muted-foreground hover:bg-background hover:text-foreground"
                          >
                            <Edit3 size={11.5} />
                          </button>
                          {!ws.is_default && (
                            <button
                              type="button"
                              title="删除工作空间"
                              onClick={(ev) => {
                                ev.stopPropagation()
                                if (
                                  !window.confirm(
                                    `确定删除工作空间「${ws.name}」？（其中的项目和分组会自动迁回「我的」）`,
                                  )
                                ) {
                                  return
                                }
                                void deleteProjectWorkspaceApi(ws.id).then(() => {
                                  if (workspaceId === ws.id) {
                                    switchWorkspace(DEFAULT_WORKSPACE_ID)
                                  }
                                  invalidateHub()
                                })
                              }}
                              className="rounded p-1 text-muted-foreground hover:bg-destructive/15 hover:text-destructive"
                            >
                              <Trash2 size={11} />
                            </button>
                          )}
                        </div>
                      </div>
                    )
                  })}

                  <button
                    type="button"
                    onClick={() => switchWorkspace('all')}
                    className={`flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left transition-colors ${
                      workspaceId === 'all' ? 'bg-accent text-foreground' : 'hover:bg-muted/70'
                    }`}
                  >
                    <span className="inline-flex size-5 shrink-0 items-center justify-center rounded border border-border bg-muted text-muted-foreground">
                      <Layers size={11.5} />
                    </span>
                    <span className="min-w-0 flex-1 truncate font-medium">全部工作空间</span>
                    <span className="text-[10.5px] tabular-nums text-muted-foreground">
                      {totalWorkspaceProjects}
                    </span>
                    {workspaceId === 'all' && <Check size={12.5} className="shrink-0 text-primary" />}
                  </button>
                </div>

                <div className="my-1 h-px bg-border" />
                <button
                  type="button"
                  onClick={() => {
                    setWsMenuOpen(false)
                    setWsErr('')
                    setWsDraft({
                      mode: 'add',
                      name: '',
                      description: '',
                      icon: 'briefcase',
                      color: 'cyan',
                    })
                  }}
                  className="flex w-full items-center gap-1.5 rounded-lg px-2 py-1.5 text-left text-primary hover:bg-primary/10"
                >
                  <Plus size={13} />
                  <span>新建工作空间</span>
                </button>
              </div>
            </>
          )}
        </div>

        {/* One-Click Quick Switch Pills (我的 / 公司 / ... / 全部) */}
        {workspaces.length > 0 && (
          <div className="flex shrink-0 items-center gap-1 overflow-x-auto border-b border-border/70 bg-background/40 px-2.5 py-1.5 text-[11px]">
            {workspaces.map((ws) => {
              const active = workspaceId === ws.id
              const st = workspaceColorStyle(ws.color)
              return (
                <button
                  key={ws.id}
                  type="button"
                  onClick={() => switchWorkspace(ws.id)}
                  className={`inline-flex shrink-0 items-center gap-1 rounded-md px-2 py-1 transition-colors ${
                    active
                      ? 'bg-accent font-medium text-foreground shadow-2xs ring-1 ring-border'
                      : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                  }`}
                >
                  <span className={`size-1.5 rounded-full ${st.dot}`} />
                  <span>{ws.name}</span>
                  {ws.project_count > 0 && (
                    <span className="text-[10px] opacity-65 tabular-nums">{ws.project_count}</span>
                  )}
                </button>
              )
            })}
            <button
              type="button"
              onClick={() => switchWorkspace('all')}
              className={`inline-flex shrink-0 items-center rounded-md px-2 py-1 transition-colors ${
                workspaceId === 'all'
                  ? 'bg-accent font-medium text-foreground shadow-2xs ring-1 ring-border'
                  : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
              }`}
            >
              全部
            </button>
          </div>
        )}

        <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-2.5 text-xs">
          {/* Workspace center */}
          <div className="space-y-0.5">
            <p className="px-2 py-1 text-[10.5px] font-medium uppercase tracking-wider text-muted-foreground">
              {activeWorkspaceObj ? `${activeWorkspaceObj.name} · 空间` : '全空间视图'}
            </p>
            <HubNavRow
              active={section.kind === 'all'}
              icon={<FolderKanban size={14} className="text-sky-400" />}
              label={
                workspaceId === DEFAULT_WORKSPACE_ID
                  ? '我的项目'
                  : activeWorkspaceObj
                    ? `${activeWorkspaceObj.name}项目`
                    : '全部项目'
              }
              count={hub?.active.length}
              onClick={() => selectSection({ kind: 'all' })}
            />
            <HubNavRow
              active={section.kind === 'my-tasks'}
              icon={<ListTodo size={14} className="text-emerald-400" />}
              label="我的任务"
              onClick={() => selectSection({ kind: 'my-tasks' })}
            />
            <HubNavRow
              active={section.kind === 'calendar'}
              icon={<CalendarIcon size={14} className="text-amber-400" />}
              label="全局日程"
              onClick={() => selectSection({ kind: 'calendar' })}
            />
            <HubNavRow
              active={section.kind === 'fav'}
              icon={<Star size={14} className="text-amber-400" />}
              label="我的收藏"
              count={hub?.fav.length}
              onClick={() => selectSection({ kind: 'fav' })}
            />
            {hub?.todo && (
              <HubNavRow
                active={false}
                icon={<CheckCircle2 size={14} className="text-violet-400" />}
                label="个人 TODO"
                count={hub.todo.task_total - hub.todo.task_done}
                onClick={() => onOpenProject(hub.todo!.id)}
              />
            )}
          </div>

          {/* Groups */}
          <div className="space-y-0.5">
            <div className="flex items-center justify-between px-2 py-1">
              <span className="text-[10.5px] font-medium uppercase tracking-wider text-muted-foreground">
                项目分组
              </span>
              <button
                type="button"
                title="新建项目组"
                onClick={() => setGroupDraft({ mode: 'add', name: '' })}
                className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
              >
                <FolderPlus size={12.5} />
              </button>
            </div>
            {groupDraft?.mode === 'add' && (
              <form
                onSubmit={(e) => {
                  e.preventDefault()
                  if (!groupDraft.name.trim()) return
                  void createGroupApi({
                    name: groupDraft.name.trim(),
                    workspace_id: workspaceId === 'all' ? DEFAULT_WORKSPACE_ID : workspaceId,
                  }).then(() => {
                    setGroupDraft(null)
                    invalidateHub()
                  })
                }}
                className="flex items-center gap-1 px-1 py-1"
              >
                <input
                  autoFocus
                  value={groupDraft.name}
                  onChange={(e) => setGroupDraft({ ...groupDraft, name: e.target.value })}
                  placeholder="分组名称"
                  className="h-7 min-w-0 flex-1 rounded border border-border bg-background px-2 text-xs outline-none"
                />
                <button type="submit" className="h-7 rounded bg-primary px-2 text-[11px] text-primary-foreground">
                  加
                </button>
              </form>
            )}
            {groups.map((g: ProjectGroup) => (
              <div key={g.id} className="group flex items-center gap-1">
                {groupDraft?.mode === 'edit' && groupDraft.id === g.id ? (
                  <form
                    onSubmit={(e) => {
                      e.preventDefault()
                      if (!groupDraft.name.trim()) return
                      void updateGroupApi(g.id, { name: groupDraft.name.trim() }).then(() => {
                        setGroupDraft(null)
                        invalidateHub()
                      })
                    }}
                    className="flex flex-1 items-center gap-1 px-1 py-0.5"
                  >
                    <input
                      autoFocus
                      value={groupDraft.name}
                      onChange={(e) => setGroupDraft({ ...groupDraft, name: e.target.value })}
                      className="h-7 min-w-0 flex-1 rounded border border-border bg-background px-2 text-xs outline-none"
                    />
                    <button type="submit" className="h-7 rounded bg-primary px-2 text-[11px] text-primary-foreground">
                      存
                    </button>
                  </form>
                ) : (
                  <>
                    <div className="min-w-0 flex-1">
                      <HubNavRow
                        active={section.kind === 'group' && section.groupId === g.id}
                        icon={<Folder size={13.5} className="text-muted-foreground" />}
                        label={g.name}
                        count={hub?.active.filter((p) => p.group_id === g.id).length}
                        onClick={() => selectSection({ kind: 'group', groupId: g.id })}
                      />
                    </div>
                    <button
                      type="button"
                      title="删除分组"
                      onClick={() => {
                        void deleteGroupApi(g.id).then(() => {
                          if (section.kind === 'group' && section.groupId === g.id) {
                            selectSection({ kind: 'all' })
                          }
                          invalidateHub()
                        })
                      }}
                      className="hidden rounded p-1 text-muted-foreground hover:bg-destructive/15 hover:text-destructive group-hover:inline-flex"
                    >
                      <Trash2 size={11.5} />
                    </button>
                  </>
                )}
              </div>
            ))}
          </div>

          {/* Templates & Lifecycle */}
          <div className="space-y-0.5">
            <p className="px-2 py-1 text-[10.5px] font-medium uppercase tracking-wider text-muted-foreground">
              模板与归档
            </p>
            <HubNavRow
              active={section.kind === 'templates'}
              icon={<LayoutTemplate size={14} className="text-cyan-400" />}
              label="项目模板库"
              count={hub?.templates.length}
              onClick={() => selectSection({ kind: 'templates' })}
            />
            <HubNavRow
              active={section.kind === 'archived'}
              icon={<Archive size={14} className="text-muted-foreground" />}
              label="已归档项目"
              count={hub?.archived.length}
              onClick={() => selectSection({ kind: 'archived' })}
            />
            <HubNavRow
              active={section.kind === 'recycle'}
              icon={<Trash2 size={14} className="text-rose-400" />}
              label="回收站"
              count={hub?.recycle.length}
              onClick={() => selectSection({ kind: 'recycle' })}
            />
          </div>
        </div>
        <div className="shrink-0 border-t border-border p-2.5">
          <button
            type="button"
            onClick={() => void navigate({ to: '/kanban', search: {} })}
            className="flex w-full items-center justify-between rounded-lg border border-border/80 bg-background/70 px-2.5 py-1.5 text-xs text-muted-foreground transition-colors hover:border-border-accent hover:bg-accent hover:text-foreground"
          >
            <span className="inline-flex items-center gap-2">
              <Kanban size={13.5} className="text-indigo-400" />
              <span>全局看板</span>
            </span>
            <ArrowUpRight size={12} />
          </button>
        </div>
      </aside>

      {/* Main Content */}
      <div className="min-h-0 flex-1 overflow-y-auto p-4 md:p-6">
        {section.kind === 'my-tasks' ? (
          <div className="mx-auto max-w-5xl space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-base font-medium text-foreground">我的任务</h2>
              <div className="flex flex-wrap gap-1.5 text-xs">
                {(
                  [
                    ['todo', `待完成 (${myTasksQuery.data?.stats.todo ?? 0})`],
                    ['today', `今日到期 (${myTasksQuery.data?.stats.today ?? 0})`],
                    ['overdue', `已逾期 (${myTasksQuery.data?.stats.overdue ?? 0})`],
                    ['done', `已完成 (${myTasksQuery.data?.stats.done ?? 0})`],
                    ['all', `全部 (${myTasksQuery.data?.stats.total ?? 0})`],
                  ] as const
                ).map(([k, lbl]) => (
                  <button
                    key={k}
                    type="button"
                    onClick={() => setTaskFilter(k)}
                    className={`rounded-md border px-2.5 py-1 transition-colors ${
                      taskFilter === k
                        ? 'border-primary bg-primary/15 text-primary font-medium'
                        : 'border-border text-muted-foreground hover:bg-accent'
                    }`}
                  >
                    {lbl}
                  </button>
                ))}
              </div>
            </div>

            {/* Quick Stats */}
            <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
              <StatTile label="今日到期" value={myTasksQuery.data?.stats.today ?? 0} tone="text-amber-400" />
              <StatTile label="已逾期" value={myTasksQuery.data?.stats.overdue ?? 0} tone="text-rose-400" />
              <StatTile label="待完成" value={myTasksQuery.data?.stats.todo ?? 0} tone="text-sky-400" />
              <StatTile label="已完成" value={myTasksQuery.data?.stats.done ?? 0} tone="text-emerald-400" />
            </div>

            {/* Quick Add into Personal TODO */}
            {hub?.todo && (
              <form
                onSubmit={(e) => {
                  e.preventDefault()
                  void quickCreateTodo()
                }}
                className="flex items-center gap-2 rounded-xl border border-border bg-card/60 px-3 py-2 text-xs"
              >
                <Plus size={15} className="shrink-0 text-brand" />
                <input
                  value={quickTodoTitle}
                  disabled={quickBusy}
                  onChange={(e) => setQuickTodoTitle(e.target.value)}
                  placeholder="快速记一条 TODO，回车添加到「个人 TODO」…"
                  className="min-w-0 flex-1 bg-transparent text-sm outline-none"
                />
                <button
                  type="submit"
                  disabled={!quickTodoTitle.trim() || quickBusy}
                  className="h-7 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground disabled:opacity-45"
                >
                  添加
                </button>
              </form>
            )}

            {/* Task rows */}
            <div className="divide-y divide-border/60 overflow-hidden rounded-xl border border-border bg-card/45">
              {myTasksQuery.isLoading ? (
                <p className="p-6 text-sm text-muted-foreground">正在加载我的任务…</p>
              ) : filteredMyTasks.length === 0 ? (
                <p className="p-8 text-center text-sm text-muted-foreground">当前筛选下没有任务。</p>
              ) : (
                filteredMyTasks.map((t) => {
                  const pInfo = priorityInfo(t.priority)
                  const overdue = !t.completed && t.due_date && t.due_date < today
                  return (
                    <div
                      key={t.id}
                      className="flex items-center gap-3 px-4 py-2.5 text-xs transition-colors hover:bg-muted/40"
                    >
                      <button
                        type="button"
                        onClick={async () => {
                          await updateProjectTaskApi(t.id, { completed: !t.completed })
                          invalidateHub()
                        }}
                        className="shrink-0 text-muted-foreground hover:text-primary"
                        aria-label="切换完成状态"
                      >
                        {t.completed ? (
                          <CheckCircle2 size={16} className="text-emerald-400" />
                        ) : (
                          <Circle size={16} />
                        )}
                      </button>
                      <button
                        type="button"
                        onClick={() => onOpenTask(t.project_id, t.id)}
                        className={`min-w-0 flex-1 truncate text-left text-sm ${
                          t.completed ? 'line-through text-muted-foreground' : 'text-foreground font-medium'
                        }`}
                      >
                        {t.title}
                      </button>
                      <span className={`hidden rounded border px-1.5 py-0.5 text-[10.5px] sm:inline ${pInfo.badgeClass}`}>
                        {pInfo.label}
                      </span>
                      <button
                        type="button"
                        onClick={() => onOpenProject(t.project_id)}
                        className="hidden max-w-[160px] truncate rounded bg-muted px-2 py-0.5 text-[11px] text-muted-foreground hover:text-foreground md:inline"
                      >
                        {t.project_name} · {t.list_name}
                      </button>
                      {t.due_date && (
                        <span
                          className={`inline-flex shrink-0 items-center gap-1 font-mono text-[11px] ${
                            overdue ? 'text-rose-400 font-medium' : 'text-muted-foreground'
                          }`}
                        >
                          <Clock size={11} />
                          {t.due_date}
                        </span>
                      )}
                    </div>
                  )
                })
              )}
            </div>
          </div>
        ) : section.kind === 'calendar' ? (
          <div className="mx-auto max-w-6xl space-y-4">
            <div className="flex items-center justify-between">
              <h2 className="text-base font-medium text-foreground">
                全局日程 · {calCursor.getFullYear()} 年 {calCursor.getMonth() + 1} 月
              </h2>
              <div className="flex items-center gap-1.5 text-xs">
                <button
                  type="button"
                  onClick={() =>
                    setCalCursor(new Date(calCursor.getFullYear(), calCursor.getMonth() - 1, 1))
                  }
                  className="inline-flex size-7 items-center justify-center rounded border border-border hover:bg-accent"
                >
                  <ChevronLeft size={14} />
                </button>
                <button
                  type="button"
                  onClick={() => {
                    const d = new Date()
                    setCalCursor(new Date(d.getFullYear(), d.getMonth(), 1))
                  }}
                  className="h-7 rounded border border-border px-2.5 hover:bg-accent"
                >
                  今天
                </button>
                <button
                  type="button"
                  onClick={() =>
                    setCalCursor(new Date(calCursor.getFullYear(), calCursor.getMonth() + 1, 1))
                  }
                  className="inline-flex size-7 items-center justify-center rounded border border-border hover:bg-accent"
                >
                  <ChevronRight size={14} />
                </button>
              </div>
            </div>

            <div className="overflow-hidden rounded-xl border border-border bg-card/40">
              <div className="grid grid-cols-7 border-b border-border bg-muted/40 text-center text-[11px] font-medium text-muted-foreground">
                {['周一', '周二', '周三', '周四', '周五', '周六', '周日'].map((w) => (
                  <div key={w} className="py-2">
                    {w}
                  </div>
                ))}
              </div>
              <div className="grid grid-cols-7 divide-x divide-y divide-border/50">
                {calDays.map((cell) => {
                  const items = (calQuery.data ?? []).filter((t) => {
                    const sd = t.start_date || t.due_date
                    const dd = t.due_date || t.start_date
                    return sd <= cell.date && cell.date <= dd
                  })
                  const isToday = cell.date === today
                  return (
                    <div
                      key={cell.date}
                      className={`min-h-[104px] p-1.5 text-xs ${
                        cell.inMonth ? 'bg-background/40' : 'bg-muted/20 opacity-55'
                      }`}
                    >
                      <div className="mb-1 flex items-center justify-between">
                        <span
                          className={`inline-flex size-5 items-center justify-center rounded-full text-[11px] tabular-nums ${
                            isToday ? 'bg-primary text-primary-foreground font-semibold' : 'text-muted-foreground'
                          }`}
                        >
                          {cell.day}
                        </span>
                      </div>
                      <div className="space-y-1">
                        {items.slice(0, 3).map((t) => (
                          <button
                            key={t.id}
                            type="button"
                            onClick={() => onOpenTask(t.project_id, t.id)}
                            className={`block w-full truncate rounded px-1.5 py-0.5 text-left text-[10.5px] ${
                              t.completed
                                ? 'bg-muted text-muted-foreground line-through'
                                : 'bg-primary/15 text-foreground hover:bg-primary/25'
                            }`}
                            title={`${t.project_name}: ${t.title}`}
                          >
                            {t.title}
                          </button>
                        ))}
                        {items.length > 3 && (
                          <p className="px-1 text-[10px] text-muted-foreground">+{items.length - 3} 项</p>
                        )}
                      </div>
                    </div>
                  )
                })}
              </div>
            </div>
          </div>
        ) : section.kind === 'templates' ? (
          <div className="mx-auto max-w-5xl space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <h2 className="text-base font-medium text-foreground">项目模板库</h2>
                <p className="text-xs text-muted-foreground">
                  选择开箱即用的团队模板快速发起新项目，包含预设阶段列表、自定义字段与示例排期。
                </p>
              </div>
              <div className="flex flex-wrap gap-1.5 text-xs">
                {templateCategories.map((cat) => (
                  <button
                    key={cat}
                    type="button"
                    onClick={() => setTplCat(cat)}
                    className={`rounded-md border px-2.5 py-1 ${
                      tplCat === cat
                        ? 'border-primary bg-primary/15 text-primary font-medium'
                        : 'border-border text-muted-foreground hover:bg-accent'
                    }`}
                  >
                    {cat}
                  </button>
                ))}
              </div>
            </div>

            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
              {(hub?.templates ?? [])
                .filter((tpl) => tplCat === '全部' || (tpl.template_category || '自定义') === tplCat)
                .map((tpl) => (
                  <div
                    key={tpl.id}
                    className="flex flex-col overflow-hidden rounded-xl border border-border bg-card/70 shadow-xs transition-colors hover:border-border-accent"
                  >
                    <div
                      className="flex h-24 items-end p-3.5 text-white"
                      style={{ background: projectCoverStyle(tpl.cover) }}
                    >
                      <div className="flex w-full items-center justify-between gap-2">
                        <span className="rounded bg-black/35 px-2 py-0.5 text-[10.5px] backdrop-blur-xs">
                          {tpl.template_category || '自定义'}
                        </span>
                        <span className="text-[11px] opacity-90">{tpl.task_total} 示例任务</span>
                      </div>
                    </div>
                    <div className="flex flex-1 flex-col gap-2 p-4">
                      <h3 className="text-sm font-medium text-foreground">{tpl.name}</h3>
                      <p className="line-clamp-2 flex-1 text-xs leading-5 text-muted-foreground">
                        {tpl.description || '自定义保存的项目模板'}
                      </p>
                      <div className="flex items-center gap-2 pt-2">
                        <button
                          type="button"
                          onClick={() => onOpenProject(tpl.id)}
                          className="inline-flex h-8 flex-1 items-center justify-center rounded-lg border border-border px-3 text-xs text-foreground hover:bg-accent"
                        >
                          预览模板
                        </button>
                        <button
                          type="button"
                          onClick={(e) => {
                            rememberCreateTrigger(e.currentTarget)
                            openCreateModal(tpl.id, tpl.name)
                          }}
                          className="inline-flex h-8 flex-1 items-center justify-center gap-1 rounded-lg bg-primary px-3 text-xs font-medium text-primary-foreground hover:bg-primary/90"
                        >
                          <Sparkles size={12.5} />
                          <span>使用模板</span>
                        </button>
                      </div>
                    </div>
                  </div>
                ))}
            </div>
          </div>
        ) : (
          <div className="mx-auto max-w-6xl space-y-5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <div className="flex items-center gap-2">
                  <h2 className="text-base font-medium text-foreground">
                    {section.kind === 'fav'
                      ? '收藏项目'
                      : section.kind === 'archived'
                        ? '已归档项目'
                        : section.kind === 'recycle'
                          ? '项目回收站'
                          : section.kind === 'group'
                            ? groupNameMap.get(section.groupId) || '分组项目'
                            : activeWorkspaceObj
                              ? `${activeWorkspaceObj.name}工作空间`
                              : '全部工作空间项目'}
                  </h2>
                  {activeWorkspaceObj && section.kind === 'all' && (
                    <button
                      type="button"
                      onClick={() => {
                        setWsErr('')
                        setWsDraft({
                          mode: 'edit',
                          id: activeWorkspaceObj.id,
                          name: activeWorkspaceObj.name,
                          description: activeWorkspaceObj.description,
                          icon: activeWorkspaceObj.icon,
                          color: activeWorkspaceObj.color,
                        })
                      }}
                      className="inline-flex h-6 items-center gap-1 rounded-md border border-border px-2 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
                    >
                      <Edit3 size={11} />
                      <span>编辑空间</span>
                    </button>
                  )}
                </div>
                <p className="mt-0.5 text-xs text-muted-foreground">
                  支持多视图协同（看板 / 列表 / 甘特图 / 日历 / 本地项目文件 / 燃尽分析）及智能体任务派发。
                </p>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  onClick={(e) => {
                    rememberCreateTrigger(e.currentTarget)
                    openCreateModal('', '', 'local')
                  }}
                  className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border px-3 text-xs text-foreground hover:bg-accent"
                >
                  <FolderInput size={13.5} />
                  <span>导入本机目录</span>
                </button>
                <button
                  type="button"
                  onClick={() => setSection({ kind: 'templates' })}
                  className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border px-3 text-xs text-foreground hover:bg-accent"
                >
                  <LayoutTemplate size={13.5} />
                  <span>从模板新建</span>
                </button>
                <button
                  type="button"
                  onClick={(e) => {
                    rememberCreateTrigger(e.currentTarget)
                    openCreateModal()
                  }}
                  className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-primary px-3 text-xs font-medium text-primary-foreground hover:bg-primary/90"
                >
                  <Plus size={13.5} />
                  <span>新建空白项目</span>
                </button>
              </div>
            </div>

            {hubQuery.isLoading ? (
              <p className="text-sm text-muted-foreground">正在加载项目列表…</p>
            ) : displayedProjects.length === 0 ? (
              <div className="flex h-64 flex-col items-center justify-center gap-3 rounded-2xl border border-dashed border-border bg-card/30 p-6 text-center">
                <FolderKanban size={28} className="text-muted-foreground/60" />
                <div className="space-y-1">
                  <p className="text-sm font-medium text-foreground">暂无项目</p>
                  <p className="text-xs text-muted-foreground">
                    你可以直接新建空白项目，或从研发 Scrum / 产品路线图 / Bug 跟踪等模板一键创建。
                  </p>
                </div>
                <div className="flex gap-2">
                  <button
                    type="button"
                    onClick={(e) => {
                      rememberCreateTrigger(e.currentTarget)
                      openCreateModal()
                    }}
                    className="inline-flex h-8 items-center gap-1 rounded-lg bg-primary px-3 text-xs font-medium text-primary-foreground"
                  >
                    <Plus size={13} />
                    <span>新建项目</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => setSection({ kind: 'templates' })}
                    className="inline-flex h-8 items-center gap-1 rounded-lg border border-border px-3 text-xs hover:bg-accent"
                  >
                    <span>浏览模板</span>
                  </button>
                </div>
              </div>
            ) : (
              <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
                {displayedProjects.map((p) => {
                  const pct =
                    p.task_total > 0 ? Math.round((p.task_done / p.task_total) * 100) : 0
                  return (
                    <div
                      key={p.id}
                      onClick={() => onOpenProject(p.id)}
                      className="group relative flex cursor-pointer flex-col overflow-hidden rounded-xl border border-border bg-card/75 shadow-xs transition-all hover:border-border-accent hover:shadow-md"
                    >
                      <div
                        className="relative flex h-24 items-end justify-between p-3.5 text-white"
                        style={{ background: projectCoverStyle(p.cover) }}
                      >
                        <div className="min-w-0 flex-1">
                          <div className="mb-1 flex flex-wrap items-center gap-1">
                            {workspaceId === 'all' && workspaceMap.has(p.workspace_id) && (
                              <span className="inline-flex items-center gap-1 rounded bg-black/40 px-1.5 py-0.5 text-[10px]">
                                <WorkspaceIcon
                                  icon={workspaceMap.get(p.workspace_id)!.icon}
                                  size={9.5}
                                />
                                <span>{workspaceMap.get(p.workspace_id)!.name}</span>
                              </span>
                            )}
                            {p.group_id && groupNameMap.has(p.group_id) && (
                              <span className="inline-block rounded bg-black/35 px-1.5 py-0.5 text-[10px]">
                                {groupNameMap.get(p.group_id)}
                              </span>
                            )}
                            {p.owner_agent_id && (
                              <span
                                title={`项目负责人：${p.owner_agent_id}`}
                                className="inline-flex items-center gap-1 rounded bg-violet-600/75 px-1.5 py-0.5 text-[10px] text-white"
                              >
                                <Bot size={9.5} />
                                <span>负责人</span>
                              </span>
                            )}
                          </div>
                          <h3 className="truncate text-sm font-semibold drop-shadow-xs">{p.name}</h3>
                        </div>
                        <div
                          className="flex items-center gap-1"
                          onClick={(ev) => ev.stopPropagation()}
                        >
                          <button
                            type="button"
                            title={p.starred ? '取消收藏' : '收藏'}
                            onClick={async () => {
                              await updateProjectApi(p.id, { starred: !p.starred })
                              invalidateHub()
                            }}
                            className="inline-flex size-7 items-center justify-center rounded-md bg-black/30 text-white/90 hover:bg-black/50"
                          >
                            <Star
                              size={13}
                              className={p.starred ? 'fill-amber-400 text-amber-400' : ''}
                            />
                          </button>
                          <button
                            type="button"
                            title="更多操作"
                            onClick={() =>
                              setMenuProjId((cur) => (cur === p.id ? null : p.id))
                            }
                            className="inline-flex size-7 items-center justify-center rounded-md bg-black/30 text-white/90 hover:bg-black/50"
                          >
                            <MoreHorizontal size={14} />
                          </button>
                        </div>
                      </div>

                      {menuProjId === p.id && (
                        <div
                          onClick={(ev) => ev.stopPropagation()}
                          className="absolute right-3 top-12 z-30 w-44 rounded-lg border border-border-accent bg-popover p-1 text-xs shadow-xl"
                        >
                          <button
                            type="button"
                            onClick={async () => {
                              setMenuProjId(null)
                              await copyProjectApi(p.id, {})
                              invalidateHub()
                            }}
                            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
                          >
                            <Copy size={12.5} />
                            <span>复制项目</span>
                          </button>
                          <button
                            type="button"
                            onClick={async () => {
                              setMenuProjId(null)
                              await copyProjectApi(p.id, { as_template: true })
                              invalidateHub()
                            }}
                            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
                          >
                            <LayoutTemplate size={12.5} />
                            <span>存为项目模板</span>
                          </button>
                          {workspaces.filter((w) => w.id !== p.workspace_id).length > 0 && (
                            <>
                              <div className="my-1 h-px bg-border" />
                              <div className="px-2.5 py-1 text-[10px] text-muted-foreground">
                                移动到工作空间
                              </div>
                              {workspaces
                                .filter((w) => w.id !== p.workspace_id)
                                .map((w) => (
                                  <button
                                    key={w.id}
                                    type="button"
                                    onClick={async () => {
                                      setMenuProjId(null)
                                      await updateProjectApi(p.id, { workspace_id: w.id })
                                      invalidateHub()
                                    }}
                                    className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
                                  >
                                    <ArrowRightLeft size={12} className="text-muted-foreground" />
                                    <span className="truncate">{w.name}</span>
                                  </button>
                                ))}
                              <div className="my-1 h-px bg-border" />
                            </>
                          )}
                          {p.status === 'active' ? (
                            <>
                              <button
                                type="button"
                                onClick={async () => {
                                  setMenuProjId(null)
                                  await updateProjectApi(p.id, { status: 'archived' })
                                  invalidateHub()
                                }}
                                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
                              >
                                <Archive size={12.5} />
                                <span>归档项目</span>
                              </button>
                              <button
                                type="button"
                                onClick={async () => {
                                  setMenuProjId(null)
                                  await deleteProjectApi(p.id, false)
                                  invalidateHub()
                                }}
                                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-destructive hover:bg-destructive/10"
                              >
                                <Trash2 size={12.5} />
                                <span>移到回收站</span>
                              </button>
                            </>
                          ) : (
                            <>
                              <button
                                type="button"
                                onClick={async () => {
                                  setMenuProjId(null)
                                  await updateProjectApi(p.id, { status: 'active' })
                                  invalidateHub()
                                }}
                                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
                              >
                                <RotateCcw size={12.5} />
                                <span>还原为进行中</span>
                              </button>
                              <button
                                type="button"
                                onClick={async () => {
                                  setMenuProjId(null)
                                  await deleteProjectApi(p.id, true)
                                  invalidateHub()
                                }}
                                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-destructive hover:bg-destructive/10"
                              >
                                <Trash2 size={12.5} />
                                <span>彻底删除</span>
                              </button>
                            </>
                          )}
                        </div>
                      )}

                      <div className="flex flex-1 flex-col gap-2.5 p-3.5 text-xs">
                        <p className="line-clamp-2 min-h-[34px] text-muted-foreground">
                          {p.description || '点击进入项目多维工作台'}
                        </p>
                        {(p.workspace_dir || p.git_url) && (
                          <div className="flex flex-wrap items-center gap-1.5">
                            {p.workspace_dir && (
                              <button
                                type="button"
                                onClick={(ev) => {
                                  ev.stopPropagation()
                                  if (isExternalProjectDir(p.workspace_dir)) {
                                    onOpenProject(p.id, 'file')
                                  } else {
                                    void navigate({
                                      to: '/files',
                                      search: { path: p.workspace_dir, client: '' },
                                    })
                                  }
                                }}
                                title={
                                  isExternalProjectDir(p.workspace_dir)
                                    ? '打开项目文件浏览'
                                    : '在文件管理中打开'
                                }
                                className="inline-flex max-w-full items-center gap-1 rounded bg-muted/80 px-2 py-0.5 font-mono text-[10.5px] text-muted-foreground hover:text-foreground"
                              >
                                <Folder size={10.5} className="shrink-0" />
                                <span className="truncate">{p.workspace_dir}</span>
                              </button>
                            )}
                            {p.git_url &&
                              (() => {
                                const href = safeExternalGitHref(p.git_url)
                                const label = formatGitRepoLabel(p.git_url)
                                return href ? (
                                  <a
                                    href={href}
                                    target="_blank"
                                    rel="noopener noreferrer"
                                    onClick={(ev) => ev.stopPropagation()}
                                    title={`打开 Git 仓库：${p.git_url}`}
                                    className="inline-flex max-w-full items-center gap-1 rounded bg-muted/80 px-2 py-0.5 font-mono text-[10.5px] text-muted-foreground hover:text-foreground"
                                  >
                                    <GitBranch size={10.5} className="shrink-0" />
                                    <span className="truncate">{label}</span>
                                    <ExternalLink size={9.5} className="shrink-0 opacity-70" />
                                  </a>
                                ) : (
                                  <span
                                    title={p.git_url}
                                    className="inline-flex max-w-full items-center gap-1 rounded bg-muted/80 px-2 py-0.5 font-mono text-[10.5px] text-muted-foreground"
                                  >
                                    <GitBranch size={10.5} className="shrink-0" />
                                    <span className="truncate">{label}</span>
                                  </span>
                                )
                              })()}
                          </div>
                        )}
                        <div className="mt-auto space-y-1.5 pt-1">
                          <div className="flex items-center justify-between text-[11px] text-muted-foreground tabular-nums">
                            <span>
                              已完成 {p.task_done} / {p.task_total}
                            </span>
                            <span>{pct}%</span>
                          </div>
                          <div className="h-1.5 overflow-hidden rounded-full bg-muted">
                            <div
                              className="h-full rounded-full bg-primary transition-all"
                              style={{ width: `${pct}%` }}
                            />
                          </div>
                        </div>
                      </div>
                    </div>
                  )
                })}
              </div>
            )}
          </div>
        )}
      </div>

      {/* Create Project Modal */}
      {createOpen && (
        <div
          data-testid="project-create-backdrop"
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4"
          onClick={(e) => {
            if (createBusy) return
            if (!isBackdropClick(e.target, e.currentTarget)) return
            closeCreateModal()
          }}
        >
          <div
            ref={createDialogRef}
            data-testid="project-create-dialog"
            {...dialogAriaProps(CREATE_PROJECT_DIALOG_TITLE_ID)}
            className="flex max-h-[90vh] w-full max-w-md flex-col rounded-2xl border border-border-accent bg-popover p-5 text-xs shadow-2xl"
          >
            <h3
              id={CREATE_PROJECT_DIALOG_TITLE_ID}
              className="shrink-0 text-sm font-semibold text-foreground"
            >
              {createTplId ? '通过模板创建项目' : '新建项目'}
            </h3>
            <div className="mt-3 min-h-0 flex-1 space-y-3 overflow-y-auto pr-0.5">
              <label className="block space-y-1">
                <span className="text-muted-foreground">项目名称 *</span>
                <input
                  autoFocus
                  value={createName}
                  onChange={(e) => setCreateName(e.target.value)}
                  placeholder="例如：v2.0 架构重构与交付"
                  className="h-9 w-full rounded-lg border border-border bg-background px-3 text-sm outline-none"
                />
              </label>
              <label className="block space-y-1">
                <span className="text-muted-foreground">项目简介</span>
                <textarea
                  rows={2}
                  value={createDesc}
                  onChange={(e) => setCreateDesc(e.target.value)}
                  placeholder="项目目标、范围或关键说明"
                  className="w-full rounded-lg border border-border bg-background p-2.5 text-xs outline-none"
                />
              </label>
              <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
                <label className="block space-y-1">
                  <span className="text-muted-foreground">工作空间</span>
                  <select
                    value={createWsId}
                    onChange={(e) => {
                      setCreateWsId(e.target.value)
                      setCreateGroupId('')
                    }}
                    className="h-8 w-full rounded-lg border border-border bg-background px-2 outline-none"
                  >
                    {workspaces.map((ws) => (
                      <option key={ws.id} value={ws.id}>
                        {ws.name}
                      </option>
                    ))}
                  </select>
                </label>
                <label className="block space-y-1">
                  <span className="text-muted-foreground">所属分组</span>
                  <select
                    value={createGroupId}
                    onChange={(e) => setCreateGroupId(e.target.value)}
                    className="h-8 w-full rounded-lg border border-border bg-background px-2 outline-none"
                  >
                    <option value="">不分组</option>
                    {(allGroupsQuery.data ?? groups)
                      .filter((g) => !g.workspace_id || g.workspace_id === createWsId)
                      .map((g) => (
                        <option key={g.id} value={g.id}>
                          {g.name}
                        </option>
                      ))}
                  </select>
                </label>
                <label className="block space-y-1">
                  <span className="text-muted-foreground">模板起点</span>
                  <select
                    value={createTplId}
                    onChange={(e) => setCreateTplId(e.target.value)}
                    className="h-8 w-full rounded-lg border border-border bg-background px-2 outline-none"
                  >
                    <option value="">空白项目</option>
                    {(hub?.templates ?? []).map((t) => (
                      <option key={t.id} value={t.id}>
                        {t.name}
                      </option>
                    ))}
                  </select>
                </label>
              </div>
              <div className="space-y-1">
                <span className="text-muted-foreground">封面主题</span>
                <div className="grid grid-cols-4 gap-2">
                  {PROJECT_COVERS.map((c) => (
                    <button
                      key={c.id}
                      type="button"
                      onClick={() => setCreateCover(c.id)}
                      className={`relative h-8 rounded-md border ${
                        createCover === c.id ? 'border-white ring-2 ring-primary' : 'border-transparent'
                      }`}
                      style={{ background: c.css }}
                      title={c.label}
                    >
                      {createCover === c.id && (
                        <Check size={13} className="mx-auto text-white drop-shadow" />
                      )}
                    </button>
                  ))}
                </div>
              </div>
              <div className="space-y-2 pt-1">
                <span className="text-muted-foreground">代码/文档目录来源</span>
                <div className="grid grid-cols-3 gap-1.5">
                  {(
                    [
                      ['local', '绑定本机已有目录'],
                      ['auto', '新建工作区目录'],
                      ['none', '暂不绑定'],
                    ] as const
                  ).map(([mode, lbl]) => (
                    <button
                      key={mode}
                      type="button"
                      onClick={() => setCreateDirMode(mode)}
                      className={`h-8 rounded-lg border px-2 text-[11px] transition-colors ${
                        createDirMode === mode
                          ? 'border-primary bg-primary/15 font-medium text-primary'
                          : 'border-border text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      {lbl}
                    </button>
                  ))}
                </div>

                {createDirMode === 'local' && (
                  <div className="space-y-2 rounded-xl border border-border bg-background/60 p-2.5">
                    <div className="flex gap-1.5">
                      <input
                        value={createLocalPath}
                        onChange={(e) => setCreateLocalPath(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter') {
                            e.preventDefault()
                            void handleProbeLocalDir()
                          }
                        }}
                        placeholder="/path/to/workspace/projects/my-app"
                        className="h-8 min-w-0 flex-1 rounded-lg border border-border bg-background px-2.5 font-mono text-[11.5px] outline-none"
                      />
                      <button
                        type="button"
                        disabled={probeLoading}
                        onClick={() => void handleProbeLocalDir()}
                        className="inline-flex h-8 shrink-0 items-center gap-1 rounded-lg border border-border bg-panel px-2.5 text-[11px] font-medium text-foreground hover:bg-accent disabled:opacity-50"
                      >
                        <Search size={12} />
                        <span>{probeLoading ? '扫描中' : '扫描目录'}</span>
                      </button>
                    </div>
                    {probeErr && <p className="text-[11px] text-destructive">{probeErr}</p>}
                    {probeResult && (
                      <div className="space-y-1 text-[11px] text-muted-foreground">
                        <div className="flex flex-wrap items-center gap-2 text-foreground">
                          {probeResult.is_git && (
                            <span className="inline-flex items-center gap-1 rounded bg-muted px-1.5 py-0.5 font-mono text-[10px]">
                              <GitBranch size={10} />
                              <span>{probeResult.git_branch || 'git'}</span>
                            </span>
                          )}
                          <span>检测到 {probeResult.subdirs.length} 个子目录 · {probeResult.doc_count} 篇文档</span>
                        </div>
                        {probeResult.subdirs.length > 0 && (
                          <div className="flex flex-wrap gap-1">
                            {probeResult.subdirs.slice(0, 8).map((sd) => (
                              <span key={sd} className="rounded bg-panel px-1.5 py-0.5 font-mono text-[10px]">
                                {sd}
                              </span>
                            ))}
                          </div>
                        )}
                      </div>
                    )}
                  </div>
                )}

                {createDirMode === 'auto' && (
                  <p className="text-[11px] text-muted-foreground">
                    {createCloneGit && createGitUrl.trim() ? (
                      <>
                        将自动克隆该 Git 仓库到当前工作区下的 <code className="font-mono">projects/项目名</code> 目录。
                      </>
                    ) : (
                      <>
                        将自动在当前工作区下初始化 <code className="font-mono">projects/项目名</code> 文件夹。
                      </>
                    )}
                  </p>
                )}

                <div className="space-y-1.5 pt-1">
                  <label className="block space-y-1">
                    <span className="inline-flex items-center gap-1 text-muted-foreground">
                      <GitBranch size={11.5} />
                      <span>Git 仓库地址（可选）</span>
                    </span>
                    <input
                      value={createGitUrl}
                      onChange={(e) => {
                        const val = e.target.value
                        const prevSuggested = extractGitRepoName(createGitUrl)
                        setCreateGitUrl(val)
                        const suggested = extractGitRepoName(val)
                        if (suggested && (!createName.trim() || createName === prevSuggested)) {
                          setCreateName(suggested)
                        }
                      }}
                      placeholder="https://github.com/org/repo.git 或 git@github.com:org/repo.git"
                      className="h-8 w-full rounded-lg border border-border bg-background px-2.5 font-mono text-[11.5px] outline-none"
                    />
                  </label>
                  {createDirMode === 'auto' && createGitUrl.trim() && (
                    <div className="space-y-2 rounded-xl border border-border bg-background/60 p-2.5">
                      <label className="flex cursor-pointer items-center gap-2 text-[11px] text-foreground">
                        <input
                          type="checkbox"
                          checked={createCloneGit}
                          onChange={(e) => setCreateCloneGit(e.target.checked)}
                        />
                        <span>创建时自动克隆仓库到工作区目录</span>
                      </label>
                      {createCloneGit && (
                        <input
                          value={createGitBranch}
                          onChange={(e) => setCreateGitBranch(e.target.value)}
                          placeholder="指定分支（可选，留空克隆默认分支）"
                          className="h-7 w-full rounded-lg border border-border bg-background px-2.5 font-mono text-[11px] outline-none"
                        />
                      )}
                    </div>
                  )}
                </div>
              </div>

              {/* Project Squad (Owner + Experience Officer + Project Group) Auto-Provision */}
              <div className="space-y-2.5 rounded-xl border border-violet-500/30 bg-violet-500/[0.06] p-3">
                <label className="flex cursor-pointer items-start gap-2">
                  <input
                    type="checkbox"
                    checked={createAutoOwner}
                    onChange={(e) => setCreateAutoOwner(e.target.checked)}
                    className="mt-0.5"
                  />
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-1.5 font-medium text-foreground">
                      <Bot size={13.5} className="text-violet-400" />
                      <span>自动创建专属项目负责人（研发交付）</span>
                    </div>
                    <p className="mt-0.5 text-[11px] text-muted-foreground">
                      100% 掌控项目看板、任务、文件与编码交付，按需装配技能与 SOP，通过多窗口并发干活。
                    </p>
                  </div>
                </label>
                {createAutoOwner && (
                  <div className="space-y-2 pl-5 pt-0.5">
                    <input
                      value={createOwnerName}
                      onChange={(e) => setCreateOwnerName(e.target.value)}
                      placeholder={`负责人名称（留空默认：${createName.trim() || '项目名'} 负责人）`}
                      className="h-8 w-full rounded-lg border border-border bg-background px-2.5 text-xs outline-none"
                    />
                    <label className="flex cursor-pointer items-center gap-2 text-[11px] text-muted-foreground">
                      <input
                        type="checkbox"
                        checked={createAutoInit}
                        onChange={(e) => setCreateAutoInit(e.target.checked)}
                      />
                      <span>创建后立即后台初始化（扫描目录/Git、写入专属记忆、校准模块标签，不生成示例任务）</span>
                    </label>
                  </div>
                )}

                <div className="border-t border-violet-500/20 pt-2">
                  <label className="flex cursor-pointer items-start gap-2">
                    <input
                      type="checkbox"
                      checked={createAutoReviewer}
                      onChange={(e) => setCreateAutoReviewer(e.target.checked)}
                      className="mt-0.5"
                    />
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5 font-medium text-foreground">
                        <ShieldCheck size={13.5} className="text-emerald-400" />
                        <span>自动创建专属项目体验官（独立验收与测试）</span>
                      </div>
                      <p className="mt-0.5 text-[11px] text-muted-foreground">
                        与负责人分离的裁判角色，负责真实用户视角走查、测试用例与回归轮次验收及工单复测。
                      </p>
                    </div>
                  </label>
                </div>

                <div className="border-t border-violet-500/20 pt-2">
                  <label className="flex cursor-pointer items-start gap-2">
                    <input
                      type="checkbox"
                      checked={createAutoGroup}
                      onChange={(e) => setCreateAutoGroup(e.target.checked)}
                      className="mt-0.5"
                    />
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5 font-medium text-foreground">
                        <MessageSquare size={13.5} className="text-sky-400" />
                        <span>自动创建并绑定项目群</span>
                      </div>
                      <p className="mt-0.5 text-[11px] text-muted-foreground">
                        自动将负责人与体验官拉入「{createName.trim() || '项目名'} 项目群」，进入项目即可在右侧群聊面板 @ 派活。
                      </p>
                    </div>
                  </label>
                </div>
              </div>
              {createErr && <p className="text-destructive">{createErr}</p>}
            </div>
            <div className="mt-4 flex shrink-0 justify-end gap-2">
              <button
                type="button"
                disabled={createBusy}
                onClick={() => closeCreateModal()}
                className="h-8 rounded-lg border border-border px-3 text-muted-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="button"
                disabled={createBusy}
                onClick={() => void submitCreate()}
                className="h-8 rounded-lg bg-primary px-4 font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-45"
              >
                {createBusy
                  ? createDirMode === 'auto' && createCloneGit && createGitUrl.trim()
                    ? '克隆并创建中…'
                    : '创建中…'
                  : '创建并进入'}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Create / Edit Workspace Modal */}
      {wsDraft && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4"
          onClick={() => setWsDraft(null)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-sm rounded-2xl border border-border-accent bg-popover p-5 text-xs shadow-2xl"
          >
            <h3 className="text-sm font-semibold text-foreground">
              {wsDraft.mode === 'edit' ? '编辑工作空间' : '新建工作空间'}
            </h3>
            <div className="mt-3 space-y-3">
              <label className="block space-y-1">
                <span className="text-muted-foreground">空间名称 *</span>
                <input
                  autoFocus
                  value={wsDraft.name}
                  onChange={(e) => setWsDraft({ ...wsDraft, name: e.target.value })}
                  placeholder="例如：我的 / 公司 / 客户外包"
                  className="h-9 w-full rounded-lg border border-border bg-background px-3 text-sm outline-none"
                />
              </label>
              <label className="block space-y-1">
                <span className="text-muted-foreground">空间说明</span>
                <input
                  value={wsDraft.description}
                  onChange={(e) => setWsDraft({ ...wsDraft, description: e.target.value })}
                  placeholder="用途与协作范围（可选）"
                  className="h-8 w-full rounded-lg border border-border bg-background px-2.5 text-xs outline-none"
                />
              </label>
              <div className="space-y-1">
                <span className="text-muted-foreground">图标</span>
                <div className="grid grid-cols-6 gap-1.5">
                  {WS_ICON_OPTIONS.map(({ id, label, Icon }) => (
                    <button
                      key={id}
                      type="button"
                      title={label}
                      onClick={() => setWsDraft({ ...wsDraft, icon: id })}
                      className={`flex h-8 items-center justify-center rounded-lg border transition-colors ${
                        wsDraft.icon === id
                          ? 'border-primary bg-primary/15 text-primary'
                          : 'border-border text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      <Icon size={14} />
                    </button>
                  ))}
                </div>
              </div>
              <div className="space-y-1">
                <span className="text-muted-foreground">主题颜色</span>
                <div className="flex flex-wrap gap-2">
                  {Object.entries(WORKSPACE_COLORS).map(([cid, meta]) => (
                    <button
                      key={cid}
                      type="button"
                      onClick={() => setWsDraft({ ...wsDraft, color: cid })}
                      className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-[11px] ${
                        wsDraft.color === cid
                          ? 'border-foreground bg-accent font-medium text-foreground'
                          : 'border-border text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      <span className={`size-2 rounded-full ${meta.dot}`} />
                      <span>{meta.label}</span>
                    </button>
                  ))}
                </div>
              </div>
              {wsErr && <p className="text-destructive">{wsErr}</p>}
            </div>
            <div className="mt-4 flex justify-end gap-2">
              <button
                type="button"
                disabled={wsBusy}
                onClick={() => setWsDraft(null)}
                className="h-8 rounded-lg border border-border px-3 text-muted-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="button"
                disabled={wsBusy}
                onClick={() => void submitWorkspace()}
                className="h-8 rounded-lg bg-primary px-4 font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-45"
              >
                {wsBusy ? '保存中…' : wsDraft.mode === 'edit' ? '保存' : '创建'}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}

function HubNavRow({
  active,
  icon,
  label,
  count,
  dot,
  badge,
  onClick,
}: {
  active: boolean
  icon: React.ReactNode
  label: string
  count?: number
  dot?: 'running'
  badge?: number
  onClick: () => void
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={`flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left transition-colors ${
        active
          ? 'bg-accent font-medium text-foreground'
          : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
      }`}
    >
      <span className="shrink-0">{icon}</span>
      <span className="min-w-0 flex-1 truncate">{label}</span>
      {typeof badge === 'number' && badge > 0 ? (
        <span className="shrink-0 rounded-full bg-destructive px-1.5 py-0.5 text-[10px] leading-none font-medium tabular-nums text-white">
          {badge}
        </span>
      ) : dot === 'running' ? (
        <span className="size-1.5 shrink-0 animate-pulse rounded-full bg-status-running" />
      ) : typeof count === 'number' && count > 0 ? (
        <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] tabular-nums text-muted-foreground">
          {count}
        </span>
      ) : null}
    </button>
  )
}

function StatTile({ label, value, tone }: { label: string; value: number; tone: string }) {
  return (
    <div className="rounded-xl border border-border bg-card/60 px-4 py-3">
      <p className="text-xs text-muted-foreground">{label}</p>
      <p className={`mt-1 text-2xl font-semibold tabular-nums ${tone}`}>{value}</p>
    </div>
  )
}
