import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  CREATE_PROJECT_DIALOG_TITLE_ID,
  DIALOG_FOCUSABLE_SELECTOR,
  dialogAriaProps,
  isBackdropClick,
  isFocusableElement,
  nextFocusableIndex,
  shouldDismissOnEscape,
} from './src/lib/modal-dismiss.ts'

const hubSource = readFileSync(
  new URL('./src/components/projects/ProjectHubView.tsx', import.meta.url),
  'utf8',
)

test('Escape dismisses the dialog only when no async create/clone is running', () => {
  assert.equal(shouldDismissOnEscape('Escape', false), true)
  assert.equal(shouldDismissOnEscape('Escape', true), false, '创建中/克隆中 must not be interrupted')
  assert.equal(shouldDismissOnEscape('Enter', false), false)
  assert.equal(shouldDismissOnEscape('Tab', false), false)
})

test('backdrop dismissal requires the click to land on the backdrop itself', () => {
  const backdrop = { id: 'backdrop' }
  const panel = { id: 'panel' }
  assert.equal(isBackdropClick(backdrop, backdrop), true)
  assert.equal(isBackdropClick(panel, backdrop), false, 'content clicks must not close the dialog')
  assert.equal(isBackdropClick(null, backdrop), false)
})

test('focus trap wraps in both directions and enters from outside', () => {
  assert.equal(nextFocusableIndex(0, 3, false), 1)
  assert.equal(nextFocusableIndex(2, 3, false), 0, 'Tab on last element wraps to first')
  assert.equal(nextFocusableIndex(0, 3, true), 2, 'Shift+Tab on first element wraps to last')
  assert.equal(nextFocusableIndex(1, 3, true), 0)
  assert.equal(nextFocusableIndex(-1, 3, false), 0, 'focus outside enters at first')
  assert.equal(nextFocusableIndex(-1, 3, true), 2, 'focus outside + Shift+Tab enters at last')
  assert.equal(nextFocusableIndex(0, 0, false), -1, 'empty dialog is a no-op')
})

test('dialog aria props expose modal semantics tied to the title', () => {
  assert.deepEqual(dialogAriaProps(CREATE_PROJECT_DIALOG_TITLE_ID), {
    role: 'dialog',
    'aria-modal': true,
    'aria-labelledby': CREATE_PROJECT_DIALOG_TITLE_ID,
  })
  assert.match(DIALOG_FOCUSABLE_SELECTOR, /button:not\(\[disabled\]\)/)
})

test('hidden / disabled nodes never join the focus trap', () => {
  assert.equal(isFocusableElement(null), false)
  const hidden = { hasAttribute: () => false, getClientRects: () => [] }
  const visible = { hasAttribute: () => false, getClientRects: () => [{}] }
  const disabled = { hasAttribute: (n) => n === 'disabled', getClientRects: () => [{}] }
  assert.equal(isFocusableElement(hidden), false)
  assert.equal(isFocusableElement(visible), true)
  assert.equal(isFocusableElement(disabled), false)
})

test('新建项目 dialog carries role/aria-modal/aria-labelledby (工单 #17 regression guard)', () => {
  const idx = hubSource.indexOf('data-testid="project-create-dialog"')
  assert.ok(idx > 0, 'dialog panel must exist')
  const block = hubSource.slice(idx - 200, idx + 400)
  assert.match(block, /dialogAriaProps\(CREATE_PROJECT_DIALOG_TITLE_ID\)/)
  assert.match(block, /ref=\{createDialogRef\}/)
  assert.match(
    hubSource,
    /<h3\s+id=\{CREATE_PROJECT_DIALOG_TITLE_ID\}/,
    'title heading must be the aria-labelledby target',
  )
})

test('backdrop click closes unless busy, and content clicks are ignored', () => {
  const idx = hubSource.indexOf('data-testid="project-create-backdrop"')
  assert.ok(idx > 0, 'backdrop must exist')
  const block = hubSource.slice(idx, idx + 700)
  assert.match(block, /if \(createBusy\) return/)
  assert.match(block, /isBackdropClick\(e\.target, e\.currentTarget\)/)
  assert.match(block, /closeCreateModal\(\)/)
})

test('Escape listener + focus restore + focus trap are wired for the create dialog', () => {
  assert.match(hubSource, /shouldDismissOnEscape\(e\.key, createBusy\)/)
  assert.match(hubSource, /nextFocusableIndex\(/)
  assert.match(hubSource, /createOpenPrevRef\.current && !createOpen/)
  assert.match(hubSource, /trigger\.focus\(\)/)
  assert.match(hubSource, /createTriggerRef\.current = null/, 'submit success must not steal focus back')
})

test('every openCreateModal entry point remembers its trigger button', () => {
  const opens = hubSource.match(/openCreateModal\(/g) ?? []
  const remembered = hubSource.match(/rememberCreateTrigger\(e\.currentTarget\)/g) ?? []
  // 5 call sites (the declaration is `const openCreateModal = (`); each one remembers its trigger.
  assert.equal(opens.length, 5)
  assert.equal(remembered.length, 5)
})

test('no bare setCreateOpen(false) escape hatches remain in the dialog UI', () => {
  const closes = hubSource.match(/setCreateOpen\(false\)/g) ?? []
  // Only openCreateModal's counterpart closeCreateModal + submitCreate success path.
  assert.equal(closes.length, 2, 'all dismissals must go through closeCreateModal()')
})
