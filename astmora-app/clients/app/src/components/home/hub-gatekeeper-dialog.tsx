import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { BrainCircuit, CheckCircle2, Clock, Forward, Play, ShieldAlert, ShieldCheck } from 'lucide-react'
import { useEffect } from 'react'

import {
  getHubAutonomy,
  getHubGatekeeper,
  listHubDecisions,
  pulseHubAutonomy,
  updateHubAutonomy,
  updateHubGatekeeper,
  type HubAutonomyPolicy,
  type HubGatekeeperPolicy,
} from '@/api'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'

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

  useEffect(() => {
    const onSignal = () => {
      void queryClient.invalidateQueries({ queryKey: ['hub-gatekeeper'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-decisions'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-autonomy'] })
    }
    window.addEventListener('astmora:hub-gatekeeper', onSignal)
    return () => window.removeEventListener('astmora:hub-gatekeeper', onSignal)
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
    },
  })

  const pulseMutation = useMutation({
    mutationFn: (mode: 'self_heal' | 'tactical_plan' | 'self_reflect' | 'strategic_explore') =>
      pulseHubAutonomy({ mode, force: true }),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['hub-autonomy'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-decisions'] })
    },
  })

  const policy = gkQuery.data?.policy
  const autonomy = autonomyQuery.data
  const decisions = decisionsQuery.data?.items ?? []

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex max-h-[85vh] max-w-2xl flex-col gap-0 overflow-hidden p-0">
        <DialogHeader className="border-b border-border px-5 py-4">
          <DialogTitle className="flex items-center gap-2 text-base">
            <ShieldCheck size={17} className="text-link" />
            <span>智能中枢 · 平衡守护策略</span>
          </DialogTitle>
          <DialogDescription className="text-xs">
            用户面向中枢，中枢面向系统。开启后，中枢自动代决常规选择、预审低/中风险审批，并后台分诊系统异常。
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
                      自主大脑（长期规划 · 短期作战 · 自愈 · 探索反思）
                    </div>
                    <div className="text-[11px] text-muted-foreground">
                      今日循环 {autonomy.state.cycles_today}/{autonomy.policy.max_daily_cycles} ·
                      告警 {autonomy.sensor.health_alerts.length} 条 · 活记忆{' '}
                      {autonomy.mind_files.length} 份
                    </div>
                  </div>
                </div>
                <div className="flex items-center gap-2">
                  {autonomy.active_run ? (
                    <span className="rounded bg-emerald-500/15 px-2 py-0.5 text-[10.5px] font-medium text-emerald-600 dark:text-emerald-400">
                      运行中：{autonomy.active_run.mode}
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

              {autonomy.state.last_cycle_summary ? (
                <div className="rounded-lg border border-border/60 bg-background/60 px-3 py-2 text-[11px] text-muted-foreground">
                  <span className="font-medium text-foreground">
                    最近循环（{autonomy.state.last_cycle_mode ?? 'unknown'} ·{' '}
                    {autonomy.state.last_cycle_status ?? 'done'}）：
                  </span>
                  <span className="line-clamp-2">{autonomy.state.last_cycle_summary}</span>
                </div>
              ) : null}

              <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                {(
                  [
                    ['self_heal', '系统自愈'],
                    ['tactical_plan', '短期计划'],
                    ['self_reflect', '反思自省'],
                    ['strategic_explore', '探索推演'],
                  ] as const
                ).map(([mode, label]) => (
                  <button
                    key={mode}
                    type="button"
                    disabled={pulseMutation.isPending || Boolean(autonomy.active_run)}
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
