import { useNavigate, useRouterState } from '@tanstack/react-router'
import { useEffect, useRef, useState } from 'react'
import type { CSSProperties, ReactNode } from 'react'

import { CommandMenu } from '@/components/command-menu'
import { AppErrorBoundary } from '@/components/error-boundary'
import { GlobalCredentialPromptModal } from '@/components/credential-prompt-modal'
import { GlobalDecisionCenter } from '@/components/decision-modal'
import { GlobalGroupNotifier } from '@/components/group-notifier'
import { GlobalGroupVoiceController } from '@/components/group-voice-call-overlay'
import { GlobalHubIncomingCallController } from '@/components/hub-incoming-call-overlay'
import { GlobalVirtualScreenPip } from '@/components/global-virtual-screen-pip'
import { AppSidebar } from '@/components/layout/app-sidebar'
import { DesktopStatusBar } from '@/components/layout/desktop-statusbar'
import { DESKTOP_TITLEBAR_HEIGHT_PX, DesktopTitlebar } from '@/components/layout/desktop-titlebar'
import { GlobalCopilotDrawer } from '@/components/layout/global-copilot-drawer'
import { MobileTabBar } from '@/components/mobile-tab-bar'
import { GlobalPluginHostController } from '@/components/plugins/plugin-host-controller'
import { SidebarInset, SidebarProvider } from '@/components/ui/sidebar'
import { DesktopUpdateController } from '@/components/update-manager'
import { syncRoutePageContext } from '@/lib/page-context'
import { DESKTOP_STATUSBAR_HEIGHT_PX, useStatusBarVisible } from '@/lib/status-bar'
import { isAttachSyncActive, subscribeSyncEvents, upsertSyncKey } from '@/lib/sync-v1'
import { useWorkspaceTabsState } from '@/lib/workspace-tabs-store'
import { registerWebBackHandler } from './interaction'
import { fetchDesktopConnectionState, SPACE_SWITCHED_EVENT } from './server-base'

const SIDEBAR_OPEN_KEY = 'astmora.sidebar.open'

function readSidebarOpen(): boolean {
  try {
    const raw = localStorage.getItem(SIDEBAR_OPEN_KEY)
    if (raw === '0' || raw === 'false') return false
  } catch {
    // Ignore storage read errors.
  }
  return true
}

function parentFilePath(path: string) {
  const parts = path.split('/').filter((part) => part && part !== '.' && part !== '..')
  parts.pop()
  return parts.join('/')
}

function searchRecord(search: unknown) {
  return search && typeof search === 'object' ? (search as Record<string, unknown>) : {}
}

