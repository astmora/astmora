import { AlertTriangle, ChevronDown, ChevronUp, ShieldCheck, Sparkles, X } from 'lucide-react'
import { useEffect, useState } from 'react'

import {
  formatLeaseRemaining,
  projectViewportPointToPercent,
  projectViewportRectToPercent,
  shouldHandleHudApprovalShortcut,
  type BrowserAgentActionEvent,
  type BrowserTabLease,
} from '@/lib/browser-collab'

export function BrowserGhostHud({
  viewport,
  latestAction,
  actionTrail,
  pendingApproval,
  leaseBanner,
  resolvingApprovalId,
  onApprove,
  onReject,
  onRevokeLease,
}: {
  viewport: { width: number; height: number }
  latestAction: BrowserAgentActionEvent | null
  actionTrail: BrowserAgentActionEvent[]
  pendingApproval: BrowserAgentActionEvent | null
  leaseBanner?: BrowserTabLease | null
  resolvingApprovalId?: string | null
  onApprove?: (approvalId: string) => void
  onReject?: (approvalId: string) => void
  onRevokeLease?: (leaseId: string) => void
}) {
  const [trailOpen, setTrailOpen] = useState(false)
  const [nowMs, setNowMs] = useState(() => Date.now())

  // Update lease countdown & trigger ghost cursor fadeout smoothly
  useEffect(() => {
    const activeTimerNeeded = Boolean(leaseBanner) || Boolean(latestAction && !pendingApproval)
    if (!activeTimerNeeded) return
    setNowMs(Date.now())
    const id = window.setInterval(() => {
      setNowMs(Date.now())
    }, 1000)
    return () => window.clearInterval(id)
  }, [leaseBanner, latestAction, pendingApproval])

  // Keyboard shortcuts for high-risk approval (Space = approve, Escape = reject)
  useEffect(() => {
    const approvalId = pendingApproval?.approval_id
    if (!approvalId) return
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey) return
      if (!shouldHandleHudApprovalShortcut(document.activeElement as HTMLElement | null)) return
      if (e.code === 'Space' || e.key === ' ') {
        e.preventDefault()
        e.stopPropagation()
        onApprove?.(approvalId)
      } else if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        onReject?.(approvalId)
      }
    }
    window.addEventListener('keydown', onKeyDown, true)
    return () => window.removeEventListener('keydown', onKeyDown, true)
  }, [onApprove, onReject, pendingApproval?.approval_id])

  const displayAction = pendingApproval ?? latestAction
  const cursorFresh =
    Boolean(pendingApproval) ||
    (displayAction ? nowMs - displayAction.ts_ms < 3600 : false)
  const pointPct = cursorFresh
    ? projectViewportPointToPercent(displayAction?.x, displayAction?.y, viewport)
    : null
  const rectPct = cursorFresh
    ? projectViewportRectToPercent(displayAction?.rect, viewport)
    : null

  const showHighlightRing = Boolean(leaseBanner) || Boolean(pendingApproval)
  const isDanger = Boolean(pendingApproval) || displayAction?.risk_level === 'high'

  return (
    <div className="pointer-events-none absolute inset-0 z-20 overflow-hidden select-none">
      {/* Collaboration / High-Risk border glow */}
      {showHighlightRing && (
        <div
          className={`pointer-events-none absolute inset-0 transition-colors duration-200 ${
            pendingApproval
              ? 'ring-2 ring-inset ring-rose-500/80'
              : 'ring-2 ring-inset ring-violet-500/60'
          }`}
        />
      )}

      {/* Active Tab Lease banner */}
      {leaseBanner && (
        <div className="pointer-events-auto absolute top-2.5 left-1/2 z-30 flex max-w-[92%] -translate-x-1/2 items-center gap-2 rounded-full border border-violet-500/40 bg-slate-950/90 px-3 py-1 text-[11.5px] text-slate-100 shadow-lg backdrop-blur-md">
          <span className="size-2 shrink-0 rounded-full bg-violet-400 animate-pulse" />
          <Sparkles size={12} className="shrink-0 text-violet-300" />
          <span className="truncate font-medium">
            {leaseBanner.grantee_agent_id} 协作中（
            {leaseBanner.mode === 'interactive' ? '可操作此页' : '只读读屏'}）· 剩余{' '}
            {formatLeaseRemaining(leaseBanner.expires_at_ms, nowMs)}
          </span>
          {onRevokeLease && (
            <button
              type="button"
              onClick={() => onRevokeLease(leaseBanner.lease_id)}
              className="ml-1 inline-flex shrink-0 items-center gap-1 rounded-full bg-white/10 px-2 py-0.5 text-[11px] font-medium text-white transition-colors hover:bg-rose-500/80"
            >
              <X size={11} />
              收回控制权
            </button>
          )}
        </div>
      )}

      {/* Collapsible recent 5-action trail pill */}
      {actionTrail.length > 0 && (
        <div className="pointer-events-auto absolute top-2.5 right-2.5 z-30 flex flex-col items-end">
          <button
            type="button"
            onClick={() => setTrailOpen((v) => !v)}
            className="inline-flex max-w-[260px] items-center gap-1.5 rounded-full border border-border/70 bg-slate-950/85 px-2.5 py-1 text-[11px] text-slate-100 shadow-md backdrop-blur-md transition-colors hover:bg-slate-900"
          >
            <span
              className={`size-1.5 shrink-0 rounded-full ${
                pendingApproval
                  ? 'bg-rose-400 animate-pulse'
                  : actionTrail[0]?.status === 'running'
                    ? 'bg-violet-400 animate-pulse'
                    : 'bg-emerald-400'
              }`}
            />
            <span className="truncate">{actionTrail[0]?.label || 'Agent 操作'}</span>
            {trailOpen ? (
              <ChevronUp size={12} className="shrink-0 text-slate-400" />
            ) : (
              <ChevronDown size={12} className="shrink-0 text-slate-400" />
            )}
          </button>

          {trailOpen && (
            <div className="mt-1.5 w-64 rounded-lg border border-border/80 bg-slate-950/92 p-2 text-[11px] text-slate-200 shadow-xl backdrop-blur-md">
              <div className="mb-1 flex items-center justify-between text-[10.5px] text-slate-400">
                <span>最近 {actionTrail.length} 步 AI 动作</span>
                <span className="font-mono">{actionTrail[0]?.agent_id}</span>
              </div>
              <ul className="space-y-1">
                {actionTrail.map((step) => (
                  <li
                    key={`${step.seq}:${step.approval_id ?? ''}`}
                    className="flex items-center justify-between gap-2 rounded bg-white/5 px-2 py-1"
                  >
                    <span className="truncate">{step.label}</span>
                    <span
                      className={`shrink-0 text-[10px] ${
                        step.status === 'awaiting_approval'
                          ? 'text-amber-400'
                          : step.status === 'rejected'
                            ? 'text-rose-400'
                            : step.status === 'running'
                              ? 'text-violet-300'
                              : 'text-emerald-400'
                      }`}
                    >
                      {step.status === 'awaiting_approval'
                        ? '待确认'
                        : step.status === 'rejected'
                          ? '已拒绝'
                          : step.status === 'approved'
                            ? '已放行'
                            : step.status === 'running'
                              ? '执行中'
                              : '完成'}
                    </span>
                  </li>
                ))}
              </ul>
            </div>
          )}
        </div>
      )}

      {/* Target highlight box */}
      {rectPct && (
        <div
          style={{
            left: `${rectPct.leftPct}%`,
            top: `${rectPct.topPct}%`,
            width: `${rectPct.widthPct}%`,
            height: `${rectPct.heightPct}%`,
          }}
          className={`pointer-events-none absolute rounded transition-all duration-200 ${
            isDanger
              ? 'border-2 border-rose-500 bg-rose-500/15 shadow-[0_0_0_4px_rgba(244,63,94,0.22)] animate-pulse'
              : 'border-2 border-violet-500 bg-violet-500/12 shadow-[0_0_0_3px_rgba(124,58,237,0.2)]'
          }`}
        />
      )}

      {/* Gliding Ghost Pointer + Intent Pill */}
      {pointPct && displayAction && (
        <div
          style={{
            left: `${pointPct.leftPct}%`,
            top: `${pointPct.topPct}%`,
          }}
          className="pointer-events-none absolute z-20 transition-[left,top] duration-200 ease-out"
        >
          {/* Click ripple */}
          {(displayAction.action === 'click' || pendingApproval) && (
            <span
              className={`absolute -top-3.5 -left-3.5 size-7 rounded-full border-2 animate-ping ${
                isDanger ? 'border-rose-400/80' : 'border-violet-400/75'
              }`}
            />
          )}

          {/* Pointer SVG */}
          <svg
            width="22"
            height="22"
            viewBox="0 0 24 24"
            fill="none"
            className="-translate-x-0.5 -translate-y-0.5 drop-shadow-[0_3px_8px_rgba(0,0,0,0.45)]"
          >
            <path
              d="M4 3L20 11L12.5 13.2L9.8 20.5L4 3Z"
              fill={isDanger ? '#e11d48' : '#7c3aed'}
              stroke="#ffffff"
              strokeWidth="1.8"
              strokeLinejoin="round"
            />
          </svg>

          {/* Intent pill beside pointer */}
          <div
            className={`mt-0.5 ml-3 inline-flex max-w-[230px] items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-[11px] font-medium whitespace-nowrap text-white shadow-lg ${
              isDanger
                ? 'border-rose-400 bg-rose-950/95'
                : 'border-violet-400/80 bg-slate-950/90'
            }`}
          >
            <span className="truncate">{displayAction.label}</span>
          </div>
        </div>
      )}

      {/* High-risk action approval gate card */}
      {pendingApproval?.approval_id && (
        <div className="pointer-events-auto absolute bottom-4 left-1/2 z-40 flex w-[min(94%,460px)] -translate-x-1/2 flex-col gap-2.5 rounded-xl border border-rose-500/60 bg-slate-950/95 p-3.5 text-slate-100 shadow-2xl backdrop-blur-md">
          <div className="flex items-start gap-2.5">
            <div className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-rose-500/20 text-rose-400">
              <AlertTriangle size={17} />
            </div>
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-2 text-[12.5px] font-semibold text-white">
                <span>高危操作待人工确认</span>
                <span className="rounded bg-rose-500/20 px-1.5 py-0.5 font-mono text-[10.5px] text-rose-300">
                  {pendingApproval.agent_id}
                </span>
              </div>
              <p className="mt-0.5 text-[12px] text-slate-300">
                Agent 准备执行：<span className="font-medium text-white">{pendingApproval.label}</span>
              </p>
            </div>
          </div>

          <div className="flex items-center justify-end gap-2">
            <button
              type="button"
              disabled={resolvingApprovalId === pendingApproval.approval_id}
              onClick={() => onReject?.(pendingApproval.approval_id!)}
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-slate-700 bg-slate-900 px-3 text-[12px] font-medium text-slate-200 transition-colors hover:bg-slate-800 disabled:opacity-50"
            >
              <X size={13} />
              拒绝 (Esc)
            </button>
            <button
              type="button"
              disabled={resolvingApprovalId === pendingApproval.approval_id}
              onClick={() => onApprove?.(pendingApproval.approval_id!)}
              className="inline-flex h-8 items-center gap-1.5 rounded-md bg-rose-600 px-3 text-[12px] font-medium text-white transition-colors hover:bg-rose-500 disabled:opacity-50"
            >
              <ShieldCheck size={14} />
              确认放行 (Space)
            </button>
          </div>
        </div>
      )}
    </div>
  )
}
