import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  AppWindow,
  ArrowUpCircle,
  Blocks,
  Bookmark,
  Bot,
  Check,
  Clock,
  Compass,
  ExternalLink,
  FolderPlus,
  Globe,
  Grid2x2,
  LayoutGrid,
  Monitor,
  MoreHorizontal,
  Palette,
  PanelLeft,
  Pencil,
  Pin,
  PinOff,
  Plus,
  Power,
  RefreshCw,
  Rows3,
  Search,
  Settings2,
  Sparkles,
  Store,
  Trash2,
  Wifi,
  X,
} from 'lucide-react'
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type DragEvent,
  type FormEvent,
  type MouseEvent as ReactMouseEvent,
} from 'react'

import {
  APPS_QUERY_KEY,
  createAppGroup,
  createAppItem,
  DEFAULT_APP_PREFS,
  deleteAppGroup,
  deleteAppItem,
  extractDisplayHost,
  fetchAppsState,
  getTauriInvoke,
  isLikelyLanContext,
  isLocalBrowserContext,
  launchLocalDesktopApp,
  openExternalUrl,
  recordAppLaunch,
  reorderAppItems,
  resolveWebAppUrl,
  updateAppGroup,
  updateAppItem,
  updateAppsPrefs,
  WALLPAPER_PRESETS,
  type AppGroup,
  type AppItem,
  type AppNetworkMode,
  type AppPrefs,
  type AppWallpaperId,
  type ReorderItemEntry,
  type UpdatePrefsInput,
  type UpsertAppItemInput,
} from '@/components/apps/api'
import {
  dropAppsWebTab,
  ensureAppsTabsBackgroundSync,
  getAppsTabsState,
  openAppsWebTab,
  setAppsActiveTabId,
  setAppsSelectedGroupId,
  updateAppsWebTab,
  useAppsTabsState,
} from '@/lib/apps-tabs-store'
import { appendBrowserAgentQuery } from '@/lib/apps-cdp-browser'
import { buildBookmarkImportToast } from '@/lib/apps-bookmarks'
import {
  countItemsByAppsSection,
  defaultKindForAppsSection,
  filterGroupsForAppsSection,
  itemMatchesAppsSection,
  readStoredAppsSection,
  writeStoredAppsSection,
  type AppsLaunchpadSection,
} from '@/lib/apps-sections'
import { isPanelActionFailure, panelFailureHint } from '@/lib/panel-action'
import { apiUrl } from '@/server-base'
import { AppTileIcon } from '@/components/apps/app-icon'
import { AppItemModal } from '@/components/apps/app-item-modal'
import { AppStorePane } from '@/components/apps/app-store-pane'
import { HubNetMarketPane } from '@/components/apps/hubnet-market-pane'
import { ContextMenuSurface } from '@/components/ui/context-menu-surface'
import { AppWebviewPane, type OpenWebAppTab } from '@/components/apps/app-webview-pane'
import { BookmarkImportModal } from '@/components/apps/bookmark-import-modal'
import { LocalAppsModal } from '@/components/apps/local-apps-modal'
import {
  APP_STORE_QUERY_KEY,
  WORKBENCH_APPS_QUERY_KEY,
  fetchAppStore,
  fetchWorkbenchApps,
  installAppStoreItem,
  syncAppStore,
  updateWorkbenchAppConfig,
  type AppStoreItem,
} from '@/components/apps/workbench-api'
import { fetchHubMarketApps, type PluginRecord } from '@/components/plugins/api'
import { NavPluginModal } from '@/components/plugins/nav-plugin-modal'
import { PluginDetailPane } from '@/components/plugins/plugin-detail-pane'
import { DomainIconBadge, statusDotClass } from '@/components/plugins/plugin-visuals'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { SidebarTrigger } from '@/components/ui/sidebar'
import { categoryLabel } from '@/lib/categories'
import { appProvidesAgentCapabilities } from '@/lib/plugin-kind'
import { buildWorkbenchAppUpdateMap } from '@/lib/plugin-versions'
import { isLegacyDevicesRoutePath } from '@/lib/settings-tabs'
import { inferPluginIconSpec, makeSidebarEntryKey } from '@/lib/sidebar-nav'
import { useTabRouteSearch } from '@/lib/tab-route-context'

const WEEKDAYS = ['星期日', '星期一', '星期二', '星期三', '星期四', '星期五', '星期六']

function pad2(n: number) {
  return String(Math.max(0, Math.floor(n))).padStart(2, '0')
}

function greetingLabel(hour: number) {
  if (hour >= 5 && hour < 12) return '早安'
  if (hour >= 12 && hour < 18) return '午安'
  return '晚安'
}

function networkModeLabel(mode: AppNetworkMode) {
  if (mode === 'lan') return '内网优先'
  if (mode === 'wan') return '外网优先'
  return isLikelyLanContext() ? '自动 · 内网' : '自动 · 外网'
}

function nextNetworkMode(mode: AppNetworkMode): AppNetworkMode {
  if (mode === 'auto') return 'lan'
  if (mode === 'lan') return 'wan'
  return 'auto'
}

function kindBadgeLabel(item: AppItem, networkMode: AppNetworkMode): { text: string; tone: 'emerald' | 'blue' | 'violet' | 'muted' } | null {
  if (item.kind === 'local') return { text: '本机', tone: 'emerald' }
  if (item.kind === 'route') return { text: '工作台', tone: 'muted' }
  if (item.kind === 'agent') return { text: '智能体', tone: 'violet' }
  if (item.kind === 'web') {
    const resolved = resolveWebAppUrl(item, networkMode)
    if (resolved.viaLan && item.lan_url.trim()) return { text: '内网', tone: 'emerald' }
    if (item.open_mode === 'external') return { text: '外部', tone: 'muted' }
  }
  return null
}

