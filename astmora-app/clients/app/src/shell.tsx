import { useNavigate, useRouterState } from '@tanstack/react-router'
import { useEffect, useRef, useState } from 'react'
import type { CSSProperties, ReactNode } from 'react'

import { CommandMenu } from '@/components/command-menu'
import { GlobalCredentialPromptModal } from '@/components/credential-prompt-modal'
import { GlobalDecisionCenter } from '@/components/decision-modal'
import { GlobalGroupNotifier } from '@/components/group-notifier'
import { RemoteSpaceBanner } from '@/components/host-space-switcher'
import { AppSidebar } from '@/components/layout/app-sidebar'
import { DESKTOP_TITLEBAR_HEIGHT_PX, DesktopTitlebar } from '@/components/layout/desktop-titlebar'
import { MobileTabBar } from '@/components/mobile-tab-bar'
import { SidebarInset, SidebarProvider } from '@/components/ui/sidebar'
import { DesktopUpdateController } from '@/components/update-manager'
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
      if (pathname.startsWith('/issues')) {
        const raw = query.id
        const id = typeof raw === 'number' ? raw : Number(raw)
        if (Number.isInteger(id) && id > 0) {
          void navigate({ to: '/issues', search: { id: undefined } })
          return true
        }
        void navigate({ to: '/', search: { agent: '', window: '' } })
        return true
      }
      if (pathname.startsWith('/plugins')) {
        const sopName = typeof query.name === 'string' ? query.name : ''
        const agentId = typeof query.agent === 'string' ? query.agent : ''
        if (sopName) {
          void navigate({
            to: '/plugins',
            search: { tab: 'sops', ...(agentId ? { agent: agentId } : {}) },
          })
          return true
        }
        if (agentId && window.innerWidth < 768) {
          void navigate({ to: '/plugins', search: { tab: 'sops' } })
          return true
        }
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
    const syncTitlebarHeight = () => {
      document.documentElement.style.setProperty(
        '--desktop-titlebar-height',
        mq.matches ? `${DESKTOP_TITLEBAR_HEIGHT_PX}px` : '0px',
      )
    }
    syncTitlebarHeight()
    mq.addEventListener('change', syncTitlebarHeight)
    return () => mq.removeEventListener('change', syncTitlebarHeight)
  }, [])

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
          <RemoteSpaceBanner />
          <div className="flex min-h-0 flex-1 flex-col overflow-hidden">{children}</div>
          <MobileTabBar />
        </SidebarInset>
        <CommandMenu />
        <GlobalCredentialPromptModal />
        <GlobalDecisionCenter />
        <GlobalGroupNotifier />
        <DesktopUpdateController />
      </SidebarProvider>
    </div>
  )
}
