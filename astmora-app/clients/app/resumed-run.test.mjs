import assert from 'node:assert/strict'
import { test } from 'node:test'

import {
  foldLiveAnswer,
  foldLiveAnswerState,
  foldResumed,
  foldResumedBatch,
  isResumedAnswerLanded,
  joinLiveAnswerSegments,
  resolveVisibleLiveAnswer,
  runFromFrames,
  turnSessionKey,
} from './src/lib/resumed-run.ts'

const AGENT = 'agent-1'
const SESSION = 'main'
const KEY = turnSessionKey(AGENT, SESSION)

function frame(seq, event, extra = {}) {
  return { agentId: AGENT, session: SESSION, seq, part: 0, replay: false, event, ...extra }
}

/**
 * The frames a refresh in the middle of a turn has to survive: thinking, a tool
 * round with its streamed output, a transition sentence, then the final answer.
 */
function replayFrames() {
  return [
    frame(1, { event: 'started', user_entry_id: 'u-1' }),
    frame(2, { event: 'thinking', text: '先看看目录' }),
    frame(3, {
      event: 'tools_started',
      calls: [{ call_id: 'c-1', name: 'bash', detail: '执行 ls', arguments: { command: 'ls' } }],
    }),
    frame(4, { event: 'tool_output_delta', call_id: 'c-1', name: 'bash', delta: 'a.txt\n' }),
    frame(5, {
      event: 'tool_finished',
      call_id: 'c-1',
      name: 'bash',
      detail: '执行 ls',
      output: 'a.txt',
      ok: true,
    }),
    frame(6, { event: 'answer_delta', text: '目录里有 ' }),
    frame(7, { event: 'answer_delta', text: 'a.txt。' }),
  ]
}

test('replay frames restore steps and the streamed answer after a refresh', () => {
  let state = {}
  for (const row of replayFrames()) state = foldResumed(state, row)
  const run = state[KEY]
  assert.ok(run, 'run is kept under the agent:session key')
  assert.equal(run.userEntryId, 'u-1')
  assert.equal(run.done, false)
  assert.equal(run.liveAnswer, '目录里有 a.txt。')
  // thinking + the tool row, with the streamed output folded into the receipt.
  assert.equal(run.steps.length, 2)
  assert.equal(run.steps[0].title, '思考已完成')
  assert.equal(run.steps[0].body, '先看看目录')
  assert.equal(run.steps[1].callId, 'c-1')
  assert.equal(run.steps[1].body.includes('a.txt'), true)
  assert.equal(run.frames.length, 7)
})

test('replay and live frames carrying the same seq fold exactly once', () => {
  let state = {}
  for (const row of replayFrames()) state = foldResumed(state, row)
  // The server sends its buffer again out of `replay_run_request` (replay: true)
  // while the live socket keeps pushing the tail of the same turn.
  const before = JSON.stringify(state[KEY])
  for (const row of replayFrames().slice(0, 6)) {
    state = foldResumed(state, { ...row, replay: true })
  }
  assert.equal(JSON.stringify(state[KEY]), before)
  // A live frame that continues after the replayed prefix still lands once.
  state = foldResumed(state, frame(7, { event: 'answer_delta', text: 'a.txt。' }))
  assert.equal(state[KEY].liveAnswer, '目录里有 a.txt。')
  assert.equal(state[KEY].frames.length, 7)
})

test('a second tool round archives round 1 prose in closedAnswers without gluing once persisted', () => {
  let state = {}
  const rows = [
    ...replayFrames(),
    // Round 1 prose is archived as a closed segment when round 2 tools start.
    frame(8, {
      event: 'tools_started',
      calls: [{ call_id: 'c-2', name: 'bash', detail: '执行 cat', arguments: { command: 'cat a.txt' } }],
    }),
    frame(9, { event: 'tool_finished', call_id: 'c-2', name: 'bash', detail: '执行 cat', output: 'hi', ok: true }),
    frame(10, { event: 'answer_delta', text: '文件内容是 hi。' }),
  ]
  for (const row of rows) state = foldResumed(state, row)
  assert.equal(state[KEY].liveAnswer, '文件内容是 hi。')
  assert.deepEqual(state[KEY].closedAnswers, ['目录里有 a.txt。'])
  assert.equal(state[KEY].steps.length, 3)

  // Before the journal carries round 1's prose (e.g. ACP or pre-refresh API),
  // both segments stay visible so text never disappears on tools_started.
  assert.equal(
    resolveVisibleLiveAnswer(state[KEY], []),
    '目录里有 a.txt。\n\n文件内容是 hi。',
  )
  // Once round 1's prose is already in the journal, only round 2's liveAnswer renders.
  assert.equal(
    resolveVisibleLiveAnswer(state[KEY], [{ text: '目录里有 a.txt。' }]),
    '文件内容是 hi。',
  )
})

