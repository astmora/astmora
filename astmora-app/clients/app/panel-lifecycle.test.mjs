import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

// Issue #34 contract: passive panel-browser tab lifecycle (eviction / idle reclaim)
// must be broadcast (`panel-browser:tab_closed`), reconciled into a restorable
// dormant card in the frontend, and never silently drift or die as a dead card.

const paneSource = readFileSync(
  new URL('./src/components/workbench-browser-pane.tsx', import.meta.url),
  'utf8',
)
const rustSource = readFileSync(
  new URL('../desktop/src-tauri/src/panel_browser.rs', import.meta.url),
  'utf8',
)

test('backend broadcasts tab_closed on every real close path with a machine-readable reason', () => {
  // Event name is stable and matches the frontend listener exactly.
  assert.ok(rustSource.includes('"panel-browser:tab_closed"'))
  assert.ok(paneSource.includes("'panel-browser:tab_closed'"))
  // All three reasons exist on the backend enum.
  for (const reason of ['evicted_over_limit', 'idle_reclaim', 'user_close']) {
    assert.ok(
      rustSource.includes(reason),
      `backend must define reason ${reason}`,
    )
  }
  // Every passive close path emits: evict_excess_hidden + sweep_idle_hidden emit inside
  // their loops, and the user Close action emits right after remove_tab.
  const evictEmits = rustSource.match(
    /emit_tab_closed\(app, &label, &url, PanelTabClosedReason::EvictedOverLimit\)/g,
  )
  const sweepEmits = rustSource.match(
    /emit_tab_closed\(app, &label, &url, PanelTabClosedReason::IdleReclaim\)/g,
  )
  const closeEmits = rustSource.match(
    /emit_tab_closed\(&app, &label, &url, PanelTabClosedReason::UserClose\)/g,
  )
  assert.equal(evictEmits?.length, 1, 'evict path must broadcast exactly once per closed tab')
  assert.equal(sweepEmits?.length, 1, 'sweep path must broadcast exactly once per reclaimed tab')
  assert.equal(closeEmits?.length, 1, 'user close must broadcast once')
  // The eviction cap is now enforced at open time (pending view counts), so opening the
  // 5th tab deterministically broadcasts the eviction of the oldest tab.
  assert.ok(rustSource.includes('pending_new'))
  assert.ok(rustSource.includes('eviction_plan('))
})

test('frontend maps close reasons: user_close drops, passive reasons flip to dormant', () => {
  // user_close branch removes the card state (never dormant).
  const userCloseBranch = paneSource.match(
    /if \(reason === 'user_close'\) \{\s*\/\/ The user asked for it[\s\S]{0,150}dropNativeTabState\(tabId\)/,
  )
  assert.ok(userCloseBranch, 'user_close must drop the UI card')
  // Passive reasons are explicitly enumerated (no silent catch-all).
  assert.ok(
    paneSource.includes("NATIVE_TAB_CLOSED_REASONS = ['evicted_over_limit', 'idle_reclaim']"),
  )
  // Passive close flips the card to dormant and keeps the URL.
  const dormantFlip = paneSource.match(/dormant: true,\s*url: nextUrl/)
  assert.ok(dormantFlip, 'passive close must keep the URL on the dormant card')
  // Dormant cards never get deleted silently: the drop path is only reachable for
  // user_close (dropNativeTabState) or handleCloseNativeTab.
  const dropCallSites = paneSource.match(/dropNativeTabState\(tabId\)/g) ?? []
  assert.equal(dropCallSites.length, 1, 'dropNativeTabState called from the user_close branch only')
})

test('dormant card is restorable with one click via the #20 transparent rebuild path', () => {
  // The dormant card renders an explicit restorable hint.
  assert.ok(paneSource.includes('已休眠·点击恢复'))
  assert.ok(paneSource.includes('title={`已休眠 · ${tab.url}（点击恢复）`}'))
  // Clicking it re-activates the tab and forces a navigate so the Rust side
  // rebuilds the view (open_site transparent recreate, `recreated: true`).
  assert.match(paneSource, /recreated === true/)
  // Re-activating a dormant tab triggers the forced navigate (dormant-aware effect).
  assert.match(paneSource, /}, \[inNativeMode, activeNativeId\]\)/)
  // The dormant notice is dismissible and auto-expires.
  assert.match(paneSource, /setNativeTabsNotice\(''\)/)
})

test('tab_gone failures reconcile to a dormant card instead of a dead error banner', () => {
  // The show/navigate failure handler distinguishes tab_gone: flip the card to
  // dormant + friendly notice, NOT a raw error banner the user cannot act on.
  assert.match(
    paneSource,
    /if \(result\.code === 'tab_gone'\) \{[\s\S]{0,300}markNativeTabDormant\(/,
  )
  assert.match(paneSource, /'标签页视图已被回收，点击标签即可恢复'/)
  // Cap constant surfaced in the eviction notice so the limit is user-visible.
  assert.match(paneSource, /MAX_ALIVE_NATIVE_TABS = 4/)
  assert.match(paneSource, /已达 \$\{MAX_ALIVE_NATIVE_TABS\} 个活跃标签上限/)
})

test('dormant tab ids may be reused by fresh tabs without losing state isolation', () => {
  // nextNativeTab skips ids held only by dormant cards so a rebuilt view reuses them.
  assert.match(paneSource, /takenByDormant/)
  // NativeBrowserTab carries the dormant flag.
  assert.match(paneSource, /dormant\?: boolean/)
})
