import { useQuery } from '@tanstack/react-query'
import { Flame, Plus, Trash2, TrendingUp } from 'lucide-react'
import { useState } from 'react'

import {
  fetchProjectAnalyticsApi,
  tagStyle,
  updateProjectApi,
  type CustomProp,
  type ProjectRecord,
} from '@/lib/project-api'

export function ProjectAnalysisView({
  project,
  onChanged,
}: {
  project: ProjectRecord
  onChanged: () => void
}) {
  const analyticsQuery = useQuery({
    queryKey: ['project-analytics', project.id],
    queryFn: () => fetchProjectAnalyticsApi(project.id),
    staleTime: 10_000,
  })
  const [addingProp, setAddingProp] = useState(false)
  const [propName, setPropName] = useState('')
  const [propValue, setPropValue] = useState('')
  const [propDesc, setPropDesc] = useState('')

  const data = analyticsQuery.data
  if (analyticsQuery.isLoading || !data) {
    return <p className="p-6 text-sm text-muted-foreground">正在统计项目概况与燃尽曲线…</p>
  }

  const maxBurn = Math.max(
    1,
    ...data.burndown.map((b) => Math.max(b.ideal, b.actual)),
  )
  const burnW = 540
  const burnH = 170
  const idealPts = data.burndown
    .map((b, i) => {
      const x = 16 + (i / Math.max(1, data.burndown.length - 1)) * (burnW - 32)
      const y = burnH - 18 - (b.ideal / maxBurn) * (burnH - 34)
      return `${x},${y}`
    })
    .join(' ')
  const actualPts = data.burndown
    .map((b, i) => {
      const x = 16 + (i / Math.max(1, data.burndown.length - 1)) * (burnW - 32)
      const y = burnH - 18 - (b.actual / maxBurn) * (burnH - 34)
      return `${x},${y}`
    })
    .join(' ')

  const maxTrend = Math.max(
    1,
    ...data.daily_trend.map((t) => Math.max(t.created, t.completed)),
  )

  const saveProps = async (props: CustomProp[]) => {
    await updateProjectApi(project.id, {
      meta: { ...project.meta, custom_props: props },
    })
    onChanged()
  }

  return (
    <div className="min-h-0 flex-1 overflow-y-auto p-4 md:p-6">
      <div className="mx-auto max-w-6xl space-y-6">
        {/* 8 KPI summary tiles */}
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-4 lg:grid-cols-8">
          <Kpi label="总任务" value={data.total} tone="text-foreground" />
          <Kpi label="已完成" value={data.done} tone="text-emerald-400" />
          <Kpi label="未完成" value={data.open} tone="text-sky-400" />
          <Kpi label="已逾期" value={data.overdue} tone="text-rose-400" />
          <Kpi label="今日到期" value={data.due_today} tone="text-amber-400" />
          <Kpi label="逾期完成" value={data.done_overdue} tone="text-orange-400" />
          <Kpi label="待认领" value={data.no_owner} tone="text-violet-400" />
          <Kpi label="时间待定" value={data.no_date} tone="text-muted-foreground" />
        </div>

        {/* Burndown + Daily Trend */}
        <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
          <section className="rounded-xl border border-border bg-card/55 p-4 text-xs">
            <div className="mb-3 flex items-center justify-between">
              <div className="flex items-center gap-1.5 font-medium text-foreground">
                <Flame size={14} className="text-orange-400" />
                <span>近 14 日任务燃尽图</span>
              </div>
              <div className="flex items-center gap-3 text-[11px] text-muted-foreground">
                <span className="inline-flex items-center gap-1">
                  <span className="h-0.5 w-3 border-t-2 border-dashed border-zinc-400" />
                  理想剩余
                </span>
                <span className="inline-flex items-center gap-1">
                  <span className="h-0.5 w-3 bg-sky-400" />
                  实际剩余
                </span>
              </div>
            </div>
            <svg viewBox={`0 0 ${burnW} ${burnH}`} className="w-full overflow-visible">
              <line x1="16" y1={burnH - 18} x2={burnW - 16} y2={burnH - 18} stroke="currentColor" strokeOpacity="0.15" />
              <polyline
                fill="none"
                stroke="#94a3b8"
                strokeDasharray="4 4"
                strokeWidth="1.5"
                points={idealPts}
              />
              <polyline
                fill="none"
                stroke="#38bdf8"
                strokeWidth="2.2"
                points={actualPts}
              />
              {data.burndown.map((b, idx) => {
                if (idx % 3 !== 0 && idx !== data.burndown.length - 1) return null
                const x = 16 + (idx / Math.max(1, data.burndown.length - 1)) * (burnW - 32)
                return (
                  <text
                    key={b.date}
                    x={x}
                    y={burnH - 3}
                    textAnchor="middle"
                    fill="currentColor"
                    fillOpacity="0.55"
                    fontSize="9.5"
                  >
                    {b.date.slice(5)}
                  </text>
                )
              })}
            </svg>
          </section>

          <section className="rounded-xl border border-border bg-card/55 p-4 text-xs">
            <div className="mb-3 flex items-center justify-between">
              <div className="flex items-center gap-1.5 font-medium text-foreground">
                <TrendingUp size={14} className="text-emerald-400" />
                <span>每日新增与完成趋势</span>
              </div>
              <div className="flex items-center gap-3 text-[11px] text-muted-foreground">
                <span className="inline-flex items-center gap-1">
                  <span className="size-2 rounded-xs bg-sky-400" />
                  新增
                </span>
                <span className="inline-flex items-center gap-1">
                  <span className="size-2 rounded-xs bg-emerald-400" />
                  完成
                </span>
              </div>
            </div>
            <div className="flex h-40 items-end gap-1.5 pt-4">
              {data.daily_trend.map((pt, idx) => (
                <div key={pt.date} className="flex flex-1 flex-col items-center gap-1">
                  <div className="flex h-28 w-full items-end justify-center gap-0.5">
                    <div
                      title={`${pt.date} 新增 ${pt.created}`}
                      className="w-1.5 rounded-t bg-sky-400/80"
                      style={{ height: `${Math.max(2, (pt.created / maxTrend) * 100)}%` }}
                    />
                    <div
                      title={`${pt.date} 完成 ${pt.completed}`}
                      className="w-1.5 rounded-t bg-emerald-400/85"
                      style={{ height: `${Math.max(2, (pt.completed / maxTrend) * 100)}%` }}
                    />
                  </div>
                  <span className="text-[9px] text-muted-foreground tabular-nums">
                    {idx % 3 === 0 || idx === data.daily_trend.length - 1 ? pt.date.slice(5) : ''}
                  </span>
                </div>
              ))}
            </div>
          </section>
        </div>

        {/* Breakdowns */}
        <div className="grid grid-cols-1 gap-5 md:grid-cols-3">
          <BreakdownCard title="按任务列表分布" buckets={data.by_list} />
          <BreakdownCard title="按优先级分布" buckets={data.by_priority} />
          <BreakdownCard title="成员工作量统计" buckets={data.by_owner} />
        </div>

        {/* Project Custom Properties */}
        <section className="rounded-xl border border-border bg-card/55 p-4 text-xs">
          <div className="mb-3 flex items-center justify-between">
            <span className="font-medium text-foreground">项目属性</span>
            <button
              type="button"
              onClick={() => {
                setPropName('')
                setPropValue('')
                setPropDesc('')
                setAddingProp(true)
              }}
              className="inline-flex items-center gap-1 rounded border border-border px-2 py-1 hover:bg-accent"
            >
              <Plus size={12} />
              <span>添加属性</span>
            </button>
          </div>
          {addingProp && (
            <form
              onSubmit={async (e) => {
                e.preventDefault()
                if (!propName.trim()) return
                const next: CustomProp = {
                  id: `prop_${Date.now()}`,
                  name: propName.trim(),
                  value: propValue.trim(),
                  description: propDesc.trim(),
                }
                await saveProps([...project.meta.custom_props, next])
                setAddingProp(false)
              }}
              className="mb-3 grid grid-cols-1 gap-2 rounded-lg border border-border bg-background/70 p-3 sm:grid-cols-4"
            >
              <input
                autoFocus
                value={propName}
                onChange={(e) => setPropName(e.target.value)}
                placeholder="属性名，如 目标版本"
                className="h-8 rounded border border-border bg-background px-2 outline-none"
              />
              <input
                value={propValue}
                onChange={(e) => setPropValue(e.target.value)}
                placeholder="值，如 v2.1.0"
                className="h-8 rounded border border-border bg-background px-2 outline-none"
              />
              <input
                value={propDesc}
                onChange={(e) => setPropDesc(e.target.value)}
                placeholder="说明（可选）"
                className="h-8 rounded border border-border bg-background px-2 outline-none"
              />
              <div className="flex gap-1.5">
                <button type="submit" className="h-8 flex-1 rounded bg-primary text-primary-foreground">
                  保存
                </button>
                <button
                  type="button"
                  onClick={() => setAddingProp(false)}
                  className="h-8 rounded border border-border px-2.5 text-muted-foreground"
                >
                  取消
                </button>
              </div>
            </form>
          )}
          {project.meta.custom_props.length === 0 ? (
            <p className="text-muted-foreground">暂无项目自定义属性，可添加版本号、项目经理、预算等关键摘要。</p>
          ) : (
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-3">
              {project.meta.custom_props.map((pr) => (
                <div
                  key={pr.id}
                  className="flex items-start justify-between rounded-lg border border-border bg-background/60 p-3"
                >
                  <div className="min-w-0">
                    <p className="text-[11px] text-muted-foreground">{pr.name}</p>
                    <p className="mt-0.5 font-medium text-foreground">{pr.value || '—'}</p>
                    {pr.description && (
                      <p className="mt-0.5 text-[10.5px] text-muted-foreground">{pr.description}</p>
                    )}
                  </div>
                  <button
                    type="button"
                    onClick={() =>
                      void saveProps(project.meta.custom_props.filter((x) => x.id !== pr.id))
                    }
                    className="rounded p-1 text-muted-foreground hover:text-destructive"
                  >
                    <Trash2 size={12} />
                  </button>
                </div>
              ))}
            </div>
          )}
        </section>
      </div>
    </div>
  )
}

