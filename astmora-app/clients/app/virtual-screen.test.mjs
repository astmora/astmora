import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  clampPipRect,
  closeVirtualScreenPip,
  dockVirtualScreenToWorkbench,
  getVirtualScreenState,
  isPhoneAsset,
  isScreenCapableAsset,
  mapClientPointToScreen,
  normalizeVirtualSession,
  OPEN_WORKBENCH_VIRTUAL_SCREEN_EVENT,
  openVirtualScreenPip,
  setVirtualScreenTarget,
  startVirtualScreen,
  stopVirtualScreen,
} from './src/lib/virtual-screen-store.ts'

const rightWorkbenchSource = readFileSync(
  new URL('./src/components/right-workbench.tsx', import.meta.url),
  'utf8',
)
const messagesSource = readFileSync(
  new URL('./src/screens/messages.tsx', import.meta.url),
  'utf8',
)
const shellSource = readFileSync(new URL('./src/shell.tsx', import.meta.url), 'utf8')
const pipSource = readFileSync(
  new URL('./src/components/global-virtual-screen-pip.tsx', import.meta.url),
  'utf8',
)
const paneSource = readFileSync(
  new URL('./src/components/workbench-virtual-screen-pane.tsx', import.meta.url),
  'utf8',
)

test('isScreenCapableAsset and isPhoneAsset classify desktop, phone, service, and offline assets', () => {
  const winDesktop = {
    id: 'win-1',
    kind: 'desktop',
    name: 'DESKTOP-SK8HL3A',
    alias: '',
    host_platform: 'windows',
    online: true,
    actions: [{ name: 'screen.capture' }, { name: 'input.action' }],
  }
  const androidPhone = {
    id: 'phone-1',
    kind: 'phone',
    name: 'Xiaomi 12S Pro',
    alias: '',
    host_platform: 'android',
    online: true,
    actions: [{ name: 'screen.capture' }, { name: 'virtual.open' }],
  }
  const mysqlAsset = {
    id: 'db-1',
    kind: 'mysql',
    name: 'prod-mysql',
    alias: '',
    host_platform: null,
    online: true,
    actions: [],
  }
  const offlineDesktop = { ...winDesktop, online: false }

  assert.equal(isScreenCapableAsset(winDesktop), true)
  assert.equal(isPhoneAsset(winDesktop), false)

  assert.equal(isScreenCapableAsset(androidPhone), true)
  assert.equal(isPhoneAsset(androidPhone), true)

  assert.equal(isScreenCapableAsset(mysqlAsset), false)
  assert.equal(isPhoneAsset(mysqlAsset), false)

  assert.equal(isScreenCapableAsset(offlineDesktop), false)
})

test('mapClientPointToScreen maps landscape and portrait canvas rects accurately and clamps bounds', () => {
  // Landscape 1920x1080 rendered at 960x540 starting at (100, 50)
  const landscapeRect = { left: 100, top: 50, width: 960, height: 540 }
  assert.deepEqual(mapClientPointToScreen(100, 50, landscapeRect, 1920, 1080), { x: 0, y: 0 })
  assert.deepEqual(mapClientPointToScreen(580, 320, landscapeRect, 1920, 1080), {
    x: 960,
    y: 540,
  })
  assert.deepEqual(mapClientPointToScreen(2000, 2000, landscapeRect, 1920, 1080), {
    x: 1919,
    y: 1079,
  })
  assert.deepEqual(mapClientPointToScreen(0, 0, landscapeRect, 1920, 1080), { x: 0, y: 0 })

  // Portrait 1440x3200 rendered at 360x800 starting at (40, 20)
  const portraitRect = { left: 40, top: 20, width: 360, height: 800 }
  assert.deepEqual(mapClientPointToScreen(220, 420, portraitRect, 1440, 3200), {
    x: 720,
    y: 1600,
  })

  // Invalid / zero rects safely return null
  assert.equal(mapClientPointToScreen(10, 10, { left: 0, top: 0, width: 0, height: 100 }, 1920, 1080), null)
  assert.equal(mapClientPointToScreen(10, 10, landscapeRect, 0, 1080), null)
})

