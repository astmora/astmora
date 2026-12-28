import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  AlertTriangle,
  ArrowUpRight,
  Bot,
  CheckCircle2,
  ClipboardList,
  GitBranch,
  Loader2,
  MessageSquare,
} from 'lucide-react'
import { useEffect } from 'react'

import {
  listWorkTasks,
  WORK_TASKS_UPDATED_EVENT,
  type WorkTaskListItem,
} from '@/lib/tasks-api'

function executorShortLabel(kind: string, targetAgent: string): string {
  if (kind === 'ephemeral_window') return '临时窗口'
  if (kind === 'delegate_agent') return targetAgent ? `智能体·${targetAgent}` : '委派智能体'
  return '当前窗口'
}

function statusPillMeta(status: string): { label: string; cls: string } {
  switch (status) {
    case 'review':
      return {
        label: '待验收',
        cls: 'border-emerald-500/35 bg-emerald-500/12 text-emerald-700 dark:text-emerald-300',
      }
    case 'running':
      return {
        label: '进行中',
        cls: 'border-brand/30 bg-brand/10 text-brand dark:text-brand-bright',
      }
    case 'blocked':
      return {
        label: '受阻/待确认',
        cls: 'border-amber-500/35 bg-amber-500/12 text-amber-700 dark:text-amber-300',
      }
    case 'done':
      return {
        label: '已完成',
        cls: 'border-border bg-muted/60 text-muted-foreground',
      }
    default:
      return {
        label: '待开始',
        cls: 'border-border bg-muted/50 text-muted-foreground',
      }
  }
}

export function SessionTasksStrip({
  agentId,
  sessionId,
  onOpenSession,
}: {
  agentId: string
  sessionId: string
  onOpenSession?: (agentId: string, sessionId: string) => void
}) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const enabled = Boolean(agentId && sessionId)

  const tasksQuery = useQuery({
    queryKey: ['session-work-tasks', agentId, sessionId],
    queryFn: () => listWorkTasks({ session_id: sessionId, status: 'active', limit: 4 }),
    enabled,
    staleTime: 10_000,
    refetchInterval: 20_000,
    retry: false,
  })

  useEffect(() => {
    if (!enabled) return
    const onUpdated = () => {
      void queryClient.invalidateQueries({ queryKey: ['session-work-tasks', agentId, sessionId] })
    }
    window.addEventListener(WORK_TASKS_UPDATED_EVENT, onUpdated)
    return () => window.removeEventListener(WORK_TASKS_UPDATED_EVENT, onUpdated)
  }, [agentId, enabled, queryClient, sessionId])

  const items: WorkTaskListItem[] = tasksQuery.data?.items ?? []
  if (!enabled || items.length === 0) return null

  return (
    <div className="shrink-0 px-4 pb-1.5">
      <div className="mx-auto flex w-full max-w-[1440px] flex-wrap items-center justify-center gap-1.5">
        {items.slice(0, 3).map((item) => {
          const meta = statusPillMeta(item.status)
          const progress =
            item.steps_total > 0 ? `${item.steps_done}/${item.steps_total}` : item.status
          const step = item.active_step
          return (
            <div
              key={item.id}
              className="flex max-w-full items-center gap-2 rounded-xl border border-border/80 bg-card/90 px-2.5 py-1.5 text-[11.5px] shadow-xs backdrop-blur-sm"
            >
              <button
                type="button"
                onClick={() =>
                  void navigate({ to: '/tasks', search: { id: item.id } as never })
                }
                className="flex min-w-0 items-center gap-1.5 text-left transition-opacity hover:opacity-85"
                title={`查看任务卡 ${item.code}：${item.title}`}
              >
                {item.status === 'running' ? (
                  <Loader2 size={12.5} className="shrink-0 animate-spin text-brand" />
                ) : item.status === 'review' ? (
                  <CheckCircle2 size={12.5} className="shrink-0 text-emerald-500" />
                ) : item.status === 'blocked' ? (
                  <AlertTriangle size={12.5} className="shrink-0 text-amber-500" />
                ) : (
                  <ClipboardList size={12.5} className="shrink-0 text-muted-foreground" />
                )}
                <span className="shrink-0 font-mono text-[10.5px] text-muted-foreground">
                  {item.code}
                </span>
                <span className="max-w-[180px] truncate font-medium text-foreground">
                  {item.title}
                </span>
                <span
                  className={`shrink-0 rounded-full border px-1.5 py-0.5 text-[10px] font-medium tabular-nums ${meta.cls}`}
                >
                  {meta.label} {progress}
                </span>
              </button>

              {step ? (
                <span className="hidden items-center gap-1 truncate border-l border-border/70 pl-2 text-[10.5px] text-muted-foreground sm:inline-flex">
                  {step.executor_kind === 'ephemeral_window' ? (
                    <GitBranch size={11} className="shrink-0 text-sky-500" />
                  ) : step.executor_kind === 'delegate_agent' ? (
                    <Bot size={11} className="shrink-0 text-violet-500" />
                  ) : (
                    <MessageSquare size={11} className="shrink-0" />
                  )}
                  <span className="max-w-[140px] truncate">
                    #{step.seq} {step.title}
                  </span>
                  <span className="rounded bg-muted px-1 py-0.5 text-[9.5px]">
                    {executorShortLabel(step.executor_kind, step.target_agent_id)}
                  </span>
                  {step.bound_session_id &&
                  step.bound_session_id !== sessionId &&
                  onOpenSession ? (
                    <button
                      type="button"
                      onClick={() =>
                        onOpenSession(
                          step.target_agent_id || item.owner_agent_id || agentId,
                          step.bound_session_id!,
                        )
                      }
                      className="inline-flex items-center gap-0.5 rounded px-1 py-0.5 text-[10px] text-brand hover:bg-brand/10"
                      title="跳转到该步骤执行窗口"
                    >
                      <span>进入</span>
                      <ArrowUpRight size={10} />
                    </button>
                  ) : null}
                </span>
              ) : null}
            </div>
          )
        })}
      </div>
    </div>
  )
}
