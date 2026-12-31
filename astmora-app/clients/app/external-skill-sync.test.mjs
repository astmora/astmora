import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

const apiSource = readFileSync(
  new URL('./src/components/plugins/api.ts', import.meta.url),
  'utf8',
)
const syncBarSource = readFileSync(
  new URL('./src/components/plugins/plugin-external-skill-sync.tsx', import.meta.url),
  'utf8',
)
const detailPaneSource = readFileSync(
  new URL('./src/components/plugins/plugin-detail-pane.tsx', import.meta.url),
  'utf8',
)
const markdownDocSource = readFileSync(
  new URL('./src/components/markdown-doc.tsx', import.meta.url),
  'utf8',
)

test('external skill one-click install/update/uninstall APIs and UI slot are wired', () => {
  assert.match(apiSource, /fetchPluginExternalSkills/)
  assert.match(apiSource, /installPluginExternalSkills/)
  assert.match(apiSource, /uninstallPluginExternalSkills/)
  assert.match(apiSource, /\/external-skills\/install/)
  assert.match(apiSource, /\/external-skills\/uninstall/)
  assert.match(apiSource, /\/api\/plugins\/external-skills\/inspect/)
  assert.match(apiSource, /\/api\/plugins\/external-skills\/install/)
  assert.match(apiSource, /\/api\/plugins\/external-skills\/uninstall/)
  assert.match(apiSource, /response\.status === 404/)

  assert.match(markdownDocSource, /topSlot\?: ReactNode/)

  assert.match(detailPaneSource, /PluginExternalSkillSyncBar/)
  assert.match(detailPaneSource, /\['plugin-external-skills', manifest\.id\]/)
  assert.match(detailPaneSource, /skillBody=\{skillBody\}/)
  assert.match(detailPaneSource, /topSlot=\{/)

  assert.match(syncBarSource, /外部 AI 工具 Skill 分发/)
  assert.match(syncBarSource, /Skill 安装目标主机/)
  assert.match(syncBarSource, /一键更新/)
  assert.match(syncBarSource, /一键安装到已检测/)
  assert.match(syncBarSource, /update_installed: true/)
  assert.match(syncBarSource, /all_detected: true/)
  assert.match(syncBarSource, /自定义目录/)
})
