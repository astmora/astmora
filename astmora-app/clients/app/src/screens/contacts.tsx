import { Select } from '@/components/ui/select'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, useNavigate } from '@tanstack/react-router'
import { useTabRouteSearch } from '@/lib/tab-route-context'
import { Check, ChevronDown, ChevronLeft, ChevronRight, Copy, Globe, Laptop, Lock, MessageSquare, Pencil, Plus, RefreshCw, Search, Sparkles, X } from 'lucide-react'
import { useEffect, useMemo, useState, type MouseEvent as ReactMouseEvent } from 'react'

import { PaneHeader } from '@/components/pane-header'
import {
  buildAgentEngineSubmission,
  DeviceEngineSelector,
  type AgentEngineKind,
} from '@/components/agent-creator'
import { AgentAvatarPicker } from '@/components/agent-avatar-picker'
import {
  AgentContextMenu,
  AgentRenameDialog,
  AgentRetireDialog,
  AgentTriggerDialog,
} from '@/components/agent-context-menu'
import { PhoneBar } from '@/components/phone-bar'
import { AgentPluginSelector } from '@/components/plugins/agent-plugin-selector'
import { SidebarTrigger } from '@/components/ui/sidebar'
import { highlightCode, type HighlightStyle } from '@/lib/highlight'
import { CANONICAL_CATEGORIES, categoryLabel, normalizeCategorySlug } from '@/lib/categories'
import {
  buildProjectLabelMap,
  collectProjectTeams,
  resolveAgentProjectTeam,
} from '@/lib/project-badges'
import { cleanDisplayPath } from '@/lib/utils'
import {
  createEmpoweredAgent,
  listActiveProjects,
  listAgents,
  listCapabilityCatalog,
  listMeshAgents,
  loadAgentDefinition,
  loadAgentDocument,
  loadEmpowermentCatalog,
  loadJournal,
  makeMeshAgentParam,
  retireAgent,
  saveAgentEmpowerment,
  saveAgentTrigger,
  sendChat,
  stopChat,
  updateSelfAgentMeshShare,
  type Agent,
  type AgentTriggerMode,
  type CapabilityBlueprint,
  type EmpowermentCatalog,
  type JournalEntry,
  type RetireSummary,
} from '../api'
import { dedupePeerClients, isRemotePeerClient, listClients } from '../client'
import { Face } from '../face'
import { hapticLight } from '../interaction'
import {
  cleanAgentName,
  displayName,
  formatAgentDisplayName,
  isBuiltinSystemAgentId,
  resolvedDeviceName,
  sortAgents,
  subtitle,
} from '../people'

const JSON_HIGHLIGHT_LIMIT = 80_000
const JSON_RENDER_LIMIT = 200_000

const COLOR: Record<HighlightStyle, string> = {
  keyword: 'var(--hl-keyword)',
  comment: 'var(--hl-comment)',
  string: 'var(--hl-string)',
  number: 'var(--hl-number)',
  literal: 'var(--hl-literal)',
  function: 'var(--hl-function)',
  definition: 'var(--hl-definition)',
  class: 'var(--hl-class)',
  type: 'var(--hl-type)',
  property: 'var(--hl-property)',
  variable: 'var(--hl-variable)',
  operator: 'var(--hl-operator)',
  punctuation: 'var(--hl-punctuation)',
  regexp: 'var(--hl-regexp)',
  escape: 'var(--hl-escape)',
}

export function Contacts() {
  const { agent } = useTabRouteSearch('/contacts')
  if (agent) return <ContactProfile key={agent} agentId={agent} />
  return <ContactList />
}

type ContactMenuState = { agent: Agent; x: number; y: number }

