import assert from 'node:assert/strict'
import test from 'node:test'

import {
  appendLiveToolOutput,
  findToolOutputTargetIndex,
  formatProtocolLabel,
  formatTokenCount,
  formatUsageSummary,
  mapSseRunEvent,
  mapWsRunEvent,
  normalizePendingSteers,
  parseLlmProtocol,
} from './src/lib/runtime-stream.ts'
import { gitDiffFileToLines } from './src/lib/git-diff.ts'

test('parses and formats supported LLM protocols including anthropic_messages', () => {
  assert.equal(parseLlmProtocol('openai_chat'), 'openai_chat')
  assert.equal(parseLlmProtocol('openai_responses'), 'openai_responses')
  assert.equal(parseLlmProtocol('anthropic_messages'), 'anthropic_messages')
  assert.equal(parseLlmProtocol('anthropic'), 'anthropic_messages')
  assert.equal(parseLlmProtocol('messages'), 'anthropic_messages')
  assert.equal(parseLlmProtocol('unknown'), 'openai_chat')

  assert.equal(formatProtocolLabel('openai_chat'), 'Chat')
  assert.equal(formatProtocolLabel('openai_responses'), 'Responses')
  assert.equal(formatProtocolLabel('anthropic_messages'), 'Anthropic')
  assert.equal(formatProtocolLabel('custom'), '')
  assert.equal(formatProtocolLabel(undefined), '')
})

test('maps SSE runtime events for tool deltas, usage, steer, loop warning, and core events', () => {
  assert.deepEqual(
    mapSseRunEvent({
      type: 'tool_output_delta',
      session_id: 'main',
      call_id: 'call-1',
      name: 'bash',
      stream: 'stderr',
      delta: 'warn line\n',
    }),
    {
      event: 'tool_output_delta',
      session: 'main',
      call_id: 'call-1',
      name: 'bash',
      stream: 'stderr',
      delta: 'warn line\n',
    },
  )

  assert.deepEqual(
    mapSseRunEvent({
      type: 'usage',
      session_id: 'main',
      usage: {
        prompt_tokens: 1200,
        completion_tokens: 300,
        total_tokens: 1500,
        cached_tokens: 600,
        reasoning_tokens: 120,
      },
    }),
    {
      event: 'usage',
      session: 'main',
      usage: {
        prompt_tokens: 1200,
        completion_tokens: 300,
        total_tokens: 1500,
        cached_tokens: 600,
        reasoning_tokens: 120,
      },
    },
  )

  assert.equal(
    mapSseRunEvent({
      type: 'usage',
      session_id: 'main',
      usage: { prompt_tokens: 0, completion_tokens: 0, total_tokens: 0 },
    }),
    null,
  )

  assert.deepEqual(
    mapSseRunEvent({
      type: 'steer_queued',
      session_id: 'main',
      message: 'focus on failing tests',
      pending_count: 1,
    }),
    {
      event: 'steer_queued',
      session: 'main',
      message: 'focus on failing tests',
      pending_count: 1,
    },
  )

  assert.deepEqual(
    mapSseRunEvent({
      type: 'steer_applied',
      session_id: 'main',
      user_seq: 17,
      message: 'focus on failing tests',
    }),
    {
      event: 'steer_applied',
      session: 'main',
      user_entry_id: '17',
      message: 'focus on failing tests',
    },
  )

  assert.deepEqual(
    mapSseRunEvent({
      type: 'loop_warning',
      session_id: 'main',
      reason: 'same bash call repeated',
      repeat_count: 4,
      circuit_broken: true,
    }),
    {
      event: 'loop_warning',
      session: 'main',
      reason: 'same bash call repeated',
      repeat_count: 4,
      circuit_broken: true,
    },
  )

  assert.equal(
    mapSseRunEvent({ type: 'tool_start', call_id: 'c1', name: 'bash', arguments: { cmd: 'ls' } })
      ?.event,
    'tools_started',
  )
  assert.equal(
    mapSseRunEvent({ type: 'tool_result', call_id: 'c1', name: 'bash', output: 'ok', ok: true })
      ?.event,
    'tool_finished',
  )
  assert.equal(
    mapSseRunEvent({ type: 'done', session_id: 'main', assistant_seq: 9, content: 'done' })
      ?.assistant_entry_id,
    '9',
  )
})

test('maps WebSocket agent_stream camelCase payloads for new runtime events', () => {
  assert.deepEqual(
    mapWsRunEvent({
      type: 'tool_output_delta',
      callId: 'call-9',
      name: 'bash',
      stream: 'stdout',
      delta: 'running...\n',
    }),
    {
      event: 'tool_output_delta',
      call_id: 'call-9',
      name: 'bash',
      stream: 'stdout',
      delta: 'running...\n',
    },
  )

  assert.deepEqual(
    mapWsRunEvent({
      type: 'usage',
      usage: {
        prompt_tokens: 90_000,
        completion_tokens: 0,
        total_tokens: 90_000,
      },
    }),
    {
      event: 'usage',
      usage: {
        prompt_tokens: 90_000,
        completion_tokens: 0,
        total_tokens: 90_000,
      },
    },
  )

  assert.deepEqual(
    mapWsRunEvent({
      type: 'steer_queued',
      session: 'main',
      message: 'switch branch',
      pendingCount: 2,
    }),
    {
      event: 'steer_queued',
      session: 'main',
      message: 'switch branch',
      pending_count: 2,
    },
  )

  assert.deepEqual(
    mapWsRunEvent({
      type: 'steer_applied',
      session: 'main',
      userEntryId: '24',
      message: 'switch branch',
    }),
    {
      event: 'steer_applied',
      session: 'main',
      user_entry_id: '24',
      message: 'switch branch',
    },
  )

  assert.deepEqual(
    mapWsRunEvent({
      type: 'loop_warning',
      session: 'main',
      reason: 'repeated tool signature',
      repeatCount: 3,
      circuitBroken: false,
    }),
    {
      event: 'loop_warning',
      session: 'main',
      reason: 'repeated tool signature',
      repeat_count: 3,
      circuit_broken: false,
    },
  )
})

