import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  appProvidesAgentCapabilities,
  isCapabilityPlugin,
  isExtensionPlugin,
  isSkillPlugin,
  isWorkbenchAppPlugin,
  pluginKindLabel,
  resolvePluginKind,
  splitPluginsByKind,
} from './src/lib/plugin-kind.ts'
import { resolveKeepAliveRouteKey, validateAppsSearch } from './src/lib/route-search.ts'
import { categoryLabel, normalizeCategorySlug } from './src/lib/categories.ts'

const appsScreenSource = readFileSync(new URL('./src/screens/apps.tsx', import.meta.url), 'utf8')
const pluginsScreenSource = readFileSync(new URL('./src/screens/plugins.tsx', import.meta.url), 'utf8')
const marketPaneSource = readFileSync(
  new URL('./src/components/plugins/plugin-market-pane.tsx', import.meta.url),
  'utf8',
)
const detailPaneSource = readFileSync(
  new URL('./src/components/plugins/plugin-detail-pane.tsx', import.meta.url),
  'utf8',
)

test('resolvePluginKind separates workbench apps, agent skills, and system extensions', () => {
  const studio = {
    manifest: {
      id: 'astmora-studio',
      capabilities: ['ui', 'tools', 'prompt'],
      has_skill_doc: true,
      declared_mcp_count: 1,
    },
    status: { enabled: true, nav_entry: { url: '/api/plugins/astmora-studio/app/' } },
  }
  assert.equal(resolvePluginKind(studio), 'app')
  assert.equal(isWorkbenchAppPlugin(studio), true)
  assert.equal(isCapabilityPlugin(studio), false)
  assert.equal(appProvidesAgentCapabilities(studio), true)

  const notes = {
    manifest: { id: 'hello-workbench', capabilities: ['ui'], has_native_ui: true, has_skill_doc: false },
    status: { enabled: true },
  }
  assert.equal(resolvePluginKind(notes), 'app')
  assert.equal(appProvidesAgentCapabilities(notes), false)

  const guard = {
    manifest: { id: 'guard-hook-policy', capabilities: ['guard', 'prompt'], has_skill_doc: true },
    status: { enabled: true },
  }
  assert.equal(resolvePluginKind(guard), 'extension')
  assert.equal(isExtensionPlugin(guard), true)
  assert.equal(isCapabilityPlugin(guard), true)

  const channel = {
    manifest: { id: 'wecom-aibot', capabilities: ['channel'], has_skill_doc: true },
    status: { enabled: true },
  }
  assert.equal(resolvePluginKind(channel), 'extension')

  const skill = {
    manifest: { id: 'fix-bug', capabilities: ['prompt', 'tools'], has_skill_doc: true },
    status: { enabled: true },
  }
  assert.equal(resolvePluginKind(skill), 'skill')
  assert.equal(isSkillPlugin(skill), true)
  assert.equal(isCapabilityPlugin(skill), true)

  // Explicit kind overrides inference
  assert.equal(resolvePluginKind({ kind: 'extension', capabilities: ['ui'] }), 'extension')
  assert.equal(pluginKindLabel('app'), '工作台应用')
  assert.equal(pluginKindLabel('skill'), '智能体技能')
  assert.equal(pluginKindLabel('extension'), '系统扩展')

  const split = splitPluginsByKind([studio, notes, guard, channel, skill])
  assert.equal(split.apps.length, 2)
  assert.equal(split.capabilities.length, 3)
  assert.equal(split.extensions.length, 2)
  assert.equal(split.skills.length, 1)
})

test('validateAppsSearch and keep-alive route resolution support store, workbench app inspector, and /capabilities alias', () => {
  assert.deepEqual(
    validateAppsSearch({ view: 'store', section: 'workbench', app: 'ops-studio', create: 'app' }),
    { view: 'store', section: 'workbench', app: 'ops-studio', create: 'app' },
  )
  assert.deepEqual(
    validateAppsSearch({ view: 'bogus', section: 'bogus', app: '../bad', create: 'evil' }),
    {},
  )
  assert.equal(resolveKeepAliveRouteKey('/capabilities'), '/plugins')
  assert.equal(resolveKeepAliveRouteKey('/capabilities/skills'), '/plugins')
})

test('AppsScreen and PluginsScreen keep App Store and Capabilities Market strictly separated', () => {
  const appStorePaneSource = readFileSync(
    new URL('./src/components/apps/app-store-pane.tsx', import.meta.url),
    'utf8',
  )
  const workbenchApiSource = readFileSync(
    new URL('./src/components/apps/workbench-api.ts', import.meta.url),
    'utf8',
  )
  assert.match(appsScreenSource, /<AppStorePane/)
  assert.match(appsScreenSource, /fetchWorkbenchApps/)
  assert.match(appsScreenSource, /fetchAppStore/)
  assert.match(appsScreenSource, /应用商店/)
  assert.match(appStorePaneSource, /发布(?:本地)?应用/)
  assert.match(appStorePaneSource, /PublishAppModal/)
  assert.match(workbenchApiSource, /\/api\/apps\/workbench/)
  assert.match(workbenchApiSource, /\/api\/apps\/store\/publish/)
  assert.match(pluginsScreenSource, /kindFilter="capability"/)
  assert.match(pluginsScreenSource, /前往应用商店/)
  assert.match(detailPaneSource, /PublishAppModal/)
  assert.match(detailPaneSource, /发布到商店/)
  assert.equal(normalizeCategorySlug('ops'), 'operations')
  assert.equal(categoryLabel('ops'), '运维与自动化')
  assert.equal(categoryLabel('product'), '产研与项目')
})
