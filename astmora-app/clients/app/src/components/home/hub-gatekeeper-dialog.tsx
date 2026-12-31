import { Select } from '@/components/ui/select'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  BrainCircuit,
  CheckCircle2,
  Clock,
  Forward,
  GitBranch,
  Loader2,
  Play,
  RotateCcw,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Square,
} from 'lucide-react'
import { useEffect, useRef, useState } from 'react'

import {
  approveEvolutionProposal,
  dismissEvolutionProposal,
  getAutonomyOverview,
  getHubAutonomy,
  getHubBrains,
  getHubGatekeeper,
  listAgents,
  listGroups,
  listHubDecisions,
  pollFeedbackGroup,
  pulseHubAutonomy,
  rollbackAutonomyGene,
  stopHubBrain,
  triggerAutonomyEvolution,
  triggerBackbrainPatrol,
  updateHubAutonomy,
  updateHubGatekeeper,
  verifyEvolutionProposal,
  type HubAutonomyPolicy,
  type HubBrainStatus,
  type HubGatekeeperPolicy,
} from '@/api'
import { hubDisplayName } from '@/people'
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
    label: '智能中枢',
    goal: '持续在线，所有设备与窗口共享记忆',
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

export type HubConsoleSection = 'overview' | 'evolution'

const OPEN_HUB_CONSOLE_EVENT = 'astmora:open-hub-console'

export function openHubConsole(section: HubConsoleSection = 'overview') {
  if (typeof window === 'undefined') return
  window.dispatchEvent(
    new CustomEvent<{ section: HubConsoleSection }>(OPEN_HUB_CONSOLE_EVENT, {
      detail: { section },
    }),
  )
}

const PROPOSAL_CATEGORY_LABELS: Record<string, string> = {
  new_plugin: '新建插件',
  new_skill: '沉淀技能',
  code_refactor: '源码优化',
  workflow_automation: '流程自动化',
  architecture: '架构建议',
  guide_tuning: '准则调优',
  experience_cleanup: '经验整理',
  improvement: '综合建议',
}

function proposalCategoryLabel(category: string): string {
  return PROPOSAL_CATEGORY_LABELS[category] || category || '建议'
}

export function GlobalHubConsoleController() {
  const [open, setOpen] = useState(false)
  const [section, setSection] = useState<HubConsoleSection>('overview')

  useEffect(() => {
    const onOpen = (ev: Event) => {
      const detail = (ev as CustomEvent<{ section?: HubConsoleSection }>).detail
      setSection(detail?.section === 'evolution' ? 'evolution' : 'overview')
      setOpen(true)
    }
    window.addEventListener(OPEN_HUB_CONSOLE_EVENT, onOpen)
    return () => window.removeEventListener(OPEN_HUB_CONSOLE_EVENT, onOpen)
  }, [])

  return (
    <HubGatekeeperDialog
      open={open}
      onOpenChange={setOpen}
      initialFocusSection={section}
    />
  )
}

