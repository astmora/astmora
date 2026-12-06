import { useQuery } from '@tanstack/react-query'
import { Link, useRouterState } from '@tanstack/react-router'
import {
  BookOpen,
  CircleDot,
  Folder,
  FolderKanban,
  Home,
  KeyRound,
  LayoutGrid,
  MessageSquare,
  Monitor,
  MonitorSmartphone,
  Moon,
  Puzzle,
  Search,
  Settings,
  Sun,
  Users,
} from 'lucide-react'
import { useEffect } from 'react'

import { computeGroupUnreadSummary, listAgents, listGroups, listServiceNotices } from '@/api'
import { isMoraLinkClient, listClients } from '@/client'
import { openCommandMenu } from '@/components/command-menu'
import { HostSpaceSwitcher } from '@/components/host-space-switcher'
import { AstmoraLogo } from '@/components/icons/astmora-icons'
import { fetchPlugins } from '@/components/plugins/api'
import { Sidebar, SidebarTrigger, useSidebar } from '@/components/ui/sidebar'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import { SPACE_SWITCHED_EVENT } from '@/server-base'
import { WORKBENCH_THEMES, useTheme, type Theme } from '@/theme'

function nextTheme(theme: Theme): Theme {
  if (theme === 'light') return 'dark'
  if (theme === 'system') return 'light'
  return 'system'
}

function themeLabel(theme: Theme): string {
  const entry = WORKBENCH_THEMES.find((item) => item.id === theme)
  return `外观：${entry?.label ?? theme}（点击切换）`
}

let lastDesktopAgent = ''

export function ensureMessagesRoster() {
  window.dispatchEvent(new CustomEvent('astmora:ensure-roster'))
}

