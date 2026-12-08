import { useQuery } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  Circle,
  CircleCheckBig,
  Flag,
  Layers,
  ListChecks,
  Map,
  Target,
} from 'lucide-react'
import { useState } from 'react'

import {
  fetchProjectRoadmapApi,
  type RoadmapEpic,
  type RoadmapIssueRef,
  type RoadmapMilestone,
} from '@/lib/project-api'

const MS_STATUS_META: Record<
  RoadmapMilestone['status'],
  { label: string; chip: string; bar: string; dot: string }
> = {
  done: {
    label: '已收口',
    chip: 'border-emerald-500/40 bg-emerald-500/15 text-emerald-300',
    bar: 'border-emerald-500/45 bg-emerald-500/10',
    dot: 'bg-emerald-400',
  },
  active: {
    label: 'Active',
    chip: 'border-brand-600/50 bg-brand-600/20 text-brand-200',
    bar: 'border-brand-500/60 bg-brand-600/10 shadow-[0_0_0_1px_rgba(16,185,129,0.25)]',
    dot: 'bg-brand-400',
  },
  later: {
    label: '远期',
    chip: 'border-border bg-muted/40 text-muted-foreground',
    bar: 'border-border/70 bg-muted/20',
    dot: 'bg-muted-foreground/40',
  },
  planned: {
    label: '规划中',
    chip: 'border-sky-500/40 bg-sky-500/15 text-sky-300',
    bar: 'border-sky-500/40 bg-sky-500/10',
    dot: 'bg-sky-400',
  },
}

function epicState(epic: RoadmapEpic): {
  label: string
  chip: string
  icon: React.ReactNode
} {
  if (epic.total > 0 && epic.done >= epic.total) {
    return {
      label: '已收口',
      chip: 'border-emerald-500/40 bg-emerald-500/15 text-emerald-300',
      icon: <CircleCheckBig size={13} />,
    }
  }
  if (epic.total > 0) {
    return {
      label: '在途',
      chip: 'border-amber-500/40 bg-amber-500/15 text-amber-300',
      icon: <Circle size={13} className="animate-pulse" />,
    }
  }
  return {
    label: '未关联工单',
    chip: 'border-border bg-muted/40 text-muted-foreground',
    icon: <Circle size={13} />,
  }
}

function MilestoneBar({ ms, isActive }: { ms: RoadmapMilestone; isActive: boolean }) {
  const meta = MS_STATUS_META[ms.status] ?? MS_STATUS_META.planned
  const epicDone = ms.epics.filter((e) => e.total > 0 && e.done >= e.total).length
  const summary =
    ms.epics.length > 0
      ? `${ms.status === 'done' ? '已收口' : `${epicDone}/${ms.epics.length} Epic 达标`}`
      : meta.label
  return (
    <div
      className={`flex min-w-0 flex-1 flex-col gap-1 rounded-lg border px-3 py-2 ${
        isActive ? 'ring-1 ring-brand-500/40' : ''
      } ${meta.bar}`}
      title={ms.title}
    >
      <div className="flex min-w-0 items-center gap-1.5">
        <span className={`size-1.5 shrink-0 rounded-full ${meta.dot}`} />
        <span className="shrink-0 text-xs font-semibold text-foreground">{ms.id}</span>
        <span
          className={`inline-flex shrink-0 items-center rounded px-1 py-0.5 text-[10px] leading-none ${meta.chip}`}
        >
          {meta.label}
        </span>
        {ms.closed_at && (
          <span className="hidden shrink-0 text-[10px] text-muted-foreground sm:inline">
            {ms.closed_at}
          </span>
        )}
      </div>
      <p className="truncate text-[11px] text-muted-foreground" title={ms.goal || ms.title}>
        {ms.goal || ms.title}
      </p>
      <p className="truncate text-[10.5px] text-muted-foreground/80">{summary}</p>
    </div>
  )
}

