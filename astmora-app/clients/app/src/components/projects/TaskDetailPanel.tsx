import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  Archive,
  ArrowUpRight,
  Bot,
  CheckCircle2,
  ChevronLeft,
  ChevronRight,
  Circle,
  CircleDot,
  History,
  Image as ImageIcon,
  Link2,
  MessageSquare,
  PanelRight,
  Paperclip,
  Plus,
  RotateCcw,
  Send,
  Tag,
  Trash2,
  X,
} from 'lucide-react'
import { useEffect, useState } from 'react'

import { fetchIssueRuntime, listAgents } from '@/api'
import { ViewerHost } from '@/components/files/viewers/ViewerHost'
import { kindText, statusText } from '@/lib/work-issues'
import {
  addTaskAttachmentApi,
  addTaskCommentApi,
  addTaskLinkApi,
  convertProjectTaskApi,
  createProjectTaskApi,
  deleteTaskAttachmentApi,
  deleteTaskCommentApi,
  deleteTaskLinkApi,
  deleteProjectTaskApi,
  dispatchProjectTaskApi,
  getTaskDetailApi,
  PRIORITY_OPTIONS,
  resolveStatusOptions,
  restoreTaskDescVersionApi,
  TAG_COLORS,
  tagStyle,
  updateProjectApi,
  updateProjectTaskApi,
  updateTaskAttachmentApi,
  type LinkType,
  type ProjectListRecord,
  type ProjectRecord,
  type ProjectTaskRecord,
  type TaskPriority,
} from '@/lib/project-api'

