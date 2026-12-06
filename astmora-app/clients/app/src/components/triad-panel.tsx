import { useState } from 'react'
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
  Wrench,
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
      className="flex shrink-0 items-center gap-0.5"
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
            className={`inline-flex h-7 flex-none items-center gap-1 rounded-md px-2 text-[12.5px] font-normal transition-colors ${
              selected
                ? 'bg-muted text-foreground'
                : isHoldingBaton
                  ? 'bg-brand/10 text-foreground hover:bg-brand/15'
                  : !enabled
                    ? 'text-muted-foreground/60 hover:bg-muted/60 hover:text-foreground'
                    : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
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

function phaseLabelZh(phase: string): string {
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

function statusBadge(status: string): { label: string; cls: string } {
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

function roleLabelZh(role: string): string {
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
  const [lessonsOpen, setLessonsOpen] = useState(true)
  const [runsOpen, setRunsOpen] = useState(false)

  const roleKey = sessionIdToTriadRole(sessionId)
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

  return (
    <div className="shrink-0 border-b border-border/60 bg-muted/20 px-4 py-2.5">
      <div className="mx-auto flex w-full max-w-[1440px] flex-col gap-2">
        {/* Top Baton Control Strip */}
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2 text-[12.5px]">
            <span className="font-medium text-foreground">{roleTitle}</span>
            <span className="text-border">|</span>
            <div className="inline-flex items-center gap-1 text-[11.5px]">
              {stages.map((st, idx) => {
                const isLive = Boolean(
                  baton?.active && baton.active_phase && st.activePhases.includes(baton.active_phase),
                )
                return (
                  <span key={st.key} className="inline-flex items-center gap-1">
                    {idx > 0 && <span className="text-muted-foreground/50">→</span>}
                    <button
                      type="button"
                      onClick={() => onSelectSession(st.sid)}
                      className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 transition-colors ${
                        isLive
                          ? 'bg-brand/15 font-medium text-foreground'
                          : 'text-muted-foreground hover:bg-muted hover:text-foreground'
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
              <span className="rounded bg-brand/10 px-1.5 py-0.5 text-[11px] text-foreground">
                {phaseLabelZh(baton.active_phase)}
              </span>
            ) : (
              <span className="text-[11px] text-muted-foreground">
                {!enabled
                  ? '已暂停'
                  : guard?.circuit_open
                    ? '已熔断'
                    : `空闲 · 今日自动 ${guard?.auto_runs_today ?? 0}/${guard?.daily_budget ?? 8}`}
              </span>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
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
              <span>{baton?.active ? '接力运行中…' : '触发一轮接力'}</span>
            </button>
            <button
              type="button"
              disabled={busy}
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
              <span>{enabled ? '暂停自动' : '恢复自动'}</span>
            </button>
            <button
              type="button"
              onClick={onBackToMain}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-[11.5px] text-muted-foreground hover:bg-muted hover:text-foreground"
            >
              <ArrowLeft size={12} />
              <span>主会话</span>
            </button>
          </div>
        </div>

        {/* Collapsible Drawers Row: Role Self-Reflection Lessons (<=5) + Recent Baton Runs */}
        <div className="flex flex-wrap items-center gap-3 text-[11.5px] text-muted-foreground">
          <button
            type="button"
            onClick={() => setLessonsOpen((v) => !v)}
            className="inline-flex items-center gap-1 hover:text-foreground"
          >
            {lessonsOpen ? <ChevronDown size={12.5} /> : <ChevronRight size={12.5} />}
            <BookOpen size={12} />
            <span>
              本角色自省经验 ({currentLessons.length}/{maxCap})
            </span>
          </button>
          <button
            type="button"
            onClick={() => setRunsOpen((v) => !v)}
            className="inline-flex items-center gap-1 hover:text-foreground"
          >
            {runsOpen ? <ChevronDown size={12.5} /> : <ChevronRight size={12.5} />}
            <History size={12} />
            <span>最近接力记录 ({recentRuns.length})</span>
          </button>
          <span className="ms-auto hidden text-[11px] text-muted-foreground/80 md:inline">
            异步单令牌串行 · 插件自动发版分支{' '}
            <code className="font-mono">{overview?.device_branch || 'device/local'}</code>
          </span>
        </div>

        {/* Active Role Lessons Panel (Hard cap <= 5) */}
        {lessonsOpen && (
          <div className="rounded-md border border-border/60 bg-background/70 px-3 py-2 text-[12px]">
            <div className="mb-1 flex items-center justify-between gap-2">
              <span className="text-[11px] font-medium text-muted-foreground">
                {roleLabelZh(roleKey)}自省经验簿（硬上限 ≤{maxCap} 条；满额强制 replace/merge）
              </span>
              {currentLessons.length > 0 && (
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
            </div>
            {currentLessons.length === 0 ? (
              <p className="text-[11.5px] text-muted-foreground">
                暂无沉淀规则。每当下游判定本角色上游有误时，会自动触发本角色自省并更新此经验簿。
              </p>
            ) : (
              <ul className="flex flex-col gap-1">
                {currentLessons.map((lesson) => (
                  <li key={lesson.id} className="flex items-start gap-2 leading-snug">
                    <span className="mt-0.5 shrink-0 rounded bg-muted px-1 font-mono text-[10px] text-muted-foreground">
                      {lesson.id}
                    </span>
                    <div className="min-w-0 flex-1">
                      <span className="text-foreground">{lesson.text}</span>
                      {lesson.reason ? (
                        <span className="ms-1.5 text-[11px] text-muted-foreground">
                          （校准：{lesson.reason}）
                        </span>
                      ) : null}
                    </div>
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}

        {/* Recent Baton Runs Timeline with Upstream Reflection Badges & 1-Click Rollback */}
        {runsOpen && (
          <div className="flex flex-col gap-1.5 rounded-md border border-border/60 bg-background/70 p-2.5 text-[12px]">
            {recentRuns.length === 0 ? (
              <p className="text-[11.5px] text-muted-foreground">暂无接力记录。</p>
            ) : (
              recentRuns.map((run) => {
                const badge = statusBadge(run.status)
                const reflectCount = run.steps.filter((s) => s.lesson_updated).length
                return (
                  <div
                    key={run.id}
                    className="flex flex-col gap-1 rounded border border-border/50 bg-background px-2.5 py-2"
                  >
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
              })
            )}
          </div>
        )}
      </div>
    </div>
  )
}
