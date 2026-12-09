import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  APPS_COLLAB_AGENT_KEY,
  APPS_DESKTOP_RENDER_MODE_KEY,
  formatBrowserContextPrompt,
  formatLeaseRemaining,
  mergeActionTrail,
  projectViewportPointToPercent,
  projectViewportRectToPercent,
  readAppsDesktopRenderMode,
  readPreferredCollabAgentId,
  shouldHandleHudApprovalShortcut,
  writeAppsDesktopRenderMode,
  writePreferredCollabAgentId,
} from './src/lib/browser-collab.ts'

const appWebviewPaneSource = readFileSync(
  new URL('./src/components/apps/app-webview-pane.tsx', import.meta.url),
  'utf8',
)
const appCdpStageSource = readFileSync(
  new URL('./src/components/apps/app-cdp-stage.tsx', import.meta.url),
  'utf8',
)
const workbenchPaneSource = readFileSync(
  new URL('./src/components/workbench-browser-pane.tsx', import.meta.url),
  'utf8',
)
const ghostHudSource = readFileSync(
  new URL('./src/components/browser-ghost-hud.tsx', import.meta.url),
  'utf8',
)
const agentDrawerSource = readFileSync(
  new URL('./src/components/apps/app-agent-drawer.tsx', import.meta.url),
  'utf8',
)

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

test('readAppsDesktopRenderMode defaults to native and persists cdp toggle', () => {
  const storage = createMemoryStorage()
  assert.equal(readAppsDesktopRenderMode(storage), 'native')

  writeAppsDesktopRenderMode('cdp', storage)
  assert.equal(storage.getItem(APPS_DESKTOP_RENDER_MODE_KEY), 'cdp')
  assert.equal(readAppsDesktopRenderMode(storage), 'cdp')

  writeAppsDesktopRenderMode('native', storage)
  assert.equal(readAppsDesktopRenderMode(storage), 'native')
})

test('readPreferredCollabAgentId persists and restores agent id', () => {
  const storage = createMemoryStorage()
  assert.equal(readPreferredCollabAgentId(storage), '')
  writePreferredCollabAgentId(' proj-dev ', storage)
  assert.equal(storage.getItem(APPS_COLLAB_AGENT_KEY), 'proj-dev')
  assert.equal(readPreferredCollabAgentId(storage), 'proj-dev')
})

test('projectViewportPointToPercent and projectViewportRectToPercent map coords accurately', () => {
  assert.deepEqual(projectViewportPointToPercent(640, 400, { width: 1280, height: 800 }), {
    leftPct: 50,
    topPct: 50,
  })
  assert.deepEqual(projectViewportPointToPercent(-20, 2000, { width: 1280, height: 800 }), {
    leftPct: 0,
    topPct: 100,
  })
  assert.equal(projectViewportPointToPercent(undefined, 100, { width: 1280, height: 800 }), null)

  assert.deepEqual(
    projectViewportRectToPercent({ x: 320, y: 200, width: 640, height: 200 }, { width: 1280, height: 800 }),
    {
      leftPct: 25,
      topPct: 25,
      widthPct: 50,
      heightPct: 25,
    },
  )
  assert.equal(projectViewportRectToPercent({ x: 10, y: 10, width: 0, height: 20 }, { width: 1280, height: 800 }), null)
})

test('mergeActionTrail updates existing approval/seq entries and caps trail length', () => {
  const base = {
    seq: 1,
    agent_id: 'hub',
    action: 'click',
    label: '点击 删除',
    risk_level: 'high',
    status: 'awaiting_approval',
    approval_id: 'ap-1',
    ts_ms: 1000,
  }
  const updated = { ...base, seq: 2, status: 'approved', ts_ms: 2000 }
  const merged = mergeActionTrail([base], updated, 5)
  assert.equal(merged.length, 1)
  assert.equal(merged[0]?.status, 'approved')

  let trail = []
  for (let i = 1; i <= 7; i += 1) {
    trail = mergeActionTrail(
      trail,
      {
        seq: i,
        agent_id: 'hub',
        action: 'click',
        label: `step-${i}`,
        risk_level: 'normal',
        status: 'done',
        ts_ms: i * 100,
      },
      5,
    )
  }
  assert.equal(trail.length, 5)
  assert.equal(trail[0]?.label, 'step-7')
  assert.equal(trail[4]?.label, 'step-3')
})

