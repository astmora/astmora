import { ExternalLink, RotateCw, Settings2 } from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'

import { openExternalUrl } from '@/components/apps/api'
import { dispatchPluginChatCompose, dispatchPluginToast } from '@/lib/plugin-contributions'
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
  const [liveContext, setLiveContext] = useState<{
    subtitle?: string
    details?: Record<string, string>
  } | null>(null)

  useEffect(() => {
    setLiveContext(null)
  }, [pluginId])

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

  const frameOrigin = useMemo(() => {
    if (!frameSrc || typeof window === 'undefined') return ''
    try {
      return new URL(frameSrc, window.location.href).origin
    } catch {
      return ''
    }
  }, [frameSrc])

  // Only allow privileged `astmora:agent:dispatch` from trusted workbench-proxied plugin paths
  // (never from arbitrary external third-party URLs embedded in an iframe).
  const isProxiedPluginFrame = useMemo(() => {
    if (!frameSrc || typeof window === 'undefined') return false
    try {
      const parsed = new URL(frameSrc, window.location.href)
      const expectedHostOrigin = new URL(
        activeHostBase || window.location.origin,
        window.location.href,
      ).origin
      return (
        (parsed.origin === window.location.origin || parsed.origin === expectedHostOrigin) &&
        (parsed.pathname.startsWith(`/api/plugins/${pluginId}/`) ||
          parsed.pathname.startsWith(`/api/apps/workbench/${pluginId}/`))
      )
    } catch {
      return false
    }
  }, [frameSrc, activeHostBase, pluginId])

  const sendThemeToFrame = useCallback(() => {
    const win = iframeRef.current?.contentWindow
    if (!win || !frameOrigin) return
    const snap = readWorkbenchThemeSnapshot()
    try {
      win.postMessage(
        {
          type: 'astmora:theme',
          mode: snap.mode,
          theme: snap.theme,
          vars: snap.vars,
        },
        frameOrigin,
      )
    } catch {
      // ignore cross-origin transient failures
    }
  }, [frameOrigin])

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
      if (!frameOrigin || ev.origin !== frameOrigin) return
      const data = ev.data as Record<string, unknown> | null
      if (!data || typeof data !== 'object') return
      if (data.type === 'astmora:theme:request') {
        sendThemeToFrame()
      } else if (data.type === 'astmora:studio:context') {
        const subtitle = typeof data.subtitle === 'string' && data.subtitle.trim()
          ? data.subtitle.trim().slice(0, 120)
          : undefined
        const rawDetails = data.details && typeof data.details === 'object'
          ? (data.details as Record<string, unknown>)
          : null
        const details: Record<string, string> = { 插件: pluginId }
        if (rawDetails) {
          for (const [k, v] of Object.entries(rawDetails)) {
            const val = typeof v === 'string' ? v.trim() : ''
            if (k && val) details[k.slice(0, 32)] = val.slice(0, 160)
          }
        }
        setLiveContext({ subtitle, details })
      } else if (data.type === 'astmora:agent:dispatch') {
        const requestId = typeof data.requestId === 'string' ? data.requestId : ''
        if (!isProxiedPluginFrame) {
          try {
            iframeRef.current?.contentWindow?.postMessage(
              { type: 'astmora:agent:dispatched', ok: false, error: 'untrusted_frame_origin', requestId },
              frameOrigin,
            )
          } catch {
            // ignore
          }
          return
        }
        const prompt = typeof data.prompt === 'string' ? data.prompt.trim().slice(0, 8000) : ''
        if (!prompt) return
        const mode = data.mode === 'send' ? 'send' : 'insert'
        const label = typeof data.label === 'string' && data.label.trim()
          ? data.label.trim().slice(0, 120)
          : mode === 'send'
            ? '已派发任务给 Astmora 智能体'
            : '已填入输入框，待确认发送'
        dispatchPluginChatCompose(mode, prompt)
        dispatchPluginToast(label, 'success')
        try {
          iframeRef.current?.contentWindow?.postMessage(
            { type: 'astmora:agent:dispatched', ok: true, requestId, mode },
            frameOrigin,
          )
        } catch {
          // ignore transient postMessage failure
        }
      }
    }
    window.addEventListener('message', onMsg)
    return () => {
      observer.disconnect()
      window.removeEventListener('message', onMsg)
    }
  }, [sendThemeToFrame, pluginId, frameOrigin, isProxiedPluginFrame])

  useEffect(() => {
    if (hidden) return
    return registerPageContextOverride(`plugin-app-frame:${pluginId}`, {
      title,
      subtitle: liveContext?.subtitle || '本地托管插件应用',
      details: liveContext?.details ?? { 插件: pluginId },
    })
  }, [hidden, pluginId, title, liveContext])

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
