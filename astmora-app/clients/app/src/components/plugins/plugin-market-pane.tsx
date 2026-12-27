import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  ArrowUpCircle,
  Blocks,
  Check,
  Download,
  ExternalLink,
  Plus,
  RefreshCw,
  Search,
  ShieldCheck,
  Sparkles,
  Upload,
  UserRound,
  X,
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

import { AppTileIcon } from '@/components/apps/app-icon'
import { Select } from '@/components/ui/select'
import { PublishPluginModal } from '@/components/plugins/publish-plugin-modal'
import {
  addMarketSource,
  fetchPluginMarket,
  failedMarketSources,
  installMarketBlueprint,
  installMarketPlugin,
  isNotSyncedSource,
  MARKET_SYNC_LABEL,
  MARKET_SYNCING_LABEL,
  marketSyncFailureMessage,
  marketSyncSuccessMessage,
  syncPluginMarket,
  type MarketBlueprintEntry,
  type MarketPluginEntry,
} from '@/components/plugins/api'
import { DomainIconBadge } from '@/components/plugins/plugin-visuals'
import { CANONICAL_CATEGORIES, categoryLabel, normalizeCategorySlug } from '@/lib/categories'
import {
  isCapabilityPlugin,
  isWorkbenchAppPlugin,
  pluginKindShortLabel,
  resolvePluginKind,
} from '@/lib/plugin-kind'
import { inferPluginIconSpec } from '@/lib/sidebar-nav'

export type MarketSubTab = 'plugins' | 'blueprints'
export type MarketKindFilter = 'all' | 'app' | 'capability'

function MarketEntryGlyph({ entry }: { entry: MarketPluginEntry }) {
  if (isWorkbenchAppPlugin(entry) && entry.icon) {
    const spec = inferPluginIconSpec(entry.icon)
    if (spec.iconKind !== 'auto') {
      return (
        <AppTileIcon
          size="sm"
          item={{
            title: entry.name,
            kind: 'web',
            target: '',
            lan_url: '',
            icon_kind: spec.iconKind,
            icon_value: spec.iconValue,
            accent_color: '',
          }}
        />
      )
    }
  }
  return <DomainIconBadge category={entry.category} />
}

