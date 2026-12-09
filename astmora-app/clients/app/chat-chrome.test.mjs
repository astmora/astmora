import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  formatCompactSessionLabel,
  isGroupChatWindow,
  isHubMindWindow,
  isSystemCreatedWindow,
  partitionSessionWindows,
} from './src/lib/chat-chrome.ts'

const triadSource = readFileSync(new URL('./src/components/triad-panel.tsx', import.meta.url), 'utf8')
const activitySource = readFileSync(
  new URL('./src/components/live-activity-strip.tsx', import.meta.url),
  'utf8',
)
const messagesSource = readFileSync(new URL('./src/screens/messages.tsx', import.meta.url), 'utf8')

test('formatCompactSessionLabel extracts #N badges from issue prefixes cleanly', () => {
  assert.deepEqual(formatCompactSessionLabel('[Issue #28] [M1-E1] Android 顶栏页签...'), {
    badge: '#28',
    text: 'Android 顶栏页签...',
    full: '[Issue #28] [M1-E1] Android 顶栏页签...',
  })

  assert.deepEqual(formatCompactSessionLabel('[Issue #4] Android 端(ai.astmora)'), {
    badge: '#4',
    text: 'Android 端(ai.astmora)',
    full: '[Issue #4] Android 端(ai.astmora)',
  })

  assert.deepEqual(formatCompactSessionLabel('[工单 12] 修复构建'), {
    badge: '#12',
    text: '修复构建',
    full: '[工单 12] 修复构建',
  })
})

test('formatCompactSessionLabel handles plain, empty, and bracket-only titles', () => {
  assert.deepEqual(formatCompactSessionLabel('普通调试会话'), {
    text: '普通调试会话',
    full: '普通调试会话',
  })

  assert.deepEqual(formatCompactSessionLabel('   ', true), {
    text: '主会话',
    full: '主会话',
  })

  assert.deepEqual(formatCompactSessionLabel('', false), {
    text: '会话',
    full: '会话',
  })

  assert.deepEqual(formatCompactSessionLabel('[Task #1 · server] 统一任务存储'), {
    badge: '#1',
    text: '统一任务存储',
    full: '[Task #1 · server] 统一任务存储',
  })

  assert.deepEqual(formatCompactSessionLabel('群聊接待主窗口 · 测试商城开发群'), {
    badge: '群聊',
    text: '测试商城开发群',
    full: '群聊接待主窗口 · 测试商城开发群',
  })

  assert.deepEqual(formatCompactSessionLabel('对外群聊 · 纳贝项目群'), {
    badge: '群聊',
    text: '纳贝项目群',
    full: '对外群聊 · 纳贝项目群',
  })

  assert.deepEqual(formatCompactSessionLabel('企业微信 · group:wrGroup123'), {
    badge: '企微群',
    text: 'wrGroup123',
    full: '企业微信 · group:wrGroup123',
  })
})