test('finished keeps the reply until the journal carries the assistant entry', () => {
  let state = {}
  for (const row of replayFrames()) state = foldResumed(state, row)
  state = foldResumed(
    state,
    frame(8, { event: 'finished', assistant_entry_id: 'a-1', content: '目录里有 a.txt。' }),
  )
  const run = state[KEY]
  assert.equal(run.done, true)
  assert.equal(run.assistantEntryId, 'a-1')
  // The streamed prefix stays visible; the closing entry only hands over the id.
  assert.equal(run.liveAnswer, '目录里有 a.txt。')

  // Non-streaming reply: `content` alone still fills the bubble.
  const whole = runFromFrames([
    frame(1, { event: 'started', user_entry_id: 'u-2' }),
    frame(2, { event: 'finished', assistant_entry_id: 'a-2', content: '整包回复' }),
  ])
  assert.equal(whole.liveAnswer, '整包回复')
  assert.equal(whole.done, true)
})

test('a new turn restarts the run without leaking the previous answer', () => {
  let state = {}
  for (const row of replayFrames()) state = foldResumed(state, row)
  state = foldResumed(state, frame(8, { event: 'finished', assistant_entry_id: 'a-1', content: '' }))
  state = foldResumed(state, frame(9, { event: 'started', user_entry_id: 'u-2' }))
  assert.equal(state[KEY].userEntryId, 'u-2')
  assert.equal(state[KEY].liveAnswer, '')
  assert.equal(state[KEY].done, false)
})

test('foldLiveAnswer keeps the streamed prefix over a non-empty finished content', () => {
  assert.equal(foldLiveAnswer('', { event: 'started' }), '')
  assert.equal(foldLiveAnswer('ab', { event: 'answer_delta', text: 'cd' }), 'abcd')
  assert.equal(foldLiveAnswer('ab', { event: 'tools_started' }), '')
  assert.equal(foldLiveAnswer('ab', { event: 'finished', content: 'abcd' }), 'ab')
  assert.equal(foldLiveAnswer('', { event: 'finished', content: 'abcd' }), 'abcd')
})

test('frames of another agent or session never bleed into this run', () => {
  let state = {}
  state = foldResumed(state, frame(1, { event: 'started', user_entry_id: 'u-1' }))
  state = foldResumed(state, {
    ...frame(2, { event: 'answer_delta', text: '别人的回复' }),
    agentId: 'agent-2',
  })
  assert.equal(state[KEY].liveAnswer, '')
  assert.equal(Object.keys(state).length, 2)
})

test('the final answer stays until the journal carries the named closing entry', () => {
  // Round 1 already wrote its transition text into the journal as a `theirs`
  // line; the turn then finished with the id of the final reply, which the
  // journal has not loaded yet.
  const lines = [
    { id: 'u-1', side: 'mine' },
    { id: 'mid-1', side: 'theirs' },
  ]
  const resumed = { done: true, assistantEntryId: 'a-final' }
  assert.equal(isResumedAnswerLanded(resumed, lines, false, 0), false)
  // Only that exact entry flips it.
  assert.equal(isResumedAnswerLanded(resumed, [...lines, { id: 'a-final', side: 'theirs' }], false, 0), true)
  // A running turn never hands over.
  assert.equal(isResumedAnswerLanded({ done: false, assistantEntryId: 'a-final' }, lines, true, 0), false)
  // Without a named entry the closing-reply fallback still applies.
  assert.equal(isResumedAnswerLanded({ done: true, assistantEntryId: '' }, lines, false, 0), true)
  assert.equal(isResumedAnswerLanded({ done: true, assistantEntryId: '' }, lines, true, 0), false)
  assert.equal(isResumedAnswerLanded(null, lines, false, 0), false)
})

