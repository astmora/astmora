import { useNavigate, useRouterState } from '@tanstack/react-router'
import { useEffect, useRef, useState } from 'react'
import type { CSSProperties, ReactNode } from 'react'

import { CommandMenu } from '@/components/command-menu'
import { GlobalCredentialPromptModal } from '@/components/credential-prompt-modal'
import { GlobalDecisionCenter } from '@/components/decision-modal'
import { GlobalGroupNotifier } from '@/components/group-notifier'
import { GlobalVirtualScreenPip } from '@/components/global-virtual-screen-pip'
import { AppSidebar } from '@/components/layout/app-sidebar'
import { DesktopStatusBar } from '@/components/layout/desktop-statusbar'
import { DESKTOP_TITLEBAR_HEIGHT_PX, DesktopTitlebar } from '@/components/layout/desktop-titlebar'
import { MobileTabBar } from '@/components/mobile-tab-bar'
import { SidebarInset, SidebarProvider } from '@/components/ui/sidebar'
import { DesktopUpdateController } from '@/components/update-manager'
import { DESKTOP_STATUSBAR_HEIGHT_PX, useStatusBarVisible } from '@/lib/status-bar'
import { registerWebBackHandler } from './interaction'
import { fetchDesktopConnectionState } from './server-base'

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
  const [sidebarOpen, setSidebarOpen] = useState<boolean>(readSidebarOpen)
  const statusBarVisible = useStatusBarVisible()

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
      if (pathname.startsWith('/kanban')) {
        const task = typeof query.task === 'string' ? query.task : ''
        const project = typeof query.project === 'string' ? query.project : ''
        const mode = typeof query.mode === 'string' ? query.mode : ''
        if (task) {
          void navigate({
            to: '/kanban',
            search: {
              ...(mode ? { mode: mode as 'topology' | 'board' | 'list' | 'runtime' } : {}),
              ...(project ? { project } : {}),
            },
          })
          return true
        }
        if (project || mode) {
          void navigate({ to: '/kanban', search: {} })
          return true
        }
        void navigate({ to: '/', search: { agent: '', window: '' } })
        return true
      }
      if (pathname.startsWith('/projects')) {
        const task = typeof query.task === 'string' ? query.task : ''
        const project = typeof query.project === 'string' ? query.project : ''
        const section = typeof query.section === 'string' ? query.section : ''
        if (task) {
          void navigate({
            to: '/projects',
            search: {
              ...(project ? { project } : {}),
              ...(section ? { section } : {}),
            },
          })
          return true
        }
        if (project || section) {
          void navigate({ to: '/projects', search: {} })
          return true
        }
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
          <div className="flex min-h-0 flex-1 flex-col overflow-hidden">{children}</div>
          <MobileTabBar />
        </SidebarInset>
        <CommandMenu />
        <GlobalCredentialPromptModal />
        <GlobalDecisionCenter />
        <GlobalGroupNotifier />
        <GlobalVirtualScreenPip />
        <DesktopUpdateController />
      </SidebarProvider>
      <DesktopStatusBar />
    </div>
  )
}
