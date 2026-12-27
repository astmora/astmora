import { ExternalLink, RotateCw, Settings2 } from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'

import { openExternalUrl } from '@/components/apps/api'
import { readWorkbenchThemeSnapshot } from '@/lib/plugin-html-bridge'
import { registerPageContextOverride } from '@/lib/page-context'
import {
  activeDeviceToken,
  activePluginRuntimeBaseUrl,
  pluginApiUrl,
  SPACE_SWITCHED_EVENT,
} from '@/server-base'

export function resolvePluginAppFrameUrl(rawPath: string): string {
  const trimmed = rawPath.trim()
  if (!trimmed) return ''
  const resolved = trimmed.startsWith('/') ? pluginApiUrl(trimmed) : trimmed
  try {
    const u = new URL(resolved, typeof window !== 'undefined' ? window.location.href : 'http://127.0.0.1:8000')
    const token = activeDeviceToken(activePluginRuntimeBaseUrl())
    if (token && !u.searchParams.has('device_token') && !u.searchParams.has('token')) {
      u.searchParams.set('device_token', token)
    }
    const theme = readWorkbenchThemeSnapshot()
    if (!u.searchParams.has('theme')) {
      u.searchParams.set('theme', theme.mode)
    }
    return u.toString()
  } catch {
    return resolved
  }
}

export function PluginAppFramePane({
  pluginId,
  title,
  url,
  appChrome = true,
  compact = false,
  hidden = false,
  leadingChrome,
  appIcon,
  onOpenSettings,
}: {
  pluginId: string
  title: string
  url: string
  appChrome?: boolean
  compact?: boolean
  hidden?: boolean
  leadingChrome?: ReactNode
  appIcon?: ReactNode
  onOpenSettings?: () => void
}) {
  const iframeRef = useRef<HTMLIFrameElement | null>(null)
  const [reloadSeq, setReloadSeq] = useState(0)
  const [activeHostBase, setActiveHostBase] = useState(() => activePluginRuntimeBaseUrl())

  useEffect(() => {
    if (typeof window === 'undefined') return
    const onSpaceSwitched = () => {
      setActiveHostBase(activePluginRuntimeBaseUrl())
    }
    window.addEventListener(SPACE_SWITCHED_EVENT, onSpaceSwitched)
    return () => {
      window.removeEventListener(SPACE_SWITCHED_EVENT, onSpaceSwitched)
    }
  }, [])

  const frameSrc = useMemo(
    () => resolvePluginAppFrameUrl(url),
    [url, activeHostBase],
  )

  const sendThemeToFrame = useCallback(() => {
    const win = iframeRef.current?.contentWindow
    if (!win) return
    const snap = readWorkbenchThemeSnapshot()
    try {
      win.postMessage(
        {
          type: 'astmora:theme',
          mode: snap.mode,
          theme: snap.theme,
          vars: snap.vars,
        },
        '*',
      )
    } catch {
      // ignore cross-origin transient failures
    }
  }, [])

  useEffect(() => {
    if (typeof document === 'undefined' || typeof window === 'undefined') return
    const observer = new MutationObserver(() => {
      sendThemeToFrame()
    })
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['class', 'data-theme', 'style'],
    })
    const onMsg = (ev: MessageEvent) => {
      if (!ev.source || ev.source !== iframeRef.current?.contentWindow) return
      const data = ev.data as { type?: unknown } | null
      if (data && data.type === 'astmora:theme:request') {
        sendThemeToFrame()
      }
    }
    window.addEventListener('message', onMsg)
    return () => {
      observer.disconnect()
      window.removeEventListener('message', onMsg)
    }
  }, [sendThemeToFrame])

  useEffect(() => {
    if (hidden || compact) return
    return registerPageContextOverride(`plugin-app-frame:${pluginId}`, {
      title,
      subtitle: '本地托管插件应用',
      details: { 插件: pluginId },
    })
  }, [compact, hidden, pluginId, title])

  const iframeEl = (
    <iframe
      key={`${frameSrc}::${reloadSeq}`}
      ref={iframeRef}
      src={frameSrc}
      title={title}
      onLoad={sendThemeToFrame}
      sandbox="allow-scripts allow-same-origin allow-forms allow-modals allow-downloads allow-popups"
      allow="clipboard-read; clipboard-write"
      className="h-full w-full border-0 bg-background"
    />
  )

  if (compact) {
    return <div className="flex min-h-0 flex-1 flex-col overflow-hidden bg-background">{iframeEl}</div>
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
      {!appChrome && (
        <div className="flex h-10 shrink-0 items-center justify-between gap-2 border-b border-border bg-[var(--panel)]/90 px-3">
          <div className="flex min-w-0 items-center gap-2">
            {leadingChrome}
            {appIcon}
            <span className="truncate text-sm font-medium text-foreground">{title}</span>
          </div>
          <div className="flex shrink-0 items-center gap-1">
            <button
              type="button"
              onClick={() => setReloadSeq((n) => n + 1)}
              className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              title="刷新插件页面"
            >
              <RotateCw size={13} />
            </button>
            <button
              type="button"
              onClick={() => void openExternalUrl(frameSrc).catch(() => {})}
              className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              title="在浏览器中打开"
            >
              <ExternalLink size={13} />
            </button>
            {onOpenSettings && (
              <button
                type="button"
                onClick={onOpenSettings}
                className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                title="插件设置"
              >
                <Settings2 size={13} />
              </button>
            )}
          </div>
        </div>
      )}
      <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden">{iframeEl}</div>
    </div>
  )
}
