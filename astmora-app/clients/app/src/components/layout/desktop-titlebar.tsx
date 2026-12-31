import { useQuery } from '@tanstack/react-query'
import { useNavigate, useRouterState } from '@tanstack/react-router'
import {
  AppWindow,
  ArrowLeft,
  ArrowRight,
  ArrowUpCircle,
  BookOpen,
  ClipboardList,
  Copy,
  Folder,
  FolderKanban,
  Globe,
  Home,
  KeyRound,
  LayoutGrid,
  LogOut,
  MessageSquare,
  Minus,
  Monitor,
  MonitorPlay,
  Moon,
  MoreHorizontal,
  PanelLeft,
  PanelRight,
  Plus,
  Puzzle,
  RefreshCw,
  Search,
  Settings,
  Square,
  Sun,
  Users,
  X,
  Zap,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { listAgents, listGroups, makeGroupAgentParam, parseGroupChatId } from '@/api'
import { APPS_QUERY_KEY, fetchAppsState } from '@/components/apps/api'
import { openCommandMenu } from '@/components/command-menu'
import { AstmoraLogo } from '@/components/icons/astmora-icons'
import { fetchPlugins } from '@/components/plugins/api'
import { isAppRoutePath } from '@/lib/route-search'
import {
  buildSidebarNavItems,
  entryKeyFromAppRouteSearch,
  makeSidebarEntryKey,
} from '@/lib/sidebar-nav'
import {
  invokeDesktopQuit,
  triggerUpdateCheckDialog,
  UPDATE_AVAILABLE_EVENT,
  type DesktopUpdateCheck,
} from '@/components/update-manager'
import { resolveSettingsTabTitle } from '@/lib/settings-tabs'
import {
  activateWorkspaceTab,
  clearPendingWorkspaceNav,
  closeWorkspaceTab,
  createWorkspaceTab,
  ensureWorkspaceTabsInitialized,
  normalizeWorkspaceSearch,
  refreshWorkspaceTabTitles,
  useWorkspaceTabsState,
  type WorkspaceTab,
} from '@/lib/workspace-tabs-store'
import { cleanAgentName } from '@/people'
import { useDesktopWindowDrag } from '@/lib/window-drag'
import { isTauriDesktop } from '@/server-base'
import { isLightTheme, nextCycleTheme, useTheme, type Theme } from '@/theme'

export const DESKTOP_TITLEBAR_HEIGHT_PX = 38

function invokeDesktopWindowControl<T = { ok?: boolean; maximized?: boolean }>(
  action: 'minimize' | 'toggle_maximize' | 'is_maximized' | 'start_dragging' | 'close',
): Promise<T | null> {
  // 受限上下文（面板浏览器等）没有窗口控制授权，直接短路，避免无意义的 IPC 报错。
  if (!isTauriDesktop()) return Promise.resolve(null)
  const win = window as unknown as {
    __TAURI__?: { core?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<T> } }
    __TAURI_INTERNALS__?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<T> }
  }
  const invoke = win.__TAURI__?.core?.invoke ?? win.__TAURI_INTERNALS__?.invoke
  if (typeof invoke !== 'function') return Promise.resolve(null)
  return invoke('desktop_window_control', { action }).catch(() => null)
}

function routeIcon(pathname: string) {
  if (pathname === '/' || pathname === '') return MessageSquare
  if (pathname.startsWith('/home')) return Home
  if (pathname.startsWith('/tasks')) return ClipboardList
  if (pathname.startsWith('/apps')) return LayoutGrid
  if (pathname.startsWith('/remote-control')) return MonitorPlay
  if (isAppRoutePath(pathname)) return AppWindow
  if (pathname.startsWith('/contacts')) return Users
  if (pathname.startsWith('/files')) return Folder
  if (pathname.startsWith('/world')) return Globe
  if (pathname.startsWith('/projects')) return FolderKanban
  if (pathname.startsWith('/library')) return BookOpen
  if (pathname.startsWith('/plugins')) return Puzzle
  if (pathname.startsWith('/triggers')) return Zap
  if (pathname.startsWith('/credentials')) return KeyRound
  if (pathname.startsWith('/devices')) return Settings
  if (pathname.startsWith('/settings')) return Settings
  return MessageSquare
}

