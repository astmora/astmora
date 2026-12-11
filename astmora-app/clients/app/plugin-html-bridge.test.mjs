import assert from 'node:assert/strict'
import test from 'node:test'

import {
  buildSandboxedPluginHtml,
  isBridgeMethodAllowed,
  readWorkbenchThemeSnapshot,
  safeInlineJson,
} from './src/lib/plugin-html-bridge.ts'

test('isBridgeMethodAllowed enforces declared bridge scopes and always-safe UI methods', () => {
  assert.equal(isBridgeMethodAllowed('plugin.info', []), true)
  assert.equal(isBridgeMethodAllowed('theme.get', []), true)
  assert.equal(isBridgeMethodAllowed('ui.toast', []), true)
  assert.equal(isBridgeMethodAllowed('ui.setPageContext', []), true)
  assert.equal(isBridgeMethodAllowed('ui.navigate', []), true)

  assert.equal(isBridgeMethodAllowed('storage.get', []), false)
  assert.equal(isBridgeMethodAllowed('storage.set', ['storage']), true)
  assert.equal(isBridgeMethodAllowed('agents.list', ['storage']), false)
  assert.equal(isBridgeMethodAllowed('agents.list', ['agents:read']), true)
  assert.equal(isBridgeMethodAllowed('queues.list', ['queues:read']), true)
  assert.equal(isBridgeMethodAllowed('queues.enqueue', ['queues:read']), false)
  assert.equal(isBridgeMethodAllowed('queues.enqueue', ['queues:write']), true)
  assert.equal(isBridgeMethodAllowed('board.get', ['board:read']), true)
  assert.equal(isBridgeMethodAllowed('events.emit', ['events:emit']), true)
  assert.equal(isBridgeMethodAllowed('credentials.list', ['storage', 'queues:write']), false)
})

test('safeInlineJson escapes script-breaking characters', () => {
  const out = safeInlineJson({ html: '</script><img src=x onerror=alert(1)>' })
  assert.equal(out.includes('</script>'), false)
  assert.equal(out.includes('\\u003c/script\\u003e'), true)
})

test('buildSandboxedPluginHtml injects CSP, theme tokens, bridge SDK, and wraps fragments', () => {
  const theme = readWorkbenchThemeSnapshot()
  const full = buildSandboxedPluginHtml(
    '<!doctype html><html><head><title>Demo</title></head><body><h1>Hi</h1></body></html>',
    {
      pluginId: 'project-board',
      pluginName: '项目看板',
      pluginVersion: '1.0.0',
      channelToken: 'tok-123',
      bridgeScopes: ['storage', 'queues:read'],
      theme,
    },
  )

  assert.match(full, /http-equiv="Content-Security-Policy"/)
  assert.match(full, /connect-src 'none'/)
  assert.match(full, /id="astmora-theme-vars"/)
  assert.match(full, /--astmora-brand:/)
  assert.match(full, /id="astmora-bridge-sdk"/)
  assert.match(full, /window\.astmora = Object\.freeze/)
  assert.equal(full.includes('tok-123'), true)

  const fragment = buildSandboxedPluginHtml('<div id="app">fragment</div>', {
    pluginId: 'frag',
    pluginName: 'Frag',
    pluginVersion: '1.0.0',
    channelToken: 'tok-456',
    bridgeScopes: ['storage'],
    theme,
  })
  assert.match(fragment, /<!doctype html>/)
  assert.match(fragment, /<body>[\s\S]*<div id="app">fragment<\/div>/)
})
