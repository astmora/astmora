import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  ArrowUpCircle,
  Check,
  Download,
  ExternalLink,
  Plus,
  RefreshCw,
  Search,
  Server,
  ShieldCheck,
  Sparkles,
  Trash2,
  Upload,
  X,
} from 'lucide-react'
import { useMemo, useState } from 'react'

import { AppTileIcon } from '@/components/apps/app-icon'
import { PublishAppModal } from '@/components/apps/publish-app-modal'
import {
  APP_STORE_QUERY_KEY,
  WORKBENCH_APPS_QUERY_KEY,
  addAppStoreSource,
  fetchAppStore,
  installAppStoreItem,
  removeAppStoreSource,
  syncAppStore,
  type AppStoreItem,
} from '@/components/apps/workbench-api'
import { isNotSyncedSource } from '@/components/plugins/api'
import { DomainIconBadge } from '@/components/plugins/plugin-visuals'
import { Select } from '@/components/ui/select'
import { CANONICAL_CATEGORIES, categoryLabel, normalizeCategorySlug } from '@/lib/categories'
import { compareVersions } from '@/lib/plugin-versions'
import { inferPluginIconSpec } from '@/lib/sidebar-nav'

function runtimeKindLabel(kind: string): string {
  const norm = kind.trim().toLowerCase()
  if (norm === 'http_service') return '托管服务'
  if (norm === 'script_rpc') return '脚本后端'
  if (norm === 'stdio_mcp') return 'MCP 服务'
  return '纯前端应用'
}

function AppStoreGlyph({
  item,
  size = 'md',
}: {
  item: AppStoreItem
  size?: 'sm' | 'md' | 'lg'
}) {
  const spec = inferPluginIconSpec(item.icon_url || item.icon)
  if (spec.iconKind !== 'auto') {
    return (
      <AppTileIcon
        size={size}
        item={{
          title: item.name,
          kind: 'web',
          target: '',
          lan_url: '',
          icon_kind: spec.iconKind,
          icon_value: spec.iconValue,
          accent_color: item.accent_color || '',
        }}
      />
    )
  }
  return <DomainIconBadge category={item.category} />
}

