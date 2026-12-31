import assert from 'node:assert/strict'
import test from 'node:test'

import {
  activateSidebarEmbedInPool,
  applySidebarNavOrder,
  buildSidebarNavItems,
  dropSidebarEmbedInPool,
  entryKeyFromAppRouteSearch,
  findSidebarNavItemByKey,
  inferPluginIconSpec,
  isSafeHtmlEntryPath,
  isSafeHttpUrl,
  makeSidebarEntryKey,
  moveSidebarNavEntry,
  normalizeSidebarNavPrefs,
  parseSidebarEntryKey,
  SIDEBAR_EMBED_TAB_BASE,
  suggestPluginSlug,
  toAppRouteSearch,
  toggleHiddenBuiltinInList,
  updateSidebarEmbedInPool,
} from './src/lib/sidebar-nav.ts'
import { isAppRoutePath, resolveKeepAliveRouteKey, validateAppSearch } from './src/lib/route-search.ts'

test('isSafeHttpUrl accepts http/https and rejects unsafe protocols or whitespace', () => {
  assert.equal(isSafeHttpUrl('https://grafana.example.com/d/1'), true)
  assert.equal(isSafeHttpUrl('http://192.168.1.10:3000'), true)
  assert.equal(isSafeHttpUrl('javascript:alert(1)'), false)
  assert.equal(isSafeHttpUrl('file:///etc/passwd'), false)
  assert.equal(isSafeHttpUrl('https://example.com/a b'), false)
  assert.equal(isSafeHttpUrl(''), false)
})

test('buildSidebarNavItems merges enabled sidebar plugins and pinned apps while filtering unsafe/disabled entries', () => {
  const plugins = [
    {
      manifest: {
        id: 'grafana',
        name: 'Grafana 监控',
        category: 'operations',
        icon: 'server',
        description: '大屏监控',
      },
      status: {
        enabled: true,
        tone: 'online',
        attention_count: 2,
        nav_entry: {
          url: 'https://grafana.example.com',
          lan_url: 'http://192.168.1.10:3000',
          title: 'Grafana',
          icon: 'server',
          open_mode: 'embed',
          show_in_sidebar: true,
          app_chrome: true,
          accent_color: '#f59e0b',
        },
      },
    },
    {
      manifest: {
        id: 'disabled-nav',
        name: '已停用',
        category: 'operations',
        icon: 'globe',
        description: '',
      },
      status: {
        enabled: false,
        tone: 'idle',
        attention_count: 0,
        nav_entry: {
          url: 'https://disabled.example.com',
          open_mode: 'embed',
          show_in_sidebar: true,
          app_chrome: true,
        },
      },
    },
    {
      manifest: {
        id: 'hidden-nav',
        name: '已隐藏侧栏',
        category: 'operations',
        icon: 'globe',
        description: '',
      },
      status: {
        enabled: true,
        tone: 'online',
        attention_count: 0,
        nav_entry: {
          url: 'https://hidden.example.com',
          open_mode: 'embed',
          show_in_sidebar: false,
          app_chrome: true,
        },
      },
    },
    {
      manifest: {
        id: 'xss-nav',
        name: '恶意链接',
        category: 'operations',
        icon: 'globe',
        description: '',
      },
      status: {
        enabled: true,
        tone: 'online',
        attention_count: 0,
        nav_entry: {
          url: 'javascript:alert(1)',
          open_mode: 'embed',
          show_in_sidebar: true,
          app_chrome: true,
        },
      },
    },
  ]

  const apps = [
    {
      id: 'app_gh',
      title: 'GitHub',
      subtitle: '代码托管',
      kind: 'web',
      target: 'https://github.com',
      lan_url: '',
      open_mode: 'embed',
      icon_kind: 'auto',
      icon_value: '',
      accent_color: '#6e7681',
      pin_to_sidebar: true,
      sort_order: 2,
    },
    {
      id: 'app_unpinned',
      title: '未固定',
      subtitle: '',
      kind: 'web',
      target: 'https://example.org',
      lan_url: '',
      open_mode: 'embed',
      icon_kind: 'auto',
      icon_value: '',
      accent_color: '',
      pin_to_sidebar: false,
      sort_order: 1,
    },
  ]

  const visible = buildSidebarNavItems(plugins, apps)
  assert.equal(visible.length, 2)
  assert.equal(visible[0].entryKey, 'app:grafana')
  assert.equal(visible[0].source, 'app')
  assert.equal(visible[0].badge, 2)
  assert.equal(visible[0].lanUrl, 'http://192.168.1.10:3000')
  assert.equal(visible[1].entryKey, 'web:app_gh')
  assert.equal(visible[1].source, 'web')

  // Hidden-from-sidebar workbench app can still be opened directly by key
  const hiddenDirect = findSidebarNavItemByKey('app:hidden-nav', plugins, apps)
  assert.ok(hiddenDirect)
  assert.equal(hiddenDirect.url, 'https://hidden.example.com')

  // Unpinned web app can still be opened directly by web:<id>
  const unpinnedWeb = findSidebarNavItemByKey('web:app_unpinned', plugins, apps)
  assert.ok(unpinnedWeb)
  assert.equal(unpinnedWeb.source, 'web')
  assert.equal(unpinnedWeb.url, 'https://example.org')

  // Disabled workbench app is not returned
  assert.equal(findSidebarNavItemByKey('app:disabled-nav', plugins, apps), null)
})

