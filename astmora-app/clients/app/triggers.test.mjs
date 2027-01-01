import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import { resolveKeepAliveRouteKey } from './src/lib/route-search.ts'
import { HIDEABLE_BUILTIN_NAV_META } from './src/lib/sidebar-nav.ts'

const triggersScreenSource = readFileSync(
  new URL('./src/screens/triggers.tsx', import.meta.url),
  'utf8',
)
const assistantPanelSource = readFileSync(
  new URL('./src/components/assistant-panel.tsx', import.meta.url),
  'utf8',
)
const serverHttpModSource = readFileSync(
  new URL('../../server/src/http/routes.rs', import.meta.url),
  'utf8',
)

test('/triggers is registered as a keep-alive route and hideable built-in sidebar item', () => {
  assert.equal(resolveKeepAliveRouteKey('/triggers'), '/triggers')
  assert.equal(resolveKeepAliveRouteKey('/triggers/runs'), '/triggers')
  assert.ok(
    HIDEABLE_BUILTIN_NAV_META.some((item) => item.id === 'triggers' && item.label === '触发器'),
    'triggers must be registered in HIDEABLE_BUILTIN_NAV_META',
  )
})

test('triggers screen supports both source kinds and all three target action kinds', () => {
  assert.match(triggersScreenSource, /定时触发/)
  assert.match(triggersScreenSource, /外部触发/)
  assert.match(triggersScreenSource, /发消息给 Agent/)
  assert.match(triggersScreenSource, /触发系统方法/)
  assert.match(triggersScreenSource, /执行脚本/)
  assert.match(triggersScreenSource, /执行日志/)
})

test('assistant-panel delegates schedule creation to unified /triggers page', () => {
  assert.match(assistantPanelSource, /to="\/triggers"/)
  assert.doesNotMatch(assistantPanelSource, /createSchedule/)
})

test('server exposes unified /api/triggers endpoints and public webhook hook', () => {
  assert.match(serverHttpModSource, /"\/api\/triggers"/)
  assert.match(serverHttpModSource, /"\/api\/triggers\/hook\/\{id_or_slug\}"/)
  assert.match(serverHttpModSource, /"\/api\/triggers\/preview-cron"/)
  assert.match(serverHttpModSource, /"\/api\/triggers\/methods"/)
})
