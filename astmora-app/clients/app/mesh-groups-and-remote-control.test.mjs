import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

import { resolveKeepAliveRouteKey } from './src/lib/route-search.ts'
import { defaultRouteDisplayInfo } from './src/lib/workspace-tabs-store.ts'
import { summarizeMemberAddrs, formatTunBytes } from './src/lib/mesh-addr-utils.ts'
import { buildFmp4InitSegment, parseAnnexBAu } from './src/lib/h264-fmp4.ts'
import {
  isH264WsPacket,
  isRefineWsPacket,
  parseH264WsPacket,
  parseRefineWsPacket,
  REFINE_FLAG_TILE_PATCH,
  VIDEO_FLAG_KEEPALIVE,
  VIDEO_FLAG_KEYFRAME,
  WS_BIN_H264_MAGIC,
  WS_BIN_REFINE_MAGIC,
} from './src/lib/h264-stream.ts'
import {
  AdaptiveQualityController,
  detectViewerDeviceProfile,
  normalizeQualityTierMode,
  QUALITY_TIERS,
  resolveLockedTierParams,
} from './src/lib/adaptive-quality.ts'
import {
  classifyClipboardShortcut,
  RemoteClipboardSyncController,
} from './src/lib/remote-clipboard-sync.ts'
import {
  computeMseSegmentDurationTicks,
  computeSafeMseEvictEnd,
  evaluateMseRenderWatchdog,
  resolvePreferredH264Backend,
} from './src/lib/web-h264-player.ts'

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

test('resolvePreferredH264Backend prefers MSE on Linux WebKitGTK auto mode and parseAnnexBAu strips CBR trailing zeros', () => {
  assert.equal(resolvePreferredH264Backend('auto', true, true, true), 'mse')
  assert.equal(resolvePreferredH264Backend('auto', true, false, true), 'webcodecs')
  assert.equal(resolvePreferredH264Backend('auto', true, true, false), 'webcodecs')
  assert.equal(resolvePreferredH264Backend('webcodecs', true, true, true), 'webcodecs')
  assert.equal(resolvePreferredH264Backend('mse', true, true, false), 'mse')

  const raw = new Uint8Array([
    0, 0, 0, 1, 0x09, 0x10,
    0, 0, 0, 1, 0x67, 0x64, 0x00, 0x2a, 0xac, 0x00, 0x00,
    0, 0, 0, 1, 0x68, 0xee, 0x3c, 0x80,
    0, 0, 0, 1, 0x0c, 0xff, 0xff, 0x80,
    0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21, 0x00, 0x00, 0x00, 0x00, 0x00,
  ])
  const parsed = parseAnnexBAu(raw)
  assert.equal(parsed.hasIdr, true)
  assert.equal(parsed.hasVcl, true)
  assert.deepEqual(Array.from(parsed.sps || []), [0x67, 0x64, 0x00, 0x2a, 0xac])
  assert.deepEqual(Array.from(parsed.pps || []), [0x68, 0xee, 0x3c, 0x80])
  // 4-byte AVCC length prefix (4) + 4-byte IDR slice without trailing CBR zeros
  assert.deepEqual(Array.from(parsed.avccSample), [0, 0, 0, 4, 0x65, 0x88, 0x84, 0x21])

  // fMP4 init segment declares BT.709 limited-range `colr` (`nclx` 1/1/1/0) inside `avc1`.
  const initSeg = buildFmp4InitSegment(parsed.sps, parsed.pps, 1920, 1080, 90000)
  const colrSig = [0x63, 0x6f, 0x6c, 0x72, 0x6e, 0x63, 0x6c, 0x78, 0, 1, 0, 1, 0, 1, 0]
  let foundColr = false
  for (let i = 0; i + colrSig.length <= initSeg.length; i++) {
    if (colrSig.every((b, j) => initSeg[i + j] === b)) {
      foundColr = true
      break
    }
  }
  assert.equal(foundColr, true)
})

