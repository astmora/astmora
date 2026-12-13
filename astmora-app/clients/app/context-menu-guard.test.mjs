import assert from 'node:assert/strict'
import test from 'node:test'

import { shouldAllowNativeContextMenu } from './src/interaction.ts'

function fakeElement({
  tagName = 'DIV',
  type = undefined,
  disabled = false,
  isContentEditable = false,
  matches = [],
} = {}) {
  const matchSet = new Set(matches)
  const el = {
    tagName,
    type,
    disabled,
    isContentEditable,
    closest(selector) {
      for (const part of selector.split(',').map((s) => s.trim())) {
        if (matchSet.has(part) || part.toUpperCase() === tagName.toUpperCase()) {
          return el
        }
      }
      return null
    },
  }
  return el
}

test('常规界面区域默认拦截浏览器原生右键菜单', () => {
  const div = fakeElement({ tagName: 'DIV' })
  const button = fakeElement({ tagName: 'BUTTON' })
  const select = fakeElement({ tagName: 'SELECT' })

  assert.equal(shouldAllowNativeContextMenu(div, null), false)
  assert.equal(shouldAllowNativeContextMenu(button, null), false)
  assert.equal(shouldAllowNativeContextMenu(select, null), false)
  assert.equal(shouldAllowNativeContextMenu(null, null), false)
})

test('文本输入框、多行文本框与 contenteditable 放行原生右键菜单以保留复制粘贴', () => {
  const textInput = fakeElement({ tagName: 'INPUT', type: 'text' })
  const searchInput = fakeElement({ tagName: 'INPUT', type: 'search' })
  const textarea = fakeElement({ tagName: 'TEXTAREA' })
  const editable = fakeElement({ tagName: 'DIV', isContentEditable: true })
  const insideEditable = fakeElement({
    tagName: 'SPAN',
    matches: ['[contenteditable="true"]'],
  })

  assert.equal(shouldAllowNativeContextMenu(textInput, null), true)
  assert.equal(shouldAllowNativeContextMenu(searchInput, null), true)
  assert.equal(shouldAllowNativeContextMenu(textarea, null), true)
  assert.equal(shouldAllowNativeContextMenu(editable, null), true)
  assert.equal(shouldAllowNativeContextMenu(insideEditable, null), true)
})

test('禁用输入框和非文本类 input 拦截原生右键菜单', () => {
  const disabledInput = fakeElement({ tagName: 'INPUT', type: 'text', disabled: true })
  const disabledTextarea = fakeElement({ tagName: 'TEXTAREA', disabled: true })
  const checkbox = fakeElement({ tagName: 'INPUT', type: 'checkbox' })
  const range = fakeElement({ tagName: 'INPUT', type: 'range' })

  assert.equal(shouldAllowNativeContextMenu(disabledInput, null), false)
  assert.equal(shouldAllowNativeContextMenu(disabledTextarea, null), false)
  assert.equal(shouldAllowNativeContextMenu(checkbox, null), false)
  assert.equal(shouldAllowNativeContextMenu(range, null), false)
})

test('仅当右键目标落在非空文本选区内时放行原生复制菜单；画布/菜单/按钮始终拦截', () => {
  const paragraph = fakeElement({ tagName: 'P' })
  const otherDiv = fakeElement({ tagName: 'DIV' })
  const canvas = fakeElement({ tagName: 'CANVAS' })
  const menuItem = fakeElement({ tagName: 'DIV', matches: ['[role="menuitem"]'] })

  const activeSelection = {
    isCollapsed: false,
    toString: () => 'selected message text',
    containsNode: (node) => node === paragraph || node === canvas || node === menuItem,
  }
  const collapsedSelection = {
    isCollapsed: true,
    toString: () => '',
    containsNode: () => true,
  }

  assert.equal(shouldAllowNativeContextMenu(paragraph, activeSelection), true)
  assert.equal(shouldAllowNativeContextMenu(otherDiv, activeSelection), false)
  assert.equal(shouldAllowNativeContextMenu(paragraph, collapsedSelection), false)
  assert.equal(shouldAllowNativeContextMenu(canvas, activeSelection), false)
  assert.equal(shouldAllowNativeContextMenu(menuItem, activeSelection), false)
})

test('支持 data-allow-native-contextmenu 显式放行与开发模式 Shift+右键调试逃生口', () => {
  const optOut = fakeElement({
    tagName: 'DIV',
    matches: ['[data-allow-native-contextmenu]'],
  })
  const plain = fakeElement({ tagName: 'DIV' })

  assert.equal(shouldAllowNativeContextMenu(optOut, null), true)
  assert.equal(
    shouldAllowNativeContextMenu(plain, null, { allowDevShift: true, shiftKey: true }),
    true,
  )
  assert.equal(
    shouldAllowNativeContextMenu(plain, null, { allowDevShift: false, shiftKey: true }),
    false,
  )
})
