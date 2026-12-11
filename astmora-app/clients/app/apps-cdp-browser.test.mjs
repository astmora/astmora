import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  APPS_BROWSER_AGENT_ID,
  APPS_WEB_RENDER_MODE_KEY,
  appendBrowserAgentQuery,
  appendCdpStreamPrefsQuery,
  computeCdpStreamReconnectDelayMs,
  computeCdpViewportSize,
  formatCdpKeyCombo,
  mapCdpCanvasCoords,
  mouseButtonName,
  readAppsWebRenderMode,
  resolveCdpStreamPrefs,
  resolveCdpTabSyncAction,
  rewriteRemoteHostLocalUrl,
  shouldAcceptCdpFrameSize,
  writeAppsWebRenderMode,
} from './src/lib/apps-cdp-browser.ts'
import {
  openAppWebTabInState,
  sanitizeOpenWebAppTab,
  updateAppWebTabInState,
} from './src/lib/apps-tabs-store.ts'

const appWebviewPaneSource = readFileSync(
  new URL('./src/components/apps/app-webview-pane.tsx', import.meta.url),
  'utf8',
)
const appsScreenSource = readFileSync(new URL('./src/screens/apps.tsx', import.meta.url), 'utf8')
const appCdpStageSource = readFileSync(
  new URL('./src/components/apps/app-cdp-stage.tsx', import.meta.url),
  'utf8',
)

function createMemoryStorage(initial = {}) {
  const map = new Map(Object.entries(initial))
  return {
    getItem(key) {
      return map.has(key) ? map.get(key) : null
    },
    setItem(key, value) {
      map.set(key, String(value))
    },
  }
}

test('appendBrowserAgentQuery appends agent_id cleanly on bare and parameterized paths', () => {
  assert.equal(APPS_BROWSER_AGENT_ID, 'apps')
  assert.equal(appendBrowserAgentQuery('/api/browser/open'), '/api/browser/open?agent_id=apps')
  assert.equal(
    appendBrowserAgentQuery('/api/browser/logs?clear=true'),
    '/api/browser/logs?clear=true&agent_id=apps',
  )
  assert.equal(
    appendBrowserAgentQuery('/api/browser/stream', 'custom agent'),
    '/api/browser/stream?agent_id=custom%20agent',
  )
})

test('computeCdpViewportSize clamps bounds and rejects tiny containers', () => {
  assert.equal(computeCdpViewportSize({ width: 99, height: 600 }, 1), null)
  assert.equal(computeCdpViewportSize({ width: 800, height: 80 }, 1), null)
  assert.equal(computeCdpViewportSize({ width: Number.NaN, height: 600 }, 1), null)

  assert.deepEqual(computeCdpViewportSize({ width: 1280.4, height: 799.6 }, 1.5), {
    width: 1280,
    height: 800,
    dpr: 1.5,
  })
  assert.deepEqual(computeCdpViewportSize({ width: 150, height: 150 }, 0.5), {
    width: 320,
    height: 240,
    dpr: 1,
  })
  assert.deepEqual(computeCdpViewportSize({ width: 5000, height: 4000 }, 5), {
    width: 2560,
    height: 2400,
    dpr: 3,
  })
})

test('mapCdpCanvasCoords and mouseButtonName convert pointer coordinates accurately', () => {
  const rect = { left: 100, top: 40, width: 640, height: 400 }
  assert.deepEqual(mapCdpCanvasCoords(100, 40, rect, 1280, 800), { x: 0, y: 0 })
  assert.deepEqual(mapCdpCanvasCoords(420, 240, rect, 1280, 800), { x: 640, y: 400 })
  assert.deepEqual(mapCdpCanvasCoords(999, 999, rect, 1280, 800), { x: 1280, y: 800 })
  assert.equal(mapCdpCanvasCoords(10, 10, { left: 0, top: 0, width: 0, height: 100 }, 1280, 800), null)

  assert.equal(mouseButtonName(0), 'left')
  assert.equal(mouseButtonName(1), 'middle')
  assert.equal(mouseButtonName(2), 'right')
})

