import assert from 'node:assert/strict'
import test from 'node:test'

import {
  applyRemoteAgentStreamEvent,
  createEmptyRemoteLiveTurn,
  formatRemoteSessionLabel,
  groupRemoteHistoryForDisplay,
  historyContainsLiveTurn,
  parseRemoteAgentHistoryResponse,
  parseRemoteAgentSessionsResponse,
  parseSseLinesFromBuffer,
} from './src/lib/mesh-remote-agent.ts'

test('parseRemoteAgentHistoryResponse：正确解析服务端 { history: [...] } 格式并按 seq 排序', () => {
  const payload = {
    history: [
      {
        seq: 12,
        role: 'assistant',
        content: '收到，已经看完了。',
        thinking: '先核对目录结构',
        created_at: '2026-12-28T06:00:05Z',
      },
      {
        seq: 10,
        role: 'user',
        content: '1',
        created_at: '2026-12-28T06:00:00Z',
      },
      {
        seq: 11,
        role: 'assistant',
        content: '',
        tool_calls: [{ id: 'call_1', name: 'mcp__astmora-core__read_file', arguments: { path: 'src/main.rs' } }],
      },
      {
        seq: 11.5,
        role: 'tool',
        tool_call_id: 'call_1',
        tool_name: 'mcp__astmora-core__read_file',
        content: '{"ok":true,"lines":42}',
        created_at: '2026-12-28T06:00:02Z',
      },
    ],
  }

  const rows = parseRemoteAgentHistoryResponse(payload)
  assert.equal(rows.length, 3)
  assert.equal(rows[0].role, 'user')
  assert.equal(rows[0].text, '1')
  assert.equal(rows[0].seq, 10)

  assert.equal(rows[1].role, 'tool')
  assert.equal(rows[1].toolName, 'read_file')
  assert.equal(rows[1].toolPath, 'src/main.rs')
  assert.equal(rows[1].toolOk, true)

  assert.equal(rows[2].role, 'assistant')
  assert.equal(rows[2].text, '收到，已经看完了。')
  assert.equal(rows[2].thinking, '先核对目录结构')
})

test('parseRemoteAgentHistoryResponse：兼容旧 entries/messages 字段', () => {
  const rows = parseRemoteAgentHistoryResponse({
    entries: [{ seq: 1, role: 'user', text: 'hello' }],
  })
  assert.equal(rows.length, 1)
  assert.equal(rows[0].text, 'hello')
})

test('parseRemoteAgentSessionsResponse：过滤 compact 与 mesh-ask 内部会话并保留运行态', () => {
  const sessions = parseRemoteAgentSessionsResponse({
    sessions: [
      { id: 'main', kind: 'main', status: 'running' },
      { id: 'compact-123', kind: 'compact', status: 'closed' },
      { id: 'mesh-ask-abc', kind: 'chat', status: 'idle' },
      { id: 'chat-abcdef12', kind: 'chat', goal: '排查跨设备同步', status: 'active' },
      { id: 'brain-ops', kind: 'background', status: 'idle' },
    ],
  })

  assert.deepEqual(
    sessions.map((s) => s.id),
    ['main', 'chat-abcdef12', 'brain-ops'],
  )
  assert.equal(sessions[0].status, 'running')
  assert.equal(formatRemoteSessionLabel(sessions[0]), '主会话 (main)')
  assert.equal(formatRemoteSessionLabel(sessions[1]), '排查跨设备同步')
  assert.equal(formatRemoteSessionLabel(sessions[2]), '后台 (brain-ops)')
})

test('parseSseLinesFromBuffer：支持分片到达、CRLF、注释心跳、DONE 以及 EOF 尾部刷出', () => {
  const part1 = ': keepalive\r\ndata: {"type":"content_delta","delta":"你'
  const r1 = parseSseLinesFromBuffer(part1, false)
  assert.equal(r1.events.length, 0)

  const part2 =
    r1.remaining + '好"}\r\n\r\ndata: [DONE]\n\ndata: {"type":"done","content":"你好"}'
  const r2 = parseSseLinesFromBuffer(part2, false)
  assert.equal(r2.events.length, 1)
  assert.equal(r2.events[0].type, 'content_delta')
  assert.equal(r2.events[0].delta, '你好')

  const r3 = parseSseLinesFromBuffer(r2.remaining, true)
  assert.equal(r3.events.length, 1)
  assert.equal(r3.events[0].type, 'done')
  assert.equal(r3.events[0].content, '你好')
})

