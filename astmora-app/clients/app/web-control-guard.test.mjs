import assert from 'node:assert/strict'
import test from 'node:test'

import {
  ApiHttpError,
  DEVICE_CONTROL_WEB_ONLY_HINT,
  desktopBridgeState,
  isWebBrowserContext,
  isTauriDesktop,
  listMeshGrants,
  listMeshNodes,
  listPairedDevices,
  resetDesktopAuthCache,
} from './src/server-base.ts'

/**
 * 工单 #27：纯浏览器上下文不得发起注定 403 的控制类请求。
 * 服务端 web_access.rs 的 is_forbidden_web_control_route 在 Web 访问模式下对
 * /api/pair/devices 与 /api/mesh/*（除 /api/mesh/status）一律 403（有意安全设计），
 * 前端必须按上下文裁剪能力：浏览器上下文零请求 + 中文降级语义。
 */

/** 构造一个最小的假 window（node 环境没有 DOM）。 */
function fakeWindow(internals) {
  const win = { __TAURI_INTERNALS__: internals }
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

test('纯浏览器（无 Tauri 桥）判定为浏览器上下文', () => {
  resetEnv()
  assert.equal(isWebBrowserContext(), true)
  assert.equal(desktopBridgeState(), 'none')
  assert.equal(isTauriDesktop(), false)
})

test('纯浏览器上下文：三个控制类函数零网络请求，短路为中文 403 语义', async () => {
  resetEnv()
  const calls = []
  trackFetch(calls)

  await Promise.all([
    assert.rejects(() => listPairedDevices(), (err) => {
      assert.ok(err instanceof ApiHttpError)
      assert.equal(err.status, 403)
      assert.match(err.message, /仅允许宿主机器本机或原生桌面端|设备控制仅限宿主机器本机/)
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
  assert.deepEqual(calls, [], '浏览器上下文必须零控制类请求（控制台零噪音的核心验收点）')
})

test('受限 Tauri 上下文（面板浏览器子 webview）同样短路零请求', async () => {
  resetEnv()
  fakeWindow({
    invoke: () => Promise.reject(new Error('Command list_shared_hosts not allowed by ACL')),
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'panel-abc' } },
  })
  assert.equal(desktopBridgeState(), 'restricted')
  assert.equal(isWebBrowserContext(), true)

  const calls = []
  trackFetch(calls)
  await assert.rejects(() => listMeshNodes(), (err) => {
    assert.ok(err instanceof ApiHttpError)
    assert.equal(err.status, 403)
    return true
  })
  assert.deepEqual(calls, [], '面板浏览器上下文同样不得发起控制类请求（#19 同源模式）')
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

  // 预置本地连接 profile，避免 URL 构造触碰 import.meta.env（node 下为 undefined）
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
