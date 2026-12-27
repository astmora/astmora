import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { useEffect, useState } from 'react'

import { fetchPlugins } from '@/components/plugins/api'
import {
  collectPluginCommands,
  collectPluginStatusBarItems,
  dispatchPluginToast,
  PLUGIN_TOAST_EVENT,
} from '@/lib/plugin-contributions'
import {
  executePluginAction,
  subscribePluginRealtimeEvents,
} from '@/lib/plugin-runtime-host'
import { resetPeerPluginSyncState, syncPluginPeerWithActiveHost } from '@/lib/plugin-sync'
import { registerStatusBarItem } from '@/lib/status-bar'
import { SPACE_SWITCHED_EVENT } from '@/server-base'

type GlobalPluginToast = {
  id: number
  message: string
  tone: 'info' | 'success' | 'warning' | 'error'
}

/**
 * Global plugin host runtime mounted in `Shell`:
 * - Syncs declarative `contributes.status_bar` entries for all enabled plugins into DesktopStatusBar
 * - Subscribes to `/api/plugins/events` SSE to live-refresh plugin metadata on backend changes
 * - Renders global transient toast notifications triggered by plugin commands/RPC actions
 */
export function GlobalPluginHostController() {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const [toast, setToast] = useState<GlobalPluginToast | null>(null)

  const pluginsQuery = useQuery({
    queryKey: ['plugins'],
    queryFn: fetchPlugins,
    staleTime: 20_000,
    retry: false,
  })

  const plugins = pluginsQuery.data?.plugins ?? []

  // Sync declarative `contributes.status_bar` items to DesktopStatusBar
  useEffect(() => {
    const items = collectPluginStatusBarItems(plugins)
    const commands = collectPluginCommands(plugins)
    const unregisters = items.map((item) => {
      const targetCmd = item.command
        ? commands.find((c) => c.pluginId === item.pluginId && c.id === item.command)
        : undefined
      return registerStatusBarItem({
        id: item.slotId,
        side: item.side,
        priority: item.priority,
        label: item.label,
        title: item.title,
        badge: item.badge,
        tone: item.tone,
        onClick: targetCmd
          ? () => {
              void executePluginAction(item.pluginId, targetCmd.action, {
                navigate: (opts) => navigate(opts as never),
                plugins,
              }).catch((err: unknown) => {
                dispatchPluginToast(
                  err instanceof Error ? err.message : '执行插件命令失败',
                  'error',
                )
              })
            }
          : undefined,
      })
    })
    return () => {
      for (const unregister of unregisters) {
        unregister()
      }
    }
  }, [navigate, plugins])

  // Auto-bind local daemon bidirectional P2P plugin/data sync with the active remote Host A
  useEffect(() => {
    let cancelled = false
    const runSync = () => {
      void syncPluginPeerWithActiveHost({ syncNow: true })
        .then((status) => {
          if (cancelled || !status) return
          if (status.plugins_synced > 0) {
            void queryClient.invalidateQueries({ queryKey: ['plugins'] })
          }
          if (status.credentials_applied > 0) {
            void queryClient.invalidateQueries({ queryKey: ['credentials'] })
          }
        })
        .catch(() => {
          // Host A may be reconnecting; background coordinator retries automatically.
        })
    }
    runSync()
    const onSpaceSwitched = () => {
      resetPeerPluginSyncState()
      runSync()
    }
    window.addEventListener(SPACE_SWITCHED_EVENT, onSpaceSwitched)
    return () => {
      cancelled = true
      window.removeEventListener(SPACE_SWITCHED_EVENT, onSpaceSwitched)
    }
  }, [queryClient])

  // Subscribe to backend SSE stream to keep plugin state fresh in realtime
  useEffect(() => {
    return subscribePluginRealtimeEvents((ev) => {
      if (
        ev.event_type === 'plugin.updated' ||
        ev.event_type === 'plugin.removed' ||
        ev.event_type === 'plugin.runtime_changed'
      ) {
        void queryClient.invalidateQueries({ queryKey: ['plugins'] })
        void queryClient.invalidateQueries({ queryKey: ['workbench-apps'] })
        void queryClient.invalidateQueries({ queryKey: ['app-store'] })
      }
      if (ev.event_type === 'plugin.credentials_changed') {
        void queryClient.invalidateQueries({ queryKey: ['credentials'] })
      }
    })
  }, [queryClient])

  // Global toast listener for plugin actions
  useEffect(() => {
    const onToast = (raw: Event) => {
      const detail = (raw as CustomEvent<{ message?: string; tone?: string }>).detail
      const message = typeof detail?.message === 'string' ? detail.message.trim() : ''
      if (!message) return
      const toneRaw = detail?.tone ?? 'info'
      const tone: GlobalPluginToast['tone'] =
        toneRaw === 'success' || toneRaw === 'warning' || toneRaw === 'error' ? toneRaw : 'info'
      setToast({ id: Date.now(), message: message.slice(0, 240), tone })
    }
    window.addEventListener(PLUGIN_TOAST_EVENT, onToast)
    return () => window.removeEventListener(PLUGIN_TOAST_EVENT, onToast)
  }, [])

  useEffect(() => {
    if (!toast) return
    const timer = window.setTimeout(() => setToast(null), 3200)
    return () => window.clearTimeout(timer)
  }, [toast])

  if (!toast) return null

  return (
    <div
      key={toast.id}
      role="status"
      className={`pointer-events-none fixed right-4 bottom-9 z-50 rounded-lg border px-3 py-1.5 text-xs shadow-lg backdrop-blur-sm ${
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
  )
}
