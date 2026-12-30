import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, useNavigate, useRouterState } from '@tanstack/react-router'
import {
  AppWindow,
  ArrowDown,
  ArrowUp,
  BookOpen,
  Check,
  ClipboardList,
  ExternalLink,
  EyeOff,
  Folder,
  Globe,
  Home,
  KeyRound,
  LayoutGrid,
  LogOut,
  MessageSquare,
  Monitor,
  MonitorPlay,
  Moon,
  MoreHorizontal,
  Pencil,
  Plus,
  Power,
  Puzzle,
  RotateCcw,
  Search,
  Settings,
  Settings2,
  SquarePlus,
  Store,
  Sun,
  Trash2,
  Users,
  X,
  Zap,
} from 'lucide-react'
import { useEffect, useMemo, useState, type MouseEvent as ReactMouseEvent } from 'react'

import {
  closeWindow,
  computeGroupUnreadSummary,
  listAgents,
  listGroups,
  listServiceNotices,
} from '@/api'
import { listClients } from '@/client'
import {
  formatRelativeSessionTime,
  selectCleanRecentSessions,
} from '@/lib/recent-sessions'
import {
  appFaviconUrl,
  APPS_QUERY_KEY,
  createAppItem,
  DEFAULT_APP_PREFS,
  fetchAppsState,
  getTauriInvoke,
  launchLocalDesktopApp,
  openExternalUrl,
  resolveWebAppUrl,
  updateAppItem,
  type AppItem,
  type UpsertAppItemInput,
} from '@/components/apps/api'
import { LUCIDE_ICON_MAP } from '@/components/apps/app-icon'
import { AppItemModal } from '@/components/apps/app-item-modal'
import { ContextMenuSurface } from '@/components/ui/context-menu-surface'
import { openCommandMenu } from '@/components/command-menu'
import { HostSpaceSwitcher } from '@/components/host-space-switcher'
import { useStatusBarVisible } from '@/lib/status-bar'
import { getWorkTaskCounts, WORK_TASKS_UPDATED_EVENT } from '@/lib/tasks-api'
import { AstmoraLogo } from '@/components/icons/astmora-icons'
import {
  fetchPlugins,
  removePlugin,
  updateUnifiedPluginConfig,
  type PluginRecord,
} from '@/components/plugins/api'
import { NavPluginModal } from '@/components/plugins/nav-plugin-modal'
import { Sidebar, SidebarTrigger, useSidebar } from '@/components/ui/sidebar'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import { isLegacyDevicesRoutePath } from '@/lib/settings-tabs'
import { splitPluginsByKind } from '@/lib/plugin-kind'
import {
  activateSidebarEmbedInstance,
  applySidebarNavOrder,
  buildSidebarNavItems,
  dropSidebarEmbedInstance,
  HIDEABLE_BUILTIN_NAV_META,
  makeSidebarEntryKey,
  moveSidebarNavItemOrder,
  restoreAllSidebarBuiltins,
  toggleSidebarBuiltinHidden,
  useSidebarEmbedPoolState,
  useSidebarNavPrefs,
  type HideableBuiltinNavId,
  type SidebarPluginNavItem,
} from '@/lib/sidebar-nav'
import { createWorkspaceTab } from '@/lib/workspace-tabs-store'
import {
  activeSpaceSummary,
  apiUrl,
  fetchAccountAuthStatus,
  logoutMeshHub,
  OPEN_SPACE_SWITCHER_EVENT,
  SPACE_SWITCHED_EVENT,
} from '@/server-base'
import { WORKBENCH_THEMES, isLightTheme, nextCycleTheme, useTheme, type Theme } from '@/theme'

function nextTheme(theme: Theme): Theme {
  return nextCycleTheme(theme)
}

function themeLabel(theme: Theme): string {
  const entry = WORKBENCH_THEMES.find((item) => item.id === theme)
  return `外观：${entry?.label ?? theme}（点击切换）`
}

let lastDesktopAgent = ''

export function ensureMessagesRoster() {
  try {
    localStorage.setItem('astmora-roster-open', 'open')
  } catch {
    // ignore storage errors
  }
  window.dispatchEvent(new CustomEvent('astmora:ensure-roster'))
}

export function collapseMessagesRoster() {
  try {
    localStorage.setItem('astmora-roster-open', 'closed')
  } catch {
    // ignore storage errors
  }
  window.dispatchEvent(new CustomEvent('astmora:collapse-roster'))
}