test('formatLeaseRemaining formats minute and second countdowns clearly', () => {
  assert.equal(formatLeaseRemaining(10_000, 5_000), '即将到期')
  assert.equal(formatLeaseRemaining(45_000, 0), '45 秒')
  assert.equal(formatLeaseRemaining(125_000, 0), '2 分 5 秒')
  assert.equal(formatLeaseRemaining(120_000, 0), '2 分钟')
})

test('shouldHandleHudApprovalShortcut ignores visible form inputs but allows canvas and hidden IME proxy', () => {
  assert.equal(shouldHandleHudApprovalShortcut(null), true)
  assert.equal(shouldHandleHudApprovalShortcut({ tagName: 'CANVAS' }), true)
  assert.equal(shouldHandleHudApprovalShortcut({ tagName: 'INPUT' }), false)
  assert.equal(shouldHandleHudApprovalShortcut({ tagName: 'SELECT' }), false)
  assert.equal(shouldHandleHudApprovalShortcut({ tagName: 'DIV', isContentEditable: true }), false)
  assert.equal(
    shouldHandleHudApprovalShortcut({ tagName: 'TEXTAREA', getAttribute: () => null }),
    false,
  )
  assert.equal(
    shouldHandleHudApprovalShortcut({
      tagName: 'TEXTAREA',
      getAttribute: (name) => (name === 'aria-hidden' ? 'true' : null),
    }),
    true,
  )
})

test('formatBrowserContextPrompt formats title, url, errors, interactive items, and question', () => {
  const out = formatBrowserContextPrompt({
    question: '为什么接口 500 了？',
    leaseMode: 'interactive',
    includeErrors: true,
    context: {
      ok: true,
      agent_id: 'apps',
      tab_id: 't1',
      url: 'https://internal.local/orders',
      title: '订单后台',
      selection: 'Error 500',
      text: '订单列表加载失败',
      console_errors: [{ level: 'error', text: 'Uncaught TypeError', url: 'app.js', line: 42 }],
      network_failures: [{ method: 'GET', status: 500, url: 'https://internal.local/api/orders' }],
      snapshot: {
        interactive: [{ role: 'button', label: '重试加载', selector: '#retry' }],
      },
    },
  })
  assert.match(out, /订单后台/)
  assert.match(out, /允许操作此页授权/)
  assert.match(out, /Uncaught TypeError/)
  assert.match(out, /GET 500/)
  assert.match(out, /#retry/)
  assert.match(out, /为什么接口 500 了？/)
})

test('Phase 1 components wire Desktop dual-engine, AppAgentDrawer, and BrowserGhostHud', () => {
  assert.match(appWebviewPaneSource, /readAppsDesktopRenderMode/)
  assert.match(appWebviewPaneSource, /handleToggleDesktopRenderMode/)
  assert.match(appWebviewPaneSource, /<AppAgentDrawer\b/)
  assert.match(appWebviewPaneSource, /问 Agent/)
  assert.match(appCdpStageSource, /<BrowserGhostHud\b/)
  assert.match(appCdpStageSource, /msg\.type === 'agent_action'/)
  assert.match(workbenchPaneSource, /<BrowserGhostHud\b/)
  assert.match(workbenchPaneSource, /msg\.type === 'agent_action'/)
  assert.match(ghostHudSource, /收回控制权/)
  assert.match(ghostHudSource, /确认放行/)
  assert.match(agentDrawerSource, /\/api\/browser\/context/)
  assert.match(agentDrawerSource, /\/api\/browser\/leases/)
})
