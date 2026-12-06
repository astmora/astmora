import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  Check,
  ChevronDown,
  MessageSquare,
  Plus,
  RefreshCw,
  Search,
  SlidersHorizontal,
  Sparkles,
  Terminal,
  UserRound,
  Wand2,
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

import {
  createEmpoweredAgent,
  listActiveProjects,
  listCapabilityCatalog,
  listDeviceAcpAgents,
  listModels,
  loadEmpowermentCatalog,
  type Agent,
  type CapabilityBlueprint,
  type EmpowermentAxisOption,
} from '@/api'
import { isRemotePeerClient, listClients } from '@/client'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Face } from '@/face'
import { CANONICAL_CATEGORIES, categoryLabel, normalizeCategorySlug } from '@/lib/categories'
import { SLASH_COMMANDS } from '@/lib/slash-commands'
import { displayName, formatAgentDisplayName, sortAgents, subtitle } from '@/people'

/**
 * Built-in starter blueprints shown when a brand-new local workspace has not
 * synced disk blueprints yet, guaranteeing first-run onboarding always has cards.
 */
export const STARTER_BLUEPRINTS: CapabilityBlueprint[] = [
  {
    id: 'software-lead',
    name: '软件项目负责人',
    category: 'engineering',
    description: '务实的全栈软件工程负责人，负责需求定界、架构拆窗、并行研发、排障修复与真实构建测试交付。',
    persona: 'pragmatic_owner',
    workflow: 'plan_implement_verify',
    trigger: 'event_only',
    capabilityPacks: ['coding', 'research'],
  },
  {
    id: 'frontend-designer',
    name: '前端体验与界面设计师',
    category: 'engineering',
    description: '专注商业级 Web 视觉设计、高保真前端实现、交互微动效与多端响应式体验打磨的前端专家。',
    persona: 'creative_director',
    workflow: 'plan_implement_verify',
    trigger: 'event_only',
    capabilityPacks: ['coding', 'visual-creative'],
  },
  {
    id: 'chief-writer',
    name: '首席写作与内容专家',
    category: 'creative',
    description: '敏锐的专栏编辑与内容创作者，覆盖选题定纲、一手调研核实、深度长文起草与精修润色。',
    persona: 'creative_director',
    workflow: 'outline_draft_audit',
    trigger: 'event_only',
    capabilityPacks: ['writing', 'research'],
  },
  {
    id: 'data-researcher',
    name: '数据与情报研究专家',
    category: 'data',
    description: '面向多源深度调研、CSV/SQLite 表格数据分析、文档证据提取与反方交叉证伪的科研专家。',
    persona: 'skeptic_auditor',
    workflow: 'probe_verify_report',
    trigger: 'event_only',
    capabilityPacks: ['research', 'office-documents'],
  },
  {
    id: 'office-specialist',
    name: '办公与文档专家',
    category: 'office',
    description: '专注 PDF/Word/Excel/PPT 办公文档解析、结构化表格抽取、合同审阅与汇报材料整理。',
    persona: 'skeptic_auditor',
    workflow: 'probe_verify_report',
    trigger: 'event_only',
    capabilityPacks: ['office-documents', 'research'],
  },
  {
    id: 'ops-guardian',
    name: '运维与 SRE 守护官',
    category: 'operations',
    description: '冷静稳健的运维工程师，专注探针巡检、告警分级、快速故障定位、安全回滚与系统健康守护。',
    persona: 'skeptic_auditor',
    workflow: 'probe_verify_report',
    trigger: 'condition_probe',
    capabilityPacks: ['coding', 'research'],
  },
  {
    id: 'personal-assistant',
    name: '私人生活助理',
    category: 'life',
    description: '温暖可靠的贴身生活搭档，兼顾日常陪伴、日程闹钟提醒、多源生活比价与跨端设备协助。',
    persona: 'warm_companion',
    workflow: 'companion_fast_slow',
    trigger: 'proactive_pulse',
    capabilityPacks: ['life-device', 'research'],
  },
]

const STARTER_PACK_OPTIONS: EmpowermentAxisOption[] = [
  { id: 'coding', label: '编程与全栈工程', summary: '需求拆解、架构实现、排障测试闭环' },
  { id: 'research', label: '深度调研与情报', summary: '多源交叉核实、方案对比与证据提炼' },
  { id: 'writing', label: '写作与内容创作', summary: '长文结构、祛 AI 味润色与专栏编辑' },
  { id: 'office-documents', label: '办公文档处理', summary: 'PDF/Word/Excel/PPT 深度解析与生成' },
  { id: 'visual-creative', label: '视觉与界面创意', summary: 'UI 原型设计、视觉规范与图像创作' },
  { id: 'life-device', label: '生活管家与设备', summary: '日程提醒、生活决策与跨端设备协助' },
  { id: 'media-production', label: '音视频制作', summary: '脚本分镜、配音配乐与剪辑成片' },
]

function basePackId(spec: string): string {
  const idx = spec.indexOf('[')
  return idx === -1 ? spec.trim() : spec.slice(0, idx).trim()
}

function makeUniqueAgentId(base: string, existingIds: Set<string>): string {
  const ascii = base
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 36)
  const seed = ascii || 'expert'
  if (!existingIds.has(seed)) return seed
  let n = 2
  while (existingIds.has(`${seed}-${n}`)) {
    n += 1
  }
  return `${seed}-${n}`
}

function mergePackOptions(
  serverPacks: EmpowermentAxisOption[],
  blueprints: CapabilityBlueprint[],
): EmpowermentAxisOption[] {
  const byId = new Map<string, EmpowermentAxisOption>()
  for (const item of serverPacks) {
    if (item.id && !['session-compact'].includes(item.id)) {
      byId.set(item.id, item)
    }
  }
  if (byId.size === 0) {
    for (const item of STARTER_PACK_OPTIONS) {
      byId.set(item.id, item)
    }
  }
  for (const bp of blueprints) {
    for (const raw of bp.capabilityPacks) {
      const id = basePackId(raw)
      if (id && !byId.has(id)) {
        const starter = STARTER_PACK_OPTIONS.find((s) => s.id === id)
        byId.set(id, starter ?? { id, label: id, summary: '' })
      }
    }
  }
  return [...byId.values()]
}

function useBlueprintAndPackCatalog() {
  const capQuery = useQuery({
    queryKey: ['capability-catalog'],
    queryFn: listCapabilityCatalog,
    staleTime: 30_000,
  })
  const empowerQuery = useQuery({
    queryKey: ['empowerment-catalog'],
    queryFn: loadEmpowermentCatalog,
    staleTime: 300_000,
  })

  const blueprints = useMemo(() => {
    const serverList = capQuery.data?.blueprints ?? []
    return serverList.length > 0 ? serverList : STARTER_BLUEPRINTS
  }, [capQuery.data?.blueprints])

  const packOptions = useMemo(
    () => mergePackOptions(empowerQuery.data?.axes.skill_packs ?? [], blueprints),
    [empowerQuery.data?.axes.skill_packs, blueprints],
  )

  return {
    blueprints,
    packOptions,
    empowerment: empowerQuery.data,
    isLoading: capQuery.isLoading && empowerQuery.isLoading,
  }
}

