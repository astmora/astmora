import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import {
  createRootRoute,
  createRoute,
  createRouter,
  redirect,
  RouterProvider,
} from '@tanstack/react-router'
import { StrictMode, Suspense, createContext, useContext, useEffect, useRef, useState, type ComponentType } from 'react'
import { createRoot } from 'react-dom/client'

import { closeAllLiveSockets } from './api'
import { resetClientsEndpointState } from './client'
import { AuthGateScreen } from './components/auth-gate-screen'
import { AppErrorBoundary, RootRouterErrorFallback } from './components/error-boundary'
import { KeepAliveOutlet, type KeepAliveScreenRegistry } from './components/layout/keep-alive-outlet'
import { installChunkErrorRecovery, lazyWithRecovery } from './lib/lazy-recovery'
import { Home } from './screens/home'
import { Messages } from './screens/messages'

function withLazyScreen(
  loader: () => Promise<{ default: ComponentType }>,
  label = '正在加载模块…',
) {
  const LazyScreen = lazyWithRecovery(loader)
  return function LazyRouteWrapper() {
    return (
      <Suspense
        fallback={
          <div className="flex h-full w-full items-center justify-center bg-background text-xs text-muted-foreground">
            {label}
          </div>
        }
      >
        <LazyScreen />
      </Suspense>
    )
  }
}

const AppsScreen = withLazyScreen(
  () => import('./screens/apps').then((m) => ({ default: m.AppsScreen })),
  '正在加载应用工作台…',
)
const Contacts = withLazyScreen(
  () => import('./screens/contacts').then((m) => ({ default: m.Contacts })),
  '正在加载联系人…',
)
const Credentials = withLazyScreen(
  () => import('./screens/credentials').then((m) => ({ default: m.Credentials })),
  '正在加载凭证库…',
)
const EmbeddedAppScreen = withLazyScreen(
  () => import('./screens/embedded-app').then((m) => ({ default: m.EmbeddedAppScreen })),
  '正在加载应用…',
)
const Files = withLazyScreen(
  () => import('./screens/files').then((m) => ({ default: m.Files })),
  '正在加载文件工作台…',
)
const LibraryScreen = withLazyScreen(
  () => import('./screens/library').then((m) => ({ default: m.LibraryScreen })),
  '正在加载资料库…',
)
const LiveHudWindowScreen = withLazyScreen(
  () => import('./screens/live-hud-window').then((m) => ({ default: m.LiveHudWindowScreen })),
  '正在加载实时状态窗…',
)
const LiveOverlayWindowScreen = withLazyScreen(
  () => import('./screens/live-overlay-window').then((m) => ({ default: m.LiveOverlayWindowScreen })),
  '正在加载悬浮遮罩…',
)
const Plugins = withLazyScreen(
  () => import('./screens/plugins').then((m) => ({ default: m.Plugins })),
  '正在加载能力插件…',
)
const RemoteControlScreen = withLazyScreen(
  () => import('./screens/remote-control').then((m) => ({ default: m.RemoteControlScreen })),
  '正在加载远程控制…',
)
const RemoteControlWindowScreen = withLazyScreen(
  () =>
    import('./screens/remote-control-window').then((m) => ({
      default: m.RemoteControlWindowScreen,
    })),
  '正在加载远程控制窗口…',
)
const Settings = withLazyScreen(
  () => import('./screens/settings').then((m) => ({ default: m.Settings })),
  '正在加载设置…',
)
const TasksScreen = withLazyScreen(
  () => import('./screens/tasks').then((m) => ({ default: m.TasksScreen })),
  '正在加载任务中心…',
)
const TriggersScreen = withLazyScreen(
  () => import('./screens/triggers').then((m) => ({ default: m.TriggersScreen })),
  '正在加载触发器…',
)
import {
  validateAppsSearch,
  validateContactsSearch,
  validateExtSearch,
  validateFilesSearch,
  validateHomeSearch,
  validateMessagesSearch,
  validatePluginsSearch,
  validateSettingsSearch,
  validateTasksSearch,
} from './lib/route-search'
import {
  resetWorkspaceTabs,
  WORKSPACE_TABS_STORAGE_KEY,
} from './lib/workspace-tabs-store'
import { useDesktopWindowDrag } from './lib/window-drag'
import { installWebInteraction } from './interaction'
import {
  ApiHttpError,
  AUTH_STATE_CHANGED_EVENT,
  controlCurrentDesktopWindow,
  fetchAccountAuthStatus,
  healActiveMeshTunnelIfStale,
  hydrateDesktopEnvironment,
  installAuthFetchInterceptor,
  isTauriDesktop,
  LOCAL_SERVER_READY_EVENT,
  markDesktopLocalServerReady,
  pollDesktopLocalServerReady,
  resolveActiveMeshTarget,
  shouldWaitForLocalDesktopServer,
  SPACE_SWITCHED_EVENT,
  syncHealedMeshTunnelFromDesktop,
  type AccountAuthStatusView,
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

const triggersRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/triggers',
  component: TriggersScreen,
})

const tasksRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/tasks',
  validateSearch: validateTasksSearch,
  component: TasksScreen,
})

const pluginsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/plugins',
  validateSearch: validatePluginsSearch,
  component: Plugins,
})

const capabilitiesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/capabilities',
  validateSearch: validatePluginsSearch,
  beforeLoad: ({ search }) => {
    throw redirect({
      to: '/plugins',
      search,
      replace: true,
    })
  },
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
  validateSearch: validateHomeSearch,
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

const LazyWorldScreen = lazyWithRecovery(() => import('./screens/world'))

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
  '/tasks': TasksScreen,
  '/triggers': TriggersScreen,
  '/plugins': Plugins,
  '/library': LibraryScreen,
  '/world': WorldRouteScreen,
  '/remote-control': RemoteControlScreen,
  '/settings': Settings,
  '/files': Files,
}

// On a fresh desktop launch at root `/` with no query string and no restored session tabs,
// land directly in the v3 Dual-Tier Focused Command Center (`/home`) instead of the legacy
// 260px IM roster at `/` (while preserving explicit `/` links, deep links, and mobile `/`).
if (
  typeof window !== 'undefined' &&
  (window.location.pathname === '/' || window.location.pathname === '') &&
  !window.location.search &&
  window.matchMedia('(min-width: 768px)').matches
) {
  let hasStoredTabs = false
  try {
    hasStoredTabs = Boolean(window.sessionStorage.getItem(WORKSPACE_TABS_STORAGE_KEY))
  } catch {
    hasStoredTabs = false
  }
  if (!hasStoredTabs) {
    window.history.replaceState(null, '', '/home')
  }
}

