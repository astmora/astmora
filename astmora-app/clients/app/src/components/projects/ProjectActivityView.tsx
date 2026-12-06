import { useQuery } from '@tanstack/react-query'
import { Activity, Filter } from 'lucide-react'
import { useMemo, useState } from 'react'

import { fetchProjectActivitiesApi } from '@/lib/project-api'

export function ProjectActivityView({
  projectId,
  onOpenTask,
}: {
  projectId: string
  onOpenTask: (taskId: string) => void
}) {
  const [typeFilter, setTypeFilter] = useState('all')
  const [actorFilter, setActorFilter] = useState('all')

  const actQuery = useQuery({
    queryKey: ['project-activities', projectId],
    queryFn: () => fetchProjectActivitiesApi(projectId, 150),
    staleTime: 8_000,
  })

  const items = actQuery.data ?? []
  const actors = useMemo(() => {
    const set = new Set<string>(['all'])
    items.forEach((a) => {
      if (a.actor) set.add(a.actor)
    })
    return Array.from(set)
  }, [items])

  const filtered = useMemo(() => {
    return items.filter((a) => {
      if (typeFilter !== 'all' && !a.action_type.startsWith(typeFilter)) return false
      if (actorFilter !== 'all' && a.actor !== actorFilter) return false
      return true
    })
  }, [actorFilter, items, typeFilter])

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <div className="flex h-10 shrink-0 flex-wrap items-center gap-2 border-b border-border bg-card/30 px-4 text-xs">
        <Activity size={13.5} className="text-brand" />
        <span className="font-medium text-foreground">项目动态 ({filtered.length})</span>
        <div className="ms-auto flex items-center gap-2">
          <Filter size={12} className="text-muted-foreground" />
          <select
            value={typeFilter}
            onChange={(e) => setTypeFilter(e.target.value)}
            className="h-7 rounded border border-border bg-background px-2 outline-none"
          >
            <option value="all">全部动作</option>
            <option value="task_">任务变更</option>
            <option value="list_">列表变更</option>
            <option value="comment_">评论</option>
            <option value="project_">项目设置</option>
          </select>
          <select
            value={actorFilter}
            onChange={(e) => setActorFilter(e.target.value)}
            className="h-7 rounded border border-border bg-background px-2 outline-none"
          >
            {actors.map((ac) => (
              <option key={ac} value={ac}>
                {ac === 'all' ? '全部成员' : ac}
              </option>
            ))}
          </select>
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-4">
        <div className="mx-auto max-w-4xl divide-y divide-border/50 rounded-xl border border-border bg-card/50">
          {actQuery.isLoading ? (
            <p className="p-6 text-sm text-muted-foreground">正在加载操作日志…</p>
          ) : filtered.length === 0 ? (
            <p className="p-8 text-center text-sm text-muted-foreground">暂无操作记录。</p>
          ) : (
            filtered.map((a) => (
              <div key={a.id} className="flex items-center gap-3 px-4 py-2.5 text-xs">
                <span className="inline-flex size-6 shrink-0 items-center justify-center rounded-full bg-primary/15 text-[10.5px] font-medium text-primary">
                  {a.actor.slice(0, 1)}
                </span>
                <div className="min-w-0 flex-1">
                  <span className="font-medium text-foreground">{a.actor}</span>{' '}
                  <span className="text-muted-foreground">{a.summary}</span>
                </div>
                {a.task_id && (
                  <button
                    type="button"
                    onClick={() => onOpenTask(a.task_id)}
                    className="shrink-0 rounded border border-border px-2 py-0.5 text-[11px] text-brand hover:bg-accent"
                  >
                    查看任务
                  </button>
                )}
                <span className="shrink-0 font-mono text-[10.5px] text-muted-foreground tabular-nums">
                  {new Date(a.created_at).toLocaleString('zh-CN', {
                    month: 'numeric',
                    day: 'numeric',
                    hour: '2-digit',
                    minute: '2-digit',
                  })}
                </span>
              </div>
            ))
          )}
        </div>
      </div>
    </div>
  )
}
