import assert from 'node:assert/strict'
import test from 'node:test'

import {
  active,
  canonicalProjectSlug,
  classifyFlowColumn,
  computeSystemHealth,
  formatDurationMs,
  inProject,
  isSyntheticFixtureIssue,
  kindGroup,
  kindText,
  laneLabel,
  matches,
  projectMonogram,
  projectName,
  sourceLabel,
  statusText,
  UNBOUND,
} from './src/lib/work-issues.ts'

function issue(overrides = {}) {
  return {
    id: 13,
    kind: 'problem',
    status: 'duplicate',
    title: '[UI复测#3] 问题',
    detail: '',
    project: 'projects/astmora',
    source: 'user',
    windowId: '',
    handler: 'proj-astmora',
    note: '',
    duplicateOf: null,
    blockedBy: null,
    createdAt: '2026-12-06T08:08:10Z',
    ...overrides,
  }
}

test('maps kinds and statuses to Chinese labels, unknown values fall back to 其他', () => {
  assert.equal(kindText('requirement'), '需求')
  assert.equal(kindText('problem'), '问题')
  assert.equal(kindText('optimization'), '优化')
  assert.equal(kindText('bug'), '问题')
  assert.equal(kindText('feature'), '需求')
  assert.equal(kindText('weird-kind'), '其他')

  assert.equal(statusText('backlog'), '规划池')
  assert.equal(statusText('open'), '待分派')
  assert.equal(statusText('handling'), '执行中')
  assert.equal(statusText('review'), '待验收')
  assert.equal(statusText('reviewing'), '待验收')
  assert.equal(statusText('duplicate'), '重复')
  assert.equal(statusText('blocked'), '被挡住')
  assert.equal(statusText('weird-status'), '其他')
})

test('groups legacy bug/feature kinds into the filter buckets users see', () => {
  assert.equal(kindGroup('requirement'), 'requirement')
  assert.equal(kindGroup('feature'), 'requirement')
  assert.equal(kindGroup('problem'), 'problem')
  assert.equal(kindGroup('bug'), 'problem')
  assert.equal(kindGroup('optimization'), 'optimization')
  assert.equal(kindGroup('mystery'), 'other')
})

test('only open, handling, and review count as in-flight so backlog and closed items never vanish', () => {
  assert.equal(active('backlog'), false)
  assert.equal(active('open'), true)
  assert.equal(active('handling'), true)
  assert.equal(active('review'), true)
  assert.equal(active('reviewing'), true)
  assert.equal(active('done'), false)
  assert.equal(active('duplicate'), false)
  assert.equal(active('blocked'), false)
  assert.equal(active('dismissed'), false)
})

test('normalizes project paths and sources for display', () => {
  assert.equal(projectName('projects/astmora'), 'astmora')
  assert.equal(projectName('astmora'), 'astmora')
  assert.equal(sourceLabel('user'), '你')
  assert.equal(sourceLabel('product-experience-officer'), 'product-experience-officer')
  assert.equal(sourceLabel(''), '未知')
})

test('filters by project including the unbound bucket', () => {
  const bound = issue()
  const unbound = issue({ id: 14, project: '' })
  assert.equal(inProject(bound, ''), true)
  assert.equal(inProject(bound, 'astmora'), true)
  assert.equal(inProject(bound, 'other'), false)
  assert.equal(inProject(unbound, UNBOUND), true)
  assert.equal(inProject(bound, UNBOUND), false)
})

test('filters by kind group and search needle together', () => {
  const item = issue()
  assert.equal(matches(item, '', 'problem', ''), true)
  assert.equal(matches(item, '', 'requirement', ''), false)
  assert.equal(matches(item, 'astmora', 'problem', '复测'), true)
  assert.equal(matches(item, 'nope', 'problem', '复测'), false)
})

test('searching by the displayed #id form finds the issue itself', () => {
  const item = issue({ id: 13, note: '', title: '[UI复测#3] 问题' })
  // 列表里编号展示成「#13」，搜索框提示可以按编号搜，两种写法都必须命中。
  assert.equal(matches(item, '', '', '#13'), true)
  assert.equal(matches(item, '', '', '13'), true)
  // 不能因为别处出现过「#13」就漏掉自己。
  assert.equal(matches(issue({ id: 3, note: '关联单 #13 已收口' }), '', '', '#13'), true)
  assert.equal(matches(issue({ id: 3, note: '关联单 #13 已收口' }), '', '', '#3'), true)
  assert.equal(matches(issue({ id: 3, note: '' }), '', '', '#13'), false)
})

test('searching by the displayed relation text finds duplicates and blocked items', () => {
  assert.equal(matches(issue({ id: 9, duplicateOf: 7 }), '', '', '#7'), true)
  assert.equal(matches(issue({ id: 9, duplicateOf: 7 }), '', '', '与 #7 重复'), true)
  assert.equal(matches(issue({ id: 9, blockedBy: 7 }), '', '', '被 #7 挡住'), true)
  assert.equal(matches(issue({ id: 9, duplicateOf: null, blockedBy: null }), '', '', '#7'), false)
})

