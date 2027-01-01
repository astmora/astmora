import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  clampRosterWidth,
  defaultRosterWidth,
  maxRosterWidth,
  readRosterWidth,
  ROSTER_DEFAULT,
  ROSTER_MAX,
  ROSTER_MIN,
  ROSTER_WIDTH_KEY,
  writeRosterWidth,
} from './src/lib/roster-width.ts'

const messagesSource =
  readFileSync(new URL('./src/screens/messages.tsx', import.meta.url), 'utf8') +
  '\n' +
  readFileSync(new URL('./src/screens/messages/roster-sidebar.tsx', import.meta.url), 'utf8')

function createMemoryStorage(initial = {}) {
  const map = new Map(Object.entries(initial))
  return {
    getItem(key) {
      return map.has(key) ? map.get(key) : null
    },
    setItem(key, value) {
      map.set(key, String(value))
    },
  }
}

test('defaultRosterWidth scales across viewports and stays wider than legacy 268px', () => {
  assert.equal(defaultRosterWidth(768), 280)
  assert.equal(defaultRosterWidth(1023), 280)
  assert.equal(defaultRosterWidth(1024), ROSTER_DEFAULT)
  assert.equal(defaultRosterWidth(1280), 320)
  assert.equal(defaultRosterWidth(1440), 320)
  assert.equal(defaultRosterWidth(1800), 340)
  assert.equal(defaultRosterWidth(2560), 340)
  assert.equal(defaultRosterWidth(undefined), ROSTER_DEFAULT)
  assert.equal(defaultRosterWidth(Number.NaN), ROSTER_DEFAULT)

  for (const width of [768, 1024, 1280, 1440, 1800]) {
    assert.ok(defaultRosterWidth(width) > 268)
  }
})

test('maxRosterWidth and clampRosterWidth enforce bounds, 50% cap, rounding, and fallback', () => {
  assert.equal(maxRosterWidth(), ROSTER_MAX)
  assert.equal(maxRosterWidth(1600), ROSTER_MAX)
  assert.equal(maxRosterWidth(900), 450)
  assert.equal(maxRosterWidth(400), ROSTER_MIN)
  assert.equal(maxRosterWidth(0), ROSTER_MAX)

  assert.equal(clampRosterWidth(120), ROSTER_MIN)
  assert.equal(clampRosterWidth(800), ROSTER_MAX)
  assert.equal(clampRosterWidth(500, 900), 450)
  assert.equal(clampRosterWidth(300, 400), ROSTER_MIN)
  assert.equal(clampRosterWidth(333.6), 334)
  assert.equal(clampRosterWidth(Number.NaN), ROSTER_DEFAULT)
  assert.equal(clampRosterWidth(Number.POSITIVE_INFINITY, 520), 260)
})

test('readRosterWidth and writeRosterWidth handle missing, invalid, throwing, and persisted values', () => {
  assert.equal(readRosterWidth(createMemoryStorage(), 1280), 320)
  assert.equal(readRosterWidth(createMemoryStorage({ [ROSTER_WIDTH_KEY]: '' }), 1800), 340)
  assert.equal(readRosterWidth(createMemoryStorage({ [ROSTER_WIDTH_KEY]: '   ' }), 900), 280)
  assert.equal(readRosterWidth(createMemoryStorage({ [ROSTER_WIDTH_KEY]: 'abc' }), 1440), 320)
  assert.equal(readRosterWidth(createMemoryStorage({ [ROSTER_WIDTH_KEY]: '100' }), 1440), ROSTER_MIN)
  assert.equal(readRosterWidth(createMemoryStorage({ [ROSTER_WIDTH_KEY]: '999' }), 1440), ROSTER_MAX)

  const throwingStorage = {
    getItem() {
      throw new Error('blocked')
    },
    setItem() {
      throw new Error('blocked')
    },
  }
  assert.equal(readRosterWidth(throwingStorage, 1280), 320)
  assert.equal(writeRosterWidth(385.4, throwingStorage), 385)

  const storage = createMemoryStorage()
  assert.equal(writeRosterWidth(412.7, storage), 413)
  assert.equal(storage.getItem(ROSTER_WIDTH_KEY), '413')
  assert.equal(readRosterWidth(storage, 1280), 413)
})

test('messages screen replaces fixed 268px roster width with resizable sidebar wiring', () => {
  assert.doesNotMatch(messagesSource, /w-\[268px\]/)
  assert.match(messagesSource, /style=\{isMobile \? undefined : \{ width: rosterWidth \}\}/)
  assert.match(messagesSource, /min-w-\[240px\]/)
  assert.match(messagesSource, /max-w-\[50%\]/)

  assert.match(messagesSource, /role="separator"/)
  assert.match(messagesSource, /aria-label="调整消息列表宽度"/)
  assert.match(messagesSource, /cursor-col-resize/)
  assert.match(messagesSource, /onPointerDown=\{onRosterResizeDown\}/)
  assert.match(messagesSource, /onDoubleClick=\{resetRosterWidth\}/)
  assert.match(messagesSource, /onKeyDown=\{onRosterResizeKey\}/)

  assert.match(messagesSource, /pointerup/)
  assert.match(messagesSource, /pointercancel/)
  assert.match(messagesSource, /lostpointercapture/)
})
