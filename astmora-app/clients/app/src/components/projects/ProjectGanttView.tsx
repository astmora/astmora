import { Link2, Plus, Trash2 } from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'

import {
  addTaskLinkApi,
  deleteTaskLinkApi,
  localTodayIso,
  tagStyle,
  updateProjectTaskApi,
  type LinkType,
  type ProjectListRecord,
  type ProjectRecord,
  type ProjectTaskRecord,
  type TaskLinkRecord,
} from '@/lib/project-api'

type GanttZoom = 'day' | 'week' | 'month'

function parseIsoDate(s: string): Date {
  const [y, m, d] = s.split('-').map(Number)
  return new Date(y, (m || 1) - 1, d || 1)
}

function formatIsoDate(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
}

function diffDays(a: Date, b: Date): number {
  return Math.round((b.getTime() - a.getTime()) / 86_400_000)
}

function addDays(d: Date, days: number): Date {
  const n = new Date(d.getTime())
  n.setDate(n.getDate() + days)
  return n
}

export function ProjectGanttView({
  project,
  lists,
  tasks,
  links,
  onOpenTask,
  onChanged,
}: {
  project: ProjectRecord
  lists: ProjectListRecord[]
  tasks: ProjectTaskRecord[]
  links: TaskLinkRecord[]
  onOpenTask: (taskId: string) => void
  onChanged: () => void
}) {
  const [zoom, setZoom] = useState<GanttZoom>('day')
  const [linkingOpen, setLinkingOpen] = useState(false)
  const [srcId, setSrcId] = useState('')
  const [dstId, setDstId] = useState('')
  const [lnkType, setLnkType] = useState<LinkType>('FS')
  const [dragState, setDragState] = useState<{
    taskId: string
    mode: 'move' | 'start' | 'end'
    startX: number
    origStart: Date
    origEnd: Date
    deltaDays: number
  } | null>(null)
  const scrollRef = useRef<HTMLDivElement>(null)

  const todayStr = localTodayIso()
  const todayDate = parseIsoDate(todayStr)
  const colWidth = zoom === 'day' ? 36 : zoom === 'week' ? 22 : 12
  const rowHeight = 36

  const topTasks = useMemo(() => tasks.filter((t) => !t.parent_id), [tasks])

  const { rangeStart, totalDays } = useMemo(() => {
    let minD = addDays(todayDate, -7)
    let maxD = addDays(todayDate, 28)
    for (const t of topTasks) {
      if (t.start_date) {
        const d = parseIsoDate(t.start_date)
        if (d < minD) minD = addDays(d, -4)
      }
      if (t.due_date) {
        const d = parseIsoDate(t.due_date)
        if (d > maxD) maxD = addDays(d, 7)
      }
    }
    const span = Math.max(35, diffDays(minD, maxD) + 1)
    return { rangeStart: minD, totalDays: span }
  }, [todayDate, topTasks])

  // Build ordered rows (list header + tasks under it)
  type RowItem =
    | { kind: 'list'; id: string; list: ProjectListRecord }
    | { kind: 'task'; id: string; task: ProjectTaskRecord }

  const rows = useMemo<RowItem[]>(() => {
    const out: RowItem[] = []
    for (const l of lists) {
      out.push({ kind: 'list', id: `l:${l.id}`, list: l })
      for (const t of topTasks.filter((item) => item.list_id === l.id)) {
        out.push({ kind: 'task', id: `t:${t.id}`, task: t })
      }
    }
    return out
  }, [lists, topTasks])

  const taskRowIndex = useMemo(() => {
    const map = new Map<string, number>()
    rows.forEach((r, idx) => {
      if (r.kind === 'task') map.set(r.task.id, idx)
    })
    return map
  }, [rows])

  const barCoords = (t: ProjectTaskRecord) => {
    const fallbackStart = t.created_at ? parseIsoDate(t.created_at.slice(0, 10)) : todayDate
    let sd = t.start_date
      ? parseIsoDate(t.start_date)
      : t.due_date
        ? addDays(parseIsoDate(t.due_date), -2)
        : fallbackStart
    let ed = t.due_date ? parseIsoDate(t.due_date) : addDays(sd, 2)
    if (ed < sd) ed = sd

    if (dragState && dragState.taskId === t.id) {
      const dd = dragState.deltaDays
      if (dragState.mode === 'move') {
        sd = addDays(dragState.origStart, dd)
        ed = addDays(dragState.origEnd, dd)
      } else if (dragState.mode === 'start') {
        sd = addDays(dragState.origStart, dd)
        if (sd > ed) sd = ed
      } else {
        ed = addDays(dragState.origEnd, dd)
        if (ed < sd) ed = sd
      }
    }
    const left = diffDays(rangeStart, sd) * colWidth
    const width = Math.max(colWidth, (diffDays(sd, ed) + 1) * colWidth)
    return { sd, ed, left, width }
  }

  useEffect(() => {
    if (!dragState) return
    const onMove = (ev: MouseEvent) => {
      const deltaDays = Math.round((ev.clientX - dragState.startX) / colWidth)
      setDragState((cur) => (cur ? { ...cur, deltaDays } : null))
    }
    const onUp = () => {
      const finished = dragState
      setDragState(null)
      if (!finished || finished.deltaDays === 0) return
      let nextSd = finished.origStart
      let nextEd = finished.origEnd
      if (finished.mode === 'move') {
        nextSd = addDays(finished.origStart, finished.deltaDays)
        nextEd = addDays(finished.origEnd, finished.deltaDays)
      } else if (finished.mode === 'start') {
        nextSd = addDays(finished.origStart, finished.deltaDays)
        if (nextSd > nextEd) nextSd = nextEd
      } else {
        nextEd = addDays(finished.origEnd, finished.deltaDays)
        if (nextEd < nextSd) nextEd = nextSd
      }
      void updateProjectTaskApi(finished.taskId, {
        start_date: formatIsoDate(nextSd),
        due_date: formatIsoDate(nextEd),
      }).then(() => onChanged())
    }
    window.addEventListener('mousemove', onMove)
    window.addEventListener('mouseup', onUp)
    return () => {
      window.removeEventListener('mousemove', onMove)
      window.removeEventListener('mouseup', onUp)
    }
  }, [colWidth, dragState, onChanged])

  const todayX = diffDays(rangeStart, todayDate) * colWidth + colWidth / 2
  const canvasWidth = totalDays * colWidth
  const canvasHeight = rows.length * rowHeight

  const tagMap = new Map(project.meta.tags.map((tg) => [tg.id, tg]))

  const days = useMemo(() => {
    return Array.from({ length: totalDays }, (_, idx) => {
      const date = addDays(rangeStart, idx)
      const iso = formatIsoDate(date)
      const dow = date.getDay()
      return { idx, date, iso, weekend: dow === 0 || dow === 6 }
    })
  }, [rangeStart, totalDays])

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <div className="flex h-10 shrink-0 items-center justify-between border-b border-border bg-card/30 px-4 text-xs">
        <div className="flex items-center gap-2">
          <div className="inline-flex overflow-hidden rounded-md border border-border bg-background">
            {(
              [
                ['day', '日'],
                ['week', '周'],
                ['month', '月'],
              ] as const
            ).map(([z, lbl]) => (
              <button
                key={z}
                type="button"
                onClick={() => setZoom(z)}
                className={`px-2.5 py-1 ${zoom === z ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground'}`}
              >
                {lbl}
              </button>
            ))}
          </div>
          <button
            type="button"
            onClick={() => {
              if (scrollRef.current) {
                scrollRef.current.scrollTo({ left: Math.max(0, todayX - 240), behavior: 'smooth' })
              }
            }}
            className="rounded border border-border px-2.5 py-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            回到今天
          </button>
          <span className="hidden text-muted-foreground sm:inline">
            支持拖拽任务条整体平移或拖动左右边缘调整工期
          </span>
        </div>

        <button
          type="button"
          onClick={() => setLinkingOpen((v) => !v)}
          className="inline-flex items-center gap-1 rounded border border-border bg-background px-2.5 py-1 hover:bg-accent"
        >
          <Link2 size={12.5} />
          <span>添加依赖连线</span>
        </button>
      </div>

      {linkingOpen && (
        <form
          onSubmit={async (e) => {
            e.preventDefault()
            if (!srcId || !dstId || srcId === dstId) return
            await addTaskLinkApi(project.id, srcId, dstId, lnkType)
            setLinkingOpen(false)
            onChanged()
          }}
          className="flex flex-wrap items-center gap-2 border-b border-border bg-card px-4 py-2 text-xs"
        >
          <span className="text-muted-foreground">从前置任务</span>
          <select
            value={srcId}
            onChange={(e) => setSrcId(e.target.value)}
            className="h-7 max-w-xs rounded border border-border bg-background px-2 outline-none"
          >
            <option value="">选择前置任务…</option>
            {topTasks.map((t) => (
              <option key={t.id} value={t.id}>
                {t.title}
              </option>
            ))}
          </select>
          <select
            value={lnkType}
            onChange={(e) => setLnkType(e.target.value as LinkType)}
            className="h-7 rounded border border-border bg-background px-2 outline-none"
          >
            <option value="FS">完成 → 开始 (FS)</option>
            <option value="SS">开始 → 开始 (SS)</option>
            <option value="FF">完成 → 完成 (FF)</option>
            <option value="SF">开始 → 完成 (SF)</option>
          </select>
          <span className="text-muted-foreground">到后续任务</span>
          <select
            value={dstId}
            onChange={(e) => setDstId(e.target.value)}
            className="h-7 max-w-xs rounded border border-border bg-background px-2 outline-none"
          >
            <option value="">选择后续任务…</option>
            {topTasks.map((t) => (
              <option key={t.id} value={t.id}>
                {t.title}
              </option>
            ))}
          </select>
          <button
            type="submit"
            disabled={!srcId || !dstId || srcId === dstId}
            className="inline-flex h-7 items-center gap-1 rounded bg-primary px-3 text-primary-foreground disabled:opacity-45"
          >
            <Plus size={12} />
            <span>连接</span>
          </button>
        </form>
      )}

      <div className="flex min-h-0 flex-1 overflow-hidden">
        {/* Left frozen task tree */}
        <div className="w-60 shrink-0 overflow-hidden border-e border-border bg-card/45">
          <div className="flex h-10 items-center border-b border-border px-3 text-[11px] font-medium text-muted-foreground">
            任务列表 / 名称
          </div>
          <div className="overflow-y-hidden">
            {rows.map((r) =>
              r.kind === 'list' ? (
                <div
                  key={r.id}
                  style={{ height: rowHeight }}
                  className="flex items-center gap-2 border-b border-border/50 bg-muted/40 px-3 text-xs font-medium text-foreground"
                >
                  <span className={`size-2 rounded-full ${tagStyle(r.list.color).dot}`} />
                  <span className="truncate">{r.list.name}</span>
                </div>
              ) : (
                <div
                  key={r.id}
                  style={{ height: rowHeight }}
                  onClick={() => onOpenTask(r.task.id)}
                  className="flex cursor-pointer items-center justify-between gap-2 border-b border-border/40 px-3 ps-5 text-xs hover:bg-muted/40"
                >
                  <span
                    className={`truncate ${
                      r.task.completed ? 'line-through text-muted-foreground' : 'text-foreground'
                    }`}
                  >
                    {r.task.title}
                  </span>
                  {r.task.owner && (
                    <span className="shrink-0 text-[10px] text-muted-foreground">{r.task.owner}</span>
                  )}
                </div>
              ),
            )}
          </div>
        </div>

        {/* Right timeline grid */}
        <div ref={scrollRef} className="min-h-0 flex-1 overflow-auto">
          <div style={{ width: canvasWidth }} className="relative">
            {/* Timeline date header */}
            <div className="sticky top-0 z-10 flex h-10 border-b border-border bg-card text-[10.5px] text-muted-foreground">
              {days.map((d) => {
                const isToday = d.iso === todayStr
                const label =
                  zoom === 'month'
                    ? d.date.getDate() === 1 || d.idx === 0
                      ? `${d.date.getMonth() + 1}月`
                      : ''
                    : zoom === 'week'
                      ? d.date.getDay() === 1 || d.idx === 0
                        ? `${d.date.getMonth() + 1}/${d.date.getDate()}`
                        : ''
                      : d.date.getDate() === 1
                        ? `${d.date.getMonth() + 1}/${d.date.getDate()}`
                        : String(d.date.getDate())
                return (
                  <div
                    key={d.iso}
                    style={{ width: colWidth }}
                    className={`flex shrink-0 items-center justify-center border-e border-border/40 tabular-nums ${
                      isToday
                        ? 'bg-primary/20 font-semibold text-primary'
                        : d.weekend
                          ? 'bg-muted/35'
                          : ''
                    }`}
                  >
                    {label}
                  </div>
                )
              })}
            </div>

            {/* Canvas body */}
            <div className="relative" style={{ height: canvasHeight }}>
              {/* Background grid & weekend columns */}
              <div className="pointer-events-none absolute inset-0 flex">
                {days.map((d) => (
                  <div
                    key={d.iso}
                    style={{ width: colWidth }}
                    className={`h-full shrink-0 border-e border-border/30 ${
                      d.weekend ? 'bg-muted/20' : ''
                    }`}
                  />
                ))}
              </div>

              {/* Today marker */}
              {todayX >= 0 && todayX <= canvasWidth && (
                <div
                  style={{ left: todayX }}
                  className="pointer-events-none absolute bottom-0 top-0 z-10 w-px bg-rose-500/80"
                />
              )}

              {/* Dependency SVG arrows */}
              <svg
                width={canvasWidth}
                height={canvasHeight}
                className="pointer-events-none absolute inset-0 z-10"
              >
                <defs>
                  <marker
                    id="gantt-arrow"
                    markerWidth="6"
                    markerHeight="6"
                    refX="5"
                    refY="3"
                    orient="auto"
                  >
                    <path d="M0,0 L6,3 L0,6 Z" fill="#38bdf8" />
                  </marker>
                </defs>
                {links.map((lnk) => {
                  const sIdx = taskRowIndex.get(lnk.source_task_id)
                  const tIdx = taskRowIndex.get(lnk.target_task_id)
                  if (sIdx == null || tIdx == null) return null
                  const sTask = rows[sIdx].kind === 'task' ? rows[sIdx].task : null
                  const tTask = rows[tIdx].kind === 'task' ? rows[tIdx].task : null
                  if (!sTask || !tTask) return null
                  const sc = barCoords(sTask)
                  const tc = barCoords(tTask)
                  const sx = lnk.link_type === 'SS' || lnk.link_type === 'SF' ? sc.left : sc.left + sc.width
                  const tx = lnk.link_type === 'FF' || lnk.link_type === 'SF' ? tc.left + tc.width : tc.left
                  const sy = sIdx * rowHeight + rowHeight / 2
                  const ty = tIdx * rowHeight + rowHeight / 2
                  const midX = sx + (tx - sx) * 0.5
                  return (
                    <path
                      key={lnk.id}
                      d={`M ${sx} ${sy} C ${midX} ${sy}, ${midX} ${ty}, ${tx} ${ty}`}
                      fill="none"
                      stroke="#38bdf8"
                      strokeWidth="1.5"
                      strokeOpacity="0.8"
                      markerEnd="url(#gantt-arrow)"
                    />
                  )
                })}
              </svg>

              {/* Task horizontal bars */}
              {rows.map((r) => {
                if (r.kind === 'list') {
                  return (
                    <div
                      key={r.id}
                      style={{ height: rowHeight }}
                      className="border-b border-border/50 bg-muted/25"
                    />
                  )
                }
                const t = r.task
                const { sd, ed, left, width } = barCoords(t)
                const firstTagColor = t.tags[0] ? tagMap.get(t.tags[0])?.color : undefined
                const barCls = t.completed
                  ? 'bg-emerald-500/45 border-emerald-400/60'
                  : firstTagColor
                    ? `${tagStyle(firstTagColor).bg} ${tagStyle(firstTagColor).border}`
                    : 'bg-sky-500/35 border-sky-400/60'

                return (
                  <div
                    key={r.id}
                    style={{ height: rowHeight }}
                    className="relative border-b border-border/35"
                  >
                    <div
                      onMouseDown={(ev) => {
                        ev.stopPropagation()
                        setDragState({
                          taskId: t.id,
                          mode: 'move',
                          startX: ev.clientX,
                          origStart: sd,
                          origEnd: ed,
                          deltaDays: 0,
                        })
                      }}
                      onClick={() => onOpenTask(t.id)}
                      style={{ left, width, top: 6, height: rowHeight - 12 }}
                      title={`${t.title} (${formatIsoDate(sd)} ~ ${formatIsoDate(ed)})`}
                      className={`group absolute z-20 flex cursor-grab items-center rounded-md border px-2 text-[11px] font-medium text-foreground shadow-xs select-none ${barCls}`}
                    >
                      <span
                        onMouseDown={(ev) => {
                          ev.stopPropagation()
                          setDragState({
                            taskId: t.id,
                            mode: 'start',
                            startX: ev.clientX,
                            origStart: sd,
                            origEnd: ed,
                            deltaDays: 0,
                          })
                        }}
                        className="absolute bottom-0 left-0 top-0 w-1.5 cursor-ew-resize rounded-s hover:bg-white/40"
                      />
                      <span className="truncate">{t.title}</span>
                      <span
                        onMouseDown={(ev) => {
                          ev.stopPropagation()
                          setDragState({
                            taskId: t.id,
                            mode: 'end',
                            startX: ev.clientX,
                            origStart: sd,
                            origEnd: ed,
                            deltaDays: 0,
                          })
                        }}
                        className="absolute bottom-0 right-0 top-0 w-1.5 cursor-ew-resize rounded-e hover:bg-white/40"
                      />
                    </div>
                  </div>
                )
              })}
            </div>
          </div>
        </div>
      </div>

      {/* Existing links strip */}
      {links.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 border-t border-border bg-card/35 px-4 py-1.5 text-[11px]">
          <span className="text-muted-foreground">依赖连线 ({links.length})：</span>
          {links.map((lnk) => {
            const sTitle = tasks.find((t) => t.id === lnk.source_task_id)?.title ?? lnk.source_task_id
            const dTitle = tasks.find((t) => t.id === lnk.target_task_id)?.title ?? lnk.target_task_id
            return (
              <span
                key={lnk.id}
                className="inline-flex items-center gap-1.5 rounded border border-border bg-background px-2 py-0.5"
              >
                <span className="max-w-28 truncate">{sTitle}</span>
                <span className="font-mono text-sky-400">[{lnk.link_type}]→</span>
                <span className="max-w-28 truncate">{dTitle}</span>
                <button
                  type="button"
                  onClick={async () => {
                    await deleteTaskLinkApi(lnk.id)
                    onChanged()
                  }}
                  className="text-muted-foreground hover:text-destructive"
                  title="删除依赖连线"
                >
                  <Trash2 size={11} />
                </button>
              </span>
            )
          })}
        </div>
      )}
    </div>
  )
}
