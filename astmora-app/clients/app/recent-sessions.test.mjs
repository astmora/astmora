import assert from 'node:assert/strict'
import test from 'node:test'

import {
  buildAgentDirectoryEntries,
  buildFocusedConversationBuckets,
  formatRelativeSessionTime,
  isCleanHumanSessionWindow,
  selectCleanRecentSessions,
} from './src/lib/recent-sessions.ts'

test('isCleanHumanSessionWindow rejects background, review, wecom, group, and benchmark noise', () => {
  assert.equal(
    isCleanHumanSessionWindow({ id: 'chat-123', title: '排查日志', status: 'active' }, 'intelligence-hub'),
    true,
  )
  assert.equal(
    isCleanHumanSessionWindow({ id: 'main', title: '主会话', status: 'active' }, 'intelligence-hub'),
    true,
  )

  // Closed window
  assert.equal(
    isCleanHumanSessionWindow(
      { id: 'chat-old', title: '旧会话', status: 'closed', closedAt: '2026-12-26T00:00:00Z' },
      'intelligence-hub',
    ),
    false,
  )

  // Background / hub mind
  assert.equal(
    isCleanHumanSessionWindow(
      { id: 'brain-ops', title: '后台', sessionKind: 'background', windowType: '后台' },
      'intelligence-hub',
    ),
    false,
  )

  // Internal review / guardian / builder / coach
  assert.equal(
    isCleanHumanSessionWindow(
      { id: 'review', title: '审校 · 提案与最终复核', sessionKind: 'review' },
      'proj-astmora',
    ),
    false,
  )
  assert.equal(
    isCleanHumanSessionWindow(
      { id: 'guardian', title: '守门 · 风险拦截与把关', sessionKind: 'review' },
      'proj-astmora',
    ),
    false,
  )

  // External IM channel bridges
  assert.equal(
    isCleanHumanSessionWindow(
      {
        id: 'wecom-product-selector-user-13538064793',
        title: '企业微信(选品报价助手) · user:13538064793',
      },
      'product-selector',
    ),
    false,
  )
  assert.equal(
    isCleanHumanSessionWindow(
      {
        id: 'wecom-group-wrhoJq',
        title: '企业微信 · group:wrhoJq',
      },
      'nabe-analyst',
    ),
    false,
  )

  // Group reception
  assert.equal(
    isCleanHumanSessionWindow(
      { id: 'group-lgrp_123', title: '群聊接待主窗口 · 测试商城开发群' },
      'proj-astmora',
    ),
    false,
  )

  // Automated benchmarks & plan deduction
  assert.equal(
    isCleanHumanSessionWindow(
      { id: 'chat-bench1', title: '[bench-B] fix-b-7745c7' },
      'proj-test-mall',
    ),
    false,
  )
  assert.equal(
    isCleanHumanSessionWindow(
      { id: 'chat-proof1', title: '[live-proof-2] user correction' },
      'proj-test-mall',
    ),
    false,
  )
  assert.equal(
    isCleanHumanSessionWindow(
      { id: 'chat-plan1', title: '[Plan Deduction] 主动推演与计划编排 (astmora)' },
      'product-experience-officer',
    ),
    false,
  )
})

test('selectCleanRecentSessions keeps only human chat threads and running sessions, sorted cleanly', () => {
  const agents = [
    {
      id: 'intelligence-hub',
      nickname: '傻妞',
      windows: [
        { id: 'main', title: '主会话', status: 'active', updatedAt: '2026-12-27T05:56:00Z' },
        { id: 'brain-ops', title: '后台', status: 'active', sessionKind: 'background', updatedAt: '2026-12-27T09:08:00Z' },
        { id: 'chat-a', title: '你好', status: 'active', updatedAt: '2026-12-27T08:00:00Z' },
        { id: 'chat-b', title: '排查帧率', status: 'running', updatedAt: '2026-12-27T07:00:00Z' },
      ],
    },
    {
      id: 'product-selector',
      nickname: '智能选品报价助手',
      windows: [
        { id: 'main', title: '主会话', status: 'active', updatedAt: '2026-12-27T09:05:00Z' },
        {
          id: 'wecom-product-selector-user-13538064793',
          title: '企业微信(选品报价助手) · user:13538064793',
          status: 'active',
          updatedAt: '2026-12-27T09:09:00Z',
        },
      ],
    },
    {
      id: 'proj-nabe',
      nickname: 'Nabe 项目负责人',
      windows: [
        { id: 'main', title: '主会话', status: 'active', updatedAt: '2026-12-27T08:30:00Z' },
        { id: 'chat-nabe', title: 'AI 生成用例 · Nabe', status: 'active', updatedAt: '2026-12-27T08:15:00Z' },
      ],
    },
  ]

  const list = selectCleanRecentSessions(agents)
  assert.deepEqual(
    list.map((x) => `${x.agentId}:${x.windowId}:${x.title}:${x.running}`),
    [
      'intelligence-hub:chat-b:排查帧率:true',
      'proj-nabe:chat-nabe:AI 生成用例 · Nabe:false',
      'intelligence-hub:chat-a:你好:false',
    ],
  )
})

