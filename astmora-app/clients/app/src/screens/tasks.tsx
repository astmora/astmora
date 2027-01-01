import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  AlertTriangle,
  ArrowUpRight,
  Bot,
  Check,
  CheckCircle2,
  ChevronRight,
  ClipboardList,
  Clock,
  FileDiff,
  GitBranch,
  GitMerge,
  Lightbulb,
  Loader2,
  MessageSquare,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  SkipForward,
  Sparkles,
  Trash2,
  X,
  XCircle,
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

import { listAgents } from '@/api'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Select } from '@/components/ui/select'
import { SidebarTrigger } from '@/components/ui/sidebar'
import { useTabRouteSearch } from '@/lib/tab-route-context'
import {
  addWorkTaskRetrospective,
  addWorkTaskStep,
  approveWorkTask,
  cancelWorkTask,
  createWorkTask,
  discardWorkTaskWorktree,
  dispatchWorkTaskStep,
  getDevBranchDiff,
  getDevBranchStatus,
  getWorkTaskDetail,
  getWorkTaskWorktreeDiff,
  listWorkTasks,
  mergeDevBranchToMain,
  mergeWorkTaskWorktree,
  mergeWorkTaskWorktreeToDev,
  requestHubWorktreeReview,
  spawnTaskFromRetrospective,
  updateWorkTask,
  updateWorkTaskStep,
  WORK_TASKS_UPDATED_EVENT,
  type DevBranchStatus,
  type TaskWorktreeRecord,
  type WorkTaskListItem,
  type WorkTaskStepRecord,
} from '@/lib/tasks-api'
import { cleanAgentName, hubDisplayName, sortAgents } from '@/people'

type StatusTab = 'all' | 'attention' | 'running' | 'blocked' | 'done'

const KIND_LABELS: Record<string, string> = {
  delivery: '业务交付',
  bugfix: '故障修复',
  evolution: '系统进化',
  ops: '运维巡检',
}

const STATUS_META: Record<string, { label: string; cls: string }> = {
  queued: {
    label: '待开始',
    cls: 'border-border bg-muted/50 text-muted-foreground',
  },
  running: {
    label: '进行中',
    cls: 'border-brand/30 bg-brand/10 text-brand dark:text-brand-bright',
  },
  blocked: {
    label: '受阻/待批',
    cls: 'border-amber-500/35 bg-amber-500/12 text-amber-700 dark:text-amber-300',
  },
  review: {
    label: '待验收',
    cls: 'border-emerald-500/35 bg-emerald-500/12 text-emerald-700 dark:text-emerald-300',
  },
  done: {
    label: '已完成',
    cls: 'border-border/80 bg-muted/40 text-muted-foreground',
  },
  cancelled: {
    label: '已取消',
    cls: 'border-border/60 bg-muted/30 text-muted-foreground/75',
  },
}

const EXECUTOR_META: Record<string, { label: string; cls: string; Icon: typeof MessageSquare }> = {
  current_window: {
    label: '当前窗口',
    cls: 'bg-muted text-muted-foreground',
    Icon: MessageSquare,
  },
  ephemeral_window: {
    label: '临时任务窗口',
    cls: 'bg-sky-500/12 text-sky-600 dark:text-sky-400',
    Icon: GitBranch,
  },
  delegate_agent: {
    label: '委派智能体',
    cls: 'bg-violet-500/12 text-violet-600 dark:text-violet-400',
    Icon: Bot,
  },
}

