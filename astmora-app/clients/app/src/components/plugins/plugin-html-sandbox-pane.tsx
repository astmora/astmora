import { useQuery } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  AlertTriangle,
  Code2,
  Pencil,
  RotateCw,
  Settings2,
  ShieldCheck,
  Sparkles,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'

import { fetchPluginUiBundle } from '@/components/plugins/api'
import { toggleGlobalCopilotDrawer, useGlobalUiDockState } from '@/lib/global-ui-dock'
import { registerPageContextOverride } from '@/lib/page-context'
import {
  buildSandboxedPluginHtml,
  isBridgeMethodAllowed,
  readWorkbenchThemeSnapshot,
} from '@/lib/plugin-html-bridge'
import { apiUrl } from '@/server-base'
import { useTheme } from '@/theme'

type ToastNotice = {
  id: number
  message: string
  tone: 'info' | 'success' | 'warning' | 'error'
}

function makeChannelToken(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID()
  }
  return `tok_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 12)}`
}

function encodeKvKeyPath(key: string): string {
  return key
    .split('/')
    .map((seg) => encodeURIComponent(seg))
    .join('/')
}

class BridgeHttpError extends Error {
  status: number
  currentVersion?: number
  constructor(message: string, status: number, currentVersion?: number) {
    super(message)
    this.status = status
    this.currentVersion = currentVersion
  }
}

async function fetchJsonChecked(url: string, init?: RequestInit): Promise<Record<string, unknown>> {
  const res = await fetch(url, {
    ...init,
    headers: {
      accept: 'application/json',
      ...(init?.body ? { 'content-type': 'application/json' } : {}),
      ...(init?.headers ?? {}),
    },
  })
  const payload = (await res.json().catch(() => ({}))) as Record<string, unknown>
  if (!res.ok) {
    const errMsg =
      typeof payload.error === 'string' && payload.error.trim()
        ? payload.error
        : `HTTP ${res.status}`
    const currentVersion =
      typeof payload.current_version === 'number' ? payload.current_version : undefined
    throw new BridgeHttpError(errMsg, res.status, currentVersion)
  }
  return payload
}

