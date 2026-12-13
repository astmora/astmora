import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  BrainCircuit,
  ChevronDown,
  ChevronUp,
  Eye,
  GitBranch,
  Loader2,
  Square,
  X,
} from 'lucide-react'
import { useEffect, useRef, useState } from 'react'

import {
  getHubBrains,
  stopHubBrain,
  type HubBrainStatus,
  type HubBrainsStatusResponse,
  type HubForkStatus,
} from '@/api'

function isHubBrainsPayload(value: unknown): value is HubBrainsStatusResponse {
  return Boolean(
    value &&
      typeof value === 'object' &&
      Array.isArray((value as HubBrainsStatusResponse).brains),
  )
}

function summarizePillLabel(
  runningForksCount: number,
  runningBrainsCount: number,
  activeCount: number,
  queuedTotal: number,
  pendingEventsCount: number,
): string {
  const queueSuffix = queuedTotal > 0 ? ` · 排队 ${queuedTotal}` : ''
  if (runningForksCount > 0 && runningBrainsCount > 0) {
    return `${runningForksCount} 分支 + 后台运行中${queueSuffix}`
  }
  if (runningForksCount > 0) {
    return `${runningForksCount} 个上下文分支后台执行中${queueSuffix}`
  }
  if (runningBrainsCount > 0) {
    return `后台正在处理${queueSuffix}`
  }
  if (activeCount > 0) {
    return `${activeCount} 项后台处理中${queueSuffix}`
  }
  if (queuedTotal > 0) {
    return `后台 ${queuedTotal} 项指令排队中`
  }
  return `${pendingEventsCount} 条后台汇报待整理`
}

function sortBrainsForPopover(brains: HubBrainStatus[]): HubBrainStatus[] {
  return [...brains].sort((a, b) => {
    const ar = a.running ? 2 : a.queued_count > 0 ? 1 : 0
    const br = b.running ? 2 : b.queued_count > 0 ? 1 : 0
    return br - ar
  })
}

function selectForksForPopover(forks: HubForkStatus[]): HubForkStatus[] {
  const running = forks.filter((f) => f.running)
  const finished = forks.filter((f) => !f.running).slice(0, 5)
  return [...running, ...finished]
}

function forkBelongsToSession(
  fork: HubForkStatus,
  isMainSession: boolean,
  isBackBrainSession: boolean,
  normalizedSession: string,
  forkParentMap: Map<string, string>,
): boolean {
  const visited = new Set<string>([fork.session_id])
  let curParent = (fork.parent_session_id ?? '').trim()
  while (true) {
    if (curParent === 'brain-ops') {
      return isBackBrainSession || (isMainSession && fork.running)
    }
    if (!curParent || curParent === 'main' || curParent === 'user:intelligence-hub') {
      return isMainSession
    }
    if (curParent === normalizedSession) {
      return true
    }
    const nextParent = forkParentMap.get(curParent)
    if (nextParent === undefined || visited.has(curParent)) {
      return false
    }
    visited.add(curParent)
    curParent = nextParent
  }
}

