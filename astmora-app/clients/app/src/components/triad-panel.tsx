import { useEffect, useMemo, useState } from 'react'
import {
  ArrowLeft,
  BookOpen,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  GitBranch,
  History,
  Loader2,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  ScanSearch,
  ShieldAlert,
  ShieldCheck,
  SlidersHorizontal,
  Workflow,
  Wrench,
  X,
} from 'lucide-react'
import { apiUrl, authHeaders } from '@/server-base'

export type TriadSessionId = 'review' | 'guardian' | 'builder'
export type TriadRoleKey = 'reviewer' | 'guardian' | 'builder'

export function isTriadSessionId(id: string): boolean {
  return id === 'review' || id === 'guardian' || id === 'builder' || id === 'coach'
}

export function sessionIdToTriadRole(id: string): TriadRoleKey {
  if (id === 'guardian') return 'guardian'
  if (id === 'builder') return 'builder'
  return 'reviewer'
}

export function triadSessionLabel(id: string): string {
  if (id === 'guardian') return '守门'
  if (id === 'builder') return '实作'
  return '审校'
}

export type RoleLesson = {
  id: string
  agent_id: string
  role: string
  ordinal: number
  text: string
  reason: string
  source_run: string
  updated_at: string
}

export type TriadStepRecord = {
  id: string
  run_id: string
  step_seq: number
  phase: string
  role: string
  decision: string
  summary: string
  upstream_fault: string
  lesson_updated: boolean
  lesson_note: string
  created_at: string
}

export type TriadRunRecord = {
  id: string
  agent_id: string
  source_session_id: string
  from_seq: number
  to_seq: number
  trigger_reasons: string[]
  phase: string
  status: string
  proposal_kind: string
  proposal_title: string
  topic_key: string
  proposal_summary: string
  base_head_sha: string
  worktree_path: string
  worktree_branch: string
  test_command: string
  test_exit_code?: number | null
  a_revisions: number
  c_reworks: number
  outcome_reason: string
  promoted_target_kind: string
  promoted_target_id: string
  can_rollback: boolean
  rolled_back: boolean
  created_at: string
  updated_at: string
  steps: TriadStepRecord[]
}

export type TriadBatonState = {
  active: boolean
  run_id?: string | null
  active_role?: string | null
  active_session_id?: string | null
  active_phase?: string | null
  pending_coalesced: boolean
}

export type TriadGuardStatus = {
  auto_runs_today: number
  daily_budget: number
  consecutive_failures: number
  circuit_open: boolean
  circuit_reason: string
}

export type TriadOverview = {
  agent_id: string
  enabled: boolean
  reviewer_model?: string | null
  guardian_model?: string | null
  builder_model?: string | null
  device_branch?: string
  baton: TriadBatonState
  guard_status: TriadGuardStatus
  role_lessons: Record<string, RoleLesson[]>
  max_lessons_per_role: number
  runs: TriadRunRecord[]
}

export type TriadAgentSummary = {
  agent_id: string
  agent_name: string
  is_hub: boolean
  enabled: boolean
  reviewer_model?: string | null
  guardian_model?: string | null
  builder_model?: string | null
  baton: TriadBatonState
  guard_status: TriadGuardStatus
  role_lessons: Record<string, RoleLesson[]>
  max_lessons_per_role: number
}

export type TriadGlobalOverview = {
  target_agent_id?: string | null
  device_branch: string
  max_lessons_per_role: number
  agents: TriadAgentSummary[]
  runs: TriadRunRecord[]
}

export async function getGlobalTriadOverview(targetAgentId?: string): Promise<TriadGlobalOverview> {
  const qs = targetAgentId
    ? `?target_agent_id=${encodeURIComponent(targetAgentId)}`
    : ''
  const res = await fetch(apiUrl(`/api/triad/overview${qs}`), {
    headers: { accept: 'application/json', ...authHeaders() },
  })
  if (!res.ok) {
    throw new Error(`load global triad overview failed (${res.status})`)
  }
  return (await res.json()) as TriadGlobalOverview
}

export async function getTriadOverview(agentId: string): Promise<TriadOverview> {
  const res = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agentId)}/review`), {
    headers: { accept: 'application/json', ...authHeaders() },
  })
  if (!res.ok) {
    throw new Error(`load triad overview failed (${res.status})`)
  }
  return (await res.json()) as TriadOverview
}

export async function triggerTriadCycle(
  agentId: string,
  opts?: { sourceSessionId?: string; prompt?: string; wait?: boolean },
): Promise<void> {
  const res = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agentId)}/review/trigger`), {
    method: 'POST',
    headers: {
      accept: 'application/json',
      'content-type': 'application/json',
      ...authHeaders(),
    },
    body: JSON.stringify({
      source_session_id: opts?.sourceSessionId || 'main',
      prompt: opts?.prompt,
      wait: opts?.wait ?? false,
    }),
  })
  if (!res.ok) {
    throw new Error(`trigger triad cycle failed (${res.status})`)
  }
}

export async function rollbackTriadProposal(agentId: string, runId: string): Promise<void> {
  const res = await fetch(
    apiUrl(
      `/api/agent/${encodeURIComponent(agentId)}/review/proposals/${encodeURIComponent(runId)}/rollback`,
    ),
    {
      method: 'POST',
      headers: { accept: 'application/json', ...authHeaders() },
    },
  )
  if (!res.ok) {
    throw new Error(`rollback proposal failed (${res.status})`)
  }
}

export async function rollbackRoleLessons(agentId: string, role: TriadRoleKey): Promise<void> {
  const res = await fetch(
    apiUrl(
      `/api/agent/${encodeURIComponent(agentId)}/review/lessons/${encodeURIComponent(role)}/rollback`,
    ),
    {
      method: 'POST',
      headers: {
        accept: 'application/json',
        'content-type': 'application/json',
        ...authHeaders(),
      },
      body: JSON.stringify({}),
    },
  )
  if (!res.ok) {
    throw new Error(`rollback role lessons failed (${res.status})`)
  }
}

