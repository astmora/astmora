import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  buildFlatWindowTabs,
  classifySystemInjectedMessage,
  formatCompactSessionLabel,
  isGroupChatWindow,
  isHubMindWindow,
  isSystemCreatedWindow,
} from './src/lib/chat-chrome.ts'

const messagesSource = readFileSync(new URL('./src/screens/messages.tsx', import.meta.url), 'utf8')
const desktopTabsMenuSource = readFileSync(
  new URL('./src/screens/messages/desktop-tabs-menu.tsx', import.meta.url),
  'utf8',
)
const gatekeeperDialogSource = readFileSync(
  new URL('./src/components/home/hub-gatekeeper-dialog.tsx', import.meta.url),
  'utf8',
)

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
  assert.equal(
    isSystemCreatedWindow({ id: 'job-job_123-a1', title: '后台任务' }, 'intelligence-hub'),
    true,
  )
})

test('HubGatekeeperDialog exposes back-brain evolution patrol, proposals, and rollback', () => {
  assert.match(gatekeeperDialogSource, /export function openHubConsole/)
  assert.match(gatekeeperDialogSource, /export function GlobalHubConsoleController/)
  assert.match(gatekeeperDialogSource, /getAutonomyOverview/)
  assert.match(gatekeeperDialogSource, /triggerBackbrainPatrol/)
  assert.match(gatekeeperDialogSource, /approveEvolutionProposal/)
  assert.match(gatekeeperDialogSource, /dismissEvolutionProposal/)
  assert.match(gatekeeperDialogSource, /triggerAutonomyEvolution/)
  assert.match(gatekeeperDialogSource, /rollbackAutonomyGene/)
  assert.match(gatekeeperDialogSource, /pollFeedbackGroup/)
  assert.match(gatekeeperDialogSource, /feedback_group_enabled/)
  assert.match(gatekeeperDialogSource, /feedback_group_id/)
  assert.match(gatekeeperDialogSource, /记忆与经验进化（客户端模式）/)
  assert.match(gatekeeperDialogSource, /跨端问题反馈群/)
  assert.match(gatekeeperDialogSource, /立即巡检建单/)
  assert.match(gatekeeperDialogSource, /hubDisplayName/)
  assert.match(gatekeeperDialogSource, /检查一次/)
  assert.match(gatekeeperDialogSource, /待你确认的优化建议/)
  assert.match(gatekeeperDialogSource, /查看证据与行动方案/)
})

