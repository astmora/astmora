import assert from 'node:assert/strict'
import test from 'node:test'

import {
  ApiHttpError,
  DEVICE_CONTROL_WEB_ONLY_HINT,
  desktopBridgeState,
  isDeviceControlAllowedInContext,
  isTauriDesktop,
  isWebBrowserContext,
  listMeshGrants,
  listMeshNodes,
  listPairedDevices,
  resetDesktopAuthCache,
} from './src/server-base.ts'

/** 构造一个最小的假 window（node 环境没有 DOM）。 */
function fakeWindow(internals, location) {
  const win = { __TAURI_INTERNALS__: internals }
  if (location) {
    win.location = location
  }
  win.top = win
  win.setTimeout = setTimeout
  globalThis.window = win
  return win
}

/** mock globalThis.fetch，记录所有请求 URL。 */
function trackFetch(calls) {
  globalThis.fetch = ((input) => {
    calls.push(String(input))
    return Promise.resolve({
      ok: true,
      json: () => Promise.resolve({}),
    })
  })
}

/** 注入 fake localStorage（node 环境没有 DOM storage），可预置 connection profile。 */
function fakeLocalStorage(preset = {}) {
  const store = new Map(Object.entries(preset))
  globalThis.localStorage = {
    getItem: (k) => store.get(k) ?? null,
    setItem: (k, v) => store.set(k, String(v)),
    removeItem: (k) => store.delete(k),
  }
}

function resetEnv() {
  resetDesktopAuthCache()
  delete globalThis.window
  delete globalThis.fetch
  delete globalThis.localStorage
}

test('裸 Node / SSR（无 window）判定为非桌面上下文且短路零请求', async () => {
  resetEnv()
  assert.equal(isWebBrowserContext(), true)
  assert.equal(isDeviceControlAllowedInContext(), false)
  assert.equal(desktopBridgeState(), 'none')
  assert.equal(isTauriDesktop(), false)

  const calls = []
  trackFetch(calls)
  await Promise.all([
    assert.rejects(() => listPairedDevices(), (err) => {
      assert.ok(err instanceof ApiHttpError)
      assert.equal(err.status, 403)
      assert.match(err.message, /设备控制仅限宿主机器/)
      return true
    }),
    assert.rejects(() => listMeshNodes(), (err) => {
      assert.ok(err instanceof ApiHttpError)
      assert.equal(err.status, 403)
      return true
    }),
    assert.rejects(() => listMeshGrants(), (err) => {
      assert.ok(err instanceof ApiHttpError)
      assert.equal(err.status, 403)
      return true
    }),
  ])
  assert.deepEqual(calls, [])
})

test('受限 Tauri 上下文（面板浏览器子 webview）短路零请求', async () => {
  resetEnv()
  fakeWindow(
    {
      invoke: () => Promise.reject(new Error('Command list_shared_hosts not allowed by ACL')),
      metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'panel-abc' } },
    },
    { protocol: 'http:', host: '127.0.0.1:3000', origin: 'http://127.0.0.1:3000' },
  )
  assert.equal(desktopBridgeState(), 'restricted')
  assert.equal(isWebBrowserContext(), true)
  assert.equal(isDeviceControlAllowedInContext(), false)

  const calls = []
  trackFetch(calls)
  await assert.rejects(() => listMeshNodes(), (err) => {
    assert.ok(err instanceof ApiHttpError)
    assert.equal(err.status, 403)
    return true
  })
  assert.deepEqual(calls, [], '面板浏览器子 webview 必须零控制类请求')
})

test('同源 Web 浏览器（如内网/MoraLink 控制台）允许发起 Mesh 与设备列表请求', async () => {
  resetEnv()
  fakeWindow(undefined, {
    protocol: 'http:',
    host: '10.123.45.4:3000',
    origin: 'http://10.123.45.4:3000',
  })
  assert.equal(desktopBridgeState(), 'none')
  assert.equal(isWebBrowserContext(), true)
  assert.equal(isDeviceControlAllowedInContext(), true)

  fakeLocalStorage({
    'astmora.connection-profile': JSON.stringify({
      mode: 'local',
      localUrl: '',
      serverUrl: '',
    }),
  })
  const calls = []
  trackFetch(calls)

  const nodes = await listMeshNodes()
  assert.deepEqual(nodes, [])
  const grants = await listMeshGrants()
  assert.deepEqual(grants, [])
  await listPairedDevices()
  assert.equal(calls.length, 3, '同源 Web 浏览器应发起 3 个列表请求交由后端 web_access.rs 鉴权')
  assert.ok(calls.some((url) => url.includes('/api/mesh/nodes')))
  assert.ok(calls.some((url) => url.includes('/api/mesh/grants')))
  assert.ok(calls.some((url) => url.includes('/api/pair/devices')))
})

test('授权桌面主窗口：照常发起请求（桌面端能力回归不变）', async () => {
  resetEnv()
  fakeWindow({
    invoke: () => Promise.resolve({ running: false, port: 3000 }),
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
  })
  assert.equal(desktopBridgeState(), 'authorized')
  assert.equal(isTauriDesktop(), true)
  assert.equal(isWebBrowserContext(), false)
  assert.equal(isDeviceControlAllowedInContext(), true)

  fakeLocalStorage({
    'astmora.connection-profile': JSON.stringify({
      mode: 'local',
      localUrl: 'http://127.0.0.1:8000',
      serverUrl: '',
    }),
  })
  const calls = []
  trackFetch(calls)

  const nodes = await listMeshNodes()
  assert.deepEqual(nodes, [])
  const grants = await listMeshGrants()
  assert.deepEqual(grants, [])
  await listPairedDevices()
  assert.equal(calls.length, 3, '桌面主窗口仍应发出 3 个控制类请求且正常渲染')
  assert.ok(calls.some((url) => url.includes('/api/mesh/nodes')))
  assert.ok(calls.some((url) => url.includes('/api/mesh/grants')))
  assert.ok(calls.some((url) => url.includes('/api/pair/devices')))
})

test('降级文案常量面向用户且不暴露内部路由细节', () => {
  assert.match(DEVICE_CONTROL_WEB_ONLY_HINT, /设备控制仅限宿主机器/)
  assert.equal(DEVICE_CONTROL_WEB_ONLY_HINT.includes('/api/'), false)
  assert.equal(DEVICE_CONTROL_WEB_ONLY_HINT.includes('web_access'), false)
})