test('classifies group, system-created, and archived windows into separate buckets', () => {
  assert.equal(isSystemCreatedWindow({ id: 'main', title: '' }, 'proj-astmora'), false)
  assert.equal(isGroupChatWindow({ id: 'main', title: '' }, 'proj-astmora'), false)
  assert.equal(isSystemCreatedWindow({ id: 'chat-abc', title: '手动讨论需求' }, 'proj-astmora'), false)
  assert.equal(isGroupChatWindow({ id: 'chat-abc', title: '手动讨论需求' }, 'proj-astmora'), false)
  assert.equal(
    isSystemCreatedWindow({ id: 'chat-1', title: '[Task #1 · server] 统一存储' }, 'proj-astmora'),
    true,
  )
  assert.equal(
    isSystemCreatedWindow({ id: 'chat-2', title: '[Plan Deduction] 主动推演 (astmora)' }, 'proj-astmora'),
    true,
  )
  assert.equal(
    isSystemCreatedWindow(
      { id: 'chat-81', title: '[Issue #81 · web] 项目群与群聊泳道优化' },
      'proj-astmora',
    ),
    true,
  )
  assert.equal(
    isGroupChatWindow(
      { id: 'chat-81', title: '[Issue #81 · web] 项目群与群聊泳道优化' },
      'proj-astmora',
    ),
    false,
  )
  // Group chat windows are classified exclusively into group bucket, not system active
  assert.equal(
    isGroupChatWindow({ id: 'group-lgrp_123', title: '群聊接待主窗口 · 测试群' }, 'proj-astmora'),
    true,
  )
  assert.equal(
    isSystemCreatedWindow({ id: 'group-lgrp_123', title: '群聊接待主窗口 · 测试群' }, 'proj-astmora'),
    false,
  )
  assert.equal(
    isGroupChatWindow(
      { id: 'wecom-group-wrhoJq-aeb4075f', title: '企业微信 · group:wrhoJq' },
      'nabe-analyst',
    ),
    true,
  )
  assert.equal(
    isGroupChatWindow(
      { id: 'wecom-user-13480994043-0ef938cf', title: '企业微信 · user:13480994043' },
      'nabe-analyst',
    ),
    false,
  )
  assert.equal(
    isGroupChatWindow(
      { id: 'group-grp_0ec5ec35a61a45a6', title: '对外群聊 · 纳贝项目群' },
      'nabe-analyst',
    ),
    true,
  )
  assert.equal(
    isSystemCreatedWindow({ id: 'bg-hub-mind-1', title: '后台巡检' }, 'proj-astmora'),
    true,
  )

  const open = [
    { id: 'main', title: '', status: 'active', updatedAt: '2026-12-08T01:00:00Z' },
    { id: 'chat-manual-old', title: '较早会话', status: 'active', updatedAt: '2026-12-07T10:00:00Z' },
    { id: 'chat-manual-new', title: '最新自建会话', status: 'active', updatedAt: '2026-12-08T02:00:00Z' },
    { id: 'chat-sys-idle', title: '[Plan Deduction] 计划推演', status: 'active', updatedAt: '2026-12-08T01:30:00Z' },
    { id: 'chat-sys-run', title: '[Task #1 · server] 运行中任务', status: 'running', updatedAt: '2026-12-07T09:00:00Z' },
    { id: 'group-lgrp_old', title: '群聊接待主窗口 · 较早群', status: 'active', updatedAt: '2026-12-07T08:00:00Z' },
    { id: 'group-lgrp_new', title: '对外群聊 · 最新群', status: 'active', updatedAt: '2026-12-08T02:10:00Z' },
    { id: 'wecom-group-run', title: '企业微信 · group:wrLive', status: 'running', updatedAt: '2026-12-06T08:00:00Z' },
  ]
  const archived = [
    { id: 'chat-old-1', title: '[Issue #70] 较早归档', status: 'closed', closedAt: '2026-12-06T00:00:00Z' },
    { id: 'chat-old-2', title: '[Issue #71] 最新归档', status: 'closed', closedAt: '2026-12-07T12:00:00Z' },
  ]

  const resArchived = partitionSessionWindows(open, archived, 'chat-old-2', 'proj-astmora')
  assert.equal(resArchived.mainWindow?.id, 'main')
  assert.deepEqual(resArchived.userWindows.map((w) => w.id), ['chat-manual-new', 'chat-manual-old'])
  assert.deepEqual(resArchived.manualWindows.map((w) => w.id), ['main', 'chat-manual-new', 'chat-manual-old'])
  // Running items first, then newest updatedAt descending
  assert.deepEqual(resArchived.activeSystemWindows.map((w) => w.id), ['chat-sys-run', 'chat-sys-idle'])
  assert.deepEqual(resArchived.groupWindows.map((w) => w.id), [
    'wecom-group-run',
    'group-lgrp_new',
    'group-lgrp_old',
  ])
  assert.deepEqual(resArchived.archivedList.map((w) => w.id), ['chat-old-2', 'chat-old-1'])
  assert.equal(resArchived.activeArchivedWindow?.id, 'chat-old-2')
  assert.equal(resArchived.activeMainChild, null)
  assert.equal(resArchived.activeGroupWindow, null)
  assert.equal(resArchived.activeUserWindow, null)

  const resGroup = partitionSessionWindows(open, archived, 'group-lgrp_new', 'proj-astmora')
  assert.equal(resGroup.activeGroupWindow?.id, 'group-lgrp_new')
  assert.equal(resGroup.activeMainChild, null)
  assert.equal(resGroup.activeUserWindow, null)
  assert.equal(resGroup.activeArchivedWindow, null)

  const resUser = partitionSessionWindows(open, archived, 'chat-manual-old', 'proj-astmora')
  assert.equal(resUser.activeUserWindow?.id, 'chat-manual-old')
  assert.equal(resUser.activeGroupWindow, null)
  assert.equal(resUser.activeMainChild, null)
  assert.equal(resUser.activeArchivedWindow, null)
})

test('TriadWindowHeaderBar defaults drawer closed and caps drawer height while preserving actions', () => {
  assert.match(triadSource, /const \[openPanel, setOpenPanel\] = useState<'lessons' \| 'runs' \| null>\(null\)/)
  assert.doesNotMatch(triadSource, /const \[lessonsOpen, setLessonsOpen\] = useState\(true\)/)
  assert.match(triadSource, /max-h-\[38vh\]/)
  assert.match(triadSource, /回滚上版经验/)
  assert.match(triadSource, /一键回滚/)
  assert.match(triadSource, /触发接力/)
})