test('messages screen tiles open top-level windows flat and folds children under their parent tab', () => {
  assert.match(messagesSource, /buildFlatWindowTabs\(/)
  assert.match(messagesSource, /formatCompactSessionLabel\(/)
  assert.match(messagesSource, /data-session=/)

  const barStart = messagesSource.indexOf('ref={desktopTabsMenuRef}')
  const barEnd = messagesSource.indexOf('aria-label="助理档案与提醒"', barStart)
  assert.ok(barStart !== -1 && barEnd > barStart)
  const barRegion = messagesSource.slice(barStart, barEnd)
  const flatTabsPos = barRegion.indexOf('tabs.map((tab)')
  const archivedPos = barRegion.indexOf('aria-label="归档窗口"')
  const plusPos = barRegion.indexOf('aria-label="新建会话"')
  assert.ok(flatTabsPos !== -1 && archivedPos > flatTabsPos && plusPos > archivedPos)
  assert.doesNotMatch(barRegion, /aria-label="主会话与系统窗口"/)
  assert.match(desktopTabsMenuSource, /aria-label="子窗口列表"/)
  assert.match(barRegion, /text: mainSessionLabel/)
  assert.match(barRegion, /\{parentCompact\.text\}/)
  assert.doesNotMatch(barRegion, />主会话</)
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

test('RightWorkbench no longer exposes per-agent Evolution tab (unified in Hub)', () => {
  const workbenchSource = readFileSync(
    new URL('./src/components/right-workbench.tsx', import.meta.url),
    'utf8',
  )
  const groupPaneSource = readFileSync(
    new URL('./src/components/group-chat-pane.tsx', import.meta.url),
    'utf8',
  )
  assert.doesNotMatch(workbenchSource, /'evolution'/)
  assert.doesNotMatch(workbenchSource, /<AgentEvolutionPanel/)
  assert.doesNotMatch(messagesSource, /打开复盘状态机/)
  assert.doesNotMatch(messagesSource, /TriadGroupJumpButton/)
  assert.doesNotMatch(groupPaneSource, /StateMachineThreadFeed/)
  assert.doesNotMatch(groupPaneSource, /新建状态机协作群/)
})

test('hub fixed back brain window stays pinned and hides close X button', () => {
  assert.equal(isHubMindWindow({ id: 'brain-ops' }), true)
  assert.equal(isHubMindWindow({ id: 'brain-research' }), false)
  assert.equal(isHubMindWindow({ id: 'brain-dispatch' }), false)
  assert.equal(isHubMindWindow({ id: 'brain-action' }), false)
  assert.equal(isHubMindWindow({ id: 'brain-forge' }), false)
  assert.equal(isHubMindWindow({ id: 'main' }), false)
  assert.equal(isHubMindWindow({ id: 'chat-123' }), false)

  assert.equal(
    classifySystemInjectedMessage('[主脑调度指令 · `dir_1`]\n标题：测试\n目标：调研')?.badge,
    '任务派发',
  )
  assert.equal(
    classifySystemInjectedMessage('[事件 · 执行脑回报汇总]\n以下 1 项待汇报')?.badge,
    '后台任务汇报',
  )
  const digestSingle = classifySystemInjectedMessage(
    '[事件 · 执行脑回报汇总]\n以下 1 项后台执行脑结果待你向主人消化汇报：\n- [后台 · failed] **系统异常自动自愈巡检** (`dir_abc123`)\n  执行失败：model not found: <default>',
  )
  assert.equal(digestSingle?.badge, '后台任务汇报')
  assert.equal(digestSingle?.preview, '[后台 · failed] 系统异常自动自愈巡检')
  const digestBatch = classifySystemInjectedMessage(
    '[事件 · 执行脑回报汇总]\n以下 5 项后台执行脑结果待你向主人消化汇报：\n- [后台 · done] **添加项目负责人** (`dir_xyz789`)\n- [后台 · done] **巡检完成** (`dir_xyz790`)',
  )
  assert.equal(digestBatch?.badge, '后台任务汇报')
  assert.equal(digestBatch?.preview, '[后台 · done] 添加项目负责人 等 5 项')
  const wakeMeta = classifySystemInjectedMessage(
    '[Scheduled Wake · 一次性定时唤醒 · 2026-12-15 22:22:19 +08:00 · id=sched_729fd7fb78]\n兜底检查任务状态。',
  )
  assert.equal(wakeMeta?.badge, '定时任务触发')
  assert.equal(wakeMeta?.preview, '兜底检查任务状态。')

  assert.match(desktopTabsMenuSource, /!isHubMindWindow\(item\) && closing !== item\.id/)
})

test('buildFlatWindowTabs tiles top-level windows (incl. brain-ops) flat and folds child windows under their parent tab', () => {
  const open = [
    { id: 'main', title: '主会话', status: 'active', updatedAt: '2026-12-11T01:00:00Z' },
    {
      id: 'chat-a',
      title: '前端研发会话',
      status: 'active',
      updatedAt: '2026-12-11T03:00:00Z',
    },
    {
      id: 'group-1',
      title: '群聊接待主窗口 · 开发群',
      status: 'running',
      updatedAt: '2026-12-11T02:00:00Z',
    },
    {
      id: 'wecom-group-2',
      title: '企业微信 · group:ops',
      status: 'active',
      updatedAt: '2026-12-11T02:30:00Z',
    },
    {
      id: 'brain-ops',
      title: '后台',
      status: 'active',
      parentSessionId: 'main',
      sessionKind: 'background',
      updatedAt: '2026-12-11T01:30:00Z',
    },
    {
      id: 'bg-evolve-proposer-1',
      title: 'Autonomy Evolution Proposer',
      status: 'running',
      parentSessionId: 'main',
      sessionKind: 'background',
      updatedAt: '2026-12-11T04:15:00Z',
    },
    {
      id: 'job-job_abc-a1',
      title: '后台队列任务',
      status: 'running',
      parentSessionId: 'main',
      sessionKind: 'background',
      updatedAt: '2026-12-11T04:14:00Z',
    },
    {
      id: 'fork-back',
      title: '后台并发调研分支',
      status: 'running',
      parentSessionId: 'brain-ops',
      sessionKind: 'fork',
      updatedAt: '2026-12-11T04:12:00Z',
    },
    {
      id: 'fork-main',
      title: '调研主会话上下文',
      status: 'running',
      parentSessionId: 'main',
      sessionKind: 'fork',
      updatedAt: '2026-12-11T04:00:00Z',
    },
    {
      id: 'fork-chat-1',
      title: '前端子分支 1',
      status: 'active',
      parentSessionId: 'chat-a',
      sessionKind: 'fork',
      updatedAt: '2026-12-11T04:10:00Z',
    },
    {
      id: 'fork-chat-nested',
      title: '嵌套孙分支',
      status: 'running',
      parentSessionId: 'fork-chat-1',
      sessionKind: 'fork',
      updatedAt: '2026-12-11T04:20:00Z',
    },
    {
      id: 'fork-group-1',
      title: '群聊分叉诊断',
      status: 'active',
      parentSessionId: 'group-1',
      sessionKind: 'fork',
      updatedAt: '2026-12-11T04:05:00Z',
    },
    {
      id: 'fork-orphan',
      title: '父已关闭的孤立分支',
      status: 'active',
      parentSessionId: 'closed-parent',
      sessionKind: 'fork',
      updatedAt: '2026-12-11T01:40:00Z',
    },
  ]
  const archived = [
    { id: 'closed-parent', title: '已关闭父会话', status: 'closed', closedAt: '2026-12-11T01:00:00Z' },
  ]

  const res = buildFlatWindowTabs(open, archived, 'fork-chat-nested', 'intelligence-hub')

  // Default: `brain-ops` (and its folded bg/job/fork children) stays hidden from the top tab bar
  // while the user is chatting in normal windows.
  assert.deepEqual(
    res.tabs.map((t) => t.window.id),
    ['main', 'group-1', 'chat-a', 'wecom-group-2', 'fork-orphan'],
  )
  assert.equal(res.tabs[0].isMain, true)
  assert.equal(res.tabs[0].isBackBrain, false)
  assert.deepEqual(
    res.tabs[0].children.map((c) => `${c.item.id}@${c.depth}`),
    ['fork-main@1'],
  )
  assert.equal(res.tabs[0].runningChildCount, 1)

  assert.equal(res.backBrainTab?.isBackBrain, true)
  assert.deepEqual(
    res.backBrainTab?.children.map((c) => `${c.item.id}@${c.depth}`),
    ['bg-evolve-proposer-1@1', 'job-job_abc-a1@1', 'fork-back@1'],
  )
  assert.equal(res.backBrainTab?.runningChildCount, 3)

  // When actively inspecting `brain-ops` or one of its children, the tab appears right after `main`.
  const inspectingBackBrain = buildFlatWindowTabs(open, archived, 'brain-ops', 'intelligence-hub')
  assert.deepEqual(
    inspectingBackBrain.tabs.map((t) => t.window.id),
    ['main', 'brain-ops', 'group-1', 'chat-a', 'wecom-group-2', 'fork-orphan'],
  )
  assert.equal(inspectingBackBrain.tabs[1].isBackBrain, true)
  const inspectingBackChild = buildFlatWindowTabs(open, archived, 'fork-back', 'intelligence-hub')
  assert.equal(inspectingBackChild.tabs[1].window.id, 'brain-ops')
  assert.equal(inspectingBackChild.tabs[1].activeChild?.item.id, 'fork-back')

  assert.match(desktopTabsMenuSource, /清理空闲/)

  const groupTab = res.tabs.find((t) => t.window.id === 'group-1')
  assert.deepEqual(
    groupTab?.children.map((c) => `${c.item.id}@${c.depth}`),
    ['fork-group-1@1'],
  )

  const chatTab = res.tabs.find((t) => t.window.id === 'chat-a')
  assert.deepEqual(
    chatTab?.children.map((c) => `${c.item.id}@${c.depth}`),
    ['fork-chat-1@1', 'fork-chat-nested@2'],
  )
  assert.equal(chatTab?.activeChild?.item.id, 'fork-chat-nested')
  assert.equal(chatTab?.runningChildCount, 1)
  assert.equal(res.archivedList.length, 1)
  assert.equal(res.activeArchivedWindow, null)
})

test('mobile chat header exposes direct new-session button, displays active session title, and allows optional-title creation while busy', () => {
  const apiSource =
    readFileSync(new URL('./src/api/agents.ts', import.meta.url), 'utf8') +
    '\n' +
    readFileSync(new URL('./src/api/types.ts', import.meta.url), 'utf8')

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

  const switcherSource = readFileSync(
    new URL('./src/screens/messages/switcher-sheet.tsx', import.meta.url),
    'utf8',
  )
  const switcherStart = switcherSource.indexOf('export function SwitcherSheet(')
  const switcherRegion = switcherSource.slice(switcherStart)
  assert.match(switcherRegion, /<SheetTitle className="text-base font-medium">会话列表<\/SheetTitle>/)
  assert.match(switcherRegion, /<span>新建<\/span>/)
  assert.match(switcherRegion, /line-clamp-2/)

  assert.match(messagesSource, /placeholder="会话标题（选填）"/)
  assert.match(messagesSource, /createTitle\.trim\(\) \? '创建' : '直接新建'/)

  assert.match(apiSource, /explicitTitle \|\|\s*goalText \|\|/)
  assert.match(apiSource, /fallbackSessionTitle/)
  assert.match(apiSource, /\.\.\.\(cleanTitle \? \{ title: cleanTitle \} : \{\}\)/)
})

test('messages screen no longer renders the top LiveActivityStrip banner', () => {
  assert.doesNotMatch(messagesSource, /<LiveActivityStrip\b/)
})

test('chat composer no longer renders plugin shortcut buttons inline', () => {
  assert.doesNotMatch(messagesSource, /collectPluginComposerActions/)
  assert.doesNotMatch(messagesSource, /composer-plugin:/)
})

test('HubBrainsFloatingPill shares single-brain activity across chat windows and scopes non-chat windows to activeSessionId', () => {
  const pillSource = readFileSync(
    new URL('./src/components/home/hub-brains-pill.tsx', import.meta.url),
    'utf8',
  )
  assert.match(pillSource, /function forkBelongsToSession/)
  assert.match(pillSource, /isMainSession\s*=/)
  assert.match(pillSource, /isPrimaryBrainSession\s*=\s*normalizedSession === 'brain-ops'/)
  assert.match(pillSource, /isChatWindow\s*=/)
  assert.match(pillSource, /parent_session_id/)
  assert.match(pillSource, /const scopedForks = isChatWindow\s*\?\s*allForks\s*:\s*allForks\.filter/)
  assert.match(pillSource, /const scopedBrains = isChatWindow \? allBrains : \[\]/)
  assert.doesNotMatch(pillSource, /data\?\.active_count/)
})
