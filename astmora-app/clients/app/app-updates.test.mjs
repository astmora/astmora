import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  buildWorkbenchAppUpdateMap,
  compareVersions,
  findRollbackVersion,
  hasNewerVersion,
  sortVersionsDesc,
} from './src/lib/plugin-versions.ts'

const appsScreenSource = readFileSync(new URL('./src/screens/apps.tsx', import.meta.url), 'utf8')
const detailPaneSource = readFileSync(
  new URL('./src/components/plugins/plugin-detail-pane.tsx', import.meta.url),
  'utf8',
)

test('compareVersions and hasNewerVersion handle semver segments accurately', () => {
  assert.ok(compareVersions('1.1.2', '1.1.1') > 0)
  assert.ok(compareVersions('1.10.0', '1.2.9') > 0)
  assert.equal(compareVersions('v1.1.2', '1.1.2'), 0)
  assert.ok(compareVersions('1.1.1', '1.1.2') < 0)

  assert.equal(hasNewerVersion('1.1.2', '1.1.1'), true)
  assert.equal(hasNewerVersion('1.1.1', '1.1.1'), false)
  assert.equal(hasNewerVersion('1.1.0', '1.1.1'), false)
  assert.equal(hasNewerVersion(undefined, '1.1.1'), false)
})

test('findRollbackVersion and sortVersionsDesc return ordered history', () => {
  assert.deepEqual(sortVersionsDesc(['1.1.0', '1.1.2', '1.1.1', '1.1.1']), [
    '1.1.2',
    '1.1.1',
    '1.1.0',
  ])
  assert.equal(findRollbackVersion(['1.0.0', '1.1.1', '1.1.2'], '1.1.2'), '1.1.1')
  assert.equal(findRollbackVersion(['1.0.0', '1.1.1', '1.1.2'], '1.0.0'), undefined)
})

test('buildWorkbenchAppUpdateMap selects the highest newer store version per installed app', () => {
  const installed = [
    { manifest: { id: 'ops-studio', version: '1.1.1' } },
    { manifest: { id: 'mijia-home', version: '1.0.0' } },
    { manifest: { id: 'astmora-studio', version: '2.1.1' } },
  ]
  const store = [
    { id: 'ops-studio', version: '1.1.2', source_id: 'official' },
    { id: 'ops-studio', version: '1.2.0', source_id: 'beta' },
    { id: 'mijia-home', version: '1.0.0', source_id: 'official' },
    { id: 'astmora-studio', version: '2.0.0', source_id: 'official' },
    { id: 'hello-workbench', version: '1.1.0', source_id: 'official' },
  ]

  const map = buildWorkbenchAppUpdateMap(installed, store)
  assert.equal(map.size, 1)
  assert.equal(map.get('ops-studio')?.version, '1.2.0')
  assert.equal(map.get('ops-studio')?.source_id, 'beta')
})

test('PluginDetailPane exposes check-updates and version switching controls', () => {
  assert.match(detailPaneSource, /checkUpdatesMutation/)
  assert.match(detailPaneSource, /检查更新/)
  assert.match(detailPaneSource, /版本与更新/)
  assert.match(detailPaneSource, /选择目标版本/)
  assert.match(detailPaneSource, /升级到 v/)
})

test('AppsScreen exposes app upgrade badges, check-updates action, and one-click upgrade', () => {
  assert.match(appsScreenSource, /buildWorkbenchAppUpdateMap/)
  assert.match(appsScreenSource, /可更新/)
  assert.match(appsScreenSource, /个应用可升级/)
  assert.match(appsScreenSource, /可升级 v/)
  assert.match(appsScreenSource, /检查更新/)
  assert.match(appsScreenSource, /handleUpgradeWorkbenchApp/)
})
