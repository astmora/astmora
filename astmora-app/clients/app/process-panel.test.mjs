import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import { receiptPieces } from './src/lib/diff-view.ts'
import { buildProcessFeedLayout, parseActivityCommand } from './src/lib/process-step.ts'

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

test('buildProcessFeedLayout pins latest step on top and reverses remaining history newest-first', () => {
  const empty = buildProcessFeedLayout([], 6)
  assert.equal(empty.latest, null)
  assert.deepEqual(empty.historyRuns, [])
  assert.equal(empty.hiddenHistoryRuns, 0)

  const singleStepRun = {
    id: 'run-1',
    at: '10:00:00',
    cue: 'first',
    live: true,
    line: 1,
    steps: [{ id: 's1' }],
  }
  const singleLayout = buildProcessFeedLayout([singleStepRun], 6)
  assert.equal(singleLayout.latest?.run.id, 'run-1')
  assert.equal(singleLayout.latest?.step.id, 's1')
  assert.equal(singleLayout.latest?.stepNumber, 1)
  assert.equal(singleLayout.latest?.totalSteps, 1)
  assert.equal(singleLayout.latest?.live, true)
  assert.deepEqual(singleLayout.historyRuns, [])
  assert.equal(singleLayout.hiddenHistoryRuns, 0)

  const r1 = {
    id: 'run-1',
    at: '10:00:00',
    cue: 'one',
    live: false,
    line: 1,
    steps: [{ id: 's1' }, { id: 's2' }],
  }
  const r2 = {
    id: 'run-2',
    at: '10:01:00',
    cue: 'two',
    live: false,
    line: 2,
    steps: [{ id: 's3' }],
  }
  const r3 = {
    id: 'run-3',
    at: '10:02:00',
    cue: 'three',
    live: true,
    line: 3,
    steps: [{ id: 's4' }, { id: 's5' }, { id: 's6' }],
  }

  const windowed = buildProcessFeedLayout([r1, r2, r3], 2)
  assert.equal(windowed.latest?.run.id, 'run-3')
  assert.equal(windowed.latest?.step.id, 's6')
  assert.equal(windowed.latest?.stepNumber, 3)
  assert.equal(windowed.latest?.totalSteps, 3)
  assert.equal(windowed.historyRuns.length, 2)
  assert.equal(windowed.historyRuns[0].isCurrentTurnHistory, true)
  assert.equal(windowed.historyRuns[0].run.id, 'run-3:history')
  assert.equal(windowed.historyRuns[0].run.live, false)
  assert.deepEqual(
    windowed.historyRuns[0].run.steps.map((s) => s.id),
    ['s5', 's4'],
  )
  assert.equal(windowed.historyRuns[1].isCurrentTurnHistory, false)
  assert.equal(windowed.historyRuns[1].run.id, 'run-2')
  assert.deepEqual(
    windowed.historyRuns[1].run.steps.map((s) => s.id),
    ['s3'],
  )
  assert.equal(windowed.hiddenHistoryRuns, 1)

  const expanded = buildProcessFeedLayout([r1, r2, r3], 6)
  assert.equal(expanded.historyRuns.length, 3)
  assert.equal(expanded.hiddenHistoryRuns, 0)
  assert.equal(expanded.historyRuns[2].run.id, 'run-1')
  assert.deepEqual(
    expanded.historyRuns[2].run.steps.map((s) => s.id),
    ['s2', 's1'],
  )
})

test('parseActivityCommand parses raw JSON tool args for run_command, read_file, and generic action summaries', () => {
  const cmd = parseActivityCommand(
    '{"BypassSandbox":true,"CommandLine":"cd /home/maxen/ai-workbench/workspace/projects/astmora/astmora-core && cargo test --lib","WaitMsBeforeAsync":10000,"toolSummary":"Run astmora-core lib tests"}',
    { thinking: false, failed: false },
  )
  assert.equal(cmd.kind, 'terminal')
  assert.equal(cmd.label, '终端')
  assert.equal(cmd.badge, 'astmora-core')
  assert.equal(cmd.detail, 'cargo test --lib')

  const read = parseActivityCommand(
    '{"EndLine":132,"Path":"/home/maxen/.gemini/antigravity_cli/brain/1c9a4f21-33f/scratch/plan.md","StartLine":12}',
    { thinking: false, failed: false },
  )
  assert.equal(read.kind, 'read')
  assert.equal(read.label, '读取')
  assert.equal(read.detail, '~/…/scratch/plan.md:12-132')

  const action = parseActivityCommand(
    '{"action":"call_host","arguments":{},"toolSummary":"Check live hub_overview panel"}',
    { thinking: false, failed: false },
  )
  assert.equal(action.kind, 'tool')
  assert.equal(action.label, '工具')
  assert.equal(action.detail, 'Check live hub_overview panel')
})

test('receiptPieces parses PascalCase run_command arguments into command pieces', () => {
  const pieces = receiptPieces(
    'run_command\n{"BypassSandbox":true,"CommandLine":"cd /tmp && cargo test"}',
  )
  assert.equal(pieces.length, 1)
  assert.equal(pieces[0].kind, 'command')
  assert.equal(pieces[0].command, 'cd /tmp && cargo test')
})

test('RunProcessBody pins sleek frameless latest spotlight at top and scrolls history newest-first', () => {
  const start = messagesSource.indexOf('const RunProcessBody = memo(')
  const end = messagesSource.indexOf('function executionStamp(', start)
  assert.ok(start !== -1 && end > start)
  const processSection = messagesSource.slice(start, end)

  assert.doesNotMatch(processSection, /\bautoOpen\b/)
  assert.doesNotMatch(processSection, /\bsetAutoOpen\b/)
  assert.doesNotMatch(processSection, /最新执行 · 进行中/)
  assert.doesNotMatch(processSection, /执行历史（最新在上）/)
  assert.match(processSection, /LatestProcessSpotlightCard/)
  assert.match(processSection, /fixedHeightClass="h-32"/)
  assert.match(processSection, /\bframeless\b/)
  assert.match(processSection, /本轮已完成/)
  assert.match(processSection, /更早记录/)
  assert.match(processSection, /回到顶部/)
  assert.match(processSection, /toggleRunOpen/)

  const cmdStart = messagesSource.indexOf('function ActivityCommand(')
  const cmdEnd = messagesSource.indexOf('const ROSTER_KEY =', cmdStart)
  assert.ok(cmdStart !== -1 && cmdEnd > cmdStart)
  const cmdSlice = messagesSource.slice(cmdStart, cmdEnd)
  assert.doesNotMatch(cmdSlice, /run-live-shimmer-track/)
})