export async function updateTriadConfig(
  agentId: string,
  opts: {
    review_enabled?: boolean
    reviewer_model?: string
    guardian_model?: string
    builder_model?: string
    reset_circuit_breaker?: boolean
  },
): Promise<void> {
  const res = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agentId)}/review/config`), {
    method: 'PATCH',
    headers: {
      accept: 'application/json',
      'content-type': 'application/json',
      ...authHeaders(),
    },
    body: JSON.stringify(opts),
  })
  if (!res.ok) {
    throw new Error(`update triad config failed (${res.status})`)
  }
}

/**
 * Right-anchored fixed governance windows ordered right-to-left: [实作] [守门] [审校].
 * Strictly single-baton: at most ONE spinner runs at any instant.
 */
export function TriadHeaderStrip({
  activeSessionId,
  hasActiveFileTab,
  overview,
  onSelectSession,
}: {
  activeSessionId: string
  hasActiveFileTab: boolean
  overview?: TriadOverview
  onSelectSession: (sid: TriadSessionId) => void
}) {
  const baton = overview?.baton
  const enabled = overview?.enabled ?? true
  const circuitOpen = overview?.guard_status?.circuit_open ?? false
  const items: Array<{
    id: TriadSessionId
    label: string
    title: string
    icon: typeof ScanSearch
  }> = [
    {
      id: 'builder',
      label: '实作',
      title: '实作（C · Builder）：隔离沙箱/独立 Worktree 执行与客观单测验证，零侵入主工作区',
      icon: Wrench,
    },
    {
      id: 'guardian',
      label: '守门',
      title: '守门（B · Guardian）：默认否决只读把关，校验上游审校证据并拦截低质提案',
      icon: ShieldCheck,
    },
    {
      id: 'review',
      label: '审校',
      title: '审校（A · Reviewer）：异步复盘主会话提出高杠杆提案，并终审实作产物完成晋升',
      icon: ScanSearch,
    },
  ]

  return (
    <div
      className="flex shrink-0 items-center gap-1"
      aria-label="异步三方自优化固定窗口"
    >
      {items.map((item) => {
        const Icon = item.icon
        const selected =
          !hasActiveFileTab &&
          (activeSessionId === item.id || (item.id === 'review' && activeSessionId === 'coach'))
        const isHoldingBaton = Boolean(
          baton?.active &&
            (baton.active_session_id === item.id ||
              (item.id === 'review' && baton.active_role === 'reviewer')),
        )
        const lessonCount =
          overview?.role_lessons?.[sessionIdToTriadRole(item.id)]?.length ?? 0
        return (
          <button
            key={item.id}
            type="button"
            data-session={item.id}
            title={`${item.title}${!enabled ? '（当前已暂停）' : ''}${lessonCount > 0 ? ` · 角色经验 ${lessonCount}/5` : ''}`}
            onClick={() => onSelectSession(item.id)}
            className={`inline-flex h-7 flex-none items-center gap-1.5 rounded-md px-2 text-[12.5px] transition-colors ${
              selected
                ? 'bg-muted font-medium text-foreground ring-1 ring-border/70'
                : isHoldingBaton
                  ? 'bg-brand/10 font-normal text-foreground hover:bg-brand/15'
                  : !enabled
                    ? 'font-normal text-muted-foreground/60 hover:bg-muted/60 hover:text-foreground'
                    : 'font-normal text-muted-foreground hover:bg-muted/60 hover:text-foreground'
            }`}
          >
            {isHoldingBaton ? (
              <Loader2
                size={12.5}
                strokeWidth={1.7}
                className="size-3 shrink-0 animate-spin text-status-running"
                aria-label={`${item.label}运行中`}
              />
            ) : (
              <Icon size={13} strokeWidth={1.55} className="shrink-0 opacity-85" />
            )}
            <span className="whitespace-nowrap">{item.label}</span>
            {item.id === 'review' && circuitOpen && !isHoldingBaton ? (
              <span
                className="size-1.5 shrink-0 rounded-full bg-amber-500"
                title={overview?.guard_status?.circuit_reason || '已熔断'}
              />
            ) : null}
          </button>
        )
      })}
    </div>
  )
}

export function phaseLabelZh(phase: string): string {
  switch (phase) {
    case 'a_proposing':
      return 'A 审校提案'
    case 'a_reflect_revise':
      return 'A 自省修订'
    case 'zero_token_precheck':
      return '0-Token 前置拦截'
    case 'b_guarding':
      return 'B 守门把关'
    case 'b_reflect_drop':
      return 'B 追责自省'
    case 'c_building':
      return 'C 隔离实作'
    case 'c_reflect_rework':
      return 'C 自省返工'
    case 'a_verifying':
      return 'A 终审复核'
    case 'promoted':
      return '已晋升'
    case 'dropped':
      return '已放弃'
    default:
      return phase
  }
}

export function statusBadge(status: string): { label: string; cls: string } {
  switch (status) {
    case 'promoted':
      return {
        label: '已晋升',
        cls: 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300',
      }
    case 'running':
      return {
        label: '接力中',
        cls: 'bg-brand/15 text-brand-bright',
      }
    case 'noop':
      return {
        label: '无变更',
        cls: 'bg-muted text-muted-foreground',
      }
    case 'rolled_back':
      return {
        label: '已回滚',
        cls: 'bg-amber-500/15 text-amber-700 dark:text-amber-300',
      }
    case 'stale_superseded':
      return {
        label: '已过期',
        cls: 'bg-amber-500/15 text-amber-700 dark:text-amber-300',
      }
    case 'aborted_on_restart':
      return {
        label: '重启中止',
        cls: 'bg-muted text-muted-foreground',
      }
    default:
      return {
        label: '已放弃',
        cls: 'bg-muted text-muted-foreground',
      }
  }
}

export function roleLabelZh(role: string): string {
  if (role === 'guardian') return '守门'
  if (role === 'builder') return '实作'
  return '审校'
}

export function TriadWindowHeaderBar({
  agentId,
  sessionId,
  overview,
  onSelectSession,
  onBackToMain,
  onRefresh,
}: {
  agentId: string
  sessionId: string
  overview?: TriadOverview
  onSelectSession: (sid: TriadSessionId) => void
  onBackToMain: () => void
  onRefresh: () => void
}) {
  const [busy, setBusy] = useState(false)
  const [rollbackId, setRollbackId] = useState<string | null>(null)
  const [openPanel, setOpenPanel] = useState<'lessons' | 'runs' | null>(null)

  const roleKey = sessionIdToTriadRole(sessionId)
  const roleBadge = roleKey === 'guardian' ? 'B' : roleKey === 'builder' ? 'C' : 'A'
  const roleShort = roleLabelZh(roleKey)
  const roleTitle =
    roleKey === 'guardian'
      ? 'B · 守门（默认否决 / 上游审校质检）'
      : roleKey === 'builder'
        ? 'C · 实作（隔离执行 / 实测追责上游）'
        : 'A · 审校（异步提案 / 终审复核晋升）'
  const enabled = overview?.enabled ?? true
  const baton = overview?.baton
  const guard = overview?.guard_status
  const currentLessons = overview?.role_lessons?.[roleKey] ?? []
  const maxCap = overview?.max_lessons_per_role ?? 5
  const recentRuns = (overview?.runs ?? []).slice(0, 6)
  const branchText = `异步单令牌串行 · 插件自动发版分支 ${overview?.device_branch || 'device/local'}`

  const stages: Array<{ key: string; label: string; sid: TriadSessionId; activePhases: string[] }> =
    [
      {
        key: 'a1',
        label: '审校',
        sid: 'review',
        activePhases: ['a_proposing', 'a_reflect_revise'],
      },
      {
        key: 'b',
        label: '守门',
        sid: 'guardian',
        activePhases: ['b_guarding', 'b_reflect_drop'],
      },
      {
        key: 'c',
        label: '实作',
        sid: 'builder',
        activePhases: ['c_building', 'c_reflect_rework'],
      },
      {
        key: 'a2',
        label: '复核',
        sid: 'review',
        activePhases: ['a_verifying'],
      },
    ]

  const currentRoleSid: TriadSessionId =
    roleKey === 'guardian' ? 'guardian' : roleKey === 'builder' ? 'builder' : 'review'

  return (
    <div className="shrink-0 border-b border-border/60 bg-muted/15 px-4 py-2">
      <div className="mx-auto w-full max-w-[1440px]">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex min-w-0 flex-wrap items-center gap-2 text-[12px]">
            <span
              title={roleTitle}
              className="inline-flex items-center gap-1.5 font-medium text-foreground"
            >
              <span className="inline-flex size-5 items-center justify-center rounded bg-muted font-mono text-[11px] font-semibold text-foreground">
                {roleBadge}
              </span>
              <span>{roleShort}</span>
            </span>
            <div className="inline-flex items-center gap-0.5 rounded-md bg-muted/45 p-0.5 text-[11px]">
              {stages.map((st, idx) => {
                const isLive = Boolean(
                  baton?.active && baton.active_phase && st.activePhases.includes(baton.active_phase),
                )
                const isCurrentRole = !baton?.active && st.key !== 'a2' && st.sid === currentRoleSid
                return (
                  <span key={st.key} className="inline-flex items-center gap-0.5">
                    {idx > 0 && <span className="px-0.5 text-muted-foreground/45">→</span>}
                    <button
                      type="button"
                      onClick={() => onSelectSession(st.sid)}
                      className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 transition-colors ${
                        isLive
                          ? 'bg-brand/15 font-medium text-foreground'
                          : isCurrentRole
                            ? 'bg-background/90 font-medium text-foreground shadow-2xs'
                            : 'text-muted-foreground hover:bg-background/60 hover:text-foreground'
                      }`}
                    >
                      {isLive && (
                        <Loader2 size={10.5} className="animate-spin text-status-running" />
                      )}
                      <span>{st.label}</span>
                    </button>
                  </span>
                )
              })}
            </div>
            {baton?.active && baton.active_phase ? (
              <span
                title={branchText}
                className="rounded bg-brand/10 px-1.5 py-0.5 text-[11px] text-foreground"
              >
                {phaseLabelZh(baton.active_phase)}
              </span>
            ) : (
              <span title={branchText} className="text-[11px] text-muted-foreground">
                {!enabled
                  ? '已暂停'
                  : guard?.circuit_open
                    ? '已熔断'
                    : `空闲 · 今日 ${guard?.auto_runs_today ?? 0}/${guard?.daily_budget ?? 8}`}
              </span>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-1">
            <button
              type="button"
              aria-expanded={openPanel === 'lessons'}
              onClick={() => setOpenPanel((p) => (p === 'lessons' ? null : 'lessons'))}
              className={`inline-flex h-7 items-center gap-1 rounded-md px-2 text-[11.5px] transition-colors ${
                openPanel === 'lessons'
                  ? 'bg-muted font-medium text-foreground'
                  : 'text-muted-foreground hover:bg-muted/70 hover:text-foreground'
              }`}
            >
              <BookOpen size={12} />
              <span>
                自省经验 {currentLessons.length}/{maxCap}
              </span>
            </button>
            <button
              type="button"
              aria-expanded={openPanel === 'runs'}
              onClick={() => setOpenPanel((p) => (p === 'runs' ? null : 'runs'))}
              className={`inline-flex h-7 items-center gap-1 rounded-md px-2 text-[11.5px] transition-colors ${
                openPanel === 'runs'
                  ? 'bg-muted font-medium text-foreground'
                  : 'text-muted-foreground hover:bg-muted/70 hover:text-foreground'
              }`}
            >
              <History size={12} />
              <span>接力记录 {recentRuns.length}</span>
            </button>
            <span className="mx-0.5 h-3.5 w-px bg-border" aria-hidden />
            {guard?.circuit_open && (
              <button
                type="button"
                disabled={busy}
                onClick={async () => {
                  setBusy(true)
                  try {
                    await updateTriadConfig(agentId, { reset_circuit_breaker: true })
                    onRefresh()
                  } finally {
                    setBusy(false)
                  }
                }}
                className="inline-flex h-7 items-center gap-1 rounded-md border border-amber-500/40 bg-amber-500/10 px-2 text-[11.5px] text-amber-700 hover:bg-amber-500/20 disabled:opacity-50 dark:text-amber-300"
              >
                <ShieldAlert size={12} />
                <span>重置熔断</span>
              </button>
            )}
            <button
              type="button"
              disabled={busy || Boolean(baton?.active)}
              title="触发一轮异步三方接力"
              onClick={async () => {
                setBusy(true)
                try {
                  await triggerTriadCycle(agentId, { sourceSessionId: 'main', wait: false })
                  onRefresh()
                } finally {
                  setBusy(false)
                }
              }}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11.5px] text-foreground hover:bg-muted disabled:opacity-50"
            >
              <RefreshCw size={12} className={baton?.active ? 'animate-spin' : ''} />
              <span>{baton?.active ? '运行中…' : '触发接力'}</span>
            </button>
            <button
              type="button"
              disabled={busy}
              title={enabled ? '暂停自动接力' : '恢复自动接力'}
              onClick={async () => {
                setBusy(true)
                try {
                  await updateTriadConfig(agentId, { review_enabled: !enabled })
                  onRefresh()
                } finally {
                  setBusy(false)
                }
              }}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-[11.5px] text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-50"
            >
              {enabled ? <Pause size={11.5} /> : <Play size={11.5} />}
              <span>{enabled ? '暂停' : '恢复'}</span>
            </button>
            <button
              type="button"
              title="返回主会话"
              onClick={onBackToMain}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-[11.5px] text-muted-foreground hover:bg-muted hover:text-foreground"
            >
              <ArrowLeft size={12} />
              <span>主会话</span>
            </button>
          </div>
        </div>

        {openPanel !== null && (
          <div className="mt-2 max-h-[38vh] overflow-y-auto rounded-lg border border-border/70 bg-background/85 shadow-2xs">
            <div className="sticky top-0 z-10 flex items-center justify-between gap-2 border-b border-border/60 bg-background/95 px-3 py-1.5 backdrop-blur-xs">
              <span className="text-[11px] font-medium text-muted-foreground">
                {openPanel === 'lessons'
                  ? `${roleShort}自省经验簿（硬上限 ≤${maxCap} 条；满额强制 replace/merge）`
                  : `最近接力记录（${recentRuns.length}）`}
              </span>
              <div className="flex items-center gap-1.5">
                {openPanel === 'lessons' && currentLessons.length > 0 && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={async () => {
                      setBusy(true)
                      try {
                        await rollbackRoleLessons(agentId, roleKey)
                        onRefresh()
                      } finally {
                        setBusy(false)
                      }
                    }}
                    className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-50"
                  >
                    <RotateCcw size={11} />
                    <span>回滚上版经验</span>
                  </button>
                )}
                <button
                  type="button"
                  aria-label="收起面板"
                  onClick={() => setOpenPanel(null)}
                  className="inline-flex size-5 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                >
                  <X size={12} />
                </button>
              </div>
            </div>

            {openPanel === 'lessons' ? (
              currentLessons.length === 0 ? (
                <p className="px-3 py-3 text-[11.5px] text-muted-foreground">
                  暂无沉淀规则。每当下游判定本角色上游有误时，会自动触发本角色自省并更新此经验簿。
                </p>
              ) : (
                <ul className="divide-y divide-border/50 text-[12px]">
                  {currentLessons.map((lesson) => (
                    <li key={lesson.id} className="px-3 py-2">
                      <div className="flex items-start gap-2 leading-relaxed">
                        <span className="mt-0.5 shrink-0 rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                          {lesson.id}
                        </span>
                        <div className="min-w-0 flex-1">
                          <p className="leading-relaxed text-foreground/95">{lesson.text}</p>
                          {lesson.reason ? (
                            <p className="mt-1 text-[11px] leading-snug text-muted-foreground">
                              校准：{lesson.reason}
                            </p>
                          ) : null}
                        </div>
                      </div>
                    </li>
                  ))}
                </ul>
              )
            ) : recentRuns.length === 0 ? (
              <p className="px-3 py-3 text-[11.5px] text-muted-foreground">暂无接力记录。</p>
            ) : (
              <div className="divide-y divide-border/50 text-[12px]">
                {recentRuns.map((run) => {
                  const badge = statusBadge(run.status)
                  const reflectCount = run.steps.filter((s) => s.lesson_updated).length
                  return (
                    <div key={run.id} className="flex flex-col gap-1.5 px-3 py-2.5">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span
                            className={`rounded px-1.5 py-0.5 text-[10.5px] font-medium ${badge.cls}`}
                          >
                            {badge.label}
                          </span>
                          {run.proposal_kind && (
                            <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10.5px] text-muted-foreground">
                              {run.proposal_kind}
                            </span>
                          )}
                          <span className="font-medium text-foreground">
                            {run.proposal_title || run.outcome_reason || run.id}
                          </span>
                          {reflectCount > 0 && (
                            <span className="rounded bg-brand/10 px-1.5 py-0.5 text-[10.5px] text-foreground">
                              上游自省 ×{reflectCount}
                            </span>
                          )}
                          {run.promoted_target_kind === 'plugin_evolve' && run.promoted_target_id && (
                            <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 font-mono text-[10.5px] text-emerald-700 dark:text-emerald-300">
                              {run.promoted_target_id}
                            </span>
                          )}
                          {run.worktree_branch && (
                            <span className="inline-flex items-center gap-1 rounded bg-muted px-1.5 py-0.5 font-mono text-[10.5px] text-muted-foreground">
                              <GitBranch size={10.5} />
                              {run.worktree_branch}
                              {typeof run.test_exit_code === 'number'
                                ? ` (exit ${run.test_exit_code})`
                                : ''}
                            </span>
                          )}
                        </div>
                        {run.can_rollback && (
                          <button
                            type="button"
                            disabled={rollbackId === run.id}
                            onClick={async () => {
                              setRollbackId(run.id)
                              try {
                                await rollbackTriadProposal(agentId, run.id)
                                onRefresh()
                              } finally {
                                setRollbackId(null)
                              }
                            }}
                            className="inline-flex h-6 items-center gap-1 rounded border border-border px-2 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-50"
                          >
                            <RotateCcw size={11} />
                            <span>{rollbackId === run.id ? '回滚中…' : '一键回滚'}</span>
                          </button>
                        )}
                        {run.status === 'promoted' && !run.can_rollback && !run.rolled_back && (
                          <span className="inline-flex items-center gap-1 text-[11px] text-emerald-600 dark:text-emerald-400">
                            <CheckCircle2 size={11.5} />
                            已生效
                          </span>
                        )}
                      </div>
                      {run.steps.length > 0 && (
                        <div className="flex flex-wrap items-center gap-1 text-[11px] text-muted-foreground">
                          {run.steps.map((step, i) => (
                            <span key={step.id} className="inline-flex items-center gap-1">
                              {i > 0 && <span className="opacity-40">→</span>}
                              <span
                                title={[
                                  `${phaseLabelZh(step.phase)}: ${step.decision}`,
                                  step.upstream_fault && `上游问题：${step.upstream_fault}`,
                                  step.lesson_updated && `已自省更新经验：${step.lesson_note}`,
                                  step.summary,
                                ]
                                  .filter(Boolean)
                                  .join('\n')}
                                className={`rounded px-1 py-0.5 ${
                                  step.lesson_updated
                                    ? 'bg-brand/10 text-foreground'
                                    : step.upstream_fault
                                      ? 'bg-amber-500/10 text-amber-700 dark:text-amber-300'
                                      : 'bg-muted/70'
                                }`}
                              >
                                {roleLabelZh(step.role)}:{step.decision}
                                {step.lesson_updated ? '·自省' : ''}
                              </span>
                            </span>
                          ))}
                        </div>
                      )}
                    </div>
                  )
                })}
              </div>
            )}

            <div className="border-t border-border/50 bg-muted/20 px-3 py-1 text-[11px] text-muted-foreground/85">
              {branchText}
            </div>
          </div>
        )}
      </div>
    </div>
  )
}

