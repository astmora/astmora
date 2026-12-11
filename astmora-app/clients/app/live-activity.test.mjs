import assert from 'node:assert/strict'
import { test } from 'node:test'

import {
  describeLiveTool,
  formatCompletedToolSummary,
  formatLiveToolHeadline,
  formatLiveToolPreview,
  isSearchToolName,
  summarizeStepsActivity,
} from './src/lib/live-activity.ts'
import { foldLive, liveThinkingStep } from './src/lib/resumed-run.ts'

test('isSearchToolName classifies search tools cleanly and excludes replace/edit tools', () => {
  assert.equal(isSearchToolName('web_search'), true)
  assert.equal(isSearchToolName('system_grep'), true)
  assert.equal(isSearchToolName('glob'), true)
  assert.equal(isSearchToolName('knowledge_search'), true)
  assert.equal(isSearchToolName('mcp__docs__code_search'), true)
  assert.equal(isSearchToolName('read_file'), false)
  assert.equal(isSearchToolName('bash'), false)
  assert.equal(isSearchToolName('search_and_replace'), false)
})

test('formatLiveToolPreview builds single-line JSON preview and redacts sensitive fields', () => {
  const preview = formatLiveToolPreview('read_file', {
    variant: 'ReadFile',
    target_file: 'D:\\work\\develop\\code\\miyi\\file.rs',
    api_key: 'sk-super-secret',
  })
  assert.match(preview, /^read_file \{/)
  assert.ok(preview.includes('"target_file"'))
  assert.ok(!preview.includes('sk-super-secret'))
  assert.ok(preview.includes('"***"'))

  assert.equal(formatLiveToolPreview('bash', {}), 'bash')
  assert.equal(formatLiveToolPreview('read_file', undefined, 'src/app.ts'), 'read_file src/app.ts')
})

test('formatLiveToolHeadline and formatCompletedToolSummary cover all combinations', () => {
  assert.equal(formatLiveToolHeadline(6, 9), '正在进行 6 次搜索 和 正在使用 9 个工具')
  assert.equal(formatLiveToolHeadline(6, 9, { compact: true }), '正在进行 6 次搜索 · 使用 9 个工具')
  assert.equal(formatLiveToolHeadline(3, 0), '正在进行 3 次搜索')
  assert.equal(formatLiveToolHeadline(0, 4), '正在使用 4 个工具')
  assert.equal(formatLiveToolHeadline(0, 0), '')
  assert.equal(
    formatLiveToolHeadline(2, 5, { suffix: 'MacBook' }),
    '正在进行 2 次搜索 和 正在使用 5 个工具 · MacBook',
  )

  assert.equal(formatCompletedToolSummary(6, 9), '已完成 6 次搜索 · 9 个工具')
  assert.equal(formatCompletedToolSummary(2, 0), '已完成 2 次搜索')
  assert.equal(formatCompletedToolSummary(0, 3), '已使用 3 个工具')
  assert.equal(formatCompletedToolSummary(0, 0), '')
})

test('foldLive + summarizeStepsActivity reconstructs counts and latest preview across a turn', () => {
  let steps = [liveThinkingStep('live-think', '先定位代码')]
  steps = foldLive(steps, {
    event: 'tools_started',
    calls: [
      { call_id: 'c1', name: 'grep', detail: '搜索 agent_typing', arguments: { pattern: 'agent_typing' } },
      { call_id: 'c2', name: 'glob', detail: '匹配 *.rs', arguments: { pattern: '**/*.rs' } },
    ],
  })
  steps = foldLive(steps, {
    event: 'tool_finished',
    call_id: 'c1',
    name: 'grep',
    detail: '搜索 agent_typing',
    output: 'groups.rs:2161',
    ok: true,
  })
  steps = foldLive(steps, {
    event: 'tools_started',
    calls: [
      {
        call_id: 'c3',
        name: 'read_file',
        detail: '读取 groups.rs',
        arguments: { variant: 'ReadFile', target_file: 'astmora-app/server/src/groups.rs' },
      },
    ],
  })

  const summary = summarizeStepsActivity(steps)
  assert.equal(summary.searchCount, 2)
  assert.equal(summary.toolCount, 1)
  assert.equal(summary.latestToolName, 'read_file')
  assert.ok(summary.latestToolPreview?.startsWith('read_file '))
  assert.ok(summary.latestToolPreview?.includes('groups.rs'))
})

test('describeLiveTool maps built-in tools and falls back cleanly', () => {
  assert.equal(describeLiveTool('bash'), '正在运行终端命令')
  assert.equal(describeLiveTool('system_read'), '正在读取文件')
  assert.equal(describeLiveTool('custom_x'), '正在执行 custom_x')
  assert.equal(describeLiveTool(), '后台处理中')
})
