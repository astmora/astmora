import assert from 'node:assert/strict'
import test from 'node:test'

import { subscribeSyncEvents } from './src/lib/sync-v1.ts'
import {
  resetDesktopAuthCache,
  saveConnectionProfile,
  saveHostProfile,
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

class FakeEventSource {
  static CONNECTING = 0
  static OPEN = 1
  static CLOSED = 2
  static instances = []

  constructor(url) {
    this.url = url
    this.readyState = FakeEventSource.CONNECTING
    this.onopen = null
    this.onerror = null
    this.listeners = new Map()
    this.closed = false
    FakeEventSource.instances.push(this)
  }

  addEventListener(type, fn) {
    const list = this.listeners.get(type) ?? []
    list.push(fn)
    this.listeners.set(type, list)
  }

  close() {
    this.closed = true
    this.readyState = FakeEventSource.CLOSED
  }

  emitOpen() {
    this.readyState = FakeEventSource.OPEN
    this.onopen?.({})
  }

  emitEvent(type, data) {
    const list = this.listeners.get(type) ?? []
    for (const fn of list) {
      fn({ data })
    }
  }

  emitError({ fatal = false } = {}) {
    this.readyState = fatal ? FakeEventSource.CLOSED : FakeEventSource.CONNECTING
    this.onerror?.({})
  }
}

function setupEnv({
  serverUrl = 'http://192.168.31.236:8000',
  deviceToken = 'tok_paired_123',
  fetchImpl,
} = {}) {
  resetDesktopAuthCache()
  FakeEventSource.instances = []
  globalThis.localStorage = createMemoryStorage()
  const win = {
    location: { protocol: 'http:', origin: 'http://tauri.localhost', host: 'tauri.localhost' },
    setTimeout,
    clearTimeout,
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => true,
    __TAURI_INTERNALS__: {
      invoke: () => Promise.resolve({}),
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
  globalThis.EventSource = FakeEventSource
  globalThis.fetch =
    fetchImpl ??
    (async () => ({
      ok: true,
      status: 200,
    }))

  saveHostProfile({
    id: 'home-server',
    daemonId: 'dm_home',
    name: 'home-server',
    activeUrl: serverUrl,
    endpoints: [{ url: serverUrl, kind: 'lan', label: 'LAN' }],
    deviceToken: deviceToken || undefined,
    addedAt: '2026-12-30T00:00:00.000Z',
    updatedAt: '2026-12-30T00:00:00.000Z',
  })
  saveConnectionProfile({
    mode: 'server',
    localUrl: 'http://127.0.0.1:8000',
    serverUrl,
  })
}

const tick = (ms = 20) => new Promise((resolve) => setTimeout(resolve, ms))

test('subscribeSyncEvents appends paired device_token to EventSource URL and marks connected on ready event', async () => {
  setupEnv({
    serverUrl: 'http://192.168.31.236:8000',
    deviceToken: 'tok_secret_abc',
  })
  const statuses = []
  const connectedFlags = []
  const deltas = []

  const stop = subscribeSyncEvents(
    (ev) => deltas.push(ev),
    (connected) => connectedFlags.push(connected),
    {
      disconnectGraceMs: 10,
      onChannelStatus: (st) => statuses.push(st),
    },
  )

  assert.equal(FakeEventSource.instances.length, 1)
  assert.equal(
    FakeEventSource.instances[0].url,
    'http://192.168.31.236:8000/api/sync/v1/events?device_token=tok_secret_abc',
  )

  FakeEventSource.instances[0].emitEvent('ready', '{"kind":"ready"}')
  assert.deepEqual(statuses, ['connected'])
  assert.deepEqual(connectedFlags, [true])
  assert.equal(deltas.length, 0)

  FakeEventSource.instances[0].emitEvent(
    'state.changed',
    '{"kind":"state.changed","namespace":"ui_state","cursor":7}',
  )
  assert.equal(deltas.length, 1)
  assert.equal(deltas[0].cursor, 7)

  stop()
  assert.equal(FakeEventSource.instances[0].closed, true)
})

test('subscribeSyncEvents degrades cleanly on 403/404 without sticking reconnecting indicator or looping', async () => {
  const probeUrls = []
  setupEnv({
    serverUrl: 'http://127.0.0.1:54321',
    deviceToken: '',
    fetchImpl: async (url) => {
      probeUrls.push(String(url))
      return { ok: false, status: 403 }
    },
  })

  const statuses = []
  const connectedFlags = []
  const stop = subscribeSyncEvents(
    () => {},
    (connected) => connectedFlags.push(connected),
    {
      disconnectGraceMs: 10,
      reconnectBaseMs: 20,
      onChannelStatus: (st) => statuses.push(st),
    },
  )

  assert.equal(FakeEventSource.instances.length, 1)
  FakeEventSource.instances[0].emitError({ fatal: true })
  await tick(60)

  assert.equal(probeUrls.length, 1)
  assert.equal(probeUrls[0], 'http://127.0.0.1:54321/api/sync/v1/state/ui_state')
  assert.deepEqual(statuses, ['unsupported'])
  assert.deepEqual(connectedFlags, [true])
  // Must NOT spawn retry EventSource instances after terminal 403.
  assert.equal(FakeEventSource.instances.length, 1)

  stop()
})

test('subscribeSyncEvents shows reconnecting on genuine outage, retries after browser CLOSED, and clears on recovery', async () => {
  let probeOnline = false
  setupEnv({
    serverUrl: 'http://127.0.0.1:54321',
    deviceToken: '',
    fetchImpl: async () => {
      if (!probeOnline) {
        return { ok: false, status: 503 }
      }
      return { ok: true, status: 200 }
    },
  })

  const statuses = []
  const connectedFlags = []
  const stop = subscribeSyncEvents(
    () => {},
    (connected) => connectedFlags.push(connected),
    {
      disconnectGraceMs: 15,
      reconnectBaseMs: 100,
      reconnectMaxMs: 200,
      onChannelStatus: (st) => statuses.push(st),
    },
  )

  assert.equal(FakeEventSource.instances.length, 1)
  // Simulate 503 causing browser EventSource to permanently close.
  FakeEventSource.instances[0].emitError({ fatal: true })
  await tick(45)

  assert.deepEqual(statuses, ['reconnecting'])
  assert.deepEqual(connectedFlags, [false])

  // Host comes back before next scheduled retry.
  probeOnline = true
  await tick(120)

  assert.ok(FakeEventSource.instances.length >= 2, 'should recreate EventSource after CLOSED')
  const latest = FakeEventSource.instances[FakeEventSource.instances.length - 1]
  latest.emitOpen()

  assert.deepEqual(statuses, ['reconnecting', 'connected'])
  assert.deepEqual(connectedFlags, [false, true])

  stop()
})

test('subscribeSyncEvents does not flash reconnecting when host API is still healthy (200)', async () => {
  setupEnv({
    serverUrl: 'http://127.0.0.1:54321',
    deviceToken: '',
    fetchImpl: async () => ({ ok: true, status: 200 }),
  })

  const statuses = []
  const connectedFlags = []
  const stop = subscribeSyncEvents(
    () => {},
    (connected) => connectedFlags.push(connected),
    {
      disconnectGraceMs: 10,
      reconnectBaseMs: 100,
      onChannelStatus: (st) => statuses.push(st),
    },
  )

  FakeEventSource.instances[0].emitError({ fatal: false })
  await tick(40)

  assert.deepEqual(statuses, ['connected'])
  assert.deepEqual(connectedFlags, [true])

  stop()
})
