import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import {
  createRootRoute,
  createRoute,
  createRouter,
  redirect,
  RouterProvider,
} from '@tanstack/react-router'
import { StrictMode, createContext, useContext, useEffect, useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'

import { closeAllLiveSockets } from './api'
import { resetClientsEndpointState } from './client'
import { KeepAliveOutlet, type KeepAliveScreenRegistry } from './components/layout/keep-alive-outlet'
import { AppsScreen } from './screens/apps'
import { Contacts } from './screens/contacts'
import { Credentials } from './screens/credentials'
import { Files } from './screens/files'
import { Home } from './screens/home'
import { KanbanScreen } from './screens/kanban'
import { LibraryScreen } from './screens/library'
import { Plugins } from './screens/plugins'
import { Projects } from './screens/projects'
import { Settings } from './screens/settings'
import { Messages } from './screens/messages'
import {
  validateAppsSearch,
  validateContactsSearch,
  validateFilesSearch,
  validateKanbanSearch,
  validateMessagesSearch,
  validatePluginsSearch,
  validateProjectsSearch,
  validateSettingsSearch,
} from './lib/route-search'
import { resetWorkspaceTabs } from './lib/workspace-tabs-store'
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
  validateSearch: validateMessagesSearch,
  component: Messages,
})

const contactsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/contacts',
  validateSearch: validateContactsSearch,
  component: Contacts,
})

const devicesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/devices',
  beforeLoad: () => {
    throw redirect({
      to: '/settings',
      search: { tab: 'devices' },
      replace: true,
    })
  },
})

const credentialsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/credentials',
  component: Credentials,
})

const pluginsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/plugins',
  validateSearch: validatePluginsSearch,
  component: Plugins,
})

const settingsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/settings',
  validateSearch: validateSettingsSearch,
  component: Settings,
})

const filesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/files',
  validateSearch: validateFilesSearch,
  component: Files,
})

const homeRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/home',
  component: Home,
})

const appsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/apps',
  validateSearch: validateAppsSearch,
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
  validateSearch: validateProjectsSearch,
  component: Projects,
})

const kanbanRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/kanban',
  validateSearch: validateKanbanSearch,
  component: KanbanScreen,
})

const KEEP_ALIVE_SCREENS: KeepAliveScreenRegistry = {
  '/': Messages,
  '/home': Home,
  '/apps': AppsScreen,
  '/contacts': Contacts,
  '/credentials': Credentials,
  '/plugins': Plugins,
  '/library': LibraryScreen,
  '/kanban': KanbanScreen,
  '/projects': Projects,
  '/settings': Settings,
  '/files': Files,
}

const router = createRouter({
  routeTree: rootRoute.addChildren([indexRoute, homeRoute, appsRoute, contactsRoute, credentialsRoute, pluginsRoute, libraryRoute, kanbanRoute, projectsRoute, devicesRoute, settingsRoute, filesRoute]),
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
      <KeepAliveOutlet screens={KEEP_ALIVE_SCREENS} />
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
      } else if (pathname.startsWith('/kanban')) {
        navPromise = router.navigate({ to: '/kanban', search: {}, replace: true })
      } else if (pathname.startsWith('/projects')) {
        navPromise = router.navigate({ to: '/projects', search: {}, replace: true })
      } else if (pathname.startsWith('/plugins')) {
        navPromise = router.navigate({ to: '/plugins', search: {}, replace: true })
      } else if (pathname.startsWith('/apps')) {
        navPromise = router.navigate({ to: '/apps', search: {}, replace: true })
      }

      const commitEpoch = () => {
        if (switchSeq !== currentSeq) return
        resetWorkspaceTabs(router.state.location.pathname, router.state.location.search)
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
