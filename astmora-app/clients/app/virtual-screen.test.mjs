import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

import {
  buildAvcCRecord,
  buildFmp4InitSegment,
  buildFmp4MediaSegment,
  codecStringFromSps,
  parseAnnexBAu,
} from './src/lib/h264-fmp4.ts'
import {
  computeControlReconnectDelayMs,
  extractH264CodecString,
  isH264WsPacket,
  parseH264WsPacket,
  resolveEffectiveControlFps,
  VIDEO_FLAG_KEYFRAME,
  WS_BIN_H264_MAGIC,
} from './src/lib/h264-stream.ts'
import {
  buildRemoteControlWindowUrl,
  clampPipRect,
  closeVirtualScreenPip,
  DEFAULT_DESKTOP_PIP_SIZE,
  DEFAULT_PHONE_PIP_SIZE,
  dockVirtualScreenToWorkbench,
  ensureVirtualScreenPipOrientation,
  getVirtualScreenState,
  isPhoneAsset,
  isScreenCapableAsset,
  mapClientPointToScreen,
  normalizeScreenAssets,
  normalizeVirtualSession,
  OPEN_WORKBENCH_VIRTUAL_SCREEN_EVENT,
  openVirtualScreenPip,
  resolvePipSizeForKind,
  setVirtualScreenPipGeometry,
  setVirtualScreenPipPosition,
  setVirtualScreenTarget,
  startVirtualScreen,
  stopVirtualScreen,
} from './src/lib/virtual-screen-store.ts'

const rightWorkbenchSource = readFileSync(
  new URL('./src/components/right-workbench.tsx', import.meta.url),
  'utf8',
)
const messagesSource = readFileSync(
  new URL('./src/screens/messages.tsx', import.meta.url),
  'utf8',
)
const shellSource = readFileSync(new URL('./src/shell.tsx', import.meta.url), 'utf8')
const pipSource = readFileSync(
  new URL('./src/components/global-virtual-screen-pip.tsx', import.meta.url),
  'utf8',
)
const paneSource = readFileSync(
  new URL('./src/components/workbench-virtual-screen-pane.tsx', import.meta.url),
  'utf8',
)
const stageSource = readFileSync(
  new URL('./src/components/virtual-screen-stage.tsx', import.meta.url),
  'utf8',
)
const playerSource = readFileSync(
  new URL('./src/lib/web-h264-player.ts', import.meta.url),
  'utf8',
)

test('isScreenCapableAsset and isPhoneAsset classify desktop, phone, service, and offline assets', () => {
  const winDesktop = {
    id: 'win-1',
    kind: 'desktop',
    name: 'DESKTOP-SK8HL3A',
    alias: '',
    host_platform: 'windows',
    online: true,
    actions: [{ name: 'screen.capture' }, { name: 'input.action' }],
  }
  const androidPhone = {
    id: 'phone-1',
    kind: 'phone',
    name: 'Xiaomi 12S Pro',
    alias: '',
    host_platform: 'android',
    online: true,
    actions: [{ name: 'screen.capture' }, { name: 'virtual.open' }],
  }
  const mysqlAsset = {
    id: 'db-1',
    kind: 'mysql',
    name: 'prod-mysql',
    alias: '',
    host_platform: null,
    online: true,
    actions: [],
  }
  const offlineDesktop = { ...winDesktop, online: false }

  assert.equal(isScreenCapableAsset(winDesktop), true)
  assert.equal(isPhoneAsset(winDesktop), false)

  assert.equal(isScreenCapableAsset(androidPhone), true)
  assert.equal(isPhoneAsset(androidPhone), true)

  assert.equal(isScreenCapableAsset(mysqlAsset), false)
  assert.equal(isPhoneAsset(mysqlAsset), false)

  assert.equal(isScreenCapableAsset(offlineDesktop), false)
})