test('evaluateMseRenderWatchdog ignores paused/static/rvfc-healthy playback and catches black/frozen MSE', () => {
  // Paused (autoplay blocked) must never trigger failover.
  assert.equal(
    evaluateMseRenderWatchdog({
      paused: true,
      hidden: false,
      appendedFrames: 100,
      elapsedSinceFirstAppendMs: 8000,
      rvfcFrames: 0,
      lastRvfcFrames: 0,
      videoWidth: 0,
      qualityTotalFrames: 0,
      lastQualityFrames: 0,
      appendedAtLastProgress: 0,
      elapsedSinceProgressMs: 8000,
    }),
    null,
  )
  // Static/VFR screen where WebKitGTK totalVideoFrames stays at 2 while rVFC advances stays healthy.
  assert.equal(
    evaluateMseRenderWatchdog({
      paused: false,
      hidden: false,
      appendedFrames: 120,
      elapsedSinceFirstAppendMs: 9000,
      rvfcFrames: 42,
      lastRvfcFrames: 38,
      videoWidth: 1920,
      qualityTotalFrames: 2,
      lastQualityFrames: 2,
      appendedAtLastProgress: 40,
      elapsedSinceProgressMs: 5500,
    }),
    null,
  )
  // Zero frames decoded/presented while unpaused triggers failover to WebCodecs.
  assert.ok(
    evaluateMseRenderWatchdog({
      paused: false,
      hidden: false,
      appendedFrames: 14,
      elapsedSinceFirstAppendMs: 3600,
      rvfcFrames: 0,
      lastRvfcFrames: 0,
      videoWidth: 1920,
      qualityTotalFrames: 0,
      lastQualityFrames: 0,
      appendedAtLastProgress: 0,
      elapsedSinceProgressMs: 3600,
    }),
  )
  // Active 60fps stream where BOTH rVFC and playback quality froze triggers failover.
  assert.ok(
    evaluateMseRenderWatchdog({
      paused: false,
      hidden: false,
      appendedFrames: 110,
      elapsedSinceFirstAppendMs: 9500,
      rvfcFrames: 21,
      lastRvfcFrames: 21,
      videoWidth: 1920,
      qualityTotalFrames: 21,
      lastQualityFrames: 21,
      appendedAtLastProgress: 25,
      elapsedSinceProgressMs: 5200,
    }),
  )
})

test('computeSafeMseEvictEnd never evicts inside an active long GOP', () => {
  // Under 10s span -> no eviction needed.
  assert.deepEqual(computeSafeMseEvictEnd(0, 8.5, 0), {
    removeEnd: null,
    shouldRequestIdr: false,
  })
  // Long GOP (>12s) with only initial IDR at t=0 -> request IDR instead of wiping active GOP!
  assert.deepEqual(computeSafeMseEvictEnd(0, 12.5, 0), {
    removeEnd: null,
    shouldRequestIdr: true,
  })
  // Once a fresh IDR arrived at t=9.0 and playback is at t=11.5 -> safely trim [0, 8.95].
  const res = computeSafeMseEvictEnd(0, 11.5, 9.0)
  assert.equal(res.shouldRequestIdr, false)
  assert.ok(res.removeEnd !== null && Math.abs(res.removeEnd - 8.95) < 1e-6)
})

test('computeMseSegmentDurationTicks preserves VFR intervals and compresses excess lag flush-free', () => {
  const nominal60 = 1500
  // Normal lag (<=42ms) preserves true 60fps interval.
  assert.equal(computeMseSegmentDurationTicks(nominal60, 16_667, 0.035, true), 1500)
  // VFR interactive mouse/typing frames (33.3ms = 30fps) preserve full 3000 ticks instead of
  // starving GStreamer into repeated `readyState=2 (WAITING)` rebuffering stalls!
  assert.equal(computeMseSegmentDurationTicks(nominal60, 33_333, 0.035, true), 3000)
  // Mild lag (60ms) gently compresses by 8% (1380 ticks) to hold latency near ~38-45ms.
  assert.equal(computeMseSegmentDurationTicks(nominal60, 16_667, 0.06, true), 1380)
  // Moderate lag (120ms) compresses by 14% (1290 ticks) without touching playbackRate.
  assert.equal(computeMseSegmentDurationTicks(nominal60, 16_667, 0.12, true), 1290)
  // Larger lag (220ms) compresses by 22% (1170 ticks).
  assert.equal(computeMseSegmentDurationTicks(nominal60, 16_667, 0.22, true), 1170)
  // Non-WebKitGTK browsers do not compress durTicks.
  assert.equal(computeMseSegmentDurationTicks(nominal60, 16_667, 0.22, false), 1500)
})