export function AppStorePane({
  categoryFilter,
  onCategoryFilterChange,
  search,
  onSearchChange,
  addingSource,
  onToggleAddingSource,
  onJumpToInstalled,
  crossLink,
}: {
  categoryFilter: string
  onCategoryFilterChange: (cat: string) => void
  search: string
  onSearchChange: (q: string) => void
  addingSource: boolean
  onToggleAddingSource: (open: boolean) => void
  onJumpToInstalled?: (id: string) => void
  crossLink?: { label: string; onClick: () => void }
}) {
  const queryClient = useQueryClient()
  const [srcId, setSrcId] = useState('')
  const [srcName, setSrcName] = useState('')
  const [srcLocation, setSrcLocation] = useState('')
  const [srcBranch, setSrcBranch] = useState('main')
  const [banner, setBanner] = useState('')
  const [error, setError] = useState('')
  const [installingId, setInstallingId] = useState('')
  const [selectedId, setSelectedId] = useState('')
  const [sourceFilter, setSourceFilter] = useState('all')
  const [publishingOpen, setPublishingOpen] = useState(false)

  const storeQuery = useQuery({
    queryKey: APP_STORE_QUERY_KEY,
    queryFn: fetchAppStore,
    staleTime: 15_000,
    retry: false,
  })

  const refreshStoreRelated = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: APP_STORE_QUERY_KEY }),
      queryClient.invalidateQueries({ queryKey: WORKBENCH_APPS_QUERY_KEY }),
      queryClient.invalidateQueries({ queryKey: ['plugins'] }),
      queryClient.invalidateQueries({ queryKey: ['capability-catalog'] }),
      queryClient.invalidateQueries({ queryKey: ['agents'] }),
    ])
  }

  const syncMutation = useMutation({
    mutationFn: syncAppStore,
    onSuccess: (data) => {
      queryClient.setQueryData(APP_STORE_QUERY_KEY, data)
      const failed = data.sources.filter((s) => Boolean(s.last_error) && !isNotSyncedSource(s))
      if (failed.length > 0) {
        setBanner('')
        setError(failed.map((s) => `${s.name}：${s.last_error}`).join('；'))
        return
      }
      setError('')
      setBanner(`已同步应用商店索引，共 ${data.apps.length} 个工作台应用`)
    },
    onError: (err: Error) => {
      setBanner('')
      setError(`同步失败：${err.message}`)
    },
  })

  const addSourceMutation = useMutation({
    mutationFn: () =>
      addAppStoreSource({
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
    onError: (err: Error) => setError(err.message),
  })

  const removeSourceMutation = useMutation({
    mutationFn: (id: string) => removeAppStoreSource(id),
    onSuccess: async () => {
      setSourceFilter('all')
      await refreshStoreRelated()
      setBanner('已移除自定义应用商店源')
    },
    onError: (err: Error) => setError(err.message),
  })

  const installMutation = useMutation({
    mutationFn: (item: { source_id: string; id: string; version?: string }) => {
      setInstallingId(item.id)
      return installAppStoreItem(item)
    },
    onSuccess: async (res) => {
      setInstallingId('')
      setError('')
      setBanner(`已通过零信任校验并安装工作台应用「${res.app.manifest.name}」v${res.version}（_ai/apps/）`)
      await refreshStoreRelated()
    },
    onError: (err: Error) => {
      setInstallingId('')
      setBanner('')
      setError(err.message)
    },
  })

  const sources = storeQuery.data?.sources ?? []
  const apps = storeQuery.data?.apps ?? []
  const needle = search.trim().toLowerCase()

  const filteredApps = useMemo(
    () =>
      apps.filter((app) => {
        if (sourceFilter !== 'all' && app.source_id !== sourceFilter) return false
        if (categoryFilter !== 'all' && normalizeCategorySlug(app.category) !== categoryFilter) {
          return false
        }
        if (!needle) return true
        return (
          app.id.toLowerCase().includes(needle) ||
          app.name.toLowerCase().includes(needle) ||
          app.description.toLowerCase().includes(needle) ||
          app.tags.some((t) => t.toLowerCase().includes(needle))
        )
      }),
    [apps, categoryFilter, needle, sourceFilter],
  )

  const categoryStats = useMemo(() => {
    const counts = new Map<string, number>()
    for (const item of apps) {
      const slug = normalizeCategorySlug(item.category)
      counts.set(slug, (counts.get(slug) ?? 0) + 1)
    }
    return { total: apps.length, counts }
  }, [apps])

  const selectedApp = selectedId
    ? filteredApps.find((a) => a.id === selectedId) ?? null
    : null
  const failedSources = sources.filter((s) => Boolean(s.last_error) && !isNotSyncedSource(s))
  const pendingSources = sources.filter((s) => Boolean(s.last_error) && isNotSyncedSource(s))
  const activeCustomSource =
    sourceFilter !== 'all' ? sources.find((s) => s.id === sourceFilter && !s.builtin) : undefined

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
      {/* Desktop top bar */}
      <div className="hidden min-h-11 shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border px-4 py-1.5 md:flex lg:px-5">
        <div className="flex min-w-0 items-center gap-2">
          <h3 className="truncate text-sm font-medium text-foreground">
            应用商店 · {filteredApps.length}
          </h3>
          <span className="rounded bg-brand/10 px-1.5 py-0.5 font-mono text-[10.5px] text-brand dark:text-brand-bright">
            APP.yaml
          </span>
        </div>

        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
          <label className="flex h-7 w-40 items-center rounded-md border border-border bg-card px-2 focus-within:border-border-accent lg:w-52">
            <Search size={12.5} className="me-1.5 shrink-0 text-muted-foreground" />
            <input
              value={search}
              onChange={(e) => onSearchChange(e.target.value)}
              placeholder="搜索应用…"
              className="w-full min-w-0 bg-transparent text-xs text-foreground placeholder:text-muted-foreground outline-none"
            />
          </label>
          {crossLink && (
            <button
              type="button"
              onClick={crossLink.onClick}
              className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border/80 bg-card/60 px-2 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              <span>{crossLink.label}</span>
              <ExternalLink size={11} />
            </button>
          )}
          <button
            type="button"
            onClick={() => setPublishingOpen(true)}
            className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border-accent bg-card px-2.5 text-xs font-medium text-foreground transition-colors hover:bg-muted"
          >
            <Upload size={12} className="text-brand dark:text-brand-bright" />
            <span>发布应用</span>
          </button>
          <button
            type="button"
            onClick={() => {
              setError('')
              onToggleAddingSource(!addingSource)
            }}
            className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border px-2 text-xs text-foreground transition-colors hover:bg-muted"
          >
            <Plus size={12} />
            <span>添加源</span>
          </button>
          <button
            type="button"
            disabled={syncMutation.isPending}
            onClick={() => syncMutation.mutate()}
            className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border bg-card px-2 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
          >
            <RefreshCw size={12} className={syncMutation.isPending ? 'animate-spin' : ''} />
            <span>{syncMutation.isPending ? '同步中…' : '同步索引'}</span>
          </button>
        </div>
      </div>

      {/* Mobile controls */}
      <div className="space-y-2 border-b border-border px-3 py-2.5 md:hidden">
        <div className="flex items-center gap-2">
          <label className="flex h-8 min-w-0 flex-1 items-center rounded-lg border border-border bg-card px-2.5">
            <Search size={13} className="me-1.5 shrink-0 text-muted-foreground" />
            <input
              value={search}
              onChange={(e) => onSearchChange(e.target.value)}
              placeholder="搜索工作台应用…"
              className="w-full bg-transparent text-xs outline-none"
            />
          </label>
          <button
            type="button"
            onClick={() => setPublishingOpen(true)}
            className="inline-flex h-8 shrink-0 items-center gap-1 rounded-lg border border-border-accent bg-card px-2.5 text-xs text-foreground"
          >
            <Upload size={12} />
            <span>发布</span>
          </button>
          <button
            type="button"
            disabled={syncMutation.isPending}
            onClick={() => syncMutation.mutate()}
            className="inline-flex h-8 shrink-0 items-center gap-1 rounded-lg border border-border bg-card px-2.5 text-xs text-foreground"
          >
            <RefreshCw size={12} className={syncMutation.isPending ? 'animate-spin' : ''} />
          </button>
        </div>
      </div>

      {/* Main Canvas + Optional Right Preview Drawer */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        <div
          className={`${
            selectedApp ? 'hidden xl:block' : 'block'
          } min-h-0 flex-1 overflow-y-auto px-4 py-4 md:px-6 md:py-5`}
        >
          <div className="space-y-4">
            {/* Domain + Source Filters */}
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="按领域筛选应用">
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

              {sources.length > 0 && (
                <div className="flex items-center gap-1.5">
                  <Select
                    aria-label="按应用商店源筛选"
                    value={sourceFilter}
                    onChange={(e) => setSourceFilter(e.target.value)}
                    className="h-7 shrink-0 rounded-md border border-border bg-card px-2 text-xs text-foreground outline-none focus:border-border-accent"
                  >
                    <option value="all">全部商店源 ({sources.length})</option>
                    {sources.map((src) => (
                      <option key={src.id} value={src.id}>
                        {src.name}
                        {src.writable ? ' · 可发布' : ''}
                      </option>
                    ))}
                  </Select>
                  {activeCustomSource && (
                    <button
                      type="button"
                      title={`移除自定义源 ${activeCustomSource.name}`}
                      onClick={() => removeSourceMutation.mutate(activeCustomSource.id)}
                      className="inline-flex size-7 items-center justify-center rounded-md border border-border text-muted-foreground hover:border-destructive/40 hover:text-destructive"
                    >
                      <Trash2 size={12} />
                    </button>
                  )}
                </div>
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
                  placeholder="源 ID（如 team-apps）"
                  className="h-8 rounded-lg border border-border bg-background px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent"
                />
                <input
                  value={srcName}
                  onChange={(e) => setSrcName(e.target.value)}
                  placeholder="商店名称（可选）"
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
                <span>{pendingSources.map((s) => `${s.name}：${s.last_error}`).join('；')}</span>
                <button
                  type="button"
                  disabled={syncMutation.isPending}
                  onClick={() => syncMutation.mutate()}
                  className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md bg-foreground px-2.5 text-xs font-medium text-background hover:opacity-90 disabled:opacity-50"
                >
                  <RefreshCw size={12} className={syncMutation.isPending ? 'animate-spin' : ''} />
                  同步商店索引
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
                  重试
                </button>
              </div>
            )}

            {banner && (
              <div className="flex items-center justify-between gap-2 rounded-lg border border-border-accent bg-background px-3.5 py-2 text-xs text-foreground dark:bg-card">
                <span className="flex items-center gap-1.5">
                  <ShieldCheck size={13} className="shrink-0 text-status-online" />
                  {banner}
                </span>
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
                role="alert"
                className="flex items-center justify-between gap-2 rounded-lg border border-destructive/40 bg-destructive/10 px-3.5 py-2 text-xs text-destructive"
              >
                <span>{error}</span>
                <button
                  type="button"
                  onClick={() => setError('')}
                  className="text-destructive/75 hover:text-destructive"
                >
                  <X size={13} />
                </button>
              </div>
            )}

            {storeQuery.isLoading ? (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
                {Array.from({ length: 6 }).map((_, i) => (
                  <div
                    key={i}
                    className="h-36 animate-pulse rounded-xl border border-border bg-muted/40"
                  />
                ))}
              </div>
            ) : filteredApps.length === 0 ? (
              <div className="rounded-xl border border-dashed border-border bg-card/50 px-6 py-12 text-center">
                <p className="text-sm font-medium text-foreground">暂无匹配的工作台应用</p>
                <p className="mt-1 text-xs text-muted-foreground">
                  你可以调整筛选条件、点击「同步商店索引」，或点击「发布应用」上传你的本地应用包。
                </p>
              </div>
            ) : (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
                {filteredApps.map((item) => {
                  const isSelected = selectedId === item.id
                  const isInstalling = installingId === item.id
                  const hasUpgrade = Boolean(
                    item.installed &&
                      item.installed_version &&
                      compareVersions(item.version, item.installed_version) > 0,
                  )
                  return (
                    <div
                      key={`${item.source_id}:${item.id}`}
                      onClick={() => setSelectedId(isSelected ? '' : item.id)}
                      className={`group flex cursor-pointer flex-col justify-between gap-3 rounded-xl border p-4 transition-all ${
                        isSelected
                          ? 'border-brand/60 bg-brand/[0.04] ring-1 ring-brand/25'
                          : 'border-border bg-card hover:border-border-accent hover:shadow-xs'
                      }`}
                    >
                      <div className="space-y-2.5">
                        <div className="flex items-start gap-2.5">
                          <AppStoreGlyph item={item} />
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-1.5">
                              <span className="truncate text-[13.5px] font-medium text-foreground">
                                {item.name}
                              </span>
                              <span className="shrink-0 font-mono text-[10.5px] text-muted-foreground">
                                v{item.version}
                              </span>
                            </div>
                            <div className="mt-0.5 flex flex-wrap items-center gap-1 text-[10.5px] text-muted-foreground">
                              <span>{categoryLabel(item.category)}</span>
                              <span>·</span>
                              <span>{runtimeKindLabel(item.runtime_kind)}</span>
                            </div>
                          </div>
                        </div>

                        <p className="line-clamp-2 text-[12px] leading-relaxed text-muted-foreground">
                          {item.description || '独立工作台应用'}
                        </p>

                        <div className="flex flex-wrap items-center gap-1">
                          {item.app_type === 'native' || item.has_native_ui ? (
                            <span className="rounded bg-emerald-500/12 px-1.5 py-0.5 text-[10px] font-medium text-emerald-700 dark:text-emerald-300">
                              原生应用
                            </span>
                          ) : (
                            <span className="rounded bg-sky-500/12 px-1.5 py-0.5 text-[10px] font-medium text-sky-700 dark:text-sky-300">
                              服务应用
                            </span>
                          )}
                          {item.has_agent_bridge && (
                            <span className="inline-flex items-center gap-0.5 rounded bg-brand/10 px-1.5 py-0.5 text-[10px] font-medium text-brand dark:text-brand-bright">
                              <Sparkles size={9} />
                              <span>AI 协同</span>
                            </span>
                          )}
                          {item.installed && item.installed_root === 'apps' && (
                            <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                              _ai/apps
                            </span>
                          )}
                        </div>
                      </div>

                      <div className="flex items-center justify-between gap-2 border-t border-border/60 pt-2.5">
                        <span className="truncate text-[11px] text-muted-foreground">
                          {item.source_name}
                        </span>
                        <div
                          className="flex shrink-0 items-center gap-1.5"
                          onClick={(e) => e.stopPropagation()}
                        >
                          {item.installed && !hasUpgrade ? (
                            <button
                              type="button"
                              onClick={() => onJumpToInstalled?.(item.id)}
                              className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-[11.5px] text-foreground hover:bg-muted"
                            >
                              <Check size={12} className="text-status-online" />
                              <span>已安装</span>
                            </button>
                          ) : (
                            <button
                              type="button"
                              disabled={isInstalling}
                              onClick={() =>
                                installMutation.mutate({
                                  source_id: item.source_id,
                                  id: item.id,
                                })
                              }
                              className="inline-flex h-7 items-center gap-1 rounded-md bg-brand px-2.5 text-[11.5px] font-medium text-on-brand shadow-xs hover:bg-brand/90 disabled:opacity-50"
                            >
                              {hasUpgrade ? <ArrowUpCircle size={12} /> : <Download size={12} />}
                              <span>
                                {isInstalling
                                  ? '安装中…'
                                  : hasUpgrade
                                    ? `升级 v${item.version}`
                                    : '安装'}
                              </span>
                            </button>
                          )}
                        </div>
                      </div>
                    </div>
                  )
                })}
              </div>
            )}
          </div>
        </div>

        {/* Right Detail Drawer */}
        {selectedApp && (
          <aside className="flex w-full shrink-0 flex-col border-l border-border bg-card/50 xl:w-96">
            <div className="flex h-11 shrink-0 items-center justify-between border-b border-border px-4">
              <span className="truncate text-xs font-medium text-foreground">
                {selectedApp.name}
              </span>
              <button
                type="button"
                aria-label="关闭应用预览"
                onClick={() => setSelectedId('')}
                className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
              >
                <X size={14} />
              </button>
            </div>
            <div className="flex-1 space-y-4 overflow-y-auto p-4 text-xs">
              <div className="flex items-start gap-3">
                <AppStoreGlyph item={selectedApp} size="lg" />
                <div className="min-w-0">
                  <h4 className="text-sm font-medium text-foreground">{selectedApp.name}</h4>
                  <p className="font-mono text-[11px] text-muted-foreground">
                    {selectedApp.id} · v{selectedApp.version}
                  </p>
                </div>
              </div>

              <p className="leading-relaxed text-muted-foreground">{selectedApp.description}</p>

              <div className="space-y-2 rounded-lg border border-border bg-background/70 p-3 text-[11.5px]">
                <div className="flex items-center justify-between">
                  <span className="text-muted-foreground">商店来源</span>
                  <span className="text-foreground">{selectedApp.source_name}</span>
                </div>
                <div className="flex items-center justify-between">
                  <span className="text-muted-foreground">运行时架构</span>
                  <span className="inline-flex items-center gap-1 text-foreground">
                    <Server size={11} />
                    {runtimeKindLabel(selectedApp.runtime_kind)}
                  </span>
                </div>
                <div className="flex items-center justify-between">
                  <span className="text-muted-foreground">安装位置</span>
                  <code className="font-mono text-[11px] text-foreground">
                    _ai/apps/{selectedApp.id}/APP.yaml
                  </code>
                </div>
                <div className="flex items-center justify-between">
                  <span className="text-muted-foreground">AI 协同桥接</span>
                  <span className="text-foreground">
                    {selectedApp.has_agent_bridge ? '支持（MCP / 指南）' : '纯人机界面'}
                  </span>
                </div>
                {selectedApp.installed && selectedApp.installed_version && (
                  <div className="flex items-center justify-between">
                    <span className="text-muted-foreground">本机已装版本</span>
                    <span className="font-mono text-foreground">
                      v{selectedApp.installed_version}
                      {selectedApp.installed_root === 'plugins' ? '（旧目录，重装可迁入 _ai/apps）' : ''}
                    </span>
                  </div>
                )}
                {selectedApp.tree_sha256 && (
                  <div className="space-y-0.5 pt-1">
                    <span className="text-muted-foreground">SHA-256 完整性签名</span>
                    <p className="break-all font-mono text-[10.5px] text-foreground/85">
                      {selectedApp.tree_sha256}
                    </p>
                  </div>
                )}
              </div>

              {selectedApp.tags.length > 0 && (
                <div className="flex flex-wrap gap-1">
                  {selectedApp.tags.map((tag) => (
                    <span
                      key={tag}
                      className="rounded-md border border-border bg-background px-2 py-0.5 text-[10.5px] text-muted-foreground"
                    >
                      #{tag}
                    </span>
                  ))}
                </div>
              )}

              <div className="flex flex-col gap-2 pt-2">
                {(() => {
                  const isInstalling = installingId === selectedApp.id
                  const verCmp =
                    selectedApp.installed && selectedApp.installed_version
                      ? compareVersions(selectedApp.version, selectedApp.installed_version)
                      : 1
                  const hasUpgrade = Boolean(selectedApp.installed && verCmp > 0)
                  const isLocalNewer = Boolean(selectedApp.installed && verCmp < 0)
                  const needsMigration = Boolean(
                    selectedApp.installed && selectedApp.installed_root === 'plugins',
                  )
                  const isUpToDate = Boolean(
                    selectedApp.installed && !hasUpgrade && !isLocalNewer && !needsMigration,
                  )

                  return (
                    <>
                      {isUpToDate && (
                        <div className="flex items-center gap-1.5 rounded-lg border border-emerald-500/25 bg-emerald-500/10 px-3 py-2 text-[11.5px] font-medium text-emerald-700 dark:text-emerald-300">
                          <Check size={13} className="shrink-0" />
                          <span>当前已是最新版本 v{selectedApp.version}</span>
                        </div>
                      )}

                      {isLocalNewer && (
                        <div className="flex items-center gap-1.5 rounded-lg border border-border bg-muted/50 px-3 py-2 text-[11.5px] text-muted-foreground">
                          <Check size={13} className="shrink-0 text-status-online" />
                          <span>
                            本机版本 v{selectedApp.installed_version} 高于当前商店版本 v
                            {selectedApp.version}
                          </span>
                        </div>
                      )}

                      {(!selectedApp.installed || hasUpgrade || needsMigration) && (
                        <button
                          type="button"
                          disabled={isInstalling}
                          onClick={() =>
                            installMutation.mutate({
                              source_id: selectedApp.source_id,
                              id: selectedApp.id,
                              version: selectedApp.version,
                            })
                          }
                          className="inline-flex h-8.5 w-full items-center justify-center gap-1.5 rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90 disabled:opacity-50"
                        >
                          {hasUpgrade ? <ArrowUpCircle size={13} /> : <Download size={13} />}
                          <span>
                            {isInstalling
                              ? '正在安全校验并安装…'
                              : hasUpgrade
                                ? `升级至 v${selectedApp.version}`
                                : needsMigration
                                  ? `迁移重装至 _ai/apps (v${selectedApp.version})`
                                  : `安装应用 v${selectedApp.version}`}
                          </span>
                        </button>
                      )}

                      {selectedApp.installed && onJumpToInstalled && (
                        <button
                          type="button"
                          onClick={() => onJumpToInstalled(selectedApp.id)}
                          className={
                            isUpToDate || isLocalNewer
                              ? 'inline-flex h-8.5 w-full items-center justify-center gap-1.5 rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90'
                              : 'inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-lg border border-border bg-background px-3 text-xs text-foreground hover:bg-muted'
                          }
                        >
                          <span>在应用中心管理与配置</span>
                        </button>
                      )}

                      {isUpToDate && (
                        <button
                          type="button"
                          disabled={isInstalling}
                          onClick={() =>
                            installMutation.mutate({
                              source_id: selectedApp.source_id,
                              id: selectedApp.id,
                              version: selectedApp.version,
                            })
                          }
                          className="inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-lg border border-border bg-background px-3 text-xs text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-50"
                        >
                          <RefreshCw size={12} className={isInstalling ? 'animate-spin' : ''} />
                          <span>
                            {isInstalling
                              ? '正在重新校验并安装…'
                              : `重新安装 v${selectedApp.version}`}
                          </span>
                        </button>
                      )}
                    </>
                  )
                })()}
              </div>
            </div>
          </aside>
        )}
      </div>

      <PublishAppModal
        open={publishingOpen}
        onClose={() => setPublishingOpen(false)}
        onAddSource={() => onToggleAddingSource(true)}
        onPublished={(res) => {
          setError('')
          setBanner(
            `已发布应用「${res.name}」v${res.version} 到应用商店源「${res.source_name}」（${res.manifest_file}）`,
          )
        }}
      />
    </div>
  )
}
