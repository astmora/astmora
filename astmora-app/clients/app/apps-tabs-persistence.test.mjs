import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  allocateNextAppTabId,
  APPS_TABS_STORAGE_KEY,
  dropAppsWebTab,
  dropAppWebTabInState,
  getAppsTabsState,
  LAUNCHPAD_TAB_ID,
  normalizeAppsTabsState,
  openAppsWebTab,
  openAppWebTabInState,
  readStoredAppsTabs,
  resetAppsTabsStore,
  setAppsActiveTabId,
  updateAppsWebTab,
  updateAppWebTabInState,
  writeStoredAppsTabs,
} from './src/lib/apps-tabs-store.ts'
import {
  getWorkbenchNativeWorkspace,
  normalizeStoredWorkbenchWorkspace,
  readStoredWorkbenchWorkspaces,
  resetWorkbenchNativeWorkspaces,
  saveWorkbenchNativeWorkspace,
  WORKBENCH_NATIVE_TABS_STORAGE_KEY,
  writeStoredWorkbenchWorkspaces,
} from './src/lib/workbench-browser-store.ts'

function createMemoryStorage() {
  const data = new Map()
  return {
    getItem(key) {
      return data.has(key) ? data.get(key) : null
    },
    setItem(key, value) {
      data.set(key, String(value))
    },
    removeItem(key) {
      data.delete(key)
    },
  }
}

const appsScreenSource = readFileSync(new URL('./src/screens/apps.tsx', import.meta.url), 'utf8')
const appWebviewSource = readFileSync(
  new URL('./src/components/apps/app-webview-pane.tsx', import.meta.url),
  'utf8',
)
const workbenchBrowserSource = readFileSync(
  new URL('./src/components/workbench-browser-pane.tsx', import.meta.url),
  'utf8',
)

test('apps tabs survive route switches and sessionStorage hydration without losing active browser', () => {
  const storage = createMemoryStorage()
  let state = readStoredAppsTabs(storage)
  assert.equal(state.activeTabId, LAUNCHPAD_TAB_ID)
  assert.deepEqual(state.openTabs, [])

  const first = openAppWebTabInState(
    state,
    {
      itemId: 'item-dingtalk',
      title: '不开心需求',
      url: 'https://alidocs.dingtalk.com/i/nodes/abc',
      viaLan: false,
    },
    0,
  )
  state = first.state
  assert.equal(first.tabId, 'a1')
  assert.equal(state.activeTabId, 'a1')

  // Simulate OAuth redirect inside the native webview
  state = updateAppWebTabInState(state, 'a1', {
    url: 'https://login.dingtalk.com/oauth2/challenge.htm?client_id=123',
    canGoBack: true,
    canGoForward: false,
  })
  writeStoredAppsTabs(state, storage)
  assert.ok(storage.getItem(APPS_TABS_STORAGE_KEY))

  // Simulate AppsScreen unmounting when switching to /home and remounting on /apps
  const restored = readStoredAppsTabs(storage)
  assert.equal(restored.activeTabId, 'a1')
  assert.equal(restored.openTabs.length, 1)
  assert.equal(restored.openTabs[0].title, '不开心需求')
  assert.equal(
    restored.openTabs[0].url,
    'https://login.dingtalk.com/oauth2/challenge.htm?client_id=123',
  )
  assert.equal(restored.openTabs[0].canGoBack, true)

  // Re-opening the same app item focuses the existing tab rather than duplicating it
  const reopened = openAppWebTabInState(
    { ...restored, activeTabId: LAUNCHPAD_TAB_ID },
    {
      itemId: 'item-dingtalk',
      title: '不开心需求',
      url: 'https://alidocs.dingtalk.com/i/nodes/abc',
      viaLan: false,
    },
    0,
  )
  assert.equal(reopened.tabId, 'a1')
  assert.equal(reopened.state.openTabs.length, 1)
  assert.equal(reopened.state.activeTabId, 'a1')
})

test('allocateNextAppTabId never collides with restored tab IDs and normalizes invalid payloads', () => {
  const normalized = normalizeAppsTabsState({
    activeTabId: 'a99',
    selectedGroupId: 'grp-work',
    openTabs: [
      { tabId: 'a3', title: 'Docs', url: 'https://docs.example.com', viaLan: false },
      { tabId: 'a3', title: 'Duplicate', url: 'https://dup.example.com', viaLan: false },
      { tabId: 't1', title: 'Wrong prefix', url: 'https://bad.example.com', viaLan: false },
      { tabId: 'a4', title: 'Missing URL', url: '   ', viaLan: false },
    ],
  })
  assert.equal(normalized.openTabs.length, 1)
  assert.equal(normalized.openTabs[0].tabId, 'a3')
  assert.equal(normalized.activeTabId, LAUNCHPAD_TAB_ID)
  assert.equal(normalized.selectedGroupId, 'grp-work')

  const allocated = allocateNextAppTabId(normalized.openTabs, 0)
  assert.equal(allocated.tabId, 'a4')
  assert.equal(allocated.nextSeq, 4)

  const afterDrop = dropAppWebTabInState(
    { ...normalized, activeTabId: 'a3' },
    'a3',
  )
  assert.deepEqual(afterDrop.openTabs, [])
  assert.equal(afterDrop.activeTabId, LAUNCHPAD_TAB_ID)
})