test('parseH264WsPacket keepalive flag and parseRefineWsPacket lossless RGB 4:4:4 packet', () => {
  const h264Buf = new ArrayBuffer(14 + 4)
  const hv = new DataView(h264Buf)
  hv.setUint8(0, WS_BIN_H264_MAGIC)
  hv.setUint8(1, VIDEO_FLAG_KEYFRAME | VIDEO_FLAG_KEEPALIVE)
  hv.setUint16(2, 1920, false)
  hv.setUint16(4, 1080, false)
  hv.setUint32(6, 0, false)
  hv.setUint32(10, 55_000, false)
  new Uint8Array(h264Buf, 14).set([0, 0, 0, 1])
  assert.equal(isH264WsPacket(h264Buf), true)
  const hp = parseH264WsPacket(h264Buf)
  assert.equal(hp?.keyframe, true)
  assert.equal(hp?.keepalive, true)
  assert.equal(hp?.ptsUs, 55_000)

  const refBuf = new ArrayBuffer(14 + 8)
  const rv = new DataView(refBuf)
  rv.setUint8(0, WS_BIN_REFINE_MAGIC)
  rv.setUint8(1, 0)
  rv.setUint16(2, 1920, false)
  rv.setUint16(4, 1080, false)
  rv.setUint32(6, 0, false)
  rv.setUint32(10, 55_000, false)
  new Uint8Array(refBuf, 14).set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])
  assert.equal(isRefineWsPacket(refBuf), true)
  assert.equal(isH264WsPacket(refBuf), false)
  const rp = parseRefineWsPacket(refBuf)
  assert.equal(rp?.flags, 0)
  assert.equal(rp?.width, 1920)
  assert.equal(rp?.height, 1080)
  assert.equal(rp?.ptsUs, 55_000)
  assert.equal(rp?.rect, undefined)
  assert.equal(rp?.data.length, 8)

  // Tiled RGB 4:4:4 lossless patch packet (`flags = 1`, `[x, y, rw, rh][png...]`).
  const tileBuf = new ArrayBuffer(14 + 8 + 4)
  const tv = new DataView(tileBuf)
  tv.setUint8(0, WS_BIN_REFINE_MAGIC)
  tv.setUint8(1, REFINE_FLAG_TILE_PATCH)
  tv.setUint16(2, 1920, false)
  tv.setUint16(4, 1080, false)
  tv.setUint32(6, 0, false)
  tv.setUint32(10, 99, false)
  tv.setUint16(14, 320, false)
  tv.setUint16(16, 240, false)
  tv.setUint16(18, 480, false)
  tv.setUint16(20, 360, false)
  new Uint8Array(tileBuf, 22).set([0x89, 0x50, 0x4e, 0x47])
  const tp = parseRefineWsPacket(tileBuf)
  assert.equal(tp?.flags, REFINE_FLAG_TILE_PATCH)
  assert.equal(tp?.ptsUs, 99)
  assert.deepEqual(tp?.rect, { x: 320, y: 240, width: 480, height: 360 })
  assert.equal(tp?.data.length, 4)
})

