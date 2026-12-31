import { Select } from '@/components/ui/select'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  AlertTriangle,
  AppWindow,
  ArrowDownToLine,
  ArrowUpCircle,
  BookOpen,
  Check,
  ChevronLeft,
  Copy,
  ExternalLink,
  FileCode2,
  History,
  PanelLeft,
  Pencil,
  RefreshCw,
  ShieldCheck,
  Terminal,
  Trash2,
  Upload,
  Wrench,
} from 'lucide-react'
import { useEffect, useMemo, useState, type ReactNode } from 'react'

import { openExternalUrl } from '@/components/apps/api'
import { AppTileIcon } from '@/components/apps/app-icon'
import { PublishAppModal } from '@/components/apps/publish-app-modal'
import {
  APP_STORE_QUERY_KEY,
  WORKBENCH_APPS_QUERY_KEY,
  fetchAppStore,
  installAppStoreItem,
  removeWorkbenchApp,
  restartWorkbenchAppRuntime,
  syncAppStore,
  uninstallAppStoreItem,
  updateWorkbenchAppConfig,
} from '@/components/apps/workbench-api'
import {
  fetchPluginMarket,
  fetchPluginDetail,
  installMarketPlugin,
  refreshExternalPlugin,
  removePlugin,
  restartPluginRuntime,
  syncPluginMarket,
  uninstallMarketPlugin,
  updatePluginRuntimeLocation,
  updateUnifiedPluginConfig,
  type PluginConfigField,
  type PluginRecord,
} from '@/components/plugins/api'
import { dispatchOpenPluginPanel, dispatchPluginToast } from '@/lib/plugin-contributions'
import {
  executePluginAction,
  subscribePluginRealtimeEvents,
} from '@/lib/plugin-runtime-host'
import { MarkdownDocSection } from '@/components/markdown-doc'
import { NavPluginModal } from '@/components/plugins/nav-plugin-modal'
import { PluginExternalSkillSyncBar } from '@/components/plugins/plugin-external-skill-sync'
import { PluginPrivatePublishCard } from '@/components/plugins/plugin-private-publish-card'
import { PublishPluginModal } from '@/components/plugins/publish-plugin-modal'
import {
  DomainIconBadge,
  originPillClass,
  pluginOriginLabel,
  statusDotClass,
  ToggleSwitch,
} from '@/components/plugins/plugin-visuals'
import { categoryLabel } from '@/lib/categories'
import { pluginKindLabel, resolvePluginKind } from '@/lib/plugin-kind'
import {
  compareVersions,
  findRollbackVersion,
  hasNewerVersion,
  sortVersionsDesc,
} from '@/lib/plugin-versions'
import { inferPluginIconSpec, toAppRouteSearch } from '@/lib/sidebar-nav'

function buildFormDefaults(
  schema: PluginConfigField[],
  values: Record<string, unknown>,
): Record<string, string | boolean> {
  const out: Record<string, string | boolean> = {}
  for (const field of schema) {
    const raw = values[field.key] ?? field.default_value
    if (field.secret) {
      out[field.key] = ''
    } else if (field.field_type === 'boolean') {
      out[field.key] = Boolean(raw)
    } else {
      out[field.key] = raw === undefined || raw === null ? '' : String(raw)
    }
  }
  return out
}

