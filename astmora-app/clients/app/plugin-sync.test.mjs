import assert from 'node:assert/strict'
import test from 'node:test'

import {
  resetPeerPluginSyncState,
  syncPluginPeerWithActiveHost,
} from './src/lib/plugin-sync.ts'
import {
  activePluginRuntimeBaseUrl,
  apiUrl,
  isConnectedToRemoteHost,
  pluginApiUrl,
  saveConnectionProfile,
  shouldRunPluginsLocally,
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

test('Local-First Plugin Execution routes plugin APIs to local daemon while agents stay on Host A', async () => {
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
    assert.equal(shouldRunPluginsLocally(), true)
    assert.equal(isConnectedToRemoteHost(), true)
    assert.equal(activePluginRuntimeBaseUrl(), 'http://127.0.0.1:8000')
    // Plugin execution hits Client B's local daemon so "直连" uses Client B's real IP
    assert.equal(pluginApiUrl('/api/plugins/ops-studio/rpc'), 'http://127.0.0.1:8000/api/plugins/ops-studio/rpc')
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

    // Switch back to pure local mode -> detaches peer sync cleanly
    saveConnectionProfile({
      mode: 'local',
      localUrl: 'http://127.0.0.1:8000',
      serverUrl: '',
    })
    assert.equal(isConnectedToRemoteHost(), false)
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
    assert.equal(shouldRunPluginsLocally(), false)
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
