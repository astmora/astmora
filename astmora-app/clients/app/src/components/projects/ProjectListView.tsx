import { useQuery } from '@tanstack/react-query'
import { CheckCircle2, ChevronDown, ChevronRight, Circle, Plus } from 'lucide-react'
import { useState } from 'react'

import { listAgents } from '@/api'
import {
  createProjectTaskApi,
  localTodayIso,
  PRIORITY_OPTIONS,
  priorityInfo,
  resolveStatusOptions,
  tagStyle,
  updateProjectTaskApi,
  type ProjectListRecord,
  type ProjectRecord,
  type ProjectTaskRecord,
  type TaskPriority,
} from '@/lib/project-api'

export function ProjectListView({
  project,
  lists,
  tasks,
  onOpenTask,
  onChanged,
}: {
  project: ProjectRecord
  lists: ProjectListRecord[]
  tasks: ProjectTaskRecord[]
  onOpenTask: (taskId: string) => void
  onChanged: () => void
}) {
  const [denseMode, setDenseMode] = useState<'full' | 'simple'>('full')
  const [collapsedLists, setCollapsedLists] = useState<Set<string>>(() => new Set())
  const [expandedSubtasks, setExpandedSubtasks] = useState<Set<string>>(() => new Set())
  const [addingListId, setAddingListId] = useState<string | null>(null)
  const [newTitle, setNewTitle] = useState('')
  const [addingSubFor, setAddingSubFor] = useState<string | null>(null)
  const [subTitle, setSubTitle] = useState('')

  const agents = useQuery({ queryKey: ['agents'], queryFn: listAgents, staleTime: 30_000 })
  const ownerOptions = ['你', ...(agents.data ?? []).map((a) => a.name)]
  const statusOptions = resolveStatusOptions(project.meta)
  const enabledFields = project.meta.custom_fields.filter((f) => f.enabled)
  const tagMap = new Map(project.meta.tags.map((t) => [t.id, t]))
  const today = localTodayIso()

  const topTasks = tasks.filter((t) => !t.parent_id)
  const childMap = new Map<string, ProjectTaskRecord[]>()
  for (const t of tasks) {
    if (t.parent_id) {
      const arr = childMap.get(t.parent_id) ?? []
      arr.push(t)
      childMap.set(t.parent_id, arr)
    }
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <div className="flex h-9 shrink-0 items-center justify-between border-b border-border bg-card/30 px-4 text-xs">
        <span className="text-muted-foreground">点击字段可直接行内修改，点击任务名打开详情</span>
        <div className="inline-flex overflow-hidden rounded-md border border-border bg-background">
          <button
            type="button"
            onClick={() => setDenseMode('simple')}
            className={`px-2.5 py-1 ${denseMode === 'simple' ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground'}`}
          >
            简易信息
          </button>
          <button
            type="button"
            onClick={() => setDenseMode('full')}
            className={`border-s border-border px-2.5 py-1 ${denseMode === 'full' ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground'}`}
          >
            详细表格
          </button>
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-auto">
        <table className="w-full min-w-[780px] border-collapse text-left text-xs">
          <thead className="sticky top-0 z-10 border-b border-border bg-card text-[11px] text-muted-foreground">
            <tr>
              <th className="w-8 px-3 py-2" />
              <th className="px-3 py-2 font-medium">任务名称</th>
              {statusOptions.length > 0 && <th className="w-28 px-2 py-2 font-medium">状态</th>}
              {project.meta.enable_level && <th className="w-28 px-2 py-2 font-medium">优先级</th>}
              <th className="w-32 px-2 py-2 font-medium">负责人</th>
              <th className="w-32 px-2 py-2 font-medium">截止时间</th>
              {denseMode === 'full' && (
                <>
                  <th className="w-40 px-2 py-2 font-medium">标签</th>
                  <th className="w-24 px-2 py-2 font-medium">进度</th>
                  {enabledFields.map((cf) => (
                    <th key={cf.id} className="w-32 px-2 py-2 font-medium">
                      {cf.name}
                    </th>
                  ))}
                </>
              )}
            </tr>
          </thead>
          <tbody>
            {lists.map((list) => {
              const items = topTasks.filter((t) => t.list_id === list.id)
              const collapsed = collapsedLists.has(list.id)
              return (
                <FragmentListSection
                  key={list.id}
                  list={list}
                  items={items}
                  collapsed={collapsed}
                  onToggleCollapse={() =>
                    setCollapsedLists((prev) => {
                      const next = new Set(prev)
                      if (next.has(list.id)) next.delete(list.id)
                      else next.add(list.id)
                      return next
                    })
                  }
                  childMap={childMap}
                  expandedSubtasks={expandedSubtasks}
                  onToggleSub={(tid) =>
                    setExpandedSubtasks((prev) => {
                      const next = new Set(prev)
                      if (next.has(tid)) next.delete(tid)
                      else next.add(tid)
                      return next
                    })
                  }
                  denseMode={denseMode}
                  project={project}
                  statusOptions={statusOptions}
                  ownerOptions={ownerOptions}
                  enabledFields={enabledFields}
                  tagMap={tagMap}
                  today={today}
                  onOpenTask={onOpenTask}
                  onChanged={onChanged}
                  addingListId={addingListId}
                  setAddingListId={setAddingListId}
                  newTitle={newTitle}
                  setNewTitle={setNewTitle}
                  addingSubFor={addingSubFor}
                  setAddingSubFor={setAddingSubFor}
                  subTitle={subTitle}
                  setSubTitle={setSubTitle}
                />
              )
            })}
          </tbody>
        </table>
      </div>
    </div>
  )
}