test('isResumedAnswerLanded reconciles Single-Brain P0 mirrored seq mismatch via exact closing prose', () => {
  const prose = '今日主线就两条：地缘与科技。'
  const mirroredLines = [
    { id: '111252', side: 'mine', text: '你总结下吧' },
    { id: '111253', side: 'theirs', text: prose },
  ]
  // Server reported brain-ops assistantEntryId '111251', while tab journal holds mirrored '111253'.
  assert.equal(
    isResumedAnswerLanded(
      { done: true, assistantEntryId: '111251', liveAnswer: prose },
      mirroredLines,
      false,
      0,
    ),
    true,
  )
  // Does not falsely land while window is still running or when prose differs.
  assert.equal(
    isResumedAnswerLanded(
      { done: true, assistantEntryId: '111251', liveAnswer: prose },
      mirroredLines,
      true,
      0,
    ),
    false,
  )
  assert.equal(
    isResumedAnswerLanded(
      { done: true, assistantEntryId: '111251', liveAnswer: '不同的最终结论' },
      mirroredLines,
      false,
      0,
    ),
    false,
  )
})

test('foldResumedBatch folds a 4000-frame replay burst cleanly in one pass', () => {
  const burst = [frame(1, { event: 'started', user_entry_id: 'u-burst' })]
  for (let seq = 2; seq <= 3999; seq += 1) {
    burst.push(frame(seq, { event: 'answer_delta', text: 'x' }, { replay: true }))
  }
  burst.push(
    frame(4000, { event: 'finished', assistant_entry_id: 'a-burst', content: '' }, { replay: true }),
  )

  const t0 = Date.now()
  const next = foldResumedBatch({}, burst)
  const elapsedMs = Date.now() - t0

  const run = next[KEY]
  assert.ok(run)
  assert.equal(run.frames.length, 4000)
  assert.equal(run.done, true)
  assert.equal(run.userEntryId, 'u-burst')
  assert.equal(run.assistantEntryId, 'a-burst')
  assert.equal(run.liveAnswer.length, 3998)
  assert.ok(elapsedMs < 1000, `expected <1000ms for 4000-frame batch, got ${elapsedMs}ms`)
})

test('foldResumedBatch returns the exact same reference for duplicate replay frames', () => {
  const initial = foldResumedBatch({}, replayFrames())
  const duplicate = foldResumedBatch(
    initial,
    replayFrames().map((row) => ({ ...row, replay: true })),
  )
  assert.equal(duplicate, initial)
})

test('foldResumedBatch handles out-of-order frames, started turn reset, and multi-session keys', () => {
  const mixed = [
    frame(1, { event: 'started', user_entry_id: 'u-1' }),
    frame(3, { event: 'answer_delta', text: '世界' }),
    frame(2, { event: 'answer_delta', text: '你好' }),
    {
      ...frame(1, { event: 'started', user_entry_id: 'u-other' }),
      agentId: 'agent-2',
      session: 'win-2',
    },
    {
      ...frame(2, { event: 'answer_delta', text: '另一会话' }),
      agentId: 'agent-2',
      session: 'win-2',
    },
  ]

  const first = foldResumedBatch({}, mixed)
  assert.equal(first[KEY].liveAnswer, '你好世界')
  const otherKey = turnSessionKey('agent-2', 'win-2')
  assert.equal(first[otherKey].liveAnswer, '另一会话')

  const reset = foldResumedBatch(first, [
    frame(4, { event: 'started', user_entry_id: 'u-2' }),
    frame(5, { event: 'answer_delta', text: '新回合' }),
  ])
  assert.equal(reset[KEY].userEntryId, 'u-2')
  assert.equal(reset[KEY].liveAnswer, '新回合')
  assert.deepEqual(reset[KEY].closedAnswers, [])
  assert.equal(reset[otherKey], first[otherKey])
})

