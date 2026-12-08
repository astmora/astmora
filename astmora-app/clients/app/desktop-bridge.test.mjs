import assert from 'node:assert/strict'
import test from 'node:test'

import {
  DesktopCommandDeniedError,
  describeDesktopError,
  desktopBridgeState,
  desktopWebviewLabel,
  fetchDesktopWebAccessState,
  fetchDesktopConnectionState,
  isDesktopCommandDenied,
  isTauriBridgePresent,
  isTauriDesktop,
  resetDesktopAuthCache,
  sanitizeErrorText,
} from './src/server-base.ts'

/** 构造一个最小的假 window（node 环境没有 DOM）。 */
function fakeWindow(internals) {
  const win = { __TAURI_INTERNALS__: internals }
  win.top = win
  win.setTimeout = setTimeout
  globalThis.window = win
  return win
}

function mainWindowInvoke(calls) {
  return {
    invoke: (cmd) => {
      calls.push(cmd)
      return Promise.resolve({ running: false, port: 3000 })
    },
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
  }
}

function panelWindowInvoke(calls) {
  return {
    invoke: (cmd) => {
      calls.push(cmd)
      return Promise.reject(new Error(`Command ${cmd} not allowed by ACL`))
    },
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'panel-abc' } },
  }
}

test('普通浏览器（无 Tauri 桥）判定为 none', () => {
  resetDesktopAuthCache()
  delete globalThis.window
  assert.equal(isTauriBridgePresent(), false)
  assert.equal(desktopBridgeState(), 'none')
  assert.equal(isTauriDesktop(), false)
})

test('桌面主窗口（label=main）判定为已授权', () => {
  resetDesktopAuthCache()
  const calls = []
  fakeWindow(mainWindowInvoke(calls))
  assert.equal(desktopWebviewLabel(), 'main')
  assert.equal(desktopBridgeState(), 'authorized')
  assert.equal(isTauriDesktop(), true)
})

test('面板浏览器子 webview 有桥但未授权：不发任何 IPC', async () => {
  resetDesktopAuthCache()
  const calls = []
  fakeWindow(panelWindowInvoke(calls))
  assert.equal(isTauriBridgePresent(), true)
  assert.equal(desktopBridgeState(), 'restricted')
  assert.equal(isTauriDesktop(), false)
  assert.equal(await fetchDesktopWebAccessState(), null)
  assert.equal(await fetchDesktopConnectionState(), null)
  assert.deepEqual(calls, [], '受限上下文必须零 IPC 调用')
})

test('受限 webview 的 window label 也不被信任', () => {
  resetDesktopAuthCache()
  fakeWindow({
    invoke: () => Promise.resolve({}),
    metadata: { currentWindow: { label: 'panel-abc' }, currentWebview: { label: 'panel-abc' } },
  })
  assert.equal(desktopBridgeState(), 'restricted')
})

test('iframe 内嵌上下文判定为受限', () => {
  resetDesktopAuthCache()
  const win = fakeWindow(mainWindowInvoke([]))
  win.top = { name: 'outer' }
  assert.equal(desktopBridgeState(), 'restricted')
})

test('ACL 拒绝后缓存降级，后续调用直接短路', async () => {
  resetDesktopAuthCache()
  const calls = []
  // 未注入 metadata 的老外壳：有桥即视为可用，交给运行时 ACL 探测兜底。
  fakeWindow({
    invoke: (cmd) => {
      calls.push(cmd)
      return Promise.reject(new Error(`Command ${cmd} not allowed by ACL`))
    },
  })
  assert.equal(desktopBridgeState(), 'authorized')
  await assert.rejects(() => fetchDesktopWebAccessState(), (err) => {
    assert.ok(err instanceof DesktopCommandDeniedError)
    assert.equal(err.message.includes('not allowed by ACL'), false)
    return true
  })
  assert.equal(calls.length, 1)
  assert.equal(desktopBridgeState(), 'restricted', 'ACL 拒绝后必须缓存降级')
  assert.equal(await fetchDesktopWebAccessState(), null)
  assert.equal(calls.length, 1, '降级后不得再发 IPC（避免失败风暴）')
})

test('isDesktopCommandDenied 识别 ACL / 短路错误', () => {
  assert.equal(isDesktopCommandDenied(new DesktopCommandDeniedError()), true)
  assert.equal(
    isDesktopCommandDenied(new Error('Command get_desktop_web_access_state not allowed by ACL')),
    true,
  )
  assert.equal(isDesktopCommandDenied(new Error('network down')), false)
})

test('sanitizeErrorText 抹掉命令名、绝对路径与 panic 文本', () => {
  assert.equal(sanitizeErrorText('Command get_desktop_web_access_state not allowed by ACL'), '')
  assert.equal(
    sanitizeErrorText("panicked at /home/maxen/ai-workbench/src/lib.rs:42:9: boom"),
    '',
  )
  assert.equal(sanitizeErrorText('读取失败 /home/maxen/ai-workbench/x/y.json'), '读取失败')
  assert.equal(sanitizeErrorText('连接被拒绝 (ECONNREFUSED)'), '连接被拒绝 (ECONNREFUSED)')
  assert.equal(sanitizeErrorText('x'.repeat(200)).length, 61)
})

test('describeDesktopError 输出中文且不外露内部原文', () => {
  const denied = describeDesktopError(
    new Error('Command get_desktop_web_access_state not allowed by ACL'),
    '读取 Web 访问状态失败',
  )
  assert.match(denied, /当前上下文不允许/)
  assert.equal(denied.includes('Command '), false)
  assert.equal(denied.includes('not allowed by ACL'), false)

  const unknown = describeDesktopError(
    new Error('connect ECONNREFUSED /home/maxen/ai-workbench/sock'),
    '读取 Web 访问状态失败',
  )
  assert.match(unknown, /^读取 Web 访问状态失败：/)
  assert.equal(unknown.includes('/home/'), false)
})