const router = createRouter({
  routeTree: rootRoute.addChildren([indexRoute, homeRoute, tasksRoute, appsRoute, extRoute, contactsRoute, credentialsRoute, triggersRoute, pluginsRoute, capabilitiesRoute, libraryRoute, worldRoute, remoteControlRoute, devicesRoute, settingsRoute, filesRoute]),
  defaultErrorComponent: RootRouterErrorFallback,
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
  return new QueryClient({
    defaultOptions: {
      queries: {
        retry: (failureCount, error) => {
          if (error instanceof ApiHttpError) {
            return error.status >= 502 && failureCount < 1
          }
          return failureCount < 5
        },
        retryDelay: (attemptIndex) => Math.min(400 * (attemptIndex + 1), 1200),
      },
    },
  })
}

function recoverQueriesAfterLocalServerReady(queryClient: QueryClient) {
  void queryClient
    .cancelQueries()
    .catch(() => {})
    .finally(() => {
      // Reset queries that failed or never loaded (including `retry: false` queries such as
      // Mesh status, groups, plugins, apps, and LLM providers) while gently revalidating
      // queries that already have data.
      void queryClient.resetQueries({
        predicate: (query) => query.state.status === 'error' || query.state.data === undefined,
      })
      void queryClient.invalidateQueries()
    })
}

function LocalServerBootScreen({ onContinue }: { onContinue: () => void }) {
  const [elapsedSec, setElapsedSec] = useState(0)
  const isDesktop = isTauriDesktop()
  const dragHandlers = useDesktopWindowDrag({
    enabled: isDesktop,
    onStartDrag: () => controlCurrentDesktopWindow('start_dragging'),
    onToggleMaximize: () => controlCurrentDesktopWindow('toggle_maximize'),
  })

  useEffect(() => {
    const timer = window.setInterval(() => {
      setElapsedSec((prev) => prev + 1)
    }, 1000)
    return () => window.clearInterval(timer)
  }, [])

  return (
    <div className="flex h-[var(--app-height,100svh)] w-full flex-col bg-background text-foreground select-none">
      <div
        className="flex h-[38px] w-full shrink-0 items-center justify-end border-b border-border/60 px-2"
        onMouseDown={dragHandlers.onMouseDown}
        onDoubleClick={dragHandlers.onDoubleClick}
      >
        {isDesktop && (
          <div className="flex items-center gap-1" data-no-window-drag="true">
            <button
              type="button"
              aria-label="最小化"
              onClick={() => void controlCurrentDesktopWindow('minimize')}
              className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              —
            </button>
            <button
              type="button"
              aria-label="关闭"
              onClick={() => void controlCurrentDesktopWindow('close')}
              className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-destructive/15 hover:text-destructive"
            >
              ×
            </button>
          </div>
        )}
      </div>
      <div className="flex flex-1 flex-col items-center justify-center gap-3 px-6 pb-12 text-center">
        <div
          className="size-6 animate-spin rounded-full border-2 border-muted-foreground/25 border-t-foreground"
          aria-hidden
        />
        <p className="text-sm font-medium text-foreground">正在启动本地服务…</p>
        {elapsedSec >= 3 && (
          <p className="max-w-xs text-xs text-muted-foreground">
            重新安装或更新后首次启动需要数秒初始化本地引擎，请稍候…
          </p>
        )}
        {elapsedSec >= 5 && (
          <button
            type="button"
            onClick={onContinue}
            className="mt-1 inline-flex h-7 items-center rounded-md border border-border bg-secondary px-3 text-xs font-medium text-foreground transition-colors hover:bg-accent"
          >
            立即进入
          </button>
        )}
      </div>
    </div>
  )
}

function AppRoot() {
  const [waitingForLocalServer, setWaitingForLocalServer] = useState<boolean>(() =>
    shouldWaitForLocalDesktopServer(),
  )
  const [authStatus, setAuthStatus] = useState<AccountAuthStatusView | null>(null)
  const [authChecking, setAuthChecking] = useState(true)
  const [spaceState, setSpaceState] = useState<{ epoch: number; queryClient: QueryClient }>(() => ({
    epoch: 0,
    queryClient: createFreshQueryClient(),
  }))
  const queryClientRef = useRef(spaceState.queryClient)
  queryClientRef.current = spaceState.queryClient

  useEffect(() => {
    if (waitingForLocalServer) return
    let cancelled = false
    let retryTimer: number | null = null

    const loadAuthStatus = async (attempt = 0) => {
      try {
        const next = await fetchAccountAuthStatus()
        if (cancelled) return
        setAuthStatus(next)
        setAuthChecking(false)
      } catch {
        if (cancelled) return
        if (attempt < 14) {
          const delayMs = attempt < 4 ? 500 : 800
          retryTimer = window.setTimeout(() => {
            void loadAuthStatus(attempt + 1)
          }, delayMs)
        } else {
          // If the local daemon is temporarily unreachable or older without `/api/auth/status`,
          // enforce login gate safely rather than silently bypassing authentication.
          setAuthStatus({
            require_auth: true,
            authenticated: false,
            hub_url: 'https://hub.astmora.ai',
            default_hub_url: 'https://hub.astmora.ai',
            mesh_status: 'disabled',
          })
          setAuthChecking(false)
        }
      }
    }

    setAuthChecking(true)
    void loadAuthStatus(0)

    const onAuthChanged = () => {
      if (cancelled) return
      void loadAuthStatus(0)
    }
    window.addEventListener(AUTH_STATE_CHANGED_EVENT, onAuthChanged)
    return () => {
      cancelled = true
      if (retryTimer !== null) window.clearTimeout(retryTimer)
      window.removeEventListener(AUTH_STATE_CHANGED_EVENT, onAuthChanged)
    }
  }, [waitingForLocalServer])

  // Wait cleanly for the Rust-managed local daemon to answer `/health` before firing the
  // initial burst of workbench queries, preventing Windows closed-port TCP refusal stalls.
  useEffect(() => {
    if (!waitingForLocalServer) return
    let cancelled = false
    let unlistenReady: (() => void) | null = null

    const finish = (markReady: boolean) => {
      if (cancelled) return
      cancelled = true
      if (markReady) {
        markDesktopLocalServerReady()
      }
      setWaitingForLocalServer(false)
    }

    const tauriListen = (
      window as unknown as {
        __TAURI__?: {
          event?: {
            listen?: (event: string, handler: () => void) => Promise<() => void>
          }
        }
      }
    ).__TAURI__?.event?.listen

    if (typeof tauriListen === 'function') {
      void tauriListen('desktop://local-server-ready', () => {
        finish(true)
      })
        .then((fn) => {
          if (cancelled) fn()
          else unlistenReady = fn
        })
        .catch(() => {})
    }

    let polling = false
    const pollOnce = () => {
      if (cancelled || polling) return
      polling = true
      void pollDesktopLocalServerReady()
        .then((ready) => {
          if (ready) finish(true)
        })
        .catch(() => {})
        .finally(() => {
          polling = false
        })
    }
    pollOnce()
    const pollTimer = window.setInterval(pollOnce, 350)
    const ceilingTimer = window.setTimeout(() => finish(false), 18_000)

    return () => {
      cancelled = true
      window.clearInterval(pollTimer)
      window.clearTimeout(ceilingTimer)
      if (unlistenReady) unlistenReady()
    }
  }, [waitingForLocalServer])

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

  // Auto-heal stale Mesh loopback tunnels after desktop reinstall / restart or local daemon reboot.
  useEffect(() => {
    if (waitingForLocalServer) return
    let cancelled = false
    let timer: number | null = null

    const clearTimer = () => {
      if (timer != null) {
        window.clearTimeout(timer)
        timer = null
      }
    }

    const backoffsMs = [600, 1200, 1800, 2500, 3500, 5000]
    let attempt = 0

    const runHealCheck = () => {
      if (cancelled) return
      if (!resolveActiveMeshTarget()) return
      void healActiveMeshTunnelIfStale({ probeTimeoutMs: 1500, notify: true }).then((status) => {
        if (cancelled) return
        if (status === 'pending') {
          const delay = backoffsMs[Math.min(attempt, backoffsMs.length - 1)]
          attempt += 1
          clearTimer()
          timer = window.setTimeout(runHealCheck, delay)
        }
      })
    }

    runHealCheck()

    const onWakeOrReconnect = () => {
      if (cancelled) return
      if (!resolveActiveMeshTarget()) return
      attempt = 0
      clearTimer()
      runHealCheck()
    }

    const onLocalServerReadyEvent = () => {
      if (cancelled) return
      recoverQueriesAfterLocalServerReady(queryClientRef.current)
      onWakeOrReconnect()
    }

    const onVisibility = () => {
      if (document.visibilityState === 'visible') onWakeOrReconnect()
    }

    window.addEventListener('online', onWakeOrReconnect)
    window.addEventListener('focus', onWakeOrReconnect)
    window.addEventListener(LOCAL_SERVER_READY_EVENT, onLocalServerReadyEvent)
    document.addEventListener('visibilitychange', onVisibility)

    let unlistenTauri: (() => void) | null = null
    let unlistenLocalReady: (() => void) | null = null
    const tauriListen = (
      window as unknown as {
        __TAURI__?: {
          event?: {
            listen?: (
              event: string,
              handler: (ev: { payload?: { node_id?: string; server_url?: string } }) => void,
            ) => Promise<() => void>
          }
        }
      }
    ).__TAURI__?.event?.listen
    if (typeof tauriListen === 'function') {
      void tauriListen('desktop://mesh-tunnel-healed', (ev) => {
        if (!cancelled) {
          void syncHealedMeshTunnelFromDesktop(ev.payload)
        }
      })
        .then((fn) => {
          if (cancelled) fn()
          else unlistenTauri = fn
        })
        .catch(() => {})
      void tauriListen('desktop://local-server-ready', () => {
        if (!cancelled) {
          markDesktopLocalServerReady()
          recoverQueriesAfterLocalServerReady(queryClientRef.current)
          onWakeOrReconnect()
        }
      })
        .then((fn) => {
          if (cancelled) fn()
          else unlistenLocalReady = fn
        })
        .catch(() => {})
    }

    return () => {
      cancelled = true
      clearTimer()
      window.removeEventListener('online', onWakeOrReconnect)
      window.removeEventListener('focus', onWakeOrReconnect)
      window.removeEventListener(LOCAL_SERVER_READY_EVENT, onLocalServerReadyEvent)
      document.removeEventListener('visibilitychange', onVisibility)
      if (unlistenTauri) unlistenTauri()
      if (unlistenLocalReady) unlistenLocalReady()
    }
  }, [spaceState.epoch, waitingForLocalServer])

  return (
    <QueryClientProvider client={spaceState.queryClient}>
      <SpaceEpochContext.Provider value={spaceState.epoch}>
        <ThemeProvider>
          <AppErrorBoundary scope="root">
            {waitingForLocalServer ? (
              <LocalServerBootScreen onContinue={() => setWaitingForLocalServer(false)} />
            ) : authChecking ? (
              <div className="flex h-[var(--app-height,100svh)] w-full flex-col items-center justify-center gap-3 bg-background text-foreground">
                <div
                  className="size-6 animate-spin rounded-full border-2 border-muted-foreground/25 border-t-foreground"
                  aria-hidden
                />
                <p className="text-xs text-muted-foreground">正在检查账号登录状态…</p>
              </div>
            ) : authStatus?.require_auth && !authStatus.authenticated ? (
              <AuthGateScreen
                initialHubUrl={authStatus.hub_url || authStatus.default_hub_url}
                onAuthenticated={() => {
                  void fetchAccountAuthStatus()
                    .then((next) => {
                      setAuthStatus(next)
                      recoverQueriesAfterLocalServerReady(queryClientRef.current)
                    })
                    .catch(() => {
                      setAuthStatus((prev) =>
                        prev ? { ...prev, authenticated: true } : prev,
                      )
                      recoverQueriesAfterLocalServerReady(queryClientRef.current)
                    })
                }}
              />
            ) : (
              <RouterProvider router={router} />
            )}
          </AppErrorBoundary>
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
installChunkErrorRecovery()

const root = document.getElementById('root')
if (!root) throw new Error('missing root')

const searchParams =
  typeof window !== 'undefined' ? new URLSearchParams(window.location.search) : null

const isRemoteControlWindow = searchParams?.get('remote_window') === '1'
const isLiveOverlayWindow = searchParams?.get('live_overlay') === '1'
const isLiveHudWindow = searchParams?.get('live_hud') === '1'

void hydrateDesktopEnvironment().finally(() => {
  createRoot(root).render(
    <StrictMode>
      {isLiveOverlayWindow ? (
        <LiveOverlayWindowScreen />
      ) : isLiveHudWindow ? (
        <LiveHudWindowScreen />
      ) : isRemoteControlWindow ? (
        <RemoteWindowRoot />
      ) : (
        <AppRoot />
      )}
    </StrictMode>,
  )
})