export function PluginHtmlSandboxPane({
  pluginId,
  title,
  version = '1.0.0',
  appChrome = true,
  hidden = false,
  canEdit = false,
  leadingChrome,
  appIcon,
  onEdit,
  onOpenSettings,
}: {
  pluginId: string
  title: string
  version?: string
  appChrome?: boolean
  hidden?: boolean
  canEdit?: boolean
  leadingChrome?: ReactNode
  appIcon?: ReactNode
  onEdit?: () => void
  onOpenSettings?: () => void
}) {
  const navigate = useNavigate()
  const { theme } = useTheme()
  const { copilotOpen } = useGlobalUiDockState()
  const iframeRef = useRef<HTMLIFrameElement | null>(null)
  const [reloadSeq, setReloadSeq] = useState(0)
  const [channelToken, setChannelToken] = useState(() => makeChannelToken())
  const [themeSnap, setThemeSnap] = useState(() => readWorkbenchThemeSnapshot())
  const [toast, setToast] = useState<ToastNotice | null>(null)
  const [pluginPageCtx, setPluginPageCtx] = useState<{
    subtitle?: string
    details?: Record<string, string>
  } | null>(null)

  const bundleQuery = useQuery({
    queryKey: ['plugin-ui-bundle', pluginId],
    queryFn: () => fetchPluginUiBundle(pluginId),
    staleTime: 15_000,
    retry: false,
  })

  const bundle = bundleQuery.data

  // Rotate channel token whenever plugin or explicit reload changes
  useEffect(() => {
    setChannelToken(makeChannelToken())
    setPluginPageCtx(null)
  }, [pluginId, reloadSeq])

  // Track workbench theme changes and live-push to sandboxed iframe
  useEffect(() => {
    const syncTheme = () => {
      const snap = readWorkbenchThemeSnapshot()
      setThemeSnap(snap)
      const win = iframeRef.current?.contentWindow
      if (win) {
        win.postMessage(
          {
            __astmoraPluginEvent: 'theme:changed',
            token: channelToken,
            payload: snap,
          },
          '*',
        )
      }
    }
    const raf = window.requestAnimationFrame(syncTheme)
    const obs = new MutationObserver(syncTheme)
    obs.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['class', 'data-theme'],
    })
    return () => {
      window.cancelAnimationFrame(raf)
      obs.disconnect()
    }
  }, [channelToken, theme])

  // Auto-dismiss transient toast banner
  useEffect(() => {
    if (!toast) return
    const timer = window.setTimeout(() => setToast(null), 3200)
    return () => window.clearTimeout(timer)
  }, [toast])

  // Register live page context so Global AI Copilot drawer understands active HTML plugin state
  useEffect(() => {
    if (hidden) return
    return registerPageContextOverride(`plugin-html:${pluginId}`, {
      title,
      subtitle: pluginPageCtx?.subtitle || 'HTML 沙箱插件应用',
      details: pluginPageCtx?.details,
    })
  }, [hidden, pluginId, pluginPageCtx, title])

  const wrappedHtml = useMemo(() => {
    if (!bundle) return ''
    return buildSandboxedPluginHtml(bundle.html, {
      pluginId,
      pluginName: title,
      pluginVersion: version,
      channelToken,
      bridgeScopes: bundle.bridge_scopes,
      theme: themeSnap,
    })
    // Initial theme is baked on bundle/token generation; subsequent theme changes push via postMessage
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [bundle, channelToken, pluginId, title, version])

  const dispatchBridgeRpc = useCallback(
    async (method: string, params: Record<string, unknown>): Promise<unknown> => {
      const scopes = bundle?.bridge_scopes ?? []
      if (!isBridgeMethodAllowed(method, scopes)) {
        throw new BridgeHttpError(`插件「${pluginId}」未声明调用 \`${method}\` 所需权限`, 403)
      }
      const encId = encodeURIComponent(pluginId)

      switch (method) {
        case 'plugin.info':
          return {
            id: pluginId,
            name: title,
            version,
            bridgeScopes: scopes,
          }
        case 'theme.get':
          return readWorkbenchThemeSnapshot()
        case 'ui.toast': {
          const message = typeof params.message === 'string' ? params.message.trim() : ''
          const toneRaw = typeof params.tone === 'string' ? params.tone : 'info'
          const tone: ToastNotice['tone'] =
            toneRaw === 'success' || toneRaw === 'warning' || toneRaw === 'error'
              ? toneRaw
              : 'info'
          if (message) {
            setToast({ id: Date.now(), message: message.slice(0, 240), tone })
          }
          return { ok: true }
        }
        case 'ui.setPageContext': {
          const subtitle =
            typeof params.subtitle === 'string' && params.subtitle.trim()
              ? params.subtitle.trim().slice(0, 140)
              : undefined
          const rawDetails = params.details
          let details: Record<string, string> | undefined
          if (rawDetails && typeof rawDetails === 'object' && !Array.isArray(rawDetails)) {
            details = {}
            for (const [k, v] of Object.entries(rawDetails as Record<string, unknown>).slice(0, 12)) {
              if (k.trim() && v !== undefined && v !== null) {
                details[k.trim().slice(0, 60)] = String(v).slice(0, 240)
              }
            }
          }
          setPluginPageCtx({ subtitle, details })
          return { ok: true }
        }
        case 'ui.navigate': {
          const route = typeof params.route === 'string' ? params.route.trim() : ''
          if (route === 'chat') {
            const agent = typeof params.agent === 'string' ? params.agent.trim() : ''
            void navigate({ to: '/', search: { agent, window: '' } })
            return { ok: true }
          }
          if (route === 'home') {
            void navigate({ to: '/home' })
            return { ok: true }
          }
          if (route === 'plugins') {
            void navigate({ to: '/plugins', search: { tab: 'plugins', plugin: pluginId } })
            return { ok: true }
          }
          if (route === 'apps') {
            void navigate({ to: '/apps', search: {} })
            return { ok: true }
          }
          throw new BridgeHttpError(`不支持的目标路由: ${route}`, 400)
        }
        case 'storage.list': {
          const prefix = typeof params.prefix === 'string' ? params.prefix.trim() : ''
          const q = prefix ? `?prefix=${encodeURIComponent(prefix)}` : ''
          const data = await fetchJsonChecked(apiUrl(`/api/plugins/${encId}/data${q}`))
          return data.entries ?? []
        }
        case 'storage.get': {
          const key = typeof params.key === 'string' ? params.key.trim() : ''
          if (!key) throw new BridgeHttpError('storage.get requires key', 400)
          const res = await fetch(
            apiUrl(`/api/plugins/${encId}/data/${encodeKvKeyPath(key)}`),
            { headers: { accept: 'application/json' }, cache: 'no-store' },
          )
          if (res.status === 404) return null
          const payload = (await res.json().catch(() => ({}))) as Record<string, unknown>
          if (!res.ok) {
            throw new BridgeHttpError(
              typeof payload.error === 'string' ? payload.error : `HTTP ${res.status}`,
              res.status,
            )
          }
          return payload.entry ?? null
        }
        case 'storage.set': {
          const key = typeof params.key === 'string' ? params.key.trim() : ''
          if (!key) throw new BridgeHttpError('storage.set requires key', 400)
          const expectedVersion =
            typeof params.expectedVersion === 'number'
              ? params.expectedVersion
              : typeof params.expected_version === 'number'
                ? params.expected_version
                : undefined
          const data = await fetchJsonChecked(
            apiUrl(`/api/plugins/${encId}/data/${encodeKvKeyPath(key)}`),
            {
              method: 'PUT',
              body: JSON.stringify({
                value: params.value ?? null,
                ...(expectedVersion !== undefined ? { expected_version: expectedVersion } : {}),
              }),
            },
          )
          return data.entry
        }
        case 'storage.delete': {
          const key = typeof params.key === 'string' ? params.key.trim() : ''
          if (!key) throw new BridgeHttpError('storage.delete requires key', 400)
          const data = await fetchJsonChecked(
            apiUrl(`/api/plugins/${encId}/data/${encodeKvKeyPath(key)}`),
            { method: 'DELETE' },
          )
          return Boolean(data.deleted)
        }
        case 'agents.list': {
          const res = await fetch(apiUrl('/api/agent'), {
            headers: { accept: 'application/json' },
            cache: 'no-store',
          })
          if (!res.ok) throw new BridgeHttpError(`HTTP ${res.status}`, res.status)
          const body = (await res.json()) as unknown
          const rawList = Array.isArray(body)
            ? body
            : body && typeof body === 'object' && Array.isArray((body as { agents?: unknown[] }).agents)
              ? (body as { agents: unknown[] }).agents
              : []
          return rawList
            .filter((item): item is Record<string, unknown> => Boolean(item && typeof item === 'object'))
            .map((a) => ({
              id: typeof a.id === 'string' ? a.id : '',
              name: typeof a.name === 'string' ? a.name : '',
              description: typeof a.description === 'string' ? a.description : '',
              avatar: typeof a.avatar === 'string' ? a.avatar : '',
              is_hub: Boolean(a.is_hub),
              role: typeof a.role === 'string' ? a.role : '',
              status: typeof a.status === 'string' ? a.status : '',
            }))
            .filter((a) => a.id)
        }
        case 'queues.list': {
          const qs = new URLSearchParams()
          if (typeof params.agent_id === 'string' && params.agent_id.trim()) {
            qs.set('agent_id', params.agent_id.trim())
          }
          if (typeof params.lane === 'string' && params.lane.trim()) {
            qs.set('lane', params.lane.trim())
          }
          if (typeof params.status === 'string' && params.status.trim()) {
            qs.set('status', params.status.trim())
          }
          if (typeof params.limit === 'number' && params.limit > 0) {
            qs.set('limit', String(Math.min(200, Math.floor(params.limit))))
          }
          const suffix = qs.toString() ? `?${qs.toString()}` : ''
          const data = await fetchJsonChecked(apiUrl(`/api/queues${suffix}`))
          return data.jobs ?? []
        }
        case 'queues.stats':
          return fetchJsonChecked(apiUrl('/api/queues/stats'))
        case 'queues.get': {
          const id = typeof params.id === 'string' ? params.id.trim() : ''
          if (!id) throw new BridgeHttpError('queues.get requires id', 400)
          const data = await fetchJsonChecked(apiUrl(`/api/queues/${encodeURIComponent(id)}`))
          return data.job ?? null
        }
        case 'queues.enqueue':
          return fetchJsonChecked(apiUrl('/api/queues'), {
            method: 'POST',
            body: JSON.stringify({
              agent_id: params.agent_id,
              title: params.title,
              prompt: params.prompt,
              ...(typeof params.lane === 'string' ? { lane: params.lane } : {}),
              ...(typeof params.priority === 'number' ? { priority: params.priority } : {}),
              ...(typeof params.external_ref === 'string' ? { external_ref: params.external_ref } : {}),
              ...(typeof params.dedup_key === 'string' ? { dedup_key: params.dedup_key } : {}),
              ...(typeof params.work_dir === 'string' ? { work_dir: params.work_dir } : {}),
              source: `plugin:${pluginId}`,
            }),
          })
        case 'queues.cancel': {
          const id = typeof params.id === 'string' ? params.id.trim() : ''
          if (!id) throw new BridgeHttpError('queues.cancel requires id', 400)
          return fetchJsonChecked(apiUrl(`/api/queues/${encodeURIComponent(id)}/cancel`), {
            method: 'POST',
            body: JSON.stringify({ reason: params.reason ?? `cancelled from plugin:${pluginId}` }),
          })
        }
        case 'queues.requeue': {
          const id = typeof params.id === 'string' ? params.id.trim() : ''
          if (!id) throw new BridgeHttpError('queues.requeue requires id', 400)
          return fetchJsonChecked(apiUrl(`/api/queues/${encodeURIComponent(id)}/requeue`), {
            method: 'POST',
            body: JSON.stringify(params),
          })
        }
        case 'queues.promote': {
          const id = typeof params.id === 'string' ? params.id.trim() : ''
          if (!id) throw new BridgeHttpError('queues.promote requires id', 400)
          return fetchJsonChecked(apiUrl(`/api/queues/${encodeURIComponent(id)}/promote`), {
            method: 'POST',
            body: JSON.stringify(params),
          })
        }
        case 'board.get': {
          const agent = typeof params.agent === 'string' ? params.agent.trim() : ''
          const suffix = agent ? `?agent=${encodeURIComponent(agent)}` : ''
          return fetchJsonChecked(apiUrl(`/api/board${suffix}`))
        }
        case 'events.emit': {
          const eventType =
            typeof params.eventType === 'string' && params.eventType.trim()
              ? params.eventType.trim()
              : 'plugin.event'
          const payload =
            params.payload && typeof params.payload === 'object' ? params.payload : {}
          return fetchJsonChecked(apiUrl(`/api/plugins/external/${encId}/events`), {
            method: 'POST',
            body: JSON.stringify({ event_type: eventType, ...payload }),
          })
        }
        default:
          throw new BridgeHttpError(`未知的桥接方法: ${method}`, 400)
      }
    },
    [bundle?.bridge_scopes, navigate, pluginId, title, version],
  )

  useEffect(() => {
    const onMessage = (ev: MessageEvent) => {
      if (ev.source !== iframeRef.current?.contentWindow) return
      const data = ev.data as Record<string, unknown> | null
      if (!data || typeof data !== 'object') return
      if (data.__astmoraPluginBridge !== 1 || data.token !== channelToken) return
      const reqId = typeof data.id === 'string' ? data.id : ''
      const method = typeof data.method === 'string' ? data.method : ''
      const params =
        data.params && typeof data.params === 'object' && !Array.isArray(data.params)
          ? (data.params as Record<string, unknown>)
          : {}
      if (!reqId || !method) return

      const reply = (payload: Record<string, unknown>) => {
        iframeRef.current?.contentWindow?.postMessage(
          {
            __astmoraPluginBridge: 1,
            token: channelToken,
            id: reqId,
            ...payload,
          },
          '*',
        )
      }

      void dispatchBridgeRpc(method, params)
        .then((result) => reply({ ok: true, result }))
        .catch((err: unknown) => {
          const msg = err instanceof Error ? err.message : String(err)
          const status = err instanceof BridgeHttpError ? err.status : 500
          const currentVersion = err instanceof BridgeHttpError ? err.currentVersion : undefined
          reply({
            ok: false,
            error: msg,
            status,
            ...(currentVersion !== undefined ? { currentVersion } : {}),
          })
        })
    }
    window.addEventListener('message', onMessage)
    return () => window.removeEventListener('message', onMessage)
  }, [channelToken, dispatchBridgeRpc])

  const handleReload = () => {
    setReloadSeq((n) => n + 1)
    void bundleQuery.refetch()
  }

  return (
    <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
      {/* Compact Workbench Chrome Header */}
      <div className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-border bg-[var(--panel)]/90 px-3">
        <div className="flex min-w-0 items-center gap-2">
          {leadingChrome}
          {appIcon}
          <span className="truncate text-sm font-medium text-foreground">{title}</span>
          {!appChrome && (
            <span className="hidden items-center gap-1 rounded border border-border bg-background/70 px-1.5 py-0.5 font-mono text-[10.5px] text-muted-foreground sm:inline-flex">
              <Code2 size={11} />
              <span>{bundle?.entry ?? 'ui/index.html'}</span>
            </span>
          )}
          <span
            title="运行在隔离 Origin 沙箱内（禁止同源访问与未授权外联）"
            className="hidden items-center gap-1 rounded bg-emerald-500/12 px-1.5 py-0.5 text-[10.5px] font-medium text-emerald-700 dark:text-emerald-300 sm:inline-flex"
          >
            <ShieldCheck size={11} />
            <span>HTML 沙箱</span>
          </span>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          <button
            type="button"
            onClick={handleReload}
            title="重新加载插件页面"
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          >
            <RotateCw size={13.5} className={bundleQuery.isFetching ? 'animate-spin' : ''} />
          </button>

          <button
            type="button"
            onClick={() => toggleGlobalCopilotDrawer()}
            aria-label="问 Agent 协作"
            title="呼出右侧 AI 副驾驶协作抽屉（Ctrl+J / Ctrl+Shift+A）"
            className={`inline-flex h-7 items-center gap-1.5 rounded-md border px-2 text-[11.5px] font-medium transition-colors ${
              copilotOpen
                ? 'border-violet-500/45 bg-violet-500/12 text-violet-500 hover:bg-violet-500/20'
                : 'border-border/80 bg-background/70 text-muted-foreground hover:bg-accent hover:text-foreground'
            }`}
          >
            <Sparkles size={12.5} />
            <span className="hidden sm:inline">问 Agent</span>
          </button>

          {canEdit && onEdit && (
            <button
              type="button"
              onClick={onEdit}
              title="编辑插件源码、权限与导航配置"
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border/80 bg-background/70 px-2 text-[11.5px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            >
              <Pencil size={12} />
              <span className="hidden lg:inline">编辑</span>
            </button>
          )}

          {onOpenSettings && (
            <button
              type="button"
              onClick={onOpenSettings}
              title="查看插件详情与权限声明"
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border/80 bg-background/70 px-2 text-[11.5px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            >
              <Settings2 size={12.5} />
              <span className="hidden xl:inline">插件详情</span>
            </button>
          )}
        </div>
      </div>

      {/* Transient Toast Banner */}
      {toast && (
        <div
          key={toast.id}
          role="status"
          className={`pointer-events-none absolute right-4 top-14 z-30 rounded-lg border px-3 py-1.5 text-xs shadow-md backdrop-blur-sm ${
            toast.tone === 'error'
              ? 'border-destructive/40 bg-destructive/15 text-destructive'
              : toast.tone === 'warning'
                ? 'border-amber-500/40 bg-amber-500/15 text-amber-700 dark:text-amber-300'
                : toast.tone === 'success'
                  ? 'border-emerald-500/40 bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                  : 'border-border bg-card/95 text-foreground'
          }`}
        >
          {toast.message}
        </div>
      )}

      {/* Sandboxed Viewport */}
      <div className="relative min-h-0 flex-1 overflow-hidden bg-background">
        {bundleQuery.isLoading ? (
          <div className="flex h-full items-center justify-center text-xs text-muted-foreground">
            正在加载插件界面…
          </div>
        ) : bundleQuery.isError || !bundle ? (
          <div className="flex h-full flex-col items-center justify-center gap-3 p-6 text-center">
            <AlertTriangle size={22} className="text-amber-500" />
            <p className="text-sm font-medium text-foreground">无法加载 HTML 插件界面</p>
            <p className="max-w-md text-xs text-muted-foreground">
              {bundleQuery.error instanceof Error
                ? bundleQuery.error.message
                : '插件尚未包含有效的 HTML 入口文件。'}
            </p>
            <button
              type="button"
              onClick={handleReload}
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border px-3 text-xs text-foreground hover:bg-muted"
            >
              <RotateCw size={12.5} />
              <span>重试</span>
            </button>
          </div>
        ) : (
          <iframe
            ref={iframeRef}
            key={`${pluginId}:${reloadSeq}:${bundle.sha256}`}
            sandbox="allow-scripts allow-forms allow-modals allow-downloads"
            srcDoc={wrappedHtml}
            title={title}
            className="h-full w-full border-0 bg-background"
          />
        )}
      </div>
    </div>
  )
}
