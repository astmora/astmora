import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  resolveKeepAliveRouteKey,
  validateRouteSearchForKey,
} from './src/lib/route-search.ts'
import {
  activateWorkspaceTab,
  clearPendingWorkspaceNav,
  closeWorkspaceTab,
  createWorkspaceTab,
  ensureWorkspaceTabsInitialized,
  getWorkspaceTabsState,
  MAX_KEEP_ALIVE_SLOTS,
  pruneKeepAliveSlotsForTab,
  resetWorkspaceTabs,
  syncActiveTabLocation,
  upsertKeepAliveSlot,
} from './src/lib/workspace-tabs-store.ts'

const read = (rel) => readFileSync(new URL(rel, import.meta.url), 'utf8')

test('resolveKeepAliveRouteKey classifies all keep-alive routes and excludes redirect/unknown paths', () => {
  assert.equal(resolveKeepAliveRouteKey('/'), '/')
  assert.equal(resolveKeepAliveRouteKey(''), '/')
  assert.equal(resolveKeepAliveRouteKey('/home'), '/home')
  assert.equal(resolveKeepAliveRouteKey('/apps'), '/apps')
  assert.equal(resolveKeepAliveRouteKey('/files'), '/files')
  assert.equal(resolveKeepAliveRouteKey('/settings'), '/settings')
  assert.equal(resolveKeepAliveRouteKey('/contacts'), '/contacts')
  assert.equal(resolveKeepAliveRouteKey('/plugins'), '/plugins')
  assert.equal(resolveKeepAliveRouteKey('/triggers'), '/triggers')
  assert.equal(resolveKeepAliveRouteKey('/credentials'), '/credentials')
  assert.equal(resolveKeepAliveRouteKey('/library'), '/library')
  assert.equal(resolveKeepAliveRouteKey('/devices'), null)
  assert.equal(resolveKeepAliveRouteKey('/unknown'), null)
})

test('validateRouteSearchForKey preserves per-route sanitization and defaults', () => {
  assert.deepEqual(
    validateRouteSearchForKey('/', { agent: 'coder', window: 'w1', file: '../a/b.ts', line: '12' }),
    { agent: 'coder', window: 'w1', file: 'a/b.ts', line: 12 },
  )
  assert.deepEqual(
    validateRouteSearchForKey('/files', { path: './src/../app.ts', client: 'host-1', line: 7 }),
    { path: 'src/app.ts', client: 'host-1', line: 7 },
  )
  assert.deepEqual(validateRouteSearchForKey('/settings', { tab: 'models' }), { tab: 'models' })
  assert.deepEqual(validateRouteSearchForKey('/settings', { tab: 'invalid' }), {})
  assert.deepEqual(validateRouteSearchForKey('/apps', { launch: 'app-1', group: 'work' }), {
    launch: 'app-1',
    group: 'work',
  })
})

test('upsertKeepAliveSlot preserves existing array order and evicts only oldest inactive slots', () => {
  let slots = []
  const routes = ['/', '/home', '/apps', '/files', '/library', '/settings', '/contacts']
  routes.forEach((route, i) => {
    slots = upsertKeepAliveSlot(
      slots,
      {
        key: `tab-1::${route}`,
        tabId: 'tab-1',
        routeKey: route,
        pathname: route,
        search: {},
        lastActiveAt: i + 1,
      },
      MAX_KEEP_ALIVE_SLOTS,
    )
  })
  assert.equal(slots.length, MAX_KEEP_ALIVE_SLOTS)
  // Oldest slot ('/') was evicted, latest ('/contacts') was retained
  assert.equal(slots.some((s) => s.routeKey === '/'), false)
  assert.equal(slots.some((s) => s.routeKey === '/contacts'), true)

  // Updating an existing slot preserves its index in the array (no DOM reorder)
  const homeIdxBefore = slots.findIndex((s) => s.routeKey === '/home')
  slots = upsertKeepAliveSlot(
    slots,
    {
      key: 'tab-1::/home',
      tabId: 'tab-1',
      routeKey: '/home',
      pathname: '/home',
      search: {},
      lastActiveAt: 99,
    },
    MAX_KEEP_ALIVE_SLOTS,
  )
  assert.equal(slots.findIndex((s) => s.routeKey === '/home'), homeIdxBefore)

  // Closing a tab prunes all of its slots
  assert.deepEqual(pruneKeepAliveSlotsForTab(slots, 'tab-1'), [])
})

