import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

const read = (rel) => readFileSync(new URL(rel, import.meta.url), 'utf8')

test('settings models tab organizes providers, groups, capabilities, and compute share into sub-tabs', () => {
  const settings = read('./src/screens/settings.tsx')
  assert.match(settings, /role="tablist"/)
  assert.match(settings, /aria-label="模型与引擎分区"/)
  assert.match(settings, /label:\s*'渠道与模型'/)
  assert.match(settings, /label:\s*'能力分组'/)
  assert.match(settings, /label:\s*'增强能力'/)
  assert.match(settings, /label:\s*'算力分享'/)
  assert.match(settings, /modelsSubTab === 'providers' && <LlmProviderManager \/>/)
  assert.match(settings, /modelsSubTab === 'groups' && <ModelGroupsCard \/>/)
  assert.match(settings, /modelsSubTab === 'capabilities' && <EnhancedCapabilitiesCard \/>/)
  assert.match(settings, /modelsSubTab === 'share' && <ComputeShareCard \/>/)
})

test('LlmProviderManager separates built-in official channel from custom CRUD, adds channel filter, ACP probe-all, and delete confirm', () => {
  const mgr = read('./src/components/llm-provider-manager.tsx')
  // Dedicated built-in official provider card with local enable/disable switch & no edit/delete
  assert.match(mgr, /data-testid="official-provider-card"/)
  assert.match(mgr, /内置托管/)
  assert.match(mgr, /setLlmProviderEnabled/)
  assert.match(mgr, /isOfficialProviderId/)
  assert.match(mgr, /astmora-official 为系统内置保留 ID/)

  // Balanced 2-col custom providers + ACP engines, full-width models catalog with filter pills & manual route entry
  assert.match(mgr, /grid items-start gap-4 lg:grid-cols-2/)
  assert.match(mgr, /自定义 API 渠道/)
  assert.match(mgr, /全部探测/)
  assert.match(mgr, /aria-label="按渠道筛选模型"/)
  assert.match(mgr, /confirmDeleteProviderId/)
  assert.match(mgr, /confirmDeleteModelId/)

  // Official model routes must never expose delete buttons
  assert.match(mgr, /!isOfficialProviderId\(m\.providerId\)/)

  // Preserve prefix grouping contract
  assert.match(mgr, /groupModelsByPrefix/)
  assert.match(mgr, /expandedCatalogGroups/)
})

test('ModelGroupsCard uses unified card surface, brand CTA, delete confirmation, and interactive model picker', () => {
  const card = read('./src/components/model-groups-card.tsx')
  assert.match(card, /rounded-xl border border-border bg-card p-4/)
  assert.match(card, /bg-brand px-3 text-xs font-medium text-on-brand/)
  assert.match(card, /loadModelCatalog/)
  assert.match(card, /moveMember/)
  assert.match(card, /confirmDeleteId/)
  assert.doesNotMatch(card, /bg-foreground px-2\.5 text-xs font-medium text-background/)
})

test('Android config center protects built-in official provider from edit and delete', () => {
  const apiKt = read('./android/app/src/main/kotlin/ai/astmora/workbench/WorkbenchApi.kt')
  const cfgKt = read('./android/app/src/main/kotlin/ai/astmora/workbench/WorkbenchConfigCenter.kt')
  assert.match(apiKt, /val builtin: Boolean = false/)
  assert.match(apiKt, /suspend fun setLlmProviderEnabled/)
  assert.match(apiKt, /\/api\/llm\/providers\/\$\{android\.net\.Uri\.encode\(id\)\}\/enabled/)
  assert.match(cfgKt, /val isBuiltin = prov\.builtin \|\| prov\.id\.equals\("astmora-official", ignoreCase = true\)/)
  assert.match(cfgKt, /内置托管/)
  assert.match(cfgKt, /reservedOfficialId/)
})
