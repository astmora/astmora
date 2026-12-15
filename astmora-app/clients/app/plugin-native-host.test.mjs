import assert from 'node:assert/strict'
import test from 'node:test'

import { collectPluginWorkbenchPanels } from './src/lib/plugin-contributions.ts'
import { syncAndFetchNativePluginModule } from './src/lib/plugin-native-host.ts'
import { PluginUiBundleCache } from './src/lib/plugin-ui-cache.ts'
import { buildSidebarNavItems, isSafeUiModulePath } from './src/lib/sidebar-nav.ts'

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

test('syncAndFetchNativePluginModule downloads via P2P, auto-installs onto local daemon, and reuses on 304', async () => {
  const backend = makeMemoryBackend()
  const cache = new PluginUiBundleCache({ backend })
  const localDiskStore = new Map()
  const requests = []

  const hostModuleV1 = {
    ok: true,
    plugin_id: 'hello-workbench',
    version: '1.1.0',
    entry: 'ui/entry.mjs',
    code: 'export function mount(el) { el.textContent = "v1"; }',
    css: '.hw-root { padding: 12px; }',
    sha256: 'sha-v1',
    bridge_scopes: ['storage', 'chat:compose'],
  }
  const hostModuleV2 = {
    ...hostModuleV1,
    version: '1.2.0',
    code: 'export function mount(el) { el.textContent = "v2"; }',
    sha256: 'sha-v2',
  }
  let currentHostModule = hostModuleV1

  const mockFetch = async (url, init = {}) => {
    const method = (init.method || 'GET').toUpperCase()
    requests.push({ method, url, headers: init.headers || {} })

    // Client B local disk GET
    if (url.startsWith('http://127.0.0.1:8000/api/plugins/local-modules/hello-workbench')) {
      const stored = localDiskStore.get('hello-workbench')
      if (!stored) return new Response(JSON.stringify({ ok: false }), { status: 404 })
      return new Response(JSON.stringify(stored), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      })
    }

    // Client B local disk POST sync (auto-install)
    if (url === 'http://127.0.0.1:8000/api/plugins/local-modules/sync' && method === 'POST') {
      const body = JSON.parse(init.body)
      localDiskStore.set(body.plugin_id, { ok: true, ...body })
      return new Response(JSON.stringify({ ok: true, ...body }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      })
    }

    // Host A P2P module endpoint with ETag / If-None-Match
    if (url.startsWith('http://host-a:8000/api/plugins/hello-workbench/module')) {
      const inm = init.headers?.['if-none-match']
      if (inm === `"${currentHostModule.sha256}"`) {
        return new Response(null, { status: 304, headers: { etag: `"${currentHostModule.sha256}"` } })
      }
      return new Response(JSON.stringify(currentHostModule), {
        status: 200,
        headers: {
          'content-type': 'application/json',
          etag: `"${currentHostModule.sha256}"`,
        },
      })
    }

    return new Response(null, { status: 500 })
  }

  // 1. Cold open on Client B: local disk misses -> Host A returns 200 -> Client B auto-installs locally
  const first = await syncAndFetchNativePluginModule({
    hostModuleUrl: 'http://host-a:8000/api/plugins/hello-workbench/module',
    hostBase: 'http://host-a:8000',
    pluginId: 'hello-workbench',
    localModuleGetUrl: 'http://127.0.0.1:8000/api/plugins/local-modules/hello-workbench',
    localModuleSyncUrl: 'http://127.0.0.1:8000/api/plugins/local-modules/sync',
    cache,
    fetchImpl: mockFetch,
  })
  assert.equal(first.source, 'host-p2p')
  assert.equal(first.sha256, 'sha-v1')
  assert.equal(first.css, '.hw-root { padding: 12px; }')
  assert.equal(localDiskStore.get('hello-workbench')?.sha256, 'sha-v1')

  // 2. Warm open: reads Client B local disk, sends If-None-Match to Host A, gets 304 -> zero-byte local-disk hit
  requests.length = 0
  const second = await syncAndFetchNativePluginModule({
    hostModuleUrl: 'http://host-a:8000/api/plugins/hello-workbench/module',
    hostBase: 'http://host-a:8000',
    pluginId: 'hello-workbench',
    localModuleGetUrl: 'http://127.0.0.1:8000/api/plugins/local-modules/hello-workbench',
    localModuleSyncUrl: 'http://127.0.0.1:8000/api/plugins/local-modules/sync',
    cache,
    fetchImpl: mockFetch,
  })
  assert.equal(second.source, 'local-disk')
  assert.equal(second.sha256, 'sha-v1')
  assert.equal(
    requests.some((r) => r.method === 'POST'),
    false,
    '304 hit must not re-sync onto local disk',
  )
  const hostReq = requests.find((r) => r.url.includes('host-a:8000'))
  assert.equal(hostReq?.headers['if-none-match'], '"sha-v1"')

  // 3. Host A upgrades plugin to v2: Client B sends old ETag -> gets 200 -> updates local disk automatically
  currentHostModule = hostModuleV2
  const third = await syncAndFetchNativePluginModule({
    hostModuleUrl: 'http://host-a:8000/api/plugins/hello-workbench/module',
    hostBase: 'http://host-a:8000',
    pluginId: 'hello-workbench',
    localModuleGetUrl: 'http://127.0.0.1:8000/api/plugins/local-modules/hello-workbench',
    localModuleSyncUrl: 'http://127.0.0.1:8000/api/plugins/local-modules/sync',
    cache,
    fetchImpl: mockFetch,
  })
  assert.equal(third.source, 'host-p2p')
  assert.equal(third.sha256, 'sha-v2')
  assert.equal(localDiskStore.get('hello-workbench')?.sha256, 'sha-v2')
})