test('switching between desktop tabs keeps both routes mounted and closing a tab purges its slots', () => {
  resetWorkspaceTabs('/apps', {})
  const firstTab = getWorkspaceTabsState().tabs[0]
  assert.equal(firstTab.pathname, '/apps')
  assert.equal(getWorkspaceTabsState().keepAliveSlots.length, 1)

  // Create second tab (/home)
  const created = createWorkspaceTab('/home')
  clearPendingWorkspaceNav(created.navToken)
  syncActiveTabLocation('/home', {})

  let state = getWorkspaceTabsState()
  assert.equal(state.tabs.length, 2)
  assert.equal(state.activeId, created.tab.id)
  assert.equal(state.keepAliveSlots.length, 2)
  assert.equal(state.activeSlotKey, `${created.tab.id}::/home`)
  assert.ok(state.keepAliveSlots.some((s) => s.key === `${firstTab.id}::/apps`))

  // Switch back to first tab (/apps): both slots stay alive and active slot flips immediately
  const reactivated = activateWorkspaceTab(firstTab.id)
  assert.ok(reactivated)
  clearPendingWorkspaceNav(reactivated.navToken)
  syncActiveTabLocation('/apps', {})

  state = getWorkspaceTabsState()
  assert.equal(state.activeId, firstTab.id)
  assert.equal(state.activeSlotKey, `${firstTab.id}::/apps`)
  assert.equal(state.keepAliveSlots.length, 2)

  // Closing the second tab immediately removes its Keep-Alive slot
  closeWorkspaceTab(created.tab.id)
  state = getWorkspaceTabsState()
  assert.equal(state.tabs.length, 1)
  assert.equal(state.keepAliveSlots.length, 1)
  assert.equal(state.keepAliveSlots[0].tabId, firstTab.id)

  // Closing the last remaining tab lands cleanly on /home (指挥台)
  const lastClose = closeWorkspaceTab(firstTab.id)
  assert.equal(lastClose.navigateTo?.pathname, '/home')
  assert.equal(getWorkspaceTabsState().tabs[0].pathname, '/home')
  assert.equal(getWorkspaceTabsState().tabs[0].title, '指挥台')
})

test('sidebar navigation inside one tab keeps prior route alive and rapid tab switches ignore stale locations', () => {
  resetWorkspaceTabs('/apps', {})
  const tab1 = getWorkspaceTabsState().tabs[0]

  // Navigate inside tab1 via sidebar: /apps -> /library -> /apps
  syncActiveTabLocation('/library', {})
  let state = getWorkspaceTabsState()
  assert.equal(state.activeSlotKey, `${tab1.id}::/library`)
  assert.equal(state.keepAliveSlots.length, 2)
  assert.ok(state.keepAliveSlots.some((s) => s.key === `${tab1.id}::/apps`))

  syncActiveTabLocation('/apps', {})
  state = getWorkspaceTabsState()
  assert.equal(state.activeSlotKey, `${tab1.id}::/apps`)
  assert.equal(state.keepAliveSlots.length, 2)

  // Pending tab switch ignores stale router location until target lands
  const created = createWorkspaceTab('/home')
  // Stale location '/apps' arriving before navigate('/home') settles must NOT overwrite new tab
  syncActiveTabLocation('/apps', {})
  assert.equal(getWorkspaceTabsState().tabs.find((t) => t.id === created.tab.id)?.pathname, '/home')
  // Once '/home' arrives, pending nav clears cleanly
  syncActiveTabLocation('/home', {})
  assert.equal(getWorkspaceTabsState().activeSlotKey, `${created.tab.id}::/home`)
})

test('ensureWorkspaceTabsInitialized resets cleanly on space switch', () => {
  resetWorkspaceTabs('/', { agent: 'coder' })
  const ensured = ensureWorkspaceTabsInitialized('/', { agent: 'coder' })
  assert.equal(ensured.tabs.length, 1)
  assert.equal(ensured.activeSlotKey, `${ensured.activeId}::/`)

  resetWorkspaceTabs('/home', {})
  const afterReset = getWorkspaceTabsState()
  assert.equal(afterReset.tabs.length, 1)
  assert.equal(afterReset.tabs[0].pathname, '/home')
  assert.equal(afterReset.keepAliveSlots.length, 1)
})

test('all route screens read tab-scoped search and main mounts KeepAliveOutlet with React Activity', () => {
  const mainSource = read('./src/main.tsx')
  assert.match(mainSource, /<KeepAliveOutlet screens=\{KEEP_ALIVE_SCREENS\} \/>/)
  assert.match(mainSource, /resetWorkspaceTabs\(/)

  const outletSource = read('./src/components/layout/keep-alive-outlet.tsx')
  assert.match(outletSource, /import \{[^}]*\bActivity\b[^}]*\} from 'react'/s)
  assert.match(outletSource, /<Activity key=\{slot\.key\} mode=\{active \? 'visible' : 'hidden'\}/)
  assert.match(outletSource, /savedScrollRef/)

  // No screen should rely on strict TanStack Router useSearch({ from }) inside Keep-Alive
  for (const screenFile of [
    './src/screens/messages.tsx',
    './src/screens/files.tsx',
    './src/screens/settings.tsx',
    './src/screens/contacts.tsx',
    './src/screens/plugins.tsx',
    './src/screens/apps.tsx',
  ]) {
    const src = read(screenFile)
    assert.doesNotMatch(src, /useSearch\(\{/, `${screenFile} must use useTabRouteSearch instead of strict useSearch`)
    assert.match(src, /useTabRouteSearch\(/, `${screenFile} must read search via useTabRouteSearch`)
  }
})
