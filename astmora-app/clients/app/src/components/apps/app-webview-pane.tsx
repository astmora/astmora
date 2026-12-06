import {
  ChevronLeft,
  ChevronRight,
  ExternalLink,
  Globe,
  RotateCw,
  ShieldAlert,
  Wifi,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react'

import {
  getTauriInvoke,
  normalizeWebUrl,
  openExternalUrl,
  type AppItem,
} from '@/components/apps/api'

export type OpenWebAppTab = {
  tabId: string
  itemId?: string
  title: string
  url: string
  viaLan: boolean
  iconMeta?: Pick<
    AppItem,
    'title' | 'kind' | 'target' | 'lan_url' | 'icon_kind' | 'icon_value' | 'accent_color'
  >
}

function hasVisibleModalOverlay(): boolean {
  if (typeof document === 'undefined') return false
  const selectors = [
    '[role="dialog"][data-state="open"]',
    '[data-slot="dialog-content"]',
    '[data-slot="sheet-content"]',
    '[data-radix-popper-content-wrapper]',
  ]
  for (const sel of selectors) {
    const nodes = document.querySelectorAll(sel)
    for (const node of nodes) {
      const rect = node.getBoundingClientRect()
      if (rect.width > 10 && rect.height > 10) {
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
}: {
  tab: OpenWebAppTab
  hidden: boolean
  onUpdateTab: (tabId: string, patch: { url?: string; title?: string }) => void
  onOpenNewTab: (url: string, title?: string) => void
  onCloseTab: (tabId: string) => void
}) {
  const tauriInvoke = getTauriInvoke()
  const isNative = tauriInvoke !== null
  const hostRef = useRef<HTMLDivElement | null>(null)
  const placeRafRef = useRef(0)
  const forceNavigateRef = useRef(false)

  const [addressDraft, setAddressDraft] = useState(tab.url)
  const [navSeq, setNavSeq] = useState(0)
  const [iframeReloadSeq, setIframeReloadSeq] = useState(0)
  const [nativeError, setNativeError] = useState('')
  const [nativeLoading, setNativeLoading] = useState(false)
  const [nativeProgress, setNativeProgress] = useState(0)
  const [canGoBack, setCanGoBack] = useState(false)
  const [canGoForward, setCanGoForward] = useState(false)
  const [overlayBlocked, setOverlayBlocked] = useState(false)
  const [showIframeHint, setShowIframeHint] = useState(true)

  useEffect(() => {
    setAddressDraft(tab.url)
  }, [tab.tabId, tab.url])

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

  const shouldShowNative = isNative && !hidden && !overlayBlocked && /^https?:\/\//i.test(tab.url)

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
      void tauriInvoke('desktop_panel_browser', { action: 'hide' }).catch(() => {})
      return
    }
    let cancelled = false
    const frame = requestAnimationFrame(() => {
      if (cancelled) return
      const bounds = measureBounds()
      if (!bounds) return
      const action = forceNavigateRef.current ? 'navigate' : 'show'
      forceNavigateRef.current = false
      void tauriInvoke('desktop_panel_browser', {
        action,
        tabId: tab.tabId,
        url: tab.url,
        bounds,
      })
        .then(() => {
          if (!cancelled) setNativeError('')
        })
        .catch((err: unknown) => {
          if (!cancelled) {
            setNativeError(typeof err === 'string' ? err : '原生内嵌视图打开失败，请尝试外部打开')
          }
        })
    })
    return () => {
      cancelled = true
      cancelAnimationFrame(frame)
    }
  }, [measureBounds, navSeq, shouldShowNative, tab.tabId, tab.url, tauriInvoke])

  useEffect(() => {
    if (!tauriInvoke || !shouldShowNative) return
    const node = hostRef.current
    if (!node) return

    const syncPlacement = () => {
      cancelAnimationFrame(placeRafRef.current)
      placeRafRef.current = requestAnimationFrame(() => {
        const bounds = measureBounds()
        if (!bounds) return
        void tauriInvoke('desktop_panel_browser', {
          action: 'place',
          tabId: tab.tabId,
          bounds,
        }).catch(() => {})
      })
    }

    const ro = new ResizeObserver(syncPlacement)
    ro.observe(node)
    window.addEventListener('resize', syncPlacement)
    return () => {
      cancelAnimationFrame(placeRafRef.current)
      ro.disconnect()
      window.removeEventListener('resize', syncPlacement)
    }
  }, [measureBounds, shouldShowNative, tab.tabId, tauriInvoke])

  useEffect(() => {
    if (!tauriInvoke) return
    return () => {
      void tauriInvoke('desktop_panel_browser', { action: 'hide' }).catch(() => {})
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
        if (nextUrl) {
          setAddressDraft(nextUrl)
          onUpdateTab(tid, {
            url: nextUrl,
            ...(nextTitle ? { title: nextTitle } : {}),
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
    forceNavigateRef.current = true
    onUpdateTab(tab.tabId, { url: normalized })
    setNavSeq((n) => n + 1)
  }

  const handleBack = () => {
    if (tauriInvoke) {
      void tauriInvoke('desktop_panel_browser', { action: 'back', tabId: tab.tabId }).catch(
        () => {},
      )
    }
  }

  const handleForward = () => {
    if (tauriInvoke) {
      void tauriInvoke('desktop_panel_browser', { action: 'forward', tabId: tab.tabId }).catch(
        () => {},
      )
    }
  }

  const handleReload = () => {
    if (tauriInvoke) {
      if (nativeLoading) {
        void tauriInvoke('desktop_panel_browser', { action: 'stop', tabId: tab.tabId }).catch(
          () => {},
        )
        return
      }
      setNativeError('')
      void tauriInvoke('desktop_panel_browser', { action: 'reload', tabId: tab.tabId }).catch(
        () => {},
      )
    } else {
      setIframeReloadSeq((n) => n + 1)
    }
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      {/* Slim built-in browser toolbar */}
      <div className="relative flex h-10 shrink-0 items-center gap-1.5 border-b border-border bg-[var(--panel)]/85 px-3">
        <div className="flex items-center gap-0.5">
          {isNative && (
            <>
              <button
                type="button"
                disabled={!canGoBack}
                onClick={handleBack}
                title="后退"
                className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:pointer-events-none disabled:opacity-35"
              >
                <ChevronLeft size={15} />
              </button>
              <button
                type="button"
                disabled={!canGoForward}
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

        <span className="hidden shrink-0 items-center rounded-md border border-border/70 bg-background/60 px-2 py-0.5 text-[11px] text-muted-foreground sm:inline-flex">
          {isNative ? '原生内嵌' : '网页预览'}
        </span>

        <button
          type="button"
          onClick={() => void openExternalUrl(tab.url).catch(() => {})}
          title="在系统浏览器中打开"
          className="inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md border border-border/80 bg-background/70 px-2.5 text-[12px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
        >
          <ExternalLink size={13} />
          <span className="hidden sm:inline">外部打开</span>
        </button>

        <button
          type="button"
          onClick={() => onCloseTab(tab.tabId)}
          title="关闭应用标签"
          className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
        >
          <X size={14} />
        </button>

        {isNative && nativeLoading && (
          <div className="pointer-events-none absolute inset-x-0 bottom-0 h-[2px] overflow-hidden bg-transparent">
            <div
              className="h-full bg-primary transition-[width] duration-150 ease-out"
              style={{ width: `${Math.max(8, Math.min(98, Math.round(nativeProgress * 100)))}%` }}
            />
          </div>
        )}
      </div>

      {/* Browser mode subtle hint for X-Frame-Options sites */}
      {!isNative && showIframeHint && (
        <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border/70 bg-muted/40 px-3 py-1.5 text-[11.5px] text-muted-foreground">
          <div className="flex min-w-0 items-center gap-1.5">
            <ShieldAlert size={13} className="shrink-0 text-amber-500/80" />
            <span className="truncate">
              部分站点（如 GitHub 等）限制浏览器 iframe 嵌入；若显示空白，请点右上角「外部打开」或在 Astmora 桌面客户端中无限制内嵌使用。
            </span>
          </div>
          <button
            type="button"
            onClick={() => setShowIframeHint(false)}
            className="shrink-0 rounded px-1.5 py-0.5 text-[11px] hover:bg-accent hover:text-foreground"
          >
            知道了
          </button>
        </div>
      )}

      {/* Viewport host */}
      <div ref={hostRef} className="relative min-h-0 flex-1 overflow-hidden bg-background">
        {isNative ? (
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
        ) : (
          <iframe
            key={`${tab.tabId}:${iframeReloadSeq}:${tab.url}`}
            src={tab.url}
            title={tab.title}
            className="h-full w-full border-0 bg-white"
            allow="clipboard-read; clipboard-write; fullscreen"
            referrerPolicy="no-referrer-when-downgrade"
          />
        )}
      </div>
    </div>
  )
}