test('inferPluginIconSpec and suggestPluginSlug handle lucide, images, emoji, and CJK names', () => {
  assert.deepEqual(inferPluginIconSpec('https://a.com/x.png'), {
    iconKind: 'image',
    iconValue: 'https://a.com/x.png',
  })
  assert.deepEqual(inferPluginIconSpec('code-2'), {
    iconKind: 'lucide',
    iconValue: 'code',
  })
  assert.deepEqual(inferPluginIconSpec('🚀'), {
    iconKind: 'text',
    iconValue: '🚀',
  })
  assert.deepEqual(inferPluginIconSpec(''), {
    iconKind: 'auto',
    iconValue: '',
  })

  assert.equal(suggestPluginSlug('Grafana Monitor'), 'grafana-monitor')
  assert.equal(suggestPluginSlug('禅道', 'https://zentao.internal.dev/my/'), 'nav-zentao-internal-dev')
})

test('sidebar embed LRU pool allocates Tauri-compatible a900001+ tabIds and evicts oldest beyond cap', () => {
  let state = { instances: [], nextSeq: SIDEBAR_EMBED_TAB_BASE + 1 }

  const r1 = activateSidebarEmbedInPool(
    state,
    { entryKey: 'app:p1', title: 'P1', url: 'https://p1.example.com', viaLan: false, now: 10 },
    2,
  )
  state = r1.state
  assert.match(r1.tabId, /^a\d{1,8}$/)
  assert.equal(r1.tabId, 'a900001')
  assert.deepEqual(r1.evictedTabIds, [])

  const r2 = activateSidebarEmbedInPool(
    state,
    { entryKey: 'app:p2', title: 'P2', url: 'https://p2.example.com', viaLan: false, now: 20 },
    2,
  )
  state = r2.state
  assert.equal(r2.tabId, 'a900002')

  // Re-activating p1 refreshes its LRU timestamp without allocating a new tabId
  const r1Again = activateSidebarEmbedInPool(
    state,
    { entryKey: 'app:p1', title: 'P1', url: 'https://p1.example.com', viaLan: false, now: 30 },
    2,
  )
  state = r1Again.state
  assert.equal(r1Again.tabId, 'a900001')

  // Adding p3 evicts p2 (oldest at t=20), preserving p1 (t=30)
  const r3 = activateSidebarEmbedInPool(
    state,
    { entryKey: 'web:a1', title: 'A1', url: 'https://a1.example.com', viaLan: true, now: 40 },
    2,
  )
  state = r3.state
  assert.deepEqual(r3.evictedTabIds, ['a900002'])
  assert.deepEqual(
    state.instances.map((i) => i.entryKey),
    ['app:p1', 'web:a1'],
  )

  state = updateSidebarEmbedInPool(state, 'a900001', {
    url: 'https://p1.example.com/dashboard',
    canGoBack: true,
  })
  assert.equal(state.instances[0].url, 'https://p1.example.com/dashboard')
  assert.equal(state.instances[0].canGoBack, true)

  const dropped = dropSidebarEmbedInPool(state, 'a900001')
  assert.deepEqual(dropped.removedTabIds, ['a900001'])
  assert.equal(dropped.state.instances.length, 1)
})

