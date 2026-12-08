import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

// 源码契约测试（#72 写侧活跃态降级复核闸门 · 用户裁决「人工路径一律豁免，
// 闸门只拦智能体」）：不启动浏览器，静态断言前端两条人工路径显式带
// allow_demote=true，且服务端防回归测试组在位（智能体路径被拦 + 审计留痕
// 在 router.rs 单测里覆盖，见 update_skips_stale_demotion_of_active_task）。

const panelSource = readFileSync(
  new URL('./src/components/projects/TaskDetailPanel.tsx', import.meta.url),
  'utf8',
)
const boardSource = readFileSync(
  new URL('./src/components/projects/ProjectBoardView.tsx', import.meta.url),
  'utf8',
)
const apiSource = readFileSync(
  new URL('./src/lib/project-api.ts', import.meta.url),
  'utf8',
)
const routerSource = readFileSync(
  new URL('../../server/src/projects/router.rs', import.meta.url),
  'utf8',
)

test('TaskDetailPanel 状态下拉降级前弹确认并恒带 allow_demote=true（人工已复核）', () => {
  // 活跃态降级先确认（防误操作）；确认后按 #72 用户裁决「人工路径一律豁免」
  // 恒带 allow_demote=true（闸门只拦智能体）——源码即终态，测试对齐之。
  assert.ok(panelSource.includes('needsConfirm'), '降级需先确认')
  assert.ok(
    panelSource.includes('allow_demote: true'),
    '确认后的请求须恒带 allow_demote=true（人工路径一律豁免）',
  )
})

test('ProjectBoardView 拖拽换列显式带 allow_demote=true（人工拖拽视为已实时复核）', () => {
  assert.ok(
    boardSource.includes('allowDemote: true'),
    '拖拽请求须显式带 allowDemote: true',
  )
  assert.ok(
    boardSource.includes('allow_demote: true'),
    '批量移动请求须显式带 allow_demote: true',
  )
  assert.ok(
    boardSource.includes('人工拖拽视为已实时复核'),
    'UI 提示须写明人工拖拽=已实时复核口径',
  )
})

test('project-api 层透传 allow_demote 字段（update / reorder / batch 三路）', () => {
  assert.ok(
    apiSource.includes('allow_demote: boolean'),
    'updateProjectTaskApi body 类型须含 allow_demote',
  )
  assert.ok(
    apiSource.includes('allow_demote: opts?.allowDemote ?? false'),
    'reorderProjectTasksApi 须透传 allow_demote',
  )
  assert.ok(
    /allow_demote\?: boolean/.test(apiSource),
    'batchProjectTasksApi body 须含可选 allow_demote',
  )
})

test('服务端防回归在位：智能体无 opt-in 降级被拦 + update_skipped_stale 留痕（不可放宽）', () => {
  assert.ok(
    routerSource.includes('fn update_skips_stale_demotion_of_active_task'),
    '智能体路径被拦的防回归单测必须在位',
  )
  assert.ok(
    routerSource.includes('verb == "update_skipped_stale"'),
    '拒绝必须记 update_skipped_stale 审计事件',
  )
  assert.ok(
    routerSource.includes('fn update_allows_explicit_demote_optin_and_handler_self_demotion'),
    'opt-in 放行用例必须在位',
  )
  assert.ok(
    routerSource.includes('fn reorder_and_batch_move_respect_active_demotion_gate'),
    '拖拽/批量移动统一闸门用例必须在位',
  )
})
