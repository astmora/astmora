import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  BrainCircuit,
  CheckCircle2,
  Clock,
  Forward,
  GitBranch,
  Loader2,
  Play,
  ShieldAlert,
  ShieldCheck,
  Square,
} from 'lucide-react'
import { useEffect, useState } from 'react'

import {
  getHubAutonomy,
  getHubBrains,
  getHubGatekeeper,
  listHubDecisions,
  pulseHubAutonomy,
  stopHubBrain,
  updateHubAutonomy,
  updateHubGatekeeper,
  type HubAutonomyPolicy,
  type HubBrainStatus,
  type HubGatekeeperPolicy,
} from '@/api'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'

type HubModelOverrideField =
  | 'research_model'
  | 'dispatch_model'
  | 'action_model'
  | 'forge_model'
  | 'ops_model'

const BRAIN_MODEL_FIELD_BY_ID: Record<string, HubModelOverrideField> = {
  'brain-ops': 'ops_model',
}

const FORK_ROLE_MODEL_FIELDS: ReadonlyArray<{
  key: Exclude<HubModelOverrideField, 'ops_model'>
  label: string
}> = [
  { key: 'research_model', label: '情报调研分支' },
  { key: 'action_model', label: '事务行动分支' },
  { key: 'forge_model', label: '能力锻造分支' },
  { key: 'dispatch_model', label: '通用/编排分支' },
]

const FALLBACK_BRAINS: HubBrainStatus[] = [
  {
    session_id: 'brain-ops',
    role: 'ops',
    label: '后台',
    goal: '后台 · 队列消费、并发分支、健康巡检与进化',
    exists: false,
    running: false,
    queued_count: 0,
    active_directive: null,
    engine: { type: 'api' },
    policy_model: null,
    session_model: null,
    entry_count: 0,
  },
]

function statusLabel(status: string): { text: string; cls: string; Icon: typeof CheckCircle2 } {
  if (status === 'auto_resolved') {
    return {
      text: '中枢已代决',
      cls: 'bg-emerald-500/12 text-emerald-600 dark:text-emerald-400',
      Icon: CheckCircle2,
    }
  }
  if (status === 'timed_out') {
    return {
      text: '超时已转交',
      cls: 'bg-amber-500/12 text-amber-600 dark:text-amber-400',
      Icon: Clock,
    }
  }
  return {
    text: '已升级用户',
    cls: 'bg-sky-500/12 text-sky-600 dark:text-sky-400',
    Icon: Forward,
  }
}

function kindLabel(kind: string): string {
  switch (kind) {
    case 'choice':
      return '选项'
    case 'approval':
      return '审批'
    case 'incident':
      return '分诊'
    case 'evolution':
      return '进化'
    case 'autonomy':
      return '自主演进'
    default:
      return kind
  }
}

