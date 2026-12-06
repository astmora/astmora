import { useQuery } from '@tanstack/react-query'
import { useNavigate, useRouterState } from '@tanstack/react-router'
import {
  ArrowLeft,
  ArrowRight,
  ArrowUpCircle,
  BookOpen,
  CircleDot,
  Copy,
  Folder,
  FolderKanban,
  Home,
  KeyRound,
  LayoutGrid,
  LogOut,
  MessageSquare,
  Minus,
  Monitor,
  MonitorSmartphone,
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
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { listAgents, listGroups, makeGroupAgentParam, parseGroupChatId } from '@/api'
import { openCommandMenu } from '@/components/command-menu'
import { AstmoraLogo } from '@/components/icons/astmora-icons'
import { ensureMessagesRoster } from '@/components/layout/app-sidebar'
import {
  invokeDesktopQuit,
  triggerUpdateCheckDialog,
  UPDATE_AVAILABLE_EVENT,
  type DesktopUpdateCheck,
} from '@/components/update-manager'
import { isTauriDesktop, SPACE_SWITCHED_EVENT } from '@/server-base'
import { useTheme, type Theme } from '@/theme'

export const DESKTOP_TITLEBAR_HEIGHT_PX = 36

const TABS_STORAGE_KEY = 'astmora.workspace.tabs.v1'
const MAX_TABS = 12

type WorkspaceTab = {
  id: string
  pathname: string
  search: Record<string, unknown>
  title: string
  agentId?: string
}

type StoredTabsState = {
  activeId: string
  tabs: WorkspaceTab[]
}

function invokeDesktopWindowControl<T = { ok?: boolean; maximized?: boolean }>(
  action: 'minimize' | 'toggle_maximize' | 'is_maximized' | 'start_dragging' | 'close',
): Promise<T | null> {
  const win = window as unknown as {
    __TAURI__?: { core?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<T> } }
    __TAURI_INTERNALS__?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<T> }
  }
  const invoke = win.__TAURI__?.core?.invoke ?? win.__TAURI_INTERNALS__?.invoke
  if (typeof invoke !== 'function') return Promise.resolve(null)
  return invoke('desktop_window_control', { action }).catch(() => null)
}

function normalizeSearch(raw: unknown): Record<string, unknown> {
  if (!raw || typeof raw !== 'object') return {}
  const out: Record<string, unknown> = {}
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
    if (v !== undefined && v !== null && v !== '') {
      out[k] = v
    }
  }
  return out
}

function routeDisplayInfo(
  pathname: string,
  search: Record<string, unknown>,
  agentNames: Map<string, string>,
): { title: string; agentId?: string } {
  if (pathname === '/' || pathname === '') {
    const agentId = typeof search.agent === 'string' ? search.agent.trim() : ''
    const file = typeof search.file === 'string' ? search.file.trim() : ''
    if (file) {
      const base = file.split('/').pop() || file
      return { title: base, agentId: agentId || undefined }
    }
    if (agentId) {
      const gid = parseGroupChatId(agentId)
      if (gid) {
        return { title: agentNames.get(agentId) || `群聊 ${gid.slice(0, 8)}` }
      }
      return { title: agentNames.get(agentId) || agentId, agentId }
    }
    return { title: '消息工作台' }
  }
  if (pathname.startsWith('/home')) return { title: '首页' }
  if (pathname.startsWith('/apps')) return { title: '应用' }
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
  if (pathname.startsWith('/projects')) return { title: '项目管理' }
  if (pathname.startsWith('/issues')) {
    const id = search.id
    return { title: id ? `问题 #${id}` : '问题和优化' }
  }
  if (pathname.startsWith('/library')) return { title: '资料库' }
  if (pathname.startsWith('/plugins')) return { title: '插件与能力' }
  if (pathname.startsWith('/credentials')) return { title: '凭证管理' }
  if (pathname.startsWith('/devices')) return { title: '设备管理' }
  if (pathname.startsWith('/settings')) return { title: '设置' }
  return { title: 'Astmora' }
}

