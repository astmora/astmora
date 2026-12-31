import { useQuery, useQueryClient } from '@tanstack/react-query'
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

import {
  callPluginRpc,
  fetchPluginUiBundle,
  type PluginsListResponse,
} from '@/components/plugins/api'
import { toggleGlobalCopilotDrawer, useGlobalUiDockState } from '@/lib/global-ui-dock'
import { registerPageContextOverride } from '@/lib/page-context'
import {
  dispatchOpenPluginPanel,
  dispatchPluginChatCompose,
} from '@/lib/plugin-contributions'
import {
  buildSandboxedPluginHtml,
  isBridgeMethodAllowed,
  readHostScriptNonce,
  readWorkbenchThemeSnapshot,
  type PluginWorkbenchContextSnapshot,
} from '@/lib/plugin-html-bridge'
import {
  executePluginCommandById,
  subscribePluginRealtimeEvents,
} from '@/lib/plugin-runtime-host'
import {
  registerStatusBarItem,
  unregisterStatusBarItem,
  type StatusBarTone,
} from '@/lib/status-bar'
import {
  activeRuntimeBaseUrl,
  apiUrl,
  pluginApiUrl,
  pluginWebsocketUrl,
  SPACE_SWITCHED_EVENT,
} from '@/server-base'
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
  htmlEntry,
  compact = false,
  workbenchContext,
  appChrome = true,
  hidden = false,
  canEdit = false,
  leadingChrome,
  appIcon,
  onEdit,
  onOpenSettings,
  onInsertContext,
  onSendPrompt,
}: {
  pluginId: string
  title: string
  version?: string
  htmlEntry?: string
  compact?: boolean
  workbenchContext?: PluginWorkbenchContextSnapshot
  appChrome?: boolean
  hidden?: boolean
  canEdit?: boolean
  leadingChrome?: ReactNode
  appIcon?: ReactNode
  onEdit?: () => void
  onOpenSettings?: () => void
  onInsertContext?: (text: string) => void
  onSendPrompt?: (text: string) => void
}) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const { theme } = useTheme()
  const { copilotOpen } = useGlobalUiDockState()
  const iframeRef = useRef<HTMLIFrameElement | null>(null)
  const dynamicStatusBarIdsRef = useRef<Set<string>>(new Set())
  const pluginSocketsRef = useRef<Map<string, WebSocket>>(new Map())
  const [reloadSeq, setReloadSeq] = useState(0)
  const [channelToken, setChannelToken] = useState(() => makeChannelToken())
  const [themeSnap, setThemeSnap] = useState(() => readWorkbenchThemeSnapshot())
  const [toast, setToast] = useState<ToastNotice | null>(null)
  const [pluginPageCtx, setPluginPageCtx] = useState<{
    subtitle?: string
    details?: Record<string, string>
  } | null>(null)
  const [runtimePrep, setRuntimePrep] = useState<{
    message: string
    percent?: number
  } | null>(() => {
    const cached = queryClient.getQueryData<PluginsListResponse>(['plugins'])
    const rt = cached?.plugins?.find((p) => p.manifest.id === pluginId)?.status.runtime
    if (rt?.state === 'preparing') {
      return {
        message: rt.status_message || '正在首次准备托管运行时，完成后将自动启动服务…',
        percent: rt.progress_percent,
      }
    }
    return null
  })
  const wasPreparingRef = useRef(Boolean(runtimePrep))

  useEffect(() => {
    const cached = queryClient.getQueryData<PluginsListResponse>(['plugins'])
    const rt = cached?.plugins?.find((p) => p.manifest.id === pluginId)?.status.runtime
    if (rt?.state === 'preparing') {
      wasPreparingRef.current = true
      setRuntimePrep({
        message: rt.status_message || '正在首次准备托管运行时，完成后将自动启动服务…',
        percent: rt.progress_percent,
      })
    } else {
      wasPreparingRef.current = false
      setRuntimePrep(null)
    }
  }, [pluginId, queryClient])

  const resolvedContext = useMemo<PluginWorkbenchContextSnapshot>(
    () => workbenchContext ?? { surface: compact ? 'workbench_panel' : 'page' },
    [compact, workbenchContext],
  )
  const resolvedContextRef = useRef(resolvedContext)
  resolvedContextRef.current = resolvedContext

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

  const bundleQuery = useQuery({
    queryKey: ['plugin-ui-bundle', activeHostBase, pluginId, htmlEntry ?? ''],
    queryFn: () => fetchPluginUiBundle(pluginId, htmlEntry),
    staleTime: 15_000,
    retry: false,
  })

  const bundle = bundleQuery.data

  // Clean up any dynamic status-bar items registered by this sandbox on unmount/switch
  useEffect(() => {
    const owned = dynamicStatusBarIdsRef.current
    return () => {
      for (const slotId of owned) {
        unregisterStatusBarItem(slotId)
      }
      owned.clear()
    }
  }, [pluginId, htmlEntry])

  // Rotate channel token whenever plugin, entry, or explicit reload changes
  useEffect(() => {
    for (const sock of pluginSocketsRef.current.values()) {
      try {
        sock.close()
      } catch {
        // ignore
      }
    }
    pluginSocketsRef.current.clear()
    setChannelToken(makeChannelToken())
    setPluginPageCtx(null)
  }, [pluginId, htmlEntry, reloadSeq])

  // Close all bridged WebSockets when sandbox unmounts
  useEffect(() => {
    const sockets = pluginSocketsRef.current
    return () => {
      for (const sock of sockets.values()) {
        try {
          sock.close()
        } catch {
          // ignore
        }
      }
      sockets.clear()
    }
  }, [])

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

  // Live-push active workbench context (agentId, sessionId, workspace, activeFilePath) to sandbox
  useEffect(() => {
    const win = iframeRef.current?.contentWindow
    if (!win) return
    win.postMessage(
      {
        __astmoraPluginEvent: 'context:changed',
        token: channelToken,
        payload: resolvedContext,
      },
      '*',
    )
  }, [channelToken, resolvedContext])

  // Forward plugin-scoped & synced Vault realtime SSE events (data changes, credentials, runtime changes)
  useEffect(() => {
    return subscribePluginRealtimeEvents((ev) => {
      if (ev.event_type === 'plugin.runtime_progress') {
        const cached = queryClient.getQueryData<PluginsListResponse>(['plugins'])
        const rt = cached?.plugins?.find((p) => p.manifest.id === pluginId)?.status.runtime
        if (wasPreparingRef.current || rt?.state === 'preparing') {
          wasPreparingRef.current = true
          const message =
            typeof ev.payload?.message === 'string' && ev.payload.message.trim()
              ? ev.payload.message
              : '正在首次准备托管运行时…'
          const percent =
            typeof ev.payload?.percent === 'number' ? ev.payload.percent : undefined
          setRuntimePrep({ message, percent })
        }
        return
      }
      if (ev.event_type === 'plugin.runtime_changed') {
        const nextState = typeof ev.payload?.state === 'string' ? ev.payload.state : ''
        if (ev.plugin_id === '__runtime__' && nextState === 'preparing') {
          const cached = queryClient.getQueryData<PluginsListResponse>(['plugins'])
          const rt = cached?.plugins?.find((p) => p.manifest.id === pluginId)?.status.runtime
          if (rt?.state === 'preparing') {
            wasPreparingRef.current = true
            setRuntimePrep({
              message:
                typeof ev.payload?.message === 'string'
                  ? ev.payload.message
                  : '正在首次准备托管运行时…',
              percent: typeof ev.payload?.percent === 'number' ? ev.payload.percent : 0,
            })
          }
          return
        }
        if (ev.plugin_id === pluginId && nextState === 'running' && wasPreparingRef.current) {
          wasPreparingRef.current = false
          setRuntimePrep(null)
          setToast({ id: Date.now(), message: '托管运行时已就绪，服务已自动启动', tone: 'success' })
          setReloadSeq((n) => n + 1)
        } else if (
          (ev.plugin_id === pluginId || ev.plugin_id === '__runtime__') &&
          nextState === 'error'
        ) {
          wasPreparingRef.current = false
          setRuntimePrep(null)
          const errMsg =
            typeof ev.payload?.error === 'string' && ev.payload.error.trim()
              ? ev.payload.error
              : '托管运行时准备失败'
          setToast({ id: Date.now(), message: errMsg, tone: 'error' })
        }
      }
      if (ev.plugin_id !== pluginId && ev.plugin_id !== 'system') return
      if (ev.plugin_id === pluginId && ev.event_type === 'plugin.updated') {
        void queryClient.invalidateQueries({
          queryKey: ['plugin-ui-bundle', activeHostBase, pluginId],
        })
      }
      const win = iframeRef.current?.contentWindow
      if (!win) return
      win.postMessage(
        {
          __astmoraPluginEvent: ev.event_type,
          token: channelToken,
          payload: ev.payload,
        },
        '*',
      )
    })
  }, [activeHostBase, channelToken, pluginId, queryClient])

  // Auto-dismiss transient toast banner
  useEffect(() => {
    if (!toast) return
    const timer = window.setTimeout(() => setToast(null), 3200)
    return () => window.clearTimeout(timer)
  }, [toast])

  // Register live page context so Global AI Copilot drawer understands active HTML plugin state
  useEffect(() => {
    if (hidden || compact) return
    return registerPageContextOverride(`plugin-html:${pluginId}`, {
      title,
      subtitle: pluginPageCtx?.subtitle || 'HTML 沙箱插件应用',
      details: pluginPageCtx?.details,
    })
  }, [compact, hidden, pluginId, pluginPageCtx, title])

  const wrappedHtml = useMemo(() => {
    if (!bundle) return ''
    return buildSandboxedPluginHtml(bundle.html, {
      pluginId,
      pluginName: title,
      pluginVersion: version,
      channelToken,
      bridgeScopes: bundle.bridge_scopes,
      theme: themeSnap,
      context: resolvedContextRef.current,
      scriptNonce: readHostScriptNonce(),
    })
    // Initial theme & context are baked on bundle/token generation; updates push via postMessage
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
        case 'context.get':
          return resolvedContextRef.current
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
            void navigate({ to: '/', search: { agent: '', window: '' } })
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
        case 'ui.openPanel': {
          const panelId = typeof params.panelId === 'string' ? params.panelId.trim() : ''
          const cached = queryClient.getQueryData<PluginsListResponse>(['plugins'])
          const targetPanel =
            panelId ||
            cached?.plugins
              ?.find((p) => p.manifest.id === pluginId)
              ?.manifest.contributes?.workbench_panels?.[0]?.id ||
            ''
          if (!targetPanel) {
            throw new BridgeHttpError('未找到可打开的工作台面板', 404)
          }
          if (window.location.pathname !== '/') {
            await navigate({ to: '/', search: { agent: '', window: '' } })
            window.requestAnimationFrame(() => dispatchOpenPluginPanel(pluginId, targetPanel))
          } else {
            dispatchOpenPluginPanel(pluginId, targetPanel)
          }
          return { ok: true, panelId: targetPanel }
        }
        case 'ui.openExternal': {
          const rawUrl = typeof params.url === 'string' ? params.url.trim() : ''
          if (!rawUrl) {
            throw new BridgeHttpError('ui.openExternal requires url', 400)
          }
          let parsed: URL
          try {
            parsed = new URL(rawUrl)
          } catch {
            throw new BridgeHttpError('无效的外部链接地址', 400)
          }
          if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
            throw new BridgeHttpError(`仅允许打开 http/https 链接，拒绝协议: ${parsed.protocol}`, 400)
          }
          window.open(parsed.toString(), '_blank', 'noopener,noreferrer')
          return { ok: true, url: parsed.toString() }
        }
        case 'commands.execute': {
          const commandId = typeof params.commandId === 'string' ? params.commandId.trim() : ''
          if (!commandId) throw new BridgeHttpError('commands.execute requires commandId', 400)
          const args = typeof params.args === 'string' ? params.args : ''
          const cached = queryClient.getQueryData<PluginsListResponse>(['plugins'])
          await executePluginCommandById(pluginId, commandId, {
            navigate: (opts) => navigate(opts as never),
            plugins: cached?.plugins,
            args,
            onInsertPrompt: onInsertContext,
            onSendPrompt: onSendPrompt,
          })
          return { ok: true }
        }
        case 'rpc.call': {
          const rpcMethod = typeof params.method === 'string' ? params.method.trim() : ''
          if (!rpcMethod) throw new BridgeHttpError('rpc.call requires method', 400)
          const rpcParams =
            params.params && typeof params.params === 'object' && !Array.isArray(params.params)
              ? (params.params as Record<string, unknown>)
              : {}
          return callPluginRpc(pluginId, rpcMethod, rpcParams)
        }
        case 'ws.open': {
          const sockId = typeof params.sockId === 'string' ? params.sockId.trim() : ''
          const rawPath = typeof params.path === 'string' ? params.path.trim() : ''
          if (!sockId || !rawPath) {
            throw new BridgeHttpError('ws.open requires sockId and path', 400)
          }
          const cleanPath = rawPath.replace(/^\/+/, '')
          if (cleanPath.includes('..')) {
            throw new BridgeHttpError('非法的插件 WebSocket 路径', 400)
          }
          if (pluginSocketsRef.current.size >= 16) {
            throw new BridgeHttpError('插件 WebSocket 并发连接数已达上限 (16)', 429)
          }
          const wsTarget = pluginWebsocketUrl(
            `/api/plugins/${encId}/app/${cleanPath}`,
            pluginId,
          )
          const activeToken = channelToken
          const sock = new WebSocket(wsTarget)
          sock.binaryType = 'arraybuffer'
          pluginSocketsRef.current.set(sockId, sock)

          const postWs = (payload: Record<string, unknown>, transfer?: Transferable[]) => {
            const win = iframeRef.current?.contentWindow
            if (!win) return
            if (transfer && transfer.length > 0) {
              win.postMessage(
                { __astmoraPluginWs: 1, token: activeToken, sockId, ...payload },
                '*',
                transfer,
              )
            } else {
              win.postMessage(
                { __astmoraPluginWs: 1, token: activeToken, sockId, ...payload },
                '*',
              )
            }
          }

          sock.onopen = () => postWs({ event: 'open' })
          sock.onmessage = (msgEv) => {
            if (msgEv.data instanceof ArrayBuffer) {
              postWs({ event: 'message', data: msgEv.data }, [msgEv.data])
            } else {
              postWs({ event: 'message', data: String(msgEv.data ?? '') })
            }
          }
          sock.onerror = () => postWs({ event: 'error', error: '插件 WebSocket 连接异常' })
          sock.onclose = (closeEv) => {
            if (pluginSocketsRef.current.get(sockId) === sock) {
              pluginSocketsRef.current.delete(sockId)
            }
            postWs({ event: 'close', code: closeEv.code, reason: closeEv.reason })
          }
          return { ok: true, sockId }
        }
        case 'ws.close': {
          const sockId = typeof params.sockId === 'string' ? params.sockId.trim() : ''
          const sock = sockId ? pluginSocketsRef.current.get(sockId) : undefined
          if (sock) {
            pluginSocketsRef.current.delete(sockId)
            try {
              sock.close()
            } catch {
              // ignore
            }
          }
          return { ok: true }
        }
        case 'chat.insertContext': {
          const text = typeof params.text === 'string' ? params.text.trim() : ''
          if (!text) throw new BridgeHttpError('chat.insertContext requires text', 400)
          if (onInsertContext) {
            onInsertContext(text)
          } else {
            dispatchPluginChatCompose('insert', text)
          }
          return { ok: true }
        }
        case 'chat.send': {
          const text = typeof params.text === 'string' ? params.text.trim() : ''
          if (!text) throw new BridgeHttpError('chat.send requires text', 400)
          if (onSendPrompt) {
            onSendPrompt(text)
          } else {
            if (window.location.pathname !== '/') {
              await navigate({ to: '/', search: { agent: '', window: '' } })
              window.setTimeout(() => dispatchPluginChatCompose('send', text), 120)
            } else {
              dispatchPluginChatCompose('send', text)
            }
          }
          return { ok: true }
        }
        case 'statusBar.set': {
          const rawId = typeof params.id === 'string' && params.id.trim() ? params.id.trim() : 'default'
          const label = typeof params.label === 'string' ? params.label.trim().slice(0, 48) : ''
          if (!label) throw new BridgeHttpError('statusBar.set requires label', 400)
          const side = params.side === 'left' ? 'left' : 'right'
          const toneRaw = typeof params.tone === 'string' ? params.tone : 'default'
          const tone: StatusBarTone =
            toneRaw === 'brand' || toneRaw === 'ok' || toneRaw === 'warn' || toneRaw === 'danger'
              ? toneRaw
              : 'default'
          const badge =
            typeof params.badge === 'string' && params.badge.trim()
              ? params.badge.trim().slice(0, 24)
              : undefined
          const itemTitle =
            typeof params.title === 'string' && params.title.trim()
              ? params.title.trim().slice(0, 160)
              : `${title} · ${label}`
          const priority =
            typeof params.priority === 'number' && Number.isFinite(params.priority)
              ? params.priority
              : 130
          const commandId = typeof params.command === 'string' ? params.command.trim() : ''
          const slotId = `plugin-dyn:${pluginId}:${rawId.slice(0, 48)}`
          dynamicStatusBarIdsRef.current.add(slotId)
          registerStatusBarItem({
            id: slotId,
            side,
            priority,
            label,
            badge,
            title: itemTitle,
            tone,
            pulse: params.pulse === true,
            onClick: commandId
              ? () => {
                  const cached = queryClient.getQueryData<PluginsListResponse>(['plugins'])
                  void executePluginCommandById(pluginId, commandId, {
                    navigate: (opts) => navigate(opts as never),
                    plugins: cached?.plugins,
                  }).catch(() => {})
                }
              : undefined,
          })
          return { ok: true, slotId }
        }
        case 'statusBar.clear': {
          const rawId = typeof params.id === 'string' && params.id.trim() ? params.id.trim() : 'default'
          const slotId = `plugin-dyn:${pluginId}:${rawId.slice(0, 48)}`
          dynamicStatusBarIdsRef.current.delete(slotId)
          unregisterStatusBarItem(slotId)
          return { ok: true }
        }
        case 'workspace.listFiles': {
          const relPath = typeof params.path === 'string' ? params.path.trim() : ''
          const qs = relPath ? `?path=${encodeURIComponent(relPath)}` : ''
          return fetchJsonChecked(apiUrl(`/api/files${qs}`))
        }
        case 'workspace.readFile': {
          const relPath = typeof params.path === 'string' ? params.path.trim() : ''
          if (!relPath) throw new BridgeHttpError('workspace.readFile requires path', 400)
          return fetchJsonChecked(apiUrl(`/api/files/preview?path=${encodeURIComponent(relPath)}`))
        }
        case 'net.fetch': {
          const url = typeof params.url === 'string' ? params.url.trim() : ''
          if (!url) throw new BridgeHttpError('net.fetch requires url', 400)
          const data = await fetchJsonChecked(pluginApiUrl(`/api/plugins/${encId}/net/fetch`), {
            method: 'POST',
            body: JSON.stringify({
              url,
              ...(typeof params.method === 'string' ? { method: params.method } : {}),
              ...(params.headers && typeof params.headers === 'object' ? { headers: params.headers } : {}),
              ...(params.body !== undefined ? { body: params.body } : {}),
              ...(typeof params.credentialId === 'string'
                ? { credential_id: params.credentialId }
                : typeof params.credential_id === 'string'
                  ? { credential_id: params.credential_id }
                  : {}),
              ...(typeof params.timeoutMs === 'number' ? { timeout_ms: params.timeoutMs } : {}),
            }),
          })
          return data.response
        }
        case 'credentials.list': {
          const qs = new URLSearchParams()
          if (typeof params.kind === 'string' && params.kind.trim()) qs.set('kind', params.kind.trim())
          if (typeof params.tag === 'string' && params.tag.trim()) qs.set('tag', params.tag.trim())
          if (typeof params.q === 'string' && params.q.trim()) qs.set('q', params.q.trim())
          const suffix = qs.toString() ? `?${qs.toString()}` : ''
          const data = await fetchJsonChecked(pluginApiUrl(`/api/plugins/${encId}/credentials${suffix}`))
          return data.credentials ?? []
        }
        case 'credentials.upsert': {
          const data = await fetchJsonChecked(pluginApiUrl(`/api/plugins/${encId}/credentials`), {
            method: 'POST',
            body: JSON.stringify(params),
          })
          return data.credential
        }
        case 'credentials.delete': {
          const credId = typeof params.id === 'string' ? params.id.trim() : ''
          if (!credId) throw new BridgeHttpError('credentials.delete requires id', 400)
          const data = await fetchJsonChecked(
            pluginApiUrl(`/api/plugins/${encId}/credentials/${encodeURIComponent(credId)}`),
            { method: 'DELETE' },
          )
          return Boolean(data.deleted)
        }
        case 'mesh.listNodes': {
          const data = await fetchJsonChecked(pluginApiUrl(`/api/plugins/${encId}/mesh/nodes`))
          return Array.isArray(data.nodes) ? data.nodes : []
        }
        case 'storage.list': {
          const prefix = typeof params.prefix === 'string' ? params.prefix.trim() : ''
          const q = prefix ? `?prefix=${encodeURIComponent(prefix)}` : ''
          const data = await fetchJsonChecked(pluginApiUrl(`/api/plugins/${encId}/data${q}`))
          return data.entries ?? []
        }
        case 'storage.get': {
          const key = typeof params.key === 'string' ? params.key.trim() : ''
          if (!key) throw new BridgeHttpError('storage.get requires key', 400)
          const res = await fetch(
            pluginApiUrl(`/api/plugins/${encId}/data/${encodeKvKeyPath(key)}`),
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
            pluginApiUrl(`/api/plugins/${encId}/data/${encodeKvKeyPath(key)}`),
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
            pluginApiUrl(`/api/plugins/${encId}/data/${encodeKvKeyPath(key)}`),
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
    [bundle?.bridge_scopes, channelToken, navigate, onInsertContext, onSendPrompt, pluginId, queryClient, title, version],
  )

  useEffect(() => {
    const onMessage = (ev: MessageEvent) => {
      if (ev.source !== iframeRef.current?.contentWindow) return
      const data = ev.data as Record<string, unknown> | null
      if (!data || typeof data !== 'object') return
      if (data.token !== channelToken) return

      // Fast-path low-latency WebSocket frame send from sandboxed plugin
      if (data.__astmoraPluginWsSend === 1) {
        const sockId = typeof data.sockId === 'string' ? data.sockId : ''
        const sock = sockId ? pluginSocketsRef.current.get(sockId) : undefined
        if (sock && sock.readyState === WebSocket.OPEN) {
          try {
            if (data.data instanceof ArrayBuffer || ArrayBuffer.isView(data.data)) {
              sock.send(data.data)
            } else if (typeof data.data === 'string') {
              sock.send(data.data)
            }
          } catch {
            // ignore closed socket race
          }
        }
        return
      }

      if (data.__astmoraPluginBridge !== 1) return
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
      {/* Mobile-only sidebar trigger when running in clean full-bleed `appChrome` mode */}
      {!compact && appChrome && leadingChrome && (
        <div className="flex h-10 shrink-0 items-center gap-2 border-b border-border bg-[var(--panel)]/90 px-2.5 md:hidden">
          {leadingChrome}
          {appIcon}
          <span className="truncate text-sm font-medium text-foreground">{title}</span>
        </div>
      )}

      {/* Compact Workbench Chrome Header (omitted in compact panels and clean `appChrome` mode) */}
      {!compact && !appChrome && (
        <div className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-border bg-[var(--panel)]/90 px-3">
          <div className="flex min-w-0 items-center gap-2">
            {leadingChrome}
            {appIcon}
            <span className="truncate text-sm font-medium text-foreground">{title}</span>
            {!appChrome && (
              <span className="hidden items-center gap-1 rounded border border-border bg-background/70 px-1.5 py-0.5 font-mono text-[10.5px] text-muted-foreground sm:inline-flex">
                <Code2 size={11} />
                <span>{bundle?.entry ?? htmlEntry ?? 'ui/index.html'}</span>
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
      )}

      {/* Managed Runtime First-Time Provisioning Banner */}
      {runtimePrep && (
        <div
          role="status"
          className="flex shrink-0 items-center justify-between gap-3 border-b border-sky-500/25 bg-sky-500/10 px-3 py-1.5 text-xs text-sky-800 dark:text-sky-200"
        >
          <div className="flex min-w-0 items-center gap-2">
            <RotateCw size={12.5} className="shrink-0 animate-spin text-sky-500" />
            <span className="truncate">{runtimePrep.message}</span>
            <span className="hidden text-[11px] text-sky-700/75 dark:text-sky-300/75 sm:inline">
              （仅首次下载，完成后自动连接）
            </span>
          </div>
          <div className="flex shrink-0 items-center gap-2">
            <div className="h-1.5 w-24 overflow-hidden rounded-full bg-sky-500/20">
              <div
                className="h-full rounded-full bg-sky-500 transition-all duration-300"
                style={{ width: `${Math.max(6, Math.min(100, runtimePrep.percent ?? 10))}%` }}
              />
            </div>
            {typeof runtimePrep.percent === 'number' ? (
              <span className="w-8 text-right font-mono text-[10.5px] tabular-nums">
                {runtimePrep.percent}%
              </span>
            ) : null}
          </div>
        </div>
      )}

      {/* Transient Toast Banner */}
      {toast && (
        <div
          key={toast.id}
          role="status"
          className={`pointer-events-none absolute right-4 ${compact ? 'top-2' : 'top-14'} z-30 rounded-lg border px-3 py-1.5 text-xs shadow-md backdrop-blur-sm ${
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
            key={`${pluginId}:${htmlEntry ?? ''}:${reloadSeq}:${bundle.sha256}`}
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
