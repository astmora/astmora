import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import { extractTurnChangedFiles, receiptPieces } from './src/lib/diff-view.ts'
import {
  buildProcessFeedLayout,
  buildProcessTimelineBlocks,
  formatTimelineStepVerb,
  parseActivityCommand,
  summarizeTurnSteps,
} from './src/lib/process-step.ts'

const boardPaneSource = readFileSync(
  new URL('./src/components/chat-board-pane.tsx', import.meta.url),
  'utf8',
)
const workbenchSource = readFileSync(
  new URL('./src/components/right-workbench.tsx', import.meta.url),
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
  assert.match(boardPaneSource, /已完成任务 \(/)
  assert.doesNotMatch(boardPaneSource, /DagGraphCard/)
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

test('summarizeTurnSteps aggregates read/search/edit/terminal/think counts into natural headlines', () => {
  const twoGroup = summarizeTurnSteps([
    { title: '思考已完成', body: 'plan' },
    { title: '已读取', summary: 'src/a.ts' },
    { title: '已读取', summary: 'src/a.ts' },
    { title: '已读取', summary: 'src/b.ts' },
    { title: '已读取', summary: 'src/c.ts' },
    { title: '已读取', summary: 'src/d.ts' },
    { title: 'grep_search', summary: 'find foo' },
    { title: 'grep_search', summary: 'find bar' },
  ])
  assert.equal(twoGroup.headline, '已读取 4 个文件 和 已搜索 2 次')
  assert.equal(twoGroup.totalSteps, 8)
  assert.equal(twoGroup.toolCount, 7)
  assert.equal(twoGroup.failedCount, 0)

  const multiGroup = summarizeTurnSteps([
    { title: 'read_file', summary: 'a.ts' },
    { title: 'grep_search', summary: 'q' },
    { title: 'edit_file', summary: 'b.ts' },
    { title: 'run_command', summary: 'npm test', failed: true },
  ])
  assert.equal(
    multiGroup.headline,
    '已读取 1 个文件、已搜索 1 次、已编辑 1 个文件、运行了 1 条命令',
  )
  assert.equal(multiGroup.failedCount, 1)

  const thinkOnly = summarizeTurnSteps([{ title: '正在思考', body: 'hmm' }], { live: true })
  assert.equal(thinkOnly.headline, '正在思考')
  assert.equal(thinkOnly.toolCount, 0)
})

test('extractTurnChangedFiles deduplicates paths, handles multi-edits/writes, and excludes reads and failures', () => {
  const result = extractTurnChangedFiles([
    {
      id: 'read-1',
      body: 'read_file\n{"Path":"src/ignore.ts"}\nconst x = 1\nconst y = 2\n',
    },
    {
      id: 'edit-win',
      body: 'edit_file\n{"Path":"D:\\\\work\\\\code\\\\application-prod.properties","Target":"a=1\\nb=2","Replacement":"a=1"}\nok',
    },
    {
      id: 'edit-posix',
      body: 'replace_file_content\n{"TargetFile":"D:/work/code/application-prod.properties","Edits":[{"Target":"c=3","Replacement":""},{"Target":"d=4","Replacement":"d=5"}]}\nok',
    },
    {
      id: 'write-1',
      body: 'write_file\n{"Path":"/home/maxen/repo/new-file.tsx","Content":"line1\\nline2\\nline3"}\nok',
    },
    {
      id: 'failed-edit',
      failed: true,
      body: 'edit_file\n{"Path":"src/failed.ts","old_string":"x","new_string":"y"}\nerror',
    },
  ])

  assert.equal(result.files.length, 2)
  assert.equal(result.files[0].path, 'D:/work/code/application-prod.properties')
  assert.equal(result.files[0].fileName, 'application-prod.properties')
  assert.equal(result.files[0].dirPath, 'D:/work/code')
  assert.equal(result.files[0].extLabel, '.PROPERTIES')
  assert.equal(result.files[0].editCount, 2)
  assert.equal(result.files[0].added, 1)
  assert.equal(result.files[0].removed, 3)

  assert.equal(result.files[1].fileName, 'new-file.tsx')
  assert.equal(result.files[1].dirPath, '~/repo')
  assert.equal(result.files[1].extLabel, '.TSX')
  assert.equal(result.files[1].kind, 'write')
  assert.equal(result.files[1].added, 3)
  assert.equal(result.files[1].removed, 0)

  assert.equal(result.totalAdded, 4)
  assert.equal(result.totalRemoved, 3)
})

test('buildProcessTimelineBlocks splits leading prose thinking from grouped tool timeline and formats natural verbs', () => {
  const blocks = buildProcessTimelineBlocks(
    [
      { title: '思考已完成', body: '先核对文档里列表打招呼是怎么写的。' },
      { title: 'read_file', summary: 'src/a.ts' },
      { title: 'grep_search', summary: '打招呼|往下排' },
      { title: '思考已完成', body: '再确认另一个文件' },
      { title: 'read_file', summary: 'docs/spec.md' },
    ],
    { live: false },
  )

  assert.equal(blocks.length, 2)
  assert.equal(blocks[0].kind, 'thinking')
  assert.equal(blocks[0].step.body, '先核对文档里列表打招呼是怎么写的。')
  assert.equal(blocks[0].isLive, false)

  assert.equal(blocks[1].kind, 'tools')
  assert.equal(blocks[1].items.length, 4)
  assert.equal(blocks[1].summary.headline, '已读取 2 个文件 和 已搜索 1 次')

  // Live run marks only the last step as live
  const liveBlocks = buildProcessTimelineBlocks(
    [
      { title: '思考已完成', body: 'plan' },
      { title: 'grep_search', summary: 'clients/desktop' },
    ],
    { live: true },
  )
  assert.equal(liveBlocks.length, 2)
  assert.equal(liveBlocks[0].kind, 'thinking')
  assert.equal(liveBlocks[0].isLive, false)
  assert.equal(liveBlocks[1].kind, 'tools')
  assert.equal(liveBlocks[1].items[0].isLive, true)

  // Thinking-only turn emits no empty tool group
  const thinkOnly = buildProcessTimelineBlocks([{ title: '正在思考', body: '分析中' }], {
    live: true,
  })
  assert.equal(thinkOnly.length, 1)
  assert.equal(thinkOnly[0].kind, 'thinking')
  assert.equal(thinkOnly[0].isLive, true)

  // Verb formatting for completed vs live states
  assert.equal(formatTimelineStepVerb('read'), '读取了')
  assert.equal(formatTimelineStepVerb('read', { live: true }), '正在读取')
  assert.equal(formatTimelineStepVerb('search'), '搜索了')
  assert.equal(formatTimelineStepVerb('search', { live: true }), '正在搜索')
  assert.equal(formatTimelineStepVerb('think'), '推理')
  assert.equal(formatTimelineStepVerb('think', { live: true }), '正在推理')
  assert.equal(formatTimelineStepVerb('terminal'), '运行了')
})

test('chat inline process, changed files card, and standalone right status panel match contract', () => {
  assert.match(workbenchSource, /\{\s*id:\s*'process',\s*label:\s*'面板'\s*\}/)
  assert.match(boardPaneSource, /children\?: ReactNode/)
  assert.match(boardPaneSource, /hasTrajectoryPane/)

  const start = messagesSource.indexOf('const TimelineThinkingBlock = memo(')
  const end = messagesSource.indexOf('function executionStamp(', start)
  assert.ok(start !== -1 && end > start)
  const processSection = messagesSource.slice(start, end)

  assert.match(processSection, /ProcessTimelineTree/)
  assert.match(processSection, /InlineTurnProcess/)
  assert.match(processSection, /InlineLiveProcess/)
  assert.match(processSection, /TurnChangedFilesCard/)
  assert.match(processSection, /个已更改的文件/)
  assert.match(processSection, /astmora-ticker-roll/)
  assert.match(processSection, /buildProcessTimelineBlocks/)
  assert.match(processSection, /PixelWaveLoader/)
  assert.match(processSection, /ShimmerText/)
  assert.match(processSection, /formatElapsed/)
  assert.doesNotMatch(processSection, /fixedHeightClass="h-28"/)
  assert.doesNotMatch(processSection, /<Face\b/)

  // InlineLiveProcess must default to collapsed (single-line rolling ticker)
  const liveStart = processSection.indexOf('const InlineLiveProcess = memo(')
  assert.ok(liveStart !== -1)
  const liveSlice = processSection.slice(liveStart)
  assert.match(liveSlice, /const \[open, setOpen\] = useState\(false\)/)

  const replyingStart = messagesSource.indexOf('function ReplyingStatus(')
  const replyingEnd = messagesSource.indexOf('const USER_PREVIEW_THRESHOLD =', replyingStart)
  assert.ok(replyingStart !== -1 && replyingEnd > replyingStart)
  assert.doesNotMatch(messagesSource.slice(replyingStart, replyingEnd), /<Face\b/)

  const cmdStart = messagesSource.indexOf('function ActivityCommand(')
  const cmdEnd = messagesSource.indexOf('const ROSTER_KEY =', cmdStart)
  assert.ok(cmdStart !== -1 && cmdEnd > cmdStart)
  const cmdSlice = messagesSource.slice(cmdStart, cmdEnd)
  assert.doesNotMatch(cmdSlice, /run-live-shimmer-track/)
})