function Kpi({ label, value, tone }: { label: string; value: number; tone: string }) {
  return (
    <div className="rounded-xl border border-border bg-card/55 px-3 py-2.5 text-xs">
      <p className="text-[11px] text-muted-foreground">{label}</p>
      <p className={`mt-1 text-xl font-semibold tabular-nums ${tone}`}>{value}</p>
    </div>
  )
}

function BreakdownCard({
  title,
  buckets,
}: {
  title: string
  buckets: Array<{ key: string; label: string; color: string; total: number; done: number }>
}) {
  return (
    <section className="rounded-xl border border-border bg-card/55 p-4 text-xs">
      <h4 className="mb-3 font-medium text-foreground">{title}</h4>
      {buckets.length === 0 ? (
        <p className="text-muted-foreground">暂无数据</p>
      ) : (
        <div className="space-y-2.5">
          {buckets.map((b) => {
            const pct = b.total > 0 ? Math.round((b.done / b.total) * 100) : 0
            return (
              <div key={b.key} className="space-y-1">
                <div className="flex items-center justify-between text-[11px]">
                  <span className="truncate text-foreground">{b.label}</span>
                  <span className="tabular-nums text-muted-foreground">
                    {b.done}/{b.total} ({pct}%)
                  </span>
                </div>
                <div className="h-1.5 overflow-hidden rounded-full bg-muted">
                  <div
                    className={`h-full rounded-full ${tagStyle(b.color).dot}`}
                    style={{ width: `${pct}%` }}
                  />
                </div>
              </div>
            )
          })}
        </div>
      )}
    </section>
  )
}
