import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { AppWindow, ExternalLink, LayoutGrid, Pencil, Puzzle, RotateCcw, Settings2 } from 'lucide-react'
import { useCallback, useEffect, useMemo, useState } from 'react'

import {
  APPS_QUERY_KEY,
  DEFAULT_APP_PREFS,
  fetchAppsState,
  getTauriInvoke,
  openExternalUrl,
  resolveWebAppUrl,
  updateAppItem,
  type AppItem,
  type UpsertAppItemInput,
} from '@/components/apps/api'
import { AppTileIcon } from '@/components/apps/app-icon'
import { AppItemModal } from '@/components/apps/app-item-modal'
import { AppWebviewPane, type OpenWebAppTab } from '@/components/apps/app-webview-pane'
import { AppErrorBoundary } from '@/components/error-boundary'
import { fetchPlugins } from '@/components/plugins/api'
import { NavPluginModal } from '@/components/plugins/nav-plugin-modal'
import { PluginAppFramePane } from '@/components/plugins/plugin-app-frame-pane'
import { PluginHtmlSandboxPane } from '@/components/plugins/plugin-html-sandbox-pane'
import { PluginNativeModulePane } from '@/components/plugins/plugin-native-module-pane'
import { SidebarTrigger } from '@/components/ui/sidebar'
import {
  activateSidebarEmbedInstance,
  dropSidebarEmbedInstance,
  entryKeyFromAppRouteSearch,
  findSidebarNavItemByKey,
  parseSidebarEntryKey,
  resetSidebarEmbedPool,
  updateSidebarEmbedInstance,
  useSidebarEmbedPoolState,
  type SidebarAppNavItem,
} from '@/lib/sidebar-nav'
import { registerPageContextOverride } from '@/lib/page-context'
import { useIsTabActive, useTabRouteSearch } from '@/lib/tab-route-context'
import { SPACE_SWITCHED_EVENT } from '@/server-base'

let embedPoolSpaceListenerInstalled = false

function closeNativePanelTab(tabId: string) {
  const invoke = getTauriInvoke()
  if (!invoke) return
  void invoke('desktop_panel_browser', { action: 'close', tabId }).catch(() => {})
}

function ensureEmbedPoolSpaceReset() {
  if (embedPoolSpaceListenerInstalled || typeof window === 'undefined') return
  embedPoolSpaceListenerInstalled = true
  window.addEventListener(SPACE_SWITCHED_EVENT, () => {
    resetSidebarEmbedPool(closeNativePanelTab)
  })
}

function resolveNavItemUrl(
  item: SidebarAppNavItem,
  networkMode: 'auto' | 'lan' | 'wan',
): { url: string; viaLan: boolean } {
  const fakeApp = {
    target: item.url,
    lan_url: item.lanUrl,
  } as Pick<AppItem, 'target' | 'lan_url'>
  return resolveWebAppUrl(fakeApp, networkMode)
}