export function AppSidebar({ hideBrandLogo = false }: { hideBrandLogo?: boolean } = {}) {
  const path = useRouterState({ select: (state) => state.location.pathname })
  const activeAgent = useRouterState({
    select: (state) => {
      if (state.location.pathname !== '/') return ''
      const search = state.location.search as { agent?: unknown }
      return typeof search.agent === 'string' ? search.agent : ''
    },
  })
  const fileClient = useRouterState({
    select: (state) => {
      if (!state.location.pathname.startsWith('/files')) return ''
      const search = state.location.search as { client?: unknown }
      return typeof search.client === 'string' ? search.client : ''
    },
  })
  const { isMobile, setOpenMobile } = useSidebar()
  const { theme, setTheme } = useTheme()

  useEffect(() => {
    if (!isMobile && activeAgent) {
      lastDesktopAgent = activeAgent
    }
  }, [isMobile, activeAgent])

  useEffect(() => {
    const resetAgent = () => {
      lastDesktopAgent = ''
    }
    window.addEventListener(SPACE_SWITCHED_EVENT, resetAgent)
    return () => window.removeEventListener(SPACE_SWITCHED_EVENT, resetAgent)
  }, [])

  const agents = useQuery({ queryKey: ['agents'], queryFn: listAgents, staleTime: 15_000 })
  const clients = useQuery({ queryKey: ['clients'], queryFn: listClients, staleTime: 15_000 })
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
  const pluginsSummaryQuery = useQuery({
    queryKey: ['plugins'],
    queryFn: fetchPlugins,
    staleTime: 15_000,
    retry: false,
  })

  const clientList = (clients.data ?? []).filter((c) => !isMoraLinkClient(c))
  const workClient = clientList.find((c) => c.work) ?? clientList.find((c) => c.online) ?? null
  const anyOnline = clientList.some((c) => c.online)
  const anyRunning = (agents.data ?? []).some((a) => a.status === 'running')
  const noticeUnread = serviceNotices.data?.unreadCount ?? 0
  const groupUnread = computeGroupUnreadSummary(groupsQuery.data)
  const totalMessagesUnread = noticeUnread + groupUnread.loudUnread

  const homeActive = path === '/home' || path.startsWith('/home/')
  const appsActive = path === '/apps' || path.startsWith('/apps/')
  const messagesActive = path === '/'
  const contactsActive = path.startsWith('/contacts')
  const filesActive = path.startsWith('/files')
  const projectsActive = path.startsWith('/projects')
  const issuesActive = path.startsWith('/issues')
  const credentialsActive = path.startsWith('/credentials')
  const libraryActive = path.startsWith('/library')
  const pluginsActive = path.startsWith('/plugins')
  const devicesActive = path.startsWith('/devices')
  const settingsActive = path.startsWith('/settings')

  const pluginsSummary = pluginsSummaryQuery.data?.summary
  const pluginsOnline = (pluginsSummary?.online ?? 0) > 0
  const pluginsLabel = pluginsSummary
    ? `插件与能力（${pluginsSummary.enabled}/${pluginsSummary.total} 已启用）`
    : '插件与能力'

  const ThemeIcon = theme === 'light' ? Sun : theme === 'system' ? Monitor : Moon
  const themeTooltip = themeLabel(theme)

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
            to="/projects"
            search={{}}
            active={projectsActive}
            icon={FolderKanban}
            label="项目管理"
            onClick={() => setOpenMobile(false)}
          />
          <MobileNavRow
            to="/issues"
            search={{ id: undefined }}
            active={issuesActive}
            icon={CircleDot}
            label="问题和优化"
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
            label="插件与能力"
            badge={pluginsSummary?.attention_total}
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
        </nav>

        <div className="flex h-11 shrink-0 items-center gap-1 border-t border-sidebar-border px-2.5">
          <Link
            to="/devices"
            onClick={() => setOpenMobile(false)}
            aria-current={devicesActive ? 'page' : undefined}
            className={`flex h-7 min-w-0 flex-1 items-center gap-2 rounded-md px-1.5 text-[13px] font-normal transition-colors ${
              devicesActive
                ? 'bg-sidebar-accent text-foreground'
                : 'text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground'
            }`}
          >
            <span
              className={`size-2 shrink-0 rounded-full ${
                anyOnline ? 'bg-status-online' : 'bg-[var(--extra-muted)]'
              }`}
            />
            <span className="truncate">{workClient?.name || '设备管理'}</span>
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
          <Link
            to="/settings"
            onClick={() => setOpenMobile(false)}
            aria-label="设置"
            title="设置"
            aria-current={settingsActive ? 'page' : undefined}
            className={`inline-flex size-7 shrink-0 items-center justify-center rounded-md transition-colors ${
              settingsActive
                ? 'bg-sidebar-accent text-foreground'
                : 'text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground'
            }`}
          >
            <Settings size={15} strokeWidth={1.5} />
          </Link>
        </div>
      </Sidebar>
    )
  }

  return (
    <Sidebar variant="sidebar" collapsible="offcanvas">
      <div className="flex h-full flex-col items-center py-1.5">
        {!hideBrandLogo && (
          <div className="flex h-10 shrink-0 items-center justify-center">
            <Link
              to="/"
              search={{ agent: activeAgent || lastDesktopAgent, window: '' }}
              onClick={() => ensureMessagesRoster()}
              aria-label="Astmora"
              className="inline-flex size-8 items-center justify-center rounded-lg text-foreground transition-colors hover:bg-sidebar-accent"
            >
              <AstmoraLogo className="size-[19px]" />
            </Link>
          </div>
        )}

        <HostSpaceSwitcher variant="rail" />

        <nav aria-label="功能导航" className="mt-1.5 flex flex-col items-center gap-1.5">
          <RailLink
            to="/home"
            active={homeActive}
            icon={Home}
            label="首页 · 个人中枢"
          />
          <RailLink
            to="/"
            search={{ agent: activeAgent || lastDesktopAgent, window: '' }}
            active={messagesActive}
            icon={MessageSquare}
            label={
              totalMessagesUnread > 0
                ? `消息（${groupUnread.loudUnread > 0 ? `${groupUnread.loudUnread} 条未读群消息` : ''}${groupUnread.loudUnread > 0 && noticeUnread > 0 ? ' · ' : ''}${noticeUnread > 0 ? `${noticeUnread} 条未读服务通知` : ''}）`
                : groupUnread.hasMutedUnread
                  ? '消息（免打扰群有新消息）'
                  : '消息'
            }
            dot={anyRunning ? 'running' : undefined}
            badge={totalMessagesUnread}
            onClick={() => ensureMessagesRoster()}
          />
          <RailLink
            to="/contacts"
            search={{ agent: '' }}
            active={contactsActive}
            icon={Users}
            label="通讯录"
          />
          <RailLink
            to="/apps"
            search={{}}
            active={appsActive}
            icon={LayoutGrid}
            label="应用 · 常用软件与网页"
          />

          <div className="my-0.5 h-px w-5 bg-sidebar-border/80" aria-hidden />

          <RailLink
            to="/files"
            search={{ path: '', client: fileClient }}
            active={filesActive}
            icon={Folder}
            label="文件管理"
          />
          <RailLink
            to="/projects"
            active={projectsActive}
            icon={FolderKanban}
            label="项目管理 · 看板与甘特"
          />
          <RailLink
            to="/issues"
            search={{ id: undefined }}
            active={issuesActive}
            icon={CircleDot}
            label="问题和优化"
          />
          <RailLink
            to="/library"
            active={libraryActive}
            icon={BookOpen}
            label="资料库 · 记忆、文档与媒体"
          />

          <div className="my-0.5 h-px w-5 bg-sidebar-border/80" aria-hidden />

          <RailLink
            to="/plugins"
            active={pluginsActive}
            icon={Puzzle}
            label={pluginsLabel}
            dot={pluginsOnline ? 'online' : undefined}
            badge={pluginsSummary?.attention_total}
          />
          <RailLink
            to="/credentials"
            active={credentialsActive}
            icon={KeyRound}
            label="凭证管理"
          />
        </nav>

        <div className="mt-auto flex flex-col items-center gap-1.5 pb-1.5">
          <Tooltip>
            <TooltipTrigger asChild>
              <button
                type="button"
                aria-label="搜索 (Ctrl K)"
                onClick={openCommandMenu}
                className="inline-flex size-9 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-sidebar-accent/60 hover:text-foreground"
              >
                <Search size={18} strokeWidth={1.5} />
              </button>
            </TooltipTrigger>
            <TooltipContent side="right" sideOffset={8}>
              搜索 (Ctrl K)
            </TooltipContent>
          </Tooltip>

          <RailLink
            to="/devices"
            active={devicesActive}
            icon={MonitorSmartphone}
            label={workClient?.name ? `设备管理 · ${workClient.name}` : '设备管理'}
            dot={anyOnline ? 'online' : undefined}
          />

          <Tooltip>
            <TooltipTrigger asChild>
              <button
                type="button"
                aria-label={themeTooltip}
                onClick={() => setTheme(nextTheme(theme))}
                className="inline-flex size-9 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-sidebar-accent/60 hover:text-foreground"
              >
                <ThemeIcon size={18} strokeWidth={1.5} />
              </button>
            </TooltipTrigger>
            <TooltipContent side="right" sideOffset={8}>
              {themeTooltip}
            </TooltipContent>
          </Tooltip>

          <RailLink
            to="/settings"
            active={settingsActive}
            icon={Settings}
            label="设置"
          />
        </div>
      </div>
    </Sidebar>
  )
}

