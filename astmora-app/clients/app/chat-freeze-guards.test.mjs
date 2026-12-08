import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import { highlightCode } from './src/lib/highlight.ts'

const messagesSource = readFileSync(new URL('./src/screens/messages.tsx', import.meta.url), 'utf8')
const browserPaneSource = readFileSync(
  new URL('./src/components/workbench-browser-pane.tsx', import.meta.url),
  'utf8',
)

test('highlightCode finishes promptly on TOML/INI/CONF/PROPERTIES with Chinese, $, emoji, and unclosed tokens', () => {
  const adversarialToml = [
    '[服务配置]',
    'name = "未闭合字符串',
    '中文键 = $HOME/工作区 🚀 — 测试',
    'emoji_🚀 = true',
    '$VAR = 123',
    '### 未关闭注释',
    'plain — text 100% 中文',
  ].join('\n')

  for (const lang of ['toml', 'ini', 'conf', 'properties']) {
    const start = Date.now()
    const lines = highlightCode(adversarialToml, lang)
    const elapsed = Date.now() - start
    assert.equal(lines.length, 7)
    assert.ok(elapsed < 200, `${lang} highlight took too long: ${elapsed}ms`)
  }
})

test('highlightCode handles adversarial inputs across all supported language families without hanging', () => {
  const nestedTemplates = `${'`${'.repeat(30)}"中文$x"${'}`'.repeat(30)}`
  const samples = [
    'const 中文 = $foo => `模板 ${`${bar}`}` /* 未闭合注释\n"未闭合字符串',
    'def 中文函数(参数):\n  return r"\\未闭合' + '🚀 — $HOME',
    'fn main() { let s = r#"未闭合; let 中文 = 1; }',
    'export FOO=$BAR/${BAZ:-中文}\n# 注释 🚀',
    '```toml\n中文 = $PATH\n`未闭合 [链接](不闭合\n> 引用',
    '.类名 { color: #12345g; content: "中文; /* 未闭合',
    '<标签 属性="未闭合 中文=$x <!-- 注释',
    '---\n中文键: 值\n$env: | > & * "未闭合',
    '{"中文": 123, "bad": "unclosed\\',
    'func 测试() { s := `未闭合 中文` }',
    'SELECT * FROM 表 WHERE 名 = \'中文 -- 注释',
    '/* unclosed */ class 中文 { @注解 void f() {} }',
    'local 中文 = [[未闭合长注释',
    'puts :符号, @实例变量, "中文 #{插值',
    nestedTemplates,
  ]
  const langs = [
    'ts',
    'js',
    'py',
    'rs',
    'sh',
    'md',
    'css',
    'html',
    'toml',
    'yaml',
    'json',
    'go',
    'sql',
    'java',
    'c',
    'cpp',
    'rb',
    'lua',
  ]

  const start = Date.now()
  for (const lang of langs) {
    for (const sample of samples) {
      const result = highlightCode(sample, lang)
      assert.ok(Array.isArray(result) && result.length >= 1)
    }
  }
  const elapsed = Date.now() - start
  assert.ok(elapsed < 1000, `cross-language adversarial scan took ${elapsed}ms`)
})

test('messages screen scopes WebSocket state updates and coalesces ResizeObserver scroll', () => {
  assert.match(messagesSource, /foldResumedBatch\(current,\s*batch\)/)
  assert.match(messagesSource, /if\s*\(activeTargetKey\s*&&\s*incomingKey\s*===\s*activeTargetKey\)/)
  assert.match(messagesSource, /pendingBgMeta/)
  assert.match(messagesSource, /queueBgMetaOp\(/)
  assert.match(messagesSource, /schedulePreviewsRefresh\(/)

  const runsMemoStart = messagesSource.indexOf('const runs = useMemo(')
  assert.ok(runsMemoStart !== -1)
  const runsMemoSlice = messagesSource.slice(runsMemoStart, runsMemoStart + 700)
  assert.match(runsMemoSlice, /\bactiveResumed\b/)
  assert.doesNotMatch(runsMemoSlice, /,\s*resumed\s*,/)

  const roStart = messagesSource.indexOf('const observer = new ResizeObserver(() => {')
  assert.ok(roStart !== -1)
  const roSlice = messagesSource.slice(roStart, roStart + 420)
  assert.match(roSlice, /queueThreadScrollToBottom\(\)/)
  assert.doesNotMatch(roSlice, /snapThreadToBottom\(scroller\)/)
})

test('workbench-browser-pane gates overlay MutationObserver on visible and coalesces via rAF', () => {
  const overlayIdx = browserPaneSource.indexOf('const overlays = findVisibleOverlays()')
  assert.ok(overlayIdx !== -1)
  const effectSlice = browserPaneSource.slice(Math.max(0, overlayIdx - 220), overlayIdx + 1800)
  assert.match(effectSlice, /if\s*\(!inNativeMode\s*\|\|\s*!visible/)
  assert.match(effectSlice, /requestAnimationFrame\(/)
  assert.match(effectSlice, /new MutationObserver\(scheduleCheck\)/)
  assert.match(effectSlice, /\},\s*\[inNativeMode,\s*visible\]\)/)
})