test('LiveActivityStrip defaults multi-item drawer collapsed and avoids wrapping activity rows', () => {
  assert.match(activitySource, /const \[expanded, setExpanded\] = useState\(false\)/)
  assert.doesNotMatch(activitySource, /flex-wrap/)
  assert.match(activitySource, /<span>查看<\/span>/)
  assert.match(activitySource, /<span>\{stopping \? '停止中' : '停止'\}<\/span>/)
  assert.match(activitySource, /aria-expanded=\{expanded\}/)
})

test('messages screen uses 4-slot category dropdown switchers in main -> group -> user -> archived order', () => {
  assert.match(messagesSource, /formatCompactSessionLabel\(/)
  assert.match(messagesSource, /data-session=/)

  const barStart = messagesSource.indexOf('ref={desktopTabsMenuRef}')
  const barEnd = messagesSource.indexOf('aria-label="助理档案与提醒"', barStart)
  assert.ok(barStart !== -1 && barEnd > barStart)
  const barRegion = messagesSource.slice(barStart, barEnd)
  const mainPos = barRegion.indexOf('aria-label="主会话与系统窗口"')
  const groupPos = barRegion.indexOf('aria-label="群聊窗口"')
  const userPos = barRegion.indexOf('aria-label="用户会话"')
  const archivedPos = barRegion.indexOf('aria-label="归档窗口"')
  const plusPos = barRegion.indexOf('aria-label="新建会话"')
  assert.ok(
    mainPos !== -1 &&
      groupPos > mainPos &&
      userPos > groupPos &&
      archivedPos > userPos &&
      plusPos > archivedPos,
  )
  // Main dropdown no longer embeds an archived segmented sub-tab or "活跃窗口" header
  const mainMenuRegion = barRegion.slice(mainPos, groupPos)
  assert.doesNotMatch(mainMenuRegion, /归档窗口/)
  assert.doesNotMatch(mainMenuRegion, /活跃窗口/)
  // Main session pill and dropdown display the agent nickname (mainSessionLabel) rather than hardcoded 主会话
  assert.match(mainMenuRegion, /\{mainSessionLabel\}/)
  assert.doesNotMatch(mainMenuRegion, />主会话</)
})

test('desktop titlebar tab titles prioritize agent nickname via cleanAgentName', () => {
  const titlebarSource = readFileSync(
    new URL('./src/components/layout/desktop-titlebar.tsx', import.meta.url),
    'utf8',
  )
  assert.match(titlebarSource, /cleanAgentName\(a\)/)
})

test('shell no longer renders the top RemoteSpaceBanner strip', () => {
  const shellSource = readFileSync(new URL('./src/shell.tsx', import.meta.url), 'utf8')
  assert.doesNotMatch(shellSource, /<RemoteSpaceBanner\s*\/>/)
})

test('TriadHeaderStrip renders independent window tabs matching regular session tabs', () => {
  const stripStart = triadSource.indexOf('export function TriadHeaderStrip')
  const stripEnd = triadSource.indexOf('function phaseLabelZh')
  assert.ok(stripStart !== -1 && stripEnd > stripStart)
  const stripSource = triadSource.slice(stripStart, stripEnd)

  assert.match(stripSource, /className="flex shrink-0 items-center gap-1"/)
  assert.doesNotMatch(stripSource, /bg-muted\/40 p-0\.5/)
  assert.match(stripSource, /inline-flex h-7 flex-none items-center gap-1\.5 rounded-md px-2 text-\[12\.5px\]/)
  assert.match(stripSource, /bg-muted font-medium text-foreground ring-1 ring-border\/70/)
})

test('per-agent Evolution state machine lives in RightWorkbench without group-chat shell', () => {
  const workbenchSource = readFileSync(
    new URL('./src/components/right-workbench.tsx', import.meta.url),
    'utf8',
  )
  const groupPaneSource = readFileSync(
    new URL('./src/components/group-chat-pane.tsx', import.meta.url),
    'utf8',
  )
  assert.match(workbenchSource, /'evolution'/)
  assert.match(workbenchSource, /<AgentEvolutionPanel/)
  assert.match(triadSource, /export function AgentEvolutionPanel/)
  assert.doesNotMatch(messagesSource, /TriadGroupJumpButton/)
  assert.doesNotMatch(groupPaneSource, /StateMachineThreadFeed/)
  assert.doesNotMatch(groupPaneSource, /新建状态机协作群/)
})

test('hub fixed brain windows get 常驻脑 badges, pin in canonical order, and hide close X button', () => {
  assert.equal(isHubMindWindow({ id: 'mind-tactical' }), true)
  assert.equal(isHubMindWindow({ id: 'mind-ops' }), true)
  assert.equal(isHubMindWindow({ id: 'mind-strategy' }), true)
  assert.equal(isHubMindWindow({ id: 'main' }), false)
  assert.equal(isHubMindWindow({ id: 'chat-123' }), false)

  assert.deepEqual(formatCompactSessionLabel('统筹调度脑 · 短期计划与工单派发'), {
    badge: '常驻脑',
    text: '统筹调度脑 · 短期计划与工单派发',
    full: '统筹调度脑 · 短期计划与工单派发',
  })

  const open = [
    { id: 'main', title: '主会话', status: 'active', updatedAt: '2026-12-08T01:00:00Z' },
    { id: 'chat-manual', title: '手动会话', status: 'active', updatedAt: '2026-12-08T03:00:00Z' },
    { id: 'chat-sys', title: '[Task #9] 普通后台任务', status: 'running', updatedAt: '2026-12-08T05:00:00Z' },
    { id: 'mind-strategy', title: '战略反思脑 · 深度复盘与长期探索', status: 'active', updatedAt: '2026-12-08T02:00:00Z' },
    { id: 'mind-ops', title: '守门自愈脑 · 审批代决与故障自愈', status: 'active', updatedAt: '2026-12-08T02:30:00Z' },
    { id: 'mind-tactical', title: '统筹调度脑 · 短期计划与工单派发', status: 'active', updatedAt: '2026-12-08T01:30:00Z' },
  ]
  const part = partitionSessionWindows(open, [], 'mind-ops', 'intelligence-hub')
  assert.deepEqual(part.userWindows.map((w) => w.id), ['chat-manual'])
  assert.deepEqual(part.activeSystemWindows.map((w) => w.id), [
    'mind-tactical',
    'mind-ops',
    'mind-strategy',
    'chat-sys',
  ])
  assert.equal(part.activeMainChild?.item.id, 'mind-ops')
  assert.match(messagesSource, /!isHubMindWindow\(item\) && closing !== item\.id/)
})

test('mobile chat header exposes direct new-session button, displays active session title, and allows optional-title creation while busy', () => {
  const apiSource = readFileSync(new URL('./src/api.ts', import.meta.url), 'utf8')

  const phoneBarStart = messagesSource.indexOf('<PhoneBar')
  const phoneBarEnd = messagesSource.indexOf('<header className="hidden h-11', phoneBarStart)
  assert.ok(phoneBarStart !== -1 && phoneBarEnd > phoneBarStart)
  const phoneBarRegion = messagesSource.slice(phoneBarStart, phoneBarEnd)
  assert.match(phoneBarRegion, /!isMainSession && activeWindow\s*\?\s*windowLabel\(chatAgentId, activeWindow\)/)
  assert.match(phoneBarRegion, /aria-label="新建会话"/)
  assert.match(phoneBarRegion, /disabled=\{creating \|\| !selected\}/)
  assert.match(phoneBarRegion, /onClick=\{openCreateDialog\}/)

  const createFnStart = messagesSource.indexOf('function openCreateDialog()')
  const createFnEnd = messagesSource.indexOf('const confirmCloseWindow', createFnStart)
  assert.ok(createFnStart !== -1 && createFnEnd > createFnStart)
  const createFnRegion = messagesSource.slice(createFnStart, createFnEnd)
  assert.match(createFnRegion, /if \(!selected \|\| creating\) return/)
  assert.doesNotMatch(createFnRegion, /if \(!agentId \|\| !trimmedTitle \|\| creating\) return/)

  const switcherStart = messagesSource.indexOf('function SwitcherSheet(')
  const switcherRegion = messagesSource.slice(switcherStart)
  assert.match(switcherRegion, /<SheetTitle className="text-base font-medium">会话列表<\/SheetTitle>/)
  assert.match(switcherRegion, /<span>新建<\/span>/)
  assert.match(switcherRegion, /line-clamp-2/)

  assert.match(messagesSource, /placeholder="会话标题（选填）"/)
  assert.match(messagesSource, /createTitle\.trim\(\) \? '创建' : '直接新建'/)

  assert.match(apiSource, /explicitTitle \|\|\s*goalText \|\|/)
  assert.match(apiSource, /fallbackSessionTitle/)
  assert.match(apiSource, /\.\.\.\(cleanTitle \? \{ title: cleanTitle \} : \{\}\)/)
})