export function FirstAgentOnboarding({
  existingAgents,
  canDismiss,
  onDismiss,
  onOpenFullCreator,
  onCreated,
}: {
  existingAgents: Agent[]
  canDismiss?: boolean
  onDismiss?: () => void
  onOpenFullCreator: (blueprintId?: string) => void
  onCreated: (agent: Agent) => void
}) {
  const queryClient = useQueryClient()
  const { blueprints, packOptions } = useBlueprintAndPackCatalog()
  const existingIds = useMemo(() => new Set(existingAgents.map((a) => a.id)), [existingAgents])

  const [categoryFilter, setCategoryFilter] = useState('all')
  const [selectedBpId, setSelectedBpId] = useState<string>('')
  const [agentName, setAgentName] = useState('')
  const [agentId, setAgentId] = useState('')
  const [idTouched, setIdTouched] = useState(false)
  const [selectedPacks, setSelectedPacks] = useState<string[]>([])
  const [error, setError] = useState('')

  const activeCategories = useMemo(() => {
    const slugs = new Set(blueprints.map((bp) => normalizeCategorySlug(bp.category)))
    return CANONICAL_CATEGORIES.filter((c) => slugs.has(c.slug))
  }, [blueprints])

  const visibleBlueprints = useMemo(() => {
    if (categoryFilter === 'all') return blueprints
    return blueprints.filter((bp) => normalizeCategorySlug(bp.category) === categoryFilter)
  }, [blueprints, categoryFilter])

  const selectedBlueprint = useMemo(
    () => blueprints.find((bp) => bp.id === selectedBpId) ?? blueprints[0] ?? null,
    [blueprints, selectedBpId],
  )

  useEffect(() => {
    if (!selectedBlueprint) return
    if (!selectedBpId) {
      setSelectedBpId(selectedBlueprint.id)
      setAgentName(selectedBlueprint.name)
      setAgentId(makeUniqueAgentId(selectedBlueprint.id, existingIds))
      setSelectedPacks(selectedBlueprint.capabilityPacks.map(basePackId))
    }
  }, [selectedBlueprint, selectedBpId, existingIds])

  function selectCard(bp: CapabilityBlueprint) {
    setSelectedBpId(bp.id)
    setAgentName(bp.name)
    setAgentId(makeUniqueAgentId(bp.id, existingIds))
    setIdTouched(false)
    setSelectedPacks(bp.capabilityPacks.map(basePackId))
    setError('')
  }

  function togglePack(packId: string) {
    setSelectedPacks((prev) =>
      prev.includes(packId)
        ? prev.length > 1
          ? prev.filter((item) => item !== packId)
          : prev
        : [...prev, packId],
    )
  }

  const createMutation = useMutation({
    mutationFn: async () => {
      const bp = selectedBlueprint
      const cleanName = agentName.trim() || bp?.name || '我的第一位专家'
      const cleanId = idTouched && agentId.trim()
        ? agentId.trim()
        : makeUniqueAgentId(agentId.trim() || bp?.id || cleanName, existingIds)

      // Preserve exact sub-skill selectors from blueprint when pack wasn't removed
      const bpSpecByBase = new Map(
        (bp?.capabilityPacks ?? []).map((spec) => [basePackId(spec), spec]),
      )
      const finalPacks = selectedPacks.map((id) => bpSpecByBase.get(id) ?? id)

      return createEmpoweredAgent({
        id: cleanId,
        name: cleanName,
        description: bp?.description || `${cleanName}，按选定能力包协同交付任务。`,
        category: bp?.category || 'engineering',
        empowerment: {
          preset: bp?.id || 'custom',
          category: bp?.category || 'engineering',
          persona: bp?.persona || 'pragmatic_owner',
          workflow: bp?.workflow || 'plan_implement_verify',
          skill_packs: finalPacks,
          trigger: bp?.trigger || 'event_only',
        },
      })
    },
    onSuccess: (created) => {
      setError('')
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      void queryClient.invalidateQueries({ queryKey: ['capability-catalog'] })
      onCreated(created)
    },
    onError: (caught: unknown) => {
      setError(caught instanceof Error ? caught.message : '创建专家失败')
    },
  })

  return (
    <div className="mx-auto my-auto flex w-full max-w-4xl flex-col gap-5 py-4 md:py-8">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="space-y-1">
          <div className="inline-flex items-center gap-1.5 rounded-full border border-border-accent bg-muted/60 px-2.5 py-0.5 text-[11px] font-medium text-foreground">
            <Sparkles size={12} strokeWidth={1.7} />
            <span>快速初始化 · 创建第一位专家</span>
          </div>
          <h2 className="text-lg font-medium tracking-tight text-foreground">
            选择一套角色模板，立即组建你的工作台
          </h2>
          <p className="text-xs leading-5 text-muted-foreground">
            选中模板后可直接修改名字、勾选能力组合并一键创建；也可以切到自定义配置自由搭配。
          </p>
        </div>
        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={() => onOpenFullCreator(selectedBlueprint?.id)}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border-accent bg-card px-3 text-xs font-normal text-foreground transition-colors hover:bg-muted"
          >
            <SlidersHorizontal size={13} strokeWidth={1.6} />
            <span>自定义配置</span>
          </button>
          {canDismiss && onDismiss && (
            <button
              type="button"
              onClick={onDismiss}
              className="inline-flex h-8 items-center rounded-lg px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              先直接对话
            </button>
          )}
        </div>
      </div>

      {/* Category Filter */}
      {activeCategories.length > 1 && (
        <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="按领域筛选角色模板">
          <button
            type="button"
            onClick={() => setCategoryFilter('all')}
            className={`inline-flex h-6.5 items-center rounded-full border px-2.5 text-xs transition-colors ${
              categoryFilter === 'all'
                ? 'border-foreground bg-foreground text-background'
                : 'border-border bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
            }`}
          >
            全部 ({blueprints.length})
          </button>
          {activeCategories.map((cat) => {
            const active = categoryFilter === cat.slug
            return (
              <button
                key={cat.slug}
                type="button"
                onClick={() => setCategoryFilter(active ? 'all' : cat.slug)}
                className={`inline-flex h-6.5 items-center rounded-full border px-2.5 text-xs transition-colors ${
                  active
                    ? 'border-foreground bg-foreground text-background'
                    : 'border-border bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
                }`}
              >
                {cat.label}
              </button>
            )
          })}
        </div>
      )}

      {/* Selectable Blueprint Cards Grid */}
      <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-3">
        {visibleBlueprints.map((bp) => {
          const active = selectedBlueprint?.id === bp.id
          return (
            <button
              key={bp.id}
              type="button"
              onClick={() => selectCard(bp)}
              className={`group flex flex-col rounded-xl border p-3.5 text-left transition-all ${
                active
                  ? 'border-foreground bg-muted/55 ring-1 ring-foreground/20'
                  : 'border-border bg-card hover:border-border-accent hover:bg-muted/30'
              }`}
            >
              <div className="flex items-start justify-between gap-2">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="truncate text-sm font-medium text-foreground">{bp.name}</span>
                    <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                      {categoryLabel(bp.category)}
                    </span>
                  </div>
                  <p className="mt-0.5 font-mono text-[11px] text-muted-foreground">{bp.id}</p>
                </div>
                <span
                  className={`inline-flex size-5 shrink-0 items-center justify-center rounded-full border transition-colors ${
                    active
                      ? 'border-foreground bg-foreground text-background'
                      : 'border-border-accent text-transparent group-hover:border-muted-foreground/50'
                  }`}
                >
                  <Check size={11} strokeWidth={2.4} />
                </span>
              </div>
              <p className="mt-2 line-clamp-2 flex-1 text-xs leading-5 text-muted-foreground">
                {bp.description}
              </p>
              <div className="mt-2.5 flex flex-wrap gap-1">
                {bp.capabilityPacks.map((spec) => (
                  <span
                    key={spec}
                    className="rounded bg-background/80 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground ring-1 ring-border"
                  >
                    {basePackId(spec)}
                  </span>
                ))}
              </div>
            </button>
          )
        })}
      </div>

      {/* Inline Quick Customization & Launch Strip */}
      {selectedBlueprint && (
        <div className="space-y-3 rounded-xl border border-border-accent bg-card p-4">
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="block space-y-1">
              <span className="text-xs font-medium text-foreground">智能体名称</span>
              <input
                value={agentName}
                onChange={(event) => setAgentName(event.target.value)}
                placeholder="如：全栈开发助手"
                className="h-8.5 w-full rounded-lg border border-border bg-background px-2.5 text-xs text-foreground outline-none focus:border-border-accent"
              />
            </label>
            <label className="block space-y-1">
              <span className="text-xs font-medium text-foreground">标识 ID（英文/数字）</span>
              <input
                value={agentId}
                onChange={(event) => {
                  setIdTouched(true)
                  setAgentId(event.target.value)
                }}
                placeholder="如：software-lead"
                className="h-8.5 w-full rounded-lg border border-border bg-background px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent"
              />
            </label>
          </div>

          <div className="space-y-1.5">
            <div className="text-xs font-medium text-foreground">
              挂载能力包
              <span className="ms-1.5 font-normal text-muted-foreground">（可点击增减）</span>
            </div>
            <div className="flex flex-wrap gap-1.5">
              {packOptions.map((pack) => {
                const checked = selectedPacks.includes(pack.id)
                return (
                  <button
                    key={pack.id}
                    type="button"
                    title={pack.summary || pack.id}
                    onClick={() => togglePack(pack.id)}
                    className={`inline-flex h-7 items-center gap-1 rounded-md border px-2.5 text-xs transition-colors ${
                      checked
                        ? 'border-foreground bg-foreground text-background'
                        : 'border-border bg-background text-muted-foreground hover:border-border-accent hover:text-foreground'
                    }`}
                  >
                    {checked && <Check size={11} strokeWidth={2.2} />}
                    <span>{pack.label}</span>
                  </button>
                )
              })}
            </div>
          </div>

          {error && (
            <p className="text-xs text-destructive" role="alert">
              {error}
            </p>
          )}

          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border/70 pt-3">
            <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
              <Terminal size={12} strokeWidth={1.6} />
              <span>
                小技巧：输入框随时输入 <code className="rounded bg-muted px-1 py-0.5 font-mono text-foreground">/create</code> 创建专家、
                <code className="rounded bg-muted px-1 py-0.5 font-mono text-foreground">/agents</code> 查看智能体、
                <code className="rounded bg-muted px-1 py-0.5 font-mono text-foreground">/help</code> 看全部命令
              </span>
            </div>
            <button
              type="button"
              disabled={createMutation.isPending || !agentName.trim()}
              onClick={() => {
                setError('')
                createMutation.mutate()
              }}
              className="inline-flex h-8.5 shrink-0 items-center gap-1.5 rounded-lg bg-foreground px-4 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-40"
            >
              <Wand2 size={13} strokeWidth={1.8} />
              <span>{createMutation.isPending ? '正在创建…' : '创建并开始对话'}</span>
            </button>
          </div>
        </div>
      )}
    </div>
  )
}