function ContactList() {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const [query, setQuery] = useState('')
  const [categoryFilter, setCategoryFilter] = useState('all')
  const [projectFilter, setProjectFilter] = useState('all')
  const [creating, setCreating] = useState(false)
  const [spawningBp, setSpawningBp] = useState('')
  const [spawnError, setSpawnError] = useState('')
  const [menu, setMenu] = useState<ContactMenuState | null>(null)
  const [renameTarget, setRenameTarget] = useState<Agent | null>(null)
  const [triggerTarget, setTriggerTarget] = useState<Agent | null>(null)
  const [retireTarget, setRetireTarget] = useState<Agent | null>(null)
  const [retireSummary, setRetireSummary] = useState<RetireSummary | null>(null)
  const [actionError, setActionError] = useState('')
  const [actionNotice, setActionNotice] = useState('')
  const agents = useQuery({ queryKey: ['agents'], queryFn: listAgents })
  const meshAgentsQuery = useQuery({
    queryKey: ['mesh-agents'],
    queryFn: () => listMeshAgents(false),
    staleTime: 20_000,
    retry: false,
  })
  const toggleShareMutation = useMutation({
    mutationFn: (input: { agentId: string; meshShared: boolean }) =>
      updateSelfAgentMeshShare(input.agentId, input.meshShared),
    onSuccess: (res) => {
      flashNotice(res.mesh_shared ? '已对同账号其他设备共享可见' : '已设为仅本机可见')
      void queryClient.invalidateQueries({ queryKey: ['mesh-agents'] })
    },
    onError: (err) => setActionError(err instanceof Error ? err.message : '更新共享状态失败'),
  })
  const clientsQuery = useQuery({ queryKey: ['clients'], queryFn: listClients, staleTime: 15_000 })
  const deviceNameById = useMemo(() => {
    const map = new Map<string, string>()
    for (const client of clientsQuery.data ?? []) {
      const label = (client.name || '').trim()
      if (client.id && label) map.set(client.id, label)
    }
    return map
  }, [clientsQuery.data])
  const agentTitle = (item: Agent) =>
    displayName(item, item.deviceId ? deviceNameById.get(item.deviceId) : undefined)
  const catalog = useQuery({
    queryKey: ['capability-catalog'],
    queryFn: listCapabilityCatalog,
    staleTime: 30_000,
  })
  const blueprints = catalog.data?.blueprints ?? []

  const categoryCounts = useMemo(() => {
    const counts = new Map<string, number>()
    for (const item of agents.data ?? []) {
      const slug = normalizeCategorySlug(item.category)
      counts.set(slug, (counts.get(slug) ?? 0) + 1)
    }
    return counts
  }, [agents.data])

  const activeCategorySlugs = useMemo(() => {
    const set = new Set<string>()
    for (const item of agents.data ?? []) set.add(normalizeCategorySlug(item.category))
    for (const bp of blueprints) set.add(normalizeCategorySlug(bp.category))
    return set
  }, [agents.data, blueprints])

  const projectLabelMap = useMemo(
    () => buildProjectLabelMap(agents.data ?? []),
    [agents.data],
  )

  const projectTeams = useMemo(
    () => collectProjectTeams(agents.data ?? [], { includeArchived: true }),
    [agents.data],
  )

  const visible = useMemo(() => {
    const needle = query.trim().toLowerCase()
    return sortAgents(agents.data ?? []).filter((item) => {
      const slug = normalizeCategorySlug(item.category)
      if (categoryFilter !== 'all' && slug !== categoryFilter) return false
      const team = resolveAgentProjectTeam(item, projectLabelMap)
      if (projectFilter !== 'all' && team?.slug !== projectFilter) return false
      if (!needle) return true
      return [
        agentTitle(item),
        item.name,
        item.nickname,
        item.roleName,
        item.id,
        slug,
        categoryLabel(slug),
        team?.label ?? '',
        team?.slug ?? '',
        ...item.ownedProjects,
      ]
        .join(' ')
        .toLowerCase()
        .includes(needle)
    })
  }, [agents.data, query, categoryFilter, projectFilter, projectLabelMap, deviceNameById])

  const visibleBlueprints = useMemo(() => {
    if (categoryFilter === 'all') return blueprints
    return blueprints.filter((bp) => normalizeCategorySlug(bp.category) === categoryFilter)
  }, [blueprints, categoryFilter])

  const existingIds = useMemo(() => new Set((agents.data ?? []).map((a) => a.id)), [agents.data])

  async function quickSpawnFromBlueprint(bp: CapabilityBlueprint) {
    if (spawningBp) return
    setSpawnError('')
    setSpawningBp(bp.id)
    try {
      let id = bp.id
      let suffix = 2
      while (existingIds.has(id)) {
        id = `${bp.id}-${suffix}`
        suffix += 1
      }
      const created = await createEmpoweredAgent({
        id,
        name: bp.name,
        description: bp.description,
        category: bp.category,
        empowerment: {
          preset: bp.id,
          category: bp.category,
          persona: bp.persona,
          workflow: bp.workflow,
          plugins: bp.plugins,
          trigger: bp.trigger,
        },
      })
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      void queryClient.invalidateQueries({ queryKey: ['capability-catalog'] })
      void navigate({ to: '/', search: { agent: created.id, window: 'main' } })
    } catch (caught: unknown) {
      setSpawnError(caught instanceof Error ? caught.message : '创建专家失败')
    } finally {
      setSpawningBp('')
    }
  }

  function openContactMenu(event: ReactMouseEvent, agent: Agent) {
    event.preventDefault()
    event.stopPropagation()
    setActionError('')
    setMenu({ agent, x: event.clientX, y: event.clientY })
  }

  function flashNotice(text: string) {
    setActionNotice(text)
    window.setTimeout(() => setActionNotice(''), 1600)
  }

  function openProfile(agentId: string) {
    hapticLight()
    void navigate({ to: '/contacts', search: { agent: agentId } })
  }

  function openChat(agentId: string) {
    hapticLight()
    void navigate({ to: '/', search: { agent: agentId, window: '' } })
  }

  async function copyAgentId(agentId: string) {
    const wrote = await writeClipboard(agentId)
    flashNotice(wrote ? `已复制 ID：${agentId}` : '复制失败')
  }

  function stopTargetSession(agent: Agent) {
    const running = agent.windows.find((item) => item.status === 'running')
    stopMutation.mutate({ agentId: agent.id, session: running?.id || 'main' })
  }

  const renameMutation = useMutation({
    mutationFn: (input: { agentId: string; nickname: string }) =>
      saveAgentEmpowerment(input.agentId, { nickname: input.nickname }),
    onSuccess: () => {
      setRenameTarget(null)
      setActionError('')
      flashNotice('昵称已保存')
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
    },
    onError: (err) => setActionError(err instanceof Error ? err.message : '昵称没有保存'),
  })

  const triggerMutation = useMutation({
    mutationFn: (input: { agentId: string; trigger: AgentTriggerMode }) =>
      saveAgentTrigger(input.agentId, input.trigger),
    onSuccess: () => {
      setTriggerTarget(null)
      setActionError('')
      flashNotice('触发模式已保存')
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
    },
    onError: (err) => setActionError(err instanceof Error ? err.message : '触发模式没有保存'),
  })

  const stopMutation = useMutation({
    mutationFn: (input: { agentId: string; session: string }) => stopChat(input.agentId, input.session),
    onSuccess: () => {
      setActionError('')
      flashNotice('已停止当前会话')
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
    },
    onError: (err) => setActionError(err instanceof Error ? err.message : '会话没有停下来'),
  })

  const retireMutation = useMutation({
    mutationFn: (agentId: string) => retireAgent(agentId),
    onSuccess: (summary) => {
      setActionError('')
      setRetireSummary(summary)
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      queryClient.removeQueries({ queryKey: ['agent-document', summary.retiredAgentId] })
      queryClient.removeQueries({ queryKey: ['agent-definition', summary.retiredAgentId] })
    },
    onError: (err) => setActionError(err instanceof Error ? err.message : '退役失败'),
  })

  function closeRetireDialog() {
    setRetireTarget(null)
    setRetireSummary(null)
    setActionError('')
  }

  function startGuidedCreation() {
    hapticLight()
    void sendChat(
      'intelligence-hub',
      '我想新建一个智能体，请先询问需求并引导我配置工作风格与插件能力。',
      'main',
      () => {},
    ).catch(() => {})
    void navigate({ to: '/', search: { agent: 'intelligence-hub', window: '' } })
  }

  return (
    <main className="flex h-full min-h-0 flex-col bg-background">
      <PaneHeader
        title="通讯录"
        actions={
          <div className="flex items-center gap-2.5">
            {agents.data && (
              <span className="text-xs tabular-nums text-muted-foreground">{agents.data.length} 人</span>
            )}
            <label className="flex h-7 w-48 items-center rounded-md border border-border bg-card px-2 focus-within:border-border-accent">
              <Search size={13} strokeWidth={1.5} className="me-1.5 shrink-0 text-muted-foreground" />
              <input
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                placeholder="搜索姓名、角色或目录"
                className="w-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground outline-none"
              />
            </label>
            <button
              type="button"
              onClick={startGuidedCreation}
              className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg bg-brand px-2.5 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90"
            >
              <Plus size={13} strokeWidth={1.75} />
              对话新建
            </button>
            <button
              type="button"
              onClick={() => setCreating(true)}
              className="hidden h-7 shrink-0 items-center rounded-md border border-border px-2 text-xs font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground sm:inline-flex"
            >
              手动建表
            </button>
          </div>
        }
      />
      <PhoneBar
        navigation={<SidebarTrigger />}
        title="通讯录"
        subtitle="工作台上的人"
        actions={
          <button
            type="button"
            onClick={startGuidedCreation}
            className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-2.5 text-xs font-medium text-on-brand shadow-xs"
          >
            <Plus size={12} strokeWidth={1.75} />
            新建
          </button>
        }
      />
      <div className="min-h-0 flex-1 overflow-y-auto px-3 py-4 pb-[calc(env(safe-area-inset-bottom)+5rem)] md:px-6 md:py-5 md:pb-[max(1.5rem,env(safe-area-inset-bottom))]">
        <div className="mx-auto w-full max-w-[1680px]">
          <div className="mb-3 md:hidden">
            <label className="flex h-8 w-full items-center rounded-md border border-border bg-card px-2.5 focus-within:border-border-accent">
              <Search size={14} strokeWidth={1.5} className="me-2 shrink-0 text-muted-foreground" />
              <input
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                placeholder="搜索姓名或角色"
                className="w-full bg-transparent text-sm outline-none"
              />
            </label>
          </div>
          {/* Domain category filter pills */}
          {activeCategorySlugs.size > 0 && (
            <div className="mb-4 flex flex-wrap items-center gap-1.5" role="group" aria-label="按领域分类筛选专家">
              <button
                type="button"
                onClick={() => setCategoryFilter('all')}
                className={`inline-flex h-6.5 items-center gap-1 rounded-full border px-2.5 text-xs transition-colors ${
                  categoryFilter === 'all'
                    ? 'border-brand/30 bg-brand/12 font-medium text-brand dark:border-brand-bright/30 dark:bg-brand/20 dark:text-brand-bright'
                    : 'border-border bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
                }`}
              >
                <span>全部领域</span>
                <span className="tabular-nums opacity-75">{agents.data?.length ?? 0}</span>
              </button>
              {CANONICAL_CATEGORIES.filter((c) => activeCategorySlugs.has(c.slug)).map((cat) => {
                const count = categoryCounts.get(cat.slug) ?? 0
                const active = categoryFilter === cat.slug
                return (
                  <button
                    key={cat.slug}
                    type="button"
                    onClick={() => setCategoryFilter(active ? 'all' : cat.slug)}
                    className={`inline-flex h-6.5 items-center gap-1 rounded-full border px-2.5 text-xs transition-colors ${
                      active
                        ? 'border-brand/30 bg-brand/12 font-medium text-brand dark:border-brand-bright/30 dark:bg-brand/20 dark:text-brand-bright'
                        : 'border-border bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
                    }`}
                  >
                    <span>{cat.label}</span>
                    <span className="tabular-nums opacity-75">{count}</span>
                  </button>
                )
              })}
            </div>
          )}
          {/* Project-team badge filter pills */}
          {projectTeams.length > 0 && (
            <div className="mb-4 flex flex-wrap items-center gap-1.5" role="group" aria-label="按项目组筛选智能体">
              <button
                type="button"
                onClick={() => setProjectFilter('all')}
                className={`inline-flex h-6.5 items-center gap-1 rounded-full border px-2.5 text-xs transition-colors ${
                  projectFilter === 'all'
                    ? 'border-brand/30 bg-brand/12 font-medium text-brand dark:border-brand-bright/30 dark:bg-brand/20 dark:text-brand-bright'
                    : 'border-border bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
                }`}
              >
                <span>全部项目组</span>
              </button>
              {projectTeams.map((team) => {
                const active = projectFilter === team.slug
                return (
                  <button
                    key={team.slug}
                    type="button"
                    onClick={() => setProjectFilter(active ? 'all' : team.slug)}
                    className={`inline-flex h-6.5 items-center gap-1.5 rounded-full border px-2.5 text-xs transition-colors ${
                      active
                        ? team.tone.activeFilterClass
                        : 'border-border bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
                    }`}
                  >
                    <span className={`size-1.5 shrink-0 rounded-full ${team.tone.dotClass}`} />
                    <span>{team.label}</span>
                    <span className="tabular-nums opacity-75">{team.count}</span>
                  </button>
                )
              })}
            </div>
          )}
          {agents.isLoading && <p className="px-1 text-sm text-muted-foreground">正在读取…</p>}
          {agents.isError && (
            <div className="flex items-center gap-2 px-1 text-sm text-destructive">
              <span>名单没有读到</span>
              <button
                type="button"
                onClick={() => void agents.refetch()}
                className="inline-flex h-6 items-center gap-1 rounded border border-border bg-card px-2 text-xs text-foreground transition-colors hover:bg-muted"
              >
                <RefreshCw size={11} className={agents.isFetching ? 'animate-spin' : ''} />
                <span>重试</span>
              </button>
            </div>
          )}
          {agents.data?.length === 0 && (
            <p className="px-1 text-sm text-muted-foreground">还没有智能体。</p>
          )}
          {visible.length === 0 && (agents.data?.length ?? 0) > 0 && (
            <p className="px-1 text-sm text-muted-foreground">该分类暂无已创建智能体，可从下方角色模板一键创建。</p>
          )}
          {visible.length > 0 && (
            <section className="space-y-2.5" aria-label="已创建智能体">
              <div className="flex items-center justify-between px-1">
                <h3 className="text-xs font-medium text-muted-foreground">
                  已创建智能体
                  <span className="ms-1.5 tabular-nums opacity-80">({visible.length})</span>
                </h3>
              </div>
              <ul className="grid gap-3 md:grid-cols-2 xl:grid-cols-3 2xl:grid-cols-4">
                {visible.map((item) => {
                  const title = agentTitle(item)
                  const peer = item.deviceId
                    ? (clientsQuery.data ?? []).find((c) => c.id === item.deviceId)
                    : undefined
                  const deviceLabel = resolvedDeviceName(item, peer?.name)
                  const baseTitle = cleanAgentName(item, peer?.name)
                  const deviceOnline = peer?.online ?? false
                  const role =
                    subtitle(item) ||
                    (item.status === 'running' ? '正在忙' : item.status === 'failed' ? '出错了' : '待命')
                  const statusLabelText =
                    item.status === 'running' ? '运行中' : item.status === 'failed' ? '异常' : '待命'
                  const projectTeam = isBuiltinSystemAgentId(item.id)
                    ? null
                    : resolveAgentProjectTeam(item, projectLabelMap)
                  return (
                    <li
                      key={item.id}
                      onContextMenu={(event) => openContactMenu(event, item)}
                      className="flex flex-col overflow-hidden rounded-xl border border-border bg-card transition-colors hover:border-border-accent"
                    >
                      <button
                        type="button"
                        className="flex min-w-0 flex-1 flex-col p-4 text-left transition-colors hover:bg-muted/30"
                        onClick={() => {
                          hapticLight()
                          void navigate({ to: '/contacts', search: { agent: item.id } })
                        }}
                      >
                        <div className="flex w-full items-start gap-3">
                          <span className="relative shrink-0">
                            <Face name={baseTitle} seed={item.id} className="size-9 text-[13px]" />
                            {item.status === 'running' && (
                              <span className="absolute -end-0.5 -bottom-0.5 size-2.5 rounded-full border-[1.5px] border-card bg-status-running" />
                            )}
                          </span>
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-1.5">
                              <span className="truncate text-sm font-medium text-foreground">{baseTitle}</span>
                              {isBuiltinSystemAgentId(item.id) && (
                                <span className="shrink-0 rounded border border-emerald-500/25 bg-emerald-500/10 px-1.5 py-0.5 text-[10px] font-medium text-emerald-700 dark:text-emerald-400">
                                  系统内置
                                </span>
                              )}
                              <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                                {categoryLabel(item.category)}
                              </span>
                            </div>
                            <div className="mt-1 flex flex-wrap items-center gap-1.5">
                              <span className="truncate font-mono text-[11px] text-muted-foreground">
                                {item.id}
                              </span>
                              {projectTeam ? (
                                <span
                                  title={`项目组：${projectTeam.label}（${projectTeam.slug}）`}
                                  className={`inline-flex shrink-0 items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] font-medium ${projectTeam.tone.badgeClass}`}
                                >
                                  <span className={`size-1.5 rounded-full ${projectTeam.tone.dotClass}`} />
                                  <span>{projectTeam.label}</span>
                                </span>
                              ) : item.ownedProjects.length > 0 ? (
                                <span className="shrink-0 rounded bg-muted/70 px-1.5 py-0.5 text-[10px] text-muted-foreground">
                                  {item.ownedProjects.length > 1
                                    ? `跨 ${item.ownedProjects.length} 个项目`
                                    : item.ownedProjects[0].replace(/^projects\//, '')}
                                </span>
                              ) : null}
                              {deviceLabel && (
                                <span
                                  className={`inline-flex max-w-full items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] leading-tight font-medium ${
                                    deviceOnline
                                      ? 'border-border-accent bg-background/80 text-foreground/90'
                                      : 'border-border/70 bg-muted/50 text-muted-foreground'
                                  }`}
                                >
                                  <span
                                    className={`size-1.5 shrink-0 rounded-full ${
                                      deviceOnline ? 'bg-emerald-500' : 'bg-muted-foreground/50'
                                    }`}
                                  />
                                  <span className="truncate">{deviceLabel}</span>
                                  {!deviceOnline && (
                                    <span className="shrink-0 text-[9.5px] font-normal text-muted-foreground">
                                      离线
                                    </span>
                                  )}
                                </span>
                              )}
                            </div>
                          </div>
                        </div>

                        <p className="mt-2.5 line-clamp-2 w-full text-xs leading-5 text-muted-foreground">
                          {role}
                        </p>
                      </button>

                      <div className="flex items-center justify-between gap-2 border-t border-border/70 bg-muted/15 px-4 py-2">
                        <span className="inline-flex items-center gap-1.5 text-[11px] text-muted-foreground">
                          <span
                            className={`size-1.5 rounded-full ${
                              item.status === 'running'
                                ? 'bg-status-running'
                                : item.status === 'failed'
                                  ? 'bg-destructive'
                                  : 'bg-status-online/80'
                            }`}
                          />
                          <span>{statusLabelText}</span>
                        </span>
                        <div className="flex items-center gap-1.5">
                          <button
                            type="button"
                            title={
                              (meshAgentsQuery.data?.local_sharing?.[item.id] ?? true)
                                ? '当前对同账号其他设备可见，点击改为仅本机'
                                : '当前仅本机可见，点击开启同账号组内共享'
                            }
                            onClick={() =>
                              toggleShareMutation.mutate({
                                agentId: item.id,
                                meshShared: !(meshAgentsQuery.data?.local_sharing?.[item.id] ?? true),
                              })
                            }
                            className="inline-flex h-6.5 items-center gap-1 rounded-md px-1.5 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                          >
                            {(meshAgentsQuery.data?.local_sharing?.[item.id] ?? true) ? (
                              <>
                                <Globe size={11} />
                                <span>组内可见</span>
                              </>
                            ) : (
                              <>
                                <Lock size={11} />
                                <span>仅本机</span>
                              </>
                            )}
                          </button>
                          <button
                            type="button"
                            className="inline-flex h-6.5 items-center gap-0.5 rounded-md px-2 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                            onClick={() => {
                              hapticLight()
                              void navigate({ to: '/contacts', search: { agent: item.id } })
                            }}
                          >
                            <span>资料</span>
                            <ChevronRight size={12} strokeWidth={1.5} />
                          </button>
                          <button
                            type="button"
                            title="发消息"
                            aria-label={`给 ${title} 发消息`}
                            className="inline-flex h-6.5 shrink-0 items-center gap-1 rounded-md border border-border-accent bg-background px-2.5 text-xs font-normal text-foreground transition-colors hover:bg-muted"
                            onClick={() => {
                              hapticLight()
                              void navigate({ to: '/', search: { agent: item.id, window: '' } })
                            }}
                          >
                            <MessageSquare size={11.5} strokeWidth={1.5} />
                            <span>发消息</span>
                          </button>
                        </div>
                      </div>
                    </li>
                  )
                })}
              </ul>
            </section>
          )}

          {(meshAgentsQuery.data?.peers ?? []).some((p) => p.agents.length > 0) && (
            <section className="mt-6 space-y-2.5" aria-label="同账号其他在线设备的智能体">
              <div className="flex items-center justify-between px-1">
                <div className="flex items-center gap-1.5">
                  <Laptop size={13} className="text-muted-foreground" />
                  <h3 className="text-xs font-medium text-muted-foreground">
                    同账号其他设备的智能体 · 免切主机直聊
                  </h3>
                </div>
                <button
                  type="button"
                  onClick={() => void listMeshAgents(true).then((fresh) => queryClient.setQueryData(['mesh-agents'], fresh))}
                  className="inline-flex items-center gap-1 text-xs text-muted-foreground transition-colors hover:text-foreground"
                >
                  <RefreshCw size={11} className={meshAgentsQuery.isFetching ? 'animate-spin' : ''} />
                  <span>刷新设备</span>
                </button>
              </div>
              <div className="space-y-3">
                {(meshAgentsQuery.data?.peers ?? []).map((peer) => {
                  const needle = query.trim().toLowerCase()
                  const peerAgents = peer.agents.filter((ra) => {
                    if (!needle) return true
                    return [ra.name, ra.nickname || '', ra.id, ra.description, peer.device_name]
                      .join(' ')
                      .toLowerCase()
                      .includes(needle)
                  })
                  if (peerAgents.length === 0) return null
                  return (
                    <div key={peer.node_id} className="space-y-2">
                      <div className="flex items-center gap-2 px-1 text-xs text-muted-foreground">
                        <span
                          className={`size-2 rounded-full ${
                            peer.node_online ? 'bg-emerald-500' : 'bg-muted-foreground/40'
                          }`}
                        />
                        <span className="font-medium text-foreground">{peer.device_name}</span>
                        <span>{peer.node_online ? '在线' : '离线（缓存快照）'}</span>
                      </div>
                      <ul className="grid gap-3 md:grid-cols-2 xl:grid-cols-3 2xl:grid-cols-4">
                        {peerAgents.map((ra) => {
                          const title = ra.nickname?.trim() || ra.name || ra.id
                          return (
                            <li
                              key={`${peer.node_id}:${ra.id}`}
                              className="flex flex-col overflow-hidden rounded-xl border border-border bg-card transition-colors hover:border-border-accent"
                            >
                              <div className="flex min-w-0 flex-1 flex-col p-4">
                                <div className="flex items-start gap-3">
                                  <Face
                                    name={title}
                                    seed={`${peer.node_id}:${ra.id}`}
                                    className="size-9 shrink-0 text-[13px]"
                                  />
                                  <div className="min-w-0 flex-1">
                                    <div className="flex items-center gap-1.5">
                                      <span className="truncate text-sm font-medium text-foreground">
                                        {title}
                                      </span>
                                      <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                                        {categoryLabel(ra.category)}
                                      </span>
                                    </div>
                                    <p className="mt-1 truncate font-mono text-[11px] text-muted-foreground">
                                      {ra.id} · {peer.device_name}
                                    </p>
                                  </div>
                                </div>
                                <p className="mt-2.5 line-clamp-2 text-xs leading-5 text-muted-foreground">
                                  {ra.description || '同账号远端设备智能体'}
                                </p>
                              </div>
                              <div className="flex items-center justify-between gap-2 border-t border-border/70 bg-muted/15 px-4 py-2">
                                <span className="text-[11px] text-muted-foreground">
                                  {ra.busy ? '运行中' : peer.node_online ? '可直聊' : '设备离线'}
                                </span>
                                <button
                                  type="button"
                                  disabled={!peer.node_online}
                                  onClick={() => {
                                    hapticLight()
                                    void navigate({
                                      to: '/',
                                      search: {
                                        agent: makeMeshAgentParam(peer.node_id, ra.id),
                                        window: '',
                                      },
                                    })
                                  }}
                                  className="inline-flex h-6.5 shrink-0 items-center gap-1 rounded-md border border-border-accent bg-background px-2.5 text-xs font-normal text-foreground transition-colors hover:bg-muted disabled:opacity-45"
                                >
                                  <MessageSquare size={11.5} strokeWidth={1.5} />
                                  <span>直接对话</span>
                                </button>
                              </div>
                            </li>
                          )
                        })}
                      </ul>
                    </div>
                  )
                })}
              </div>
            </section>
          )}

          {!query.trim() && visibleBlueprints.length > 0 && (
            <section className="mt-6 space-y-2.5" aria-label="从角色模板快速创建">
              <div className="flex items-center justify-between px-1">
                <div className="flex items-center gap-1.5">
                  <Sparkles size={13} className="text-muted-foreground" />
                  <h3 className="text-xs font-medium text-muted-foreground">
                    角色模板 · 一键创建
                  </h3>
                  <span className="text-[11px] tabular-nums text-muted-foreground/80">
                    ({visibleBlueprints.length})
                  </span>
                </div>
                <button
                  type="button"
                  onClick={() => void navigate({ to: '/plugins', search: { tab: 'blueprints' } })}
                  className="text-xs text-muted-foreground transition-colors hover:text-foreground"
                >
                  前往能力中心 →
                </button>
              </div>
              {spawnError && (
                <p className="px-1 text-xs text-destructive" role="alert">
                  {spawnError}
                </p>
              )}
              <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-3 2xl:grid-cols-4">
                {visibleBlueprints.map((bp) => {
                  const busy = spawningBp === bp.id
                  return (
                    <div
                      key={bp.id}
                      className="flex flex-col rounded-lg border border-border bg-card p-3.5 transition-colors hover:border-border-accent"
                    >
                      <div className="flex items-start justify-between gap-2">
                        <div className="min-w-0">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <p className="truncate text-sm font-medium text-foreground">{bp.name}</p>
                            <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                              {categoryLabel(bp.category)}
                            </span>
                          </div>
                          <p className="font-mono text-[11px] text-muted-foreground">{bp.id}</p>
                        </div>
                        <button
                          type="button"
                          disabled={Boolean(spawningBp)}
                          onClick={() => void quickSpawnFromBlueprint(bp)}
                          className="inline-flex h-6.5 shrink-0 items-center gap-1 rounded-md border border-border-accent bg-background px-2 text-[11.5px] font-normal text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                        >
                          <Plus size={11} strokeWidth={1.75} />
                          <span>{busy ? '创建中…' : '创建'}</span>
                        </button>
                      </div>
                      <p className="mt-1.5 line-clamp-2 flex-1 text-xs leading-5 text-muted-foreground">
                        {bp.description}
                      </p>
                      <div className="mt-2.5 flex flex-wrap gap-1">
                        {bp.plugins.map((pid) => (
                          <span
                            key={pid}
                            className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10.5px] text-muted-foreground"
                          >
                            {pid}
                          </span>
                        ))}
                      </div>
                    </div>
                  )
                })}
              </div>
            </section>
          )}
        </div>
      </div>
      {menu && (
        <AgentContextMenu
          agent={menu.agent}
          x={menu.x}
          y={menu.y}
          onClose={() => setMenu(null)}
          onOpenChat={() => openChat(menu.agent.id)}
          onOpenProfile={() => openProfile(menu.agent.id)}
          onCopyId={() => void copyAgentId(menu.agent.id)}
          onRename={() => setRenameTarget(menu.agent)}
          onTrigger={() => setTriggerTarget(menu.agent)}
          onStop={() => stopTargetSession(menu.agent)}
          onRetire={() => {
            setRetireSummary(null)
            setRetireTarget(menu.agent)
          }}
        />
      )}
      {renameTarget && (
        <AgentRenameDialog
          agent={renameTarget}
          busy={renameMutation.isPending}
          error={actionError}
          onClose={() => {
            setRenameTarget(null)
            setActionError('')
          }}
          onSubmit={(nickname) => renameMutation.mutate({ agentId: renameTarget.id, nickname })}
        />
      )}
      {triggerTarget && (
        <AgentTriggerDialog
          agent={triggerTarget}
          busy={triggerMutation.isPending}
          error={actionError}
          onClose={() => {
            setTriggerTarget(null)
            setActionError('')
          }}
          onSubmit={(trigger) => triggerMutation.mutate({ agentId: triggerTarget.id, trigger })}
        />
      )}
      {retireTarget && (
        <AgentRetireDialog
          agent={retireTarget}
          busy={retireMutation.isPending}
          error={actionError}
          summary={retireSummary}
          onClose={closeRetireDialog}
          onConfirm={(agentId) => retireMutation.mutate(agentId)}
        />
      )}
      {(actionNotice || actionError) && !renameTarget && !triggerTarget && !retireTarget && (
        <div
          role="status"
          className="fixed bottom-6 left-1/2 z-40 -translate-x-1/2 rounded-md border border-border bg-popover px-3 py-1.5 text-xs text-popover-foreground shadow-lg"
        >
          {actionError || actionNotice}
        </div>
      )}
      {creating && (
        <CreateOwnerModal
          onClose={() => setCreating(false)}
          onCreated={(created) => {
            setCreating(false)
            void navigate({ to: '/contacts', search: { agent: created.id } })
          }}
        />
      )}
    </main>
  )
}

