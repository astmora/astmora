import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  CHUNK_RELOAD_COOLDOWN_MS,
  CHUNK_RELOAD_STORAGE_KEY,
  clearChunkReloadGuard,
  installChunkErrorRecovery,
  isChunkLoadError,
  loadWithChunkRecovery,
  probeSameOriginReachable,
  readLastChunkReloadAt,
  recoverFromChunkLoadError,
  reloadPageForChunkUpdate,
  resetChunkRecoveryStateForTest,
} from './src/lib/lazy-recovery.ts'

function createMemoryStorage() {
  const map = new Map()
  return {
    getItem(key) {
      return map.has(key) ? map.get(key) : null
    },
    setItem(key, value) {
      map.set(key, String(value))
    },
    removeItem(key) {
      map.delete(key)
    },
  }
}

test('isChunkLoadError identifies browser/WebKit stale-module errors and ignores normal runtime errors', () => {
  // Exact WebKitGTK / Safari error from live server upgrade while desktop window stayed open
  assert.equal(isChunkLoadError(new TypeError('Importing a module script failed.')), true)
  // Chromium / WebView2
  assert.equal(
    isChunkLoadError(
      new TypeError(
        'Failed to fetch dynamically imported module: http://127.0.0.1:3000/assets/workbench-files-pane-RCsvnDo_.js',
      ),
    ),
    true,
  )
  // Firefox
  assert.equal(
    isChunkLoadError(new TypeError('error loading dynamically imported module: /assets/settings.js')),
    true,
  )
  // Vite CSS preload
  assert.equal(isChunkLoadError(new Error('Unable to preload CSS for /assets/vendor-xterm.css')), true)
  // Named ChunkLoadError
  const named = new Error('Loading chunk 42 failed')
  named.name = 'ChunkLoadError'
  assert.equal(isChunkLoadError(named), true)
  // Wrapped via cause
  const wrapped = new Error('Route failed', {
    cause: new TypeError('Importing a module script failed.'),
  })
  assert.equal(isChunkLoadError(wrapped), true)

  // Non-chunk errors must NOT trigger page reloads
  assert.equal(isChunkLoadError(new ReferenceError('foo is not defined')), false)
  assert.equal(isChunkLoadError(new TypeError("Cannot read properties of undefined (reading 'x')")), false)
  assert.equal(isChunkLoadError(null), false)
  assert.equal(isChunkLoadError(undefined), false)
})

test('recoverFromChunkLoadError reloads once when reachable and enforces cooldown to prevent loops', async () => {
  const storage = createMemoryStorage()
  let reloads = 0
  let clock = 1_700_000_000_000

  const first = await recoverFromChunkLoadError({
    storage,
    now: () => clock,
    probeReachable: async () => true,
    reload: () => {
      reloads += 1
    },
  })
  assert.equal(first, true)
  assert.equal(reloads, 1)
  assert.equal(readLastChunkReloadAt(storage), clock)

  // Immediate retry within cooldown must NOT reload again
  clock += 3_000
  const second = await recoverFromChunkLoadError({
    storage,
    now: () => clock,
    probeReachable: async () => true,
    reload: () => {
      reloads += 1
    },
  })
  assert.equal(second, false)
  assert.equal(reloads, 1)

  // After cooldown expires, recovery is allowed again
  clock += CHUNK_RELOAD_COOLDOWN_MS
  const third = await recoverFromChunkLoadError({
    storage,
    now: () => clock,
    probeReachable: async () => true,
    reload: () => {
      reloads += 1
    },
  })
  assert.equal(third, true)
  assert.equal(reloads, 2)

  clearChunkReloadGuard(storage)
  assert.equal(storage.getItem(CHUNK_RELOAD_STORAGE_KEY), null)
})

test('recoverFromChunkLoadError skips reload when server is unreachable', async () => {
  const storage = createMemoryStorage()
  let reloads = 0

  const recovered = await recoverFromChunkLoadError({
    storage,
    now: () => 1_700_000_000_000,
    probeReachable: async () => false,
    reload: () => {
      reloads += 1
    },
  })

  assert.equal(recovered, false)
  assert.equal(reloads, 0)
  assert.equal(readLastChunkReloadAt(storage), 0)
})

