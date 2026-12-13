import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import {
  createRootRoute,
  createRoute,
  createRouter,
  redirect,
  RouterProvider,
} from '@tanstack/react-router'
import { StrictMode, Suspense, createContext, lazy, useContext, useEffect, useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'

import { closeAllLiveSockets } from './api'
import { resetClientsEndpointState } from './client'
import { KeepAliveOutlet, type KeepAliveScreenRegistry } from './components/layout/keep-alive-outlet'
import { AppsScreen } from './screens/apps'
import { Contacts } from './screens/contacts'
import { Credentials } from './screens/credentials'
import { EmbeddedAppScreen } from './screens/embedded-app'
import { Files } from './screens/files'
import { Home } from './screens/home'
import { LibraryScreen } from './screens/library'
import { Plugins } from './screens/plugins'
import { RemoteControlScreen } from './screens/remote-control'
import { RemoteControlWindowScreen } from './screens/remote-control-window'
import { Settings } from './screens/settings'
import { Messages } from './screens/messages'
import {
  validateAppsSearch,
  validateContactsSearch,
  validateExtSearch,
  validateFilesSearch,
  validateMessagesSearch,
  validatePluginsSearch,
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

const extRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/ext',
  validateSearch: validateExtSearch,
  component: EmbeddedAppScreen,
})

const libraryRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/library',
  component: LibraryScreen,
})

const LazyWorldScreen = lazy(() => import('./screens/world'))

function WorldRouteScreen() {
  return (
    <Suspense
      fallback={
        <div className="flex h-full w-full items-center justify-center bg-background text-xs text-muted-foreground">
          正在加载 3D 数字世界…
        </div>
      }
    >
      <LazyWorldScreen />
    </Suspense>
  )
}

const remoteControlRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/remote-control',
  component: RemoteControlScreen,
})

const worldRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/world',
  component: WorldRouteScreen,
})

const KEEP_ALIVE_SCREENS: KeepAliveScreenRegistry = {
  '/': Messages,
  '/home': Home,
  '/apps': AppsScreen,
  '/ext': EmbeddedAppScreen,
  '/contacts': Contacts,
  '/credentials': Credentials,
  '/plugins': Plugins,
  '/library': LibraryScreen,
  '/world': WorldRouteScreen,
  '/remote-control': RemoteControlScreen,
  '/settings': Settings,
  '/files': Files,
}

const router = createRouter({
  routeTree: rootRoute.addChildren([indexRoute, homeRoute, appsRoute, extRoute, contactsRoute, credentialsRoute, pluginsRoute, libraryRoute, worldRoute, remoteControlRoute, devicesRoute, settingsRoute, filesRoute]),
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
      } else if (pathname.startsWith('/plugins')) {
        navPromise = router.navigate({ to: '/plugins', search: {}, replace: true })
      } else if (pathname.startsWith('/apps')) {
        navPromise = router.navigate({ to: '/apps', search: {}, replace: true })
      } else if (pathname.startsWith('/ext')) {
        navPromise = router.navigate({ to: '/home', replace: true })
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

function RemoteWindowRoot() {
  const [queryClient] = useState(() => createFreshQueryClient())
  return (
    <QueryClientProvider client={queryClient}>
      <ThemeProvider>
        <RemoteControlWindowScreen />
      </ThemeProvider>
    </QueryClientProvider>
  )
}

installWebInteraction()
installAuthFetchInterceptor()

const root = document.getElementById('root')
if (!root) throw new Error('missing root')

const isRemoteControlWindow =
  typeof window !== 'undefined' &&
  new URLSearchParams(window.location.search).get('remote_window') === '1'

void hydrateDesktopEnvironment().finally(() => {
  createRoot(root).render(
    <StrictMode>
      {isRemoteControlWindow ? <RemoteWindowRoot /> : <AppRoot />}
    </StrictMode>,
  )
})