function routeIcon(pathname: string) {
  if (pathname === '/' || pathname === '') return MessageSquare
  if (pathname.startsWith('/home')) return Home
  if (pathname.startsWith('/apps')) return LayoutGrid
  if (pathname.startsWith('/contacts')) return Users
  if (pathname.startsWith('/files')) return Folder
  if (pathname.startsWith('/projects')) return FolderKanban
  if (pathname.startsWith('/issues')) return CircleDot
  if (pathname.startsWith('/library')) return BookOpen
  if (pathname.startsWith('/plugins')) return Puzzle
  if (pathname.startsWith('/credentials')) return KeyRound
  if (pathname.startsWith('/devices')) return MonitorSmartphone
  if (pathname.startsWith('/settings')) return Settings
  return MessageSquare
}

function makeTabId() {
  return `tab-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`
}

function readStoredTabs(initialPathname: string, initialSearch: Record<string, unknown>): StoredTabsState {
  try {
    const raw = sessionStorage.getItem(TABS_STORAGE_KEY)
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<StoredTabsState>
      if (Array.isArray(parsed.tabs) && parsed.tabs.length > 0 && typeof parsed.activeId === 'string') {
        const valid = parsed.tabs
          .filter((t): t is WorkspaceTab => Boolean(t && typeof t.id === 'string' && typeof t.pathname === 'string'))
          .slice(0, MAX_TABS)
        if (valid.length > 0) {
          const activeId = valid.some((t) => t.id === parsed.activeId) ? parsed.activeId : valid[0].id
          return { activeId, tabs: valid }
        }
      }
    }
  } catch {
    // Ignore storage read errors.
  }
  const id = makeTabId()
  return {
    activeId: id,
    tabs: [
      {
        id,
        pathname: initialPathname || '/',
        search: initialSearch,
        title: routeDisplayInfo(initialPathname || '/', initialSearch, new Map()).title,
      },
    ],
  }
}

