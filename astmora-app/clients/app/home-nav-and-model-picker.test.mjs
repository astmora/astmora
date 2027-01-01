import assert from 'node:assert/strict'
import { existsSync, readFileSync } from 'node:fs'
import test from 'node:test'

import { migrateStoredTabLocation } from './src/lib/settings-tabs.ts'
import { parseSystemHandoverCard } from './src/lib/chat-chrome.ts'
import { extractQuickDirectives } from './src/lib/quick-directives.ts'

import {
  acpActiveModelSummary,
  acpDefaultModeValue,
  acpModelOptions,
  acpPermissionOptions,
  acpProviderOptions,
  formatModelEngineButtonSummary,
  isRemoteAcpDevice,
} from './src/lib/model-engine.ts'

const read = (rel) => readFileSync(new URL(rel, import.meta.url), 'utf8')

test('model-engine helpers summarize API, shared API, local ACP, and cross-device ACP accurately', () => {
  assert.equal(isRemoteAcpDevice(''), false)
  assert.equal(isRemoteAcpDevice('local'), false)
  assert.equal(isRemoteAcpDevice('server'), false)
  assert.equal(isRemoteAcpDevice('node-mac'), true)

  const acpAgents = [
    {
      id: 'antigravity',
      name: 'Antigravity',
      available: true,
      currentMode: 'default',
      currentModel: 'gemini-4-neon-high',
      modes: [
        { id: 'default', name: 'Default' },
        { id: 'plan', name: 'Plan' },
      ],
      models: [
        { id: 'gemini-4-neon-high', name: 'Gemini Neon (High)' },
        { id: 'gemini-4-neon-xhigh', name: 'Gemini Neon (XHigh)' },
      ],
    },
    {
      id: 'codex',
      name: 'Codex',
      available: false,
      currentMode: '',
      currentModel: '',
      modes: [],
      models: [],
    },
  ]

  assert.deepEqual(acpProviderOptions('', acpAgents), [['antigravity', 'Antigravity']])
  assert.deepEqual(acpProviderOptions('codex', acpAgents), [
    ['antigravity', 'Antigravity'],
    ['codex', 'Codex（未安装）'],
  ])
  assert.equal(acpDefaultModeValue('antigravity', acpAgents), 'default')
  assert.deepEqual(acpPermissionOptions('antigravity', acpAgents), [
    ['default', 'Default'],
    ['plan', 'Plan'],
  ])
  assert.equal(
    acpActiveModelSummary('gemini-4-neon-xhigh', 'antigravity', acpAgents),
    'Gemini Neon (XHigh)',
  )
  assert.equal(acpActiveModelSummary('', 'antigravity', acpAgents), 'Gemini Neon (High)')
  assert.equal(acpModelOptions('', 'antigravity', acpAgents)[0][1], '默认 (Gemini Neon (High))')

  // Plain API model
  const apiRes = formatModelEngineButtonSummary({
    model: 'MiniMax-M4',
    apiProviders: [{ id: 'astmora-official', name: '官方渠道', vendor: '', models: ['MiniMax-M4'] }],
    acpAgent: '',
    acpModel: '',
    acpDevice: '',
    acpAgents,
    clients: [],
  })
  assert.deepEqual(apiRes, {
    label: 'MiniMax-M4',
    title: '模型与引擎 · MiniMax-M4',
    isAcp: false,
    isSharedOrRemote: false,
  })

  // Shared API model
  const sharedRes = formatModelEngineButtonSummary({
    model: 'share~peer1~prov~claude-opus-5-5',
    apiModels: [
      {
        id: 'share~peer1~prov~claude-opus-5-5',
        providerId: 'share.peer1',
        upstreamModel: 'claude-opus-5-5',
        protocol: 'openai_chat',
        contextTokens: 200_000,
        vendor: 'anthropic',
      },
    ],
    apiProviders: [
      {
        id: 'share.peer1',
        name: 'MacStudio · 算力分享',
        vendor: '',
        models: ['share~peer1~prov~claude-opus-5-5'],
      },
    ],
    acpAgent: '',
    acpModel: '',
    acpDevice: '',
    acpAgents,
    clients: [],
  })
  assert.equal(sharedRes.label, 'claude-opus-5-5 · MacStudio')
  assert.equal(sharedRes.isSharedOrRemote, true)

  // Cross-device ACP compute share
  const crossRes = formatModelEngineButtonSummary({
    model: 'glm-5.3',
    apiProviders: [],
    acpAgent: 'antigravity',
    acpModel: 'gemini-4-neon-xhigh',
    acpDevice: 'node-mac',
    acpAgents,
    agentDevice: 'node-linux',
    clients: [
      { id: 'node-mac', name: 'MacBook', online: true, acpAgents: [] },
      { id: 'node-linux', name: 'Linux工作站', online: true, acpAgents: [] },
    ],
  })
  assert.equal(crossRes.label, 'Gemini Neon (XHigh) · MacBook → Linux工作站')
  assert.equal(crossRes.isAcp, true)
  assert.equal(crossRes.isSharedOrRemote, true)
})

