import assert from 'node:assert/strict'
import test from 'node:test'

import {
  PluginUiBundleCache,
  fetchPluginUiBundleWithCache,
  makePluginUiCacheKey,
} from './src/lib/plugin-ui-cache.ts'

function makeMemoryBackend() {
  const map = new Map()
  return {
    map,
    async get(key) {
      return map.get(key) ?? null
    },
    async put(rec) {
      map.set(rec.key, rec)
    },
    async delete(key) {
      map.delete(key)
    },
    async listAll() {
      return Array.from(map.values())
    },
    async clear() {
      map.clear()
    },
  }
}

test('fetchPluginUiBundleWithCache caches by sha256 and reuses bundle on 304 Not Modified', async () => {
  const backend = makeMemoryBackend()
  const cache = new PluginUiBundleCache({ backend })

  let calls = 0
  let lastIfNoneMatch = null
  const mockFetch = async (_url, init) => {
    calls += 1
    lastIfNoneMatch = init?.headers?.['if-none-match'] ?? null
    if (calls === 1) {
      return new Response(
        JSON.stringify({
          ok: true,
          plugin_id: 'hello-workbench',
          entry: 'ui/index.html',
          html: '<h1>v1</h1>',
          sha256: 'aaa111',
          bridge_scopes: ['storage'],
        }),
        { status: 200, headers: { 'content-type': 'application/json', etag: '"aaa111"' } },
      )
    }
    if (lastIfNoneMatch === '"aaa111"') {
      return new Response(null, { status: 304, headers: { etag: '"aaa111"' } })
    }
    return new Response(null, { status: 500 })
  }

  const first = await fetchPluginUiBundleWithCache({
    url: 'http://host-a:8000/api/plugins/hello-workbench/ui',
    hostBase: 'http://host-a:8000',
    pluginId: 'hello-workbench',
    cache,
    fetchImpl: mockFetch,
  })
  assert.equal(first.html, '<h1>v1</h1>')
  assert.equal(first.sha256, 'aaa111')
  assert.equal(first.from_cache, false)
  assert.equal(lastIfNoneMatch, null)

  // Second open (even after cold L1 restart using only backend) sends If-None-Match and reuses on 304
  const coldCache = new PluginUiBundleCache({ backend })
  const second = await fetchPluginUiBundleWithCache({
    url: 'http://host-a:8000/api/plugins/hello-workbench/ui',
    hostBase: 'http://host-a:8000',
    pluginId: 'hello-workbench',
    cache: coldCache,
    fetchImpl: mockFetch,
  })
  assert.equal(lastIfNoneMatch, '"aaa111"')
  assert.equal(second.html, '<h1>v1</h1>')
  assert.equal(second.sha256, 'aaa111')
  assert.equal(second.from_cache, true)
})

test('fetchPluginUiBundleWithCache updates cache when host ships a new sha256 and isolates per host', async () => {
  const backend = makeMemoryBackend()
  const cache = new PluginUiBundleCache({ backend })

  let phase = 'a-v1'
  const seenHeaders = []
  const mockFetch = async (_url, init) => {
    seenHeaders.push(init?.headers?.['if-none-match'] ?? null)
    const fixtures = {
      'a-v1': { html: '<h1>Host A v1</h1>', sha256: 'sha-a-1' },
      'a-v2': { html: '<h1>Host A v2</h1>', sha256: 'sha-a-2' },
      'b-v1': { html: '<h1>Host B v1</h1>', sha256: 'sha-b-1' },
    }
    const item = fixtures[phase]
    return new Response(
      JSON.stringify({
        ok: true,
        plugin_id: 'demo',
        entry: 'ui/index.html',
        html: item.html,
        sha256: item.sha256,
        bridge_scopes: ['storage'],
      }),
      { status: 200, headers: { 'content-type': 'application/json' } },
    )
  }

  const r1 = await fetchPluginUiBundleWithCache({
    url: 'http://host-a:8000/api/plugins/demo/ui',
    hostBase: 'http://host-a:8000',
    pluginId: 'demo',
    cache,
    fetchImpl: mockFetch,
  })
  assert.equal(r1.html, '<h1>Host A v1</h1>')

  // Host B must NOT send Host A's ETag
  phase = 'b-v1'
  const rB = await fetchPluginUiBundleWithCache({
    url: 'http://host-b:8000/api/plugins/demo/ui',
    hostBase: 'http://host-b:8000',
    pluginId: 'demo',
    cache,
    fetchImpl: mockFetch,
  })
  assert.equal(seenHeaders[1], null)
  assert.equal(rB.html, '<h1>Host B v1</h1>')

  // Host A upgraded -> sends old Host A ETag, gets 200 with v2, updates cache
  phase = 'a-v2'
  const r2 = await fetchPluginUiBundleWithCache({
    url: 'http://host-a:8000/api/plugins/demo/ui',
    hostBase: 'http://host-a:8000',
    pluginId: 'demo',
    cache,
    fetchImpl: mockFetch,
  })
  assert.equal(seenHeaders[2], '"sha-a-1"')
  assert.equal(r2.html, '<h1>Host A v2</h1>')
  assert.equal(r2.from_cache, false)

  const cachedA = await cache.get('http://host-a:8000', 'demo')
  assert.equal(cachedA?.sha256, 'sha-a-2')
  const cachedB = await cache.get('http://host-b:8000', 'demo')
  assert.equal(cachedB?.sha256, 'sha-b-1')
})

test('PluginUiBundleCache enforces LRU maxEntries bound', async () => {
  const backend = makeMemoryBackend()
  const cache = new PluginUiBundleCache({ backend, maxEntries: 2 })

  await cache.put('http://h', 'p1', '', {
    plugin_id: 'p1',
    entry: 'ui/index.html',
    html: '1',
    sha256: 's1',
    bridge_scopes: [],
  })
  // Ensure distinct timestamps for deterministic LRU ordering
  backend.map.get(makePluginUiCacheKey('http://h', 'p1', '')).last_used_at = 100

  await cache.put('http://h', 'p2', '', {
    plugin_id: 'p2',
    entry: 'ui/index.html',
    html: '2',
    sha256: 's2',
    bridge_scopes: [],
  })
  backend.map.get(makePluginUiCacheKey('http://h', 'p2', '')).last_used_at = 200

  await cache.put('http://h', 'p3', '', {
    plugin_id: 'p3',
    entry: 'ui/index.html',
    html: '3',
    sha256: 's3',
    bridge_scopes: [],
  })

  assert.equal(await cache.get('http://h', 'p1', ''), null)
  assert.equal((await cache.get('http://h', 'p2', ''))?.sha256, 's2')
  assert.equal((await cache.get('http://h', 'p3', ''))?.sha256, 's3')
})
