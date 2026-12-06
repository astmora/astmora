import {
  ArrowDown,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Circle,
  Clock,
  TerminalSquare,
  XCircle,
} from 'lucide-react'
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'

import type { BoardDag, DagNode, DagNodeStatus } from '@/api'

type EdgeLine = {
  id: string
  d: string
  active: boolean
  done: boolean
}

function formatClock(iso?: string): string {
  if (!iso) return ''
  const dt = new Date(iso)
  if (Number.isNaN(dt.getTime())) return ''
  return dt.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit', hour12: false })
}

function formatDuration(startedAt?: string, finishedAt?: string): string {
  if (!startedAt) return ''
  const s = new Date(startedAt).getTime()
  const e = finishedAt ? new Date(finishedAt).getTime() : Date.now()
  if (Number.isNaN(s) || Number.isNaN(e) || e < s) return ''
  const sec = Math.floor((e - s) / 1000)
  if (sec < 60) return `${sec}s`
  const min = Math.floor(sec / 60)
  if (min < 60) return `${min}m`
  return `${Math.floor(min / 60)}h${min % 60}m`
}

function computeTopologicalLayers(nodes: DagNode[]): DagNode[][] {
  const byId = new Map<string, DagNode>()
  for (const n of nodes) byId.set(n.id, n)

  const depth = new Map<string, number>()
  const visiting = new Set<string>()

  const getDepth = (id: string): number => {
    const cached = depth.get(id)
    if (cached !== undefined) return cached
    if (visiting.has(id)) return 0
    visiting.add(id)
    const node = byId.get(id)
    let d = 0
    if (node) {
      for (const dep of node.depends_on) {
        if (byId.has(dep)) {
          d = Math.max(d, getDepth(dep) + 1)
        }
      }
    }
    visiting.delete(id)
    depth.set(id, d)
    return d
  }

  let maxLayer = 0
  for (const n of nodes) {
    maxLayer = Math.max(maxLayer, getDepth(n.id))
  }

  const layers: DagNode[][] = Array.from({ length: maxLayer + 1 }, () => [])
  for (const n of nodes) {
    layers[getDepth(n.id)].push(n)
  }
  return layers.filter((l) => l.length > 0)
}

function nodeStatusMeta(status: DagNodeStatus): {
  label: string
  dotClass: string
  borderClass: string
  badgeClass: string
} {
  switch (status) {
    case 'running':
      return {
        label: '进行中',
        dotClass: 'bg-amber-400 animate-pulse',
        borderClass: 'border-amber-500/45 bg-amber-500/[0.06]',
        badgeClass: 'text-amber-300',
      }
    case 'completed':
      return {
        label: '已结束',
        dotClass: 'bg-emerald-400',
        borderClass: 'border-emerald-500/30 bg-emerald-500/[0.04]',
        badgeClass: 'text-emerald-300',
      }
    case 'failed':
      return {
        label: '失败',
        dotClass: 'bg-rose-400',
        borderClass: 'border-rose-500/40 bg-rose-500/[0.06]',
        badgeClass: 'text-rose-300',
      }
    case 'ready':
      return {
        label: '未开始',
        dotClass: 'bg-sky-400',
        borderClass: 'border-border/80 bg-card/80',
        badgeClass: 'text-sky-300',
      }
    case 'cancelled':
      return {
        label: '已取消',
        dotClass: 'bg-muted-foreground/50',
        borderClass: 'border-border/40 bg-muted/20 opacity-65',
        badgeClass: 'text-muted-foreground',
      }
    default:
      return {
        label: '待上游',
        dotClass: 'bg-muted-foreground/45',
        borderClass: 'border-border/50 bg-background/40 opacity-85',
        badgeClass: 'text-muted-foreground',
      }
  }
}

