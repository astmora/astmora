import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import { resolveKeepAliveRouteKey } from './src/lib/route-search.ts'
import {
  applyWorldRunEvent,
  buildDemoAssistantReply,
  buildInitialDemoMessages,
  createInitialWorldLiveTurn,
  latestLiveToolLabel,
  normalizeWorldSessionId,
  worldTurnKey,
} from './src/lib/world-chat-state.ts'
import {
  buildDemoWorldSnapshot,
  buildLiveWorldSnapshot,
  computeWorldBounds,
  makeWorkerBadge,
} from './src/lib/world-scene-model.ts'
import {
  getWorldTheme,
  WORLD_THEME_LIST,
} from './src/lib/world-themes.ts'

function assertNoOverlaps(snapshot) {
  for (let i = 0; i < snapshot.workers.length; i += 1) {
    for (let j = i + 1; j < snapshot.workers.length; j += 1) {
      const a = snapshot.workers[i]
      const b = snapshot.workers[j]
      const dist = Math.hypot(a.x - b.x, a.z - b.z)
      assert.ok(
        dist >= 2.0,
        `workers ${a.key} and ${b.key} overlap (dist=${dist.toFixed(2)})`,
      )
    }
  }
  for (let i = 0; i < snapshot.rooms.length; i += 1) {
    for (let j = i + 1; j < snapshot.rooms.length; j += 1) {
      const a = snapshot.rooms[i]
      const b = snapshot.rooms[j]
      const overlapX = Math.abs(a.x - b.x) < (a.width + b.width) / 2 - 0.01
      const overlapZ = Math.abs(a.z - b.z) < (a.depth + b.depth) / 2 - 0.01
      assert.equal(
        overlapX && overlapZ,
        false,
        `rooms ${a.id} and ${b.id} bounding boxes overlap`,
      )
    }
  }
}

test('makeWorkerBadge produces clean 2-char CJK or Latin abbreviations', () => {
  assert.equal(makeWorkerBadge('Astmora 负责人', 'proj-astmora'), 'AS')
  assert.equal(makeWorkerBadge('产品体验官', 'product-experience-officer'), '产品')
  assert.equal(makeWorkerBadge('proj-astmora', 'proj-astmora'), 'PA')
  assert.equal(makeWorkerBadge('', 'codex'), 'CO')
})

test('buildLiveWorldSnapshot partitions rooms, binds approvals, tags tool risks, and preserves non-overlapping geometry', () => {
  const snapshot = buildLiveWorldSnapshot({
    overview: {
      default_model: 'claude-sonnet-4-6',
      projects: [
        { slug: 'astmora', name: 'Astmora', open_issue_count: 5 },
        { slug: 'shop-app', name: '商城系统', open_issue_count: 2 },
      ],
      live_runs: [
        {
          id: 'run-1',
          project_slug: 'astmora',
          agent_id: 'proj-astmora',
          agent_name: '项目负责人',
          session_id: 'fork-1',
          title: '强推分支检查',
          last_tool: 'bash · git push --force origin main',
          last_tool_status: 'ok',
        },
        {
          id: 'run-2',
          project_slug: 'shop-app',
          agent_id: 'shop-dev',
          agent_name: '商城开发',
          session_id: 'main',
          title: '运行单测',
          last_tool: 'bash · cargo test',
          last_tool_status: 'ok',
        },
      ],
      agents: [
        {
          id: 'intelligence-hub',
          name: '核心中枢',
          category: 'hub',
          running: true,
          active_sessions: [{ id: 'brain-dispatch', goal: '交付调度' }],
        },
      ],
      evolution: { last_24h: { committed: 4 } },
      llm_health: { models: [{ total_24h: 320 }, { total_24h: 180 }] },
      activity_feed: [
        { id: 'ev-1', kind: 'issue_event', actor: '体验官', verb: '通过验收', title: '#88', tone: 'ok' },
      ],
    },
    agents: [
      { id: 'proj-astmora', name: '项目负责人', ownedProjects: ['astmora'] },
      { id: 'shop-dev', name: '商城开发', ownedProjects: ['shop-app'] },
      { id: 'idle-helper', name: '辅助研究员', ownedProjects: ['astmora'], status: 'idle' },
    ],
    approvals: [
      {
        id: 'appr-1',
        agent_id: 'proj-astmora',
        session_id: 'fork-1',
        tool_name: 'bash',
        risk: 'high',
        summary: 'git push --force origin main',
        reason: '需要确认强推',
      },
    ],
    devices: [],
  })

  assert.equal(snapshot.mode, 'live')
  assert.ok(snapshot.rooms.some((r) => r.id === 'hub-core'))
  assert.ok(snapshot.rooms.some((r) => r.id === 'astmora'))
  assert.ok(snapshot.rooms.some((r) => r.id === 'shop-app'))
  assert.ok(snapshot.racks.length >= 1, 'fallback local rack must exist when devices list is empty')

  const approvedWorker = snapshot.workers.find((w) => w.key === 'proj-astmora:fork-1')
  assert.ok(approvedWorker)
  assert.equal(approvedWorker.status, 'approval')
  assert.equal(approvedWorker.approval?.id, 'appr-1')
  assert.ok(approvedWorker.liveToolRisks?.some((r) => r.kind === 'git_history'))

  assert.equal(snapshot.telemetry.approvalCount, 1)
  assert.equal(snapshot.telemetry.evolutionCommitted24h, 4)
  assert.equal(snapshot.telemetry.totalModelCalls24h, 500)
  assert.ok(snapshot.links.length >= 2)
  assertNoOverlaps(snapshot)
})

