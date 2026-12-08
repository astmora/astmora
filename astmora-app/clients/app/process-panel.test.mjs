import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import { parseActivityCommand } from './src/lib/process-step.ts'

const boardPaneSource = readFileSync(
  new URL('./src/components/chat-board-pane.tsx', import.meta.url),
  'utf8',
)
const messagesSource = readFileSync(
  new URL('./src/screens/messages.tsx', import.meta.url),
  'utf8',
)

test('parseActivityCommand extracts clean 1-line preview for thinking steps', () => {
  const empty = parseActivityCommand('', {
    thinking: true,
    failed: false,
    body: '   \n\n  ',
  })
  assert.equal(empty.kind, 'think')
  assert.equal(empty.label, '思考')
  assert.equal(empty.detail, '')

  const multiline = parseActivityCommand('', {
    thinking: true,
    failed: false,
    body: [
      '### 第一步分析',
      '- 先检查 `chat-board-pane.tsx` 状态面板结构',
      '> **正在核对** `RunProcessBody` 自动展开抖动原因',
    ].join('\n'),
  })
  assert.equal(multiline.kind, 'think')
  assert.equal(multiline.detail, '正在核对 RunProcessBody 自动展开抖动原因')

  const longLine = '字'.repeat(150)
  const truncated = parseActivityCommand('', {
    thinking: true,
    failed: false,
    body: longLine,
  })
  assert.equal(truncated.detail.length, 120)
  assert.ok(truncated.detail.endsWith('…'))
})

test('ProcessBoardSplit stays fixed open with inline context strip and manual-only refresh', () => {
  for (const forbidden of [
    'PROCESS_TASKS_COLLAPSED_KEY',
    '展开状态面板',
    '折叠为单行',
    'showContextDetails',
    'expandedPlanIds',
    'showArchived',
  ]) {
    assert.equal(
      boardPaneSource.includes(forbidden),
      false,
      `chat-board-pane.tsx must not contain ${forbidden}`,
    )
  }

  assert.match(boardPaneSource, /manualRefreshing/)
  assert.match(boardPaneSource, /已完成计划 \(/)
  assert.match(boardPaneSource, /aria-label="会话状态面板"/)
  assert.match(boardPaneSource, /opacity-0 transition-opacity/)
})

test('RunProcessBody eliminates autoOpen bounce, supports scrollbar drag, and removes shimmer overlay', () => {
  const start = messagesSource.indexOf('const RunProcessBody = memo(')
  const end = messagesSource.indexOf('function executionStamp(', start)
  assert.ok(start !== -1 && end > start)
  const processSection = messagesSource.slice(start, end)

  assert.doesNotMatch(processSection, /\bautoOpen\b/)
  assert.doesNotMatch(processSection, /\bsetAutoOpen\b/)
  assert.match(processSection, /onPointerDown=\{stick\.markGesture\}/)
  assert.match(processSection, /回到底部/)
  assert.match(processSection, /toggleRunOpen/)

  const cmdStart = messagesSource.indexOf('function ActivityCommand(')
  const cmdEnd = messagesSource.indexOf('const ROSTER_KEY =', cmdStart)
  assert.ok(cmdStart !== -1 && cmdEnd > cmdStart)
  const cmdSlice = messagesSource.slice(cmdStart, cmdEnd)
  assert.doesNotMatch(cmdSlice, /run-live-shimmer-track/)
})