export function AppSidebar({ hideBrandLogo = false }: { hideBrandLogo?: boolean } = {}) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const path = useRouterState({ select: (state) => state.location.pathname })
  const activeExtId = useRouterState({
    select: (state) => {
      if (!state.location.pathname.startsWith('/ext')) return ''
      const search = state.location.search as { id?: unknown }
      return typeof search.id === 'string' ? search.id.trim() : ''
    },
  })
  const homeRouteAgent = useRouterState({
    select: (state) => {
      if (!state.location.pathname.startsWith('/home')) return ''
      const search = state.location.search as { agent?: unknown }
      return typeof search.agent === 'string' ? search.agent : ''
    },
  })
  const homeRouteWindow = useRouterState({
    select: (state) => {
      if (!state.location.pathname.startsWith('/home')) return ''
      const search = state.location.search as { window?: unknown }
      return typeof search.window === 'string' ? search.window : ''
    },
  })
  const activeAgent = useRouterState({
    select: (state) => {
      if (state.location.pathname !== '/') return ''
      const search = state.location.search as { agent?: unknown }
      return typeof search.agent === 'string' ? search.agent : ''
    },
  })
  const activeWindow = useRouterState({
    select: (state) => {
      if (state.location.pathname !== '/') return ''
      const search = state.location.search as { window?: unknown }
      return typeof search.window === 'string' ? search.window : ''
    },
  })
  const [rosterOpenState, setRosterOpenState] = useState<boolean>(() => {
    try {
      return localStorage.getItem('astmora-roster-open') !== 'closed'
    } catch {
      return true
    }
  })

  useEffect(() => {
    const onEnsure = () => setRosterOpenState(true)
    const onCollapse = () => setRosterOpenState(false)
    const onChanged = (ev: Event) => {
      const detail = (ev as CustomEvent<{ open?: boolean }>).detail
      if (typeof detail?.open === 'boolean') setRosterOpenState(detail.open)
    }
    window.addEventListener('astmora:ensure-roster', onEnsure)
    window.addEventListener('astmora:collapse-roster', onCollapse)
    window.addEventListener('astmora:roster-changed', onChanged)
    return () => {
      window.removeEventListener('astmora:ensure-roster', onEnsure)
      window.removeEventListener('astmora:collapse-roster', onCollapse)
      window.removeEventListener('astmora:roster-changed', onChanged)
    }
  }, [])
  const fileClient = useRouterState({
    select: (state) => {
      if (!state.location.pathname.startsWith('/files')) return ''
      const search = state.location.search as { client?: unknown }
      return typeof search.client === 'string' ? search.client : ''
    },
  })
  const { isMobile, setOpenMobile, state } = useSidebar()
  const expanded = state === 'expanded'
  const statusBarVisible = useStatusBarVisible()
  const { theme, setTheme } = useTheme()
  const [spaceSummary, setSpaceSummary] = useState(() => activeSpaceSummary())

  useEffect(() => {
    if (!isMobile && activeAgent) {
      lastDesktopAgent = activeAgent
    }
  }, [isMobile, activeAgent])

  useEffect(() => {
    const resetAgent = () => {
      lastDesktopAgent = ''
      setSpaceSummary(activeSpaceSummary())
    }
    window.addEventListener(SPACE_SWITCHED_EVENT, resetAgent)
    return () => window.removeEventListener(SPACE_SWITCHED_EVENT, resetAgent)
  }, [])

  const agents = useQuery({ queryKey: ['agents'], queryFn: listAgents, staleTime: 15_000 })
  const clientsQuery = useQuery({
    queryKey: ['clients'],
    queryFn: listClients,
    staleTime: 15_000,
    retry: false,
  })
  const authStatusQuery = useQuery({
    queryKey: ['account-auth-status'],
    queryFn: fetchAccountAuthStatus,
    staleTime: 30_000,
    retry: false,
  })
  const [accountMenuPoint, setAccountMenuPoint] = useState<{ x: number; y: number } | null>(null)
  const [loggingOut, setLoggingOut] = useState(false)

  const handleLogoutAccount = async () => {
    setLoggingOut(true)
    try {
      await logoutMeshHub()
      setAccountMenuPoint(null)
    } finally {
      setLoggingOut(false)
    }
  }
  const serviceNotices = useQuery({
    queryKey: ['service-notices'],
    queryFn: () => listServiceNotices(150),
    staleTime: 10_000,
    refetchInterval: 15_000,
  })
  const groupsQuery = useQuery({
    queryKey: ['groups'],
    queryFn: () => listGroups('mine'),
    staleTime: 10_000,
    refetchInterval: 20_000,
    retry: false,
  })
  type SidebarContextMenuState =
    | { kind: 'ext'; item: SidebarPluginNavItem; index: number; x: number; y: number }
    | {
        kind: 'builtin'
        label: string
        to: '/home' | '/tasks' | '/apps' | '/remote-control' | '/' | '/contacts' | '/files' | '/world' | '/library' | '/plugins' | '/triggers' | '/credentials' | '/settings'
        search?: Record<string, unknown>
        hideableId?: HideableBuiltinNavId
        x: number
        y: number
      }
    | { kind: 'rail'; x: number; y: number }

  const [contextMenu, setContextMenu] = useState<SidebarContextMenuState | null>(null)
  const [moreToolsPoint, setMoreToolsPoint] = useState<{ x: number; y: number } | null>(null)
  const [confirmingRemoveId, setConfirmingRemoveId] = useState('')
  const [navModalOpen, setNavModalOpen] = useState(false)
  const [editingNavPlugin, setEditingNavPlugin] = useState<PluginRecord | null>(null)
  const [editingAppItem, setEditingAppItem] = useState<AppItem | null>(null)
  const [appModalOpen, setAppModalOpen] = useState(false)

  const sidebarPrefs = useSidebarNavPrefs()
  const embedPoolState = useSidebarEmbedPoolState()

  useEffect(() => {
    if (!contextMenu) {
      setConfirmingRemoveId('')
    }
  }, [contextMenu])

  const pluginsSummaryQuery = useQuery({
    queryKey: ['plugins'],
    queryFn: fetchPlugins,
    staleTime: 15_000,
    retry: false,
  })
  const appsStateQuery = useQuery({
    queryKey: APPS_QUERY_KEY,
    queryFn: fetchAppsState,
    staleTime: 15_000,
    retry: false,
  })
  const taskCountsQuery = useQuery({
    queryKey: ['work-task-counts'],
    queryFn: () => getWorkTaskCounts().catch(() => null),
    staleTime: 15_000,
    refetchInterval: 30_000,
    retry: false,
  })

  useEffect(() => {
    const onTasksUpdated = () => {
      void queryClient.invalidateQueries({ queryKey: ['work-task-counts'] })
    }
    window.addEventListener(WORK_TASKS_UPDATED_EVENT, onTasksUpdated)
    return () => window.removeEventListener(WORK_TASKS_UPDATED_EVENT, onTasksUpdated)
  }, [queryClient])

  const rawSidebarNavItems = useMemo(
    () =>
      buildSidebarNavItems(
        pluginsSummaryQuery.data?.plugins ?? [],
        appsStateQuery.data?.items ?? [],
      ),
    [appsStateQuery.data?.items, pluginsSummaryQuery.data?.plugins],
  )
  const sidebarNavItems = useMemo(
    () => applySidebarNavOrder(rawSidebarNavItems, sidebarPrefs.order),
    [rawSidebarNavItems, sidebarPrefs.order],
  )
  const hiddenBuiltinSet = useMemo(
    () => new Set<HideableBuiltinNavId>(sidebarPrefs.hiddenBuiltins),
    [sidebarPrefs.hiddenBuiltins],
  )
  const appsNetworkMode = appsStateQuery.data?.prefs?.network_mode ?? DEFAULT_APP_PREFS.network_mode

  const openRailContextMenu = (e: ReactMouseEvent) => {
    e.preventDefault()
    e.stopPropagation()
    setContextMenu({ kind: 'rail', x: e.clientX, y: e.clientY })
  }

  const openBuiltinContextMenu = (
    e: ReactMouseEvent,
    cfg: {
      label: string
      to: '/home' | '/tasks' | '/apps' | '/remote-control' | '/' | '/contacts' | '/files' | '/world' | '/library' | '/plugins' | '/triggers' | '/credentials' | '/settings'
      search?: Record<string, unknown>
      hideableId?: HideableBuiltinNavId
    },
  ) => {
    e.preventDefault()
    e.stopPropagation()
    setContextMenu({ kind: 'builtin', ...cfg, x: e.clientX, y: e.clientY })
  }

  const openInNewWorkspaceTab = (
    to: '/home' | '/tasks' | '/apps' | '/remote-control' | '/ext' | '/' | '/contacts' | '/files' | '/world' | '/library' | '/plugins' | '/triggers' | '/credentials' | '/settings',
    search?: Record<string, unknown>,
  ) => {
    createWorkspaceTab(to)
    void navigate({ to, search: (search ?? {}) as never })
  }

  const openSidebarNavItem = (
    item: SidebarPluginNavItem,
    opts: { forceExternal?: boolean; newTab?: boolean } = {},
  ) => {
    if (isMobile) setOpenMobile(false)
    if (item.source === 'app' && item.appKind === 'local' && item.rawTarget) {
      void launchLocalDesktopApp(item.rawTarget).catch(() => {})
      return
    }
    if (item.source === 'app' && item.appKind === 'agent' && item.rawTarget) {
      if (opts.newTab) createWorkspaceTab('/')
      void navigate({ to: '/', search: { agent: item.rawTarget.trim(), window: '' } })
      return
    }
    if (item.source === 'app' && item.appKind === 'route' && item.rawTarget) {
      const targetPath = item.rawTarget.trim()
      if (targetPath === '/files') {
        if (opts.newTab) createWorkspaceTab('/files')
        void navigate({ to: '/files', search: { path: '', client: fileClient } })
      } else if (targetPath === '/world') {
        if (opts.newTab) createWorkspaceTab('/world')
        void navigate({ to: '/world' })
      } else if (targetPath === '/library') {
        if (opts.newTab) createWorkspaceTab('/library')
        void navigate({ to: '/library' })
      } else if (targetPath === '/plugins') {
        if (opts.newTab) createWorkspaceTab('/plugins')
        void navigate({ to: '/plugins', search: {} })
      } else if (targetPath === '/credentials') {
        if (opts.newTab) createWorkspaceTab('/credentials')
        void navigate({ to: '/credentials' })
      } else if (isLegacyDevicesRoutePath(targetPath)) {
        if (opts.newTab) createWorkspaceTab('/settings')
        void navigate({ to: '/settings', search: { tab: 'devices' } })
      } else if (targetPath === '/settings') {
        if (opts.newTab) createWorkspaceTab('/settings')
        void navigate({ to: '/settings' })
      } else {
        if (opts.newTab) createWorkspaceTab('/home')
        void navigate({ to: '/home' })
      }
      return
    }
    if (item.uiKind === 'html' || item.uiKind === 'native') {
      if (opts.newTab) {
        createWorkspaceTab('/ext')
      }
      void navigate({ to: '/ext', search: { id: item.entryKey } })
      return
    }
    if (opts.forceExternal || item.openMode === 'external') {
      const resolved = resolveWebAppUrl(
        { target: item.url, lan_url: item.lanUrl },
        appsNetworkMode,
      )
      if (resolved.url) {
        void openExternalUrl(resolved.url).catch(() => {})
      }
      return
    }
    if (opts.newTab) {
      createWorkspaceTab('/ext')
    }
    void navigate({ to: '/ext', search: { id: item.entryKey } })
  }

  const closeNativeTabById = (tabId: string) => {
    const invoke = getTauriInvoke()
    if (!invoke) return
    void invoke('desktop_panel_browser', { action: 'close', tabId }).catch(() => {})
  }

  const handleReloadEmbedItem = (item: SidebarPluginNavItem) => {
    setContextMenu(null)
    if (item.uiKind === 'native') {
      void queryClient.invalidateQueries({
        predicate: (q) => q.queryKey[0] === 'plugin-ui-module' && q.queryKey[2] === item.sourceId,
      })
      return
    }
    if (item.uiKind === 'html') {
      void queryClient.invalidateQueries({
        predicate: (q) => q.queryKey[0] === 'plugin-ui-bundle' && q.queryKey[2] === item.sourceId,
      })
      return
    }
    dropSidebarEmbedInstance(item.entryKey, closeNativeTabById)
    if (item.url && item.openMode === 'embed') {
      const resolved = resolveWebAppUrl(
        { target: item.url, lan_url: item.lanUrl },
        appsNetworkMode,
      )
      if (activeExtId === item.entryKey && resolved.url) {
        activateSidebarEmbedInstance(
          {
            entryKey: item.entryKey,
            title: item.title,
            url: resolved.url,
            viaLan: resolved.viaLan,
          },
          closeNativeTabById,
        )
      }
    }
  }

  const handleEditSidebarNavItem = (item: SidebarPluginNavItem) => {
    setContextMenu(null)
    if (item.source === 'plugin') {
      const rec = (pluginsSummaryQuery.data?.plugins ?? []).find(
        (p) => p.manifest.id === item.sourceId,
      )
      if (rec && rec.manifest.origin === 'custom') {
        setEditingNavPlugin(rec)
        setNavModalOpen(true)
        return
      }
      void navigate({
        to: '/apps',
        search: { section: 'workbench', app: item.sourceId },
      })
      return
    }
    const appRec = (appsStateQuery.data?.items ?? []).find((a) => a.id === item.sourceId) ?? null
    if (appRec) {
      setEditingAppItem(appRec)
      setAppModalOpen(true)
      return
    }
    void navigate({ to: '/apps', search: {} })
  }

  const handleHideFromSidebar = async (item: SidebarPluginNavItem) => {
    setContextMenu(null)
    try {
      if (item.source === 'plugin') {
        await updateUnifiedPluginConfig(item.sourceId, {
          values: { nav_show_in_sidebar: false },
        })
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ['plugins'] }),
          queryClient.invalidateQueries({ queryKey: ['workbench-apps'] }),
        ])
      } else {
        await updateAppItem(item.sourceId, { pin_to_sidebar: false })
        await queryClient.invalidateQueries({ queryKey: APPS_QUERY_KEY })
      }
    } catch {
      // Ignore transient hide failures; user can retry from plugin/app settings.
    }
  }

  const handleDisablePluginFromSidebar = async (item: SidebarPluginNavItem) => {
    setContextMenu(null)
    if (item.source !== 'plugin') return
    try {
      await updateUnifiedPluginConfig(item.sourceId, { enabled: false, values: {} })
      dropSidebarEmbedInstance(item.entryKey, closeNativeTabById)
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ['plugins'] }),
        queryClient.invalidateQueries({ queryKey: ['workbench-apps'] }),
      ])
    } catch {
      // Ignore transient failure
    }
  }

  const handleRemovePluginFromSidebar = async (item: SidebarPluginNavItem) => {
    setContextMenu(null)
    if (item.source !== 'plugin') return
    try {
      await removePlugin(item.sourceId)
      dropSidebarEmbedInstance(item.entryKey, closeNativeTabById)
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ['plugins'] }),
        queryClient.invalidateQueries({ queryKey: ['workbench-apps'] }),
        queryClient.invalidateQueries({ queryKey: ['app-store'] }),
        queryClient.invalidateQueries({ queryKey: ['capability-catalog'] }),
      ])
      if (activeExtId === item.entryKey) {
        void navigate({ to: '/home' })
      }
    } catch {
      // Ignore transient failure
    }
  }

  const handleSaveEditedApp = async (input: UpsertAppItemInput, editingId?: string) => {
    if (editingId) {
      await updateAppItem(editingId, input)
    } else {
      await createAppItem(input)
    }
    await queryClient.invalidateQueries({ queryKey: APPS_QUERY_KEY })
  }

  const anyRunning = (agents.data ?? []).some((a) => a.status === 'running')
  const noticeUnread = serviceNotices.data?.unreadCount ?? 0
  const groupUnread = computeGroupUnreadSummary(groupsQuery.data)
  const totalMessagesUnread = noticeUnread + groupUnread.loudUnread

  const homeActive = path === '/home' || path.startsWith('/home/')
  const tasksActive = path === '/tasks' || path.startsWith('/tasks/')
  const appsActive = path === '/apps' || path.startsWith('/apps/')
  const remoteControlActive = path === '/remote-control' || path.startsWith('/remote-control/')
  const messagesActive = path === '/'
  const contactsActive = path.startsWith('/contacts')
  const filesActive = path.startsWith('/files')
  const worldActive = path === '/world' || path.startsWith('/world/')
  const credentialsActive = path.startsWith('/credentials')
  const triggersActive = path.startsWith('/triggers')
  const libraryActive = path.startsWith('/library')
  const pluginsActive = path.startsWith('/plugins')
  const settingsActive = path.startsWith('/settings') || path.startsWith('/devices')

  const capabilityList = useMemo(
    () => splitPluginsByKind(pluginsSummaryQuery.data?.plugins ?? []).capabilities,
    [pluginsSummaryQuery.data?.plugins],
  )
  const capabilityEnabledCount = useMemo(
    () => capabilityList.filter((p) => p.status.enabled).length,
    [capabilityList],
  )
  const capabilityAttentionTotal = useMemo(
    () => capabilityList.reduce((acc, p) => acc + (p.status.attention_count ?? 0), 0),
    [capabilityList],
  )
  const pluginsOnline = useMemo(
    () => capabilityList.some((p) => p.status.enabled && p.status.tone === 'online'),
    [capabilityList],
  )
  const onlineClientCount = useMemo(
    () => (clientsQuery.data ?? []).filter((c) => c.online).length,
    [clientsQuery.data],
  )
  const recentSidebarSessions = useMemo(
    () => selectCleanRecentSessions(agents.data ?? [], 6),
    [agents.data],
  )
  const [closingSessionKey, setClosingSessionKey] = useState('')
  const pluginsLabel =
    pluginsSummaryQuery.data !== undefined
      ? `能力中心（${capabilityEnabledCount}/${capabilityList.length} 项能力已启用）`
      : '能力中心'

  const ThemeIcon = isLightTheme(theme) ? Sun : theme === 'system' ? Monitor : Moon
  const themeTooltip = themeLabel(theme)

  const sidebarModals = (
    <>
      <NavPluginModal
        open={navModalOpen}
        editingPlugin={editingNavPlugin}
        onClose={() => {
          setNavModalOpen(false)
          setEditingNavPlugin(null)
        }}
        onCreated={(plugin) => {
          setNavModalOpen(false)
          setEditingNavPlugin(null)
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
        onSaved={() => {
          setNavModalOpen(false)
          setEditingNavPlugin(null)
        }}
      />
      <AppItemModal
        open={appModalOpen}
        onOpenChange={(open) => {
          setAppModalOpen(open)
          if (!open) setEditingAppItem(null)
        }}
        groups={appsStateQuery.data?.groups ?? []}
        defaultPinToSidebar={!editingAppItem}
        editingItem={editingAppItem}
        onSubmit={handleSaveEditedApp}
      />
    </>
  )

  if (isMobile) {
    return (
      <Sidebar variant="sidebar" collapsible="offcanvas">
        <div className="flex h-11 shrink-0 items-center justify-between border-b border-sidebar-border px-3">
          <Link
            to="/"
            search={{ agent: '', window: '' }}
            onClick={() => {
              ensureMessagesRoster()
              setOpenMobile(false)
            }}
            className="inline-flex items-center gap-2 rounded-md py-1 text-foreground transition-opacity hover:opacity-85"
          >
            <AstmoraLogo className="size-[18px] shrink-0 text-foreground" />
            <span className="text-[14px] font-medium tracking-tight">Astmora</span>
          </Link>
          <SidebarTrigger className="size-7 text-muted-foreground hover:bg-sidebar-accent hover:text-foreground" />
        </div>

        <HostSpaceSwitcher variant="drawer" onAfterSelect={() => setOpenMobile(false)} />

        <nav aria-label="功能导航" className="min-h-0 flex-1 space-y-0.5 overflow-y-auto px-2 py-2">
          <button
            type="button"
            onClick={() => {
              setOpenMobile(false)
              openCommandMenu()
            }}
            className="flex h-9 w-full items-center gap-2.5 rounded-md px-2 text-[13.5px] font-normal text-muted-foreground transition-colors hover:bg-sidebar-accent/60 hover:text-foreground"
          >
            <Search size={16} strokeWidth={1.5} className="shrink-0" />
            <span className="truncate">搜索</span>
          </button>

          <MobileNavRow
            to="/home"
            search={{}}
            active={homeActive}
            icon={Home}
            label="首页"
            onClick={() => setOpenMobile(false)}
          />
          <MobileNavRow
            to="/"
            search={{ agent: '', window: '' }}
            active={messagesActive}
            icon={MessageSquare}
            label="消息"
            dot={anyRunning ? 'running' : undefined}
            badge={totalMessagesUnread}
            onClick={() => {
              ensureMessagesRoster()
              setOpenMobile(false)
            }}
          />
          <MobileNavRow
            to="/contacts"
            search={{ agent: '' }}
            active={contactsActive}
            icon={Users}
            label="通讯录"
            onClick={() => setOpenMobile(false)}
          />
          <MobileNavRow
            to="/apps"
            search={{}}
            active={appsActive}
            icon={LayoutGrid}
            label="应用"
            onClick={() => setOpenMobile(false)}
          />
          <MobileNavRow
            to="/remote-control"
            search={{}}
            active={remoteControlActive}
            icon={MonitorPlay}
            label="远程控制"
            onClick={() => setOpenMobile(false)}
          />

          <div className="my-1.5 h-px bg-sidebar-border/70" aria-hidden />

          <MobileNavRow
            to="/files"
            search={{ path: '', client: fileClient }}
            active={filesActive}
            icon={Folder}
            label="文件管理"
            onClick={() => setOpenMobile(false)}
          />
          <MobileNavRow
            to="/world"
            search={{}}
            active={worldActive}
            icon={Globe}
            label="数字世界"
            dot={anyRunning ? 'running' : undefined}
            onClick={() => setOpenMobile(false)}
          />
          <MobileNavRow
            to="/library"
            search={{}}
            active={libraryActive}
            icon={BookOpen}
            label="资料库"
            onClick={() => setOpenMobile(false)}
          />

          <div className="my-1.5 h-px bg-sidebar-border/70" aria-hidden />

          <MobileNavRow
            to="/plugins"
            search={{}}
            active={pluginsActive}
            icon={Puzzle}
            label="能力中心"
            badge={capabilityAttentionTotal}
            onClick={() => setOpenMobile(false)}
          />
          <MobileNavRow
            to="/credentials"
            search={{}}
            active={credentialsActive}
            icon={KeyRound}
            label="凭证管理"
            onClick={() => setOpenMobile(false)}
          />

          <div className="my-1.5 h-px bg-sidebar-border/70" aria-hidden />
          <div className="flex items-center justify-between px-2 pt-1 pb-0.5 text-[11px] font-medium text-muted-foreground">
            <span>已固定应用</span>
            <button
              type="button"
              onClick={() => {
                setOpenMobile(false)
                setEditingAppItem(null)
                setAppModalOpen(true)
              }}
              className="inline-flex items-center gap-0.5 rounded px-1 py-0.5 text-[11px] text-muted-foreground hover:bg-sidebar-accent hover:text-foreground"
            >
              <Plus size={11} />
              <span>固定应用</span>
            </button>
          </div>
          {sidebarNavItems.map((item) => {
            const active = activeExtId === item.entryKey
            return (
              <div key={item.entryKey} className="flex items-center gap-1">
                <button
                  type="button"
                  aria-current={active ? 'page' : undefined}
                  onClick={() => openSidebarNavItem(item)}
                  className={`flex h-9 min-w-0 flex-1 items-center gap-2.5 rounded-md px-2 text-left text-[13.5px] font-normal transition-colors ${
                    active
                      ? 'bg-sidebar-accent text-foreground'
                      : 'text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground'
                  }`}
                >
                  <SidebarNavItemGlyph item={item} size={16} />
                  <span className="min-w-0 flex-1 truncate">{item.title}</span>
                  {item.badge && item.badge > 0 ? (
                    <span className="inline-flex h-4 min-w-4 shrink-0 items-center justify-center rounded-full bg-destructive px-1 text-[10px] leading-none font-medium text-white tabular-nums">
                      {item.badge > 99 ? '99+' : item.badge}
                    </span>
                  ) : null}
                </button>
                <button
                  type="button"
                  aria-label={`编辑 ${item.title}`}
                  onClick={() => {
                    setOpenMobile(false)
                    handleEditSidebarNavItem(item)
                  }}
                  className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-sidebar-accent hover:text-foreground"
                >
                  <Pencil size={13} />
                </button>
              </div>
            )
          })}
        </nav>

        <div className="flex h-11 shrink-0 items-center gap-1 border-t border-sidebar-border px-2.5">
          <Link
            to="/settings"
            onClick={() => setOpenMobile(false)}
            aria-current={settingsActive ? 'page' : undefined}
            className={`flex h-7 min-w-0 flex-1 items-center gap-2 rounded-md px-1.5 text-[13px] font-normal transition-colors ${
              settingsActive
                ? 'bg-sidebar-accent text-foreground'
                : 'text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground'
            }`}
          >
            <Settings size={15} strokeWidth={1.5} className="shrink-0" />
            <span className="truncate">设置</span>
          </Link>
          <button
            type="button"
            aria-label={themeTooltip}
            title={themeTooltip}
            onClick={() => setTheme(nextTheme(theme))}
            className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-sidebar-accent/60 hover:text-foreground"
          >
            <ThemeIcon size={15} strokeWidth={1.5} />
          </button>
          {authStatusQuery.data?.authenticated && (
            <button
              type="button"
              aria-label="退出登录"
              title={`退出登录（@${authStatusQuery.data.account_handle || ''}）`}
              disabled={loggingOut}
              onClick={() => void handleLogoutAccount()}
              className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-destructive/15 hover:text-destructive disabled:opacity-50"
            >
              <LogOut size={15} strokeWidth={1.5} />
            </button>
          )}
        </div>
        {sidebarModals}
      </Sidebar>
    )
  }

  const handleCloseRecentSession = async (
    e: ReactMouseEvent,
    agentId: string,
    windowId: string,
    key: string,
  ) => {
    e.preventDefault()
    e.stopPropagation()
    if (!windowId || closingSessionKey) return
    setClosingSessionKey(key)
    try {
      await closeWindow(agentId, windowId)
      await queryClient.invalidateQueries({ queryKey: ['agents'] })
      if (homeActive && homeRouteAgent === agentId && normalizedHomeWindow === windowId) {
        void navigate({ to: '/home', search: {} })
      }
    } catch {
      // ignore transient close failure
    } finally {
      setClosingSessionKey('')
    }
  }

  const normalizedActiveWindow =
    !activeWindow || activeWindow === 'main' || activeWindow === `user:${activeAgent}`
      ? ''
      : activeWindow
  const normalizedHomeWindow =
    !homeRouteWindow || homeRouteWindow === 'main' || homeRouteWindow === `user:${homeRouteAgent}`
      ? ''
      : homeRouteWindow
  const homeNewSessionActive = homeActive && !homeRouteAgent
  const messagesNavHighlighted = messagesActive && (!expanded || rosterOpenState)

  return (
    <Sidebar variant="inset" collapsible="icon">
      <div
        className={`flex h-full flex-col py-1.5 ${expanded ? 'px-1.5' : 'items-center'}`}
        onContextMenu={openRailContextMenu}
      >
        {!hideBrandLogo && (
          <div className={`flex h-10 shrink-0 items-center ${expanded ? 'justify-between px-1.5' : 'justify-center'}`}>
            <Link
              to="/"
              search={{ agent: activeAgent || lastDesktopAgent, window: '' }}
              onClick={() => ensureMessagesRoster()}
              aria-label="Astmora"
              className="inline-flex items-center gap-2 rounded-lg px-1.5 py-1 text-foreground transition-colors hover:bg-sidebar-accent"
            >
              <AstmoraLogo className="size-[19px] text-brand dark:text-brand-bright" />
              {expanded && <span className="text-[14.5px] font-semibold tracking-tight">Astmora</span>}
            </Link>
          </div>
        )}

        {!expanded && (
          <div className="mb-1 flex justify-center">
            {!statusBarVisible && <HostSpaceSwitcher variant="rail" />}
          </div>
        )}

        {expanded && (
          <div className="mb-2 px-0.5 pt-0.5">
            <Link
              to="/home"
              search={{}}
              aria-current={homeNewSessionActive ? 'page' : undefined}
              className={`flex h-9 w-full items-center gap-2 rounded-xl px-2.5 text-[13.5px] transition-all duration-150 ${
                homeNewSessionActive
                  ? 'bg-card font-semibold text-foreground shadow-[0_1px_2px_rgba(15,23,42,0.04),0_4px_12px_-4px_rgba(15,23,42,0.07)] ring-1 ring-border/80'
                  : 'border border-border/75 bg-card/75 font-medium text-foreground/90 shadow-[0_1px_2px_rgba(15,23,42,0.02)] hover:border-brand/30 hover:bg-card'
              }`}
            >
              <Plus size={15} strokeWidth={2.1} className="shrink-0 text-brand dark:text-brand-bright" />
              <span className="truncate">新建会话</span>
            </Link>
          </div>
        )}

        <nav
          aria-label="功能导航"
          className={`flex shrink-0 flex-col ${expanded ? 'w-full gap-0.5' : 'mt-0.5 items-center gap-1'}`}
        >
          {!expanded ? (
            <>
              <RailLink
                to="/home"
                search={{}}
                active={homeActive}
                expanded={false}
                icon={Home}
                shortLabel="指挥台"
                label="指挥台 · 快速发起任务与新会话"
                onContextMenu={(e) =>
                  openBuiltinContextMenu(e, { label: '指挥台', to: '/home' })
                }
              />
              <RailLink
                to="/"
                search={{ agent: activeAgent || lastDesktopAgent, window: '' }}
                active={messagesActive}
                expanded={false}
                icon={MessageSquare}
                shortLabel="消息"
                label={
                  totalMessagesUnread > 0
                    ? `消息工作台（${totalMessagesUnread} 条未读）`
                    : '消息工作台 · 智能体、群聊与服务通知'
                }
                dot={anyRunning ? 'running' : undefined}
                badge={totalMessagesUnread}
                onClick={() => ensureMessagesRoster()}
                onContextMenu={(e) =>
                  openBuiltinContextMenu(e, {
                    label: '消息工作台',
                    to: '/',
                    search: { agent: activeAgent || lastDesktopAgent, window: '' },
                  })
                }
              />
              <RailLink
                to="/tasks"
                search={{}}
                active={tasksActive}
                expanded={false}
                icon={ClipboardList}
                shortLabel="任务"
                label={
                  (taskCountsQuery.data?.needs_attention ?? 0) > 0
                    ? `任务中心（${taskCountsQuery.data?.needs_attention} 项待验收/待批准）`
                    : '任务中心 · 全智能体工作流与执行闭环'
                }
                dot={(taskCountsQuery.data?.running ?? 0) > 0 ? 'running' : undefined}
                badge={taskCountsQuery.data?.needs_attention ?? 0}
                onContextMenu={(e) =>
                  openBuiltinContextMenu(e, { label: '任务', to: '/tasks' })
                }
              />
              <RailLink
                to="/remote-control"
                search={{}}
                active={remoteControlActive}
                expanded={false}
                icon={MonitorPlay}
                shortLabel="远程控制"
                label="远程控制 · 邀请码直连控机"
                dot={onlineClientCount > 0 ? 'online' : undefined}
                onContextMenu={(e) =>
                  openBuiltinContextMenu(e, { label: '远程控制', to: '/remote-control', search: {} })
                }
              />
              <RailLink
                to="/triggers"
                search={{}}
                active={triggersActive}
                expanded={false}
                icon={Zap}
                shortLabel="自动化"
                label="自动化 · 定时任务与规则"
                onContextMenu={(e) =>
                  openBuiltinContextMenu(e, { label: '自动化', to: '/triggers' })
                }
              />
              <RailLink
                to="/plugins"
                active={pluginsActive}
                expanded={false}
                icon={Puzzle}
                shortLabel="能力中心"
                label={pluginsLabel}
                dot={pluginsOnline ? 'online' : undefined}
                badge={capabilityAttentionTotal}
                onContextMenu={(e) =>
                  openBuiltinContextMenu(e, { label: '能力中心', to: '/plugins' })
                }
              />
              <RailLink
                to="/library"
                active={libraryActive}
                expanded={false}
                icon={BookOpen}
                shortLabel="资料库"
                label="资料库 · 记忆、文档与媒体"
                onContextMenu={(e) =>
                  openBuiltinContextMenu(e, {
                    label: '资料库',
                    to: '/library',
                    hideableId: 'library',
                  })
                }
              />
              <RailLink
                to="/apps"
                search={{}}
                active={appsActive}
                expanded={false}
                icon={LayoutGrid}
                shortLabel="应用"
                label="应用 · 工作台应用、软件与网页"
                onContextMenu={(e) =>
                  openBuiltinContextMenu(e, { label: '应用', to: '/apps', search: {} })
                }
              />
              <Tooltip>
                <TooltipTrigger asChild>
                  <button
                    type="button"
                    aria-label="更多工具"
                    aria-expanded={moreToolsPoint !== null}
                    onClick={(e) => {
                      const rect = e.currentTarget.getBoundingClientRect()
                      setMoreToolsPoint((prev) =>
                        prev ? null : { x: rect.right + 8, y: rect.top },
                      )
                    }}
                    className={`inline-flex size-[34px] shrink-0 items-center justify-center rounded-[10px] transition-colors ${
                      moreToolsPoint || contactsActive || filesActive || worldActive || credentialsActive
                        ? 'bg-sidebar-accent text-foreground'
                        : 'text-muted-foreground/80 hover:bg-sidebar-accent/65 hover:text-foreground'
                    }`}
                  >
                    <MoreHorizontal size={16.5} strokeWidth={1.6} />
                  </button>
                </TooltipTrigger>
                <TooltipContent side="right" sideOffset={8}>
                  更多（通讯录 · 文件 · 数字世界 · 凭证）
                </TooltipContent>
              </Tooltip>
            </>
          ) : (
            <>
              <RailLink
                to="/"
                search={{ agent: activeAgent || lastDesktopAgent, window: '' }}
                active={messagesNavHighlighted}
                expanded={expanded}
                icon={MessageSquare}
                shortLabel="消息与群聊"
                label="消息"
                dot={anyRunning ? 'running' : undefined}
                badge={totalMessagesUnread}
                onClick={() => ensureMessagesRoster()}
                onContextMenu={(e) =>
                  openBuiltinContextMenu(e, {
                    label: '消息',
                    to: '/',
                    search: { agent: activeAgent || lastDesktopAgent, window: '' },
                  })
                }
              />
              <RailLink
                to="/tasks"
                search={{}}
                active={tasksActive}
                expanded={expanded}
                icon={ClipboardList}
                shortLabel="任务"
                label={
                  (taskCountsQuery.data?.needs_attention ?? 0) > 0
                    ? `任务中心（${taskCountsQuery.data?.needs_attention} 项待验收/待批准）`
                    : '任务中心 · 全智能体工作流与执行闭环'
                }
                dot={(taskCountsQuery.data?.running ?? 0) > 0 ? 'running' : undefined}
                badge={taskCountsQuery.data?.needs_attention ?? 0}
                onContextMenu={(e) =>
                  openBuiltinContextMenu(e, { label: '任务', to: '/tasks' })
                }
              />
              <RailLink
                to="/remote-control"
                search={{}}
                active={remoteControlActive}
                expanded={expanded}
                icon={MonitorPlay}
                shortLabel="远程控制"
                label="远程控制 · 邀请码直连控机"
                dot={onlineClientCount > 0 ? 'online' : undefined}
                onContextMenu={(e) =>
                  openBuiltinContextMenu(e, { label: '远程控制', to: '/remote-control', search: {} })
                }
              />
              <RailLink
                to="/plugins"
                active={pluginsActive}
                expanded={expanded}
                icon={Puzzle}
                shortLabel="能力中心"
                label={pluginsLabel}
                dot={pluginsOnline ? 'online' : undefined}
                badge={capabilityAttentionTotal}
                onContextMenu={(e) =>
                  openBuiltinContextMenu(e, { label: '能力中心', to: '/plugins' })
                }
              />
              <RailLink
                to="/apps"
                search={{}}
                active={appsActive}
                expanded={expanded}
                icon={LayoutGrid}
                shortLabel="应用"
                label="应用 · 工作台应用、软件与网页"
                onContextMenu={(e) =>
                  openBuiltinContextMenu(e, { label: '应用', to: '/apps', search: {} })
                }
              />
            </>
          )}
        </nav>

        {moreToolsPoint && (
          <ContextMenuSurface
            point={moreToolsPoint}
            ariaLabel="更多工作台工具"
            onClose={() => setMoreToolsPoint(null)}
            className="min-w-48"
          >
            <div className="px-2.5 py-1 text-[10.5px] font-medium text-muted-foreground">
              更多工作台工具
            </div>
            {(
              [
                { id: 'contacts', label: '通讯录', icon: Users, go: () => void navigate({ to: '/contacts', search: { agent: '' } }) },
                { id: 'files', label: '文件管理', icon: Folder, go: () => void navigate({ to: '/files', search: { path: '', client: fileClient } }) },
                { id: 'world', label: '数字世界', icon: Globe, go: () => void navigate({ to: '/world' }) },
                { id: 'credentials', label: '凭证管理', icon: KeyRound, go: () => void navigate({ to: '/credentials' }) },
              ] as const
            ).map((entry) => {
              const Icon = entry.icon
              return (
                <button
                  key={entry.id}
                  type="button"
                  onClick={() => {
                    setMoreToolsPoint(null)
                    entry.go()
                  }}
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs text-foreground transition-colors hover:bg-menu-hover"
                >
                  <Icon size={13.5} className="shrink-0 text-muted-foreground" />
                  <span className="truncate">{entry.label}</span>
                </button>
              )
            })}
          </ContextMenuSurface>
        )}

        {/* Recent Sessions & Pinned Apps Scrollable Region */}
        <div
          className={
            expanded
              ? 'my-2 h-px w-full shrink-0 bg-sidebar-border/70'
              : 'my-1.5 h-px w-5 shrink-0 bg-sidebar-border/80'
          }
          aria-hidden
        />
        <div className={`no-scrollbar flex min-h-0 w-full flex-1 flex-col overflow-y-auto py-0.5 ${expanded ? 'gap-2.5' : 'items-center gap-1.5'}`}>
          {expanded && recentSidebarSessions.length > 0 && (
            <div aria-label="最近会话" className="flex flex-col gap-0.5">
              <div className="flex items-center justify-between px-2.5 pb-1 text-[11px] font-medium text-muted-foreground/75">
                <span>最近</span>
              </div>
              {recentSidebarSessions.map((item) => {
                const isStandaloneMatch =
                  homeActive &&
                  homeRouteAgent === item.agentId &&
                  normalizedHomeWindow === item.windowId
                const isMessagesMatch =
                  messagesActive &&
                  !rosterOpenState &&
                  activeAgent === item.agentId &&
                  normalizedActiveWindow === item.windowId
                const isSessionSelected = isStandaloneMatch || isMessagesMatch
                const relTime = item.running
                  ? '进行中'
                  : formatRelativeSessionTime(item.updatedAt)
                return (
                  <div
                    key={item.key}
                    className={`group/recent relative flex h-8 w-full items-center rounded-xl transition-all ${
                      isSessionSelected
                        ? 'bg-card font-medium text-foreground shadow-[0_1px_2px_rgba(15,23,42,0.04)] ring-1 ring-border/75'
                        : 'text-foreground/80 hover:bg-sidebar-accent/70 hover:text-foreground'
                    }`}
                  >
                    <button
                      type="button"
                      title={`${item.title} · ${item.agentLabel}`}
                      aria-current={isSessionSelected ? 'page' : undefined}
                      onClick={() => {
                        void navigate({
                          to: '/home',
                          search: {
                            agent: item.agentId,
                            window: item.windowId || 'main',
                          },
                        })
                      }}
                      className="flex h-full min-w-0 flex-1 items-center justify-between gap-2 px-2.5 text-left text-[12.5px]"
                    >
                      <span className="flex min-w-0 items-center gap-1.5">
                        {item.running && (
                          <span className="size-1.5 shrink-0 rounded-full bg-status-running shadow-[0_0_0_3px_color-mix(in_srgb,var(--status-running)_18%,transparent)]" />
                        )}
                        <span className="truncate">{item.title}</span>
                      </span>
                      <span
                        className={`shrink-0 text-[10.5px] text-muted-foreground/70 ${
                          item.closable ? 'group-hover/recent:hidden' : ''
                        }`}
                      >
                        {relTime}
                      </span>
                    </button>
                    {item.closable && (
                      <button
                        type="button"
                        aria-label={`归档会话 ${item.title}`}
                        title="归档此会话"
                        disabled={closingSessionKey === item.key}
                        onClick={(e) =>
                          void handleCloseRecentSession(e, item.agentId, item.windowId, item.key)
                        }
                        className="mr-1.5 hidden size-5 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground group-hover/recent:inline-flex disabled:opacity-40"
                      >
                        <X size={12} strokeWidth={1.7} />
                      </button>
                    )}
                  </div>
                )
              })}
            </div>
          )}

          {(!expanded || sidebarNavItems.length > 0) && (
            <div
              aria-label="已固定应用"
              className={expanded ? 'flex flex-col gap-0.5' : 'flex w-full flex-col items-center gap-1.5'}
            >
              {expanded && (
                <div className="flex items-center justify-between px-2.5 pb-0.5 text-[11px] font-medium text-muted-foreground/75">
                  <span>已固定应用</span>
                  <button
                    type="button"
                    aria-label="固定应用到侧栏"
                    onClick={() => {
                      setEditingAppItem(null)
                      setAppModalOpen(true)
                    }}
                    className="inline-flex size-5 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-sidebar-accent hover:text-foreground"
                  >
                    <Plus size={12} strokeWidth={1.9} />
                  </button>
                </div>
              )}

            {sidebarNavItems.map((item, idx) => {
              const active = activeExtId === item.entryKey
              const tooltipText =
                item.source === 'plugin'
                  ? `${item.title} · 工作台应用（右键可管理）`
                  : `${item.title} · 固定应用（右键可管理）`
              if (expanded) {
                return (
                  <button
                    key={item.entryKey}
                    type="button"
                    aria-label={tooltipText}
                    aria-current={active ? 'page' : undefined}
                    onClick={() => openSidebarNavItem(item)}
                    onContextMenu={(e) => {
                      e.preventDefault()
                      e.stopPropagation()
                      setConfirmingRemoveId('')
                      setContextMenu({ kind: 'ext', item, index: idx, x: e.clientX, y: e.clientY })
                    }}
                    className={`flex h-8.5 w-full items-center justify-between gap-2 rounded-xl px-2.5 text-left text-[13px] transition-all ${
                      active
                        ? 'bg-card font-medium text-foreground shadow-[0_1px_2px_rgba(15,23,42,0.04)] ring-1 ring-border/70'
                        : 'text-muted-foreground hover:bg-sidebar-accent/65 hover:text-foreground'
                    }`}
                  >
                    <span className="flex min-w-0 items-center gap-2.5">
                      <SidebarNavItemGlyph item={item} size={16} />
                      <span className="truncate">{item.title}</span>
                    </span>
                    {item.badge && item.badge > 0 ? (
                      <span className="inline-flex h-4 min-w-4 shrink-0 items-center justify-center rounded-full bg-destructive px-1 text-[10px] leading-none font-medium text-white tabular-nums">
                        {item.badge > 99 ? '99+' : item.badge}
                      </span>
                    ) : item.dot === 'warning' ? (
                      <span className="size-1.5 shrink-0 rounded-full bg-amber-500" />
                    ) : null}
                  </button>
                )
              }
              return (
                <Tooltip key={item.entryKey}>
                  <TooltipTrigger asChild>
                    <button
                      type="button"
                      aria-label={tooltipText}
                      aria-current={active ? 'page' : undefined}
                      onClick={() => openSidebarNavItem(item)}
                      onContextMenu={(e) => {
                        e.preventDefault()
                        e.stopPropagation()
                        setConfirmingRemoveId('')
                        setContextMenu({ kind: 'ext', item, index: idx, x: e.clientX, y: e.clientY })
                      }}
                      className={`relative inline-flex size-[34px] shrink-0 items-center justify-center rounded-[10px] transition-all ${
                        active
                          ? 'bg-sidebar-accent text-foreground opacity-100'
                          : 'text-muted-foreground opacity-85 hover:bg-sidebar-accent/70 hover:text-foreground hover:opacity-100'
                      }`}
                    >
                      <SidebarNavItemGlyph item={item} size={19} />
                      {active ? (
                        <span
                          className="absolute -start-2 h-3.5 w-[2.5px] rounded-full bg-foreground"
                          aria-hidden
                        />
                      ) : null}
                      {item.badge && item.badge > 0 ? (
                        <span className="absolute -end-0.5 -top-0.5 inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-destructive px-1 text-[10px] leading-none font-medium text-white tabular-nums">
                          {item.badge > 99 ? '99+' : item.badge}
                        </span>
                      ) : item.dot === 'warning' ? (
                        <span className="absolute end-1.5 top-1.5 size-1.5 rounded-full bg-amber-500" />
                      ) : null}
                    </button>
                  </TooltipTrigger>
                  <TooltipContent side="right" sideOffset={8}>
                    {tooltipText}
                  </TooltipContent>
                </Tooltip>
              )
            })}

            {!expanded && (
              <Tooltip>
                <TooltipTrigger asChild>
                  <button
                    type="button"
                    aria-label="固定应用到侧栏"
                    onClick={() => {
                      setEditingAppItem(null)
                      setAppModalOpen(true)
                    }}
                    onContextMenu={openRailContextMenu}
                    className="inline-flex size-8 shrink-0 items-center justify-center rounded-lg border border-dashed border-sidebar-border/80 text-muted-foreground/75 transition-colors hover:border-sidebar-border hover:bg-sidebar-accent/60 hover:text-foreground"
                  >
                    <Plus size={14} strokeWidth={1.75} />
                  </button>
                </TooltipTrigger>
                <TooltipContent side="right" sideOffset={8}>
                  固定网页 / 软件到侧栏（右键可逛应用商店或自定义导航）
                </TooltipContent>
              </Tooltip>
            )}
            </div>
          )}
        </div>

        {expanded ? (
          <div className="mt-1.5 shrink-0 border-t border-sidebar-border/70 pt-2">
            {!statusBarVisible ? (
              <div className="flex items-center justify-between gap-1.5 rounded-xl border border-border/75 bg-card/85 px-2.5 py-2 shadow-[0_1px_4px_rgba(15,23,42,0.03)]">
                <button
                  type="button"
                  onClick={() => window.dispatchEvent(new CustomEvent(OPEN_SPACE_SWITCHER_EVENT))}
                  className="flex min-w-0 flex-1 items-center gap-2 text-left transition-opacity hover:opacity-80"
                  title="切换主机空间与 Mesh 节点"
                >
                  <span className="size-2 shrink-0 rounded-full bg-status-online shadow-[0_0_0_3px_color-mix(in_srgb,var(--status-online)_16%,transparent)]" />
                  <span className="flex min-w-0 flex-col">
                    <span className="truncate text-[12px] font-medium leading-tight text-foreground">
                      {spaceSummary.name}
                    </span>
                    <span className="truncate text-[10.5px] leading-tight text-muted-foreground">
                      {onlineClientCount > 0 ? `${onlineClientCount} 台设备在线` : spaceSummary.isRemote ? '远程空间' : '本地空间'}
                    </span>
                  </span>
                </button>
                <div className="flex shrink-0 items-center gap-0.5">
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <button
                        type="button"
                        aria-label={themeTooltip}
                        onClick={() => setTheme(nextTheme(theme))}
                        className="inline-flex size-7 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-sidebar-accent hover:text-foreground"
                      >
                        <ThemeIcon size={14.5} strokeWidth={1.65} />
                      </button>
                    </TooltipTrigger>
                    <TooltipContent side="top" sideOffset={6}>
                      {themeTooltip}
                    </TooltipContent>
                  </Tooltip>
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <Link
                        to="/settings"
                        aria-label="设置"
                        aria-current={settingsActive ? 'page' : undefined}
                        onContextMenu={(e) =>
                          openBuiltinContextMenu(e, { label: '设置', to: '/settings' })
                        }
                        className={`inline-flex size-7 items-center justify-center rounded-lg transition-colors ${
                          settingsActive
                            ? 'bg-brand/12 text-brand dark:text-brand-bright'
                            : 'text-muted-foreground hover:bg-sidebar-accent hover:text-foreground'
                        }`}
                      >
                        <Settings size={14.5} strokeWidth={1.65} />
                      </Link>
                    </TooltipTrigger>
                    <TooltipContent side="top" sideOffset={6}>
                      设置
                    </TooltipContent>
                  </Tooltip>
                </div>
              </div>
            ) : (
              <div className="flex items-center justify-between gap-1 px-0.5">
                {authStatusQuery.data?.authenticated ? (
                  <button
                    type="button"
                    aria-label={`账号：@${authStatusQuery.data.account_handle || 'user'}`}
                    onClick={(e) => {
                      const rect = e.currentTarget.getBoundingClientRect()
                      setAccountMenuPoint({ x: rect.right + 8, y: rect.top - 10 })
                    }}
                    className="flex min-w-0 flex-1 items-center gap-2 rounded-xl px-1.5 py-1 text-left transition-colors hover:bg-sidebar-accent/70"
                  >
                    <span className="inline-flex size-6.5 shrink-0 items-center justify-center overflow-hidden rounded-full border border-brand/30 bg-brand/12 text-[10.5px] font-semibold text-brand dark:text-brand-bright">
                      {authStatusQuery.data.account_avatar_url ? (
                        <img
                          src={authStatusQuery.data.account_avatar_url}
                          alt=""
                          className="size-full object-cover"
                        />
                      ) : (
                        (
                          authStatusQuery.data.account_display_name ||
                          authStatusQuery.data.account_handle ||
                          'A'
                        )
                          .slice(0, 1)
                          .toUpperCase()
                      )}
                    </span>
                    <span className="truncate text-[12.5px] font-medium text-foreground/90">
                      {authStatusQuery.data.account_display_name ||
                        authStatusQuery.data.account_handle ||
                        '已登录'}
                    </span>
                  </button>
                ) : (
                  <Link
                    to="/settings"
                    aria-current={settingsActive ? 'page' : undefined}
                    onContextMenu={(e) =>
                      openBuiltinContextMenu(e, { label: '设置', to: '/settings' })
                    }
                    className={`flex h-8 min-w-0 flex-1 items-center gap-2 rounded-xl px-2 text-[13px] transition-colors ${
                      settingsActive
                        ? 'bg-card font-medium text-foreground shadow-[0_1px_2px_rgba(15,23,42,0.04)] ring-1 ring-border/75'
                        : 'text-muted-foreground hover:bg-sidebar-accent/70 hover:text-foreground'
                    }`}
                  >
                    <Settings size={15} strokeWidth={1.65} className="shrink-0" />
                    <span className="truncate">设置</span>
                  </Link>
                )}

                <div className="flex shrink-0 items-center gap-0.5">
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <button
                        type="button"
                        aria-label={themeTooltip}
                        onClick={() => setTheme(nextTheme(theme))}
                        className="inline-flex size-7.5 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-sidebar-accent hover:text-foreground"
                      >
                        <ThemeIcon size={15} strokeWidth={1.65} />
                      </button>
                    </TooltipTrigger>
                    <TooltipContent side="top" sideOffset={6}>
                      {themeTooltip}
                    </TooltipContent>
                  </Tooltip>
                  {authStatusQuery.data?.authenticated && (
                    <Tooltip>
                      <TooltipTrigger asChild>
                        <Link
                          to="/settings"
                          aria-label="设置"
                          aria-current={settingsActive ? 'page' : undefined}
                          onContextMenu={(e) =>
                            openBuiltinContextMenu(e, { label: '设置', to: '/settings' })
                          }
                          className={`inline-flex size-7.5 items-center justify-center rounded-lg transition-colors ${
                            settingsActive
                              ? 'bg-card text-brand shadow-xs ring-1 ring-border/70 dark:text-brand-bright'
                              : 'text-muted-foreground hover:bg-sidebar-accent hover:text-foreground'
                          }`}
                        >
                          <Settings size={15} strokeWidth={1.65} />
                        </Link>
                      </TooltipTrigger>
                      <TooltipContent side="top" sideOffset={6}>
                        设置
                      </TooltipContent>
                    </Tooltip>
                  )}
                </div>
              </div>
            )}
          </div>
        ) : (
          <div className="mt-auto flex shrink-0 flex-col items-center gap-1.5 pt-2 pb-1">
            <Tooltip>
              <TooltipTrigger asChild>
                <button
                  type="button"
                  aria-label={themeTooltip}
                  onClick={() => setTheme(nextTheme(theme))}
                  className="inline-flex size-[34px] items-center justify-center rounded-[10px] text-muted-foreground/80 transition-colors hover:bg-sidebar-accent/65 hover:text-foreground"
                >
                  <ThemeIcon size={16} strokeWidth={1.6} />
                </button>
              </TooltipTrigger>
              <TooltipContent side="right" sideOffset={8}>
                {themeTooltip}
              </TooltipContent>
            </Tooltip>

            <RailLink
              to="/settings"
              active={settingsActive}
              expanded={false}
              icon={Settings}
              label="设置"
              onContextMenu={(e) =>
                openBuiltinContextMenu(e, { label: '设置', to: '/settings' })
              }
            />

            {authStatusQuery.data?.authenticated && (
              <Tooltip>
                <TooltipTrigger asChild>
                  <button
                    type="button"
                    aria-label={`账号：@${authStatusQuery.data.account_handle || 'user'}`}
                    onClick={(e) => {
                      const rect = e.currentTarget.getBoundingClientRect()
                      setAccountMenuPoint({ x: rect.right + 8, y: rect.bottom - 10 })
                    }}
                    className="mt-0.5 inline-flex size-[26px] items-center justify-center overflow-hidden rounded-full border border-border/80 bg-sidebar-accent text-[11px] font-semibold text-foreground transition-colors hover:border-border-accent"
                  >
                    {authStatusQuery.data.account_avatar_url ? (
                      <img
                        src={authStatusQuery.data.account_avatar_url}
                        alt=""
                        className="size-full object-cover"
                      />
                    ) : (
                      (
                        authStatusQuery.data.account_display_name ||
                        authStatusQuery.data.account_handle ||
                        'A'
                      )
                        .slice(0, 1)
                        .toUpperCase()
                    )}
                  </button>
                </TooltipTrigger>
                <TooltipContent side="right" sideOffset={8}>
                  @{authStatusQuery.data.account_handle}
                  {authStatusQuery.data.account_email
                    ? ` · ${authStatusQuery.data.account_email}`
                    : ''}
                </TooltipContent>
              </Tooltip>
            )}
          </div>
        )}
      </div>

      {accountMenuPoint && authStatusQuery.data?.authenticated && (
        <ContextMenuSurface
          point={accountMenuPoint}
          ariaLabel="账号菜单"
          onClose={() => setAccountMenuPoint(null)}
          className="w-56 p-1.5"
        >
          <div className="space-y-0.5 px-2.5 py-1.5">
            <div className="truncate text-xs font-medium text-foreground">
              {authStatusQuery.data.account_display_name ||
                `@${authStatusQuery.data.account_handle}`}
            </div>
            <div className="truncate text-[11px] text-muted-foreground">
              @{authStatusQuery.data.account_handle}
              {authStatusQuery.data.account_email
                ? ` · ${authStatusQuery.data.account_email}`
                : ''}
            </div>
          </div>
          <div className="my-1 h-px bg-border" />
          <button
            type="button"
            disabled={loggingOut}
            onClick={() => void handleLogoutAccount()}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-xs text-destructive hover:bg-destructive/12 disabled:opacity-50"
          >
            <LogOut size={13} />
            <span>{loggingOut ? '正在退出…' : '退出登录'}</span>
          </button>
        </ContextMenuSurface>
      )}

      {/* Unified Right-Click Context Menus */}
      {contextMenu?.kind === 'ext' && (() => {
        const { item, index } = contextMenu
        const pluginRec =
          item.source === 'plugin'
            ? (pluginsSummaryQuery.data?.plugins ?? []).find((p) => p.manifest.id === item.sourceId)
            : undefined
        const isAliveEmbed = embedPoolState.instances.some((inst) => inst.entryKey === item.entryKey)
        const canMoveUp = index > 0
        const canMoveDown = index < sidebarNavItems.length - 1
        const canRemove = Boolean(pluginRec?.manifest.removable)

        return (
          <ContextMenuSurface
            point={{ x: contextMenu.x, y: contextMenu.y }}
            ariaLabel={`${item.title} 菜单`}
            onClose={() => setContextMenu(null)}
            repositionKey={`${item.entryKey}:${confirmingRemoveId}`}
            className="w-52 p-1.5"
          >
            <div className="truncate px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
              {item.title}
            </div>
            <button
              type="button"
              onClick={() => {
                setContextMenu(null)
                openSidebarNavItem(item)
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
            >
              <AppWindow size={13} className="text-muted-foreground" />
              <span>打开</span>
            </button>
            {item.openMode === 'embed' && item.url && (
              <button
                type="button"
                onClick={() => {
                  setContextMenu(null)
                  openSidebarNavItem(item, { newTab: true })
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
              >
                <SquarePlus size={13} className="text-muted-foreground" />
                <span>在新标签页打开</span>
              </button>
            )}
            {item.uiKind !== 'html' && item.uiKind !== 'native' && item.url && (
              <button
                type="button"
                onClick={() => {
                  setContextMenu(null)
                  openSidebarNavItem(item, { forceExternal: true })
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
              >
                <ExternalLink size={13} className="text-muted-foreground" />
                <span>外部浏览器打开</span>
              </button>
            )}
            {isAliveEmbed && (
              <button
                type="button"
                onClick={() => handleReloadEmbedItem(item)}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
              >
                <RotateCcw size={13} className="text-muted-foreground" />
                <span>重载应用实例</span>
              </button>
            )}

            <div className="my-1 h-px bg-border" />

            <button
              type="button"
              onClick={() => handleEditSidebarNavItem(item)}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
            >
              <Pencil size={13} className="text-muted-foreground" />
              <span>
                {item.source === 'plugin'
                  ? pluginRec?.manifest.origin === 'custom'
                    ? '编辑应用…'
                    : '应用配置与详情'
                  : '编辑应用…'}
              </span>
            </button>
            {item.source === 'plugin' && pluginRec?.manifest.origin === 'custom' && (
              <button
                type="button"
                onClick={() => {
                  setContextMenu(null)
                  void navigate({
                    to: '/apps',
                    search: { section: 'workbench', app: item.sourceId },
                  })
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
              >
                <Settings2 size={13} className="text-muted-foreground" />
                <span>应用配置与详情</span>
              </button>
            )}

            {sidebarNavItems.length > 1 && (
              <>
                <button
                  type="button"
                  disabled={!canMoveUp}
                  onClick={() => {
                    moveSidebarNavItemOrder(sidebarNavItems, item.entryKey, -1)
                    setContextMenu(null)
                  }}
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent disabled:pointer-events-none disabled:opacity-40"
                >
                  <ArrowUp size={13} className="text-muted-foreground" />
                  <span>上移一位</span>
                </button>
                <button
                  type="button"
                  disabled={!canMoveDown}
                  onClick={() => {
                    moveSidebarNavItemOrder(sidebarNavItems, item.entryKey, 1)
                    setContextMenu(null)
                  }}
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent disabled:pointer-events-none disabled:opacity-40"
                >
                  <ArrowDown size={13} className="text-muted-foreground" />
                  <span>下移一位</span>
                </button>
              </>
            )}

            <div className="my-1 h-px bg-border" />

            <button
              type="button"
              onClick={() => void handleHideFromSidebar(item)}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <EyeOff size={13} />
              <span>从左侧导航隐藏</span>
            </button>
            {item.source === 'plugin' && (
              <button
                type="button"
                onClick={() => void handleDisablePluginFromSidebar(item)}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-muted-foreground hover:bg-accent hover:text-foreground"
              >
                <Power size={13} />
                <span>停用此应用</span>
              </button>
            )}
            {canRemove &&
              (confirmingRemoveId === item.sourceId ? (
                <button
                  type="button"
                  onClick={() => void handleRemovePluginFromSidebar(item)}
                  className="flex w-full items-center gap-2 rounded-md bg-destructive/15 px-2.5 py-1.5 text-left font-medium text-destructive hover:bg-destructive/20"
                >
                  <Trash2 size={13} />
                  <span>再次点击确认卸载</span>
                </button>
              ) : (
                <button
                  type="button"
                  onClick={() => setConfirmingRemoveId(item.sourceId)}
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-destructive hover:bg-destructive/12"
                >
                  <Trash2 size={13} />
                  <span>卸载应用</span>
                </button>
              ))}
          </ContextMenuSurface>
        )
      })()}

      {contextMenu?.kind === 'builtin' && (
        <ContextMenuSurface
          point={{ x: contextMenu.x, y: contextMenu.y }}
          ariaLabel={`${contextMenu.label} 菜单`}
          onClose={() => setContextMenu(null)}
          repositionKey={`${contextMenu.label}:${sidebarPrefs.hiddenBuiltins.length}`}
          className="w-48 p-1.5"
        >
          <div className="truncate px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
            {contextMenu.label}
          </div>
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              const target = contextMenu
              setContextMenu(null)
              openInNewWorkspaceTab(target.to, target.search)
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
          >
            <SquarePlus size={13} className="text-muted-foreground" />
            <span>在新标签页打开</span>
          </button>
          {contextMenu.hideableId && (
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                toggleSidebarBuiltinHidden(contextMenu.hideableId!)
                setContextMenu(null)
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <EyeOff size={13} />
              <span>从导航栏隐藏</span>
            </button>
          )}
          <div className="my-1 h-px bg-border" />
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setContextMenu(null)
              setEditingAppItem(null)
              setAppModalOpen(true)
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
          >
            <Plus size={13} className="text-muted-foreground" />
            <span>固定应用到侧栏…</span>
          </button>
          {sidebarPrefs.hiddenBuiltins.length > 0 && (
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                restoreAllSidebarBuiltins()
                setContextMenu(null)
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <RotateCcw size={13} />
              <span>恢复全部隐藏项（{sidebarPrefs.hiddenBuiltins.length}）</span>
            </button>
          )}
        </ContextMenuSurface>
      )}

      {contextMenu?.kind === 'rail' && (
        <ContextMenuSurface
          point={{ x: contextMenu.x, y: contextMenu.y }}
          ariaLabel="导航栏扩展与自定义"
          onClose={() => setContextMenu(null)}
          repositionKey={sidebarPrefs.hiddenBuiltins.length}
          className="w-56 p-1.5"
        >
          <div className="px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
            导航栏扩展与自定义
          </div>
          <button
            type="button"
            onClick={() => {
              setContextMenu(null)
              setEditingAppItem(null)
              setAppModalOpen(true)
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left font-medium hover:bg-accent"
          >
            <Plus size={13} className="text-muted-foreground" />
            <span>固定网页 / 软件到侧栏…</span>
          </button>
          <button
            type="button"
            onClick={() => {
              setContextMenu(null)
              void navigate({ to: '/apps', search: { view: 'store' } })
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
          >
            <Store size={13} className="text-muted-foreground" />
            <span>逛应用商店安装工作台应用</span>
          </button>
          <button
            type="button"
            onClick={() => {
              setContextMenu(null)
              setEditingNavPlugin(null)
              setNavModalOpen(true)
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
          >
            <LayoutGrid size={13} className="text-muted-foreground" />
            <span>新建自定义交互应用 (HTML)…</span>
          </button>
          <button
            type="button"
            onClick={() => {
              setContextMenu(null)
              void navigate({ to: '/plugins', search: { tab: 'plugins' } })
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
          >
            <Puzzle size={13} className="text-muted-foreground" />
            <span>管理能力中心</span>
          </button>

          <div className="my-1 h-px bg-border" />
          <div className="px-2.5 py-1 text-[11px] text-muted-foreground">
            内置导航显示开关
          </div>
          {HIDEABLE_BUILTIN_NAV_META.map((entry) => {
            const visible = !hiddenBuiltinSet.has(entry.id)
            return (
              <button
                key={entry.id}
                type="button"
                onClick={() => toggleSidebarBuiltinHidden(entry.id)}
                className="flex w-full items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-accent"
              >
                <span className={visible ? 'text-foreground' : 'text-muted-foreground'}>
                  {entry.label}
                </span>
                <span
                  className={`inline-flex size-4 items-center justify-center rounded ${
                    visible ? 'text-foreground' : 'text-transparent'
                  }`}
                >
                  <Check size={12.5} />
                </span>
              </button>
            )
          })}
          {sidebarPrefs.hiddenBuiltins.length > 0 && (
            <>
              <div className="my-1 h-px bg-border" />
              <button
                type="button"
                onClick={() => {
                  restoreAllSidebarBuiltins()
                  setContextMenu(null)
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-muted-foreground hover:bg-accent hover:text-foreground"
              >
                <RotateCcw size={13} />
                <span>恢复默认导航栏</span>
              </button>
            </>
          )}
        </ContextMenuSurface>
      )}

      {sidebarModals}
    </Sidebar>
  )
}

function SidebarNavItemGlyph({
  item,
  size = 18,
}: {
  item: SidebarPluginNavItem
  size?: number
}) {
  const [imgFailed, setImgFailed] = useState(false)
  const imageSrc = (() => {
    if (item.iconKind === 'image' && item.iconValue.trim()) {
      const raw = item.iconValue.trim()
      return raw.startsWith('/api/') ? apiUrl(raw) : raw
    }
    if ((item.iconKind === 'auto' || item.iconKind === 'favicon') && item.url) {
      return appFaviconUrl(item.url || item.lanUrl)
    }
    return ''
  })()

  useEffect(() => {
    setImgFailed(false)
  }, [imageSrc])

  if (imageSrc && !imgFailed) {
    return (
      <img
        src={imageSrc}
        alt=""
        loading="lazy"
        draggable={false}
        onError={() => setImgFailed(true)}
        style={{ width: size, height: size }}
        className="shrink-0 rounded-[5px] object-cover"
      />
    )
  }

  if (item.iconKind === 'text' && item.iconValue.trim()) {
    return (
      <span
        className="inline-flex shrink-0 items-center justify-center text-[13px] leading-none font-semibold select-none"
        style={item.accentColor ? { color: item.accentColor } : undefined}
      >
        {item.iconValue.trim().slice(0, 2)}
      </span>
    )
  }

  const lucideKey =
    item.iconKind === 'lucide' && item.iconValue.trim()
      ? item.iconValue.trim()
      : item.iconValue.trim() && LUCIDE_ICON_MAP[item.iconValue.trim()]
        ? item.iconValue.trim()
        : ''
  const LucideComp = lucideKey ? LUCIDE_ICON_MAP[lucideKey] : undefined
  if (LucideComp) {
    return (
      <LucideComp
        size={size}
        strokeWidth={1.65}
        className="shrink-0"
        style={item.accentColor ? { color: item.accentColor } : undefined}
      />
    )
  }

  const initial = (item.title.trim() || 'A').slice(0, 1).toUpperCase()
  return (
    <span
      className="inline-flex size-5 shrink-0 items-center justify-center rounded-md border border-border/80 bg-muted/60 text-[11px] font-semibold text-foreground select-none"
      style={
        item.accentColor
          ? {
              backgroundColor: `${item.accentColor}1c`,
              borderColor: `${item.accentColor}40`,
              color: item.accentColor,
            }
          : undefined
      }
    >
      {initial}
    </span>
  )
}

function RailLink({
  to,
  search,
  active,
  expanded = false,
  icon: Icon,
  shortLabel,
  label,
  dot,
  badge,
  onClick,
  onContextMenu,
}: {
  to: '/home' | '/tasks' | '/apps' | '/remote-control' | '/' | '/contacts' | '/files' | '/world' | '/library' | '/plugins' | '/triggers' | '/credentials' | '/settings'
  search?: Record<string, unknown>
  active: boolean
  expanded?: boolean
  icon: typeof MessageSquare
  shortLabel?: string
  label: string
  dot?: 'online' | 'running'
  badge?: number
  onClick?: () => void
  onContextMenu?: (event: ReactMouseEvent) => void
}) {
  if (expanded) {
    return (
      <Link
        to={to}
        search={search as never}
        onClick={onClick}
        onContextMenu={onContextMenu}
        title={label}
        aria-current={active ? 'page' : undefined}
        className={`flex h-9 w-full items-center justify-between gap-2 rounded-xl px-2.5 text-[13.5px] transition-all duration-150 ${
          active
            ? 'bg-card font-medium text-foreground shadow-[0_1px_2px_rgba(15,23,42,0.04),0_4px_12px_-4px_rgba(15,23,42,0.07)] ring-1 ring-border/75'
            : 'font-normal text-muted-foreground hover:bg-sidebar-accent/70 hover:text-foreground'
        }`}
      >
        <span className="flex min-w-0 items-center gap-2.5">
          <Icon
            size={16}
            strokeWidth={active ? 1.9 : 1.65}
            className={`shrink-0 ${active ? 'text-brand dark:text-brand-bright' : ''}`}
          />
          <span className="truncate">{shortLabel || label}</span>
        </span>
        {badge && badge > 0 ? (
          <span className="inline-flex h-4.5 min-w-4.5 shrink-0 items-center justify-center rounded-full bg-brand/12 px-1.5 text-[10.5px] leading-none font-semibold text-brand tabular-nums dark:bg-brand/20 dark:text-brand-bright">
            {badge > 99 ? '99+' : badge}
          </span>
        ) : dot ? (
          <span
            className={`size-1.5 shrink-0 rounded-full ${
              dot === 'online'
                ? 'bg-status-online shadow-[0_0_0_3px_color-mix(in_srgb,var(--status-online)_15%,transparent)]'
                : 'bg-status-running shadow-[0_0_0_3px_color-mix(in_srgb,var(--status-running)_15%,transparent)]'
            }`}
          />
        ) : null}
      </Link>
    )
  }

  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Link
          to={to}
          search={search as never}
          onClick={onClick}
          onContextMenu={onContextMenu}
          aria-label={label}
          aria-current={active ? 'page' : undefined}
          className={`relative inline-flex size-[34px] items-center justify-center rounded-[10px] transition-colors ${
            active
              ? 'bg-sidebar-accent text-foreground'
              : 'text-muted-foreground/80 hover:bg-sidebar-accent/65 hover:text-foreground'
          }`}
        >
          <Icon size={16.5} strokeWidth={active ? 1.85 : 1.6} />
          {active ? (
            <span
              className="absolute -start-2 h-3.5 w-[2.5px] rounded-full bg-foreground"
              aria-hidden
            />
          ) : null}
          {badge && badge > 0 ? (
            <span className="absolute right-1.5 top-1.5 size-1.5 rounded-full bg-brand ring-2 ring-sidebar dark:bg-brand-bright" />
          ) : dot ? (
            <span
              className={`absolute right-1.5 top-1.5 size-1.5 rounded-full ring-2 ring-sidebar ${
                dot === 'online' ? 'bg-status-online' : 'bg-status-running'
              }`}
            />
          ) : null}
        </Link>
      </TooltipTrigger>
      <TooltipContent side="right" sideOffset={8}>
        {label}
      </TooltipContent>
    </Tooltip>
  )
}

function MobileNavRow({
  to,
  search,
  active,
  icon: Icon,
  label,
  dot,
  badge,
  onClick,
}: {
  to: '/home' | '/apps' | '/remote-control' | '/' | '/contacts' | '/files' | '/world' | '/library' | '/plugins' | '/credentials'
  search: Record<string, unknown>
  active: boolean
  icon: typeof MessageSquare
  label: string
  dot?: 'running'
  badge?: number
  onClick: () => void
}) {
  return (
    <Link
      to={to}
      search={search as never}
      onClick={onClick}
      aria-current={active ? 'page' : undefined}
      className={`flex h-9 w-full items-center gap-2.5 rounded-lg px-2.5 text-[13.5px] transition-colors ${
        active
          ? 'bg-brand/12 font-medium text-brand dark:bg-brand/18 dark:text-brand-bright'
          : 'font-normal text-muted-foreground hover:bg-sidebar-accent/65 hover:text-foreground'
      }`}
    >
      <Icon size={16} strokeWidth={1.5} className="shrink-0" />
      <span className="min-w-0 flex-1 truncate">{label}</span>
      {badge && badge > 0 ? (
        <span className="inline-flex h-4 min-w-4 shrink-0 items-center justify-center rounded-full bg-destructive px-1 text-[10px] leading-none font-medium text-white tabular-nums">
          {badge > 99 ? '99+' : badge}
        </span>
      ) : dot === 'running' ? (
        <span className="size-1.5 shrink-0 rounded-full bg-status-running" aria-label="运行中" />
      ) : null}
    </Link>
  )
}