test('needle matching stays case-insensitive across title, note and handler', () => {
  const item = issue({ note: '已接单排查实现', handler: 'proj-astmora' })
  assert.equal(matches(item, '', '', '已接单'), true)
  assert.equal(matches(item, '', '', 'PROJ-ASTMORA'), true)
  assert.equal(matches(item, '', '', '不存在的词'), false)
})

test('classifies Vibe Kanban flow columns accurately across backlog, todo, engineering, review, and done', () => {
  assert.equal(classifyFlowColumn({ status: 'backlog', handler: '' }), 'todo')
  assert.equal(classifyFlowColumn({ status: 'open', handler: '' }), 'todo')
  assert.equal(classifyFlowColumn({ status: 'review', handler: 'proj-nabe' }), 'in_review')
  assert.equal(classifyFlowColumn({ status: 'reviewing', handler: 'proj-nabe' }), 'in_review')
  assert.equal(
    classifyFlowColumn({ status: 'handling', handler: 'proj-astmora' }, { handler_category: 'engineering' }),
    'in_progress',
  )
  assert.equal(
    classifyFlowColumn(
      { status: 'handling', handler: 'product-experience-officer' },
      { handler_category: 'product' },
    ),
    'in_review',
  )
  assert.equal(classifyFlowColumn({ status: 'handling', handler: 'product-experience-officer' }), 'in_review')
  assert.equal(classifyFlowColumn({ status: 'done', handler: 'product-experience-officer' }), 'done')
  assert.equal(classifyFlowColumn({ status: 'blocked', handler: 'proj-astmora' }), 'done')
})

test('canonicalizes project slugs and computes clean monograms', () => {
  assert.equal(canonicalProjectSlug('projects/astmora'), 'astmora')
  assert.equal(canonicalProjectSlug('Astmora Keyboard'), 'astmora-keyboard')
  assert.equal(canonicalProjectSlug('Nabe'), 'nabe')
  assert.equal(inProject(issue({ project: 'projects/astmora' }), 'Astmora'), true)
  assert.equal(inProject(issue({ project: 'Astmora Keyboard' }), 'astmora-keyboard'), true)
  assert.equal(projectMonogram('Astmora Keyboard'), 'AK')
  assert.equal(projectMonogram('Nabe'), 'NA')
  assert.equal(projectMonogram('顶级 Harness PK'), '顶')
})

test('detects synthetic fixture issues and formats lane labels and durations', () => {
  assert.equal(isSyntheticFixtureIssue('[#15 验收夹具] 被挡条目'), true)
  assert.equal(isSyntheticFixtureIssue('[UI复测#3] 问题'), true)
  assert.equal(isSyntheticFixtureIssue('[M1-E2] 设置页在受限 Tauri 上下文报错'), false)
  assert.equal(laneLabel('android'), 'Android')
  assert.equal(laneLabel('web'), 'Web 前端')
  assert.equal(formatDurationMs(420), '420ms')
  assert.equal(formatDurationMs(3250), '3.3s')
})

test('computes global runtime health including stalled queue and degraded model alerts', () => {
  const base = {
    ok: true,
    generated_at: '',
    default_model: 'glm-5.3',
    runtime: {
      draining: false,
      active_turns: 0,
      active_forks: 0,
      active_background_jobs: 0,
      inflight_compacts: 0,
      idle_for_upgrade: true,
      panic_count: 0,
      pid: 1,
      version: '0.1.0',
      git_sha: 'abc',
      started_at: '',
    },
    autonomy: {
      max_parallel_engineering: 3,
      max_parallel_product: 2,
      target_pipeline_depth: 3,
      plan_deduction_cooldown_secs: 600,
      draining: false,
      active_lanes: [],
      queued_issues: [],
      active_pipeline_count: 0,
      needs_plan_deduction: true,
    },
    agents: [],
    issue_runtime: {},
    llm_health: { models: [] },
    triad: { last_24h: { promoted: 0, dropped: 0, noop: 0, running: 0, aborted: 0 }, recent_runs: [] },
    background: { compacts: { total_24h: 0, failed_24h: 0, recent: [] }, schedules: [], notices: { unread_count: 0, items: [] } },
    activity_feed: [],
  }

  assert.equal(computeSystemHealth(base).level, 'idle')
  assert.equal(
    computeSystemHealth({
      ...base,
      autonomy: {
        ...base.autonomy,
        queued_issues: [{ id: 4, status: 'handling', lane: 'android', handler: 'proj-astmora', active_session: false, title: 'x' }],
      },
    }).level,
    'stalled',
  )
  assert.equal(
    computeSystemHealth({
      ...base,
      llm_health: {
        models: [
          {
            model_id: 'MiniMax-M4',
            total_1h: 5,
            ok_1h: 0,
            error_1h: 5,
            total_24h: 5,
            ok_24h: 0,
            error_24h: 5,
            avg_latency_ms_1h: null,
            degraded: true,
            last_error: '2056',
            last_error_at: '',
            last_ok_at: null,
          },
        ],
      },
    }).level,
    'degraded',
  )
  assert.equal(
    computeSystemHealth({
      ...base,
      runtime: { ...base.runtime, draining: true },
    }).level,
    'draining',
  )
})
