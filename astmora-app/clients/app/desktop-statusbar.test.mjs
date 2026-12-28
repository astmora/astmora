import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  clearStatusBarItems,
  DESKTOP_STATUSBAR_HEIGHT_PX,
  listStatusBarItems,
  readStatusBarVisible,
  registerStatusBarItem,
  resetStatusBarVisibleCache,
  setStatusBarVisible,
  STATUSBAR_VISIBLE_KEY,
  summarizeStatusBarMesh,
  summarizeStatusBarRuntime,
  toggleStatusBarVisible,
} from './src/lib/status-bar.ts'

const read = (rel) => readFileSync(new URL(rel, import.meta.url), 'utf8')

test('status bar registry orders contributions by priority and side and supports cleanup', () => {
  clearStatusBarItems()
  const stopB = registerStatusBarItem({ id: 'b-item', side: 'left', priority: 20, label: 'B' })
  const stopA = registerStatusBarItem({ id: 'a-item', side: 'left', priority: 10, label: 'A' })
  const stopR = registerStatusBarItem({ id: 'r-item', side: 'right', priority: 5, label: 'R' })

  assert.deepEqual(
    listStatusBarItems('left').map((i) => i.id),
    ['a-item', 'b-item'],
  )
  assert.deepEqual(
    listStatusBarItems('right').map((i) => i.id),
    ['r-item'],
  )

  stopA()
  assert.deepEqual(
    listStatusBarItems('left').map((i) => i.id),
    ['b-item'],
  )

  stopB()
  stopR()
  assert.deepEqual(listStatusBarItems(), [])
})

test('status bar visibility defaults to true and persists across toggles', () => {
  const store = new Map()
  globalThis.localStorage = {
    getItem: (k) => store.get(k) ?? null,
    setItem: (k, v) => store.set(k, String(v)),
    removeItem: (k) => store.delete(k),
  }
  resetStatusBarVisibleCache()

  assert.equal(DESKTOP_STATUSBAR_HEIGHT_PX, 26)
  assert.equal(readStatusBarVisible(), true)

  assert.equal(toggleStatusBarVisible(), false)
  assert.equal(store.get(STATUSBAR_VISIBLE_KEY), '0')
  assert.equal(readStatusBarVisible(), false)

  setStatusBarVisible(true)
  assert.equal(store.get(STATUSBAR_VISIBLE_KEY), '1')
  assert.equal(readStatusBarVisible(), true)

  delete globalThis.localStorage
  resetStatusBarVisibleCache()
})

test('summarizeStatusBarRuntime handles idle, active live runs, deduplication, and draining', () => {
  const idle = summarizeStatusBarRuntime({
    default_model: 'glm-5.3',
    runtime: { active_turns: 0, active_forks: 0, active_background_jobs: 0, draining: false },
    live_runs: [],
  })
  assert.equal(idle.activeCount, 0)
  assert.equal(idle.label, '')
  assert.equal(idle.defaultModel, 'glm-5.3')

  const busy = summarizeStatusBarRuntime({
    default_model: 'glm-5.3',
    runtime: { active_turns: 2, active_forks: 0, active_background_jobs: 0, draining: false },
    live_runs: [
      { id: 'r1', agent_id: 'dev', agent_name: '开发专家', session_id: 'main', title: '修复测试', model: 'glm-5.3' },
      { id: 'r1', agent_id: 'dev', agent_name: '开发专家', session_id: 'main', title: '重复项' },
      { id: 'r2', agent_id: 'qa', agent_name: '测试专家', session_id: 'chat-1', title: '验证接口', last_tool: 'run_shell' },
    ],
  })
  assert.equal(busy.activeRuns.length, 2)
  assert.equal(busy.activeCount, 2)
  assert.equal(busy.label, '2 运行中')
  assert.equal(busy.tone, 'ok')

  const draining = summarizeStatusBarRuntime({
    runtime: { draining: true, active_turns: 1 },
    live_runs: [],
  })
  assert.equal(draining.draining, true)
  assert.equal(draining.tone, 'warn')
  assert.match(draining.label, /排空中/)
})

test('summarizeStatusBarMesh reflects mesh readiness and compute share peers', () => {
  const offline = summarizeStatusBarMesh({ status: 'offline' }, { providerIds: [], acpIds: [], peers: [] })
  assert.equal(offline.online, false)
  assert.equal(offline.label, 'Mesh 未连接')
  assert.doesNotMatch(offline.title, /设备管理配置组网与算力分享/)

  const connecting = summarizeStatusBarMesh({ status: 'connecting' }, { providerIds: [], acpIds: [], peers: [] })
  assert.equal(connecting.online, false)
  assert.equal(connecting.label, 'Mesh 连接中…')
  assert.equal(connecting.tone, 'warn')

  const errored = summarizeStatusBarMesh(
    { status: 'error', last_error: 'hub timeout' },
    { providerIds: [], acpIds: [], peers: [] },
  )
  assert.equal(errored.online, false)
  assert.equal(errored.label, 'Mesh 未连接')
  assert.match(errored.title, /hub timeout/)

  const withPeers = summarizeStatusBarMesh(
    { status: 'ready', device_name: 'home-server-dev' },
    {
      providerIds: ['env-default'],
      acpIds: [],
      peers: [{ online: true }, { online: false }],
    },
  )
  assert.equal(withPeers.online, true)
  assert.equal(withPeers.label, 'Mesh · 共享算力 1/2')
  assert.equal(withPeers.tone, 'ok')
})

test('shell, sidebar, overlays, and command menu cleanly integrate DesktopStatusBar', () => {
  const shellSource = read('./src/shell.tsx')
  const sidebarSource = read('./src/components/ui/sidebar.tsx')
  const decisionSource = read('./src/components/decision-modal.tsx')
  const pipSource = read('./src/components/global-virtual-screen-pip.tsx')
  const cmdSource = read('./src/components/command-menu.tsx')
  const barSource = read('./src/components/layout/desktop-statusbar.tsx')
  const appSidebarSource = read('./src/components/layout/app-sidebar.tsx')

  assert.match(shellSource, /<DesktopStatusBar\s*\/>/)
  assert.match(shellSource, /<GlobalHubConsoleController\s*\/>/)
  assert.match(shellSource, /--desktop-statusbar-height/)
  assert.match(sidebarSource, /--desktop-statusbar-height/)
  assert.match(decisionSource, /useStatusBarVisible/)
  assert.match(pipSource, /useStatusBarVisible/)
  assert.match(cmdSource, /toggleStatusBarVisible/)
  assert.match(cmdSource, /openHubConsole\('evolution'\)/)
  assert.match(barSource, /<HostSpaceSwitcher\s+variant="statusbar"\s*\/>/)
  assert.match(barSource, /openHubConsole\('evolution'\)/)
  assert.match(appSidebarSource, /\{!statusBarVisible && <HostSpaceSwitcher variant="rail" \/>\}/)

  // Ensure bottom status bar itself never uses role="dialog" or native-overlay markers that collapse Tauri native browser
  assert.doesNotMatch(barSource, /role="dialog"/)
  const footerOpenTag = barSource.match(/<footer\b[\s\S]*?>/)?.[0] ?? ''
  assert.ok(footerOpenTag.length > 0, 'DesktopStatusBar should render a <footer> root')
  assert.doesNotMatch(footerOpenTag, /data-native-overlay/)
})
