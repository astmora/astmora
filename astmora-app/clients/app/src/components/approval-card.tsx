import { BookmarkCheck, Check, Shield, ShieldAlert, ShieldCheck, X } from 'lucide-react'
import { useState } from 'react'

import { Notice } from '@/components/ui/ai-primitives'
import {
  resolveSecurityApproval,
  type SecurityApprovalDecision,
  type SecurityApprovalRequest,
} from '../api'

export function ApprovalCardStack({
  approvals,
  onResolved,
}: {
  approvals: SecurityApprovalRequest[]
  onResolved: () => void
}) {
  if (approvals.length === 0) return null
  return (
    <div className="mx-auto w-full max-w-[1440px] space-y-2 px-3 pb-2 md:px-4">
      {approvals.map((req) => (
        <SingleApprovalCard key={req.id} request={req} onResolved={onResolved} />
      ))}
    </div>
  )
}

function riskBadgeStyle(risk: SecurityApprovalRequest['risk']): string {
  switch (risk) {
    case 'critical':
    case 'high':
      return 'border-destructive/35 bg-destructive/10 text-destructive'
    case 'medium':
      return 'border-status-warning/35 bg-status-warning/12 text-status-warning'
    default:
      return 'border-border bg-muted text-muted-foreground'
  }
}

function formatDetailValue(value: unknown): string {
  if (value === null || value === undefined) return '-'
  if (Array.isArray(value)) return value.map((item) => String(item)).join(', ')
  if (typeof value === 'object') return JSON.stringify(value)
  return String(value)
}

function ReviewDetailsBlock({ details }: { details?: Record<string, unknown> | null }) {
  if (!details || typeof details !== 'object') return null
  const entries = Object.entries(details).filter(([, v]) => v !== undefined && v !== null && v !== '')
  if (entries.length === 0) return null

  const codeEntries = entries.filter(([k]) => ['sql', 'command', 'query'].includes(k.toLowerCase()))
  const metaEntries = entries.filter(([k]) => !['sql', 'command', 'query'].includes(k.toLowerCase()))

  return (
    <div className="mt-2 space-y-1.5 rounded-md border border-border/80 bg-background/70 p-2.5 text-xs">
      {metaEntries.length > 0 && (
        <div className="grid grid-cols-1 gap-x-4 gap-y-1 sm:grid-cols-2">
          {metaEntries.map(([key, val]) => (
            <div key={key} className="flex items-baseline gap-1.5 min-w-0">
              <span className="shrink-0 text-[11px] font-medium text-muted-foreground">{key}:</span>
              <span className="truncate font-mono text-[11px] text-foreground">
                {formatDetailValue(val)}
              </span>
            </div>
          ))}
        </div>
      )}
      {codeEntries.map(([key, val]) => (
        <div key={key} className="space-y-1">
          <div className="text-[11px] font-medium text-muted-foreground">{key}:</div>
          <pre className="max-h-36 overflow-auto whitespace-pre-wrap break-all rounded border border-border/60 bg-background/90 px-2 py-1.5 font-mono text-[11px] text-foreground">
            {formatDetailValue(val)}
          </pre>
        </div>
      ))}
    </div>
  )
}