test('formatCdpKeyCombo formats navigation, modifiers, and ignores plain characters', () => {
  assert.equal(
    formatCdpKeyCombo({ key: 'Enter', ctrlKey: false, metaKey: false, altKey: false, shiftKey: false }),
    'enter',
  )
  assert.equal(
    formatCdpKeyCombo({ key: 'Backspace', ctrlKey: false, metaKey: false, altKey: false, shiftKey: false }),
    'backspace',
  )
  assert.equal(
    formatCdpKeyCombo({ key: 'ArrowUp', ctrlKey: false, metaKey: false, altKey: false, shiftKey: false }),
    'up',
  )
  assert.equal(
    formatCdpKeyCombo({ key: 'a', ctrlKey: true, metaKey: false, altKey: false, shiftKey: false }),
    'Control+a',
  )
  assert.equal(
    formatCdpKeyCombo({ key: 'c', ctrlKey: true, metaKey: false, altKey: false, shiftKey: false }),
    'Control+c',
  )
  assert.equal(
    formatCdpKeyCombo({ key: 'z', ctrlKey: true, metaKey: false, altKey: false, shiftKey: false }),
    'Control+z',
  )
  assert.equal(
    formatCdpKeyCombo({ key: 'a', ctrlKey: false, metaKey: false, altKey: false, shiftKey: false }),
    null,
  )
})

test('readAppsWebRenderMode defaults to cdp and persists iframe toggle', () => {
  const storage = createMemoryStorage()
  assert.equal(readAppsWebRenderMode(storage), 'cdp')

  writeAppsWebRenderMode('iframe', storage)
  assert.equal(storage.getItem(APPS_WEB_RENDER_MODE_KEY), 'iframe')
  assert.equal(readAppsWebRenderMode(storage), 'iframe')

  writeAppsWebRenderMode('cdp', storage)
  assert.equal(readAppsWebRenderMode(storage), 'cdp')
})

test('resolveCdpTabSyncAction chooses open_new, activate, or navigate_in_place', () => {
  assert.equal(resolveCdpTabSyncAction({ cdpTabId: undefined, forceNavigate: false }), 'open_new')
  assert.equal(resolveCdpTabSyncAction({ cdpTabId: '', forceNavigate: true }), 'open_new')
  assert.equal(resolveCdpTabSyncAction({ cdpTabId: 'target-1', forceNavigate: false }), 'activate')
  assert.equal(
    resolveCdpTabSyncAction({ cdpTabId: 'target-1', forceNavigate: true }),
    'navigate_in_place',
  )
})

test('apps-tabs-store sanitizes and patches cdpTabId across tabs', () => {
  const sanitized = sanitizeOpenWebAppTab({
    tabId: 'a1',
    cdpTabId: '  target-42  ',
    title: 'DeepSeek',
    url: 'https://chat.deepseek.com/',
    viaLan: false,
  })
  assert.equal(sanitized?.cdpTabId, 'target-42')

  const opened = openAppWebTabInState(
    { openTabs: [], activeTabId: 'launchpad', selectedGroupId: 'all' },
    { title: 'DeepSeek', url: 'https://chat.deepseek.com/', viaLan: false },
    0,
  )
  const patched = updateAppWebTabInState(opened.state, opened.tabId, {
    cdpTabId: 'target-99',
    title: 'DeepSeek Chat',
  })
  assert.equal(patched.openTabs[0]?.cdpTabId, 'target-99')
  assert.equal(patched.openTabs[0]?.title, 'DeepSeek Chat')

  const cleared = updateAppWebTabInState(patched, opened.tabId, { cdpTabId: '' })
  assert.equal(cleared.openTabs[0]?.cdpTabId, undefined)
})

test('shouldAcceptCdpFrameSize validates frame aspect ratio against stage bounds', () => {
  assert.equal(shouldAcceptCdpFrameSize({ width: 1680, height: 950 }, { width: 1680, height: 950 }), true)
  // Minor fractional-DPR rounding (<=4% difference) is accepted
  assert.equal(shouldAcceptCdpFrameSize({ width: 1919, height: 1079 }, { width: 1745, height: 981 }), true)
  // Severely mismatched pre-resize frame (e.g. square/portrait stale frame on wide stage) is rejected
  assert.equal(shouldAcceptCdpFrameSize({ width: 800, height: 1000 }, { width: 1680, height: 950 }), false)
  // Tiny stage rect fallback accepts valid positive frames; invalid bitmap dimensions are rejected
  assert.equal(shouldAcceptCdpFrameSize({ width: 1280, height: 800 }, { width: 50, height: 50 }), true)
  assert.equal(shouldAcceptCdpFrameSize({ width: 0, height: 800 }, { width: 1280, height: 800 }), false)
  assert.equal(shouldAcceptCdpFrameSize({ width: Number.NaN, height: 800 }, { width: 1280, height: 800 }), false)
})