export function PluginDetailPane({
  record,
  onBack,
  onDeleted,
  banner,
}: {
  record: PluginRecord
  onBack?: () => void
  onDeleted: () => void
  banner?: ReactNode
}) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const { manifest, status } = record
  const pkgKind = resolvePluginKind(record)
  const isApp = pkgKind === 'app'
  const entityNoun = isApp ? '应用' : pkgKind === 'extension' ? '扩展' : '技能'
  const navEntry = status.nav_entry
  const hasConfig = manifest.config_schema.length > 0
  const unsupported = !status.enabled && !status.quick_enable_supported

  const [configuring, setConfiguring] = useState(
    () => !unsupported && !status.configured && manifest.config_schema.length > 0,
  )
  const [formState, setFormState] = useState<Record<string, string | boolean>>(() =>
    buildFormDefaults(manifest.config_schema, status.config_values),
  )
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')
  const [confirmingRemove, setConfirmingRemove] = useState(false)
  const [liveRuntimeProgress, setLiveRuntimeProgress] = useState<{
    message?: string
    percent?: number
  } | null>(null)

  useEffect(() => {
    if (status.runtime?.state !== 'preparing') {
      setLiveRuntimeProgress(null)
    }
  }, [status.runtime?.state])

  useEffect(() => {
    return subscribePluginRealtimeEvents((ev) => {
      if (ev.event_type === 'plugin.runtime_progress') {
        const message =
          typeof ev.payload?.message === 'string' ? ev.payload.message : undefined
        const percent =
          typeof ev.payload?.percent === 'number' ? ev.payload.percent : undefined
        setLiveRuntimeProgress({ message, percent })
      } else if (ev.event_type === 'plugin.runtime_changed') {
        const nextState = typeof ev.payload?.state === 'string' ? ev.payload.state : ''
        if (nextState && nextState !== 'preparing') {
          setLiveRuntimeProgress(null)
        }
      }
    })
  }, [])
  const [confirmingUninstall, setConfirmingUninstall] = useState(false)
  const [editingNavModal, setEditingNavModal] = useState(false)
  const [publishingModal, setPublishingModal] = useState(false)
  const [copiedCli, setCopiedCli] = useState(false)

  // Store/Market lifecycle data (check updates / upgrade / version switch / rollback / uninstall).
  // Workbench Apps use the independent App Store (`/api/apps/store`), while Skills/Extensions use `/api/plugins/market`.
  const supportsStoreLifecycle = manifest.origin !== 'builtin'
  const appStoreQuery = useQuery({
    queryKey: APP_STORE_QUERY_KEY,
    queryFn: fetchAppStore,
    enabled: isApp && supportsStoreLifecycle,
    staleTime: 15_000,
    retry: false,
  })
  const marketQuery = useQuery({
    queryKey: ['plugin-market'],
    queryFn: fetchPluginMarket,
    enabled: !isApp && supportsStoreLifecycle,
    staleTime: 15_000,
    retry: false,
  })
  const marketEntry = useMemo(() => {
    if (!supportsStoreLifecycle) return undefined
    const candidates = isApp
      ? (appStoreQuery.data?.apps ?? []).filter((a) => a.id === manifest.id)
      : (marketQuery.data?.plugins ?? []).filter((p) => p.id === manifest.id)
    if (candidates.length === 0) return undefined
    return [...candidates].sort((a, b) => compareVersions(b.version, a.version))[0]
  }, [appStoreQuery.data?.apps, isApp, manifest.id, marketQuery.data?.plugins, supportsStoreLifecycle])
  const showVersionControls = manifest.origin === 'market' || Boolean(marketEntry)
  const storeSourceError = useMemo(() => {
    const sources = isApp ? appStoreQuery.data?.sources : marketQuery.data?.sources
    const errSrc = (sources ?? []).find((s) => Boolean(s.last_error))
    return errSrc ? `${errSrc.name}：${errSrc.last_error}` : ''
  }, [appStoreQuery.data?.sources, isApp, marketQuery.data?.sources])
  const installedVersion = marketEntry?.installed_version ?? manifest.version
  const latestVersion = marketEntry?.version
  const hasNewer = Boolean(marketEntry && hasNewerVersion(latestVersion, installedVersion))
  const availableVersions = useMemo(
    () => sortVersionsDesc(marketEntry?.available_versions),
    [marketEntry?.available_versions],
  )
  const rollbackTarget = useMemo(
    () => findRollbackVersion(marketEntry?.available_versions, installedVersion),
    [marketEntry?.available_versions, installedVersion],
  )
  const [selectedVersion, setSelectedVersion] = useState<string>('')

  useEffect(() => {
    if (hasNewer && latestVersion) {
      setSelectedVersion(latestVersion)
    } else if (availableVersions.includes(installedVersion)) {
      setSelectedVersion(installedVersion)
    } else {
      setSelectedVersion(availableVersions[0] ?? installedVersion)
    }
  }, [availableVersions, hasNewer, installedVersion, latestVersion, manifest.id])

  useEffect(() => {
    setFormState(buildFormDefaults(manifest.config_schema, status.config_values))
    setConfiguring(!unsupported && !status.configured && manifest.config_schema.length > 0)
    setError('')
    setNotice('')
    setConfirmingRemove(false)
  }, [manifest.id, unsupported, status.configured, manifest.config_schema, status.config_values])

  const restartRuntimeMutation = useMutation({
    mutationFn: () =>
      isApp ? restartWorkbenchAppRuntime(manifest.id) : restartPluginRuntime(manifest.id),
    onSuccess: async () => {
      setError('')
      setNotice('已重启托管后端服务')
      await invalidateAll()
    },
    onError: (err) => setError(err instanceof Error ? err.message : '重启托管服务失败'),
  })

  const runtimeLocationMutation = useMutation({
    mutationFn: (loc: 'server_proxied' | 'client_local') =>
      updatePluginRuntimeLocation(manifest.id, loc),
    onSuccess: async (res) => {
      setError('')
      setNotice(
        res.runtime_location === 'server_proxied'
          ? '已设为「Server 代理」（接入模式零环境依赖、后端全走 Server）'
          : '已设为「客户端本机」（接入模式跑在当前电脑并走 Sync v1 增量同步）',
      )
      await invalidateAll()
    },
    onError: (err) => setError(err instanceof Error ? err.message : '切换插件运行位置失败'),
  })

  const detailQuery = useQuery({
    queryKey: ['plugin-detail', manifest.id],
    queryFn: () => fetchPluginDetail(manifest.id),
    enabled: Boolean(manifest.has_skill_doc || manifest.has_bundled_ui || manifest.has_native_ui),
    staleTime: 30_000,
  })

  const invalidateAll = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: WORKBENCH_APPS_QUERY_KEY }),
      queryClient.invalidateQueries({ queryKey: APP_STORE_QUERY_KEY }),
      queryClient.invalidateQueries({ queryKey: ['plugins'] }),
      queryClient.invalidateQueries({ queryKey: ['plugin-detail', manifest.id] }),
      queryClient.invalidateQueries({ queryKey: ['plugin-external-skills', manifest.id] }),
      queryClient.invalidateQueries({ queryKey: ['plugin-market'] }),
      queryClient.invalidateQueries({ queryKey: ['capability-catalog'] }),
      queryClient.invalidateQueries({ queryKey: ['agents'] }),
      queryClient.invalidateQueries({ queryKey: ['devices'] }),
      queryClient.invalidateQueries({ queryKey: ['clients'] }),
    ])
  }

  const toggleMutation = useMutation({
    mutationFn: async () => {
      if (isApp) {
        const res = await updateWorkbenchAppConfig(manifest.id, {
          enabled: !status.enabled,
          values: {},
        })
        return res.app
      }
      const res = await updateUnifiedPluginConfig(manifest.id, {
        enabled: !status.enabled,
        values: {},
      })
      return res.plugin
    },
    onSuccess: async (updated) => {
      setError('')
      setNotice(
        updated.status.enabled
          ? isApp
            ? '工作台应用已启用，侧边栏与工作台入口已生效'
            : `${entityNoun}已启用，已挂载该${entityNoun}的智能体即可调用`
          : isApp
            ? '工作台应用已停用，侧边栏入口已隐藏'
            : `${entityNoun}已停用，不会注入智能体上下文`,
      )
      await invalidateAll()
    },
    onError: (err: Error) => {
      setNotice('')
      setError(err.message)
    },
  })

  const toggleSidebarVisibilityMutation = useMutation({
    mutationFn: async (nextShow: boolean): Promise<PluginRecord> => {
      if (isApp) {
        const res = await updateWorkbenchAppConfig(manifest.id, {
          values: { nav_show_in_sidebar: nextShow },
        })
        return res.app
      }
      const res = await updateUnifiedPluginConfig(manifest.id, {
        values: { nav_show_in_sidebar: nextShow },
      })
      return res.plugin
    },
    onSuccess: async (_res, nextShow) => {
      setError('')
      setNotice(nextShow ? '已固定显示在左侧导航栏' : '已从左侧导航栏隐藏（仍可通过此处打开）')
      await invalidateAll()
    },
    onError: (err: Error) => {
      setNotice('')
      setError(err.message)
    },
  })

  const openNavApp = () => {
    if (!navEntry) return
    if (navEntry.open_mode === 'external') {
      void openExternalUrl(navEntry.url).catch(() => {})
      return
    }
    void navigate({
      to: '/app',
      search: toAppRouteSearch('app', manifest.id),
    })
  }

  const saveConfigMutation = useMutation({
    mutationFn: async (): Promise<PluginRecord> => {
      const values: Record<string, unknown> = {}
      for (const field of manifest.config_schema) {
        const val = formState[field.key]
        if (field.secret) {
          if (typeof val === 'string' && val.trim()) {
            values[field.key] = val.trim()
          }
        } else if (field.field_type === 'boolean') {
          values[field.key] = Boolean(val)
        } else {
          values[field.key] = typeof val === 'string' ? val.trim() : ''
        }
      }
      if (isApp) {
        const res = await updateWorkbenchAppConfig(manifest.id, { enabled: true, values })
        return res.app
      }
      const res = await updateUnifiedPluginConfig(manifest.id, { enabled: true, values })
      return res.plugin
    },
    onSuccess: async () => {
      setError('')
      setNotice('参数已保存（敏感凭据已加密存入 Vault）')
      setConfiguring(false)
      await invalidateAll()
    },
    onError: (err: Error) => {
      setNotice('')
      setError(err.message)
    },
  })

  const refreshMutation = useMutation({
    mutationFn: () => refreshExternalPlugin(manifest.id),
    onSuccess: async (res) => {
      setError('')
      setNotice(`清单已刷新至 v${res.plugin.manifest.version}`)
      await invalidateAll()
    },
    onError: (err: Error) => {
      setNotice('')
      setError(err.message)
    },
  })

  const removeMutation = useMutation({
    mutationFn: () => (isApp ? removeWorkbenchApp(manifest.id) : removePlugin(manifest.id)),
    onSuccess: async () => {
      setError('')
      setConfirmingRemove(false)
      await invalidateAll()
      onDeleted()
    },
    onError: (err: Error) => {
      setConfirmingRemove(false)
      setError(err.message)
    },
  })

  const installVersionMutation = useMutation({
    mutationFn: async (wantedVersion: string) => {
      if (isApp) {
        const res = await installAppStoreItem({
          source_id: marketEntry?.source_id,
          id: manifest.id,
          version: wantedVersion,
        })
        return res.app
      }
      return installMarketPlugin({
        source_id: marketEntry?.source_id,
        id: manifest.id,
        version: wantedVersion,
      })
    },
    onSuccess: async (plugin, wantedVersion) => {
      setError('')
      setNotice(
        plugin.manifest.version === wantedVersion
          ? `已安装「${plugin.manifest.name}」v${plugin.manifest.version}（旧版本已自动备份替换）`
          : `已安装「${plugin.manifest.name}」v${plugin.manifest.version}`,
      )
      await invalidateAll()
    },
    onError: (err: Error) => {
      setNotice('')
      setError(err.message)
    },
  })

  const uninstallMutation = useMutation({
    mutationFn: () =>
      isApp ? uninstallAppStoreItem(manifest.id) : uninstallMarketPlugin(manifest.id),
    onSuccess: async () => {
      setError('')
      setConfirmingUninstall(false)
      await invalidateAll()
      onDeleted()
    },
    onError: (err: Error) => {
      setConfirmingUninstall(false)
      setNotice('')
      setError(err.message)
    },
  })

  const checkUpdatesMutation = useMutation({
    mutationFn: async () => {
      if (isApp) {
        const res = await syncAppStore()
        queryClient.setQueryData(APP_STORE_QUERY_KEY, res)
        return { sources: res.sources, items: res.apps }
      }
      const res = await syncPluginMarket()
      queryClient.setQueryData(['plugin-market'], res)
      return { sources: res.sources, items: res.plugins }
    },
    onSuccess: async (synced) => {
      const matched = synced.items
        .filter((it) => it.id === manifest.id)
        .sort((a, b) => compareVersions(b.version, a.version))[0]
      const currentVer = matched?.installed_version ?? manifest.version
      if (matched && hasNewerVersion(matched.version, currentVer)) {
        setError('')
        setNotice(`发现新版本 v${matched.version}（当前 v${currentVer}），可点击升级`)
      } else if (matched) {
        setError('')
        setNotice(`当前已是最新版本 v${currentVer}`)
      } else {
        const errSrc = synced.sources.find((s) => Boolean(s.last_error))
        if (errSrc) {
          setNotice('')
          setError(`检查更新失败：${errSrc.name} — ${errSrc.last_error}`)
        } else {
          setError('')
          setNotice(`${isApp ? '应用商店' : '插件市场'}中暂无「${manifest.id}」的更新记录`)
        }
      }
      await invalidateAll()
    },
    onError: (err: Error) => {
      setNotice('')
      setError(`检查更新失败：${err.message}`)
    },
  })

  const busy =
    toggleMutation.isPending ||
    toggleSidebarVisibilityMutation.isPending ||
    saveConfigMutation.isPending ||
    refreshMutation.isPending ||
    removeMutation.isPending ||
    installVersionMutation.isPending ||
    uninstallMutation.isPending ||
    checkUpdatesMutation.isPending

  const navIconSpec = navEntry
    ? inferPluginIconSpec(manifest.icon_url || navEntry.icon || manifest.icon)
    : null
  const canVisualEditNav = Boolean(navEntry && manifest.origin === 'custom')

  const tools = manifest.tools ?? []
  const scripts = manifest.scripts ?? []
  const skillBody = detailQuery.data?.skill_body ?? record.skill_body

  return (
    <article className="flex min-h-0 flex-1 flex-col bg-background" aria-label={manifest.name}>
      {/* Sub-header */}
      <div className="flex h-11 shrink-0 items-center justify-between gap-3 border-b border-border px-4 md:px-6">
        <div className="flex min-w-0 items-center gap-2.5">
          {onBack && (
            <button
              type="button"
              aria-label="返回插件列表"
              onClick={onBack}
              className="-ms-1 inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground lg:hidden"
            >
              <ChevronLeft size={16} />
            </button>
          )}
          {navEntry && navIconSpec ? (
            <AppTileIcon
              size="sm"
              item={{
                title: navEntry.title || manifest.name,
                kind: 'web',
                target: navEntry.url,
                lan_url: navEntry.lan_url || '',
                icon_kind: navIconSpec.iconKind,
                icon_value: navIconSpec.iconValue,
                accent_color: navEntry.accent_color || '',
              }}
            />
          ) : (
            <DomainIconBadge category={manifest.category} origin={manifest.origin} size="sm" />
          )}
          <div className="flex min-w-0 items-center gap-2">
            <h3 className="truncate text-sm font-medium text-foreground">{manifest.name}</h3>
            {manifest.name !== manifest.id && (
              <span className="hidden shrink-0 rounded bg-muted px-1.5 py-0.5 font-mono text-[10.5px] text-muted-foreground sm:inline">
                {manifest.id}
              </span>
            )}
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          {navEntry && status.enabled && (
            <button
              type="button"
              disabled={busy}
              onClick={openNavApp}
              className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-2.5 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-50"
            >
              {navEntry.open_mode === 'external' ? (
                <ExternalLink size={12} />
              ) : (
                <AppWindow size={12} />
              )}
              <span>{navEntry.open_mode === 'external' ? '外部打开' : '打开应用'}</span>
            </button>
          )}
          {canVisualEditNav && (
            <button
              type="button"
              disabled={busy}
              onClick={() => setEditingNavModal(true)}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
            >
              <Pencil size={11.5} />
              <span>编辑</span>
            </button>
          )}
          {showVersionControls && (
            <button
              type="button"
              disabled={busy}
              title={`从${isApp ? '应用商店' : '插件市场'}检查最新可用版本`}
              onClick={() => checkUpdatesMutation.mutate()}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
            >
              <RefreshCw
                size={11.5}
                className={checkUpdatesMutation.isPending ? 'animate-spin' : ''}
              />
              <span>{checkUpdatesMutation.isPending ? '检查中…' : '检查更新'}</span>
            </button>
          )}
          {hasNewer && marketEntry && (
            <button
              type="button"
              disabled={busy}
              title={`升级到 v${latestVersion}`}
              onClick={() =>
                installVersionMutation.mutate(latestVersion ?? marketEntry.version)
              }
              className="inline-flex h-7 items-center gap-1 rounded-md border border-emerald-500/45 bg-emerald-500/12 px-2.5 text-xs font-medium text-emerald-700 transition-colors hover:bg-emerald-500/20 disabled:opacity-50 dark:text-emerald-300"
            >
              <ArrowUpCircle size={12} />
              <span>
                {installVersionMutation.isPending ? '升级中…' : `升级到 v${latestVersion}`}
              </span>
            </button>
          )}
          {(manifest.origin === 'custom' || manifest.origin === 'market') && (
            <button
              type="button"
              disabled={busy}
              title={`将此${entityNoun}经零信任扫描后发布到本机市场源`}
              onClick={() => setPublishingModal(true)}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
            >
              <Upload size={11.5} />
              <span>发布到商店</span>
            </button>
          )}
          {hasConfig && !unsupported && (
            <button
              type="button"
              disabled={busy}
              onClick={() => {
                setError('')
                setFormState(buildFormDefaults(manifest.config_schema, status.config_values))
                setConfiguring((prev) => !prev)
              }}
              className="inline-flex h-7 items-center rounded-md border border-border px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
            >
              {configuring ? '收起配置' : '配置参数'}
            </button>
          )}
          {manifest.has_remote_service && (
            <button
              type="button"
              disabled={busy}
              title="从远端重新拉取清单"
              onClick={() => refreshMutation.mutate()}
              className="inline-flex size-7 items-center justify-center rounded-md border border-border text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
            >
              <RefreshCw size={12} className={refreshMutation.isPending ? 'animate-spin' : ''} />
            </button>
          )}
          <div className="flex h-7 items-center gap-1.5 rounded-md border border-border/80 bg-card/60 px-2">
            <ToggleSwitch
              checked={status.enabled}
              disabled={busy || unsupported}
              onChange={() => toggleMutation.mutate()}
              label={
                unsupported
                  ? '当前功能不支持'
                  : status.enabled
                    ? `停用${entityNoun}`
                    : `启用${entityNoun}`
              }
            />
            <span className="text-[11px] text-muted-foreground">
              {unsupported ? '暂不支持' : status.enabled ? '已启用' : '已停用'}
            </span>
          </div>
          {manifest.removable &&
            !marketEntry &&
            (confirmingRemove ? (
              <div className="inline-flex items-center gap-1">
                <button
                  type="button"
                  disabled={removeMutation.isPending}
                  onClick={() => removeMutation.mutate()}
                  className="inline-flex h-7 items-center rounded-md bg-destructive px-2.5 text-xs text-white"
                >
                  确认卸载
                </button>
                <button
                  type="button"
                  onClick={() => setConfirmingRemove(false)}
                  className="inline-flex h-7 items-center rounded-md border border-border px-2 text-xs text-muted-foreground hover:bg-muted"
                >
                  取消
                </button>
              </div>
            ) : (
              <button
                type="button"
                disabled={busy}
                title={`卸载此${entityNoun}`}
                onClick={() => setConfirmingRemove(true)}
                className="inline-flex size-7 items-center justify-center rounded-md border border-border text-muted-foreground transition-colors hover:border-destructive/50 hover:text-destructive disabled:opacity-50"
              >
                <Trash2 size={12} />
              </button>
            ))}

          {marketEntry && manifest.origin === 'market' && (
            <div className="inline-flex items-center gap-1">
              {confirmingUninstall ? (
                <div className="inline-flex items-center gap-1">
                  <button
                    type="button"
                    disabled={uninstallMutation.isPending}
                    onClick={() => uninstallMutation.mutate()}
                    className="inline-flex h-7 items-center rounded-md bg-destructive px-2.5 text-xs font-white text-white"
                  >
                    {uninstallMutation.isPending ? '卸载中…' : '确认卸载'}
                  </button>
                  <button
                    type="button"
                    onClick={() => setConfirmingUninstall(false)}
                    className="inline-flex h-7 items-center rounded-md border border-border px-2 text-xs text-muted-foreground hover:bg-muted"
                  >
                    取消
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  disabled={busy}
                  title={`从市场卸载此${entityNoun}（被工作流依赖时将拒绝）`}
                  onClick={() => setConfirmingUninstall(true)}
                  className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2.5 text-xs text-muted-foreground transition-colors hover:border-destructive/50 hover:text-destructive disabled:opacity-50"
                >
                  <ArrowDownToLine size={12} />
                  <span>卸载</span>
                </button>
              )}
            </div>
          )}
        </div>
      </div>

      {/* Scrollable Inspector Canvas */}
      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-5 md:px-6 md:py-6">
        <div className="w-full max-w-5xl space-y-4">
          {banner}
          {notice && (
            <div
              className="rounded-lg border border-emerald-500/35 bg-emerald-500/10 px-3.5 py-2 text-xs text-emerald-800 dark:text-emerald-200"
              role="status"
            >
              {notice}
            </div>
          )}
          {error && (
            <div
              className="rounded-lg border border-destructive/40 bg-destructive/10 px-3.5 py-2 text-xs text-destructive"
              role="alert"
            >
              {error}
            </div>
          )}
          {/* Overview Card */}
          <div className="space-y-3.5 rounded-xl border border-border bg-card p-5">
            <div className="flex flex-wrap items-center gap-2 text-xs">
              <span className="inline-flex items-center gap-1.5 font-medium text-foreground">
                <span className={`size-2 rounded-full ${statusDotClass(status.tone)}`} />
                {status.summary}
              </span>
              <span
                className={`rounded-md px-1.5 py-0.5 text-[11px] font-medium ${
                  isApp
                    ? 'bg-brand/12 text-brand dark:text-brand-bright'
                    : pkgKind === 'extension'
                      ? 'bg-amber-500/12 text-amber-700 dark:text-amber-300'
                      : 'bg-muted text-foreground/80'
                }`}
              >
                {pluginKindLabel(pkgKind)}
              </span>
              <span className={`rounded-md px-1.5 py-0.5 text-[11px] ${originPillClass(manifest.origin)}`}>
                {pluginOriginLabel(manifest.origin)}
              </span>
              <span className="rounded-md bg-muted px-1.5 py-0.5 text-[11px] text-muted-foreground">
                {categoryLabel(manifest.category)}
              </span>
              {manifest.manifest_file && (
                <span className="rounded-md bg-muted/80 px-1.5 py-0.5 font-mono text-[10.5px] text-muted-foreground">
                  {manifest.manifest_file}
                  {manifest.storage_root ? ` · _ai/${manifest.storage_root}` : ''}
                </span>
              )}
          <span className="rounded-md bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
            v{manifest.version}
          </span>
          {hasNewer && (
            <span className="rounded-md bg-emerald-500/12 px-1.5 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
              有新版 v{latestVersion}
            </span>
          )}
            </div>

            {manifest.description && (
              <p className="text-[13px] leading-6 text-foreground/90">{manifest.description}</p>
            )}

            {showVersionControls && (
              <div
                className={`flex flex-wrap items-center justify-between gap-2.5 rounded-lg border px-3 py-2 text-xs ${
                  hasNewer
                    ? 'border-emerald-500/35 bg-emerald-500/8'
                    : 'border-border/70 bg-muted/20'
                }`}
              >
                <div className="min-w-0 flex-1 space-y-0.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-medium text-foreground">版本与更新</span>
                    <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
                      当前 v{installedVersion}
                    </span>
                    {checkUpdatesMutation.isPending ? (
                      <span className="text-[11px] text-muted-foreground">
                        正在同步{isApp ? '应用商店' : '插件市场'}并检查更新…
                      </span>
                    ) : hasNewer && latestVersion ? (
                      <span className="inline-flex items-center gap-1 rounded bg-emerald-500/15 px-1.5 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
                        <ArrowUpCircle size={11} />
                        <span>发现新版本 v{latestVersion}</span>
                      </span>
                    ) : marketEntry ? (
                      <span className="text-[11px] text-muted-foreground">
                        已是商店最新版本（来源：{marketEntry.source_name}）
                      </span>
                    ) : storeSourceError ? (
                      <span className="text-[11px] text-destructive">{storeSourceError}</span>
                    ) : (
                      <span className="text-[11px] text-muted-foreground">
                        点击右侧检查{isApp ? '应用商店' : '插件市场'}更新
                      </span>
                    )}
                  </div>
                </div>

                <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                  {availableVersions.length > 1 && marketEntry && (
                    <div className="inline-flex items-center gap-1.5">
                      <Select
                        aria-label="选择目标版本"
                        value={selectedVersion}
                        onChange={(e) => setSelectedVersion(e.target.value)}
                        className="h-7 w-auto min-w-[116px] rounded-md border border-border bg-background px-2 font-mono text-[11px] text-foreground"
                      >
                        {availableVersions.map((ver) => (
                          <option key={ver} value={ver}>
                            v{ver}
                            {ver === latestVersion ? ' (最新)' : ''}
                            {ver === installedVersion ? ' (当前)' : ''}
                          </option>
                        ))}
                      </Select>
                      {selectedVersion && selectedVersion !== installedVersion && (
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => installVersionMutation.mutate(selectedVersion)}
                          className="inline-flex h-7 items-center gap-1 rounded-md bg-brand px-2.5 text-[11.5px] font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-50"
                        >
                          {compareVersions(selectedVersion, installedVersion) > 0 ? (
                            <ArrowUpCircle size={12} />
                          ) : (
                            <History size={12} />
                          )}
                          <span>
                            {installVersionMutation.isPending
                              ? '切换中…'
                              : compareVersions(selectedVersion, installedVersion) > 0
                                ? `升级到 v${selectedVersion}`
                                : `回滚到 v${selectedVersion}`}
                          </span>
                        </button>
                      )}
                    </div>
                  )}

                  {availableVersions.length <= 1 && hasNewer && marketEntry && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() =>
                        installVersionMutation.mutate(latestVersion ?? marketEntry.version)
                      }
                      className="inline-flex h-7 items-center gap-1 rounded-md bg-brand px-2.5 text-[11.5px] font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-50"
                    >
                      <ArrowUpCircle size={12} />
                      <span>
                        {installVersionMutation.isPending ? '升级中…' : `升级到 v${latestVersion}`}
                      </span>
                    </button>
                  )}

                  {availableVersions.length <= 1 && rollbackTarget && marketEntry && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => installVersionMutation.mutate(rollbackTarget)}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-[11.5px] font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                    >
                      <History size={12} />
                      <span>
                        {installVersionMutation.isPending ? '回滚中…' : `回滚到 v${rollbackTarget}`}
                      </span>
                    </button>
                  )}

                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => checkUpdatesMutation.mutate()}
                    className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-[11.5px] text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                  >
                    <RefreshCw
                      size={11.5}
                      className={checkUpdatesMutation.isPending ? 'animate-spin' : ''}
                    />
                    <span>{checkUpdatesMutation.isPending ? '检查中…' : '检查更新'}</span>
                  </button>
                </div>
              </div>
            )}

            <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border/70 bg-muted/20 px-3 py-2 text-xs">
              <div>
                <span className="font-medium text-foreground">接入模式运行位置</span>
                <span className="ml-2 text-muted-foreground">
                  {(detailQuery.data?.runtime_location ?? record.runtime_location ?? 'server_proxied') === 'server_proxied'
                    ? '后端走 Server 代理（推荐，零本地依赖）'
                    : '后端跑在客户端本机（直连本机网络 + Sync v1 同步）'}
                </span>
              </div>
              <div className="inline-grid shrink-0 grid-cols-2 gap-0.5 rounded-md border border-border bg-background p-0.5">
                <button
                  type="button"
                  disabled={runtimeLocationMutation.isPending}
                  onClick={() => runtimeLocationMutation.mutate('server_proxied')}
                  className={`rounded px-2 py-0.5 text-[11px] transition-colors ${
                    (detailQuery.data?.runtime_location ?? record.runtime_location ?? 'server_proxied') === 'server_proxied'
                      ? 'bg-muted font-medium text-foreground'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  Server 代理
                </button>
                <button
                  type="button"
                  disabled={runtimeLocationMutation.isPending}
                  onClick={() => runtimeLocationMutation.mutate('client_local')}
                  className={`rounded px-2 py-0.5 text-[11px] transition-colors ${
                    (detailQuery.data?.runtime_location ?? record.runtime_location) === 'client_local'
                      ? 'bg-muted font-medium text-foreground'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  客户端本机
                </button>
              </div>
            </div>

            {status.error && (
              <div
                className="flex items-start gap-2 rounded-lg border border-status-warning/40 bg-status-warning/10 px-3 py-2 text-xs text-foreground"
                role="status"
              >
                <AlertTriangle size={14} className="mt-0.5 shrink-0 text-status-warning" />
                <span className="leading-5">{status.error}</span>
              </div>
            )}

            {isApp && (manifest.has_cli || manifest.has_rpc) && (
              <div className="space-y-2 rounded-lg border border-border/80 bg-muted/25 px-3.5 py-2.5 text-xs">
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-1.5 font-medium text-foreground">
                    <Terminal size={13} className="text-brand dark:text-brand-bright" />
                    <span>Skill + CLI 智能体协同</span>
                    <span className="rounded bg-brand/10 px-1.5 py-0.5 text-[10.5px] font-normal text-brand dark:text-brand-bright">
                      零常驻 MCP 开销
                    </span>
                  </div>
                  <button
                    type="button"
                    onClick={() => {
                      const cmd = `astmora app methods ${manifest.id}`
                      void navigator.clipboard?.writeText(cmd)
                      setCopiedCli(true)
                      window.setTimeout(() => setCopiedCli(false), 1800)
                    }}
                    className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground"
                  >
                    {copiedCli ? <Check size={11} className="text-emerald-500" /> : <Copy size={11} />}
                    <span>{copiedCli ? '已复制' : '复制命令'}</span>
                  </button>
                </div>
                <div className="space-y-1 font-mono text-[11.5px] text-foreground/85">
                  <div className="truncate rounded bg-background/80 px-2.5 py-1">
                    astmora app methods {manifest.id}
                  </div>
                  <div className="truncate rounded bg-background/80 px-2.5 py-1">
                    astmora app call {manifest.id} &lt;method&gt; --json &apos;&#123;&#125;&apos;
                  </div>
                  {manifest.cli_entry && (
                    <div className="truncate rounded bg-background/80 px-2.5 py-1">
                      astmora app run {manifest.id} -- --help
                    </div>
                  )}
                </div>
              </div>
            )}

            {navEntry && (
              <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border/80 bg-muted/30 px-3 py-2.5 text-xs">
                <div className="min-w-0 flex-1 space-y-1">
                  <div className="flex flex-wrap items-center gap-1.5 font-medium text-foreground">
                    <PanelLeft size={13} className="shrink-0 text-muted-foreground" />
                    <span>应用入口与侧栏固定</span>
                    {navEntry.ui_module ? (
                      <span className="rounded bg-emerald-500/12 px-1.5 py-0.5 text-[10.5px] font-medium text-emerald-700 dark:text-emerald-300">
                        原生应用（零 iframe · P2P 缓存）
                      </span>
                    ) : navEntry.html_entry ? (
                      <span className="rounded bg-amber-500/12 px-1.5 py-0.5 text-[10.5px] font-medium text-amber-700 dark:text-amber-300">
                        旧版沙箱（待迁移为原生应用）
                      </span>
                    ) : (
                      <span className="rounded bg-sky-500/12 px-1.5 py-0.5 text-[10.5px] font-medium text-sky-700 dark:text-sky-300">
                        {navEntry.open_mode === 'external'
                          ? '服务应用（外部打开）'
                          : '服务应用'}
                      </span>
                    )}
                    {navEntry.lan_url && (
                      <span className="rounded bg-emerald-500/12 px-1.5 py-0.5 text-[10.5px] font-normal text-emerald-600 dark:text-emerald-300">
                        支持内网直连
                      </span>
                    )}
                  </div>
                  <p className="truncate font-mono text-[11px] text-muted-foreground">
                    {navEntry.ui_module || navEntry.html_entry || navEntry.url}
                  </p>
                  {(navEntry.ui_module || navEntry.html_entry) && (navEntry.bridge_scopes?.length ?? 0) > 0 && (
                    <div className="flex flex-wrap items-center gap-1 pt-0.5">
                      <span className="text-[10.5px] text-muted-foreground">已授权桥接权限：</span>
                      {(navEntry.bridge_scopes ?? []).map((scope) => (
                        <span
                          key={scope}
                          className="rounded border border-border/80 bg-background/80 px-1.5 py-0.5 font-mono text-[10px] text-foreground"
                        >
                          {scope}
                        </span>
                      ))}
                    </div>
                  )}
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  {canVisualEditNav && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => setEditingNavModal(true)}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-[11.5px] text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                    >
                      <Pencil size={11.5} className="text-muted-foreground" />
                      <span>编辑</span>
                    </button>
                  )}
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() =>
                      toggleSidebarVisibilityMutation.mutate(!navEntry.show_in_sidebar)
                    }
                    className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-[11.5px] text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                  >
                    <PanelLeft size={11.5} className="text-muted-foreground" />
                    <span>{navEntry.show_in_sidebar ? '从侧栏隐藏' : '固定到侧栏'}</span>
                  </button>
                  {status.enabled && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={openNavApp}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent bg-background px-2.5 text-[11.5px] font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                    >
                      {navEntry.open_mode === 'external' ? (
                        <ExternalLink size={11.5} />
                      ) : (
                        <AppWindow size={11.5} />
                      )}
                      <span>立即进入</span>
                    </button>
                  )}
                </div>
              </div>
            )}

            {(status.external_links?.length ?? 0) > 0 && !navEntry && (
              <div className="flex flex-wrap gap-2">
                {(status.external_links ?? []).map((link) => (
                  <a
                    key={`${link.label}:${link.url}`}
                    href={link.url}
                    target="_blank"
                    rel="noreferrer"
                    className="inline-flex items-center gap-1.5 rounded-lg border border-border bg-muted/40 px-2.5 py-1 text-xs text-foreground transition-colors hover:bg-muted"
                  >
                    <span>{link.label}</span>
                    <ExternalLink size={11} className="text-muted-foreground" />
                  </a>
                ))}
              </div>
            )}

            {status.credential_saved && (
              <p className="inline-flex items-center gap-1.5 rounded-lg border border-border bg-muted/40 px-2.5 py-1.5 text-[11.5px] text-muted-foreground">
                <ShieldCheck size={13} className="text-status-online" />
                <span>凭据已加密保存于 Vault（{manifest.credential_id}）</span>
              </p>
            )}

            {status.runtime && (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border/80 bg-muted/25 px-3 py-2 text-xs">
                <div className="min-w-0 flex-1 space-y-1">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="font-medium text-foreground">
                      托管运行时 ({status.runtime.kind})
                    </span>
                    <span
                      className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10.5px] font-medium ${
                        status.runtime.state === 'running' || status.runtime.state === 'on_demand'
                          ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                          : status.runtime.state === 'preparing'
                            ? 'bg-sky-500/15 text-sky-700 dark:text-sky-300'
                            : status.runtime.state === 'error'
                              ? 'bg-destructive/15 text-destructive'
                              : 'bg-muted text-muted-foreground'
                      }`}
                    >
                      {status.runtime.state === 'preparing' ? (
                        <RefreshCw size={10} className="animate-spin" />
                      ) : null}
                      <span>
                        {status.runtime.state === 'preparing'
                          ? '准备运行时'
                          : status.runtime.state}
                      </span>
                    </span>
                    {status.runtime.runtime_version ? (
                      <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                        v{status.runtime.runtime_version}
                        {status.runtime.runtime_source === 'managed'
                          ? ' · 托管'
                          : status.runtime.runtime_source === 'bundled'
                            ? ' · 内置'
                            : status.runtime.runtime_source === 'system_legacy'
                              ? ' · 系统兼容'
                              : status.runtime.runtime_source === 'system'
                                ? ' · 系统'
                                : ''}
                      </span>
                    ) : null}
                    {status.runtime.port ? (
                      <span className="font-mono text-[10.5px] text-muted-foreground">
                        127.0.0.1:{status.runtime.port}
                      </span>
                    ) : null}
                    {status.runtime.rpc_available ? (
                      <span className="rounded bg-brand/10 px-1.5 py-0.5 text-[10px] font-medium text-brand dark:text-brand-bright">
                        RPC 就绪
                      </span>
                    ) : null}
                  </div>
                  {status.runtime.state === 'preparing' ? (
                    <div className="space-y-1">
                      <p className="text-[11px] text-sky-700 dark:text-sky-300">
                        {liveRuntimeProgress?.message ||
                          status.runtime.status_message ||
                          '正在首次准备托管运行时，完成后将自动启动服务…'}
                      </p>
                      <div className="h-1.5 w-full max-w-xs overflow-hidden rounded-full bg-muted">
                        <div
                          className="h-full rounded-full bg-sky-500 transition-all duration-300"
                          style={{
                            width: `${Math.max(
                              6,
                              Math.min(
                                100,
                                liveRuntimeProgress?.percent ??
                                  status.runtime.progress_percent ??
                                  10,
                              ),
                            )}%`,
                          }}
                        />
                      </div>
                    </div>
                  ) : null}
                  {status.runtime.error ? (
                    <p className="text-[11px] text-destructive">{status.runtime.error}</p>
                  ) : null}
                </div>
                {status.enabled && status.runtime.kind === 'http_service' && (
                  <button
                    type="button"
                    disabled={
                      restartRuntimeMutation.isPending || status.runtime.state === 'preparing'
                    }
                    onClick={() => restartRuntimeMutation.mutate()}
                    className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-[11.5px] text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                  >
                    <RefreshCw
                      size={11.5}
                      className={restartRuntimeMutation.isPending ? 'animate-spin' : ''}
                    />
                    <span>{status.runtime.state === 'error' ? '重试启动' : '重启服务'}</span>
                  </button>
                )}
              </div>
            )}

            {manifest.origin !== 'external' && (
              <PluginPrivatePublishCard pluginId={manifest.id} pluginEnabled={status.enabled} />
            )}

            {manifest.contributes &&
              ((manifest.contributes.commands?.length ?? 0) > 0 ||
                (manifest.contributes.slash_commands?.length ?? 0) > 0 ||
                (manifest.contributes.workbench_panels?.length ?? 0) > 0 ||
                (manifest.contributes.status_bar?.length ?? 0) > 0 ||
                (manifest.contributes.composer_actions?.length ?? 0) > 0) && (
                <div className="space-y-2 rounded-lg border border-border/80 bg-muted/20 p-3 text-xs">
                  <div className="flex items-center justify-between">
                    <span className="font-medium text-foreground">工作台扩展贡献点</span>
                    <span className="text-[11px] text-muted-foreground">
                      声明式挂载 · 启用后自动生效
                    </span>
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {(manifest.contributes.workbench_panels ?? []).map((panel) => (
                      <button
                        key={`panel:${panel.id}`}
                        type="button"
                        disabled={!status.enabled}
                        onClick={() => {
                          if (window.location.pathname !== '/') {
                            void navigate({ to: '/', search: { agent: '', window: '' } }).then(
                              () => {
                                window.requestAnimationFrame(() =>
                                  dispatchOpenPluginPanel(manifest.id, panel.id),
                                )
                              },
                            )
                          } else {
                            dispatchOpenPluginPanel(manifest.id, panel.id)
                          }
                        }}
                        className="inline-flex items-center gap-1 rounded-md border border-border-accent bg-background px-2 py-1 text-[11px] text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                      >
                        <span>右侧面板：{panel.title}</span>
                      </button>
                    ))}
                    {(manifest.contributes.commands ?? []).map((cmd) => (
                      <button
                        key={`cmd:${cmd.id}`}
                        type="button"
                        disabled={!status.enabled}
                        onClick={() => {
                          void executePluginAction(manifest.id, cmd.action, {
                            navigate: (opts) => navigate(opts as never),
                            plugins: [record],
                          }).catch((err: unknown) => {
                            dispatchPluginToast(
                              err instanceof Error ? err.message : '执行插件命令失败',
                              'error',
                            )
                          })
                        }}
                        className="inline-flex items-center gap-1 rounded-md border border-border bg-background px-2 py-1 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
                      >
                        <span>命令：{cmd.title}</span>
                      </button>
                    ))}
                    {(manifest.contributes.slash_commands ?? []).map((sc) => (
                      <span
                        key={`slash:${sc.name}`}
                        className="inline-flex items-center rounded-md border border-border/70 bg-background/70 px-2 py-1 font-mono text-[11px] text-brand dark:text-brand-bright"
                      >
                        /{sc.name}
                      </span>
                    ))}
                    {(manifest.contributes.status_bar ?? []).map((sb) => (
                      <span
                        key={`sb:${sb.id}`}
                        className="inline-flex items-center rounded-md border border-border/70 bg-background/70 px-2 py-1 text-[11px] text-muted-foreground"
                      >
                        状态栏：{sb.label}
                      </span>
                    ))}
                    {(manifest.contributes.composer_actions ?? []).map((ca) => (
                      <span
                        key={`ca:${ca.id}`}
                        className="inline-flex items-center rounded-md border border-border/70 bg-background/70 px-2 py-1 text-[11px] text-muted-foreground"
                      >
                        输入框按钮：{ca.label}
                      </span>
                    ))}
                  </div>
                </div>
              )}

            {(tools.length > 0 || scripts.length > 0) && (
              <div className="flex flex-wrap gap-3 border-t border-border/60 pt-3 text-[11px]">
                {tools.length > 0 && (
                  <div className="flex flex-wrap items-center gap-1">
                    <Wrench size={11} className="text-muted-foreground" />
                    {tools.map((t) => (
                      <span
                        key={t}
                        className="rounded-md border border-border/80 bg-muted/40 px-1.5 py-0.5 font-mono text-[10.5px] text-muted-foreground"
                      >
                        {t}
                      </span>
                    ))}
                  </div>
                )}
                {scripts.length > 0 && (
                  <div className="flex flex-wrap items-center gap-1">
                    <FileCode2 size={11} className="text-muted-foreground" />
                    {scripts.map((s) => (
                      <span
                        key={s}
                        className="rounded-md border border-border/80 bg-muted/40 px-1.5 py-0.5 font-mono text-[10.5px] text-foreground"
                      >
                        {s}
                      </span>
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>

          {/* Optional Vault-backed Config Form */}
          {configuring && !unsupported && hasConfig && (
            <div className="space-y-3 rounded-xl border border-border bg-background p-5 shadow-[0_1px_2px_rgba(0,0,0,0.03)] dark:bg-card">
              <div className="flex items-center justify-between">
                <h4 className="text-xs font-medium text-foreground">参数与凭据配置</h4>
                <span className="text-[11px] text-muted-foreground">敏感字段自动加密存入 Vault</span>
              </div>
              <div className="grid gap-3 sm:grid-cols-2">
                {manifest.config_schema.map((field) => (
                  <label key={field.key} className="space-y-1 text-xs text-muted-foreground">
                    <span>
                      {field.label}
                      {field.required ? ' *' : ''}
                    </span>
                    {field.field_type === 'boolean' ? (
                      <div className="pt-1">
                        <input
                          type="checkbox"
                          checked={Boolean(formState[field.key])}
                          onChange={(e) =>
                            setFormState((prev) => ({ ...prev, [field.key]: e.target.checked }))
                          }
                          className="size-4 accent-foreground"
                        />
                      </div>
                    ) : field.field_type === 'select' && field.options?.length ? (
                      <Select value={String(formState[field.key] ?? '')}
                      onChange={(e) =>
                        setFormState((prev) => ({ ...prev, [field.key]: e.target.value }))
                      }
                      className="h-8 w-full rounded-lg border border-border-accent bg-background px-2.5 text-xs text-foreground outline-none">{field.options.map((opt) => (
                        <option key={opt.value} value={opt.value}>
                          {opt.label}
                        </option>
                      ))}</Select>
                    ) : (
                      <input
                        type={field.secret ? 'password' : 'text'}
                        value={String(formState[field.key] ?? '')}
                        onChange={(e) =>
                          setFormState((prev) => ({ ...prev, [field.key]: e.target.value }))
                        }
                        placeholder={field.placeholder || (field.secret ? '留空保持不变' : '')}
                        autoComplete="off"
                        spellCheck={false}
                        className="h-8 w-full rounded-lg border border-border-accent bg-background px-2.5 text-xs text-foreground outline-none focus:border-foreground/50"
                      />
                    )}
                  </label>
                ))}
              </div>
              <div className="flex justify-end gap-2 pt-1">
                <button
                  type="button"
                  onClick={() => setConfiguring(false)}
                  className="h-7 rounded-lg border border-border px-3 text-xs text-muted-foreground hover:bg-muted hover:text-foreground"
                >
                  取消
                </button>
                <button
                  type="button"
                  disabled={saveConfigMutation.isPending}
                  onClick={() => saveConfigMutation.mutate()}
                  className="h-7 rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90 disabled:opacity-50"
                >
                  {saveConfigMutation.isPending ? '保存中…' : '保存并启用'}
                </button>
              </div>
            </div>
          )}

          {/* Full SKILL.md Viewer */}
          {manifest.has_skill_doc && (
            <MarkdownDocSection
              title="SKILL.md 技能指导文档"
              icon={<BookOpen size={13} />}
              content={skillBody ?? ''}
              emptyText="(暂无 SKILL.md 正文)"
              loading={detailQuery.isLoading}
              loadingText="正在加载 SKILL.md 详情…"
              error={detailQuery.isError ? (detailQuery.error as Error).message : ''}
              topSlot={
                <PluginExternalSkillSyncBar
                  pluginId={manifest.id}
                  pluginName={manifest.name}
                  description={manifest.description}
                  sourceVersion={installedVersion}
                  skillBody={skillBody}
                  skillLoading={detailQuery.isLoading}
                />
              }
            />
          )}
        </div>
      </div>
      <NavPluginModal
        open={editingNavModal}
        editingPlugin={detailQuery.data ?? record}
        onClose={() => setEditingNavModal(false)}
        onSaved={() => {
          setEditingNavModal(false)
          setError('')
          setNotice('应用配置已更新并同步至左侧导航栏')
        }}
      />
      {isApp ? (
        <PublishAppModal
          open={publishingModal}
          initialApp={detailQuery.data ?? record}
          onClose={() => setPublishingModal(false)}
          onPublished={(res) => {
            setError('')
            setNotice(
              `已发布应用「${res.name}」v${res.version} 到应用商店源「${res.source_name}」（${res.manifest_file}）`,
            )
          }}
        />
      ) : (
        <PublishPluginModal
          open={publishingModal}
          initialPlugin={detailQuery.data ?? record}
          onClose={() => setPublishingModal(false)}
          onPublished={(res) => {
            setError('')
            setNotice(
              `已发布「${res.name}」v${res.version} 到市场源「${res.source_name}」`,
            )
          }}
        />
      )}
    </article>
  )
}
