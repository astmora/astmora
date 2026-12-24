import assert from 'node:assert/strict'
import test from 'node:test'

import {
  DesktopCommandDeniedError,
  DesktopCommandUnsupportedError,
  describeDesktopError,
  desktopBridgeState,
  desktopWebviewLabel,
  fetchDesktopPetState,
  fetchDesktopWebAccessState,
  fetchDesktopConnectionState,
  isDesktopCommandDenied,
  isDesktopCommandUnsupported,
  isDesktopLocalServerReady,
  isTauriBridgePresent,
  isTauriDesktop,
  markDesktopLocalServerReady,
  pollDesktopLocalServerReady,
  resetDesktopAuthCache,
  sanitizeErrorText,
  shouldWaitForLocalDesktopServer,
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
  assert.equal(isDesktopCommandDenied(new DesktopCommandUnsupportedError()), false)
  assert.equal(
    isDesktopCommandDenied(new Error('Command get_desktop_web_access_state not allowed by ACL')),
    true,
  )
  assert.equal(
    isDesktopCommandDenied(
      new Error('get_desktop_pet_state not allowed on window "main", webview "main", URL: http://127.0.0.1:3000/'),
    ),
    true,
  )
  assert.equal(isDesktopCommandDenied(new Error('network down')), false)
})

test('主窗口调用旧版桌面端缺失的桌宠命令不会污染全局桌面桥状态', async () => {
  resetDesktopAuthCache()
  const calls = []
  fakeWindow({
    invoke: (cmd) => {
      calls.push(cmd)
      if (cmd === 'get_desktop_pet_state') {
        return Promise.reject(new Error('Command get_desktop_pet_state not allowed by ACL'))
      }
      return Promise.resolve({ running: true, port: 3000 })
    },
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
  })
  await assert.rejects(() => fetchDesktopPetState(), (err) => {
    assert.ok(err instanceof DesktopCommandUnsupportedError)
    assert.equal(isDesktopCommandUnsupported(err), true)
    assert.equal(isDesktopCommandDenied(err), false)
    return true
  })
  assert.equal(desktopBridgeState(), 'authorized', '单个新命令缺失不得破坏主窗口其余桌面命令')
  assert.equal(isTauriDesktop(), true)
  const webAccess = await fetchDesktopWebAccessState()
  assert.deepEqual(webAccess, { running: true, port: 3000 })
  assert.deepEqual(calls, ['get_desktop_pet_state', 'get_desktop_web_access_state'])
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

test('本地桌面服务未就绪时启用启动等待门控，就绪或直连远程主机时立即放行', async () => {
  resetDesktopAuthCache()
  const storage = new Map()
  globalThis.localStorage = {
    getItem: (k) => (storage.has(k) ? storage.get(k) : null),
    setItem: (k, v) => storage.set(k, String(v)),
    removeItem: (k) => storage.delete(k),
    clear: () => storage.clear(),
  }

  let serverReady = false
  fakeWindow({
    invoke: (cmd) => {
      if (cmd === 'get_desktop_connection_state') {
        return Promise.resolve({
          mode: 'local',
          active_base_url: 'http://127.0.0.1:8000',
          local_url: 'http://127.0.0.1:8000',
          server_url: 'http://127.0.0.1:8100',
          workspace: null,
          read_only: false,
          device_id: 'desktop-1',
          device_name: 'Desktop',
          node_running: false,
          local_server_ready: serverReady,
          local_acp_agents: [],
        })
      }
      return Promise.resolve({})
    },
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
  })

  await fetchDesktopConnectionState()
  assert.equal(isDesktopLocalServerReady(), false)
  assert.equal(shouldWaitForLocalDesktopServer(), true)
  assert.equal(await pollDesktopLocalServerReady(), false)

  // Local server flips ready -> IPC poll unblocks immediately
  serverReady = true
  assert.equal(await pollDesktopLocalServerReady(), true)
  assert.equal(isDesktopLocalServerReady(), true)
  assert.equal(shouldWaitForLocalDesktopServer(), false)

  // Direct remote LAN server mode must NOT wait for local daemon even when local_server_ready is false
  resetDesktopAuthCache()
  fakeWindow({
    invoke: () =>
      Promise.resolve({
        mode: 'server',
        active_base_url: 'http://192.168.1.10:8000',
        local_url: 'http://127.0.0.1:8000',
        server_url: 'http://192.168.1.10:8000',
        workspace: null,
        read_only: false,
        device_id: 'desktop-1',
        device_name: 'Desktop',
        node_running: true,
        local_server_ready: false,
        local_acp_agents: [],
      }),
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
  })
  await fetchDesktopConnectionState()
  assert.equal(shouldWaitForLocalDesktopServer(), false)

  // Event-based wakeup marks local server ready synchronously
  resetDesktopAuthCache()
  fakeWindow({
    invoke: () =>
      Promise.resolve({
        mode: 'local',
        active_base_url: 'http://127.0.0.1:8000',
        local_url: 'http://127.0.0.1:8000',
        server_url: 'http://127.0.0.1:8100',
        workspace: null,
        read_only: false,
        device_id: 'desktop-1',
        device_name: 'Desktop',
        node_running: false,
        local_server_ready: false,
        local_acp_agents: [],
      }),
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
  })
  await fetchDesktopConnectionState()
  assert.equal(shouldWaitForLocalDesktopServer(), true)
  markDesktopLocalServerReady()
  assert.equal(shouldWaitForLocalDesktopServer(), false)
})