export function HubBrainsFloatingPill({
  enabled,
  agentId = 'intelligence-hub',
  activeSessionId,
  onOpenBrain,
}: {
  enabled: boolean
  agentId?: string
  activeSessionId?: string
  onOpenBrain: (sessionId: string) => void
}) {
  const effectiveAgentId = agentId.trim() || 'intelligence-hub'
  const queryClient = useQueryClient()
  const [open, setOpen] = useState(false)
  const [actionError, setActionError] = useState('')
  const rootRef = useRef<HTMLDivElement>(null)

  const brainsQuery = useQuery({
    queryKey: ['hub-brains', effectiveAgentId],
    queryFn: () => getHubBrains(effectiveAgentId),
    enabled,
    staleTime: 5_000,
  })

  useEffect(() => {
    if (!enabled) {
      setOpen(false)
      return
    }
    const onSignal = (ev: Event) => {
      const detail = (ev as CustomEvent<unknown>).detail
      if (isHubBrainsPayload(detail)) {
        const payloadAgentId = detail.agent_id?.trim() || 'intelligence-hub'
        if (payloadAgentId === effectiveAgentId) {
          queryClient.setQueryData(['hub-brains', effectiveAgentId], detail)
        }
      } else {
        void queryClient.invalidateQueries({ queryKey: ['hub-brains', effectiveAgentId] })
      }
    }
    window.addEventListener('astmora:hub-brains', onSignal)
    return () => window.removeEventListener('astmora:hub-brains', onSignal)
  }, [enabled, effectiveAgentId, queryClient])

  useEffect(() => {
    setOpen(false)
  }, [activeSessionId, effectiveAgentId])

  useEffect(() => {
    if (!open) return
    const onPointerDown = (ev: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(ev.target as Node)) {
        setOpen(false)
      }
    }
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') {
        setOpen(false)
      }
    }
    document.addEventListener('mousedown', onPointerDown)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('mousedown', onPointerDown)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [open])

  const stopMutation = useMutation({
    mutationFn: (brainId: string) =>
      stopHubBrain(brainId, '用户通过后台浮标停止', effectiveAgentId),
    onMutate: () => setActionError(''),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['hub-brains', effectiveAgentId] })
      void queryClient.invalidateQueries({ queryKey: ['hub-autonomy'] })
    },
    onError: (err) => {
      setActionError(err instanceof Error ? err.message : '停止执行脑失败')
    },
  })

  const data = brainsQuery.data
  const allBrains = data?.brains ?? []
  const allForks = data?.forks ?? []
  const allRecentMerges = data?.recent_merges ?? []
  const allSharedFacts = data?.shared_facts ?? []
  const allUnconsolidatedMerges = data?.unconsolidated_merges ?? 0

  const normalizedSession = (activeSessionId ?? '').trim()
  const isMainSession =
    !normalizedSession ||
    normalizedSession === 'main' ||
    normalizedSession === `user:${effectiveAgentId}`
  const isBackBrainSession = normalizedSession === 'brain-ops'
  const forkParentMap = new Map(
    allForks.map((f) => [f.session_id, (f.parent_session_id ?? '').trim()]),
  )

  const scopedForks = allForks.filter((f) =>
    forkBelongsToSession(f, isMainSession, isBackBrainSession, normalizedSession, forkParentMap),
  )
  const scopedBrains = isMainSession || isBackBrainSession ? allBrains : []
  const isHubScope = isMainSession || isBackBrainSession
  const recentMerges = isHubScope
    ? allRecentMerges
    : allRecentMerges.filter((m) => m.parent_session_id.trim() === normalizedSession)
  const sharedFacts = isHubScope ? allSharedFacts : []
  const unconsolidatedMerges = isHubScope ? allUnconsolidatedMerges : 0

  const runningForks = scopedForks.filter((f) => f.running)
  const runningBrains = scopedBrains.filter((b) => b.running)
  const activeCount = runningBrains.length + runningForks.length
  const queuedTotal = scopedBrains.reduce((acc, b) => acc + (b.queued_count ?? 0), 0)
  const pendingEventsCount = isMainSession ? (data?.pending_events_count ?? 0) : 0

  if (!enabled || (activeCount === 0 && queuedTotal === 0 && pendingEventsCount === 0)) {
    return null
  }

  const visibleForks = selectForksForPopover(scopedForks)
  const sortedBrains = sortBrainsForPopover(scopedBrains)
  const pillLabel = summarizePillLabel(
    runningForks.length,
    runningBrains.length,
    activeCount,
    queuedTotal,
    pendingEventsCount,
  )

  const hasSharedTelemetry =
    sharedFacts.length > 0 || recentMerges.length > 0 || unconsolidatedMerges > 0

  return (
    <div className="shrink-0 px-4 pb-1.5">
      <div ref={rootRef} className="relative mx-auto flex w-full max-w-[1440px] justify-center">
        {open && (
          <div
            role="dialog"
            data-native-overlay="menu"
            aria-label="中枢后台分支与后台队列状态"
            className="absolute bottom-full left-1/2 z-30 mb-2 w-[min(94vw,480px)] -translate-x-1/2 overflow-hidden rounded-xl border border-border-accent bg-popover text-popover-foreground shadow-[var(--shadow-popover)]"
          >
            <div className="flex items-center justify-between border-b border-border/70 px-3.5 py-2 text-xs">
              <div className="flex items-center gap-2 font-medium text-foreground">
                <BrainCircuit size={14} className="text-amber-500" />
                <span>
                  {isBackBrainSession
                    ? '后台并发分支与队列'
                    : isMainSession
                      ? '主窗口分支与后台队列'
                      : '当前窗口后台分支'}
                </span>
                <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] font-normal text-muted-foreground tabular-nums">
                  {scopedBrains.length > 0 ? `${activeCount} 运行 · ${queuedTotal} 排队` : `${activeCount} 运行`}
                </span>
              </div>
              <button
                type="button"
                aria-label="收起后台分支与队列状态面板"
                onClick={() => setOpen(false)}
                className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition hover:bg-accent hover:text-foreground"
              >
                <X size={13} strokeWidth={1.75} />
              </button>
            </div>

            {actionError ? (
              <div className="border-b border-destructive/20 bg-destructive/10 px-3.5 py-1.5 text-[11px] text-destructive">
                {actionError}
              </div>
            ) : null}

            <div className="max-h-72 divide-y divide-border/50 overflow-y-auto">
              {visibleForks.map((fork) => {
                const isCurrent = activeSessionId === fork.session_id
                const subtitle = fork.running
                  ? fork.goal
                  : fork.summary || fork.error || fork.goal
                const isStoppingThis =
                  stopMutation.isPending && stopMutation.variables === fork.session_id

                return (
                  <div
                    key={fork.session_id}
                    className={`flex items-center gap-2.5 px-3.5 py-2.5 text-xs ${
                      fork.running ? 'bg-accent/25' : ''
                    }`}
                  >
                    <span className="flex size-4 shrink-0 items-center justify-center">
                      {fork.running ? (
                        <Loader2
                          size={13}
                          strokeWidth={1.9}
                          className="animate-spin text-amber-500"
                        />
                      ) : fork.status === 'completed' ? (
                        <span className="size-2 rounded-full bg-emerald-500" />
                      ) : fork.status === 'failed' || fork.status === 'cancelled' ? (
                        <span className="size-2 rounded-full bg-destructive" />
                      ) : (
                        <span className="size-1.5 rounded-full bg-muted-foreground/45" />
                      )}
                    </span>

                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="inline-flex items-center gap-1 rounded bg-sky-500/12 px-1.5 py-0.5 text-[10.5px] font-medium text-sky-600 dark:text-sky-400">
                          <GitBranch size={11} strokeWidth={1.85} />
                          <span>{fork.label}</span>
                        </span>
                        {isCurrent ? (
                          <span className="rounded bg-muted px-1 py-0.5 text-[10px] text-muted-foreground">
                            当前窗口
                          </span>
                        ) : null}
                      </div>
                      <p
                        className="mt-0.5 truncate text-[11px] text-muted-foreground"
                        title={subtitle}
                      >
                        {subtitle}
                      </p>
                    </div>

                    <div className="flex shrink-0 items-center gap-1.5">
                      <button
                        type="button"
                        onClick={() => {
                          setOpen(false)
                          onOpenBrain(fork.session_id)
                        }}
                        className="inline-flex h-6.5 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] font-medium text-foreground transition hover:bg-accent"
                      >
                        <Eye size={11} strokeWidth={1.75} />
                        <span>看过程</span>
                      </button>
                      {fork.running ? (
                        <button
                          type="button"
                          disabled={isStoppingThis}
                          onClick={() => stopMutation.mutate(fork.session_id)}
                          className="inline-flex h-6.5 items-center gap-1 rounded-md border border-destructive/35 bg-destructive/10 px-2 text-[11px] font-medium text-destructive transition hover:bg-destructive/20 disabled:opacity-50"
                        >
                          <Square size={10} strokeWidth={2} />
                          <span>{isStoppingThis ? '停止中' : '停止'}</span>
                        </button>
                      ) : null}
                    </div>
                  </div>
                )
              })}

              {sortedBrains.map((brain) => {
                const isBusy = brain.running || brain.queued_count > 0
                const isCurrent = activeSessionId === brain.session_id
                const subtitle =
                  brain.active_directive?.title ||
                  (brain.running ? '正在执行指令…' : brain.goal || '空闲待命')
                const isStoppingThis =
                  stopMutation.isPending && stopMutation.variables === brain.session_id

                return (
                  <div
                    key={brain.session_id}
                    className={`flex items-center gap-2.5 px-3.5 py-2.5 text-xs ${
                      isBusy ? 'bg-accent/25' : ''
                    }`}
                  >
                    <span className="flex size-4 shrink-0 items-center justify-center">
                      {brain.running ? (
                        <Loader2
                          size={13}
                          strokeWidth={1.9}
                          className="animate-spin text-amber-500"
                        />
                      ) : brain.queued_count > 0 ? (
                        <span className="size-2 rounded-full bg-sky-500" />
                      ) : (
                        <span className="size-1.5 rounded-full bg-muted-foreground/45" />
                      )}
                    </span>

                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="font-medium text-foreground">{brain.label}</span>
                        {isCurrent ? (
                          <span className="rounded bg-muted px-1 py-0.5 text-[10px] text-muted-foreground">
                            当前窗口
                          </span>
                        ) : null}
                        {brain.queued_count > 0 ? (
                          <span className="rounded bg-sky-500/15 px-1.5 py-0.5 text-[10px] font-medium text-sky-600 dark:text-sky-400 tabular-nums">
                            +{brain.queued_count} 排队
                          </span>
                        ) : null}
                      </div>
                      <p
                        className="mt-0.5 truncate text-[11px] text-muted-foreground"
                        title={subtitle}
                      >
                        {subtitle}
                      </p>
                    </div>

                    <div className="flex shrink-0 items-center gap-1.5">
                      <button
                        type="button"
                        onClick={() => {
                          setOpen(false)
                          onOpenBrain(brain.session_id)
                        }}
                        className="inline-flex h-6.5 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] font-medium text-foreground transition hover:bg-accent"
                      >
                        <Eye size={11} strokeWidth={1.75} />
                        <span>看过程</span>
                      </button>
                      {isBusy ? (
                        <button
                          type="button"
                          disabled={isStoppingThis}
                          onClick={() => stopMutation.mutate(brain.session_id)}
                          className="inline-flex h-6.5 items-center gap-1 rounded-md border border-destructive/35 bg-destructive/10 px-2 text-[11px] font-medium text-destructive transition hover:bg-destructive/20 disabled:opacity-50"
                        >
                          <Square size={10} strokeWidth={2} />
                          <span>{isStoppingThis ? '停止中' : '停止'}</span>
                        </button>
                      ) : null}
                    </div>
                  </div>
                )
              })}
            </div>

            {pendingEventsCount > 0 || hasSharedTelemetry ? (
              <div className="space-y-0.5 border-t border-border/60 bg-muted/30 px-3.5 py-1.5 text-[11px] text-muted-foreground">
                {pendingEventsCount > 0 ? (
                  <div>{pendingEventsCount} 条回报待主脑空闲时自动汇总</div>
                ) : null}
                {hasSharedTelemetry ? (
                  <div className="tabular-nums">
                    共享记忆 {sharedFacts.length} 条 · 最近合并 {recentMerges.length} 次 · 待整理{' '}
                    {unconsolidatedMerges}/5
                  </div>
                ) : null}
              </div>
            ) : null}
          </div>
        )}

        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen((prev) => !prev)}
          className="inline-flex items-center gap-2 rounded-full border border-border-accent bg-card/95 px-3.5 py-1 text-xs font-medium text-foreground shadow-sm backdrop-blur transition hover:bg-accent/70"
        >
          {activeCount > 0 ? (
            <Loader2 size={12.5} strokeWidth={2} className="animate-spin text-amber-500" />
          ) : (
            <BrainCircuit size={12.5} strokeWidth={1.85} className="text-sky-500" />
          )}
          <span className="tabular-nums">{pillLabel}</span>
          {open ? (
            <ChevronDown size={13} strokeWidth={1.75} className="text-muted-foreground" />
          ) : (
            <ChevronUp size={13} strokeWidth={1.75} className="text-muted-foreground" />
          )}
        </button>
      </div>
    </div>
  )
}
