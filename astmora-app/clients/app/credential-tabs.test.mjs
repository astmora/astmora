import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  backToCredentialVault,
  CREDENTIAL_TAB_OPTIONS,
  credentialTabClassName,
  openCredentialAudit,
  switchCredentialTab,
} from './src/lib/credential-tabs.ts'

const screenSource = readFileSync(new URL('./src/screens/credentials.tsx', import.meta.url), 'utf8')

test('top-level switch to 审计日志 always lands on 全部凭证', () => {
  const next = switchCredentialTab({ tab: 'vault', auditFilterId: 'gh-token' }, 'audit')
  assert.deepEqual(next, { tab: 'audit', auditFilterId: '' })
})

test('returning to 凭证库 keeps the audit filter so no state is lost', () => {
  const next = switchCredentialTab({ tab: 'audit', auditFilterId: 'gh-token' }, 'vault')
  assert.deepEqual(next, { tab: 'vault', auditFilterId: 'gh-token' })
})

test('card 日志 scopes the audit view to that credential', () => {
  const next = openCredentialAudit({ tab: 'vault', auditFilterId: '' }, 'db-prod')
  assert.deepEqual(next, { tab: 'audit', auditFilterId: 'db-prod' })
})

test('audit-view 返回凭证库 is a pure tab flip that preserves the filter', () => {
  const next = backToCredentialVault({ tab: 'audit', auditFilterId: 'db-prod' })
  assert.deepEqual(next, { tab: 'vault', auditFilterId: 'db-prod' })
})

test('round trip: card 日志 → 返回凭证库 → 审计日志(全部) is reachable without reload', () => {
  let state = { tab: 'vault', auditFilterId: '' }
  state = openCredentialAudit(state, 'db-prod')
  assert.equal(state.tab, 'audit')
  state = backToCredentialVault(state)
  assert.equal(state.tab, 'vault')
  state = switchCredentialTab(state, 'audit')
  assert.deepEqual(state, { tab: 'audit', auditFilterId: '' })
})

test('tab options expose both directions with Chinese labels', () => {
  assert.deepEqual(CREDENTIAL_TAB_OPTIONS, [
    { id: 'vault', label: '凭证库' },
    { id: 'audit', label: '审计日志' },
  ])
})

test('active tab button is visually distinguished in both sizes', () => {
  assert.match(credentialTabClassName(true), /bg-muted/)
  assert.match(credentialTabClassName(false), /text-muted-foreground/)
  assert.match(credentialTabClassName(true, 'touch'), /h-8/)
  assert.match(credentialTabClassName(true, 'compact'), /h-6/)
})

test('mobile tab strip exists outside the md-hidden PaneHeader (工单 #16 regression guard)', () => {
  const idx = screenSource.indexOf('data-testid="credentials-mobile-tabs"')
  assert.ok(idx > 0, 'mobile tab strip container must exist')
  const block = screenSource.slice(idx - 300, idx + 900)
  // The strip must be mobile-only (md:hidden) and must not inherit the desktop header's md:flex hiding.
  assert.match(block, /md:hidden/)
  assert.match(block, /role="tablist"/)
  assert.match(block, /credentials-mobile-tab-\$\{option\.id\}/)
  assert.match(block, /openVault\(\)/)
  assert.match(block, /openAuditAll\(\)/)
})

test('audit view has a mobile 返回凭证库 control wired to the vault handler', () => {
  assert.match(screenSource, /data-testid="credentials-audit-back"/)
  assert.match(screenSource, /返回凭证库/)
})

test('empty vault state still offers a 查看审计日志 entry', () => {
  assert.match(screenSource, /data-testid="credentials-empty-audit"/)
  assert.match(screenSource, /查看审计日志/)
})

test('no raw setTab(\'vault\') dead-end remains outside the shared handlers', () => {
  const rawSwitches = screenSource.match(/setTab\('(vault|audit)'\)/g) ?? []
  assert.equal(rawSwitches.length, 0, 'tab switching must go through openVault/openAuditAll/openAuditFor')
})