test('fullscreen remote control uses click/pull docked edge white-bar pill, floating pill dock, and dark cinema stage', () => {
  const winSrc = readSrc('src/screens/remote-control-window.tsx')
  const stageSrc = readSrc('src/components/virtual-screen-stage.tsx')
  assert.match(winSrc, /data-fs-edge-pill="true"/)
  assert.match(winSrc, /data-floating-dock=\{hideDesktopHeader \? 'true' : undefined\}/)
  assert.match(winSrc, /data-telemetry-trigger="true"/)
  assert.match(winSrc, /data-tools-trigger="true"/)
  assert.match(winSrc, /pointer-events-none fixed top-0 right-0 left-0 z-40/)
  assert.match(winSrc, /bottom-5/)
  assert.doesNotMatch(winSrc, /onMouseEnter=\{\(\) => setFsHeaderVisible\(true\)\}/)
  assert.doesNotMatch(winSrc, /悬停顶部展开控制栏/)
  assert.match(stageSrc, /bg-\[#07090e\]/)
})

test('adaptive quality ladder picks device-optimal defaults, steps down tier-by-tier on congestion, and recovers smoothly', () => {
  // 1. Device-aware optimal ceilings: 4K desktop vs 1080p desktop vs compact PiP vs low-core laptop.
  const prof4k = detectViewerDeviceProfile({
    viewportW: 2560,
    viewportH: 1440,
    dpr: 1.5,
    isPhone: false,
    compact: false,
    hardwareConcurrency: 16,
    userMaxFps: 60,
    userMaxBitrateMbps: 24,
  })
  assert.equal(prof4k.deviceClass, 'desktop-4k')
  assert.equal(prof4k.maxEdge, 3840)
  assert.equal(prof4k.allowLosslessRefine, true)

  const profPip = detectViewerDeviceProfile({
    viewportW: 520,
    viewportH: 324,
    dpr: 1,
    isPhone: false,
    compact: true,
    hardwareConcurrency: 16,
  })
  assert.equal(profPip.deviceClass, 'pip')
  assert.equal(profPip.maxEdge, 960)
  assert.equal(profPip.maxFps, 30)
  assert.equal(profPip.allowLosslessRefine, false)

  const profEco = detectViewerDeviceProfile({
    viewportW: 1920,
    viewportH: 1080,
    dpr: 1,
    isPhone: false,
    compact: false,
    hardwareConcurrency: 4,
  })
  assert.equal(profEco.deviceClass, 'desktop-eco')
  assert.equal(profEco.maxEdge, 1920)

  // 2. Progressive step-down T0 -> T1 -> T2 -> T3 (lossless_refine off) -> T4 on worsening RTT.
  const ctrl = new AdaptiveQualityController(prof4k, 'direct')
  assert.equal(ctrl.getSnapshot(true).code, 'T0')
  assert.equal(ctrl.getCurrentEffective().losslessRefine, true)

  // Two ticks at 40ms (>22ms T0 bound) -> step down 1 tier to T1 (NOT cliff-drop!).
  let t = 1000
  let d = ctrl.evaluateTick({ nowMs: t, rttMs: 40, path: 'direct', idrBursts: 0, measuredFps: 60, measuredKbps: 12000, backend: 'mse' })
  assert.equal(d.changed, false)
  t += 1000
  d = ctrl.evaluateTick({ nowMs: t, rttMs: 40, path: 'direct', idrBursts: 0, measuredFps: 60, measuredKbps: 12000, backend: 'mse' })
  assert.equal(d.changed, true)
  assert.equal(d.direction, 'down')
  assert.equal(d.tier.code, 'T1')
  assert.equal(d.effective.losslessRefine, true)

  // Relay path immediately caps to T2 (8 Mbps / 45 FPS / 1920).
  t += 1000
  d = ctrl.evaluateTick({ nowMs: t, rttMs: 50, path: 'relay', idrBursts: 0, measuredFps: 45, measuredKbps: 7000, backend: 'mse' })
  assert.equal(d.tier.code, 'T2')
  assert.equal(d.effective.bitrateKbps, 8000)
  assert.equal(d.effective.fps, 45)

  // IDR burst congestion drops T2 -> T3 and disables lossless RGB 4:4:4 refinement to save bandwidth!
  t += 1000
  d = ctrl.evaluateTick({ nowMs: t, rttMs: 140, path: 'relay', idrBursts: 2, measuredFps: 28, measuredKbps: 4500, backend: 'mse' })
  assert.equal(d.tier.code, 'T3')
  assert.equal(d.effective.losslessRefine, false)
  assert.equal(d.effective.maxEdge, 1600)

  // Continued IDR congestion drops T3 -> T4 (2 Mbps / 20 FPS / 1280).
  t += 1000
  d = ctrl.evaluateTick({ nowMs: t, rttMs: 210, path: 'relay', idrBursts: 2, measuredFps: 18, measuredKbps: 2000, backend: 'mse' })
  assert.equal(d.tier.code, 'T4')
  assert.equal(d.effective.bitrateKbps, 2000)
  assert.equal(d.effective.fps, 20)
  assert.equal(d.effective.maxEdge, 1280)

  // 3. Anti-oscillation cooldown & smooth 1-tier step-up recovery once back on direct 8ms LAN!
  // Advance past 15s cooldown and feed 8 calm seconds -> recovers T4 -> T3 (one step at a time!).
  t += 16_000
  for (let i = 0; i < 7; i++) {
    t += 1000
    d = ctrl.evaluateTick({ nowMs: t, rttMs: 8, path: 'direct', idrBursts: 0, measuredFps: 20, measuredKbps: 1500, backend: 'mse' })
    assert.equal(d.tier.code, 'T4')
  }
  t += 1000
  d = ctrl.evaluateTick({ nowMs: t, rttMs: 8, path: 'direct', idrBursts: 0, measuredFps: 20, measuredKbps: 1500, backend: 'mse' })
  assert.equal(d.changed, true)
  assert.equal(d.direction, 'up')
  assert.equal(d.tier.code, 'T3')
  assert.equal(QUALITY_TIERS.length, 5)
})

test('manually locked quality tier NEVER auto-steps down or up under any network condition', () => {
  const prof4k = detectViewerDeviceProfile({
    viewportW: 2560,
    viewportH: 1440,
    dpr: 1.5,
    isPhone: false,
    compact: false,
    hardwareConcurrency: 16,
  })
  assert.equal(normalizeQualityTierMode('auto'), 'auto')
  assert.equal(normalizeQualityTierMode(0), 0)
  assert.equal(normalizeQualityTierMode(3), 3)
  assert.equal(normalizeQualityTierMode(99), 'auto')
  assert.equal(normalizeQualityTierMode('bad'), 'auto')

  // 1. Construct directly in locked T0 mode -> holds T0 through Relay + 320ms RTT + IDR bursts!
  const ctrl = new AdaptiveQualityController(prof4k, 'relay', 0)
  assert.equal(ctrl.isLocked(), true)
  assert.equal(ctrl.getSnapshot(true).code, 'T0')
  assert.equal(ctrl.getSnapshot(true).locked, true)
  assert.equal(ctrl.getSnapshot(true).auto, false)

  let t = 1000
  for (let i = 0; i < 12; i++) {
    t += 1000
    const d = ctrl.evaluateTick({
      nowMs: t,
      rttMs: 320,
      path: 'relay',
      idrBursts: 4,
      measuredFps: 12,
      measuredKbps: 1200,
      backend: 'mse',
    })
    assert.equal(d.changed, false)
    assert.equal(d.direction, 'none')
    assert.equal(d.tier.code, 'T0')
    assert.equal(d.effective.bitrateKbps, 24_000)
    assert.equal(d.effective.fps, 60)
    assert.equal(d.effective.losslessRefine, true)
    assert.equal(d.snapshot.locked, true)
    assert.equal(d.snapshot.auto, false)
  }

  // 2. Switch manual lock to T3 -> holds T3 (no lossless refine, 1600px, 30fps, 4.5M) across 20 calm 4ms direct ticks!
  const lock3 = ctrl.setMode(3, undefined, 'direct')
  assert.equal(lock3.changed, true)
  assert.equal(lock3.snapshot.code, 'T3')
  assert.equal(lock3.snapshot.locked, true)
  assert.deepEqual(lock3.effective, resolveLockedTierParams(3, prof4k))
  assert.equal(lock3.effective.losslessRefine, false)
  assert.equal(lock3.effective.maxEdge, 1600)
  assert.equal(lock3.effective.fps, 30)
  assert.equal(lock3.effective.bitrateKbps, 4500)

  t += 20_000
  for (let i = 0; i < 20; i++) {
    t += 1000
    const d = ctrl.evaluateTick({
      nowMs: t,
      rttMs: 4,
      path: 'direct',
      idrBursts: 0,
      measuredFps: 30,
      measuredKbps: 4200,
      backend: 'mse',
    })
    assert.equal(d.changed, false)
    assert.equal(d.direction, 'none')
    assert.equal(d.tier.code, 'T3')
    assert.equal(d.effective.losslessRefine, false)
    assert.equal(d.snapshot.locked, true)
  }

  // 3. Even device profile updates (e.g. window resize / PiP) must NOT override a locked tier.
  const profPip = detectViewerDeviceProfile({
    viewportW: 520,
    viewportH: 324,
    dpr: 1,
    isPhone: false,
    compact: true,
    hardwareConcurrency: 16,
  })
  ctrl.setMode(0)
  ctrl.updateDeviceProfile(profPip)
  assert.equal(ctrl.getSnapshot(true).code, 'T0')
  assert.equal(ctrl.getSnapshot(true).locked, true)

  // 4. Switching back from a lower locked tier (T3) to 'auto' immediately restores the
  // path-optimal tier (T0 on direct LAN) and resumes progressive adaptive stepping.
  ctrl.updateDeviceProfile(prof4k)
  ctrl.setMode(3, undefined, 'direct')
  assert.equal(ctrl.getSnapshot(true).code, 'T3')
  const backAuto = ctrl.setMode('auto', undefined, 'direct')
  assert.equal(backAuto.changed, true)
  assert.equal(ctrl.isLocked(), false)
  assert.equal(backAuto.snapshot.code, 'T0')
  assert.equal(backAuto.effective.losslessRefine, true)
  assert.equal(backAuto.snapshot.auto, true)
  assert.equal(backAuto.snapshot.locked, false)

  t += 1000
  ctrl.evaluateTick({ nowMs: t, rttMs: 45, path: 'direct', idrBursts: 0, measuredFps: 60, measuredKbps: 12000, backend: 'mse' })
  t += 1000
  const stepped = ctrl.evaluateTick({ nowMs: t, rttMs: 45, path: 'direct', idrBursts: 0, measuredFps: 60, measuredKbps: 12000, backend: 'mse' })
  assert.equal(stepped.changed, true)
  assert.equal(stepped.tier.code, 'T1')

  // 5. Verify UI wiring for manual tier lock in both Telemetry and Settings popovers + stage guard.
  const winSrc = readSrc('src/screens/remote-control-window.tsx')
  const stageSrc = readSrc('src/components/virtual-screen-stage.tsx')
  assert.match(winSrc, /data-tier-select="auto"/)
  assert.match(winSrc, /data-tier-select-settings="auto"/)
  assert.match(winSrc, /qualityTierMode=\{qualityTierMode\}/)
  assert.match(stageSrc, /!adaptiveCtrl\.isLocked\(\)/)
})

test('remote automatic bidirectional clipboard sync avoids ping-pong, preserves non-text clipboards, and routes ISO-X11 display', async () => {
  // 1. Shortcut classification across Windows/Linux and macOS hosts.
  assert.equal(
    classifyClipboardShortcut({ key: 'v', code: 'KeyV', ctrlKey: true, metaKey: false, altKey: false, shiftKey: false }, 'windows'),
    'paste',
  )
  assert.equal(
    classifyClipboardShortcut({ key: 'V', code: 'KeyV', ctrlKey: true, metaKey: false, altKey: false, shiftKey: true }, 'linux'),
    'paste',
  )
  assert.equal(
    classifyClipboardShortcut({ key: 'Insert', code: 'Insert', ctrlKey: false, metaKey: false, altKey: false, shiftKey: true }, 'linux'),
    'paste',
  )
  assert.equal(
    classifyClipboardShortcut({ key: 'c', code: 'KeyC', ctrlKey: true, metaKey: false, altKey: false, shiftKey: false }, 'windows'),
    'copy',
  )
  assert.equal(
    classifyClipboardShortcut({ key: 'x', code: 'KeyX', ctrlKey: true, metaKey: false, altKey: false, shiftKey: false }, 'linux'),
    'copy',
  )
  assert.equal(
    classifyClipboardShortcut({ key: 'Insert', code: 'Insert', ctrlKey: true, metaKey: false, altKey: false, shiftKey: false }, 'windows'),
    'copy',
  )
  assert.equal(
    classifyClipboardShortcut({ key: 'v', code: 'KeyV', ctrlKey: false, metaKey: true, altKey: false, shiftKey: false }, 'macos'),
    'paste',
  )
  assert.equal(
    classifyClipboardShortcut({ key: 'c', code: 'KeyC', ctrlKey: false, metaKey: true, altKey: false, shiftKey: false }, 'macos'),
    'copy',
  )
  assert.equal(
    classifyClipboardShortcut({ key: 'v', code: 'KeyV', ctrlKey: false, metaKey: true, altKey: false, shiftKey: false }, 'windows'),
    null,
  )
  assert.equal(
    classifyClipboardShortcut({ key: 'v', code: 'KeyV', ctrlKey: true, metaKey: false, altKey: true, shiftKey: false }, 'windows'),
    null,
  )

  // 2. State machine: seedRemote -> Ctrl+V push -> no echo pull -> remote Ctrl+C pull -> no echo push.
  const ctrl = new RemoteClipboardSyncController()
  let localClip = '本地复制内容'
  let remoteClip = '远端旧内容'
  const pushes = []
  const localWrites = []

  ctrl.seedRemote(remoteClip)
  // Stale remote clipboard must NOT clobber local clipboard on first poll.
  const pulledStale = await ctrl.syncRemoteToLocal(
    async () => remoteClip,
    async (t) => {
      localWrites.push(t)
      localClip = t
      return true
    },
  )
  assert.equal(pulledStale, false)
  assert.equal(localWrites.length, 0)
  assert.equal(localClip, '本地复制内容')

  // User hits Ctrl+V -> pushes localClip to remote.
  const pushed1 = await ctrl.syncLocalToRemote(
    async () => localClip,
    async (t) => {
      pushes.push(t)
      remoteClip = t
    },
  )
  assert.equal(pushed1, true)
  assert.deepEqual(pushes, ['本地复制内容'])
  assert.equal(remoteClip, '本地复制内容')

  // Subsequent poll / focus must NOT echo back in either direction.
  assert.equal(
    await ctrl.syncRemoteToLocal(
      async () => remoteClip,
      async (t) => {
        localWrites.push(t)
        return true
      },
    ),
    false,
  )
  assert.equal(
    await ctrl.syncLocalToRemote(
      async () => localClip,
      async (t) => {
        pushes.push(t)
      },
    ),
    false,
  )
  assert.equal(pushes.length, 1)
  assert.equal(localWrites.length, 0)

  // Remote app copies new text -> pull updates local once and does NOT bounce back to remote.
  remoteClip = '远端微信新消息'
  const pulledNew = await ctrl.syncRemoteToLocal(
    async () => remoteClip,
    async (t) => {
      localWrites.push(t)
      localClip = t
      return true
    },
  )
  assert.equal(pulledNew, true)
  assert.equal(localClip, '远端微信新消息')
  assert.deepEqual(localWrites, ['远端微信新消息'])
  assert.equal(
    await ctrl.syncLocalToRemote(
      async () => localClip,
      async (t) => {
        pushes.push(t)
      },
    ),
    false,
  )
  assert.equal(pushes.length, 1)

  // Empty/null local read (e.g. image/png in clipboard) must NOT clobber remote clipboard.
  assert.equal(
    await ctrl.syncLocalToRemote(
      async () => null,
      async (t) => {
        pushes.push(t)
      },
    ),
    false,
  )
  assert.equal(pushes.length, 1)

  // 3. Verify ISO-X11 / ISO-WIN display pass-through + phone & desktop stage wiring + popover toggle in source.
  const winSrc = readSrc('src/screens/remote-control-window.tsx')
  const stageSrc = readSrc('src/components/virtual-screen-stage.tsx')
  assert.match(winSrc, /isIsolatedScreen && isolatedScreenTag === 'ISO-X11' \? \{ display: 'ISO-X11' \} : \{\}/)
  assert.match(winSrc, /ISO-WIN/)
  assert.match(winSrc, /display\.virtual\.install/)
  assert.match(winSrc, /const autoClipboardActive = autoClipboardSync && !isSameHostMainScreen/)
  assert.match(winSrc, /invokeDeviceAction\('clipboard\.set', \{ text, \.\.\.clipboardDisplayParams \}\)/)
  assert.match(winSrc, /invokeDeviceAction\('clipboard\.get', clipboardDisplayParams\)/)
  assert.match(winSrc, /onBeforeRemotePaste=\{handleBeforeRemotePaste\}/)
  assert.match(winSrc, /onAfterRemoteCopy=\{handleAfterRemoteCopy\}/)
  assert.match(winSrc, /data-auto-clipboard-toggle="true"/)
  assert.match(winSrc, /data-phone-clipboard-rail="true"/)
  assert.match(stageSrc, /classifyClipboardShortcut\(/)
  assert.match(stageSrc, /key: 'paste'/)
  assert.match(stageSrc, /key: isCut \? 'cut' : 'copy'/)
  assert.match(stageSrc, /onBeforeRemotePaste\?: \(\) => Promise<void> \| void/)
  assert.match(stageSrc, /onAfterRemoteCopy\?: \(\) => void/)
})