test('buildDemoWorldSnapshot builds 3 rooms, 7 workers, 4 racks, and collision-free layout', () => {
  const demo = buildDemoWorldSnapshot()
  assert.equal(demo.mode, 'demo')
  assert.equal(demo.rooms.length, 3)
  assert.equal(demo.workers.length, 7)
  assert.equal(demo.racks.length, 4)
  assert.ok(demo.telemetry.approvalCount >= 2)
  assert.ok(demo.telemetry.workingCount >= 3)
  assert.ok(demo.feed.length >= 4)
  assertNoOverlaps(demo)
})

test('multi-room stress layout keeps all rooms and desks separated without overlaps', () => {
  const agents = Array.from({ length: 14 }, (_, idx) => ({
    id: `agent-${idx}`,
    name: `智能体 ${idx}`,
    ownedProjects: [`proj-${idx % 5}`],
    status: idx % 2 === 0 ? 'running' : 'idle',
  }))
  const devices = Array.from({ length: 6 }, (_, idx) => ({
    id: `dev-${idx}`,
    name: `node-${idx}`,
    online: idx % 3 !== 0,
    kind: 'server',
  }))
  const stress = buildLiveWorldSnapshot({ agents, devices })
  assert.equal(stress.rooms.length, 5)
  assert.equal(stress.workers.length, 14)
  assert.equal(stress.racks.length, 6)
  assertNoOverlaps(stress)
})