test('selectCleanRecentSessions falls back to intelligence-hub main when no explicit threads exist', () => {
  const list = selectCleanRecentSessions([
    {
      id: 'intelligence-hub',
      nickname: '傻妞',
      windows: [{ id: 'main', title: '主会话', status: 'active', updatedAt: '2026-12-27T08:00:00Z' }],
    },
    {
      id: 'proj-astmora',
      nickname: 'Astmora 负责人',
      windows: [{ id: 'main', title: '主会话', status: 'active', updatedAt: '2026-12-27T08:30:00Z' }],
    },
  ])
  assert.equal(list.length, 1)
  assert.equal(list[0].agentId, 'intelligence-hub')
  assert.equal(list[0].windowId, '')
  assert.equal(list[0].closable, false)
})

test('formatRelativeSessionTime renders compact Chinese relative labels', () => {
  const now = Date.parse('2026-12-27T09:10:00Z')
  assert.equal(formatRelativeSessionTime('2026-12-27T09:09:30Z', now), '刚刚')
  assert.equal(formatRelativeSessionTime('2026-12-27T08:55:00Z', now), '15分钟前')
  assert.equal(formatRelativeSessionTime('2026-12-27T06:10:00Z', now), '3小时前')
  assert.equal(formatRelativeSessionTime('2026-12-26T08:00:00Z', now), '昨天')
  assert.equal(formatRelativeSessionTime('2026-12-24T08:00:00Z', now), '3天前')
  assert.equal(formatRelativeSessionTime('2026-12-07T08:00:00Z', now), '12月7日')
})

test('buildFocusedConversationBuckets separates hub vs active expert threads and supports includeSystem & pending flags', () => {
  const agents = [
    {
      id: 'intelligence-hub',
      nickname: '傻妞',
      windows: [
        { id: 'main', title: '主会话', status: 'active', updatedAt: '2026-12-27T05:00:00Z' },
        { id: 'brain-ops', title: '后台', status: 'active', sessionKind: 'background', updatedAt: '2026-12-27T09:05:00Z' },
        { id: 'chat-h1', title: '整理桌面架构', status: 'active', updatedAt: '2026-12-27T09:00:00Z' },
      ],
    },
    {
      id: 'proj-astmora',
      nickname: 'Astmora',
      windows: [
        { id: 'main', title: '主会话', status: 'active', updatedAt: '2026-12-27T08:00:00Z' },
        { id: 'chat-a1', title: '回归测试', status: 'running', updatedAt: '2026-12-27T07:00:00Z' },
      ],
    },
    {
      id: 'nabe-analyst',
      nickname: '纳贝',
      windows: [
        { id: 'main', title: '主会话', status: 'active', updatedAt: '2026-12-27T08:00:00Z' },
        { id: 'chat-n1', title: '报表导出确认', status: 'active', updatedAt: '2026-12-27T06:00:00Z' },
        { id: 'wecom-group-1', title: '企业微信 · group:abc', status: 'active', updatedAt: '2026-12-27T09:08:00Z' },
      ],
    },
  ]

  const clean = buildFocusedConversationBuckets(agents, {
    pendingSessionKeys: new Set(['nabe-analyst::chat-n1']),
  })
  assert.equal(clean.hubAgentId, 'intelligence-hub')
  assert.equal(clean.hubLabel, '傻妞')
  assert.equal(clean.totalAgents, 3)
  assert.deepEqual(
    clean.hubThreads.map((t) => t.title),
    ['整理桌面架构'],
  )
  assert.deepEqual(
    clean.expertThreads.map((t) => `${t.title}:${t.running}:${t.pendingDecision}`),
    ['回归测试:true:false', '报表导出确认:false:true'],
  )

  const withSystem = buildFocusedConversationBuckets(agents, { includeSystem: true })
  assert.ok(withSystem.hubThreads.some((t) => t.windowId === 'brain-ops' && t.isSystem === true))
  assert.ok(withSystem.expertThreads.some((t) => t.windowId === 'wecom-group-1' && t.isSystem === true))
})