export function PluginMarketPane({
  subTab,
  onSubTabChange,
  categoryFilter,
  onCategoryFilterChange,
  search,
  onSearchChange,
  addingSource,
  onToggleAddingSource,
  onJumpToInstalled,
  kindFilter = 'all',
  crossLink,
}: {
  subTab: MarketSubTab
  onSubTabChange: (tab: MarketSubTab) => void
  categoryFilter: string
  onCategoryFilterChange: (cat: string) => void
  search: string
  onSearchChange: (q: string) => void
  addingSource: boolean
  onToggleAddingSource: (open: boolean) => void
  onJumpToInstalled?: (kind: 'plugins' | 'blueprints', id: string) => void
  kindFilter?: MarketKindFilter
  crossLink?: { label: string; onClick: () => void }
}) {
  const queryClient = useQueryClient()
  const [srcId, setSrcId] = useState('')
  const [srcName, setSrcName] = useState('')
  const [srcLocation, setSrcLocation] = useState('')
  const [srcBranch, setSrcBranch] = useState('main')
  const [banner, setBanner] = useState('')
  const [error, setError] = useState('')
  const [errorIsSync, setErrorIsSync] = useState(false)
  const [installingKey, setInstallingKey] = useState('')
  const [selectedId, setSelectedId] = useState<string>('')
  const [sourceFilter, setSourceFilter] = useState<string>('all')
  const [publishingOpen, setPublishingOpen] = useState(false)

  useEffect(() => {
    setSelectedId('')
  }, [subTab])

  const marketQuery = useQuery({
    queryKey: ['plugin-market'],
    queryFn: fetchPluginMarket,
    staleTime: 15_000,
    retry: false,
  })

  const refreshMarketRelated = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ['plugin-market'] }),
      queryClient.invalidateQueries({ queryKey: ['plugins'] }),
      queryClient.invalidateQueries({ queryKey: ['capability-catalog'] }),
      queryClient.invalidateQueries({ queryKey: ['agents'] }),
    ])
  }

  const syncMutation = useMutation({
    mutationFn: syncPluginMarket,
    onSuccess: async (data) => {
      queryClient.setQueryData(['plugin-market'], data)
      const failure = marketSyncFailureMessage(data)
      if (failure) {
        setBanner('')
        setError(`同步失败：${failure}`)
        setErrorIsSync(true)
        return
      }
      setError('')
      setErrorIsSync(false)
      setBanner(marketSyncSuccessMessage(data))
    },
    onError: (err: Error) => {
      setBanner('')
      setError(`同步失败：${err.message}`)
      setErrorIsSync(true)
    },
  })

  const addSourceMutation = useMutation({
    mutationFn: () =>
      addMarketSource({
        id: srcId.trim(),
        name: srcName.trim() || undefined,
        location: srcLocation.trim(),
        branch: srcBranch.trim() || 'main',
      }),
    onSuccess: async () => {
      setError('')
      onToggleAddingSource(false)
      setSrcId('')
      setSrcName('')
      setSrcLocation('')
      await syncMutation.mutateAsync()
    },
    onError: (err: Error) => {
      setErrorIsSync(false)
      setError(err.message)
    },
  })

  const isAppStore = kindFilter === 'app'
  const isCapabilityMarket = kindFilter === 'capability'
  const itemNoun = isAppStore ? '工作台应用' : isCapabilityMarket ? '能力' : '插件'

  const installPluginMutation = useMutation({
    mutationFn: (entry: MarketPluginEntry) => {
      setInstallingKey(`plugin:${entry.id}`)
      return installMarketPlugin({ source_id: entry.source_id, id: entry.id })
    },
    onSuccess: async (plugin) => {
      setInstallingKey('')
      setError('')
      setBanner(`已通过零信任校验并安装${itemNoun}「${plugin.manifest.name}」`)
      await refreshMarketRelated()
    },
    onError: (err: Error) => {
      setInstallingKey('')
      setBanner('')
      setErrorIsSync(false)
      setError(err.message)
    },
  })

  const installBlueprintMutation = useMutation({
    mutationFn: (entry: MarketBlueprintEntry) => {
      setInstallingKey(`bp:${entry.id}`)
      return installMarketBlueprint({ source_id: entry.source_id, id: entry.id })
    },
    onSuccess: async (res, entry) => {
      setInstallingKey('')
      setError('')
      const notes = res.installed_plugins.length ? `（已自动补装 ${res.installed_plugins.length} 个插件）` : ''
      setBanner(`已安装角色模板「${entry.name}」${notes}`)
      await refreshMarketRelated()
    },
    onError: (err: Error) => {
      setInstallingKey('')
      setBanner('')
      setErrorIsSync(false)
      setError(err.message)
    },
  })

  const data = marketQuery.data
  const sources = data?.sources ?? []
  const rawPlugins = data?.plugins ?? []
  const plugins = useMemo(() => {
    if (kindFilter === 'app') return rawPlugins.filter((p) => isWorkbenchAppPlugin(p))
    if (kindFilter === 'capability') return rawPlugins.filter((p) => isCapabilityPlugin(p))
    return rawPlugins
  }, [kindFilter, rawPlugins])
  const blueprints = data?.blueprints ?? []

  const needle = search.trim().toLowerCase()

  const filteredPlugins = useMemo(
    () =>
      plugins.filter((p) => {
        if (sourceFilter !== 'all' && p.source_id !== sourceFilter) return false
        if (categoryFilter !== 'all' && normalizeCategorySlug(p.category) !== categoryFilter) {
          return false
        }
        if (!needle) return true
        return (
          p.id.toLowerCase().includes(needle) ||
          p.name.toLowerCase().includes(needle) ||
          p.description.toLowerCase().includes(needle) ||
          p.tags.some((t) => t.toLowerCase().includes(needle))
        )
      }),
    [plugins, sourceFilter, categoryFilter, needle],
  )

  const filteredBlueprints = useMemo(
    () =>
      blueprints.filter((b) => {
        if (sourceFilter !== 'all' && b.source_id !== sourceFilter) return false
        if (categoryFilter !== 'all' && normalizeCategorySlug(b.category) !== categoryFilter) {
          return false
        }
        if (!needle) return true
        return (
          b.id.toLowerCase().includes(needle) ||
          b.name.toLowerCase().includes(needle) ||
          b.description.toLowerCase().includes(needle)
        )
      }),
    [blueprints, sourceFilter, categoryFilter, needle],
  )

  const categoryStats = useMemo(() => {
    const list = subTab === 'plugins' ? plugins : blueprints
    const counts = new Map<string, number>()
    for (const item of list) {
      const slug = normalizeCategorySlug(item.category)
      counts.set(slug, (counts.get(slug) ?? 0) + 1)
    }
    return { total: list.length, counts }
  }, [subTab, plugins, blueprints])

  const selectedPlugin =
    subTab === 'plugins' && selectedId
      ? filteredPlugins.find((p) => p.id === selectedId) ?? null
      : null
  const selectedBlueprint =
    subTab === 'blueprints' && selectedId
      ? filteredBlueprints.find((b) => b.id === selectedId) ?? null
      : null
  const hasPreview = Boolean(selectedPlugin || selectedBlueprint)

  const subTitle =
    subTab === 'plugins'
      ? isAppStore
        ? `应用商店 · ${filteredPlugins.length}`
        : isCapabilityMarket
          ? `技能与扩展 · ${filteredPlugins.length}`
          : `生态包 · ${filteredPlugins.length}`
      : `角色模板 · ${filteredBlueprints.length}`

  const searchPlaceholder = isAppStore
    ? '搜索工作台应用或关键词…'
    : isCapabilityMarket
      ? '搜索智能体技能、扩展或关键词…'
      : '搜索应用、技能或关键词…'

  const marketIsEmpty = rawPlugins.length === 0 && blueprints.length === 0
  const failedSources = failedMarketSources(marketQuery.data)
  const pendingSources = sources.filter((s) => Boolean(s.last_error) && isNotSyncedSource(s))

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      {/* Desktop h-11 aligned top bar */}
      <div className="hidden h-11 shrink-0 items-center justify-between gap-3 border-b border-border px-5 md:flex">
        <div className="flex min-w-0 items-center gap-2">
          <h3 className="truncate text-sm font-medium text-foreground">{subTitle}</h3>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          <label className="flex h-7 w-56 items-center rounded-md border border-border bg-card px-2.5 focus-within:border-border-accent">
            <Search size={12.5} className="me-1.5 shrink-0 text-muted-foreground" />
            <input
              value={search}
              onChange={(e) => onSearchChange(e.target.value)}
              placeholder={searchPlaceholder}
              className="w-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground outline-none"
            />
          </label>
          {crossLink && (
            <button
              type="button"
              onClick={crossLink.onClick}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border/80 bg-card/60 px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              <span>{crossLink.label}</span>
              <ExternalLink size={11} />
            </button>
          )}
          <button
            type="button"
            onClick={() => setPublishingOpen(true)}
            className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent bg-card px-2.5 text-xs font-medium text-foreground transition-colors hover:bg-muted"
          >
            <Upload size={12} className="text-brand dark:text-brand-bright" />
            <span>{isAppStore ? '发布本地应用' : '发布本地能力'}</span>
          </button>
          <button
            type="button"
            onClick={() => {
              setError('')
              onToggleAddingSource(!addingSource)
            }}
            className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2.5 text-xs text-foreground transition-colors hover:bg-muted"
          >
            <Plus size={12} />
            <span>添加源</span>
          </button>
          <button
            type="button"
            disabled={syncMutation.isPending}
            onClick={() => syncMutation.mutate()}
            className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-card px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
          >
            <RefreshCw size={12} className={syncMutation.isPending ? 'animate-spin' : ''} />
            <span>{syncMutation.isPending ? MARKET_SYNCING_LABEL : MARKET_SYNC_LABEL}</span>
          </button>
        </div>
      </div>

      {/* Mobile controls (< md) */}
      <div className="space-y-2 border-b border-border px-3 py-2.5 md:hidden">
        {!isAppStore && (
          <div className="flex items-center gap-1">
            {(
              [
                {
                  key: 'plugins',
                  label: `${isCapabilityMarket ? '技能与扩展' : '生态包'} (${plugins.length})`,
                  icon: Blocks,
                },
                { key: 'blueprints', label: `角色模板 (${blueprints.length})`, icon: UserRound },
              ] as const
            ).map((item) => {
              const Icon = item.icon
              const active = subTab === item.key
              return (
                <button
                  key={item.key}
                  type="button"
                  onClick={() => onSubTabChange(item.key)}
                  className={`inline-flex h-7 items-center gap-1 rounded-md px-2 text-xs ${
                    active
                      ? 'bg-foreground text-background'
                      : 'border border-border bg-card text-muted-foreground'
                  }`}
                >
                  <Icon size={11} />
                  <span>{item.label}</span>
                </button>
              )
            })}
          </div>
        )}
        <div className="flex items-center gap-2">
          <label className="flex h-8 min-w-0 flex-1 items-center rounded-lg border border-border bg-card px-2.5">
            <Search size={13} className="me-1.5 shrink-0 text-muted-foreground" />
            <input
              value={search}
              onChange={(e) => onSearchChange(e.target.value)}
              placeholder={searchPlaceholder}
              className="w-full bg-transparent text-xs outline-none"
            />
          </label>
          <button
            type="button"
            disabled={syncMutation.isPending}
            onClick={() => syncMutation.mutate()}
            className="inline-flex h-8 shrink-0 items-center gap-1 rounded-lg border border-border bg-card px-2.5 text-xs text-foreground"
          >
            <RefreshCw size={12} className={syncMutation.isPending ? 'animate-spin' : ''} />
            {syncMutation.isPending ? MARKET_SYNCING_LABEL : MARKET_SYNC_LABEL}
          </button>
        </div>
        <div className="flex flex-wrap gap-1">
          <button
            type="button"
            onClick={() => onCategoryFilterChange('all')}
            className={`rounded-full border px-2 py-0.5 text-[11px] ${
              categoryFilter === 'all'
                ? 'border-foreground bg-foreground text-background'
                : 'border-border bg-card text-muted-foreground'
            }`}
          >
            全部 ({categoryStats.total})
          </button>
          {CANONICAL_CATEGORIES.map((cat) => {
            const count = categoryStats.counts.get(cat.slug) ?? 0
            if (count === 0) return null
            return (
              <button
                key={cat.slug}
                type="button"
                onClick={() =>
                  onCategoryFilterChange(categoryFilter === cat.slug ? 'all' : cat.slug)
                }
                className={`rounded-full border px-2 py-0.5 text-[11px] ${
                  categoryFilter === cat.slug
                    ? 'border-foreground bg-foreground text-background'
                    : 'border-border bg-card text-muted-foreground'
                }`}
              >
                {cat.label} ({count})
              </button>
            )
          })}
        </div>
      </div>

      {/* Main Canvas + Optional Right Preview Drawer */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {/* Scrollable Cards Grid */}
        <div
          className={`${
            hasPreview ? 'hidden xl:block' : 'block'
          } min-h-0 flex-1 overflow-y-auto px-4 py-4 md:px-6 md:py-5`}
        >
          <div className="space-y-4">
            {/* Desktop Horizontal Domain + Source Filter Bar */}
            <div className="hidden flex-wrap items-center justify-between gap-2 md:flex">
              <div
                className="flex flex-wrap items-center gap-1.5"
                role="group"
                aria-label="按领域筛选市场条目"
              >
                <button
                  type="button"
                  onClick={() => onCategoryFilterChange('all')}
                  className={`inline-flex h-7 items-center gap-1.5 rounded-full border px-3 text-xs transition-colors ${
                    categoryFilter === 'all'
                      ? 'border-foreground bg-foreground font-medium text-background'
                      : 'border-border bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
                  }`}
                >
                  <span>全部领域</span>
                  <span className="tabular-nums opacity-75">{categoryStats.total}</span>
                </button>
                {CANONICAL_CATEGORIES.map((cat) => {
                  const count = categoryStats.counts.get(cat.slug) ?? 0
                  if (count === 0) return null
                  const active = categoryFilter === cat.slug
                  return (
                    <button
                      key={cat.slug}
                      type="button"
                      onClick={() => onCategoryFilterChange(active ? 'all' : cat.slug)}
                      className={`inline-flex h-7 items-center gap-1.5 rounded-full border px-3 text-xs transition-colors ${
                        active
                          ? 'border-foreground bg-foreground font-medium text-background'
                          : 'border-border bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
                      }`}
                    >
                      <span>{cat.label}</span>
                      <span className="tabular-nums opacity-75">{count}</span>
                    </button>
                  )
                })}
              </div>
              {sources.length > 1 && (
                <Select
                  aria-label="按市场源筛选"
                  value={sourceFilter}
                  onChange={(e) => setSourceFilter(e.target.value)}
                  className="h-7 shrink-0 rounded-md border border-border bg-card px-2 text-xs text-foreground outline-none focus:border-border-accent"
                >
                  <option value="all">全部市场源 ({sources.length})</option>
                  {sources.map((src) => (
                    <option key={src.id} value={src.id}>
                      {src.name}
                      {src.writable ? ' · 可发布' : ''}
                    </option>
                  ))}
                </Select>
              )}
            </div>
            {addingSource && (
              <form
                className="grid gap-2 rounded-xl border border-border bg-background p-3.5 sm:grid-cols-4 dark:bg-card"
                onSubmit={(e) => {
                  e.preventDefault()
                  addSourceMutation.mutate()
                }}
              >
                <input
                  required
                  value={srcId}
                  onChange={(e) => setSrcId(e.target.value)}
                  placeholder="源 ID（如 team-plugins）"
                  className="h-8 rounded-lg border border-border bg-background px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent"
                />
                <input
                  value={srcName}
                  onChange={(e) => setSrcName(e.target.value)}
                  placeholder="显示名称（可选）"
                  className="h-8 rounded-lg border border-border bg-background px-2.5 text-xs text-foreground outline-none focus:border-border-accent"
                />
                <input
                  required
                  value={srcLocation}
                  onChange={(e) => setSrcLocation(e.target.value)}
                  placeholder="Git URL 或本机目录路径（本机目录支持一键发布）"
                  className="h-8 rounded-lg border border-border bg-background px-2.5 text-xs text-foreground outline-none focus:border-border-accent"
                />
                <div className="flex items-center gap-1.5">
                  <input
                    value={srcBranch}
                    onChange={(e) => setSrcBranch(e.target.value)}
                    placeholder="分支 (main)"
                    className="h-8 w-20 rounded-lg border border-border bg-background px-2 font-mono text-xs text-foreground outline-none"
                  />
                  <button
                    type="submit"
                    disabled={addSourceMutation.isPending}
                    className="h-8 flex-1 rounded-lg bg-foreground px-3 text-xs font-medium text-background hover:opacity-90 disabled:opacity-50"
                  >
                    保存
                  </button>
                </div>
              </form>
            )}

            {pendingSources.length > 0 && (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-muted/40 px-3.5 py-2 text-xs text-muted-foreground">
                <span>
                  {pendingSources.map((s) => `${s.name}：${s.last_error}`).join('；')}
                </span>
                <button
                  type="button"
                  disabled={syncMutation.isPending}
                  onClick={() => syncMutation.mutate()}
                  className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md bg-foreground px-2.5 text-xs font-medium text-background hover:opacity-90 disabled:opacity-50"
                >
                  <RefreshCw size={12} className={syncMutation.isPending ? 'animate-spin' : ''} />
                  {syncMutation.isPending ? MARKET_SYNCING_LABEL : MARKET_SYNC_LABEL}
                </button>
              </div>
            )}

            {failedSources.length > 0 && (
              <div
                className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-destructive/40 bg-destructive/10 px-3.5 py-2 text-xs text-destructive"
                role="alert"
              >
                <span>{failedSources.map((s) => `${s.name}：${s.last_error}`).join('；')}</span>
                <button
                  type="button"
                  disabled={syncMutation.isPending}
                  onClick={() => syncMutation.mutate()}
                  className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-destructive/40 bg-background px-2.5 text-xs font-medium text-destructive hover:bg-destructive/10 disabled:opacity-50"
                >
                  <RefreshCw size={12} className={syncMutation.isPending ? 'animate-spin' : ''} />
                  {syncMutation.isPending ? MARKET_SYNCING_LABEL : '重试'}
                </button>
              </div>
            )}

            {banner && (
              <div className="flex items-center justify-between gap-2 rounded-lg border border-border-accent bg-background px-3.5 py-2 text-xs text-foreground dark:bg-card">
                <span>{banner}</span>
                <button
                  type="button"
                  onClick={() => setBanner('')}
                  className="text-muted-foreground hover:text-foreground"
                >
                  <X size={13} />
                </button>
              </div>
            )}
            {error && (
              <div
                className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-destructive/40 bg-destructive/10 px-3.5 py-2 text-xs text-destructive"
                role="alert"
              >
                <span>{error}</span>
                {errorIsSync && (
                  <button
                    type="button"
                    disabled={syncMutation.isPending}
                    onClick={() => syncMutation.mutate()}
                    className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-destructive/40 bg-background px-2.5 text-xs font-medium text-destructive hover:bg-destructive/10 disabled:opacity-50"
                  >
                    <RefreshCw size={12} className={syncMutation.isPending ? 'animate-spin' : ''} />
                    {syncMutation.isPending ? MARKET_SYNCING_LABEL : '重试'}
                  </button>
                )}
              </div>
            )}

            {marketQuery.isLoading ? (
              <p className="text-sm text-muted-foreground">
                {isAppStore ? '正在读取应用商店清单…' : '正在读取市场清单…'}
              </p>
            ) : (
              <>
                {subTab === 'plugins' && (
                  <div
                    className={
                      hasPreview
                        ? 'grid gap-3 xl:grid-cols-2'
                        : 'grid gap-3 md:grid-cols-2 xl:grid-cols-3 2xl:grid-cols-4'
                    }
                  >
                    {filteredPlugins.map((entry) => {
                      const busy = installingKey === `plugin:${entry.id}`
                      const isSelected = selectedId === entry.id
                      const entryKind = resolvePluginKind(entry)
                      const hasAgentExtras =
                        entryKind === 'app' &&
                        (entry.capabilities.includes('tools') ||
                          entry.capabilities.includes('prompt'))
                      return (
                        <div
                          key={`${entry.source_id}:${entry.id}`}
                          onClick={() =>
                            setSelectedId(isSelected ? '' : entry.id)
                          }
                          className={`flex cursor-pointer flex-col rounded-xl border bg-background p-4 transition-all dark:bg-card ${
                            isSelected
                              ? 'border-foreground/50 ring-1 ring-foreground/20 shadow-xs'
                              : 'border-border shadow-[0_1px_2px_rgba(0,0,0,0.03)] hover:border-border-accent hover:shadow-xs'
                          }`}
                        >
                          <div className="flex items-start gap-3">
                            <MarketEntryGlyph entry={entry} />
                            <div className="min-w-0 flex-1">
                              <div className="flex items-center gap-1.5">
                                <h4 className="truncate text-[13.5px] font-semibold leading-5 text-foreground">
                                  {entry.name}
                                </h4>
                                {entryKind === 'extension' && (
                                  <span className="shrink-0 rounded bg-amber-500/12 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                                    {pluginKindShortLabel(entryKind)}
                                  </span>
                                )}
                              </div>
                              <p className="mt-0.5 truncate text-[11.5px] text-muted-foreground">
                                {categoryLabel(entry.category)} · v{entry.version}
                                {sources.length > 1 ? ` · ${entry.source_name}` : ''}
                              </p>
                            </div>
                            {entry.installed ? (
                              <div className="flex shrink-0 flex-col items-end gap-1">
                                <button
                                  type="button"
                                  onClick={(e) => {
                                    e.stopPropagation()
                                    onJumpToInstalled?.('plugins', entry.id)
                                  }}
                                  className="inline-flex h-7 items-center gap-1 rounded-lg bg-emerald-500/12 px-2.5 text-xs font-medium text-emerald-700 transition-colors hover:bg-emerald-500/20 dark:text-emerald-300"
                                >
                                  <Check size={12} />
                                  <span>已安装</span>
                                </button>
                                {entry.installed_version &&
                                  entry.installed_version !== entry.version && (
                                    <button
                                      type="button"
                                      disabled={Boolean(installingKey)}
                                      title={`升级到 v${entry.version}`}
                                      onClick={(e) => {
                                        e.stopPropagation()
                                        installPluginMutation.mutate(entry)
                                      }}
                                      className="inline-flex h-6 items-center gap-1 rounded-md border border-border-accent bg-background px-2 text-[11px] font-medium text-foreground transition-colors hover:bg-foreground hover:text-background disabled:opacity-50 dark:bg-muted/40 dark:hover:bg-foreground"
                                    >
                                      <ArrowUpCircle size={11} />
                                      <span>
                                        {busy ? '升级中…' : `升级 v${entry.installed_version} → ${entry.version}`}
                                      </span>
                                    </button>
                                  )}
                              </div>
                            ) : (
                              <button
                                type="button"
                                disabled={Boolean(installingKey)}
                                onClick={(e) => {
                                  e.stopPropagation()
                                  installPluginMutation.mutate(entry)
                                }}
                                className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg border border-border-accent bg-background px-2.5 text-xs font-medium text-foreground transition-colors hover:bg-foreground hover:text-background disabled:opacity-50 dark:bg-muted/40 dark:hover:bg-foreground"
                              >
                                <Download size={12} />
                                <span>{busy ? '安装中…' : '安装'}</span>
                              </button>
                            )}
                          </div>

                          <p className="mt-2.5 line-clamp-2 flex-1 text-[12.5px] leading-[1.6] text-muted-foreground">
                            {entry.description}
                          </p>

                          {(entry.trained_target_count > 0 ||
                            entry.has_config_schema ||
                            hasAgentExtras) && (
                            <div className="mt-3 flex flex-wrap items-center gap-1.5 border-t border-border/50 pt-2.5 text-[11px] text-muted-foreground">
                              {hasAgentExtras && (
                                <span className="inline-flex items-center gap-1 rounded-md bg-brand/10 px-2 py-0.5 text-brand dark:text-brand-bright">
                                  <Sparkles size={10.5} />
                                  <span>含智能体工具</span>
                                </span>
                              )}
                              {entry.trained_target_count > 0 && (
                                <span className="rounded-md bg-muted/70 px-2 py-0.5 text-foreground/85">
                                  已训练模型 ×{entry.trained_target_count}
                                </span>
                              )}
                              {entry.has_config_schema && (
                                <span className="rounded-md bg-muted/70 px-2 py-0.5">
                                  含参数配置
                                </span>
                              )}
                            </div>
                          )}
                        </div>
                      )
                    })}
                    {filteredPlugins.length === 0 && (
                      <div className="flex flex-wrap items-center gap-2">
                        <p className="text-sm text-muted-foreground">
                          {isAppStore
                            ? '暂无匹配的工作台应用。'
                            : isCapabilityMarket
                              ? '没有匹配的技能或扩展。'
                              : '没有匹配的生态包。'}
                        </p>
                        {marketIsEmpty && (
                          <button
                            type="button"
                            disabled={syncMutation.isPending}
                            onClick={() => syncMutation.mutate()}
                            className="inline-flex h-8 items-center gap-1 rounded-lg bg-foreground px-3 text-xs font-medium text-background hover:opacity-90 disabled:opacity-50"
                          >
                            <RefreshCw size={12} className={syncMutation.isPending ? 'animate-spin' : ''} />
                            {syncMutation.isPending ? MARKET_SYNCING_LABEL : MARKET_SYNC_LABEL}
                          </button>
                        )}
                      </div>
                    )}
                  </div>
                )}

                {subTab === 'blueprints' && (
                  <div
                    className={
                      hasPreview
                        ? 'grid gap-3 xl:grid-cols-2'
                        : 'grid gap-3 md:grid-cols-2 xl:grid-cols-3 2xl:grid-cols-4'
                    }
                  >
                    {filteredBlueprints.map((entry) => {
                      const busy = installingKey === `bp:${entry.id}`
                      const isSelected = selectedId === entry.id
                      return (
                        <div
                          key={`${entry.source_id}:${entry.id}`}
                          onClick={() =>
                            setSelectedId(isSelected ? '' : entry.id)
                          }
                          className={`flex cursor-pointer flex-col rounded-xl border bg-background p-4 transition-all dark:bg-card ${
                            isSelected
                              ? 'border-foreground/50 ring-1 ring-foreground/20 shadow-xs'
                              : 'border-border shadow-[0_1px_2px_rgba(0,0,0,0.03)] hover:border-border-accent hover:shadow-xs'
                          }`}
                        >
                          <div className="flex items-start gap-3">
                            <DomainIconBadge category={entry.category} />
                            <div className="min-w-0 flex-1">
                              <h4 className="truncate text-[13.5px] font-semibold leading-5 text-foreground">
                                {entry.name}
                              </h4>
                              <p className="mt-0.5 truncate text-[11.5px] text-muted-foreground">
                                {categoryLabel(entry.category)} · v{entry.version}
                                {sources.length > 1 ? ` · ${entry.source_name}` : ''}
                              </p>
                            </div>
                            {entry.installed ? (
                              <button
                                type="button"
                                onClick={(e) => {
                                  e.stopPropagation()
                                  onJumpToInstalled?.('blueprints', entry.id)
                                }}
                                className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg bg-emerald-500/12 px-2.5 text-xs font-medium text-emerald-700 transition-colors hover:bg-emerald-500/20 dark:text-emerald-300"
                              >
                                <Check size={12} />
                                <span>已安装</span>
                              </button>
                            ) : (
                              <button
                                type="button"
                                disabled={Boolean(installingKey)}
                                onClick={(e) => {
                                  e.stopPropagation()
                                  installBlueprintMutation.mutate(entry)
                                }}
                                className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg border border-border-accent bg-background px-2.5 text-xs font-medium text-foreground transition-colors hover:bg-foreground hover:text-background disabled:opacity-50 dark:bg-muted/40 dark:hover:bg-foreground"
                              >
                                <Download size={12} />
                                <span>{busy ? '安装中…' : '安装模板'}</span>
                              </button>
                            )}
                          </div>

                          <p className="mt-2.5 line-clamp-2 flex-1 text-[12.5px] leading-[1.6] text-muted-foreground">
                            {entry.description}
                          </p>

                          <div className="mt-3 flex flex-wrap items-center gap-1.5 border-t border-border/50 pt-2.5 text-[11px] text-muted-foreground">
                            <span className="rounded-md bg-muted/70 px-2 py-0.5 text-foreground/85">
                              {entry.permission_mode === 'read_only' ? '只读权限' : '工作区读写'}
                            </span>
                          </div>
                        </div>
                      )
                    })}
                    {filteredBlueprints.length === 0 && (
                      <div className="flex flex-wrap items-center gap-2">
                        <p className="text-sm text-muted-foreground">没有匹配的角色模板。</p>
                        {marketIsEmpty && (
                          <button
                            type="button"
                            disabled={syncMutation.isPending}
                            onClick={() => syncMutation.mutate()}
                            className="inline-flex h-8 items-center gap-1 rounded-lg bg-foreground px-3 text-xs font-medium text-background hover:opacity-90 disabled:opacity-50"
                          >
                            <RefreshCw size={12} className={syncMutation.isPending ? 'animate-spin' : ''} />
                            {syncMutation.isPending ? MARKET_SYNCING_LABEL : MARKET_SYNC_LABEL}
                          </button>
                        )}
                      </div>
                    )}
                  </div>
                )}
              </>
            )}
          </div>
        </div>

        {/* Right Preview Inspector (shown when any card is clicked) */}
        {hasPreview && (
          <aside className="flex w-full shrink-0 flex-col border-border bg-background xl:w-[20.5rem] xl:border-s">
            <div className="flex h-11 shrink-0 items-center justify-between border-b border-border px-4">
              <span className="text-xs font-medium text-muted-foreground">安装详情预览</span>
              <button
                type="button"
                aria-label="关闭预览"
                onClick={() => setSelectedId('')}
                className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
              >
                <X size={14} />
              </button>
            </div>

            <div className="min-h-0 flex-1 overflow-y-auto p-5">
              {selectedPlugin && (
                <div className="space-y-4">
                  <div className="flex items-start gap-3">
                    <MarketEntryGlyph entry={selectedPlugin} />
                    <div className="min-w-0">
                      <h4 className="text-sm font-semibold text-foreground">
                        {selectedPlugin.name}
                      </h4>
                      <p className="mt-0.5 font-mono text-[11px] text-muted-foreground">
                        {selectedPlugin.id} · v{selectedPlugin.version}
                      </p>
                    </div>
                  </div>

                  <p className="text-[12.5px] leading-6 text-foreground/90">
                    {selectedPlugin.description}
                  </p>

                  {selectedPlugin.tree_sha256 && (
                    <div className="rounded-lg border border-border bg-muted/30 p-3 text-[11px]">
                      <div className="flex items-center gap-1.5 font-medium text-foreground">
                        <ShieldCheck size={13} className="text-status-online" />
                        <span>SHA-256 零信任静态扫描与哈希签名</span>
                      </div>
                      <p className="mt-1 truncate font-mono text-[10.5px] text-muted-foreground">
                        {selectedPlugin.tree_sha256}
                      </p>
                    </div>
                  )}

                  {selectedPlugin.required_tools.length > 0 && (
                    <div className="space-y-1.5">
                      <p className="text-[11px] font-medium text-muted-foreground">所需原子工具</p>
                      <div className="flex flex-wrap gap-1.5">
                        {selectedPlugin.required_tools.map((t) => (
                          <span
                            key={t}
                            className="rounded-md border border-border bg-muted/40 px-2 py-0.5 font-mono text-[11px] text-foreground"
                          >
                            {t}
                          </span>
                        ))}
                      </div>
                    </div>
                  )}

                  {selectedPlugin.tags.length > 0 && (
                    <div className="space-y-1.5">
                      <p className="text-[11px] font-medium text-muted-foreground">标签</p>
                      <div className="flex flex-wrap gap-1">
                        {selectedPlugin.tags.map((tag) => (
                          <span
                            key={tag}
                            className="rounded bg-muted px-1.5 py-0.5 text-[11px] text-muted-foreground"
                          >
                            #{tag}
                          </span>
                        ))}
                      </div>
                    </div>
                  )}

                  <div className="pt-2">
                    {selectedPlugin.installed ? (
                      <button
                        type="button"
                        onClick={() => onJumpToInstalled?.('plugins', selectedPlugin.id)}
                        className="h-9 w-full rounded-lg border border-border bg-card text-xs font-medium text-foreground hover:bg-muted"
                      >
                        {isAppStore ? '在应用中心管理' : '在能力中心管理'}
                      </button>
                    ) : (
                      <button
                        type="button"
                        disabled={Boolean(installingKey)}
                        onClick={() => installPluginMutation.mutate(selectedPlugin)}
                        className="inline-flex h-9 w-full items-center justify-center gap-1.5 rounded-lg bg-foreground text-xs font-medium text-background hover:opacity-90 disabled:opacity-50"
                      >
                        <Download size={13} />
                        <span>
                          {installingKey === `plugin:${selectedPlugin.id}`
                            ? '校验安装中…'
                            : isAppStore
                              ? '安装应用'
                              : '安装能力'}
                        </span>
                      </button>
                    )}
                  </div>
                </div>
              )}

              {selectedBlueprint && (
                <div className="space-y-4">
                  <div className="flex items-start gap-3">
                    <DomainIconBadge category={selectedBlueprint.category} />
                    <div className="min-w-0">
                      <h4 className="text-sm font-semibold text-foreground">
                        {selectedBlueprint.name}
                      </h4>
                      <p className="mt-0.5 font-mono text-[11px] text-muted-foreground">
                        {selectedBlueprint.id} · v{selectedBlueprint.version}
                      </p>
                    </div>
                  </div>

                  <p className="text-[12.5px] leading-6 text-foreground/90">
                    {selectedBlueprint.description}
                  </p>

                  {selectedBlueprint.requires_plugins.length > 0 && (
                    <div className="space-y-1.5">
                      <p className="text-[11px] font-medium text-muted-foreground">
                        依赖技能与扩展（{selectedBlueprint.requires_plugins.length}）
                      </p>
                      <div className="flex flex-wrap gap-1.5">
                        {selectedBlueprint.requires_plugins.map((pid) => (
                          <span
                            key={pid}
                            className="rounded-md bg-muted px-2 py-0.5 font-mono text-[11px] text-muted-foreground"
                          >
                            {pid}
                          </span>
                        ))}
                      </div>
                    </div>
                  )}

                  <div className="pt-2">
                    {selectedBlueprint.installed ? (
                      <button
                        type="button"
                        onClick={() => onJumpToInstalled?.('blueprints', selectedBlueprint.id)}
                        className="h-9 w-full rounded-lg border border-border bg-card text-xs font-medium text-foreground hover:bg-muted"
                      >
                        在角色模板中查看
                      </button>
                    ) : (
                      <button
                        type="button"
                        disabled={Boolean(installingKey)}
                        onClick={() => installBlueprintMutation.mutate(selectedBlueprint)}
                        className="inline-flex h-9 w-full items-center justify-center gap-1.5 rounded-lg bg-foreground text-xs font-medium text-background hover:opacity-90 disabled:opacity-50"
                      >
                        <Download size={13} />
                        <span>
                          {installingKey === `bp:${selectedBlueprint.id}`
                            ? '安装中…'
                            : '一键安装角色模板'}
                        </span>
                      </button>
                    )}
                  </div>
                </div>
              )}
            </div>
          </aside>
        )}
      </div>

      <PublishPluginModal
        open={publishingOpen}
        kindScope={kindFilter}
        onClose={() => setPublishingOpen(false)}
        onAddSource={() => onToggleAddingSource(true)}
        onPublished={(res) => {
          setError('')
          setBanner(`已发布「${res.name}」v${res.version} 到市场源「${res.source_name}」`)
        }}
      />
    </div>
  )
}