export function HubGatekeeperDialog({
  open,
  onOpenChange,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const queryClient = useQueryClient()
  const [modelDrafts, setModelDrafts] = useState<Record<string, string>>({})

  const gkQuery = useQuery({
    queryKey: ['hub-gatekeeper'],
    queryFn: getHubGatekeeper,
    enabled: open,
    staleTime: 5_000,
  })

  const decisionsQuery = useQuery({
    queryKey: ['hub-decisions'],
    queryFn: () => listHubDecisions({ limit: 40 }),
    enabled: open,
    staleTime: 5_000,
  })

  const autonomyQuery = useQuery({
    queryKey: ['hub-autonomy'],
    queryFn: getHubAutonomy,
    enabled: open,
    staleTime: 5_000,
  })

  const brainsQuery = useQuery({
    queryKey: ['hub-brains'],
    queryFn: getHubBrains,
    enabled: open,
    staleTime: 5_000,
  })

  useEffect(() => {
    const onGatekeeper = () => {
      void queryClient.invalidateQueries({ queryKey: ['hub-gatekeeper'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-decisions'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-autonomy'] })
    }
    const onBrains = () => {
      void queryClient.invalidateQueries({ queryKey: ['hub-brains'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-autonomy'] })
    }
    window.addEventListener('astmora:hub-gatekeeper', onGatekeeper)
    window.addEventListener('astmora:hub-brains', onBrains)
    return () => {
      window.removeEventListener('astmora:hub-gatekeeper', onGatekeeper)
      window.removeEventListener('astmora:hub-brains', onBrains)
    }
  }, [queryClient])

  const patchMutation = useMutation({
    mutationFn: (patch: Partial<HubGatekeeperPolicy>) => updateHubGatekeeper(patch),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['hub-gatekeeper'] })
      void queryClient.invalidateQueries({ queryKey: ['choices'] })
      void queryClient.invalidateQueries({ queryKey: ['approvals'] })
    },
  })

  const autonomyPatchMutation = useMutation({
    mutationFn: (patch: Partial<HubAutonomyPolicy>) => updateHubAutonomy(patch),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['hub-autonomy'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-brains'] })
    },
  })

  const pulseMutation = useMutation({
    mutationFn: (mode: 'ops' | 'dispatch' | 'research' | 'evolve') =>
      pulseHubAutonomy({ mode }),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['hub-autonomy'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-brains'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-decisions'] })
    },
  })

  const stopMutation = useMutation({
    mutationFn: (brainId: string) => stopHubBrain(brainId, '控制台手动停止'),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['hub-brains'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-autonomy'] })
    },
  })

  const policy = gkQuery.data?.policy
  const autonomy = autonomyQuery.data
  const decisions = decisionsQuery.data?.items ?? []
  const brains = brainsQuery.data?.brains ?? autonomy?.brains ?? FALLBACK_BRAINS
  const forks = brainsQuery.data?.forks ?? []
  const sharedFacts = brainsQuery.data?.shared_facts ?? []
  const unconsolidatedMerges = brainsQuery.data?.unconsolidated_merges ?? 0
  const runningCount = brains.filter((b) => b.running).length
  const runningForksCount = forks.filter((f) => f.running).length
  const activeTotal = brainsQuery.data?.active_count ?? runningCount + runningForksCount
  const sortedForks = [
    ...forks.filter((f) => f.running),
    ...forks.filter((f) => !f.running),
  ].slice(0, 6)
  const pendingEventsCount =
    brainsQuery.data?.pending_events_count ?? autonomy?.pending_events_count ?? 0

  useEffect(() => {
    if (!autonomy?.policy) return
    setModelDrafts({
      research_model: autonomy.policy.research_model ?? '',
      dispatch_model: autonomy.policy.dispatch_model ?? '',
      action_model: autonomy.policy.action_model ?? '',
      forge_model: autonomy.policy.forge_model ?? '',
      ops_model: autonomy.policy.ops_model ?? '',
    })
  }, [
    autonomy?.policy?.research_model,
    autonomy?.policy?.dispatch_model,
    autonomy?.policy?.action_model,
    autonomy?.policy?.forge_model,
    autonomy?.policy?.ops_model,
  ])

  const commitModelField = (field: HubModelOverrideField) => {
    if (!autonomy?.policy) return
    const nextTrimmed = (modelDrafts[field] ?? '').trim()
    const current = (autonomy.policy[field] ?? '').trim()
    if (nextTrimmed === current) return
    autonomyPatchMutation.mutate({ [field]: nextTrimmed })
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex max-h-[85vh] max-w-2xl flex-col gap-0 overflow-hidden p-0">
        <DialogHeader className="border-b border-border px-5 py-4">
          <DialogTitle className="flex items-center gap-2 text-base">
            <ShieldCheck size={17} className="text-link" />
            <span>智能中枢 · 平衡守护与快慢双脑</span>
          </DialogTitle>
          <DialogDescription className="text-xs">
            主窗口负责快速对话、单步直办与把重活放进「后台」队列；「后台（brain-ops）」消费队列并通过并发分支执行、巡检、门禁代决与进化。
          </DialogDescription>
        </DialogHeader>

        <div className="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-4">
          {policy ? (
            <div className="space-y-3 rounded-xl border border-border bg-muted/25 p-3.5 text-xs">
              <label className="flex items-center justify-between gap-3">
                <div>
                  <div className="font-medium text-foreground">启用平衡守护</div>
                  <div className="text-[11px] text-muted-foreground">
                    关闭后所有选择与审批均直接送达人工弹窗
                  </div>
                </div>
                <input
                  type="checkbox"
                  checked={policy.enabled}
                  disabled={patchMutation.isPending}
                  onChange={(e) => patchMutation.mutate({ enabled: e.target.checked })}
                  className="size-4 accent-foreground"
                />
              </label>

              <div className="grid grid-cols-1 gap-2.5 border-t border-border/60 pt-3 sm:grid-cols-2">
                <label className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-background/60 px-3 py-2">
                  <span>拦截子专家 Choice 提问</span>
                  <input
                    type="checkbox"
                    checked={policy.intercept_choices}
                    disabled={!policy.enabled || patchMutation.isPending}
                    onChange={(e) =>
                      patchMutation.mutate({ intercept_choices: e.target.checked })
                    }
                    className="size-4 accent-foreground"
                  />
                </label>

                <label className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-background/60 px-3 py-2">
                  <span>预审限流超窗 (秒)</span>
                  <select
                    value={policy.choice_timeout_secs}
                    disabled={!policy.enabled || !policy.intercept_choices || patchMutation.isPending}
                    onChange={(e) =>
                      patchMutation.mutate({ choice_timeout_secs: Number(e.target.value) })
                    }
                    className="rounded border border-border bg-background px-2 py-0.5 text-xs"
                  >
                    <option value={30}>30s</option>
                    <option value={60}>60s</option>
                    <option value={90}>90s</option>
                    <option value={150}>150s</option>
                  </select>
                </label>

                <label className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-background/60 px-3 py-2">
                  <span>预审低/中风险工具审批</span>
                  <input
                    type="checkbox"
                    checked={policy.intercept_approvals}
                    disabled={!policy.enabled || patchMutation.isPending}
                    onChange={(e) =>
                      patchMutation.mutate({ intercept_approvals: e.target.checked })
                    }
                    className="size-4 accent-foreground"
                  />
                </label>

                <label className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-background/60 px-3 py-2">
                  <span>自动批准上限等级</span>
                  <select
                    value={policy.max_auto_approve_risk}
                    disabled={!policy.enabled || !policy.intercept_approvals || patchMutation.isPending}
                    onChange={(e) =>
                      patchMutation.mutate({
                        max_auto_approve_risk: e.target.value as 'low' | 'medium' | 'high',
                      })
                    }
                    className="rounded border border-border bg-background px-2 py-0.5 text-xs"
                  >
                    <option value="low">仅 Low</option>
                    <option value="medium">Low / Medium（推荐）</option>
                    <option value="high">含 High（不含 Critical）</option>
                  </select>
                </label>

                <label className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-background/60 px-3 py-2">
                  <span>后台分诊报错与卡住工单</span>
                  <input
                    type="checkbox"
                    checked={policy.intercept_incidents}
                    disabled={!policy.enabled || patchMutation.isPending}
                    onChange={(e) =>
                      patchMutation.mutate({ intercept_incidents: e.target.checked })
                    }
                    className="size-4 accent-foreground"
                  />
                </label>

                <label className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-background/60 px-3 py-2">
                  <span>代决后在工作台留痕摘要</span>
                  <input
                    type="checkbox"
                    checked={policy.notify_on_auto_decision}
                    disabled={!policy.enabled || patchMutation.isPending}
                    onChange={(e) =>
                      patchMutation.mutate({ notify_on_auto_decision: e.target.checked })
                    }
                    className="size-4 accent-foreground"
                  />
                </label>
              </div>

              <div className="flex items-start gap-2 rounded-lg border border-amber-500/25 bg-amber-500/8 px-3 py-2 text-[11px] text-amber-800 dark:text-amber-200">
                <ShieldAlert size={14} className="mt-0.5 shrink-0" />
                <span>
                  安全红线由内核强执行：永久项目授权（allow_project）、Critical 风险、中枢自批、凭证读取及外网 E2EE 群审批一律直达人工，不可被智能体覆盖。
                </span>
              </div>
            </div>
          ) : (
            <p className="text-xs text-muted-foreground">正在加载策略…</p>
          )}

          {autonomy ? (
            <div className="space-y-3 rounded-xl border border-border bg-muted/25 p-3.5 text-xs">
              <div className="flex items-center justify-between gap-3">
                <div className="flex items-start gap-2">
                  <BrainCircuit size={15} className="mt-0.5 shrink-0 text-link" />
                  <div>
                    <div className="font-medium text-foreground">
                      后台（brain-ops）与并发上下文分支
                    </div>
                    <div className="text-[11px] text-muted-foreground tabular-nums">
                      今日循环 {autonomy.state.cycles_today}/{autonomy.policy.max_daily_cycles} ·
                      活跃分支 {runningForksCount} · 共享记忆 {sharedFacts.length} 条 · 待整理合并{' '}
                      {unconsolidatedMerges}/5 · 告警 {autonomy.sensor.health_alerts.length} 条 ·
                      待汇总汇报 {pendingEventsCount} 条 · 活记忆 {autonomy.mind_files.length} 份
                    </div>
                  </div>
                </div>
                <div className="flex items-center gap-2">
                  {activeTotal > 0 ? (
                    <span className="rounded bg-emerald-500/15 px-2 py-0.5 text-[10.5px] font-medium text-emerald-600 dark:text-emerald-400 tabular-nums">
                      {activeTotal} 个运行中
                    </span>
                  ) : null}
                  <input
                    type="checkbox"
                    checked={autonomy.policy.enabled}
                    disabled={autonomyPatchMutation.isPending}
                    onChange={(e) =>
                      autonomyPatchMutation.mutate({ enabled: e.target.checked })
                    }
                    className="size-4 accent-foreground"
                    aria-label="启用中枢自主大脑"
                  />
                </div>
              </div>

              <div className="space-y-2">
                {brains.map((brain) => {
                  const busy = brain.running || brain.queued_count > 0
                  const field = BRAIN_MODEL_FIELD_BY_ID[brain.session_id]
                  const draftVal = field ? (modelDrafts[field] ?? '') : ''
                  return (
                    <div
                      key={brain.session_id}
                      className="rounded-lg border border-border/65 bg-background/70 px-3 py-2"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex min-w-0 items-center gap-2">
                          {brain.running ? (
                            <Loader2 size={12} className="shrink-0 animate-spin text-amber-500" />
                          ) : (
                            <span className="size-1.5 shrink-0 rounded-full bg-muted-foreground/45" />
                          )}
                          <span className="font-medium text-foreground">{brain.label}</span>
                          <span className="font-mono text-[10.5px] text-muted-foreground">
                            {brain.session_id}
                          </span>
                          <span
                            className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                              brain.running
                                ? 'bg-amber-500/15 text-amber-600 dark:text-amber-400'
                                : 'bg-muted text-muted-foreground'
                            }`}
                          >
                            {brain.running ? '运行中' : '空闲'}
                          </span>
                          {brain.queued_count > 0 ? (
                            <span className="rounded bg-sky-500/15 px-1.5 py-0.5 text-[10px] font-medium text-sky-600 dark:text-sky-400 tabular-nums">
                              +{brain.queued_count} 排队
                            </span>
                          ) : null}
                        </div>

                        <div className="flex items-center gap-2">
                          {field ? (
                            <input
                              type="text"
                              aria-label={`${brain.label}模型覆盖`}
                              value={draftVal}
                              placeholder="跟随中枢默认模型"
                              disabled={autonomyPatchMutation.isPending}
                              onChange={(e) =>
                                setModelDrafts((curr) => ({
                                  ...curr,
                                  [field]: e.target.value,
                                }))
                              }
                              onBlur={() => commitModelField(field)}
                              onKeyDown={(e) => {
                                if (e.key === 'Enter') {
                                  e.preventDefault()
                                  commitModelField(field)
                                }
                              }}
                              className="h-6 w-40 rounded border border-border bg-background px-2 font-mono text-[11px] text-foreground placeholder:text-muted-foreground/70 outline-none focus:border-muted-foreground"
                            />
                          ) : null}
                          {busy ? (
                            <button
                              type="button"
                              disabled={stopMutation.isPending}
                              onClick={() => stopMutation.mutate(brain.session_id)}
                              className="inline-flex h-6 items-center gap-1 rounded border border-destructive/35 bg-destructive/10 px-2 text-[10.5px] font-medium text-destructive transition hover:bg-destructive/20 disabled:opacity-50"
                            >
                              <Square size={10} />
                              <span>停止</span>
                            </button>
                          ) : null}
                        </div>
                      </div>
                      <p className="mt-1 truncate text-[11px] text-muted-foreground">
                        {brain.active_directive
                          ? `当前指令：${brain.active_directive.title}`
                          : brain.goal}
                      </p>
                    </div>
                  )
                })}
              </div>

              <div className="space-y-1.5 rounded-lg border border-border/60 bg-background/50 p-2.5">
                <div className="text-[11px] font-medium text-muted-foreground">
                  分支角色模型覆盖（可选，留空跟随中枢默认）
                </div>
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  {FORK_ROLE_MODEL_FIELDS.map(({ key, label }) => (
                    <label
                      key={key}
                      className="flex items-center justify-between gap-2 rounded border border-border/50 bg-background/70 px-2.5 py-1.5"
                    >
                      <span className="shrink-0 text-[11px] text-foreground">{label}</span>
                      <input
                        type="text"
                        aria-label={`${label}模型覆盖`}
                        value={modelDrafts[key] ?? ''}
                        placeholder="跟随中枢默认模型"
                        disabled={autonomyPatchMutation.isPending}
                        onChange={(e) =>
                          setModelDrafts((curr) => ({
                            ...curr,
                            [key]: e.target.value,
                          }))
                        }
                        onBlur={() => commitModelField(key)}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter') {
                            e.preventDefault()
                            commitModelField(key)
                          }
                        }}
                        className="h-6 min-w-0 flex-1 rounded border border-border bg-background px-2 font-mono text-[11px] text-foreground placeholder:text-muted-foreground/70 outline-none focus:border-muted-foreground"
                      />
                    </label>
                  ))}
                </div>
              </div>

              {sortedForks.length > 0 ? (
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between text-[11px] font-medium text-muted-foreground">
                    <span>活跃与最近上下文分支</span>
                    <span className="tabular-nums">共 {forks.length} 个</span>
                  </div>
                  <div className="space-y-1.5">
                    {sortedForks.map((fork) => {
                      const forkStatusBadge =
                        fork.status === 'running'
                          ? {
                              text: '运行中',
                              cls: 'bg-amber-500/15 text-amber-600 dark:text-amber-400',
                            }
                          : fork.status === 'completed'
                            ? {
                                text: '已完成',
                                cls: 'bg-emerald-500/12 text-emerald-600 dark:text-emerald-400',
                              }
                            : fork.status === 'failed'
                              ? {
                                  text: '失败',
                                  cls: 'bg-destructive/12 text-destructive',
                                }
                              : {
                                  text: '已取消',
                                  cls: 'bg-muted text-muted-foreground',
                                }
                      const forkDetail = fork.running
                        ? fork.goal
                        : fork.summary || fork.error || fork.goal
                      return (
                        <div
                          key={fork.session_id}
                          className="rounded-lg border border-border/65 bg-background/70 px-3 py-2"
                        >
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <div className="flex min-w-0 items-center gap-1.5">
                              {fork.running ? (
                                <Loader2 size={12} className="shrink-0 animate-spin text-amber-500" />
                              ) : (
                                <GitBranch size={11} className="shrink-0 text-sky-500" />
                              )}
                              <span className="rounded bg-sky-500/12 px-1.5 py-0.5 text-[10px] font-medium text-sky-600 dark:text-sky-400">
                                {fork.label}
                              </span>
                              <span className="truncate font-mono text-[10.5px] text-muted-foreground">
                                {fork.session_id}
                              </span>
                              <span
                                className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${forkStatusBadge.cls}`}
                              >
                                {forkStatusBadge.text}
                              </span>
                            </div>
                            {fork.running ? (
                              <button
                                type="button"
                                disabled={stopMutation.isPending}
                                onClick={() => stopMutation.mutate(fork.session_id)}
                                className="inline-flex h-6 items-center gap-1 rounded border border-destructive/35 bg-destructive/10 px-2 text-[10.5px] font-medium text-destructive transition hover:bg-destructive/20 disabled:opacity-50"
                              >
                                <Square size={10} />
                                <span>停止</span>
                              </button>
                            ) : null}
                          </div>
                          {forkDetail ? (
                            <p
                              className="mt-1 truncate text-[11px] text-muted-foreground"
                              title={forkDetail}
                            >
                              {forkDetail}
                            </p>
                          ) : null}
                        </div>
                      )
                    })}
                  </div>
                </div>
              ) : null}

              <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                {(
                  [
                    ['ops', '运维巡检'],
                    ['dispatch', '队列推进'],
                    ['research', '战略诊断'],
                    ['evolve', '触发进化'],
                  ] as const
                ).map(([mode, label]) => (
                  <button
                    key={mode}
                    type="button"
                    disabled={pulseMutation.isPending}
                    onClick={() => pulseMutation.mutate(mode)}
                    className="inline-flex items-center justify-center gap-1.5 rounded-lg border border-border bg-background px-2.5 py-1.5 text-[11px] font-medium text-foreground transition hover:bg-muted disabled:opacity-50"
                  >
                    <Play size={11} />
                    <span>{label}</span>
                  </button>
                ))}
              </div>
            </div>
          ) : null}

          <div className="space-y-2">
            <div className="flex items-center justify-between">
              <h4 className="text-xs font-medium text-foreground">最近中枢决策台账</h4>
              <span className="text-[11px] tabular-nums text-muted-foreground">
                近 {decisions.length} 条
              </span>
            </div>
            {decisions.length === 0 ? (
              <div className="rounded-xl border border-dashed border-border px-4 py-6 text-center text-xs text-muted-foreground">
                暂无中枢代决或分诊记录
              </div>
            ) : (
              <div className="space-y-1.5">
                {decisions.map((rec) => {
                  const st = statusLabel(rec.status)
                  const Icon = st.Icon
                  return (
                    <div
                      key={rec.id}
                      className="rounded-xl border border-border/75 bg-card px-3 py-2 text-xs"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex min-w-0 items-center gap-1.5">
                          <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] font-medium text-foreground">
                            {kindLabel(rec.kind)}
                          </span>
                          <span className="truncate font-medium text-foreground">{rec.summary}</span>
                        </div>
                        <span
                          className={`inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[10.5px] font-medium ${st.cls}`}
                        >
                          <Icon size={11} />
                          <span>{st.text}</span>
                        </span>
                      </div>
                      {rec.rationale && rec.rationale !== rec.summary && (
                        <p className="mt-1 line-clamp-2 text-[11px] text-muted-foreground">
                          {rec.rationale}
                        </p>
                      )}
                      <div className="mt-1 flex items-center justify-between text-[10.5px] text-muted-foreground/80">
                        <span>来源：{rec.source_agent_id}</span>
                        <span className="tabular-nums">
                          {new Date(rec.created_at).toLocaleString('zh-CN', { hour12: false })}
                        </span>
                      </div>
                    </div>
                  )
                })}
              </div>
            )}
          </div>
        </div>
      </DialogContent>
    </Dialog>
  )
}
