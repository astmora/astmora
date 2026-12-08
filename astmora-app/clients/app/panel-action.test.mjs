import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  panelBrowserAction,
  isPanelActionFailure,
  PANEL_NOT_READY_HINT,
  panelFailureHint,
} from './src/lib/panel-action.ts'

const paneSource = readFileSync(
  new URL('./src/components/apps/app-webview-pane.tsx', import.meta.url),
  'utf8',
)
const browserPaneSource = readFileSync(
  new URL('./src/components/workbench-browser-pane.tsx', import.meta.url),
  'utf8',
)
const appsScreenSource = readFileSync(new URL('./src/screens/apps.tsx', import.meta.url), 'utf8')

test('isPanelActionFailure only matches resolve-channel ok:false payloads', () => {
  assert.equal(isPanelActionFailure({ ok: false, code: 'webview_not_ready' }), true)
  assert.equal(isPanelActionFailure({ ok: false, code: 'tab_gone' }), true)
  assert.equal(isPanelActionFailure({ ok: true }), false)
  assert.equal(isPanelActionFailure(null), false)
  assert.equal(isPanelActionFailure(undefined), false)
  assert.equal(isPanelActionFailure('ok: false'), false)
  assert.equal(isPanelActionFailure({}), false)
})

test('panelFailureHint surfaces the backend hint or a Chinese fallback', () => {
  assert.equal(
    panelFailureHint({ ok: false, code: 'webview_not_ready', hint: '标签页视图尚未就绪或已回收，请重试' }),
    '标签页视图尚未就绪或已回收，请重试',
  )
  assert.equal(panelFailureHint({ ok: false, code: 'webview_not_ready' }), PANEL_NOT_READY_HINT)
  assert.equal(panelFailureHint({ ok: false, code: 'tab_gone' }), '标签页视图已关闭或被回收，请重新打开')
  assert.equal(panelFailureHint(new Error('x'), '刷新原生视图失败'), '刷新原生视图失败')
})

test('app-webview-pane checks ok:false inside .then on every action consumer', () => {
  // show / navigate
  assert.match(paneSource, /isPanelActionFailure\(result\)/)
  const navCallCount = (paneSource.match(/desktop_panel_browser/g) ?? []).length
  const guardCount = (paneSource.match(/isPanelActionFailure/g) ?? []).length
  // hide (idempotent) + place (layout sync, silent) legitimately stay unguarded.
  assert.ok(guardCount >= 5, `expected >=5 guards, got ${guardCount}`)
  assert.ok(navCallCount >= guardCount)
  // Never clear the error banner blindly on resolve: the .then must inspect the payload.
  for (const line of paneSource.split('\n')) {
    if (/\.then\(\(\)\s*=>\s*\{?\s*setNativeError\(''\)/.test(line)) {
      assert.fail(`blind error reset without ok:false check: ${line.trim()}`)
    }
  }
})

test('workbench-browser-pane keeps the double-channel failure contract', () => {
  const guards = (browserPaneSource.match(/isPanelActionFailure/g) ?? []).length
  assert.ok(guards >= 10, `expected >=10 guards, got ${guards}`)
  const localHint = (browserPaneSource.match(/panelFailureHint/g) ?? []).length
  assert.ok(localHint >= 10, `expected >=10 panelFailureHint uses, got ${localHint}`)
})

test('apps screen close only drops the tab after backend confirmation', () => {
  assert.match(appsScreenSource, /isPanelActionFailure\(result\)\s*&&\s*result\.code\s*!==\s*'tab_gone'/)
  assert.match(appsScreenSource, /dropTabUi\(\)/)
  // The UI tab removal must no longer run unconditionally before the invoke settles.
  assert.doesNotMatch(appsScreenSource, /action: 'close', tabId\}\)\.catch\(\(\) => \{\}\)/)
})

test('panelBrowserAction short-circuits restricted contexts without IPC noise', async () => {
  let ipcCalls = 0
  const invoke = async () => {
    ipcCalls += 1
    return { ok: true }
  }
  await assert.rejects(
    panelBrowserAction({ action: 'back' }, { invoke, authorized: false }),
    /桌面原生命令在当前上下文不可用/,
  )
  assert.equal(ipcCalls, 0)

  const resolveFailure = await panelBrowserAction(
    { action: 'reload' },
    { invoke: async () => ({ ok: false, code: 'webview_not_ready' }) },
  )
  assert.equal(isPanelActionFailure(resolveFailure), true)

  await assert.rejects(
    panelBrowserAction(
      { action: 'back' },
      { invoke: async () => Promise.reject('导航浏览器命令来源不匹配') },
    ),
    (error) => error === '导航浏览器命令来源不匹配',
  )
})