test('mapClientPointToScreen maps landscape and portrait canvas rects accurately and clamps bounds', () => {
  // Landscape 1920x1080 rendered at 960x540 starting at (100, 50)
  const landscapeRect = { left: 100, top: 50, width: 960, height: 540 }
  assert.deepEqual(mapClientPointToScreen(100, 50, landscapeRect, 1920, 1080), { x: 0, y: 0 })
  assert.deepEqual(mapClientPointToScreen(580, 320, landscapeRect, 1920, 1080), {
    x: 960,
    y: 540,
  })
  assert.deepEqual(mapClientPointToScreen(2000, 2000, landscapeRect, 1920, 1080), {
    x: 1919,
    y: 1079,
  })
  assert.deepEqual(mapClientPointToScreen(0, 0, landscapeRect, 1920, 1080), { x: 0, y: 0 })

  // Portrait 1440x3200 rendered at 360x800 starting at (40, 20)
  const portraitRect = { left: 40, top: 20, width: 360, height: 800 }
  assert.deepEqual(mapClientPointToScreen(220, 420, portraitRect, 1440, 3200), {
    x: 720,
    y: 1600,
  })

  // Cover & contain fit modes map accurately when container aspect differs from video aspect
  // 1920x1080 rendered with object-cover inside a taller 960x720 rect (scale=720/1080=0.6667, renderedW=1280, offsetX=-160)
  assert.deepEqual(
    mapClientPointToScreen(480, 360, { left: 0, top: 0, width: 960, height: 720 }, 1920, 1080, 'cover'),
    { x: 960, y: 540 },
  )
  // Left edge of cover container (clientX=0) maps to cropped x=240 (160 / 1280 * 1919)
  assert.deepEqual(
    mapClientPointToScreen(0, 0, { left: 0, top: 0, width: 960, height: 720 }, 1920, 1080, 'cover'),
    { x: 240, y: 0 },
  )

  // Invalid / zero rects safely return null
  assert.equal(mapClientPointToScreen(10, 10, { left: 0, top: 0, width: 0, height: 100 }, 1920, 1080), null)
  assert.equal(mapClientPointToScreen(10, 10, landscapeRect, 0, 1080), null)
})

test('clampPipRect keeps floating PiP strictly inside viewport bounds', () => {
  const clampedNegative = clampPipRect({ x: -120, y: -50 }, { width: 460, height: 300 }, 1280, 800)
  assert.deepEqual(clampedNegative, {
    position: { x: 12, y: 12 },
    size: { width: 460, height: 300 },
  })

  const clampedOverflow = clampPipRect({ x: 2000, y: 1500 }, { width: 460, height: 300 }, 1280, 800)
  assert.deepEqual(clampedOverflow, {
    position: { x: 808, y: 488 },
    size: { width: 460, height: 300 },
  })

  const clampedTooSmallSize = clampPipRect({ x: 50, y: 50 }, { width: 100, height: 80 }, 1280, 800)
  assert.deepEqual(clampedTooSmallSize.size, { width: 240, height: 180 })
})

test('normalizeVirtualSession parses both camelCase and snake_case Android sessions', () => {
  assert.deepEqual(
    normalizeVirtualSession({
      displayId: 4,
      pkg: 'com.tencent.mm',
      label: '微信',
      muted: true,
    }),
    { displayId: 4, pkg: 'com.tencent.mm', label: '微信', muted: true },
  )

  assert.deepEqual(
    normalizeVirtualSession({
      display_id: 7,
      packageName: 'com.eg.android.AlipayGphone',
      appName: '支付宝',
      audioMuted: false,
    }),
    { displayId: 7, pkg: 'com.eg.android.AlipayGphone', label: '支付宝', muted: false },
  )

  assert.equal(normalizeVirtualSession(null), null)
  assert.equal(normalizeVirtualSession({ displayId: -1 }), null)
})

test('virtual screen workbench tab, persistence, shell PiP, and Tauri overlay safety are wired', () => {
  assert.equal(OPEN_WORKBENCH_VIRTUAL_SCREEN_EVENT, 'astmora:open-workbench-virtual-screen')

  assert.match(rightWorkbenchSource, /'screen'/)
  assert.match(rightWorkbenchSource, /label:\s*'(?:虚拟屏|隔离屏)'/)
  assert.match(rightWorkbenchSource, /<WorkbenchVirtualScreenPane/)

  const messagesStorageSource = readFileSync(
    new URL('./src/screens/messages/storage.ts', import.meta.url),
    'utf8',
  )
  assert.match(messagesStorageSource, /raw === 'screen'/)
  assert.match(messagesSource, /OPEN_WORKBENCH_VIRTUAL_SCREEN_EVENT/)

  assert.match(shellSource, /<GlobalVirtualScreenPip\s*\/>/)

  // PiP must never use role="dialog" or native-overlay markers that collapse Tauri native browser
  assert.doesNotMatch(pipSource, /role="dialog"/)
  assert.doesNotMatch(pipSource, /data-native-overlay/)

  // Docked pane must yield stream when PiP is open and wait for explicit start
  assert.match(paneSource, /if \(state\.pipOpen\)/)
  assert.match(paneSource, /active=\{visible && !state\.pipOpen && state\.streamEnabled\}/)
  assert.match(paneSource, /(?:虚拟屏|隔离屏)未开启/)
  assert.match(paneSource, /开启(?:虚拟屏|隔离屏)/)
})

