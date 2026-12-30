import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

const apiSource = readFileSync(
  new URL('./src/components/plugins/api.ts', import.meta.url),
  'utf8',
)
const runtimeHostSource = readFileSync(
  new URL('./src/lib/plugin-runtime-host.ts', import.meta.url),
  'utf8',
)
const detailPaneSource = readFileSync(
  new URL('./src/components/plugins/plugin-detail-pane.tsx', import.meta.url),
  'utf8',
)
const sandboxPaneSource = readFileSync(
  new URL('./src/components/plugins/plugin-html-sandbox-pane.tsx', import.meta.url),
  'utf8',
)
const llmManagerSource = readFileSync(
  new URL('./src/components/llm-provider-manager.tsx', import.meta.url),
  'utf8',
)

test('managed runtime provisioning APIs, SSE progress subscription, and UI banners are wired', () => {
  assert.match(apiSource, /'preparing'/)
  assert.match(apiSource, /runtime_source\?:/)
  assert.match(apiSource, /runtime_version\?:/)
  assert.match(apiSource, /status_message\?:/)
  assert.match(apiSource, /progress_percent\?:/)
  assert.match(apiSource, /\/api\/plugins\/runtimes/)
  assert.match(apiSource, /\/ensure/)

  assert.match(runtimeHostSource, /'plugin\.runtime_progress'/)

  assert.match(detailPaneSource, /plugin\.runtime_progress/)
  assert.match(detailPaneSource, /准备运行时/)
  assert.match(detailPaneSource, /runtime_source === 'managed'/)

  assert.match(sandboxPaneSource, /plugin\.runtime_progress/)
  assert.match(sandboxPaneSource, /仅首次下载，完成后自动连接/)
  assert.match(sandboxPaneSource, /托管运行时已就绪，服务已自动启动/)

  assert.match(llmManagerSource, /ensurePluginRuntime\('codex'\)/)
  assert.match(llmManagerSource, /一键托管安装/)
  assert.match(llmManagerSource, /自动共享 ~\/\.codex 鉴权/)
})