export function AppsScreen() {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const routeSearch = useTabRouteSearch('/apps')

  const stateQuery = useQuery({
    queryKey: APPS_QUERY_KEY,
    queryFn: fetchAppsState,
    staleTime: 15_000,
  })
  const workbenchAppsQuery = useQuery({
    queryKey: WORKBENCH_APPS_QUERY_KEY,
    queryFn: fetchWorkbenchApps,
    staleTime: 15_000,
    retry: false,
  })
  const appStoreQuery = useQuery({
    queryKey: APP_STORE_QUERY_KEY,
    queryFn: fetchAppStore,
    staleTime: 15_000,
    retry: false,
  })

  const groups = useMemo(() => stateQuery.data?.groups ?? [], [stateQuery.data?.groups])
  const items = useMemo(() => stateQuery.data?.items ?? [], [stateQuery.data?.items])
  const prefs: AppPrefs = stateQuery.data?.prefs ?? DEFAULT_APP_PREFS
  const workbenchApps = useMemo(
    () => workbenchAppsQuery.data?.apps ?? [],
    [workbenchAppsQuery.data?.apps],
  )
  const storeAppCount = useMemo(
    () => appStoreQuery.data?.apps?.length ?? 0,
    [appStoreQuery.data?.apps],
  )
  const appUpdateMap = useMemo(
    () => buildWorkbenchAppUpdateMap(workbenchApps, appStoreQuery.data?.apps),
    [appStoreQuery.data?.apps, workbenchApps],
  )
  const updatableAppCount = appUpdateMap.size
  const [checkingAppUpdates, setCheckingAppUpdates] = useState(false)
  const [upgradingAppId, setUpgradingAppId] = useState('')

  const hubMarketQuery = useQuery({
    queryKey: ['hub-market-apps'],
    queryFn: fetchHubMarketApps,
    staleTime: 15_000,
    retry: false,
  })
  const hubMarketApprovedCount = useMemo(
    () => (hubMarketQuery.data?.apps ?? []).filter((a) => a.review_status === 'approved').length,
    [hubMarketQuery.data?.apps],
  )
  const pinnedWebUrls = useMemo(
    () =>
      new Set(
        items
          .flatMap((it) => [it.target?.trim(), it.lan_url?.trim()])
          .filter(Boolean) as string[],
      ),
    [items],
  )

  const [now, setNow] = useState(() => new Date())
  const [search, setSearch] = useState('')
  const [activeView, setActiveView] = useState<'launchpad' | 'store' | 'hubnet'>(() =>
    routeSearch?.view === 'store' ? 'store' : 'launchpad',
  )
  const [storeCategoryFilter, setStoreCategoryFilter] = useState('all')
  const [storeSearch, setStoreSearch] = useState('')
  const [storeAddingSource, setStoreAddingSource] = useState(false)
  const [inspectingAppId, setInspectingAppId] = useState<string>(() => routeSearch?.app ?? '')
  const [customAppModalOpen, setCustomAppModalOpen] = useState(false)
  const [workbenchContextMenu, setWorkbenchContextMenu] = useState<{
    record: PluginRecord
    x: number
    y: number
  } | null>(null)
  const [activeSection, setActiveSectionState] = useState<AppsLaunchpadSection>(() =>
    routeSearch?.section ?? readStoredAppsSection(),
  )
  const { openTabs, activeTabId, selectedGroupId } = useAppsTabsState()
  const setActiveTabId = setAppsActiveTabId
  const setSelectedGroupId = setAppsSelectedGroupId

  const selectSection = useCallback((next: AppsLaunchpadSection) => {
    setActiveSectionState(next)
    writeStoredAppsSection(next)
    setAppsSelectedGroupId('all')
  }, [])

  useEffect(() => {
    ensureAppsTabsBackgroundSync({ getInvoke: getTauriInvoke })
  }, [])

  // Modals & Popovers
  const [itemModalOpen, setItemModalOpen] = useState(false)
  const [editingItem, setEditingItem] = useState<AppItem | null>(null)
  const [modalDefaultGroupId, setModalDefaultGroupId] = useState<string>('')
  const [localModalOpen, setLocalModalOpen] = useState(false)
  const [bookmarkModalOpen, setBookmarkModalOpen] = useState(false)
  const [appearanceOpen, setAppearanceOpen] = useState(false)
  const [groupModal, setGroupModal] = useState<{ open: boolean; editing: AppGroup | null }>({
    open: false,
    editing: null,
  })
  const [groupNameDraft, setGroupNameDraft] = useState('')
  const [groupSaving, setGroupSaving] = useState(false)
  const [customWallpaperDraft, setCustomWallpaperDraft] = useState('')

  // Context menu
  const [contextMenu, setContextMenu] = useState<{
    item: AppItem
    x: number
    y: number
  } | null>(null)

  // Drag & drop
  const [draggingItemId, setDraggingItemId] = useState<string | null>(null)
  const [dragOverTarget, setDragOverTarget] = useState<string | null>(null)

  // Toast feedback
  const [toast, setToast] = useState<{ message: string; isError: boolean } | null>(null)
  const toastTimerRef = useRef<number | null>(null)
  const searchInputRef = useRef<HTMLInputElement | null>(null)
  const appearanceRef = useRef<HTMLDivElement | null>(null)
  const handledLaunchParamRef = useRef<string>('')

  const showToast = useCallback((message: string, isError = false) => {
    setToast({ message, isError })
    if (toastTimerRef.current) window.clearTimeout(toastTimerRef.current)
    toastTimerRef.current = window.setTimeout(() => setToast(null), isError ? 4200 : 2600)
  }, [])

  useEffect(() => {
    return () => {
      if (toastTimerRef.current) window.clearTimeout(toastTimerRef.current)
    }
  }, [])

  // Live clock tick (only needs 15s cadence for HH:MM)
  useEffect(() => {
    const timer = window.setInterval(() => setNow(new Date()), 15_000)
    return () => window.clearInterval(timer)
  }, [])

  // Keyboard "/" focuses search on launchpad; Esc closes popovers
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setContextMenu(null)
        setWorkbenchContextMenu(null)
        setAppearanceOpen(false)
        setInspectingAppId('')
        return
      }
      if (
        e.key === '/' &&
        activeTabId === 'launchpad' &&
        activeView === 'launchpad' &&
        !inspectingAppId &&
        !customAppModalOpen &&
        !itemModalOpen &&
        !localModalOpen &&
        !bookmarkModalOpen &&
        !groupModal.open &&
        !(e.target instanceof HTMLInputElement) &&
        !(e.target instanceof HTMLTextAreaElement) &&
        !(e.target instanceof HTMLSelectElement)
      ) {
        e.preventDefault()
        searchInputRef.current?.focus()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [activeTabId, groupModal.open, itemModalOpen, localModalOpen])

  // Close appearance popover on outside click (context menu manages its own portal dismissal)
  useEffect(() => {
    if (!appearanceOpen) return
    const onPointerDown = (e: PointerEvent) => {
      if (appearanceRef.current && !appearanceRef.current.contains(e.target as Node)) {
        setAppearanceOpen(false)
      }
    }
    window.addEventListener('pointerdown', onPointerDown)
    return () => window.removeEventListener('pointerdown', onPointerDown)
  }, [appearanceOpen])

  // Sync custom wallpaper draft when opening appearance popover
  useEffect(() => {
    if (appearanceOpen) {
      setCustomWallpaperDraft(prefs.wallpaper_url || '')
    }
  }, [appearanceOpen, prefs.wallpaper_url])

  // Honor ?group=<id> route param if provided
  useEffect(() => {
    if (routeSearch?.group && groups.some((g) => g.id === routeSearch.group)) {
      const targetGroup = routeSearch.group
      const hasInCurrentSection = items.some(
        (it) => it.group_id === targetGroup && itemMatchesAppsSection(it.kind, activeSection),
      )
      if (activeSection !== 'all' && !hasInCurrentSection) {
        setActiveSectionState('all')
        writeStoredAppsSection('all')
      }
      setSelectedGroupId(targetGroup)
    }
  }, [activeSection, groups, items, routeSearch?.group, setSelectedGroupId])

  const refreshState = useCallback(async () => {
    await queryClient.invalidateQueries({ queryKey: APPS_QUERY_KEY })
  }, [queryClient])

  const patchPrefs = useCallback(
    async (patch: UpdatePrefsInput) => {
      queryClient.setQueryData(APPS_QUERY_KEY, (prev: typeof stateQuery.data) => {
        if (!prev) return prev
        return { ...prev, prefs: { ...prev.prefs, ...patch } }
      })
      try {
        const next = await updateAppsPrefs(patch)
        queryClient.setQueryData(APPS_QUERY_KEY, (prev: typeof stateQuery.data) =>
          prev ? { ...prev, prefs: next } : prev,
        )
      } catch (err) {
        showToast(err instanceof Error ? err.message : '保存偏好失败', true)
        void refreshState()
      }
    },
    [queryClient, refreshState, showToast],
  )

  const openWebTab = useCallback(
    (opts: {
      itemId?: string
      title: string
      url: string
      viaLan: boolean
      iconMeta?: OpenWebAppTab['iconMeta']
    }) => {
      openAppsWebTab(opts)
    },
    [],
  )

  const closeWebTab = useCallback(
    (tabId: string) => {
      const invoke = getTauriInvoke()
      const dropTabUi = () => {
        dropAppsWebTab(tabId)
      }
      if (invoke) {
        const closing = getAppsTabsState().openTabs.find((t) => t.tabId === tabId)
        if (closing?.cdpTabId) {
          void fetch(
            apiUrl(appendBrowserAgentQuery(`/api/browser/tabs/${encodeURIComponent(closing.cdpTabId)}`)),
            { method: 'DELETE' },
          ).catch(() => {})
        }
        // Only drop the UI tab once the backend confirms the native view is really closed
        // (or already gone); a failed close would otherwise diverge from the live WebView.
        void invoke('desktop_panel_browser', { action: 'close', tabId })
          .then((result: unknown) => {
            if (isPanelActionFailure(result) && result.code !== 'tab_gone') {
              showToast(panelFailureHint(result, '关闭标签页失败，请重试'), true)
              return
            }
            dropTabUi()
          })
          .catch(() => dropTabUi())
      } else {
        const closing = getAppsTabsState().openTabs.find((t) => t.tabId === tabId)
        if (closing?.cdpTabId) {
          void fetch(
            apiUrl(appendBrowserAgentQuery(`/api/browser/tabs/${encodeURIComponent(closing.cdpTabId)}`)),
            { method: 'DELETE' },
          ).catch(() => {})
        }
        dropTabUi()
      }
    },
    [showToast],
  )

  const updateWebTab = useCallback(
    (
      tabId: string,
      patch: {
        url?: string
        title?: string
        canGoBack?: boolean
        canGoForward?: boolean
        cdpTabId?: string
      },
    ) => {
      updateAppsWebTab(tabId, patch)
    },
    [],
  )

  const handleOpenNewTabFromWebview = useCallback(
    (url: string, title?: string) => {
      openWebTab({
        title: title || extractDisplayHost(url),
        url,
        viaLan: false,
      })
    },
    [openWebTab],
  )

  const launchItem = useCallback(
    async (item: AppItem, forceMode?: 'embed' | 'external') => {
      void recordAppLaunch(item.id)
      if (item.kind === 'route') {
        const path = item.target.trim() || '/home'
        if (path === '/files') {
          void navigate({ to: '/files', search: { path: '', client: '' } })
        } else if (path === '/contacts') {
          void navigate({ to: '/contacts', search: { agent: '' } })
        } else if (path === '/plugins') {
          void navigate({ to: '/plugins', search: {} })
        } else if (path === '/library') {
          void navigate({ to: '/library' })
        } else if (isLegacyDevicesRoutePath(path)) {
          void navigate({ to: '/settings', search: { tab: 'devices' } })
        } else if (path === '/triggers') {
          void navigate({ to: '/triggers' })
        } else if (path === '/credentials') {
          void navigate({ to: '/credentials' })
        } else if (path === '/settings') {
          void navigate({ to: '/settings' })
        } else {
          void navigate({ to: '/home' })
        }
        return
      }

      if (item.kind === 'agent') {
        void navigate({ to: '/', search: { agent: item.target.trim(), window: '' } })
        return
      }

      if (item.kind === 'local') {
        try {
          const launched = await launchLocalDesktopApp(item.target)
          showToast(`已启动本机应用：${item.title || launched}`)
        } catch (err) {
          showToast(
            err instanceof Error
              ? err.message
              : `启动「${item.title}」失败，请确认本机已安装或通过「扫描本机」重新添加`,
            true,
          )
        }
        return
      }

      // web item
      const { url, viaLan } = resolveWebAppUrl(item, prefs.network_mode)
      if (!url) {
        showToast('该应用尚未配置有效网址', true)
        return
      }
      const mode = forceMode ?? item.open_mode
      if (mode === 'external') {
        try {
          await openExternalUrl(url)
        } catch (err) {
          showToast(err instanceof Error ? err.message : '打开外部浏览器失败', true)
        }
        return
      }
      openWebTab({
        itemId: item.id,
        title: item.title,
        url,
        viaLan,
        iconMeta: item,
      })
    },
    [navigate, openWebTab, prefs.network_mode, showToast],
  )

  // Sync route search intents (`view=store`, `section=...`, `app=<id>`, `create=app`)
  useEffect(() => {
    let consumed = false
    if (routeSearch?.view === 'store') {
      setActiveTabId('launchpad')
      setActiveView('store')
      consumed = true
    } else if (routeSearch?.view === 'launchpad') {
      setActiveTabId('launchpad')
      setActiveView('launchpad')
      consumed = true
    }
    if (routeSearch?.section) {
      setActiveTabId('launchpad')
      setActiveView('launchpad')
      selectSection(routeSearch.section)
      consumed = true
    }
    if (routeSearch?.app) {
      setActiveTabId('launchpad')
      setActiveView('launchpad')
      setInspectingAppId(routeSearch.app)
      consumed = true
    }
    if (routeSearch?.create === 'app') {
      setActiveTabId('launchpad')
      setActiveView('launchpad')
      setCustomAppModalOpen(true)
      consumed = true
    }
    if (consumed) {
      void navigate({ to: '/apps', search: {}, replace: true })
    }
  }, [
    navigate,
    routeSearch?.app,
    routeSearch?.create,
    routeSearch?.section,
    routeSearch?.view,
    selectSection,
    setActiveTabId,
  ])

  const openWorkbenchApp = useCallback(
    (rec: PluginRecord) => {
      const nav = rec.status.nav_entry
      if (!rec.status.enabled || !nav) {
        setInspectingAppId(rec.manifest.id)
        return
      }
      if (nav.open_mode === 'external' && nav.url) {
        void openExternalUrl(nav.url).catch((err) => {
          showToast(err instanceof Error ? err.message : '打开外部应用失败', true)
        })
        return
      }
      void navigate({
        to: '/ext',
        search: { id: makeSidebarEntryKey('plugin', rec.manifest.id) },
      })
    },
    [navigate, showToast],
  )

  const handleToggleWorkbenchSidebarPin = useCallback(
    async (rec: PluginRecord) => {
      const nav = rec.status.nav_entry
      if (!nav) return
      const next = !nav.show_in_sidebar
      try {
        await updateWorkbenchAppConfig(rec.manifest.id, {
          values: { nav_show_in_sidebar: next },
        })
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: WORKBENCH_APPS_QUERY_KEY }),
          queryClient.invalidateQueries({ queryKey: ['plugins'] }),
        ])
        showToast(
          next
            ? `已将「${rec.manifest.name}」固定到左侧导航栏`
            : `已从左侧导航栏隐藏「${rec.manifest.name}」`,
        )
      } catch (err) {
        showToast(err instanceof Error ? err.message : '操作失败', true)
      }
    },
    [queryClient, showToast],
  )

  const handleToggleWorkbenchEnabled = useCallback(
    async (rec: PluginRecord) => {
      const next = !rec.status.enabled
      try {
        await updateWorkbenchAppConfig(rec.manifest.id, { enabled: next, values: {} })
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: WORKBENCH_APPS_QUERY_KEY }),
          queryClient.invalidateQueries({ queryKey: ['plugins'] }),
          queryClient.invalidateQueries({ queryKey: ['capability-catalog'] }),
        ])
        showToast(next ? `已启用「${rec.manifest.name}」` : `已停用「${rec.manifest.name}」`)
      } catch (err) {
        showToast(err instanceof Error ? err.message : '切换应用状态失败', true)
      }
    },
    [queryClient, showToast],
  )

  const handleCheckAppUpdates = useCallback(async () => {
    if (checkingAppUpdates) return
    setCheckingAppUpdates(true)
    try {
      const res = await syncAppStore()
      queryClient.setQueryData(APP_STORE_QUERY_KEY, res)
      await queryClient.invalidateQueries({ queryKey: WORKBENCH_APPS_QUERY_KEY })
      const updates = buildWorkbenchAppUpdateMap(workbenchApps, res.apps)
      if (updates.size > 0) {
        showToast(`发现 ${updates.size} 个工作台应用有新版本可升级`)
      } else {
        const errSrc = res.sources.find((s) => Boolean(s.last_error))
        if (errSrc && res.apps.length === 0) {
          showToast(`检查更新失败：${errSrc.name} — ${errSrc.last_error}`, true)
        } else {
          showToast('全部工作台应用均为最新版本')
        }
      }
    } catch (err) {
      showToast(err instanceof Error ? `检查更新失败：${err.message}` : '检查更新失败', true)
    } finally {
      setCheckingAppUpdates(false)
    }
  }, [checkingAppUpdates, queryClient, showToast, workbenchApps])

  const handleUpgradeWorkbenchApp = useCallback(
    async (rec: PluginRecord, storeItem: AppStoreItem) => {
      if (upgradingAppId) return
      setUpgradingAppId(rec.manifest.id)
      try {
        const res = await installAppStoreItem({
          source_id: storeItem.source_id,
          id: rec.manifest.id,
          version: storeItem.version,
        })
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: WORKBENCH_APPS_QUERY_KEY }),
          queryClient.invalidateQueries({ queryKey: APP_STORE_QUERY_KEY }),
          queryClient.invalidateQueries({ queryKey: ['plugins'] }),
          queryClient.invalidateQueries({ queryKey: ['capability-catalog'] }),
        ])
        showToast(`已将「${rec.manifest.name}」升级至 v${res.version}`)
      } catch (err) {
        showToast(err instanceof Error ? `升级失败：${err.message}` : '升级应用失败', true)
      } finally {
        setUpgradingAppId('')
      }
    },
    [queryClient, showToast, upgradingAppId],
  )

  // Auto-launch when navigated via /apps?launch=<id> (e.g. from Ctrl+K Command Menu or /home)
  useEffect(() => {
    const launchId = routeSearch?.launch?.trim()
    if (!launchId || handledLaunchParamRef.current === launchId || items.length === 0) return
    const target = items.find((it) => it.id === launchId)
    if (!target) return
    handledLaunchParamRef.current = launchId
    void launchItem(target)
    void navigate({ to: '/apps', search: {}, replace: true })
  }, [items, launchItem, navigate, routeSearch?.launch])

  const handleSaveItem = async (input: UpsertAppItemInput, editingId?: string) => {
    if (editingId) {
      await updateAppItem(editingId, input)
      showToast(`已更新：${input.title}`)
    } else {
      await createAppItem(input)
      showToast(`已添加：${input.title}`)
    }
    await refreshState()
  }

  const handleDeleteItem = async (item: AppItem) => {
    try {
      await deleteAppItem(item.id)
      const matchedTab = openTabs.find((t) => t.itemId === item.id)
      if (matchedTab) closeWebTab(matchedTab.tabId)
      showToast(`已删除：${item.title}`)
      await refreshState()
    } catch (err) {
      showToast(err instanceof Error ? err.message : '删除失败', true)
    }
  }

  const handleTogglePin = async (item: AppItem) => {
    try {
      await updateAppItem(item.id, {
        group_id: item.group_id,
        title: item.title,
        target: item.target,
        pinned: !item.pinned,
      })
      showToast(item.pinned ? `已取消置顶：${item.title}` : `已置顶到顶部常用栏：${item.title}`)
      await refreshState()
    } catch (err) {
      showToast(err instanceof Error ? err.message : '操作失败', true)
    }
  }

  const handleToggleSidebarPin = async (item: AppItem) => {
    try {
      const next = !item.pin_to_sidebar
      await updateAppItem(item.id, { pin_to_sidebar: next })
      showToast(next ? `已将「${item.title}」固定到左侧导航栏` : `已从左侧导航栏移除「${item.title}」`)
      await refreshState()
    } catch (err) {
      showToast(err instanceof Error ? err.message : '操作失败', true)
    }
  }

  const handleOpenGroupModal = (editing: AppGroup | null) => {
    setGroupNameDraft(editing?.name ?? '')
    setGroupModal({ open: true, editing })
  }

  const handleSaveGroup = async (e: FormEvent) => {
    e.preventDefault()
    const clean = groupNameDraft.trim()
    if (!clean) return
    setGroupSaving(true)
    try {
      if (groupModal.editing) {
        await updateAppGroup(groupModal.editing.id, { name: clean })
        showToast(`已重命名分组：${clean}`)
      } else {
        await createAppGroup({ name: clean })
        showToast(`已创建分组：${clean}`)
      }
      setGroupModal({ open: false, editing: null })
      await refreshState()
    } catch (err) {
      showToast(err instanceof Error ? err.message : '保存分组失败', true)
    } finally {
      setGroupSaving(false)
    }
  }

  const handleDeleteGroup = async (group: AppGroup) => {
    if (groups.length <= 1) {
      showToast('至少需要保留一个分组', true)
      return
    }
    try {
      await deleteAppGroup(group.id)
      if (selectedGroupId === group.id) setSelectedGroupId('all')
      showToast(`已删除分组「${group.name}」，原有应用已自动迁移`)
      await refreshState()
    } catch (err) {
      showToast(err instanceof Error ? err.message : '删除分组失败', true)
    }
  }

  // Drag & drop reordering (within or across groups)
  const commitItemDrop = async (dragId: string, targetGroupId: string, beforeItemId?: string) => {
    const dragged = items.find((i) => i.id === dragId)
    if (!dragged) return
    if (beforeItemId && beforeItemId === dragId) return

    const entries: ReorderItemEntry[] = []
    const affectedGroups = new Set([dragged.group_id, targetGroupId])

    for (const gid of affectedGroups) {
      const groupItems = items
        .filter((i) => i.group_id === gid && i.id !== dragId)
        .sort((a, b) => a.sort_order - b.sort_order)

      if (gid === targetGroupId) {
        const insertIdx = beforeItemId
          ? groupItems.findIndex((i) => i.id === beforeItemId)
          : groupItems.length
        const pos = insertIdx < 0 ? groupItems.length : insertIdx
        groupItems.splice(pos, 0, { ...dragged, group_id: targetGroupId })
      }

      groupItems.forEach((entry, idx) => {
        entries.push({ id: entry.id, group_id: gid, sort_order: idx })
      })
    }

    // Optimistic UI update
    const entryMap = new Map(entries.map((e) => [e.id, e]))
    queryClient.setQueryData(APPS_QUERY_KEY, (prev: typeof stateQuery.data) => {
      if (!prev) return prev
      const nextItems = prev.items
        .map((it) => {
          const upd = entryMap.get(it.id)
          return upd ? { ...it, group_id: upd.group_id, sort_order: upd.sort_order } : it
        })
        .sort((a, b) => a.sort_order - b.sort_order)
      return { ...prev, items: nextItems }
    })

    try {
      await reorderAppItems(entries)
    } catch (err) {
      showToast(err instanceof Error ? err.message : '保存排序失败', true)
      void refreshState()
    }
  }

  const handleCardDragStart = (e: DragEvent, item: AppItem) => {
    setDraggingItemId(item.id)
    e.dataTransfer.effectAllowed = 'move'
    e.dataTransfer.setData('text/plain', item.id)
  }

  const handleCardDragOver = (e: DragEvent, targetKey: string) => {
    if (!draggingItemId) return
    e.preventDefault()
    e.dataTransfer.dropEffect = 'move'
    if (dragOverTarget !== targetKey) setDragOverTarget(targetKey)
  }

  const handleCardDrop = (e: DragEvent, targetGroupId: string, beforeItemId?: string) => {
    e.preventDefault()
    const dragId = draggingItemId || e.dataTransfer.getData('text/plain')
    setDraggingItemId(null)
    setDragOverTarget(null)
    if (dragId) {
      void commitItemDrop(dragId, targetGroupId, beforeItemId)
    }
  }

  const openContextMenuAt = (e: ReactMouseEvent, item: AppItem) => {
    e.preventDefault()
    e.stopPropagation()
    setContextMenu({ item, x: e.clientX, y: e.clientY })
  }

  // Filtered lists
  const searchNorm = search.trim().toLowerCase()
  const sectionCounts = useMemo(
    () => countItemsByAppsSection(items, workbenchApps.length),
    [items, workbenchApps.length],
  )

  const filteredWorkbenchApps = useMemo(() => {
    if (!searchNorm) return workbenchApps
    return workbenchApps.filter(
      (rec) =>
        rec.manifest.id.toLowerCase().includes(searchNorm) ||
        rec.manifest.name.toLowerCase().includes(searchNorm) ||
        rec.manifest.description.toLowerCase().includes(searchNorm) ||
        (rec.status.nav_entry?.title ?? '').toLowerCase().includes(searchNorm),
    )
  }, [searchNorm, workbenchApps])

  const inspectedWorkbenchApp = useMemo(
    () =>
      inspectingAppId
        ? workbenchApps.find((p) => p.manifest.id === inspectingAppId) ?? null
        : null,
    [inspectingAppId, workbenchApps],
  )

  const sectionItems = useMemo(
    () => items.filter((it) => itemMatchesAppsSection(it.kind, activeSection)),
    [activeSection, items],
  )

  const sectionGroups = useMemo(
    () => filterGroupsForAppsSection(groups, items, activeSection),
    [activeSection, groups, items],
  )

  useEffect(() => {
    if (
      selectedGroupId !== 'all' &&
      sectionGroups.length > 0 &&
      !sectionGroups.some((g) => g.id === selectedGroupId)
    ) {
      setSelectedGroupId('all')
    }
  }, [sectionGroups, selectedGroupId, setSelectedGroupId])

  const filteredItems = useMemo(() => {
    if (!searchNorm) return sectionItems
    return sectionItems.filter(
      (it) =>
        it.title.toLowerCase().includes(searchNorm) ||
        it.subtitle.toLowerCase().includes(searchNorm) ||
        it.target.toLowerCase().includes(searchNorm) ||
        it.lan_url.toLowerCase().includes(searchNorm),
    )
  }, [searchNorm, sectionItems])

  const crossSectionMatchCount = useMemo(() => {
    if (!searchNorm || activeSection === 'all') return 0
    const appMatches =
      activeSection !== 'workbench' ? filteredWorkbenchApps.length : 0
    const itemMatches = items.filter(
      (it) =>
        !itemMatchesAppsSection(it.kind, activeSection) &&
        (it.title.toLowerCase().includes(searchNorm) ||
          it.subtitle.toLowerCase().includes(searchNorm) ||
          it.target.toLowerCase().includes(searchNorm) ||
          it.lan_url.toLowerCase().includes(searchNorm)),
    ).length
    return appMatches + itemMatches
  }, [activeSection, filteredWorkbenchApps.length, items, searchNorm])

  const pinnedItems = useMemo(
    () =>
      sectionItems
        .filter((it) => it.pinned)
        .sort((a, b) => a.sort_order - b.sort_order),
    [sectionItems],
  )

  const visibleGroups = useMemo(() => {
    const base =
      selectedGroupId === 'all'
        ? sectionGroups
        : sectionGroups.filter((g) => g.id === selectedGroupId)
    if (!searchNorm) return base
    return base.filter((g) => filteredItems.some((it) => it.group_id === g.id))
  }, [filteredItems, searchNorm, sectionGroups, selectedGroupId])

  const activeWebTab = useMemo(
    () => openTabs.find((t) => t.tabId === activeTabId) ?? null,
    [activeTabId, openTabs],
  )

  const anyOverlayOpen =
    itemModalOpen ||
    localModalOpen ||
    bookmarkModalOpen ||
    groupModal.open ||
    appearanceOpen ||
    customAppModalOpen ||
    Boolean(inspectedWorkbenchApp) ||
    contextMenu !== null ||
    workbenchContextMenu !== null

  const canScanLocal = isLocalBrowserContext()
  const activeWallpaperPreset = WALLPAPER_PRESETS.find((w) => w.id === prefs.wallpaper)
  const hasCustomWallpaper = prefs.wallpaper === 'custom' && Boolean(prefs.wallpaper_url.trim())
  const hasAnyWallpaper =
    (prefs.wallpaper !== 'none' && Boolean(activeWallpaperPreset?.background)) || hasCustomWallpaper

  const cardSurfaceStyle: CSSProperties | undefined = hasAnyWallpaper
    ? {
        backgroundColor: `color-mix(in srgb, var(--card) ${Math.max(45, Math.min(100, prefs.card_opacity))}%, transparent)`,
        backdropFilter: 'blur(12px)',
      }
    : undefined

  return (
    <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
      {/* Flush h-11 top bar (matches Astmora workbench seam) */}
      <header className="z-20 flex h-11 shrink-0 items-center justify-between gap-2 border-b border-border bg-[var(--panel)]/95 px-3">
        {/* Left: Mobile trigger + Launchpad tab + Open Web App tabs */}
        <div className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto no-scrollbar">
          <SidebarTrigger className="size-7 shrink-0 text-muted-foreground hover:bg-accent hover:text-foreground md:hidden" />

          <button
            type="button"
            onClick={() => {
              setActiveTabId('launchpad')
              setActiveView('launchpad')
            }}
            className={`inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md px-2.5 text-[12.5px] font-medium transition-colors ${
              activeTabId === 'launchpad' && activeView === 'launchpad'
                ? 'bg-accent text-foreground'
                : 'text-muted-foreground hover:bg-accent/60 hover:text-foreground'
            }`}
          >
            <LayoutGrid size={14} strokeWidth={1.75} />
            <span>应用</span>
            {sectionCounts.all > 0 && activeTabId === 'launchpad' && activeView === 'launchpad' && (
              <span className="text-[11px] font-normal text-muted-foreground tabular-nums">
                {sectionCounts.all}
              </span>
            )}
          </button>

          <button
            type="button"
            onClick={() => {
              setActiveTabId('launchpad')
              setActiveView('store')
            }}
            className={`inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md px-2.5 text-[12.5px] font-medium transition-colors ${
              activeTabId === 'launchpad' && activeView === 'store'
                ? 'bg-accent text-foreground'
                : 'text-muted-foreground hover:bg-accent/60 hover:text-foreground'
            }`}
          >
            <Store size={13.5} strokeWidth={1.75} />
            <span>应用商店</span>
            {updatableAppCount > 0 ? (
              <span className="inline-flex items-center gap-0.5 rounded-full bg-emerald-500/15 px-1.5 py-0.5 text-[10.5px] leading-none font-medium text-emerald-700 tabular-nums dark:text-emerald-300">
                <ArrowUpCircle size={10} />
                <span>{updatableAppCount} 可更新</span>
              </span>
            ) : storeAppCount > 0 ? (
              <span className="text-[11px] font-normal text-muted-foreground tabular-nums">
                {storeAppCount}
              </span>
            ) : null}
          </button>

          <button
            type="button"
            onClick={() => {
              setActiveTabId('launchpad')
              setActiveView('hubnet')
            }}
            className={`inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md px-2.5 text-[12.5px] font-medium transition-colors ${
              activeTabId === 'launchpad' && activeView === 'hubnet'
                ? 'bg-accent text-foreground'
                : 'text-muted-foreground hover:bg-accent/60 hover:text-foreground'
            }`}
          >
            <Globe size={13.5} strokeWidth={1.75} />
            <span>在线应用</span>
            {hubMarketApprovedCount > 0 && (
              <span className="text-[11px] font-normal text-muted-foreground tabular-nums">
                {hubMarketApprovedCount}
              </span>
            )}
          </button>

          {openTabs.length > 0 && <div className="mx-1 h-4 w-px shrink-0 bg-border" />}

          {openTabs.map((tab) => {
            const active = activeTabId === tab.tabId
            return (
              <div
                key={tab.tabId}
                onMouseDown={(e) => {
                  if (e.button === 1) {
                    e.preventDefault()
                    closeWebTab(tab.tabId)
                  }
                }}
                className={`group inline-flex h-7 max-w-[180px] shrink-0 items-center gap-1.5 rounded-md border px-2 text-[12px] transition-colors ${
                  active
                    ? 'border-border-accent bg-background text-foreground shadow-2xs'
                    : 'border-transparent bg-transparent text-muted-foreground hover:bg-accent/60 hover:text-foreground'
                }`}
              >
                <button
                  type="button"
                  onClick={() => setActiveTabId(tab.tabId)}
                  className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
                >
                  <Globe size={12} className="shrink-0 opacity-75" />
                  <span className="truncate">{tab.title}</span>
                </button>
                <button
                  type="button"
                  aria-label={`关闭 ${tab.title}`}
                  onClick={(e) => {
                    e.stopPropagation()
                    closeWebTab(tab.tabId)
                  }}
                  className="inline-flex size-4 shrink-0 items-center justify-center rounded text-muted-foreground/80 opacity-70 transition-opacity hover:bg-accent hover:text-foreground group-hover:opacity-100"
                >
                  <X size={11} />
                </button>
              </div>
            )
          })}
        </div>

        {/* Right: Launchpad controls */}
        <div className="flex shrink-0 items-center gap-1.5">
          {activeTabId === 'launchpad' && activeView === 'launchpad' && (
            <>
              <div className="relative hidden w-44 sm:block lg:w-56">
                <Search
                  size={13}
                  className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground"
                />
                <input
                  ref={searchInputRef}
                  type="text"
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder="搜索应用或网址 (/)"
                  className="h-7 w-full rounded-md border border-border/80 bg-background/80 pr-6 pl-7 text-[12px] text-foreground outline-none transition-colors placeholder:text-muted-foreground/80 focus:border-border-accent"
                />
                {search && (
                  <button
                    type="button"
                    onClick={() => setSearch('')}
                    aria-label="清空搜索"
                    className="absolute top-1/2 right-1.5 -translate-y-1/2 rounded p-0.5 text-muted-foreground hover:text-foreground"
                  >
                    <X size={11} />
                  </button>
                )}
              </div>

              {/* Sun-Panel LAN/WAN network toggle */}
              <button
                type="button"
                onClick={() => void patchPrefs({ network_mode: nextNetworkMode(prefs.network_mode) })}
                title="切换内外网链接模式（自动 / 内网优先 / 外网优先）"
                className={`hidden h-7 items-center gap-1.5 rounded-md border px-2 text-[11.5px] transition-colors md:inline-flex ${
                  prefs.network_mode === 'lan'
                    ? 'border-emerald-500/35 bg-emerald-500/12 text-emerald-500'
                    : 'border-border/80 bg-background/70 text-muted-foreground hover:bg-accent hover:text-foreground'
                }`}
              >
                <Wifi size={12} />
                <span>{networkModeLabel(prefs.network_mode)}</span>
              </button>

              {/* View mode toggle (card / icon) */}
              <div className="hidden items-center rounded-md border border-border/80 bg-background/70 p-0.5 sm:inline-flex">
                <button
                  type="button"
                  title="卡片视图"
                  onClick={() => void patchPrefs({ view_mode: 'card' })}
                  className={`inline-flex size-6 items-center justify-center rounded transition-colors ${
                    prefs.view_mode === 'card'
                      ? 'bg-accent text-foreground'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  <Rows3 size={13} />
                </button>
                <button
                  type="button"
                  title="桌面图标视图"
                  onClick={() => void patchPrefs({ view_mode: 'icon' })}
                  className={`inline-flex size-6 items-center justify-center rounded transition-colors ${
                    prefs.view_mode === 'icon'
                      ? 'bg-accent text-foreground'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  <Grid2x2 size={13} />
                </button>
              </div>

              {/* Appearance Popover */}
              <div ref={appearanceRef} className="relative">
                <button
                  type="button"
                  title="外观与壁纸"
                  onClick={() => setAppearanceOpen((v) => !v)}
                  className={`inline-flex size-7 items-center justify-center rounded-md border transition-colors ${
                    appearanceOpen
                      ? 'border-border-accent bg-accent text-foreground'
                      : 'border-border/80 bg-background/70 text-muted-foreground hover:bg-accent hover:text-foreground'
                  }`}
                >
                  <Palette size={13} />
                </button>

                {appearanceOpen && (
                  <div className="absolute top-9 right-0 z-40 w-72 rounded-xl border border-border bg-popover p-3.5 shadow-xl">
                    <div className="mb-2.5 flex items-center justify-between">
                      <span className="text-[12.5px] font-medium text-foreground">启动台外观</span>
                      <span className="text-[11px] text-muted-foreground">自动同步</span>
                    </div>

                    <div className="mb-3 grid grid-cols-5 gap-1.5">
                      {WALLPAPER_PRESETS.map((wp) => {
                        const active = prefs.wallpaper === wp.id
                        return (
                          <button
                            key={wp.id}
                            type="button"
                            title={wp.label}
                            onClick={() => void patchPrefs({ wallpaper: wp.id as AppWallpaperId })}
                            className={`relative h-9 rounded-lg border transition-all ${
                              active
                                ? 'border-foreground ring-1 ring-foreground'
                                : 'border-border hover:border-border-accent'
                            }`}
                            style={{ background: wp.preview }}
                          >
                            {active && (
                              <span className="absolute right-1 bottom-1 flex size-3.5 items-center justify-center rounded-full bg-foreground text-background">
                                <Check size={9} />
                              </span>
                            )}
                          </button>
                        )
                      })}
                    </div>

                    <div className="mb-3 space-y-1.5">
                      <label className="text-[11.5px] text-muted-foreground">自定义壁纸图片 URL</label>
                      <div className="flex gap-1.5">
                        <input
                          type="text"
                          value={customWallpaperDraft}
                          onChange={(e) => setCustomWallpaperDraft(e.target.value)}
                          placeholder="https://…/wallpaper.jpg"
                          className="h-7 min-w-0 flex-1 rounded-md border border-input bg-background px-2 font-mono text-[11px] text-foreground outline-none focus:border-ring"
                        />
                        <button
                          type="button"
                          onClick={() => {
                            const url = customWallpaperDraft.trim()
                            void patchPrefs({
                              wallpaper: url ? 'custom' : 'none',
                              wallpaper_url: url,
                            })
                          }}
                          className="h-7 shrink-0 rounded-md border border-border bg-accent px-2 text-[11px] font-medium text-foreground hover:opacity-90"
                        >
                          应用
                        </button>
                      </div>
                    </div>

                    {hasCustomWallpaper && (
                      <div className="mb-3 space-y-1">
                        <div className="flex items-center justify-between text-[11.5px] text-muted-foreground">
                          <span>背景模糊度</span>
                          <span className="tabular-nums">{prefs.wallpaper_blur}px</span>
                        </div>
                        <input
                          type="range"
                          min={0}
                          max={24}
                          value={prefs.wallpaper_blur}
                          onChange={(e) =>
                            void patchPrefs({ wallpaper_blur: Number(e.target.value) })
                          }
                          className="w-full accent-[var(--brand)]"
                        />
                      </div>
                    )}

                    {hasAnyWallpaper && (
                      <div className="mb-3 space-y-1">
                        <div className="flex items-center justify-between text-[11.5px] text-muted-foreground">
                          <span>卡片不透明度</span>
                          <span className="tabular-nums">{prefs.card_opacity}%</span>
                        </div>
                        <input
                          type="range"
                          min={50}
                          max={100}
                          value={prefs.card_opacity}
                          onChange={(e) =>
                            void patchPrefs({ card_opacity: Number(e.target.value) })
                          }
                          className="w-full accent-[var(--brand)]"
                        />
                      </div>
                    )}

                    <label className="flex cursor-pointer items-center justify-between rounded-md border border-border/70 bg-muted/25 px-2.5 py-1.5 text-[12px] text-foreground/90">
                      <span className="flex items-center gap-1.5">
                        <Clock size={12} className="text-muted-foreground" />
                        显示顶部时钟栏
                      </span>
                      <input
                        type="checkbox"
                        checked={prefs.show_clock}
                        onChange={(e) => void patchPrefs({ show_clock: e.target.checked })}
                        className="size-3.5 accent-[var(--brand)]"
                      />
                    </label>
                  </div>
                )}
              </div>
            </>
          )}

          {activeView === 'launchpad' && canScanLocal && (
            <button
              type="button"
              onClick={() => setLocalModalOpen(true)}
              className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border/80 bg-background/75 px-2.5 text-[12px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            >
              <Monitor size={13} />
              <span className="hidden lg:inline">扫描本机</span>
            </button>
          )}

          {activeView === 'launchpad' && (
            <button
              type="button"
              onClick={() => setBookmarkModalOpen(true)}
              title="一键导入 Chrome / Chromium / Edge 书签或 HTML/JSON 文件"
              className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border/80 bg-background/75 px-2.5 text-[12px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            >
              <Bookmark size={13} />
              <span className="hidden lg:inline">导入书签</span>
            </button>
          )}

          <button
            type="button"
            onClick={() => {
              if (activeView === 'store' || activeSection === 'workbench') {
                setCustomAppModalOpen(true)
                return
              }
              setEditingItem(null)
              setModalDefaultGroupId(
                selectedGroupId !== 'all'
                  ? selectedGroupId
                  : sectionGroups[0]?.id ?? groups[0]?.id ?? '',
              )
              setItemModalOpen(true)
            }}
            className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-2.5 text-[12px] font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90"
          >
            <Plus size={13} strokeWidth={2} />
            <span>{activeView === 'store' || activeSection === 'workbench' ? '新建应用' : '添加'}</span>
          </button>
        </div>
      </header>

      {/* Main Content Area: Active Web App Tab | App Store | Launchpad */}
      {activeWebTab ? (
        <AppWebviewPane
          tab={activeWebTab}
          hidden={anyOverlayOpen}
          onUpdateTab={updateWebTab}
          onOpenNewTab={handleOpenNewTabFromWebview}
          onCloseTab={closeWebTab}
        />
      ) : activeView === 'store' ? (
        <AppStorePane
          categoryFilter={storeCategoryFilter}
          onCategoryFilterChange={setStoreCategoryFilter}
          search={storeSearch}
          onSearchChange={setStoreSearch}
          addingSource={storeAddingSource}
          onToggleAddingSource={setStoreAddingSource}
          crossLink={{
            label: '技能与扩展市场',
            onClick: () => void navigate({ to: '/plugins', search: { tab: 'market' } }),
          }}
          onJumpToInstalled={(id) => {
            setActiveView('launchpad')
            setInspectingAppId(id)
          }}
        />
      ) : activeView === 'hubnet' ? (
        <HubNetMarketPane
          pinnedUrls={pinnedWebUrls}
          onOpenApp={(app) => {
            if (!app.access_url) return
            openWebTab({
              itemId: `hubnet:${app.id}`,
              title: app.name,
              url: app.access_url,
              viaLan: false,
            })
          }}
          onPinApp={async (app) => {
            if (!app.access_url) return
            const defaultGroupId = groups[0]?.id ?? 'default'
            await createAppItem({
              group_id: defaultGroupId,
              kind: 'web',
              title: app.name,
              subtitle: `组网共享 · @${app.owner_handle}`,
              target: app.access_url,
              lan_url: app.access_url,
              open_mode: 'embed',
              pinned: true,
              pin_to_sidebar: true,
              icon_kind: 'lucide',
              icon_value: app.icon || 'globe',
            })
            await queryClient.invalidateQueries({ queryKey: APPS_QUERY_KEY })
            showToast(`已将「${app.name}」固定到应用页与侧边栏`)
          }}
        />
      ) : (
        <div className="relative min-h-0 flex-1 overflow-y-auto">
          {/* Optional Wallpaper Layer */}
          {hasCustomWallpaper && (
            <div
              aria-hidden="true"
              className="pointer-events-none fixed inset-0 z-0 bg-cover bg-center opacity-45"
              style={{
                backgroundImage: `url("${prefs.wallpaper_url.replace(/"/g, '\\"')}")`,
                filter: prefs.wallpaper_blur > 0 ? `blur(${prefs.wallpaper_blur}px)` : undefined,
                transform: prefs.wallpaper_blur > 0 ? 'scale(1.04)' : undefined,
              }}
            />
          )}
          {!hasCustomWallpaper && activeWallpaperPreset?.background && (
            <div
              aria-hidden="true"
              className="pointer-events-none absolute inset-0 z-0"
              style={{ background: activeWallpaperPreset.background }}
            />
          )}

          <div className="relative z-10 mx-auto max-w-[1680px] px-5 py-6 md:px-8 md:py-7">
            {/* Compact Mobile Search */}
            <div className="relative mb-4 sm:hidden">
              <Search
                size={14}
                className="pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-muted-foreground"
              />
              <input
                type="text"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                placeholder="搜索常用应用或网页…"
                className="h-9 w-full rounded-lg border border-border bg-card/80 pr-8 pl-9 text-[13px] text-foreground outline-none"
              />
              {search && (
                <button
                  type="button"
                  onClick={() => setSearch('')}
                  className="absolute top-1/2 right-2.5 -translate-y-1/2 text-muted-foreground"
                >
                  <X size={14} />
                </button>
              )}
            </div>

            {/* Optional Compact Clock & Workspace Summary */}
            {prefs.show_clock && !searchNorm && (
              <div className="mb-6 flex flex-wrap items-end justify-between gap-4 border-b border-border/60 pb-5">
                <div className="flex items-baseline gap-4">
                  <div className="font-mono text-[32px] leading-none font-semibold tracking-tight text-foreground tabular-nums">
                    {pad2(now.getHours())}:{pad2(now.getMinutes())}
                  </div>
                  <div className="space-y-0.5">
                    <div className="text-[13px] font-medium text-foreground/90">
                      {greetingLabel(now.getHours())} · 应用中心
                    </div>
                    <div className="text-[12px] text-muted-foreground">
                      {now.getFullYear()}年{now.getMonth() + 1}月{now.getDate()}日 {WEEKDAYS[now.getDay()]}
                    </div>
                  </div>
                </div>

                <div className="flex flex-wrap items-center gap-2 text-[12px] text-muted-foreground">
                  <button
                    type="button"
                    onClick={() => selectSection('workbench')}
                    className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 transition-colors ${
                      activeSection === 'workbench'
                        ? 'border-brand/50 bg-brand/12 text-foreground'
                        : 'border-border/75 bg-card/65 hover:border-border-accent hover:text-foreground'
                    }`}
                  >
                    <Blocks size={12} className="text-brand dark:text-brand-bright" />
                    <span className="tabular-nums">{sectionCounts.workbench} 个工作台应用</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => selectSection('local')}
                    className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 transition-colors ${
                      activeSection === 'local'
                        ? 'border-emerald-500/45 bg-emerald-500/12 text-foreground'
                        : 'border-border/75 bg-card/65 hover:border-border-accent hover:text-foreground'
                    }`}
                  >
                    <AppWindow size={12} className="text-emerald-500" />
                    <span className="tabular-nums">{sectionCounts.local} 个本机软件</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => selectSection('web')}
                    className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 transition-colors ${
                      activeSection === 'web'
                        ? 'border-sky-500/45 bg-sky-500/12 text-foreground'
                        : 'border-border/75 bg-card/65 hover:border-border-accent hover:text-foreground'
                    }`}
                  >
                    <Globe size={12} className="text-sky-500" />
                    <span className="tabular-nums">{sectionCounts.web} 个常用网页</span>
                  </button>
                  {openTabs.length > 0 && (
                    <button
                      type="button"
                      onClick={() => setActiveTabId(openTabs[0].tabId)}
                      className="inline-flex items-center gap-1.5 rounded-full border border-border-accent bg-accent/80 px-2.5 py-1 text-foreground transition-colors hover:bg-accent"
                    >
                      <Compass size={12} />
                      <span>已打开 {openTabs.length} 个内嵌标签</span>
                    </button>
                  )}
                </div>
              </div>
            )}

            {/* Top-level Category Switcher: All | Workbench Apps | Web Bookmarks | Local Apps | Workspace */}
            <div className="mb-4 flex flex-wrap items-center justify-between gap-2">
              <div
                role="tablist"
                aria-label="应用大类切换"
                className="inline-flex flex-wrap items-center gap-1 rounded-xl border border-border/80 bg-card/70 p-1"
              >
                <button
                  type="button"
                  role="tab"
                  aria-selected={activeSection === 'all'}
                  onClick={() => selectSection('all')}
                  className={`inline-flex h-7 items-center gap-1.5 rounded-lg px-3 text-[12.5px] transition-colors ${
                    activeSection === 'all'
                      ? 'bg-brand font-medium text-on-brand shadow-xs'
                      : 'text-muted-foreground hover:bg-accent/70 hover:text-foreground'
                  }`}
                >
                  <Compass size={13} />
                  <span>全部</span>
                  <span className="text-[11px] opacity-75 tabular-nums">{sectionCounts.all}</span>
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={activeSection === 'workbench'}
                  onClick={() => selectSection('workbench')}
                  className={`inline-flex h-7 items-center gap-1.5 rounded-lg px-3 text-[12.5px] transition-colors ${
                    activeSection === 'workbench'
                      ? 'bg-brand font-medium text-on-brand shadow-xs'
                      : 'text-muted-foreground hover:bg-accent/70 hover:text-foreground'
                  }`}
                >
                  <Blocks
                    size={13}
                    className={activeSection === 'workbench' ? '' : 'text-brand dark:text-brand-bright'}
                  />
                  <span>工作台应用</span>
                  <span className="text-[11px] opacity-75 tabular-nums">
                    {sectionCounts.workbench}
                  </span>
                  {updatableAppCount > 0 && (
                    <span
                      title={`有 ${updatableAppCount} 个工作台应用可升级`}
                      className={`inline-flex items-center gap-0.5 rounded-full px-1.5 py-0.5 text-[10px] leading-none font-medium tabular-nums ${
                        activeSection === 'workbench'
                          ? 'bg-white/20 text-on-brand'
                          : 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                      }`}
                    >
                      ↑{updatableAppCount}
                    </span>
                  )}
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={activeSection === 'web'}
                  onClick={() => selectSection('web')}
                  className={`inline-flex h-7 items-center gap-1.5 rounded-lg px-3 text-[12.5px] transition-colors ${
                    activeSection === 'web'
                      ? 'bg-brand font-medium text-on-brand shadow-xs'
                      : 'text-muted-foreground hover:bg-accent/70 hover:text-foreground'
                  }`}
                >
                  <Globe size={13} className={activeSection === 'web' ? '' : 'text-sky-500'} />
                  <span>网页书签</span>
                  <span className="text-[11px] opacity-75 tabular-nums">{sectionCounts.web}</span>
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={activeSection === 'local'}
                  onClick={() => selectSection('local')}
                  className={`inline-flex h-7 items-center gap-1.5 rounded-lg px-3 text-[12.5px] transition-colors ${
                    activeSection === 'local'
                      ? 'bg-brand font-medium text-on-brand shadow-xs'
                      : 'text-muted-foreground hover:bg-accent/70 hover:text-foreground'
                  }`}
                >
                  <AppWindow size={13} className={activeSection === 'local' ? '' : 'text-emerald-500'} />
                  <span>本地应用</span>
                  <span className="text-[11px] opacity-75 tabular-nums">{sectionCounts.local}</span>
                </button>
                {(sectionCounts.workspace > 0 || activeSection === 'workspace') && (
                  <button
                    type="button"
                    role="tab"
                    aria-selected={activeSection === 'workspace'}
                    onClick={() => selectSection('workspace')}
                    className={`inline-flex h-7 items-center gap-1.5 rounded-lg px-3 text-[12.5px] transition-colors ${
                      activeSection === 'workspace'
                        ? 'bg-brand font-medium text-on-brand shadow-xs'
                        : 'text-muted-foreground hover:bg-accent/70 hover:text-foreground'
                    }`}
                  >
                    <LayoutGrid size={13} />
                    <span>工作台</span>
                    <span className="text-[11px] opacity-75 tabular-nums">
                      {sectionCounts.workspace}
                    </span>
                  </button>
                )}
              </div>
            </div>

            {/* Native AI-Enabled Workbench Apps Section (`kind === 'app'`) */}
            {(activeSection === 'workbench' ||
              (activeSection === 'all' &&
                selectedGroupId === 'all' &&
                (filteredWorkbenchApps.length > 0 || !searchNorm))) && (
              <section className="mb-7">
                <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2">
                    <h2 className="text-[13.5px] font-medium tracking-tight text-foreground">
                      工作台应用
                    </h2>
                    <span className="text-[11.5px] text-muted-foreground tabular-nums">
                      {filteredWorkbenchApps.length}
                    </span>
                    <span className="hidden rounded-md bg-brand/10 px-1.5 py-0.5 text-[10.5px] text-brand sm:inline dark:text-brand-bright">
                      原生界面 · 人机共用
                    </span>
                    {updatableAppCount > 0 && (
                      <button
                        type="button"
                        onClick={() => setActiveView('store')}
                        className="inline-flex items-center gap-1 rounded-full border border-emerald-500/35 bg-emerald-500/12 px-2 py-0.5 text-[11px] font-medium text-emerald-700 transition-colors hover:bg-emerald-500/20 dark:text-emerald-300"
                      >
                        <ArrowUpCircle size={11} />
                        <span>有 {updatableAppCount} 个应用可升级</span>
                      </button>
                    )}
                  </div>
                  <div className="flex items-center gap-1.5">
                    <button
                      type="button"
                      disabled={checkingAppUpdates}
                      onClick={() => void handleCheckAppUpdates()}
                      title="同步应用商店并检查已安装工作台应用是否有新版本"
                      className="inline-flex h-6.5 items-center gap-1 rounded-md border border-border/80 bg-card/75 px-2 text-[11.5px] text-muted-foreground transition-colors hover:border-border-accent hover:bg-accent hover:text-foreground disabled:opacity-50"
                    >
                      <RefreshCw size={11.5} className={checkingAppUpdates ? 'animate-spin' : ''} />
                      <span>{checkingAppUpdates ? '检查中…' : '检查更新'}</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => setActiveView('store')}
                      className="inline-flex h-6.5 items-center gap-1 rounded-md border border-border/80 bg-card/75 px-2 text-[11.5px] text-muted-foreground transition-colors hover:border-border-accent hover:bg-accent hover:text-foreground"
                    >
                      <Store size={12} />
                      <span>应用商店{storeAppCount > 0 ? ` (${storeAppCount})` : ''}</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => setCustomAppModalOpen(true)}
                      className="inline-flex h-6.5 items-center gap-1 rounded-md border border-border/80 bg-card/75 px-2 text-[11.5px] text-muted-foreground transition-colors hover:border-border-accent hover:bg-accent hover:text-foreground"
                    >
                      <Plus size={12} />
                      <span>自建交互应用</span>
                    </button>
                  </div>
                </div>

                {filteredWorkbenchApps.length === 0 ? (
                  <div className="flex flex-col items-center justify-between gap-3 rounded-xl border border-dashed border-border bg-card/40 px-5 py-6 text-center sm:flex-row sm:text-left">
                    <div className="space-y-1">
                      <p className="text-[13px] font-medium text-foreground">
                        {searchNorm ? '没有匹配的工作台应用' : '暂未安装原生工作台应用'}
                      </p>
                      <p className="text-[12px] text-muted-foreground">
                        {searchNorm
                          ? '可以尝试其他关键词，或打开应用商店探索新应用。'
                          : '从应用商店一键安装项目管理 Studio、运维工作台、米家智能家居等全栈微应用，人可直接使用、智能体也能协同操作。'}
                      </p>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                      <Button type="button" size="sm" onClick={() => setActiveView('store')}>
                        <Store size={13} className="mr-1.5" />
                        逛应用商店
                      </Button>
                    </div>
                  </div>
                ) : prefs.view_mode === 'icon' ? (
                  <div className="grid grid-cols-3 gap-2.5 sm:grid-cols-5 md:grid-cols-6 lg:grid-cols-8">
                    {filteredWorkbenchApps.map((rec) => {
                      const nav = rec.status.nav_entry
                      const iconSpec = inferPluginIconSpec(
                        rec.manifest.icon_url || nav?.icon || rec.manifest.icon,
                      )
                      const updateItem = appUpdateMap.get(rec.manifest.id)
                      return (
                        <div
                          key={rec.manifest.id}
                          onClick={() => openWorkbenchApp(rec)}
                          onContextMenu={(e) => {
                            e.preventDefault()
                            e.stopPropagation()
                            setWorkbenchContextMenu({ record: rec, x: e.clientX, y: e.clientY })
                          }}
                          style={cardSurfaceStyle}
                          className={`group relative flex cursor-pointer flex-col items-center gap-2 rounded-xl border border-transparent bg-card/55 p-3 text-center transition-all hover:-translate-y-0.5 hover:border-border-accent hover:bg-card ${
                            rec.status.enabled ? '' : 'opacity-65'
                          }`}
                        >
                          {updateItem && (
                            <button
                              type="button"
                              title={`发现新版本 v${updateItem.version}（当前 v${rec.manifest.version}），点击进入版本管理`}
                              onClick={(e) => {
                                e.stopPropagation()
                                setInspectingAppId(rec.manifest.id)
                              }}
                              className="absolute top-1.5 left-1.5 inline-flex items-center gap-0.5 rounded-full bg-emerald-500/18 px-1.5 py-0.5 text-[9.5px] leading-none font-medium text-emerald-700 ring-1 ring-emerald-500/35 hover:bg-emerald-500/28 dark:text-emerald-300"
                            >
                              <ArrowUpCircle size={9.5} />
                              <span>新版</span>
                            </button>
                          )}
                          <button
                            type="button"
                            aria-label="应用配置"
                            onClick={(e) => {
                              e.stopPropagation()
                              setInspectingAppId(rec.manifest.id)
                            }}
                            className="absolute top-1.5 right-1.5 inline-flex size-5 items-center justify-center rounded text-muted-foreground opacity-0 transition-opacity hover:bg-accent hover:text-foreground group-hover:opacity-100"
                          >
                            <Settings2 size={12} />
                          </button>
                          {iconSpec.iconKind !== 'auto' ? (
                            <AppTileIcon
                              size="lg"
                              item={{
                                title: nav?.title || rec.manifest.name,
                                kind: 'web',
                                target: nav?.url || '',
                                lan_url: nav?.lan_url || '',
                                icon_kind: iconSpec.iconKind,
                                icon_value: iconSpec.iconValue,
                                accent_color: nav?.accent_color || '#20744a',
                              }}
                            />
                          ) : (
                            <DomainIconBadge
                              category={rec.manifest.category}
                              origin={rec.manifest.origin}
                            />
                          )}
                          <span className="line-clamp-1 w-full text-[12px] font-medium text-foreground/95">
                            {nav?.title || rec.manifest.name}
                          </span>
                        </div>
                      )
                    })}
                  </div>
                ) : (
                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4 2xl:grid-cols-5">
                    {filteredWorkbenchApps.map((rec) => {
                      const nav = rec.status.nav_entry
                      const iconSpec = inferPluginIconSpec(
                        rec.manifest.icon_url || nav?.icon || rec.manifest.icon,
                      )
                      const providesAgentCaps = appProvidesAgentCapabilities(rec)
                      const updateItem = appUpdateMap.get(rec.manifest.id)
                      const isUpgradingThis = upgradingAppId === rec.manifest.id
                      return (
                        <div
                          key={rec.manifest.id}
                          onClick={() => openWorkbenchApp(rec)}
                          onContextMenu={(e) => {
                            e.preventDefault()
                            e.stopPropagation()
                            setWorkbenchContextMenu({ record: rec, x: e.clientX, y: e.clientY })
                          }}
                          style={cardSurfaceStyle}
                          className={`group relative flex cursor-pointer items-center gap-3 rounded-xl border bg-card/90 px-3.5 py-3 transition-all hover:-translate-y-0.5 hover:border-border-accent hover:bg-card hover:shadow-sm ${
                            updateItem ? 'border-emerald-500/40' : 'border-border/80'
                          } ${rec.status.enabled ? '' : 'opacity-65'}`}
                        >
                          {iconSpec.iconKind !== 'auto' ? (
                            <AppTileIcon
                              size="md"
                              item={{
                                title: nav?.title || rec.manifest.name,
                                kind: 'web',
                                target: nav?.url || '',
                                lan_url: nav?.lan_url || '',
                                icon_kind: iconSpec.iconKind,
                                icon_value: iconSpec.iconValue,
                                accent_color: nav?.accent_color || '#20744a',
                              }}
                            />
                          ) : (
                            <DomainIconBadge
                              category={rec.manifest.category}
                              origin={rec.manifest.origin}
                            />
                          )}

                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-1.5">
                              <span
                                className={`size-1.5 shrink-0 rounded-full ${statusDotClass(rec.status.tone)}`}
                              />
                              <span className="truncate text-[13.5px] font-medium text-foreground">
                                {nav?.title || rec.manifest.name}
                              </span>
                              {updateItem ? (
                                <button
                                  type="button"
                                  disabled={Boolean(upgradingAppId)}
                                  title={`发现新版本 v${updateItem.version}（当前 v${rec.manifest.version}），点击立即升级`}
                                  onClick={(e) => {
                                    e.stopPropagation()
                                    void handleUpgradeWorkbenchApp(rec, updateItem)
                                  }}
                                  className="inline-flex shrink-0 items-center gap-0.5 rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] leading-none font-medium text-emerald-700 ring-1 ring-emerald-500/30 transition-colors hover:bg-emerald-500/25 disabled:opacity-50 dark:text-emerald-300"
                                >
                                  <ArrowUpCircle size={9.5} />
                                  <span>{isUpgradingThis ? '升级中…' : `可升级 v${updateItem.version}`}</span>
                                </button>
                              ) : !rec.status.enabled ? (
                                <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] leading-none font-medium text-muted-foreground">
                                  已停用
                                </span>
                              ) : providesAgentCaps ? (
                                <span className="inline-flex shrink-0 items-center gap-0.5 rounded bg-brand/10 px-1.5 py-0.5 text-[10px] leading-none font-medium text-brand dark:text-brand-bright">
                                  <Sparkles size={9} />
                                  <span>AI</span>
                                </span>
                              ) : null}
                            </div>
                            <div className="mt-0.5 truncate text-[11.5px] text-muted-foreground">
                              {rec.manifest.description || categoryLabel(rec.manifest.category)}
                            </div>
                          </div>

                          <div className="pointer-events-none absolute top-1/2 right-2.5 flex -translate-y-1/2 items-center gap-0.5 rounded-lg bg-card/95 pl-1 opacity-0 shadow-xs backdrop-blur-xs transition-opacity group-hover:pointer-events-auto group-hover:opacity-100">
                            {updateItem && (
                              <button
                                type="button"
                                disabled={Boolean(upgradingAppId)}
                                title={`升级到 v${updateItem.version}`}
                                onClick={(e) => {
                                  e.stopPropagation()
                                  void handleUpgradeWorkbenchApp(rec, updateItem)
                                }}
                                className="inline-flex size-7 items-center justify-center rounded-md text-emerald-600 transition-colors hover:bg-emerald-500/15 disabled:opacity-50 dark:text-emerald-300"
                              >
                                <ArrowUpCircle size={13.5} />
                              </button>
                            )}
                            {nav && rec.status.enabled && (
                              <button
                                type="button"
                                title={nav.show_in_sidebar ? '从左侧导航隐藏' : '固定到左侧导航栏'}
                                onClick={(e) => {
                                  e.stopPropagation()
                                  void handleToggleWorkbenchSidebarPin(rec)
                                }}
                                className={`inline-flex size-7 items-center justify-center rounded-md transition-colors hover:bg-accent ${
                                  nav.show_in_sidebar
                                    ? 'text-brand dark:text-brand-bright'
                                    : 'text-muted-foreground hover:text-foreground'
                                }`}
                              >
                                <PanelLeft size={13} />
                              </button>
                            )}
                            <button
                              type="button"
                              title="应用配置与详情"
                              onClick={(e) => {
                                e.stopPropagation()
                                setInspectingAppId(rec.manifest.id)
                              }}
                              className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                            >
                              <Settings2 size={13} />
                            </button>
                            <button
                              type="button"
                              title="更多操作"
                              onClick={(e) => {
                                e.preventDefault()
                                e.stopPropagation()
                                setWorkbenchContextMenu({
                                  record: rec,
                                  x: e.clientX,
                                  y: e.clientY,
                                })
                              }}
                              className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                            >
                              <MoreHorizontal size={14} />
                            </button>
                          </div>
                        </div>
                      )
                    })}
                  </div>
                )}
              </section>
            )}

            {/* Pinned Quick Dock */}
            {activeSection !== 'workbench' && pinnedItems.length > 0 && !searchNorm && selectedGroupId === 'all' && (
              <section className="mb-6">
                <div className="mb-2.5 flex items-center gap-1.5 text-[11.5px] font-medium text-muted-foreground">
                  <Pin size={12} />
                  <span>置顶常用</span>
                </div>
                <div className="flex flex-wrap gap-2">
                  {pinnedItems.map((item) => (
                    <button
                      key={`pin-${item.id}`}
                      type="button"
                      onClick={() => void launchItem(item)}
                      onContextMenu={(e) => openContextMenuAt(e, item)}
                      style={cardSurfaceStyle}
                      className="group inline-flex items-center gap-2 rounded-xl border border-border/80 bg-card/85 px-3 py-2 text-left transition-all hover:-translate-y-0.5 hover:border-border-accent hover:bg-card hover:shadow-sm"
                    >
                      <AppTileIcon item={item} size="sm" />
                      <div className="min-w-0">
                        <div className="max-w-[130px] truncate text-[12.5px] font-medium text-foreground">
                          {item.title}
                        </div>
                        <div className="max-w-[130px] truncate text-[10.5px] text-muted-foreground">
                          {item.kind === 'local'
                            ? '本机应用'
                            : item.kind === 'web'
                              ? extractDisplayHost(resolveWebAppUrl(item, prefs.network_mode).url)
                              : item.kind === 'agent'
                                ? '智能体'
                                : '工作台'}
                        </div>
                      </div>
                    </button>
                  ))}
                </div>
              </section>
            )}

            {/* Group Filter Tabs + New Group (for Web / Local / Workspace items) */}
            {activeSection !== 'workbench' && (
              <>
                <div className="mb-5 flex flex-wrap items-center gap-1.5">
              <button
                type="button"
                onClick={() => setSelectedGroupId('all')}
                className={`inline-flex h-7 items-center gap-1.5 rounded-full px-3 text-[12px] transition-colors ${
                  selectedGroupId === 'all'
                    ? 'bg-brand/12 font-medium text-brand ring-1 ring-brand/25 dark:bg-brand/20 dark:text-brand-bright'
                    : 'border border-border/75 bg-card/60 text-muted-foreground hover:bg-accent hover:text-foreground'
                }`}
              >
                <span>全部</span>
                <span className="text-[11px] opacity-75 tabular-nums">{sectionItems.length}</span>
              </button>

              {sectionGroups.map((g) => {
                const count = sectionItems.filter((it) => it.group_id === g.id).length
                const active = selectedGroupId === g.id
                return (
                  <button
                    key={g.id}
                    type="button"
                    onClick={() => setSelectedGroupId(g.id)}
                    className={`inline-flex h-7 items-center gap-1.5 rounded-full px-3 text-[12px] transition-colors ${
                      active
                        ? 'bg-brand/12 font-medium text-brand ring-1 ring-brand/25 dark:bg-brand/20 dark:text-brand-bright'
                        : 'border border-border/75 bg-card/60 text-muted-foreground hover:bg-accent hover:text-foreground'
                    }`}
                  >
                    <span>{g.name}</span>
                    <span className="text-[11px] opacity-75 tabular-nums">{count}</span>
                  </button>
                )
              })}

              <button
                type="button"
                onClick={() => handleOpenGroupModal(null)}
                className="inline-flex h-7 items-center gap-1 rounded-full border border-dashed border-border/90 px-2.5 text-[11.5px] text-muted-foreground transition-colors hover:border-border-accent hover:bg-accent/50 hover:text-foreground"
              >
                <FolderPlus size={12} />
                <span>新建分组</span>
              </button>
            </div>

            {/* Loading / Error / Empty states */}
            {stateQuery.isLoading ? (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4 2xl:grid-cols-5">
                {Array.from({ length: 8 }).map((_, i) => (
                  <div
                    key={i}
                    className="h-[74px] animate-pulse rounded-xl border border-border/60 bg-card/50"
                  />
                ))}
              </div>
            ) : stateQuery.isError ? (
              <div className="rounded-xl border border-border bg-card/70 p-6 text-center">
                <p className="text-[13px] text-destructive">
                  加载应用列表失败：{stateQuery.error instanceof Error ? stateQuery.error.message : '未知错误'}
                </p>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="mt-3"
                  onClick={() => void refreshState()}
                >
                  重试
                </Button>
              </div>
            ) : visibleGroups.length === 0 ? (
              activeSection === 'all' && filteredWorkbenchApps.length > 0 && !searchNorm ? null : (
              <div className="rounded-xl border border-dashed border-border bg-card/40 py-14 text-center">
                <p className="text-[13.5px] font-medium text-foreground">
                  {searchNorm
                    ? '当前分类下没有找到匹配的应用'
                    : activeSection === 'local'
                      ? '还没有添加本地软件'
                      : activeSection === 'web'
                        ? '还没有添加网页或书签'
                        : '没有找到匹配的应用'}
                </p>
                <p className="mt-1 text-[12px] text-muted-foreground">
                  {searchNorm
                    ? '可以换个关键词搜索，或切换到全部分类查找。'
                    : activeSection === 'local'
                      ? '可点击下方「扫描本机软件」一键添加常用软件，或手动添加启动命令。'
                      : '可以点击右上角「导入书签」或「添加」来固定常用网站。'}
                </p>
                <div className="mt-4 flex flex-wrap items-center justify-center gap-2">
                  {crossSectionMatchCount > 0 && (
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => selectSection('all')}
                    >
                      在其他分类找到 {crossSectionMatchCount} 个匹配，切换到「全部」查看
                    </Button>
                  )}
                  {!searchNorm && activeSection === 'local' && canScanLocal && (
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => setLocalModalOpen(true)}
                    >
                      <Monitor size={13} className="mr-1.5" />
                      扫描本机软件
                    </Button>
                  )}
                  {!searchNorm && activeSection === 'local' && (
                    <Button
                      type="button"
                      size="sm"
                      onClick={() => {
                        setEditingItem(null)
                        setModalDefaultGroupId(groups[0]?.id ?? '')
                        setItemModalOpen(true)
                      }}
                    >
                      <Plus size={13} className="mr-1" />
                      添加本地应用
                    </Button>
                  )}
                </div>
              </div>
              )
            ) : (
              <div className="space-y-7 pb-10">
                {visibleGroups.map((group) => {
                  const groupItems = filteredItems
                    .filter((it) => it.group_id === group.id)
                    .sort((a, b) => a.sort_order - b.sort_order)

                  return (
                    <section
                      key={group.id}
                      onDragOver={(e) => handleCardDragOver(e, `group:${group.id}`)}
                      onDrop={(e) => handleCardDrop(e, group.id)}
                      className={`rounded-xl transition-colors ${
                        dragOverTarget === `group:${group.id}`
                          ? 'ring-1 ring-[var(--brand-bright)]/50'
                          : ''
                      }`}
                    >
                      {/* Group Header */}
                      <div className="group/hdr mb-3 flex items-center justify-between gap-2">
                        <div className="flex items-center gap-2">
                          <h2 className="text-[13.5px] font-medium tracking-tight text-foreground">
                            {group.name}
                          </h2>
                          <span className="text-[11.5px] text-muted-foreground tabular-nums">
                            {groupItems.length}
                          </span>
                        </div>
                        <div className="flex items-center gap-1 opacity-75 transition-opacity group-hover/hdr:opacity-100">
                          <button
                            type="button"
                            onClick={() => {
                              setEditingItem(null)
                              setModalDefaultGroupId(group.id)
                              setItemModalOpen(true)
                            }}
                            title="在此分组添加应用"
                            className="inline-flex h-6 items-center gap-1 rounded-md px-2 text-[11.5px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                          >
                            <Plus size={12} />
                            <span className="hidden sm:inline">添加</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => handleOpenGroupModal(group)}
                            title="重命名分组"
                            className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                          >
                            <Pencil size={12} />
                          </button>
                          {groups.length > 1 && (
                            <button
                              type="button"
                              onClick={() => void handleDeleteGroup(group)}
                              title="删除分组（应用将保留）"
                              className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-destructive/15 hover:text-destructive"
                            >
                              <Trash2 size={12} />
                            </button>
                          )}
                        </div>
                      </div>

                      {groupItems.length === 0 ? (
                        <div className="flex h-20 items-center justify-center rounded-xl border border-dashed border-border/75 bg-card/30 text-[12px] text-muted-foreground">
                          暂无应用，可将其他卡片拖拽至此或点击「添加」
                        </div>
                      ) : prefs.view_mode === 'icon' ? (
                        /* Icon Grid Mode (KodCloud / Sun-Panel desktop style) */
                        <div className="grid grid-cols-3 gap-2.5 sm:grid-cols-5 md:grid-cols-6 lg:grid-cols-8">
                          {groupItems.map((item) => {
                            const isDropTarget = dragOverTarget === `item:${item.id}`
                            return (
                              <div
                                key={item.id}
                                draggable
                                onDragStart={(e) => handleCardDragStart(e, item)}
                                onDragOver={(e) => {
                                  e.stopPropagation()
                                  handleCardDragOver(e, `item:${item.id}`)
                                }}
                                onDrop={(e) => {
                                  e.stopPropagation()
                                  handleCardDrop(e, group.id, item.id)
                                }}
                                onDragEnd={() => {
                                  setDraggingItemId(null)
                                  setDragOverTarget(null)
                                }}
                                onContextMenu={(e) => openContextMenuAt(e, item)}
                                onClick={() => void launchItem(item)}
                                style={cardSurfaceStyle}
                                className={`group relative flex cursor-pointer flex-col items-center gap-2 rounded-xl border p-3 text-center transition-all hover:-translate-y-0.5 hover:border-border-accent hover:bg-card ${
                                  isDropTarget
                                    ? 'border-[var(--brand-bright)] ring-1 ring-[var(--brand-bright)]'
                                    : 'border-transparent bg-card/45'
                                } ${draggingItemId === item.id ? 'opacity-45' : ''}`}
                              >
                                <button
                                  type="button"
                                  aria-label="更多操作"
                                  onClick={(e) => openContextMenuAt(e, item)}
                                  className="absolute top-1.5 right-1.5 inline-flex size-5 items-center justify-center rounded text-muted-foreground opacity-0 transition-opacity hover:bg-accent hover:text-foreground group-hover:opacity-100"
                                >
                                  <MoreHorizontal size={12} />
                                </button>
                                <AppTileIcon item={item} size="lg" />
                                <span className="line-clamp-1 w-full text-[12px] font-medium text-foreground/95">
                                  {item.title}
                                </span>
                              </div>
                            )
                          })}
                        </div>
                      ) : (
                        /* Card Grid Mode (Sun-Panel clean craft) */
                        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4 2xl:grid-cols-5">
                          {groupItems.map((item) => {
                            const badge = kindBadgeLabel(item, prefs.network_mode)
                            const isDropTarget = dragOverTarget === `item:${item.id}`
                            const secondaryText =
                              item.subtitle.trim() ||
                              (item.kind === 'web'
                                ? extractDisplayHost(resolveWebAppUrl(item, prefs.network_mode).url)
                                : item.target)

                            return (
                              <div
                                key={item.id}
                                draggable
                                onDragStart={(e) => handleCardDragStart(e, item)}
                                onDragOver={(e) => {
                                  e.stopPropagation()
                                  handleCardDragOver(e, `item:${item.id}`)
                                }}
                                onDrop={(e) => {
                                  e.stopPropagation()
                                  handleCardDrop(e, group.id, item.id)
                                }}
                                onDragEnd={() => {
                                  setDraggingItemId(null)
                                  setDragOverTarget(null)
                                }}
                                onContextMenu={(e) => openContextMenuAt(e, item)}
                                onClick={() => void launchItem(item)}
                                style={cardSurfaceStyle}
                                className={`group relative flex cursor-pointer items-center gap-3 rounded-xl border bg-card/85 px-3.5 py-3 transition-all hover:-translate-y-0.5 hover:border-border-accent hover:bg-card hover:shadow-sm ${
                                  isDropTarget
                                    ? 'border-[var(--brand-bright)] ring-1 ring-[var(--brand-bright)]'
                                    : 'border-border/80'
                                } ${draggingItemId === item.id ? 'opacity-45' : ''}`}
                              >
                                <AppTileIcon item={item} size="md" />

                                <div className="min-w-0 flex-1">
                                  <div className="flex items-center gap-1.5">
                                    <span className="truncate text-[13.5px] font-medium text-foreground">
                                      {item.title}
                                    </span>
                                    {badge && (
                                      <span
                                        className={`shrink-0 rounded px-1.5 py-0.5 text-[10px] leading-none font-medium ${
                                          badge.tone === 'emerald'
                                            ? 'bg-emerald-500/12 text-emerald-500'
                                            : badge.tone === 'violet'
                                              ? 'bg-violet-500/12 text-violet-400'
                                              : 'bg-muted text-muted-foreground'
                                        }`}
                                      >
                                        {badge.text}
                                      </span>
                                    )}
                                  </div>
                                  <div className="mt-0.5 truncate text-[11.5px] text-muted-foreground">
                                    {secondaryText}
                                  </div>
                                </div>

                                {/* Hover quick actions (overlay so title never truncates at rest) */}
                                <div className="pointer-events-none absolute top-1/2 right-2.5 flex -translate-y-1/2 items-center gap-0.5 rounded-lg bg-card/95 pl-1 opacity-0 shadow-xs backdrop-blur-xs transition-opacity group-hover:pointer-events-auto group-hover:opacity-100">
                                  {item.kind === 'web' && (
                                    <button
                                      type="button"
                                      title="在外部浏览器打开"
                                      onClick={(e) => {
                                        e.stopPropagation()
                                        void launchItem(item, 'external')
                                      }}
                                      className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                                    >
                                      <ExternalLink size={13} />
                                    </button>
                                  )}
                                  <button
                                    type="button"
                                    title="更多操作"
                                    onClick={(e) => openContextMenuAt(e, item)}
                                    className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                                  >
                                    <MoreHorizontal size={14} />
                                  </button>
                                </div>
                              </div>
                            )
                          })}
                        </div>
                      )}
                    </section>
                  )
                })}
              </div>
            )}
              </>
            )}
          </div>
        </div>
      )}

      {/* Workbench App Context Menu */}
      {workbenchContextMenu && (
        <ContextMenuSurface
          point={{ x: workbenchContextMenu.x, y: workbenchContextMenu.y }}
          ariaLabel={`${workbenchContextMenu.record.manifest.name} 操作菜单`}
          onClose={() => setWorkbenchContextMenu(null)}
          className="w-48 text-[12.5px]"
        >
          {workbenchContextMenu.record.status.enabled && workbenchContextMenu.record.status.nav_entry && (
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                const target = workbenchContextMenu.record
                setWorkbenchContextMenu(null)
                openWorkbenchApp(target)
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
            >
              <AppWindow size={13} className="text-muted-foreground" />
              <span>打开应用</span>
            </button>
          )}
          {workbenchContextMenu.record.status.nav_entry && (
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                const target = workbenchContextMenu.record
                setWorkbenchContextMenu(null)
                void handleToggleWorkbenchSidebarPin(target)
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
            >
              <PanelLeft size={13} className="text-muted-foreground" />
              <span>
                {workbenchContextMenu.record.status.nav_entry.show_in_sidebar
                  ? '从左侧导航隐藏'
                  : '固定到左侧导航栏'}
              </span>
            </button>
          )}
          {(() => {
            const updateItem = appUpdateMap.get(workbenchContextMenu.record.manifest.id)
            if (!updateItem) return null
            return (
              <button
                type="button"
                role="menuitem"
                disabled={Boolean(upgradingAppId)}
                onClick={() => {
                  const target = workbenchContextMenu.record
                  setWorkbenchContextMenu(null)
                  void handleUpgradeWorkbenchApp(target, updateItem)
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left font-medium text-emerald-700 hover:bg-emerald-500/12 disabled:opacity-50 dark:text-emerald-300"
              >
                <ArrowUpCircle size={13} />
                <span>升级到 v{updateItem.version}</span>
              </button>
            )
          })()}
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              const id = workbenchContextMenu.record.manifest.id
              setWorkbenchContextMenu(null)
              setInspectingAppId(id)
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
          >
            <Settings2 size={13} className="text-muted-foreground" />
            <span>应用配置与版本管理</span>
          </button>
          <div className="my-1 h-px bg-border" />
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              const target = workbenchContextMenu.record
              setWorkbenchContextMenu(null)
              void handleToggleWorkbenchEnabled(target)
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Power size={13} />
            <span>{workbenchContextMenu.record.status.enabled ? '停用应用' : '启用应用'}</span>
          </button>
        </ContextMenuSurface>
      )}

      {/* Workbench App Detail Inspector Overlay */}
      {inspectedWorkbenchApp && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-3 backdrop-blur-[2px] md:p-6"
          onClick={() => setInspectingAppId('')}
        >
          <div
            className="flex h-[86vh] w-full max-w-4xl flex-col overflow-hidden rounded-xl border border-border bg-background shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex h-10 shrink-0 items-center justify-between border-b border-border bg-[var(--panel)]/85 px-4">
              <span className="text-xs font-medium text-muted-foreground">
                工作台应用管理 · {inspectedWorkbenchApp.manifest.name}
              </span>
              <button
                type="button"
                aria-label="关闭应用详情"
                onClick={() => setInspectingAppId('')}
                className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
              >
                <X size={14} />
              </button>
            </div>
            <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
              <PluginDetailPane
                record={inspectedWorkbenchApp}
                onDeleted={() => {
                  setInspectingAppId('')
                  showToast('工作台应用已卸载')
                }}
              />
            </div>
          </div>
        </div>
      )}

      {/* Create Custom Interactive HTML Workbench App Modal */}
      <NavPluginModal
        open={customAppModalOpen}
        defaultMode="html"
        onClose={() => setCustomAppModalOpen(false)}
        onCreated={(plugin) => {
          setCustomAppModalOpen(false)
          showToast(`已创建工作台应用「${plugin.manifest.name}」`)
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

      {/* Context Menu */}
      {contextMenu && (
        <ContextMenuSurface
          point={{ x: contextMenu.x, y: contextMenu.y }}
          ariaLabel={`${contextMenu.item.title || '应用'} 操作菜单`}
          onClose={() => setContextMenu(null)}
          repositionKey={`${contextMenu.item.id}:${contextMenu.item.kind}:${contextMenu.item.open_mode}`}
          className="w-48 text-[12.5px]"
        >
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              const target = contextMenu.item
              setContextMenu(null)
              void launchItem(target)
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
          >
            {contextMenu.item.kind === 'agent' ? (
              <Bot size={13} className="text-muted-foreground" />
            ) : contextMenu.item.kind === 'local' ? (
              <AppWindow size={13} className="text-muted-foreground" />
            ) : (
              <Compass size={13} className="text-muted-foreground" />
            )}
            <span>打开</span>
          </button>

          {contextMenu.item.kind === 'web' && (
            <>
              {contextMenu.item.open_mode === 'external' ? (
                <button
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    const target = contextMenu.item
                    setContextMenu(null)
                    void launchItem(target, 'embed')
                  }}
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
                >
                  <Compass size={13} className="text-muted-foreground" />
                  <span>工作台内嵌打开</span>
                </button>
              ) : (
                <button
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    const target = contextMenu.item
                    setContextMenu(null)
                    void launchItem(target, 'external')
                  }}
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
                >
                  <ExternalLink size={13} className="text-muted-foreground" />
                  <span>外部浏览器打开</span>
                </button>
              )}
            </>
          )}

          <button
            type="button"
            role="menuitem"
            onClick={() => {
              const target = contextMenu.item
              setContextMenu(null)
              void handleTogglePin(target)
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
          >
            {contextMenu.item.pinned ? (
              <>
                <PinOff size={13} className="text-muted-foreground" />
                <span>取消置顶</span>
              </>
            ) : (
              <>
                <Pin size={13} className="text-muted-foreground" />
                <span>置顶到常用栏</span>
              </>
            )}
          </button>

          <button
            type="button"
            role="menuitem"
            onClick={() => {
              const target = contextMenu.item
              setContextMenu(null)
              void handleToggleSidebarPin(target)
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
          >
            <PanelLeft size={13} className="text-muted-foreground" />
            <span>{contextMenu.item.pin_to_sidebar ? '取消固定左侧导航栏' : '固定到左侧导航栏'}</span>
          </button>

          <div className="my-1 h-px bg-border" />

          <button
            type="button"
            role="menuitem"
            onClick={() => {
              const target = contextMenu.item
              setContextMenu(null)
              setEditingItem(target)
              setItemModalOpen(true)
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
          >
            <Pencil size={13} className="text-muted-foreground" />
            <span>编辑</span>
          </button>

          <button
            type="button"
            role="menuitem"
            onClick={() => {
              const target = contextMenu.item
              setContextMenu(null)
              void handleDeleteItem(target)
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-destructive hover:bg-destructive/12"
          >
            <Trash2 size={13} />
            <span>删除</span>
          </button>
        </ContextMenuSurface>
      )}

      {/* Add / Edit App Modal */}
      <AppItemModal
        open={itemModalOpen}
        onOpenChange={setItemModalOpen}
        groups={groups}
        defaultGroupId={modalDefaultGroupId}
        defaultKind={defaultKindForAppsSection(activeSection)}
        editingItem={editingItem}
        onSubmit={handleSaveItem}
        onOpenLocalScanner={canScanLocal ? () => setLocalModalOpen(true) : undefined}
      />

      {/* Local Desktop App Scanner Modal */}
      <LocalAppsModal
        open={localModalOpen}
        onOpenChange={setLocalModalOpen}
        groups={groups}
        existingItems={items}
        onAddApp={async (input) => {
          await createAppItem(input)
          await refreshState()
        }}
        onNotify={showToast}
      />

      {/* Browser Bookmark Import Modal */}
      <BookmarkImportModal
        open={bookmarkModalOpen}
        onOpenChange={setBookmarkModalOpen}
        canScanLocal={canScanLocal}
        groups={groups}
        existingItems={items}
        onImported={(res) => {
          queryClient.setQueryData(APPS_QUERY_KEY, res.state)
          showToast(buildBookmarkImportToast(res))
        }}
        onNotify={showToast}
      />

      {/* Create / Rename Group Modal */}
      <Dialog
        open={groupModal.open}
        onOpenChange={(open) => setGroupModal((prev) => ({ ...prev, open }))}
      >
        <DialogContent className="sm:max-w-[400px]">
          <DialogHeader>
            <DialogTitle className="text-[15px]">
              {groupModal.editing ? '重命名分组' : '新建应用分组'}
            </DialogTitle>
            <DialogDescription className="text-[12.5px]">
              将常用软件、AI 工具、内网服务或工作网页归类管理。
            </DialogDescription>
          </DialogHeader>
          <form onSubmit={handleSaveGroup} className="space-y-4">
            <Input
              value={groupNameDraft}
              onChange={(e) => setGroupNameDraft(e.target.value)}
              placeholder="例如：AI 工具、内网服务、设计素材"
              autoFocus
              className="h-9 text-[13px]"
            />
            <DialogFooter className="gap-2">
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => setGroupModal({ open: false, editing: null })}
              >
                取消
              </Button>
              <Button type="submit" size="sm" disabled={groupSaving || !groupNameDraft.trim()}>
                {groupSaving ? '保存中…' : '保存'}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Non-intrusive Toast */}
      {toast && (
        <div
          role="status"
          className={`fixed right-5 bottom-5 z-50 flex max-w-sm items-center gap-2 rounded-lg border px-3.5 py-2 text-[12.5px] shadow-lg backdrop-blur-md ${
            toast.isError
              ? 'border-destructive/40 bg-destructive/15 text-destructive'
              : 'border-border-accent bg-popover/95 text-foreground'
          }`}
        >
          <span className="truncate">{toast.message}</span>
        </div>
      )}
    </div>
  )
}