type ProfileTab = 'facts' | 'empower' | 'sessions' | 'json' | 'memory'

function ContactProfile({ agentId }: { agentId: string }) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const [tab, setTab] = useState<ProfileTab>('facts')
  const [copied, setCopied] = useState('')
  const [editingNickname, setEditingNickname] = useState(false)
  const [nicknameDraft, setNicknameDraft] = useState('')
  const [nicknameError, setNicknameError] = useState('')
  const known = useQuery({ queryKey: ['agents'], queryFn: listAgents })
  const clientsQuery = useQuery({ queryKey: ['clients'], queryFn: listClients, staleTime: 15_000 })
  const deviceNameById = useMemo(() => {
    const map = new Map<string, string>()
    for (const client of clientsQuery.data ?? []) {
      const label = (client.name || '').trim()
      if (client.id && label) map.set(client.id, label)
    }
    return map
  }, [clientsQuery.data])
  const document = useQuery({
    queryKey: ['agent-document', agentId],
    queryFn: () => loadAgentDocument(agentId),
  })
  const definition = useQuery({
    queryKey: ['agent-definition', agentId],
    queryFn: () => loadAgentDefinition(agentId),
    enabled: tab === 'json',
  })
  const profile = useMemo(
    () => parseDocument(document.data, agentId, deviceNameById),
    [document.data, agentId, deviceNameById],
  )
  const listed = known.data?.find((item) => item.id === agentId) ?? null
  const title =
    profile?.title ||
    (listed
      ? displayName(listed, listed.deviceId ? deviceNameById.get(listed.deviceId) : undefined)
      : agentId)
  const running = profile ? profile.status === 'running' : listed?.status === 'running'
  const roleLineText = profile?.roleLine || (listed ? subtitle(listed) : '') || '智能体'
  const nicknameMutation = useMutation({
    mutationFn: (nextNickname: string) =>
      saveAgentEmpowerment(agentId, { nickname: nextNickname.trim() }),
    onSuccess: () => {
      setNicknameError('')
      setEditingNickname(false)
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      void queryClient.invalidateQueries({ queryKey: ['agent-document', agentId] })
      void queryClient.invalidateQueries({ queryKey: ['agent-definition', agentId] })
    },
    onError: (err) => {
      setNicknameError(err instanceof Error ? err.message : '保存昵称失败')
    },
  })

  function startNicknameEdit() {
    setNicknameDraft(listed?.nickname ?? '')
    setNicknameError('')
    setEditingNickname(true)
  }

  function back() {
    void navigate({ to: '/contacts', search: { agent: '' } })
  }

  function message(windowId = '') {
    hapticLight()
    void navigate({ to: '/', search: { agent: agentId, window: windowId } })
  }

  async function copy(key: string, text: string) {
    const wrote = await writeClipboard(text)
    setCopied(wrote ? key : '')
    if (!wrote) return
    window.setTimeout(() => setCopied((current) => (current === key ? '' : current)), 1600)
  }

  const tabs: { id: ProfileTab; label: string }[] = [
    { id: 'facts', label: '资料' },
    { id: 'empower', label: '配置' },
    { id: 'sessions', label: profile ? `会话 ${profile.windows.length}` : '会话' },
    { id: 'json', label: 'agent.json' },
  ]
  if (profile && profile.memories.length > 0) tabs.push({ id: 'memory', label: `记忆 ${profile.memoryCount}` })

  return (
    <main className="flex h-full min-h-0 flex-col bg-background">
      <PaneHeader
        title={
          <span className="flex min-w-0 items-center gap-2">
            <button
              type="button"
              className="text-muted-foreground transition-colors hover:text-foreground"
              onClick={back}
            >
              通讯录
            </button>
            <span className="text-muted-foreground/50">/</span>
            <span className="relative shrink-0">
              <Face name={title} seed={agentId} className="size-5 text-[10px]" />
              {running && (
                <span className="absolute -end-0.5 -bottom-0.5 size-2 rounded-full border border-background bg-status-running" />
              )}
            </span>
            <span className="truncate text-foreground">{title}</span>
            {editingNickname ? (
              <span className="inline-flex items-center gap-1">
                <input
                  value={nicknameDraft}
                  maxLength={32}
                  autoFocus
                  placeholder={listed?.name || agentId}
                  onChange={(event) => setNicknameDraft(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === 'Enter') {
                      event.preventDefault()
                      nicknameMutation.mutate(nicknameDraft)
                    } else if (event.key === 'Escape') {
                      setEditingNickname(false)
                      setNicknameError('')
                    }
                  }}
                  aria-label="全局昵称"
                  className="h-6 w-36 rounded border border-border bg-background px-1.5 text-xs font-normal text-foreground outline-none focus:border-border-accent"
                />
                <button
                  type="button"
                  title="保存昵称（留空恢复原名）"
                  aria-label="保存昵称"
                  disabled={nicknameMutation.isPending}
                  onClick={() => nicknameMutation.mutate(nicknameDraft)}
                  className="inline-flex size-6 items-center justify-center rounded border border-border bg-foreground text-background transition-opacity hover:opacity-90 disabled:opacity-40"
                >
                  <Check size={12} />
                </button>
                <button
                  type="button"
                  title="取消"
                  aria-label="取消编辑昵称"
                  disabled={nicknameMutation.isPending}
                  onClick={() => {
                    setEditingNickname(false)
                    setNicknameError('')
                  }}
                  className="inline-flex size-6 items-center justify-center rounded border border-border text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                >
                  <X size={12} />
                </button>
                {nicknameError && (
                  <span className="text-[11px] font-normal text-destructive">{nicknameError}</span>
                )}
              </span>
            ) : (
              <button
                type="button"
                title="设置全局昵称"
                aria-label="设置全局昵称"
                onClick={startNicknameEdit}
                className="inline-flex size-6 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              >
                <Pencil size={12} />
              </button>
            )}
            <span className="hidden truncate text-xs text-muted-foreground lg:inline">
              {roleLineText}
            </span>
          </span>
        }
        actions={
          <div className="flex items-center gap-2.5">
            <span className="hidden font-mono text-[11px] text-muted-foreground sm:inline">{agentId}</span>
            <button
              type="button"
              className="inline-flex h-7 shrink-0 items-center gap-1.5 rounded-lg bg-brand px-2.5 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90"
              onClick={() => message()}
            >
              <MessageSquare size={13} strokeWidth={1.5} />
              发消息
            </button>
          </div>
        }
      />
      <PhoneBar
        navigation={
          <button type="button" aria-label="返回通讯录" className="inline-flex size-7 items-center justify-center" onClick={back}>
            <ChevronLeft size={18} />
          </button>
        }
        title={title}
        subtitle={roleLineText}
        actions={
          <button
            type="button"
            className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-2.5 text-xs font-medium text-on-brand shadow-xs"
            onClick={() => message()}
          >
            <MessageSquare size={13} strokeWidth={1.5} />
            发消息
          </button>
        }
      />
      <div className="shrink-0 border-b border-border bg-muted/20 px-4 py-3 md:px-6">
        <div className="mx-auto flex w-full max-w-[1440px] items-center justify-between gap-4">
          <AgentAvatarPicker
            agentId={agentId}
            name={title}
            avatarUrl={listed?.avatarUrl}
            size={48}
          />
        </div>
      </div>
      <div className="shrink-0 border-b border-border px-3 md:px-6">
        <div role="tablist" aria-label="智能体资料" className="mx-auto flex w-full max-w-[1440px] gap-1 overflow-x-auto">
          {tabs.map((item) => {
            const selected = tab === item.id
            return (
              <button
                key={item.id}
                type="button"
                role="tab"
                aria-selected={selected}
                className={`h-9 shrink-0 border-b-2 px-2.5 text-xs transition-colors ${
                  selected ? 'border-foreground font-medium text-foreground' : 'border-transparent font-normal text-muted-foreground hover:text-foreground'
                }`}
                onClick={() => setTab(item.id)}
              >
                {item.label}
              </button>
            )
          })}
        </div>
      </div>
      <div className="flex min-h-0 flex-1 flex-col">
        {tab !== 'json' && document.isLoading && (
          <p className="px-4 py-4 text-sm text-muted-foreground md:px-6">正在读取资料…</p>
        )}
        {tab !== 'json' && document.isError && (
          <p className="px-4 py-4 text-sm text-destructive md:px-6" role="alert">
            {document.error instanceof Error ? document.error.message : '这个人没有读到'}
          </p>
        )}
        {profile && tab === 'facts' && <FactsPanel facts={profile.facts} />}
        {tab === 'empower' && <EmpowerPanel agentId={agentId} listed={listed} />}
        {profile && tab === 'sessions' && (
          <SessionsPanel
            agentId={agentId}
            windows={profile.windows}
            records={profile.records}
            copied={copied}
            onMessage={message}
            onCopy={(id, text) => void copy(id, text)}
          />
        )}
        {tab === 'json' && (
          <div className="flex min-h-0 flex-1 flex-col px-4 py-3 md:px-6">
            <div className="mx-auto flex min-h-0 w-full max-w-[1440px] flex-1 flex-col">
              <div className="flex shrink-0 items-center justify-between gap-3 pb-2.5">
                <p className="text-xs text-muted-foreground">这一份是磁盘上的 agent.json。会话原文在「会话」里。</p>
                <button
                  type="button"
                  className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border-accent px-2.5 text-xs font-normal text-foreground transition-colors hover:bg-muted disabled:opacity-40"
                  disabled={!definition.data}
                  onClick={() => definition.data && void copy('agent', definition.data)}
                >
                  <Copy size={12} strokeWidth={1.5} />
                  {copied === 'agent' ? '已复制' : '复制'}
                </button>
              </div>
              <div className="min-h-0 flex-1 pb-2">
                {definition.isLoading && <p className="text-sm text-muted-foreground">正在读取 agent.json…</p>}
                {definition.isError && (
                  <p className="text-sm text-destructive" role="alert">
                    {definition.error instanceof Error ? definition.error.message : 'agent.json 没有读到'}
                  </p>
                )}
                {definition.data != null && <JsonBlock text={definition.data} fill />}
              </div>
            </div>
          </div>
        )}
        {profile && tab === 'memory' && (
          <div className="min-h-0 flex-1 overflow-y-auto px-4 py-4 md:px-6">
            <ul className="mx-auto grid w-full max-w-[1440px] gap-3 md:grid-cols-2 xl:grid-cols-3 2xl:grid-cols-4">
              {profile.memories.map((item, index) => (
                <li key={`${item.at}-${index}`} className="rounded-lg border border-border bg-card px-4 py-3">
                  <p className="text-sm break-all whitespace-pre-wrap">{item.summary}</p>
                  {item.at && <p className="mt-2 text-xs text-muted-foreground">{formatTime(item.at)}</p>}
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>
    </main>
  )
}

function FactsPanel({ facts }: { facts: Fact[] }) {
  const compact = facts.filter((fact) => !fact.wide && !fact.items)
  const wide = facts.filter((fact) => fact.wide || Boolean(fact.items))

  return (
    <div className="min-h-0 flex-1 overflow-y-auto px-4 py-4 md:px-6 md:py-5">
      <div className="mx-auto w-full max-w-[1440px] space-y-3">
        {compact.length > 0 && (
          <dl className="grid grid-cols-2 gap-x-4 gap-y-3 rounded-lg border border-border bg-card p-4 sm:grid-cols-3 lg:grid-cols-4">
            {compact.map((fact) => (
              <div key={fact.label} className="min-w-0">
                <dt className="text-[11px] text-muted-foreground">{fact.label}</dt>
                <dd className="mt-0.5 truncate text-sm font-normal text-foreground" title={fact.value}>
                  {fact.value}
                </dd>
              </div>
            ))}
          </dl>
        )}
        {wide.length > 0 && (
          <dl className="grid gap-3 md:grid-cols-2">
            {wide.map((fact) => (
              <div
                key={fact.label}
                className={`rounded-lg border border-border bg-card px-4 py-3 ${fact.wide ? 'md:col-span-2' : ''}`}
              >
                <dt className="text-xs text-muted-foreground">{fact.label}</dt>
                <dd className="mt-1 min-w-0 text-sm">
                  {fact.items ? (
                    <span className="flex flex-wrap gap-1.5">
                      {fact.items.map((item) => (
                        <span key={item} className="rounded-md bg-muted px-2 py-0.5 font-mono text-xs">
                          {item}
                        </span>
                      ))}
                    </span>
                  ) : (
                    <span className="break-all whitespace-pre-wrap">{fact.value}</span>
                  )}
                </dd>
              </div>
            ))}
          </dl>
        )}
      </div>
    </div>
  )
}

function SessionsPanel({
  agentId,
  windows,
  records,
  copied,
  onMessage,
  onCopy,
}: {
  agentId: string
  windows: SessionWindow[]
  records: SessionRecord[]
  copied: string
  onMessage: (windowId: string) => void
  onCopy: (id: string, text: string) => void
}) {
  const [sessionId, setSessionId] = useState('')
  const [phoneOpen, setPhoneOpen] = useState(false)
  const selected = windows.find((item) => item.id === sessionId) ?? windows[0] ?? null
  const phoneSelected = phoneOpen ? selected : null

  if (windows.length === 0) {
    return <p className="px-4 py-4 text-sm text-muted-foreground md:px-6">还没有会话。</p>
  }

  return (
    <div className="grid min-h-0 flex-1 md:grid-cols-[minmax(16rem,22rem)_minmax(0,1fr)]">
      <ul className={`${phoneSelected ? 'hidden' : 'block'} min-h-0 overflow-y-auto border-border md:block md:border-e`}>
        {windows.map((item) => {
          const active = item.id === selected?.id
          const label = windowLabel(agentId, item)
          return (
            <li key={item.id} className="border-b border-border last:border-b-0">
              <button
                type="button"
                aria-current={active ? 'true' : undefined}
                className={`flex w-full items-center gap-3 px-4 py-2.5 text-left transition-colors hover:bg-muted/50 ${active ? 'bg-muted/80' : ''}`}
                onClick={() => {
                  setSessionId(item.id)
                  setPhoneOpen(true)
                }}
              >
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-sm font-normal text-foreground">{label}</span>
                  <span className="mt-0.5 block truncate font-mono text-xs text-muted-foreground">{item.id}</span>
                </span>
                <span className="shrink-0 text-end">
                  <span className="block text-xs text-muted-foreground">{statusLabel(item.status, item.closedAt)}</span>
                  {item.createdAt && (
                    <span className="mt-0.5 block text-xs text-muted-foreground">{formatTime(item.createdAt)}</span>
                  )}
                </span>
              </button>
            </li>
          )
        })}
      </ul>
      <div className={`${phoneSelected ? 'flex' : 'hidden'} h-full min-h-0 min-w-0 flex-col md:flex`}>
        {selected && (
          <SessionDetail
            agentId={agentId}
            item={selected}
            records={records.filter((record) => record.windowId === selected.id)}
            copied={copied === selected.id}
            showBack={Boolean(phoneSelected)}
            onBack={() => setPhoneOpen(false)}
            onMessage={() => onMessage(selected.id)}
            onCopy={(text) => onCopy(selected.id, text)}
          />
        )}
      </div>
    </div>
  )
}

function SessionDetail({
  agentId,
  item,
  records,
  copied,
  showBack,
  onBack,
  onMessage,
  onCopy,
}: {
  agentId: string
  item: SessionWindow
  records: SessionRecord[]
  copied: boolean
  showBack: boolean
  onBack: () => void
  onMessage: () => void
  onCopy: (text: string) => void
}) {
  const [showJson, setShowJson] = useState(false)
  const journal = useQuery({
    queryKey: ['contact-journal', agentId, item.id],
    queryFn: () => loadJournal(agentId, item.id, { limit: 12 }),
  })
  const entries = journalLines(journal.data?.entries ?? [])
  const payload = {
    window: item.raw,
    journal: entries,
    records: records.map((record) => record.raw),
  }
  const label = windowLabel(agentId, item)
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex shrink-0 items-center gap-2 border-b border-border px-4 py-2 md:px-6">
        {showBack && (
          <button
            type="button"
            aria-label="返回会话"
            className="inline-flex size-8 items-center justify-center rounded-lg text-muted-foreground hover:bg-accent md:hidden"
            onClick={onBack}
          >
            <ChevronLeft size={18} />
          </button>
        )}
        <span className="min-w-0 flex-1">
          <span className="block truncate text-sm font-normal text-foreground">{label}</span>
          <span className="block truncate font-mono text-xs text-muted-foreground">{item.id}</span>
        </span>
        <button
          type="button"
          className="inline-flex h-7 shrink-0 items-center rounded-md border border-border-accent px-2.5 text-xs font-normal text-foreground transition-colors hover:bg-muted"
          onClick={onMessage}
        >
          打开这个会话
        </button>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-4 md:px-6">
        {item.lines.length > 0 && (
          <dl className="mb-4 grid gap-2 sm:grid-cols-2">
            {item.lines.map((line) => (
              <div key={line.label} className="min-w-0">
                <dt className="text-xs text-muted-foreground">{line.label}</dt>
                <dd className="mt-0.5 text-sm break-all whitespace-pre-wrap">{line.value}</dd>
              </div>
            ))}
          </dl>
        )}
        {journal.isLoading && <p className="text-sm text-muted-foreground">正在读取会话…</p>}
        {journal.isError && <p className="text-sm text-destructive">会话没有读到</p>}
        {journal.data && entries.length === 0 && records.length === 0 && (
          <p className="text-sm text-muted-foreground">这条会话还没有记录。</p>
        )}
        {entries.length > 0 && (
          <ol className="grid gap-3">
            {journal.data?.hasMore && <li className="text-xs text-muted-foreground">更早的消息没有全部列在这里</li>}
            {entries.map((entry) => {
              const line = oneLine(entry.text || entry.detail)
              return (
                <li key={entry.id || `${entry.at}-${entry.kind}`} className="text-sm">
                  <p className="text-xs text-muted-foreground">
                    {formatTime(entry.at)} · {entryLabel(entry)}
                  </p>
                  {line ? <p className="mt-0.5 break-all whitespace-pre-wrap">{line}</p> : null}
                </li>
              )
            })}
          </ol>
        )}
        {entries.length === 0 && records.length > 0 && <RecordList records={records} />}
        <div className="mt-4 flex flex-wrap gap-2">
          <button
            type="button"
            className="inline-flex h-8 items-center rounded-lg border border-border px-3 text-xs text-muted-foreground hover:bg-accent"
            onClick={() => setShowJson((value) => !value)}
          >
            {showJson ? '收起 JSON' : '查看 JSON'}
          </button>
          <button
            type="button"
            className="inline-flex h-8 items-center gap-1 rounded-lg border border-border px-3 text-xs text-muted-foreground hover:bg-accent"
            onClick={() => onCopy(pretty(payload))}
          >
            <Copy size={13} />
            {copied ? '已复制' : '复制 JSON'}
          </button>
        </div>
        {showJson && (
          <div className="mt-3 min-h-64">
            <JsonBlock text={pretty(clipValue(payload, 400))} fill />
          </div>
        )}
      </div>
    </div>
  )
}

function RecordList({ records }: { records: SessionRecord[] }) {
  if (records.length === 0) {
    return <p className="text-sm text-muted-foreground">这条会话还没有记录。</p>
  }
  const hidden = Math.max(0, records.length - 20)
  const shown = records.slice(-20)
  return (
    <ol className="grid gap-2">
      {hidden > 0 && <li className="text-xs text-muted-foreground">更早还有 {hidden} 条</li>}
      {shown.map((record) => (
        <li key={record.id || `${record.at}-${record.input}`} className="text-sm">
          <p className="text-xs text-muted-foreground">
            {formatTime(record.at)}
            {record.from ? ` · 来自 ${record.from}` : ' · 你'}
          </p>
          {record.input && <p className="mt-0.5 break-all whitespace-pre-wrap">{oneLine(record.input)}</p>}
          {record.output && (
            <p className="mt-0.5 break-all whitespace-pre-wrap text-muted-foreground">{oneLine(record.output)}</p>
          )}
          {record.tools.length > 0 && (
            <p className="mt-0.5 text-xs text-muted-foreground">工具 {record.tools.join('、')}</p>
          )}
        </li>
      ))}
    </ol>
  )
}

function JsonBlock({ text, fill = false }: { text: string; fill?: boolean }) {
  const highlighted = text.length <= JSON_HIGHLIGHT_LIMIT
  const lines = useMemo(() => (highlighted ? highlightCode(text, 'json') : null), [highlighted, text])
  if (text.length > JSON_RENDER_LIMIT) {
    return (
      <p className="rounded-xl border border-border bg-muted/40 px-3 py-3 text-sm text-muted-foreground">
        这份 JSON 大约 {Math.ceil(text.length / 1024)} KB，页面里不展开。可以复制。
      </p>
    )
  }
  return (
    <pre className={`overflow-auto rounded-xl border border-border bg-muted/40 p-3 font-mono text-[12px] leading-5 ${fill ? 'h-full min-h-64' : 'max-h-[28rem]'}`}>
      {lines
        ? lines.map((tokens, index) => (
            <div key={index} className="whitespace-pre">
              {tokens.length === 0
                ? ' '
                : tokens.map((token, tokenIndex) =>
                    token.style ? (
                      <span key={tokenIndex} style={{ color: COLOR[token.style] }}>
                        {token.text}
                      </span>
                    ) : (
                      <span key={tokenIndex}>{token.text}</span>
                    ),
                  )}
            </div>
          ))
        : text}
    </pre>
  )
}

type Fact = { label: string; value: string; wide?: boolean; items?: string[] }
type Line = { label: string; value: string }

type SessionWindow = {
  id: string
  title: string
  status: string
  createdAt: string
  closedAt: string
  lines: Line[]
  raw: Record<string, unknown>
}

type SessionRecord = {
  id: string
  windowId: string
  input: string
  output: string
  from: string
  at: string
  tools: string[]
  raw: Record<string, unknown>
}

type AgentProfile = {
  title: string
  roleLine: string
  status: string
  facts: Fact[]
  windows: SessionWindow[]
  records: SessionRecord[]
  memories: { summary: string; at: string }[]
  memoryCount: number
}

function parseDocument(
  value: unknown,
  agentId: string,
  deviceNameById?: Map<string, string>,
): AgentProfile | null {
  const outer = asRecord(value)
  if (!outer) return null
  const row = asRecord(outer.agent) ?? outer
  const id = text(row.id) || agentId
  const name = text(row.name)
  const nickname = text(row.nickname)
  const role = asRecord(row.role)
  const roleName = typeof row.role === 'string' ? row.role : text(role?.name)
  const roleDescription = text(role?.description) || text(row.description)
  const instructions = stringList(role?.instructions)
  const rawTitle = nickname || (name && name !== id ? name : roleName || name || id)
  const devId = text(row.device_id)
  const resolvedDeviceName =
    text(row.device_name) || (devId ? deviceNameById?.get(devId) ?? '' : '')
  const title = formatAgentDisplayName(
    rawTitle,
    resolvedDeviceName,
    id === 'intelligence-hub',
  )
  const status = text(row.status)
  const rawWindows = Array.isArray(row.windows)
    ? row.windows
    : Array.isArray(outer.sessions)
      ? outer.sessions
      : []
  const windows = rawWindows.flatMap((item) => {
    const window = asRecord(item)
    if (!window) return []
    const windowId = text(window.id)
    if (!windowId) return []
    return [asWindow(window, windowId)]
  })
  const session = asRecord(row.session)
  const records = (Array.isArray(session?.items) ? session.items : []).flatMap((item) => {
    const record = asRecord(item)
    if (!record) return []
    return [asSessionRecord(record)]
  })
  const memory = asRecord(row.memory)
  const memoryItems = Array.isArray(memory?.items) ? memory.items : []
  const memories = memoryItems.flatMap((item) => {
    const entry = asRecord(item)
    const summary = oneLine(text(entry?.summary), 180)
    if (!summary) return []
    return [{ summary, at: text(entry?.created_at) || text(entry?.updated_at) }]
  })
  const resolvedRoleLine =
    nickname && name && name !== nickname
      ? roleName || name
      : roleLine(roleName, rawTitle, status)
  return {
    title,
    roleLine: resolvedRoleLine,
    status,
    facts: factsOf(row, id, roleName, roleDescription, instructions, resolvedDeviceName),
    windows,
    records,
    memories: memories.slice(0, 8),
    memoryCount: memoryItems.length,
  }
}

function asWindow(window: Record<string, unknown>, id: string): SessionWindow {
  const goal = asRecord(window.goal)
  const tasks = Array.isArray(window.tasks) ? window.tasks.length : 0
  const lines: Line[] = []
  const place = text(window.place)
  const project = text(window.project)
  const goalText = text(goal?.text)
  const expected = text(goal?.expected)
  const parent = text(window.parent_window_id)
  const workClient = text(window.work_client)
  const acpAgent = text(window.acp_agent)
  const acpMode = text(window.acp_mode)
  const acpModel = text(window.acp_model)
  const created = text(window.created_at)
  const closed = text(window.closed_at)
  if (place) lines.push({ label: '位置', value: placeLabel(place) })
  if (project) lines.push({ label: '项目', value: project })
  if (goalText) lines.push({ label: '目标', value: goalText })
  if (expected) lines.push({ label: '预期', value: expected })
  if (tasks) lines.push({ label: '任务', value: `${tasks} 个` })
  if (parent) lines.push({ label: '上级', value: parent })
  if (workClient) lines.push({ label: '客户端', value: workClient })
  if (acpAgent) {
    const suffix = [acpMode, acpModel].filter(Boolean).join(' · ')
    lines.push({ label: '引擎', value: suffix ? `ACP · ${acpAgent} (${suffix})` : `ACP · ${acpAgent}` })
  }
  if (created) lines.push({ label: '创建', value: formatTime(created) })
  if (closed) lines.push({ label: '关闭', value: formatTime(closed) })
  return {
    id,
    title: text(window.title),
    status: text(window.status),
    createdAt: created,
    closedAt: closed,
    lines,
    raw: window,
  }
}

function asSessionRecord(record: Record<string, unknown>): SessionRecord {
  const tools = Array.isArray(record.tools)
    ? record.tools.flatMap((item) => {
        const tool = asRecord(item)
        const name = text(tool?.name)
        return name ? [name] : []
      })
    : []
  return {
    id: text(record.session_id),
    windowId: text(record.window_id),
    input: text(record.input),
    output: text(record.output),
    from: text(record.from),
    at: text(record.created_at),
    tools,
    raw: record,
  }
}

function factsOf(
  row: Record<string, unknown>,
  id: string,
  roleName: string,
  roleDescription: string,
  instructions: string[],
  resolvedDeviceName = '',
): Fact[] {
  const skills = stringList(row.skills ?? row.granted_skills)
  const mountedPlugins = stringList(row.plugins)
  const projects = stringList(row.owned_projects)
  const guides = stringList(row.guide_ids)
  const reminders = Array.isArray(row.reminders) ? row.reminders.length : 0
  const rawDeviceId = text(row.device_id)
  const deviceLabel = resolvedDeviceName
    ? rawDeviceId && resolvedDeviceName !== rawDeviceId
      ? `${resolvedDeviceName} (${rawDeviceId})`
      : resolvedDeviceName
    : rawDeviceId || '本机'
  const rows: Fact[] = [
    { label: '编号', value: id },
    { label: '昵称', value: text(row.nickname) },
    { label: '原名', value: text(row.name) },
    { label: '角色', value: roleName },
    { label: '模型', value: text(row.model) },
    { label: '思考', value: effortLabel(text(row.reasoning_effort)) },
    { label: '状态', value: statusLabel(text(row.status), '') },
    { label: '绑定设备', value: deviceLabel },
    { label: '分类', value: text(row.category) },
    { label: '更新', value: formatTime(text(row.updated_at)) },
    { label: '主控', value: row.coordinator_enabled === true ? '开着' : '' },
    { label: '提醒', value: reminders ? `${reminders} 条` : '' },
    { label: '工作区', value: cleanDisplayPath(text(row.workspace)), wide: true },
    { label: '说明', value: roleDescription, wide: true },
    { label: '职责', value: instructions.join('\n'), wide: true },
    { label: '项目', value: '', items: projects, wide: true },
    { label: '技能', value: '', items: skills, wide: true },
    { label: '插件', value: '', items: mountedPlugins, wide: true },
    { label: '指南', value: '', items: guides, wide: true },
  ]
  return rows.filter((item) => item.value || (item.items && item.items.length > 0))
}

function windowLabel(agentId: string, item: { id: string; title: string }) {
  if (item.title) return item.title
  if (item.id === `user:${agentId}`) return '主会话'
  return '会话'
}

function roleLine(roleName: string, title: string, status: string) {
  if (roleName && roleName !== title) return roleName
  return statusLabel(status, '')
}

function statusLabel(status: string, closedAt: string) {
  if (closedAt) return '已关闭'
  if (status === 'running') return '正在忙'
  if (status === 'failed') return '出错了'
  if (status === 'stopped') return '已停下'
  if (status === 'created') return '待命'
  return status
}

function placeLabel(place: string) {
  if (place === 'main') return '主会话'
  if (place === 'coordinator') return '主控'
  if (place === 'collab') return '协作'
  if (place === 'temporary') return '临时'
  return place
}

function compressionNote(text: string) {
  const raw = text.trim()
  if (!raw || /^已按 id 移除 \d+ 条记录。$/.test(raw)) return '已压缩较早的对话。'
  return raw
}

function journalLines(entries: JournalEntry[]): JournalEntry[] {
  const lines: JournalEntry[] = []
  for (const entry of entries) {
    if (entry.kind !== 'compression') {
      lines.push(entry)
      continue
    }
    const text = compressionNote(entry.text)
    const previous = lines[lines.length - 1]
    if (previous?.kind === 'compression' && previous.text === text) continue
    lines.push({ ...entry, text })
  }
  return lines
}

function entryLabel(entry: JournalEntry) {
  if (entry.kind === 'user') return '你'
  if (entry.kind === 'tool') return entry.ok === false ? '工具失败' : '工具'
  if (entry.kind === 'compression') return '压缩'
  return '回复'
}

function effortLabel(value: string) {
  if (!value) return ''
  if (value === 'max') return '最深'
  if (value === 'high') return '高'
  if (value === 'low') return '低'
  return value
}

function stringList(value: unknown) {
  if (!Array.isArray(value)) return []
  return value.filter((item): item is string => typeof item === 'string' && item.trim().length > 0)
}

function formatTime(value: string) {
  if (!value) return ''
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return value
  return date.toLocaleString('zh-CN', {
    month: 'numeric',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
    hour12: false,
  })
}

function oneLine(value: string, limit = 120) {
  const text = value.replace(/\s+/g, ' ').trim()
  if (text.length <= limit) return text
  return `${text.slice(0, limit)}…`
}

function pretty(value: unknown) {
  return JSON.stringify(value, null, 2)
}

function clipValue(value: unknown, limit: number): unknown {
  if (typeof value === 'string') return value.length > limit ? `${value.slice(0, limit)}…` : value
  if (Array.isArray(value)) return value.map((item) => clipValue(item, limit))
  if (value && typeof value === 'object') {
    const next: Record<string, unknown> = {}
    for (const [key, item] of Object.entries(value)) next[key] = clipValue(item, limit)
    return next
  }
  return value
}

function asRecord(value: unknown): Record<string, unknown> | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  return value as Record<string, unknown>
}

function text(value: unknown) {
  return typeof value === 'string' ? value.trim() : ''
}

async function writeClipboard(value: string) {
  try {
    await navigator.clipboard.writeText(value)
    return true
  } catch {
    return false
  }
}

function EmpowerAxisEditor({
  catalog,
  preset,
  persona,
  workflow,
  trigger,
  onPreset,
  onPersona,
  onWorkflow,
  onTrigger,
}: {
  catalog: EmpowermentCatalog
  preset: string
  persona: string
  workflow: string
  trigger: string
  onPreset: (id: string) => void
  onPersona: (id: string) => void
  onWorkflow: (id: string) => void
  onTrigger: (id: string) => void
}) {
  const [advancedOpen, setAdvancedOpen] = useState(false)

  return (
    <div className="space-y-3">
      <div>
        <div className="mb-1.5 text-xs font-medium text-foreground">角色模板</div>
        <div className="grid gap-2 sm:grid-cols-2">
          {catalog.presets.map((item) => {
            const active = preset === item.id
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => onPreset(item.id)}
                className={`rounded-lg border px-3 py-2 text-left transition-colors ${
                  active
                    ? 'border-foreground bg-muted/60 text-foreground'
                    : 'border-border bg-card text-foreground hover:bg-muted/40'
                }`}
              >
                <div className="text-xs font-medium">{item.label}</div>
                <p className="mt-0.5 text-[11px] leading-4 text-muted-foreground">{item.summary}</p>
              </button>
            )
          })}
        </div>
      </div>

      <div className="rounded-lg border border-border bg-card/50">
        <button
          type="button"
          onClick={() => setAdvancedOpen((open) => !open)}
          className="flex w-full items-center justify-between px-3 py-2 text-xs text-muted-foreground hover:text-foreground"
        >
          <span>自定义细节（沟通风格 / 工作方式 / 能力组合）</span>
          <ChevronDown
            size={14}
            className={`transition-transform ${advancedOpen ? 'rotate-180' : ''}`}
          />
        </button>

        {advancedOpen && (
          <div className="space-y-3 border-t border-border px-3 py-3">
            <div className="grid gap-3 sm:grid-cols-2">
              <label className="block space-y-1">
                <span className="text-xs font-medium text-foreground">沟通风格</span>
                <Select value={persona}
                onChange={(event) => onPersona(event.target.value)}
                className="h-8 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-border-accent">{catalog.axes.persona.map((item) => (
                  <option key={item.id} value={item.id}>
                    {item.label}
                  </option>
                ))}</Select>
              </label>

              <label className="block space-y-1">
                <span className="text-xs font-medium text-foreground">工作方式</span>
                <Select value={workflow}
                onChange={(event) => onWorkflow(event.target.value)}
                className="h-8 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-border-accent">{catalog.axes.workflow.map((item) => (
                  <option key={item.id} value={item.id}>
                    {item.label}
                  </option>
                ))}</Select>
              </label>
            </div>

            <label className="block space-y-1">
              <span className="text-xs font-medium text-foreground">唤醒方式</span>
              <Select value={trigger}
              onChange={(event) => onTrigger(event.target.value)}
              className="h-8 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-border-accent">{catalog.axes.trigger.map((item) => (
                <option key={item.id} value={item.id}>
                  {item.label}
                </option>
              ))}</Select>
            </label>
          </div>
        )}
      </div>
    </div>
  )
}

