import { ChevronLeft, ChevronRight, Plus } from 'lucide-react'
import { useMemo, useState, type DragEvent } from 'react'

import {
  createProjectTaskApi,
  localTodayIso,
  tagStyle,
  updateProjectTaskApi,
  type ProjectListRecord,
  type ProjectRecord,
  type ProjectTaskRecord,
} from '@/lib/project-api'

export function ProjectCalendarView({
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
  const [mode, setMode] = useState<'month' | 'week'>('month')
  const [cursor, setCursor] = useState(() => new Date())
  const [dragTaskId, setDragTaskId] = useState<string | null>(null)
  const [addingDate, setAddingDate] = useState<string | null>(null)
  const [newTitle, setNewTitle] = useState('')

  const today = localTodayIso()
  const tagMap = new Map(project.meta.tags.map((t) => [t.id, t]))
  const topTasks = tasks.filter((t) => !t.parent_id)

  const cells = useMemo(() => {
    const out: Array<{ date: string; day: number; inMonth: boolean }> = []
    const curMonth = cursor.getMonth()
    if (mode === 'week') {
      const start = new Date(cursor.getFullYear(), cursor.getMonth(), cursor.getDate())
      const offset = (start.getDay() + 6) % 7
      start.setDate(start.getDate() - offset)
      for (let i = 0; i < 7; i++) {
        const d = new Date(start.getFullYear(), start.getMonth(), start.getDate() + i)
        out.push({
          date: `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(
            d.getDate(),
          ).padStart(2, '0')}`,
          day: d.getDate(),
          inMonth: true,
        })
      }
      return out
    }
    const first = new Date(cursor.getFullYear(), curMonth, 1)
    const offset = (first.getDay() + 6) % 7
    const cur = new Date(cursor.getFullYear(), curMonth, 1 - offset)
    for (let i = 0; i < 42; i++) {
      out.push({
        date: `${cur.getFullYear()}-${String(cur.getMonth() + 1).padStart(2, '0')}-${String(
          cur.getDate(),
        ).padStart(2, '0')}`,
        day: cur.getDate(),
        inMonth: cur.getMonth() === curMonth,
      })
      cur.setDate(cur.getDate() + 1)
    }
    return out
  }, [cursor, mode])

  const stepPeriod = (delta: number) => {
    setCursor((prev) => {
      if (mode === 'week') {
        const d = new Date(prev.getTime())
        d.setDate(d.getDate() + delta * 7)
        return d
      }
      return new Date(prev.getFullYear(), prev.getMonth() + delta, 1)
    })
  }

  const handleDropDate = async (date: string, ev: DragEvent) => {
    ev.preventDefault()
    if (!dragTaskId) return
    const taskId = dragTaskId
    setDragTaskId(null)
    await updateProjectTaskApi(taskId, { due_date: date })
    onChanged()
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <div className="flex h-10 shrink-0 items-center justify-between border-b border-border bg-card/30 px-4 text-xs">
        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={() => stepPeriod(-1)}
            className="inline-flex size-7 items-center justify-center rounded border border-border hover:bg-accent"
          >
            <ChevronLeft size={14} />
          </button>
          <span className="min-w-28 text-center font-medium text-foreground">
            {cursor.getFullYear()} 年 {cursor.getMonth() + 1} 月
          </span>
          <button
            type="button"
            onClick={() => stepPeriod(1)}
            className="inline-flex size-7 items-center justify-center rounded border border-border hover:bg-accent"
          >
            <ChevronRight size={14} />
          </button>
          <button
            type="button"
            onClick={() => setCursor(new Date())}
            className="h-7 rounded border border-border px-2.5 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            今天
          </button>
          <span className="hidden text-muted-foreground sm:inline">
            可将任务卡片拖入其他日期快速改期
          </span>
        </div>

        <div className="inline-flex overflow-hidden rounded-md border border-border bg-background">
          <button
            type="button"
            onClick={() => setMode('month')}
            className={`px-2.5 py-1 ${mode === 'month' ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground'}`}
          >
            月视图
          </button>
          <button
            type="button"
            onClick={() => setMode('week')}
            className={`border-s border-border px-2.5 py-1 ${mode === 'week' ? 'bg-accent font-medium text-foreground' : 'text-muted-foreground'}`}
          >
            周视图
          </button>
        </div>
      </div>

      <div className="flex min-h-0 flex-1 flex-col overflow-auto">
        <div className="grid grid-cols-7 border-b border-border bg-muted/40 text-center text-[11px] font-medium text-muted-foreground">
          {['周一', '周二', '周三', '周四', '周五', '周六', '周日'].map((w) => (
            <div key={w} className="py-2">
              {w}
            </div>
          ))}
        </div>
        <div className={`grid flex-1 grid-cols-7 divide-x divide-y divide-border/50`}>
          {cells.map((cell) => {
            const cellTasks = topTasks.filter((t) => {
              const sd = t.start_date || t.due_date
              const dd = t.due_date || t.start_date
              if (!sd && !dd) return false
              return sd <= cell.date && cell.date <= dd
            })
            const isToday = cell.date === today
            return (
              <div
                key={cell.date}
                onDragOver={(ev) => ev.preventDefault()}
                onDrop={(ev) => void handleDropDate(cell.date, ev)}
                className={`group flex flex-col gap-1 p-1.5 text-xs ${
                  mode === 'week' ? 'min-h-[340px]' : 'min-h-[112px]'
                } ${cell.inMonth ? 'bg-background/40' : 'bg-muted/20 opacity-55'}`}
              >
                <div className="flex items-center justify-between">
                  <span
                    className={`inline-flex size-5 items-center justify-center rounded-full text-[11px] tabular-nums ${
                      isToday ? 'bg-primary font-semibold text-primary-foreground' : 'text-muted-foreground'
                    }`}
                  >
                    {cell.day}
                  </span>
                  {lists[0] && (
                    <button
                      type="button"
                      onClick={() => {
                        setAddingDate(cell.date)
                        setNewTitle('')
                      }}
                      title="在此日期新建任务"
                      className="hidden rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground group-hover:inline-flex"
                    >
                      <Plus size={12} />
                    </button>
                  )}
                </div>

                {addingDate === cell.date && lists[0] && (
                  <form
                    onSubmit={async (e) => {
                      e.preventDefault()
                      if (!newTitle.trim()) return
                      await createProjectTaskApi(project.id, {
                        list_id: lists[0].id,
                        title: newTitle.trim(),
                        due_date: cell.date,
                        owner: '你',
                      })
                      setAddingDate(null)
                      setNewTitle('')
                      onChanged()
                    }}
                  >
                    <input
                      autoFocus
                      value={newTitle}
                      onBlur={() => setAddingDate(null)}
                      onChange={(e) => setNewTitle(e.target.value)}
                      placeholder="任务标题…"
                      className="h-6 w-full rounded border border-primary bg-background px-1.5 text-[11px] outline-none"
                    />
                  </form>
                )}

                <div className="space-y-1">
                  {cellTasks.map((t) => {
                    const tg = t.tags[0] ? tagMap.get(t.tags[0]) : undefined
                    const tone = t.completed
                      ? 'bg-muted text-muted-foreground line-through'
                      : tg
                        ? `${tagStyle(tg.color).bg} ${tagStyle(tg.color).text}`
                        : 'bg-sky-500/15 text-foreground'
                    return (
                      <button
                        key={t.id}
                        type="button"
                        draggable
                        onDragStart={() => setDragTaskId(t.id)}
                        onClick={() => onOpenTask(t.id)}
                        className={`block w-full truncate rounded px-1.5 py-0.5 text-left text-[11px] hover:opacity-85 ${tone}`}
                      >
                        {t.title}
                      </button>
                    )
                  })}
                </div>
              </div>
            )
          })}
        </div>
      </div>
    </div>
  )
}
