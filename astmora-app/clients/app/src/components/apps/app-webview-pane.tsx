import {
  ChevronLeft,
  ChevronRight,
  ExternalLink,
  Globe,
  Home,
  Maximize2,
  Minimize2,
  RotateCw,
  ShieldAlert,
  Sparkles,
  Wifi,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react'

import { AppAgentDrawer } from '@/components/apps/app-agent-drawer'
import {
  AppCdpStage,
  type AppCdpStageHandle,
  type AppCdpStageStatus,
} from '@/components/apps/app-cdp-stage'
import { BrowserPasswordPopover } from '@/components/browser-password-popover'
import {
  getTauriInvoke,
  normalizeWebUrl,
  openExternalUrl,
} from '@/components/apps/api'
import {
  APPS_BROWSER_AGENT_ID,
  readAppsWebRenderMode,
  rewriteRemoteHostLocalUrl,
  writeAppsWebRenderMode,
  type AppsWebRenderMode,
} from '@/lib/apps-cdp-browser'
import {
  readAppsDesktopRenderMode,
  writeAppsDesktopRenderMode,
  type AppsDesktopRenderMode,
  type BrowserTabLease,
} from '@/lib/browser-collab'
import { toggleGlobalCopilotDrawer, useGlobalUiDockState } from '@/lib/global-ui-dock'
import { registerPageContextOverride } from '@/lib/page-context'
import { isPanelActionFailure, panelFailureHint } from '@/lib/panel-action'
import type { OpenWebAppTab } from '@/lib/apps-tabs-store'
import { activeRuntimeBaseUrl, activeSpaceSummary, apiUrl } from '@/server-base'

export type { OpenWebAppTab }

function isNodeVisiblyRendered(node: Element): boolean {
  if (!node.isConnected) return false
  const style = window.getComputedStyle(node)
  if (style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse') {
    return false
  }
  const rect = node.getBoundingClientRect()
  return rect.width > 10 && rect.height > 10
}

function hasVisibleModalOverlay(): boolean {
  if (typeof document === 'undefined') return false
  const selectors = [
    '[role="dialog"][data-state="open"]',
    '[data-slot="dialog-content"]',
    '[data-slot="sheet-content"]',
    '[data-radix-popper-content-wrapper]',
    '[data-native-overlay="menu"]',
  ]
  for (const sel of selectors) {
    const nodes = document.querySelectorAll(sel)
    for (const node of nodes) {
      if (
        sel === '[data-radix-popper-content-wrapper]' &&
        node.querySelector('[role="tooltip"]') &&
        !node.querySelector('[role="menu"], [role="listbox"], [role="dialog"]')
      ) {
        continue
      }
      if (isNodeVisiblyRendered(node)) {
        return true
      }
    }
  }
  return false
}

export function AppWebviewPane({
  tab,
  hidden,
  onUpdateTab,
  onOpenNewTab,
  onCloseTab,
  chromeMode = 'browser',
  appTitle,
  appIcon,
  homeUrl,
  leadingChrome,
  trailingChrome,
  showCloseButton = true,
}: {
  tab: OpenWebAppTab
  hidden: boolean
  onUpdateTab: (
    tabId: string,
    patch: {
      url?: string
      title?: string
      canGoBack?: boolean
      canGoForward?: boolean
      cdpTabId?: string
    },
  ) => void
  onOpenNewTab: (url: string, title?: string) => void
  onCloseTab: (tabId: string) => void
  chromeMode?: 'browser' | 'app'
  appTitle?: string
  appIcon?: ReactNode
  homeUrl?: string
  leadingChrome?: ReactNode
  trailingChrome?: ReactNode
  showCloseButton?: boolean
}) {
  const tauriInvoke = getTauriInvoke()
  const isNative = tauriInvoke !== null
  const paneRef = useRef<HTMLDivElement | null>(null)
  const hostRef = useRef<HTMLDivElement | null>(null)
  const placeRafRef = useRef(0)
  const forceNavigateRef = useRef(false)
  const needsShowOnBoundsRef = useRef(false)
  const nativeFsActiveRef = useRef(false)
  const wasShowingNativeRef = useRef(false)

  const [isFullscreen, setIsFullscreen] = useState(false)
  const [addressExpanded, setAddressExpanded] = useState(false)

  const [addressDraft, setAddressDraft] = useState(tab.url)
  const [navSeq, setNavSeq] = useState(0)
  const [showRetrySeq, setShowRetrySeq] = useState(0)
  const [iframeReloadSeq, setIframeReloadSeq] = useState(0)
  const [nativeError, setNativeError] = useState('')
  const [nativeLoading, setNativeLoading] = useState(false)
  const [nativeProgress, setNativeProgress] = useState(0)
  const [canGoBack, setCanGoBack] = useState(Boolean(tab.canGoBack))
  const [canGoForward, setCanGoForward] = useState(Boolean(tab.canGoForward))
  const [overlayBlocked, setOverlayBlocked] = useState(false)
  const [showIframeHint, setShowIframeHint] = useState(true)
  const [webRenderMode, setWebRenderMode] = useState<AppsWebRenderMode>(() =>
    readAppsWebRenderMode(),
  )
  const [desktopRenderMode, setDesktopRenderMode] = useState<AppsDesktopRenderMode>(() =>
    readAppsDesktopRenderMode(),
  )
  const { copilotOpen } = useGlobalUiDockState()
  const [agentDrawerOpen, setAgentDrawerOpen] = useState(false)
  const [activeLease, setActiveLease] = useState<BrowserTabLease | null>(null)
  const [cdpNavSeq, setCdpNavSeq] = useState(0)
  const [cdpStatus, setCdpStatus] = useState<AppCdpStageStatus>('connecting')
  const [cdpFallbackHint, setCdpFallbackHint] = useState('')
  const cdpStageRef = useRef<AppCdpStageHandle | null>(null)
  const inCdpMode = isNative ? desktopRenderMode === 'cdp' : webRenderMode === 'cdp'

  const handleSwitchToCdp = useCallback(() => {
    if (isNative) {
      writeAppsDesktopRenderMode('cdp')
      setDesktopRenderMode('cdp')
    } else {
      setCdpFallbackHint('')
      writeAppsWebRenderMode('cdp')
      setWebRenderMode('cdp')
    }
  }, [isNative])

  useEffect(() => {
    setAddressDraft(tab.url)
  }, [tab.tabId, tab.url])

  useEffect(() => {
    setCanGoBack(Boolean(tab.canGoBack))
    setCanGoForward(Boolean(tab.canGoForward))
  }, [tab.canGoBack, tab.canGoForward, tab.tabId])

  // Watch for Radix modals (e.g. Ctrl+K CommandMenu) so native GTK/WebView2 child never covers them
  useEffect(() => {
    if (!isNative || hidden) {
      setOverlayBlocked(false)
      return
    }
    const check = () => setOverlayBlocked(hasVisibleModalOverlay())
    check()
    const observer = new MutationObserver(check)
    observer.observe(document.body, { childList: true, subtree: true, attributes: true })
    const timer = window.setInterval(check, 400)
    return () => {
      observer.disconnect()
      window.clearInterval(timer)
    }
  }, [hidden, isNative])

  const shouldShowNative =
    isNative &&
    desktopRenderMode === 'native' &&
    !hidden &&
    !overlayBlocked &&
    /^https?:\/\//i.test(tab.url)

  // Register active embedded web app context into global PageContext for AI Copilot & statusbar
  useEffect(() => {
    if (hidden) return
    const displayTitle = appTitle?.trim() || tab.title || '内嵌应用'
    return registerPageContextOverride(`embedded-webview:${tab.tabId}`, {
      title: displayTitle,
      subtitle: tab.viaLan ? '内网直连应用' : '工作台内嵌应用',
      embedded: {
        tabId: tab.tabId,
        cdpTabId: tab.cdpTabId,
        title: displayTitle,
        url: tab.url,
        viaLan: tab.viaLan,
        inCdpMode,
        activeLease,
        onSwitchToCdp: handleSwitchToCdp,
        onLeaseChange: setActiveLease,
      },
    })
  }, [
    activeLease,
    appTitle,
    handleSwitchToCdp,
    hidden,
    inCdpMode,
    tab.cdpTabId,
    tab.tabId,
    tab.title,
    tab.url,
    tab.viaLan,
  ])

  useEffect(() => {
    if (!inCdpMode || hidden) {
      setActiveLease(null)
      return
    }
    let cancelled = false
    const syncLease = () => {
      void fetch(
        apiUrl(`/api/browser/leases?source_profile=${encodeURIComponent(APPS_BROWSER_AGENT_ID)}`),
      )
        .then((res) => (res.ok ? res.json() : null))
        .then((data: { ok?: boolean; leases?: BrowserTabLease[] } | null) => {
          if (cancelled || !data?.ok || !Array.isArray(data.leases)) return
          const matched =
            data.leases.find(
              (l) =>
                !l.target_tab_id || (tab.cdpTabId && l.target_tab_id === tab.cdpTabId),
            ) ?? null
          setActiveLease(matched)
        })
        .catch(() => {})
    }
    syncLease()
    const id = window.setInterval(syncLease, 8000)
    return () => {
      cancelled = true
      window.clearInterval(id)
    }
  }, [hidden, inCdpMode, tab.cdpTabId])

  const measureBounds = useCallback(() => {
    const node = hostRef.current
    if (!node) return null
    const rect = node.getBoundingClientRect()
    if (rect.width < 20 || rect.height < 20) return null
    return {
      x: Math.round(rect.left),
      y: Math.round(rect.top),
      width: Math.round(rect.width),
      height: Math.round(rect.height),
      viewportWidth: window.innerWidth,
      viewportHeight: window.innerHeight,
    }
  }, [])

  useEffect(() => {
    if (!tauriInvoke) return
    if (!shouldShowNative) {
      needsShowOnBoundsRef.current = false
      if (wasShowingNativeRef.current) {
        wasShowingNativeRef.current = false
        void tauriInvoke('desktop_panel_browser', { action: 'hide' }).catch(() => {})
      }
      return
    }
    let cancelled = false
    const frame = requestAnimationFrame(() => {
      if (cancelled) return
      const bounds = measureBounds()
      if (!bounds) {
        needsShowOnBoundsRef.current = true
        return
      }
      needsShowOnBoundsRef.current = false
      const action = forceNavigateRef.current ? 'navigate' : 'show'
      forceNavigateRef.current = false
      wasShowingNativeRef.current = true
      const nativeUrl = rewriteRemoteHostLocalUrl(tab.url, {
        isRemoteHost: activeSpaceSummary().isRemote,
        serverBaseUrl: activeRuntimeBaseUrl(),
        apiUrlBuilder: (path) => new URL(apiUrl(path), window.location.origin).toString(),
      })
      void tauriInvoke('desktop_panel_browser', {
        action,
        tabId: tab.tabId,
        url: nativeUrl,
        bounds,
      })
        .then((result: unknown) => {
          if (cancelled) return
          // Resolve-channel failure: `ok: false` must not be treated as success.
          if (isPanelActionFailure(result)) {
            wasShowingNativeRef.current = false
            setNativeError(panelFailureHint(result, '原生内嵌视图打开失败，请尝试外部打开'))
            return
          }
          setNativeError('')
        })
        .catch((err: unknown) => {
          if (!cancelled) {
            wasShowingNativeRef.current = false
            setNativeError(typeof err === 'string' ? err : '原生内嵌视图打开失败，请尝试外部打开')
          }
        })
    })
    return () => {
      cancelled = true
      cancelAnimationFrame(frame)
    }
  }, [measureBounds, navSeq, shouldShowNative, showRetrySeq, tab.tabId, tab.url, tauriInvoke])

  useEffect(() => {
    if (!tauriInvoke || !shouldShowNative) return
    const node = hostRef.current
    if (!node) return

    const syncPlacement = () => {
      cancelAnimationFrame(placeRafRef.current)
      placeRafRef.current = requestAnimationFrame(() => {
        const bounds = measureBounds()
        if (!bounds) return
        if (needsShowOnBoundsRef.current) {
          needsShowOnBoundsRef.current = false
          setShowRetrySeq((n) => n + 1)
          return
        }
        void tauriInvoke('desktop_panel_browser', {
          action: 'place',
          tabId: tab.tabId,
          bounds,
        }).catch(() => {})
      })
    }

    syncPlacement()
    const ro = new ResizeObserver(syncPlacement)
    ro.observe(node)
    window.addEventListener('resize', syncPlacement)
    return () => {
      cancelAnimationFrame(placeRafRef.current)
      ro.disconnect()
      window.removeEventListener('resize', syncPlacement)
    }
  }, [isFullscreen, measureBounds, shouldShowNative, tab.tabId, tauriInvoke])

  useEffect(() => {
    if (typeof document === 'undefined') return
    const onFullscreenChange = () => {
      const node = paneRef.current
      if (!node) return
      if (document.fullscreenElement === node) {
        nativeFsActiveRef.current = true
        setIsFullscreen(true)
      } else if (nativeFsActiveRef.current) {
        nativeFsActiveRef.current = false
        setIsFullscreen(false)
      }
    }
    document.addEventListener('fullscreenchange', onFullscreenChange)
    return () => {
      document.removeEventListener('fullscreenchange', onFullscreenChange)
      if (paneRef.current && document.fullscreenElement === paneRef.current) {
        void document.exitFullscreen().catch(() => {})
      }
    }
  }, [])

  useEffect(() => {
    if (!hidden || !isFullscreen) return
    nativeFsActiveRef.current = false
    setIsFullscreen(false)
    if (
      typeof document !== 'undefined' &&
      paneRef.current &&
      document.fullscreenElement === paneRef.current
    ) {
      void document.exitFullscreen().catch(() => {})
    }
  }, [hidden, isFullscreen])

  useEffect(() => {
    if (!tauriInvoke) return
    return () => {
      needsShowOnBoundsRef.current = false
      if (wasShowingNativeRef.current) {
        wasShowingNativeRef.current = false
        void tauriInvoke('desktop_panel_browser', { action: 'hide' }).catch(() => {})
      }
    }
  }, [tauriInvoke])

  // Sync live URL / title updates & target=_blank new tabs from native child WebView
  useEffect(() => {
    if (!isNative || typeof window === 'undefined') return
    const win = window as Window & {
      __TAURI__?: {
        event?: {
          listen?: <T = unknown>(
            event: string,
            cb: (ev: { payload?: T }) => void,
          ) => Promise<() => void>
        }
      }
    }
    const listen = win.__TAURI__?.event?.listen
    if (typeof listen !== 'function') return

    let cancelled = false
    const unlisteners: Array<() => void> = []
    const track = (p: Promise<() => void>) => {
      void p
        .then((un) => {
          if (cancelled) un()
          else unlisteners.push(un)
        })
        .catch(() => {})
    }

    track(
      listen<{
        tabId?: string
        url?: string
        title?: string
        canGoBack?: boolean
        canGoForward?: boolean
      }>('panel-browser:navigated', (ev) => {
        const tid = ev.payload?.tabId
        if (!tid || tid !== tab.tabId) return
        const nextUrl = ev.payload?.url?.trim()
        const nextTitle = ev.payload?.title?.trim()
        if (typeof ev.payload?.canGoBack === 'boolean') setCanGoBack(ev.payload.canGoBack)
        if (typeof ev.payload?.canGoForward === 'boolean') setCanGoForward(ev.payload.canGoForward)
        if (
          nextUrl ||
          typeof ev.payload?.canGoBack === 'boolean' ||
          typeof ev.payload?.canGoForward === 'boolean'
        ) {
          if (nextUrl) setAddressDraft(nextUrl)
          onUpdateTab(tid, {
            ...(nextUrl ? { url: nextUrl } : {}),
            ...(nextTitle ? { title: nextTitle } : {}),
            ...(typeof ev.payload?.canGoBack === 'boolean' ? { canGoBack: ev.payload.canGoBack } : {}),
            ...(typeof ev.payload?.canGoForward === 'boolean'
              ? { canGoForward: ev.payload.canGoForward }
              : {}),
          })
        }
      }),
    )

    track(
      listen<{
        tabId?: string
        loading?: boolean
        progress?: number
        canGoBack?: boolean
        canGoForward?: boolean
        error?: string
      }>('panel-browser:load', (ev) => {
        const tid = ev.payload?.tabId
        if (!tid || tid !== tab.tabId) return
        const loading = ev.payload?.loading === true
        setNativeLoading(loading)
        setNativeProgress(typeof ev.payload?.progress === 'number' ? ev.payload.progress : loading ? 0.25 : 1)
        if (typeof ev.payload?.canGoBack === 'boolean') setCanGoBack(ev.payload.canGoBack)
        if (typeof ev.payload?.canGoForward === 'boolean') setCanGoForward(ev.payload.canGoForward)
        if (
          typeof ev.payload?.canGoBack === 'boolean' ||
          typeof ev.payload?.canGoForward === 'boolean'
        ) {
          onUpdateTab(tid, {
            ...(typeof ev.payload?.canGoBack === 'boolean' ? { canGoBack: ev.payload.canGoBack } : {}),
            ...(typeof ev.payload?.canGoForward === 'boolean'
              ? { canGoForward: ev.payload.canGoForward }
              : {}),
          })
        }
        if (ev.payload?.error) setNativeError(ev.payload.error)
        else if (loading) setNativeError('')
      }),
    )

    track(
      listen<{ tabId?: string; url?: string; title?: string }>('panel-browser:new_tab', (ev) => {
        const tid = ev.payload?.tabId
        if (!tid || tid !== tab.tabId) return
        const nextUrl = ev.payload?.url?.trim()
        if (nextUrl) {
          onOpenNewTab(nextUrl, ev.payload?.title?.trim())
        }
      }),
    )

    return () => {
      cancelled = true
      for (const un of unlisteners) un()
    }
  }, [isNative, onOpenNewTab, onUpdateTab, tab.tabId])

  const handleSubmitAddress = (e: FormEvent) => {
    e.preventDefault()
    const normalized = normalizeWebUrl(addressDraft)
    if (!/^https?:\/\//i.test(normalized)) return
    if (inCdpMode) {
      onUpdateTab(tab.tabId, { url: normalized })
      setCdpNavSeq((n) => n + 1)
      return
    }
    forceNavigateRef.current = true
    onUpdateTab(tab.tabId, { url: normalized })
    setNavSeq((n) => n + 1)
  }

  const handleBack = () => {
    if (inCdpMode) {
      void cdpStageRef.current?.navigate('back')
      return
    }
    if (tauriInvoke) {
      void tauriInvoke('desktop_panel_browser', { action: 'back', tabId: tab.tabId })
        .then((result: unknown) => {
          if (isPanelActionFailure(result)) {
            setNativeError(panelFailureHint(result, '后退失败，请重试'))
          }
        })
        .catch(() => {})
    }
  }

  const handleForward = () => {
    if (inCdpMode) {
      void cdpStageRef.current?.navigate('forward')
      return
    }
    if (tauriInvoke) {
      void tauriInvoke('desktop_panel_browser', { action: 'forward', tabId: tab.tabId })
        .then((result: unknown) => {
          if (isPanelActionFailure(result)) {
            setNativeError(panelFailureHint(result, '前进失败，请重试'))
          }
        })
        .catch(() => {})
    }
  }

  const handleReload = () => {
    if (inCdpMode) {
      void cdpStageRef.current?.navigate('reload')
      return
    }
    if (tauriInvoke) {
      if (nativeLoading) {
        void tauriInvoke('desktop_panel_browser', { action: 'stop', tabId: tab.tabId })
          .then((result: unknown) => {
            if (isPanelActionFailure(result)) {
              setNativeError(panelFailureHint(result, '停止加载失败，请重试'))
            }
          })
          .catch(() => {})
        return
      }
      setNativeError('')
      void tauriInvoke('desktop_panel_browser', { action: 'reload', tabId: tab.tabId })
        .then((result: unknown) => {
          if (isPanelActionFailure(result)) {
            setNativeError(panelFailureHint(result, '刷新原生视图失败'))
          }
        })
        .catch(() => {})
    } else {
      setIframeReloadSeq((n) => n + 1)
    }
  }

  const handleToggleWebRenderMode = () => {
    if (inCdpMode) {
      writeAppsWebRenderMode('iframe')
      setWebRenderMode('iframe')
      setShowIframeHint(true)
      return
    }
    setCdpFallbackHint('')
    writeAppsWebRenderMode('cdp')
    setWebRenderMode('cdp')
  }

  const handleToggleDesktopRenderMode = () => {
    if (desktopRenderMode === 'cdp') {
      writeAppsDesktopRenderMode('native')
      setDesktopRenderMode('native')
      return
    }
    setCdpFallbackHint('')
    writeAppsDesktopRenderMode('cdp')
    setDesktopRenderMode('cdp')
  }

  const handleRevokeLease = (leaseId: string) => {
    void fetch(apiUrl(`/api/browser/leases/${encodeURIComponent(leaseId)}`), {
      method: 'DELETE',
    })
      .then(() => {
        setActiveLease((cur) => (cur?.lease_id === leaseId ? null : cur))
      })
      .catch(() => {})
  }

  const handleCloseCurrentTab = () => {
    if (activeLease && (!activeLease.target_tab_id || activeLease.target_tab_id === tab.cdpTabId)) {
      void fetch(apiUrl(`/api/browser/leases/${encodeURIComponent(activeLease.lease_id)}`), {
        method: 'DELETE',
      }).catch(() => {})
    }
    onCloseTab(tab.tabId)
  }

  const handleToggleFullscreen = () => {
    const node = paneRef.current
    if (isFullscreen) {
      nativeFsActiveRef.current = false
      setIsFullscreen(false)
      if (typeof document !== 'undefined' && node && document.fullscreenElement === node) {
        void document.exitFullscreen().catch(() => {})
      }
      return
    }
    setIsFullscreen(true)
    if (!isNative && node && typeof node.requestFullscreen === 'function') {
      void node
        .requestFullscreen()
        .then(() => {
          nativeFsActiveRef.current = true
        })
        .catch(() => {})
    }
  }

  const isAppChrome = chromeMode === 'app'
  const cleanHomeUrl = homeUrl?.trim() || ''
  const awayFromHome = Boolean(
    cleanHomeUrl && tab.url.replace(/\/+$/, '') !== cleanHomeUrl.replace(/\/+$/, ''),
  )
  const displayHost = (() => {
    try {
      const parsed = new URL(tab.url)
      return parsed.host + (parsed.pathname && parsed.pathname !== '/' ? parsed.pathname : '')
    } catch {
      return tab.url
    }
  })()

  const handleGoHome = () => {
    if (!cleanHomeUrl) return
    setAddressDraft(cleanHomeUrl)
    setAddressExpanded(false)
    onUpdateTab(tab.tabId, { url: cleanHomeUrl })
    if (inCdpMode) {
      setCdpNavSeq((n) => n + 1)
    } else if (isNative) {
      forceNavigateRef.current = true
      setNavSeq((n) => n + 1)
    } else {
      setIframeReloadSeq((n) => n + 1)
    }
  }

  return (
    <div
      ref={paneRef}
      className={
        isFullscreen
          ? 'fixed inset-0 z-[45] flex flex-col bg-background'
          : 'flex min-h-0 flex-1 flex-col bg-background'
      }
    >
      {/* Slim built-in browser / native-app toolbar */}
      <div
        className={`relative flex shrink-0 items-center gap-1.5 border-b border-border bg-[var(--panel)]/90 px-3 ${
          isAppChrome ? 'h-11' : 'h-10'
        }`}
      >
        {leadingChrome}

        {isAppChrome ? (
          <>
            <div className="flex min-w-0 items-center gap-2">
              {appIcon}
              <span className="max-w-[180px] truncate text-[13.5px] font-medium text-foreground">
                {appTitle || tab.title}
              </span>
              {tab.viaLan && (
                <span className="inline-flex shrink-0 items-center gap-1 rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10.5px] font-medium text-emerald-500">
                  <Wifi size={10.5} />
                  内网
                </span>
              )}
            </div>

            {addressExpanded ? (
              <form
                onSubmit={(e) => {
                  handleSubmitAddress(e)
                  setAddressExpanded(false)
                }}
                className="mx-1 flex min-w-0 flex-1 items-center"
              >
                <div className="flex h-7 w-full items-center gap-1.5 rounded-md border border-border-accent bg-background px-2.5">
                  <Globe size={12.5} className="shrink-0 text-muted-foreground/70" />
                  <input
                    autoFocus
                    type="text"
                    value={addressDraft}
                    onChange={(e) => setAddressDraft(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === 'Escape') {
                        setAddressDraft(tab.url)
                        setAddressExpanded(false)
                      }
                    }}
                    onBlur={() => setAddressExpanded(false)}
                    spellCheck={false}
                    aria-label="应用网址"
                    className="min-w-0 flex-1 bg-transparent font-mono text-[12px] text-foreground outline-none"
                  />
                </div>
              </form>
            ) : (
              <button
                type="button"
                onClick={() => setAddressExpanded(true)}
                title={`${tab.url}（点击编辑或复制地址）`}
                className="hidden min-w-0 max-w-[260px] items-center gap-1 rounded-md px-2 py-1 text-[11.5px] text-muted-foreground/85 transition-colors hover:bg-accent/70 hover:text-foreground md:inline-flex"
              >
                <span className="truncate font-mono">{displayHost}</span>
              </button>
            )}

            {!addressExpanded && <div className="min-w-0 flex-1" />}

            <div className="flex items-center gap-0.5">
              {(isNative || inCdpMode) && (
                <>
                  <button
                    type="button"
                    disabled={isNative ? !canGoBack : false}
                    onClick={handleBack}
                    title="后退"
                    className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:pointer-events-none disabled:opacity-35"
                  >
                    <ChevronLeft size={15} />
                  </button>
                  <button
                    type="button"
                    disabled={isNative ? !canGoForward : false}
                    onClick={handleForward}
                    title="前进"
                    className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:pointer-events-none disabled:opacity-35"
                  >
                    <ChevronRight size={15} />
                  </button>
                </>
              )}
              {awayFromHome && (
                <button
                  type="button"
                  onClick={handleGoHome}
                  title="回到应用首页"
                  className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                >
                  <Home size={13.5} />
                </button>
              )}
              <button
                type="button"
                onClick={handleReload}
                title={nativeLoading ? '停止加载' : '刷新'}
                className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              >
                {nativeLoading ? <X size={14} /> : <RotateCw size={14} />}
              </button>
            </div>
          </>
        ) : (
          <>
            <div className="flex items-center gap-0.5">
              {(isNative || inCdpMode) && (
                <>
                  <button
                    type="button"
                    disabled={isNative ? !canGoBack : false}
                    onClick={handleBack}
                    title="后退"
                    className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:pointer-events-none disabled:opacity-35"
                  >
                    <ChevronLeft size={15} />
                  </button>
                  <button
                    type="button"
                    disabled={isNative ? !canGoForward : false}
                    onClick={handleForward}
                    title="前进"
                    className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:pointer-events-none disabled:opacity-35"
                  >
                    <ChevronRight size={15} />
                  </button>
                </>
              )}
              <button
                type="button"
                onClick={handleReload}
                title={nativeLoading ? '停止加载' : '刷新'}
                className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              >
                {nativeLoading ? <X size={14} /> : <RotateCw size={14} />}
              </button>
            </div>

            <form onSubmit={handleSubmitAddress} className="flex min-w-0 flex-1 items-center">
              <div className="flex h-7 w-full items-center gap-1.5 rounded-md border border-border/80 bg-background/85 px-2.5 focus-within:border-border-accent">
                {tab.viaLan ? (
                  <span className="inline-flex shrink-0 items-center gap-1 rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10.5px] font-medium text-emerald-500">
                    <Wifi size={11} />
                    内网
                  </span>
                ) : (
                  <Globe size={13} className="shrink-0 text-muted-foreground/70" />
                )}
                <input
                  type="text"
                  value={addressDraft}
                  onChange={(e) => setAddressDraft(e.target.value)}
                  spellCheck={false}
                  aria-label="应用网址"
                  className="min-w-0 flex-1 bg-transparent font-mono text-[12px] text-foreground outline-none placeholder:text-muted-foreground"
                />
              </div>
            </form>
          </>
        )}

        {inCdpMode && (
          <BrowserPasswordPopover
            url={tab.url}
            agentId={APPS_BROWSER_AGENT_ID}
            tabId={tab.cdpTabId}
            enabled={inCdpMode && !hidden}
          />
        )}

        <button
          type="button"
          onClick={() => toggleGlobalCopilotDrawer()}
          aria-label="问 Agent 协作"
          title="呼出右侧 AI 副驾驶协作抽屉（Ctrl+J / Ctrl+Shift+A）"
          className={`inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md border px-2 text-[11.5px] font-medium transition-colors ${
            copilotOpen || activeLease
              ? 'border-violet-500/45 bg-violet-500/12 text-violet-500 hover:bg-violet-500/20'
              : 'border-border/80 bg-background/70 text-muted-foreground hover:bg-accent hover:text-foreground'
          }`}
        >
          {activeLease ? (
            <span className="size-1.5 rounded-full bg-violet-500 animate-pulse" />
          ) : (
            <Sparkles size={13} />
          )}
          <span className="hidden sm:inline">问 Agent</span>
        </button>

        <button
          type="button"
          onClick={handleToggleFullscreen}
          aria-label={isFullscreen ? '退出全屏' : '全屏显示'}
          title={isFullscreen ? '退出全屏' : '全屏显示当前页面'}
          className={`inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md border px-2 text-[11.5px] transition-colors ${
            isFullscreen
              ? 'border-primary/45 bg-primary/12 font-medium text-primary hover:bg-primary/18'
              : 'border-border/80 bg-background/70 text-muted-foreground hover:bg-accent hover:text-foreground'
          }`}
        >
          {isFullscreen ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
          <span className="hidden sm:inline">{isFullscreen ? '退出全屏' : '全屏'}</span>
        </button>

        {isNative ? (
          <button
            type="button"
            onClick={handleToggleDesktopRenderMode}
            title={
              desktopRenderMode === 'cdp'
                ? '当前由服务端 Chromium 内核托管渲染（支持密码管理器与 Agent 协作），点击切回原生内嵌 WebView'
                : '当前为桌面端原生内嵌 WebView（本地硬件渲染），点击切到服务端托管 Chromium 内核以使用密码填充与 Agent 读屏/操作'
            }
            className={`inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md border px-2 text-[11px] font-medium transition-colors ${
              desktopRenderMode === 'cdp'
                ? 'border-primary/40 bg-primary/10 text-primary hover:bg-primary/15'
                : 'border-border/70 bg-background/60 text-muted-foreground hover:bg-accent hover:text-foreground'
            }`}
          >
            {desktopRenderMode === 'cdp' && (
              <span
                className={`size-1.5 rounded-full ${
                  cdpStatus === 'live'
                    ? 'bg-emerald-500'
                    : cdpStatus === 'error'
                      ? 'bg-destructive'
                      : 'bg-amber-400 animate-pulse'
                }`}
              />
            )}
            <span>{desktopRenderMode === 'cdp' ? '托管内核' : '原生内嵌'}</span>
          </button>
        ) : (
          <button
            type="button"
            onClick={handleToggleWebRenderMode}
            title={
              inCdpMode
                ? '当前由服务端 Chromium 内核托管渲染（支持任意站点登录态），点击切为直连 iframe'
                : '当前为直连 iframe 预览，点击切回服务端托管 Chromium 内核'
            }
            className={`inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md border px-2 text-[11px] font-medium transition-colors ${
              inCdpMode
                ? 'border-primary/40 bg-primary/10 text-primary hover:bg-primary/15'
                : 'border-border/80 bg-background/70 text-muted-foreground hover:bg-accent hover:text-foreground'
            }`}
          >
            {inCdpMode && (
              <span
                className={`size-1.5 rounded-full ${
                  cdpStatus === 'live'
                    ? 'bg-emerald-500'
                    : cdpStatus === 'error'
                      ? 'bg-destructive'
                      : 'bg-amber-400 animate-pulse'
                }`}
              />
            )}
            <span>{inCdpMode ? '托管内核' : '直连 iframe'}</span>
          </button>
        )}

        <button
          type="button"
          onClick={() => void openExternalUrl(tab.url).catch(() => {})}
          title="在系统浏览器中打开"
          className="inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md border border-border/80 bg-background/70 px-2.5 text-[12px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
        >
          <ExternalLink size={13} />
          <span className="hidden sm:inline">外部打开</span>
        </button>

        {trailingChrome}

        {showCloseButton && (
          <button
            type="button"
            onClick={handleCloseCurrentTab}
            title="关闭应用标签"
            className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          >
            <X size={14} />
          </button>
        )}

        {isNative && desktopRenderMode === 'native' && nativeLoading && (
          <div className="pointer-events-none absolute inset-x-0 bottom-0 h-[2px] overflow-hidden bg-transparent">
            <div
              className="h-full bg-primary transition-[width] duration-150 ease-out"
              style={{ width: `${Math.max(8, Math.min(98, Math.round(nativeProgress * 100)))}%` }}
            />
          </div>
        )}
      </div>

      {/* Browser mode subtle hint for X-Frame-Options sites or CDP unavailable fallback */}
      {((!isNative && webRenderMode === 'iframe' && showIframeHint) ||
        (isNative && desktopRenderMode === 'native' && cdpFallbackHint)) && (
        <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border/70 bg-muted/40 px-3 py-1.5 text-[11.5px] text-muted-foreground">
          <div className="flex min-w-0 items-center gap-1.5">
            <ShieldAlert size={13} className="shrink-0 text-amber-500/80" />
            <span className="truncate">
              {cdpFallbackHint ||
                '部分站点（如 GitHub 等）限制浏览器 iframe 嵌入；若显示空白，请切换「托管内核」、点右上角「外部打开」或在 Astmora 桌面客户端中使用。'}
            </span>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            {cdpFallbackHint && (
              <button
                type="button"
                onClick={() => {
                  setCdpFallbackHint('')
                  if (isNative) {
                    writeAppsDesktopRenderMode('cdp')
                    setDesktopRenderMode('cdp')
                  } else {
                    writeAppsWebRenderMode('cdp')
                    setWebRenderMode('cdp')
                  }
                }}
                className="shrink-0 rounded px-1.5 py-0.5 text-[11px] font-medium text-primary hover:bg-accent"
              >
                重试托管内核
              </button>
            )}
            <button
              type="button"
              onClick={() => {
                if (isNative) setCdpFallbackHint('')
                else setShowIframeHint(false)
              }}
              className="shrink-0 rounded px-1.5 py-0.5 text-[11px] hover:bg-accent hover:text-foreground"
            >
              知道了
            </button>
          </div>
        </div>
      )}

      {/* Viewport + side Agent drawer container */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        <div ref={hostRef} className="relative min-h-0 min-w-0 flex-1 overflow-hidden bg-background">
          {isNative && desktopRenderMode === 'native' ? (
            <div className="flex h-full w-full flex-col items-center justify-center gap-2 p-6 text-center text-muted-foreground">
              {nativeError ? (
                <>
                  <p className="text-[13px] text-destructive">{nativeError}</p>
                  <button
                    type="button"
                    onClick={() => void openExternalUrl(tab.url).catch(() => {})}
                    className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-card px-3 text-[12.5px] text-foreground hover:bg-accent"
                  >
                    <ExternalLink size={13} />
                    使用系统浏览器打开
                  </button>
                </>
              ) : overlayBlocked ? (
                <p className="text-[12.5px]">已暂时收起原生视图以显示弹窗…</p>
              ) : (
                <p className="text-[12.5px]">正在加载 {tab.title}…</p>
              )}
            </div>
          ) : inCdpMode ? (
            <AppCdpStage
              ref={cdpStageRef}
              tab={tab}
              hidden={hidden}
              navSeq={cdpNavSeq}
              leaseBanner={activeLease}
              onRevokeLease={handleRevokeLease}
              onSyncTabMeta={(patch) => onUpdateTab(tab.tabId, patch)}
              onUnavailable503={(msg) => {
                if (isNative) {
                  setCdpFallbackHint(`${msg}，已自动回退为桌面原生内嵌 WebView。`)
                  setDesktopRenderMode('native')
                  return
                }
                setCdpFallbackHint(
                  `${msg}，已自动回退为直连 iframe（部分站点可能限制嵌入）。`,
                )
                setWebRenderMode('iframe')
                setShowIframeHint(true)
              }}
              onSwitchToIframe={() => {
                if (isNative) {
                  writeAppsDesktopRenderMode('native')
                  setDesktopRenderMode('native')
                  return
                }
                writeAppsWebRenderMode('iframe')
                setWebRenderMode('iframe')
                setShowIframeHint(true)
              }}
              onOpenExternal={() => void openExternalUrl(tab.url).catch(() => {})}
              onStatusChange={setCdpStatus}
            />
          ) : (
            <iframe
              key={`${tab.tabId}:${iframeReloadSeq}:${tab.url}`}
              src={tab.url}
              title={tab.title}
              className="h-full w-full border-0 bg-white"
              allow="clipboard-read; clipboard-write; fullscreen"
              allowFullScreen
              referrerPolicy="no-referrer-when-downgrade"
            />
          )}
        </div>

        {agentDrawerOpen && !copilotOpen && (
          <AppAgentDrawer
            tab={tab}
            inCdpMode={inCdpMode}
            activeLease={activeLease}
            onLeaseChange={setActiveLease}
            onSwitchToCdp={handleSwitchToCdp}
            onClose={() => setAgentDrawerOpen(false)}
          />
        )}
      </div>
    </div>
  )
}
