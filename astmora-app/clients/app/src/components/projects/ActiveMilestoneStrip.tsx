import { useQuery } from '@tanstack/react-query'
import { ChevronDown, Map } from 'lucide-react'
import { useState } from 'react'

import { fetchProjectRoadmapApi } from '@/lib/project-api'

/**
 * 工单 #45 · M2-E1：工单看板顶部的「Active 里程碑」概览条。
 *
 * 数据源与项目工作台「路线图」页签同源（`/api/projects/:id/roadmap`，
 * 解析 ROADMAP.md + 实时关联工单聚合）。呈现在途工单看板，让人类
 * 不必翻 Markdown 也能知道当前推进到哪个里程碑、哪些 Epic 还没收口。
 * - 折叠态：一条细横条（M2 Active · E1 2/4 · E2 1/1 …）。
 * - 展开态：Epic 徽标 + 在途工单计数（点击工单号跳转详情）。
 * - 无 ROADMAP / 无关联项目：整条不渲染（零噪音）。
 */
export function ActiveMilestoneStrip({ projectId }: { projectId?: string | null }) {
  const [expanded, setExpanded] = useState(false)
  const roadmapQuery = useQuery({
    queryKey: ['project-roadmap', projectId],
    queryFn: () => fetchProjectRoadmapApi(projectId as string),
    enabled: Boolean(projectId),
    staleTime: 15_000,
    retry: 1,
  })

  const doc = roadmapQuery.data
  if (!projectId || !doc?.available || !doc.active_id) return null
  const active =
    doc.milestones.find((m) => m.id === doc.active_id) ??
    doc.milestones.find((m) => m.status === 'active')
  if (!active) return null

  const epicsInProgress = active.epics.filter((e) => e.total > 0 && e.done < e.total)
  const hasSignal = epicsInProgress.length > 0 || active.epics.length > 0

  return (
    <div className="border-b border-border bg-gradient-to-r from-brand-500/8 via-card to-card px-3 text-xs">
      <button
        type="button"
        onClick={() => setExpanded((v) => !v)}
        className="flex h-8 w-full items-center gap-2 text-left"
        aria-expanded={expanded}
      >
        <Map size={13} className="shrink-0 text-brand-300" />
        <span className="shrink-0 font-medium text-foreground">
          {active.id} · {active.status === 'active' ? 'Active' : '当前'}
        </span>
        <span className="hidden truncate text-muted-foreground md:inline" title={active.goal || active.title}>
          {active.goal || active.title}
        </span>
        <span className="ms-auto flex shrink-0 items-center gap-1.5">
          {active.epics.slice(0, 6).map((e) => (
            <span
              key={e.tag}
              className={`inline-flex items-center rounded px-1.5 py-0.5 font-mono text-[10px] leading-none ${
                e.total > 0 && e.done >= e.total
                  ? 'border border-emerald-500/40 bg-emerald-500/15 text-emerald-300'
                  : 'border border-border bg-muted/40 text-muted-foreground'
              }`}
              title={`${e.tag} ${e.title}（${e.done}/${e.total}）`}
            >
              {e.tag.replace(/^M\d+-/, '')} {e.done}/{e.total}
            </span>
          ))}
          {active.epics.length > 6 && (
            <span className="text-[10px] text-muted-foreground">+{active.epics.length - 6}</span>
          )}
          <ChevronDown
            size={13}
            className={`text-muted-foreground transition-transform ${expanded ? 'rotate-180' : ''}`}
          />
        </span>
      </button>
      {expanded && (
        <div className="space-y-1.5 pb-2.5">
          {hasSignal ? (
            <>
              {epicsInProgress.map((e) => (
                <div key={e.tag} className="flex items-start gap-2">
                  <span className="shrink-0 rounded bg-brand-500/15 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-brand-300">
                    {e.tag}
                  </span>
                  <span className="min-w-0 flex-1 truncate text-[11px] text-foreground/90" title={e.title}>
                    {e.title}
                  </span>
                  <span className="shrink-0 text-[10.5px] text-muted-foreground">
                    {e.open_issues.length > 0
                      ? `在途 ${e.open_issues.length}：${e.open_issues
                          .slice(0, 3)
                          .map((i) => `#${i.id}`)
                          .join(' ')}${e.open_issues.length > 3 ? '…' : ''}`
                      : '无在途工单'}
                  </span>
                </div>
              ))}
              {epicsInProgress.length === 0 && (
                <p className="text-[11px] text-muted-foreground">
                  当前里程碑所有已关联工单均已收口（Exit Criteria 验收见项目「路线图」页签）。
                </p>
              )}
              <p className="text-[10.5px] text-muted-foreground">
                解析自项目工作区 {doc.source}；完整 Epic / Exit Criteria 视图见 /projects →「路线图」。
              </p>
            </>
          ) : null}
        </div>
      )}
    </div>
  )
}