function routeDisplayInfo(
  pathname: string,
  search: Record<string, unknown>,
  agentNames: Map<string, string>,
  appTitles?: Map<string, string>,
  sessionTitles?: Map<string, string>,
): { title: string; agentId?: string } {
  if (pathname === '/' || pathname === '') {
    const agentId = typeof search.agent === 'string' ? search.agent.trim() : ''
    const windowId = typeof search.window === 'string' ? search.window.trim() : ''
    const file = typeof search.file === 'string' ? search.file.trim() : ''
    if (file) {
      const base = file.split('/').pop() || file
      return { title: base, agentId: agentId || undefined }
    }
    if (agentId === '__service_notices__') {
      return { title: '服务通知' }
    }
    if (agentId === '__launcher__' || !agentId) {
      return { title: '指挥台' }
    }
    const gid = parseGroupChatId(agentId)
    if (gid) {
      return { title: agentNames.get(agentId) || `群聊 ${gid.slice(0, 8)}` }
    }
    const agentLabel = agentNames.get(agentId) || agentId
    const winKey = windowId && windowId !== 'main' ? `${agentId}::${windowId}` : ''
    const sessionTitle = winKey ? sessionTitles?.get(winKey) : undefined
    return {
      title:
        sessionTitle && sessionTitle !== agentLabel
          ? `${agentLabel} · ${sessionTitle}`
          : agentLabel,
      agentId,
    }
  }
  if (pathname.startsWith('/home')) {
    const groupId = typeof search.group === 'string' ? search.group.trim() : ''
    if (groupId) {
      return { title: agentNames.get(makeGroupAgentParam(groupId)) || `群聊 ${groupId.slice(0, 8)}` }
    }
    const agentId = typeof search.agent === 'string' ? search.agent.trim() : ''
    const windowId = typeof search.window === 'string' ? search.window.trim() : ''
    if (agentId) {
      const agentLabel = agentNames.get(agentId) || agentId
      const winKey = windowId && windowId !== 'main' ? `${agentId}::${windowId}` : ''
      const sessionTitle = winKey ? sessionTitles?.get(winKey) : undefined
      return {
        title: sessionTitle && sessionTitle !== agentLabel ? `${agentLabel} · ${sessionTitle}` : agentLabel,
        agentId,
      }
    }
    return { title: '指挥台' }
  }
  if (pathname.startsWith('/apps')) return { title: '应用' }
  if (pathname.startsWith('/remote-control')) return { title: '远程控制' }
  if (isAppRoutePath(pathname)) {
    const entryKey = entryKeyFromAppRouteSearch(search)
    if (entryKey && appTitles?.has(entryKey)) {
      return { title: appTitles.get(entryKey) || '工作台应用' }
    }
    const appId = typeof search.id === 'string' ? search.id.trim() : ''
    return { title: appId || '工作台应用' }
  }
  if (pathname.startsWith('/contacts')) {
    const agentId = typeof search.agent === 'string' ? search.agent.trim() : ''
    return {
      title: agentId ? `通讯录 · ${agentNames.get(agentId) || agentId}` : '通讯录',
      agentId: agentId || undefined,
    }
  }
  if (pathname.startsWith('/files')) {
    const p = typeof search.path === 'string' ? search.path.trim() : ''
    const leaf = p ? p.split('/').filter(Boolean).pop() : ''
    return { title: leaf ? `文件 · ${leaf}` : '文件管理' }
  }
  if (pathname.startsWith('/world')) return { title: '数字世界' }
  if (pathname.startsWith('/projects')) return { title: '项目管理' }
  if (pathname.startsWith('/library')) return { title: '资料库' }
  if (pathname.startsWith('/plugins') || pathname.startsWith('/capabilities')) return { title: '能力中心' }
  if (pathname.startsWith('/tasks')) return { title: '任务中心' }
  if (pathname.startsWith('/triggers')) return { title: '触发器' }
  if (pathname.startsWith('/credentials')) return { title: '凭证管理' }
  if (pathname.startsWith('/devices')) return { title: '设置 · 设备管理' }
  if (pathname.startsWith('/settings')) return { title: resolveSettingsTabTitle(search) }
  return { title: 'Astmora' }
}

function nextTheme(theme: Theme): Theme {
  return nextCycleTheme(theme)
}