test('buildAgentDirectoryEntries centers agents as primary subjects with multi-window lists', () => {
  const agents = [
    {
      id: 'intelligence-hub',
      nickname: '傻妞',
      roleName: '中枢',
      updatedAt: '2026-12-27T08:00:00Z',
      windows: [
        { id: 'main', title: '主会话', status: 'active', updatedAt: '2026-12-27T07:00:00Z' },
        { id: 'chat-h1', title: '桌面架构', status: 'active', updatedAt: '2026-12-27T09:00:00Z' },
        { id: 'brain-ops', title: '后台', status: 'active', sessionKind: 'background', updatedAt: '2026-12-27T09:05:00Z' },
      ],
    },
    {
      id: 'proj-myo',
      nickname: 'Myo 负责人',
      roleName: '研发',
      updatedAt: '2026-12-27T06:00:00Z',
      windows: [{ id: 'main', title: '主会话', status: 'active', updatedAt: '2026-12-27T06:00:00Z' }],
    },
    {
      id: 'proj-astmora',
      nickname: 'Astmora 负责人',
      roleName: '研发',
      updatedAt: '2026-12-27T05:00:00Z',
      windows: [
        { id: 'main', title: '主会话', status: 'active', updatedAt: '2026-12-27T05:00:00Z' },
        { id: 'chat-a1', title: '回归修复', status: 'running', updatedAt: '2026-12-27T08:30:00Z' },
      ],
    },
    {
      id: 'nabe-analyst',
      nickname: '纳贝数据专家',
      roleName: '分析',
      updatedAt: '2026-12-27T04:00:00Z',
      windows: [
        { id: 'main', title: '主会话', status: 'active', updatedAt: '2026-12-27T04:00:00Z' },
        { id: 'chat-n1', title: '审批报表', status: 'active', updatedAt: '2026-12-27T07:30:00Z' },
      ],
    },
  ]

  const dir = buildAgentDirectoryEntries(agents, {
    pendingSessionKeys: new Set(['nabe-analyst::chat-n1']),
  })
  assert.equal(dir.totalAgents, 4)
  assert.equal(dir.hubEntry?.agentId, 'intelligence-hub')
  assert.equal(dir.hubEntry?.openWindowCount, 2)
  assert.deepEqual(
    dir.hubEntry?.windows.map((w) => w.title),
    ['主会话', '桌面架构'],
  )
  // Running first -> pending decision next -> most recently updated
  assert.deepEqual(
    dir.expertEntries.map((e) => e.agentId),
    ['proj-astmora', 'nabe-analyst', 'proj-myo'],
  )
  assert.equal(dir.expertEntries[0].running, true)
  assert.equal(dir.expertEntries[1].pendingDecision, true)

  // Search matches either agent name or window title
  const byWin = buildAgentDirectoryEntries(agents, { query: '回归' })
  assert.equal(byWin.hubEntry, null)
  assert.deepEqual(
    byWin.expertEntries.map((e) => e.agentId),
    ['proj-astmora'],
  )

  // includeSystem exposes background windows
  const withSys = buildAgentDirectoryEntries(agents, { includeSystem: true })
  assert.equal(withSys.hubEntry?.openWindowCount, 3)
  assert.ok(withSys.hubEntry?.windows.some((w) => w.windowId === 'brain-ops' && w.isSystem))

  // Archived specialist agents are excluded from totalAgents when includeArchived is false
  const withArchived = buildAgentDirectoryEntries([
    ...agents,
    { id: 'old-agent', nickname: '历史归档', archived: true, windows: [] },
  ])
  assert.equal(withArchived.totalAgents, 4)
  assert.equal(withArchived.expertEntries.length, 3)
})
