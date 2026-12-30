import { openExternalUrl } from '@/components/apps/api'
import { callPluginRpc, type PluginActionSpec, type PluginRecord } from '@/components/plugins/api'
import {
  collectPluginCommands,
  dispatchOpenPluginPanel,
  dispatchPluginChatCompose,
  dispatchPluginToast,
  interpolatePromptTemplate,
} from '@/lib/plugin-contributions'
import { makeSidebarEntryKey } from '@/lib/sidebar-nav'
import {
  activeDeviceToken,
  activePluginRuntimeBaseUrl,
  apiUrl,
  pluginApiUrl,
  SPACE_SWITCHED_EVENT,
} from '@/server-base'

export type PluginRealtimeEventMessage = {
  event_type: string
  plugin_id: string
  payload: Record<string, unknown>
  timestamp: string
}

type RealtimeListener = (event: PluginRealtimeEventMessage) => void

const sseListeners = new Set<RealtimeListener>()
let activeEventSource: EventSource | null = null
let reconnectTimer: number | null = null
let spaceListenerAttached = false

function teardownSse() {
  if (reconnectTimer !== null) {
    window.clearTimeout(reconnectTimer)
    reconnectTimer = null
  }
  if (activeEventSource) {
    activeEventSource.close()
    activeEventSource = null
  }
}

function connectSseIfNeeded() {
  if (typeof window === 'undefined' || typeof EventSource === 'undefined') return
  if (sseListeners.size === 0 || activeEventSource) return
  if (!spaceListenerAttached) {
    spaceListenerAttached = true
    window.addEventListener(SPACE_SWITCHED_EVENT, () => {
      teardownSse()
      if (sseListeners.size > 0) {
        connectSseIfNeeded()
      }
    })
  }
  try {
    const token = activeDeviceToken(activePluginRuntimeBaseUrl())
    const eventsPath = token
      ? `/api/plugins/events?device_token=${encodeURIComponent(token)}`
      : '/api/plugins/events'
    const es = new EventSource(pluginApiUrl(eventsPath))
    const forward = (rawEvent: MessageEvent) => {
      try {
        const parsed = JSON.parse(String(rawEvent.data)) as PluginRealtimeEventMessage
        if (!parsed || typeof parsed !== 'object') return
        for (const fn of sseListeners) {
          try {
            fn(parsed)
          } catch {
            // Isolate listener errors
          }
        }
      } catch {
        // Ignore malformed SSE chunk
      }
    }
    for (const evType of [
      'plugin.updated',
      'plugin.removed',
      'plugin.runtime_changed',
      'plugin.runtime_progress',
      'plugin.data_changed',
      'plugin.credentials_changed',
      'plugin.event',
    ]) {
      es.addEventListener(evType, forward as EventListener)
    }
    es.onmessage = forward
    es.onerror = () => {
      teardownSse()
      if (sseListeners.size > 0) {
        reconnectTimer = window.setTimeout(() => {
          reconnectTimer = null
          connectSseIfNeeded()
        }, 3500)
      }
    }
    activeEventSource = es
  } catch {
    // EventSource unavailable in current environment
  }
}

export function subscribePluginRealtimeEvents(listener: RealtimeListener): () => void {
  sseListeners.add(listener)
  connectSseIfNeeded()
  return () => {
    sseListeners.delete(listener)
    if (sseListeners.size === 0) {
      teardownSse()
    }
  }
}

export type PluginActionExecutorDeps = {
  navigate: (opts: { to: string; search?: Record<string, unknown> }) => Promise<unknown> | void
  plugins?: readonly PluginRecord[]
  args?: string
  onSendPrompt?: (text: string) => void
  onInsertPrompt?: (text: string) => void
}

/**
 * Generic action dispatcher for any plugin command / slash command / status bar / composer action.
 */