export function SingleApprovalCard({
  request,
  onResolved,
}: {
  request: SecurityApprovalRequest
  onResolved: () => void
}) {
  const [submitting, setSubmitting] = useState(false)
  const [denyReason, setDenyReason] = useState('')
  const [error, setError] = useState('')

  const allowedSet = new Set<SecurityApprovalDecision>(
    request.allowed_decisions && request.allowed_decisions.length > 0
      ? request.allowed_decisions
      : ['allow_once', 'allow_session', 'allow_project', 'deny'],
  )

  async function decide(decision: SecurityApprovalDecision) {
    if (submitting) return
    setSubmitting(true)
    setError('')
    try {
      await resolveSecurityApproval(
        request.id,
        decision,
        decision === 'deny' || decision === 'downgrade' ? denyReason.trim() || undefined : undefined,
      )
      onResolved()
    } catch (err) {
      setError(err instanceof Error ? err.message : '提交审批失败')
    } finally {
      setSubmitting(false)
    }
  }

  const riskAccent =
    request.risk === 'critical' || request.risk === 'high'
      ? 'border-s-2 border-s-destructive'
      : request.risk === 'medium'
        ? 'border-s-2 border-s-status-warning'
        : ''
  const techMeta = [request.source, request.category, request.approval_key].filter(Boolean).join(' · ')

  return (
    <div
      className={`rounded-2xl border border-border-accent bg-card/95 p-4 shadow-sm backdrop-blur-sm ${riskAccent}`}
    >
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <ShieldAlert
              size={14}
              className={
                request.risk === 'critical' || request.risk === 'high'
                  ? 'shrink-0 text-destructive'
                  : 'shrink-0 text-status-warning'
              }
            />
            <h4 className="text-sm font-medium text-foreground">
              {request.title ? (
                request.title
              ) : (
                <>
                  安全操作审批 · <span className="font-mono">{request.tool_name}</span>
                </>
              )}
            </h4>
            <span
              className={`shrink-0 rounded border px-1.5 py-0.5 text-[10px] font-medium uppercase ${riskBadgeStyle(request.risk)}`}
            >
              {request.risk}
            </span>
            {request.stage_total && request.stage_total > 1 && (
              <span className="shrink-0 rounded border border-border-accent bg-muted px-1.5 py-0.5 text-[10px] font-medium text-foreground tabular-nums">
                第 {request.stage_index ?? 1}/{request.stage_total} 步
                {request.stage_label ? ` · ${request.stage_label}` : ''}
              </span>
            )}
          </div>
          {techMeta ? (
            <p className="mt-1 truncate font-mono text-[11px] text-muted-foreground">{techMeta}</p>
          ) : null}
          <div className="mt-2 rounded-lg border border-border bg-background/80 px-2.5 py-1.5 font-mono text-xs text-foreground break-all">
            {request.summary}
          </div>
          <ReviewDetailsBlock details={request.details} />
          <p className="mt-1.5 text-xs leading-5 text-muted-foreground">{request.reason}</p>
          {request.gatekeeper_state === 'escalated_to_user' &&
            (request.hub_summary || request.hub_recommendation) && (
              <div className="mt-2 rounded-lg border border-sky-500/25 bg-sky-500/8 px-2.5 py-1.5 text-[11.5px] text-foreground">
                <span className="font-medium text-sky-600 dark:text-sky-400">中枢预审：</span>
                <span>{request.hub_summary}</span>
                {request.hub_recommendation && (
                  <span className="ml-1.5 font-medium text-foreground">
                    （建议：{request.hub_recommendation}）
                  </span>
                )}
              </div>
            )}
        </div>
      </div>

      <div className="mt-3 flex flex-wrap items-center gap-2">
        {allowedSet.has('allow_once') && (
          <button
            type="button"
            disabled={submitting}
            onClick={() => void decide('allow_once')}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-primary px-3 text-xs font-medium text-primary-foreground transition-colors hover:bg-primary/90 disabled:opacity-50"
          >
            <Check size={13} />
            <span>允许本次</span>
          </button>
        )}
        {allowedSet.has('downgrade') && (
          <button
            type="button"
            disabled={submitting}
            onClick={() => void decide('downgrade')}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border-accent bg-secondary/70 px-3 text-xs font-medium text-foreground transition-colors hover:bg-accent disabled:opacity-50"
          >
            <Shield size={13} />
            <span>{request.downgrade_label || '降级为安全执行'}</span>
          </button>
        )}
        {allowedSet.has('allow_session') && (
          <button
            type="button"
            disabled={submitting}
            onClick={() => void decide('allow_session')}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border-accent bg-secondary/70 px-3 text-xs font-medium text-foreground transition-colors hover:bg-accent disabled:opacity-50"
          >
            <ShieldCheck size={13} />
            <span>本会话放行同类</span>
          </button>
        )}
        {allowedSet.has('allow_project') && (
          <button
            type="button"
            disabled={submitting}
            title="写入 .astmora/policy.yaml，重启后持续生效"
            onClick={() => void decide('allow_project')}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border-accent bg-secondary/70 px-3 text-xs font-medium text-foreground transition-colors hover:bg-accent disabled:opacity-50"
          >
            <BookmarkCheck size={13} />
            <span>本项目永久允许</span>
          </button>
        )}
        {allowedSet.has('deny') && (
          <button
            type="button"
            disabled={submitting}
            onClick={() => void decide('deny')}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-secondary px-3 text-xs font-medium text-muted-foreground transition-colors hover:bg-destructive/12 hover:text-destructive active:bg-destructive/18 disabled:opacity-50"
          >
            <X size={13} />
            <span>拒绝</span>
          </button>
        )}
        <input
          value={denyReason}
          disabled={submitting}
          onChange={(e) => setDenyReason(e.target.value)}
          placeholder="可选：审批意见/拒绝说明（回车提交拒绝）"
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.nativeEvent.isComposing && denyReason.trim() && allowedSet.has('deny')) {
              e.preventDefault()
              void decide('deny')
            }
          }}
          className="h-8 min-w-[180px] flex-1 rounded-lg border border-border bg-background/70 px-2.5 text-xs text-foreground placeholder:text-muted-foreground/60 focus:border-border-accent focus:outline-none"
        />
      </div>

      {error ? <Notice tone="error" className="mt-2.5">{error}</Notice> : null}
    </div>
  )
}
