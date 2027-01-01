import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  buildAroundSeqWindow,
  buildSearchSnippet,
  collectGroupSearchSenders,
  isSearchableDecryptedGroupEvent,
  isUndecryptedGroupEvent,
  mergeGroupEventsBySeq,
  searchGroupMessagesLocally,
} from './src/lib/group-chat-search.ts'

const apiSource = readFileSync(new URL('./src/api/groups.ts', import.meta.url), 'utf8')
const paneSource = readFileSync(
  new URL('./src/components/group-chat-pane.tsx', import.meta.url),
  'utf8',
)

const sampleEvents = [
  {
    seq: 1,
    kind: 'member.joined',
    sender_node_id: 'node-alice',
    sender_name: 'Alice',
    body: 'Alice joined E2EE group',
    payload: {},
    created_at: '2026-12-08T10:00:00Z',
  },
  {
    seq: 2,
    kind: 'message',
    sender_node_id: 'node-alice',
    sender_name: 'Alice',
    body: 'Hello team, please verify the AES-256-GCM key rotation plan.',
    payload: {},
    created_at: '2026-12-08T10:01:00Z',
  },
  {
    seq: 3,
    kind: 'message',
    sender_node_id: 'node-bob',
    sender_name: 'Bob',
    body: '   \n\t  ',
    payload: {},
    created_at: '2026-12-08T10:02:00Z',
  },
  {
    seq: 4,
    kind: 'message',
    sender_node_id: 'node-bob',
    sender_name: 'Bob',
    body: '[端到端加密消息，缺少群密钥无法解密] key rotation',
    payload: { e2ee_status: 'locked' },
    created_at: '2026-12-08T10:03:00Z',
  },
  {
    seq: 5,
    kind: 'message',
    sender_node_id: 'node-bob',
    sender_name: 'Bob',
    body: '[解密失败] key rotation',
    payload: { e2ee_status: 'decrypt_failed' },
    created_at: '2026-12-08T10:04:00Z',
  },
  {
    seq: 6,
    kind: 'message',
    sender_node_id: 'node-alice',
    sender_name: 'Alice-Host',
    body: 'Checked key ROTATION status: all [E2EE]+(v2) keys look good!',
    payload: {
      sender_type: 'agent',
      sender_agent_id: 'sec-auditor',
      sender_agent_name: 'Security Auditor',
      sender_agent_nickname: '安全审计官',
    },
    created_at: '2026-12-08T10:05:00Z',
  },
  {
    seq: 7,
    kind: 'message',
    sender_node_id: 'node-bob',
    sender_name: 'Bob',
    body: '收到，明天继续跟进 Key Rotation 和分页定位。',
    payload: {},
    created_at: '2026-12-08T10:06:00Z',
  },
]

test('skips undecrypted E2EE events, system events, and empty bodies strictly', () => {
  assert.equal(isUndecryptedGroupEvent(sampleEvents[3]), true)
  assert.equal(isUndecryptedGroupEvent(sampleEvents[4]), true)
  assert.equal(
    isUndecryptedGroupEvent({
      seq: 99,
      kind: 'message',
      sender_node_id: 'n1',
      sender_name: 'N1',
      body: 'cipher',
      payload: { locked: true },
      created_at: '',
    }),
    true,
  )
  assert.equal(isSearchableDecryptedGroupEvent(sampleEvents[0]), false) // member.joined
  assert.equal(isSearchableDecryptedGroupEvent(sampleEvents[1]), true)
  assert.equal(isSearchableDecryptedGroupEvent(sampleEvents[2]), false) // whitespace body
  assert.equal(isSearchableDecryptedGroupEvent(sampleEvents[3]), false) // locked
  assert.equal(isSearchableDecryptedGroupEvent(sampleEvents[4]), false) // decrypt_failed
  assert.equal(isSearchableDecryptedGroupEvent(sampleEvents[5]), true)
  assert.equal(isSearchableDecryptedGroupEvent(sampleEvents[6]), true)
})

test('searches locally with case-insensitive keyword, skips locked messages, and sorts by seq DESC', () => {
  const res = searchGroupMessagesLocally(sampleEvents, {
    keyword: 'KEY rotation',
  })

  assert.equal(res.scannedCount, 3)
  assert.equal(res.skippedEncryptedCount, 2)
  assert.equal(res.oldestLoadedSeq, 1)
  assert.equal(res.newestLoadedSeq, 7)
  assert.equal(res.totalMatched, 3)
  assert.deepEqual(
    res.hits.map((h) => h.seq),
    [7, 6, 2],
  )
  for (const hit of res.hits) {
    assert.equal(
      hit.snippet.slice(hit.matchStart, hit.matchEnd).toLowerCase(),
      'key rotation',
    )
    assert.equal(
      hit.parts.map((p) => p.text).join(''),
      hit.snippet,
    )
    assert.equal(
      hit.parts.some((p) => p.matched && p.text.toLowerCase() === 'key rotation'),
      true,
    )
  }
})

test('handles regex metacharacters safely in keyword search', () => {
  const res = searchGroupMessagesLocally(sampleEvents, {
    keyword: '[e2ee]+(v2)',
  })
  assert.deepEqual(
    res.hits.map((h) => h.seq),
    [6],
  )
  assert.equal(res.hits[0].snippet.slice(res.hits[0].matchStart, res.hits[0].matchEnd), '[E2EE]+(v2)')
})

