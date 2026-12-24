import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

import {
  isInteractiveTitlebarTarget,
  shouldStartWindowDrag,
  WINDOW_DRAG_THRESHOLD_PX,
} from './src/lib/window-drag.ts'

const appDir = path.dirname(fileURLToPath(import.meta.url))
const readSrc = (rel) => fs.readFileSync(path.join(appDir, rel), 'utf8')

function makeEl(tagName, attrs = {}, parentElement = null) {
  return {
    tagName,
    parentElement,
    getAttribute(name) {
      return Object.prototype.hasOwnProperty.call(attrs, name) ? attrs[name] : null
    },
  }
}

test('shouldStartWindowDrag requires pointer movement beyond drag threshold to protect double-click', () => {
  assert.equal(shouldStartWindowDrag({ x: 100, y: 20 }, { x: 100, y: 20 }), false)
  assert.equal(shouldStartWindowDrag({ x: 100, y: 20 }, { x: 102, y: 21 }), false)
  assert.equal(
    shouldStartWindowDrag({ x: 100, y: 20 }, { x: 100 + WINDOW_DRAG_THRESHOLD_PX, y: 20 }),
    true,
  )
  assert.equal(shouldStartWindowDrag({ x: 100, y: 20 }, { x: 103, y: 23 }), true)
})

test('isInteractiveTitlebarTarget blocks buttons, tabs, menus, and opt-out nodes while allowing blank titlebar areas', () => {
  const header = makeEl('HEADER')
  const spacer = makeEl('DIV', {}, header)
  const labelSpan = makeEl('SPAN', {}, spacer)
  assert.equal(isInteractiveTitlebarTarget(spacer, header), false)
  assert.equal(isInteractiveTitlebarTarget(labelSpan, header), false)

  const button = makeEl('BUTTON', {}, header)
  const iconInsideBtn = makeEl('SVG', {}, button)
  assert.equal(isInteractiveTitlebarTarget(button, header), true)
  assert.equal(isInteractiveTitlebarTarget(iconInsideBtn, header), true)

  const tab = makeEl('DIV', { role: 'tab' }, header)
  const tabText = makeEl('SPAN', {}, tab)
  assert.equal(isInteractiveTitlebarTarget(tabText, header), true)

  const menu = makeEl('DIV', { role: 'menu' }, header)
  assert.equal(isInteractiveTitlebarTarget(menu, header), true)

  const optOut = makeEl('DIV', { 'data-no-window-drag': 'true' }, header)
  const optOutChild = makeEl('DIV', {}, optOut)
  assert.equal(isInteractiveTitlebarTarget(optOutChild, header), true)

  const tauriFalse = makeEl('DIV', { 'data-tauri-drag-region': 'false' }, header)
  assert.equal(isInteractiveTitlebarTarget(tauriFalse, header), true)
})

test('DesktopTitlebar uses unified useDesktopWindowDrag without conflicting data-tauri-drag-region', () => {
  const src = readSrc('src/components/layout/desktop-titlebar.tsx')
  assert.match(src, /useDesktopWindowDrag/)
  assert.match(src, /<header[\s\S]*?\{\.\.\.titlebarDragHandlers\}/)
  // Mixing data-tauri-drag-region with React handlers causes double-toggle on Windows double-click.
  assert.doesNotMatch(src, /data-tauri-drag-region/)
})

test('RemoteControlWindowScreen desktop header uses useDesktopWindowDrag and syncs maximize on resize', () => {
  const src = readSrc('src/screens/remote-control-window.tsx')
  assert.match(src, /useDesktopWindowDrag/)
  assert.match(src, /<header[\s\S]*?ref=\{desktopHeaderRef\}[\s\S]*?\{\.\.\.desktopHeaderDragHandlers\}/)
  assert.match(src, /window\.addEventListener\('resize', syncMaximized\)/)
})