test('/app route key and search validation accept clean app ids and optional type=web without colliding with /apps', () => {
  assert.equal(isAppRoutePath('/app'), true)
  assert.equal(isAppRoutePath('/apps'), false)
  assert.equal(resolveKeepAliveRouteKey('/app'), '/app')
  assert.equal(resolveKeepAliveRouteKey('/apps'), '/apps')
  assert.equal(resolveKeepAliveRouteKey('/ext'), null)
  assert.deepEqual(validateAppSearch({ id: 'astmora-studio' }), {
    id: 'astmora-studio',
  })
  assert.deepEqual(validateAppSearch({ id: 'app_github', type: 'web' }), {
    id: 'app_github',
    type: 'web',
  })
  assert.deepEqual(validateAppSearch({ id: 'astmora-studio', type: 'invalid' }), {
    id: 'astmora-studio',
  })
  assert.deepEqual(validateAppSearch({ id: 'plugin:astmora-studio' }), {})
  assert.deepEqual(toAppRouteSearch('app', 'astmora-studio'), { id: 'astmora-studio' })
  assert.deepEqual(toAppRouteSearch('web', 'app_github'), { id: 'app_github', type: 'web' })
  assert.equal(entryKeyFromAppRouteSearch({ id: 'astmora-studio' }), 'app:astmora-studio')
  assert.equal(entryKeyFromAppRouteSearch({ id: 'app_github', type: 'web' }), 'web:app_github')
  assert.deepEqual(parseSidebarEntryKey(makeSidebarEntryKey('app', 'demo')), {
    source: 'app',
    sourceId: 'demo',
  })
  assert.deepEqual(parseSidebarEntryKey(makeSidebarEntryKey('web', 'app_gh')), {
    source: 'web',
    sourceId: 'app_gh',
  })
  assert.equal(parseSidebarEntryKey('plugin:demo'), null)
})

test('sidebar ordering and hidden built-in preferences normalize, reorder, and toggle safely', () => {
  const items = [
    { entryKey: 'app:a', title: 'A' },
    { entryKey: 'app:b', title: 'B' },
    { entryKey: 'web:c', title: 'C' },
  ]
  const ordered = applySidebarNavOrder(items, ['web:c', 'app:a'])
  assert.deepEqual(
    ordered.map((i) => i.entryKey),
    ['web:c', 'app:a', 'app:b'],
  )

  const movedUp = moveSidebarNavEntry(items, ['web:c', 'app:a'], 'app:b', -1)
  assert.deepEqual(movedUp, ['web:c', 'app:b', 'app:a'])

  const movedBounds = moveSidebarNavEntry(items, movedUp, 'web:c', -1)
  assert.deepEqual(movedBounds, ['web:c', 'app:b', 'app:a'])

  const normalized = normalizeSidebarNavPrefs({
    order: ['app:b', 'app:b', ''],
    hiddenBuiltins: ['files', 'home', 'settings', 'files', 'library'],
  })
  assert.deepEqual(normalized, {
    order: ['app:b'],
    hiddenBuiltins: ['files', 'library'],
  })

  assert.deepEqual(toggleHiddenBuiltinInList(['files'], 'library'), ['files', 'library'])
  assert.deepEqual(toggleHiddenBuiltinInList(['files', 'library'], 'files'), ['library'])
})

test('isSafeHtmlEntryPath and buildSidebarNavItems support bundled HTML UI plugins safely', () => {
  assert.equal(isSafeHtmlEntryPath('ui/index.html'), true)
  assert.equal(isSafeHtmlEntryPath('sub/view.htm'), true)
  assert.equal(isSafeHtmlEntryPath('../PLUGIN.yaml'), false)
  assert.equal(isSafeHtmlEntryPath('/etc/passwd.html'), false)
  assert.equal(isSafeHtmlEntryPath('ui/script.js'), false)

  const visible = buildSidebarNavItems([
    {
      manifest: {
        id: 'project-board',
        name: '项目看板',
        category: 'engineering',
        icon: 'folder-kanban',
        description: '轻量看板',
        has_bundled_ui: true,
      },
      status: {
        enabled: true,
        tone: 'online',
        attention_count: 0,
        nav_entry: {
          url: '',
          html_entry: 'ui/index.html',
          bridge_scopes: ['storage', 'queues:read'],
          title: '项目看板',
          icon: 'folder-kanban',
          open_mode: 'external',
          show_in_sidebar: true,
          app_chrome: true,
          accent_color: '#20744a',
        },
      },
    },
    {
      manifest: {
        id: 'bad-html',
        name: '越界路径',
        category: 'engineering',
        icon: 'puzzle',
        description: '',
      },
      status: {
        enabled: true,
        tone: 'online',
        attention_count: 0,
        nav_entry: {
          url: '',
          html_entry: '../evil.html',
          open_mode: 'embed',
          show_in_sidebar: true,
          app_chrome: true,
        },
      },
    },
  ])

  assert.equal(visible.length, 1)
  assert.equal(visible[0].entryKey, 'app:project-board')
  assert.equal(visible[0].uiKind, 'html')
  assert.equal(visible[0].openMode, 'embed')
  assert.deepEqual(visible[0].bridgeScopes, ['storage', 'queues:read'])
})
