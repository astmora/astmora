import assert from 'node:assert/strict'
import test from 'node:test'

import {
  resetPeerPluginSyncState,
  syncPluginPeerWithActiveHost,
} from './src/lib/plugin-sync.ts'
import {
  activePluginRuntimeBaseUrl,
  apiUrl,
  extractPluginIdFromPath,
  isConnectedToRemoteHost,
  pluginApiUrl,
  saveConnectionProfile,
  setPluginRuntimeLocationLocalCache,
  shouldRunPluginsLocally,
  syncPluginRuntimeLocations,
} from './src/server-base.ts'

function createMemoryStorage() {
  const map = new Map()
  return {
    getItem(k) {
      return map.has(k) ? map.get(k) : null
    },
    setItem(k, v) {
      map.set(k, String(v))
    },
    removeItem(k) {
      map.delete(k)
    },
    clear() {
      map.clear()
    },
  }
}

test('Dual-Track Plugin Execution defaults to server_proxied on Host A and routes client_local plugins to local daemon', async () => {
  const prevWindow = globalThis.window
  const prevStorage = globalThis.localStorage
  const prevFetch = globalThis.fetch

  const storage = createMemoryStorage()
  const calls = []

  globalThis.localStorage = storage
  globalThis.window = {
    location: { origin: 'http://tauri.localhost', protocol: 'http:', href: 'http://tauri.localhost/' },
    __TAURI_INTERNALS__: { invoke: () => Promise.resolve(null) },
    setTimeout,
  }

  // Client B (Desktop) connected to Host A via Mesh P2P loopback tunnel
  saveConnectionProfile({
    mode: 'server',
    localUrl: 'http://127.0.0.1:8000',
    serverUrl: 'http://127.0.0.1:54321',
    meshNodeId: 'host-a-home-server',
  })
  storage.setItem(
    'astmora.saved-hosts',
    JSON.stringify([
      {
        daemonId: 'host-a',
        name: 'home-server',
        activeUrl: 'http://127.0.0.1:54321',
        deviceToken: 'tok-host-a-123',
        endpoints: [{ url: 'http://127.0.0.1:54321', kind: 'mesh', label: 'Mesh' }],
      },
    ]),
  )

  globalThis.fetch = async (url, init = {}) => {
    calls.push({ url: String(url), method: init.method || 'GET', body: init.body ? JSON.parse(String(init.body)) : null })
    return new Response(
      JSON.stringify({
        ok: true,
        status: {
          active: true,
          peer_base_url: 'http://127.0.0.1:54321',
          plugins_synced: 2,
          credentials_applied: 5,
          credentials_pushed: 0,
          kv_applied: 3,
          kv_pushed: 0,
          files_synced: 1,
        },
      }),
      { status: 200, headers: { 'content-type': 'application/json' } },
    )
  }

  try {
    resetPeerPluginSyncState()
    syncPluginRuntimeLocations([
      { manifest: { id: 'crm-app', runtime_location: 'server_proxied' }, runtime_location: 'server_proxied' },
      { manifest: { id: 'ops-studio', runtime_location: 'client_local' }, runtime_location: 'client_local' },
    ])

    assert.equal(isConnectedToRemoteHost(), true)
    assert.equal(extractPluginIdFromPath('/api/plugins/ops-studio/rpc'), 'ops-studio')
    assert.equal(extractPluginIdFromPath('/api/plugins/market'), null)

    // Default (`server_proxied`) plugins proxy transparently to Host A with zero local runtime deps
    assert.equal(shouldRunPluginsLocally('crm-app'), false)
    assert.equal(activePluginRuntimeBaseUrl('crm-app'), 'http://127.0.0.1:54321')
    assert.equal(
      pluginApiUrl('/api/plugins/crm-app/app/dashboard'),
      'http://127.0.0.1:54321/api/plugins/crm-app/app/dashboard',
    )
    // Catalog listing always reads from active Host A in Attach mode
    assert.equal(pluginApiUrl('/api/plugins'), 'http://127.0.0.1:54321/api/plugins')

    // Explicitly marked `client_local` plugins hit Client B's local daemon so "直连" uses Client B's real IP
    assert.equal(shouldRunPluginsLocally('ops-studio'), true)
    assert.equal(activePluginRuntimeBaseUrl('ops-studio'), 'http://127.0.0.1:8000')
    assert.equal(
      pluginApiUrl('/api/plugins/ops-studio/rpc'),
      'http://127.0.0.1:8000/api/plugins/ops-studio/rpc',
    )

    // Live override flips plugin back to server_proxied immediately
    setPluginRuntimeLocationLocalCache('ops-studio', 'server_proxied')
    assert.equal(
      pluginApiUrl('/api/plugins/ops-studio/rpc'),
      'http://127.0.0.1:54321/api/plugins/ops-studio/rpc',
    )

    // Agent/Chat/Workspace traffic still targets Host A
    assert.equal(apiUrl('/api/agent'), 'http://127.0.0.1:54321/api/agent')

    const status = await syncPluginPeerWithActiveHost({ syncNow: true })
    assert.equal(status?.active, true)
    assert.equal(status?.plugins_synced, 2)
    assert.equal(calls.length, 1)
    assert.equal(calls[0].url, 'http://127.0.0.1:8000/api/plugins/sync/peer')
    assert.equal(calls[0].body.peer_base_url, 'http://127.0.0.1:54321')
    assert.equal(calls[0].body.peer_device_token, 'tok-host-a-123')
    assert.equal(calls[0].body.peer_host_id, 'host-a-home-server')
    assert.equal(calls[0].body.sync_now, true)

    // Switch back to pure local mode -> all plugins run locally & detach peer sync cleanly
    saveConnectionProfile({
      mode: 'local',
      localUrl: 'http://127.0.0.1:8000',
      serverUrl: '',
    })
    assert.equal(isConnectedToRemoteHost(), false)
    assert.equal(shouldRunPluginsLocally('crm-app'), true)
    await syncPluginPeerWithActiveHost({ syncNow: true })
    assert.equal(calls.length, 2)
    assert.equal(calls[1].body.peer_base_url, null)
    assert.equal(calls[1].body.sync_now, false)

    // Pure remote Web browser (no local daemon) -> seamlessly falls back to Host A
    globalThis.window = {
      location: { origin: 'https://host-a.example.com', protocol: 'https:', href: 'https://host-a.example.com/' },
      setTimeout,
    }
    saveConnectionProfile({
      mode: 'server',
      localUrl: '',
      serverUrl: 'https://host-a.example.com',
    })
    assert.equal(shouldRunPluginsLocally('ops-studio'), false)
    assert.equal(isConnectedToRemoteHost(), false)
    assert.equal(
      pluginApiUrl('/api/plugins/ops-studio/rpc'),
      'https://host-a.example.com/api/plugins/ops-studio/rpc',
    )
    const noopStatus = await syncPluginPeerWithActiveHost({ syncNow: true })
    assert.equal(noopStatus, null)
  } finally {
    globalThis.window = prevWindow
    globalThis.localStorage = prevStorage
    globalThis.fetch = prevFetch
  }
})
