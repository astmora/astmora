import assert from 'node:assert/strict'
import test from 'node:test'

import {
  activeRuntimeBaseUrl,
  fetchDesktopConnectionState,
  getConnectionProfile,
  healActiveMeshTunnelIfStale,
  listSavedHosts,
  LOCAL_SERVER_READY_EVENT,
  resetDesktopAuthCache,
  resolveActiveMeshTarget,
  saveConnectionProfile,
  saveHostProfile,
  SPACE_SWITCHED_EVENT,
} from './src/server-base.ts'

function createMemoryStorage() {
  const map = new Map()
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => {
      map.set(k, String(v))
    },
    removeItem: (k) => {
      map.delete(k)
    },
    clear: () => {
      map.clear()
    },
  }
}

function setupEnv({ invokeImpl } = {}) {
  resetDesktopAuthCache()
  const storage = createMemoryStorage()
  globalThis.localStorage = storage
  const events = []
  const win = {
    location: { protocol: 'http:', origin: 'http://tauri.localhost', host: 'tauri.localhost' },
    setTimeout,
    clearTimeout,
    dispatchEvent: (ev) => {
      events.push(ev?.type ?? ev)
      return true
    },
    __TAURI_INTERNALS__: {
      invoke: invokeImpl ?? (() => Promise.resolve({})),
      metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
    },
  }
  win.top = win
  globalThis.window = win
  globalThis.CustomEvent = class CustomEvent {
    constructor(type, init) {
      this.type = type
      this.detail = init?.detail
    }
  }
  return { storage, events, win }
}

function seedStaleMeshHomeServer({ staleUrl = 'http://127.0.0.1:54321' } = {}) {
  saveHostProfile({
    id: 'home-server',
    daemonId: 'home-server',
    name: 'home-server',
    activeUrl: staleUrl,
    endpoints: [],
    nodeId: 'node-home-123',
    transport: 'mesh',
    addedAt: '2026-12-14T00:00:00.000Z',
    updatedAt: '2026-12-14T00:00:00.000Z',
  })
  saveConnectionProfile({
    mode: 'server',
    localUrl: 'http://127.0.0.1:8000',
    serverUrl: staleUrl,
    meshNodeId: 'node-home-123',
  })
}

test('stale Mesh loopback port after desktop reinstall heals automatically and notifies space switch', async () => {
  const invokeCalls = []
  const { events } = setupEnv({
    invokeImpl: (cmd, args) => {
      invokeCalls.push({ cmd, args })
      if (cmd === 'get_desktop_connection_state') {
        return Promise.resolve({
          mode: 'server',
          active_base_url: 'http://127.0.0.1:54321',
          local_url: 'http://127.0.0.1:8000',
          server_url: 'http://127.0.0.1:54321',
          workspace: null,
          read_only: false,
          device_id: 'desktop-1',
          device_name: 'DESKTOP',
          mesh_node_id: 'node-home-123',
          mesh_hub_url: null,
          node_running: false,
          local_acp_agents: [],
        })
      }
      if (cmd === 'switch_desktop_connection_mode') {
        return Promise.resolve({
          mode: 'server',
          active_base_url: args.input.server_url,
          local_url: 'http://127.0.0.1:8000',
          server_url: args.input.server_url,
          workspace: null,
          read_only: false,
          device_id: 'desktop-1',
          device_name: 'DESKTOP',
          mesh_node_id: 'node-home-123',
          mesh_hub_url: null,
          node_running: true,
          local_acp_agents: [],
        })
      }
      return Promise.resolve({})
    },
  })
  seedStaleMeshHomeServer()

  globalThis.fetch = async (url) => {
    const u = String(url)
    if (u === 'http://127.0.0.1:8000/api/mesh/status') {
      return new Response(
        JSON.stringify({
          node_id: 'self-node',
          device_name: 'DESKTOP',
          hub_url: '',
          status: 'ready',
          active_tunnels: [],
        }),
        { status: 200 },
      )
    }
    if (u === 'http://127.0.0.1:8000/api/mesh/tunnels/open') {
      return new Response(
        JSON.stringify({
          node_id: 'node-home-123',
          local_url: 'http://127.0.0.1:61234',
          ws_url: 'ws://127.0.0.1:61234/ws',
        }),
        { status: 200 },
      )
    }
    throw new Error(`unexpected fetch: ${u}`)
  }

  const status = await healActiveMeshTunnelIfStale({ probeTimeoutMs: 500, notify: true })
  assert.equal(status, 'healed')
  assert.equal(activeRuntimeBaseUrl(), 'http://127.0.0.1:61234')
  assert.equal(listSavedHosts()[0].activeUrl, 'http://127.0.0.1:61234')
  assert.ok(
    invokeCalls.some(
      (c) => c.cmd === 'switch_desktop_connection_mode' && c.args.input.server_url === 'http://127.0.0.1:61234',
    ),
  )
  assert.ok(events.includes(SPACE_SWITCHED_EVENT))
})