export async function executePluginAction(
  pluginId: string,
  action: PluginActionSpec,
  deps: PluginActionExecutorDeps,
): Promise<void> {
  const type = (action.type || '').trim().toLowerCase()
  const plugin = deps.plugins?.find((p) => p.manifest.id === pluginId)

  switch (type) {
    case 'open_ui': {
      const nav = plugin?.status.nav_entry
      if (nav?.open_mode === 'external' && nav.url) {
        await openExternalUrl(nav.url).catch(() => {})
        return
      }
      await deps.navigate({
        to: '/ext',
        search: { id: makeSidebarEntryKey('plugin', pluginId) },
      })
      return
    }
    case 'open_panel': {
      const panelId =
        action.target?.trim() ||
        plugin?.manifest.contributes?.workbench_panels?.[0]?.id ||
        ''
      if (!panelId) {
        dispatchPluginToast(`插件「${pluginId}」未声明工作台面板`, 'warning')
        return
      }
      if (typeof window !== 'undefined' && window.location.pathname !== '/') {
        await deps.navigate({ to: '/', search: { agent: '', window: '' } })
        window.requestAnimationFrame(() => {
          dispatchOpenPluginPanel(pluginId, panelId)
        })
      } else {
        dispatchOpenPluginPanel(pluginId, panelId)
      }
      return
    }
    case 'run_prompt': {
      const rawPrompt = action.prompt?.trim() ?? ''
      if (!rawPrompt) return
      const finalPrompt = interpolatePromptTemplate(rawPrompt, deps.args ?? '')
      const shouldSubmit = action.submit !== false
      if (shouldSubmit) {
        if (deps.onSendPrompt) {
          deps.onSendPrompt(finalPrompt)
        } else {
          if (typeof window !== 'undefined' && window.location.pathname !== '/') {
            await deps.navigate({ to: '/', search: { agent: '', window: '' } })
            window.setTimeout(() => dispatchPluginChatCompose('send', finalPrompt), 120)
          } else {
            dispatchPluginChatCompose('send', finalPrompt)
          }
        }
      } else if (deps.onInsertPrompt) {
        deps.onInsertPrompt(finalPrompt)
      } else {
        if (typeof window !== 'undefined' && window.location.pathname !== '/') {
          await deps.navigate({ to: '/', search: { agent: '', window: '' } })
          window.setTimeout(() => dispatchPluginChatCompose('insert', finalPrompt), 120)
        } else {
          dispatchPluginChatCompose('insert', finalPrompt)
        }
      }
      return
    }
    case 'emit_event': {
      const eventType = action.event_type?.trim() || 'plugin.command'
      const payload = {
        ...(action.params ?? {}),
        ...(deps.args?.trim() ? { args: deps.args.trim() } : {}),
      }
      const res = await fetch(apiUrl(`/api/plugins/external/${encodeURIComponent(pluginId)}/events`), {
        method: 'POST',
        headers: { 'content-type': 'application/json', accept: 'application/json' },
        body: JSON.stringify({ event_type: eventType, ...payload }),
      })
      if (!res.ok) {
        const err = (await res.json().catch(() => null)) as { error?: string } | null
        throw new Error(err?.error || `事件发送失败 (HTTP ${res.status})`)
      }
      dispatchPluginToast(`已向插件「${plugin?.manifest.name ?? pluginId}」发送事件`, 'success')
      return
    }
    case 'rpc': {
      const method = action.method?.trim()
      if (!method) {
        throw new Error('RPC 动作缺少 method')
      }
      const params: Record<string, unknown> = {
        ...(action.params ?? {}),
        ...(deps.args?.trim() ? { args: deps.args.trim() } : {}),
      }
      const result = await callPluginRpc(pluginId, method, params)
      if (
        result &&
        typeof result === 'object' &&
        typeof (result as { message?: unknown }).message === 'string'
      ) {
        dispatchPluginToast((result as { message: string }).message, 'success')
      } else {
        dispatchPluginToast(`已执行 ${plugin?.manifest.name ?? pluginId} · ${method}`, 'success')
      }
      return
    }
    case 'open_url': {
      const url = action.url?.trim()
      if (!url) return
      await openExternalUrl(url).catch(() => {
        if (typeof window !== 'undefined') {
          window.open(url, '_blank', 'noopener,noreferrer')
        }
      })
      return
    }
    default:
      dispatchPluginToast(`不支持的插件动作类型：${type}`, 'warning')
  }
}

export async function executePluginCommandById(
  pluginId: string,
  commandId: string,
  deps: PluginActionExecutorDeps,
): Promise<void> {
  const cmds = collectPluginCommands(deps.plugins ?? [])
  const found = cmds.find((c) => c.pluginId === pluginId && c.id === commandId)
  if (!found) {
    throw new Error(`未找到插件命令 ${pluginId}:${commandId}`)
  }
  await executePluginAction(pluginId, found.action, deps)
}
