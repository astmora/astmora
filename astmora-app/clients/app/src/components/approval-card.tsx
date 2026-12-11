import { BookmarkCheck, Check, ChevronDown, ChevronUp, Shield, ShieldAlert, ShieldCheck, X } from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

import { Notice } from '@/components/ui/ai-primitives'
import {
  resolveSecurityApproval,
  type SecurityApprovalDecision,
  type SecurityApprovalRequest,
} from '../api'
import { classifyCommandRisks } from '../lib/process-step'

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
  const [collapsed, setCollapsed] = useState(false)
  const [armedDecision, setArmedDecision] = useState<SecurityApprovalDecision | null>(null)

  const detectedRisks = useMemo(() => {
    const parts: string[] = []
    if (request.summary) parts.push(request.summary)
    if (request.details && typeof request.details === 'object') {
      for (const key of ['command', 'cmd', 'CommandLine', 'sql', 'query']) {
        const val = request.details[key]
        if (typeof val === 'string' && val.trim()) parts.push(val)
      }
    }
    return classifyCommandRisks(parts.join('\n'))
  }, [request.details, request.summary])

  const requiresDoubleConfirm =
    request.risk === 'critical' ||
    (request.risk === 'high' && detectedRisks.some((r) => r.severity === 'danger'))

  useEffect(() => {
    if (!armedDecision) return
    const timer = window.setTimeout(() => setArmedDecision(null), 5000)
    return () => window.clearTimeout(timer)
  }, [armedDecision])

  useEffect(() => {
    setArmedDecision(null)
  }, [request.id])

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

  function handleAllowClick(decision: SecurityApprovalDecision) {
    if (submitting) return
    if (requiresDoubleConfirm && armedDecision !== decision) {
      setArmedDecision(decision)
      return
    }
    setArmedDecision(null)
    void decide(decision)
  }

  const riskAccent =
    request.risk === 'critical' || request.risk === 'high'
      ? 'border-s-2 border-s-destructive'
      : request.risk === 'medium'
        ? 'border-s-2 border-s-status-warning'
        : ''
  const isRemoteControl = request.category === 'remote_control' || request.source === 'mesh_control'
  const techMeta = [request.source, request.category, request.approval_key].filter(Boolean).join(' · ')

  if (collapsed) {
    return (
      <div
        className={`flex flex-wrap items-center gap-2 rounded-2xl border border-border-accent bg-card/95 px-3.5 py-2.5 shadow-sm backdrop-blur-sm ${riskAccent}`}
      >
        <ShieldAlert
          size={14}
          className={
            request.risk === 'critical' || request.risk === 'high'
              ? 'shrink-0 text-destructive'
              : 'shrink-0 text-status-warning'
          }
        />
        <span className="min-w-0 truncate text-xs font-medium text-foreground">
          {request.title ? request.title : `安全操作审批 · ${request.tool_name}`}
        </span>
        <span
          className={`shrink-0 rounded border px-1.5 py-0.5 text-[10px] font-medium uppercase ${riskBadgeStyle(request.risk)}`}
        >
          {request.risk}
        </span>
        {detectedRisks.slice(0, 2).map((flag) => (
          <span
            key={flag.kind}
            className={`shrink-0 rounded border px-1.5 py-0.5 text-[10px] font-medium ${
              flag.severity === 'danger'
                ? 'border-destructive/30 bg-destructive/10 text-destructive'
                : 'border-amber-500/30 bg-amber-500/10 text-amber-700 dark:text-amber-300'
            }`}
          >
            {flag.label}
          </span>
        ))}
        {denyReason.trim() ? (
          <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
            已填说明
          </span>
        ) : null}
        <button
          type="button"
          onClick={() => setCollapsed(false)}
          className="ms-auto inline-flex h-7 shrink-0 items-center gap-1 rounded-lg border border-border-accent bg-secondary/70 px-2.5 text-[11px] font-medium text-foreground transition-colors hover:bg-accent"
        >
          <ChevronDown size={12} />
          <span>展开审批</span>
        </button>
      </div>
    )
  }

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
          {detectedRisks.length > 0 && (
            <div className="mt-2 flex flex-wrap items-center gap-1.5">
              {detectedRisks.map((flag) => (
                <span
                  key={flag.kind}
                  className={`inline-flex items-center rounded border px-1.5 py-0.5 text-[10px] font-medium ${
                    flag.severity === 'danger'
                      ? 'border-destructive/35 bg-destructive/10 text-destructive'
                      : 'border-amber-500/35 bg-amber-500/12 text-amber-700 dark:text-amber-300'
                  }`}
                >
                  {flag.label}
                </span>
              ))}
            </div>
          )}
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
        <button
          type="button"
          onClick={() => {
            setArmedDecision(null)
            setCollapsed(true)
          }}
          title="先收起卡片以便查看上方上下文"
          className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg border border-border/80 bg-background/70 px-2 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
        >
          <ChevronUp size={12} />
          <span>收起</span>
        </button>
      </div>

      <div className="mt-3 flex flex-wrap items-center gap-2">
        {allowedSet.has('allow_once') && (
          <button
            type="button"
            disabled={submitting}
            onClick={() => handleAllowClick('allow_once')}
            className={`inline-flex h-8 items-center gap-1.5 rounded-lg px-3 text-xs font-medium transition-colors disabled:opacity-50 ${
              armedDecision === 'allow_once'
                ? 'bg-destructive text-destructive-foreground hover:bg-destructive/90'
                : 'bg-primary text-primary-foreground hover:bg-primary/90'
            }`}
          >
            <Check size={13} />
            <span>
              {armedDecision === 'allow_once' ? '再次点击确认：允许本次' : '允许本次'}
            </span>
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
            onClick={() => handleAllowClick('allow_session')}
            className={`inline-flex h-8 items-center gap-1.5 rounded-lg border px-3 text-xs font-medium transition-colors disabled:opacity-50 ${
              armedDecision === 'allow_session'
                ? 'border-destructive/50 bg-destructive text-destructive-foreground hover:bg-destructive/90'
                : 'border-border-accent bg-secondary/70 text-foreground hover:bg-accent'
            }`}
          >
            <ShieldCheck size={13} />
            <span>
              {armedDecision === 'allow_session'
                ? isRemoteControl
                  ? '再次点击确认：本次会话允许'
                  : '再次点击确认：本会话放行同类'
                : isRemoteControl
                  ? '本次会话允许'
                  : '本会话放行同类'}
            </span>
          </button>
        )}
        {allowedSet.has('allow_project') && (
          <button
            type="button"
            disabled={submitting}
            title={
              isRemoteControl
                ? '将该跨组设备加入长期信任列表，重启后免确认（可随时撤销）'
                : '写入 .astmora/policy.yaml，重启后持续生效'
            }
            onClick={() => handleAllowClick('allow_project')}
            className={`inline-flex h-8 items-center gap-1.5 rounded-lg border px-3 text-xs font-medium transition-colors disabled:opacity-50 ${
              armedDecision === 'allow_project'
                ? 'border-destructive/50 bg-destructive text-destructive-foreground hover:bg-destructive/90'
                : 'border-border-accent bg-secondary/70 text-foreground hover:bg-accent'
            }`}
          >
            <BookmarkCheck size={13} />
            <span>
              {armedDecision === 'allow_project'
                ? isRemoteControl
                  ? '再次点击确认：永久信任该设备'
                  : '再次点击确认：本项目永久允许'
                : isRemoteControl
                  ? '永久信任该设备'
                  : '本项目永久允许'}
            </span>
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
            <span>{isRemoteControl ? '拒绝请求' : '拒绝'}</span>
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