type EvolutionSubTab = 'runs' | 'lessons' | 'config'
type RunFilter = 'all' | 'promoted' | 'dropped' | 'noop'

const SM_STAGES: Array<{
  id: 'propose' | 'guard' | 'build' | 'verify'
  shortRole: string
  label: string
  phases: string[]
}> = [
  {
    id: 'propose',
    shortRole: 'A',
    label: '提案',
    phases: ['a_proposing', 'a_reflect_revise', 'zero_token_precheck'],
  },
  {
    id: 'guard',
    shortRole: 'B',
    label: '把关',
    phases: ['b_guarding', 'b_reflect_drop'],
  },
  {
    id: 'build',
    shortRole: 'C',
    label: '实作',
    phases: ['c_building', 'c_reflect_rework'],
  },
  {
    id: 'verify',
    shortRole: 'A',
    label: '终审',
    phases: ['a_verifying', 'promoted'],
  },
]

function activeStageIndex(phase?: string | null): number {
  if (!phase) return -1
  return SM_STAGES.findIndex((s) => s.phases.includes(phase))
}

function decisionLabelZh(decision: string): string {
  switch (decision) {
    case 'propose':
      return '提出提案'
    case 'approve':
      return '把关放行'
    case 'reject_to_a':
      return '驳回自省'
    case 'rework_c':
      return '打回返工'
    case 'implement':
    case 'built':
    case 'pass':
    case 'submitted':
      return '实作提交'
    case 'promote':
      return '终审晋升'
    case 'noop':
      return '无高杠杆变更'
    case 'dropped':
      return '终止本轮'
    default:
      return decision
  }
}

