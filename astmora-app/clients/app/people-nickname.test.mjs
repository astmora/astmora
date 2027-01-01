import assert from 'node:assert/strict'
import test from 'node:test'

import {
  baseDisplayName,
  BUILTIN_APP_BUILDER_ID,
  cleanAgentName,
  displayName,
  hubDisplayName,
  isBuiltinSystemAgentId,
  sortAgents,
  subtitle,
} from './src/people.ts'

function makeAgent(overrides = {}) {
  return {
    id: 'intelligence-hub',
    name: '智能中枢',
    nickname: '',
    status: 'idle',
    workspace: '',
    category: 'meta',
    deviceId: '',
    deviceName: '',
    ownedProjects: [],
    plugins: [],
    empowerment: null,
    model: '',
    reasoningEffort: 'low',
    coordinatorEnabled: false,
    coordinatorWakeAt: '',
    roleName: '',
    updatedAt: '2026-12-08T00:00:00Z',
    windows: [],
    ...overrides,
  }
}

test('baseDisplayName prioritizes non-empty nickname and falls back cleanly', () => {
  const hub = makeAgent()
  assert.equal(baseDisplayName(hub), '智能中枢')

  const nicknamed = makeAgent({ nickname: '  阿墨  ' })
  assert.equal(baseDisplayName(nicknamed), '阿墨')
  assert.equal(displayName(nicknamed), '阿墨')
  assert.equal(subtitle(nicknamed), '智能中枢')

  const cleared = makeAgent({ nickname: '   ' })
  assert.equal(baseDisplayName(cleared), '智能中枢')
  assert.equal(subtitle(cleared), '')
})

test('specialist nickname keeps device suffix formatting and cleanAgentName stripping', () => {
  const specialist = makeAgent({
    id: 'coder-1',
    name: '研发专家',
    nickname: '码农一号',
    deviceId: 'peer-1',
    deviceName: 'MacBook',
  })
  assert.equal(baseDisplayName(specialist), '码农一号')
  assert.equal(displayName(specialist), '码农一号 - MacBook')
  assert.equal(cleanAgentName(specialist), '码农一号')
  assert.equal(subtitle(specialist), '研发专家')
})

test('hubDisplayName resolves renamed hub agent and falls back to 智能中枢', () => {
  assert.equal(hubDisplayName(undefined), '智能中枢')
  assert.equal(hubDisplayName([]), '智能中枢')
  assert.equal(
    hubDisplayName([
      makeAgent({ id: 'coder-1', name: '研发专家' }),
      makeAgent({ id: 'intelligence-hub', name: '傻妞' }),
    ]),
    '傻妞',
  )
  assert.equal(
    hubDisplayName([makeAgent({ id: 'intelligence-hub', name: '智能中枢', nickname: '傻妞' })]),
    '傻妞',
  )
})

test('sortAgents pins intelligence-hub first and builtin app-builder right behind it', () => {
  assert.equal(isBuiltinSystemAgentId('intelligence-hub'), true)
  assert.equal(isBuiltinSystemAgentId(BUILTIN_APP_BUILDER_ID), true)
  assert.equal(isBuiltinSystemAgentId('coder-1'), false)

  const ordered = sortAgents([
    makeAgent({ id: 'coder-1', name: '研发专家', updatedAt: '2027-01-02T00:00:00Z' }),
    makeAgent({ id: BUILTIN_APP_BUILDER_ID, name: '应用与插件开发专家', updatedAt: '2026-12-01T00:00:00Z' }),
    makeAgent({ id: 'intelligence-hub', name: '智能中枢', updatedAt: '2026-11-01T00:00:00Z' }),
  ])
  assert.deepEqual(
    ordered.map((a) => a.id),
    ['intelligence-hub', BUILTIN_APP_BUILDER_ID, 'coder-1'],
  )
})