function RailLink({
  to,
  search,
  active,
  icon: Icon,
  label,
  dot,
  badge,
  onClick,
}: {
  to: '/home' | '/apps' | '/' | '/contacts' | '/files' | '/projects' | '/issues' | '/library' | '/plugins' | '/credentials' | '/devices' | '/settings'
  search?: Record<string, unknown>
  active: boolean
  icon: typeof MessageSquare
  label: string
  dot?: 'online' | 'running'
  badge?: number
  onClick?: () => void
}) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Link
          to={to}
          search={search as never}
          onClick={onClick}
          aria-label={label}
          aria-current={active ? 'page' : undefined}
          className={`relative inline-flex size-9 items-center justify-center rounded-lg transition-colors ${
            active
              ? 'bg-sidebar-accent text-foreground'
              : 'text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground'
          }`}
        >
          <Icon size={18} strokeWidth={active ? 1.85 : 1.5} />
          {active ? (
            <span
              className="absolute -start-1.5 h-4 w-[2.5px] rounded-full bg-foreground"
              aria-hidden
            />
          ) : null}
          {badge && badge > 0 ? (
            <span className="absolute -end-0.5 -top-0.5 inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-destructive px-1 text-[10px] leading-none font-medium text-white tabular-nums">
              {badge > 99 ? '99+' : badge}
            </span>
          ) : dot ? (
            <span
              className={`absolute end-1.5 size-1.5 rounded-full ${
                dot === 'online' ? 'bottom-1.5 bg-status-online' : 'top-1.5 bg-status-running'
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
  to: '/home' | '/apps' | '/' | '/contacts' | '/files' | '/projects' | '/issues' | '/library' | '/plugins' | '/credentials'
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
      className={`flex h-9 w-full items-center gap-2.5 rounded-md px-2 text-[13.5px] font-normal transition-colors ${
        active
          ? 'bg-sidebar-accent text-foreground'
          : 'text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground'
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
