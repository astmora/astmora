import { ArrowUpRight, ChevronDown, ClipboardList, ShieldAlert, Square } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'

import { Face } from '@/face'

export type LiveSwarmAgentItem = {
  agentId: string
  label: string
  running: boolean
  pendingDecision: boolean
  actionText?: string
  sessionId?: string
}

export function LiveSwarmPill({
  items,
  stoppingAgentId,
  onInspectAgent,
  onStopAgent,
  onOpenDecisions,
  onOpenTasks,
}: {
  items: readonly LiveSwarmAgentItem[]
  stoppingAgentId?: string
  onInspectAgent: (agentId: string, sessionId?: string) => void
  onStopAgent: (agentId: string, sessionId?: string) => void
  onOpenDecisions: () => void
  onOpenTasks: () => void
}) {
  const [open, setOpen] = useState(false)
  const rootRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    if (!open) return
    const onPointerDown = (ev: PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(ev.target as Node)) {
        setOpen(false)
      }
    }
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') setOpen(false)
    }
    window.addEventListener('pointerdown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    return () => {
      window.removeEventListener('pointerdown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
    }
  }, [open])

  if (items.length === 0) return null

  const runningItems = items.filter((item) => item.running)
  const pendingItems = items.filter((item) => !item.running && item.pendingDecision)
  const hasRunning = runningItems.length > 0
  const hasPending = pendingItems.length > 0

  const pillLabel = hasRunning
    ? runningItems.length === 1
      ? `${runningItems[0]!.label} 运行中`
      : `${runningItems.length} 个专家运行中`
    : `${pendingItems.length} 项待审批`

  return (
    <div ref={rootRef} className="relative hidden shrink-0 lg:flex">
      <button
        type="button"
        aria-haspopup="dialog"
        aria-expanded={open}
        title="查看后台运行与待审批智能体"
        onClick={() => setOpen((v) => !v)}
        className={`inline-flex h-6.5 max-w-[220px] items-center gap-1.5 rounded-full border px-2.5 text-[11px] font-medium transition-colors ${
          hasRunning
            ? 'border-status-running/25 bg-status-running/[0.08] text-status-running hover:bg-status-running/15'
            : 'border-amber-500/30 bg-amber-500/10 text-amber-700 hover:bg-amber-500/18 dark:text-amber-300'
        }`}
      >
        <span
          className={`size-1.5 shrink-0 animate-pulse rounded-full ${
            hasRunning ? 'bg-status-running' : 'bg-amber-500'
          }`}
          aria-hidden
        />
        <span className="truncate">{pillLabel}</span>
        {hasRunning && hasPending && (
          <span className="shrink-0 rounded-full bg-amber-500/20 px-1.5 py-px text-[10px] text-amber-700 tabular-nums dark:text-amber-300">
            {pendingItems.length} 待审
          </span>
        )}
        <ChevronDown
          size={11}
          strokeWidth={1.8}
          className={`shrink-0 opacity-75 transition-transform duration-150 ${open ? 'rotate-180' : ''}`}
        />
      </button>

      {open && (
        <div
          role="dialog"
          aria-label="多智能体实时态势"
          data-native-overlay="menu"
          onContextMenu={(ev) => ev.preventDefault()}
          className="absolute right-0 top-full z-50 mt-1.5 w-[320px] overflow-hidden rounded-2xl border border-border-accent/90 bg-popover text-popover-foreground shadow-[var(--shadow-popover)]"
        >
          <div className="flex items-center justify-between border-b border-border/70 px-3 py-2">
            <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
              <span
                className={`size-1.5 rounded-full ${
                  hasRunning ? 'animate-pulse bg-status-running' : 'bg-amber-500'
                }`}
                aria-hidden
              />
              <span>多智能体实时态势</span>
            </div>
            <span className="text-[10.5px] text-muted-foreground tabular-nums">
              {runningItems.length} 运行 · {pendingItems.length} 待审
            </span>
          </div>

          <div className="max-h-72 divide-y divide-border/50 overflow-y-auto">
            {runningItems.map((item) => (
              <div
                key={`run:${item.agentId}`}
                className="flex items-center gap-2.5 px-3 py-2 transition-colors hover:bg-accent/45"
              >
                <span className="relative shrink-0">
                  <Face name={item.label} seed={item.agentId} className="size-6.5 text-[10px]" />
                  <span className="absolute -right-0.5 -bottom-0.5 size-2 rounded-full bg-status-running ring-[1.5px] ring-popover" />
                </span>
                <div className="min-w-0 flex-1">
                  <p className="truncate text-xs font-medium text-foreground">{item.label}</p>
                  <p className="truncate text-[11px] text-status-running/90">
                    {item.actionText || '正在执行任务…'}
                  </p>
                </div>
                <div className="flex shrink-0 items-center gap-1">
                  <button
                    type="button"
                    onClick={() => {
                      setOpen(false)
                      onInspectAgent(item.agentId, item.sessionId)
                    }}
                    className="inline-flex h-6 items-center gap-0.5 rounded-md bg-muted px-2 text-[11px] font-medium text-foreground transition-colors hover:bg-accent"
                  >
                    <span>旁观</span>
                    <ArrowUpRight size={11} />
                  </button>
                  <button
                    type="button"
                    aria-label={`停止 ${item.label}`}
                    title={`停止 ${item.label}`}
                    disabled={stoppingAgentId === item.agentId}
                    onClick={() => onStopAgent(item.agentId, item.sessionId)}
                    className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-destructive/12 hover:text-destructive disabled:opacity-40"
                  >
                    <Square size={10.5} strokeWidth={2} />
                  </button>
                </div>
              </div>
            ))}

            {pendingItems.map((item) => (
              <div
                key={`pend:${item.agentId}`}
                className="flex items-center gap-2.5 px-3 py-2 transition-colors hover:bg-accent/45"
              >
                <span className="relative shrink-0">
                  <Face name={item.label} seed={item.agentId} className="size-6.5 text-[10px]" />
                  <span className="absolute -right-0.5 -bottom-0.5 size-2 rounded-full bg-amber-500 ring-[1.5px] ring-popover" />
                </span>
                <div className="min-w-0 flex-1">
                  <p className="truncate text-xs font-medium text-foreground">{item.label}</p>
                  <p className="truncate text-[11px] text-amber-600 dark:text-amber-400">
                    等待审批或确认
                  </p>
                </div>
                <button
                  type="button"
                  onClick={() => {
                    setOpen(false)
                    onInspectAgent(item.agentId, item.sessionId)
                  }}
                  className="inline-flex h-6 shrink-0 items-center gap-1 rounded-md bg-amber-500/15 px-2 text-[11px] font-medium text-amber-700 transition-colors hover:bg-amber-500/25 dark:text-amber-300"
                >
                  <ShieldAlert size={11} />
                  <span>处理</span>
                </button>
              </div>
            ))}
          </div>

          <div className="flex items-center justify-between gap-2 border-t border-border/70 bg-muted/25 px-3 py-1.5">
            {hasPending ? (
              <button
                type="button"
                onClick={() => {
                  setOpen(false)
                  onOpenDecisions()
                }}
                className="inline-flex items-center gap-1 text-[11px] font-medium text-amber-600 hover:underline dark:text-amber-400"
              >
                <ShieldAlert size={11.5} />
                <span>打开审批中心</span>
              </button>
            ) : (
              <span className="text-[10.5px] text-muted-foreground">全局专家协作实时同步</span>
            )}
            <button
              type="button"
              onClick={() => {
                setOpen(false)
                onOpenTasks()
              }}
              className="inline-flex items-center gap-1 text-[11px] text-muted-foreground transition-colors hover:text-foreground"
            >
              <ClipboardList size={11.5} />
              <span>任务中心</span>
            </button>
          </div>
        </div>
      )}
    </div>
  )
}
