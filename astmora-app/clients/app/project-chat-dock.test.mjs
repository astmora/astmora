import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import { chatDockGroupReady, shouldSuspendChatDock } from './src/lib/project-chat-dock.ts'

const dockSource = readFileSync(
  new URL('./src/components/projects/ProjectGroupChatDock.tsx', import.meta.url),
  'utf8',
)
const projectsSource = readFileSync(new URL('./src/screens/projects.tsx', import.meta.url), 'utf8')

test('route has no project → dock never renders chat content', () => {
  assert.equal(shouldSuspendChatDock({ id: 'projA', chat_group_id: 'g1' }, ''), true)
  assert.equal(shouldSuspendChatDock({ id: 'projA', chat_group_id: 'g1' }, null), true)
  assert.equal(shouldSuspendChatDock({ id: 'projA', chat_group_id: 'g1' }, undefined), true)
})

test('project prop still belongs to the previous project → suspend (工单 #79 核心守卫)', () => {
  assert.equal(shouldSuspendChatDock({ id: 'projA', chat_group_id: 'gA' }, 'projB'), true)
  assert.equal(shouldSuspendChatDock({ id: 'projA', chat_group_id: '' }, 'projB'), true)
  assert.equal(shouldSuspendChatDock(null, 'projB'), true)
})

test('project prop matches the routed project → render normally', () => {
  assert.equal(shouldSuspendChatDock({ id: 'projB', chat_group_id: 'gB' }, 'projB'), false)
  assert.equal(shouldSuspendChatDock({ id: 'projB' }, 'projB'), false)
})

test('group is ready only when routed project matches and a group is bound', () => {
  assert.equal(chatDockGroupReady({ id: 'projB', chat_group_id: 'gB' }, 'projB'), true)
  assert.equal(chatDockGroupReady({ id: 'projB', chat_group_id: '  ' }, 'projB'), false)
  assert.equal(chatDockGroupReady({ id: 'projA', chat_group_id: 'gA' }, 'projB'), false)
  assert.equal(chatDockGroupReady({ id: 'projB', chat_group_id: 'gB' }, 'projA'), false)
})

test('dock mounts a skeleton while stale instead of the old group chat (regression guard)', () => {
  assert.match(dockSource, /shouldSuspendChatDock\(project, routeProjectId\)/)
  const idx = dockSource.indexOf('data-dock-stale="true"')
  assert.ok(idx > 0, 'stale skeleton branch must exist')
  const block = dockSource.slice(idx - 900, idx + 1600)
  assert.match(block, /正在切换项目群…/)
  assert.match(block, /正在加载当前项目的项目群…/)
  assert.match(dockSource, /routeProjectId\?: string \| null/)
})

test('projects screen passes routeProjectId and remounts the dock per project', () => {
  const idx = projectsSource.indexOf('<ProjectGroupChatDock')
  assert.ok(idx > 0)
  const block = projectsSource.slice(idx, idx + 600)
  assert.match(block, /routeProjectId=\{projectId\}/)
  assert.match(block, /key=\{project\.id\}/)
})

test('chat open preference and width props survive project switches (not reset on change)', () => {
  const idx = projectsSource.indexOf('<ProjectGroupChatDock')
  const block = projectsSource.slice(idx, idx + 900)
  assert.match(block, /open=\{chatOpen\}/)
  assert.match(block, /width=\{chatWidth\}/)
  assert.match(block, /onChangeWidth=\{handleChangeChatWidth\}/)
})