test('when Rust already healed desktop state, frontend syncs without redundant switch_desktop_connection_mode', async () => {
  const invokeCalls = []
  const { events } = setupEnv({
    invokeImpl: (cmd) => {
      invokeCalls.push(cmd)
      if (cmd === 'get_desktop_connection_state') {
        return Promise.resolve({
          mode: 'server',
          active_base_url: 'http://127.0.0.1:61999',
          local_url: 'http://127.0.0.1:8000',
          server_url: 'http://127.0.0.1:61999',
          workspace: null,
          read_only: false,
          device_id: 'desktop-1',
          device_name: 'DESKTOP',
          mesh_node_id: 'node-home-123',
          mesh_hub_url: null,
          node_running: true,
          local_acp_agents: [],
        })
      }
      return Promise.resolve({})
    },
  })
  seedStaleMeshHomeServer()

  globalThis.fetch = async (url) => {
    const u = String(url)
    if (u === 'http://127.0.0.1:8000/api/mesh/status') {
      return new Response(
        JSON.stringify({
          node_id: 'self-node',
          device_name: 'DESKTOP',
          hub_url: '',
          status: 'ready',
          active_tunnels: [
            {
              node_id: 'node-home-123',
              local_url: 'http://127.0.0.1:61999',
              ws_url: 'ws://127.0.0.1:61999/ws',
              opened_at: '2026-12-15T00:00:00Z',
            },
          ],
        }),
        { status: 200 },
      )
    }
    if (u === 'http://127.0.0.1:8000/api/mesh/tunnels/open') {
      return new Response(
        JSON.stringify({
          node_id: 'node-home-123',
          local_url: 'http://127.0.0.1:61999',
          ws_url: 'ws://127.0.0.1:61999/ws',
        }),
        { status: 200 },
      )
    }
    throw new Error(`unexpected fetch: ${u}`)
  }

  const status = await healActiveMeshTunnelIfStale({ probeTimeoutMs: 500, notify: true })
  assert.equal(status, 'healed')
  assert.equal(activeRuntimeBaseUrl(), 'http://127.0.0.1:61999')
  assert.equal(invokeCalls.includes('switch_desktop_connection_mode'), false)
  assert.ok(events.includes(SPACE_SWITCHED_EVENT))
})

test('healthy active Mesh tunnel returns healthy without notifying or reopening', async () => {
  const { events } = setupEnv()
  seedStaleMeshHomeServer({ staleUrl: 'http://127.0.0.1:61234' })

  let openCalled = false
  globalThis.fetch = async (url) => {
    const u = String(url)
    if (u === 'http://127.0.0.1:8000/api/mesh/status') {
      return new Response(
        JSON.stringify({
          node_id: 'self-node',
          device_name: 'DESKTOP',
          hub_url: '',
          status: 'ready',
          active_tunnels: [
            {
              node_id: 'node-home-123',
              local_url: 'http://127.0.0.1:61234',
              ws_url: 'ws://127.0.0.1:61234/ws',
              opened_at: '2026-12-15T00:00:00Z',
            },
          ],
        }),
        { status: 200 },
      )
    }
    if (u === 'http://127.0.0.1:61234/health') {
      return new Response(JSON.stringify({ ok: true }), { status: 200 })
    }
    if (u === 'http://127.0.0.1:8000/api/mesh/tunnels/open') {
      openCalled = true
    }
    throw new Error(`unexpected fetch: ${u}`)
  }

  const status = await healActiveMeshTunnelIfStale({ probeTimeoutMs: 500, notify: true })
  assert.equal(status, 'healthy')
  assert.equal(openCalled, false)
  assert.equal(events.includes(SPACE_SWITCHED_EVENT), false)
})