function CreateOwnerModal({
  onClose,
  onCreated,
}: {
  onClose: () => void
  onCreated: (agent: Agent) => void
}) {
  const queryClient = useQueryClient()
  const catalogQuery = useQuery({
    queryKey: ['empowerment-catalog'],
    queryFn: loadEmpowermentCatalog,
    staleTime: 300_000,
  })
  const projectsQuery = useQuery({
    queryKey: ['active-projects'],
    queryFn: listActiveProjects,
    staleTime: 60_000,
  })
  const [id, setId] = useState('')
  const [idTouched, setIdTouched] = useState(false)
  const [name, setName] = useState('')
  const [project, setProject] = useState('__auto__')
  const [deviceId, setDeviceId] = useState('')
  const [acpDevice, setAcpDevice] = useState('')
  const [workspace, setWorkspace] = useState('')
  const [engineKind, setEngineKind] = useState<AgentEngineKind>('api')
  const [selectedModel, setSelectedModel] = useState('')
  const [selectedAcpAgent, setSelectedAcpAgent] = useState('')
  const [description, setDescription] = useState('')
  const [preset, setPreset] = useState('engineering-lead')
  const [persona, setPersona] = useState('pragmatic-owner')
  const [workflow, setWorkflow] = useState('lead-engineering')
  const [plugins, setPlugins] = useState<string[]>([])
  const [trigger, setTrigger] = useState('event-only')
  const [error, setError] = useState('')

  function selectProject(nextProject: string) {
    setProject(nextProject)
    if (!nextProject || nextProject === '__auto__' || nextProject === '__none__') return
    const shortName = nextProject.replace(/^projects\//, '')
    if (!idTouched) setId(`${shortName}-lead`)
    if (!name.trim()) setName(`${shortName} 负责人`)
  }

  function applyPreset(presetId: string) {
    setPreset(presetId)
    if (presetId === 'companion-lead' && project === '__auto__') {
      setProject('__none__')
    } else if (presetId !== 'companion-lead' && project === '__none__') {
      setProject('__auto__')
    }
    const found = catalogQuery.data?.presets.find((item) => item.id === presetId)
    if (!found) return
    setPersona(found.persona)
    setWorkflow(found.workflow)
    setPlugins([...found.plugins])
    setTrigger(found.trigger)
  }

  function togglePlugin(pluginId: string) {
    setPlugins((prev) =>
      prev.includes(pluginId)
        ? prev.filter((item) => item !== pluginId)
        : [...prev, pluginId],
    )
  }

  const createMutation = useMutation({
    mutationFn: () => {
      const cleanId = id.trim()
      const owned =
        deviceId || project === '__none__'
          ? []
          : project === '__auto__'
            ? cleanId
              ? [`projects/${cleanId}`]
              : []
            : [project]
      const engineSubmission = buildAgentEngineSubmission({
        engineKind,
        selectedModel,
        selectedAcpAgent,
      })
      return createEmpoweredAgent({
        id: cleanId,
        name: name.trim(),
        description: description.trim() || `${name.trim()}，负责指定项目的规划、实现与验收。`,
        device_id: deviceId,
        acp_device: engineKind === 'acp' && acpDevice ? acpDevice : undefined,
        workspace: workspace.trim() || undefined,
        engine: engineSubmission.engine,
        model: engineSubmission.model,
        owned_projects: owned,
        empowerment: {
          preset,
          persona,
          workflow,
          plugins,
          trigger,
        },
      })
    },
    onSuccess: (created) => {
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      void queryClient.invalidateQueries({ queryKey: ['active-projects'] })
      onCreated(created)
    },
    onError: (err) => {
      setError(err instanceof Error ? err.message : '创建失败')
    },
  })

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-3 backdrop-blur-[2px]"
      onClick={onClose}
    >
      <div
        className="flex max-h-[86vh] w-full max-w-[600px] flex-col overflow-hidden rounded-xl border border-border bg-background shadow-2xl"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-border px-4 py-3">
          <h2 className="text-sm font-medium text-foreground">新建智能体</h2>
          <button
            type="button"
            aria-label="关闭"
            onClick={onClose}
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
          >
            <X size={15} />
          </button>
        </div>

        <div className="min-h-0 flex-1 space-y-3.5 overflow-y-auto px-4 py-4">
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="block space-y-1">
              <span className="text-xs font-medium text-foreground">负责项目（不选则按标识 ID 新建目录）</span>
              <Select value={project}
              onChange={(event) => selectProject(event.target.value)}
              className="h-8 w-full rounded-md border border-border bg-card px-2 text-xs text-foreground outline-none focus:border-border-accent"><option value="__auto__">
                {id.trim() ? `自动新建目录：projects/${id.trim()}` : '按标识 ID 自动新建目录'}
              </option>
              <option value="__none__">不绑定项目目录</option>
              {(projectsQuery.data ?? []).map((item) => (
                <option key={item.path} value={item.path}>
                  {item.name}
                </option>
              ))}</Select>
            </label>
            <label className="block space-y-1">
              <span className="text-xs font-medium text-foreground">名称 *</span>
              <input
                value={name}
                onChange={(event) => setName(event.target.value)}
                placeholder="如 Astmora 负责人"
                className="h-8 w-full rounded-md border border-border bg-card px-2.5 text-xs text-foreground outline-none focus:border-border-accent"
              />
            </label>
          </div>

          <div className="grid gap-3 sm:grid-cols-2">
            <label className="block space-y-1">
              <span className="text-xs font-medium text-foreground">目录 / 标识 ID *</span>
              <input
                value={id}
                onChange={(event) => {
                  setIdTouched(true)
                  setId(event.target.value)
                }}
                placeholder="如 my-project（自动建 projects/my-project）"
                className="h-8 w-full rounded-md border border-border bg-card px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent"
              />
            </label>
            <label className="block space-y-1">
              <span className="text-xs font-medium text-foreground">职责简述</span>
              <input
                value={description}
                onChange={(event) => setDescription(event.target.value)}
                placeholder="一句话说明管什么"
                className="h-8 w-full rounded-md border border-border bg-card px-2.5 text-xs text-foreground outline-none focus:border-border-accent"
              />
            </label>
          </div>

          <DeviceEngineSelector
            open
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
            selectClassName="h-8 w-full rounded-md border border-border bg-card px-2 text-xs text-foreground outline-none focus:border-border-accent"
          />

          <AgentPluginSelector selected={plugins} onToggle={togglePlugin} />

          {catalogQuery.isLoading && <p className="text-xs text-muted-foreground">正在加载模板…</p>}
          {catalogQuery.isError && (
            <p className="text-xs text-destructive">角色模板加载失败，请刷新页面重试</p>
          )}
          {catalogQuery.data && (
            <EmpowerAxisEditor
              catalog={catalogQuery.data}
              preset={preset}
              persona={persona}
              workflow={workflow}
              trigger={trigger}
              onPreset={applyPreset}
              onPersona={setPersona}
              onWorkflow={setWorkflow}
              onTrigger={setTrigger}
            />
          )}

          {error && <p className="text-xs text-destructive">{error}</p>}
        </div>

        <div className="flex items-center justify-end gap-2 border-t border-border px-4 py-3">
          <button
            type="button"
            onClick={onClose}
            className="inline-flex h-8 items-center rounded-md border border-border px-3 text-xs text-muted-foreground hover:text-foreground"
          >
            取消
          </button>
          <button
            type="button"
            disabled={!id.trim() || !name.trim() || createMutation.isPending}
            onClick={() => {
              setError('')
              createMutation.mutate()
            }}
            className="inline-flex h-8 items-center rounded-lg bg-brand px-3.5 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-40"
          >
            {createMutation.isPending ? '正在创建…' : '创建'}
          </button>
        </div>
      </div>
    </div>
  )
}

