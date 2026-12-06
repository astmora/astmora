import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import {
  createRootRoute,
  createRoute,
  createRouter,
  Outlet,
  RouterProvider,
} from '@tanstack/react-router'
import { StrictMode, createContext, useContext, useEffect, useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'

import { closeAllLiveSockets } from './api'
import { resetClientsEndpointState } from './client'
import { AppsScreen } from './screens/apps'
import { Contacts } from './screens/contacts'
import { Credentials } from './screens/credentials'
import { Devices } from './screens/devices'
import { Files } from './screens/files'
import { Home } from './screens/home'
import { Issues } from './screens/issues'
import { LibraryScreen } from './screens/library'
import { Plugins } from './screens/plugins'
import { Projects } from './screens/projects'
import { Settings, type SettingsTab } from './screens/settings'
import { Messages } from './screens/messages'
import { installWebInteraction } from './interaction'
import {
  hydrateDesktopEnvironment,
  installAuthFetchInterceptor,
  SPACE_SWITCHED_EVENT,
} from './server-base'
import { Shell } from './shell'
import { ThemeProvider } from './theme'
import './index.css'

const rootRoute = createRootRoute({
  component: () => <SpaceHostShell />,
})

const indexRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/',
  validateSearch: (
    search: Record<string, unknown>,
  ): { agent: string; window: string; file?: string; line?: number } => {
    const rawFile =
      typeof search.file === 'string'
        ? search.file
            .split('/')
            .filter((part) => part && part !== '.' && part !== '..')
            .join('/')
        : ''
    const rawLine =
      typeof search.line === 'number'
        ? search.line
        : typeof search.line === 'string' && /^\d+$/.test(search.line)
          ? Number(search.line)
          : 0
    const line = Number.isInteger(rawLine) && rawLine > 0 ? rawLine : undefined
    return {
      agent: typeof search.agent === 'string' ? search.agent : '',
      window: typeof search.window === 'string' ? search.window : '',
      ...(rawFile ? { file: rawFile } : {}),
      ...(rawFile && line ? { line } : {}),
    }
  },
  component: Messages,
})

function contactAgent(value: unknown) {
  if (typeof value !== 'string') return ''
  const id = value.trim()
  if (!id || id.length > 128 || !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(id)) return ''
  return id
}

const contactsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/contacts',
  validateSearch: (search: Record<string, unknown>) => ({
    agent: contactAgent(search.agent),
  }),
  component: Contacts,
})

const devicesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/devices',
  component: Devices,
})

const credentialsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/credentials',
  component: Credentials,
})

type PluginWorkspaceTab = 'plugins' | 'sops' | 'market' | 'blueprints' | 'mcp'

function parsePluginTab(value: unknown): PluginWorkspaceTab | undefined {
  if (value === 'plugins' || value === 'sops' || value === 'market' || value === 'blueprints' || value === 'mcp') {
    return value
  }
  return undefined
}

const pluginsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/plugins',
  validateSearch: (search: Record<string, unknown>): {
    tab?: PluginWorkspaceTab
    agent?: string
    name?: string
  } => {
    const tab = parsePluginTab(search.tab)
    const agent = skillAgent(search.agent)
    const name = skillQueryName(search.name)
    return {
      ...(tab ? { tab } : {}),
      ...(agent ? { agent } : {}),
      ...(name ? { name } : {}),
    }
  },
  component: Plugins,
})

function parseSettingsTab(value: unknown): SettingsTab | undefined {
  if (
    value === 'host' ||
    value === 'models' ||
    value === 'security' ||
    value === 'general' ||
    value === 'advanced'
  ) {
    return value
  }
  return undefined
}

const settingsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/settings',
  validateSearch: (search: Record<string, unknown>): { tab?: SettingsTab } => {
    const tab = parseSettingsTab(search.tab)
    return tab ? { tab } : {}
  },
  component: Settings,
})

const filesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/files',
  validateSearch: (search: Record<string, unknown>): { path: string; client: string; line?: number } => {
    const rawLine =
      typeof search.line === 'number'
        ? search.line
        : typeof search.line === 'string' && /^\d+$/.test(search.line)
          ? Number(search.line)
          : 0
    const line = Number.isInteger(rawLine) && rawLine > 0 ? rawLine : undefined
    return {
      path:
        typeof search.path === 'string'
          ? search.path.split('/').filter((part) => part && part !== '.' && part !== '..').join('/')
          : '',
      client:
        typeof search.client === 'string' && /^[A-Za-z0-9_.:-]{1,120}$/.test(search.client)
          ? search.client
          : '',
      ...(line ? { line } : {}),
    }
  },
  component: Files,
})

function skillAgent(value: unknown) {
  return typeof value === 'string' && /^[A-Za-z0-9_-]{1,128}$/.test(value) ? value : ''
}

function skillQueryName(value: unknown) {
  if (typeof value !== 'string') return ''
  const name = value.trim()
  if (!name || name.length > 200 || name.startsWith('/') || name.endsWith('/') || name.includes('\\') || name.includes('\0')) return ''
  if (name.split('/').some((part) => !part || part === '.' || part === '..')) return ''
  return name
}

const issuesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/issues',
  validateSearch: (search: Record<string, unknown>) => {
    const raw = typeof search.id === 'number' ? String(search.id) : typeof search.id === 'string' ? search.id.replace(/^"|"$/g, '') : ''
    const id = Number(raw)
    return { id: Number.isInteger(id) && id > 0 ? id : undefined }
  },
  component: Issues,
})

const homeRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/home',
  component: Home,
})

const appsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/apps',
  validateSearch: (search: Record<string, unknown>): { launch?: string; group?: string } => ({
    ...(typeof search.launch === 'string' && search.launch.trim()
      ? { launch: search.launch.trim() }
      : {}),
    ...(typeof search.group === 'string' && search.group.trim()
      ? { group: search.group.trim() }
      : {}),
  }),
  component: AppsScreen,
})

const libraryRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/library',
  component: LibraryScreen,
})

const projectsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/projects',
  validateSearch: (
    search: Record<string, unknown>,
  ): { workspace?: string; project?: string; view?: string; task?: string } => ({
    ...(typeof search.workspace === 'string' && search.workspace
      ? { workspace: search.workspace }
      : {}),
    ...(typeof search.project === 'string' && search.project ? { project: search.project } : {}),
    ...(typeof search.view === 'string' && search.view ? { view: search.view } : {}),
    ...(typeof search.task === 'string' && search.task ? { task: search.task } : {}),
  }),
  component: Projects,
})

const router = createRouter({
  routeTree: rootRoute.addChildren([indexRoute, homeRoute, appsRoute, contactsRoute, credentialsRoute, pluginsRoute, libraryRoute, projectsRoute, devicesRoute, settingsRoute, filesRoute, issuesRoute]),
})

declare module '@tanstack/react-router' {
  interface Register {
    router: typeof router
  }
}

const SpaceEpochContext = createContext(0)

function SpaceHostShell() {
  const spaceEpoch = useContext(SpaceEpochContext)
  return (
    <Shell key={spaceEpoch}>
      <Outlet />
    </Shell>
  )
}

function createFreshQueryClient() {
  return new QueryClient()
}

function AppRoot() {
  const [spaceState, setSpaceState] = useState<{ epoch: number; queryClient: QueryClient }>(() => ({
    epoch: 0,
    queryClient: createFreshQueryClient(),
  }))
  const queryClientRef = useRef(spaceState.queryClient)
  queryClientRef.current = spaceState.queryClient

  useEffect(() => {
    let switchSeq = 0
    const onSwitch = () => {
      switchSeq += 1
      const currentSeq = switchSeq
      closeAllLiveSockets()
      resetClientsEndpointState()
      const previousClient = queryClientRef.current
      void previousClient.cancelQueries()
      previousClient.clear()

      const pathname = router.state.location.pathname
      let navPromise: Promise<unknown> | undefined
      if (pathname === '/') {
        navPromise = router.navigate({ to: '/', search: { agent: '', window: '' }, replace: true })
      } else if (pathname.startsWith('/files')) {
        navPromise = router.navigate({ to: '/files', search: { path: '', client: '' }, replace: true })
      } else if (pathname.startsWith('/contacts')) {
        navPromise = router.navigate({ to: '/contacts', search: { agent: '' }, replace: true })
      } else if (pathname.startsWith('/projects')) {
        navPromise = router.navigate({ to: '/projects', search: {}, replace: true })
      } else if (pathname.startsWith('/issues')) {
        navPromise = router.navigate({ to: '/issues', search: { id: undefined }, replace: true })
      } else if (pathname.startsWith('/plugins')) {
        navPromise = router.navigate({ to: '/plugins', search: {}, replace: true })
      } else if (pathname.startsWith('/apps')) {
        navPromise = router.navigate({ to: '/apps', search: {}, replace: true })
      }

      const commitEpoch = () => {
        if (switchSeq !== currentSeq) return
        setSpaceState((prev) => ({
          epoch: prev.epoch + 1,
          queryClient: createFreshQueryClient(),
        }))
      }

      if (navPromise) {
        void Promise.resolve(navPromise).finally(commitEpoch)
      } else {
        commitEpoch()
      }
    }

    window.addEventListener(SPACE_SWITCHED_EVENT, onSwitch)
    return () => window.removeEventListener(SPACE_SWITCHED_EVENT, onSwitch)
  }, [])

  return (
    <QueryClientProvider client={spaceState.queryClient}>
      <SpaceEpochContext.Provider value={spaceState.epoch}>
        <ThemeProvider>
          <RouterProvider router={router} />
        </ThemeProvider>
      </SpaceEpochContext.Provider>
    </QueryClientProvider>
  )
}

installWebInteraction()
installAuthFetchInterceptor()

const root = document.getElementById('root')
if (!root) throw new Error('missing root')

void hydrateDesktopEnvironment().finally(() => {
  createRoot(root).render(
    <StrictMode>
      <AppRoot />
    </StrictMode>,
  )
})