test('isSafeUiModulePath validates .mjs/.js paths and rejects traversal', () => {
  assert.equal(isSafeUiModulePath('ui/entry.mjs'), true)
  assert.equal(isSafeUiModulePath('ui/panels/notes.js'), true)
  assert.equal(isSafeUiModulePath('entry.mjs'), true)
  assert.equal(isSafeUiModulePath('ui/index.html'), false)
  assert.equal(isSafeUiModulePath('../escape.mjs'), false)
  assert.equal(isSafeUiModulePath('/abs/path.mjs'), false)
  assert.equal(isSafeUiModulePath('ui/bad name.mjs'), false)
})

test('buildSidebarNavItems prefers ui_module (native zero-iframe) over html_entry and url', () => {
  const items = buildSidebarNavItems([
    {
      manifest: {
        id: 'hello-workbench',
        name: '灵感便签',
        category: 'engineering',
        icon: 'sparkles',
        description: 'native esm demo',
        has_native_ui: true,
        has_bundled_ui: true,
      },
      status: {
        enabled: true,
        tone: 'online',
        attention_count: 0,
        nav_entry: {
          url: '',
          ui_module: 'ui/entry.mjs',
          html_entry: 'ui/index.html',
          bridge_scopes: ['storage'],
          open_mode: 'embed',
          show_in_sidebar: true,
          app_chrome: true,
        },
      },
    },
  ])
  assert.equal(items.length, 1)
  assert.equal(items[0].uiKind, 'native')
  assert.equal(items[0].uiModule, 'ui/entry.mjs')
  assert.equal(items[0].htmlEntry, undefined)
})

test('collectPluginWorkbenchPanels accepts native ui_module panels without html_entry or url', () => {
  const panels = collectPluginWorkbenchPanels([
    {
      manifest: {
        id: 'native-only',
        name: '原生插件',
        version: '2.0.0',
        contributes: {
          workbench_panels: [
            {
              id: 'quick',
              title: '原生面板',
              ui_module: 'ui/panel.mjs',
              bridge_scopes: ['storage', 'chat:compose'],
            },
          ],
        },
      },
      status: { enabled: true },
    },
  ])
  assert.equal(panels.length, 1)
  assert.equal(panels[0].uiModule, 'ui/panel.mjs')
  assert.equal(panels[0].htmlEntry, undefined)
})
