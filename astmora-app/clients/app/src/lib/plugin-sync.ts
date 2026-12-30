import {
  activeDeviceToken,
  activeRuntimeBaseUrl,
  getConnectionProfile,
  hasLocalDaemonEndpoint,
  isConnectedToRemoteHost,
  isLoopbackUrl,
  localApiUrl,
  localRuntimeBaseUrl,
} from '../server-base.ts'

export type PeerSyncStatusSnapshot = {
  active: boolean
  peer_base_url?: string
  peer_host_id?: string
  last_sync_at?: string
  last_error?: string
  plugins_synced: number
  credentials_applied: number
  credentials_pushed: number
  kv_applied: number
  kv_pushed: number
  files_synced: number
}

let lastConfiguredPeerKey: string | null = null
let initialSyncKey: string | null = null
let initialSyncPromise: Promise<PeerSyncStatusSnapshot | null> | null = null

export function resetPeerPluginSyncState(): void {
  initialSyncKey = null
  initialSyncPromise = null
}

/**
 * Configures Client B's local Astmora daemon to bidirectionally synchronize plugin
 * code packs, Credential Vault entries, plugin KV, and `${DATA_DIR}` files with the
 * active remote Host A (or detaches peer sync when switching back to pure local mode).
 */
export async function syncPluginPeerWithActiveHost(options?: {
  syncNow?: boolean
  pluginIds?: string[]
  force?: boolean
}): Promise<PeerSyncStatusSnapshot | null> {
  if (!hasLocalDaemonEndpoint()) return null

  const remote = isConnectedToRemoteHost()
  const activeBase = activeRuntimeBaseUrl()
  const peerToken = remote ? activeDeviceToken(activeBase) : ''
  const profile = getConnectionProfile()
  const isMeshLoopback =
    remote && isLoopbackUrl(activeBase) && activeBase !== localRuntimeBaseUrl()
  const peerHostId = remote ? (isMeshLoopback ? profile?.meshNodeId : '') || activeBase : ''
  const peerKey = remote ? `${activeBase}::${peerToken}` : 'local'

  // In pure local mode, skip redundant detach calls once already detached.
  if (!remote && lastConfiguredPeerKey === null && !options?.force) {
    return null
  }
  if (!remote && lastConfiguredPeerKey === 'local' && !options?.force) {
    return null
  }

  const body = remote
    ? {
        peer_base_url: activeBase,
        ...(peerToken ? { peer_device_token: peerToken } : {}),
        ...(peerHostId ? { peer_host_id: peerHostId } : {}),
        sync_now: options?.syncNow !== false,
        ...(options?.pluginIds && options.pluginIds.length > 0
          ? { plugin_ids: options.pluginIds }
          : {}),
      }
    : {
        peer_base_url: null,
        sync_now: false,
      }

  const res = await fetch(localApiUrl('/api/plugins/sync/peer'), {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify(body),
  })
  if (!res.ok) {
    const payload = (await res.json().catch(() => null)) as { error?: string } | null
    throw new Error(payload?.error || `P2P 插件双向同步失败 (HTTP ${res.status})`)
  }
  lastConfiguredPeerKey = peerKey
  const payload = (await res.json().catch(() => null)) as
    | { ok?: boolean; status?: PeerSyncStatusSnapshot }
    | null
  return payload?.status ?? null
}

/**
 * Ensures the first P2P sync cycle with Host A has completed (or timed out safely)
 * before listing local plugins on Client B, so plugins installed on Host A appear
 * immediately on Client B and run locally.
 * Resolves in 0ms when running in local mode or on pure web clients.
 */
export async function ensureInitialPeerPluginSync(timeoutMs = 6000): Promise<void> {
  if (!isConnectedToRemoteHost()) return
  const activeBase = activeRuntimeBaseUrl()
  const peerToken = activeDeviceToken(activeBase)
  const key = `${activeBase}::${peerToken}`

  if (initialSyncKey !== key || !initialSyncPromise) {
    initialSyncKey = key
    initialSyncPromise = syncPluginPeerWithActiveHost({ syncNow: true }).catch(() => null)
  }

  const pending = initialSyncPromise
  await Promise.race([
    pending.then(() => undefined),
    new Promise<void>((resolve) => {
      if (typeof window !== 'undefined' && typeof window.setTimeout === 'function') {
        window.setTimeout(resolve, timeoutMs)
      } else {
        setTimeout(resolve, timeoutMs)
      }
    }),
  ])
}

export async function fetchPluginPeerSyncStatus(): Promise<PeerSyncStatusSnapshot | null> {
  if (!hasLocalDaemonEndpoint()) return null
  const res = await fetch(localApiUrl('/api/plugins/sync/status'), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!res.ok) return null
  const payload = (await res.json().catch(() => null)) as
    | { ok?: boolean; status?: PeerSyncStatusSnapshot }
    | null
  return payload?.status ?? null
}