test('AppWebviewPane wires AppCdpStage, fullscreen toggle, and AppsScreen cleans up backing CDP tabs on close', () => {
  assert.match(appWebviewPaneSource, /<AppCdpStage\b/)
  assert.match(appWebviewPaneSource, /readAppsWebRenderMode/)
  assert.match(appWebviewPaneSource, /onUnavailable503/)
  assert.match(appWebviewPaneSource, /退出全屏/)
  assert.match(appWebviewPaneSource, /requestFullscreen/)
  assert.match(appWebviewPaneSource, /fixed inset-0/)
  assert.match(appsScreenSource, /appendBrowserAgentQuery\(`\/api\/browser\/tabs\/\$\{encodeURIComponent\(closing\.cdpTabId\)\}`\)/)
  assert.match(appsScreenSource, /method:\s*'DELETE'/)
  assert.match(appCdpStageSource, /onCompositionEnd/)
  assert.match(appCdpStageSource, /activeCdpTabIdRef/)
  assert.match(appCdpStageSource, /shouldAcceptCdpFrameSize/)
  assert.match(appCdpStageSource, /80\)/)
})

test('remote host CDP stream prefs default to fast JPEG with capped DPR and continuous backoff', () => {
  assert.deepEqual(resolveCdpStreamPrefs(false), { maxDpr: 3 })
  assert.deepEqual(resolveCdpStreamPrefs(true), { format: 'jpeg', quality: 78, maxDpr: 1.5 })
  assert.equal(appendCdpStreamPrefsQuery('/api/browser/stream?agent_id=apps', false), '/api/browser/stream?agent_id=apps')
  assert.equal(
    appendCdpStreamPrefsQuery('/api/browser/stream?agent_id=apps', true),
    '/api/browser/stream?agent_id=apps&format=jpeg&quality=78',
  )
  assert.deepEqual(computeCdpViewportSize({ width: 1280, height: 800 }, 2, 1.5), {
    width: 1280,
    height: 800,
    dpr: 1.5,
  })
  assert.equal(computeCdpStreamReconnectDelayMs(0), 600)
  assert.equal(computeCdpStreamReconnectDelayMs(1), 1200)
  assert.equal(computeCdpStreamReconnectDelayMs(10), 8000)
})

test('rewriteRemoteHostLocalUrl proxies remote host localhost ports while avoiding mesh tunnel loops', () => {
  const apiUrlBuilder = (p) => `http://127.0.0.1:43210${p}`
  assert.equal(
    rewriteRemoteHostLocalUrl('http://127.0.0.1:5173/app?a=1#top', {
      isRemoteHost: false,
      serverBaseUrl: 'http://127.0.0.1:8000',
      apiUrlBuilder,
    }),
    'http://127.0.0.1:5173/app?a=1#top',
  )
  assert.equal(
    rewriteRemoteHostLocalUrl('http://localhost:5173/app?a=1#top', {
      isRemoteHost: true,
      serverBaseUrl: 'http://127.0.0.1:43210',
      apiUrlBuilder,
    }),
    'http://127.0.0.1:43210/api/preview/proxy/5173/app?a=1#top',
  )
  // Must NOT self-proxy URLs already pointing at the local Mesh loopback tunnel port
  assert.equal(
    rewriteRemoteHostLocalUrl('http://127.0.0.1:43210/api/preview/fs/index.html', {
      isRemoteHost: true,
      serverBaseUrl: 'http://127.0.0.1:43210',
      apiUrlBuilder,
    }),
    'http://127.0.0.1:43210/api/preview/fs/index.html',
  )
  // Public HTTPS URLs stay direct for 60fps local native rendering
  assert.equal(
    rewriteRemoteHostLocalUrl('https://github.com/astmora', {
      isRemoteHost: true,
      serverBaseUrl: 'http://127.0.0.1:43210',
      apiUrlBuilder,
    }),
    'https://github.com/astmora',
  )
})
