import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

import { resolveKeepAliveRouteKey } from './src/lib/route-search.ts'
import { defaultRouteDisplayInfo } from './src/lib/workspace-tabs-store.ts'
import { summarizeMemberAddrs, formatTunBytes } from './src/lib/mesh-addr-utils.ts'

const appDir = path.dirname(fileURLToPath(import.meta.url))
const readSrc = (rel) => fs.readFileSync(path.join(appDir, rel), 'utf8')

test('remote-control route is registered in keep-alive routing, tabs, main, and sidebar', () => {
  assert.equal(resolveKeepAliveRouteKey('/remote-control'), '/remote-control')
  assert.equal(resolveKeepAliveRouteKey('/remote-control/session'), '/remote-control')
  assert.deepEqual(defaultRouteDisplayInfo('/remote-control', {}), { title: '远程控制' })

  const mainSrc = readSrc('src/main.tsx')
  assert.match(mainSrc, /path:\s*'\/remote-control'/)
  assert.match(mainSrc, /'\/remote-control':\s*RemoteControlScreen/)

  const sidebarSrc = readSrc('src/components/layout/app-sidebar.tsx')
  assert.match(sidebarSrc, /to="\/remote-control"/)
  assert.match(sidebarSrc, /远程控制/)
})

test('RemoteControlScreen wires dual invite codes, refresh icons, SSE auto-rotation, and zero-discovery connect', () => {
  const screenSrc = readSrc('src/screens/remote-control.tsx')
  assert.match(screenSrc, /getControlInvites/)
  assert.match(screenSrc, /refreshControlInvite/)
  assert.match(screenSrc, /setControlInviteEnabled/)
  assert.match(screenSrc, /connectControlByCode/)
  assert.match(screenSrc, /controlEventsSseUrl/)
  assert.match(screenSrc, /control_invite_rotated/)
  assert.match(screenSrc, /control_session_revoked/)
  assert.match(screenSrc, /aria-label="刷新一次性邀请码"/)
  assert.match(screenSrc, /aria-label="刷新永久邀请码"/)
  assert.match(screenSrc, /source:\s*'control_session'/)
  assert.match(screenSrc, /不会被自动发现/)
})

test('VirtualScreenStage and RemoteControlWindowScreen route control_session over local daemon endpoints', () => {
  const stageSrc = readSrc('src/components/virtual-screen-stage.tsx')
  assert.match(stageSrc, /asset\.source === 'control_session'/)
  assert.match(stageSrc, /\/api\/control\/sessions\/\$\{encodeURIComponent\(asset\.id\)\}\/screen\/stream/)
  assert.match(stageSrc, /localWebsocketUrl/)

  const winSrc = readSrc('src/screens/remote-control-window.tsx')
  assert.match(winSrc, /rawSource === 'control_session'/)
  assert.match(winSrc, /invokeControlSessionAction/)
})

test('MeshGroupsPanel and DeviceHostsHub enforce login-only Mesh (no anonymous mode) and account-equals-group with fixed invite codes', () => {
  const panelSrc = readSrc('src/components/mesh-groups-panel.tsx')
  assert.match(panelSrc, /authenticateMeshHub/)
  assert.match(panelSrc, /unbindMeshHubAccount/)
  assert.doesNotMatch(panelSrc, /createMeshGroup\b/)
  assert.doesNotMatch(panelSrc, /deleteMeshGroup\b/)
  assert.doesNotMatch(panelSrc, /创建分组/)
  assert.doesNotMatch(panelSrc, /免账号匿名模式/)
  assert.doesNotMatch(panelSrc, /匿名设备密钥/)
  assert.match(panelSrc, /需要登录/)
  assert.match(panelSrc, /joinMeshGroupByCode/)
  assert.match(panelSrc, /createMeshGroupInvite/)
  assert.match(panelSrc, /removeMeshGroupMember/)
  assert.match(panelSrc, /switchToMeshNode/)
  assert.match(panelSrc, /openVirtualScreenPip/)
  assert.match(panelSrc, /我的账号分组/)
  assert.match(panelSrc, /分组固定邀请码/)
  assert.match(panelSrc, /服务器启动命令/)
  assert.match(panelSrc, /扫码加入二维码/)
  assert.match(panelSrc, /qr_svg/)
  assert.match(panelSrc, /startCameraScan/)
  assert.match(panelSrc, /BarcodeDetector/)

  const hubSrc = readSrc('src/components/device-hosts-hub.tsx')
  assert.match(hubSrc, /<MeshGroupsPanel/)
  assert.doesNotMatch(hubSrc, /connectMeshAnonymous/)
  assert.doesNotMatch(hubSrc, /离线设备/)
  assert.doesNotMatch(hubSrc, /通过匹配添加设备/)
  assert.match(hubSrc, /切回本机/)

  const rcSrc = readSrc('src/screens/remote-control.tsx')
  assert.doesNotMatch(rcSrc, /connectMeshAnonymous/)
  assert.match(rcSrc, /需先登录账号/)

  const switcherSrc = readSrc('src/components/host-space-switcher.tsx')
  assert.match(switcherSrc, /n\.relation === 'mesh_group'/)
  assert.match(switcherSrc, /Mesh 分组/)
})

test('summarizeMemberAddrs classifies LAN/WAN/relay and filters overlay virtual subnets, MeshGroupsPanel renders IPs, and NetworkManagementPanel owns TUN toggle', () => {
  const summary = summarizeMemberAddrs(
    [
      '192.168.31.104:16880',
      '192.168.31.104:55123',
      '100.88.0.5:16880',
      '10.123.45.4:16880',
      '127.0.0.1:16880',
      '116.30.193.50:44123',
      '[2409:815a:3495::1]:16880',
    ],
    'http://47.106.71.234:16881/',
  )
  assert.deepEqual(summary.lanIps, ['192.168.31.104'])
  assert.deepEqual(summary.wanIps, ['116.30.193.50', '2409:815a:3495::1'])
  assert.equal(summary.relayHost, '47.106.71.234')
  assert.equal(formatTunBytes(2048), '2.0 KB')

  const panelSrc = readSrc('src/components/mesh-groups-panel.tsx')
  assert.match(panelSrc, /summarizeMemberAddrs/)
  assert.doesNotMatch(panelSrc, /setMeshTunEnabled/)
  assert.doesNotMatch(panelSrc, /虚拟网卡 \(TUN\)/)
  assert.match(panelSrc, /pingMeshNode/)
  assert.match(panelSrc, /member\.mesh_ip/)
  assert.match(panelSrc, /内网 /)
  assert.match(panelSrc, /公网 /)

  const networkSrc = readSrc('src/components/network-management-panel.tsx')
  assert.match(networkSrc, /setMeshTunEnabled/)
  assert.match(networkSrc, /fetchMeshStatus/)
  assert.match(networkSrc, /虚拟网卡 \(TUN\)/)
  assert.match(networkSrc, /开启虚拟网卡/)
  assert.match(networkSrc, /关闭虚拟网卡/)
})