test('foldLiveAnswerState and resolveVisibleLiveAnswer prevent prose vanishing during tool calls', () => {
  let answer = { closedAnswers: [], liveAnswer: '' }
  answer = foldLiveAnswerState(answer, { event: 'started' })
  answer = foldLiveAnswerState(answer, { event: 'answer_delta', text: '我先查一下日志。' })
  assert.equal(resolveVisibleLiveAnswer(answer, []), '我先查一下日志。')

  // Entering a tool call archives the pre-tool prose instead of wiping it.
  answer = foldLiveAnswerState(answer, { event: 'tools_started' })
  assert.deepEqual(answer.closedAnswers, ['我先查一下日志。'])
  assert.equal(answer.liveAnswer, '')
  // ACP / pre-refresh API: journal still has no reply -> prose remains visible!
  assert.equal(resolveVisibleLiveAnswer(answer, []), '我先查一下日志。')
  // Repeated parallel tools_started does not push empty segments.
  answer = foldLiveAnswerState(answer, { event: 'tools_started' })
  assert.deepEqual(answer.closedAnswers, ['我先查一下日志。'])

  // API refresh lands round 1 prose -> seamlessly deduplicated out of live bubble.
  assert.equal(resolveVisibleLiveAnswer(answer, [{ text: '我先查一下日志。' }]), '')

  // Identical transition prose in round 2 matches 1-to-1 and stays visible until round 2 lands.
  answer = foldLiveAnswerState(answer, { event: 'answer_delta', text: '我先查一下日志。' })
  answer = foldLiveAnswerState(answer, { event: 'tools_started' })
  assert.equal(resolveVisibleLiveAnswer(answer, [{ text: '我先查一下日志。' }]), '我先查一下日志。')
  assert.equal(
    resolveVisibleLiveAnswer(answer, [{ text: '我先查一下日志。' }, { text: '我先查一下日志。' }]),
    '',
  )

  // ACP finished with combined content after tools does not duplicate closed segments.
  let acp = { closedAnswers: [], liveAnswer: '' }
  acp = foldLiveAnswerState(acp, { event: 'answer_delta', text: '第一步说明。' })
  acp = foldLiveAnswerState(acp, { event: 'tools_started' })
  acp = foldLiveAnswerState(acp, { event: 'answer_delta', text: '第二步说明。' })
  acp = foldLiveAnswerState(acp, { event: 'tools_started' })
  acp = foldLiveAnswerState(acp, {
    event: 'finished',
    content: '第一步说明。\n第二步说明。',
  })
  assert.deepEqual(acp.closedAnswers, [])
  assert.equal(acp.liveAnswer, '第一步说明。\n第二步说明。')

  // API finished with non-streamed final round keeps round 1 deduped and shows final content.
  let apiNonStream = { closedAnswers: [], liveAnswer: '' }
  apiNonStream = foldLiveAnswerState(apiNonStream, { event: 'answer_delta', text: '先检查配置' })
  apiNonStream = foldLiveAnswerState(apiNonStream, { event: 'tools_started' })
  apiNonStream = foldLiveAnswerState(apiNonStream, { event: 'finished', content: '端口为 8080' })
  assert.equal(
    resolveVisibleLiveAnswer(apiNonStream, [{ text: '先检查配置' }]),
    '端口为 8080',
  )
  assert.equal(joinLiveAnswerSegments(['第一段\n', '\n第二段']), '第一段\n\n第二段')
})

test('isResumedAnswerLanded ignores intermediate assistant rows that invoked tool calls', () => {
  const linesWithIntermediateOnly = [
    { id: 'u-1', side: 'mine' },
    { id: 'mid-1', side: 'theirs', hasToolCalls: true },
  ]
  assert.equal(
    isResumedAnswerLanded({ done: true, assistantEntryId: '' }, linesWithIntermediateOnly, false, 0),
    false,
  )
  assert.equal(
    isResumedAnswerLanded(
      { done: true, assistantEntryId: '' },
      [...linesWithIntermediateOnly, { id: 'a-final', side: 'theirs', hasToolCalls: false }],
      false,
      0,
    ),
    true,
  )
})