function nextTheme(theme: Theme): Theme {
  if (theme === 'light') return 'dark'
  if (theme === 'system') return 'light'
  return 'system'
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

  const agentsQuery = useQuery({ queryKey: ['agents'], queryFn: listAgents, staleTime: 10_000 })
  const groupsQuery = useQuery({
    queryKey: ['groups'],
    queryFn: () => listGroups('mine'),
    staleTime: 15_000,
    retry: false,
  })

  const agentNameMap = useMemo(() => {
    const map = new Map<string, string>()
    for (const a of agentsQuery.data ?? []) {
      map.set(a.id, a.name || a.id)
    }
    for (const g of groupsQuery.data?.groups ?? []) {
      map.set(makeGroupAgentParam(g.id), g.name || g.id)
    }
    return map
  }, [agentsQuery.data, groupsQuery.data])

  const runningAgentIds = useMemo(() => {
    const set = new Set<string>()
    for (const a of agentsQuery.data ?? []) {
      if (a.status === 'running') set.add(a.id)
    }
    return set
  }, [agentsQuery.data])

  const currentSearch = useMemo(() => normalizeSearch(location.search), [location.search])

  const [tabsState, setTabsState] = useState<StoredTabsState>(() =>
    readStoredTabs(location.pathname, normalizeSearch(location.search)),
  )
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

  // Keep active tab synced with current route & live agent display names
  useEffect(() => {
    const info = routeDisplayInfo(location.pathname, currentSearch, agentNameMap)
    setTabsState((prev) => {
      let changed = false
      const nextTabs = prev.tabs.map((tab) => {
        if (tab.id === prev.activeId) {
          const samePath = tab.pathname === location.pathname
          const sameSearch = JSON.stringify(tab.search) === JSON.stringify(currentSearch)
          if (samePath && sameSearch && tab.title === info.title && tab.agentId === info.agentId) {
            return tab
          }
          changed = true
          return {
            ...tab,
            pathname: location.pathname,
            search: currentSearch,
            title: info.title,
            agentId: info.agentId,
          }
        }
        const refreshed = routeDisplayInfo(tab.pathname, tab.search, agentNameMap)
        if (refreshed.title !== tab.title) {
          changed = true
          return { ...tab, title: refreshed.title }
        }
        return tab
      })
      return changed ? { ...prev, tabs: nextTabs } : prev
    })
  }, [location.pathname, currentSearch, agentNameMap])

  // Persist tabs across soft reloads within the window session
  useEffect(() => {
    try {
      sessionStorage.setItem(TABS_STORAGE_KEY, JSON.stringify(tabsState))
    } catch {
      // Ignore storage write errors.
    }
  }, [tabsState])

  // Reset tabs cleanly when switching host spaces
  useEffect(() => {
    const onSpaceSwitched = () => {
      const id = makeTabId()
      setTabsState({
        activeId: id,
        tabs: [{ id, pathname: '/', search: {}, title: '消息工作台' }],
      })
    }
    window.addEventListener(SPACE_SWITCHED_EVENT, onSpaceSwitched)
    return () => window.removeEventListener(SPACE_SWITCHED_EVENT, onSpaceSwitched)
  }, [])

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
    const onPointerDown = (event: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) {
        setMenuOpen(false)
      }
    }
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setMenuOpen(false)
    }
    window.addEventListener('mousedown', onPointerDown)
    window.addEventListener('keydown', onKey)
    return () => {
      window.removeEventListener('mousedown', onPointerDown)
      window.removeEventListener('keydown', onKey)
    }
  }, [menuOpen])

  const activateTab = useCallback(
    (tab: WorkspaceTab) => {
      setTabsState((prev) => (prev.activeId === tab.id ? prev : { ...prev, activeId: tab.id }))
      void navigate({
        to: tab.pathname as never,
        search: tab.search as never,
      })
    },
    [navigate],
  )

  const createNewTab = useCallback(() => {
    const targetPath = location.pathname === '/home' ? '/' : '/home'
    const id = makeTabId()
    const newTab: WorkspaceTab = {
      id,
      pathname: targetPath,
      search: {},
      title: targetPath === '/home' ? '首页' : '消息工作台',
    }
    setTabsState((prev) => {
      const trimmed = prev.tabs.length >= MAX_TABS ? prev.tabs.slice(1) : prev.tabs
      return {
        activeId: id,
        tabs: [...trimmed, newTab],
      }
    })
    void navigate({ to: targetPath as never, search: {} as never })
  }, [location.pathname, navigate])

  const closeTab = useCallback(
    (tabId: string) => {
      setTabsState((prev) => {
        if (prev.tabs.length <= 1) {
          const freshId = makeTabId()
          void navigate({ to: '/' as never, search: { agent: '', window: '' } as never })
          return {
            activeId: freshId,
            tabs: [{ id: freshId, pathname: '/', search: {}, title: '消息工作台' }],
          }
        }
        const idx = prev.tabs.findIndex((t) => t.id === tabId)
        if (idx < 0) return prev
        const nextTabs = prev.tabs.filter((t) => t.id !== tabId)
        if (prev.activeId !== tabId) {
          return { ...prev, tabs: nextTabs }
        }
        const nextActive = nextTabs[Math.min(idx, nextTabs.length - 1)]
        void navigate({
          to: nextActive.pathname as never,
          search: nextActive.search as never,
        })
        return {
          activeId: nextActive.id,
          tabs: nextTabs,
        }
      })
    },
    [navigate],
  )

  // Keyboard shortcuts for desktop tabs (Ctrl+T new tab, Ctrl+W close tab when >1 tab)
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!event.ctrlKey || event.altKey || event.metaKey) return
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
  }, [isDesktop, createNewTab, closeTab, tabsState.activeId, tabsState.tabs.length])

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

  const handleDragMouseDown = (event: React.MouseEvent<HTMLDivElement>) => {
    if (!isDesktop || event.button !== 0) return
    if (event.detail === 2) {
      void invokeDesktopWindowControl<{ maximized?: boolean }>('toggle_maximize').then((res) => {
        if (typeof res?.maximized === 'boolean') setMaximized(res.maximized)
      })
      return
    }
    void invokeDesktopWindowControl('start_dragging')
  }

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

  const ThemeIcon = theme === 'light' ? Sun : theme === 'system' ? Monitor : Moon

  return (
    <header
      className="relative z-30 hidden h-9 w-full shrink-0 select-none items-center border-b border-border bg-sidebar text-sidebar-foreground md:flex"
      style={{ height: `${DESKTOP_TITLEBAR_HEIGHT_PX}px` }}
    >
      {/* Left: Brand logo + overflow menu + left sidebar toggle */}
      <div className="flex h-full shrink-0 items-center gap-0.5 pl-2.5 pr-1">
        <button
          type="button"
          title="Astmora 工作台"
          aria-label="Astmora 工作台"
          onClick={() => {
            ensureMessagesRoster()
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
            <div className="absolute left-0 top-8 z-50 w-56 rounded-lg border border-border bg-popover p-1 text-popover-foreground shadow-lg">
              <TitlebarMenuItem
                icon={Search}
                label="命令面板"
                shortcut="Ctrl K"
                onClick={() => {
                  setMenuOpen(false)
                  openCommandMenu()
                }}
              />
              <TitlebarMenuItem
                icon={Plus}
                label="新建标签页"
                shortcut={isDesktop ? 'Ctrl T' : undefined}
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
          title={sidebarOpen ? '收起左侧导航栏' : '展开左侧导航栏'}
          aria-label={sidebarOpen ? '收起左侧导航栏' : '展开左侧导航栏'}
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
      <div
        data-tauri-drag-region={isDesktop ? '' : undefined}
        onMouseDown={handleDragMouseDown}
        className="h-full w-3 shrink-0"
      />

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

      {/* Center: Chrome/IDE-style seamless tab strip + flexible window drag region */}
      <div className="flex h-full min-w-0 flex-1 items-end overflow-hidden">
        <div className="flex h-full min-w-0 max-w-full items-end gap-0.5 overflow-x-auto [scrollbar-width:none] [&::-webkit-scrollbar]:hidden">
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
                className={`group relative flex h-[31px] max-w-[220px] min-w-[104px] shrink-0 cursor-pointer items-center gap-1.5 rounded-t-[6px] pl-2.5 pr-1.5 text-[12px] transition-colors ${
                  active
                    ? 'z-10 -mb-px border-x border-t border-border bg-background font-medium text-foreground'
                    : 'text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground'
                }`}
              >
                {isRunning && (
                  <span
                    aria-label="智能体运行中"
                    className="size-3 shrink-0 animate-spin rounded-full border-[1.75px] border-amber-400 border-t-transparent"
                  />
                )}
                <Icon
                  size={13}
                  strokeWidth={active ? 1.8 : 1.6}
                  className={`shrink-0 ${active ? 'text-foreground/85' : 'text-muted-foreground'}`}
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
                    active ? 'opacity-70 hover:opacity-100' : 'opacity-0 group-hover:opacity-75 hover:!opacity-100'
                  }`}
                >
                  <X size={12} strokeWidth={1.8} />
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
          className="mb-1 ml-1 inline-flex size-6.5 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-sidebar-accent/70 hover:text-foreground"
        >
          <Plus size={14} strokeWidth={1.75} />
        </button>

        {/* Empty drag region: drag window / double-click to maximize */}
        <div
          data-tauri-drag-region={isDesktop ? '' : undefined}
          onMouseDown={handleDragMouseDown}
          className="h-full min-w-[48px] flex-1"
        />
      </div>

      {/* Right: Right workbench toggle + native desktop window controls */}
      <div className="flex h-full shrink-0 items-center">
        <button
          type="button"
          title="展开/收起右侧工作台（过程 / 终端 / 浏览器 / 文件）"
          aria-label="展开/收起右侧工作台"
          onClick={handleToggleRightWorkbench}
          className="mr-1 inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-sidebar-accent/70 hover:text-foreground"
        >
          <PanelRight size={15} strokeWidth={1.65} />
        </button>

        {isDesktop && (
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