test('appends live tool output and caps retained tail cleanly', () => {
  assert.equal(appendLiveToolOutput('abc', ''), 'abc')
  assert.equal(appendLiveToolOutput('line1\n', 'line2\n'), 'line1\nline2\n')

  const capped = appendLiveToolOutput('A'.repeat(40), 'B'.repeat(20), 40)
  assert.ok(capped.length <= 40)
  assert.ok(capped.startsWith('[...已省略较早输出...]\n'))
  assert.ok(capped.endsWith('BBBB'))
})

test('finds target step for live tool_output_delta without latching onto non-tool rows', () => {
  const steps = [
    { callId: 'c1', title: '正在思考' },
    { callId: 'c1', title: '执行 bash' },
    { title: '插队纠偏' },
    { title: '循环预警' },
    { title: '思考已完成' },
  ]
  assert.equal(findToolOutputTargetIndex(steps, 'c1', 'bash'), 1)
  assert.equal(findToolOutputTargetIndex(steps, undefined, 'bash'), 1)
  assert.equal(findToolOutputTargetIndex(steps, 'missing-id', 'bash'), -1)

  const onlyThinking = [{ title: '正在思考' }, { title: '循环熔断' }]
  assert.equal(findToolOutputTargetIndex(onlyThinking, undefined, 'bash'), -1)
})

test('normalizes pending steer queue across queued, applied, and terminal transitions', () => {
  const initial = []
  const s1 = normalizePendingSteers(initial, { event: 'steer_queued', message: '  first hint  ' })
  assert.deepEqual(s1, ['first hint'])

  const deduped = normalizePendingSteers(s1, { event: 'steer_queued', message: 'first hint' })
  assert.equal(deduped, s1)

  const s2 = normalizePendingSteers(s1, { event: 'steer_queued', message: 'second hint' })
  assert.deepEqual(s2, ['first hint', 'second hint'])

  const applied = normalizePendingSteers(s2, { event: 'steer_applied', message: 'first hint' })
  assert.deepEqual(applied, ['second hint'])

  const fallbackApplied = normalizePendingSteers(applied, {
    event: 'steer_applied',
    message: 'different preview',
  })
  assert.deepEqual(fallbackApplied, [])

  const cleared = normalizePendingSteers(s2, { event: 'finished' })
  assert.deepEqual(cleared, [])
})

test('formats token counts and usage summaries concisely', () => {
  assert.equal(formatTokenCount(850), '850')
  assert.equal(formatTokenCount(12_400), '12.4k')
  assert.equal(formatTokenCount(128_000), '128k')
  assert.equal(formatTokenCount(1_500_000), '1.5M')

  assert.equal(
    formatUsageSummary({
      prompt_tokens: 10_000,
      completion_tokens: 500,
      total_tokens: 10_500,
      cached_tokens: 6_000,
      reasoning_tokens: 200,
    }),
    '上下文 10k · 输出 500 · 缓存 60% · 思考 200',
  )

  assert.equal(
    formatUsageSummary({
      prompt_tokens: 90_000,
      completion_tokens: 0,
      total_tokens: 90_000,
    }),
    '90k tokens',
  )

  assert.equal(formatUsageSummary(null), '')
  assert.equal(
    formatUsageSummary({ prompt_tokens: 0, completion_tokens: 0, total_tokens: 0 }),
    '',
  )
})

test('converts backend GitDiffFile hunks into DiffBlock lines cleanly with truncation cap', () => {
  const normal = gitDiffFileToLines({
    path: 'src/app.ts',
    status: 'modified',
    staged: false,
    additions: 1,
    deletions: 1,
    is_binary: false,
    hunks: [
      {
        header: '@@ -1,2 +1,2 @@',
        old_start: 1,
        old_count: 2,
        new_start: 1,
        new_count: 2,
        lines: [
          { kind: 'context', old_line: 1, new_line: 1, text: 'const a = 1' },
          { kind: 'delete', old_line: 2, text: 'const b = 2' },
          { kind: 'add', new_line: 2, text: 'const b = 3' },
        ],
      },
    ],
  })
  assert.equal(normal.truncated, false)
  assert.deepEqual(normal.lines, [
    { type: 'header', content: '@@ -1,2 +1,2 @@' },
    { type: 'context', content: 'const a = 1' },
    { type: 'remove', content: 'const b = 2' },
    { type: 'add', content: 'const b = 3' },
  ])

  const binary = gitDiffFileToLines({
    path: 'img.png',
    status: 'added',
    staged: false,
    additions: 0,
    deletions: 0,
    is_binary: true,
    hunks: [],
  })
  assert.equal(binary.truncated, false)
  assert.equal(binary.lines[0].type, 'header')

  const capped = gitDiffFileToLines(
    {
      path: 'big.txt',
      status: 'modified',
      staged: false,
      additions: 10,
      deletions: 0,
      is_binary: false,
      hunks: [
        {
          header: '@@ -1 +1,10 @@',
          old_start: 1,
          old_count: 1,
          new_start: 1,
          new_count: 10,
          lines: Array.from({ length: 10 }, (_, idx) => ({
            kind: 'add',
            new_line: idx + 1,
            text: `line ${idx}`,
          })),
        },
      ],
    },
    4,
  )
  assert.equal(capped.truncated, true)
  assert.equal(capped.lines.length, 4)
})