test('apps tabs module store persists across calls and resets cleanly', () => {
  resetAppsTabsStore()
  const tabId = openAppsWebTab({
    itemId: 'req-1',
    title: '不开心需求',
    url: 'https://example.com/req',
    viaLan: false,
  })
  assert.equal(tabId, 'a1')
  assert.equal(getAppsTabsState().activeTabId, 'a1')

  updateAppsWebTab('a1', { url: 'https://login.example.com/oauth', canGoBack: true })
  assert.equal(getAppsTabsState().openTabs[0].url, 'https://login.example.com/oauth')
  assert.equal(getAppsTabsState().openTabs[0].canGoBack, true)

  setAppsActiveTabId(LAUNCHPAD_TAB_ID)
  assert.equal(getAppsTabsState().activeTabId, LAUNCHPAD_TAB_ID)
  assert.equal(getAppsTabsState().openTabs.length, 1)

  dropAppsWebTab('a1')
  assert.equal(getAppsTabsState().openTabs.length, 0)
  assert.equal(getAppsTabsState().activeTabId, LAUNCHPAD_TAB_ID)
})

test('workbench native browser store preserves per-agent tabs across unmounts and storage', () => {
  resetWorkbenchNativeWorkspaces()
  saveWorkbenchNativeWorkspace('intelligence-hub', {
    tabs: [
      { id: 't1', url: 'https://example.com', label: 'Example' },
      { id: 't2', url: 'https://github.com', label: 'GitHub' },
    ],
    activeId: 't2',
    history: { t2: { stack: ['https://github.com'], index: 0 } },
    loadByTab: {},
    zoomByTab: { t2: 1.1 },
    logsByTab: {},
  })

  const restored = getWorkbenchNativeWorkspace('intelligence-hub')
  assert.equal(restored.activeId, 't2')
  assert.equal(restored.tabs.length, 2)
  assert.equal(restored.zoomByTab.t2, 1.1)

  // Storage serialization round-trip
  const storage = createMemoryStorage()
  writeStoredWorkbenchWorkspaces(
    {
      'intelligence-hub': { tabs: restored.tabs, activeId: restored.activeId },
      empty: { tabs: [{ id: 't1', url: '', label: '标签 1' }], activeId: 't1' },
    },
    storage,
  )
  assert.ok(storage.getItem(WORKBENCH_NATIVE_TABS_STORAGE_KEY))
  const fromStorage = readStoredWorkbenchWorkspaces(storage)
  assert.equal(fromStorage['intelligence-hub']?.activeId, 't2')
  assert.equal(fromStorage['empty'], undefined)

  // Malformed storage payload safely normalizes
  const normalized = normalizeStoredWorkbenchWorkspace({
    activeId: 't99',
    tabs: [{ id: 'a1', url: 'https://bad', label: 'Wrong' }],
  })
  assert.equal(normalized.activeId, 't1')
  assert.deepEqual(normalized.tabs, [{ id: 't1', url: '', label: '标签 1' }])

  resetWorkbenchNativeWorkspaces()
})

test('AppsScreen, AppWebviewPane, and WorkbenchBrowserPane use persistent stores and deferred-bounds show retry', () => {
  // AppsScreen must use external store instead of component-local openTabs useState
  assert.match(appsScreenSource, /useAppsTabsState\(\)/)
  assert.match(appsScreenSource, /ensureAppsTabsBackgroundSync\(/)
  assert.doesNotMatch(appsScreenSource, /useState<OpenWebAppTab\[\]>\(\[\]\)/)

  // AppWebviewPane retries show if initial mount measured null bounds
  assert.match(appWebviewSource, /needsShowOnBoundsRef/)
  assert.match(appWebviewSource, /setShowRetrySeq/)

  // WorkbenchBrowserPane hydrates from module store and avoids reload on remount
  assert.match(workbenchBrowserSource, /getWorkbenchNativeWorkspace/)
  assert.match(workbenchBrowserSource, /saveWorkbenchNativeWorkspace/)
  assert.match(workbenchBrowserSource, /prevInNativeModeRef = useRef\(inNativeMode\)/)
  assert.match(workbenchBrowserSource, /needsShowOnBoundsRef/)
})