export function ProjectRoadmapView({
  projectId,
  onOpenTask,
}: {
  projectId: string
  onOpenTask?: (taskId: string) => void
}) {
  const navigate = useNavigate()
  const roadmapQuery = useQuery({
    queryKey: ['project-roadmap', projectId],
    queryFn: () => fetchProjectRoadmapApi(projectId),
    staleTime: 15_000,
    retry: 1,
  })
  const [expandedEpic, setExpandedEpic] = useState<string | null>(null)

  const doc = roadmapQuery.data

  if (roadmapQuery.isLoading) {
    return (
      <div className="p-6 text-sm text-muted-foreground">
        <p>正在加载项目路线图…</p>
      </div>
    )
  }

  if (roadmapQuery.isError || !doc) {
    return (
      <div className="flex h-64 flex-col items-center justify-center gap-3 rounded-2xl border border-dashed border-border bg-card/30 p-6 text-center">
        <Map size={26} className="text-muted-foreground/60" />
        <div className="space-y-1">
          <p className="text-sm font-medium text-foreground">路线图暂不可用</p>
          <p className="max-w-md text-xs text-muted-foreground">
            无法解析项目的 ROADMAP.md（或服务暂不可达）。请稍后刷新重试，或在项目「文件」视图检查
            ROADMAP.md 是否存在。
          </p>
        </div>
        <button
          type="button"
          onClick={() => void roadmapQuery.refetch()}
          className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border px-3 text-xs hover:bg-accent"
        >
          重新加载
        </button>
      </div>
    )
  }

  if (!doc.available) {
    return (
      <div className="flex h-64 flex-col items-center justify-center gap-3 rounded-2xl border border-dashed border-border bg-card/30 p-6 text-center">
        <Map size={26} className="text-muted-foreground/60" />
        <div className="space-y-1">
          <p className="text-sm font-medium text-foreground">未找到路线图</p>
          <p className="max-w-md text-xs text-muted-foreground">{doc.reason}</p>
        </div>
      </div>
    )
  }

  const active = doc.milestones.find((m) => m.id === doc.active_id) ?? doc.milestones[0]
  const others = doc.milestones.filter((m) => m.id !== active.id)

  const goIssues = (issue?: RoadmapIssueRef) => {
    if (issue?.task_id && onOpenTask) {
      onOpenTask(issue.task_id)
      return
    }
    if (issue) {
      void navigate({
        to: '/projects',
        search: { project: projectId, view: 'board', task: issue.task_id || String(issue.id) },
      })
      return
    }
    void navigate({
      to: '/kanban',
      search: {},
    })
  }

  return (
    <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-4 text-xs md:p-6">
      {/* 里程碑横条：…M(n-1) → Active（高亮）→ M(n+1)… */}
      <section className="space-y-2.5">
        <div className="flex flex-wrap items-center gap-2">
          <Map size={15} className="text-brand-300" />
          <h2 className="text-sm font-medium text-foreground">路线图 · {active.id} Active</h2>
          <span className="text-[11px] text-muted-foreground">
            解析自项目工作区 {doc.source}，Epic 进度实时关联工单库
          </span>
        </div>
        <div className="flex flex-col gap-2 sm:flex-row sm:items-stretch">
          {doc.milestones.map((ms) => (
            <MilestoneBar key={ms.id} ms={ms} isActive={ms.id === active.id} />
          ))}
        </div>
      </section>

      {/* Active 里程碑：Epic 卡片阵 */}
      <section className="space-y-2.5">
        <div className="flex flex-wrap items-center gap-2">
          <Layers size={14} className="text-brand-300" />
          <h3 className="text-xs font-medium text-foreground">
            {active.id} · 核心 Epic（{active.epics.length}）
          </h3>
          <span className="truncate text-[11px] text-muted-foreground">{active.title}</span>
        </div>
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2 xl:grid-cols-3">
          {active.epics.map((epic) => {
            const state = epicState(epic)
            const pct =
              epic.progress !== null ? Math.round(epic.progress * 100) : null
            const expanded = expandedEpic === epic.tag
            return (
              <div
                key={epic.tag}
                className={`overflow-hidden rounded-xl border bg-card/75 shadow-xs transition-all ${
                  expanded ? 'border-brand-500/45' : 'border-border hover:border-border-accent'
                }`}
              >
                <button
                  type="button"
                  onClick={() => setExpandedEpic(expanded ? null : epic.tag)}
                  className="flex w-full flex-col gap-2 p-3 text-left"
                >
                  <div className="flex min-w-0 items-center justify-between gap-2">
                    <span className="shrink-0 rounded bg-brand-500/15 px-1.5 py-0.5 font-mono text-[10.5px] font-semibold text-brand-300">
                      {epic.tag}
                    </span>
                    <span
                      className={`inline-flex shrink-0 items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] leading-none ${state.chip}`}
                    >
                      {state.icon}
                      {state.label}
                    </span>
                  </div>
                  <p
                    className="text-xs font-medium leading-snug text-foreground"
                    title={epic.title}
                  >
                    {epic.title}
                  </p>
                  <div className="space-y-1">
                    <div className="flex items-center justify-between text-[10.5px] text-muted-foreground">
                      <span>工单 {epic.done}/{epic.total}</span>
                      <span className="tabular-nums">{pct !== null ? `${pct}%` : '—'}</span>
                    </div>
                    <div className="h-1.5 overflow-hidden rounded-full bg-muted">
                      <div
                        className={`h-full rounded-full transition-all ${
                          pct === 100
                            ? 'bg-emerald-500'
                            : pct !== null && pct > 0
                              ? 'bg-brand-500'
                              : 'bg-transparent'
                        }`}
                        style={{ width: pct !== null ? `${pct}%` : '0%' }}
                      />
                    </div>
                  </div>
                </button>
                {expanded && (
                  <div className="border-t border-border bg-muted/25 p-3">
                    <p className="mb-2 line-clamp-4 whitespace-pre-line text-[10.5px] leading-relaxed text-muted-foreground">
                      {epic.description}
                    </p>
                    {epic.open_issues.length > 0 ? (
                      <ul className="space-y-1.5">
                        {epic.open_issues.map((issue) => (
                          <li key={issue.id}>
                            <button
                              type="button"
                              onClick={() => goIssues(issue)}
                              className="flex w-full items-center gap-1.5 rounded-md border border-border bg-background/80 px-2 py-1 text-left text-[10.5px] hover:border-border-accent hover:bg-accent"
                              title={`#${issue.id} · ${issue.title}`}
                            >
                              <span className="shrink-0 font-mono text-muted-foreground">
                                #{issue.id}
                              </span>
                              <span className="min-w-0 flex-1 truncate text-foreground">
                                {issue.title}
                              </span>
                              <span className="shrink-0 text-amber-400/90">{issue.status}</span>
                            </button>
                          </li>
                        ))}
                      </ul>
                    ) : (
                      <p className="text-[10.5px] text-muted-foreground">
                        该 Epic 暂无在途工单
                        {epic.total > 0 ? '（关联工单均已收口）' : ''}。
                      </p>
                    )}
                    <button
                      type="button"
                      onClick={() => goIssues()}
                      className="mt-2 inline-flex items-center gap-1 text-[10.5px] text-brand-300 hover:underline"
                    >
                      <ListChecks size={11} />
                      在全局任务看板查看全部
                    </button>
                  </div>
                )}
              </div>
            )
          })}
        </div>
      </section>

      {/* Active 里程碑：Exit Criteria */}
      <section className="space-y-2.5">
        <div className="flex flex-wrap items-center gap-2">
          <Target size={14} className="text-brand-300" />
          <h3 className="text-xs font-medium text-foreground">
            {active.id} · 收口验收标准（Exit Criteria · {active.exit_criteria.length}）
          </h3>
        </div>
        <ul className="space-y-1.5">
          {active.exit_criteria.map((ec, idx) => (
            <li
                key={`${idx}-${ec.text.slice(0, 12)}`}
                className="flex items-start gap-2 rounded-lg border border-border bg-card/50 px-3 py-2"
              >
                <span
                  className={`mt-0.5 shrink-0 ${
                    ec.marked_done ? 'text-emerald-400' : 'text-muted-foreground/50'
                  }`}
                >
                  <CircleCheckBig size={13} />
                </span>
                <p className="min-w-0 flex-1 text-[11px] leading-relaxed text-foreground/90">
                  {ec.text}
                </p>
                <span
                  className={`shrink-0 rounded px-1.5 py-0.5 text-[10px] leading-none ${
                    ec.marked_done
                      ? 'border border-emerald-500/40 bg-emerald-500/15 text-emerald-300'
                      : 'border border-border bg-muted/40 text-muted-foreground'
                  }`}
                >
                  {ec.marked_done ? '已达成' : '未达'}
                </span>
            </li>
          ))}
        </ul>
      </section>

      {/* 其余里程碑概览（收口评审链接 / Epic 折叠列表） */}
      {others.length > 0 && (
        <section className="space-y-2.5">
          <div className="flex flex-wrap items-center gap-2">
            <Flag size={14} className="text-muted-foreground" />
            <h3 className="text-xs font-medium text-foreground">其余里程碑</h3>
          </div>
          <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
            {others.map((ms) => (
              <div key={ms.id} className="rounded-xl border border-border bg-card/50 p-3">
                <div className="mb-1.5 flex items-center gap-2">
                  <span className="text-xs font-semibold text-foreground/90">{ms.id}</span>
                  <span
                    className={`inline-flex items-center rounded px-1 py-0.5 text-[10px] leading-none ${
                      (MS_STATUS_META[ms.status] ?? MS_STATUS_META.planned).chip
                    }`}
                  >
                    {(MS_STATUS_META[ms.status] ?? MS_STATUS_META.planned).label}
                  </span>
                  {ms.review && (
                    <span className="ml-auto truncate text-[10.5px] text-brand-300">
                      收口评审：{ms.review}
                    </span>
                  )}
                </div>
                <p className="mb-1.5 line-clamp-2 text-[11px] text-muted-foreground">
                  {ms.goal || ms.title}
                </p>
                <div className="flex flex-wrap gap-1">
                  {ms.epics.map((e) => (
                    <span
                      key={e.tag}
                      className={`rounded border px-1.5 py-0.5 font-mono text-[10px] ${
                        e.total > 0 && e.done >= e.total
                          ? 'border-emerald-500/30 text-emerald-300/90'
                          : 'border-border text-muted-foreground'
                      }`}
                      title={`${e.tag} ${e.title}（${e.done}/${e.total}）`}
                    >
                      {e.tag}
                      {e.total > 0 ? ` ${e.done}/${e.total}` : ''}
                    </span>
                  ))}
                </div>
              </div>
            ))}
          </div>
        </section>
      )}
    </div>
  )
}