function EmpowerPanel({ agentId, listed }: { agentId: string; listed: Agent | null }) {
  const queryClient = useQueryClient()
  const catalogQuery = useQuery({
    queryKey: ['empowerment-catalog'],
    queryFn: loadEmpowermentCatalog,
    staleTime: 300_000,
  })
  const projectsQuery = useQuery({
    queryKey: ['active-projects'],
    queryFn: listActiveProjects,
    staleTime: 60_000,
  })
  const clientsQuery = useQuery({
    queryKey: ['clients'],
    queryFn: listClients,
    staleTime: 15_000,
  })
  const [nickname, setNickname] = useState('')
  const [project, setProject] = useState('')
  const [newProjectId, setNewProjectId] = useState('')
  const [deviceId, setDeviceId] = useState('')
  const [workspace, setWorkspace] = useState('')
  const peerDevices = useMemo(
    () =>
      dedupePeerClients(
        (clientsQuery.data ?? []).filter((item) => isRemotePeerClient(item)),
        [deviceId],
      ),
    [clientsQuery.data, deviceId],
  )
  const [preset, setPreset] = useState('')
  const [persona, setPersona] = useState('pragmatic-owner')
  const [workflow, setWorkflow] = useState('lead-engineering')
  const [plugins, setPlugins] = useState<string[]>([])
  const [trigger, setTrigger] = useState('event-only')
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')

  useEffect(() => {
    if (!listed) return
    setNickname(listed.nickname || '')
    setProject(listed.ownedProjects[0] ?? '')
    setNewProjectId('')
    setDeviceId(listed.deviceId || '')
    setWorkspace(listed.workspace || '')
    setPlugins(listed.plugins ?? [])
    if (listed.empowerment) {
      setPreset(listed.empowerment.preset || '')
      setPersona(listed.empowerment.persona || 'pragmatic-owner')
      setWorkflow(listed.empowerment.workflow || 'lead-engineering')
      setTrigger(listed.empowerment.trigger || 'event-only')
    }
  }, [listed])

  function applyPreset(presetId: string) {
    setPreset(presetId)
    const found = catalogQuery.data?.presets.find((item) => item.id === presetId)
    if (!found) return
    setPersona(found.persona)
    setWorkflow(found.workflow)
    setPlugins([...found.plugins])
    setTrigger(found.trigger)
  }

  function togglePlugin(pluginId: string) {
    setPlugins((prev) =>
      prev.includes(pluginId)
        ? prev.filter((item) => item !== pluginId)
        : [...prev, pluginId],
    )
  }

  const saveMutation = useMutation({
    mutationFn: () => {
      const targetProject =
        project === '__new__'
          ? newProjectId.trim()
            ? `projects/${newProjectId.trim().replace(/^projects\//, '')}`
            : ''
          : project
      return saveAgentEmpowerment(agentId, {
        nickname: nickname.trim(),
        owned_projects: targetProject ? [targetProject] : [],
        device_id: agentId === 'intelligence-hub' ? '' : deviceId,
        workspace: workspace.trim(),
        preset,
        persona,
        workflow,
        plugins,
        trigger,
      })
    },
    onSuccess: () => {
      setError('')
      setNotice('配置已保存，记忆保持不变。')
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      void queryClient.invalidateQueries({ queryKey: ['active-projects'] })
      void queryClient.invalidateQueries({ queryKey: ['agent-document', agentId] })
      void queryClient.invalidateQueries({ queryKey: ['agent-definition', agentId] })
    },
    onError: (err) => {
      setNotice('')
      setError(err instanceof Error ? err.message : '保存失败')
    },
  })

  return (
    <div className="min-h-0 flex-1 overflow-y-auto px-4 py-4 md:px-6 md:py-5">
      <div className="mx-auto w-full max-w-[1440px]">
        <div className="space-y-4 rounded-xl border border-border bg-card p-5">
          <div className="space-y-1">
            <label className="block space-y-1">
              <span className="text-xs font-medium text-foreground">
                全局昵称 <span className="font-normal text-muted-foreground">（可选，留空恢复原名）</span>
              </span>
              <div className="flex items-center gap-1.5">
                <input
                  value={nickname}
                  maxLength={32}
                  onChange={(event) => setNickname(event.target.value)}
                  placeholder={`留空则显示原名「${listed?.name || agentId}」`}
                  className="h-8 min-w-0 flex-1 rounded-md border border-border bg-background px-2.5 text-xs text-foreground outline-none focus:border-border-accent"
                />
                {nickname.trim() && (
                  <button
                    type="button"
                    onClick={() => setNickname('')}
                    title="清空昵称以恢复原名"
                    className="inline-flex h-8 shrink-0 items-center gap-1 rounded-md border border-border px-2 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  >
                    <X size={12} />
                    <span>恢复原名</span>
                  </button>
                )}
              </div>
            </label>
          </div>

          <div className="flex flex-wrap items-end gap-2">
            {agentId !== 'intelligence-hub' &&
              (peerDevices.length > 0 || Boolean(deviceId)) && (
                <label className="block space-y-1">
                  <span className="text-xs font-medium text-foreground">绑定设备</span>
                  <Select value={deviceId}
                  onChange={(event) => {
                    setDeviceId(event.target.value)
                  }}
                  className="h-8 w-60 rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-border-accent"><option value="">本机</option>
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
                  {deviceId && !peerDevices.some((p) => p.id === deviceId) && (
                    <option value={deviceId}>{deviceId}（离线）</option>
                  )}</Select>
                </label>
              )}
            <label className="block space-y-1">
              <span className="text-xs font-medium text-foreground">负责项目</span>
              <Select value={project}
              onChange={(event) => setProject(event.target.value)}
              className="h-8 w-56 rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-border-accent"><option value="">不绑定具体项目</option>
              <option value="__new__">＋ 新建项目目录…</option>
              {(projectsQuery.data ?? []).map((item) => (
                <option key={item.path} value={item.path}>
                  {item.name}
                </option>
              ))}</Select>
            </label>
            {project === '__new__' && (
              <label className="block space-y-1">
                <span className="text-xs font-medium text-foreground">新目录 ID</span>
                <input
                  value={newProjectId}
                  onChange={(event) => setNewProjectId(event.target.value)}
                  placeholder="如 my-project"
                  className="h-8 w-48 rounded-md border border-border bg-background px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent"
                />
              </label>
            )}
          </div>

          <div className="space-y-1">
            <label className="block space-y-1">
              <span className="text-xs font-medium text-foreground">
                默认工作目录 <span className="font-normal text-muted-foreground">（可选，软默认）</span>
              </span>
              <div className="flex items-center gap-1.5">
                <input
                  value={workspace}
                  onChange={(event) => setWorkspace(event.target.value)}
                  placeholder={
                    deviceId
                      ? '如 D:/projects/demo（留空默认该设备根目录 / 全盘）'
                      : '如 /home/user/repo 或 projects/demo（留空默认工作区）'
                  }
                  className="h-8 min-w-0 flex-1 rounded-md border border-border bg-background px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent"
                />
                {workspace.trim() && (
                  <button
                    type="button"
                    onClick={() => setWorkspace('')}
                    title="清空默认工作目录"
                    className="inline-flex h-8 shrink-0 items-center gap-1 rounded-md border border-border px-2 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  >
                    <X size={12} />
                    <span>清空</span>
                  </button>
                )}
              </div>
            </label>
            <p className="text-[11px] text-muted-foreground">
              仅作为文件工具、终端与右侧文件树的默认起点，不限制跨目录访问；也可直接在聊天页右侧文件树右键任意文件夹一键绑定。
            </p>
          </div>

          <AgentPluginSelector
            selected={plugins}
            onToggle={togglePlugin}
          />

          {catalogQuery.isLoading && <p className="text-xs text-muted-foreground">正在加载模板…</p>}
          {catalogQuery.isError && (
            <p className="text-xs text-destructive">角色模板加载失败，请刷新页面重试</p>
          )}
          {catalogQuery.data && (
            <EmpowerAxisEditor
              catalog={catalogQuery.data}
              preset={preset}
              persona={persona}
              workflow={workflow}
              trigger={trigger}
              onPreset={applyPreset}
              onPersona={setPersona}
              onWorkflow={setWorkflow}
              onTrigger={setTrigger}
            />
          )}

          {notice && <p className="text-xs text-foreground">{notice}</p>}
          {error && <p className="text-xs text-destructive">{error}</p>}

          <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
            <Link
              to="/plugins"
              className="text-xs text-muted-foreground underline-offset-4 transition-colors hover:text-foreground hover:underline"
            >
              前往能力中心配置技能与扩展 →
            </Link>
            <button
              type="button"
              disabled={saveMutation.isPending || !catalogQuery.data}
              onClick={() => saveMutation.mutate()}
              className="inline-flex h-8 items-center rounded-lg bg-brand px-3.5 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-40"
            >
              {saveMutation.isPending ? '正在保存…' : '保存配置'}
            </button>
          </div>
        </div>
      </div>
    </div>
  )
}
