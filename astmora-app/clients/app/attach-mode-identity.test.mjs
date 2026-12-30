import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  activeSpaceSummary,
  saveConnectionProfile,
  saveHostProfile,
  switchDesktopConnectionMode,
} from './src/server-base.ts'

function installMemoryStorage() {
  const store = new Map()
  globalThis.localStorage = {
    getItem: (k) => (store.has(k) ? store.get(k) : null),
    setItem: (k, v) => store.set(k, String(v)),
    removeItem: (k) => store.delete(k),
    clear: () => store.clear(),
    key: (i) => Array.from(store.keys())[i] ?? null,
    get length() {
      return store.size
    },
  }
  return store
}

test('activeSpaceSummary never mislabels a direct LAN/VPN server_url with a stale meshNodeId', () => {
  installMemoryStorage()

  saveHostProfile({
    id: 'home-server-node',
    daemonId: 'home-server-node',
    name: 'home-server',
    activeUrl: 'http://127.0.0.1:60731',
    endpoints: [],
    nodeId: 'ab7ae1fb09bd7289',
    transport: 'mesh',
    addedAt: '2026-12-30T00:00:00Z',
    updatedAt: '2026-12-30T00:00:00Z',
  })

  // Corrupted legacy state: serverUrl points to workstation (10.126.126.88),
  // while stale meshNodeId still points to home-server.
  saveConnectionProfile({
    mode: 'server',
    localUrl: 'http://127.0.0.1:8000',
    serverUrl: 'http://10.126.126.88:8000',
    meshNodeId: 'ab7ae1fb09bd7289',
  })

  const summary = activeSpaceSummary()
  assert.equal(summary.isRemote, true)
  assert.equal(summary.url, 'http://10.126.126.88:8000')
  assert.equal(summary.name, '10.126.126.88:8000')

  // When actually using the Mesh loopback tunnel, it resolves to home-server.
  saveConnectionProfile({
    mode: 'server',
    localUrl: 'http://127.0.0.1:8000',
    serverUrl: 'http://127.0.0.1:60731',
    meshNodeId: 'ab7ae1fb09bd7289',
  })
  const meshSummary = activeSpaceSummary()
  assert.equal(meshSummary.name, 'home-server')
})

test('switchDesktopConnectionMode clears stale meshNodeId when switching to a direct URL', async () => {
  installMemoryStorage()

  saveConnectionProfile({
    mode: 'server',
    localUrl: 'http://127.0.0.1:8000',
    serverUrl: 'http://127.0.0.1:60731',
    meshNodeId: 'ab7ae1fb09bd7289',
    meshHubUrl: 'http://144.225.124.184:16990',
  })

  await switchDesktopConnectionMode({
    mode: 'server',
    server_url: 'http://10.126.126.88:8000',
  })

  const raw = JSON.parse(globalThis.localStorage.getItem('astmora.connection-profile'))
  assert.equal(raw.serverUrl, 'http://10.126.126.88:8000')
  assert.equal(raw.meshNodeId, undefined)
  assert.equal(raw.meshHubUrl, undefined)
})

test('binary native/service app badges and native sdk ws/openExternal hooks exist', () => {
  const storePane = readFileSync(new URL('./src/components/apps/app-store-pane.tsx', import.meta.url), 'utf8')
  assert.match(storePane, /原生应用/)
  assert.match(storePane, /服务应用/)

  const nativePane = readFileSync(
    new URL('./src/components/plugins/plugin-native-module-pane.tsx', import.meta.url),
    'utf8',
  )
  assert.match(nativePane, /pluginWebsocketUrl/)
  assert.match(nativePane, /openExternal\(url: string\)/)
})
