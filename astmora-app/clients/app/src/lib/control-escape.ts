export interface DoubleAltTracker {
  onKeyDown: (key: string, code: string, repeat: boolean, altKey: boolean) => void
  onKeyUp: (key: string, code: string, nowMs: number) => boolean
  reset: () => void
}

function isAltKey(key: string, code: string): boolean {
  return key === 'Alt' || code === 'AltLeft' || code === 'AltRight'
}

/**
 * Tracks standalone double-tap Alt presses while ignoring held repeats and Alt+<key> combos
 * (such as Alt+Tab, Alt+F4, Alt+Left).
 */
export function createDoubleAltTracker(windowMs = 420): DoubleAltTracker {
  let altDown = false
  let altComboUsed = false
  let lastAltTapAt = 0

  return {
    onKeyDown(key, code, repeat, altKey) {
      if (isAltKey(key, code)) {
        if (!repeat) {
          altDown = true
          altComboUsed = false
        }
        return
      }
      if (altDown || altKey) {
        altComboUsed = true
        lastAltTapAt = 0
      }
    },
    onKeyUp(key, code, nowMs) {
      if (!isAltKey(key, code)) {
        return false
      }
      const wasCombo = altComboUsed
      altDown = false
      altComboUsed = false
      if (wasCombo) {
        return false
      }
      if (lastAltTapAt > 0 && nowMs - lastAltTapAt <= windowMs) {
        lastAltTapAt = 0
        return true
      }
      lastAltTapAt = nowMs
      return false
    },
    reset() {
      altDown = false
      altComboUsed = false
      lastAltTapAt = 0
    },
  }
}

export function isLoopbackHost(hostname: string): boolean {
  const h = hostname.trim().toLowerCase()
  return h === 'localhost' || h === '127.0.0.1' || h === '::1' || h === '[::1]'
}

export function shouldHideLocalCursor(opts: {
  interactive: boolean
  isPhone: boolean
  status: string
  useLocalSyncedCursor: boolean
  isLoopbackSelfControl: boolean
}): boolean {
  return (
    opts.interactive &&
    !opts.isPhone &&
    opts.status === 'live' &&
    !opts.useLocalSyncedCursor &&
    !opts.isLoopbackSelfControl
  )
}