test('HomeLauncher shares ModelEngineDialog with Messages without the old 14-model cap', () => {
  const home = read('./src/screens/home.tsx')
  const messages =
    read('./src/screens/messages.tsx') + '\n' + read('./src/screens/messages/composer.tsx')
  const dialog = read('./src/components/model-engine-dialog.tsx')

  assert.match(home, /<ModelEngineDialog/)
  assert.match(home, /formatModelEngineButtonSummary/)
  assert.match(home, /saveWindowAcp/)
  assert.doesNotMatch(home, /\.slice\(0,\s*14\)/)
  assert.doesNotMatch(home, /模型引擎/)

  assert.match(messages, /<ModelEngineDialog/)
  assert.match(messages, /formatModelEngineButtonSummary/)

  assert.match(dialog, /groupModelsByPrefix/)
  assert.match(dialog, /API 渠道/)
  assert.match(dialog, /ACP 提供商/)
  assert.match(dialog, /搜索模型…/)
})

test('Command Center and Messages are unified onto / with a single conversation sidebar and /home redirect', () => {
  const sidebar = read('./src/components/layout/app-sidebar.tsx')
  const shell = read('./src/shell.tsx')
  const messages =
    read('./src/screens/messages.tsx') +
    '\n' +
    read('./src/screens/messages/roster-sidebar.tsx')
  const home = read('./src/screens/home.tsx')
  const main = read('./src/main.tsx')

  // Duplicate HomeConversationRail is removed
  assert.equal(existsSync(new URL('./src/components/home/conversation-rail.tsx', import.meta.url)), false)
  assert.doesNotMatch(shell, /HomeConversationRail/)

  // Single unified top-level conversation entry in AppSidebar (no separate /home icon)
  assert.doesNotMatch(sidebar, /to="\/home"/)
  assert.match(sidebar, /to="\/"[\s\S]*?active=\{messagesActive\}[\s\S]*?icon=\{MessageSquare\}/)
  assert.doesNotMatch(sidebar, /经典消息工作台/)

  // Unified Messages screen renders HomeLauncher directly when no conversation is selected
  assert.match(messages, /<HomeLauncher\b/)
  assert.match(messages, /指挥台 · 新发起/)
  assert.match(messages, /中枢主脑/)
  assert.match(messages, /专家与项目/)
  assert.match(messages, /服务通知/)
  assert.match(messages, /buildAgentDirectoryEntries/)
  assert.match(messages, /latestPreviewSessionOf/)
  assert.match(messages, /previews(?:Map|\.data)\?\.\[entry\.agentId\]/)
  assert.match(messages, /latestMessageText/)
  assert.match(home, /export function HomeLauncher/)
  assert.match(home, /展开会话栏/)
  assert.doesNotMatch(home, /消息工作台/)

  // Shell delegates sidebar toggle cleanly to unified / roster
  assert.match(shell, /messagesRosterOpen/)
  assert.match(shell, /astmora:toggle-roster/)
  assert.doesNotMatch(shell, /astmora:open-home-rail/)

  // Legacy /home redirects cleanly into unified / preserving agent/window/group params
  assert.match(main, /path:\s*'\/home'[\s\S]*?beforeLoad:[\s\S]*?throw redirect\(\{/)
  assert.deepEqual(migrateStoredTabLocation('/home', {}), { pathname: '/', search: {} })
  assert.deepEqual(migrateStoredTabLocation('/home', { group: 'grp_1' }), {
    pathname: '/',
    search: { agent: 'group:grp_1' },
  })
  assert.deepEqual(migrateStoredTabLocation('/home', { agent: 'coder', window: 'w2' }), {
    pathname: '/',
    search: { agent: 'coder', window: 'w2' },
  })
  assert.deepEqual(migrateStoredTabLocation('/home', { agent: 'coder', window: 'main' }), {
    pathname: '/',
    search: { agent: 'coder' },
  })
})

test('P0/P1 cockpit craft: handover cards strip internal IDs, sidebar groups active/interrupted runs, and workbench/statusbar avoid duplication', () => {
  const handover = parseSystemHandoverCard({
    badge: '后台任务汇报',
    preview:
      '[proj-astmora:brain-ops · done] [Astmora 项目负责人 · 后脑直派] 反馈修复 [fb_8b34741b7ab5]: 重算雷达信号合并',
  })
  assert.deepEqual(handover, {
    badge: '后台任务汇报',
    status: 'done',
    statusLabel: '已完成',
    actor: 'Astmora 项目负责人',
    title: '反馈修复：重算雷达信号合并',
  })

  const failedHandover = parseSystemHandoverCard({
    badge: '后台任务汇报',
    preview: '[后台 · failed] 系统异常自动自愈巡检',
  })
  assert.equal(failedHandover.status, 'failed')
  assert.equal(failedHandover.statusLabel, '执行异常')
  assert.equal(failedHandover.actor, '后台执行')
  assert.equal(failedHandover.title, '系统异常自动自愈巡检')

  const messages =
    read('./src/screens/messages.tsx') +
    '\n' +
    read('./src/screens/messages/roster-sidebar.tsx') +
    '\n' +
    read('./src/screens/messages/composer.tsx') +
    '\n' +
    read('./src/screens/messages/thread-line.tsx')
  const workbench = read('./src/components/right-workbench.tsx')
  const statusbar = read('./src/components/layout/desktop-statusbar.tsx')

  assert.match(messages, /parseSystemHandoverCard/)
  assert.match(messages, /一键续跑/)
  assert.match(messages, /进行中 · \{activeExpertEntries\.length\}/)
  assert.match(messages, /hasTopStamp=\{Boolean\(stamp\)\}/)
  assert.match(messages, /tone=\{securityMode === 'danger_full_access' \? 'warning' : 'plain'\}/)
  assert.match(messages, /max-w-\[840px\]/)
  assert.match(workbench, /SECONDARY_TAB_ITEMS/)
  assert.match(workbench, /max-w-\[min\(46vw,calc\(100vw-340px\)\)\]/)
  assert.match(statusbar, /快捷视图/)
  assert.match(statusbar, /pageCtx\.pathname !== '\/'/)
})

test('P2 executive cockpit: extractQuickDirectives, LiveSwarmPill, and HubMissionControl are wired cleanly', () => {
  // Real screenshot message 1: schedule / dispatch invitation
  const dispatchChips = extractQuickDirectives(
    '两件小事：那条提案还没排期；你要是想处理这两件，跟我说一声，我就安排下去；正在改的代码我不会碰。',
  )
  assert.equal(dispatchChips.length, 3)
  assert.equal(dispatchChips[0].id, 'dispatch-now')
  assert.equal(dispatchChips[0].tone, 'primary')

  // Real screenshot message 2: hotfix applied, main untouched
  const patchChips = extractQuickDirectives(
    '老板~ 资讯台那笔坑已经修好了。补丁已在运行实例生效（重启过插件），主线和远端都没动。',
  )
  assert.equal(patchChips.length, 3)
  assert.equal(patchChips[0].kind, 'open-changes')

  // Real screenshot message 3: pending confirmation items
  const pendingChips = extractQuickDirectives(
    '剩下要跑的测试和后台巡检我盯着，有拿不准的我先留着待确认，不擅自碰你在改的代码。',
  )
  assert.equal(pendingChips.length, 2)
  assert.equal(pendingChips[0].id, 'list-pending')

  // Plain informational message produces zero noise chips
  assert.deepEqual(
    extractQuickDirectives('今天深圳多云，最高温度 21 度，出门记得带件薄外套。'),
    [],
  )

  // Messages with explicit action-card fences do not duplicate chips
  assert.deepEqual(
    extractQuickDirectives('跟我说一声我就安排下去\n```action-card\n{"title":"x"}\n```'),
    [],
  )

  const messages =
    read('./src/screens/messages.tsx') +
    '\n' +
    read('./src/screens/messages/thread-line.tsx') +
    '\n' +
    read('./src/screens/messages/workbench-panel.tsx')
  const swarmPill = read('./src/components/chat/live-swarm-pill.tsx')
  const missionControl = read('./src/components/chat/hub-mission-control.tsx')

  assert.match(messages, /<LiveSwarmPill\b/)
  assert.match(messages, /<HubMissionControl\b/)
  assert.match(messages, /<QuickDirectiveBar\b/)
  assert.match(swarmPill, /多智能体实时态势/)
  assert.match(swarmPill, /data-native-overlay="menu"/)
  assert.match(missionControl, /指挥态势/)
  assert.match(missionControl, /一键续跑/)
  assert.match(missionControl, /openDecisionModal/)
})