function FragmentListSection({
  list,
  items,
  collapsed,
  onToggleCollapse,
  childMap,
  expandedSubtasks,
  onToggleSub,
  denseMode,
  project,
  statusOptions,
  ownerOptions,
  enabledFields,
  tagMap,
  today,
  onOpenTask,
  onChanged,
  addingListId,
  setAddingListId,
  newTitle,
  setNewTitle,
  addingSubFor,
  setAddingSubFor,
  subTitle,
  setSubTitle,
}: {
  list: ProjectListRecord
  items: ProjectTaskRecord[]
  collapsed: boolean
  onToggleCollapse: () => void
  childMap: Map<string, ProjectTaskRecord[]>
  expandedSubtasks: ReadonlySet<string>
  onToggleSub: (tid: string) => void
  denseMode: 'full' | 'simple'
  project: ProjectRecord
  statusOptions: ReturnType<typeof resolveStatusOptions>
  ownerOptions: string[]
  enabledFields: ProjectRecord['meta']['custom_fields']
  tagMap: Map<string, ProjectRecord['meta']['tags'][number]>
  today: string
  onOpenTask: (tid: string) => void
  onChanged: () => void
  addingListId: string | null
  setAddingListId: (id: string | null) => void
  newTitle: string
  setNewTitle: (v: string) => void
  addingSubFor: string | null
  setAddingSubFor: (id: string | null) => void
  subTitle: string
  setSubTitle: (v: string) => void
}) {
  const colSpan =
    5 +
    (statusOptions.length > 0 ? 1 : 0) +
    (project.meta.enable_level ? 1 : 0) +
    (denseMode === 'full' ? 2 + enabledFields.length : 0)

  const renderRow = (t: ProjectTaskRecord, isChild = false) => {
    const subs = childMap.get(t.id) ?? []
    const subExpanded = expandedSubtasks.has(t.id)
    const prio = priorityInfo(t.priority)
    const overdue = !t.completed && t.due_date && t.due_date < today
    return (
      <tr key={t.id} className="border-b border-border/40 hover:bg-muted/35">
        <td className="px-3 py-2">
          <button
            type="button"
            onClick={async () => {
              await updateProjectTaskApi(t.id, { completed: !t.completed })
              onChanged()
            }}
            className="text-muted-foreground hover:text-primary"
          >
            {t.completed ? (
              <CheckCircle2 size={15} className="text-emerald-400" />
            ) : (
              <Circle size={15} />
            )}
          </button>
        </td>
        <td className="px-3 py-2">
          <div className={`flex items-center gap-1.5 ${isChild ? 'ps-6' : ''}`}>
            {!isChild && subs.length > 0 && (
              <button
                type="button"
                onClick={() => onToggleSub(t.id)}
                className="rounded p-0.5 text-muted-foreground hover:bg-accent"
              >
                {subExpanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
              </button>
            )}
            <button
              type="button"
              onClick={() => onOpenTask(t.id)}
              className={`truncate text-left hover:underline ${
                t.completed ? 'line-through text-muted-foreground' : 'font-medium text-foreground'
              }`}
            >
              {t.title}
            </button>
            {subs.length > 0 && (
              <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground tabular-nums">
                {subs.filter((s) => s.completed).length}/{subs.length}
              </span>
            )}
            {!isChild && (
              <button
                type="button"
                title="添加子任务"
                onClick={() => {
                  if (!subExpanded) onToggleSub(t.id)
                  setAddingSubFor(t.id)
                  setSubTitle('')
                }}
                className="ms-auto rounded p-0.5 text-muted-foreground/70 hover:bg-accent hover:text-foreground"
              >
                <Plus size={12} />
              </button>
            )}
          </div>
        </td>
        {statusOptions.length > 0 && (
          <td className="px-2 py-2">
            <select
              value={t.finish_status}
              onChange={async (e) => {
                await updateProjectTaskApi(t.id, { finish_status: e.target.value })
                onChanged()
              }}
              className="h-7 w-full rounded border border-border/70 bg-background px-1.5 text-[11px] outline-none"
            >
              {statusOptions.map((s) => (
                <option key={s.id} value={s.id}>
                  {s.name}
                </option>
              ))}
            </select>
          </td>
        )}
        {project.meta.enable_level && (
          <td className="px-2 py-2">
            <select
              value={t.priority}
              onChange={async (e) => {
                await updateProjectTaskApi(t.id, { priority: e.target.value as TaskPriority })
                onChanged()
              }}
              className={`h-7 w-full rounded border px-1.5 text-[11px] outline-none ${prio.badgeClass}`}
            >
              {PRIORITY_OPTIONS.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.label}
                </option>
              ))}
            </select>
          </td>
        )}
        <td className="px-2 py-2">
          <select
            value={t.owner}
            onChange={async (e) => {
              await updateProjectTaskApi(t.id, { owner: e.target.value })
              onChanged()
            }}
            className="h-7 w-full rounded border border-border/70 bg-background px-1.5 text-[11px] outline-none"
          >
            <option value="">待认领</option>
            {ownerOptions.map((o) => (
              <option key={o} value={o}>
                {o}
              </option>
            ))}
          </select>
        </td>
        <td className="px-2 py-2">
          <input
            type="date"
            value={t.due_date}
            onChange={async (e) => {
              await updateProjectTaskApi(t.id, { due_date: e.target.value })
              onChanged()
            }}
            className={`h-7 w-full rounded border border-border/70 bg-background px-1.5 font-mono text-[11px] outline-none ${
              overdue ? 'border-rose-500/40 text-rose-300' : ''
            }`}
          />
        </td>
        {denseMode === 'full' && (
          <>
            <td className="px-2 py-2">
              <div className="flex flex-wrap gap-1">
                {t.tags.map((tid) => {
                  const tg = tagMap.get(tid)
                  if (!tg) return null
                  const st = tagStyle(tg.color)
                  return (
                    <span
                      key={tid}
                      className={`rounded px-1.5 py-0.5 text-[10px] ${st.bg} ${st.text}`}
                    >
                      {tg.name}
                    </span>
                  )
                })}
              </div>
            </td>
            <td className="px-2 py-2 font-mono text-[11px] tabular-nums text-muted-foreground">
              {t.progress}%
            </td>
            {enabledFields.map((cf) => {
              const rawVal = t.custom_values?.[cf.id]
              let display = '—'
              if (rawVal != null && rawVal !== '') {
                if (cf.field_type === 'select') {
                  display = cf.options.find((o) => o.id === String(rawVal))?.label ?? String(rawVal)
                } else if (cf.field_type === 'multi_select' && Array.isArray(rawVal)) {
                  display = rawVal
                    .map((v) => cf.options.find((o) => o.id === String(v))?.label ?? String(v))
                    .join(', ')
                } else {
                  display = `${String(rawVal)}${cf.suffix ? ` ${cf.suffix}` : ''}`
                }
              }
              return (
                <td key={cf.id} className="truncate px-2 py-2 text-[11px] text-muted-foreground">
                  {display}
                </td>
              )
            })}
          </>
        )}
      </tr>
    )
  }

  return (
    <>
      <tr className="border-b border-border bg-muted/45">
        <td colSpan={colSpan} className="px-3 py-2">
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={onToggleCollapse}
              className="inline-flex items-center gap-1.5 font-medium text-foreground"
            >
              {collapsed ? <ChevronRight size={14} /> : <ChevronDown size={14} />}
              <span className={`size-2 rounded-full ${tagStyle(list.color).dot}`} />
              <span>{list.name}</span>
              <span className="rounded bg-background/70 px-1.5 py-0.5 text-[10.5px] font-normal text-muted-foreground tabular-nums">
                {items.length}
              </span>
            </button>
            <button
              type="button"
              onClick={() => {
                setAddingListId(list.id)
                setNewTitle('')
              }}
              className="ms-auto inline-flex items-center gap-1 rounded px-2 py-0.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <Plus size={12} />
              <span>添加任务</span>
            </button>
          </div>
        </td>
      </tr>

      {!collapsed &&
        items.map((t) => {
          const subs = childMap.get(t.id) ?? []
          const showSubs = expandedSubtasks.has(t.id)
          return (
            <>
              {renderRow(t, false)}
              {showSubs && subs.map((s) => renderRow(s, true))}
              {showSubs && addingSubFor === t.id && (
                <tr key={`${t.id}-addsub`} className="border-b border-border/40 bg-muted/20">
                  <td />
                  <td colSpan={colSpan - 1} className="px-3 py-1.5 ps-9">
                    <form
                      onSubmit={async (e) => {
                        e.preventDefault()
                        if (!subTitle.trim()) return
                        await createProjectTaskApi(project.id, {
                          list_id: list.id,
                          parent_id: t.id,
                          title: subTitle.trim(),
                        })
                        setSubTitle('')
                        setAddingSubFor(null)
                        onChanged()
                      }}
                      className="flex items-center gap-2"
                    >
                      <input
                        autoFocus
                        value={subTitle}
                        onChange={(e) => setSubTitle(e.target.value)}
                        placeholder="输入子任务标题，回车创建…"
                        className="h-7 flex-1 rounded border border-border bg-background px-2 outline-none"
                      />
                      <button type="submit" className="h-7 rounded bg-primary px-2.5 text-primary-foreground">
                        创建
                      </button>
                      <button
                        type="button"
                        onClick={() => setAddingSubFor(null)}
                        className="h-7 rounded border border-border px-2 text-muted-foreground"
                      >
                        取消
                      </button>
                    </form>
                  </td>
                </tr>
              )}
            </>
          )
        })}

      {!collapsed && addingListId === list.id && (
        <tr className="border-b border-border/40 bg-muted/20">
          <td />
          <td colSpan={colSpan - 1} className="px-3 py-1.5">
            <form
              onSubmit={async (e) => {
                e.preventDefault()
                if (!newTitle.trim()) return
                await createProjectTaskApi(project.id, {
                  list_id: list.id,
                  title: newTitle.trim(),
                  owner: '你',
                })
                setNewTitle('')
                setAddingListId(null)
                onChanged()
              }}
              className="flex items-center gap-2"
            >
              <input
                autoFocus
                value={newTitle}
                onChange={(e) => setNewTitle(e.target.value)}
                placeholder={`在「${list.name}」中添加任务…`}
                className="h-7 flex-1 rounded border border-border bg-background px-2 outline-none"
              />
              <button type="submit" className="h-7 rounded bg-primary px-2.5 text-primary-foreground">
                创建
              </button>
              <button
                type="button"
                onClick={() => setAddingListId(null)}
                className="h-7 rounded border border-border px-2 text-muted-foreground"
              >
                取消
              </button>
            </form>
          </td>
        </tr>
      )}
    </>
  )
}
