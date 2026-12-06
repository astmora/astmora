import assert from 'node:assert/strict'
import test from 'node:test'

import { captureDesktopRegion, parseSlurpGeometry } from './desktop-screenshot.mjs'

test('parses niri slurp geometry', () => {
  assert.equal(parseSlurpGeometry(Buffer.from('-120,32 640x480\n')), '-120,32 640x480')
  assert.throws(() => parseSlurpGeometry('  \n'), /有效选区/)
})

test('escape cancels without a file', async () => {
  const bytes = await captureDesktopRegion({
    env: { WAYLAND_DISPLAY: 'wayland-1' },
    run: async () => ({ code: 1, stdout: Buffer.alloc(0), stderr: Buffer.alloc(0) }),
  })
  assert.equal(bytes, null)
})

test('grim receives the slurp region', async () => {
  const png = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0, 0, 0, 0, 1])
  let geometry = ''
  const bytes = await captureDesktopRegion({
    env: { WAYLAND_DISPLAY: 'wayland-1' },
    run: async (command, args) => {
      if (command === 'slurp') {
        return { code: 0, stdout: Buffer.from('10,20 30x40\n'), stderr: Buffer.alloc(0) }
      }
      geometry = args.join(' ')
      return { code: 0, stdout: png, stderr: Buffer.alloc(0) }
    },
  })
  assert.equal(geometry, '-g 10,20 30x40 -')
  assert.equal(bytes?.equals(png), true)
})

test('missing slurp does not pretend a page capture happened', async () => {
  const calls = []
  const bytes = await captureDesktopRegion({
    env: { WAYLAND_DISPLAY: 'wayland-1' },
    run: async (command) => {
      calls.push(command)
      if (command === 'slurp') {
        const error = new Error('not found')
        error.code = 'ENOENT'
        throw error
      }
      return { code: 1, stdout: Buffer.alloc(0), stderr: Buffer.alloc(0) }
    },
  })
  assert.equal(bytes, null)
  assert.deepEqual(calls, ['slurp', 'gnome-screenshot'])
})
