import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { AlertTriangle, Cpu, RotateCw, Settings2, Sparkles } from 'lucide-react'
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'

import { openExternalUrl } from '@/components/apps/api'
import { callPluginRpc, fetchPluginUiModule, type PluginsListResponse } from '@/components/plugins/api'
import { toggleGlobalCopilotDrawer, useGlobalUiDockState } from '@/lib/global-ui-dock'
import { registerPageContextOverride } from '@/lib/page-context'
import {
  dispatchOpenPluginPanel,
  dispatchPluginChatCompose,
} from '@/lib/plugin-contributions'
import {
  isBridgeMethodAllowed,
  readWorkbenchThemeSnapshot,
  type PluginWorkbenchContextSnapshot,
} from '@/lib/plugin-html-bridge'
import {
  loadNativePluginExports,
  type AstmoraNativePluginSdk,
  type NativePluginAgentSummary,
  type NativePluginContextSnapshot,
  type NativePluginCredentialView,
  type NativePluginKvEntry,
  type NativePluginMeshNode,
  type NativePluginNetFetchResponse,
  type NativePluginThemeSnapshot,
} from '@/lib/plugin-native-host'
import {
  executePluginCommandById,
  subscribePluginRealtimeEvents,
} from '@/lib/plugin-runtime-host'
import {
  registerStatusBarItem,
  unregisterStatusBarItem,
  type StatusBarTone,
} from '@/lib/status-bar'
import { activeRuntimeBaseUrl, apiUrl, pluginApiUrl, pluginWebsocketUrl, SPACE_SWITCHED_EVENT } from '@/server-base'
import { useTheme } from '@/theme'

type ToastNotice = {
  id: number
  message: string
  tone: 'info' | 'success' | 'warning' | 'error'
}

function encodeKvKeyPath(key: string): string {
  return key
    .split('/')
    .map((seg) => encodeURIComponent(seg))
    .join('/')
}

async function fetchHostJson(url: string, init?: RequestInit): Promise<Record<string, unknown>> {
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
    const err = new Error(errMsg) as Error & { status?: number; currentVersion?: number }
    err.status = res.status
    if (typeof payload.current_version === 'number') {
      err.currentVersion = payload.current_version
    }
    throw err
  }
  return payload
}

