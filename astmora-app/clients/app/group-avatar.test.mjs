import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  sliceMembersIntoWechatRows,
  wechatGroupCellMetrics,
  wechatGroupGridRows,
} from './src/lib/group-avatar-grid.ts'

const faceSource = readFileSync(new URL('./src/face.tsx', import.meta.url), 'utf8')
const messagesSource =
  readFileSync(new URL('./src/screens/messages.tsx', import.meta.url), 'utf8') +
  '\n' +
  readFileSync(new URL('./src/screens/messages/roster-sidebar.tsx', import.meta.url), 'utf8')
const contactsSource = readFileSync(new URL('./src/screens/contacts.tsx', import.meta.url), 'utf8')
const contextMenuSource = readFileSync(
  new URL('./src/components/agent-context-menu.tsx', import.meta.url),
  'utf8',
)

test('wechatGroupGridRows matches standard WeChat 1-to-9 mosaic row patterns', () => {
  assert.deepEqual(wechatGroupGridRows(0), [])
  assert.deepEqual(wechatGroupGridRows(1), [1])
  assert.deepEqual(wechatGroupGridRows(2), [2])
  assert.deepEqual(wechatGroupGridRows(3), [1, 2])
  assert.deepEqual(wechatGroupGridRows(4), [2, 2])
  assert.deepEqual(wechatGroupGridRows(5), [2, 3])
  assert.deepEqual(wechatGroupGridRows(6), [3, 3])
  assert.deepEqual(wechatGroupGridRows(7), [1, 3, 3])
  assert.deepEqual(wechatGroupGridRows(8), [2, 3, 3])
  assert.deepEqual(wechatGroupGridRows(9), [3, 3, 3])
  assert.deepEqual(wechatGroupGridRows(15), [3, 3, 3])
})

test('wechatGroupCellMetrics fits inside container bounds across avatar sizes', () => {
  for (const container of [16, 22, 26, 36, 40, 56]) {
    for (let count = 1; count <= 9; count++) {
      const m = wechatGroupCellMetrics(container, count)
      const totalWidth = m.padding * 2 + m.cols * m.cellPx + (m.cols - 1) * m.gap
      const totalHeight = m.padding * 2 + m.rows.length * m.cellPx + (m.rows.length - 1) * m.gap
      assert.ok(
        totalWidth <= container + 0.05,
        `width overflow for size=${container}, count=${count}: ${totalWidth}`,
      )
      assert.ok(
        totalHeight <= container + 0.05,
        `height overflow for size=${container}, count=${count}: ${totalHeight}`,
      )
      assert.ok(m.cellPx >= 3)
    }
  }
})

test('sliceMembersIntoWechatRows preserves order and caps at 9 tiles', () => {
  const members = Array.from({ length: 12 }, (_, i) => `m${i + 1}`)
  const rows = sliceMembersIntoWechatRows(members)
  assert.deepEqual(rows, [
    ['m1', 'm2', 'm3'],
    ['m4', 'm5', 'm6'],
    ['m7', 'm8', 'm9'],
  ])
  assert.deepEqual(sliceMembersIntoWechatRows(['a', 'b', 'c']), [['a'], ['b', 'c']])
  assert.deepEqual(sliceMembersIntoWechatRows(['a', 'b', 'c', 'd', 'e']), [
    ['a', 'b'],
    ['c', 'd', 'e'],
  ])
})

test('Face, GroupAvatar, Messages, and Contacts wire custom avatar uploads and WeChat mosaics', () => {
  assert.match(faceSource, /useAgentAvatarUrl/)
  assert.match(faceSource, /data-custom-avatar="true"/)
  assert.match(faceSource, /data-group-avatar="mosaic"/)
  assert.match(messagesSource, /<GroupAvatar[\s\S]*groupAvatars\[g\.id\]/)
  assert.match(messagesSource, /<AgentRenameDialog/)
  assert.match(contextMenuSource, /<AgentAvatarPicker/)
  assert.match(contactsSource, /<AgentAvatarPicker/)
})