test('applyRemoteAgentStreamEvent：完整消费服务端真实 RuntimeEvent（thinking/content/tool/done）', () => {
  let state = createEmptyRemoteLiveTurn('1')
  state = applyRemoteAgentStreamEvent(state, { type: 'turn_start', user_seq: 41 })
  state = applyRemoteAgentStreamEvent(state, { type: 'thinking_delta', delta: '分析一下' })
  state = applyRemoteAgentStreamEvent(state, { type: 'content_delta', delta: '先帮你查看文件。' })
  state = applyRemoteAgentStreamEvent(state, {
    type: 'tool_start',
    call_id: 'c1',
    name: 'mcp__astmora-core__read_file',
    arguments: { path: 'README.md' },
  })

  assert.equal(state.userSeq, 41)
  assert.equal(state.thinking, '分析一下')
  assert.deepEqual(state.closedAnswers, ['先帮你查看文件。'])
  assert.equal(state.answer, '')
  assert.equal(state.tools.length, 1)
  assert.equal(state.tools[0].name, 'read_file')
  assert.equal(state.tools[0].detail, 'README.md')
  assert.equal(state.tools[0].status, 'running')

  state = applyRemoteAgentStreamEvent(state, {
    type: 'tool_result',
    call_id: 'c1',
    name: 'mcp__astmora-core__read_file',
    ok: true,
    tool_path: 'README.md',
  })
  assert.equal(state.tools[0].status, 'done')

  state = applyRemoteAgentStreamEvent(state, { type: 'content_delta', delta: '查看完成，一切正常。' })
  state = applyRemoteAgentStreamEvent(state, {
    type: 'done',
    assistant_seq: 43,
    content: '查看完成，一切正常。',
  })

  assert.equal(state.answer, '查看完成，一切正常。')
  assert.equal(state.assistantSeq, 43)
  assert.equal(state.done, true)
})

test('applyRemoteAgentStreamEvent：支持会话恢复流 replay/event 封装与 replay_end 结束态', () => {
  let state = createEmptyRemoteLiveTurn('')
  state = applyRemoteAgentStreamEvent(state, {
    seq: 1,
    replay: true,
    event: { type: 'content_delta', delta: '对端正在输出' },
  })
  assert.equal(state.answer, '对端正在输出')
  assert.equal(state.done, false)

  state = applyRemoteAgentStreamEvent(state, {
    seq: 2,
    replay_end: true,
    active: false,
  })
  assert.equal(state.done, true)
})

test('historyContainsLiveTurn 与 groupRemoteHistoryForDisplay：无缝交接与连续工具分组', () => {
  const live = applyRemoteAgentStreamEvent(
    applyRemoteAgentStreamEvent(createEmptyRemoteLiveTurn('1'), {
      type: 'turn_start',
      user_seq: 100,
    }),
    {
      type: 'done',
      assistant_seq: 102,
      content: '收到',
    },
  )

  const staleHistory = [{ seq: 99, role: 'assistant', text: '旧消息' }]
  assert.equal(historyContainsLiveTurn(staleHistory, live), false)

  const syncedHistory = [
    { seq: 100, role: 'user', text: '1' },
    { seq: 101, role: 'tool', text: '{"ok":true}', toolName: 'read_file', toolOk: true },
    { seq: 101.5, role: 'tool', text: '{"ok":true}', toolName: 'grep', toolOk: true },
    { seq: 102, role: 'assistant', text: '收到' },
  ]
  assert.equal(historyContainsLiveTurn(syncedHistory, live), true)

  const grouped = groupRemoteHistoryForDisplay(syncedHistory)
  assert.equal(grouped.length, 3)
  assert.equal(grouped[0].kind, 'message')
  assert.equal(grouped[1].kind, 'tool_group')
  assert.equal(grouped[1].tools.length, 2)
  assert.equal(grouped[2].kind, 'message')
})