test('filters by sender key, free-text sender name/ID, and combined keyword + sender', () => {
  const agentDisplayMap = new Map([['node-alice:sec-auditor', '小安']])

  // Exact agent key filter without keyword
  const byAgentKey = searchGroupMessagesLocally(sampleEvents, {
    sender: 'agent:node-alice:sec-auditor',
    agentDisplayMap,
  })
  assert.deepEqual(
    byAgentKey.hits.map((h) => h.seq),
    [6],
  )
  assert.equal(byAgentKey.hits[0].senderLabel, '小安')
  assert.equal(byAgentKey.hits[0].matchStart, -1)
  assert.equal(byAgentKey.hits[0].matchEnd, -1)

  // Free-text sender filter (matches agent ID case-insensitively)
  const byAgentId = searchGroupMessagesLocally(sampleEvents, {
    sender: 'SEC-AUDITOR',
    agentDisplayMap,
  })
  assert.deepEqual(
    byAgentId.hits.map((h) => h.seq),
    [6],
  )

  // Combined keyword + sender filter
  const combined = searchGroupMessagesLocally(sampleEvents, {
    keyword: 'rotation',
    sender: 'bob',
  })
  assert.deepEqual(
    combined.hits.map((h) => h.seq),
    [7],
  )
  assert.equal(combined.hits[0].senderLabel, 'Bob')

  // Empty keyword + empty sender yields no hits while still reporting scan stats
  const emptyQuery = searchGroupMessagesLocally(sampleEvents, { keyword: '   ', sender: '' })
  assert.equal(emptyQuery.hits.length, 0)
  assert.equal(emptyQuery.scannedCount, 3)
  assert.equal(emptyQuery.skippedEncryptedCount, 2)
})

test('buildSearchSnippet truncates long messages around match with exact highlight offsets', () => {
  const longBody =
    '前文非常长的背景讨论内容用于测试摘录窗口裁剪是否准确且不会破坏高亮位置，' +
    '这里出现第一个关键令牌 TokenAlpha 需要被准确截断在视野中间，' +
    '紧接着后面还有一大段补充说明文字以及第二个 TokenAlpha 和收尾总结内容。'

  const info = buildSearchSnippet(longBody, 'tokenalpha', 48)
  assert.equal(info.matchCount, 2)
  assert.equal(info.snippet.startsWith('…'), true)
  assert.equal(info.snippet.endsWith('…'), true)
  assert.equal(
    info.snippet.slice(info.matchStart, info.matchEnd).toLowerCase(),
    'tokenalpha',
  )
  assert.equal(
    info.parts.map((p) => p.text).join(''),
    info.snippet,
  )
  assert.equal(
    info.parts.filter((p) => p.matched).length >= 1,
    true,
  )
})

test('collectGroupSearchSenders counts only decrypted messages and sorts by count DESC', () => {
  const extraEvents = [
    ...sampleEvents,
    {
      seq: 8,
      kind: 'message',
      sender_node_id: 'node-bob',
      sender_name: 'Bob',
      body: 'Second decrypted message from Bob',
      payload: {},
      created_at: '2026-12-08T10:07:00Z',
    },
  ]
  const senders = collectGroupSearchSenders(extraEvents)
  assert.deepEqual(
    senders.map((s) => ({ key: s.key, label: s.label, count: s.messageCount, isAgent: s.isAgent })),
    [
      { key: 'node:node-bob', label: 'Bob', count: 2, isAgent: false },
      { key: 'agent:node-alice:sec-auditor', label: '安全审计官', count: 1, isAgent: true },
      { key: 'node:node-alice', label: 'Alice', count: 1, isAgent: false },
    ],
  )
})

test('buildAroundSeqWindow and mergeGroupEventsBySeq handle anchor pagination cleanly', () => {
  assert.deepEqual(buildAroundSeqWindow(50, 80), { afterSeq: 9, beforeSeq: 91 })
  assert.deepEqual(buildAroundSeqWindow(5, 80), { afterSeq: 0, beforeSeq: 46 })

  const merged = mergeGroupEventsBySeq(
    [
      { seq: 101, body: 'old-101' },
      { seq: 102, body: 'old-102' },
    ],
    [
      { seq: 50, body: 'anchor-50' },
      { seq: 101, body: 'updated-101' },
    ],
  )
  assert.deepEqual(merged, [
    { seq: 50, body: 'anchor-50' },
    { seq: 101, body: 'updated-101' },
    { seq: 102, body: 'old-102' },
  ])
})

test('api.ts and group-chat-pane.tsx wire aroundSeq pagination and client-only E2EE search', () => {
  assert.match(apiSource, /buildAroundSeqWindow/)
  assert.match(apiSource, /aroundSeq\?: number/)
  assert.match(apiSource, /params\.set\('around_seq'/)

  assert.match(paneSource, /searchGroupMessagesLocally/)
  assert.match(paneSource, /collectGroupSearchSenders/)
  assert.match(paneSource, /group-message-search-panel/)
  assert.match(paneSource, /getGroupEvents\(targetGroupId, 0, 80, undefined, seq\)/)
  assert.match(paneSource, /加载更早历史再搜/)
  assert.match(paneSource, /仅本地已解密搜索/)
})