const RETRO_KIND_LABELS: Record<string, { label: string; cls: string }> = {
  error: { label: '执行报错', cls: 'bg-destructive/15 text-destructive' },
  friction: { label: '摩擦卡点', cls: 'bg-amber-500/15 text-amber-600 dark:text-amber-400' },
  optimization: { label: '优化建议', cls: 'bg-brand/12 text-brand dark:text-brand-bright' },
  lesson: { label: '复盘经验', cls: 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-400' },
}

function fmtTime(iso?: string | null): string {
  if (!iso) return ''
  try {
    return new Date(iso).toLocaleString('zh-CN', {
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
      hour12: false,
    })
  } catch {
    return iso
  }
}

function StepStatusIcon({ status }: { status: string }) {
  switch (status) {
    case 'done':
      return <CheckCircle2 size={14} className="shrink-0 text-emerald-500" />
    case 'running':
      return <Loader2 size={14} className="shrink-0 animate-spin text-brand" />
    case 'review':
      return <FileDiff size={14} className="shrink-0 text-emerald-500" />
    case 'failed':
      return <XCircle size={14} className="shrink-0 text-destructive" />
    case 'blocked':
      return <AlertTriangle size={14} className="shrink-0 text-amber-500" />
    case 'skipped':
      return <SkipForward size={14} className="shrink-0 text-muted-foreground/70" />
    default:
      return <Clock size={14} className="shrink-0 text-muted-foreground/75" />
  }
}

function WorktreeReviewCard({
  taskId,
  wt,
  hubName,
  onMutated,
}: {
  taskId: string
  wt: TaskWorktreeRecord
  hubName: string
  onMutated: (msg: string) => void
}) {
  const [diffOpen, setDiffOpen] = useState(wt.status === 'ready_for_review')
  const [reworkNote, setReworkNote] = useState('')
  const [reworkMode, setReworkMode] = useState(false)

  const diffQuery = useQuery({
    queryKey: ['work-task-wt-diff', taskId, wt.id],
    queryFn: () => getWorkTaskWorktreeDiff(taskId, wt.id),
    enabled:
      diffOpen &&
      wt.status !== 'merged' &&
      wt.status !== 'merged_to_dev' &&
      wt.status !== 'discarded',
    staleTime: 15_000,
    retry: false,
  })

  const mergeToDevMutation = useMutation({
    mutationFn: () => mergeWorkTaskWorktreeToDev(taskId, wt.id),
    onSuccess: (res) => {
      onMutated(
        res.retired_gene_id
          ? `已合入开发分支 ${res.dev_branch}，并自动退役旧补丁 ${res.retired_gene_id}`
          : `已合入本地开发分支 ${res.dev_branch}（未触碰 main）`,
      )
    },
    onError: (e) => onMutated(e instanceof Error ? e.message : '合入开发分支失败'),
  })

  const hubReviewMutation = useMutation({
    mutationFn: () => requestHubWorktreeReview(taskId, wt.id),
    onSuccess: (res) => {
      onMutated(
        `已派发${hubName}审查拍板${res.directive?.id ? `（${res.directive.id}）` : ''}，通过后将自动合入 ${res.dev_branch}`,
      )
    },
    onError: (e) => onMutated(e instanceof Error ? e.message : `派发${hubName}审查失败`),
  })

  const mergeMutation = useMutation({
    mutationFn: () => mergeWorkTaskWorktree(taskId, wt.id, true),
    onSuccess: (res) => {
      onMutated(
        res.retired_gene_id
          ? `已合入 main（${wt.branch}），并自动退役旧补丁 ${res.retired_gene_id}`
          : `已直接合入 main（${wt.branch}）`,
      )
    },
    onError: (e) => onMutated(e instanceof Error ? e.message : '合入分支失败'),
  })

  const discardMutation = useMutation({
    mutationFn: (note?: string) =>
      discardWorkTaskWorktree(taskId, wt.id, {
        force: true,
        rework_note: note?.trim() || undefined,
      }),
    onSuccess: (_, note) => {
      setReworkMode(false)
      setReworkNote('')
      onMutated(note ? `已丢弃分支 ${wt.branch} 并打回重修` : `已丢弃隔离分支 ${wt.branch}`)
    },
    onError: (e) => onMutated(e instanceof Error ? e.message : '操作分支失败'),
  })

  const isActionable = wt.status === 'ready_for_review' || wt.status === 'active'
  const busy =
    mergeToDevMutation.isPending ||
    hubReviewMutation.isPending ||
    mergeMutation.isPending ||
    discardMutation.isPending

  return (
    <div className="rounded-xl border border-emerald-500/35 bg-emerald-500/5 p-3 text-xs">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <GitBranch size={14} className="shrink-0 text-emerald-600 dark:text-emerald-400" />
          <span className="truncate font-mono font-medium text-foreground">{wt.branch}</span>
          <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
            {wt.status === 'ready_for_review'
              ? '待验收'
              : wt.status === 'merged_to_dev'
                ? '已合入开发分支'
                : wt.status === 'merged'
                  ? '已合入 main'
                  : wt.status === 'discarded'
                    ? '已丢弃'
                    : '运行中'}
          </span>
          <span className="font-mono text-[10.5px] tabular-nums text-emerald-600 dark:text-emerald-400">
            +{wt.additions}
          </span>
          <span className="font-mono text-[10.5px] tabular-nums text-destructive">
            -{wt.deletions}
          </span>
          <span className="text-[10.5px] text-muted-foreground">
            {wt.changed_files.length} 个文件
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          {isActionable ? (
            <>
              <button
                type="button"
                onClick={() => setDiffOpen((v) => !v)}
                className="inline-flex h-7 items-center gap-1 rounded-lg border border-border bg-background px-2 text-[11px] text-foreground hover:bg-muted"
              >
                <FileDiff size={11.5} />
                <span>{diffOpen ? '收起 Diff' : '查看 Diff'}</span>
              </button>
              <button
                type="button"
                disabled={busy}
                onClick={() => mergeToDevMutation.mutate()}
                className="inline-flex h-7 items-center gap-1 rounded-lg bg-emerald-600 px-2.5 text-[11px] font-medium text-white transition hover:bg-emerald-700 disabled:opacity-50"
              >
                {mergeToDevMutation.isPending ? (
                  <Loader2 size={11.5} className="animate-spin" />
                ) : (
                  <GitMerge size={11.5} />
                )}
                <span>合入开发分支</span>
              </button>
              <button
                type="button"
                disabled={busy}
                onClick={() => hubReviewMutation.mutate()}
                className="inline-flex h-7 items-center gap-1 rounded-lg border border-brand/35 bg-brand/10 px-2 text-[11px] font-medium text-brand transition hover:bg-brand/15 disabled:opacity-50 dark:text-brand-bright"
              >
                {hubReviewMutation.isPending ? (
                  <Loader2 size={11.5} className="animate-spin" />
                ) : (
                  <Sparkles size={11.5} />
                )}
                <span>交中枢拍板</span>
              </button>
              <button
                type="button"
                disabled={busy}
                onClick={() => mergeMutation.mutate()}
                className="inline-flex h-7 items-center gap-1 rounded-lg border border-border bg-background px-2 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-50"
              >
                <span>直合 main</span>
              </button>
              <button
                type="button"
                disabled={busy}
                onClick={() => setReworkMode((v) => !v)}
                className="inline-flex h-7 items-center gap-1 rounded-lg border border-border bg-background px-2 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground"
              >
                <RotateCcw size={11} />
                <span>打回重修</span>
              </button>
              <button
                type="button"
                disabled={busy}
                onClick={() => discardMutation.mutate(undefined)}
                className="inline-flex h-7 items-center gap-1 rounded-lg border border-destructive/30 bg-background px-2 text-[11px] text-destructive hover:bg-destructive/10"
              >
                <Trash2 size={11} />
                <span>丢弃</span>
              </button>
            </>
          ) : null}
        </div>
      </div>

      {reworkMode ? (
        <div className="mt-2.5 flex items-center gap-2 rounded-lg border border-border bg-background p-2">
          <input
            type="text"
            value={reworkNote}
            onChange={(e) => setReworkNote(e.target.value)}
            placeholder="输入打回重修原因或修改建议…"
            className="h-7 flex-1 bg-transparent px-1.5 text-xs text-foreground outline-none placeholder:text-muted-foreground"
          />
          <button
            type="button"
            disabled={!reworkNote.trim() || discardMutation.isPending}
            onClick={() => discardMutation.mutate(reworkNote)}
            className="inline-flex h-7 items-center rounded-md bg-foreground px-2.5 text-[11px] font-medium text-background disabled:opacity-50"
          >
            确认打回
          </button>
        </div>
      ) : null}

      {diffOpen && isActionable ? (
        <div className="mt-2.5 space-y-2 border-t border-border/60 pt-2.5">
          {diffQuery.isLoading ? (
            <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
              <Loader2 size={12} className="animate-spin" />
              <span>正在加载分支 Diff…</span>
            </div>
          ) : diffQuery.isError ? (
            <div className="text-[11px] text-destructive">
              {diffQuery.error instanceof Error ? diffQuery.error.message : '加载 Diff 失败'}
            </div>
          ) : (diffQuery.data?.files ?? []).length === 0 ? (
            <div className="text-[11px] text-muted-foreground">暂无文件变更内容。</div>
          ) : (
            (diffQuery.data?.files ?? []).map((f) => {
              const structuredHunks = Array.isArray(f.hunks) ? f.hunks : null
              const rawDiff =
                f.diff || (typeof f.hunks === 'string' ? f.hunks : '')
              return (
                <details
                  key={f.path}
                  open={(diffQuery.data?.files.length ?? 0) <= 3}
                  className="overflow-hidden rounded-lg border border-border/75 bg-background"
                >
                  <summary className="flex cursor-pointer items-center justify-between gap-2 bg-muted/40 px-2.5 py-1.5 font-mono text-[11px] text-foreground">
                    <span className="truncate">{f.path}</span>
                    <span className="shrink-0 text-[10px] text-muted-foreground">
                      {typeof f.additions === 'number' ? `+${f.additions}` : ''}{' '}
                      {typeof f.deletions === 'number' ? `-${f.deletions}` : ''}
                    </span>
                  </summary>
                  {structuredHunks && structuredHunks.length > 0 ? (
                    <div className="max-h-64 overflow-auto p-2 font-mono text-[10.5px] leading-relaxed">
                      {structuredHunks.map((h, hi) => (
                        <div key={hi} className="mb-2 last:mb-0">
                          <div className="text-sky-600 dark:text-sky-400">{h.header}</div>
                          {h.lines.map((ln, li) => (
                            <div
                              key={li}
                              className={
                                ln.kind === 'add'
                                  ? 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300'
                                  : ln.kind === 'delete'
                                    ? 'bg-destructive/12 text-destructive'
                                    : 'text-muted-foreground'
                              }
                            >
                              {ln.kind === 'add' ? '+' : ln.kind === 'delete' ? '-' : ' '}
                              {ln.text}
                            </div>
                          ))}
                        </div>
                      ))}
                    </div>
                  ) : rawDiff ? (
                    <pre className="max-h-64 overflow-auto p-2 font-mono text-[10.5px] leading-relaxed">
                      {rawDiff.split('\n').map((line, i) => (
                        <div
                          key={i}
                          className={
                            line.startsWith('+') && !line.startsWith('+++')
                              ? 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300'
                              : line.startsWith('-') && !line.startsWith('---')
                                ? 'bg-destructive/12 text-destructive'
                                : line.startsWith('@@')
                                  ? 'text-sky-600 dark:text-sky-400'
                                  : 'text-muted-foreground'
                          }
                        >
                          {line}
                        </div>
                      ))}
                    </pre>
                  ) : f.is_binary ? (
                    <div className="p-2 text-[11px] text-muted-foreground">二进制文件变更</div>
                  ) : null}
                </details>
              )
            })
          )}
        </div>
      ) : null}
    </div>
  )
}

export function TasksScreen() {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const routeSearch = useTabRouteSearch('/tasks')

  const [statusTab, setStatusTab] = useState<StatusTab>(() => {
    const st = routeSearch.status
    if (st === 'attention' || st === 'running' || st === 'blocked' || st === 'done') return st
    return 'all'
  })
  const [kindFilter, setKindFilter] = useState<string>('all')
  const [searchText, setSearchText] = useState('')
  const [selectedTaskId, setSelectedTaskId] = useState<string>(() => routeSearch.id || '')
  const [toastMsg, setToastMsg] = useState<string>('')

  // New Task modal state
  const [createOpen, setCreateOpen] = useState(false)
  const [newTitle, setNewTitle] = useState('')
  const [newGoal, setNewGoal] = useState('')
  const [newKind, setNewKind] = useState('delivery')
  const [newPriority, setNewPriority] = useState('p2')
  const [newRisk, setNewRisk] = useState('low')
  const [newOwner, setNewOwner] = useState('intelligence-hub')
  const [newSteps, setNewSteps] = useState<
    Array<{
      title: string
      executor_kind: string
      target_agent_id: string
      use_worktree: boolean
    }>
  >([{ title: '', executor_kind: 'current_window', target_agent_id: 'intelligence-hub', use_worktree: false }])

  // Inline detail forms
  const [addingStep, setAddingStep] = useState(false)
  const [stepDraftTitle, setStepDraftTitle] = useState('')
  const [stepDraftDetail, setStepDraftDetail] = useState('')
  const [stepDraftExecutor, setStepDraftExecutor] = useState('ephemeral_window')
  const [stepDraftAgent, setStepDraftAgent] = useState('intelligence-hub')
  const [stepDraftWorktree, setStepDraftWorktree] = useState(false)

  const [addingChild, setAddingChild] = useState(false)
  const [childTitle, setChildTitle] = useState('')
  const [childKind, setChildKind] = useState('bugfix')
  const [childOwner, setChildOwner] = useState('intelligence-hub')
  const [childBlocksParent, setChildBlocksParent] = useState(false)

  const [addingRetro, setAddingRetro] = useState(false)
  const [retroKind, setRetroKind] = useState('optimization')
  const [retroTitle, setRetroTitle] = useState('')
  const [retroDetail, setRetroDetail] = useState('')

  useEffect(() => {
    if (routeSearch.id && routeSearch.id !== selectedTaskId) {
      setSelectedTaskId(routeSearch.id)
    }
  }, [routeSearch.id, selectedTaskId])

  useEffect(() => {
    if (!toastMsg) return
    const t = window.setTimeout(() => setToastMsg(''), 4000)
    return () => window.clearTimeout(t)
  }, [toastMsg])

  const agentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    staleTime: 30_000,
    retry: false,
  })
  const agents = useMemo(() => sortAgents(agentsQuery.data ?? []), [agentsQuery.data])
  const hubName = useMemo(() => hubDisplayName(agents), [agents])
  const agentNameMap = useMemo(() => {
    const m = new Map<string, string>()
    for (const a of agents) m.set(a.id, cleanAgentName(a))
    return m
  }, [agents])

  const listQuery = useQuery({
    queryKey: ['work-tasks', statusTab, kindFilter, searchText],
    queryFn: () =>
      listWorkTasks({
        status:
          statusTab === 'all' || statusTab === 'attention'
            ? undefined
            : statusTab,
        attention_only: statusTab === 'attention',
        kind: kindFilter === 'all' ? undefined : kindFilter,
        q: searchText.trim() || undefined,
        limit: 150,
      }),
    staleTime: 8_000,
    refetchInterval: 20_000,
    retry: false,
  })

  const items = listQuery.data?.items ?? []
  const counts = listQuery.data?.counts

  useEffect(() => {
    if (!selectedTaskId && items.length > 0) {
      setSelectedTaskId(items[0].id)
    }
  }, [items, selectedTaskId])

  const detailQuery = useQuery({
    queryKey: ['work-task-detail', selectedTaskId],
    queryFn: () => getWorkTaskDetail(selectedTaskId),
    enabled: Boolean(selectedTaskId),
    staleTime: 5_000,
    refetchInterval: 15_000,
    retry: false,
  })

  const [devBranchModalOpen, setDevBranchModalOpen] = useState(false)
  const devBranchQuery = useQuery({
    queryKey: ['work-tasks-dev-branch-status'],
    queryFn: () => getDevBranchStatus(),
    staleTime: 15_000,
    refetchInterval: 30_000,
    retry: false,
  })

  const devBranchDiffQuery = useQuery({
    queryKey: ['work-tasks-dev-branch-diff'],
    queryFn: () => getDevBranchDiff(),
    enabled: devBranchModalOpen,
    staleTime: 10_000,
    retry: false,
  })

  const mergeDevToMainMutation = useMutation({
    mutationFn: (squash: boolean) => mergeDevBranchToMain({ squash }),
    onSuccess: (res) => {
      setDevBranchModalOpen(false)
      setToastMsg(res.merge.summary)
      void queryClient.invalidateQueries({ queryKey: ['work-tasks-dev-branch-status'] })
      void queryClient.invalidateQueries({ queryKey: ['work-tasks-dev-branch-diff'] })
      refreshAll()
    },
    onError: (e) => setToastMsg(e instanceof Error ? e.message : '开发分支合入 main 失败'),
  })

  const isMaintainerMode = devBranchQuery.data?.evolution_mode === 'maintainer'
  const devBranchStatus: DevBranchStatus | undefined = devBranchQuery.data?.status

  useEffect(() => {
    const onUpdated = () => {
      void queryClient.invalidateQueries({ queryKey: ['work-tasks'] })
      void queryClient.invalidateQueries({ queryKey: ['work-task-counts'] })
      void queryClient.invalidateQueries({ queryKey: ['work-tasks-dev-branch-status'] })
      if (selectedTaskId) {
        void queryClient.invalidateQueries({ queryKey: ['work-task-detail', selectedTaskId] })
      }
    }
    window.addEventListener(WORK_TASKS_UPDATED_EVENT, onUpdated)
    return () => window.removeEventListener(WORK_TASKS_UPDATED_EVENT, onUpdated)
  }, [queryClient, selectedTaskId])

  const refreshAll = () => {
    void queryClient.invalidateQueries({ queryKey: ['work-tasks'] })
    void queryClient.invalidateQueries({ queryKey: ['work-task-counts'] })
    void queryClient.invalidateQueries({ queryKey: ['work-tasks-dev-branch-status'] })
    if (selectedTaskId) {
      void queryClient.invalidateQueries({ queryKey: ['work-task-detail', selectedTaskId] })
    }
  }

  const createMutation = useMutation({
    mutationFn: () =>
      createWorkTask({
        title: newTitle.trim(),
        goal: newGoal.trim() || newTitle.trim(),
        kind: newKind,
        priority: newPriority,
        risk_level: newRisk,
        owner_agent_id: newOwner,
        steps: newSteps
          .filter((s) => s.title.trim())
          .map((s) => ({
            title: s.title.trim(),
            executor_kind: s.executor_kind,
            target_agent_id: s.target_agent_id || newOwner,
            use_worktree: s.use_worktree,
          })),
      }),
    onSuccess: (res) => {
      setCreateOpen(false)
      setNewTitle('')
      setNewGoal('')
      setNewSteps([
        {
          title: '',
          executor_kind: 'current_window',
          target_agent_id: 'intelligence-hub',
          use_worktree: false,
        },
      ])
      setSelectedTaskId(res.detail.task.id)
      setToastMsg(`已创建任务卡 ${res.detail.task.code}`)
      refreshAll()
    },
    onError: (e) => setToastMsg(e instanceof Error ? e.message : '创建任务失败'),
  })

  const approveMutation = useMutation({
    mutationFn: (id: string) => approveWorkTask(id, { auto_dispatch: true }),
    onSuccess: () => {
      setToastMsg('已批准任务并自动派发下一步骤')
      refreshAll()
    },
    onError: (e) => setToastMsg(e instanceof Error ? e.message : '批准失败'),
  })

  const completeMutation = useMutation({
    mutationFn: (id: string) => updateWorkTask(id, { status: 'done' }),
    onSuccess: () => {
      setToastMsg('任务已标记完成')
      refreshAll()
    },
    onError: (e) => setToastMsg(e instanceof Error ? e.message : '操作失败'),
  })

  const cancelMutation = useMutation({
    mutationFn: (id: string) => cancelWorkTask(id, '用户在任务中心取消'),
    onSuccess: () => {
      setToastMsg('任务已取消')
      refreshAll()
    },
    onError: (e) => setToastMsg(e instanceof Error ? e.message : '取消失败'),
  })

  const addStepMutation = useMutation({
    mutationFn: () =>
      addWorkTaskStep(selectedTaskId, {
        title: stepDraftTitle.trim(),
        detail: stepDraftDetail.trim() || undefined,
        executor_kind: stepDraftExecutor,
        target_agent_id: stepDraftAgent,
        use_worktree: stepDraftWorktree,
      }),
    onSuccess: () => {
      setAddingStep(false)
      setStepDraftTitle('')
      setStepDraftDetail('')
      setStepDraftWorktree(false)
      setToastMsg('已新增执行步骤')
      refreshAll()
    },
    onError: (e) => setToastMsg(e instanceof Error ? e.message : '新增步骤失败'),
  })

  const updateStepMutation = useMutation({
    mutationFn: ({
      stepId,
      patch,
    }: {
      stepId: string
      patch: Parameters<typeof updateWorkTaskStep>[2]
    }) => updateWorkTaskStep(selectedTaskId, stepId, patch),
    onSuccess: () => {
      refreshAll()
    },
    onError: (e) => setToastMsg(e instanceof Error ? e.message : '更新步骤失败'),
  })

  const dispatchStepMutation = useMutation({
    mutationFn: (stepId: string) => dispatchWorkTaskStep(selectedTaskId, stepId),
    onSuccess: () => {
      setToastMsg('已派发该步骤进入执行')
      refreshAll()
    },
    onError: (e) => setToastMsg(e instanceof Error ? e.message : '派发步骤失败'),
  })

  const addChildMutation = useMutation({
    mutationFn: () =>
      createWorkTask({
        title: childTitle.trim(),
        goal: childTitle.trim(),
        kind: childKind,
        owner_agent_id: childOwner,
        parent_task_id: selectedTaskId,
        blocks_parent: childBlocksParent,
        steps: [
          {
            title: '分析与执行交付',
            executor_kind: 'delegate_agent',
            target_agent_id: childOwner,
            use_worktree: childKind === 'bugfix' || childKind === 'evolution',
          },
        ],
      }),
    onSuccess: (res) => {
      setAddingChild(false)
      setChildTitle('')
      setChildBlocksParent(false)
      setToastMsg(`已派生关联子任务 ${res.detail.task.code}`)
      refreshAll()
    },
    onError: (e) => setToastMsg(e instanceof Error ? e.message : '创建子任务失败'),
  })

  const addRetroMutation = useMutation({
    mutationFn: () =>
      addWorkTaskRetrospective(selectedTaskId, {
        kind: retroKind,
        title: retroTitle.trim(),
        detail: retroDetail.trim() || undefined,
      }),
    onSuccess: () => {
      setAddingRetro(false)
      setRetroTitle('')
      setRetroDetail('')
      setToastMsg('已记录问题复盘')
      refreshAll()
    },
    onError: (e) => setToastMsg(e instanceof Error ? e.message : '记录复盘失败'),
  })

  const spawnFromRetroMutation = useMutation({
    mutationFn: (retId: string) =>
      spawnTaskFromRetrospective(selectedTaskId, retId, detail?.task.owner_agent_id),
    onSuccess: (res) => {
      setToastMsg(`已将复盘条目转为改进子任务 ${res.detail.task.code}`)
      refreshAll()
    },
    onError: (e) => setToastMsg(e instanceof Error ? e.message : '派生失败'),
  })

  const detail = detailQuery.data?.detail ?? null
  const worktrees = detailQuery.data?.worktrees ?? []

  const openStepSession = (step: WorkTaskStepRecord, fallbackAgentId: string) => {
    const aid = step.target_agent_id || fallbackAgentId || 'intelligence-hub'
    const rawSid = step.bound_session_id || ''
    const sid = rawSid && rawSid !== 'main' && rawSid !== `user:${aid}` ? rawSid : ''
    void navigate({
      to: '/',
      search: { agent: aid, window: sid },
    })
  }

  return (
    <main className="flex h-full min-h-0 flex-col overflow-hidden bg-background">
      {/* Header */}
      <header className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border/75 px-4 py-2.5 md:px-5">
        <div className="flex items-center gap-2.5">
          <SidebarTrigger className="size-8 text-muted-foreground hover:text-foreground md:hidden" />
          <ClipboardList size={17} className="text-brand dark:text-brand-bright" />
          <div>
            <div className="flex items-center gap-2">
              <h1 className="text-[14.5px] font-semibold tracking-tight text-foreground">
                任务中心
              </h1>
              {counts ? (
                <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] tabular-nums text-muted-foreground">
                  {counts.running} 进行中 · {counts.needs_attention} 待处理
                </span>
              ) : null}
            </div>
            <p className="hidden text-[11px] text-muted-foreground sm:block">
              全智能体工作流与运行闭环：任务卡拆解、跨窗口/跨专家执行链路、隔离分支 Diff 一键验收与问题复盘
            </p>
          </div>
        </div>

        <div className="flex items-center gap-2">
          {toastMsg ? (
            <span className="rounded-lg border border-border bg-card px-2.5 py-1 text-[11.5px] text-foreground shadow-xs">
              {toastMsg}
            </span>
          ) : null}
          <button
            type="button"
            onClick={refreshAll}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border bg-card px-2.5 text-xs text-muted-foreground transition hover:bg-accent hover:text-foreground"
          >
            <RefreshCw size={12.5} className={listQuery.isFetching ? 'animate-spin' : ''} />
            <span className="hidden sm:inline">刷新</span>
          </button>
          <button
            type="button"
            onClick={() => setCreateOpen(true)}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-foreground px-3 text-xs font-medium text-background transition hover:opacity-90"
          >
            <Plus size={13} />
            <span>新建任务</span>
          </button>
        </div>
      </header>

      {/* Maintainer Dev-Branch Evolution Strip (`dev`) */}
      {isMaintainerMode && devBranchStatus ? (
        <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-emerald-500/25 bg-emerald-500/[0.06] px-4 py-2 text-xs md:px-5">
          <div className="flex flex-wrap items-center gap-2">
            <GitBranch size={13.5} className="shrink-0 text-emerald-600 dark:text-emerald-400" />
            <span className="font-mono font-semibold text-foreground">
              {devBranchStatus.dev_branch}
            </span>
            {devBranchStatus.ahead_count > 0 ? (
              <>
                <span className="rounded-full bg-emerald-600/15 px-2 py-0.5 text-[10.5px] font-medium text-emerald-700 dark:text-emerald-300">
                  领先 {devBranchStatus.base_branch} {devBranchStatus.ahead_count} 个提交
                </span>
                <span className="font-mono text-[11px] tabular-nums text-emerald-600 dark:text-emerald-400">
                  +{devBranchStatus.additions}
                </span>
                <span className="font-mono text-[11px] tabular-nums text-destructive">
                  -{devBranchStatus.deletions}
                </span>
                <span className="text-[11px] text-muted-foreground">
                  {devBranchStatus.changed_files.length} 个文件（本地已闭环，未合入 main）
                </span>
              </>
            ) : (
              <span className="text-[11px] text-muted-foreground">
                {hubName}拍板后的自进化代码会自动合入此本地开发分支，绝不触碰 {devBranchStatus.base_branch}；合入 main 与发版由主人统一拍板
              </span>
            )}
            {devBranchStatus.main_dirty_files > 0 ? (
              <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                main 含 {devBranchStatus.main_dirty_files} 项 WIP（已隔离）
              </span>
            ) : null}
          </div>

          <div className="flex items-center gap-1.5">
            {devBranchStatus.ahead_count > 0 ? (
              <>
                <button
                  type="button"
                  onClick={() => setDevBranchModalOpen(true)}
                  className="inline-flex h-7 items-center gap-1 rounded-lg border border-border bg-background px-2.5 text-[11px] font-medium text-foreground transition hover:bg-muted"
                >
                  <FileDiff size={11.5} />
                  <span>查看演进汇总 Diff</span>
                </button>
                <button
                  type="button"
                  disabled={mergeDevToMainMutation.isPending}
                  onClick={() => setDevBranchModalOpen(true)}
                  className="inline-flex h-7 items-center gap-1 rounded-lg bg-emerald-600 px-2.5 text-[11px] font-medium text-white transition hover:bg-emerald-700 disabled:opacity-50"
                >
                  <GitMerge size={11.5} />
                  <span>主人拍板 · 合入 main</span>
                </button>
              </>
            ) : null}
          </div>
        </div>
      ) : null}

      {/* Filter Strip */}
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border/60 bg-muted/20 px-4 py-2 md:px-5">
        <div className="flex flex-wrap items-center gap-1">
          {(
            [
              ['all', '全部', counts?.total],
              ['attention', '待我处理', counts?.needs_attention],
              ['running', '进行中', counts?.running],
              ['blocked', '受阻', counts?.blocked],
              ['done', '已完成', counts?.done],
            ] as const
          ).map(([key, label, num]) => {
            const active = statusTab === key
            return (
              <button
                key={key}
                type="button"
                onClick={() => setStatusTab(key)}
                className={`inline-flex h-7 items-center gap-1.5 rounded-lg px-2.5 text-xs transition ${
                  active
                    ? 'bg-foreground font-medium text-background'
                    : 'text-muted-foreground hover:bg-accent hover:text-foreground'
                }`}
              >
                <span>{label}</span>
                {typeof num === 'number' ? (
                  <span
                    className={`rounded px-1 text-[10px] tabular-nums ${
                      active
                        ? 'bg-background/20 text-background'
                        : key === 'attention' && num > 0
                          ? 'bg-brand/15 font-medium text-brand dark:text-brand-bright'
                          : 'bg-muted text-muted-foreground'
                    }`}
                  >
                    {num}
                  </span>
                ) : null}
              </button>
            )
          })}
        </div>

        <div className="flex items-center gap-2">
          <Select
            value={kindFilter}
            onChange={(e) => setKindFilter(e.target.value)}
            className="h-7 rounded-lg border border-border bg-card px-2 text-xs text-foreground"
          >
            <option value="all">全部类型</option>
            <option value="delivery">业务交付</option>
            <option value="bugfix">故障修复</option>
            <option value="evolution">系统进化</option>
            <option value="ops">运维巡检</option>
          </Select>
          <div className="relative">
            <Search
              size={12.5}
              className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-muted-foreground"
            />
            <input
              type="text"
              value={searchText}
              onChange={(e) => setSearchText(e.target.value)}
              placeholder="搜索任务号、标题、智能体…"
              className="h-7 w-44 rounded-lg border border-border bg-card pl-7 pr-2.5 text-xs text-foreground outline-none placeholder:text-muted-foreground focus:border-brand/50 sm:w-56"
            />
          </div>
        </div>
      </div>

      {/* Main Split Workspace */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {/* Left: Task Card List */}
        <section className="flex w-full shrink-0 flex-col overflow-y-auto border-r border-border/70 md:w-[390px] lg:w-[430px]">
          {listQuery.isLoading ? (
            <div className="flex items-center justify-center gap-2 py-12 text-xs text-muted-foreground">
              <Loader2 size={14} className="animate-spin" />
              <span>正在加载任务列表…</span>
            </div>
          ) : items.length === 0 ? (
            <div className="px-6 py-14 text-center text-xs text-muted-foreground">
              <ClipboardList size={28} className="mx-auto mb-2 opacity-35" />
              <p className="font-medium text-foreground/80">暂无符合条件的任务卡</p>
              <p className="mt-1">
                在对话里下达多步任务、智能体上报故障、后台巡检建议，或点击右上角「新建任务」都会统一出现在这里。
              </p>
            </div>
          ) : (
            <div className="divide-y divide-border/60">
              {items.map((item: WorkTaskListItem) => {
                const selected = item.id === selectedTaskId
                const stMeta = STATUS_META[item.status] ?? STATUS_META.queued
                const ownerLabel = agentNameMap.get(item.owner_agent_id) || item.owner_agent_id
                const pct =
                  item.steps_total > 0
                    ? Math.round((item.steps_done / item.steps_total) * 100)
                    : item.status === 'done'
                      ? 100
                      : 0
                return (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => setSelectedTaskId(item.id)}
                    className={`flex w-full flex-col gap-1.5 px-4 py-3 text-left transition-colors ${
                      selected
                        ? 'bg-accent/70'
                        : 'hover:bg-muted/40'
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-1.5">
                        <span className="shrink-0 font-mono text-[11px] font-medium text-muted-foreground">
                          {item.code}
                        </span>
                        <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                          {KIND_LABELS[item.kind] || item.kind}
                        </span>
                        {item.approval_state === 'pending' ? (
                          <span className="shrink-0 rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-600 dark:text-amber-400">
                            待批准开工
                          </span>
                        ) : null}
                        {item.hit_count > 1 ? (
                          <span className="shrink-0 rounded bg-muted px-1 py-0.5 font-mono text-[9.5px] text-muted-foreground">
                            ×{item.hit_count}
                          </span>
                        ) : null}
                      </div>
                      <span
                        className={`shrink-0 rounded-full border px-2 py-0.5 text-[10px] font-medium ${stMeta.cls}`}
                      >
                        {stMeta.label}
                      </span>
                    </div>

                    <div className="line-clamp-2 text-[13px] font-medium leading-snug text-foreground">
                      {item.title}
                    </div>

                    {/* Step Progress Bar */}
                    {item.steps_total > 0 ? (
                      <div className="flex items-center gap-2">
                        <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-muted">
                          <div
                            className={`h-full rounded-full transition-all ${
                              item.status === 'done'
                                ? 'bg-emerald-500'
                                : item.status === 'blocked'
                                  ? 'bg-amber-500'
                                  : 'bg-brand'
                            }`}
                            style={{ width: `${pct}%` }}
                          />
                        </div>
                        <span className="shrink-0 font-mono text-[10.5px] tabular-nums text-muted-foreground">
                          {item.steps_done}/{item.steps_total}
                        </span>
                      </div>
                    ) : null}

                    {/* Active step carrier preview */}
                    {item.active_step ? (
                      <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                        <StepStatusIcon status={item.active_step.status} />
                        <span className="truncate">
                          #{item.active_step.seq} {item.active_step.title}
                        </span>
                        <span className="ms-auto shrink-0 rounded bg-muted px-1.5 py-0.5 text-[9.5px]">
                          {EXECUTOR_META[item.active_step.executor_kind]?.label ||
                            item.active_step.executor_kind}
                        </span>
                      </div>
                    ) : null}

                    <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5 text-[10.5px] text-muted-foreground/85">
                      <div className="flex items-center gap-2">
                        <span>负责：{ownerLabel}</span>
                        {item.children_count > 0 ? (
                          <span>· {item.children_count} 子任务</span>
                        ) : null}
                        {item.retrospectives_count > 0 ? (
                          <span>· {item.retrospectives_count} 复盘</span>
                        ) : null}
                        {item.worktree_ids.length > 0 ? (
                          <span className="inline-flex items-center gap-0.5 text-emerald-600 dark:text-emerald-400">
                            <GitBranch size={10} />
                            分支
                          </span>
                        ) : null}
                      </div>
                      <span className="tabular-nums">{fmtTime(item.updated_at)}</span>
                    </div>
                  </button>
                )
              })}
            </div>
          )}
        </section>

        {/* Right: Task Detail Drawer */}
        <section className="hidden min-w-0 flex-1 flex-col overflow-y-auto bg-background md:flex">
          {!selectedTaskId || !detail ? (
            <div className="flex flex-1 flex-col items-center justify-center gap-2 text-xs text-muted-foreground">
              {detailQuery.isLoading ? (
                <>
                  <Loader2 size={16} className="animate-spin" />
                  <span>正在加载任务详情…</span>
                </>
              ) : (
                <>
                  <ClipboardList size={26} className="opacity-30" />
                  <span>选择左侧任务卡查看步骤进度、执行链路、隔离分支 Diff 与问题复盘</span>
                </>
              )}
            </div>
          ) : (
            <div className="mx-auto flex w-full max-w-4xl flex-col gap-5 px-6 py-5">
              {/* Parent breadcrumb */}
              {detail.parent ? (
                <button
                  type="button"
                  onClick={() => setSelectedTaskId(detail.parent!.id)}
                  className="inline-flex w-fit items-center gap-1 rounded-lg border border-border/70 bg-muted/35 px-2.5 py-1 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
                >
                  <span>父任务 {detail.parent.code}</span>
                  <ChevronRight size={12} />
                  <span className="max-w-xs truncate text-foreground">{detail.parent.title}</span>
                </button>
              ) : null}

              {/* Task Header */}
              <div className="space-y-2.5 rounded-2xl border border-border bg-card p-4">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="min-w-0 space-y-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="font-mono text-xs font-semibold text-muted-foreground">
                        {detail.task.code}
                      </span>
                      <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                        {KIND_LABELS[detail.task.kind] || detail.task.kind}
                      </span>
                      <span
                        className={`rounded-full border px-2 py-0.5 text-[10.5px] font-medium ${
                          (STATUS_META[detail.task.status] ?? STATUS_META.queued).cls
                        }`}
                      >
                        {(STATUS_META[detail.task.status] ?? STATUS_META.queued).label}
                      </span>
                      <span className="rounded bg-muted/70 px-1.5 py-0.5 font-mono text-[10px] uppercase text-muted-foreground">
                        {detail.task.priority} · {detail.task.risk_level}
                      </span>
                      {detail.task.supersedes_gene_id ? (
                        <span className="inline-flex items-center gap-1 rounded bg-brand/10 px-1.5 py-0.5 text-[10px] text-brand dark:text-brand-bright">
                          <Sparkles size={10} />
                          合入后自动退役 {detail.task.supersedes_gene_id}
                        </span>
                      ) : null}
                    </div>
                    <h2 className="text-base font-semibold leading-snug text-foreground">
                      {detail.task.title}
                    </h2>
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5">
                    {detail.task.approval_state === 'pending' ? (
                      <button
                        type="button"
                        disabled={approveMutation.isPending}
                        onClick={() => approveMutation.mutate(detail.task.id)}
                        className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-foreground px-3 text-xs font-medium text-background transition hover:opacity-90 disabled:opacity-50"
                      >
                        <Check size={13} />
                        <span>批准并自动派发</span>
                      </button>
                    ) : null}
                    {detail.task.status !== 'done' && detail.task.status !== 'cancelled' ? (
                      <>
                        <button
                          type="button"
                          disabled={completeMutation.isPending}
                          onClick={() => completeMutation.mutate(detail.task.id)}
                          className="inline-flex h-8 items-center gap-1 rounded-lg border border-border bg-background px-2.5 text-xs text-foreground hover:bg-muted"
                        >
                          <CheckCircle2 size={12.5} />
                          <span>结案</span>
                        </button>
                        <button
                          type="button"
                          disabled={cancelMutation.isPending}
                          onClick={() => cancelMutation.mutate(detail.task.id)}
                          className="inline-flex h-8 items-center gap-1 rounded-lg border border-border bg-background px-2.5 text-xs text-muted-foreground hover:bg-muted hover:text-destructive"
                        >
                          <X size={12.5} />
                          <span>取消</span>
                        </button>
                      </>
                    ) : null}
                  </div>
                </div>

                {detail.task.goal && detail.task.goal !== detail.task.title ? (
                  <p className="whitespace-pre-wrap text-xs leading-relaxed text-muted-foreground">
                    {detail.task.goal}
                  </p>
                ) : null}

                {detail.task.acceptance_criteria ? (
                  <div className="rounded-lg border border-border/60 bg-muted/25 px-3 py-2 text-[11.5px] text-foreground/90">
                    <span className="font-medium text-muted-foreground">验收标准：</span>
                    {detail.task.acceptance_criteria}
                  </div>
                ) : null}

                {detail.task.summary ? (
                  <div className="rounded-lg border border-emerald-500/25 bg-emerald-500/5 px-3 py-2 text-[11.5px] text-foreground">
                    <span className="font-medium text-emerald-700 dark:text-emerald-300">
                      交付结论：
                    </span>
                    {detail.task.summary}
                  </div>
                ) : null}

                <div className="flex flex-wrap items-center gap-3 pt-1 text-[11px] text-muted-foreground">
                  <span>
                    负责智能体：
                    <strong className="font-medium text-foreground">
                      {agentNameMap.get(detail.task.owner_agent_id) || detail.task.owner_agent_id}
                    </strong>
                  </span>
                  {detail.task.origin_session_id ? (
                    <button
                      type="button"
                      onClick={() => {
                        const originAgent = detail.task.origin_agent_id || detail.task.owner_agent_id
                        const rawSid = detail.task.origin_session_id || ''
                        const originWin =
                          rawSid && rawSid !== 'main' && rawSid !== `user:${originAgent}` ? rawSid : ''
                        void navigate({
                          to: '/',
                          search: {
                            agent: originAgent,
                            window: originWin,
                          },
                        })
                      }}
                      className="inline-flex items-center gap-1 text-brand hover:underline dark:text-brand-bright"
                    >
                      <span>来源窗口 ({detail.task.origin_session_id})</span>
                      <ArrowUpRight size={11} />
                    </button>
                  ) : null}
                  <span>创建：{fmtTime(detail.task.created_at)}</span>
                  <span>更新：{fmtTime(detail.task.updated_at)}</span>
                </div>
              </div>

              {/* Isolated Worktrees & 1-Click Code Review */}
              {worktrees.length > 0 ? (
                <div className="space-y-2">
                  <div className="flex items-center gap-1.5 text-xs font-semibold text-foreground">
                    <GitMerge size={14} className="text-emerald-600 dark:text-emerald-400" />
                    <span>代码隔离分支与一键验收（{worktrees.length}）</span>
                  </div>
                  {worktrees.map((wt) => (
                    <WorktreeReviewCard
                      key={wt.id}
                      taskId={detail.task.id}
                      wt={wt}
                      hubName={hubName}
                      onMutated={(msg) => {
                        setToastMsg(msg)
                        refreshAll()
                      }}
                    />
                  ))}
                </div>
              ) : null}

              {/* Execution Steps */}
              <div className="space-y-2.5">
                <div className="flex items-center justify-between">
                  <h3 className="text-xs font-semibold text-foreground">
                    任务步骤与执行载体（{detail.steps.length}）
                  </h3>
                  <button
                    type="button"
                    onClick={() => setAddingStep((v) => !v)}
                    className="inline-flex h-6.5 items-center gap-1 rounded-md border border-border bg-card px-2 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
                  >
                    <Plus size={11.5} />
                    <span>添加步骤</span>
                  </button>
                </div>

                {addingStep ? (
                  <div className="space-y-2 rounded-xl border border-border bg-card p-3 text-xs">
                    <input
                      type="text"
                      value={stepDraftTitle}
                      onChange={(e) => setStepDraftTitle(e.target.value)}
                      placeholder="步骤标题（例如：实现购物车接口并跑单测）"
                      className="h-8 w-full rounded-lg border border-border bg-background px-2.5 text-xs outline-none focus:border-brand/50"
                    />
                    <textarea
                      value={stepDraftDetail}
                      onChange={(e) => setStepDraftDetail(e.target.value)}
                      placeholder="工作细节与预期产出（可选）"
                      rows={2}
                      className="w-full rounded-lg border border-border bg-background px-2.5 py-1.5 text-xs outline-none focus:border-brand/50"
                    />
                    <div className="flex flex-wrap items-center gap-2">
                      <Select
                        value={stepDraftExecutor}
                        onChange={(e) => setStepDraftExecutor(e.target.value)}
                        className="h-7 rounded-md border border-border bg-background px-2 text-[11.5px]"
                      >
                        <option value="current_window">当前窗口</option>
                        <option value="ephemeral_window">临时任务窗口 (Fork)</option>
                        <option value="delegate_agent">委派其他智能体</option>
                      </Select>
                      <Select
                        value={stepDraftAgent}
                        onChange={(e) => setStepDraftAgent(e.target.value)}
                        className="h-7 rounded-md border border-border bg-background px-2 text-[11.5px]"
                      >
                        {agents.map((a) => (
                          <option key={a.id} value={a.id}>
                            {cleanAgentName(a)} ({a.id})
                          </option>
                        ))}
                      </Select>
                      <label className="inline-flex items-center gap-1.5 text-[11px] text-muted-foreground">
                        <input
                          type="checkbox"
                          checked={stepDraftWorktree}
                          onChange={(e) => setStepDraftWorktree(e.target.checked)}
                          className="size-3.5 accent-foreground"
                        />
                        <span>隔离 Worktree 改代码</span>
                      </label>
                      <div className="ms-auto flex items-center gap-1.5">
                        <button
                          type="button"
                          onClick={() => setAddingStep(false)}
                          className="h-7 rounded-md border border-border px-2.5 text-[11px] text-muted-foreground hover:bg-muted"
                        >
                          取消
                        </button>
                        <button
                          type="button"
                          disabled={!stepDraftTitle.trim() || addStepMutation.isPending}
                          onClick={() => addStepMutation.mutate()}
                          className="h-7 rounded-md bg-foreground px-3 text-[11px] font-medium text-background disabled:opacity-50"
                        >
                          保存步骤
                        </button>
                      </div>
                    </div>
                  </div>
                ) : null}

                {detail.steps.length === 0 ? (
                  <div className="rounded-xl border border-dashed border-border px-4 py-6 text-center text-xs text-muted-foreground">
                    暂无拆解步骤，智能体执行时会自动规划，也可手动点击右上角「添加步骤」。
                  </div>
                ) : (
                  <div className="space-y-2">
                    {detail.steps.map((step) => {
                      const execMeta =
                        EXECUTOR_META[step.executor_kind] ?? EXECUTOR_META.current_window
                      const ExecIcon = execMeta.Icon
                      const agentLabel =
                        agentNameMap.get(step.target_agent_id) || step.target_agent_id
                      const canDispatch =
                        detail.task.approval_state !== 'pending' &&
                        matchesStepDispatchable(step.status)
                      return (
                        <div
                          key={step.id}
                          className="rounded-xl border border-border/80 bg-card p-3 text-xs"
                        >
                          <div className="flex flex-wrap items-start justify-between gap-2">
                            <div className="flex min-w-0 items-start gap-2">
                              <div className="mt-0.5">
                                <StepStatusIcon status={step.status} />
                              </div>
                              <div className="min-w-0 space-y-1">
                                <div className="flex flex-wrap items-center gap-1.5">
                                  <span className="font-mono text-[10.5px] text-muted-foreground">
                                    #{step.seq}
                                  </span>
                                  <span className="font-medium text-foreground">{step.title}</span>
                                  <span
                                    className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px] font-medium ${execMeta.cls}`}
                                  >
                                    <ExecIcon size={10} />
                                    <span>{execMeta.label}</span>
                                  </span>
                                  {agentLabel ? (
                                    <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                                      {agentLabel}
                                    </span>
                                  ) : null}
                                  {step.use_worktree ? (
                                    <span className="rounded bg-emerald-500/12 px-1.5 py-0.5 text-[10px] text-emerald-700 dark:text-emerald-300">
                                      隔离分支
                                    </span>
                                  ) : null}
                                </div>
                                {step.detail && step.detail !== step.title ? (
                                  <p className="whitespace-pre-wrap text-[11.5px] text-muted-foreground">
                                    {step.detail}
                                  </p>
                                ) : null}
                                {step.output_summary ? (
                                  <p className="rounded bg-muted/35 px-2 py-1 text-[11px] text-foreground/90">
                                    产出：{step.output_summary}
                                  </p>
                                ) : null}
                                {step.error_message ? (
                                  <p className="rounded bg-destructive/10 px-2 py-1 text-[11px] text-destructive">
                                    错误：{step.error_message}
                                  </p>
                                ) : null}
                              </div>
                            </div>

                            <div className="flex shrink-0 flex-wrap items-center gap-1">
                              {step.bound_session_id ? (
                                <button
                                  type="button"
                                  onClick={() => openStepSession(step, detail.task.owner_agent_id)}
                                  className="inline-flex h-6.5 items-center gap-1 rounded-md border border-border bg-background px-2 text-[10.5px] text-brand hover:bg-muted dark:text-brand-bright"
                                  title={`打开窗口 ${step.bound_session_id}`}
                                >
                                  <span>进入窗口</span>
                                  <ArrowUpRight size={10.5} />
                                </button>
                              ) : null}
                              {canDispatch ? (
                                <button
                                  type="button"
                                  disabled={dispatchStepMutation.isPending}
                                  onClick={() => dispatchStepMutation.mutate(step.id)}
                                  className="inline-flex h-6.5 items-center gap-1 rounded-md bg-foreground px-2 text-[10.5px] font-medium text-background hover:opacity-90 disabled:opacity-50"
                                >
                                  <Play size={10} />
                                  <span>{step.status === 'failed' ? '重试派发' : '派发执行'}</span>
                                </button>
                              ) : null}
                              {step.status !== 'done' && step.status !== 'skipped' ? (
                                <>
                                  <button
                                    type="button"
                                    onClick={() =>
                                      updateStepMutation.mutate({
                                        stepId: step.id,
                                        patch: { status: 'done' },
                                      })
                                    }
                                    className="inline-flex h-6.5 items-center rounded-md border border-border bg-background px-1.5 text-[10.5px] text-muted-foreground hover:bg-muted hover:text-foreground"
                                    title="手动标记完成"
                                  >
                                    <Check size={11} />
                                  </button>
                                  <button
                                    type="button"
                                    onClick={() =>
                                      updateStepMutation.mutate({
                                        stepId: step.id,
                                        patch: { status: 'skipped' },
                                      })
                                    }
                                    className="inline-flex h-6.5 items-center rounded-md border border-border bg-background px-1.5 text-[10.5px] text-muted-foreground hover:bg-muted hover:text-foreground"
                                    title="跳过此步骤"
                                  >
                                    <SkipForward size={11} />
                                  </button>
                                </>
                              ) : null}
                            </div>
                          </div>
                        </div>
                      )
                    })}
                  </div>
                )}
              </div>

              {/* Related Child Tasks */}
              <div className="space-y-2">
                <div className="flex items-center justify-between">
                  <h3 className="text-xs font-semibold text-foreground">
                    关联子任务（{detail.children.length}）
                  </h3>
                  <button
                    type="button"
                    onClick={() => setAddingChild((v) => !v)}
                    className="inline-flex h-6.5 items-center gap-1 rounded-md border border-border bg-card px-2 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
                  >
                    <Plus size={11.5} />
                    <span>派生子任务</span>
                  </button>
                </div>

                {addingChild ? (
                  <div className="space-y-2 rounded-xl border border-border bg-card p-3 text-xs">
                    <input
                      type="text"
                      value={childTitle}
                      onChange={(e) => setChildTitle(e.target.value)}
                      placeholder="子任务标题（如：修复支付回调验签异常）"
                      className="h-8 w-full rounded-lg border border-border bg-background px-2.5 text-xs outline-none"
                    />
                    <div className="flex flex-wrap items-center gap-2">
                      <Select
                        value={childKind}
                        onChange={(e) => setChildKind(e.target.value)}
                        className="h-7 rounded-md border border-border bg-background px-2 text-[11.5px]"
                      >
                        <option value="delivery">子交付</option>
                        <option value="bugfix">故障修复</option>
                        <option value="evolution">优化改进</option>
                      </Select>
                      <Select
                        value={childOwner}
                        onChange={(e) => setChildOwner(e.target.value)}
                        className="h-7 rounded-md border border-border bg-background px-2 text-[11.5px]"
                      >
                        {agents.map((a) => (
                          <option key={a.id} value={a.id}>
                            {cleanAgentName(a)} ({a.id})
                          </option>
                        ))}
                      </Select>
                      <label className="inline-flex items-center gap-1.5 text-[11px] text-muted-foreground">
                        <input
                          type="checkbox"
                          checked={childBlocksParent}
                          onChange={(e) => setChildBlocksParent(e.target.checked)}
                          className="size-3.5 accent-foreground"
                        />
                        <span>阻塞主任务</span>
                      </label>
                      <div className="ms-auto flex items-center gap-1.5">
                        <button
                          type="button"
                          onClick={() => setAddingChild(false)}
                          className="h-7 rounded-md border border-border px-2.5 text-[11px] text-muted-foreground"
                        >
                          取消
                        </button>
                        <button
                          type="button"
                          disabled={!childTitle.trim() || addChildMutation.isPending}
                          onClick={() => addChildMutation.mutate()}
                          className="h-7 rounded-md bg-foreground px-3 text-[11px] font-medium text-background disabled:opacity-50"
                        >
                          创建子任务
                        </button>
                      </div>
                    </div>
                  </div>
                ) : null}

                {detail.children.length > 0 ? (
                  <div className="space-y-1.5">
                    {detail.children.map((ch) => {
                      const cMeta = STATUS_META[ch.status] ?? STATUS_META.queued
                      return (
                        <button
                          key={ch.id}
                          type="button"
                          onClick={() => setSelectedTaskId(ch.id)}
                          className="flex w-full items-center justify-between gap-2 rounded-xl border border-border/75 bg-card px-3 py-2 text-left text-xs transition hover:bg-muted/40"
                        >
                          <div className="flex min-w-0 items-center gap-2">
                            <span className="font-mono text-[11px] text-muted-foreground">
                              {ch.code}
                            </span>
                            <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                              {KIND_LABELS[ch.kind] || ch.kind}
                            </span>
                            <span className="truncate font-medium text-foreground">{ch.title}</span>
                            {ch.blocks_parent ? (
                              <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[9.5px] text-amber-600 dark:text-amber-400">
                                阻塞父单
                              </span>
                            ) : null}
                          </div>
                          <span
                            className={`shrink-0 rounded-full border px-2 py-0.5 text-[10px] font-medium ${cMeta.cls}`}
                          >
                            {cMeta.label}
                          </span>
                        </button>
                      )
                    })}
                  </div>
                ) : null}
              </div>

              {/* Problem Summary & Retrospectives */}
              <div className="space-y-2">
                <div className="flex items-center justify-between">
                  <div className="flex items-center gap-1.5 text-xs font-semibold text-foreground">
                    <Lightbulb size={13.5} className="text-amber-500" />
                    <span>问题总结与复盘优化（{detail.retrospectives.length} · 可选）</span>
                  </div>
                  <button
                    type="button"
                    onClick={() => setAddingRetro((v) => !v)}
                    className="inline-flex h-6.5 items-center gap-1 rounded-md border border-border bg-card px-2 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
                  >
                    <Plus size={11.5} />
                    <span>记录复盘</span>
                  </button>
                </div>

                {addingRetro ? (
                  <div className="space-y-2 rounded-xl border border-border bg-card p-3 text-xs">
                    <div className="flex items-center gap-2">
                      <Select
                        value={retroKind}
                        onChange={(e) => setRetroKind(e.target.value)}
                        className="h-8 rounded-lg border border-border bg-background px-2 text-xs"
                      >
                        <option value="optimization">优化建议</option>
                        <option value="error">执行报错</option>
                        <option value="friction">摩擦卡点</option>
                        <option value="lesson">复盘经验</option>
                      </Select>
                      <input
                        type="text"
                        value={retroTitle}
                        onChange={(e) => setRetroTitle(e.target.value)}
                        placeholder="问题或优化要点标题"
                        className="h-8 flex-1 rounded-lg border border-border bg-background px-2.5 text-xs outline-none"
                      />
                    </div>
                    <textarea
                      value={retroDetail}
                      onChange={(e) => setRetroDetail(e.target.value)}
                      rows={2}
                      placeholder="详细上下文或改进思路（供后续自动优化参考）"
                      className="w-full rounded-lg border border-border bg-background px-2.5 py-1.5 text-xs outline-none"
                    />
                    <div className="flex justify-end gap-1.5">
                      <button
                        type="button"
                        onClick={() => setAddingRetro(false)}
                        className="h-7 rounded-md border border-border px-2.5 text-[11px] text-muted-foreground"
                      >
                        取消
                      </button>
                      <button
                        type="button"
                        disabled={!retroTitle.trim() || addRetroMutation.isPending}
                        onClick={() => addRetroMutation.mutate()}
                        className="h-7 rounded-md bg-foreground px-3 text-[11px] font-medium text-background disabled:opacity-50"
                      >
                        保存复盘
                      </button>
                    </div>
                  </div>
                ) : null}

                {detail.retrospectives.length > 0 ? (
                  <div className="space-y-1.5">
                    {detail.retrospectives.map((r) => {
                      const rm = RETRO_KIND_LABELS[r.kind] ?? RETRO_KIND_LABELS.optimization
                      return (
                        <div
                          key={r.id}
                          className="rounded-xl border border-border/70 bg-card p-3 text-xs"
                        >
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <div className="flex min-w-0 items-center gap-1.5">
                              <span
                                className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${rm.cls}`}
                              >
                                {rm.label}
                              </span>
                              <span className="font-medium text-foreground">{r.title}</span>
                              {r.auto_captured ? (
                                <span className="rounded bg-muted px-1 py-0.5 text-[9.5px] text-muted-foreground">
                                  自动捕获
                                </span>
                              ) : null}
                            </div>
                            {r.spawned_task_id ? (
                              <button
                                type="button"
                                onClick={() => setSelectedTaskId(r.spawned_task_id!)}
                                className="inline-flex items-center gap-1 text-[11px] text-brand hover:underline"
                              >
                                <span>查看已派生改进单</span>
                                <ArrowUpRight size={11} />
                              </button>
                            ) : (
                              <button
                                type="button"
                                disabled={spawnFromRetroMutation.isPending}
                                onClick={() => spawnFromRetroMutation.mutate(r.id)}
                                className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[10.5px] text-muted-foreground hover:bg-muted hover:text-foreground"
                              >
                                <Sparkles size={10} />
                                <span>转为改进子任务</span>
                              </button>
                            )}
                          </div>
                          {r.detail ? (
                            <p className="mt-1.5 whitespace-pre-wrap text-[11.5px] leading-relaxed text-muted-foreground">
                              {r.detail}
                            </p>
                          ) : null}
                        </div>
                      )
                    })}
                  </div>
                ) : null}
              </div>

              {/* Execution Trail / Handoff Timeline */}
              <div className="space-y-2 pb-6">
                <h3 className="text-xs font-semibold text-foreground">
                  任务流转与执行链路（{detail.events.length}）
                </h3>
                {detail.events.length === 0 ? (
                  <p className="text-xs text-muted-foreground">暂无流转记录。</p>
                ) : (
                  <div className="space-y-1.5 border-l border-border/80 pl-3.5">
                    {detail.events.map((ev) => (
                      <div key={ev.id} className="relative text-xs">
                        <span className="absolute -left-[18px] top-1.5 size-2 rounded-full bg-border-accent" />
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <span className="text-foreground/95">{ev.message}</span>
                          <span className="shrink-0 font-mono text-[10px] tabular-nums text-muted-foreground">
                            {ev.actor_label || ev.actor_id} · {fmtTime(ev.created_at)}
                          </span>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>
          )}
        </section>
      </div>

      {/* Create Task Dialog */}
      <Dialog open={createOpen} onOpenChange={setCreateOpen}>
        <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-xl">
          <DialogHeader>
            <DialogTitle className="text-base">新建任务卡</DialogTitle>
            <DialogDescription className="text-xs">
              定义目标并按需拆解执行步骤（可分别指定在当前窗口、临时任务窗口或委派其他智能体执行）。
            </DialogDescription>
          </DialogHeader>

          <div className="space-y-3 text-xs">
            <div className="space-y-1">
              <label className="text-[11px] font-medium text-muted-foreground">任务标题</label>
              <input
                type="text"
                value={newTitle}
                onChange={(e) => setNewTitle(e.target.value)}
                placeholder="例如：做一个手机商城"
                className="h-9 w-full rounded-lg border border-border bg-background px-3 text-xs outline-none focus:border-brand/50"
              />
            </div>

            <div className="space-y-1">
              <label className="text-[11px] font-medium text-muted-foreground">详细目标 / 背景</label>
              <textarea
                value={newGoal}
                onChange={(e) => setNewGoal(e.target.value)}
                rows={3}
                placeholder="补充交付要求、技术栈或验收标准…"
                className="w-full rounded-lg border border-border bg-background px-3 py-2 text-xs outline-none focus:border-brand/50"
              />
            </div>

            <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">类型</label>
                <Select
                  value={newKind}
                  onChange={(e) => setNewKind(e.target.value)}
                  className="h-8 w-full rounded-lg border border-border bg-background px-2 text-xs"
                >
                  <option value="delivery">业务交付</option>
                  <option value="bugfix">故障修复</option>
                  <option value="evolution">系统进化</option>
                  <option value="ops">运维巡检</option>
                </Select>
              </div>
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">优先级</label>
                <Select
                  value={newPriority}
                  onChange={(e) => setNewPriority(e.target.value)}
                  className="h-8 w-full rounded-lg border border-border bg-background px-2 text-xs"
                >
                  <option value="p0">P0 紧急</option>
                  <option value="p1">P1 高</option>
                  <option value="p2">P2 中</option>
                  <option value="p3">P3 低</option>
                </Select>
              </div>
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">风险级别</label>
                <Select
                  value={newRisk}
                  onChange={(e) => setNewRisk(e.target.value)}
                  className="h-8 w-full rounded-lg border border-border bg-background px-2 text-xs"
                >
                  <option value="low">低风险</option>
                  <option value="medium">中风险</option>
                  <option value="high">高风险</option>
                </Select>
              </div>
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">负责人</label>
                <Select
                  value={newOwner}
                  onChange={(e) => setNewOwner(e.target.value)}
                  className="h-8 w-full rounded-lg border border-border bg-background px-2 text-xs"
                >
                  {agents.map((a) => (
                    <option key={a.id} value={a.id}>
                      {cleanAgentName(a)}
                    </option>
                  ))}
                </Select>
              </div>
            </div>

            <div className="space-y-2 border-t border-border/60 pt-3">
              <div className="flex items-center justify-between">
                <span className="text-[11px] font-medium text-muted-foreground">
                  初始步骤（可选）
                </span>
                <button
                  type="button"
                  onClick={() =>
                    setNewSteps((prev) => [
                      ...prev,
                      {
                        title: '',
                        executor_kind: 'ephemeral_window',
                        target_agent_id: newOwner,
                        use_worktree: false,
                      },
                    ])
                  }
                  className="inline-flex items-center gap-1 text-[11px] text-brand hover:underline"
                >
                  <Plus size={11} />
                  <span>加一步</span>
                </button>
              </div>
              {newSteps.map((s, idx) => (
                <div
                  key={idx}
                  className="space-y-1.5 rounded-lg border border-border/70 bg-muted/20 p-2"
                >
                  <div className="flex items-center gap-1.5">
                    <span className="font-mono text-[10.5px] text-muted-foreground">
                      #{idx + 1}
                    </span>
                    <input
                      type="text"
                      value={s.title}
                      onChange={(e) =>
                        setNewSteps((prev) =>
                          prev.map((it, i) => (i === idx ? { ...it, title: e.target.value } : it)),
                        )
                      }
                      placeholder="步骤名称"
                      className="h-7 flex-1 rounded border border-border bg-background px-2 text-xs outline-none"
                    />
                    {newSteps.length > 1 ? (
                      <button
                        type="button"
                        onClick={() => setNewSteps((prev) => prev.filter((_, i) => i !== idx))}
                        className="text-muted-foreground hover:text-destructive"
                      >
                        <X size={13} />
                      </button>
                    ) : null}
                  </div>
                  <div className="flex flex-wrap items-center gap-2">
                    <Select
                      value={s.executor_kind}
                      onChange={(e) =>
                        setNewSteps((prev) =>
                          prev.map((it, i) =>
                            i === idx ? { ...it, executor_kind: e.target.value } : it,
                          ),
                        )
                      }
                      className="h-7 rounded border border-border bg-background px-2 text-[11px]"
                    >
                      <option value="current_window">当前窗口</option>
                      <option value="ephemeral_window">临时任务窗口</option>
                      <option value="delegate_agent">委派智能体</option>
                    </Select>
                    <Select
                      value={s.target_agent_id}
                      onChange={(e) =>
                        setNewSteps((prev) =>
                          prev.map((it, i) =>
                            i === idx ? { ...it, target_agent_id: e.target.value } : it,
                          ),
                        )
                      }
                      className="h-7 rounded border border-border bg-background px-2 text-[11px]"
                    >
                      {agents.map((a) => (
                        <option key={a.id} value={a.id}>
                          {cleanAgentName(a)}
                        </option>
                      ))}
                    </Select>
                    <label className="inline-flex items-center gap-1 text-[11px] text-muted-foreground">
                      <input
                        type="checkbox"
                        checked={s.use_worktree}
                        onChange={(e) =>
                          setNewSteps((prev) =>
                            prev.map((it, i) =>
                              i === idx ? { ...it, use_worktree: e.target.checked } : it,
                            ),
                          )
                        }
                        className="size-3.5 accent-foreground"
                      />
                      <span>隔离分支</span>
                    </label>
                  </div>
                </div>
              ))}
            </div>

            <div className="flex justify-end gap-2 pt-2">
              <button
                type="button"
                onClick={() => setCreateOpen(false)}
                className="h-8 rounded-lg border border-border px-3 text-xs text-muted-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="button"
                disabled={!newTitle.trim() || createMutation.isPending}
                onClick={() => createMutation.mutate()}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-foreground px-4 text-xs font-medium text-background disabled:opacity-50"
              >
                {createMutation.isPending ? <Loader2 size={12} className="animate-spin" /> : null}
                <span>创建任务卡</span>
              </button>
            </div>
          </div>
        </DialogContent>
      </Dialog>

      {/* Human Gate Modal: Review `main...dev` and Promote to `main` */}
      <Dialog open={devBranchModalOpen} onOpenChange={setDevBranchModalOpen}>
        <DialogContent className="flex max-h-[85vh] flex-col gap-0 overflow-hidden p-0 sm:max-w-3xl">
          <DialogHeader className="border-b border-border px-5 py-4">
            <DialogTitle className="flex items-center gap-2 text-base">
              <GitMerge size={16} className="text-emerald-600 dark:text-emerald-400" />
              <span>
                主人拍板 · 审阅 {devBranchStatus?.dev_branch || 'dev'} 并合入{' '}
                {devBranchStatus?.base_branch || 'main'}
              </span>
            </DialogTitle>
            <DialogDescription className="text-xs">
              下列提交已由{hubName}审查并合入本地开发分支完成本地闭环；此处仅合入本地 main，不执行 git push，对外发版仍由你拍板决定。
            </DialogDescription>
          </DialogHeader>

          <div className="min-h-0 flex-1 space-y-3 overflow-y-auto px-5 py-4 text-xs">
            {devBranchDiffQuery.isLoading ? (
              <div className="flex items-center justify-center gap-2 py-10 text-muted-foreground">
                <Loader2 size={14} className="animate-spin" />
                <span>正在计算开发分支聚合 Diff…</span>
              </div>
            ) : devBranchDiffQuery.isError ? (
              <div className="rounded-lg border border-destructive/35 bg-destructive/10 p-3 text-destructive">
                {devBranchDiffQuery.error instanceof Error
                  ? devBranchDiffQuery.error.message
                  : '加载开发分支 Diff 失败'}
              </div>
            ) : devBranchDiffQuery.data ? (
              <>
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between text-[11px] font-medium text-muted-foreground">
                    <span>待合入提交列表</span>
                    <span className="tabular-nums">
                      {devBranchDiffQuery.data.status.commits.length} 个提交 ·{' '}
                      {devBranchDiffQuery.data.files.length} 个文件（+
                      {devBranchDiffQuery.data.status.additions}/-
                      {devBranchDiffQuery.data.status.deletions}）
                    </span>
                  </div>
                  <div className="max-h-40 space-y-1 overflow-y-auto rounded-lg border border-border/70 bg-muted/20 p-2">
                    {devBranchDiffQuery.data.status.commits.map((c) => (
                      <div key={c.sha} className="flex items-center justify-between gap-2 text-[11px]">
                        <div className="flex min-w-0 items-center gap-2">
                          <span className="shrink-0 font-mono text-[10.5px] text-emerald-600 dark:text-emerald-400">
                            {c.short_sha}
                          </span>
                          <span className="truncate text-foreground">{c.subject}</span>
                        </div>
                        <span className="shrink-0 text-[10px] text-muted-foreground">
                          {fmtTime(c.date)}
                        </span>
                      </div>
                    ))}
                  </div>
                </div>

                <div className="space-y-2">
                  <div className="text-[11px] font-medium text-muted-foreground">
                    聚合文件 Diff（{devBranchDiffQuery.data.status.base_branch}...
                    {devBranchDiffQuery.data.status.dev_branch}）
                  </div>
                  {devBranchDiffQuery.data.files.map((f) => (
                    <details
                      key={f.path}
                      open={devBranchDiffQuery.data!.files.length <= 5}
                      className="rounded-lg border border-border/75 bg-card"
                    >
                      <summary className="flex cursor-pointer items-center justify-between gap-2 px-3 py-1.5 text-[11.5px] font-medium">
                        <span className="truncate font-mono text-foreground">{f.path}</span>
                        <span className="shrink-0 font-mono text-[10.5px]">
                          <span className="text-emerald-600 dark:text-emerald-400">
                            +{f.additions}
                          </span>{' '}
                          <span className="text-destructive">-{f.deletions}</span>
                        </span>
                      </summary>
                      <div className="max-h-64 overflow-auto border-t border-border/60 bg-background/80 p-2 font-mono text-[10.5px] leading-relaxed">
                        {Array.isArray(f.hunks) ? (
                          f.hunks.map((h, hi) => (
                            <div key={hi} className="mb-2 last:mb-0">
                              <div className="text-sky-600 dark:text-sky-400">{h.header}</div>
                              {h.lines.map((ln, li) => (
                                <div
                                  key={li}
                                  className={
                                    ln.kind === 'add'
                                      ? 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300'
                                      : ln.kind === 'delete'
                                        ? 'bg-destructive/12 text-destructive'
                                        : 'text-foreground/80'
                                  }
                                >
                                  {ln.kind === 'add' ? '+' : ln.kind === 'delete' ? '-' : ' '}
                                  {ln.text}
                                </div>
                              ))}
                            </div>
                          ))
                        ) : typeof f.hunks === 'string' && f.hunks ? (
                          <pre>{f.hunks}</pre>
                        ) : f.is_binary ? (
                          <span className="text-muted-foreground">二进制文件变更</span>
                        ) : null}
                      </div>
                    </details>
                  ))}
                </div>
              </>
            ) : null}
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border bg-muted/20 px-5 py-3 text-xs">
            <span className="text-[11px] text-muted-foreground">
              仅合入本地 {devBranchStatus?.base_branch || 'main'}，不触发 git push 或全网发布
            </span>
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={() => setDevBranchModalOpen(false)}
                className="h-8 rounded-lg border border-border bg-background px-3 text-xs text-muted-foreground hover:bg-muted"
              >
                暂不合入
              </button>
              <button
                type="button"
                disabled={mergeDevToMainMutation.isPending}
                onClick={() => mergeDevToMainMutation.mutate(true)}
                className="inline-flex h-8 items-center gap-1 rounded-lg border border-border bg-background px-3 text-xs text-foreground hover:bg-muted disabled:opacity-50"
              >
                <span>Squash 合入暂存区</span>
              </button>
              <button
                type="button"
                disabled={mergeDevToMainMutation.isPending}
                onClick={() => mergeDevToMainMutation.mutate(false)}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-emerald-600 px-3.5 text-xs font-medium text-white transition hover:bg-emerald-700 disabled:opacity-50"
              >
                {mergeDevToMainMutation.isPending ? (
                  <Loader2 size={12} className="animate-spin" />
                ) : (
                  <GitMerge size={12} />
                )}
                <span>确认拍板 · 合入 main</span>
              </button>
            </div>
          </div>
        </DialogContent>
      </Dialog>
    </main>
  )
}

function matchesStepDispatchable(status: string): boolean {
  return status === 'pending' || status === 'failed' || status === 'blocked'
}