export function TaskDetailPanel({
  project,
  lists,
  allTasks,
  taskId,
  orderedTaskIds,
  onSelectTask,
  onClose,
  onChanged,
}: {
  project: ProjectRecord
  lists: ProjectListRecord[]
  allTasks: ProjectTaskRecord[]
  taskId: string
  orderedTaskIds: string[]
  onSelectTask: (tid: string) => void
  onClose: () => void
  onChanged: () => void
}) {
  const qc = useQueryClient()
  const navigate = useNavigate()
  const [openStyle, setOpenStyle] = useState<'dialog' | 'drawer'>(project.meta.card_open_type)
  const [titleDraft, setTitleDraft] = useState('')
  const [descEditing, setDescEditing] = useState(false)
  const [descDraft, setDescDraft] = useState('')
  const [showVersions, setShowVersions] = useState(false)
  const [newSubTitle, setNewSubTitle] = useState('')
  const [commentDraft, setCommentDraft] = useState('')
  const [rightTab, setRightTab] = useState<'comments' | 'activities'>('comments')
  const [attPathDraft, setAttPathDraft] = useState('')
  const [previewAttPath, setPreviewAttPath] = useState<string | null>(null)
  const [newTagOpen, setNewTagOpen] = useState(false)
  const [newTagName, setNewTagName] = useState('')
  const [newTagColor, setNewTagColor] = useState('blue')
  const [linkTargetId, setLinkTargetId] = useState('')
  const [linkType, setLinkType] = useState<LinkType>('FS')
  const [dispatchAgentId, setDispatchAgentId] = useState('')
  const [dispatchWorktree, setDispatchWorktree] = useState(false)
  const [dispatchBusy, setDispatchBusy] = useState(false)
  const [dispatchToast, setDispatchToast] = useState('')

  const detailQuery = useQuery({
    queryKey: ['project-task-detail', taskId],
    queryFn: () => getTaskDetailApi(taskId),
    staleTime: 5_000,
  })
  const taskRuntimeQuery = useQuery({
    queryKey: ['project-task-runtime', taskId],
    queryFn: () => fetchIssueRuntime(taskId),
    staleTime: 8_000,
    refetchInterval: 10_000,
    retry: false,
  })
  const agentsQuery = useQuery({ queryKey: ['agents'], queryFn: listAgents, staleTime: 30_000 })

  const detail = detailQuery.data
  const task = detail?.task

  useEffect(() => {
    if (task) {
      setTitleDraft(task.title)
      setDescDraft(task.description)
      setDescEditing(false)
      setDispatchAgentId(task.linked_agent_id || project.owner_agent_id || '')
    }
  }, [task?.id, task?.title, task?.description, task?.linked_agent_id, project.owner_agent_id])

  const invalidate = () => {
    void qc.invalidateQueries({ queryKey: ['project-task-detail', taskId] })
    onChanged()
  }

  const idxInOrder = orderedTaskIds.indexOf(taskId)
  const prevId = idxInOrder > 0 ? orderedTaskIds[idxInOrder - 1] : null
  const nextId =
    idxInOrder >= 0 && idxInOrder < orderedTaskIds.length - 1
      ? orderedTaskIds[idxInOrder + 1]
      : null

  const agents = agentsQuery.data ?? []
  const ownerChoices = ['你', ...agents.map((a) => a.name)]
  const statusOptions = resolveStatusOptions(project.meta)
  const enabledFields = project.meta.custom_fields.filter((f) => f.enabled)

  const handleDispatchToAgent = async (forceNewWindow = false) => {
    const agId = dispatchAgentId || project.owner_agent_id || agents[0]?.id || ''
    if (!agId || !task || dispatchBusy) return
    setDispatchBusy(true)
    setDispatchToast('')
    try {
      const res = await dispatchProjectTaskApi(project.id, task.id, {
        agent_id: agId,
        worktree: dispatchWorktree,
        force_new_window: forceNewWindow,
        auto_start: true,
      })
      invalidate()
      setDispatchToast(
        res.reused_session
          ? `已进入「${res.agent_name}」的绑定执行窗口…`
          : `已为「${res.agent_name}」开辟独立并行窗口并派发任务…`,
      )
      window.setTimeout(() => {
        void navigate({ to: '/', search: { agent: res.agent_id, window: res.session_id } })
      }, 220)
    } catch (e) {
      setDispatchToast(e instanceof Error ? `派发失败：${e.message}` : '派发失败')
    } finally {
      setDispatchBusy(false)
    }
  }

  const shellClass =
    openStyle === 'drawer'
      ? 'fixed inset-y-0 right-0 z-50 flex w-full max-w-2xl flex-col border-s border-border-accent bg-popover shadow-2xl'
      : 'fixed inset-4 z-50 mx-auto my-auto flex max-h-[90vh] w-full max-w-4xl flex-col rounded-2xl border border-border-accent bg-popover shadow-2xl'

  return (
    <div className="fixed inset-0 z-50 bg-black/55" onClick={onClose}>
      <div className={shellClass} onClick={(e) => e.stopPropagation()}>
        {/* Header Bar */}
        <div className="flex h-11 shrink-0 items-center gap-2 border-b border-border px-4 text-xs">
          <div className="flex items-center gap-1">
            <button
              type="button"
              disabled={!prevId}
              onClick={() => prevId && onSelectTask(prevId)}
              title="上一项"
              className="inline-flex size-7 items-center justify-center rounded border border-border text-muted-foreground hover:bg-accent disabled:opacity-35"
            >
              <ChevronLeft size={14} />
            </button>
            <button
              type="button"
              disabled={!nextId}
              onClick={() => nextId && onSelectTask(nextId)}
              title="下一项"
              className="inline-flex size-7 items-center justify-center rounded border border-border text-muted-foreground hover:bg-accent disabled:opacity-35"
            >
              <ChevronRight size={14} />
            </button>
          </div>
          {task && (
            <div className="flex items-center gap-1.5">
              {task.seq > 0 && (
                <span className="inline-flex items-center gap-1 rounded bg-primary/15 px-1.5 py-0.5 font-mono text-[11px] font-medium text-primary">
                  {taskRuntimeQuery.data?.sessions?.some((s) => s.active) && (
                    <span className="size-1.5 animate-pulse rounded-full bg-status-running" />
                  )}
                  #{task.seq}
                </span>
              )}
              <select
                value={task.list_id}
                onChange={async (e) => {
                  await updateProjectTaskApi(task.id, { list_id: e.target.value })
                  invalidate()
                }}
                className="h-7 rounded border border-border bg-background px-2 text-xs outline-none"
              >
                {lists.map((l) => (
                  <option key={l.id} value={l.id}>
                    {l.name}
                  </option>
                ))}
              </select>
            </div>
          )}
          <div className="ms-auto flex items-center gap-1.5">
            {task && (
              <>
                <button
                  type="button"
                  title={task.status === 'archived' ? '取消归档' : '归档任务'}
                  onClick={async () => {
                    await updateProjectTaskApi(task.id, {
                      status: task.status === 'archived' ? 'active' : 'archived',
                    })
                    invalidate()
                  }}
                  className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 text-muted-foreground hover:bg-accent hover:text-foreground"
                >
                  <Archive size={12.5} />
                  <span>{task.status === 'archived' ? '还原' : '归档'}</span>
                </button>
                <button
                  type="button"
                  title="移入回收站"
                  onClick={async () => {
                    await deleteProjectTaskApi(task.id, task.status === 'recycle')
                    onChanged()
                    onClose()
                  }}
                  className="inline-flex size-7 items-center justify-center rounded border border-border text-muted-foreground hover:bg-destructive/15 hover:text-destructive"
                >
                  <Trash2 size={13} />
                </button>
              </>
            )}
            <button
              type="button"
              title="切换弹窗 / 侧边栏视图"
              onClick={() => setOpenStyle((s) => (s === 'dialog' ? 'drawer' : 'dialog'))}
              className="inline-flex size-7 items-center justify-center rounded border border-border text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <PanelRight size={13.5} />
            </button>
            <button
              type="button"
              onClick={onClose}
              className="inline-flex size-7 items-center justify-center rounded border border-border text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <X size={14} />
            </button>
          </div>
        </div>

        {detailQuery.isLoading || !task ? (
          <p className="p-6 text-sm text-muted-foreground">正在加载任务详情…</p>
        ) : (
          <div className="min-h-0 flex-1 overflow-y-auto p-5 text-xs">
            <div className="space-y-5">
              {/* Title & completion */}
              <div className="flex items-start gap-2.5">
                <button
                  type="button"
                  onClick={async () => {
                    await updateProjectTaskApi(task.id, { completed: !task.completed })
                    invalidate()
                  }}
                  className="mt-1 shrink-0 text-muted-foreground hover:text-primary"
                >
                  {task.completed ? (
                    <CheckCircle2 size={20} className="text-emerald-400" />
                  ) : (
                    <Circle size={20} />
                  )}
                </button>
                <input
                  value={titleDraft}
                  onChange={(e) => setTitleDraft(e.target.value)}
                  onBlur={async () => {
                    const clean = titleDraft.trim()
                    if (clean && clean !== task.title) {
                      await updateProjectTaskApi(task.id, { title: clean })
                      invalidate()
                    }
                  }}
                  className={`w-full rounded bg-transparent px-1 py-0.5 text-base font-semibold outline-none focus:bg-background focus:ring-1 focus:ring-primary ${
                    task.completed ? 'line-through text-muted-foreground' : 'text-foreground'
                  }`}
                />
              </div>

              {/* Meta grid */}
              <div className="grid grid-cols-1 gap-3 rounded-xl border border-border bg-card/55 p-3.5 sm:grid-cols-2 lg:grid-cols-3">
                {statusOptions.length > 0 && (
                  <label className="space-y-1">
                    <span className="text-[11px] text-muted-foreground">完成状态</span>
                    <select
                      value={task.finish_status}
                      onChange={async (e) => {
                        await updateProjectTaskApi(task.id, { finish_status: e.target.value })
                        invalidate()
                      }}
                      className="h-8 w-full rounded-md border border-border bg-background px-2 outline-none"
                    >
                      {statusOptions.map((s) => (
                        <option key={s.id} value={s.id}>
                          {s.name}
                        </option>
                      ))}
                    </select>
                  </label>
                )}

                {project.meta.enable_level && (
                  <label className="space-y-1">
                    <span className="text-[11px] text-muted-foreground">优先级</span>
                    <select
                      value={task.priority}
                      onChange={async (e) => {
                        await updateProjectTaskApi(task.id, {
                          priority: e.target.value as TaskPriority,
                        })
                        invalidate()
                      }}
                      className="h-8 w-full rounded-md border border-border bg-background px-2 outline-none"
                    >
                      {PRIORITY_OPTIONS.map((p) => (
                        <option key={p.id} value={p.id}>
                          {p.label}
                        </option>
                      ))}
                    </select>
                  </label>
                )}

                <label className="space-y-1">
                  <span className="text-[11px] text-muted-foreground">负责人</span>
                  <select
                    value={task.owner}
                    onChange={async (e) => {
                      await updateProjectTaskApi(task.id, { owner: e.target.value })
                      invalidate()
                    }}
                    className="h-8 w-full rounded-md border border-border bg-background px-2 outline-none"
                  >
                    <option value="">待认领</option>
                    {ownerChoices.map((o) => (
                      <option key={o} value={o}>
                        {o}
                      </option>
                    ))}
                  </select>
                </label>

                <label className="space-y-1">
                  <span className="text-[11px] text-muted-foreground">开始时间</span>
                  <input
                    type="date"
                    value={task.start_date}
                    onChange={async (e) => {
                      await updateProjectTaskApi(task.id, { start_date: e.target.value })
                      invalidate()
                    }}
                    className="h-8 w-full rounded-md border border-border bg-background px-2 font-mono outline-none"
                  />
                </label>

                <label className="space-y-1">
                  <span className="text-[11px] text-muted-foreground">截止时间</span>
                  <input
                    type="date"
                    value={task.due_date}
                    onChange={async (e) => {
                      await updateProjectTaskApi(task.id, { due_date: e.target.value })
                      invalidate()
                    }}
                    className="h-8 w-full rounded-md border border-border bg-background px-2 font-mono outline-none"
                  />
                </label>

                <label className="space-y-1">
                  <span className="text-[11px] text-muted-foreground">
                    进度 ({task.progress}%)
                  </span>
                  <input
                    type="range"
                    min={0}
                    max={100}
                    value={task.progress}
                    onChange={async (e) => {
                      await updateProjectTaskApi(task.id, { progress: Number(e.target.value) })
                      invalidate()
                    }}
                    className="mt-2 w-full accent-primary"
                  />
                </label>

                <label className="space-y-1">
                  <span className="text-[11px] text-muted-foreground">预估 / 实际工时 (h)</span>
                  <div className="flex gap-1.5">
                    <input
                      type="number"
                      min={0}
                      step={0.5}
                      defaultValue={task.plan_hours}
                      onBlur={async (e) => {
                        await updateProjectTaskApi(task.id, { plan_hours: Number(e.target.value) || 0 })
                        invalidate()
                      }}
                      className="h-8 w-1/2 rounded-md border border-border bg-background px-2 outline-none"
                      title="预估工时"
                    />
                    <input
                      type="number"
                      min={0}
                      step={0.5}
                      defaultValue={task.actual_hours}
                      onBlur={async (e) => {
                        await updateProjectTaskApi(task.id, {
                          actual_hours: Number(e.target.value) || 0,
                        })
                        invalidate()
                      }}
                      className="h-8 w-1/2 rounded-md border border-border bg-background px-2 outline-none"
                      title="实际工时"
                    />
                  </div>
                </label>
              </div>

              {/* Astmora Agent Dispatch + Issue Linker */}
              <div className="grid grid-cols-1 gap-3 rounded-xl border border-violet-500/25 bg-violet-500/[0.04] p-3 sm:grid-cols-2">
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between gap-1.5">
                    <div className="flex items-center gap-1.5 font-medium text-foreground">
                      <Bot size={13.5} className="text-violet-400" />
                      <span>负责人并行窗口执行</span>
                    </div>
                    <label className="inline-flex cursor-pointer items-center gap-1 text-[10.5px] text-muted-foreground">
                      <input
                        type="checkbox"
                        checked={dispatchWorktree}
                        onChange={(e) => setDispatchWorktree(e.target.checked)}
                      />
                      <span>Worktree 隔离</span>
                    </label>
                  </div>
                  <div className="flex gap-1.5">
                    <select
                      value={dispatchAgentId}
                      onChange={(e) => setDispatchAgentId(e.target.value)}
                      className="h-7 min-w-0 flex-1 rounded border border-border bg-background px-2 outline-none"
                    >
                      <option value="">选择执行智能体…</option>
                      {agents.map((ag) => (
                        <option key={ag.id} value={ag.id}>
                          {ag.name}
                          {ag.id === project.owner_agent_id ? ' ★项目负责人' : ''}
                        </option>
                      ))}
                    </select>
                    {task.linked_session_id && task.linked_agent_id === (dispatchAgentId || project.owner_agent_id) ? (
                      <>
                        <button
                          type="button"
                          onClick={() =>
                            void navigate({
                              to: '/',
                              search: { agent: task.linked_agent_id, window: task.linked_session_id },
                            })
                          }
                          className="inline-flex h-7 shrink-0 items-center gap-1 rounded bg-primary px-2.5 text-primary-foreground hover:bg-primary/90"
                        >
                          <ArrowUpRight size={11.5} />
                          <span>进入窗口</span>
                        </button>
                        <button
                          type="button"
                          disabled={dispatchBusy}
                          title="新开一个并行窗口重新执行此任务"
                          onClick={() => void handleDispatchToAgent(true)}
                          className="inline-flex h-7 shrink-0 items-center gap-1 rounded border border-border px-2 text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-45"
                        >
                          <Plus size={11.5} />
                          <span>新窗口</span>
                        </button>
                      </>
                    ) : (
                      <button
                        type="button"
                        disabled={dispatchBusy || (!dispatchAgentId && !project.owner_agent_id && agents.length === 0)}
                        onClick={() => void handleDispatchToAgent(false)}
                        className="inline-flex h-7 shrink-0 items-center gap-1 rounded bg-primary px-2.5 text-primary-foreground hover:bg-primary/90 disabled:opacity-45"
                      >
                        <Send size={11.5} />
                        <span>{dispatchBusy ? '派发中…' : '开独立窗口执行'}</span>
                      </button>
                    )}
                  </div>
                  {dispatchToast && (
                    <p className="text-[11px] text-emerald-400">{dispatchToast}</p>
                  )}
                </div>

                <div className="space-y-2">
                  <div className="flex items-center gap-1.5 font-medium text-foreground">
                    <CircleDot size={13.5} className="text-emerald-400" />
                    <span>工作流与自治流转</span>
                    {taskRuntimeQuery.data?.lane && (
                      <span className="ms-auto rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                        泳道: {taskRuntimeQuery.data.lane}
                      </span>
                    )}
                  </div>
                  <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-3">
                    <select
                      value={task.kind || 'task'}
                      onChange={async (e) => {
                        await updateProjectTaskApi(task.id, { kind: e.target.value })
                        invalidate()
                      }}
                      title="任务种类"
                      className="h-7 rounded border border-border bg-background px-2 outline-none"
                    >
                      <option value="task">普通任务</option>
                      <option value="requirement">需求</option>
                      <option value="feature">功能 (feature)</option>
                      <option value="problem">问题 (problem)</option>
                      <option value="bug">缺陷 (bug)</option>
                      <option value="optimization">优化</option>
                      <option value="chore">其他</option>
                    </select>
                    <select
                      value={task.workflow_status || 'open'}
                      onChange={async (e) => {
                        const next = e.target.value
                        const cur = task.workflow_status || 'open'
                        // #72 裁决（用户拍板·2026-12-09）：人工路径一律豁免——
                        // Web 面板状态变更显式带 allow_demote=true 放行（人工在
                        // UI 的实时操作视为「已完成实时复核」）；闸门只拦智能体
                        // 凭滞后队列快照的误降级。降级回退弹确认防误操作。
                        const fromActive = [
                          'handling',
                          'review',
                          'reviewing',
                        ].includes(cur)
                        const isDemotion = ['open', 'backlog', 'blocked'].includes(next)
                        const needsConfirm = fromActive && isDemotion && next !== cur
                        let confirmed = true
                        if (needsConfirm) {
                          confirmed = window.confirm(
                            `任务当前为「${statusText(cur)}」，改为「${statusText(next)}」属于降级回退。\n\n` +
                              '该操作通常意味着取消在途执行。确认要降级吗？\n' +
                              '（人工操作视为已实时复核，将以「已人工复核」提交）',
                          )
                        }
                        if (!confirmed) {
                          // 用户取消：select 恢复显示当前真实状态（受控值来自服务端缓存）
                          invalidate()
                          return
                        }
                        try {
                          await updateProjectTaskApi(task.id, {
                            workflow_status: next,
                            board_reopen: next === 'open' || next === 'handling',
                            // 人工路径一律豁免：恒带 allow_demote=true（闸门只拦智能体）。
                            allow_demote: true,
                          })
                          invalidate()
                        } catch (err) {
                          // 服务端闸门拒绝（如 handler 本人校验失败等）时给出可见反馈
                          window.alert(
                            err instanceof Error ? `状态修改失败：${err.message}` : '状态修改失败',
                          )
                          invalidate()
                        }
                      }}
                      title="流转状态"
                      className="h-7 rounded border border-border bg-background px-2 outline-none"
                    >
                      <option value="backlog">规划池 ({statusText('backlog')})</option>
                      <option value="open">待分派 ({statusText('open')})</option>
                      <option value="handling">执行中 ({statusText('handling')})</option>
                      <option value="reviewing">待验收 ({statusText('reviewing')})</option>
                      <option value="blocked">被挡住 ({statusText('blocked')})</option>
                      <option value="done">已收口 ({statusText('done')})</option>
                      <option value="duplicate">重复 ({statusText('duplicate')})</option>
                      <option value="dismissed">已放下 ({statusText('dismissed')})</option>
                    </select>
                    <select
                      value={task.handler}
                      onChange={async (e) => {
                        await updateProjectTaskApi(task.id, { handler: e.target.value })
                        invalidate()
                      }}
                      title="当前自治处理智能体"
                      className="h-7 rounded border border-border bg-background px-2 outline-none"
                    >
                      <option value="">未指派处理智能体</option>
                      {agents.map((a) => (
                        <option key={a.id} value={a.id}>
                          {a.name} ({kindText(task.kind || 'task')})
                        </option>
                      ))}
                    </select>
                  </div>
                  {taskRuntimeQuery.data && (taskRuntimeQuery.data.sessions.length > 0 || taskRuntimeQuery.data.traces.length > 0) && (
                    <div className="flex flex-wrap items-center gap-1.5 rounded border border-border/60 bg-background/60 px-2 py-1 text-[10.5px] text-muted-foreground">
                      <span>绑定会话 {taskRuntimeQuery.data.sessions.length}</span>
                      <span>·</span>
                      <span>最近 Trace {taskRuntimeQuery.data.traces.length}</span>
                      {taskRuntimeQuery.data.reject_count > 0 && (
                        <>
                          <span>·</span>
                          <span className="text-amber-400">打回 {taskRuntimeQuery.data.reject_count} 次</span>
                        </>
                      )}
                    </div>
                  )}
                </div>
              </div>

              {/* Tags */}
              <div className="space-y-2">
                <div className="flex items-center gap-2">
                  <Tag size={13} className="text-muted-foreground" />
                  <span className="font-medium text-foreground">标签</span>
                  <button
                    type="button"
                    onClick={() => setNewTagOpen((v) => !v)}
                    className="ms-auto inline-flex items-center gap-1 rounded border border-border px-2 py-0.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
                  >
                    <Plus size={11} />
                    <span>新建标签</span>
                  </button>
                </div>
                {newTagOpen && (
                  <form
                    onSubmit={async (e) => {
                      e.preventDefault()
                      if (!newTagName.trim()) return
                      const createdTag = {
                        id: `tag_${Date.now().toString(36)}`,
                        name: newTagName.trim(),
                        color: newTagColor,
                      }
                      await updateProjectApi(project.id, {
                        meta: { ...project.meta, tags: [...project.meta.tags, createdTag] },
                      })
                      await updateProjectTaskApi(task.id, {
                        tags: [...task.tags, createdTag.id],
                      })
                      setNewTagName('')
                      setNewTagOpen(false)
                      invalidate()
                    }}
                    className="flex items-center gap-1.5 rounded-lg border border-border bg-card p-2"
                  >
                    <input
                      autoFocus
                      value={newTagName}
                      onChange={(e) => setNewTagName(e.target.value)}
                      placeholder="新标签名"
                      className="h-7 flex-1 rounded border border-border bg-background px-2 outline-none"
                    />
                    <select
                      value={newTagColor}
                      onChange={(e) => setNewTagColor(e.target.value)}
                      className="h-7 rounded border border-border bg-background px-2 outline-none"
                    >
                      {Object.entries(TAG_COLORS).map(([k, v]) => (
                        <option key={k} value={k}>
                          {v.label}
                        </option>
                      ))}
                    </select>
                    <button type="submit" className="h-7 rounded bg-primary px-2.5 text-primary-foreground">
                      添加
                    </button>
                  </form>
                )}
                <div className="flex flex-wrap gap-1.5">
                  {project.meta.tags.map((tg) => {
                    const active = task.tags.includes(tg.id)
                    const st = tagStyle(tg.color)
                    return (
                      <button
                        key={tg.id}
                        type="button"
                        onClick={async () => {
                          const nextTags = active
                            ? task.tags.filter((x) => x !== tg.id)
                            : [...task.tags, tg.id]
                          await updateProjectTaskApi(task.id, { tags: nextTags })
                          invalidate()
                        }}
                        className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-[11px] transition-opacity ${
                          active
                            ? `${st.bg} ${st.text} ${st.border} font-medium`
                            : 'border-border bg-background/50 text-muted-foreground opacity-65 hover:opacity-100'
                        }`}
                      >
                        <span className={`size-1.5 rounded-full ${st.dot}`} />
                        <span>{tg.name}</span>
                      </button>
                    )
                  })}
                </div>
              </div>

              {/* Description + Version History */}
              <div className="space-y-2">
                <div className="flex items-center justify-between">
                  <span className="font-medium text-foreground">任务描述</span>
                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      onClick={() => setShowVersions((v) => !v)}
                      className="inline-flex items-center gap-1 rounded border border-border px-2 py-0.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
                    >
                      <History size={11.5} />
                      <span>历史版本 ({detail.desc_versions.length})</span>
                    </button>
                    {!descEditing && (
                      <button
                        type="button"
                        onClick={() => {
                          setDescDraft(task.description)
                          setDescEditing(true)
                        }}
                        className="rounded border border-border px-2 py-0.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
                      >
                        编辑
                      </button>
                    )}
                  </div>
                </div>
                {descEditing ? (
                  <div className="space-y-2">
                    <textarea
                      autoFocus
                      rows={5}
                      value={descDraft}
                      onChange={(e) => setDescDraft(e.target.value)}
                      className="w-full rounded-lg border border-primary bg-background p-3 font-mono text-xs leading-relaxed outline-none"
                    />
                    <div className="flex justify-end gap-2">
                      <button
                        type="button"
                        onClick={() => setDescEditing(false)}
                        className="h-7 rounded border border-border px-3 text-muted-foreground"
                      >
                        取消
                      </button>
                      <button
                        type="button"
                        onClick={async () => {
                          await updateProjectTaskApi(task.id, { description: descDraft })
                          setDescEditing(false)
                          invalidate()
                        }}
                        className="h-7 rounded bg-primary px-3 font-medium text-primary-foreground"
                      >
                        保存描述
                      </button>
                    </div>
                  </div>
                ) : (
                  <div
                    onDoubleClick={() => {
                      setDescDraft(task.description)
                      setDescEditing(true)
                    }}
                    className="min-h-16 whitespace-pre-wrap rounded-xl border border-border bg-card/45 p-3 leading-relaxed text-foreground/90"
                  >
                    {task.description ? (
                      task.description.replace(/<[^>]+>/g, '')
                    ) : (
                      <span className="text-muted-foreground">暂无描述，双击即可编辑详情…</span>
                    )}
                  </div>
                )}

                {showVersions && detail.desc_versions.length > 0 && (
                  <div className="space-y-1.5 rounded-xl border border-border bg-card/60 p-3">
                    {detail.desc_versions.map((ver) => (
                      <div
                        key={ver.id}
                        className="flex items-start justify-between gap-3 rounded-lg border border-border/60 bg-background/60 p-2"
                      >
                        <div className="min-w-0 flex-1">
                          <p className="text-[10.5px] text-muted-foreground">
                            {ver.author} · {new Date(ver.created_at).toLocaleString('zh-CN')}
                          </p>
                          <p className="mt-1 line-clamp-2 font-mono text-[11px] text-foreground/85">
                            {ver.content.replace(/<[^>]+>/g, '')}
                          </p>
                        </div>
                        <button
                          type="button"
                          onClick={async () => {
                            await restoreTaskDescVersionApi(task.id, ver.id)
                            invalidate()
                          }}
                          className="inline-flex shrink-0 items-center gap-1 rounded border border-border px-2 py-1 text-[11px] hover:bg-accent"
                        >
                          <RotateCcw size={11} />
                          <span>还原</span>
                        </button>
                      </div>
                    ))}
                  </div>
                )}
              </div>

              {/* Custom Fields */}
              {enabledFields.length > 0 && (
                <div className="space-y-2">
                  <span className="font-medium text-foreground">自定义字段</span>
                  <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                    {enabledFields.map((cf) => {
                      const val = task.custom_values?.[cf.id]
                      const saveCustom = async (nextVal: unknown) => {
                        await updateProjectTaskApi(task.id, {
                          custom_values: { ...task.custom_values, [cf.id]: nextVal },
                        })
                        invalidate()
                      }
                      return (
                        <div key={cf.id} className="space-y-1">
                          <span className="text-[11px] text-muted-foreground">{cf.name}</span>
                          {cf.field_type === 'select' ? (
                            <select
                              value={typeof val === 'string' ? val : ''}
                              onChange={(e) => void saveCustom(e.target.value)}
                              className="h-8 w-full rounded-md border border-border bg-background px-2 outline-none"
                            >
                              <option value="">未选择</option>
                              {cf.options.map((o) => (
                                <option key={o.id} value={o.id}>
                                  {o.label}
                                </option>
                              ))}
                            </select>
                          ) : cf.field_type === 'multi_select' ? (
                            <div className="flex flex-wrap gap-1 rounded-md border border-border bg-background p-1.5">
                              {cf.options.map((o) => {
                                const arr = Array.isArray(val) ? val.map(String) : []
                                const active = arr.includes(o.id)
                                return (
                                  <button
                                    key={o.id}
                                    type="button"
                                    onClick={() => {
                                      const next = active
                                        ? arr.filter((x) => x !== o.id)
                                        : [...arr, o.id]
                                      void saveCustom(next)
                                    }}
                                    className={`rounded px-2 py-0.5 text-[10.5px] ${
                                      active
                                        ? `${tagStyle(o.color).bg} ${tagStyle(o.color).text}`
                                        : 'bg-muted text-muted-foreground'
                                    }`}
                                  >
                                    {o.label}
                                  </button>
                                )
                              })}
                            </div>
                          ) : cf.field_type === 'user' ? (
                            <select
                              value={typeof val === 'string' ? val : ''}
                              onChange={(e) => void saveCustom(e.target.value)}
                              className="h-8 w-full rounded-md border border-border bg-background px-2 outline-none"
                            >
                              <option value="">未指定</option>
                              {ownerChoices.map((u) => (
                                <option key={u} value={u}>
                                  {u}
                                </option>
                              ))}
                            </select>
                          ) : (
                            <div className="flex items-center gap-1">
                              <input
                                type={cf.field_type === 'number' ? 'number' : cf.field_type === 'date' ? 'date' : 'text'}
                                defaultValue={val != null ? String(val) : ''}
                                onBlur={(e) => void saveCustom(e.target.value)}
                                className="h-8 min-w-0 flex-1 rounded-md border border-border bg-background px-2 outline-none"
                              />
                              {cf.suffix && (
                                <span className="shrink-0 text-muted-foreground">{cf.suffix}</span>
                              )}
                            </div>
                          )}
                        </div>
                      )
                    })}
                  </div>
                </div>
              )}

              {/* Subtasks (only for top-level tasks) */}
              {!task.parent_id && (
                <div className="space-y-2">
                  <div className="flex items-center justify-between">
                    <span className="font-medium text-foreground">
                      子任务 ({detail.subtasks.filter((s) => s.completed).length}/{detail.subtasks.length})
                    </span>
                  </div>
                  <div className="space-y-1.5">
                    {detail.subtasks.map((sub) => (
                      <div
                        key={sub.id}
                        className="flex items-center gap-2 rounded-lg border border-border/70 bg-card/45 px-3 py-1.5"
                      >
                        <button
                          type="button"
                          onClick={async () => {
                            await updateProjectTaskApi(sub.id, { completed: !sub.completed })
                            invalidate()
                          }}
                          className="text-muted-foreground hover:text-primary"
                        >
                          {sub.completed ? (
                            <CheckCircle2 size={14.5} className="text-emerald-400" />
                          ) : (
                            <Circle size={14.5} />
                          )}
                        </button>
                        <button
                          type="button"
                          onClick={() => onSelectTask(sub.id)}
                          className={`min-w-0 flex-1 truncate text-left hover:underline ${
                            sub.completed ? 'line-through text-muted-foreground' : 'text-foreground'
                          }`}
                        >
                          {sub.title}
                        </button>
                        <button
                          type="button"
                          title="转为独立任务"
                          onClick={async () => {
                            await convertProjectTaskApi(sub.id, null)
                            invalidate()
                          }}
                          className="rounded border border-border px-1.5 py-0.5 text-[10px] text-muted-foreground hover:bg-accent hover:text-foreground"
                        >
                          转为独立任务
                        </button>
                        <button
                          type="button"
                          onClick={async () => {
                            await deleteProjectTaskApi(sub.id, true)
                            invalidate()
                          }}
                          className="text-muted-foreground hover:text-destructive"
                        >
                          <Trash2 size={12} />
                        </button>
                      </div>
                    ))}
                    <form
                      onSubmit={async (e) => {
                        e.preventDefault()
                        if (!newSubTitle.trim()) return
                        await createProjectTaskApi(project.id, {
                          list_id: task.list_id,
                          parent_id: task.id,
                          title: newSubTitle.trim(),
                        })
                        setNewSubTitle('')
                        invalidate()
                      }}
                      className="flex items-center gap-2"
                    >
                      <input
                        value={newSubTitle}
                        onChange={(e) => setNewSubTitle(e.target.value)}
                        placeholder="添加子任务，回车创建…"
                        className="h-8 flex-1 rounded-md border border-border bg-background px-2.5 outline-none"
                      />
                      <button
                        type="submit"
                        disabled={!newSubTitle.trim()}
                        className="h-8 rounded-md border border-border px-3 hover:bg-accent disabled:opacity-45"
                      >
                        添加
                      </button>
                    </form>
                  </div>
                </div>
              )}

              {/* Dependency Links */}
              <div className="space-y-2">
                <div className="flex items-center gap-1.5 font-medium text-foreground">
                  <Link2 size={13} className="text-sky-400" />
                  <span>依赖关联 ({detail.links.length})</span>
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {detail.links.map((lnk) => {
                    const otherId =
                      lnk.source_task_id === task.id ? lnk.target_task_id : lnk.source_task_id
                    const otherTitle = allTasks.find((x) => x.id === otherId)?.title ?? otherId
                    return (
                      <span
                        key={lnk.id}
                        className="inline-flex items-center gap-1.5 rounded border border-border bg-card px-2 py-1"
                      >
                        <span className="font-mono text-[10.5px] text-sky-400">{lnk.link_type}</span>
                        <span>
                          {lnk.source_task_id === task.id ? '→' : '←'} {otherTitle}
                        </span>
                        <button
                          type="button"
                          onClick={async () => {
                            await deleteTaskLinkApi(lnk.id)
                            invalidate()
                          }}
                          className="text-muted-foreground hover:text-destructive"
                        >
                          <X size={11} />
                        </button>
                      </span>
                    )
                  })}
                </div>
                <div className="flex flex-wrap items-center gap-1.5">
                  <select
                    value={linkType}
                    onChange={(e) => setLinkType(e.target.value as LinkType)}
                    className="h-7 rounded border border-border bg-background px-2 outline-none"
                  >
                    <option value="FS">完成后置 (FS)</option>
                    <option value="SS">同时开始 (SS)</option>
                    <option value="FF">同时完成 (FF)</option>
                    <option value="SF">开始到完成 (SF)</option>
                  </select>
                  <select
                    value={linkTargetId}
                    onChange={(e) => setLinkTargetId(e.target.value)}
                    className="h-7 max-w-xs flex-1 rounded border border-border bg-background px-2 outline-none"
                  >
                    <option value="">选择关联任务…</option>
                    {allTasks
                      .filter((x) => x.id !== task.id && !x.parent_id)
                      .map((x) => (
                        <option key={x.id} value={x.id}>
                          {x.title}
                        </option>
                      ))}
                  </select>
                  <button
                    type="button"
                    disabled={!linkTargetId}
                    onClick={async () => {
                      if (!linkTargetId) return
                      await addTaskLinkApi(project.id, task.id, linkTargetId, linkType)
                      setLinkTargetId('')
                      invalidate()
                    }}
                    className="h-7 rounded border border-border px-2.5 hover:bg-accent disabled:opacity-45"
                  >
                    建立依赖
                  </button>
                </div>
              </div>

              {/* Attachments */}
              <div className="space-y-2">
                <div className="flex items-center gap-1.5 font-medium text-foreground">
                  <Paperclip size={13} className="text-amber-400" />
                  <span>工作区附件 ({detail.attachments.length})</span>
                </div>
                {detail.attachments.length > 0 && (
                  <div className="space-y-1.5">
                    {detail.attachments.map((att) => (
                      <div
                        key={att.id}
                        className="flex items-center gap-2 rounded-lg border border-border bg-card/45 px-3 py-1.5"
                      >
                        <button
                          type="button"
                          onClick={() => setPreviewAttPath(att.file_path)}
                          className="min-w-0 flex-1 truncate text-left font-mono text-[11px] text-foreground hover:underline"
                        >
                          {att.file_path}
                        </button>
                        <button
                          type="button"
                          onClick={async () => {
                            await updateTaskAttachmentApi(att.id, !att.is_cover)
                            invalidate()
                          }}
                          className={`inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[10.5px] ${
                            att.is_cover
                              ? 'border-primary bg-primary/15 text-primary'
                              : 'border-border text-muted-foreground hover:text-foreground'
                          }`}
                        >
                          <ImageIcon size={10.5} />
                          <span>{att.is_cover ? '当前封面' : '设为封面'}</span>
                        </button>
                        <button
                          type="button"
                          onClick={async () => {
                            await deleteTaskAttachmentApi(att.id)
                            invalidate()
                          }}
                          className="text-muted-foreground hover:text-destructive"
                        >
                          <Trash2 size={12} />
                        </button>
                      </div>
                    ))}
                  </div>
                )}
                <form
                  onSubmit={async (e) => {
                    e.preventDefault()
                    if (!attPathDraft.trim()) return
                    await addTaskAttachmentApi(task.id, { file_path: attPathDraft.trim() })
                    setAttPathDraft('')
                    invalidate()
                  }}
                  className="flex gap-1.5"
                >
                  <input
                    value={attPathDraft}
                    onChange={(e) => setAttPathDraft(e.target.value)}
                    placeholder={
                      project.workspace_dir
                        ? `输入工作区文件路径，例如 ${project.workspace_dir}/spec.md`
                        : '输入工作区相对文件路径，例如 docs/spec.md'
                    }
                    className="h-8 flex-1 rounded-md border border-border bg-background px-2.5 font-mono text-[11px] outline-none"
                  />
                  <button
                    type="submit"
                    disabled={!attPathDraft.trim()}
                    className="h-8 rounded-md border border-border px-3 hover:bg-accent disabled:opacity-45"
                  >
                    关联文件
                  </button>
                </form>
              </div>

              {/* Comments & Activity Tabs */}
              {project.meta.enable_comments && (
                <div className="space-y-3 border-t border-border pt-4">
                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      onClick={() => setRightTab('comments')}
                      className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 font-medium ${
                        rightTab === 'comments'
                          ? 'bg-accent text-foreground'
                          : 'text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      <MessageSquare size={12.5} />
                      <span>评论 ({detail.comments.length})</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => setRightTab('activities')}
                      className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 font-medium ${
                        rightTab === 'activities'
                          ? 'bg-accent text-foreground'
                          : 'text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      <History size={12.5} />
                      <span>操作与流转 ({detail.activities.length + (detail.events?.length ?? 0)})</span>
                    </button>
                  </div>

                  {rightTab === 'comments' ? (
                    <div className="space-y-2.5">
                      {detail.comments.map((c) => (
                        <div
                          key={c.id}
                          className="rounded-lg border border-border/60 bg-card/45 p-2.5"
                        >
                          <div className="flex items-center justify-between text-[10.5px] text-muted-foreground">
                            <span className="font-medium text-foreground">{c.author}</span>
                            <div className="flex items-center gap-2">
                              <span>{new Date(c.created_at).toLocaleString('zh-CN')}</span>
                              <button
                                type="button"
                                onClick={async () => {
                                  await deleteTaskCommentApi(c.id)
                                  invalidate()
                                }}
                                className="hover:text-destructive"
                              >
                                <Trash2 size={11} />
                              </button>
                            </div>
                          </div>
                          <p className="mt-1 whitespace-pre-wrap text-foreground/95">{c.content}</p>
                        </div>
                      ))}
                      <form
                        onSubmit={async (e) => {
                          e.preventDefault()
                          if (!commentDraft.trim()) return
                          await addTaskCommentApi(task.id, commentDraft.trim())
                          setCommentDraft('')
                          invalidate()
                        }}
                        className="flex gap-2"
                      >
                        <input
                          value={commentDraft}
                          onChange={(e) => setCommentDraft(e.target.value)}
                          placeholder="写一条进展评论或结论…"
                          className="h-8 flex-1 rounded-md border border-border bg-background px-3 outline-none"
                        />
                        <button
                          type="submit"
                          disabled={!commentDraft.trim()}
                          className="h-8 rounded-md bg-primary px-3 font-medium text-primary-foreground disabled:opacity-45"
                        >
                          发送
                        </button>
                      </form>
                    </div>
                  ) : (
                    <div className="space-y-1.5">
                      {(detail.events ?? []).map((ev) => (
                        <div key={`ev-${ev.id}`} className="flex items-center justify-between gap-2 text-[11px]">
                          <span>
                            <strong className="font-medium text-foreground">{ev.actor}</strong>{' '}
                            <span className="text-muted-foreground">
                              {ev.verb}
                              {ev.from_status || ev.to_status
                                ? ` (${ev.from_status || '—'} → ${ev.to_status || '—'})`
                                : ''}
                              {ev.note ? ` · ${ev.note}` : ''}
                            </span>
                          </span>
                          <span className="shrink-0 font-mono text-muted-foreground">
                            {new Date(ev.created_at).toLocaleString('zh-CN')}
                          </span>
                        </div>
                      ))}
                      {detail.activities.map((a) => (
                        <div key={a.id} className="flex items-center justify-between gap-2 text-[11px]">
                          <span>
                            <strong className="font-medium text-foreground">{a.actor}</strong>{' '}
                            <span className="text-muted-foreground">{a.summary}</span>
                          </span>
                          <span className="shrink-0 font-mono text-muted-foreground">
                            {new Date(a.created_at).toLocaleString('zh-CN')}
                          </span>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </div>
          </div>
        )}
      </div>

      {/* Inline Attachment Viewer Modal */}
      {previewAttPath && (
        <div
          className="fixed inset-6 z-60 flex flex-col overflow-hidden rounded-2xl border border-border-accent bg-popover shadow-2xl"
          onClick={(e) => e.stopPropagation()}
        >
          <div className="flex h-10 shrink-0 items-center justify-between border-b border-border px-4 text-xs">
            <span className="truncate font-mono text-foreground">{previewAttPath}</span>
            <button
              type="button"
              onClick={() => setPreviewAttPath(null)}
              className="rounded border border-border px-2 py-0.5 hover:bg-accent"
            >
              关闭预览
            </button>
          </div>
          <ViewerHost
            client=""
            path={previewAttPath}
            name={previewAttPath.split('/').pop() ?? previewAttPath}
            renderCodeOrMarkdown={({ text }) => (
              <pre className="h-full overflow-auto p-4 font-mono text-xs leading-relaxed">
                {text.content}
              </pre>
            )}
          />
        </div>
      )}
    </div>
  )
}