test('clampPipRect keeps floating PiP strictly inside viewport bounds', () => {
  const clampedNegative = clampPipRect({ x: -120, y: -50 }, { width: 460, height: 300 }, 1280, 800)
  assert.deepEqual(clampedNegative, {
    position: { x: 12, y: 12 },
    size: { width: 460, height: 300 },
  })

  const clampedOverflow = clampPipRect({ x: 2000, y: 1500 }, { width: 460, height: 300 }, 1280, 800)
  assert.deepEqual(clampedOverflow, {
    position: { x: 808, y: 488 },
    size: { width: 460, height: 300 },
  })

  const clampedTooSmallSize = clampPipRect({ x: 50, y: 50 }, { width: 100, height: 80 }, 1280, 800)
  assert.deepEqual(clampedTooSmallSize.size, { width: 240, height: 180 })
})

test('normalizeVirtualSession parses both camelCase and snake_case Android sessions', () => {
  assert.deepEqual(
    normalizeVirtualSession({
      displayId: 4,
      pkg: 'com.tencent.mm',
      label: '微信',
      muted: true,
    }),
    { displayId: 4, pkg: 'com.tencent.mm', label: '微信', muted: true },
  )

  assert.deepEqual(
    normalizeVirtualSession({
      display_id: 7,
      packageName: 'com.eg.android.AlipayGphone',
      appName: '支付宝',
      audioMuted: false,
    }),
    { displayId: 7, pkg: 'com.eg.android.AlipayGphone', label: '支付宝', muted: false },
  )

  assert.equal(normalizeVirtualSession(null), null)
  assert.equal(normalizeVirtualSession({ displayId: -1 }), null)
})

test('virtual screen workbench tab, persistence, shell PiP, and Tauri overlay safety are wired', () => {
  assert.equal(OPEN_WORKBENCH_VIRTUAL_SCREEN_EVENT, 'astmora:open-workbench-virtual-screen')

  assert.match(rightWorkbenchSource, /'screen'/)
  assert.match(rightWorkbenchSource, /label:\s*'虚拟屏'/)
  assert.match(rightWorkbenchSource, /<WorkbenchVirtualScreenPane/)

  assert.match(messagesSource, /raw === 'screen'/)
  assert.match(messagesSource, /OPEN_WORKBENCH_VIRTUAL_SCREEN_EVENT/)

  assert.match(shellSource, /<GlobalVirtualScreenPip\s*\/>/)

  // PiP must never use role="dialog" or native-overlay markers that collapse Tauri native browser
  assert.doesNotMatch(pipSource, /role="dialog"/)
  assert.doesNotMatch(pipSource, /data-native-overlay/)

  // Docked pane must yield stream when PiP is open and wait for explicit start
  assert.match(paneSource, /if \(state\.pipOpen\)/)
  assert.match(paneSource, /active=\{visible && !state\.pipOpen && state\.streamEnabled\}/)
  assert.match(paneSource, /虚拟屏未开启/)
  assert.match(paneSource, /开启虚拟屏/)
})

test('virtual screen stream stays disabled until explicitly started and handles PiP transitions', () => {
  assert.equal(getVirtualScreenState().streamEnabled, false)

  setVirtualScreenTarget({ assetId: 'server-184' })
  assert.equal(getVirtualScreenState().assetId, 'server-184')
  assert.equal(getVirtualScreenState().streamEnabled, false)

  startVirtualScreen()
  assert.equal(getVirtualScreenState().streamEnabled, true)

  stopVirtualScreen()
  assert.equal(getVirtualScreenState().streamEnabled, false)
  assert.equal(getVirtualScreenState().pipOpen, false)

  openVirtualScreenPip({ assetId: 'win-1' })
  assert.equal(getVirtualScreenState().pipOpen, true)
  assert.equal(getVirtualScreenState().streamEnabled, true)

  dockVirtualScreenToWorkbench()
  assert.equal(getVirtualScreenState().pipOpen, false)
  assert.equal(getVirtualScreenState().streamEnabled, true)

  closeVirtualScreenPip()
  assert.equal(getVirtualScreenState().pipOpen, false)
  assert.equal(getVirtualScreenState().streamEnabled, false)

  stopVirtualScreen()
})