export function HubGatekeeperDialog({
  open,
  onOpenChange,
  initialFocusSection = 'overview',
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  initialFocusSection?: HubConsoleSection
}) {
  const queryClient = useQueryClient()
  const [modelDrafts, setModelDrafts] = useState<Record<string, string>>({})
  const evolutionSectionRef = useRef<HTMLDivElement | null>(null)
  const scrolledSectionRef = useRef(false)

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
    queryFn: () => getHubBrains(),
    enabled: open,
    staleTime: 5_000,
  })

  const evolutionQuery = useQuery({
    queryKey: ['autonomy-overview'],
    queryFn: getAutonomyOverview,
    enabled: open,
    staleTime: 5_000,
  })

  const groupsQuery = useQuery({
    queryKey: ['groups-list', 'mine'],
    queryFn: () => listGroups('mine'),
    enabled: open,
    staleTime: 15_000,
  })

  const agentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    enabled: open,
    staleTime: 30_000,
    retry: false,
  })

  const [evolutionMessage, setEvolutionMessage] = useState('')
  const [feedbackGroupMessage, setFeedbackGroupMessage] = useState('')

  useEffect(() => {
    const onGatekeeper = () => {
      void queryClient.invalidateQueries({ queryKey: ['hub-gatekeeper'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-decisions'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-autonomy'] })
      void queryClient.invalidateQueries({ queryKey: ['autonomy-overview'] })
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

  const evolveNowMutation = useMutation({
    mutationFn: () => triggerAutonomyEvolution('manual_ui_trigger'),
    onSuccess: ({ run }) => {
      setEvolutionMessage(
        run.status === 'noop'
          ? '本轮收割无高杠杆新信号（noop）'
          : `进化周期完成：${run.proposal_title || run.proposal_kind}（${run.status}）`,
      )
      void queryClient.invalidateQueries({ queryKey: ['autonomy-overview'] })
    },
    onError: (err) => {
      setEvolutionMessage(err instanceof Error ? err.message : '触发进化失败')
    },
  })

  const rollbackGeneMutation = useMutation({
    mutationFn: (geneId: string) => rollbackAutonomyGene(geneId),
    onSuccess: ({ gene }) => {
      setEvolutionMessage(`已回滚基因：${gene.title}`)
      void queryClient.invalidateQueries({ queryKey: ['autonomy-overview'] })
    },
    onError: (err) => {
      setEvolutionMessage(err instanceof Error ? err.message : '回滚基因失败')
    },
  })

  const patrolNowMutation = useMutation({
    mutationFn: () => triggerBackbrainPatrol('manual_ui_patrol', true),
    onSuccess: (res) => {
      setEvolutionMessage(
        res.dispatched
          ? `已开始后台检查与优化${res.directive_id ? `（${res.directive_id}）` : ''}`
          : `本轮未启动：${res.reason || '当前暂无可优化项'}`,
      )
      void queryClient.invalidateQueries({ queryKey: ['autonomy-overview'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-brains'] })
    },
    onError: (err) => {
      setEvolutionMessage(err instanceof Error ? err.message : '启动后台检查失败')
    },
  })

  const approveProposalMutation = useMutation({
    mutationFn: (proposalId: string) => approveEvolutionProposal(proposalId),
    onSuccess: ({ proposal }) => {
      setEvolutionMessage(`已同意优化建议「${proposal.title}」，开始自动处理`)
      void queryClient.invalidateQueries({ queryKey: ['autonomy-overview'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-brains'] })
    },
    onError: (err) => {
      setEvolutionMessage(err instanceof Error ? err.message : '提交确认失败')
    },
  })

  const dismissProposalMutation = useMutation({
    mutationFn: (proposalId: string) =>
      dismissEvolutionProposal(proposalId, { note: '用户在设置中忽略' }),
    onSuccess: ({ proposal }) => {
      setEvolutionMessage(`已忽略建议「${proposal.title}」（14 天内不会再提醒）`)
      void queryClient.invalidateQueries({ queryKey: ['autonomy-overview'] })
    },
    onError: (err) => {
      setEvolutionMessage(err instanceof Error ? err.message : '忽略建设建议失败')
    },
  })

  const verifyProposalMutation = useMutation({
    mutationFn: ({ proposalId, verified }: { proposalId: string; verified: boolean }) =>
      verifyEvolutionProposal(proposalId, {
        verified,
        note: verified ? '用户在自治面板确认验收通过' : '用户在自治面板标记未达预期',
      }),
    onSuccess: ({ proposal }) => {
      setEvolutionMessage(
        proposal.status === 'verified'
          ? `已验收通过「${proposal.title}」，闭环归档`
          : `已标记「${proposal.title}」未达预期，后续巡检将跟进修正`,
      )
      void queryClient.invalidateQueries({ queryKey: ['autonomy-overview'] })
    },
    onError: (err) => {
      setEvolutionMessage(err instanceof Error ? err.message : '提交验收结论失败')
    },
  })

  const pollFeedbackGroupMutation = useMutation({
    mutationFn: () => pollFeedbackGroup(true),
    onSuccess: (res) => {
      if (res.skipped) {
        setFeedbackGroupMessage(`本轮未执行：${res.reason || '已跳过'}`)
      } else {
        setFeedbackGroupMessage(
          `巡检完成：扫描 ${res.scanned ?? 0} 条，异常建单 ${res.anomaly_tickets_created ?? 0} 条（去重 ${res.anomaly_deduplicated ?? 0}），用户反馈 ${res.human_feedback_count ?? 0} 条`,
        )
      }
      void queryClient.invalidateQueries({ queryKey: ['hub-autonomy'] })
      void queryClient.invalidateQueries({ queryKey: ['hub-brains'] })
    },
    onError: (err) => {
      setFeedbackGroupMessage(err instanceof Error ? err.message : '巡检反馈群失败')
    },
  })

  const policy = gkQuery.data?.policy
  const autonomy = autonomyQuery.data
  const evolution = evolutionQuery.data
  const evolutionMode = autonomy?.evolution_mode ?? evolution?.evolution_mode ?? 'client'
  const isMaintainerMode = evolutionMode === 'maintainer'
  const feedbackGroupStatus = autonomy?.feedback_group
  const availableCloudGroups = (groupsQuery.data?.groups ?? []).filter(
    (g) => !g.id.startsWith('lgrp_'),
  )
  const hubName = hubDisplayName(agentsQuery.data)
  const fallbackBrains: HubBrainStatus[] = FALLBACK_BRAINS.map((brain) => ({
    ...brain,
    label: hubName,
  }))
  const decisions = decisionsQuery.data?.items ?? []
  const brains = brainsQuery.data?.brains ?? autonomy?.brains ?? fallbackBrains
  const forks = brainsQuery.data?.forks ?? []
  const liveBranches = brainsQuery.data?.live_branches ?? []
  const ephemeralWorkers = brainsQuery.data?.ephemeral_workers ?? []
  const runningCount = brains.filter((b) => b.running).length
  const runningForksCount = forks.filter((f) => f.running).length
  const activeTotal =
    brainsQuery.data?.active_count ??
    runningCount + runningForksCount + liveBranches.length + ephemeralWorkers.length
  const sortedForks = [
    ...forks.filter((f) => f.running),
    ...forks.filter((f) => !f.running),
  ].slice(0, 6)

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

  useEffect(() => {
    if (!open) {
      scrolledSectionRef.current = false
      return
    }
    if (initialFocusSection !== 'evolution' || scrolledSectionRef.current || !evolution) return
    scrolledSectionRef.current = true
    const raf = window.requestAnimationFrame(() => {
      evolutionSectionRef.current?.scrollIntoView({ behavior: 'smooth', block: 'start' })
    })
    return () => window.cancelAnimationFrame(raf)
  }, [open, initialFocusSection, evolution])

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
            <span>{hubName}</span>
          </DialogTitle>
          <DialogDescription className="text-xs">
            手机、电脑、语音和多个窗口里聊的都是同一个助手，记忆自动互通；同时处理多件事互不卡顿，后台维护也不会打扰对话。
          </DialogDescription>
        </DialogHeader>

        <div className="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-4">
          {policy ? (
            <div className="space-y-3 rounded-xl border border-border bg-muted/25 p-3.5 text-xs">
              <label className="flex items-center justify-between gap-3">
                <div>
                  <div className="font-medium text-foreground">自动帮我处理</div>
                  <div className="text-[11px] text-muted-foreground">
                    关闭后，所有提问和权限确认都会弹窗等你亲自决定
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
                  <span>自动替我回答常规问题</span>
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
                  <span>等待超时时间 (秒)</span>
                  <Select value={policy.choice_timeout_secs}
                  disabled={!policy.enabled || !policy.intercept_choices || patchMutation.isPending}
                  onChange={(e) =>
                    patchMutation.mutate({ choice_timeout_secs: Number(e.target.value) })
                  }
                  className="h-7 rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none"><option value={30}>30s</option>
                  <option value={60}>60s</option>
                  <option value={90}>90s</option>
                  <option value={150}>150s</option></Select>
                </label>

                <label className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-background/60 px-3 py-2">
                  <span>自动通过低/中风险操作</span>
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
                  <span>自动通过的最高风险</span>
                  <Select value={policy.max_auto_approve_risk}
                  disabled={!policy.enabled || !policy.intercept_approvals || patchMutation.isPending}
                  onChange={(e) =>
                    patchMutation.mutate({
                      max_auto_approve_risk: e.target.value as 'low' | 'medium' | 'high',
                    })
                  }
                  className="h-7 rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none"><option value="low">仅低风险</option>
                  <option value="medium">低 / 中风险（推荐）</option>
                  <option value="high">含高风险（不含关键安全项）</option></Select>
                </label>

                <label className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-background/60 px-3 py-2">
                  <span>后台自动排查报错</span>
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
                  <span>自动处理后留一条摘要</span>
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
                  安全底线：永久权限、高危操作、读取密码凭证及跨设备远程控制，一律必须由你亲自确认，系统不会越权代决。
                </span>
              </div>
            </div>
          ) : (
            <p className="text-xs text-muted-foreground">正在加载设置…</p>
          )}

          {autonomy ? (
            <div className="space-y-3 rounded-xl border border-border bg-muted/25 p-3.5 text-xs">
              <div className="flex items-center justify-between gap-3">
                <div className="flex items-start gap-2">
                  <BrainCircuit size={15} className="mt-0.5 shrink-0 text-link" />
                  <div>
                    <div className="font-medium text-foreground">当前运行状态</div>
                    <div className="text-[11px] text-muted-foreground tabular-nums">
                      正在处理 {runningCount + liveBranches.length + runningForksCount} 项 ·
                      后台巡检 {ephemeralWorkers.length} 项 · 异常告警{' '}
                      {autonomy.sensor.health_alerts.length} 条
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
                              placeholder={`跟随${hubName}默认模型`}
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
                  分支角色模型覆盖（可选，留空跟随{hubName}默认）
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
                        placeholder={`跟随${hubName}默认模型`}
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
                    disabled={pulseMutation.isPending || evolveNowMutation.isPending}
                    onClick={() => {
                      if (mode === 'evolve') {
                        evolveNowMutation.mutate()
                      } else {
                        pulseMutation.mutate(mode)
                      }
                    }}
                    className="inline-flex items-center justify-center gap-1.5 rounded-lg border border-border bg-background px-2.5 py-1.5 text-[11px] font-medium text-foreground transition hover:bg-muted disabled:opacity-50"
                  >
                    <Play size={11} />
                    <span>{label}</span>
                  </button>
                ))}
              </div>
            </div>
          ) : null}

          {evolution ? (
            <div
              ref={evolutionSectionRef}
              id="hub-evolution-section"
              className="space-y-3 rounded-xl border border-border bg-muted/25 p-3.5 text-xs"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-start gap-2">
                  <Sparkles size={15} className="mt-0.5 shrink-0 text-link" />
                  <div>
                    <div className="flex flex-wrap items-center gap-1.5 font-medium text-foreground">
                      <span>
                        {isMaintainerMode
                          ? '中枢自进化引擎（官方研发模式）'
                          : '记忆与经验进化（客户端模式）'}
                      </span>
                      <span
                        className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                          isMaintainerMode
                            ? 'bg-sky-500/15 text-sky-600 dark:text-sky-400'
                            : 'bg-muted text-muted-foreground'
                        }`}
                      >
                        {isMaintainerMode ? 'maintainer · 全量超集' : 'client · 仅记忆/经验'}
                      </span>
                      <span
                        className={`rounded px-1.5 py-0.5 text-[10px] font-medium uppercase ${
                          evolution.sensor.energy === 'green'
                            ? 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-400'
                            : evolution.sensor.energy === 'yellow'
                              ? 'bg-amber-500/15 text-amber-600 dark:text-amber-400'
                              : 'bg-destructive/15 text-destructive'
                        }`}
                      >
                        {evolution.sensor.energy}
                      </span>
                      {evolution.patrol ? (
                        <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] font-normal tabular-nums text-muted-foreground">
                          今日巡检 {evolution.patrol.today_count}/{evolution.patrol.daily_cap}
                        </span>
                      ) : null}
                    </div>
                    <div className="text-[11px] text-muted-foreground">
                      {isMaintainerMode
                        ? evolution.sensor.energy_reason
                        : '通过整理个人记忆、偏好条款与可复用 SOP 经验持续变聪明；不修改平台源码，平台异常通过下方反馈群上报。'}
                    </div>
                  </div>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  {autonomy ? (
                    <>
                      <label className="inline-flex items-center gap-1.5 text-[11px] text-muted-foreground">
                        <input
                          type="checkbox"
                          checked={autonomy.policy.allow_self_evolution !== false}
                          disabled={autonomyPatchMutation.isPending}
                          onChange={(e) =>
                            autonomyPatchMutation.mutate({
                              allow_self_evolution: e.target.checked,
                            })
                          }
                          className="size-3.5 accent-foreground"
                        />
                        <span>自动进化</span>
                      </label>
                      <label className="inline-flex items-center gap-1.5 text-[11px] text-muted-foreground">
                        <input
                          type="checkbox"
                          checked={autonomy.policy.proactive_patrol_enabled !== false}
                          disabled={autonomyPatchMutation.isPending}
                          onChange={(e) =>
                            autonomyPatchMutation.mutate({
                              proactive_patrol_enabled: e.target.checked,
                            })
                          }
                          className="size-3.5 accent-foreground"
                        />
                        <span>空闲巡检</span>
                      </label>
                    </>
                  ) : null}
                  <button
                    type="button"
                    disabled={patrolNowMutation.isPending}
                    onClick={() => patrolNowMutation.mutate()}
                    className="inline-flex h-7 items-center gap-1 rounded-lg border border-border bg-background px-2.5 text-[11px] font-medium text-foreground transition hover:bg-muted disabled:opacity-50"
                  >
                    {patrolNowMutation.isPending ? (
                      <Loader2 size={11} className="animate-spin" />
                    ) : (
                      <Sparkles size={11} />
                    )}
                    <span>检查一次</span>
                  </button>
                  <button
                    type="button"
                    disabled={evolveNowMutation.isPending}
                    onClick={() => evolveNowMutation.mutate()}
                    className="inline-flex h-7 items-center gap-1 rounded-lg border border-border bg-background px-2.5 text-[11px] font-medium text-foreground transition hover:bg-muted disabled:opacity-50"
                  >
                    {evolveNowMutation.isPending ? (
                      <Loader2 size={11} className="animate-spin" />
                    ) : (
                      <Play size={11} />
                    )}
                    <span>立即优化</span>
                  </button>
                </div>
              </div>

              {evolutionMessage ? (
                <div className="rounded-lg border border-border/70 bg-background/70 px-2.5 py-1.5 text-[11px] text-foreground">
                  {evolutionMessage}
                </div>
              ) : null}

              {evolution.today_fitness ? (
                <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                  <div className="rounded-lg border border-border/60 bg-background/70 px-2.5 py-1.5">
                    <div className="text-[10.5px] text-muted-foreground">活跃基因</div>
                    <div className="mt-0.5 text-sm font-semibold tabular-nums text-foreground">
                      {evolution.today_fitness.genes_active}
                    </div>
                  </div>
                  <div className="rounded-lg border border-border/60 bg-background/70 px-2.5 py-1.5">
                    <div className="text-[10.5px] text-muted-foreground">任务首通率</div>
                    <div className="mt-0.5 text-sm font-semibold tabular-nums text-foreground">
                      {Math.round(evolution.today_fitness.first_pass_rate * 100)}%
                    </div>
                  </div>
                  <div className="rounded-lg border border-border/60 bg-background/70 px-2.5 py-1.5">
                    <div className="text-[10.5px] text-muted-foreground">自愈成功率</div>
                    <div className="mt-0.5 text-sm font-semibold tabular-nums text-foreground">
                      {Math.round(evolution.today_fitness.self_heal_rate * 100)}%
                    </div>
                  </div>
                  <div className="rounded-lg border border-border/60 bg-background/70 px-2.5 py-1.5">
                    <div className="text-[10.5px] text-muted-foreground">学习 ROI</div>
                    <div className="mt-0.5 text-sm font-semibold tabular-nums text-foreground">
                      {Math.round(evolution.today_fitness.learning_roi * 100)}%
                    </div>
                  </div>
                </div>
              ) : null}

              {autonomy ? (
                <div className="space-y-2.5 rounded-lg border border-border/75 bg-background/75 p-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <div className="font-medium text-foreground">
                        {isMaintainerMode
                          ? '跨端问题反馈群 · 定时巡检自动建工单'
                          : '跨端问题反馈群 · 异常上报开关'}
                      </div>
                      <div className="text-[11px] text-muted-foreground">
                        {isMaintainerMode
                          ? '官方研发中枢按间隔自动读取反馈群新增异常与用户反馈，在「任务」中心去重创建 bugfix 工单。'
                          : '开启后，遇到平台工具异常时自动脱敏上报至反馈群（不建本地工单、不改源码）；可随时关闭。'}
                      </div>
                    </div>
                    <label className="inline-flex items-center gap-1.5 text-[11px] font-medium text-foreground">
                      <input
                        type="checkbox"
                        checked={Boolean(autonomy.policy.feedback_group_enabled)}
                        disabled={autonomyPatchMutation.isPending}
                        onChange={(e) =>
                          autonomyPatchMutation.mutate({
                            feedback_group_enabled: e.target.checked,
                          })
                        }
                        className="size-4 accent-foreground"
                      />
                      <span>{autonomy.policy.feedback_group_enabled ? '已开启' : '已关闭'}</span>
                    </label>
                  </div>

                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                    <label className="flex flex-col gap-1">
                      <span className="text-[10.5px] text-muted-foreground">目标反馈群（跨端云群）</span>
                      <Select
                        value={autonomy.policy.feedback_group_id ?? ''}
                        disabled={autonomyPatchMutation.isPending}
                        onChange={(e) =>
                          autonomyPatchMutation.mutate({
                            feedback_group_id: e.target.value,
                          })
                        }
                        className="h-7 rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none"
                      >
                        <option value="">
                          {feedbackGroupStatus?.effective_group_id
                            ? `默认官方群（${feedbackGroupStatus.effective_group_id}）`
                            : '未选择反馈群'}
                        </option>
                        {availableCloudGroups.map((g) => (
                          <option key={g.id} value={g.id}>
                            {g.name} ({g.id})
                          </option>
                        ))}
                      </Select>
                    </label>

                    {isMaintainerMode ? (
                      <div className="flex items-end justify-between gap-2">
                        <label className="flex flex-1 flex-col gap-1">
                          <span className="text-[10.5px] text-muted-foreground">定时巡检间隔</span>
                          <Select
                            value={autonomy.policy.feedback_group_poll_mins ?? 10}
                            disabled={autonomyPatchMutation.isPending}
                            onChange={(e) =>
                              autonomyPatchMutation.mutate({
                                feedback_group_poll_mins: Number(e.target.value),
                              })
                            }
                            className="h-7 rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none"
                          >
                            <option value={5}>每 5 分钟</option>
                            <option value={10}>每 10 分钟</option>
                            <option value={30}>每 30 分钟</option>
                            <option value={60}>每 60 分钟</option>
                          </Select>
                        </label>
                        <button
                          type="button"
                          disabled={
                            pollFeedbackGroupMutation.isPending ||
                            !(
                              autonomy.policy.feedback_group_id ||
                              feedbackGroupStatus?.effective_group_id
                            )
                          }
                          onClick={() => pollFeedbackGroupMutation.mutate()}
                          className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-[11px] font-medium text-foreground transition hover:bg-muted disabled:opacity-50"
                        >
                          {pollFeedbackGroupMutation.isPending ? (
                            <Loader2 size={11} className="animate-spin" />
                          ) : (
                            <Play size={11} />
                          )}
                          <span>立即巡检建单</span>
                        </button>
                      </div>
                    ) : null}
                  </div>

                  {isMaintainerMode && feedbackGroupStatus ? (
                    <div className="text-[10.5px] text-muted-foreground">
                      当前巡检游标：#{feedbackGroupStatus.last_seen_seq}
                      {feedbackGroupStatus.last_poll_at
                        ? ` · 上次巡检：${new Date(feedbackGroupStatus.last_poll_at).toLocaleString('zh-CN', { hour12: false })}`
                        : ' · 尚未巡检'}
                    </div>
                  ) : null}

                  {feedbackGroupMessage ? (
                    <div className="rounded-md border border-border/70 bg-muted/35 px-2 py-1 text-[11px] text-foreground">
                      {feedbackGroupMessage}
                    </div>
                  ) : null}
                </div>
              ) : null}

              {isMaintainerMode &&
              evolution.pending_proposals &&
              evolution.pending_proposals.length > 0 ? (
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between text-[11px] font-medium text-muted-foreground">
                    <span>待你确认的优化建议</span>
                    <span className="tabular-nums">{evolution.pending_proposals.length} 条</span>
                  </div>
                  <div className="max-h-52 space-y-1.5 overflow-y-auto pr-0.5">
                    {evolution.pending_proposals.map((prop) => (
                      <div
                        key={prop.id}
                        className="rounded-lg border border-border/75 bg-background/80 px-2.5 py-2"
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-1.5">
                            <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                              {proposalCategoryLabel(prop.category)}
                            </span>
                            <span
                              className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                                prop.risk_level === 'high'
                                  ? 'bg-destructive/15 text-destructive'
                                  : prop.risk_level === 'low'
                                    ? 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-400'
                                    : 'bg-amber-500/15 text-amber-600 dark:text-amber-400'
                              }`}
                            >
                              {prop.risk_level}
                            </span>
                            <span className="truncate font-medium text-foreground" title={prop.title}>
                              {prop.title}
                            </span>
                          </div>
                          <div className="flex shrink-0 items-center gap-1.5">
                            <button
                              type="button"
                              disabled={
                                approveProposalMutation.isPending ||
                                dismissProposalMutation.isPending
                              }
                              onClick={() => approveProposalMutation.mutate(prop.id)}
                              className="inline-flex h-6 items-center gap-1 rounded bg-foreground px-2 text-[10.5px] font-medium text-background transition hover:opacity-90 disabled:opacity-50"
                            >
                              <CheckCircle2 size={10} />
                              <span>批准执行</span>
                            </button>
                            <button
                              type="button"
                              disabled={
                                approveProposalMutation.isPending ||
                                dismissProposalMutation.isPending
                              }
                              onClick={() => dismissProposalMutation.mutate(prop.id)}
                              className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[10.5px] text-muted-foreground transition hover:bg-muted hover:text-foreground disabled:opacity-50"
                            >
                              <span>忽略</span>
                            </button>
                          </div>
                        </div>
                        {prop.summary ? (
                          <p className="mt-1 line-clamp-2 text-[11px] text-muted-foreground">
                            {prop.summary}
                          </p>
                        ) : null}
                        {prop.expected_benefit ? (
                          <div className="mt-1 text-[10.5px] text-muted-foreground/85">
                            收益：{prop.expected_benefit} · 目标：{prop.target_agent_id}
                          </div>
                        ) : null}
                        {prop.evidence_markdown || prop.action_plan ? (
                          <details className="mt-1.5 rounded-md border border-border/60 bg-muted/25 px-2 py-1 text-[11px]">
                            <summary className="cursor-pointer select-none text-[10.5px] font-medium text-muted-foreground hover:text-foreground">
                              查看证据与行动方案
                            </summary>
                            {prop.evidence_markdown ? (
                              <pre className="mt-1.5 max-h-36 overflow-auto whitespace-pre-wrap break-words font-mono text-[10.5px] leading-relaxed text-muted-foreground">
                                {prop.evidence_markdown}
                              </pre>
                            ) : null}
                            {prop.action_plan ? (
                              <div className="mt-1.5 border-t border-border/50 pt-1.5 text-[10.5px] leading-relaxed text-foreground/90">
                                <span className="font-medium text-muted-foreground">方案：</span>
                                {prop.action_plan}
                              </div>
                            ) : null}
                          </details>
                        ) : null}
                      </div>
                    ))}
                  </div>
                </div>
              ) : null}

              {isMaintainerMode &&
              evolution.recently_executed_proposals &&
              evolution.recently_executed_proposals.length > 0 ? (
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between text-[11px] font-medium text-muted-foreground">
                    <span>已执行待验收建议（下轮巡检自动核验，也可手动收口）</span>
                    <span className="tabular-nums">
                      {evolution.recently_executed_proposals.length} 条
                    </span>
                  </div>
                  <div className="max-h-44 space-y-1.5 overflow-y-auto pr-0.5">
                    {evolution.recently_executed_proposals.map((prop) => (
                      <div
                        key={prop.id}
                        className="rounded-lg border border-emerald-500/35 bg-emerald-500/5 px-2.5 py-2"
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-1.5">
                            <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 font-mono text-[10px] font-medium text-emerald-600 dark:text-emerald-400">
                              待验收
                            </span>
                            <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                              {proposalCategoryLabel(prop.category)}
                            </span>
                            <span className="truncate font-medium text-foreground">
                              {prop.title}
                            </span>
                          </div>
                          <div className="flex shrink-0 items-center gap-1.5">
                            <button
                              type="button"
                              disabled={verifyProposalMutation.isPending}
                              onClick={() =>
                                verifyProposalMutation.mutate({
                                  proposalId: prop.id,
                                  verified: true,
                                })
                              }
                              className="inline-flex h-6 items-center gap-1 rounded bg-foreground px-2 text-[10.5px] font-medium text-background transition hover:opacity-90 disabled:opacity-50"
                            >
                              <CheckCircle2 size={10} />
                              <span>验收通过</span>
                            </button>
                            <button
                              type="button"
                              disabled={verifyProposalMutation.isPending}
                              onClick={() =>
                                verifyProposalMutation.mutate({
                                  proposalId: prop.id,
                                  verified: false,
                                })
                              }
                              className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[10.5px] text-muted-foreground transition hover:bg-muted hover:text-foreground disabled:opacity-50"
                            >
                              <span>未达预期</span>
                            </button>
                          </div>
                        </div>
                        {prop.outcome_summary ? (
                          <p className="mt-1 line-clamp-2 text-[11px] text-muted-foreground">
                            交付：{prop.outcome_summary}
                          </p>
                        ) : null}
                        <div className="mt-1 text-[10.5px] text-muted-foreground/85">
                          执行：{prop.target_agent_id}
                          {prop.supersedes_gene_id
                            ? ` · 已自动退役旧补丁 ${prop.supersedes_gene_id}`
                            : ''}
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              ) : null}

              {evolution.active_genes.length > 0 ? (
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between text-[11px] font-medium text-muted-foreground">
                    <span>活跃进化基因（支持一键回滚）</span>
                    <span className="tabular-nums">{evolution.active_genes.length} 条</span>
                  </div>
                  <div className="max-h-44 space-y-1.5 overflow-y-auto pr-0.5">
                    {evolution.active_genes.map((gene) => (
                      <div
                        key={gene.gene_id}
                        className="rounded-lg border border-border/65 bg-background/70 px-2.5 py-2"
                      >
                        <div className="flex items-center justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-1.5">
                            <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                              {gene.kind}
                            </span>
                            <span className="rounded bg-muted/60 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                              {gene.target_scope}
                            </span>
                            <span className="truncate font-medium text-foreground">
                              {gene.title}
                            </span>
                          </div>
                          <div className="flex shrink-0 items-center gap-2">
                            <span className="text-[10.5px] tabular-nums text-muted-foreground">
                              +{gene.positive_hits}/-{gene.negative_hits}
                            </span>
                            <button
                              type="button"
                              disabled={rollbackGeneMutation.isPending}
                              onClick={() => rollbackGeneMutation.mutate(gene.gene_id)}
                              className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[10.5px] text-foreground transition hover:bg-muted disabled:opacity-50"
                            >
                              <RotateCcw size={10} />
                              <span>回滚</span>
                            </button>
                          </div>
                        </div>
                        {gene.summary ? (
                          <p className="mt-1 line-clamp-2 text-[11px] text-muted-foreground">
                            {gene.summary}
                          </p>
                        ) : null}
                      </div>
                    ))}
                  </div>
                </div>
              ) : null}

              {evolution.recent_evolution_runs.length > 0 ? (
                <div className="space-y-1">
                  <div className="text-[11px] font-medium text-muted-foreground">最近进化周期</div>
                  <div className="space-y-1">
                    {evolution.recent_evolution_runs.slice(0, 5).map((run) => (
                      <div
                        key={run.id}
                        className="flex items-center justify-between gap-2 rounded-lg border border-border/55 bg-background/60 px-2.5 py-1.5 text-[11px]"
                      >
                        <div className="flex min-w-0 items-center gap-1.5">
                          <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                            {run.proposal_kind || run.status}
                          </span>
                          <span className="truncate text-foreground">
                            {run.proposal_title || run.guardian_note || run.trigger_reason}
                          </span>
                        </div>
                        <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
                          {run.status}
                        </span>
                      </div>
                    ))}
                  </div>
                </div>
              ) : null}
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