export type AgentEngineKind = 'api' | 'acp'

export function buildAgentEngineSubmission(params: {
  engineKind: AgentEngineKind
  selectedModel: string
  selectedAcpAgent: string
}): { engine: string; model?: string } {
  if (params.engineKind === 'acp') {
    const acpId = params.selectedAcpAgent.trim()
    if (!acpId) {
      throw new Error('所选设备暂无可用 ACP，请切换为「中心 API 模型」或先启动该设备的 ACP')
    }
    return { engine: `acp:${acpId}`, model: undefined }
  }
  const cleanModel = params.selectedModel.trim()
  return {
    engine: 'api',
    model: cleanModel || undefined,
  }
}

export function DeviceEngineSelector({
  open,
  deviceId,
  onDeviceIdChange,
  acpDevice = '',
  onAcpDeviceChange,
  workspace,
  onWorkspaceChange,
  engineKind,
  onEngineKindChange,
  selectedModel,
  onSelectedModelChange,
  selectedAcpAgent,
  onSelectedAcpAgentChange,
  selectClassName = 'h-8.5 w-full rounded-md border border-border bg-background px-2.5 text-xs text-foreground outline-none focus:border-border-accent',
}: {
  open: boolean
  deviceId: string
  onDeviceIdChange: (nextDeviceId: string) => void
  acpDevice?: string
  onAcpDeviceChange?: (nextAcpDevice: string) => void
  workspace?: string
  onWorkspaceChange?: (nextWorkspace: string) => void
  engineKind: AgentEngineKind
  onEngineKindChange: (kind: AgentEngineKind) => void
  selectedModel: string
  onSelectedModelChange: (model: string) => void
  selectedAcpAgent: string
  onSelectedAcpAgentChange: (acpAgentId: string) => void
  selectClassName?: string
}) {
  const queryClient = useQueryClient()
  const clientsQuery = useQuery({
    queryKey: ['clients'],
    queryFn: listClients,
    staleTime: 15_000,
    enabled: open,
  })
  const peerDevices = useMemo(
    () => (clientsQuery.data ?? []).filter((item) => isRemotePeerClient(item)),
    [clientsQuery.data],
  )
  const modelsQuery = useQuery({
    queryKey: ['models'],
    queryFn: listModels,
    staleTime: 60_000,
    enabled: open,
  })
  const effectiveAcpDevice =
    acpDevice === 'local' ? '' : acpDevice || deviceId
  const isSplitCompute = Boolean(onAcpDeviceChange && effectiveAcpDevice !== deviceId)
  const acpAgentsQuery = useQuery({
    queryKey: ['device-acp-agents', effectiveAcpDevice || '__local__'],
    queryFn: () => listDeviceAcpAgents(effectiveAcpDevice || undefined),
    staleTime: 10_000,
    enabled: open,
  })
  const availableAcps = useMemo(
    () => (acpAgentsQuery.data ?? []).filter((a) => a.available),
    [acpAgentsQuery.data],
  )
  const [refreshingAcp, setRefreshingAcp] = useState(false)

  useEffect(() => {
    if (!open) return
    if (availableAcps.length === 0) {
      if (selectedAcpAgent !== '') onSelectedAcpAgentChange('')
      return
    }
    if (!availableAcps.some((a) => a.id === selectedAcpAgent)) {
      onSelectedAcpAgentChange(availableAcps[0].id)
    }
  }, [open, availableAcps, selectedAcpAgent, onSelectedAcpAgentChange])

  async function refreshAcpAgents() {
    setRefreshingAcp(true)
    try {
      const fresh = await listDeviceAcpAgents(effectiveAcpDevice || undefined, true)
      queryClient.setQueryData(['device-acp-agents', effectiveAcpDevice || '__local__'], fresh)
    } finally {
      setRefreshingAcp(false)
    }
  }

  const handsLabel = deviceId
    ? peerDevices.find((p) => p.id === deviceId)?.name || deviceId
    : '本机'
  const computeLabel = effectiveAcpDevice
    ? peerDevices.find((p) => p.id === effectiveAcpDevice)?.name || effectiveAcpDevice
    : '本机'

  return (
    <div className="space-y-3">
      <label className="block space-y-1">
        <span className="text-xs font-medium text-foreground">绑定设备（手 · 工作区与命令执行）</span>
        <select
          value={deviceId}
          onChange={(event) => onDeviceIdChange(event.target.value)}
          className={selectClassName}
        >
          <option value="">本机</option>
          {peerDevices.map((peer) => {
            const acpCount = peer.acpAgents.filter((a) => a.available).length
            const suffix = [
              peer.online ? '在线' : '离线',
              peer.os ? peer.os : '',
              acpCount > 0 ? `${acpCount} ACP` : '',
            ]
              .filter(Boolean)
              .join(' · ')
            return (
              <option key={peer.id} value={peer.id}>
                {peer.name || peer.id}
                {suffix ? ` (${suffix})` : ''}
              </option>
            )
          })}
        </select>
        {peerDevices.length === 0 && (
          <p className="text-[11px] text-muted-foreground">
            暂无已接入的远程设备；在电脑 B 运行 <span className="font-mono">astmora join</span>{' '}
            或桌面端切换「接入模式」后自动出现。
          </p>
        )}
      </label>

      {onWorkspaceChange && (
        <label className="block space-y-1">
          <span className="text-xs font-medium text-foreground">
            默认工作目录 <span className="font-normal text-muted-foreground">（可选，软默认）</span>
          </span>
          <input
            value={workspace ?? ''}
            onChange={(event) => onWorkspaceChange(event.target.value)}
            placeholder={
              deviceId
                ? '如 D:/projects/demo（留空默认该设备根目录 / 全盘）'
                : '如 /home/user/repo 或 projects/demo（留空默认工作区）'
            }
            className={`${selectClassName} font-mono`}
          />
          <p className="text-[11px] text-muted-foreground">
            工具与右侧文件树优先从此目录开始，仍可随时跨目录访问；也可创建后在文件树右键目录一键绑定。
          </p>
        </label>
      )}

      <div className="space-y-1.5">
        <span className="text-xs font-medium text-foreground">执行引擎（手动选择）</span>
        <div className="grid grid-cols-2 gap-1.5">
          <button
            type="button"
            onClick={() => onEngineKindChange('api')}
            className={`inline-flex h-8 items-center justify-center rounded-md border px-2.5 text-xs font-medium transition-colors ${
              engineKind === 'api'
                ? 'border-foreground bg-foreground text-background'
                : 'border-border bg-background text-muted-foreground hover:border-border-accent hover:text-foreground'
            }`}
          >
            中心 API 模型
          </button>
          <button
            type="button"
            onClick={() => onEngineKindChange('acp')}
            className={`inline-flex h-8 items-center justify-center gap-1.5 rounded-md border px-2.5 text-xs font-medium transition-colors ${
              engineKind === 'acp'
                ? 'border-foreground bg-foreground text-background'
                : 'border-border bg-background text-muted-foreground hover:border-border-accent hover:text-foreground'
            }`}
          >
            <span>设备 ACP</span>
            {availableAcps.length > 0 && (
              <span
                className={`rounded px-1 py-0.5 text-[10px] ${
                  engineKind === 'acp'
                    ? 'bg-background/20 text-background'
                    : 'bg-muted text-muted-foreground'
                }`}
              >
                {availableAcps.length} 可用
              </span>
            )}
          </button>
        </div>

        {engineKind === 'api' ? (
          <div className="space-y-1">
            <select
              value={selectedModel}
              onChange={(event) => onSelectedModelChange(event.target.value)}
              className={selectClassName}
            >
              <option value="">中心默认 API 模型</option>
              {(modelsQuery.data ?? []).map((m) => (
                <option key={m} value={m}>
                  {m}
                </option>
              ))}
            </select>
            {deviceId && (
              <p className="text-[11px] text-muted-foreground">
                对话由主机中心 API 驱动，文件与终端工具自动路由到所选设备全盘执行。
              </p>
            )}
          </div>
        ) : (
          <div className="space-y-2">
            {onAcpDeviceChange && (
              <label className="block space-y-1">
                <span className="text-[11px] font-medium text-muted-foreground">
                  ACP 算力节点（脑 · 可独立选择）
                </span>
                <select
                  value={acpDevice}
                  onChange={(event) => onAcpDeviceChange(event.target.value)}
                  className={selectClassName}
                >
                  <option value="">跟随绑定设备（默认）</option>
                  <option value="local">本机（主机算力）</option>
                  {peerDevices.map((peer) => {
                    const acpCount = peer.acpAgents.filter((a) => a.available).length
                    const suffix = [
                      peer.online ? '在线' : '离线',
                      peer.os ? peer.os : '',
                      acpCount > 0 ? `${acpCount} ACP` : '',
                    ]
                      .filter(Boolean)
                      .join(' · ')
                    return (
                      <option key={peer.id} value={peer.id}>
                        {peer.name || peer.id}
                        {suffix ? ` (${suffix})` : ''}
                      </option>
                    )
                  })}
                </select>
              </label>
            )}
            <div className="flex items-center gap-1.5">
              <select
                value={selectedAcpAgent}
                disabled={availableAcps.length === 0}
                onChange={(event) => onSelectedAcpAgentChange(event.target.value)}
                className={selectClassName}
              >
                {availableAcps.length === 0 ? (
                  <option value="">该算力节点当前无在线 ACP</option>
                ) : (
                  availableAcps.map((acp) => (
                    <option key={acp.id} value={acp.id}>
                      {acp.name || acp.id} ({acp.id})
                    </option>
                  ))
                )}
              </select>
              <button
                type="button"
                title="重新探测该算力节点 ACP"
                disabled={refreshingAcp || acpAgentsQuery.isFetching}
                onClick={() => void refreshAcpAgents()}
                className="inline-flex size-8.5 shrink-0 items-center justify-center rounded-md border border-border bg-background text-muted-foreground transition-colors hover:border-border-accent hover:text-foreground disabled:opacity-50"
              >
                <RefreshCw
                  size={13}
                  className={refreshingAcp || acpAgentsQuery.isFetching ? 'animate-spin' : ''}
                />
              </button>
            </div>
            {availableAcps.length === 0 ? (
              <p className="text-[11px] text-amber-600 dark:text-amber-400">
                该算力节点当前无在线 ACP（请确认已安装 claude / codex 且保持在线）
              </p>
            ) : isSplitCompute ? (
              <p className="text-[11px] text-brand-bright">
                跨机算力共享：ACP 在「{computeLabel}」推理，文件与终端工具自动通过 MCP 路由到「{handsLabel}」执行。
              </p>
            ) : (
              <p className="text-[11px] text-muted-foreground">
                {effectiveAcpDevice
                  ? `调用时主机直接调度「${computeLabel}」的本地 ACP 引擎执行推理与文件/命令操作。`
                  : '调用时直接在主机本机启动所选 ACP CLI 执行任务。'}
              </p>
            )}
          </div>
        )}
      </div>
    </div>
  )
}

