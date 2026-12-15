import assert from 'node:assert/strict'
import test from 'node:test'

import {
  MAX_TERM_TABS,
  mergeRemoteTerminalSessions,
  nextActiveTabAfterClose,
  nextTermTab,
  resolveTerminalShortcut,
  sortTermTabs,
} from './src/lib/workbench-terminal.ts'

function keyEvent(overrides = {}) {
  return {
    type: 'keydown',
    key: '',
    ctrlKey: false,
    shiftKey: false,
    altKey: false,
    metaKey: false,
    repeat: false,
    ...overrides,
  }
}

test('支持超过 4 个终端标签，并在关闭中间标签后复用最小编号', () => {
  assert.equal(MAX_TERM_TABS, 16)

  const fiveTabs = Array.from({ length: 5 }, (_, idx) => ({
    id: `term-${idx + 1}`,
    label: `终端 ${idx + 1}`,
  }))
  assert.deepEqual(nextTermTab(fiveTabs), { id: 'term-6', label: '终端 6' })

  const withGap = [
    { id: 'term-1', label: '终端 1' },
    { id: 'term-3', label: '终端 3' },
    { id: 'term-4', label: '终端 4' },
  ]
  assert.deepEqual(nextTermTab(withGap), { id: 'term-2', label: '终端 2' })
})

test('sortTermTabs 按数字顺序排列 term-2 到 term-10', () => {
  const sorted = sortTermTabs([
    { id: 'term-10', label: '终端 10' },
    { id: 'custom-b', label: 'custom-b' },
    { id: 'term-2', label: '终端 2' },
    { id: 'term-1', label: '终端 1' },
    { id: 'custom-a', label: 'custom-a' },
  ])
  assert.deepEqual(
    sorted.map((tab) => tab.id),
    ['term-1', 'term-2', 'term-10', 'custom-a', 'custom-b'],
  )
})

test('mergeRemoteTerminalSessions 恢复存活会话、去重、跳过已关闭标签并限制上限', () => {
  const current = [{ id: 'term-1', label: '终端 1' }]
  const closedIds = new Set(['term-3'])
  const remote = [
    { id: 'term-1', title: '重复的终端 1' },
    { id: 'term-3', title: '已关闭终端' },
    { id: 'term-10', title: '' },
    { id: 'term-2', title: '构建窗口' },
    ...Array.from({ length: 20 }, (_, i) => ({
      id: `term-${i + 11}`,
      title: `终端 ${i + 11}`,
    })),
  ]

  const merged = mergeRemoteTerminalSessions(current, remote, closedIds)
  assert.equal(merged.length, MAX_TERM_TABS)
  assert.equal(merged.some((t) => t.id === 'term-3'), false)
  assert.equal(merged.filter((t) => t.id === 'term-1').length, 1)
  assert.deepEqual(merged.slice(0, 3), [
    { id: 'term-1', label: '终端 1' },
    { id: 'term-2', label: '构建窗口' },
    { id: 'term-10', label: '终端 10' },
  ])
})

test('nextActiveTabAfterClose 正确选择关闭后的下一个激活标签', () => {
  const tabs = [
    { id: 'term-1', label: '终端 1' },
    { id: 'term-2', label: '终端 2' },
    { id: 'term-3', label: '终端 3' },
  ]

  assert.equal(nextActiveTabAfterClose(tabs, 'term-2', 'term-1'), 'term-1')
  assert.equal(nextActiveTabAfterClose(tabs, 'term-2', 'term-2'), 'term-3')
  assert.equal(nextActiveTabAfterClose(tabs, 'term-3', 'term-3'), 'term-2')
  assert.equal(nextActiveTabAfterClose(tabs, 'term-1', 'term-1'), 'term-2')
})