test('virtual screen stream stays disabled until explicitly started and handles PiP transitions', () => {
  assert.equal(getVirtualScreenState().streamEnabled, false)

  setVirtualScreenTarget({ assetId: 'server-184' })
  assert.equal(getVirtualScreenState().assetId, 'server-184')
  assert.equal(getVirtualScreenState().streamEnabled, false)

  startVirtualScreen()
  assert.equal(getVirtualScreenState().streamEnabled, true)

  stopVirtualScreen()
  assert.equal(getVirtualScreenState().streamEnabled, false)
  assert.equal(getVirtualScreenState().pipOpen, false)

  openVirtualScreenPip({ assetId: 'win-1' })
  assert.equal(getVirtualScreenState().pipOpen, true)
  assert.equal(getVirtualScreenState().streamEnabled, true)

  dockVirtualScreenToWorkbench()
  assert.equal(getVirtualScreenState().pipOpen, false)
  assert.equal(getVirtualScreenState().streamEnabled, true)

  closeVirtualScreenPip()
  assert.equal(getVirtualScreenState().pipOpen, false)
  assert.equal(getVirtualScreenState().streamEnabled, false)

  stopVirtualScreen()
})

test('H.264 WS packet parser and SPS avc1 codec extraction handle Annex-B keyframes cleanly', () => {
  // Build a synthetic packet matching astmora-control `H264VideoFrame::encode_ws_packet`
  // SPS NAL (type 7): profile=0x64 (High), constraints=0x00, level=0x2a (4.2) -> avc1.64002a
  const annexB = new Uint8Array([
    0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x2a, 0xac, 0xd9,
    0x00, 0x00, 0x00, 0x01, 0x68, 0xeb, 0xe3, 0xcb,
    0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84,
  ])
  const buf = new ArrayBuffer(14 + annexB.length)
  const view = new DataView(buf)
  view.setUint8(0, WS_BIN_H264_MAGIC)
  view.setUint8(1, VIDEO_FLAG_KEYFRAME)
  view.setUint16(2, 1920, false)
  view.setUint16(4, 1080, false)
  view.setUint32(6, 0, false)
  view.setUint32(10, 1_500_000, false)
  new Uint8Array(buf, 14).set(annexB)

  assert.equal(isH264WsPacket(buf), true)
  const pkt = parseH264WsPacket(buf)
  assert.ok(pkt)
  assert.equal(pkt.keyframe, true)
  assert.equal(pkt.width, 1920)
  assert.equal(pkt.height, 1080)
  assert.equal(pkt.ptsUs, 1_500_000)
  assert.equal(extractH264CodecString(pkt.data), 'avc1.64002a')

  // Raw JPEG SOI (0xFF 0xD8) must not be misclassified as H.264
  const jpeg = new Uint8Array(32)
  jpeg[0] = 0xff
  jpeg[1] = 0xd8
  assert.equal(isH264WsPacket(jpeg.buffer), false)

  // Reconnect backoff stays capped and continuous
  assert.equal(computeControlReconnectDelayMs(0), 700)
  assert.equal(computeControlReconnectDelayMs(10), 8000)
})