export function AgentCreatorDialog({
  open,
  onOpenChange,
  initialBlueprintId,
  existingAgents,
  onCreated,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  initialBlueprintId?: string
  existingAgents: Agent[]
  onCreated: (agent: Agent) => void
}) {
  const queryClient = useQueryClient()
  const { blueprints, packOptions, empowerment } = useBlueprintAndPackCatalog()
  const projectsQuery = useQuery({
    queryKey: ['active-projects'],
    queryFn: listActiveProjects,
    staleTime: 60_000,
    enabled: open,
  })
  const clientsQuery = useQuery({
    queryKey: ['clients'],
    queryFn: listClients,
    staleTime: 15_000,
    enabled: open,
  })

  const existingIds = useMemo(() => new Set(existingAgents.map((a) => a.id)), [existingAgents])
  const [mode, setMode] = useState<'blueprint' | 'custom'>('blueprint')
  const [categoryFilter, setCategoryFilter] = useState('all')
  const [selectedBpId, setSelectedBpId] = useState('')
  const [name, setName] = useState('')
  const [id, setId] = useState('')
  const [idTouched, setIdTouched] = useState(false)
  const [description, setDescription] = useState('')
  const [project, setProject] = useState('__none__')
  const [deviceId, setDeviceId] = useState('')
  const [acpDevice, setAcpDevice] = useState('')
  const [workspace, setWorkspace] = useState('')
  const [engineKind, setEngineKind] = useState<AgentEngineKind>('api')
  const [selectedModel, setSelectedModel] = useState('')
  const [selectedAcpAgent, setSelectedAcpAgent] = useState('')
  const [persona, setPersona] = useState('pragmatic_owner')
  const [workflow, setWorkflow] = useState('plan_implement_verify')
  const [skillPacks, setSkillPacks] = useState<string[]>(['coding'])
  const [trigger, setTrigger] = useState('event_only')
  const [advancedOpen, setAdvancedOpen] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    if (!open) return
    setError('')
    setAdvancedOpen(false)
    setDeviceId('')
    setAcpDevice('')
    setWorkspace('')
    setEngineKind('api')
    setSelectedModel('')
    setSelectedAcpAgent('')
    const targetBp =
      (initialBlueprintId && blueprints.find((b) => b.id === initialBlueprintId)) || blueprints[0]
    if (targetBp) {
      setMode('blueprint')
      applyBlueprint(targetBp)
    } else {
      setMode('custom')
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, initialBlueprintId])

  function applyBlueprint(bp: CapabilityBlueprint) {
    setSelectedBpId(bp.id)
    setName(bp.name)
    setId(makeUniqueAgentId(bp.id, existingIds))
    setIdTouched(false)
    setDescription(bp.description)
    setPersona(bp.persona || 'pragmatic_owner')
    setWorkflow(bp.workflow || 'plan_implement_verify')
    setSkillPacks(bp.capabilityPacks.length > 0 ? bp.capabilityPacks.map(basePackId) : ['coding'])
    setTrigger(bp.trigger || 'event_only')
    setProject(bp.category === 'engineering' ? '__auto__' : '__none__')
    setError('')
  }

  function switchToCustom() {
    setMode('custom')
    if (!name.trim()) setName('')
    if (!idTouched) setId('')
    setAdvancedOpen(true)
    setError('')
  }

  function togglePack(packId: string) {
    setSkillPacks((prev) =>
      prev.includes(packId)
        ? prev.length > 1
          ? prev.filter((item) => item !== packId)
          : prev
        : [...prev, packId],
    )
  }

  const activeCategories = useMemo(() => {
    const slugs = new Set(blueprints.map((bp) => normalizeCategorySlug(bp.category)))
    return CANONICAL_CATEGORIES.filter((c) => slugs.has(c.slug))
  }, [blueprints])

  const visibleBlueprints = useMemo(() => {
    if (categoryFilter === 'all') return blueprints
    return blueprints.filter((bp) => normalizeCategorySlug(bp.category) === categoryFilter)
  }, [blueprints, categoryFilter])

  const selectedBp = useMemo(
    () => blueprints.find((b) => b.id === selectedBpId) ?? null,
    [blueprints, selectedBpId],
  )

  const createMutation = useMutation({
    mutationFn: async () => {
      const cleanName = name.trim()
      if (!cleanName) throw new Error('请输入智能体名称')
      const cleanId = idTouched && id.trim()
        ? id.trim()
        : makeUniqueAgentId(id.trim() || (mode === 'blueprint' ? selectedBp?.id : '') || cleanName, existingIds)
      const owned =
        deviceId || project === '__none__'
          ? []
          : project === '__auto__'
            ? [`projects/${cleanId}`]
            : [project]

      const bpSpecByBase = new Map(
        (mode === 'blueprint' ? selectedBp?.capabilityPacks ?? [] : []).map((spec) => [
          basePackId(spec),
          spec,
        ]),
      )
      const finalPacks = skillPacks.map((packId) => bpSpecByBase.get(packId) ?? packId)
      const category = mode === 'blueprint' && selectedBp ? selectedBp.category : undefined
      const engineSubmission = buildAgentEngineSubmission({
        engineKind,
        selectedModel,
        selectedAcpAgent,
      })

      return createEmpoweredAgent({
        id: cleanId,
        name: cleanName,
        description: description.trim() || `${cleanName}，按指定能力与工作方式协同执行任务。`,
        category,
        device_id: deviceId,
        acp_device: engineKind === 'acp' && acpDevice ? acpDevice : undefined,
        workspace: workspace.trim() || undefined,
        engine: engineSubmission.engine,
        model: engineSubmission.model,
        owned_projects: owned,
        empowerment: {
          preset: mode === 'blueprint' && selectedBp ? selectedBp.id : 'custom',
          category,
          persona,
          workflow,
          skill_packs: finalPacks,
          trigger,
        },
      })
    },
    onSuccess: (created) => {
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      void queryClient.invalidateQueries({ queryKey: ['active-projects'] })
      void queryClient.invalidateQueries({ queryKey: ['capability-catalog'] })
      onOpenChange(false)
      onCreated(created)
    },
    onError: (caught: unknown) => {
      setError(caught instanceof Error ? caught.message : '创建智能体失败')
    },
  })

  const personaOptions = empowerment?.axes.persona ?? [
    { id: 'pragmatic_owner', label: '务实负责人', summary: '' },
    { id: 'warm_companion', label: '贴身生活搭档', summary: '' },
    { id: 'skeptic_auditor', label: '严谨审计官', summary: '' },
    { id: 'creative_director', label: '创意总监', summary: '' },
  ]
  const workflowOptions = empowerment?.axes.workflow ?? [
    { id: 'plan_implement_verify', label: '规划-实现-实测', summary: '' },
    { id: 'companion_fast_slow', label: '轻快响应 + 异步跟进', summary: '' },
    { id: 'outline_draft_audit', label: '提纲-成稿-复核', summary: '' },
    { id: 'probe_verify_report', label: '探针-校验-汇报', summary: '' },
  ]
  const triggerOptions = empowerment?.axes.trigger ?? [
    { id: 'event_only', label: '事件触发 (EventOnly)', summary: '' },
    { id: 'condition_probe', label: '条件探针 (ConditionProbe)', summary: '' },
    { id: 'proactive_pulse', label: '主动脉冲 (ProactivePulse)', summary: '' },
  ]

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex max-h-[88vh] flex-col gap-0 overflow-hidden p-0 sm:max-w-3xl">
        <DialogHeader className="shrink-0 border-b border-border px-5 py-4 text-left">
          <DialogTitle className="flex items-center gap-2">
            <Sparkles size={15} strokeWidth={1.7} />
            <span>创建智能体 / 专家</span>
          </DialogTitle>
          <DialogDescription>
            选择预设角色模板一键创建，或自由组合名称与能力包。
          </DialogDescription>
          <div className="mt-2 grid grid-cols-2 gap-1.5 rounded-lg bg-muted/60 p-1">
            <button
              type="button"
              onClick={() => setMode('blueprint')}
              className={`inline-flex h-8 items-center justify-center gap-1.5 rounded-md text-xs font-medium transition-colors ${
                mode === 'blueprint'
                  ? 'bg-background text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <Sparkles size={13} strokeWidth={1.6} />
              按角色模板创建
            </button>
            <button
              type="button"
              onClick={switchToCustom}
              className={`inline-flex h-8 items-center justify-center gap-1.5 rounded-md text-xs font-medium transition-colors ${
                mode === 'custom'
                  ? 'bg-background text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <SlidersHorizontal size={13} strokeWidth={1.6} />
              自由组合配置
            </button>
          </div>
        </DialogHeader>

        <div className="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-4">
          {mode === 'blueprint' && (
            <div className="space-y-2.5">
              {activeCategories.length > 1 && (
                <div className="flex flex-wrap items-center gap-1.5">
                  <button
                    type="button"
                    onClick={() => setCategoryFilter('all')}
                    className={`inline-flex h-6 items-center rounded-full border px-2.5 text-[11px] transition-colors ${
                      categoryFilter === 'all'
                        ? 'border-foreground bg-foreground text-background'
                        : 'border-border bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
                    }`}
                  >
                    全部 ({blueprints.length})
                  </button>
                  {activeCategories.map((cat) => {
                    const active = categoryFilter === cat.slug
                    return (
                      <button
                        key={cat.slug}
                        type="button"
                        onClick={() => setCategoryFilter(active ? 'all' : cat.slug)}
                        className={`inline-flex h-6 items-center rounded-full border px-2.5 text-[11px] transition-colors ${
                          active
                            ? 'border-foreground bg-foreground text-background'
                            : 'border-border bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
                        }`}
                      >
                        {cat.label}
                      </button>
                    )
                  })}
                </div>
              )}

              <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
                {visibleBlueprints.map((bp) => {
                  const active = selectedBpId === bp.id
                  return (
                    <button
                      key={bp.id}
                      type="button"
                      onClick={() => applyBlueprint(bp)}
                      className={`flex flex-col rounded-lg border p-3 text-left transition-all ${
                        active
                          ? 'border-foreground bg-muted/60 ring-1 ring-foreground/20'
                          : 'border-border bg-card hover:border-border-accent hover:bg-muted/30'
                      }`}
                    >
                      <div className="flex items-start justify-between gap-2">
                        <div className="min-w-0">
                          <div className="flex flex-wrap items-center gap-1">
                            <span className="truncate text-xs font-medium text-foreground">
                              {bp.name}
                            </span>
                            <span className="rounded bg-muted px-1 py-0.5 text-[10px] text-muted-foreground">
                              {categoryLabel(bp.category)}
                            </span>
                          </div>
                          <p className="font-mono text-[10.5px] text-muted-foreground">{bp.id}</p>
                        </div>
                        {active && (
                          <span className="inline-flex size-4 shrink-0 items-center justify-center rounded-full bg-foreground text-background">
                            <Check size={10} strokeWidth={2.5} />
                          </span>
                        )}
                      </div>
                      <p className="mt-1.5 line-clamp-2 flex-1 text-[11px] leading-4 text-muted-foreground">
                        {bp.description}
                      </p>
                      <div className="mt-2 flex flex-wrap gap-1">
                        {bp.capabilityPacks.map((spec) => (
                          <span
                            key={spec}
                            className="rounded bg-background px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground ring-1 ring-border"
                          >
                            {basePackId(spec)}
                          </span>
                        ))}
                      </div>
                    </button>
                  )
                })}
              </div>
            </div>
          )}

          {/* Core identity fields */}
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="block space-y-1">
              <span className="text-xs font-medium text-foreground">智能体名称 *</span>
              <input
                value={name}
                onChange={(event) => {
                  const nextName = event.target.value
                  setName(nextName)
                  if (!idTouched && mode === 'custom') {
                    setId(makeUniqueAgentId(nextName, existingIds))
                  }
                }}
                placeholder="如：全栈开发专家 / 产品调研助手"
                className="h-8.5 w-full rounded-md border border-border bg-background px-2.5 text-xs text-foreground outline-none focus:border-border-accent"
              />
              {(() => {
                const selectedPeer = deviceId
                  ? (clientsQuery.data ?? []).find((c) => c.id === deviceId)
                  : null
                const peerLabel = (selectedPeer?.name || '').trim()
                if (!peerLabel) return null
                return (
                  <span className="block text-[11px] text-muted-foreground">
                    显示名称：{formatAgentDisplayName(name.trim() || '智能体', peerLabel)}
                  </span>
                )
              })()}
            </label>
            <label className="block space-y-1">
              <span className="text-xs font-medium text-foreground">标识 ID（英文/数字，可自动生成）</span>
              <input
                value={id}
                onChange={(event) => {
                  setIdTouched(true)
                  setId(event.target.value)
                }}
                placeholder="如：my-specialist"
                className="h-8.5 w-full rounded-md border border-border bg-background px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent"
              />
            </label>
          </div>

          <label className="block space-y-1">
            <span className="text-xs font-medium text-foreground">职责简述</span>
            <input
              value={description}
              onChange={(event) => setDescription(event.target.value)}
              placeholder="一句话说明这位专家负责什么"
              className="h-8.5 w-full rounded-md border border-border bg-background px-2.5 text-xs text-foreground outline-none focus:border-border-accent"
            />
          </label>

          <DeviceEngineSelector
            open={open}
            deviceId={deviceId}
            onDeviceIdChange={(next) => {
              setDeviceId(next)
              if (next && project === '__auto__') setProject('__none__')
            }}
            acpDevice={acpDevice}
            onAcpDeviceChange={setAcpDevice}
            workspace={workspace}
            onWorkspaceChange={setWorkspace}
            engineKind={engineKind}
            onEngineKindChange={setEngineKind}
            selectedModel={selectedModel}
            onSelectedModelChange={setSelectedModel}
            selectedAcpAgent={selectedAcpAgent}
            onSelectedAcpAgentChange={setSelectedAcpAgent}
          />

          {/* Capability packs multi-select */}
          <div className="space-y-1.5">
            <div className="text-xs font-medium text-foreground">
              能力包组合 <span className="font-normal text-muted-foreground">（至少选 1 项，可多选）</span>
            </div>
            <div className="flex flex-wrap gap-1.5">
              {packOptions.map((item) => {
                const checked = skillPacks.includes(item.id)
                return (
                  <button
                    key={item.id}
                    type="button"
                    title={item.summary || item.id}
                    onClick={() => togglePack(item.id)}
                    className={`inline-flex h-7 items-center gap-1 rounded-md border px-2.5 text-xs transition-colors ${
                      checked
                        ? 'border-foreground bg-foreground text-background'
                        : 'border-border bg-background text-muted-foreground hover:border-border-accent hover:text-foreground'
                    }`}
                  >
                    {checked && <Check size={11} strokeWidth={2.2} />}
                    <span>{item.label}</span>
                  </button>
                )
              })}
            </div>
          </div>

          {/* Advanced 4-axis & project binding */}
          <div className="rounded-lg border border-border bg-card/50">
            <button
              type="button"
              onClick={() => setAdvancedOpen((prev) => !prev)}
              className="flex w-full items-center justify-between px-3 py-2 text-xs text-muted-foreground hover:text-foreground"
            >
              <span>高级配置（沟通风格 / 工作方式 / 唤醒方式 / 项目目录）</span>
              <ChevronDown
                size={14}
                className={`transition-transform ${advancedOpen ? 'rotate-180' : ''}`}
              />
            </button>
            {advancedOpen && (
              <div className="grid gap-3 border-t border-border px-3 py-3 sm:grid-cols-2">
                <label className="block space-y-1">
                  <span className="text-xs font-medium text-foreground">沟通风格</span>
                  <select
                    value={persona}
                    onChange={(event) => setPersona(event.target.value)}
                    className="h-8 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-border-accent"
                  >
                    {!personaOptions.some((o) => o.id === persona) && (
                      <option value={persona}>{persona}</option>
                    )}
                    {personaOptions.map((item) => (
                      <option key={item.id} value={item.id}>
                        {item.label}
                      </option>
                    ))}
                  </select>
                </label>

                <label className="block space-y-1">
                  <span className="text-xs font-medium text-foreground">工作方式</span>
                  <select
                    value={workflow}
                    onChange={(event) => setWorkflow(event.target.value)}
                    className="h-8 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-border-accent"
                  >
                    {!workflowOptions.some((o) => o.id === workflow) && (
                      <option value={workflow}>{workflow}</option>
                    )}
                    {workflowOptions.map((item) => (
                      <option key={item.id} value={item.id}>
                        {item.label}
                      </option>
                    ))}
                  </select>
                </label>

                <label className="block space-y-1">
                  <span className="text-xs font-medium text-foreground">唤醒方式</span>
                  <select
                    value={trigger}
                    onChange={(event) => setTrigger(event.target.value)}
                    className="h-8 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-border-accent"
                  >
                    {!triggerOptions.some((o) => o.id === trigger) && (
                      <option value={trigger}>{trigger}</option>
                    )}
                    {triggerOptions.map((item) => (
                      <option key={item.id} value={item.id}>
                        {item.label}
                      </option>
                    ))}
                  </select>
                </label>

                <label className="block space-y-1">
                  <span className="text-xs font-medium text-foreground">负责项目目录</span>
                  <select
                    value={project}
                    onChange={(event) => setProject(event.target.value)}
                    className="h-8 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-border-accent"
                  >
                    <option value="__none__">不绑定具体目录</option>
                    <option value="__auto__">
                      {id.trim() ? `自动新建：projects/${id.trim()}` : '按标识 ID 自动新建目录'}
                    </option>
                    {(projectsQuery.data ?? []).map((item) => (
                      <option key={item.path} value={item.path}>
                        {item.name}
                      </option>
                    ))}
                  </select>
                </label>
              </div>
            )}
          </div>

          {error && (
            <p className="text-xs text-destructive" role="alert">
              {error}
            </p>
          )}
        </div>

        <DialogFooter className="shrink-0 border-t border-border px-5 py-3">
          <button
            type="button"
            onClick={() => onOpenChange(false)}
            className="inline-flex h-8 items-center justify-center rounded-lg border border-border-accent px-3 text-xs font-normal text-foreground transition-colors hover:bg-muted"
          >
            取消
          </button>
          <button
            type="button"
            disabled={!name.trim() || createMutation.isPending}
            onClick={() => {
              setError('')
              createMutation.mutate()
            }}
            className="inline-flex h-8 items-center justify-center gap-1.5 rounded-lg bg-foreground px-4 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-40"
          >
            <Wand2 size={13} strokeWidth={1.8} />
            <span>{createMutation.isPending ? '正在创建…' : '创建并开始对话'}</span>
          </button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

export function AgentQuickListDialog({
  open,
  onOpenChange,
  agents,
  currentAgentId,
  onSelectAgent,
  onOpenProfile,
  onOpenCreate,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  agents: Agent[]
  currentAgentId: string
  onSelectAgent: (agentId: string) => void
  onOpenProfile: (agentId: string) => void
  onOpenCreate: () => void
}) {
  const [query, setQuery] = useState('')

  useEffect(() => {
    if (open) setQuery('')
  }, [open])

  const filtered = useMemo(() => {
    const needle = query.trim().toLowerCase()
    const sorted = sortAgents(agents)
    if (!needle) return sorted
    return sorted.filter((item) =>
      [displayName(item), item.id, item.roleName, subtitle(item), categoryLabel(item.category)]
        .join(' ')
        .toLowerCase()
        .includes(needle),
    )
  }, [agents, query])

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex max-h-[82vh] flex-col gap-0 overflow-hidden p-0 sm:max-w-xl">
        <DialogHeader className="shrink-0 border-b border-border px-5 py-4 text-left">
          <div className="flex items-center justify-between gap-2 pe-7">
            <DialogTitle className="flex items-center gap-2">
              <UserRound size={15} strokeWidth={1.7} />
              <span>智能体列表</span>
              <span className="text-xs font-normal tabular-nums text-muted-foreground">
                ({agents.length})
              </span>
            </DialogTitle>
            <button
              type="button"
              onClick={() => {
                onOpenChange(false)
                onOpenCreate()
              }}
              className="inline-flex h-7 items-center gap-1 rounded-md bg-foreground px-2.5 text-xs font-medium text-background transition-opacity hover:opacity-90"
            >
              <Plus size={12} strokeWidth={2} />
              <span>创建智能体</span>
            </button>
          </div>
          <DialogDescription>
            选择一位智能体立即切换对话，或查看档案与能力配置。
          </DialogDescription>
          <label className="mt-2 flex h-8 items-center rounded-md border border-border bg-background px-2.5 focus-within:border-border-accent">
            <Search size={13} className="me-1.5 shrink-0 text-muted-foreground" />
            <input
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder="搜索智能体名称、角色或 ID…"
              className="w-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground outline-none"
            />
          </label>
        </DialogHeader>

        <div className="min-h-0 flex-1 space-y-1.5 overflow-y-auto p-3">
          {filtered.length === 0 ? (
            <div className="flex flex-col items-center gap-2 py-8 text-center">
              <p className="text-xs text-muted-foreground">
                {agents.length === 0 ? '还没有创建智能体' : '没有匹配的智能体'}
              </p>
              <button
                type="button"
                onClick={() => {
                  onOpenChange(false)
                  onOpenCreate()
                }}
                className="inline-flex h-7.5 items-center gap-1 rounded-md bg-foreground px-3 text-xs font-medium text-background"
              >
                <Plus size={12} />
                创建第一位专家
              </button>
            </div>
          ) : (
            filtered.map((item) => {
              const title = displayName(item)
              const active = item.id === currentAgentId
              const role = subtitle(item) || item.id
              return (
                <div
                  key={item.id}
                  className={`flex items-center gap-2.5 rounded-lg border px-3 py-2.5 transition-colors ${
                    active
                      ? 'border-foreground/35 bg-muted/60'
                      : 'border-border bg-card hover:border-border-accent hover:bg-muted/35'
                  }`}
                >
                  <button
                    type="button"
                    className="flex min-w-0 flex-1 items-center gap-2.5 text-left"
                    onClick={() => {
                      onOpenChange(false)
                      onSelectAgent(item.id)
                    }}
                  >
                    <span className="relative shrink-0">
                      <Face name={title} seed={item.id} className="size-8 text-xs" />
                      {item.status === 'running' && (
                        <span className="absolute -end-0.5 -bottom-0.5 size-2.5 rounded-full border-[1.5px] border-card bg-status-running" />
                      )}
                    </span>
                    <span className="min-w-0 flex-1">
                      <span className="flex items-center gap-1.5">
                        <span className="truncate text-xs font-medium text-foreground">{title}</span>
                        <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                          {categoryLabel(item.category)}
                        </span>
                        {active && (
                          <span className="shrink-0 rounded bg-foreground/10 px-1.5 py-0.5 text-[10px] font-medium text-foreground">
                            当前
                          </span>
                        )}
                      </span>
                      <span className="mt-0.5 block truncate text-[11px] text-muted-foreground">
                        {role}
                      </span>
                    </span>
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      onOpenChange(false)
                      onSelectAgent(item.id)
                    }}
                    className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border-accent bg-background px-2 text-[11px] text-foreground transition-colors hover:bg-muted"
                  >
                    <MessageSquare size={11} strokeWidth={1.6} />
                    对话
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      onOpenChange(false)
                      onOpenProfile(item.id)
                    }}
                    className="inline-flex h-7 shrink-0 items-center rounded-md px-2 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  >
                    档案
                  </button>
                </div>
              )
            })
          )}
        </div>
      </DialogContent>
    </Dialog>
  )
}