export function PluginNativeModulePane({
  pluginId,
  title,
  version = '1.0.0',
  uiModule,
  compact = false,
  workbenchContext,
  appChrome = true,
  hidden = false,
  leadingChrome,
  appIcon,
  onOpenSettings,
  onInsertContext,
  onSendPrompt,
}: {
  pluginId: string
  title: string
  version?: string
  uiModule?: string
  compact?: boolean
  workbenchContext?: PluginWorkbenchContextSnapshot
  appChrome?: boolean
  hidden?: boolean
  leadingChrome?: ReactNode
  appIcon?: ReactNode
  onOpenSettings?: () => void
  onInsertContext?: (text: string) => void
  onSendPrompt?: (text: string) => void
}) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const { theme } = useTheme()
  const { copilotOpen } = useGlobalUiDockState()
  const containerRef = useRef<HTMLDivElement | null>(null)
  const dynamicStatusBarIdsRef = useRef<Set<string>>(new Set())
  const themeListenersRef = useRef<Set<(snap: NativePluginThemeSnapshot) => void>>(new Set())
  const contextListenersRef = useRef<Set<(ctx: NativePluginContextSnapshot) => void>>(new Set())
  const eventListenersRef = useRef<
    Set<
      (ev: {
        event_type: string
        plugin_id: string
        payload: Record<string, unknown>
        timestamp: string
      }) => void
    >
  >(new Set())

  const [reloadSeq, setReloadSeq] = useState(0)
  const [mountError, setMountError] = useState<string | null>(null)
  const [toast, setToast] = useState<ToastNotice | null>(null)
  const [pluginPageCtx, setPluginPageCtx] = useState<{
    subtitle?: string
    details?: Record<string, string>
  } | null>(null)
  const [activeHostBase, setActiveHostBase] = useState(() => activeRuntimeBaseUrl())

  useEffect(() => {
    const onSpaceSwitched = () => {
      setActiveHostBase(activeRuntimeBaseUrl())
    }
    window.addEventListener(SPACE_SWITCHED_EVENT, onSpaceSwitched)
    return () => {
      window.removeEventListener(SPACE_SWITCHED_EVENT, onSpaceSwitched)
    }
  }, [])

  const resolvedContext = useMemo<NativePluginContextSnapshot>(
    () => ({
      ...(workbenchContext ?? { surface: compact ? 'workbench_panel' : 'page' }),
      hostBase: activeHostBase || 'local',
    }),
    [activeHostBase, compact, workbenchContext],
  )
  const resolvedContextRef = useRef(resolvedContext)
  resolvedContextRef.current = resolvedContext

  const onInsertContextRef = useRef(onInsertContext)
  onInsertContextRef.current = onInsertContext
  const onSendPromptRef = useRef(onSendPrompt)
  onSendPromptRef.current = onSendPrompt

  const moduleQuery = useQuery({
    queryKey: ['plugin-ui-module', activeHostBase, pluginId, uiModule ?? '', reloadSeq],
    queryFn: () => fetchPluginUiModule(pluginId, uiModule, { forceRefresh: reloadSeq > 0 }),
    staleTime: 15_000,
    retry: false,
  })

  const modData = moduleQuery.data

  // Broadcast live theme updates directly to native plugin listeners (zero postMessage overhead)
  useEffect(() => {
    const applyThemeVars = (snap: NativePluginThemeSnapshot) => {
      const el = containerRef.current
      if (!el) return
      el.dataset.themeMode = snap.mode
      el.dataset.theme = snap.theme
      for (const [k, v] of Object.entries(snap.vars)) {
        el.style.setProperty(k, v)
      }
    }
    const notify = () => {
      const snap = readWorkbenchThemeSnapshot()
      applyThemeVars(snap)
      for (const fn of themeListenersRef.current) {
        try {
          fn(snap)
        } catch {
          // isolate plugin callback
        }
      }
    }
    notify()
    const raf = window.requestAnimationFrame(notify)
    const obs = new MutationObserver(notify)
    obs.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['class', 'data-theme'],
    })
    return () => {
      window.cancelAnimationFrame(raf)
      obs.disconnect()
    }
  }, [theme])

  // Broadcast workbench/host context changes
  useEffect(() => {
    for (const fn of contextListenersRef.current) {
      try {
        fn(resolvedContext)
      } catch {
        // isolate plugin callback
      }
    }
  }, [resolvedContext])

  // Subscribe to realtime SSE plugin events (including system-wide synced Vault updates)
  useEffect(() => {
    return subscribePluginRealtimeEvents((ev) => {
      if (ev.plugin_id !== pluginId && ev.plugin_id !== 'system') return
      if (ev.plugin_id === pluginId && ev.event_type === 'plugin.updated') {
        void queryClient.invalidateQueries({
          queryKey: ['plugin-ui-module', activeHostBase, pluginId],
        })
      }
      for (const fn of eventListenersRef.current) {
        try {
          fn(ev)
        } catch {
          // isolate plugin callback
        }
      }
    })
  }, [activeHostBase, pluginId, queryClient])

  useEffect(() => {
    if (!toast) return
    const timer = window.setTimeout(() => setToast(null), 3200)
    return () => window.clearTimeout(timer)
  }, [toast])

  useEffect(() => {
    if (hidden || compact) return
    return registerPageContextOverride(`plugin-native:${pluginId}`, {
      title,
      subtitle: pluginPageCtx?.subtitle || '原生插件模块（无 iframe）',
      details: pluginPageCtx?.details,
    })
  }, [compact, hidden, pluginId, pluginPageCtx, title])

  // Clean up any dynamic status-bar items registered by this plugin on unmount
  useEffect(() => {
    const owned = dynamicStatusBarIdsRef.current
    return () => {
      for (const slotId of owned) {
        unregisterStatusBarItem(slotId)
      }
      owned.clear()
    }
  }, [pluginId, uiModule, activeHostBase])

  // Dynamically import and mount the native ESM module directly into the host DOM (ZERO iframe!)
  useEffect(() => {
    const el = containerRef.current
    if (!el || !modData?.code) return

    let disposed = false
    let cleanupFn: (() => void) | null = null
    let moduleUnmount: ((container: HTMLElement) => void) | undefined
    let styleEl: HTMLStyleElement | null = null
    const openSockets = new Set<WebSocket>()
    setMountError(null)

    const scopes = modData.bridge_scopes ?? ['storage']
    const assertScope = (method: string) => {
      if (!isBridgeMethodAllowed(method, scopes)) {
        throw new Error(`插件「${pluginId}」未声明 ${method} 所需权限（当前权限：${scopes.join(', ') || '无'}）`)
      }
    }

    const encodedId = encodeURIComponent(pluginId)
    const identityMeta = {
      id: pluginId,
      name: title,
      version: modData.version || version,
      entry: modData.entry,
      sha256: modData.sha256,
      hostBase: activeHostBase || (typeof window !== 'undefined' ? window.location.origin : ''),
      source: modData.source ?? 'host-p2p',
      bridgeScopes: [...scopes],
    }
    const sdk: AstmoraNativePluginSdk = {
      app: identityMeta,
      plugin: identityMeta,
      storage: {
        async list(prefix?: string): Promise<NativePluginKvEntry[]> {
          assertScope('storage.list')
          const qs = prefix ? `?prefix=${encodeURIComponent(prefix)}` : ''
          const data = await fetchHostJson(pluginApiUrl(`/api/plugins/${encodedId}/data${qs}`))
          return (Array.isArray(data.entries) ? data.entries : []) as NativePluginKvEntry[]
        },
        async get(key: string): Promise<NativePluginKvEntry | null> {
          assertScope('storage.get')
          try {
            const data = await fetchHostJson(
              pluginApiUrl(`/api/plugins/${encodedId}/data/${encodeKvKeyPath(key)}`),
            )
            return (data.entry ?? null) as NativePluginKvEntry | null
          } catch (err) {
            if ((err as { status?: number })?.status === 404) return null
            throw err
          }
        },
        async set(key: string, value: unknown, expectedVersion?: number): Promise<NativePluginKvEntry> {
          assertScope('storage.set')
          const data = await fetchHostJson(
            pluginApiUrl(`/api/plugins/${encodedId}/data/${encodeKvKeyPath(key)}`),
            {
              method: 'PUT',
              body: JSON.stringify({
                value,
                ...(typeof expectedVersion === 'number' ? { expected_version: expectedVersion } : {}),
              }),
            },
          )
          return data.entry as NativePluginKvEntry
        },
        async delete(key: string): Promise<boolean> {
          assertScope('storage.delete')
          const data = await fetchHostJson(
            pluginApiUrl(`/api/plugins/${encodedId}/data/${encodeKvKeyPath(key)}`),
            { method: 'DELETE' },
          )
          return Boolean(data.deleted)
        },
      },
      rpc: {
        async call<T = unknown>(method: string, params: Record<string, unknown> = {}): Promise<T> {
          assertScope('rpc.call')
          return (await callPluginRpc(pluginId, method, params)) as T
        },
      },
      ws: {
        connect(subPath: string): WebSocket {
          assertScope('rpc.call')
          const clean = (subPath ?? '').trim().replace(/^\/+/, '')
          if (!clean || clean.includes('..')) {
            throw new Error('非法的插件 WebSocket 路径')
          }
          if (openSockets.size >= 16) {
            throw new Error('插件 WebSocket 并发连接数已达上限 (16)')
          }
          const wsUrl = pluginWebsocketUrl(`/api/plugins/${encodedId}/app/${clean}`, pluginId)
          const sock = new WebSocket(wsUrl)
          sock.binaryType = 'arraybuffer'
          openSockets.add(sock)
          sock.addEventListener('close', () => {
            openSockets.delete(sock)
          })
          return sock
        },
      },
      async hostFetch(path: string, init?: RequestInit): Promise<Response> {
        const clean = path.trim().replace(/^\/+/, '')
        return fetch(pluginApiUrl(`/api/plugins/${encodedId}/app/${clean}`), init)
      },
      net: {
        async fetch(options): Promise<NativePluginNetFetchResponse> {
          assertScope('net.fetch')
          const url = typeof options?.url === 'string' ? options.url.trim() : ''
          if (!url) throw new Error('net.fetch requires url')
          const data = await fetchHostJson(pluginApiUrl(`/api/plugins/${encodedId}/net/fetch`), {
            method: 'POST',
            body: JSON.stringify({
              url,
              ...(typeof options.method === 'string' ? { method: options.method } : {}),
              ...(options.headers ? { headers: options.headers } : {}),
              ...(options.body !== undefined ? { body: options.body } : {}),
              ...(typeof options.credentialId === 'string'
                ? { credential_id: options.credentialId }
                : {}),
              ...(typeof options.timeoutMs === 'number' ? { timeout_ms: options.timeoutMs } : {}),
            }),
          })
          return (data.response ?? data) as NativePluginNetFetchResponse
        },
      },
      credentials: {
        async list(filter): Promise<NativePluginCredentialView[]> {
          assertScope('credentials.list')
          const qs = new URLSearchParams()
          if (filter?.kind?.trim()) qs.set('kind', filter.kind.trim())
          if (filter?.tag?.trim()) qs.set('tag', filter.tag.trim())
          if (filter?.q?.trim()) qs.set('q', filter.q.trim())
          const suffix = qs.toString() ? `?${qs.toString()}` : ''
          const data = await fetchHostJson(pluginApiUrl(`/api/plugins/${encodedId}/credentials${suffix}`))
          return (Array.isArray(data.credentials) ? data.credentials : []) as NativePluginCredentialView[]
        },
        async upsert(payload): Promise<NativePluginCredentialView> {
          assertScope('credentials.upsert')
          const data = await fetchHostJson(pluginApiUrl(`/api/plugins/${encodedId}/credentials`), {
            method: 'POST',
            body: JSON.stringify(payload),
          })
          return (data.credential ?? data) as NativePluginCredentialView
        },
        async delete(id: string): Promise<boolean> {
          assertScope('credentials.delete')
          const credId = id.trim()
          if (!credId) throw new Error('credentials.delete requires id')
          const data = await fetchHostJson(
            pluginApiUrl(`/api/plugins/${encodedId}/credentials/${encodeURIComponent(credId)}`),
            { method: 'DELETE' },
          )
          return Boolean(data.deleted)
        },
      },
      mesh: {
        async listNodes(): Promise<NativePluginMeshNode[]> {
          assertScope('mesh.listNodes')
          const data = await fetchHostJson(pluginApiUrl(`/api/plugins/${encodedId}/mesh/nodes`))
          return (Array.isArray(data.nodes) ? data.nodes : []) as NativePluginMeshNode[]
        },
      },
      chat: {
        insertContext(text: string) {
          assertScope('chat.insertContext')
          if (onInsertContextRef.current) {
            onInsertContextRef.current(text)
          } else if (typeof window !== 'undefined' && window.location.pathname !== '/') {
            void Promise.resolve(navigate({ to: '/', search: { agent: '', window: '' } } as never)).then(() => {
              window.setTimeout(() => dispatchPluginChatCompose('insert', text), 120)
            })
          } else {
            dispatchPluginChatCompose('insert', text)
          }
        },
        send(text: string) {
          assertScope('chat.send')
          if (onSendPromptRef.current) {
            onSendPromptRef.current(text)
          } else if (typeof window !== 'undefined' && window.location.pathname !== '/') {
            void Promise.resolve(navigate({ to: '/', search: { agent: '', window: '' } } as never)).then(() => {
              window.setTimeout(() => dispatchPluginChatCompose('send', text), 120)
            })
          } else {
            dispatchPluginChatCompose('send', text)
          }
        },
      },
      workspace: {
        async listFiles(path?: string) {
          assertScope('workspace.listFiles')
          const qs = path && path.trim() ? `?path=${encodeURIComponent(path.trim())}` : ''
          return fetchHostJson(apiUrl(`/api/files${qs}`))
        },
        async readFile(path: string) {
          assertScope('workspace.readFile')
          const relPath = path.trim()
          if (!relPath) throw new Error('workspace.readFile requires path')
          return fetchHostJson(apiUrl(`/api/files/preview?path=${encodeURIComponent(relPath)}`))
        },
      },
      agents: {
        async list(): Promise<NativePluginAgentSummary[]> {
          assertScope('agents.list')
          const res = await fetch(apiUrl('/api/agent'), {
            headers: { accept: 'application/json' },
            cache: 'no-store',
          })
          if (!res.ok) throw new Error(`HTTP ${res.status}`)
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
            .filter((a) => Boolean(a.id))
        },
      },
      queues: {
        async list(filter) {
          assertScope('queues.list')
          const qs = new URLSearchParams()
          if (filter?.agent_id?.trim()) qs.set('agent_id', filter.agent_id.trim())
          if (filter?.lane?.trim()) qs.set('lane', filter.lane.trim())
          if (filter?.status?.trim()) qs.set('status', filter.status.trim())
          if (typeof filter?.limit === 'number' && filter.limit > 0) {
            qs.set('limit', String(Math.min(200, Math.floor(filter.limit))))
          }
          const suffix = qs.toString() ? `?${qs.toString()}` : ''
          const data = await fetchHostJson(apiUrl(`/api/queues${suffix}`))
          return Array.isArray(data.jobs) ? data.jobs : []
        },
        async stats() {
          assertScope('queues.stats')
          return fetchHostJson(apiUrl('/api/queues/stats'))
        },
        async get(id: string) {
          assertScope('queues.get')
          const cleanId = id.trim()
          if (!cleanId) throw new Error('queues.get requires id')
          const data = await fetchHostJson(apiUrl(`/api/queues/${encodeURIComponent(cleanId)}`))
          return data.job ?? null
        },
        async enqueue(job) {
          assertScope('queues.enqueue')
          return fetchHostJson(apiUrl('/api/queues'), {
            method: 'POST',
            body: JSON.stringify({
              agent_id: job.agent_id,
              title: job.title,
              prompt: job.prompt,
              ...(typeof job.lane === 'string' ? { lane: job.lane } : {}),
              ...(typeof job.priority === 'number' ? { priority: job.priority } : {}),
              ...(typeof job.external_ref === 'string' ? { external_ref: job.external_ref } : {}),
              ...(typeof job.dedup_key === 'string' ? { dedup_key: job.dedup_key } : {}),
              ...(typeof job.work_dir === 'string' ? { work_dir: job.work_dir } : {}),
              source: `plugin:${pluginId}`,
            }),
          })
        },
        async cancel(id: string, reason?: string) {
          assertScope('queues.cancel')
          const cleanId = id.trim()
          if (!cleanId) throw new Error('queues.cancel requires id')
          return fetchHostJson(apiUrl(`/api/queues/${encodeURIComponent(cleanId)}/cancel`), {
            method: 'POST',
            body: JSON.stringify({ reason: reason ?? `cancelled from plugin:${pluginId}` }),
          })
        },
        async requeue(id: string, params: Record<string, unknown> = {}) {
          assertScope('queues.requeue')
          const cleanId = id.trim()
          if (!cleanId) throw new Error('queues.requeue requires id')
          return fetchHostJson(apiUrl(`/api/queues/${encodeURIComponent(cleanId)}/requeue`), {
            method: 'POST',
            body: JSON.stringify(params),
          })
        },
        async promote(id: string, params: Record<string, unknown> = {}) {
          assertScope('queues.promote')
          const cleanId = id.trim()
          if (!cleanId) throw new Error('queues.promote requires id')
          return fetchHostJson(apiUrl(`/api/queues/${encodeURIComponent(cleanId)}/promote`), {
            method: 'POST',
            body: JSON.stringify(params),
          })
        },
      },
      board: {
        async get(agent?: string) {
          assertScope('board.get')
          const suffix = agent?.trim() ? `?agent=${encodeURIComponent(agent.trim())}` : ''
          return fetchHostJson(apiUrl(`/api/board${suffix}`))
        },
      },
      events: {
        on(listener) {
          eventListenersRef.current.add(listener)
          return () => {
            eventListenersRef.current.delete(listener)
          }
        },
        async emit(eventType: string, payload: Record<string, unknown> = {}) {
          assertScope('events.emit')
          await fetchHostJson(apiUrl(`/api/plugins/external/${encodedId}/events`), {
            method: 'POST',
            body: JSON.stringify({ event_type: eventType, ...payload }),
          })
        },
      },
      theme: {
        get: () => readWorkbenchThemeSnapshot(),
        onChange(listener) {
          themeListenersRef.current.add(listener)
          return () => {
            themeListenersRef.current.delete(listener)
          }
        },
      },
      context: {
        get: () => resolvedContextRef.current,
        onChange(listener) {
          contextListenersRef.current.add(listener)
          return () => {
            contextListenersRef.current.delete(listener)
          }
        },
      },
      ui: {
        toast(message: string, tone: 'info' | 'success' | 'warning' | 'error' = 'info') {
          const safeMsg = typeof message === 'string' ? message : String(message ?? '')
          const safeTone =
            tone === 'success' || tone === 'warning' || tone === 'error' ? tone : 'info'
          setToast({ id: Date.now(), message: safeMsg.slice(0, 400), tone: safeTone })
        },
        navigate(to: string) {
          if (typeof to === 'string' && to.startsWith('/')) {
            void navigate({ to })
          }
        },
        async openExternal(url: string) {
          const clean = typeof url === 'string' ? url.trim() : ''
          if (!clean) return
          await openExternalUrl(clean)
        },
        openPanel(panelId: string) {
          if (typeof panelId !== 'string' || !panelId.trim()) return
          if (typeof window !== 'undefined' && window.location.pathname !== '/') {
            void Promise.resolve(navigate({ to: '/', search: { agent: '', window: '' } } as never)).then(() => {
              window.requestAnimationFrame(() => dispatchOpenPluginPanel(pluginId, panelId))
            })
          } else {
            dispatchOpenPluginPanel(pluginId, panelId)
          }
        },
        setPageContext(ctx) {
          if (ctx === null || ctx === undefined) {
            setPluginPageCtx(null)
            return
          }
          if (typeof ctx !== 'object') return
          const safeDetails: Record<string, string> = {}
          if (ctx.details && typeof ctx.details === 'object' && !Array.isArray(ctx.details)) {
            for (const [k, v] of Object.entries(ctx.details)) {
              if (typeof k === 'string' && k.trim()) {
                safeDetails[k] = typeof v === 'string' ? v : String(v ?? '')
              }
            }
          }
          setPluginPageCtx({
            subtitle: typeof ctx.subtitle === 'string' ? ctx.subtitle : undefined,
            details: Object.keys(safeDetails).length > 0 ? safeDetails : undefined,
          })
        },
        setStatusBar(id, spec) {
          assertScope('statusBar.set')
          if (typeof id !== 'string' || !id.trim() || !spec || typeof spec !== 'object') return
          const slotId = `plugin-native:${pluginId}:${id.trim()}`
          const safeLabel = typeof spec.label === 'string' ? spec.label.trim() : String(spec.label ?? '').trim()
          if (!safeLabel) return
          const safeTone: StatusBarTone =
            spec.tone === 'brand' || spec.tone === 'ok' || spec.tone === 'warn' || spec.tone === 'danger'
              ? spec.tone
              : 'default'
          dynamicStatusBarIdsRef.current.add(slotId)
          registerStatusBarItem({
            id: slotId,
            side: spec.side === 'left' ? 'left' : 'right',
            priority: 70,
            label: safeLabel.slice(0, 80),
            title: (typeof spec.title === 'string' && spec.title.trim() ? spec.title : safeLabel).slice(0, 160),
            badge: spec.badge !== undefined && spec.badge !== null ? String(spec.badge).slice(0, 32) : undefined,
            tone: safeTone,
            onClick:
              typeof spec.command === 'string' && spec.command.trim()
                ? () => {
                    const plugins = queryClient.getQueryData<PluginsListResponse>(['plugins'])?.plugins ?? []
                    void executePluginCommandById(pluginId, spec.command!, {
                      navigate: (opts) => navigate(opts as never),
                      plugins,
                    })
                  }
                : undefined,
          })
        },
        clearStatusBar(id) {
          assertScope('statusBar.clear')
          if (typeof id !== 'string' || !id.trim()) return
          const slotId = `plugin-native:${pluginId}:${id.trim()}`
          dynamicStatusBarIdsRef.current.delete(slotId)
          unregisterStatusBarItem(slotId)
        },
      },
      commands: {
        async execute(commandId: string, args?: string) {
          const plugins = queryClient.getQueryData<PluginsListResponse>(['plugins'])?.plugins ?? []
          await executePluginCommandById(pluginId, commandId, {
            navigate: (opts) => navigate(opts as never),
            plugins,
            args,
          })
        },
      },
    }

    // Apply current theme custom properties directly onto the plugin mount root
    const initialTheme = readWorkbenchThemeSnapshot()
    el.dataset.themeMode = initialTheme.mode
    el.dataset.theme = initialTheme.theme
    for (const [k, v] of Object.entries(initialTheme.vars)) {
      el.style.setProperty(k, v)
    }

    if (modData.css && modData.css.trim()) {
      styleEl = document.createElement('style')
      styleEl.setAttribute('data-astmora-plugin-style', `${pluginId}:${modData.entry}`)
      styleEl.textContent = modData.css
      document.head.appendChild(styleEl)
    }

    // Mount plugin inside a dedicated imperative child host so React never reconciles
    // plugin-owned DOM children (prevents `NotFoundError: removeChild` on reload/error toggles).
    const mountHost = document.createElement('div')
    mountHost.className = 'flex min-h-0 flex-1 flex-col'
    mountHost.setAttribute('data-astmora-plugin-mount', `${pluginId}:${modData.entry}`)
    el.replaceChildren(mountHost)

    void (async () => {
      try {
        const exports = await loadNativePluginExports(modData.code)
        if (disposed) return
        moduleUnmount = exports.unmount
        const maybeCleanup = await exports.mount(mountHost, sdk)
        if (disposed) {
          if (typeof maybeCleanup === 'function') maybeCleanup()
          return
        }
        if (typeof maybeCleanup === 'function') {
          cleanupFn = maybeCleanup
        }
      } catch (err) {
        if (!disposed) {
          setMountError(err instanceof Error ? err.message : String(err))
        }
      }
    })()

    return () => {
      disposed = true
      for (const sock of openSockets) {
        try {
          sock.close()
        } catch {
          // ignore close error
        }
      }
      openSockets.clear()
      try {
        cleanupFn?.()
      } catch {
        // ignore plugin cleanup error
      }
      try {
        moduleUnmount?.(mountHost)
      } catch {
        // ignore plugin unmount error
      }
      if (mountHost.parentNode === el) {
        el.removeChild(mountHost)
      }
      if (styleEl && styleEl.parentNode) {
        styleEl.parentNode.removeChild(styleEl)
      }
    }
  }, [activeHostBase, modData, navigate, pluginId, queryClient, title, version])

  const sourceLabel =
    modData?.source === 'local-disk'
      ? '本机已安装'
      : modData?.source === 'idb-cache'
        ? '本地缓存'
        : 'P2P 已同步'

  const showLoading = moduleQuery.isLoading
  const showError = !showLoading && Boolean(moduleQuery.error || mountError)

  const contentEl = (
    <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
      {showLoading ? (
        <div
          key="native-loading"
          className="flex flex-1 items-center justify-center gap-2 text-xs text-muted-foreground"
        >
          <RotateCw size={14} className="animate-spin" />
          <span>正在同步并加载原生插件模块…</span>
        </div>
      ) : null}

      {showError ? (
        <div key="native-error" className="flex flex-1 items-center justify-center p-6">
          <div className="max-w-md rounded-xl border border-destructive/30 bg-card p-5 text-center shadow-sm">
            <AlertTriangle size={20} className="mx-auto mb-2 text-destructive" />
            <div className="text-sm font-medium text-foreground">原生插件模块加载失败</div>
            <p className="mt-1 break-words text-xs text-muted-foreground">
              {mountError ||
                (moduleQuery.error instanceof Error
                  ? moduleQuery.error.message
                  : '未知加载错误')}
            </p>
            <button
              type="button"
              onClick={() => setReloadSeq((n) => n + 1)}
              className="mt-3 inline-flex h-8 items-center gap-1.5 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground hover:opacity-90"
            >
              <RotateCw size={12} />
              <span>重新同步加载</span>
            </button>
          </div>
        </div>
      ) : null}

      <div
        key="native-mount-host"
        ref={containerRef}
        data-astmora-plugin-root={pluginId}
        data-astmora-plugin-entry={modData?.entry ?? uiModule ?? 'ui/entry.mjs'}
        className={
          showLoading || showError
            ? 'hidden'
            : 'flex min-h-0 flex-1 flex-col overflow-auto'
        }
      />

      {toast && (
        <div
          className={
            'pointer-events-none absolute right-4 bottom-4 z-30 rounded-lg border px-3 py-2 text-xs shadow-md backdrop-blur-sm ' +
            (toast.tone === 'error'
              ? 'border-destructive/40 bg-destructive/95 text-destructive-foreground'
              : toast.tone === 'warning'
                ? 'border-amber-500/40 bg-amber-500/95 text-white'
                : toast.tone === 'success'
                  ? 'border-emerald-500/40 bg-emerald-600/95 text-white'
                  : 'border-border bg-card/95 text-foreground')
          }
        >
          {toast.message}
        </div>
      )}
    </div>
  )

  if (compact || !appChrome) {
    return contentEl
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
      <div className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-border/70 bg-card/60 px-3 backdrop-blur-sm">
        <div className="flex min-w-0 items-center gap-2">
          {leadingChrome}
          {appIcon}
          <span className="truncate text-sm font-semibold text-foreground">{title}</span>
          <span className="hidden items-center gap-1 rounded-full border border-emerald-500/30 bg-emerald-500/10 px-2 py-0.5 text-[10px] font-medium text-emerald-700 dark:text-emerald-300 sm:inline-flex">
            <Cpu size={10} />
            <span>原生模块 · {sourceLabel}</span>
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          <button
            type="button"
            onClick={() => setReloadSeq((n) => n + 1)}
            title="从主机校验并重新同步模块"
            className="inline-flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          >
            <RotateCw size={13} className={moduleQuery.isFetching ? 'animate-spin' : ''} />
          </button>
          {onOpenSettings && (
            <button
              type="button"
              onClick={onOpenSettings}
              title="插件设置"
              className="inline-flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            >
              <Settings2 size={13} />
            </button>
          )}
          <button
            type="button"
            onClick={() => toggleGlobalCopilotDrawer()}
            title={copilotOpen ? '收起全局 AI 助手' : '呼出全局 AI 助手'}
            className={`inline-flex h-7 items-center gap-1 rounded-md px-2 text-xs transition-colors ${
              copilotOpen
                ? 'bg-primary/15 text-primary'
                : 'text-muted-foreground hover:bg-accent hover:text-foreground'
            }`}
          >
            <Sparkles size={12} />
            <span className="hidden sm:inline">AI</span>
          </button>
        </div>
      </div>
      {contentEl}
    </div>
  )
}
