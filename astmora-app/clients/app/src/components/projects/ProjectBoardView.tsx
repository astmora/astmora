import { useNavigate } from '@tanstack/react-router'
import {
  Archive,
  Bot,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Circle,
  Clock,
  GitBranch,
  GripVertical,
  MessageSquare,
  MoreHorizontal,
  Paperclip,
  Plus,
  Trash2,
} from 'lucide-react'
import { useState, type DragEvent } from 'react'

import type { IssueRuntimeSummary } from '@/api'
import {
  batchProjectTasksApi,
  createProjectListApi,
  createProjectTaskApi,
  deleteProjectListApi,
  localTodayIso,
  priorityInfo,
  reorderProjectListsApi,
  reorderProjectTasksApi,
  resolveStatusOptions,
  tagStyle,
  updateProjectListApi,
  updateProjectTaskApi,
  type ProjectListRecord,
  type ProjectRecord,
  type ProjectTaskRecord,
} from '@/lib/project-api'
import { kindText, statusText } from '@/lib/work-issues'
import { apiUrl } from '@/server-base'

const STAGE_LABEL: Record<string, string> = {
  backlog: '规划',
  open: '待分派',
  handling: '执行',
  reviewing: '验收',
  done: '收口',
}

export function ProjectBoardView({
  project,
  lists,
  tasks,
  runtimeMap,
  multiSelect,
  selectedIds,
  onToggleSelect,
  onClearSelect,
  onOpenTask,
  onDiscussTask,
  onChanged,
}: {
  project: ProjectRecord
  lists: ProjectListRecord[]
  tasks: ProjectTaskRecord[]
  runtimeMap?: Record<string, IssueRuntimeSummary>
  multiSelect: boolean
  selectedIds: ReadonlySet<string>
  onToggleSelect: (taskId: string) => void
  onClearSelect: () => void
  onOpenTask: (taskId: string) => void
  onDiscussTask?: (task: ProjectTaskRecord) => void
  onChanged: () => void
}) {
  const navigate = useNavigate()
  const [addingInList, setAddingInList] = useState<string | null>(null)
  const [newTaskTitle, setNewTaskTitle] = useState('')
  const [newListOpen, setNewListOpen] = useState(false)
  const [newListName, setNewListName] = useState('')
  const [listMenuId, setListMenuId] = useState<string | null>(null)
  const [renamingListId, setRenamingListId] = useState<string | null>(null)
  const [renameDraft, setRenameDraft] = useState('')
  const [dragTaskId, setDragTaskId] = useState<string | null>(null)
  const [dragListId, setDragListId] = useState<string | null>(null)
  const [dropListId, setDropListId] = useState<string | null>(null)

  const today = localTodayIso()
  const statusOptions = resolveStatusOptions(project.meta)
  const tagMap = new Map(project.meta.tags.map((t) => [t.id, t]))
  const showCardFields = project.meta.custom_fields.filter((f) => f.enabled && f.show_card)

  const topTasks = tasks.filter((t) => !t.parent_id)

  const handleQuickAddTask = async (listId: string, keepOpen: boolean) => {
    const title = newTaskTitle.trim()
    if (!title) return
    await createProjectTaskApi(project.id, {
      list_id: listId,
      title,
      owner: '你',
    })
    setNewTaskTitle('')
    if (!keepOpen) setAddingInList(null)
    onChanged()
  }

  const handleCreateList = async () => {
    const name = newListName.trim()
    if (!name) return
    await createProjectListApi(project.id, { name })
    setNewListName('')
    setNewListOpen(false)
    onChanged()
  }

  const handleDropOnList = async (targetListId: string, ev: DragEvent) => {
    ev.preventDefault()
    setDropListId(null)
    if (dragListId && dragListId !== targetListId) {
      const order = lists.map((l) => l.id).filter((id) => id !== dragListId)
      const targetIdx = order.indexOf(targetListId)
      if (targetIdx >= 0) order.splice(targetIdx, 0, dragListId)
      else order.push(dragListId)
      setDragListId(null)
      await reorderProjectListsApi(project.id, order)
      onChanged()
      return
    }
    if (dragTaskId) {
      const targetTasks = topTasks
        .filter((t) => t.list_id === targetListId && t.id !== dragTaskId)
        .map((t) => t.id)
      targetTasks.push(dragTaskId)
      const draggedId = dragTaskId
      setDragTaskId(null)
      await reorderTasksWithDemoteConfirm(draggedId, targetListId, targetTasks)
      onChanged()
    }
  }

  const handleDropOnCard = async (targetTask: ProjectTaskRecord, ev: DragEvent) => {
    ev.preventDefault()
    ev.stopPropagation()
    setDropListId(null)
    if (!dragTaskId || dragTaskId === targetTask.id) return
    const targetIds = topTasks
      .filter((t) => t.list_id === targetTask.list_id && t.id !== dragTaskId)
      .map((t) => t.id)
    const idx = targetIds.indexOf(targetTask.id)
    targetIds.splice(idx >= 0 ? idx : targetIds.length, 0, dragTaskId)
    const draggedId = dragTaskId
    const targetListId = targetTask.list_id
    setDragTaskId(null)
    await reorderTasksWithDemoteConfirm(draggedId, targetListId, targetIds)
    onChanged()
  }

  /**
   * #72 裁决（用户拍板·2026-12-09）：人工拖拽视为「已实时复核」，不受写侧活跃态
   * 降级复核闸门约束——前端拖拽请求显式带 allow_demote=true（闸门只拦智能体凭
   * 滞后队列快照的误降级，人工操作一律放行）。降级回退本身仍弹出确认，避免误拖
   * 取消在途执行；取消则保持原列。
   */
  const reorderTasksWithDemoteConfirm = async (
    draggedId: string,
    targetListId: string,
    orderedIds: string[],
  ) => {
    const dragged = topTasks.find((t) => t.id === draggedId)
    const targetStage = lists.find((l) => l.id === targetListId)?.workflow_stage
    const fromActive =
      dragged &&
      (dragged.workflow_status === 'handling' ||
        dragged.workflow_status === 'review' ||
        dragged.workflow_status === 'reviewing')
    const isDemotion =
      targetStage === 'open' || targetStage === 'backlog' || targetStage === 'blocked'
    if (fromActive && isDemotion) {
      const ok = window.confirm(
        `任务「${dragged?.title ?? ''}」当前为「${
          STAGE_LABEL[(dragged as ProjectTaskRecord).workflow_status] ??
          (dragged as ProjectTaskRecord).workflow_status
        }」，拖到「${STAGE_LABEL[targetStage as string] ?? targetStage}」列属于降级回退，` +
          '可能取消在途执行。\n\n确认要降级吗？（人工拖拽视为已实时复核，将以「已人工复核」提交）',
      )
      if (!ok) return
    }
    // 人工路径一律豁免：显式带 allow_demote=true，不依赖 handler 身份匹配
    await reorderProjectTasksApi(project.id, targetListId, orderedIds, {
      allowDemote: true,
    })
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      {multiSelect && selectedIds.size > 0 && (
        <div className="flex flex-wrap items-center gap-2 border-b border-border bg-primary/10 px-4 py-2 text-xs">
          <span className="font-medium">已选 {selectedIds.size} 条任务</span>
          <button
            type="button"
            onClick={async () => {
              await batchProjectTasksApi(project.id, {
                task_ids: Array.from(selectedIds),
                action: 'complete',
              })
              onClearSelect()
              onChanged()
            }}
            className="rounded border border-border bg-background px-2 py-0.5 hover:bg-accent"
          >
            批量完成
          </button>
          <select
            defaultValue=""
            onChange={async (e) => {
              const lid = e.target.value
              if (!lid) return
              const taskIds = Array.from(selectedIds)
              // #72 裁决（用户拍板）：人工批量移动视为已实时复核——确认后显式带
              // allow_demote=true 提交（闸门只拦智能体路径），取消则不移动。
              const targetStage = lists.find((l) => l.id === lid)?.workflow_stage
              const demoted = topTasks.filter(
                (t) =>
                  selectedIds.has(t.id) &&
                  (t.workflow_status === 'handling' ||
                    t.workflow_status === 'review' ||
                    t.workflow_status === 'reviewing'),
              )
              const isDemotion =
                targetStage === 'open' || targetStage === 'backlog' || targetStage === 'blocked'
              if (demoted.length > 0 && isDemotion) {
                const ok = window.confirm(
                  `选中任务里有 ${demoted.length} 条处于执行/验收中，移动到「${
                    lists.find((l) => l.id === lid)?.name ?? targetStage
                  }」列属于降级回退，可能取消在途执行。\n\n` +
                    '确认要降级吗？（人工操作视为已实时复核，将以「已人工复核」提交）',
                )
                if (!ok) {
                  e.target.value = ''
                  return
                }
              }
              await batchProjectTasksApi(project.id, {
                task_ids: taskIds,
                action: 'move',
                target_list_id: lid,
                allow_demote: true,
              })
              onClearSelect()
              onChanged()
            }}
            className="h-6 rounded border border-border bg-background px-1.5 text-xs outline-none"
          >
            <option value="">移动到列表…</option>
            {lists.map((l) => (
              <option key={l.id} value={l.id}>
                {l.name}
              </option>
            ))}
          </select>
          <button
            type="button"
            onClick={async () => {
              await batchProjectTasksApi(project.id, {
                task_ids: Array.from(selectedIds),
                action: 'archive',
              })
              onClearSelect()
              onChanged()
            }}
            className="rounded border border-border bg-background px-2 py-0.5 hover:bg-accent"
          >
            归档
          </button>
          <button
            type="button"
            onClick={async () => {
              await batchProjectTasksApi(project.id, {
                task_ids: Array.from(selectedIds),
                action: 'recycle',
              })
              onClearSelect()
              onChanged()
            }}
            className="rounded border border-destructive/40 bg-background px-2 py-0.5 text-destructive hover:bg-destructive/10"
          >
            移入回收站
          </button>
          <button
            type="button"
            onClick={onClearSelect}
            className="ms-auto text-muted-foreground hover:text-foreground"
          >
            取消选择
          </button>
        </div>
      )}

      {/* #72 裁决：人工拖拽视为已实时复核，不受写侧活跃态降级闸门约束（闸门只拦智能体）。 */}
      <div className="border-b border-border px-4 py-1 text-[11px] text-muted-foreground">
        人工拖拽视为已实时复核，不受写侧降级闸门约束；闸门只拦截智能体凭滞后快照的误降级。
      </div>

      <div className="flex min-h-0 flex-1 items-start gap-3.5 overflow-x-auto p-4">
        {lists.map((list) => {
          const listTasks = topTasks.filter((t) => t.list_id === list.id)
          const listDoneCount = listTasks.filter((t) => t.completed).length
          const isCollapsed = list.collapsed
          const colStyle = tagStyle(list.color)
          return (
            <div
              key={list.id}
              draggable
              onDragStart={(ev) => {
                setDragListId(list.id)
                ev.dataTransfer.effectAllowed = 'move'
              }}
              onDragEnd={() => {
                setDragListId(null)
                setDropListId(null)
              }}
              onDragOver={(ev) => {
                ev.preventDefault()
                setDropListId(list.id)
              }}
              onDrop={(ev) => void handleDropOnList(list.id, ev)}
              className={`relative flex max-h-full shrink-0 flex-col rounded-xl border transition-colors ${
                dropListId === list.id ? 'border-primary bg-primary/5' : 'border-border bg-card/75'
              } ${isCollapsed ? 'w-14 items-center py-2' : 'w-80'}`}
            >
              {isCollapsed ? (
                <button
                  type="button"
                  onClick={async () => {
                    await updateProjectListApi(list.id, { collapsed: false })
                    onChanged()
                  }}
                  className="flex flex-col items-center gap-2 px-2 py-2 text-xs text-muted-foreground hover:text-foreground"
                  title={`展开列表：${list.name}`}
                >
                  <ChevronRight size={14} />
                  <span className="writing-vertical text-xs font-medium">{list.name}</span>
                  <span className="rounded bg-muted px-1.5 py-0.5 text-[10px]">{listTasks.length}</span>
                </button>
              ) : (
                <>
                  {/* Column header */}
                  <div className="flex items-center gap-2 border-b border-border/60 px-3 py-2.5 text-xs">
                    <GripVertical size={13} className="shrink-0 cursor-grab text-muted-foreground/60" />
                    <span className={`size-2 shrink-0 rounded-full ${colStyle.dot}`} />
                    {renamingListId === list.id ? (
                      <form
                        onSubmit={async (e) => {
                          e.preventDefault()
                          if (renameDraft.trim()) {
                            await updateProjectListApi(list.id, { name: renameDraft.trim() })
                            onChanged()
                          }
                          setRenamingListId(null)
                        }}
                        className="flex-1"
                      >
                        <input
                          autoFocus
                          value={renameDraft}
                          onBlur={() => setRenamingListId(null)}
                          onChange={(e) => setRenameDraft(e.target.value)}
                          className="h-6 w-full rounded border border-primary bg-background px-1.5 text-xs outline-none"
                        />
                      </form>
                    ) : (
                      <span
                        onDoubleClick={() => {
                          setRenameDraft(list.name)
                          setRenamingListId(list.id)
                        }}
                        className="min-w-0 flex-1 truncate text-[13px] font-medium text-foreground"
                      >
                        {list.name}
                      </span>
                    )}
                    <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10.5px] tabular-nums text-muted-foreground">
                      {listDoneCount}/{listTasks.length}
                    </span>
                    {list.workflow_stage && STAGE_LABEL[list.workflow_stage] && (
                      <span className="hidden shrink-0 rounded border border-border/70 px-1 py-0.5 text-[9.5px] text-muted-foreground sm:inline">
                        {STAGE_LABEL[list.workflow_stage]}
                      </span>
                    )}
                    <button
                      type="button"
                      onClick={() => setListMenuId((cur) => (cur === list.id ? null : list.id))}
                      className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
                    >
                      <MoreHorizontal size={14} />
                    </button>
                  </div>

                  {listMenuId === list.id && (
                    <div className="absolute right-2 top-10 z-30 w-40 rounded-lg border border-border-accent bg-popover p-1 text-xs shadow-xl">
                      <button
                        type="button"
                        onClick={() => {
                          setListMenuId(null)
                          setRenameDraft(list.name)
                          setRenamingListId(list.id)
                        }}
                        className="flex w-full items-center gap-2 rounded px-2.5 py-1.5 text-left hover:bg-menu-hover"
                      >
                        重命名列表
                      </button>
                      <button
                        type="button"
                        onClick={async () => {
                          setListMenuId(null)
                          await updateProjectListApi(list.id, { collapsed: true })
                          onChanged()
                        }}
                        className="flex w-full items-center gap-2 rounded px-2.5 py-1.5 text-left hover:bg-menu-hover"
                      >
                        <ChevronDown size={12.5} />
                        <span>折叠列表</span>
                      </button>
                      <button
                        type="button"
                        onClick={async () => {
                          setListMenuId(null)
                          await updateProjectListApi(list.id, { status: 'archived' })
                          onChanged()
                        }}
                        className="flex w-full items-center gap-2 rounded px-2.5 py-1.5 text-left hover:bg-menu-hover"
                      >
                        <Archive size={12.5} />
                        <span>归档列表</span>
                      </button>
                      <button
                        type="button"
                        onClick={async () => {
                          setListMenuId(null)
                          await deleteProjectListApi(list.id, false)
                          onChanged()
                        }}
                        className="flex w-full items-center gap-2 rounded px-2.5 py-1.5 text-left text-destructive hover:bg-destructive/10"
                      >
                        <Trash2 size={12.5} />
                        <span>删除列表</span>
                      </button>
                    </div>
                  )}

                  {/* Task cards */}
                  <div className="min-h-0 flex-1 space-y-2 overflow-y-auto p-2.5">
                    {listTasks.map((t) => {
                      const isSel = selectedIds.has(t.id)
                      const prio = priorityInfo(t.priority)
                      const overdue = !t.completed && t.due_date && t.due_date < today
                      const dueToday = !t.completed && t.due_date === today
                      const stOption = statusOptions.find((s) => s.id === t.finish_status)
                      return (
                        <div
                          key={t.id}
                          draggable
                          onDragStart={(ev) => {
                            ev.stopPropagation()
                            setDragTaskId(t.id)
                          }}
                          onDragEnd={() => {
                            setDragTaskId(null)
                            setDropListId(null)
                          }}
                          onDragOver={(ev) => {
                            ev.preventDefault()
                            ev.stopPropagation()
                          }}
                          onDrop={(ev) => void handleDropOnCard(t, ev)}
                          onClick={() => {
                            if (multiSelect) onToggleSelect(t.id)
                            else onOpenTask(t.id)
                          }}
                          className={`group cursor-pointer space-y-2 rounded-xl border p-3 text-xs transition-all hover:border-border-accent ${
                            isSel
                              ? 'border-primary bg-primary/10'
                              : 'border-border/80 bg-background/85 hover:bg-background'
                          }`}
                        >
                          {t.cover_file && (
                            <img
                              src={apiUrl(
                                `/api/files/content?${new URLSearchParams({ path: t.cover_file }).toString()}`,
                              )}
                              alt={t.title}
                              loading="lazy"
                              className="h-28 w-full rounded-lg border border-border/50 object-cover"
                            />
                          )}

                          {/* Tag strip */}
                          {t.tags.length > 0 && (
                            <div className="flex flex-wrap gap-1">
                              {t.tags.map((tid) => {
                                const tg = tagMap.get(tid)
                                if (!tg) return null
                                const st = tagStyle(tg.color)
                                return (
                                  <span
                                    key={tid}
                                    className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px] ${st.bg} ${st.text}`}
                                  >
                                    <span className={`size-1.5 rounded-full ${st.dot}`} />
                                    {tg.name}
                                  </span>
                                )
                              })}
                            </div>
                          )}

                          <div className="flex items-start gap-2">
                            {multiSelect ? (
                              <span
                                className={`mt-0.5 inline-flex size-4 shrink-0 items-center justify-center rounded border ${
                                  isSel
                                    ? 'border-primary bg-primary text-primary-foreground'
                                    : 'border-border-accent'
                                }`}
                              >
                                {isSel && <Check size={11} />}
                              </span>
                            ) : (
                              <button
                                type="button"
                                onClick={async (ev) => {
                                  ev.stopPropagation()
                                  await updateProjectTaskApi(t.id, { completed: !t.completed })
                                  onChanged()
                                }}
                                className="mt-0.5 shrink-0 text-muted-foreground hover:text-primary"
                                aria-label="完成切换"
                              >
                                {t.completed ? (
                                  <CheckCircle2 size={15} className="text-emerald-400" />
                                ) : (
                                  <Circle size={15} />
                                )}
                              </button>
                            )}
                            <span
                              className={`flex-1 leading-snug text-[13px] ${
                                t.completed ? 'line-through text-muted-foreground' : 'font-medium text-foreground'
                              }`}
                            >
                              {t.title}
                            </span>
                          </div>

                          {/* Card meta chips */}
                          <div className="flex flex-wrap items-center gap-1.5 pt-0.5 text-[10.5px]">
                            {(() => {
                              const rt = t.seq > 0 ? runtimeMap?.[String(t.seq)] : undefined
                              return (
                                <>
                                  {t.seq > 0 && (
                                    <span className="inline-flex items-center gap-1 rounded bg-primary/12 px-1.5 py-0.5 font-mono text-primary">
                                      {rt?.active && (
                                        <span className="size-1.5 animate-pulse rounded-full bg-status-running" />
                                      )}
                                      #{t.seq}
                                    </span>
                                  )}
                                  {t.kind && t.kind !== 'task' && (
                                    <span className="rounded bg-muted px-1.5 py-0.5 text-muted-foreground">
                                      {kindText(t.kind)}
                                    </span>
                                  )}
                                  {(t.workflow_status === 'blocked' ||
                                    t.workflow_status === 'reviewing' ||
                                    t.workflow_status === 'handling' ||
                                    t.workflow_status === 'duplicate') && (
                                    <span
                                      className={`rounded px-1.5 py-0.5 ${
                                        t.workflow_status === 'blocked'
                                          ? 'bg-rose-500/15 text-rose-400'
                                          : t.workflow_status === 'reviewing'
                                            ? 'bg-violet-500/15 text-violet-300'
                                            : t.workflow_status === 'handling'
                                              ? 'bg-amber-500/15 text-amber-300'
                                              : 'bg-muted text-muted-foreground'
                                      }`}
                                    >
                                      {statusText(t.workflow_status)}
                                    </span>
                                  )}
                                </>
                              )
                            })()}
                            {project.meta.enable_level && (
                              <span className={`rounded border px-1.5 py-0.5 ${prio.badgeClass}`}>
                                {prio.label}
                              </span>
                            )}
                            {stOption && (
                              <span
                                className={`rounded px-1.5 py-0.5 ${tagStyle(stOption.color).bg} ${tagStyle(stOption.color).text}`}
                              >
                                {stOption.name}
                              </span>
                            )}
                            {t.due_date && (
                              <span
                                className={`inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 font-mono ${
                                  overdue
                                    ? 'bg-rose-500/15 text-rose-300'
                                    : dueToday
                                      ? 'bg-amber-500/15 text-amber-300'
                                      : 'bg-muted text-muted-foreground'
                                }`}
                              >
                                <Clock size={10} />
                                {t.due_date.slice(5)}
                              </span>
                            )}
                            {t.subtask_total > 0 && (
                              <span className="inline-flex items-center gap-0.5 text-muted-foreground tabular-nums">
                                <GitBranch size={10.5} />
                                {t.subtask_done}/{t.subtask_total}
                              </span>
                            )}
                            {t.attachment_count > 0 && (
                              <span className="inline-flex items-center gap-0.5 text-muted-foreground tabular-nums">
                                <Paperclip size={10.5} />
                                {t.attachment_count}
                              </span>
                            )}
                            {t.comment_count > 0 && (
                              <span className="inline-flex items-center gap-0.5 text-muted-foreground tabular-nums">
                                <MessageSquare size={10.5} />
                                {t.comment_count}
                              </span>
                            )}
                            {t.linked_agent_id && (
                              <button
                                type="button"
                                title={
                                  t.linked_session_id
                                    ? `进入负责人专属执行窗口 (${t.linked_agent_id})`
                                    : `进入智能体对话 (${t.linked_agent_id})`
                                }
                                onClick={(ev) => {
                                  ev.stopPropagation()
                                  void navigate({
                                    to: '/',
                                    search: {
                                      agent: t.linked_agent_id,
                                      window: t.linked_session_id || '',
                                    },
                                  })
                                }}
                                className="inline-flex items-center gap-0.5 rounded bg-violet-500/15 px-1.5 py-0.5 text-violet-300 hover:bg-violet-500/30"
                              >
                                <Bot size={10} />
                                <span>{t.linked_session_id ? '执行窗口' : t.linked_agent_id}</span>
                              </button>
                            )}
                            {onDiscussTask && (
                              <button
                                type="button"
                                title="发送到项目群 @ 员工讨论"
                                onClick={(ev) => {
                                  ev.stopPropagation()
                                  onDiscussTask(t)
                                }}
                                className="inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-muted-foreground transition-colors hover:bg-primary/12 hover:text-primary"
                              >
                                <MessageSquare size={10.5} />
                                <span>群聊</span>
                              </button>
                            )}
                            {t.handler && t.handler !== t.owner && (
                              <span
                                title={`处理人：${t.handler}`}
                                className="inline-flex items-center gap-0.5 rounded bg-sky-500/10 px-1.5 py-0.5 text-sky-300"
                              >
                                <Bot size={10} />
                                <span className="max-w-[84px] truncate">{t.handler}</span>
                              </span>
                            )}
                            {t.owner && (
                              <span className="ms-auto rounded-full bg-accent px-2 py-0.5 text-foreground">
                                {t.owner}
                              </span>
                            )}
                          </div>

                          {/* Custom fields shown on card */}
                          {showCardFields.length > 0 && (
                            <div className="flex flex-wrap gap-1 border-t border-border/40 pt-1.5">
                              {showCardFields.map((cf) => {
                                const rawVal = t.custom_values?.[cf.id]
                                if (rawVal == null || rawVal === '' || (Array.isArray(rawVal) && rawVal.length === 0)) {
                                  return null
                                }
                                let display = ''
                                if (cf.field_type === 'select') {
                                  display =
                                    cf.options.find((o) => o.id === String(rawVal))?.label ??
                                    String(rawVal)
                                } else if (cf.field_type === 'multi_select' && Array.isArray(rawVal)) {
                                  display = rawVal
                                    .map((v) => cf.options.find((o) => o.id === String(v))?.label ?? String(v))
                                    .join(', ')
                                } else {
                                  display = `${String(rawVal)}${cf.suffix ? ` ${cf.suffix}` : ''}`
                                }
                                return (
                                  <span
                                    key={cf.id}
                                    className="rounded bg-muted/80 px-1.5 py-0.5 text-[10px] text-muted-foreground"
                                  >
                                    {cf.name}: <strong className="font-normal text-foreground">{display}</strong>
                                  </span>
                                )
                              })}
                            </div>
                          )}
                        </div>
                      )
                    })}

                    {/* Quick add task at bottom of column */}
                    {addingInList === list.id ? (
                      <div className="space-y-1.5 rounded-xl border border-primary/50 bg-background p-2.5">
                        <textarea
                          autoFocus
                          rows={2}
                          value={newTaskTitle}
                          onChange={(e) => setNewTaskTitle(e.target.value)}
                          onKeyDown={(e) => {
                            if (e.key === 'Enter' && !e.shiftKey) {
                              e.preventDefault()
                              void handleQuickAddTask(list.id, true)
                            } else if (e.key === 'Escape') {
                              setAddingInList(null)
                              setNewTaskTitle('')
                            }
                          }}
                          placeholder="输入任务标题，回车创建…"
                          className="w-full resize-none bg-transparent text-xs outline-none"
                        />
                        <div className="flex items-center justify-end gap-1.5">
                          <button
                            type="button"
                            onClick={() => {
                              setAddingInList(null)
                              setNewTaskTitle('')
                            }}
                            className="rounded px-2 py-1 text-[11px] text-muted-foreground hover:bg-muted"
                          >
                            取消
                          </button>
                          <button
                            type="button"
                            onClick={() => void handleQuickAddTask(list.id, false)}
                            className="rounded bg-primary px-2.5 py-1 text-[11px] font-medium text-primary-foreground"
                          >
                            添加
                          </button>
                        </div>
                      </div>
                    ) : (
                      <button
                        type="button"
                        onClick={() => {
                          setAddingInList(list.id)
                          setNewTaskTitle('')
                        }}
                        className="flex w-full items-center gap-1.5 rounded-lg px-2 py-1.5 text-xs text-muted-foreground transition-colors hover:bg-muted/70 hover:text-foreground"
                      >
                        <Plus size={13.5} />
                        <span>添加任务</span>
                      </button>
                    )}
                  </div>
                </>
              )}
            </div>
          )
        })}

        {/* Add List Column */}
        <div className="w-72 shrink-0">
          {newListOpen ? (
            <form
              onSubmit={(e) => {
                e.preventDefault()
                void handleCreateList()
              }}
              className="space-y-2 rounded-xl border border-border-accent bg-card p-3 text-xs"
            >
              <input
                autoFocus
                value={newListName}
                onChange={(e) => setNewListName(e.target.value)}
                placeholder="输入新列表名称，例如：待发布"
                className="h-8 w-full rounded border border-border bg-background px-2.5 outline-none"
              />
              <div className="flex justify-end gap-1.5">
                <button
                  type="button"
                  onClick={() => {
                    setNewListOpen(false)
                    setNewListName('')
                  }}
                  className="h-7 rounded border border-border px-2.5 text-muted-foreground"
                >
                  取消
                </button>
                <button type="submit" className="h-7 rounded bg-primary px-3 font-medium text-primary-foreground">
                  创建列表
                </button>
              </div>
            </form>
          ) : (
            <button
              type="button"
              onClick={() => setNewListOpen(true)}
              className="flex h-11 w-full items-center justify-center gap-1.5 rounded-xl border border-dashed border-border bg-card/30 text-xs text-muted-foreground transition-colors hover:border-border-accent hover:bg-card/60 hover:text-foreground"
            >
              <Plus size={14} />
              <span>新建任务列表</span>
            </button>
          )}
        </div>
      </div>
    </div>
  )
}