export function SlashHelpDialog({
  open,
  onOpenChange,
  onRunCommand,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  onRunCommand: (cmd: string) => void
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex max-h-[82vh] flex-col gap-0 overflow-hidden p-0 sm:max-w-lg">
        <DialogHeader className="shrink-0 border-b border-border px-5 py-4 text-left">
          <DialogTitle className="flex items-center gap-2">
            <Terminal size={15} strokeWidth={1.7} />
            <span>斜杠命令速查</span>
          </DialogTitle>
          <DialogDescription>
            在输入框键入 <code className="rounded bg-muted px-1 font-mono">/</code> 呼出联想菜单；以{' '}
            <code className="rounded bg-muted px-1 font-mono">//</code> 开头可发送原始斜杠文本。
          </DialogDescription>
        </DialogHeader>

        <div className="min-h-0 flex-1 divide-y divide-border/60 overflow-y-auto px-3 py-2">
          {SLASH_COMMANDS.map((item) => (
            <button
              key={item.id}
              type="button"
              onClick={() => {
                onOpenChange(false)
                onRunCommand(item.cmd)
              }}
              className="flex w-full items-center justify-between gap-3 rounded-md px-2.5 py-2 text-left transition-colors hover:bg-muted/60"
            >
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="font-mono text-xs font-medium text-foreground">{item.cmd}</span>
                  {item.argHint && (
                    <span className="font-mono text-[11px] text-muted-foreground">
                      {item.argHint}
                    </span>
                  )}
                  {item.aliases.length > 0 && (
                    <span className="text-[10.5px] text-muted-foreground/80">
                      ({item.aliases.join(', ')})
                    </span>
                  )}
                </div>
                <p className="mt-0.5 text-[11.5px] text-muted-foreground">{item.description}</p>
              </div>
              {item.shortcut && (
                <kbd className="shrink-0 rounded border border-border-accent bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                  {item.shortcut}
                </kbd>
              )}
            </button>
          ))}
        </div>
      </DialogContent>
    </Dialog>
  )
}