test('/world route is lazy-loaded, Keep-Alive aware, and isolated from non-world screens', () => {
  assert.equal(resolveKeepAliveRouteKey('/world'), '/world')
  assert.equal(resolveKeepAliveRouteKey('/world/demo'), '/world')

  const mainSource = readFileSync(new URL('./src/main.tsx', import.meta.url), 'utf8')
  const worldSource = readFileSync(new URL('./src/screens/world.tsx', import.meta.url), 'utf8')
  const messagesSource = readFileSync(new URL('./src/screens/messages.tsx', import.meta.url), 'utf8')

  assert.match(mainSource, /lazy(?:WithRecovery)?\(\(\) => import\('\.\/screens\/world'\)\)/)
  assert.match(mainSource, /path:\s*'\/world'/)
  assert.match(worldSource, /useIsTabActive\(\)/)
  assert.doesNotMatch(worldSource, /useSearch\(\{/)
  assert.doesNotMatch(messagesSource, /from\s+'three'/)
})

test('WORLD_THEME_LIST and getWorldTheme expose minimalist studio (default) and obsidian palettes cleanly', () => {
  assert.equal(WORLD_THEME_LIST.length, 2)
  assert.deepEqual(
    WORLD_THEME_LIST.map((t) => t.id),
    ['studio', 'obsidian'],
  )

  const studio = getWorldTheme('studio')
  const obsidian = getWorldTheme('obsidian')
  assert.equal(studio.isLight, true)
  assert.equal(obsidian.isLight, false)
  assert.equal(studio.bloomStrength, 0, 'daylight studio theme must disable bloom for crisp scale-model edges')
  assert.ok(obsidian.bloomThreshold >= 0.9, 'night obsidian theme must keep subtle high-threshold bloom')
  assert.equal(getWorldTheme('cyber').id, 'obsidian')
  assert.equal(getWorldTheme('non-existent').id, 'studio')
  assert.equal(getWorldTheme(null).id, 'studio')
})

test('buildLiveWorldSnapshot prunes 0-worker probe rooms and keeps calm zero links when idle', () => {
  const snapshot = buildLiveWorldSnapshot({
    overview: {
      projects: [
        { slug: 'astmora', name: 'Astmora', open_issue_count: 3 },
        { slug: 'gate72-live-probe', name: 'gate72-live-probe', open_issue_count: 0 },
        { slug: '69cdbe31ab5c', name: '冒烟-看板同步', open_issue_count: 0 },
      ],
      agents: [
        { id: 'intelligence-hub', name: '傻妞', category: 'meta', owned_projects: [] },
        { id: 'proj-astmora', name: 'Astmora 负责人', category: 'engineering', owned_projects: ['astmora'] },
      ],
    },
    devices: [{ id: 'home-server', name: 'home-server', online: true, kind: 'server' }],
  })

  assert.ok(snapshot.rooms.some((r) => r.id === 'hub-core'))
  assert.ok(snapshot.rooms.some((r) => r.id === 'astmora'))
  assert.equal(snapshot.rooms.some((r) => r.id === 'gate72-live-probe'), false)
  assert.equal(snapshot.rooms.some((r) => r.id === '69cdbe31ab5c'), false)
  assert.equal(snapshot.links.length, 0, 'idle live HQ must stay calm without spaghetti arcs')
  assertNoOverlaps(snapshot)
})

test('realistic 19-agent multi-room campus layout avoids overlaps and computes encompassing bounds', () => {
  const agents = [
    { id: 'intelligence-hub', name: '智能中枢', category: 'meta', ownedProjects: [] },
    { id: 'software-lead', name: '软件项目负责人', category: 'engineering', ownedProjects: [] },
    { id: 'comfyui-lead', name: 'ComfyUI 导演', category: 'media', ownedProjects: [] },
    { id: 'exp-astmora-link', name: 'Link 体验官', category: 'product', ownedProjects: ['astmora-link'] },
    { id: 'exp-nabe', name: 'Nabe 体验官', category: 'product', ownedProjects: ['nabe'] },
    { id: 'nabe-analyst', name: '纳贝分析师', category: 'data', ownedProjects: ['nabe'] },
    { id: 'oss-packaging', name: 'Packaging 专家', category: 'engineering', ownedProjects: ['oss-packaging'] },
    { id: 'oss-pluggy', name: 'Pluggy 专家', category: 'engineering', ownedProjects: ['oss-pluggy'] },
    { id: 'product-experience-officer', name: '产品体验官', category: 'product', ownedProjects: ['astmora'] },
    { id: 'proj-astmora', name: 'Astmora 负责人', category: 'engineering', ownedProjects: ['astmora'] },
    { id: 'proj-astmora-keyboard', name: 'Keyboard 负责人', category: 'engineering', ownedProjects: ['astmora-keyboard'] },
    { id: 'proj-astmora-link', name: 'Link 负责人', category: 'engineering', ownedProjects: ['astmora-link'] },
    { id: 'proj-astmora-router', name: 'Router 负责人', category: 'engineering', ownedProjects: ['astmora-router'] },
    { id: 'proj-click', name: 'Click 负责人', category: 'engineering', ownedProjects: ['click-coach-drill'] },
    { id: 'proj-harness', name: 'Harness 负责人', category: 'engineering', ownedProjects: ['harness-pk'] },
    { id: 'proj-myo', name: 'Myo 负责人', category: 'engineering', ownedProjects: ['myo'] },
    { id: 'proj-nabe', name: 'Nabe 负责人', category: 'engineering', ownedProjects: ['nabe'] },
    { id: 'proj-test-mall', name: '商城负责人', category: 'engineering', ownedProjects: ['test-mall'] },
    { id: 'zentao-admin', name: '禅道管理员', category: 'engineering', ownedProjects: [] },
  ]
  const snapshot = buildLiveWorldSnapshot({
    agents,
    devices: [
      { id: 'dev-1', name: 'home-server', online: true },
      { id: 'dev-2', name: 'prod-node', online: true },
    ],
  })

  assert.equal(snapshot.workers.length, 19)
  assert.ok(snapshot.rooms.length >= 10)
  assert.ok(snapshot.workers.every((w) => w.accessory))
  assertNoOverlaps(snapshot)

  const bounds = computeWorldBounds(snapshot)
  for (const room of snapshot.rooms) {
    assert.ok(bounds.minX <= room.x - room.width / 2 + 1e-6)
    assert.ok(bounds.maxX >= room.x + room.width / 2 - 1e-6)
    assert.ok(bounds.minZ <= room.z - room.depth / 2 + 1e-6)
    assert.ok(bounds.maxZ >= room.z + room.depth / 2 - 1e-6)
  }
})

test('Shaniu occupies central (0,0) hub-core exclusively and routes unowned agents to general-guild', () => {
  const snapshot = buildLiveWorldSnapshot({
    agents: [
      { id: 'intelligence-hub', name: '傻妞', category: 'meta', ownedProjects: [] },
      { id: 'software-lead', name: '软件项目负责人', category: 'engineering', ownedProjects: [] },
      { id: 'comfyui-lead', name: 'ComfyUI 导演', category: 'media', ownedProjects: [] },
      { id: 'proj-astmora', name: 'Astmora 负责人', category: 'engineering', ownedProjects: ['astmora'] },
    ],
    devices: [{ id: 'home-server', name: 'home-server', online: true }],
  })

  const hubRoom = snapshot.rooms.find((r) => r.id === 'hub-core')
  assert.ok(hubRoom)
  assert.equal(hubRoom.isHub, true)
  assert.equal(hubRoom.name, '傻妞 · 原初中枢')
  assert.equal(hubRoom.x, 0)
  assert.equal(hubRoom.z, 0)
  assert.equal(hubRoom.workerCount, 1)

  const shaniu = snapshot.workers.find((w) => w.agentId === 'intelligence-hub')
  assert.ok(shaniu)
  assert.equal(shaniu.roomId, 'hub-core')
  assert.equal(shaniu.isHubCommander, true)
  assert.equal(shaniu.x, 0)
  assert.ok(Math.abs(shaniu.z) <= 0.15)

  const guildRoom = snapshot.rooms.find((r) => r.id === 'general-guild')
  assert.ok(guildRoom, 'unowned non-hub agents must move into general-guild')
  assert.equal(guildRoom.workerCount, 2)
  assert.equal(snapshot.workers.find((w) => w.agentId === 'software-lead')?.roomId, 'general-guild')
  assert.equal(snapshot.workers.find((w) => w.agentId === 'comfyui-lead')?.roomId, 'general-guild')

  assert.equal(snapshot.links.length, 0)
  assertNoOverlaps(snapshot)
})

test('open front promenade sightline remains unobstructed in both demo and 19-agent live layouts', () => {
  const demo = buildDemoWorldSnapshot()
  const demoHub = demo.rooms.find((r) => r.id === 'hub-core')
  assert.ok(demoHub?.isHub)
  assert.equal(demoHub.x, 0)
  assert.equal(demoHub.z, 0)
  assert.ok(demo.workers.some((w) => w.isHubCommander && (w.badge === '中枢' || w.badge === '傻妞')))
  assertNoOverlaps(demo)

  const liveAgents = [
    { id: 'intelligence-hub', name: '傻妞', category: 'meta', ownedProjects: [] },
    ...Array.from({ length: 18 }, (_, i) => ({
      id: `agent-${i}`,
      name: `专席 ${i}`,
      category: 'engineering',
      ownedProjects: i < 2 ? [] : [`proj-${i % 10}`],
    })),
  ]
  const live = buildLiveWorldSnapshot({
    agents: liveAgents,
    devices: [{ id: 'dev-1', name: 'home-server', online: true }],
  })
  assertNoOverlaps(live)

  for (const room of [...demo.rooms, ...live.rooms]) {
    if (room.isHub || room.id === 'hub-core') continue
    if (room.z > 0) {
      assert.ok(
        Math.abs(room.x) >= room.width / 2 + 2.5,
        `satellite room ${room.id} (x=${room.x}, w=${room.width}) intrudes on the front promenade`,
      )
    }
  }
})

test('Digital World conducts direct conversations in-place without navigating away to /', () => {
  const worldSource = readFileSync(new URL('./src/screens/world.tsx', import.meta.url), 'utf8')
  const drawerSource = readFileSync(
    new URL('./src/components/world/world-chat-drawer.tsx', import.meta.url),
    'utf8',
  )

  assert.doesNotMatch(worldSource, /useNavigate/)
  assert.doesNotMatch(worldSource, /进入完整会话/)
  assert.doesNotMatch(worldSource, /navigate\(\{/)
  assert.match(worldSource, /<WorldChatDrawer/)

  assert.doesNotMatch(drawerSource, /useNavigate/)
  assert.doesNotMatch(drawerSource, /进入完整会话/)
  assert.match(drawerSource, /loadJournal/)
  assert.match(drawerSource, /ChatMarkdownBody/)
  assert.match(drawerSource, /SingleApprovalCard/)
  assert.match(drawerSource, /SingleChoiceCard/)
  assert.match(drawerSource, /steerChat/)
  assert.match(drawerSource, /openWindow/)
})

test('world-chat-state reduces real RunEvent stream events accurately', () => {
  assert.equal(normalizeWorldSessionId('intelligence-hub', 'user:intelligence-hub'), 'main')
  assert.equal(normalizeWorldSessionId('intelligence-hub', ''), 'main')
  assert.equal(normalizeWorldSessionId('intelligence-hub', 'fork-1'), 'fork-1')
  assert.equal(worldTurnKey('proj-astmora', 'user:proj-astmora'), 'proj-astmora::main')

  let turn = createInitialWorldLiveTurn({
    agentId: 'proj-astmora',
    sessionId: 'main',
    workerKey: 'proj-astmora:main',
    workerName: 'Astmora 负责人',
    userText: '帮我看下构建状态',
    startedAt: '2026-12-14T12:00:00.000Z',
  })

  assert.equal(turn.streaming, true)
  assert.equal(latestLiveToolLabel(turn), 'chat · 连接中')

  turn = applyWorldRunEvent(turn, { event: 'thinking', text: '先检查工作区' }).turn
  assert.equal(turn.thinking, '先检查工作区')
  assert.equal(turn.statusText, '正在思考…')

  const startedTool = applyWorldRunEvent(turn, {
    event: 'tools_started',
    calls: [{ call_id: 'c1', name: 'mcp__astmora-core__bash', detail: 'pnpm build' }],
  })
  turn = startedTool.turn
  assert.equal(turn.tools.length, 1)
  assert.equal(turn.tools[0].name, 'bash')
  assert.equal(turn.tools[0].status, 'running')
  assert.equal(latestLiveToolLabel(turn), 'bash · pnpm build')
  assert.equal(startedTool.feedItem?.category, 'tool')

  turn = applyWorldRunEvent(turn, {
    event: 'tool_output_delta',
    call_id: 'c1',
    name: 'bash',
    delta: 'dist built in 1.2s\n',
  }).turn
  assert.match(turn.tools[0].output, /dist built/)

  turn = applyWorldRunEvent(turn, {
    event: 'tool_finished',
    call_id: 'c1',
    name: 'bash',
    ok: true,
  }).turn
  assert.equal(turn.tools[0].status, 'ok')

  turn = applyWorldRunEvent(turn, { event: 'answer_delta', text: '构建已通过，' }).turn
  turn = applyWorldRunEvent(turn, { event: 'answer_delta', text: '没有报错。' }).turn
  assert.equal(turn.answer, '构建已通过，没有报错。')
  assert.equal(latestLiveToolLabel(turn), 'chat · 正在回复')

  const done = applyWorldRunEvent(turn, {
    event: 'finished',
    content: '构建已通过，没有报错。',
  })
  turn = done.turn
  assert.equal(turn.streaming, false)
  assert.equal(turn.statusText, '')
  assert.equal(latestLiveToolLabel(turn), undefined)
  assert.equal(done.feedItem?.category, 'chat')
  assert.match(done.feedItem?.text ?? '', /构建已通过/)

  const errTurn = applyWorldRunEvent(
    createInitialWorldLiveTurn({
      agentId: 'proj-astmora',
      sessionId: 'main',
      workerKey: 'proj-astmora:main',
      workerName: 'Astmora 负责人',
      userText: '测试错误',
    }),
    { event: 'error', message: '模型超时' },
  )
  assert.equal(errTurn.turn.streaming, false)
  assert.equal(errTurn.turn.error, '模型超时')
  assert.equal(errTurn.feedItem?.tone, 'danger')
})

test('demo direct conversation helpers generate contextual seed and replies', () => {
  const demo = buildDemoWorldSnapshot()
  const hub = demo.workers.find((w) => w.isHubCommander)
  const approvalWorker = demo.workers.find((w) => w.status === 'approval')
  assert.ok(hub)
  assert.ok(approvalWorker)

  const hubSeed = buildInitialDemoMessages(hub)
  assert.equal(hubSeed.length, 1)
  assert.equal(hubSeed[0].role, 'assistant')
  assert.match(hubSeed[0].text, /无需离开数字世界/)

  const apprSeed = buildInitialDemoMessages(approvalWorker)
  assert.equal(apprSeed.length, 1)
  assert.match(apprSeed[0].text, /审批/)

  const reply = buildDemoAssistantReply(hub, '帮我总结今天的推进进展')
  assert.match(reply, /帮我总结今天的推进进展/)
})
