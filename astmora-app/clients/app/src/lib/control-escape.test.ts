import { describe, expect, test } from 'bun:test'

import {
  createDoubleAltTracker,
  isLoopbackHost,
  shouldHideLocalCursor,
} from './control-escape'

describe('createDoubleAltTracker', () => {
  test('triggers on two standalone Alt taps within 420ms and resets cleanly', () => {
    const t = createDoubleAltTracker(420)
    t.onKeyDown('Alt', 'AltLeft', false, true)
    expect(t.onKeyUp('Alt', 'AltLeft', 1000)).toBe(false)

    t.onKeyDown('Alt', 'AltLeft', false, true)
    expect(t.onKeyUp('Alt', 'AltLeft', 1320)).toBe(true)

    // Third tap must not immediately re-trigger.
    t.onKeyDown('Alt', 'AltLeft', false, true)
    expect(t.onKeyUp('Alt', 'AltLeft', 1450)).toBe(false)
  })

  test('does not trigger when taps exceed windowMs', () => {
    const t = createDoubleAltTracker(420)
    t.onKeyDown('Alt', 'AltRight', false, true)
    expect(t.onKeyUp('Alt', 'AltRight', 1000)).toBe(false)

    t.onKeyDown('Alt', 'AltRight', false, true)
    expect(t.onKeyUp('Alt', 'AltRight', 1500)).toBe(false)
  })

  test('does not trigger on held repeating Alt keydown followed by one keyup', () => {
    const t = createDoubleAltTracker(420)
    t.onKeyDown('Alt', 'AltLeft', false, true)
    t.onKeyDown('Alt', 'AltLeft', true, true)
    t.onKeyDown('Alt', 'AltLeft', true, true)
    expect(t.onKeyUp('Alt', 'AltLeft', 1200)).toBe(false)
  })

  test('does not trigger after Alt+Tab combo followed by standalone Alt', () => {
    const t = createDoubleAltTracker(420)
    t.onKeyDown('Alt', 'AltLeft', false, true)
    t.onKeyDown('Tab', 'Tab', false, true)
    expect(t.onKeyUp('Alt', 'AltLeft', 1100)).toBe(false)

    t.onKeyDown('Alt', 'AltLeft', false, true)
    expect(t.onKeyUp('Alt', 'AltLeft', 1250)).toBe(false)
  })

  test('reset clears pending tap state', () => {
    const t = createDoubleAltTracker(420)
    t.onKeyDown('Alt', 'AltLeft', false, true)
    expect(t.onKeyUp('Alt', 'AltLeft', 1000)).toBe(false)

    t.reset()

    t.onKeyDown('Alt', 'AltLeft', false, true)
    expect(t.onKeyUp('Alt', 'AltLeft', 1150)).toBe(false)
  })
})

describe('isLoopbackHost', () => {
  test('detects loopback hostnames and rejects LAN IPs', () => {
    expect(isLoopbackHost('localhost')).toBe(true)
    expect(isLoopbackHost('127.0.0.1')).toBe(true)
    expect(isLoopbackHost('::1')).toBe(true)
    expect(isLoopbackHost('[::1]')).toBe(true)
    expect(isLoopbackHost('192.168.31.110')).toBe(false)
    expect(isLoopbackHost('astmora.example.com')).toBe(false)
  })
})

describe('shouldHideLocalCursor', () => {
  test('keeps local cursor visible during loopback self-control', () => {
    expect(
      shouldHideLocalCursor({
        interactive: true,
        isPhone: false,
        status: 'live',
        useLocalSyncedCursor: false,
        isLoopbackSelfControl: true,
      }),
    ).toBe(false)
  })

  test('hides local cursor for normal remote desktop live sessions', () => {
    expect(
      shouldHideLocalCursor({
        interactive: true,
        isPhone: false,
        status: 'live',
        useLocalSyncedCursor: false,
        isLoopbackSelfControl: false,
      }),
    ).toBe(true)
  })

  test('keeps local cursor visible when read-only or synced local cursor mode is active', () => {
    expect(
      shouldHideLocalCursor({
        interactive: false,
        isPhone: false,
        status: 'live',
        useLocalSyncedCursor: false,
        isLoopbackSelfControl: false,
      }),
    ).toBe(false)
    expect(
      shouldHideLocalCursor({
        interactive: true,
        isPhone: false,
        status: 'live',
        useLocalSyncedCursor: true,
        isLoopbackSelfControl: false,
      }),
    ).toBe(false)
  })
})