test('probeSameOriginReachable retries once during brief server restart and accepts <500 responses', async () => {
  let attempts = 0
  const reachableAfterRestart = await probeSameOriginReachable({
    protocol: 'http:',
    href: 'http://127.0.0.1:3000/home?agent=intelligence-hub',
    retryDelayMs: 5,
    fetchFn: async (url, init) => {
      attempts += 1
      assert.equal(url, 'http://127.0.0.1:3000/')
      assert.equal(init?.method, 'HEAD')
      if (attempts === 1) {
        throw new TypeError('Failed to fetch')
      }
      return new Response(null, { status: 200 })
    },
  })
  assert.equal(reachableAfterRestart, true)
  assert.equal(attempts, 2)

  // Auth-gated 401 still proves the server is live and serving fresh HTML
  const reachableWhenAuthGated = await probeSameOriginReachable({
    protocol: 'http:',
    href: 'http://127.0.0.1:3000/home',
    retryDelayMs: 0,
    fetchFn: async () => new Response(null, { status: 401 }),
  })
  assert.equal(reachableWhenAuthGated, true)

  // Persistent 503 stays unreachable
  const down = await probeSameOriginReachable({
    protocol: 'http:',
    href: 'http://127.0.0.1:3000/home',
    retryDelayMs: 0,
    fetchFn: async () => new Response(null, { status: 503 }),
  })
  assert.equal(down, false)

  // Non-HTTP custom Tauri scheme skips network probe
  const tauriOk = await probeSameOriginReachable({
    protocol: 'tauri:',
    href: 'tauri://localhost/home',
    fetchFn: async () => {
      throw new Error('should not fetch')
    },
  })
  assert.equal(tauriOk, true)
})

test('loadWithChunkRecovery passes through success, ignores non-chunk errors, and reloads on stale chunks', async () => {
  const ok = await loadWithChunkRecovery(async () => ({ default: 'ok' }))
  assert.deepEqual(ok, { default: 'ok' })

  const storage = createMemoryStorage()
  let reloads = 0
  await assert.rejects(
    () =>
      loadWithChunkRecovery(
        async () => {
          throw new Error('normal module bug')
        },
        {
          storage,
          probeReachable: async () => true,
          reload: () => {
            reloads += 1
          },
          holdBeforeRejectMs: 5,
        },
      ),
    /normal module bug/,
  )
  assert.equal(reloads, 0)

  // Stale chunk triggers reload and holds briefly before rejecting if reload did not unload the page
  await assert.rejects(
    () =>
      loadWithChunkRecovery(
        async () => {
          throw new TypeError('Importing a module script failed.')
        },
        {
          storage,
          now: () => 1_700_000_000_000,
          probeReachable: async () => true,
          reload: () => {
            reloads += 1
          },
          holdBeforeRejectMs: 5,
        },
      ),
    /Importing a module script failed/,
  )
  assert.equal(reloads, 1)

  // Manual reload helper stamps cooldown timestamp before calling reload
  let manualReloads = 0
  reloadPageForChunkUpdate({
    storage,
    now: () => 1_700_000_050_000,
    reload: () => {
      manualReloads += 1
    },
  })
  assert.equal(manualReloads, 1)
  assert.equal(readLastChunkReloadAt(storage), 1_700_000_050_000)
})

test('installChunkErrorRecovery attaches and detaches vite:preloadError listener cleanly', () => {
  resetChunkRecoveryStateForTest()
  const listeners = new Map()
  const fakeWindow = {
    addEventListener(type, fn) {
      listeners.set(type, fn)
    },
    removeEventListener(type, fn) {
      if (listeners.get(type) === fn) listeners.delete(type)
    },
  }
  const dispose = installChunkErrorRecovery(fakeWindow)
  assert.equal(typeof listeners.get('vite:preloadError'), 'function')
  dispose()
  assert.equal(listeners.has('vite:preloadError'), false)
})

test('main.tsx, right-workbench.tsx, and error-boundary.tsx wire chunk recovery and panel isolation', () => {
  const mainSrc = readFileSync(new URL('./src/main.tsx', import.meta.url), 'utf8')
  const workbenchSrc = readFileSync(
    new URL('./src/components/right-workbench.tsx', import.meta.url),
    'utf8',
  )
  const boundarySrc = readFileSync(
    new URL('./src/components/error-boundary.tsx', import.meta.url),
    'utf8',
  )

  assert.match(mainSrc, /installChunkErrorRecovery\(\)/)
  assert.match(mainSrc, /lazyWithRecovery\(loader\)/)
  assert.doesNotMatch(mainSrc, /\blazy\(/)

  assert.match(workbenchSrc, /lazyWithRecovery\(/)
  assert.doesNotMatch(workbenchSrc, /\blazy\(/)
  for (const panelLabel of ['助理', '面板', '变更', '终端', '浏览器', '隔离屏', '文件']) {
    assert.match(
      workbenchSrc,
      new RegExp(`<AppErrorBoundary scope="panel" label="${panelLabel}"`),
      `RightWorkbench pane "${panelLabel}" must be isolated by AppErrorBoundary`,
    )
  }

  assert.match(boundarySrc, /isChunkLoadError\(/)
  assert.match(boundarySrc, /reloadPageForChunkUpdate\(/)
})
