import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, useNavigate } from '@tanstack/react-router'
import { useTabRouteSearch } from '@/lib/tab-route-context'
import {
  AppWindow,
  Blocks,
  KeyRound,
  Plus,
  Puzzle,
  RefreshCw,
  Search,
  Server,
  Store,
  UserRound,
  X,
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

import { listCapabilityCatalog } from '@/api'
import { AppTileIcon } from '@/components/apps/app-icon'
import { PhoneBar } from '@/components/phone-bar'
import {
  fetchPluginMarket,
  fetchPlugins,
  MARKET_SYNC_LABEL,
  MARKET_SYNCING_LABEL,
  marketSyncFailureMessage,
  marketSyncSuccessMessage,
  registerExternalPlugin,
  syncPluginMarket,
  upsertSkillPlugin,
  type PluginOrigin,
} from '@/components/plugins/api'
import { NavPluginModal } from '@/components/plugins/nav-plugin-modal'
import { PluginDetailPane } from '@/components/plugins/plugin-detail-pane'
import { PluginMarketPane, type MarketSubTab } from '@/components/plugins/plugin-market-pane'
import {
  DomainIconBadge,
  pluginOriginLabel,
  statusDotClass,
} from '@/components/plugins/plugin-visuals'
import { BlueprintsPane } from '@/components/skills/blueprints-pane'
import { McpPane } from '@/components/skills/mcp-pane'
import { Separator } from '@/components/ui/separator'
import { SidebarTrigger, useSidebar } from '@/components/ui/sidebar'
import { CANONICAL_CATEGORIES, categoryLabel, normalizeCategorySlug } from '@/lib/categories'
import { inferPluginIconSpec, makeSidebarEntryKey } from '@/lib/sidebar-nav'

export type PluginTab = 'plugins' | 'market' | 'blueprints' | 'mcp'

const ACTIVE_NAV_CLASS =
  'bg-background text-foreground font-medium shadow-[0_1px_2px_rgba(0,0,0,0.05)] ring-1 ring-border/80 dark:bg-muted dark:ring-border'
const INACTIVE_NAV_CLASS =
  'text-muted-foreground hover:bg-background/60 hover:text-foreground dark:hover:bg-muted/50'

export function Plugins() {
  const {
    tab: searchTab,
    agent: searchAgent = '',
    plugin: searchPluginId = '',
    create: searchCreate,
  } = useTabRouteSearch('/plugins')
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
      },
    })
  }

  // Plugins tab filters & selection
  const [originFilter, setOriginFilter] = useState<'all' | PluginOrigin>('all')
  const [categoryFilter, setCategoryFilter] = useState('all')
  const [pluginSearch, setPluginSearch] = useState('')
  const [selectedPluginId, setSelectedPluginId] = useState<string>('')
  const [mobilePluginDetailOpen, setMobilePluginDetailOpen] = useState(false)

  // Market tab controls (driven from left sidebar + right header)
  const [marketSubTab, setMarketSubTab] = useState<MarketSubTab>('plugins')
  const [marketCategoryFilter, setMarketCategoryFilter] = useState('all')
  const [marketSearch, setMarketSearch] = useState('')
  const [addingMarketSource, setAddingMarketSource] = useState(false)

  // Modals
  const [addingNavPlugin, setAddingNavPlugin] = useState(false)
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

  const [modalError, setModalError] = useState('')
  const [notice, setNotice] = useState('')
  const [noticeKind, setNoticeKind] = useState<'info' | 'success' | 'error'>('info')
  const [noticeRetry, setNoticeRetry] = useState<(() => void) | null>(null)

  // Any non-sync notice resets the sync-specific error styling & retry affordance.
  const showNotice = (text: string) => {
    setNotice(text)
    setNoticeKind('info')
    setNoticeRetry(null)
  }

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
  const blueprints = catalogQuery.data?.blueprints ?? []
  const mcpServers = catalogQuery.data?.mcpServers ?? []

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
        rec.manifest.description.toLowerCase().includes(needle)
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
    if (searchPluginId) {
      setOriginFilter('all')
      setCategoryFilter('all')
      setPluginSearch('')
      setSelectedPluginId(searchPluginId)
      setMobilePluginDetailOpen(true)
    }
  }, [searchPluginId])

  useEffect(() => {
    if (!searchCreate) return
    setModalError('')
    if (searchCreate === 'nav') setAddingNavPlugin(true)
    else if (searchCreate === 'skill') setAddingSkill(true)
    else if (searchCreate === 'external') setAddingExternal(true)
    void navigate({
      to: '/plugins',
      search: {
        ...(searchTab ? { tab: searchTab } : {}),
        ...(searchAgent ? { agent: searchAgent } : {}),
        ...(searchPluginId ? { plugin: searchPluginId } : {}),
      },
      replace: true,
    })
  }, [navigate, searchAgent, searchCreate, searchPluginId, searchTab])

  useEffect(() => {
    if (activePlugin && activePlugin.manifest.id !== selectedPluginId) {
      setSelectedPluginId(activePlugin.manifest.id)
    } else if (!activePlugin && selectedPluginId) {
      setSelectedPluginId('')
      setMobilePluginDetailOpen(false)
    }
  }, [activePlugin, selectedPluginId])

  const registerExternalMutation = useMutation({
    mutationFn: (url: string) => registerExternalPlugin(url),
    onSuccess: async (res) => {
      setModalError('')
      setExternalUrl('')
      setAddingExternal(false)
      setSelectedPluginId(res.plugin.manifest.id)
      showNotice(`已接入外部服务插件「${res.plugin.manifest.name}」（默认关闭，配置后启用即可）`)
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
      showNotice(`已创建 Skill 插件「${res.plugin.manifest.name}」(${res.plugin.manifest.id})`)
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ['plugins'] }),
        queryClient.invalidateQueries({ queryKey: ['capability-catalog'] }),
      ])
    },
    onError: (err: Error) => {
      setModalError(err.message)
    },
  })

  const syncMarketMutation = useMutation({
    mutationFn: syncPluginMarket,
    onSuccess: (data) => {
      queryClient.setQueryData(['plugin-market'], data)
      const failure = marketSyncFailureMessage(data)
      if (failure) {
        setNoticeKind('error')
        setNotice(`同步失败：${failure}`)
        setNoticeRetry(() => () => syncMarketMutation.mutate())
        return
      }
      setNoticeKind('success')
      setNotice(marketSyncSuccessMessage(data))
      setNoticeRetry(null)
    },
    onError: (err: Error) => {
      setNoticeKind('error')
      setNotice(`同步失败：${err.message}`)
      setNoticeRetry(() => () => syncMarketMutation.mutate())
    },
  })

  const existingAgentIds = useMemo(() => new Set(agents.map((a) => a.id)), [agents])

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

  const mobileTabs: { key: PluginTab; label: string; icon: typeof Puzzle }[] = [
    { key: 'plugins', label: '已安装插件', icon: Puzzle },
    { key: 'market', label: '插件市场', icon: Store },
    { key: 'blueprints', label: '角色模板', icon: UserRound },
    { key: 'mcp', label: 'MCP 服务', icon: Server },
  ]

  return (
    <main className="flex h-full min-h-0 flex-col bg-background pb-[calc(env(safe-area-inset-bottom)+4.5rem)] md:pb-0">
      <PhoneBar
        navigation={<SidebarTrigger />}
        title="插件与能力"
        subtitle={`已启用 ${summary.enabled}/${summary.total} · 市场 ${marketQuery.data?.plugins?.length ?? 0} 插件`}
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
                  ? 'bg-brand font-medium text-on-brand shadow-xs'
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
            className="shrink-0 space-y-3 px-2 py-2.5"
            aria-label="插件与能力视图"
          >
            <div className="space-y-0.5">
              <p className="px-2 pb-1 text-[11px] font-medium text-muted-foreground">我的能力</p>
              {(
                [
                  { key: 'plugins', label: '已安装插件', icon: Puzzle, count: plugins.length },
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
                    count: marketQuery.data?.plugins?.length,
                  },
                  {
                    sub: 'blueprints',
                    label: '角色模板',
                    icon: Store,
                    count: marketQuery.data?.blueprints?.length,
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

          <div className="min-h-0 flex-1" />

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
                  title={MARKET_SYNC_LABEL}
                  disabled={syncMarketMutation.isPending}
                  onClick={() => syncMarketMutation.mutate()}
                  className="inline-flex h-6 shrink-0 items-center gap-1 rounded px-1.5 text-[11px] hover:bg-muted hover:text-foreground disabled:opacity-50"
                >
                  <RefreshCw
                    size={11}
                    className={syncMarketMutation.isPending ? 'animate-spin' : ''}
                  />
                  <span>
                    {syncMarketMutation.isPending ? MARKET_SYNCING_LABEL : MARKET_SYNC_LABEL}
                  </span>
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
            <div
              className={`mx-4 mt-2.5 flex shrink-0 items-center justify-between gap-2 rounded-lg border px-3.5 py-2 text-xs ${
                noticeKind === 'error'
                  ? 'border-destructive/40 bg-destructive/10 text-destructive'
                  : noticeKind === 'success'
                    ? 'border-emerald-500/40 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
                    : 'border-border-accent bg-muted/40 text-foreground'
              }`}
              role={noticeKind === 'error' ? 'alert' : 'status'}
            >
              <span className="min-w-0 flex-1">{notice}</span>
              <div className="flex shrink-0 items-center gap-2">
                {noticeRetry && (
                  <button
                    type="button"
                    disabled={syncMarketMutation.isPending}
                    onClick={() => noticeRetry()}
                    className="inline-flex h-6 items-center gap-1 rounded border border-current/30 px-2 text-[11px] font-medium hover:bg-black/5 disabled:opacity-50"
                  >
                    <RefreshCw
                      size={11}
                      className={syncMarketMutation.isPending ? 'animate-spin' : ''}
                    />
                    {syncMarketMutation.isPending ? MARKET_SYNCING_LABEL : '重试'}
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => {
                    setNotice('')
                    setNoticeRetry(null)
                  }}
                  className="text-muted-foreground hover:text-foreground"
                >
                  <X size={13} />
                </button>
              </div>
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
                          setAddingNavPlugin(true)
                        }}
                        className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-2.5 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90"
                      >
                        <AppWindow size={12} />
                        <span>新建导航插件</span>
                      </button>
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
                            所有业务插件已迁移至官方市场，安装时自动校验 SHA-256 哈希与安全规范。
                          </p>
                        </div>
                        <div className="flex shrink-0 items-center gap-2">
                          <button
                            type="button"
                            onClick={() => {
                              setMarketSubTab('plugins')
                              setActiveTab('market')
                            }}
                            className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90"
                          >
                            <Store size={13} />
                            <span>打开插件市场</span>
                          </button>
                        </div>
                      </div>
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
                          title="新建导航应用插件（配置外部链接挂载到左侧导航栏）"
                          onClick={() => {
                            setModalError('')
                            setAddingNavPlugin(true)
                          }}
                          className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-2 text-[11.5px] font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90"
                        >
                          <Plus size={11.5} />
                          <span>导航</span>
                        </button>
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
                          placeholder="搜索名称、ID 或描述…"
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
                            const navEntry = rec.status.nav_entry
                            const navIcon = navEntry ? inferPluginIconSpec(navEntry.icon) : null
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
                                  {navEntry && navIcon ? (
                                    <AppTileIcon
                                      size="sm"
                                      item={{
                                        title: navEntry.title || rec.manifest.name,
                                        kind: 'web',
                                        target: navEntry.url,
                                        lan_url: navEntry.lan_url || '',
                                        icon_kind: navIcon.iconKind,
                                        icon_value: navIcon.iconValue,
                                        accent_color: navEntry.accent_color || '',
                                      }}
                                    />
                                  ) : (
                                    <DomainIconBadge
                                      category={rec.manifest.category}
                                      origin={rec.manifest.origin}
                                      size="sm"
                                    />
                                  )}
                                  <div className="min-w-0 flex-1">
                                    <div className="flex items-center gap-1.5">
                                      <span
                                        className={`size-1.5 shrink-0 rounded-full ${statusDotClass(rec.status.tone)}`}
                                      />
                                      <span className="truncate text-[12.5px] font-medium text-foreground">
                                        {rec.manifest.name}
                                      </span>
                                      {navEntry?.show_in_sidebar && rec.status.enabled && (
                                        <span className="shrink-0 rounded bg-sky-500/12 px-1 py-0.5 text-[9.5px] font-medium text-sky-600 dark:text-sky-300">
                                          侧栏
                                        </span>
                                      )}
                                    </div>
                                    <div className="mt-0.5 flex items-center gap-1.5 truncate text-[11px] text-muted-foreground">
                                      <span className="truncate">
                                        {categoryLabel(rec.manifest.category)}
                                      </span>
                                      <span className="opacity-50">·</span>
                                      <span className="shrink-0">
                                        {pluginOriginLabel(rec.manifest.origin)}
                                      </span>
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
                if (kind === 'blueprints') {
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
                        角色模板预置了专家定位、权限边界与所需插件组合，安装后可一键创建对应专家。
                      </p>
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        setMarketSubTab('blueprints')
                        setActiveTab('market')
                      }}
                      className="mt-1 inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90"
                    >
                      <Store size={12.5} />
                      <span>浏览市场角色模板</span>
                    </button>
                  </div>
                </div>
              ) : (
                <BlueprintsPane
                  blueprints={blueprints}
                  existingAgentIds={existingAgentIds}
                  onOpenPlugin={(pluginId) => {
                    setPluginSearch(pluginId)
                    setSelectedPluginId(pluginId)
                    setActiveTab('plugins')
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

      {/* Modal: Create Navigation App Plugin */}
      <NavPluginModal
        open={addingNavPlugin}
        onClose={() => setAddingNavPlugin(false)}
        onCreated={(plugin) => {
          setAddingNavPlugin(false)
          setSelectedPluginId(plugin.manifest.id)
          setNoticeKind('success')
          setNoticeRetry(null)
          setNotice(
            plugin.status.nav_entry?.show_in_sidebar
              ? `已创建导航插件「${plugin.manifest.name}」并挂载至左侧导航栏，可直接点击侧栏图标进入。`
              : `已创建导航插件「${plugin.manifest.name}」。`,
          )
          if (
            plugin.status.nav_entry?.open_mode === 'embed' &&
            plugin.status.nav_entry?.show_in_sidebar
          ) {
            void navigate({
              to: '/ext',
              search: { id: makeSidebarEntryKey('plugin', plugin.manifest.id) },
            })
          }
        }}
      />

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
                className="h-8 rounded-lg bg-brand px-3.5 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90 disabled:opacity-50"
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
                className="h-8 rounded-lg bg-brand px-3.5 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90 disabled:opacity-50"
              >
                {createSkillMutation.isPending ? '写入中…' : '创建插件'}
              </button>
            </div>
          </form>
        </div>
      )}
    </main>
  )
}