function proposalKindZh(kind: string): string {
  switch (kind) {
    case 'project_patch':
      return '代码补丁'
    case 'memory':
      return '记忆'
    case 'sop':
      return 'SOP'
    case 'plugin_evolve':
      return '插件'
    case 'skill':
      return '技能'
    default:
      return kind
  }
}

function formatRunAge(iso: string): string {
  const ts = Date.parse(iso)
  if (Number.isNaN(ts)) return ''
  const sec = Math.max(0, Math.floor((Date.now() - ts) / 1000))
  if (sec < 60) return '刚刚'
  const min = Math.floor(sec / 60)
  if (min < 60) return `${min} 分钟前`
  const hr = Math.floor(min / 60)
  if (hr < 24) return `${hr} 小时前`
  return `${Math.floor(hr / 24)} 天前`
}

/**
 * Per-agent review state machine panel hosted in the right workbench ("复盘" tab).
 * Runs the single-baton A → B → C → A closed loop directly inside each agent without
 * any shared group chat shell.
 */
export function AgentEvolutionPanel({
  agentId,
  sessionId = 'main',
  overview,
  loading,
  onRefresh,
}: {
  agentId: string
  sessionId?: string
  overview?: TriadOverview | null
  loading?: boolean
  onRefresh: () => void
}) {
  const [subTab, setSubTab] = useState<EvolutionSubTab>('runs')
  const [runFilter, setRunFilter] = useState<RunFilter>('all')
  const [expandedRunId, setExpandedRunId] = useState<string | null>(null)
  const [focusPrompt, setFocusPrompt] = useState('')
  const [busyKey, setBusyKey] = useState<string | null>(null)
  const [actionErr, setActionErr] = useState('')
  const [actionMsg, setActionMsg] = useState('')
  const [reviewerModel, setReviewerModel] = useState('')
  const [guardianModel, setGuardianModel] = useState('')
  const [builderModel, setBuilderModel] = useState('')

  useEffect(() => {
    setReviewerModel(overview?.reviewer_model || '')
    setGuardianModel(overview?.guardian_model || '')
    setBuilderModel(overview?.builder_model || '')
  }, [agentId, overview?.reviewer_model, overview?.guardian_model, overview?.builder_model])

  useEffect(() => {
    setActionErr('')
    setActionMsg('')
    setExpandedRunId(null)
  }, [agentId])

  const baton = overview?.baton
  const guard = overview?.guard_status
  const enabled = overview?.enabled ?? true
  const runs = overview?.runs ?? []
  const maxLessons = overview?.max_lessons_per_role ?? 5
  const totalLessons =
    (overview?.role_lessons?.reviewer?.length ?? 0) +
    (overview?.role_lessons?.guardian?.length ?? 0) +
    (overview?.role_lessons?.builder?.length ?? 0)

  const filteredRuns = useMemo(() => {
    if (runFilter === 'all') return runs
    if (runFilter === 'dropped') {
      return runs.filter((r) => r.status === 'dropped' || r.status === 'aborted_on_restart')
    }
    return runs.filter((r) => r.status === runFilter)
  }, [runs, runFilter])

  const stageIdx = baton?.active ? activeStageIndex(baton.active_phase) : -1

  const runAction = async (key: string, fn: () => Promise<void>, okMessage?: string) => {
    setActionErr('')
    setActionMsg('')
    setBusyKey(key)
    try {
      await fn()
      if (okMessage) setActionMsg(okMessage)
      onRefresh()
    } catch (e) {
      setActionErr(e instanceof Error ? e.message : String(e))
    } finally {
      setBusyKey(null)
    }
  }

  const submitTrigger = () => {
    if (busyKey === 'trigger' || baton?.active) return
    const prompt = focusPrompt.trim()
    void runAction(
      'trigger',
      async () => {
        await triggerTriadCycle(agentId, {
          sourceSessionId: sessionId && !isTriadSessionId(sessionId) ? sessionId : 'main',
          prompt: prompt || undefined,
        })
        setFocusPrompt('')
      },
      '已启动新一轮复盘状态机',
    )
  }

  return (
    <div
      className="flex min-h-0 flex-1 flex-col overflow-hidden bg-background"
      aria-label="智能体复盘状态机"
    >
      {/* Top State Machine Status + Controls */}
      <div className="shrink-0 space-y-2.5 border-b border-border/80 bg-panel/25 p-3">
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-1.5">
            {baton?.active ? (
              <Loader2 size={13.5} className="shrink-0 animate-spin text-status-running" />
            ) : (
              <Workflow size={13.5} className="shrink-0 text-brand-bright" />
            )}
            <span className="truncate text-xs font-medium text-foreground">复盘状态机</span>
            {baton?.active ? (
              <span className="shrink-0 rounded-full bg-brand/15 px-1.5 py-0.5 text-[10px] font-medium text-brand-bright">
                {phaseLabelZh(baton.active_phase || 'running')}
              </span>
            ) : guard?.circuit_open ? (
              <span className="shrink-0 rounded-full bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                已熔断
              </span>
            ) : !enabled ? (
              <span className="shrink-0 rounded-full bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                已暂停
              </span>
            ) : (
              <span className="shrink-0 rounded-full bg-emerald-500/12 px-1.5 py-0.5 text-[10px] text-emerald-700 dark:text-emerald-300">
                待命
              </span>
            )}
          </div>
          <div className="flex shrink-0 items-center gap-1">
            <button
              type="button"
              disabled={busyKey === 'toggle' || !overview}
              onClick={() =>
                void runAction(
                  'toggle',
                  () => updateTriadConfig(agentId, { review_enabled: !enabled }),
                  enabled ? '已暂停自动复盘' : '已启用自动复盘',
                )
              }
              className="inline-flex h-6 items-center gap-1 rounded border border-border/70 bg-background px-1.5 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-45"
              title={enabled ? '暂停自动触发复盘' : '启用自动触发复盘'}
            >
              {enabled ? <Pause size={10.5} /> : <Play size={10.5} />}
              <span>{enabled ? '暂停' : '启用'}</span>
            </button>
            <button
              type="button"
              onClick={onRefresh}
              aria-label="刷新状态机"
              title="刷新状态机"
              className="inline-flex size-6 items-center justify-center rounded border border-border/70 bg-background text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              <RefreshCw size={11} className={loading ? 'animate-spin' : ''} />
            </button>
          </div>
        </div>

        {/* 4-stage visual state machine pipeline */}
        <div className="grid grid-cols-4 gap-1" aria-label="状态机阶段流水线">
          {SM_STAGES.map((stage, idx) => {
            const isCurrent = baton?.active && stageIdx === idx
            const isPassed = baton?.active && stageIdx > idx
            return (
              <div
                key={stage.id}
                className={`flex flex-col items-center justify-center rounded-md border px-1 py-1.5 text-center transition-colors ${
                  isCurrent
                    ? 'border-brand/55 bg-brand/10 text-foreground shadow-2xs'
                    : isPassed
                      ? 'border-emerald-500/35 bg-emerald-500/8 text-emerald-700 dark:text-emerald-300'
                      : 'border-border/60 bg-background/70 text-muted-foreground'
                }`}
              >
                <span className="flex items-center gap-0.5 text-[10px] font-mono">
                  {isCurrent ? (
                    <Loader2 size={10} className="animate-spin text-status-running" />
                  ) : isPassed ? (
                    <CheckCircle2 size={10} />
                  ) : (
                    <span className="opacity-70">{stage.shortRole}</span>
                  )}
                </span>
                <span className="mt-0.5 text-[10.5px] leading-none font-medium">{stage.label}</span>
              </div>
            )
          })}
        </div>

        {/* Compact quota + branch meta */}
        <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1 text-[10.5px] text-muted-foreground">
          <span className="tabular-nums">
            今日自动配额 {guard?.auto_runs_today ?? 0}/{guard?.daily_budget ?? 8}
          </span>
          {overview?.device_branch && (
            <span className="inline-flex max-w-[12rem] items-center gap-1 truncate font-mono text-[10px]">
              <GitBranch size={10} className="shrink-0" />
              <span className="truncate">{overview.device_branch}</span>
            </span>
          )}
        </div>

        {/* Circuit breaker alert */}
        {guard?.circuit_open && (
          <div className="flex items-start justify-between gap-2 rounded-md border border-amber-500/40 bg-amber-500/10 px-2.5 py-1.5 text-[11px] text-amber-800 dark:text-amber-300">
            <div className="flex min-w-0 items-start gap-1.5">
              <ShieldAlert size={13} className="mt-0.5 shrink-0" />
              <span className="min-w-0 break-words">
                已熔断（连续失败 {guard.consecutive_failures}）：
                {guard.circuit_reason || '请排查后复位'}
              </span>
            </div>
            <button
              type="button"
              disabled={busyKey === 'reset'}
              onClick={() =>
                void runAction(
                  'reset',
                  () => updateTriadConfig(agentId, { reset_circuit_breaker: true }),
                  '熔断已复位',
                )
              }
              className="shrink-0 rounded border border-amber-500/40 bg-background px-1.5 py-0.5 text-[10.5px] font-medium hover:bg-muted disabled:opacity-50"
            >
              复位
            </button>
          </div>
        )}

        {/* Manual trigger bar */}
        <form
          onSubmit={(e) => {
            e.preventDefault()
            submitTrigger()
          }}
          className="flex items-center gap-1.5"
        >
          <input
            value={focusPrompt}
            onChange={(e) => setFocusPrompt(e.target.value)}
            placeholder="输入本轮复盘关注点（可选）…"
            disabled={Boolean(baton?.active)}
            className="h-7 min-w-0 flex-1 rounded-md border border-border/80 bg-background px-2 text-[11.5px] text-foreground placeholder:text-muted-foreground/75 outline-none focus:border-foreground/40 disabled:opacity-55"
          />
          <button
            type="submit"
            disabled={busyKey === 'trigger' || Boolean(baton?.active)}
            className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md bg-foreground px-2.5 text-[11.5px] font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-45"
          >
            {baton?.active || busyKey === 'trigger' ? (
              <Loader2 size={11.5} className="animate-spin" />
            ) : (
              <Play size={11} />
            )}
            <span>{baton?.active ? '运行中' : '触发一轮'}</span>
          </button>
        </form>

        {actionMsg && (
          <div className="rounded bg-emerald-500/10 px-2 py-1 text-[11px] text-emerald-700 dark:text-emerald-300">
            {actionMsg}
          </div>
        )}
        {actionErr && (
          <div
            role="alert"
            className="rounded border border-destructive/35 bg-destructive/10 px-2 py-1 text-[11px] text-destructive"
          >
            {actionErr}
          </div>
        )}
      </div>

      {/* Sub-navigation: Runs / Lessons / Model Config */}
      <div className="flex shrink-0 items-center gap-1 border-b border-border/70 bg-background px-3 py-1.5">
        {(
          [
            { id: 'runs', label: `流转记录 (${runs.length})`, icon: History },
            { id: 'lessons', label: `经验 (${totalLessons})`, icon: BookOpen },
            { id: 'config', label: '模型配置', icon: SlidersHorizontal },
          ] as const
        ).map((item) => {
          const Icon = item.icon
          const active = subTab === item.id
          return (
            <button
              key={item.id}
              type="button"
              aria-pressed={active}
              onClick={() => setSubTab(item.id)}
              className={`inline-flex h-6 items-center gap-1 rounded-md px-2 text-[11.5px] transition-colors ${
                active
                  ? 'bg-muted font-medium text-foreground'
                  : 'text-muted-foreground hover:bg-muted/50 hover:text-foreground'
              }`}
            >
              <Icon size={11.5} />
              <span>{item.label}</span>
            </button>
          )
        })}
      </div>

      {/* Scrollable Body */}
      <div className="min-h-0 flex-1 overflow-y-auto p-3">
        {subTab === 'runs' ? (
          <div className="space-y-2.5">
            <div className="flex flex-wrap items-center gap-1">
              {(
                [
                  { id: 'all', label: '全部' },
                  { id: 'promoted', label: '已晋升' },
                  { id: 'dropped', label: '已终止' },
                  { id: 'noop', label: '无变更' },
                ] as const
              ).map((f) => (
                <button
                  key={f.id}
                  type="button"
                  aria-pressed={runFilter === f.id}
                  onClick={() => setRunFilter(f.id)}
                  className={`rounded-full border px-2 py-0.5 text-[10.5px] transition-colors ${
                    runFilter === f.id
                      ? 'border-foreground/30 bg-muted font-medium text-foreground'
                      : 'border-border/70 bg-background text-muted-foreground hover:text-foreground'
                  }`}
                >
                  {f.label}
                </button>
              ))}
            </div>

            {loading && !overview ? (
              <p className="py-6 text-center text-xs text-muted-foreground">正在加载状态机记录…</p>
            ) : filteredRuns.length === 0 ? (
              <div className="rounded-lg border border-dashed border-border/80 px-3 py-8 text-center text-xs text-muted-foreground">
                暂无匹配的复盘流转记录；可点击上方「触发一轮」立即发起复盘。
              </div>
            ) : (
              <div className="space-y-2">
                {filteredRuns.slice(0, 20).map((run) => {
                  const badge = statusBadge(run.status)
                  const expanded = expandedRunId === run.id
                  return (
                    <div
                      key={run.id}
                      className="rounded-lg border border-border/70 bg-card/70 text-[11.5px] transition-colors hover:border-border-accent"
                    >
                      <div
                        role="button"
                        tabIndex={0}
                        onClick={() => setExpandedRunId(expanded ? null : run.id)}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter' || e.key === ' ') {
                            e.preventDefault()
                            setExpandedRunId(expanded ? null : run.id)
                          }
                        }}
                        className="cursor-pointer space-y-1.5 p-2.5"
                      >
                        <div className="flex items-center justify-between gap-1.5">
                          <div className="flex min-w-0 flex-wrap items-center gap-1">
                            {expanded ? (
                              <ChevronDown size={12} className="shrink-0 text-muted-foreground" />
                            ) : (
                              <ChevronRight size={12} className="shrink-0 text-muted-foreground" />
                            )}
                            <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${badge.cls}`}>
                              {badge.label}
                            </span>
                            {run.proposal_kind && (
                              <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                                {proposalKindZh(run.proposal_kind)}
                              </span>
                            )}
                            {run.rolled_back && (
                              <span className="rounded bg-amber-500/12 px-1.5 py-0.5 text-[10px] text-amber-700 dark:text-amber-300">
                                已回滚
                              </span>
                            )}
                          </div>
                          <span className="shrink-0 text-[10px] tabular-nums text-muted-foreground">
                            {formatRunAge(run.updated_at)}
                          </span>
                        </div>

                        <div className="line-clamp-2 font-medium leading-snug text-foreground">
                          {run.proposal_title || run.outcome_reason || phaseLabelZh(run.phase)}
                        </div>

                        {run.outcome_reason && run.proposal_title && (
                          <div className="line-clamp-2 text-[11px] text-muted-foreground">
                            {run.outcome_reason}
                          </div>
                        )}

                        <div className="flex flex-wrap items-center justify-between gap-1.5 pt-0.5">
                          <div className="flex flex-wrap items-center gap-1 text-[10px] text-muted-foreground">
                            {run.steps.map((step, i) => (
                              <span key={step.id} className="inline-flex items-center gap-0.5">
                                {i > 0 && <span className="opacity-40">→</span>}
                                <span className="rounded bg-muted/80 px-1 py-0.5">
                                  {roleLabelZh(step.role)}:{decisionLabelZh(step.decision)}
                                  {step.lesson_updated ? '·自省' : ''}
                                </span>
                              </span>
                            ))}
                          </div>
                          {run.can_rollback && !run.rolled_back && (
                            <button
                              type="button"
                              disabled={busyKey === `rollback:${run.id}`}
                              onClick={(e) => {
                                e.stopPropagation()
                                void runAction(
                                  `rollback:${run.id}`,
                                  () => rollbackTriadProposal(agentId, run.id),
                                  '已回滚该次复盘改动',
                                )
                              }}
                              className="inline-flex shrink-0 items-center gap-1 rounded border border-border bg-background px-1.5 py-0.5 text-[10.5px] text-foreground hover:bg-muted disabled:opacity-50"
                            >
                              <RotateCcw size={10} />
                              <span>{busyKey === `rollback:${run.id}` ? '回滚中…' : '一键回滚'}</span>
                            </button>
                          )}
                        </div>
                      </div>

                      {expanded && (
                        <div className="space-y-2 border-t border-border/60 bg-muted/20 p-2.5 text-[11px]">
                          {run.worktree_branch && (
                            <div className="inline-flex items-center gap-1 rounded bg-background px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                              <GitBranch size={10} />
                              <span>
                                {run.worktree_branch}
                                {typeof run.test_exit_code === 'number'
                                  ? ` · exit ${run.test_exit_code}`
                                  : ''}
                              </span>
                            </div>
                          )}
                          {run.steps.length === 0 ? (
                            <p className="text-muted-foreground">暂无详细步骤记录。</p>
                          ) : (
                            <ol className="space-y-1.5">
                              {run.steps.map((step) => (
                                <li
                                  key={step.id}
                                  className="rounded-md border border-border/60 bg-background/90 p-2"
                                >
                                  <div className="flex flex-wrap items-center justify-between gap-1 text-[10.5px]">
                                    <span className="font-medium text-foreground">
                                      #{step.step_seq} {roleLabelZh(step.role)} · {phaseLabelZh(step.phase)}
                                    </span>
                                    <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                                      {decisionLabelZh(step.decision)}
                                    </span>
                                  </div>
                                  {step.summary && (
                                    <p className="mt-1 whitespace-pre-wrap text-[11px] leading-relaxed text-foreground/85">
                                      {step.summary}
                                    </p>
                                  )}
                                  {step.upstream_fault && (
                                    <p className="mt-1 text-[10.5px] text-amber-700 dark:text-amber-300">
                                      上游追责：{step.upstream_fault}
                                    </p>
                                  )}
                                  {step.lesson_updated && step.lesson_note && (
                                    <p className="mt-1 text-[10.5px] text-brand-bright">
                                      经验更新：{step.lesson_note}
                                    </p>
                                  )}
                                </li>
                              ))}
                            </ol>
                          )}
                        </div>
                      )}
                    </div>
                  )
                })}
              </div>
            )}
          </div>
        ) : subTab === 'lessons' ? (
          <div className="space-y-3">
            {(['reviewer', 'guardian', 'builder'] as TriadRoleKey[]).map((rk) => {
              const items = overview?.role_lessons?.[rk] ?? []
              return (
                <section
                  key={rk}
                  className="space-y-1.5 rounded-lg border border-border/70 bg-card/60 p-2.5"
                >
                  <div className="flex items-center justify-between gap-2 text-xs">
                    <span className="font-medium text-foreground">
                      {roleLabelZh(rk)}（{items.length}/{maxLessons}）
                    </span>
                    {items.length > 0 && (
                      <button
                        type="button"
                        disabled={busyKey === `lesson:${rk}`}
                        onClick={() =>
                          void runAction(
                            `lesson:${rk}`,
                            () => rollbackRoleLessons(agentId, rk),
                            `已回退${roleLabelZh(rk)}上版经验`,
                          )
                        }
                        className="inline-flex items-center gap-1 rounded border border-border bg-background px-1.5 py-0.5 text-[10.5px] text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-50"
                      >
                        <RotateCcw size={10} />
                        <span>回退上版</span>
                      </button>
                    )}
                  </div>
                  {items.length === 0 ? (
                    <p className="text-[11px] text-muted-foreground">暂无该阶段沉淀的自省经验。</p>
                  ) : (
                    <ul className="space-y-1">
                      {items.map((ls) => (
                        <li
                          key={ls.id}
                          className="rounded bg-muted/45 px-2 py-1.5 text-[11px] leading-relaxed text-foreground/90"
                        >
                          {ls.ordinal}. {ls.text}
                        </li>
                      ))}
                    </ul>
                  )}
                </section>
              )
            })}
          </div>
        ) : (
          <div className="space-y-3 rounded-lg border border-border/70 bg-card/60 p-3">
            <div>
              <div className="text-xs font-medium text-foreground">各阶段模型覆盖</div>
              <p className="mt-0.5 text-[11px] text-muted-foreground">
                留空则继承当前智能体的默认模型。
              </p>
            </div>
            <div className="space-y-2 text-[11.5px]">
              <label className="block space-y-1">
                <span className="text-muted-foreground">审校 A（提案与终审）</span>
                <input
                  value={reviewerModel}
                  onChange={(e) => setReviewerModel(e.target.value)}
                  placeholder="继承智能体默认模型"
                  className="h-8 w-full rounded-md border border-border/80 bg-background px-2 font-mono text-[11.5px] text-foreground outline-none focus:border-foreground/40"
                />
              </label>
              <label className="block space-y-1">
                <span className="text-muted-foreground">守门 B（风险与质量把关）</span>
                <input
                  value={guardianModel}
                  onChange={(e) => setGuardianModel(e.target.value)}
                  placeholder="继承智能体默认模型"
                  className="h-8 w-full rounded-md border border-border/80 bg-background px-2 font-mono text-[11.5px] text-foreground outline-none focus:border-foreground/40"
                />
              </label>
              <label className="block space-y-1">
                <span className="text-muted-foreground">实作 C（隔离 Worktree 实施与测试）</span>
                <input
                  value={builderModel}
                  onChange={(e) => setBuilderModel(e.target.value)}
                  placeholder="继承智能体默认模型"
                  className="h-8 w-full rounded-md border border-border/80 bg-background px-2 font-mono text-[11.5px] text-foreground outline-none focus:border-foreground/40"
                />
              </label>
            </div>
            <button
              type="button"
              disabled={busyKey === 'models'}
              onClick={() =>
                void runAction(
                  'models',
                  () =>
                    updateTriadConfig(agentId, {
                      reviewer_model: reviewerModel.trim(),
                      guardian_model: guardianModel.trim(),
                      builder_model: builderModel.trim(),
                    }),
                  '已保存状态机阶段模型配置',
                )
              }
              className="inline-flex h-8 items-center rounded-md bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-45"
            >
              {busyKey === 'models' ? '保存中…' : '保存配置'}
            </button>
          </div>
        )}
      </div>
    </div>
  )
}
