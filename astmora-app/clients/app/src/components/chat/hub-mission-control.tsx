import { useQuery } from '@tanstack/react-query'
import {
  Activity,
  ArrowUpRight,
  BrainCircuit,
  ChevronDown,
  ClipboardList,
  GitBranch,
  ShieldAlert,
  Square,
  Zap,
} from 'lucide-react'
import { useState } from 'react'

import { getAutonomyOverview } from '@/api'
import { openDecisionModal } from '@/components/decision-modal'
import { openHubConsole } from '@/components/home/hub-gatekeeper-dialog'
import { Face } from '@/face'
import { getWorkTaskCounts } from '@/lib/tasks-api'
import type { LiveSwarmAgentItem } from './live-swarm-pill'

export function HubMissionControl({
  hubName,
  liveItems,
  interruptedCount,
  resumingInterrupted,
  pendingDecisionCount,
  activeWorktreeCount,
  stoppingAgentId,
  onInspectAgent,
  onStopAgent,
  onResumeAllInterrupted,
  onOpenChanges,
  onOpenTasks,
}: {
  hubName: string
  liveItems: readonly LiveSwarmAgentItem[]
  interruptedCount: number
  resumingInterrupted: boolean
  pendingDecisionCount: number
  activeWorktreeCount: number
  stoppingAgentId?: string
  onInspectAgent: (agentId: string, sessionId?: string) => void
  onStopAgent: (agentId: string, sessionId?: string) => void
  onResumeAllInterrupted: () => void
  onOpenChanges: () => void
  onOpenTasks: () => void
}) {
  const [collapsed, setCollapsed] = useState(false)

  const taskCountsQuery = useQuery({
    queryKey: ['work-task-counts'],
    queryFn: () => getWorkTaskCounts().catch(() => null),
    staleTime: 15_000,
    retry: false,
  })
  const autonomyQuery = useQuery({
    queryKey: ['autonomy-overview'],
    queryFn: () => getAutonomyOverview().catch(() => null),
    staleTime: 30_000,
    retry: false,
  })

  const runningItems = liveItems.filter((item) => item.running)
  const evolutionCount =
    (autonomyQuery.data?.pending_proposals?.length ?? 0) +
    (autonomyQuery.data?.recently_executed_proposals?.length ?? 0)
  const taskAttentionCount = taskCountsQuery.data?.needs_attention ?? 0

  return (
    <section
      aria-label="中枢实时态势"
      className="shrink-0 border-b border-border/75 bg-panel/30"
    >
      <div className="flex items-center justify-between gap-2 px-3 py-2">
        <button
          type="button"
          aria-expanded={!collapsed}
          onClick={() => setCollapsed((v) => !v)}
          className="inline-flex min-w-0 items-center gap-1.5 text-left text-[12px] font-medium text-foreground transition-opacity hover:opacity-85"
        >
          <Activity size={13} strokeWidth={1.8} className="shrink-0 text-brand dark:text-brand-bright" />
          <span className="truncate">{hubName} · 指挥态势</span>
          <ChevronDown
            size={12}
            className={`shrink-0 text-muted-foreground transition-transform duration-150 ${
              collapsed ? '-rotate-90' : ''
            }`}
          />
        </button>
        <div className="flex shrink-0 items-center gap-1">
          <button
            type="button"
            onClick={() => openHubConsole('overview')}
            className="inline-flex h-6 items-center gap-1 rounded-md px-1.5 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
          >
            <BrainCircuit size={11.5} />
            <span>控制台</span>
          </button>
          <button
            type="button"
            onClick={onOpenTasks}
            className="inline-flex h-6 items-center gap-1 rounded-md px-1.5 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
          >
            <ClipboardList size={11.5} />
            <span>任务</span>
            {taskAttentionCount > 0 && (
              <span className="rounded bg-amber-500/18 px-1 text-[9.5px] font-medium text-amber-700 tabular-nums dark:text-amber-300">
                {taskAttentionCount}
              </span>
            )}
          </button>
        </div>
      </div>

      {!collapsed && (
        <div className="space-y-2.5 px-3 pb-3">
          {/* 4-column executive metrics */}
          <div className="grid grid-cols-4 gap-1.5">
            <div className="rounded-lg border border-border/65 bg-card/70 px-2 py-1.5">
              <div className="flex items-center gap-1 text-[10px] text-muted-foreground">
                <span
                  className={`size-1.5 rounded-full ${
                    runningItems.length > 0
                      ? 'animate-pulse bg-status-running'
                      : 'bg-muted-foreground/40'
                  }`}
                />
                <span>运行中</span>
              </div>
              <p className="mt-0.5 text-[15px] font-semibold tabular-nums text-foreground">
                {runningItems.length}
              </p>
            </div>

            <button
              type="button"
              onClick={() => openDecisionModal()}
              className={`rounded-lg border px-2 py-1.5 text-left transition-colors ${
                pendingDecisionCount > 0
                  ? 'border-amber-500/35 bg-amber-500/[0.08] hover:bg-amber-500/14'
                  : 'border-border/65 bg-card/70 hover:bg-accent/50'
              }`}
            >
              <div className="flex items-center gap-1 text-[10px] text-muted-foreground">
                <ShieldAlert
                  size={10}
                  className={pendingDecisionCount > 0 ? 'text-amber-500' : 'opacity-65'}
                />
                <span>待拍板</span>
              </div>
              <p
                className={`mt-0.5 text-[15px] font-semibold tabular-nums ${
                  pendingDecisionCount > 0
                    ? 'text-amber-600 dark:text-amber-400'
                    : 'text-foreground'
                }`}
              >
                {pendingDecisionCount}
              </p>
            </button>

            <button
              type="button"
              onClick={onOpenChanges}
              className={`rounded-lg border px-2 py-1.5 text-left transition-colors ${
                activeWorktreeCount > 0
                  ? 'border-brand/30 bg-brand/[0.07] hover:bg-brand/12'
                  : 'border-border/65 bg-card/70 hover:bg-accent/50'
              }`}
            >
              <div className="flex items-center gap-1 text-[10px] text-muted-foreground">
                <GitBranch
                  size={10}
                  className={activeWorktreeCount > 0 ? 'text-brand dark:text-brand-bright' : 'opacity-65'}
                />
                <span>待验收</span>
              </div>
              <p
                className={`mt-0.5 text-[15px] font-semibold tabular-nums ${
                  activeWorktreeCount > 0
                    ? 'text-brand dark:text-brand-bright'
                    : 'text-foreground'
                }`}
              >
                {activeWorktreeCount}
              </p>
            </button>

            <button
              type="button"
              onClick={() => openHubConsole('evolution')}
              className="rounded-lg border border-border/65 bg-card/70 px-2 py-1.5 text-left transition-colors hover:bg-accent/50"
            >
              <div className="flex items-center gap-1 text-[10px] text-muted-foreground">
                <BrainCircuit size={10} className="opacity-70" />
                <span>自优化</span>
              </div>
              <p className="mt-0.5 text-[15px] font-semibold tabular-nums text-foreground">
                {evolutionCount}
              </p>
            </button>
          </div>

          {/* Interrupted sessions banner inside Mission Control */}
          {interruptedCount > 0 && (
            <div className="flex items-center justify-between gap-2 rounded-lg border border-amber-500/25 bg-amber-500/[0.07] px-2.5 py-1.5 text-[11px]">
              <span className="flex min-w-0 items-center gap-1.5 text-amber-700 dark:text-amber-300">
                <Zap size={11.5} className="shrink-0" />
                <span className="truncate">{interruptedCount} 个任务因重启暂停</span>
              </span>
              <button
                type="button"
                disabled={resumingInterrupted}
                onClick={onResumeAllInterrupted}
                className="shrink-0 rounded-md bg-amber-500/20 px-2 py-0.5 text-[10.5px] font-medium text-amber-800 transition-colors hover:bg-amber-500/30 disabled:opacity-50 dark:text-amber-200"
              >
                {resumingInterrupted ? '续跑中…' : '一键续跑'}
              </button>
            </div>
          )}

          {/* Live running specialist roster */}
          {runningItems.length > 0 ? (
            <div className="space-y-1">
              <p className="px-0.5 text-[10.5px] font-medium text-muted-foreground">
                正在执行的专家（{runningItems.length}）
              </p>
              <div className="space-y-1">
                {runningItems.slice(0, 5).map((item) => (
                  <div
                    key={item.agentId}
                    className="flex items-center gap-2 rounded-lg border border-border/60 bg-card/65 px-2 py-1.5"
                  >
                    <Face name={item.label} seed={item.agentId} className="size-5.5 shrink-0 text-[9px]" />
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-[11.5px] font-medium text-foreground">
                        {item.label}
                      </p>
                      <p className="truncate text-[10.5px] text-status-running/90">
                        {item.actionText || '运行中…'}
                      </p>
                    </div>
                    <button
                      type="button"
                      onClick={() => onInspectAgent(item.agentId, item.sessionId)}
                      className="inline-flex h-5.5 shrink-0 items-center gap-0.5 rounded bg-muted px-1.5 text-[10.5px] text-foreground transition-colors hover:bg-accent"
                    >
                      <span>旁观</span>
                      <ArrowUpRight size={10} />
                    </button>
                    <button
                      type="button"
                      aria-label={`停止 ${item.label}`}
                      title={`停止 ${item.label}`}
                      disabled={stoppingAgentId === item.agentId}
                      onClick={() => onStopAgent(item.agentId, item.sessionId)}
                      className="inline-flex size-5.5 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-destructive/12 hover:text-destructive disabled:opacity-40"
                    >
                      <Square size={9.5} strokeWidth={2} />
                    </button>
                  </div>
                ))}
              </div>
            </div>
          ) : (
            <p className="rounded-lg border border-dashed border-border/60 px-2.5 py-2 text-center text-[11px] text-muted-foreground/75">
              全网专家当前均处于待命状态
            </p>
          )}
        </div>
      )}
    </section>
  )
}