test('resolveTerminalShortcut: Ctrl+C 有选区时复制并清空选区，无选区时透传 SIGINT', () => {
  const ctrlC = keyEvent({ key: 'c', ctrlKey: true })
  const ctrlCapsC = keyEvent({ key: 'C', ctrlKey: true })

  assert.deepEqual(
    resolveTerminalShortcut(ctrlC, { hasSelection: true, isMac: false, isTauri: false }),
    { kind: 'copy', clearSelection: true, preventDefault: true },
  )
  assert.deepEqual(
    resolveTerminalShortcut(ctrlCapsC, { hasSelection: true, isMac: true, isTauri: true }),
    { kind: 'copy', clearSelection: true, preventDefault: true },
  )
  assert.deepEqual(
    resolveTerminalShortcut(ctrlC, { hasSelection: false, isMac: false, isTauri: false }),
    { kind: 'pass' },
  )
})

test('resolveTerminalShortcut: Ctrl+Shift+C / Ctrl+Insert / macOS Cmd+C 复制行为', () => {
  const ctrlShiftC = keyEvent({ key: 'C', ctrlKey: true, shiftKey: true })
  const ctrlInsert = keyEvent({ key: 'Insert', ctrlKey: true })
  const cmdC = keyEvent({ key: 'c', metaKey: true })

  assert.deepEqual(
    resolveTerminalShortcut(ctrlShiftC, { hasSelection: false, isMac: false, isTauri: false }),
    { kind: 'copy', clearSelection: false, preventDefault: true },
  )
  assert.deepEqual(
    resolveTerminalShortcut(ctrlInsert, { hasSelection: false, isMac: false, isTauri: true }),
    { kind: 'copy', clearSelection: false, preventDefault: true },
  )
  assert.deepEqual(
    resolveTerminalShortcut(cmdC, { hasSelection: true, isMac: true, isTauri: true }),
    { kind: 'copy', clearSelection: false, preventDefault: true },
  )
  assert.deepEqual(
    resolveTerminalShortcut(cmdC, { hasSelection: false, isMac: true, isTauri: true }),
    { kind: 'pass' },
  )
})

test('resolveTerminalShortcut: Ctrl+Shift+V / Shift+Insert / Ctrl+V / Cmd+V 粘贴行为', () => {
  const ctrlShiftV = keyEvent({ key: 'V', ctrlKey: true, shiftKey: true })
  const shiftInsert = keyEvent({ key: 'Insert', shiftKey: true })
  const ctrlV = keyEvent({ key: 'v', ctrlKey: true })
  const cmdV = keyEvent({ key: 'v', metaKey: true })

  assert.deepEqual(
    resolveTerminalShortcut(ctrlShiftV, { hasSelection: false, isMac: false, isTauri: false }),
    { kind: 'paste', mode: 'clipboard', preventDefault: true },
  )
  assert.deepEqual(
    resolveTerminalShortcut(shiftInsert, { hasSelection: false, isMac: false, isTauri: false }),
    { kind: 'paste', mode: 'clipboard', preventDefault: true },
  )
  assert.deepEqual(
    resolveTerminalShortcut(ctrlV, { hasSelection: false, isMac: false, isTauri: true }),
    { kind: 'paste', mode: 'clipboard', preventDefault: true },
  )
  assert.deepEqual(
    resolveTerminalShortcut(ctrlV, { hasSelection: false, isMac: false, isTauri: false }),
    { kind: 'paste', mode: 'native', preventDefault: false },
  )
  assert.deepEqual(
    resolveTerminalShortcut(ctrlV, { hasSelection: false, isMac: true, isTauri: false }),
    { kind: 'pass' },
  )
  assert.deepEqual(
    resolveTerminalShortcut(cmdV, { hasSelection: false, isMac: true, isTauri: true }),
    { kind: 'paste', mode: 'clipboard', preventDefault: true },
  )
  assert.deepEqual(
    resolveTerminalShortcut(cmdV, { hasSelection: false, isMac: true, isTauri: false }),
    { kind: 'paste', mode: 'native', preventDefault: false },
  )
})

test('resolveTerminalShortcut: Ctrl+A / Ctrl+D / Ctrl+L 等常规终端控制键全部放行', () => {
  for (const key of ['a', 'd', 'l', 'r', 'z']) {
    assert.deepEqual(
      resolveTerminalShortcut(keyEvent({ key, ctrlKey: true }), {
        hasSelection: true,
        isMac: false,
        isTauri: true,
      }),
      { kind: 'pass' },
    )
  }
})