test('normalizeScreenAssets keeps native astmora-control devices and deduplicates by id', () => {
  const controlWin = {
    id: 'mesh-win-id',
    kind: 'desktop',
    name: 'DESKTOP-SK8HL3A',
    alias: 'DESKTOP-SK8HL3A',
    host_platform: 'windows',
    online: true,
    h264_supported: true,
    actions: [{ name: 'screen.capture' }],
  }
  const controlWinDup = { ...controlWin }
  const androidPhone = {
    id: 'android-phone-id',
    kind: 'phone',
    name: 'PKU110',
    alias: '',
    host_platform: 'android',
    online: true,
    actions: [{ name: 'screen.capture' }],
  }

  const normalized = normalizeScreenAssets([controlWin, controlWinDup, androidPhone])
  assert.equal(normalized.length, 2)
  assert.equal(normalized[0].id, 'mesh-win-id')
  assert.equal(normalized[0].source, 'control')
  assert.equal(normalized[1].id, 'android-phone-id')
  assert.equal(normalized[1].source, 'control')

  // Stage wires native /api/control/devices stream + dual-backend WebH264Player (WebCodecs + HTTP MSE)
  assert.match(stageSource, /\/api\/control\/devices\//)
  assert.match(stageSource, /new WebH264Player\(/)
  assert.match(playerSource, /new VideoDecoder\(/)
  assert.match(playerSource, /addSourceBuffer/)
  assert.match(paneSource, /\/api\/control\/devices/)
})

test('Annex-B to fMP4 MSE muxer and H.264 FPS normalization produce valid ISO BMFF boxes', () => {
  const annexB = new Uint8Array([
    0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x2a, 0xac, 0xd9,
    0x00, 0x00, 0x00, 0x01, 0x68, 0xeb, 0xe3, 0xcb,
    0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21,
  ])
  const parsed = parseAnnexBAu(annexB)
  assert.ok(parsed.sps)
  assert.ok(parsed.pps)
  assert.equal(parsed.hasIdr, true)
  assert.equal(parsed.hasVcl, true)
  assert.equal(codecStringFromSps(parsed.sps), 'avc1.64002a')
  assert.equal(parsed.avccSample.length, 4 + 4)

  const avcC = buildAvcCRecord(parsed.sps, parsed.pps)
  assert.equal(avcC[0], 1)
  assert.equal(avcC[1], 0x64)
  // High Profile (0x64) includes 4 ISO/IEC 14496-15 extension bytes (4:2:0, 8-bit, 0 spsExt)
  assert.equal(avcC.length, 11 + parsed.sps.length + parsed.pps.length + 4)
  assert.deepEqual(Array.from(avcC.subarray(avcC.length - 4)), [0xfd, 0xf8, 0xf8, 0x00])

  // Baseline Profile (0x42) omits High-profile extension bytes
  const baselineSps = new Uint8Array([0x67, 0x42, 0xe0, 0x1f, 0x8d])
  const baselineAvcC = buildAvcCRecord(baselineSps, parsed.pps)
  assert.equal(baselineAvcC.length, 11 + baselineSps.length + parsed.pps.length)

  const initSeg = buildFmp4InitSegment(parsed.sps, parsed.pps, 1920, 1080)
  assert.equal(String.fromCharCode(...initSeg.subarray(4, 8)), 'ftyp')

  const mediaSeg = buildFmp4MediaSegment(1, 0n, 3000, parsed.avccSample, true)
  assert.equal(String.fromCharCode(...mediaSeg.subarray(4, 8)), 'moof')
  assert.equal(String.fromCharCode(...mediaSeg.subarray(104, 108)), 'mdat')

  // Legacy 5fps JPEG default must promote to 30fps for H.264 while preserving explicit 15/30/60/120
  assert.equal(resolveEffectiveControlFps(5, true), 30)
  assert.equal(resolveEffectiveControlFps(15, true), 15)
  assert.equal(resolveEffectiveControlFps(60, true), 60)
  assert.equal(resolveEffectiveControlFps(120, true), 120)
  assert.equal(resolveEffectiveControlFps(5, false), 5)

  // NAL type 12 (Filler Data / 0xFF CBR stuffing) must be stripped from AVCC samples
  const withFiller = new Uint8Array([
    0x00, 0x00, 0x00, 0x01, 0x41, 0x9a, 0x22,
    0x00, 0x00, 0x00, 0x01, 0x0c, 0xff, 0xff, 0xff, 0xff, 0x80,
  ])
  const parsedFiller = parseAnnexBAu(withFiller)
  assert.equal(parsedFiller.hasVcl, true)
  assert.equal(parsedFiller.avccSample.length, 4 + 3)
})

test('Web PiP orientation auto-healing, independent desktop/phone sizes, and full-window Web URL', () => {
  // Desktop must never stay trapped in a 280x500 vertical Phone box
  assert.deepEqual(resolvePipSizeForKind({ width: 280, height: 500 }, false), DEFAULT_DESKTOP_PIP_SIZE)
  // Phone must never stay trapped in a wide 720x450 Desktop box
  assert.deepEqual(resolvePipSizeForKind({ width: 720, height: 450 }, true), DEFAULT_PHONE_PIP_SIZE)
  // Valid custom sizes are preserved
  assert.deepEqual(resolvePipSizeForKind({ width: 880, height: 540 }, false), { width: 880, height: 540 })
  assert.deepEqual(resolvePipSizeForKind({ width: 360, height: 660 }, true), { width: 360, height: 660 })

  // Opening Phone then dragging position then opening Desktop keeps Desktop landscape
  openVirtualScreenPip({ assetId: 'phone-1', name: 'PKU110', isPhone: true, forceInlinePip: true })
  assert.equal(getVirtualScreenState().pipSize.width < getVirtualScreenState().pipSize.height, true)
  setVirtualScreenPipPosition({ x: 80, y: 80 })
  openVirtualScreenPip({ assetId: 'desk-1', name: 'workstation', isPhone: false, forceInlinePip: true })
  assert.equal(getVirtualScreenState().pipSize.width > getVirtualScreenState().pipSize.height, true)

  // Manually poison state with portrait size and verify ensureVirtualScreenPipOrientation heals Desktop
  setVirtualScreenPipGeometry({ x: 100, y: 100 }, { width: 280, height: 500 }, true)
  assert.equal(getVirtualScreenState().pipSize.width, 280)
  ensureVirtualScreenPipOrientation(false)
  assert.equal(getVirtualScreenState().pipSize.width >= DEFAULT_DESKTOP_PIP_SIZE.width, true)
  assert.equal(getVirtualScreenState().pipSize.width > getVirtualScreenState().pipSize.height, true)
  closeVirtualScreenPip()

  // Web full-window studio URL builder preserves asset, source, and display params
  const url = buildRemoteControlWindowUrl(
    {
      assetId: 'desk-1',
      name: 'DESKTOP-SK8HL3A',
      isPhone: false,
      platform: 'windows',
      source: 'control',
      display: '\\\\.\\DISPLAY2',
    },
    'http://192.168.31.110:3000',
  )
  assert.equal(
    url,
    'http://192.168.31.110:3000/?remote_window=1&assetId=desk-1&name=DESKTOP-SK8HL3A&isPhone=0&platform=windows&source=control&display=%5C%5C.%5CDISPLAY2',
  )

  // Stage hooks H.264 fatal error -> automatic JPEG fallback & autoplay-blocked resume overlay
  assert.match(stageSource, /setForceJpegFallback\(true\)/)
  assert.match(stageSource, /onAutoplayBlocked/)
  assert.match(stageSource, /点击画面恢复实时播放/)
  // PiP allows Web pop-out to full-featured studio tab (not restricted to Tauri only)
  assert.match(pipSource, /在新标签页打开全功能远控/)

  // Reusable scratch buffer in parseAnnexBAu produces byte-identical output and grows cleanly
  const scratch = { buf: new Uint8Array(4) }
  const bigIdr = new Uint8Array([
    0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x2a, 0xac, 0xd9,
    0x00, 0x00, 0x00, 0x01, 0x68, 0xeb, 0xe3, 0xcb,
    0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21, 0x99, 0xaa,
  ])
  const unbuffered = parseAnnexBAu(bigIdr)
  const buffered1 = new Uint8Array(parseAnnexBAu(bigIdr, scratch).avccSample)
  assert.deepEqual(buffered1, unbuffered.avccSample)
  const smallDelta = new Uint8Array([0x00, 0x00, 0x00, 0x01, 0x41, 0x9a, 0x22])
  const buffered2 = new Uint8Array(parseAnnexBAu(smallDelta, scratch).avccSample)
  assert.deepEqual(buffered2, parseAnnexBAu(smallDelta).avccSample)

  // Low-latency player invariants: bounded WebCodecs decodeQueueSize, redrawLastFrame & capturePngBlob
  assert.match(playerSource, /decodeQueueSize > (?:2|maxDeltaQueue)/)
  assert.match(playerSource, /redrawLastFrame\(/)
  assert.match(playerSource, /capturePngBlob\(/)
})