test('returns pending while local daemon or Mesh is still booting', async () => {
  setupEnv()
  seedStaleMeshHomeServer()
  globalThis.fetch = async () => {
    throw new Error('ECONNREFUSED')
  }
  const status = await healActiveMeshTunnelIfStale({ probeTimeoutMs: 200, notify: true })
  assert.equal(status, 'pending')
})

test('aborts cleanly if user manually switches to local mode while tunnel heal is in-flight', async () => {
  const { events } = setupEnv()
  seedStaleMeshHomeServer()

  globalThis.fetch = async (url) => {
    const u = String(url)
    if (u === 'http://127.0.0.1:8000/api/mesh/status') {
      return new Response(
        JSON.stringify({
          node_id: 'self-node',
          device_name: 'DESKTOP',
          hub_url: '',
          status: 'ready',
          active_tunnels: [],
        }),
        { status: 200 },
      )
    }
    if (u === 'http://127.0.0.1:8000/api/mesh/tunnels/open') {
      // Simulate user switching back to local mode before open_tunnel resolves.
      saveConnectionProfile({
        mode: 'local',
        localUrl: 'http://127.0.0.1:8000',
        serverUrl: '',
      })
      return new Response(
        JSON.stringify({
          node_id: 'node-home-123',
          local_url: 'http://127.0.0.1:61888',
          ws_url: 'ws://127.0.0.1:61888/ws',
        }),
        { status: 200 },
      )
    }
    throw new Error(`unexpected fetch: ${u}`)
  }

  const status = await healActiveMeshTunnelIfStale({ probeTimeoutMs: 500, notify: true })
  assert.equal(status, 'not_mesh')
  assert.equal(getConnectionProfile()?.mode, 'local')
  assert.equal(events.includes(SPACE_SWITCHED_EVENT), false)
})

test('direct LAN remote host is not treated as a Mesh loopback tunnel', async () => {
  setupEnv()
  saveConnectionProfile({
    mode: 'server',
    localUrl: 'http://127.0.0.1:8000',
    serverUrl: 'http://192.168.31.110:8000',
    meshNodeId: 'node-home-123',
  })
  assert.equal(resolveActiveMeshTarget(), null)
  const status = await healActiveMeshTunnelIfStale({ probeTimeoutMs: 200, notify: true })
  assert.equal(status, 'not_mesh')
})

test('fetchDesktopConnectionState emits SPACE_SWITCHED_EVENT when authoritative profile diverges from stale localStorage and emits LOCAL_SERVER_READY_EVENT when daemon becomes ready', async () => {
  let serverReady = false
  const { events } = setupEnv({
    invokeImpl: (cmd) => {
      if (cmd === 'get_desktop_connection_state') {
        return Promise.resolve({
          mode: 'server',
          active_base_url: 'http://127.0.0.1:54321',
          local_url: 'http://127.0.0.1:8000',
          server_url: 'http://127.0.0.1:54321',
          workspace: null,
          read_only: false,
          device_id: 'desktop-1',
          device_name: 'DESKTOP',
          mesh_node_id: 'node-home-123',
          mesh_hub_url: null,
          node_running: false,
          local_server_ready: serverReady,
          local_acp_agents: [],
        })
      }
      return Promise.resolve({})
    },
  })

  // Stale/empty localStorage starts out defaulting to http://127.0.0.1:8000.
  await fetchDesktopConnectionState()
  assert.equal(activeRuntimeBaseUrl(), 'http://127.0.0.1:54321')
  assert.equal(events.filter((e) => e === SPACE_SWITCHED_EVENT).length, 1)
  assert.equal(events.includes(LOCAL_SERVER_READY_EVENT), false)

  // Calling again with identical mode/url once local_server_ready flips true emits LOCAL_SERVER_READY_EVENT without spurious SPACE_SWITCHED_EVENT.
  serverReady = true
  await fetchDesktopConnectionState()
  assert.equal(events.filter((e) => e === SPACE_SWITCHED_EVENT).length, 1)
  assert.equal(events.filter((e) => e === LOCAL_SERVER_READY_EVENT).length, 1)
})