export function DesktopTitlebar({
  sidebarOpen,
  onToggleSidebar,
}: {
  sidebarOpen: boolean
  onToggleSidebar: () => void
}) {
  const navigate = useNavigate()
  const location = useRouterState({ select: (state) => state.location })
  const { theme, setTheme } = useTheme()
  const isDesktop = isTauriDesktop()
  const isMacDesktop = useMemo(
    () =>
      isDesktop &&
      typeof navigator !== 'undefined' &&
      /Mac|Darwin/i.test(navigator.platform || navigator.userAgent || ''),
    [isDesktop],
  )

  const agentsQuery = useQuery({ queryKey: ['agents'], queryFn: listAgents, staleTime: 10_000 })
  const groupsQuery = useQuery({
    queryKey: ['groups'],
    queryFn: () => listGroups('mine'),
    staleTime: 15_000,
    retry: false,
  })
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

  const appTitleMap = useMemo(() => {
    const map = new Map<string, string>()
    const items = buildSidebarNavItems(
      pluginsQuery.data?.plugins ?? [],
      appsQuery.data?.items ?? [],
      { includeHiddenPlugins: true },
    )
    for (const item of items) {
      map.set(item.entryKey, item.title)
    }
    for (const app of appsQuery.data?.items ?? []) {
      map.set(makeSidebarEntryKey('web', app.id), app.title || app.target)
    }
    return map
  }, [appsQuery.data?.items, pluginsQuery.data?.plugins])

  const agentNameMap = useMemo(() => {
    const map = new Map<string, string>()
    for (const a of agentsQuery.data ?? []) {
      map.set(a.id, cleanAgentName(a) || a.name || a.id)
    }
    for (const g of groupsQuery.data?.groups ?? []) {
      map.set(makeGroupAgentParam(g.id), g.name || g.id)
    }
    return map
  }, [agentsQuery.data, groupsQuery.data])

  const sessionTitleMap = useMemo(() => {
    const map = new Map<string, string>()
    for (const a of agentsQuery.data ?? []) {
      for (const w of a.windows ?? []) {
        const title = (w.title || '').trim()
        if (w.id && w.id !== 'main' && title && title !== '主会话') {
          map.set(`${a.id}::${w.id}`, title)
        }
      }
    }
    return map
  }, [agentsQuery.data])

  const runningAgentIds = useMemo(() => {
    const set = new Set<string>()
    for (const a of agentsQuery.data ?? []) {
      if (a.status === 'running') set.add(a.id)
    }
    return set
  }, [agentsQuery.data])

  const currentSearch = useMemo(() => normalizeWorkspaceSearch(location.search), [location.search])

  ensureWorkspaceTabsInitialized(location.pathname, currentSearch, (p, s) =>
    routeDisplayInfo(p, s, agentNameMap, appTitleMap, sessionTitleMap),
  )
  const tabsState = useWorkspaceTabsState()
  const [maximized, setMaximized] = useState(false)
  const [menuOpen, setMenuOpen] = useState(false)
  const [availableUpdate, setAvailableUpdate] = useState<DesktopUpdateCheck | null>(null)
  const [historyState, setHistoryState] = useState({ canBack: false, canForward: false })

  const menuRef = useRef<HTMLDivElement | null>(null)
  const historyStackRef = useRef<{ items: string[]; index: number }>({
    items: [`${location.pathname}${JSON.stringify(currentSearch)}`],
    index: 0,
  })
  const historyNavRef = useRef<'back' | 'forward' | null>(null)

  // Track in-app navigation history depth for back/forward button enablement
  useEffect(() => {
    const sig = `${location.pathname}${JSON.stringify(currentSearch)}`
    const stack = historyStackRef.current
    if (historyNavRef.current === 'back') {
      stack.index = Math.max(0, stack.index - 1)
      historyNavRef.current = null
    } else if (historyNavRef.current === 'forward') {
      stack.index = Math.min(stack.items.length - 1, stack.index + 1)
      historyNavRef.current = null
    } else if (stack.items[stack.index] !== sig) {
      stack.items = stack.items.slice(0, stack.index + 1)
      stack.items.push(sig)
      if (stack.items.length > 50) {
        stack.items.shift()
      }
      stack.index = stack.items.length - 1
    }
    setHistoryState({
      canBack: stack.index > 0,
      canForward: stack.index < stack.items.length - 1,
    })
  }, [location.pathname, currentSearch])

  // Refresh live agent / group / sidebar-plugin display names in tab titles without altering route state
  useEffect(() => {
    refreshWorkspaceTabTitles((p, s) =>
      routeDisplayInfo(p, s, agentNameMap, appTitleMap, sessionTitleMap),
    )
  }, [agentNameMap, appTitleMap, sessionTitleMap, tabsState.tabs])

  // Show a subtle indicator when a newer desktop release is detected in background
  useEffect(() => {
    const onUpdateAvailable = (event: Event) => {
      const detail = (event as CustomEvent<DesktopUpdateCheck>).detail
      if (detail?.available) {
        setAvailableUpdate(detail)
      }
    }
    window.addEventListener(UPDATE_AVAILABLE_EVENT, onUpdateAvailable)
    return () => window.removeEventListener(UPDATE_AVAILABLE_EVENT, onUpdateAvailable)
  }, [])

  // Track desktop window maximize state
  useEffect(() => {
    if (!isDesktop) return
    let alive = true
    const syncMaximized = () => {
      void invokeDesktopWindowControl<{ maximized?: boolean }>('is_maximized').then((res) => {
        if (alive && typeof res?.maximized === 'boolean') {
          setMaximized(res.maximized)
        }
      })
    }
    syncMaximized()
    window.addEventListener('resize', syncMaximized)
    return () => {
      alive = false
      window.removeEventListener('resize', syncMaximized)
    }
  }, [isDesktop])

  // Close overflow menu on outside click / Escape
  useEffect(() => {
    if (!menuOpen) return
    const onPointerDown = (event: PointerEvent) => {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) {
        setMenuOpen(false)
      }
    }
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setMenuOpen(false)
    }
    window.addEventListener('pointerdown', onPointerDown)
    window.addEventListener('keydown', onKey)
    return () => {
      window.removeEventListener('pointerdown', onPointerDown)
      window.removeEventListener('keydown', onKey)
    }
  }, [menuOpen])

  const activateTab = useCallback(
    (tab: WorkspaceTab) => {
      const res = activateWorkspaceTab(tab.id)
      if (!res) return
      void Promise.resolve(
        navigate({
          to: res.tab.pathname as never,
          search: res.tab.search as never,
        }),
      ).finally(() => {
        if (res.navToken) clearPendingWorkspaceNav(res.navToken)
      })
    },
    [navigate],
  )

  const createNewTab = useCallback(() => {
    const res = createWorkspaceTab('/', (p, s) =>
      routeDisplayInfo(p, s, agentNameMap, appTitleMap, sessionTitleMap),
    )
    void Promise.resolve(
      navigate({ to: res.tab.pathname as never, search: { agent: '', window: '' } as never }),
    ).finally(() => {
      if (res.navToken) clearPendingWorkspaceNav(res.navToken)
    })
  }, [agentNameMap, appTitleMap, navigate, sessionTitleMap])

  const closeTab = useCallback(
    (tabId: string) => {
      const { navigateTo, navToken } = closeWorkspaceTab(tabId)
      if (!navigateTo) return
      void Promise.resolve(
        navigate({
          to: navigateTo.pathname as never,
          search: (navigateTo.pathname === '/' && Object.keys(navigateTo.search).length === 0
            ? { agent: '', window: '' }
            : navigateTo.search) as never,
        }),
      ).finally(() => {
        if (navToken) clearPendingWorkspaceNav(navToken)
      })
    },
    [navigate],
  )

  // Keyboard shortcuts for desktop tabs (Ctrl+T/W on Win/Linux, Cmd+T/W on macOS)
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const primaryMod = isMacDesktop
        ? event.metaKey && !event.ctrlKey
        : event.ctrlKey && !event.metaKey
      if (!primaryMod || event.altKey) return
      const key = event.key.toLowerCase()
      if (key === 't' && !event.shiftKey) {
        if (!isDesktop) return
        event.preventDefault()
        createNewTab()
      } else if (key === 'w' && !event.shiftKey && tabsState.tabs.length > 1) {
        if (!isDesktop) return
        event.preventDefault()
        closeTab(tabsState.activeId)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [isDesktop, isMacDesktop, createNewTab, closeTab, tabsState.activeId, tabsState.tabs.length])

  const handleBack = () => {
    if (!historyState.canBack) return
    historyNavRef.current = 'back'
    window.history.back()
  }

  const handleForward = () => {
    if (!historyState.canForward) return
    historyNavRef.current = 'forward'
    window.history.forward()
  }

  const handleStartWindowDrag = useCallback(() => {
    void invokeDesktopWindowControl('start_dragging')
  }, [])

  const handleToggleWindowMaximize = useCallback(async () => {
    const res = await invokeDesktopWindowControl<{ maximized?: boolean }>('toggle_maximize')
    if (typeof res?.maximized === 'boolean') setMaximized(res.maximized)
  }, [])

  const titlebarDragHandlers = useDesktopWindowDrag({
    enabled: isDesktop,
    onStartDrag: handleStartWindowDrag,
    onToggleMaximize: handleToggleWindowMaximize,
  })

  const handleToggleRightWorkbench = () => {
    if (location.pathname !== '/' && location.pathname !== '') {
      void navigate({ to: '/' as never, search: { agent: '', window: '' } as never })
      window.setTimeout(() => {
        window.dispatchEvent(new CustomEvent('astmora:toggle-right-workbench'))
      }, 60)
      return
    }
    window.dispatchEvent(new CustomEvent('astmora:toggle-right-workbench'))
  }

  const ThemeIcon = isLightTheme(theme) ? Sun : theme === 'system' ? Monitor : Moon

  return (
    <header
      {...titlebarDragHandlers}
      className="relative z-30 hidden h-9 w-full shrink-0 select-none items-center bg-sidebar text-sidebar-foreground md:flex"
      style={{ height: `${DESKTOP_TITLEBAR_HEIGHT_PX}px` }}
    >
      {/* Left: Brand logo + overflow menu + left sidebar toggle */}
      <div
        className={`flex h-full shrink-0 items-center gap-0.5 pr-1 ${
          isMacDesktop ? 'pl-[78px]' : 'pl-2.5'
        }`}
      >
        <button
          type="button"
          title="Astmora 指挥台"
          aria-label="Astmora 指挥台"
          onClick={() => {
            void navigate({ to: '/' as never, search: { agent: '', window: '' } as never })
          }}
          className="inline-flex size-7 items-center justify-center rounded-md text-foreground/90 transition-colors hover:bg-sidebar-accent hover:text-foreground"
        >
          <AstmoraLogo className="size-[17px]" />
        </button>

        <div ref={menuRef} className="relative flex items-center">
          <button
            type="button"
            title={availableUpdate ? `主菜单（发现新版本 v${availableUpdate.latest_version}）` : '主菜单'}
            aria-label="主菜单"
            aria-expanded={menuOpen}
            onClick={() => setMenuOpen((v) => !v)}
            className={`relative inline-flex size-7 items-center justify-center rounded-md transition-colors ${
              menuOpen
                ? 'bg-sidebar-accent text-foreground'
                : 'text-muted-foreground hover:bg-sidebar-accent/70 hover:text-foreground'
            }`}
          >
            <MoreHorizontal size={15} strokeWidth={1.7} />
            {availableUpdate && (
              <span
                aria-hidden="true"
                className="absolute right-1 top-1 size-1.5 rounded-full bg-emerald-500 ring-2 ring-sidebar"
              />
            )}
          </button>

          {menuOpen && (
            <div
              role="menu"
              aria-label="主菜单"
              data-native-overlay="menu"
              data-no-window-drag="true"
              onContextMenu={(event) => event.preventDefault()}
              className="absolute left-0 top-8 z-50 w-56 rounded-xl border border-border-accent/90 bg-popover p-1 text-popover-foreground shadow-[var(--shadow-popover)]"
            >
              <TitlebarMenuItem
                icon={Search}
                label="命令面板"
                shortcut={isMacDesktop ? '⌘ K' : 'Ctrl K'}
                onClick={() => {
                  setMenuOpen(false)
                  openCommandMenu()
                }}
              />
              <TitlebarMenuItem
                icon={Plus}
                label="新建标签页"
                shortcut={isDesktop ? (isMacDesktop ? '⌘ T' : 'Ctrl T') : undefined}
                onClick={() => {
                  setMenuOpen(false)
                  createNewTab()
                }}
              />
              <TitlebarMenuItem
                icon={ThemeIcon}
                label="切换外观主题"
                onClick={() => {
                  setMenuOpen(false)
                  setTheme(nextTheme(theme))
                }}
              />
              <div className="my-1 h-px bg-border" />
              <TitlebarMenuItem
                icon={ArrowUpCircle}
                label={availableUpdate ? `检查更新（v${availableUpdate.latest_version}）` : '检查更新'}
                shortcut={availableUpdate ? '有新版本' : undefined}
                onClick={() => {
                  setMenuOpen(false)
                  triggerUpdateCheckDialog()
                }}
              />
              <TitlebarMenuItem
                icon={RefreshCw}
                label="刷新工作台"
                onClick={() => {
                  setMenuOpen(false)
                  window.location.reload()
                }}
              />
              <TitlebarMenuItem
                icon={Settings}
                label="打开设置"
                onClick={() => {
                  setMenuOpen(false)
                  void navigate({ to: '/settings' as never, search: {} as never })
                }}
              />
              {isDesktop && (
                <>
                  <div className="my-1 h-px bg-border" />
                  <TitlebarMenuItem
                    icon={LogOut}
                    label="退出 Astmora"
                    onClick={() => {
                      setMenuOpen(false)
                      void invokeDesktopQuit()
                    }}
                  />
                </>
              )}
            </div>
          )}
        </div>

        <button
          type="button"
          title={
            location.pathname === '/' || location.pathname === ''
              ? sidebarOpen
                ? '收起会话栏'
                : '展开会话栏'
              : '打开指挥台与消息'
          }
          aria-label={
            location.pathname === '/' || location.pathname === ''
              ? sidebarOpen
                ? '收起会话栏'
                : '展开会话栏'
              : '打开指挥台与消息'
          }
          onClick={onToggleSidebar}
          className={`inline-flex size-7 items-center justify-center rounded-md transition-colors ${
            sidebarOpen
              ? 'text-foreground/85 hover:bg-sidebar-accent/70'
              : 'text-muted-foreground hover:bg-sidebar-accent/70 hover:text-foreground'
          }`}
        >
          <PanelLeft size={15} strokeWidth={1.65} />
        </button>
      </div>

      {/* Subtle drag spacer between left controls and history nav */}
      <div className="h-full w-3 shrink-0" />

      {/* History back / forward */}
      <div className="flex h-full shrink-0 items-center gap-0.5 pr-1.5">
        <button
          type="button"
          title="后退"
          aria-label="后退"
          disabled={!historyState.canBack}
          onClick={handleBack}
          className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-sidebar-accent/70 hover:text-foreground disabled:pointer-events-none disabled:opacity-35"
        >
          <ArrowLeft size={14} strokeWidth={1.7} />
        </button>
        <button
          type="button"
          title="前进"
          aria-label="前进"
          disabled={!historyState.canForward}
          onClick={handleForward}
          className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-sidebar-accent/70 hover:text-foreground disabled:pointer-events-none disabled:opacity-35"
        >
          <ArrowRight size={14} strokeWidth={1.7} />
        </button>
      </div>

      {/* Center: Floating pill tab strip + flexible window drag region */}
      <div className="flex h-full min-w-0 flex-1 items-center overflow-hidden">
        <div className="flex h-full min-w-0 max-w-full items-center gap-1 overflow-x-auto [scrollbar-width:none] [&::-webkit-scrollbar]:hidden">
          {tabsState.tabs.map((tab) => {
            const active = tab.id === tabsState.activeId
            const Icon = routeIcon(tab.pathname)
            const isRunning = Boolean(tab.agentId && runningAgentIds.has(tab.agentId))
            return (
              <div
                key={tab.id}
                role="tab"
                aria-selected={active}
                onClick={() => activateTab(tab)}
                onAuxClick={(event) => {
                  if (event.button === 1) {
                    event.preventDefault()
                    closeTab(tab.id)
                  }
                }}
                className={`group relative flex h-[28px] max-w-[220px] min-w-[96px] shrink-0 cursor-pointer items-center gap-1.5 rounded-[8px] pl-2.5 pr-1.5 text-[12px] transition-all duration-150 ${
                  active
                    ? 'border border-border/75 bg-background font-medium text-foreground shadow-[0_1px_2px_rgba(15,23,42,0.06)] dark:border-border/80 dark:shadow-none'
                    : 'text-muted-foreground hover:bg-sidebar-accent/65 hover:text-foreground'
                }`}
              >
                {isRunning && (
                  <span
                    aria-label="智能体运行中"
                    className="size-3 shrink-0 animate-spin rounded-full border-[1.75px] border-amber-400 border-t-transparent"
                  />
                )}
                <Icon
                  size={12.5}
                  strokeWidth={active ? 1.8 : 1.6}
                  className={`shrink-0 ${active ? 'text-foreground/80' : 'text-muted-foreground/80'}`}
                />
                <span className="min-w-0 flex-1 truncate">{tab.title}</span>
                <button
                  type="button"
                  title="关闭标签页"
                  aria-label={`关闭 ${tab.title}`}
                  onClick={(event) => {
                    event.stopPropagation()
                    closeTab(tab.id)
                  }}
                  className={`inline-flex size-4.5 shrink-0 items-center justify-center rounded transition-opacity hover:bg-muted hover:text-foreground ${
                    active ? 'opacity-55 hover:opacity-100' : 'opacity-0 group-hover:opacity-75 hover:!opacity-100'
                  }`}
                >
                  <X size={11.5} strokeWidth={1.8} />
                </button>
              </div>
            )
          })}
        </div>

        <button
          type="button"
          title="新建标签页"
          aria-label="新建标签页"
          onClick={createNewTab}
          className="ml-1 inline-flex size-6.5 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-sidebar-accent/70 hover:text-foreground"
        >
          <Plus size={14} strokeWidth={1.75} />
        </button>

        {/* Empty drag region: drag window / double-click to maximize */}
        <div className="h-full min-w-[48px] flex-1" />
      </div>

      {/* Right: Right workbench toggle + native desktop window controls */}
      <div className={`flex h-full shrink-0 items-center ${isMacDesktop ? 'pr-2' : ''}`}>
        <button
          type="button"
          title="展开/收起右侧工作台（过程 / 终端 / 浏览器 / 文件）"
          aria-label="展开/收起右侧工作台"
          onClick={handleToggleRightWorkbench}
          className="mr-1 inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-sidebar-accent/70 hover:text-foreground"
        >
          <PanelRight size={15} strokeWidth={1.65} />
        </button>

        {isDesktop && !isMacDesktop && (
          <div className="flex h-full items-center">
            <button
              type="button"
              title="最小化"
              aria-label="最小化"
              onClick={() => void invokeDesktopWindowControl('minimize')}
              className="inline-flex h-full w-[42px] items-center justify-center text-muted-foreground transition-colors hover:bg-sidebar-accent hover:text-foreground"
            >
              <Minus size={14} strokeWidth={1.6} />
            </button>
            <button
              type="button"
              title={maximized ? '向下还原' : '最大化'}
              aria-label={maximized ? '向下还原' : '最大化'}
              onClick={() =>
                void invokeDesktopWindowControl<{ maximized?: boolean }>('toggle_maximize').then((res) => {
                  if (typeof res?.maximized === 'boolean') setMaximized(res.maximized)
                })
              }
              className="inline-flex h-full w-[42px] items-center justify-center text-muted-foreground transition-colors hover:bg-sidebar-accent hover:text-foreground"
            >
              {maximized ? <Copy size={12} strokeWidth={1.6} /> : <Square size={12} strokeWidth={1.6} />}
            </button>
            <button
              type="button"
              title="关闭"
              aria-label="关闭"
              onClick={() => void invokeDesktopWindowControl('close')}
              className="inline-flex h-full w-[44px] items-center justify-center text-muted-foreground transition-colors hover:bg-[#e81123] hover:text-white"
            >
              <X size={14} strokeWidth={1.7} />
            </button>
          </div>
        )}
      </div>
    </header>
  )
}

function TitlebarMenuItem({
  icon: Icon,
  label,
  shortcut,
  onClick,
}: {
  icon: typeof Search
  label: string
  shortcut?: string
  onClick: () => void
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[12.5px] text-popover-foreground transition-colors hover:bg-accent"
    >
      <Icon size={14} strokeWidth={1.6} className="shrink-0 text-muted-foreground" />
      <span className="min-w-0 flex-1 truncate">{label}</span>
      {shortcut && <span className="text-[11px] text-muted-foreground">{shortcut}</span>}
    </button>
  )
}