export function DagGraphCard({
  dag,
  compact = false,
  onInspectWindow,
}: {
  dag: BoardDag
  compact?: boolean
  onInspectWindow?: (agentId: string, sessionId: string) => void
}) {
  const layers = useMemo(() => computeTopologicalLayers(dag.nodes), [dag.nodes])
  const nodeTitleById = useMemo(
    () => new Map(dag.nodes.map((n) => [n.id, n.title])),
    [dag.nodes],
  )
  const [expandedNodes, setExpandedNodes] = useState<Record<string, boolean>>({})
  const containerRef = useRef<HTMLDivElement | null>(null)
  const nodeRefs = useRef<Map<string, HTMLDivElement>>(new Map())
  const [edges, setEdges] = useState<EdgeLine[]>([])
  const [canvasSize, setCanvasSize] = useState({ w: 0, h: 0 })

  const doneCount = dag.nodes.filter((n) => n.status === 'completed').length
  const runningCount = dag.nodes.filter((n) => n.status === 'running').length
  const isArchived = dag.status === 'archived'

  const toggleNode = (nodeId: string) => {
    setExpandedNodes((prev) => ({ ...prev, [nodeId]: !prev[nodeId] }))
  }

  const recomputeEdges = () => {
    if (compact) return
    const root = containerRef.current
    if (!root) return
    const rootRect = root.getBoundingClientRect()
    const byId = new Map(dag.nodes.map((n) => [n.id, n]))
    const nextEdges: EdgeLine[] = []

    for (const child of dag.nodes) {
      const childEl = nodeRefs.current.get(child.id)
      if (!childEl) continue
      const cRect = childEl.getBoundingClientRect()
      for (const depId of child.depends_on) {
        const parentEl = nodeRefs.current.get(depId)
        const parentNode = byId.get(depId)
        if (!parentEl) continue
        const pRect = parentEl.getBoundingClientRect()

        const x1 = pRect.right - rootRect.left
        const y1 = pRect.top - rootRect.top + pRect.height / 2
        const x2 = cRect.left - rootRect.left
        const y2 = cRect.top - rootRect.top + cRect.height / 2
        const dx = Math.max(18, Math.abs(x2 - x1) * 0.5)
        const d = `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`

        const done = parentNode?.status === 'completed' && child.status === 'completed'
        const active =
          parentNode?.status === 'completed' &&
          (child.status === 'running' || child.status === 'ready')
        nextEdges.push({ id: `${depId}->${child.id}`, d, active, done })
      }
    }

    setCanvasSize({ w: rootRect.width, h: rootRect.height })
    setEdges(nextEdges)
  }

  useLayoutEffect(() => {
    recomputeEdges()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dag, compact, expandedNodes])

  useEffect(() => {
    if (compact) return
    const root = containerRef.current
    if (!root || typeof ResizeObserver === 'undefined') return
    const ro = new ResizeObserver(() => recomputeEdges())
    ro.observe(root)
    return () => ro.disconnect()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dag, compact])

  const renderNodeCard = (node: DagNode) => {
    const meta = nodeStatusMeta(node.status)
    const winAgent = node.window_agent_id || dag.owner_agent_id
    const winSession = node.window_session_id || ''
    const dur = formatDuration(node.started_at, node.finished_at)
    const hasDetails = Boolean(node.detail || node.result_summary)
    const isOpen = Boolean(expandedNodes[node.id])

    return (
      <div
        key={node.id}
        ref={(el) => {
          if (el) nodeRefs.current.set(node.id, el)
          else nodeRefs.current.delete(node.id)
        }}
        className={`rounded-lg border px-2.5 py-2 transition-colors ${meta.borderClass}`}
      >
        {/* Title row: full readable text (wraps cleanly, never truncated to 3 chars) */}
        <div
          onClick={hasDetails ? () => toggleNode(node.id) : undefined}
          className={`flex items-start justify-between gap-2 ${hasDetails ? 'cursor-pointer' : ''}`}
        >
          <div className="flex min-w-0 flex-1 items-start gap-1.5">
            <span className={`mt-1.5 size-1.5 shrink-0 rounded-full ${meta.dotClass}`} />
            <span className="break-words text-[12px] font-medium leading-snug text-foreground">
              {node.title}
            </span>
          </div>
          <div className="flex shrink-0 items-center gap-1 pt-0.5">
            <span className={`text-[10px] whitespace-nowrap ${meta.badgeClass}`}>
              {meta.label}
            </span>
            {hasDetails ? (
              isOpen ? (
                <ChevronDown size={11} className="text-muted-foreground" />
              ) : (
                <ChevronRight size={11} className="text-muted-foreground" />
              )
            ) : null}
          </div>
        </div>

        {/* Bound execution window + timing + upstream deps */}
        <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-[10.5px] text-muted-foreground">
          {winSession ? (
            <button
              type="button"
              onClick={() => onInspectWindow?.(winAgent, winSession)}
              title={`查看执行窗口 ${winAgent} / ${winSession}`}
              className="inline-flex max-w-full items-center gap-1 rounded bg-muted/75 px-1.5 py-0.5 font-mono text-[10px] text-foreground/90 transition-colors hover:bg-primary/20 hover:text-primary"
            >
              <TerminalSquare size={10} className="shrink-0" />
              <span className="truncate">{winSession}</span>
            </button>
          ) : (
            <span className="inline-flex items-center gap-1 text-[10px] text-muted-foreground/75">
              <Circle size={9} />
              未分配窗口
            </span>
          )}

          {node.started_at ? (
            <span className="inline-flex items-center gap-0.5 font-mono text-[10px]">
              <Clock size={9} />
              {formatClock(node.started_at)}
              {node.finished_at ? `→${formatClock(node.finished_at)}` : ''}
              {dur ? ` (${dur})` : ''}
            </span>
          ) : null}

          {compact && node.depends_on.length > 0 ? (
            <span className="rounded bg-muted/50 px-1 py-0.5 text-[9.5px] text-muted-foreground">
              依赖 {node.depends_on.map((d) => nodeTitleById.get(d)?.slice(0, 8) || d).join('、')}
            </span>
          ) : null}
        </div>

        {/* Inline detail / result summary (expandable on click; short summary shown when completed) */}
        {isOpen && node.detail ? (
          <p className="mt-1.5 whitespace-pre-wrap break-words rounded bg-background/55 px-2 py-1.5 text-[11px] leading-relaxed text-muted-foreground">
            {node.detail}
          </p>
        ) : null}

        {node.result_summary && (isOpen || !compact) ? (
          <p
            className={`mt-1 break-words text-[10.5px] leading-snug text-muted-foreground ${
              isOpen ? 'whitespace-pre-wrap' : 'line-clamp-2'
            }`}
          >
            {node.result_summary}
          </p>
        ) : null}

        {node.status === 'completed' ? (
          <div className="mt-1 flex items-center gap-1 text-[10px] text-emerald-400/80">
            <CheckCircle2 size={10} />
            <span>已结束</span>
          </div>
        ) : node.status === 'failed' ? (
          <div className="mt-1 flex items-center gap-1 text-[10px] text-rose-400/90">
            <XCircle size={10} />
            <span>执行失败</span>
          </div>
        ) : null}
      </div>
    )
  }

  return (
    <div
      className={`rounded-xl border transition-colors ${
        isArchived ? 'border-border/45 bg-muted/15' : 'border-border/75 bg-card/55'
      }`}
    >
      {/* DAG Header */}
      <div className="border-b border-border/50 px-3 py-2">
        <div className="flex items-start justify-between gap-2">
          <div className="flex min-w-0 flex-1 items-start gap-2">
            <span
              className={`mt-1.5 size-2 shrink-0 rounded-full ${
                isArchived
                  ? 'bg-emerald-400/70'
                  : runningCount > 0
                    ? 'bg-amber-400 animate-pulse'
                    : 'bg-sky-400'
              }`}
            />
            <h4 className="break-words text-[12.5px] font-medium leading-snug text-foreground">
              {dag.title}
            </h4>
          </div>
          <span className="shrink-0 rounded-full bg-muted/70 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
            {doneCount}/{dag.nodes.length}
          </span>
        </div>
        <div className="mt-0.5 flex flex-wrap items-center gap-2 text-[10px] text-muted-foreground">
          {!compact && dag.owner_agent_id ? (
            <span className="rounded bg-muted/75 px-1.5 py-0.5 font-mono text-[9.5px] text-foreground/85">
              {dag.owner_agent_id}
            </span>
          ) : null}
          <span className="font-mono">{dag.id}</span>
          {dag.started_at ? <span>开始 {formatClock(dag.started_at)}</span> : <span>未开始</span>}
          {dag.finished_at ? <span>结束 {formatClock(dag.finished_at)}</span> : null}
          {dag.archived_at ? (
            <span className="text-emerald-400/90">已归档 {formatClock(dag.archived_at)}</span>
          ) : null}
        </div>
      </div>

      {/* Compact mode: clean single-column topological stages so titles are 100% readable */}
      {compact ? (
        <div className="space-y-2 p-2.5">
          {layers.map((stageNodes, stageIdx) => (
            <div key={`${dag.id}-stage-${stageIdx}`} className="space-y-1.5">
              {stageIdx > 0 ? (
                <div className="flex items-center gap-1.5 py-0.5 text-[10px] text-muted-foreground/75">
                  <ArrowDown size={11} className="shrink-0" />
                  <span className="h-px flex-1 bg-border/50" />
                  {layers.length > 1 ? <span>阶段 {stageIdx + 1}</span> : null}
                </div>
              ) : layers.length > 1 || stageNodes.length > 1 ? (
                <div className="flex items-center justify-between text-[10px] text-muted-foreground/75">
                  <span>阶段 1</span>
                  {stageNodes.length > 1 ? <span>{stageNodes.length} 个并行</span> : null}
                </div>
              ) : null}
              <div
                className={
                  stageNodes.length > 1
                    ? 'space-y-1.5 border-l-2 border-border/60 pl-2'
                    : 'space-y-1.5'
                }
              >
                {stageNodes.map(renderNodeCard)}
              </div>
            </div>
          ))}
        </div>
      ) : (
        /* Full-screen /board mode: horizontal left -> right topological graph with SVG Bezier arrows */
        <div className="overflow-x-auto p-3.5">
          <div ref={containerRef} className="relative min-w-fit">
            {canvasSize.w > 0 && edges.length > 0 ? (
              <svg
                aria-hidden="true"
                width={canvasSize.w}
                height={canvasSize.h}
                className="pointer-events-none absolute inset-0 overflow-visible"
              >
                <defs>
                  <marker
                    id={`dag-arrow-default-${dag.id}`}
                    viewBox="0 0 8 8"
                    refX="6"
                    refY="4"
                    markerWidth="5"
                    markerHeight="5"
                    orient="auto"
                  >
                    <path d="M 0 1 L 7 4 L 0 7 z" fill="currentColor" className="text-border" />
                  </marker>
                  <marker
                    id={`dag-arrow-active-${dag.id}`}
                    viewBox="0 0 8 8"
                    refX="6"
                    refY="4"
                    markerWidth="5"
                    markerHeight="5"
                    orient="auto"
                  >
                    <path d="M 0 1 L 7 4 L 0 7 z" fill="currentColor" className="text-amber-400" />
                  </marker>
                  <marker
                    id={`dag-arrow-done-${dag.id}`}
                    viewBox="0 0 8 8"
                    refX="6"
                    refY="4"
                    markerWidth="5"
                    markerHeight="5"
                    orient="auto"
                  >
                    <path d="M 0 1 L 7 4 L 0 7 z" fill="currentColor" className="text-emerald-400/75" />
                  </marker>
                </defs>
                {edges.map((edge) => (
                  <path
                    key={edge.id}
                    d={edge.d}
                    fill="none"
                    stroke="currentColor"
                    strokeWidth={edge.active ? 1.75 : 1.35}
                    className={
                      edge.done
                        ? 'text-emerald-400/65'
                        : edge.active
                          ? 'text-amber-400/85'
                          : 'text-border/80'
                    }
                    markerEnd={
                      edge.done
                        ? `url(#dag-arrow-done-${dag.id})`
                        : edge.active
                          ? `url(#dag-arrow-active-${dag.id})`
                          : `url(#dag-arrow-default-${dag.id})`
                    }
                  />
                ))}
              </svg>
            ) : null}

            <div className="relative z-10 flex items-start gap-7">
              {layers.map((stageNodes, stageIdx) => (
                <div
                  key={`${dag.id}-stage-${stageIdx}`}
                  className="flex min-w-[235px] max-w-[275px] shrink-0 flex-col gap-2.5"
                >
                  {stageNodes.map(renderNodeCard)}
                </div>
              ))}
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