export function EmbeddedAppScreen() {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const isRouteActive = useIsTabActive()
  const appSearch = useTabRouteSearch('/app')
  const entryKey = entryKeyFromAppRouteSearch(appSearch)
  const poolState = useSidebarEmbedPoolState()
  const [editingPluginModalOpen, setEditingPluginModalOpen] = useState(false)
  const [editingAppModalOpen, setEditingAppModalOpen] = useState(false)

  useEffect(() => {
    ensureEmbedPoolSpaceReset()
  }, [])

  const pluginsQuery = useQuery({
    queryKey: ['plugins'],
    queryFn: fetchPlugins,
    staleTime: 15_000,
    retry: false,
  })
  const appsQuery = useQuery({
    queryKey: APPS_QUERY_KEY,
    queryFn: fetchAppsState,
    staleTime: 15_000,
    retry: false,
  })

  const plugins = pluginsQuery.data?.plugins ?? []
  const appGroups = appsQuery.data?.groups ?? []
  const appItems = appsQuery.data?.items ?? []
  const networkMode = appsQuery.data?.prefs?.network_mode ?? DEFAULT_APP_PREFS.network_mode

  const activeItem = useMemo(
    () => findSidebarNavItemByKey(entryKey, plugins, appItems),
    [appItems, entryKey, plugins],
  )

  const activePluginRecord = useMemo(
    () =>
      activeItem?.source === 'app'
        ? plugins.find((p) => p.manifest.id === activeItem.sourceId) ?? null
        : null,
    [activeItem, plugins],
  )

  const activeAppRecord = useMemo(
    () =>
      activeItem?.source === 'web'
        ? appItems.find((a) => a.id === activeItem.sourceId) ?? null
        : null,
    [activeItem, appItems],
  )

  const handleSaveEditedApp = useCallback(
    async (input: UpsertAppItemInput, editingId?: string) => {
      if (!editingId) return
      await updateAppItem(editingId, input)
      await queryClient.invalidateQueries({ queryKey: APPS_QUERY_KEY })
    },
    [queryClient],
  )

  const resolvedTarget = useMemo(() => {
    if (!activeItem || !activeItem.url) return null
    return resolveNavItemUrl(activeItem, networkMode)
  }, [activeItem, networkMode])

  useEffect(() => {
    if (
      !isRouteActive ||
      !activeItem ||
      activeItem.uiKind === 'html' ||
      activeItem.uiKind === 'native' ||
      activeItem.openMode !== 'external'
    ) {
      return
    }
    return registerPageContextOverride(`embedded-app:${activeItem.entryKey}`, {
      title: activeItem.title,
      subtitle: '外部浏览器导航应用',
      details: activeItem.url ? { '应用网址': activeItem.url } : undefined,
    })
  }, [activeItem, isRouteActive])

  useEffect(() => {
    if (
      !isRouteActive ||
      !activeItem ||
      activeItem.uiKind === 'html' ||
      activeItem.uiKind === 'native' ||
      (activeItem.source === 'app' && activeItem.url.startsWith('/api/plugins/')) ||
      !resolvedTarget ||
      activeItem.openMode !== 'embed'
    ) {
      return
    }
    activateSidebarEmbedInstance(
      {
        entryKey: activeItem.entryKey,
        title: activeItem.title,
        url: resolvedTarget.url,
        viaLan: resolvedTarget.viaLan,
      },
      closeNativePanelTab,
    )
  }, [activeItem, isRouteActive, resolvedTarget])

  // Keep native Tauri panel-browser events synced for sidebar embed tabs (`a900001+`)
  useEffect(() => {
    if (typeof window === 'undefined') return
    const win = window as Window & {
      __TAURI__?: {
        event?: {
          listen?: <T = unknown>(
            event: string,
            cb: (ev: { payload?: T }) => void,
          ) => Promise<() => void>
        }
      }
    }
    const listen = win.__TAURI__?.event?.listen
    if (typeof listen !== 'function') return

    let cancelled = false
    const unlisteners: Array<() => void> = []
    const track = (p: Promise<() => void>) => {
      void p
        .then((un) => {
          if (cancelled) un()
          else unlisteners.push(un)
        })
        .catch(() => {})
    }

    track(
      listen<{
        agentId?: string
        tabId?: string
        url?: string
        title?: string
        canGoBack?: boolean
        canGoForward?: boolean
      }>('panel-browser:navigated', (ev) => {
        if (ev.payload?.agentId) return
        const tid = ev.payload?.tabId
        if (!tid) return
        updateSidebarEmbedInstance(tid, {
          ...(ev.payload?.url ? { url: ev.payload.url } : {}),
          ...(ev.payload?.title ? { title: ev.payload.title } : {}),
          ...(typeof ev.payload?.canGoBack === 'boolean' ? { canGoBack: ev.payload.canGoBack } : {}),
          ...(typeof ev.payload?.canGoForward === 'boolean'
            ? { canGoForward: ev.payload.canGoForward }
            : {}),
        })
      }),
    )

    return () => {
      cancelled = true
      for (const un of unlisteners) un()
    }
  }, [])

  const handleOpenSettings = useCallback(
    (item: SidebarAppNavItem) => {
      if (item.source === 'app') {
        void navigate({
          to: '/apps',
          search: { section: 'workbench', app: item.sourceId },
        })
      } else {
        void navigate({ to: '/apps', search: {} })
      }
    },
    [navigate],
  )

  const handleResetInstance = useCallback(
    (tabId: string) => {
      dropSidebarEmbedInstance(tabId, closeNativePanelTab)
      if (activeItem && resolvedTarget && activeItem.openMode === 'embed') {
        activateSidebarEmbedInstance(
          {
            entryKey: activeItem.entryKey,
            title: activeItem.title,
            url: resolvedTarget.url,
            viaLan: resolvedTarget.viaLan,
          },
          closeNativePanelTab,
        )
      }
    },
    [activeItem, resolvedTarget],
  )

  const handleOpenNewTab = useCallback((url: string) => {
    void openExternalUrl(url).catch(() => {})
  }, [])

  const loading = (pluginsQuery.isLoading || appsQuery.isLoading) && !activeItem
  const parsedKey = parseSidebarEntryKey(entryKey)

  if (loading) {
    return (
      <div className="flex min-h-0 flex-1 flex-col bg-background">
        <div className="flex h-11 shrink-0 items-center gap-2 border-b border-border bg-[var(--panel)]/90 px-3">
          <SidebarTrigger className="size-7 text-muted-foreground hover:bg-accent hover:text-foreground md:hidden" />
          <span className="text-sm font-medium text-muted-foreground">正在加载工作台应用…</span>
        </div>
        <div className="flex flex-1 items-center justify-center text-xs text-muted-foreground">
          正在读取应用配置…
        </div>
      </div>
    )
  }

  if (!activeItem) {
    return (
      <div className="flex min-h-0 flex-1 flex-col bg-background">
        <div className="flex h-11 shrink-0 items-center gap-2 border-b border-border bg-[var(--panel)]/90 px-3">
          <SidebarTrigger className="size-7 text-muted-foreground hover:bg-accent hover:text-foreground md:hidden" />
          <AppWindow size={15} className="text-muted-foreground" />
          <span className="text-sm font-medium text-foreground">工作台应用</span>
        </div>
        <div className="flex flex-1 flex-col items-center justify-center gap-4 p-6 text-center">
          <div className="flex max-w-md flex-col items-center gap-3 rounded-xl border border-dashed border-border bg-card/50 px-8 py-9">
            <span className="inline-flex size-10 items-center justify-center rounded-xl border border-border bg-muted/50 text-muted-foreground">
              <AppWindow size={18} strokeWidth={1.6} />
            </span>
            <div className="space-y-1">
              <p className="text-sm font-medium text-foreground">
                {entryKey ? '该应用已停用或不存在' : '尚未选择工作台应用'}
              </p>
              <p className="text-xs leading-5 text-muted-foreground">
                {parsedKey?.source === 'app'
                  ? `工作台应用「${parsedKey.sourceId}」可能已停用、被卸载或尚未配置有效入口。`
                  : '你可以在「应用中心」安装工作台应用、自建交互应用，或将常用网页固定到左侧导航栏。'}
              </p>
            </div>
            <div className="mt-1 flex flex-wrap items-center justify-center gap-2">
              <button
                type="button"
                onClick={() =>
                  void navigate({
                    to: '/apps',
                    search:
                      parsedKey?.source === 'app'
                        ? { section: 'workbench', app: parsedKey.sourceId }
                        : { view: 'store' },
                  })
                }
                className="inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3.5 text-xs font-medium text-background transition-opacity hover:opacity-90"
              >
                <Puzzle size={13} />
                <span>{parsedKey?.source === 'app' ? '前往应用配置' : '逛应用商店'}</span>
              </button>
              <button
                type="button"
                onClick={() => void navigate({ to: '/apps', search: {} })}
                className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-3.5 text-xs text-foreground transition-colors hover:bg-muted"
              >
                <LayoutGrid size={13} />
                <span>打开应用中心</span>
              </button>
            </div>
          </div>
        </div>
      </div>
    )
  }

  if (activeItem.source === 'app' && activeItem.uiKind === 'native') {
    return (
      <AppErrorBoundary
        scope="plugin"
        label={activeItem.title}
        resetKeys={[activeItem.entryKey, activeItem.uiModule]}
        onOpenSettings={() => handleOpenSettings(activeItem)}
        onGoHome={() => void navigate({ to: '/', search: { agent: '', window: '' } })}
      >
        <PluginNativeModulePane
          pluginId={activeItem.sourceId}
          title={activeItem.title}
          version={activePluginRecord?.manifest.version ?? '1.0.0'}
          uiModule={activeItem.uiModule}
          appChrome={activeItem.appChrome}
          hidden={!isRouteActive}
          leadingChrome={
            <SidebarTrigger className="size-7 shrink-0 text-muted-foreground hover:bg-accent hover:text-foreground md:hidden" />
          }
          appIcon={
            <AppTileIcon
              size="sm"
              item={{
                title: activeItem.title,
                kind: 'web',
                target: '',
                lan_url: '',
                icon_kind: activeItem.iconKind,
                icon_value: activeItem.iconValue,
                accent_color: activeItem.accentColor,
              }}
            />
          }
          onOpenSettings={() => handleOpenSettings(activeItem)}
        />
      </AppErrorBoundary>
    )
  }

  if (activeItem.source === 'app' && activeItem.uiKind === 'html') {
    return (
      <AppErrorBoundary
        scope="plugin"
        label={activeItem.title}
        resetKeys={[activeItem.entryKey]}
        onOpenSettings={() => handleOpenSettings(activeItem)}
        onGoHome={() => void navigate({ to: '/', search: { agent: '', window: '' } })}
      >
        <PluginHtmlSandboxPane
          pluginId={activeItem.sourceId}
          title={activeItem.title}
          version={activePluginRecord?.manifest.version ?? '1.0.0'}
          appChrome={activeItem.appChrome}
          hidden={!isRouteActive}
          canEdit={activePluginRecord?.manifest.origin === 'custom'}
          leadingChrome={
            <SidebarTrigger className="size-7 shrink-0 text-muted-foreground hover:bg-accent hover:text-foreground md:hidden" />
          }
          appIcon={
            <AppTileIcon
              size="sm"
              item={{
                title: activeItem.title,
                kind: 'web',
                target: '',
                lan_url: '',
                icon_kind: activeItem.iconKind,
                icon_value: activeItem.iconValue,
                accent_color: activeItem.accentColor,
              }}
            />
          }
          onEdit={() => setEditingPluginModalOpen(true)}
          onOpenSettings={() => handleOpenSettings(activeItem)}
        />
        <NavPluginModal
          open={editingPluginModalOpen}
          editingPlugin={activePluginRecord}
          onClose={() => setEditingPluginModalOpen(false)}
          onSaved={() => setEditingPluginModalOpen(false)}
        />
      </AppErrorBoundary>
    )
  }

  if (
    activeItem.source === 'app' &&
    activeItem.uiKind === 'url' &&
    activeItem.url.startsWith('/api/plugins/') &&
    activeItem.openMode === 'embed'
  ) {
    return (
      <AppErrorBoundary
        scope="plugin"
        label={activeItem.title}
        resetKeys={[activeItem.entryKey, activeItem.url]}
        onOpenSettings={() => handleOpenSettings(activeItem)}
        onGoHome={() => void navigate({ to: '/', search: { agent: '', window: '' } })}
      >
        <PluginAppFramePane
          pluginId={activeItem.sourceId}
          title={activeItem.title}
          url={activeItem.url}
          appChrome={activeItem.appChrome}
          hidden={!isRouteActive}
          leadingChrome={
            <SidebarTrigger className="size-7 shrink-0 text-muted-foreground hover:bg-accent hover:text-foreground md:hidden" />
          }
          appIcon={
            <AppTileIcon
              size="sm"
              item={{
                title: activeItem.title,
                kind: 'web',
                target: '',
                lan_url: '',
                icon_kind: activeItem.iconKind,
                icon_value: activeItem.iconValue,
                accent_color: activeItem.accentColor,
              }}
            />
          }
          onOpenSettings={() => handleOpenSettings(activeItem)}
        />
      </AppErrorBoundary>
    )
  }

  if (activeItem.openMode === 'external' || !resolvedTarget) {
    const targetUrl = resolvedTarget?.url || activeItem.url
    return (
      <div className="flex min-h-0 flex-1 flex-col bg-background">
        <div className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-border bg-[var(--panel)]/90 px-3">
          <div className="flex min-w-0 items-center gap-2">
            <SidebarTrigger className="size-7 text-muted-foreground hover:bg-accent hover:text-foreground md:hidden" />
            <AppTileIcon
              size="sm"
              item={{
                title: activeItem.title,
                kind: 'web',
                target: activeItem.url,
                lan_url: activeItem.lanUrl,
                icon_kind: activeItem.iconKind,
                icon_value: activeItem.iconValue,
                accent_color: activeItem.accentColor,
              }}
            />
            <span className="truncate text-sm font-medium text-foreground">{activeItem.title}</span>
          </div>
          <button
            type="button"
            onClick={() => handleOpenSettings(activeItem)}
            className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background/70 px-2.5 text-xs text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Settings2 size={12.5} />
            <span>配置</span>
          </button>
        </div>
        <div className="flex flex-1 flex-col items-center justify-center gap-3 p-6 text-center">
          <p className="text-sm font-medium text-foreground">
            「{activeItem.title}」当前配置为外部浏览器打开
          </p>
          {targetUrl && (
            <p className="max-w-lg truncate font-mono text-xs text-muted-foreground">{targetUrl}</p>
          )}
          <div className="mt-1 flex items-center gap-2">
            {targetUrl && (
              <button
                type="button"
                onClick={() => void openExternalUrl(targetUrl).catch(() => {})}
                className="inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3.5 text-xs font-medium text-background hover:opacity-90"
              >
                <ExternalLink size={13} />
                <span>在系统浏览器中打开</span>
              </button>
            )}
            <button
              type="button"
              onClick={() => handleOpenSettings(activeItem)}
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border px-3 text-xs text-foreground hover:bg-muted"
            >
              <Settings2 size={13} />
              <span>改为工作台内嵌</span>
            </button>
          </div>
        </div>
      </div>
    )
  }

  return (
    <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
      {poolState.instances.map((inst) => {
        const isCurrent = inst.entryKey === activeItem.entryKey
        const instMeta =
          isCurrent
            ? activeItem
            : findSidebarNavItemByKey(inst.entryKey, plugins, appItems) ?? activeItem
        const tab: OpenWebAppTab = {
          tabId: inst.tabId,
          cdpTabId: inst.cdpTabId,
          itemId: inst.entryKey,
          title: instMeta.title,
          url: inst.url,
          viaLan: inst.viaLan,
          canGoBack: inst.canGoBack,
          canGoForward: inst.canGoForward,
        }

        return (
          <div
            key={inst.tabId}
            className={isCurrent ? 'flex min-h-0 flex-1 flex-col overflow-hidden' : 'hidden'}
            aria-hidden={!isCurrent}
          >
            <AppWebviewPane
              tab={tab}
              hidden={!isRouteActive || !isCurrent}
              chromeMode={instMeta.appChrome ? 'app' : 'browser'}
              appTitle={instMeta.title}
              homeUrl={inst.initialUrl}
              showCloseButton={false}
              leadingChrome={
                <SidebarTrigger className="size-7 shrink-0 text-muted-foreground hover:bg-accent hover:text-foreground md:hidden" />
              }
              appIcon={
                <AppTileIcon
                  size="sm"
                  item={{
                    title: instMeta.title,
                    kind: 'web',
                    target: instMeta.url,
                    lan_url: instMeta.lanUrl,
                    icon_kind: instMeta.iconKind,
                    icon_value: instMeta.iconValue,
                    accent_color: instMeta.accentColor,
                  }}
                />
              }
              trailingChrome={
                <div className="flex shrink-0 items-center gap-1">
                  <button
                    type="button"
                    onClick={() => handleResetInstance(inst.tabId)}
                    title="释放并重置内嵌实例（省内存 / 强制冷重启）"
                    className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                  >
                    <RotateCcw size={13} />
                  </button>
                  {((instMeta.source === 'app' && activePluginRecord?.manifest.origin === 'custom') ||
                    (instMeta.source === 'web' && activeAppRecord)) && (
                    <button
                      type="button"
                      onClick={() => {
                        if (instMeta.source === 'app') setEditingPluginModalOpen(true)
                        else setEditingAppModalOpen(true)
                      }}
                      title="修改名称、链接、图标或打开方式"
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border/80 bg-background/70 px-2 text-[11.5px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                    >
                      <Pencil size={12} />
                      <span className="hidden lg:inline">编辑</span>
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => handleOpenSettings(instMeta)}
                    title={instMeta.source === 'app' ? '查看应用详情与高级参数' : '在应用中管理'}
                    className="inline-flex h-7 items-center gap-1 rounded-md border border-border/80 bg-background/70 px-2 text-[11.5px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                  >
                    <Settings2 size={12.5} />
                    <span className="hidden xl:inline">
                      {instMeta.source === 'app' ? '应用详情' : '管理'}
                    </span>
                  </button>
                </div>
              }
              onUpdateTab={updateSidebarEmbedInstance}
              onOpenNewTab={handleOpenNewTab}
              onCloseTab={handleResetInstance}
            />
          </div>
        )
      })}

      <NavPluginModal
        open={editingPluginModalOpen}
        editingPlugin={activePluginRecord}
        onClose={() => setEditingPluginModalOpen(false)}
        onSaved={() => setEditingPluginModalOpen(false)}
      />

      <AppItemModal
        open={editingAppModalOpen}
        onOpenChange={setEditingAppModalOpen}
        groups={appGroups}
        editingItem={activeAppRecord}
        onSubmit={handleSaveEditedApp}
      />
    </div>
  )
}
