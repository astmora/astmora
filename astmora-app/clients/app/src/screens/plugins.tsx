import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, useNavigate, useSearch } from '@tanstack/react-router'
import {
  ArrowRight,
  Blocks,
  Check,
  Download,
  KeyRound,
  Layers,
  Pencil,
  Plus,
  Puzzle,
  RefreshCw,
  Search,
  Server,
  Sparkles,
  Store,
  Trash2,
  UserRound,
  X,
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

import { listCapabilityCatalog, type CapabilityPackDetail } from '@/api'
import { PhoneBar } from '@/components/phone-bar'
import {
  createSopPack,
  deleteSopPack,
  fetchPluginMarket,
  fetchPlugins,
  installMarketSop,
  registerExternalPlugin,
  syncPluginMarket,
  updateSopPack,
  upsertSkillPlugin,
  type MarketSopEntry,
  type PluginOrigin,
} from '@/components/plugins/api'
import { PluginDetailPane } from '@/components/plugins/plugin-detail-pane'
import { PluginMarketPane, type MarketSubTab } from '@/components/plugins/plugin-market-pane'
import {
  DomainIconBadge,
  pluginOriginLabel,
  statusDotClass,
} from '@/components/plugins/plugin-visuals'
import { BlueprintsPane } from '@/components/skills/blueprints-pane'
import { McpPane } from '@/components/skills/mcp-pane'
import { PackChecklist } from '@/components/skills/pack-checklist'
import { PackInspector } from '@/components/skills/pack-inspector'
import { HUB_ID, messageOf } from '@/components/skills/utils'
import { Separator } from '@/components/ui/separator'
import { SidebarTrigger, useSidebar } from '@/components/ui/sidebar'
import { Face } from '@/face'
import { CANONICAL_CATEGORIES, categoryLabel, normalizeCategorySlug } from '@/lib/categories'

export type PluginTab = 'plugins' | 'sops' | 'market' | 'blueprints' | 'mcp'

const CURATED_SOP_ORDER = [
  'coding',
  'research',
  'writing',
  'office-documents',
  'media-production',
  'ops-triage',
]

const ACTIVE_NAV_CLASS =
  'bg-background text-foreground font-medium shadow-[0_1px_2px_rgba(0,0,0,0.05)] ring-1 ring-border/80 dark:bg-muted dark:ring-border'
const INACTIVE_NAV_CLASS =
  'text-muted-foreground hover:bg-background/60 hover:text-foreground dark:hover:bg-muted/50'

export function Plugins() {
  const { tab: searchTab, agent: searchAgent = '', name: searchName = '' } = useSearch({ from: '/plugins' })
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const { open: sidebarOpen } = useSidebar()

  const activeTab: PluginTab = searchTab ?? 'plugins'

  const setActiveTab = (nextTab: PluginTab) => {
    void navigate({
      to: '/plugins',
      search: {
        tab: nextTab,
        ...(searchAgent ? { agent: searchAgent } : {}),
        ...(nextTab === 'sops' && searchName ? { name: searchName } : {}),
      },
    })
  }

  // Plugins tab filters & selection
  const [originFilter, setOriginFilter] = useState<'all' | PluginOrigin>('all')
  const [categoryFilter, setCategoryFilter] = useState('all')
  const [pluginSearch, setPluginSearch] = useState('')
  const [selectedPluginId, setSelectedPluginId] = useState<string>('')
  const [mobilePluginDetailOpen, setMobilePluginDetailOpen] = useState(false)

  // SOPs tab agent filter & kernel pack visibility
  const [agentFilter, setAgentFilter] = useState('')
  const [showKernelPacks, setShowKernelPacks] = useState(false)

  // Market tab controls (driven from left sidebar + right header)
  const [marketSubTab, setMarketSubTab] = useState<MarketSubTab>('plugins')
  const [marketCategoryFilter, setMarketCategoryFilter] = useState('all')
  const [marketSearch, setMarketSearch] = useState('')
  const [addingMarketSource, setAddingMarketSource] = useState(false)
  const [quickInstallingSopId, setQuickInstallingSopId] = useState('')

  // Modals
  const [addingExternal, setAddingExternal] = useState(false)
  const [externalUrl, setExternalUrl] = useState('')
  const [addingSkill, setAddingSkill] = useState(false)
  const [skillId, setSkillId] = useState('')
  const [skillName, setSkillName] = useState('')
  const [skillCategory, setSkillCategory] = useState('engineering')
  const [skillDesc, setSkillDesc] = useState('')
  const [skillTools, setSkillTools] = useState('read, bash')
  const [skillBody, setSkillBody] = useState(
    '# 插件使用指导\n\n描述触发时机、操作步骤与质量要求。\n',
  )

  const [editingSop, setEditingSop] = useState<CapabilityPackDetail | null | 'create'>(null)
  const [sopId, setSopId] = useState('')
  const [sopName, setSopName] = useState('')
  const [sopCategory, setSopCategory] = useState('engineering')
  const [sopDesc, setSopDesc] = useState('')
  const [sopMainPlugins, setSopMainPlugins] = useState<string[]>([])
  const [sopForkPlugins, setSopForkPlugins] = useState<string[]>([])
  const [sopMd, setSopMd] = useState('# SOP 工作指导\n\n描述任务拆解顺序、组合插件职责与验收标准。\n')
  const [sopQualityMd, setSopQualityMd] = useState('')
  const [sopPluginPickFilter, setSopPluginPickFilter] = useState('')

  const [modalError, setModalError] = useState('')
  const [notice, setNotice] = useState('')
  const [confirmDeleteSop, setConfirmDeleteSop] = useState(false)

  const pluginsQuery = useQuery({
    queryKey: ['plugins'],
    queryFn: fetchPlugins,
    staleTime: 10_000,
    retry: false,
  })

  const catalogQuery = useQuery({
    queryKey: ['capability-catalog'],
    queryFn: listCapabilityCatalog,
    staleTime: 10_000,
  })

  // Always prefetch market index so sidebar counts & quick-start recommendations work immediately.
  const marketQuery = useQuery({
    queryKey: ['plugin-market'],
    queryFn: fetchPluginMarket,
    staleTime: 15_000,
    retry: false,
  })

  const plugins = pluginsQuery.data?.plugins ?? []
  const summary = pluginsQuery.data?.summary ?? {
    total: 0,
    enabled: 0,
    online: 0,
    attention_total: 0,
  }

  const agents = catalogQuery.data?.agents ?? []
  const packs = catalogQuery.data?.packs ?? []
  const businessPacks = useMemo(() => packs.filter((p) => !p.reserved), [packs])
  const reservedPacks = useMemo(() => packs.filter((p) => p.reserved), [packs])
  const blueprints = catalogQuery.data?.blueprints ?? []
  const mcpServers = catalogQuery.data?.mcpServers ?? []

  const selectedAgent = useMemo(() => {
    if (searchAgent) {
      return agents.find((a) => a.id === searchAgent) ?? agents[0]
    }
    return agents.find((a) => a.id === HUB_ID) ?? agents[0]
  }, [agents, searchAgent])

  useEffect(() => {
    setConfirmDeleteSop(false)
  }, [searchName])

  const filteredPlugins = useMemo(() => {
    const needle = pluginSearch.trim().toLowerCase()
    return plugins.filter((rec) => {
      if (originFilter !== 'all' && rec.manifest.origin !== originFilter) return false
      if (
        categoryFilter !== 'all' &&
        normalizeCategorySlug(rec.manifest.category) !== categoryFilter
      ) {
        return false
      }
      if (!needle) return true
      return (
        rec.manifest.id.toLowerCase().includes(needle) ||
        rec.manifest.name.toLowerCase().includes(needle) ||
        rec.manifest.description.toLowerCase().includes(needle) ||
        (rec.manifest.sops ?? []).some((s) => s.toLowerCase().includes(needle))
      )
    })
  }, [plugins, originFilter, categoryFilter, pluginSearch])

  const activePlugin = useMemo(() => {
    if (filteredPlugins.length === 0) return null
    return (
      filteredPlugins.find((p) => p.manifest.id === selectedPluginId) ?? filteredPlugins[0]
    )
  }, [filteredPlugins, selectedPluginId])

  useEffect(() => {
    if (activePlugin && activePlugin.manifest.id !== selectedPluginId) {
      setSelectedPluginId(activePlugin.manifest.id)
    } else if (!activePlugin && selectedPluginId) {
      setSelectedPluginId('')
      setMobilePluginDetailOpen(false)
    }
  }, [activePlugin, selectedPluginId])

  const curatedSops = useMemo(() => {
    const all = marketQuery.data?.sops ?? []
    const byId = new Map(all.map((s) => [s.id, s]))
    const picked: MarketSopEntry[] = []
    for (const id of CURATED_SOP_ORDER) {
      const found = byId.get(id)
      if (found) picked.push(found)
    }
    for (const s of all) {
      if (picked.length >= 6) break
      if (!picked.some((p) => p.id === s.id)) picked.push(s)
    }
    return picked
  }, [marketQuery.data?.sops])

  const quickInstallSopMutation = useMutation({
    mutationFn: (sop: MarketSopEntry) => {
      setQuickInstallingSopId(sop.id)
      return installMarketSop({ source_id: sop.source_id, id: sop.id })
    },
    onSuccess: async (res, sop) => {
      setQuickInstallingSopId('')
      const depNote =
        res.installed_plugins.length > 0
          ? `，已自动装配 ${res.installed_plugins.length} 个插件`
          : ''
      setNotice(`已安装「${sop.name}」${depNote}`)
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ['plugins'] }),
        queryClient.invalidateQueries({ queryKey: ['plugin-market'] }),
        queryClient.invalidateQueries({ queryKey: ['capability-catalog'] }),
        queryClient.invalidateQueries({ queryKey: ['agents'] }),
      ])
    },
    onError: (err: Error) => {
      setQuickInstallingSopId('')
      setNotice(err.message)
    },
  })

  const registerExternalMutation = useMutation({
    mutationFn: (url: string) => registerExternalPlugin(url),
    onSuccess: async (res) => {
      setModalError('')
      setExternalUrl('')
      setAddingExternal(false)
      setSelectedPluginId(res.plugin.manifest.id)
      setNotice(`已接入外部服务插件「${res.plugin.manifest.name}」（默认关闭，配置后启用即可）`)
      await queryClient.invalidateQueries({ queryKey: ['plugins'] })
    },
    onError: (err: Error) => {
      setModalError(err.message)
    },
  })

  const createSkillMutation = useMutation({
    mutationFn: () =>
      upsertSkillPlugin({
        id: skillId.trim(),
        name: skillName.trim() || undefined,
        category: skillCategory,
        description: skillDesc.trim(),
        tools: skillTools
          .split(',')
          .map((s) => s.trim())
          .filter(Boolean),
        body: skillBody,
      }),
    onSuccess: async (res) => {
      setModalError('')
      setAddingSkill(false)
      setSkillId('')
      setSkillName('')
      setSkillDesc('')
      setSelectedPluginId(res.plugin.manifest.id)
      setNotice(`已创建 Skill 插件「${res.plugin.manifest.name}」(${res.plugin.manifest.id})`)
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ['plugins'] }),
        queryClient.invalidateQueries({ queryKey: ['capability-catalog'] }),
      ])
    },
    onError: (err: Error) => {
      setModalError(err.message)
    },
  })

  const saveSopMutation = useMutation({
    mutationFn: () => {
      const payload = {
        id: sopId.trim(),
        name: sopName.trim() || undefined,
        category: sopCategory,
        description: sopDesc.trim(),
        main_plugins: sopMainPlugins,
        fork_plugins: sopForkPlugins,
        sop_md: sopMd,
        quality_bar_md: sopQualityMd || undefined,
      }
      if (editingSop && editingSop !== 'create') {
        return updateSopPack(editingSop.id, payload)
      }
      return createSopPack(payload)
    },
    onSuccess: async () => {
      const savedId = sopId.trim()
      setModalError('')
      setEditingSop(null)
      setNotice(`已保存 SOP 技能包「${savedId}」`)
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ['capability-catalog'] }),
        queryClient.invalidateQueries({ queryKey: ['capability-pack', savedId] }),
        queryClient.invalidateQueries({ queryKey: ['plugins'] }),
      ])
      openPack(savedId)
    },
    onError: (err: Error) => {
      setModalError(err.message)
    },
  })

  const deleteSopMutation = useMutation({
    mutationFn: (id: string) => deleteSopPack(id),
    onSuccess: async () => {
      setConfirmDeleteSop(false)
      setNotice(`已删除 SOP 技能包「${searchName}」`)
      openPack('')
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ['capability-catalog'] }),
        queryClient.invalidateQueries({ queryKey: ['plugins'] }),
        queryClient.invalidateQueries({ queryKey: ['agents'] }),
      ])
    },
    onError: (err: Error) => {
      setConfirmDeleteSop(false)
      setNotice('')
      setModalError(err.message)
    },
  })

  const syncMarketMutation = useMutation({
    mutationFn: syncPluginMarket,
    onSuccess: (data) => {
      queryClient.setQueryData(['plugin-market'], data)
    },
  })

  function openAgent(id: string) {
    void navigate({
      to: '/plugins',
      search: { tab: 'sops', agent: id },
    })
  }

  function openPack(packId: string) {
    void navigate({
      to: '/plugins',
      search: {
        tab: 'sops',
        agent: selectedAgent?.id ?? searchAgent,
        ...(packId ? { name: packId } : {}),
      },
    })
  }

  function openCreateSopModal() {
    setModalError('')
    setSopId('')
    setSopName('')
    setSopCategory('engineering')
    setSopDesc('')
    setSopMainPlugins([])
    setSopForkPlugins([])
    setSopMd('# SOP 工作指导\n\n描述任务拆解顺序、组合插件职责与验收标准。\n')
    setSopQualityMd('')
    setSopPluginPickFilter('')
    setEditingSop('create')
  }

  function openEditSopModal(pack: CapabilityPackDetail) {
    setModalError('')
    setSopId(pack.id)
    setSopName(pack.name)
    setSopCategory(normalizeCategorySlug(pack.category))
    setSopDesc(pack.description)
    setSopMainPlugins(pack.mainSkills)
    setSopForkPlugins(pack.forkSkills)
    setSopMd(pack.promptMd)
    setSopQualityMd(pack.qualityBarMd)
    setSopPluginPickFilter('')
    setEditingSop(pack)
  }

  const activePackDetail = queryClient.getQueryData<CapabilityPackDetail>([
    'capability-pack',
    searchName,
  ])
  const activePackSummary = useMemo(
    () => packs.find((p) => p.id === searchName),
    [packs, searchName],
  )

  const filteredAgents = useMemo(() => {
    const q = agentFilter.trim().toLowerCase()
    if (!q) return agents
    return agents.filter(
      (a) =>
        a.id.toLowerCase().includes(q) ||
        a.name.toLowerCase().includes(q) ||
        a.category.toLowerCase().includes(q),
    )
  }, [agents, agentFilter])

  const existingAgentIds = useMemo(() => new Set(agents.map((a) => a.id)), [agents])

  const sopSelectablePlugins = useMemo(() => {
    const needle = sopPluginPickFilter.trim().toLowerCase()
    return plugins.filter((p) => {
      if (p.manifest.origin === 'external') return false
      if (!needle) return true
      return (
        p.manifest.id.toLowerCase().includes(needle) ||
        p.manifest.name.toLowerCase().includes(needle)
      )
    })
  }, [plugins, sopPluginPickFilter])

  const originItems: { key: 'all' | PluginOrigin; label: string; count: number }[] = [
    { key: 'all', label: '全部来源', count: plugins.length },
    {
      key: 'market',
      label: '市场安装',
      count: plugins.filter((p) => p.manifest.origin === 'market').length,
    },
    {
      key: 'custom',
      label: '自定义',
      count: plugins.filter((p) => p.manifest.origin === 'custom').length,
    },
    {
      key: 'builtin',
      label: '系统内置',
      count: plugins.filter((p) => p.manifest.origin === 'builtin').length,
    },
    {
      key: 'external',
      label: '外部服务',
      count: plugins.filter((p) => p.manifest.origin === 'external').length,
    },
  ]

  const officialSource = marketQuery.data?.sources?.[0]
  const nonAllOrigins = originItems.filter((i) => i.key !== 'all' && i.count > 0)
  const hasSidebarContextual = activeTab === 'sops'

  const mobileTabs: { key: PluginTab; label: string; icon: typeof Puzzle }[] = [
    { key: 'plugins', label: '已安装插件', icon: Puzzle },
    { key: 'sops', label: '技能包 (SOP)', icon: Layers },
    { key: 'market', label: '插件市场', icon: Store },
    { key: 'blueprints', label: '角色模板', icon: UserRound },
    { key: 'mcp', label: 'MCP 服务', icon: Server },
  ]

  const displayedSopPacks = showKernelPacks ? packs : businessPacks

  return (
    <main className="flex h-full min-h-0 flex-col bg-background pb-[calc(env(safe-area-inset-bottom)+4.5rem)] md:pb-0">
      <PhoneBar
        navigation={<SidebarTrigger />}
        title="插件与能力"
        subtitle={`已启用 ${summary.enabled}/${summary.total} · 市场 ${marketQuery.data?.plugins.length ?? 0} 插件`}
      />

      {/* Mobile Tab Strip (< md) */}
      <div className="flex shrink-0 items-center gap-1 overflow-x-auto border-b border-border bg-card/40 px-3 py-2 md:hidden">
        {mobileTabs.map((item) => {
          const Icon = item.icon
          const active = activeTab === item.key
          return (
            <button
              key={item.key}
              type="button"
              onClick={() => setActiveTab(item.key)}
              className={`inline-flex h-7 shrink-0 items-center gap-1 rounded-md px-2.5 text-xs ${
                active
                  ? 'bg-foreground text-background'
                  : 'border border-border bg-card text-muted-foreground'
              }`}
            >
              <Icon size={12} />
              <span>{item.label}</span>
            </button>
          )
        })}
      </div>

      {/* Desktop Left-Right Split Layout */}
      <div className="grid min-h-0 flex-1 md:grid-cols-[13.5rem_minmax(0,1fr)]">
        {/* LEFT SIDEBAR (md+) */}
        <aside className="hidden min-h-0 flex-col border-e border-border md:flex md:bg-panel">
          {/* Flush h-11 Header */}
          <div className="flex h-11 shrink-0 items-center gap-2 border-b border-border px-3">
            {!sidebarOpen && (
              <>
                <SidebarTrigger className="size-7 text-muted-foreground hover:text-foreground" />
                <Separator orientation="vertical" className="h-3.5" />
              </>
            )}
            <h2 className="text-sm font-medium text-foreground">插件与能力</h2>
          </div>

          {/* Flattened 2-Group Navigation */}
          <nav
            className={`shrink-0 space-y-3 px-2 py-2.5 ${
              hasSidebarContextual ? 'border-b border-border' : ''
            }`}
            aria-label="插件与能力视图"
          >
            <div className="space-y-0.5">
              <p className="px-2 pb-1 text-[11px] font-medium text-muted-foreground">我的能力</p>
              {(
                [
                  { key: 'plugins', label: '已安装插件', icon: Puzzle, count: plugins.length },
                  {
                    key: 'sops',
                    label: '技能包 (SOP)',
                    icon: Layers,
                    count: businessPacks.length,
                  },
                  {
                    key: 'blueprints',
                    label: '角色模板',
                    icon: UserRound,
                    count: blueprints.length,
                  },
                  { key: 'mcp', label: 'MCP 服务', icon: Server, count: mcpServers.length },
                ] as const
              ).map((item) => {
                const Icon = item.icon
                const active = activeTab === item.key
                return (
                  <button
                    key={item.key}
                    type="button"
                    aria-current={active ? 'page' : undefined}
                    onClick={() => setActiveTab(item.key)}
                    className={`flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition-all ${
                      active ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
                    }`}
                  >
                    <Icon size={13.5} className="shrink-0" />
                    <span className="min-w-0 flex-1 truncate">{item.label}</span>
                    <span className="shrink-0 text-[11px] tabular-nums opacity-70">
                      {item.count}
                    </span>
                  </button>
                )
              })}
            </div>

            <div className="space-y-0.5">
              <p className="px-2 pb-1 text-[11px] font-medium text-muted-foreground">插件市场</p>
              {(
                [
                  {
                    sub: 'plugins',
                    label: '原子插件',
                    icon: Blocks,
                    count: marketQuery.data?.plugins.length,
                  },
                  {
                    sub: 'sops',
                    label: 'SOP 技能包',
                    icon: Sparkles,
                    count: marketQuery.data?.sops.length,
                  },
                  {
                    sub: 'blueprints',
                    label: '角色模板',
                    icon: Store,
                    count: marketQuery.data?.blueprints.length,
                  },
                ] as const
              ).map((item) => {
                const Icon = item.icon
                const active = activeTab === 'market' && marketSubTab === item.sub
                return (
                  <button
                    key={item.sub}
                    type="button"
                    aria-current={active ? 'page' : undefined}
                    onClick={() => {
                      setMarketSubTab(item.sub)
                      setMarketCategoryFilter('all')
                      setActiveTab('market')
                    }}
                    className={`flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition-all ${
                      active ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
                    }`}
                  >
                    <Icon size={13.5} className="shrink-0" />
                    <span className="min-w-0 flex-1 truncate">{item.label}</span>
                    {item.count !== undefined && (
                      <span className="shrink-0 text-[11px] tabular-nums opacity-70">
                        {item.count}
                      </span>
                    )}
                  </button>
                )
              })}
            </div>
          </nav>

          {/* Contextual Agent Picker for SOPs */}
          <div className="min-h-0 flex-1 overflow-y-auto px-2 py-2.5">
            {activeTab === 'sops' && (
              <div className="space-y-2 px-0.5">
                <label className="flex h-7 items-center rounded-md border border-border bg-background px-2 focus-within:border-border-accent">
                  <Search size={12} className="me-1.5 shrink-0 text-muted-foreground" />
                  <input
                    aria-label="筛选智能体"
                    value={agentFilter}
                    onChange={(e) => setAgentFilter(e.target.value)}
                    placeholder="筛选智能体…"
                    className="w-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground outline-none"
                  />
                </label>

                <div className="space-y-0.5">
                  <p className="px-1.5 pb-1 text-[11px] font-medium text-muted-foreground">
                    按智能体配置 SOP ({filteredAgents.length})
                  </p>
                  <ul className="space-y-0.5">
                    {filteredAgents.map((a) => {
                      const active = selectedAgent?.id === a.id
                      return (
                        <li key={a.id}>
                          <button
                            type="button"
                            onClick={() => openAgent(a.id)}
                            className={`flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-xs transition-all ${
                              active ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
                            }`}
                          >
                            <Face
                              name={a.name || a.id}
                              seed={a.id}
                              className="size-5 shrink-0 text-[10px]"
                            />
                            <span className="min-w-0 flex-1 truncate">{a.name || a.id}</span>
                            <span className="shrink-0 tabular-nums text-[11px] opacity-70">
                              {a.grantedSkills.length}
                            </span>
                          </button>
                        </li>
                      )
                    })}
                  </ul>
                </div>
              </div>
            )}
          </div>

          {/* Left Footer: Source Status + Vault Link */}
          <div className="shrink-0 space-y-2 border-t border-border p-2.5">
            {officialSource && (
              <div className="flex items-center justify-between gap-1.5 px-1 text-[11px] text-muted-foreground">
                <span className="flex min-w-0 items-center gap-1.5">
                  <span
                    className={`size-1.5 shrink-0 rounded-full ${
                      officialSource.last_error ? 'bg-amber-500' : 'bg-status-online'
                    }`}
                  />
                  <span className="truncate">
                    {officialSource.name}
                    {marketQuery.data?.sources && marketQuery.data.sources.length > 1
                      ? ` (+${marketQuery.data.sources.length - 1})`
                      : ''}
                  </span>
                </span>
                <button
                  type="button"
                  title="同步市场索引"
                  disabled={syncMarketMutation.isPending}
                  onClick={() => syncMarketMutation.mutate()}
                  className="inline-flex size-5 shrink-0 items-center justify-center rounded hover:bg-muted hover:text-foreground"
                >
                  <RefreshCw
                    size={11}
                    className={syncMarketMutation.isPending ? 'animate-spin' : ''}
                  />
                </button>
              </div>
            )}
            <Link
              to="/credentials"
              className="inline-flex h-7 w-full items-center justify-center gap-1.5 rounded-lg border border-border bg-background px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground dark:bg-card"
            >
              <KeyRound size={12} />
              <span>凭证库 (Vault)</span>
            </Link>
          </div>
        </aside>

        {/* RIGHT WORKSPACE PANE */}
        <section className="flex min-h-0 min-w-0 flex-col overflow-hidden">
          {notice && (
            <div className="mx-4 mt-2.5 flex shrink-0 items-center justify-between rounded-lg border border-border-accent bg-muted/40 px-3.5 py-2 text-xs text-foreground">
              <span>{notice}</span>
              <button
                type="button"
                onClick={() => setNotice('')}
                className="text-muted-foreground hover:text-foreground"
              >
                <X size={13} />
              </button>
            </div>
          )}

          {/* TAB 1: Plugins Master-Detail / Quick-Start Landing */}
          {activeTab === 'plugins' && (
            <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
              {pluginsQuery.isError ? (
                <div className="p-6 text-sm text-destructive" role="alert">
                  {(pluginsQuery.error as Error).message}
                </div>
              ) : pluginsQuery.isLoading ? (
                <div className="p-6 text-sm text-muted-foreground">正在发现并加载插件…</div>
              ) : plugins.length === 0 ? (
                <>
                  {/* Desktop h-11 Header for Empty State */}
                  <div className="hidden h-11 shrink-0 items-center justify-between gap-3 border-b border-border px-5 md:flex">
                    <div className="flex min-w-0 items-center gap-2">
                      <h3 className="truncate text-sm font-medium text-foreground">已安装插件</h3>
                      <span className="text-xs tabular-nums text-muted-foreground">0 个</span>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                      <button
                        type="button"
                        onClick={() => {
                          setModalError('')
                          setAddingSkill(true)
                        }}
                        className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2.5 text-xs text-foreground transition-colors hover:bg-muted"
                      >
                        <Plus size={12} />
                        <span>新建 Skill 插件</span>
                      </button>
                      <button
                        type="button"
                        onClick={() => {
                          setModalError('')
                          setAddingExternal(true)
                        }}
                        className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-card px-2.5 text-xs text-foreground transition-colors hover:bg-muted"
                      >
                        <Plus size={12} />
                        <span>接入外部服务</span>
                      </button>
                      <button
                        type="button"
                        title="刷新列表"
                        disabled={pluginsQuery.isFetching}
                        onClick={() => void queryClient.invalidateQueries({ queryKey: ['plugins'] })}
                        className="inline-flex size-7 items-center justify-center rounded-md border border-border text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-50"
                      >
                        <RefreshCw size={12} className={pluginsQuery.isFetching ? 'animate-spin' : ''} />
                      </button>
                    </div>
                  </div>
                  {/* Rich Quick-Start Landing when 0 plugins installed */}
                  <div className="min-h-0 flex-1 overflow-y-auto px-5 py-6 md:px-7">
                    <div className="w-full max-w-5xl space-y-6">
                      <div className="flex flex-col gap-3 rounded-xl border border-border bg-card p-5 sm:flex-row sm:items-center sm:justify-between">
                        <div className="space-y-1">
                          <h4 className="text-sm font-semibold text-foreground">
                            内核保持极简 · 按需一键装配插件
                          </h4>
                          <p className="text-[12.5px] leading-5 text-muted-foreground">
                            所有业务技能与 SOP 已迁移至官方市场，安装时自动校验 SHA-256 哈希与安全规范。
                          </p>
                        </div>
                        <div className="flex shrink-0 items-center gap-2">
                          <button
                            type="button"
                            onClick={() => {
                              setMarketSubTab('plugins')
                              setActiveTab('market')
                            }}
                            className="inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3 text-xs font-medium text-background hover:opacity-90"
                          >
                            <Store size={13} />
                            <span>打开插件市场</span>
                          </button>
                        </div>
                      </div>

                      <section className="space-y-3">
                        <div className="flex items-center justify-between px-0.5">
                          <div>
                            <h4 className="text-xs font-semibold text-foreground">
                              精选推荐 · 按场景一键装配 SOP 技能包
                            </h4>
                            <p className="mt-0.5 text-[11.5px] text-muted-foreground">
                              每个 SOP 会自动补装其编排所需的全部原子插件
                            </p>
                          </div>
                          <button
                            type="button"
                            onClick={() => {
                              setMarketSubTab('plugins')
                              setActiveTab('market')
                            }}
                            className="inline-flex items-center gap-1 text-xs font-medium text-muted-foreground transition-colors hover:text-foreground"
                          >
                            <span>查看全部 {marketQuery.data?.plugins.length ?? 42} 个插件</span>
                            <ArrowRight size={12} />
                          </button>
                        </div>

                        <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
                          {curatedSops.map((sop) => {
                            const busy = quickInstallingSopId === sop.id
                            return (
                              <div
                                key={sop.id}
                                className="flex flex-col rounded-xl border border-border bg-card p-4 transition-colors hover:border-border-accent"
                              >
                                <div className="flex items-start gap-3">
                                  <DomainIconBadge category={sop.category} />
                                  <div className="min-w-0 flex-1">
                                    <h5 className="truncate text-[13.5px] font-semibold leading-5 text-foreground">
                                      {sop.name}
                                    </h5>
                                    <p className="mt-0.5 text-[11.5px] text-muted-foreground">
                                      {categoryLabel(sop.category)} · 组合{' '}
                                      {sop.requires_plugins.length} 个插件
                                    </p>
                                  </div>
                                </div>

                                <p className="mt-2.5 line-clamp-2 flex-1 text-[12.5px] leading-[1.6] text-muted-foreground">
                                  {sop.description}
                                </p>

                                <div className="mt-3.5 flex items-center justify-between gap-2 border-t border-border/50 pt-2.5">
                                  <div className="flex min-w-0 flex-wrap gap-1">
                                    {sop.requires_plugins.slice(0, 2).map((pid) => (
                                      <span
                                        key={pid}
                                        className="truncate rounded-md bg-muted/70 px-1.5 py-0.5 font-mono text-[10.5px] text-muted-foreground"
                                      >
                                        {pid}
                                      </span>
                                    ))}
                                    {sop.requires_plugins.length > 2 && (
                                      <span className="rounded-md bg-muted/60 px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                                        +{sop.requires_plugins.length - 2}
                                      </span>
                                    )}
                                  </div>
                                  {sop.installed ? (
                                    <span className="inline-flex shrink-0 items-center gap-1 rounded-md bg-emerald-500/12 px-2 py-1 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
                                      <Check size={11} />
                                      已安装
                                    </span>
                                  ) : (
                                    <button
                                      type="button"
                                      disabled={Boolean(quickInstallingSopId)}
                                      onClick={() => quickInstallSopMutation.mutate(sop)}
                                      className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border-accent bg-background px-2.5 text-xs font-medium text-foreground transition-colors hover:bg-foreground hover:text-background disabled:opacity-50 dark:bg-muted/40 dark:hover:bg-foreground"
                                    >
                                      <Download size={11.5} />
                                      <span>{busy ? '装配中…' : '一键安装'}</span>
                                    </button>
                                  )}
                                </div>
                              </div>
                            )
                          })}
                        </div>
                      </section>
                    </div>
                  </div>
                </>
              ) : (
                /* Clean 2-Pane Master-Detail (flush h-11 aligned with left sidebar!) */
                <div className="grid min-h-0 flex-1 lg:grid-cols-[21rem_minmax(0,1fr)]">
                  {/* Left Master Plugin List Column */}
                  <div
                    className={`${
                      mobilePluginDetailOpen ? 'hidden lg:flex' : 'flex'
                    } min-h-0 flex-col border-border bg-background lg:border-e`}
                  >
                    {/* Flush h-11 Header */}
                    <div className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-border px-3.5">
                      <div className="flex min-w-0 items-center gap-1.5">
                        <h3 className="truncate text-sm font-medium text-foreground">已安装插件</h3>
                        <span className="rounded bg-muted px-1.5 py-0.5 text-[11px] tabular-nums text-muted-foreground">
                          {filteredPlugins.length}
                        </span>
                      </div>
                      <div className="flex shrink-0 items-center gap-1">
                        <button
                          type="button"
                          title="新建自定义 Skill 插件"
                          onClick={() => {
                            setModalError('')
                            setAddingSkill(true)
                          }}
                          className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-[11.5px] text-foreground transition-colors hover:bg-muted"
                        >
                          <Plus size={11.5} />
                          <span>Skill</span>
                        </button>
                        <button
                          type="button"
                          title="接入外部服务插件"
                          onClick={() => {
                            setModalError('')
                            setAddingExternal(true)
                          }}
                          className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-card px-2 text-[11.5px] text-foreground transition-colors hover:bg-muted"
                        >
                          <Plus size={11.5} />
                          <span>服务</span>
                        </button>
                        <button
                          type="button"
                          title="刷新列表"
                          disabled={pluginsQuery.isFetching}
                          onClick={() => void queryClient.invalidateQueries({ queryKey: ['plugins'] })}
                          className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
                        >
                          <RefreshCw size={12} className={pluginsQuery.isFetching ? 'animate-spin' : ''} />
                        </button>
                      </div>
                    </div>

                    {/* Inline Search + Compact Domain / Origin Filter Controls */}
                    <div className="shrink-0 space-y-2 border-b border-border/70 bg-card/25 px-3 py-2.5">
                      <label className="flex h-7.5 w-full items-center rounded-md border border-border bg-background px-2.5 focus-within:border-border-accent">
                        <Search size={12.5} className="me-1.5 shrink-0 text-muted-foreground" />
                        <input
                          value={pluginSearch}
                          onChange={(e) => setPluginSearch(e.target.value)}
                          placeholder="搜索名称、ID 或 SOP…"
                          className="w-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground outline-none"
                        />
                        {pluginSearch && (
                          <button
                            type="button"
                            aria-label="清空搜索"
                            onClick={() => setPluginSearch('')}
                            className="ms-1 text-muted-foreground hover:text-foreground"
                          >
                            <X size={12} />
                          </button>
                        )}
                      </label>
                      <div className="flex items-center gap-1.5">
                        <select
                          aria-label="按能力领域筛选"
                          value={categoryFilter}
                          onChange={(e) => setCategoryFilter(e.target.value)}
                          className="h-7 min-w-0 flex-1 rounded-md border border-border bg-background px-2 text-[11.5px] text-foreground outline-none focus:border-border-accent"
                        >
                          <option value="all">全部领域 ({plugins.length})</option>
                          {CANONICAL_CATEGORIES.map((cat) => {
                            const count = plugins.filter(
                              (p) => normalizeCategorySlug(p.manifest.category) === cat.slug,
                            ).length
                            if (count === 0) return null
                            return (
                              <option key={cat.slug} value={cat.slug}>
                                {cat.label} ({count})
                              </option>
                            )
                          })}
                        </select>
                        {nonAllOrigins.length > 1 && (
                          <select
                            aria-label="按插件来源筛选"
                            value={originFilter}
                            onChange={(e) => setOriginFilter(e.target.value as 'all' | PluginOrigin)}
                            className="h-7 min-w-0 flex-1 rounded-md border border-border bg-background px-2 text-[11.5px] text-foreground outline-none focus:border-border-accent"
                          >
                            {originItems
                              .filter((item) => item.key === 'all' || item.count > 0)
                              .map((item) => (
                                <option key={item.key} value={item.key}>
                                  {item.label} ({item.count})
                                </option>
                              ))}
                          </select>
                        )}
                        {(categoryFilter !== 'all' || originFilter !== 'all' || pluginSearch) && (
                          <button
                            type="button"
                            onClick={() => {
                              setCategoryFilter('all')
                              setOriginFilter('all')
                              setPluginSearch('')
                            }}
                            className="inline-flex h-7 shrink-0 items-center rounded-md px-2 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                          >
                            重置
                          </button>
                        )}
                      </div>
                    </div>

                    {/* Scrollable Master Plugin Rows */}
                    {filteredPlugins.length === 0 ? (
                      <div className="flex flex-1 flex-col items-center justify-center gap-2.5 p-6 text-center">
                        <p className="text-xs font-medium text-foreground">没有匹配的插件</p>
                        <button
                          type="button"
                          onClick={() => {
                            setOriginFilter('all')
                            setCategoryFilter('all')
                            setPluginSearch('')
                          }}
                          className="inline-flex h-7 items-center rounded-md border border-border bg-card px-2.5 text-xs text-foreground hover:bg-muted"
                        >
                          清空筛选条件
                        </button>
                      </div>
                    ) : (
                      <div className="min-h-0 flex-1 overflow-y-auto p-2">
                        <ul className="space-y-0.5">
                          {filteredPlugins.map((rec) => {
                            const selected = activePlugin?.manifest.id === rec.manifest.id
                            return (
                              <li key={rec.manifest.id}>
                                <button
                                  type="button"
                                  aria-current={selected ? 'true' : undefined}
                                  onClick={() => {
                                    setSelectedPluginId(rec.manifest.id)
                                    setMobilePluginDetailOpen(true)
                                  }}
                                  className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-left transition-colors ${
                                    selected
                                      ? 'bg-muted text-foreground'
                                      : 'text-foreground/90 hover:bg-muted/45'
                                  }`}
                                >
                                  <DomainIconBadge
                                    category={rec.manifest.category}
                                    origin={rec.manifest.origin}
                                    size="sm"
                                  />
                                  <div className="min-w-0 flex-1">
                                    <div className="flex items-center gap-1.5">
                                      <span
                                        className={`size-1.5 shrink-0 rounded-full ${statusDotClass(rec.status.tone)}`}
                                      />
                                      <span className="truncate text-[12.5px] font-medium text-foreground">
                                        {rec.manifest.name}
                                      </span>
                                    </div>
                                    <div className="mt-0.5 flex items-center gap-1.5 truncate text-[11px] text-muted-foreground">
                                      <span className="truncate">
                                        {categoryLabel(rec.manifest.category)}
                                      </span>
                                      <span className="opacity-50">·</span>
                                      <span className="shrink-0">
                                        {pluginOriginLabel(rec.manifest.origin)}
                                      </span>
                                      {(rec.manifest.sops?.length ?? 0) > 0 && (
                                        <>
                                          <span className="opacity-50">·</span>
                                          <span className="shrink-0 tabular-nums">
                                            {rec.manifest.sops?.length} SOP
                                          </span>
                                        </>
                                      )}
                                    </div>
                                  </div>
                                </button>
                              </li>
                            )
                          })}
                        </ul>
                      </div>
                    )}
                  </div>

                  {/* Right Detail Inspector */}
                  <div
                    className={`${
                      mobilePluginDetailOpen ? 'flex' : 'hidden lg:flex'
                    } min-h-0 min-w-0 flex-col overflow-hidden`}
                  >
                    {activePlugin ? (
                      <PluginDetailPane
                        record={activePlugin}
                        onBack={() => setMobilePluginDetailOpen(false)}
                        onSelectSop={(sopIdTarget) => {
                          setActiveTab('sops')
                          openPack(sopIdTarget)
                        }}
                        onDeleted={() => {
                          setSelectedPluginId('')
                          setMobilePluginDetailOpen(false)
                        }}
                      />
                    ) : (
                      <div className="flex flex-1 flex-col items-center justify-center gap-2 p-6 text-center text-xs text-muted-foreground">
                        <Puzzle size={20} className="opacity-50" />
                        <span>从左侧选择一个插件查看详情与文档</span>
                      </div>
                    )}
                  </div>
                </div>
              )}
            </div>
          )}

          {/* TAB 2: SOP Packs */}
          {activeTab === 'sops' && (
            <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
              {/* Mobile Agent Bar (< md) */}
              <div className="flex items-center justify-between gap-2 border-b border-border px-3 py-2 md:hidden">
                <select
                  aria-label="选择智能体"
                  value={selectedAgent?.id ?? ''}
                  onChange={(e) => openAgent(e.target.value)}
                  className="h-8 min-w-0 flex-1 rounded-lg border border-border bg-card px-2 text-xs text-foreground outline-none"
                >
                  {agents.map((a) => (
                    <option key={a.id} value={a.id}>
                      {a.name || a.id} ({a.grantedSkills.length})
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  onClick={openCreateSopModal}
                  className="inline-flex h-8 shrink-0 items-center gap-1 rounded-lg bg-foreground px-2.5 text-xs text-background"
                >
                  <Plus size={12} />
                  <span>新建 SOP</span>
                </button>
              </div>

              {catalogQuery.isLoading ? (
                <div className="flex flex-1 items-center justify-center text-sm text-muted-foreground">
                  正在读取 SOP 技能包目录…
                </div>
              ) : catalogQuery.isError ? (
                <div className="flex flex-1 items-center justify-center text-sm text-destructive">
                  {messageOf(catalogQuery.error, '读取技能包目录失败')}
                </div>
              ) : businessPacks.length === 0 && !showKernelPacks && !searchName ? (
                <div className="flex flex-1 flex-col items-center justify-center gap-4 bg-muted/25 p-6 text-center dark:bg-background">
                  <div className="space-y-1.5">
                    <h3 className="text-sm font-semibold text-foreground">暂未安装业务技能包 (SOP)</h3>
                    <p className="max-w-md text-[12.5px] leading-5 text-muted-foreground">
                      SOP 是多个原子插件的工作编排与质量指导，可从官方市场一键安装（自动补装所需插件）或自定义创建。
                    </p>
                  </div>
                  <div className="flex flex-wrap items-center justify-center gap-2">
                    <button
                      type="button"
                      onClick={() => {
                        setMarketSubTab('sops')
                        setActiveTab('market')
                      }}
                      className="inline-flex h-8 items-center gap-1 rounded-lg bg-foreground px-3 text-xs font-medium text-background hover:opacity-90"
                    >
                      <Store size={12} />
                      <span>从市场安装 SOP</span>
                    </button>
                    <button
                      type="button"
                      onClick={openCreateSopModal}
                      className="inline-flex h-8 items-center gap-1 rounded-lg border border-border bg-background px-3 text-xs text-foreground hover:bg-muted dark:bg-card"
                    >
                      <Plus size={12} />
                      <span>新建自定义 SOP</span>
                    </button>
                  </div>
                  {reservedPacks.length > 0 && (
                    <button
                      type="button"
                      onClick={() => setShowKernelPacks(true)}
                      className="text-[11.5px] text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
                    >
                      查看 {reservedPacks.length} 个系统内核保留包（session-compact）
                    </button>
                  )}
                </div>
              ) : selectedAgent ? (
                <div className="flex min-h-0 flex-1 overflow-hidden">
                  <div
                    className={
                      searchName ? 'hidden min-h-0 flex-1 flex-col xl:flex' : 'flex min-h-0 flex-1 flex-col'
                    }
                  >
                    <div className="flex min-h-0 flex-1">
                      <PackChecklist
                        agent={selectedAgent}
                        packs={displayedSopPacks}
                        activePackId={searchName}
                        onOpen={openPack}
                        onCreateSop={openCreateSopModal}
                      />
                    </div>
                    {reservedPacks.length > 0 && (
                      <div className="flex shrink-0 items-center justify-between border-t border-border bg-muted/20 px-4 py-1.5 text-[11px] text-muted-foreground">
                        <span>
                          {showKernelPacks
                            ? `已显示 ${reservedPacks.length} 个系统内核保留机制包`
                            : `已默认隐藏 ${reservedPacks.length} 个系统内核保留机制包`}
                        </span>
                        <button
                          type="button"
                          onClick={() => setShowKernelPacks((prev) => !prev)}
                          className="font-medium text-foreground/80 underline-offset-4 hover:text-foreground hover:underline"
                        >
                          {showKernelPacks ? '隐藏内核保留包' : '显示内核保留包'}
                        </button>
                      </div>
                    )}
                  </div>
                  {searchName && (
                    <div className="flex min-h-0 flex-1 flex-col xl:max-w-xl xl:border-s xl:border-border">
                      <PackInspector
                        packId={searchName}
                        onBack={() => openPack('')}
                        headerActions={
                          activePackSummary && !activePackSummary.reserved ? (
                            <>
                              {activePackDetail && (
                                <button
                                  type="button"
                                  onClick={() => openEditSopModal(activePackDetail)}
                                  className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] text-foreground transition-colors hover:bg-muted"
                                >
                                  <Pencil size={10.5} />
                                  <span>编辑</span>
                                </button>
                              )}
                              {confirmDeleteSop ? (
                                <div className="inline-flex items-center gap-1">
                                  <button
                                    type="button"
                                    disabled={deleteSopMutation.isPending}
                                    onClick={() => deleteSopMutation.mutate(searchName)}
                                    className="inline-flex h-7 items-center rounded-md bg-destructive px-2 text-[11px] text-white"
                                  >
                                    确认删除
                                  </button>
                                  <button
                                    type="button"
                                    onClick={() => setConfirmDeleteSop(false)}
                                    className="inline-flex h-7 items-center rounded-md border border-border bg-background px-2 text-[11px] text-muted-foreground hover:bg-muted"
                                  >
                                    取消
                                  </button>
                                </div>
                              ) : (
                                <button
                                  type="button"
                                  title="删除此 SOP"
                                  onClick={() => setConfirmDeleteSop(true)}
                                  className="inline-flex size-7 items-center justify-center rounded-md border border-border bg-background text-muted-foreground transition-colors hover:border-destructive/50 hover:text-destructive"
                                >
                                  <Trash2 size={11.5} />
                                </button>
                              )}
                            </>
                          ) : undefined
                        }
                      />
                    </div>
                  )}
                </div>
              ) : (
                <div className="flex flex-1 items-center justify-center text-sm text-muted-foreground">
                  暂未发现可配置的智能体。
                </div>
              )}
            </div>
          )}

          {/* TAB 3: Plugin Marketplace */}
          {activeTab === 'market' && (
            <PluginMarketPane
              subTab={marketSubTab}
              onSubTabChange={(next) => {
                setMarketSubTab(next)
                setMarketCategoryFilter('all')
              }}
              categoryFilter={marketCategoryFilter}
              onCategoryFilterChange={setMarketCategoryFilter}
              search={marketSearch}
              onSearchChange={setMarketSearch}
              addingSource={addingMarketSource}
              onToggleAddingSource={setAddingMarketSource}
              onJumpToInstalled={(kind, id) => {
                if (kind === 'sops') {
                  setActiveTab('sops')
                  openPack(id)
                } else if (kind === 'blueprints') {
                  setActiveTab('blueprints')
                } else {
                  setPluginSearch(id)
                  setSelectedPluginId(id)
                  setActiveTab('plugins')
                }
              }}
            />
          )}

          {/* TAB 4: Role Blueprints */}
          {activeTab === 'blueprints' && (
            <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
              <div className="hidden h-11 shrink-0 items-center justify-between gap-3 border-b border-border px-5 md:flex">
                <h3 className="text-sm font-medium text-foreground">
                  角色模板 · {blueprints.length}
                </h3>
                <button
                  type="button"
                  title="刷新模板"
                  onClick={() => void queryClient.invalidateQueries({ queryKey: ['capability-catalog'] })}
                  className="inline-flex size-7 items-center justify-center rounded-md border border-border text-muted-foreground hover:bg-muted hover:text-foreground"
                >
                  <RefreshCw size={12} className={catalogQuery.isFetching ? 'animate-spin' : ''} />
                </button>
              </div>
              {blueprints.length === 0 ? (
                <div className="flex min-h-0 flex-1 flex-col items-center justify-center p-6 text-center">
                  <div className="flex max-w-md flex-col items-center gap-3 rounded-xl border border-dashed border-border bg-card/40 px-8 py-9">
                    <span className="inline-flex size-10 items-center justify-center rounded-xl border border-border bg-muted/50 text-muted-foreground">
                      <UserRound size={18} strokeWidth={1.6} />
                    </span>
                    <div className="space-y-1">
                      <p className="text-sm font-medium text-foreground">暂未安装本地角色模板</p>
                      <p className="text-xs leading-5 text-muted-foreground">
                        角色模板预置了专家定位、权限边界与所需 SOP 组合，安装后可一键创建对应专家。
                      </p>
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        setMarketSubTab('blueprints')
                        setActiveTab('market')
                      }}
                      className="mt-1 inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3.5 text-xs font-medium text-background transition-opacity hover:opacity-90"
                    >
                      <Store size={12.5} />
                      <span>浏览市场角色模板</span>
                    </button>
                  </div>
                </div>
              ) : (
                <BlueprintsPane
                  blueprints={blueprints}
                  packs={packs}
                  existingAgentIds={existingAgentIds}
                  onOpenPack={(packId) => {
                    setActiveTab('sops')
                    openPack(packId)
                  }}
                />
              )}
            </div>
          )}

          {/* TAB 5: MCP Servers */}
          {activeTab === 'mcp' && (
            <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
              <div className="hidden h-11 shrink-0 items-center justify-between gap-3 border-b border-border px-5 md:flex">
                <h3 className="text-sm font-medium text-foreground">
                  MCP 服务 · {mcpServers.length}
                </h3>
                <button
                  type="button"
                  title="刷新 MCP 列表"
                  onClick={() => void queryClient.invalidateQueries({ queryKey: ['capability-catalog'] })}
                  className="inline-flex size-7 items-center justify-center rounded-md border border-border text-muted-foreground hover:bg-muted hover:text-foreground"
                >
                  <RefreshCw size={12} className={catalogQuery.isFetching ? 'animate-spin' : ''} />
                </button>
              </div>
              <McpPane servers={mcpServers} />
            </div>
          )}
        </section>
      </div>

      {/* Modal: Register External Service Plugin */}
      {addingExternal && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-[2px]"
          onClick={() => setAddingExternal(false)}
        >
          <div
            className="w-full max-w-md space-y-4 rounded-xl border border-border bg-background p-5 shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between">
              <h2 className="text-sm font-medium text-foreground">接入外部插件服务</h2>
              <button
                type="button"
                aria-label="关闭"
                onClick={() => setAddingExternal(false)}
                className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted"
              >
                <X size={15} />
              </button>
            </div>
            <label className="block text-xs text-muted-foreground">
              服务基础地址
              <input
                autoFocus
                value={externalUrl}
                onChange={(e) => setExternalUrl(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && externalUrl.trim()) {
                    registerExternalMutation.mutate(externalUrl.trim())
                  }
                }}
                placeholder="例如 http://127.0.0.1:18090"
                spellCheck={false}
                className="mt-1.5 h-9 w-full rounded-lg border border-border-accent bg-card px-3 text-xs text-foreground outline-none"
              />
            </label>
            <p className="text-[11px] leading-4 text-muted-foreground">
              将读取远端 <code className="font-mono">/.well-known/astmora-plugin.json</code>{' '}
              清单，并以安全关闭状态登记。
            </p>
            {modalError && <p className="text-xs text-destructive">{modalError}</p>}
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setAddingExternal(false)}
                className="h-8 rounded-lg border border-border px-3 text-xs text-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="button"
                disabled={registerExternalMutation.isPending || !externalUrl.trim()}
                onClick={() => registerExternalMutation.mutate(externalUrl.trim())}
                className="h-8 rounded-lg bg-foreground px-3.5 text-xs font-medium text-background disabled:opacity-50"
              >
                {registerExternalMutation.isPending ? '读取中…' : '读取并接入'}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Modal: Create Skill Plugin */}
      {addingSkill && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-[2px]"
          onClick={() => setAddingSkill(false)}
        >
          <form
            className="w-full max-w-xl space-y-3.5 rounded-xl border border-border bg-background p-5 shadow-2xl"
            onClick={(e) => e.stopPropagation()}
            onSubmit={(e) => {
              e.preventDefault()
              createSkillMutation.mutate()
            }}
          >
            <div className="flex items-center justify-between">
              <h2 className="flex items-center gap-1.5 text-sm font-medium text-foreground">
                <Blocks size={14} />
                新建自定义 Skill 插件
              </h2>
              <button
                type="button"
                onClick={() => setAddingSkill(false)}
                className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted"
              >
                <X size={15} />
              </button>
            </div>
            <div className="grid gap-2.5 sm:grid-cols-3">
              <label className="block text-xs text-muted-foreground">
                插件 ID *
                <input
                  required
                  value={skillId}
                  onChange={(e) => setSkillId(e.target.value)}
                  placeholder="sql-index-audit"
                  className="mt-1 h-8 w-full rounded-lg border border-border bg-card px-2.5 font-mono text-xs text-foreground outline-none"
                />
              </label>
              <label className="block text-xs text-muted-foreground">
                显示名称
                <input
                  value={skillName}
                  onChange={(e) => setSkillName(e.target.value)}
                  placeholder="SQL 索引审计"
                  className="mt-1 h-8 w-full rounded-lg border border-border bg-card px-2.5 text-xs text-foreground outline-none"
                />
              </label>
              <label className="block text-xs text-muted-foreground">
                所属领域
                <select
                  value={skillCategory}
                  onChange={(e) => setSkillCategory(e.target.value)}
                  className="mt-1 h-8 w-full rounded-lg border border-border bg-card px-2 text-xs text-foreground outline-none"
                >
                  {CANONICAL_CATEGORIES.map((c) => (
                    <option key={c.slug} value={c.slug}>
                      {c.label}
                    </option>
                  ))}
                </select>
              </label>
            </div>
            <div className="grid gap-2.5 sm:grid-cols-2">
              <label className="block text-xs text-muted-foreground">
                简介（决定何时自动触发） *
                <input
                  required
                  value={skillDesc}
                  onChange={(e) => setSkillDesc(e.target.value)}
                  placeholder="审查慢查询与缺失索引并给出迁移 SQL"
                  className="mt-1 h-8 w-full rounded-lg border border-border bg-card px-2.5 text-xs text-foreground outline-none"
                />
              </label>
              <label className="block text-xs text-muted-foreground">
                允许工具（逗号分隔）
                <input
                  value={skillTools}
                  onChange={(e) => setSkillTools(e.target.value)}
                  placeholder="read, bash"
                  className="mt-1 h-8 w-full rounded-lg border border-border bg-card px-2.5 font-mono text-xs text-foreground outline-none"
                />
              </label>
            </div>
            <label className="block text-xs text-muted-foreground">
              SKILL.md 指导正文
              <textarea
                rows={7}
                value={skillBody}
                onChange={(e) => setSkillBody(e.target.value)}
                className="mt-1 w-full rounded-lg border border-border bg-code-bg p-2.5 font-mono text-xs text-foreground outline-none"
              />
            </label>
            {modalError && <p className="text-xs text-destructive">{modalError}</p>}
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setAddingSkill(false)}
                className="h-8 rounded-lg border border-border px-3 text-xs text-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="submit"
                disabled={createSkillMutation.isPending || !skillId.trim()}
                className="h-8 rounded-lg bg-foreground px-3.5 text-xs font-medium text-background disabled:opacity-50"
              >
                {createSkillMutation.isPending ? '写入中…' : '创建插件'}
              </button>
            </div>
          </form>
        </div>
      )}

      {/* Modal: Create / Edit SOP Pack */}
      {editingSop && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-[2px]"
          onClick={() => setEditingSop(null)}
        >
          <form
            className="max-h-[90vh] w-full max-w-2xl space-y-3 overflow-y-auto rounded-xl border border-border bg-background p-5 shadow-2xl"
            onClick={(e) => e.stopPropagation()}
            onSubmit={(e) => {
              e.preventDefault()
              saveSopMutation.mutate()
            }}
          >
            <div className="flex items-center justify-between">
              <h2 className="flex items-center gap-1.5 text-sm font-medium text-foreground">
                <Sparkles size={14} />
                {editingSop === 'create'
                  ? '新建技能包（SOP 插件组合与工作指导）'
                  : `编辑 SOP：${editingSop.id}`}
              </h2>
              <button
                type="button"
                onClick={() => setEditingSop(null)}
                className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted"
              >
                <X size={15} />
              </button>
            </div>

            <div className="grid gap-2.5 sm:grid-cols-3">
              <label className="block text-xs text-muted-foreground">
                SOP ID *
                <input
                  required
                  disabled={editingSop !== 'create'}
                  value={sopId}
                  onChange={(e) => setSopId(e.target.value)}
                  placeholder="release-checklist"
                  className="mt-1 h-8 w-full rounded-lg border border-border bg-card px-2.5 font-mono text-xs text-foreground outline-none disabled:opacity-60"
                />
              </label>
              <label className="block text-xs text-muted-foreground">
                名称 *
                <input
                  required
                  value={sopName}
                  onChange={(e) => setSopName(e.target.value)}
                  placeholder="上线发布审计 SOP"
                  className="mt-1 h-8 w-full rounded-lg border border-border bg-card px-2.5 text-xs text-foreground outline-none"
                />
              </label>
              <label className="block text-xs text-muted-foreground">
                所属领域
                <select
                  value={sopCategory}
                  onChange={(e) => setSopCategory(e.target.value)}
                  className="mt-1 h-8 w-full rounded-lg border border-border bg-card px-2 text-xs text-foreground outline-none"
                >
                  {CANONICAL_CATEGORIES.map((c) => (
                    <option key={c.slug} value={c.slug}>
                      {c.label}
                    </option>
                  ))}
                </select>
              </label>
            </div>

            <label className="block text-xs text-muted-foreground">
              职责说明
              <input
                value={sopDesc}
                onChange={(e) => setSopDesc(e.target.value)}
                placeholder="组合代码审查与故障演练插件，规范上线前检查流程"
                className="mt-1 h-8 w-full rounded-lg border border-border bg-card px-2.5 text-xs text-foreground outline-none"
              />
            </label>

            <div className="space-y-1.5 rounded-xl border border-border bg-card p-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-xs font-medium text-foreground">
                  编排插件组合（常驻 {sopMainPlugins.length} · 按需 Fork {sopForkPlugins.length}）
                </span>
                <input
                  value={sopPluginPickFilter}
                  onChange={(e) => setSopPluginPickFilter(e.target.value)}
                  placeholder="筛选插件…"
                  className="h-7 w-40 rounded-md border border-border bg-background px-2 text-xs outline-none"
                />
              </div>
              <div className="grid max-h-40 gap-1.5 overflow-y-auto sm:grid-cols-2">
                {sopSelectablePlugins.map((p) => {
                  const pid = p.manifest.id
                  const isMain = sopMainPlugins.includes(pid)
                  const isFork = sopForkPlugins.includes(pid)
                  return (
                    <div
                      key={pid}
                      className="flex items-center justify-between gap-1 rounded-lg border border-border bg-background px-2 py-1 text-xs"
                    >
                      <span
                        className="min-w-0 truncate font-mono text-[11px]"
                        title={p.manifest.name}
                      >
                        {p.manifest.name}
                      </span>
                      <div className="flex shrink-0 items-center gap-1">
                        <button
                          type="button"
                          onClick={() => {
                            setSopForkPlugins((prev) => prev.filter((x) => x !== pid))
                            setSopMainPlugins((prev) =>
                              isMain ? prev.filter((x) => x !== pid) : [...prev, pid],
                            )
                          }}
                          className={`rounded px-1.5 py-0.5 text-[10px] ${
                            isMain
                              ? 'bg-foreground text-background'
                              : 'bg-muted text-muted-foreground'
                          }`}
                        >
                          常驻
                        </button>
                        <button
                          type="button"
                          onClick={() => {
                            setSopMainPlugins((prev) => prev.filter((x) => x !== pid))
                            setSopForkPlugins((prev) =>
                              isFork ? prev.filter((x) => x !== pid) : [...prev, pid],
                            )
                          }}
                          className={`rounded px-1.5 py-0.5 text-[10px] ${
                            isFork
                              ? 'bg-foreground text-background'
                              : 'bg-muted text-muted-foreground'
                          }`}
                        >
                          按需
                        </button>
                      </div>
                    </div>
                  )
                })}
              </div>
            </div>

            <label className="block text-xs text-muted-foreground">
              SOP 工作指导（SOP.md）
              <textarea
                rows={6}
                value={sopMd}
                onChange={(e) => setSopMd(e.target.value)}
                className="mt-1 w-full rounded-lg border border-border bg-code-bg p-2.5 font-mono text-xs text-foreground outline-none"
              />
            </label>

            <label className="block text-xs text-muted-foreground">
              质量验收门槛（QUALITY_BAR.md，可选）
              <textarea
                rows={3}
                value={sopQualityMd}
                onChange={(e) => setSopQualityMd(e.target.value)}
                className="mt-1 w-full rounded-lg border border-border bg-code-bg p-2.5 font-mono text-xs text-foreground outline-none"
              />
            </label>

            {modalError && <p className="text-xs text-destructive">{modalError}</p>}
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setEditingSop(null)}
                className="h-8 rounded-lg border border-border px-3 text-xs text-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="submit"
                disabled={saveSopMutation.isPending || !sopId.trim()}
                className="h-8 rounded-lg bg-foreground px-3.5 text-xs font-medium text-background disabled:opacity-50"
              >
                {saveSopMutation.isPending ? '保存中…' : '保存 SOP'}
              </button>
            </div>
          </form>
        </div>
      )}
    </main>
  )
}