export function Shell({ children }: { children: ReactNode }) {
  const navigate = useNavigate()
  const location = useRouterState({ select: (state) => state.location })
  const locationRef = useRef(location)
  locationRef.current = location
  const tabsState = useWorkspaceTabsState()
  const activeWorkspaceTab = tabsState.tabs.find((t) => t.id === tabsState.activeId)
  const [sidebarOpen, setSidebarOpen] = useState<boolean>(readSidebarOpen)
  const [attachReconnecting, setAttachReconnecting] = useState(false)
  const syncRevRef = useRef(1)
  const statusBarVisible = useStatusBarVisible()

  // M2 Attach-mode State Sync v1 live channel & non-intrusive reconnect indicator
  useEffect(() => {
    let cleanup: (() => void) | null = null
    const bind = () => {
      cleanup?.()
      cleanup = null
      if (!isAttachSyncActive()) {
        setAttachReconnecting(false)
        return
      }
      cleanup = subscribeSyncEvents(
        () => {
          setAttachReconnecting(false)
        },
        (connected) => {
          setAttachReconnecting(!connected)
        },
      )
    }
    bind()
    window.addEventListener(SPACE_SWITCHED_EVENT, bind)
    return () => {
      cleanup?.()
      window.removeEventListener(SPACE_SWITCHED_EVENT, bind)
    }
  }, [])

  // Debounced mirror of workspace layout (`ui_state/workspace_tabs`) to connected Host Server
  useEffect(() => {
    if (!isAttachSyncActive()) return
    const timer = window.setTimeout(() => {
      syncRevRef.current += 1
      const summary = {
        activeId: tabsState.activeId,
        tabs: tabsState.tabs.map((t) => ({
          id: t.id,
          pathname: t.pathname,
          title: t.title,
          agentId: t.agentId,
        })),
      }
      void upsertSyncKey('ui_state', 'workspace_tabs', summary, syncRevRef.current).catch(() => {})
    }, 600)
    return () => window.clearTimeout(timer)
  }, [tabsState.activeId, tabsState.tabs])

  useEffect(() => {
    syncRoutePageContext(location.pathname, location.search, activeWorkspaceTab?.title)
  }, [activeWorkspaceTab?.title, location.pathname, location.search])

  const handleSidebarOpenChange = (next: boolean) => {
    setSidebarOpen(next)
    try {
      localStorage.setItem(SIDEBAR_OPEN_KEY, next ? '1' : '0')
    } catch {
      // Ignore storage write errors.
    }
  }

  useEffect(() => {
    void fetchDesktopConnectionState()
  }, [])

  useEffect(() => {
    return registerWebBackHandler(() => {
      const { pathname, search } = locationRef.current
      const query = searchRecord(search)
      if (pathname === '/' || pathname === '') {
        const agent = typeof query.agent === 'string' ? query.agent : ''
        const windowId = typeof query.window === 'string' ? query.window : ''
        if (!agent && !windowId) return false
        void navigate({ to: '/', search: { agent: '', window: '' } })
        return true
      }
      if (pathname.startsWith('/plugins')) {
        void navigate({ to: '/', search: { agent: '', window: '' } })
        return true
      }
      if (pathname.startsWith('/contacts')) {
        const agentId = typeof query.agent === 'string' ? query.agent : ''
        if (agentId) {
          void navigate({ to: '/contacts', search: { agent: '' } })
          return true
        }
        void navigate({ to: '/', search: { agent: '', window: '' } })
        return true
      }
      if (pathname.startsWith('/files')) {
        const filePath = typeof query.path === 'string' ? query.path : ''
        if (filePath) {
          const client = typeof query.client === 'string' ? query.client : ''
          void navigate({ to: '/files', search: { path: parentFilePath(filePath), client }, replace: true })
          return true
        }
        void navigate({ to: '/', search: { agent: '', window: '' } })
        return true
      }
      void navigate({ to: '/', search: { agent: '', window: '' } })
      return true
    })
  }, [navigate])

  useEffect(() => {
    const viewport = window.visualViewport
    if (!viewport) return

    let restHeight = window.innerHeight

    const syncViewport = () => {
      const viewportBottom = viewport.height + viewport.offsetTop
      if (viewportBottom >= restHeight) restHeight = viewportBottom
      const keyboardDelta = restHeight - viewportBottom
      document.documentElement.style.setProperty('--app-rest-height', `${Math.round(restHeight)}px`)
      document.documentElement.style.setProperty(
        '--app-height',
        `${Math.round(viewport.height)}px`,
      )
      document.documentElement.classList.toggle('ime-open', keyboardDelta > 80)
    }

    syncViewport()
    viewport.addEventListener('resize', syncViewport)
    return () => viewport.removeEventListener('resize', syncViewport)
  }, [])

  useEffect(() => {
    const mq = window.matchMedia('(min-width: 768px)')
    const syncChromeHeights = () => {
      document.documentElement.style.setProperty(
        '--desktop-titlebar-height',
        mq.matches ? `${DESKTOP_TITLEBAR_HEIGHT_PX}px` : '0px',
      )
      document.documentElement.style.setProperty(
        '--desktop-statusbar-height',
        mq.matches && statusBarVisible ? `${DESKTOP_STATUSBAR_HEIGHT_PX}px` : '0px',
      )
    }
    syncChromeHeights()
    mq.addEventListener('change', syncChromeHeights)
    return () => mq.removeEventListener('change', syncChromeHeights)
  }, [statusBarVisible])

  return (
    <div
      className="flex h-[var(--app-height,100svh)] flex-col overflow-hidden bg-background"
      style={{
        height: 'var(--app-height, 100svh)',
        maxHeight: 'var(--app-height, 100svh)',
      }}
    >
      <DesktopTitlebar
        sidebarOpen={sidebarOpen}
        onToggleSidebar={() => handleSidebarOpenChange(!sidebarOpen)}
      />
      <SidebarProvider
        open={sidebarOpen}
        onOpenChange={handleSidebarOpenChange}
        className="min-h-0 flex-1 overflow-hidden"
        style={
          {
            '--sidebar-width': '3.5rem',
            minHeight: 0,
            overflow: 'hidden',
          } as CSSProperties
        }
      >
        <AppSidebar hideBrandLogo={true} />
        <SidebarInset className="min-h-0 overflow-hidden bg-background">
          <div className="flex min-h-0 flex-1 overflow-hidden">
            <div className="flex min-h-0 flex-1 flex-col overflow-hidden">{children}</div>
            <AppErrorBoundary scope="chrome" label="global-copilot" silent>
              <GlobalCopilotDrawer />
            </AppErrorBoundary>
          </div>
          <MobileTabBar />
        </SidebarInset>
        <CommandMenu />
        <GlobalCredentialPromptModal />
        <GlobalDecisionCenter />
        <GlobalGroupNotifier />
        <GlobalGroupVoiceController />
        <GlobalHubIncomingCallController />
        <GlobalVirtualScreenPip />
        <DesktopUpdateController />
        <AppErrorBoundary scope="chrome" label="plugin-host-controller" silent>
          <GlobalPluginHostController />
        </AppErrorBoundary>
      </SidebarProvider>
      <AppErrorBoundary scope="chrome" label="desktop-statusbar" silent>
        <DesktopStatusBar />
      </AppErrorBoundary>
      {attachReconnecting && (
        <div
          role="status"
          className="pointer-events-none fixed top-11 right-4 z-50 inline-flex items-center gap-1.5 rounded-full border border-amber-500/35 bg-amber-500/15 px-3 py-1 text-[11px] font-medium text-amber-700 shadow-sm backdrop-blur-sm dark:text-amber-300"
        >
          <span className="size-1.5 animate-pulse rounded-full bg-amber-500" />
          <span>接入通道重连中，当前界面与输入将自动续接…</span>
        </div>
      )}
    </div>
  )
}
