import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'

import {
  AdbCaptureBridge,
  buildTransparentCleanupScript,
  buildTransparentIptablesScript,
  deduplicateAdbDevices,
  diagnoseAppCaptureReadiness,
  listModuleArtifacts,
  normalizeTransparentPorts,
  parseCaTrustStatus,
  parseDeviceProbeOutput,
  parseUnpinStatus,
  resolveModuleArtifact,
  validatePackageName,
  validateSerial,
  validateUnpinTarget,
} from '../scripts/adb.mjs'
import { computeSubjectHashOld, LocalCertificateAuthority } from '../scripts/ca.mjs'
import {
  ApkDebugPatcher,
  discoverAndroidBuildTools,
  encodeNetworkSecurityConfigAxml,
  extractZipEntryData,
  inspectManifestAxml,
  patchApkBuffer,
  readZipEntries,
} from '../scripts/apk_patch.mjs'
import { buildAndroidOkHttpSdkSnippet, OkHttpLogcatParser, parseLogcatThreadtimeLine } from '../scripts/logcat.mjs'
import { buildCodeSnippets } from '../scripts/protocol.mjs'
import { CaptureProxyEngine, classifyTlsHandshakeFailure } from '../scripts/proxy.mjs'
import { NetStudioStore, normalizeAppProfile } from '../scripts/store.mjs'
import { createNetStudioRuntime } from '../scripts/server.mjs'
import http from 'node:http'
import net from 'node:net'
import tls from 'node:tls'

test('computeSubjectHashOld matches openssl x509 -subject_hash_old', () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'ns-ca-test-'))
  try {
    const ca = new LocalCertificateAuthority(tmpDir)
    const jsHash = ca.getSubjectHashOld()
    assert.match(jsHash, /^[0-9a-f]{8}$/)
    assert.equal(ca.getInfo().subjectHashOld, jsHash)
    assert.equal(ca.getInfo().androidCertFilename, `${jsHash}.0`)
    assert.equal(computeSubjectHashOld(ca.getCertPem()), jsHash)

    const opensslHash = execFileSync(
      'openssl',
      ['x509', '-in', ca.certPath, '-noout', '-subject_hash_old'],
      { encoding: 'utf8' },
    ).trim()
    assert.equal(jsHash, opensslHash)
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})

test('validateSerial rejects shell metacharacters and accepts USB/wireless/mDNS serials', () => {
  assert.equal(validateSerial('198.51.100.42:5555'), '198.51.100.42:5555')
  assert.equal(validateSerial('adb-297c58df-Xvsjc5._adb-tls-connect._tcp'), 'adb-297c58df-Xvsjc5._adb-tls-connect._tcp')
  for (const bad of ['', '   ', 'abc;rm -rf /', 'abc$(id)', 'abc`id`', "abc'def", 'abc def', 'a|b']) {
    assert.throws(() => validateSerial(bad))
  }
})

test('validateUnpinTarget & validatePackageName enforce strict format', () => {
  for (const ok of ['ai.astmora', 'ai.astmora.pinselftest', 'com.example.app:push', 'a.b_1:proc-2.x']) {
    assert.equal(validateUnpinTarget(ok), ok)
  }
  for (const bad of [
    '',
    '123.bad',
    'com..bad',
    '.com.bad',
    'com.bad.',
    'com.bad:a:b',
    'com.bad:.hidden',
    'com.bad:-flag',
    'com.bad;id',
    'com.bad$(id)',
    "com.bad'x",
  ]) {
    assert.throws(() => validateUnpinTarget(bad), `should reject ${bad}`)
  }
  assert.equal(validatePackageName('ai.astmora.pinselftest'), 'ai.astmora.pinselftest')
  assert.throws(() => validatePackageName('ai.astmora:push'))
})

test('parseCaTrustStatus & parseUnpinStatus parse real module outputs', () => {
  const caOut = [
    'SDK=37  overlay=yes  blocked=no',
    'base=143  stage=145  added=2',
    '  /apex/com.android.conscrypt/cacerts overlay=yes',
    '  /system/etc/security/cacerts overlay=yes',
    '追加的证书:',
    '  12416ec4.0',
    '  6b02d1a8.0',
  ].join('\n')
  const parsedCa = parseCaTrustStatus(caOut, '6b02d1a8')
  assert.equal(parsedCa.overlayActive, true)
  assert.equal(parsedCa.blocked, false)
  assert.equal(parsedCa.baseCount, 143)
  assert.equal(parsedCa.stageCount, 145)
  assert.equal(parsedCa.addedCount, 2)
  assert.deepEqual(parsedCa.addedCerts, ['12416ec4.0', '6b02d1a8.0'])
  assert.equal(parsedCa.certInstalled, true)

  const parsedMissing = parseCaTrustStatus(caOut, 'deadbeef')
  assert.equal(parsedMissing.certInstalled, false)

  // Regression: marker says overlay=yes, but actual mount targets report overlay=no
  const staleOverlayOut = [
    'SDK=37  overlay=yes  blocked=no',
    'base=143  stage=144  added=1',
    '  /apex/com.android.conscrypt/cacerts overlay=no（上面是别的模块的挂载）',
    '  /system/etc/security/cacerts overlay=no',
    '追加的证书:',
    '  6b02d1a8.0',
  ].join('\n')
  const stale = parseCaTrustStatus(staleOverlayOut, '6b02d1a8')
  assert.equal(stale.overlayActive, false)
  assert.equal(stale.certInstalled, false)
  assert.equal(stale.targets.length, 2)

  const unpinOut = [
    '模块目录: /data/adb/modules/astmora_unpin',
    '原生库:',
    '  arm64-v8a: 有',
    '白名单条目数: 2',
    '  - ai.astmora.test',
    '  - ai.astmora',
    '检测到 Zygisk 实现模块: zygisksu',
  ].join('\n')
  const parsedUnpin = parseUnpinStatus(unpinOut)
  assert.equal(parsedUnpin.hasArm64, true)
  assert.equal(parsedUnpin.zygiskHint, 'zygisksu')
  assert.deepEqual(parsedUnpin.targets, ['ai.astmora.test', 'ai.astmora'])
})

test('parseDeviceProbeOutput handles rooted and non-root outputs', () => {
  const rootedOut = [
    '===PROPS===',
    'Xiaomi|2206122SC|17|37|:0',
    '===VPN===',
    'yes',
    '===ROOT===',
    'yes',
    '===CA_MOD===',
    'yes',
    '===CA_LOCK===',
    'no',
    '===CA_STATUS===',
    'SDK=37  overlay=yes  blocked=no',
    'base=143  stage=144  added=1',
    '  /apex/com.android.conscrypt/cacerts overlay=yes',
    '追加的证书:',
    '  6b02d1a8.0',
    '===CA_FILES===',
    '6b02d1a8.0',
    '===UNPIN_MOD===',
    'yes',
    '===UNPIN_STATUS===',
    '白名单条目数: 1',
    '  - ai.astmora.pinselftest',
  ].join('\n')

  const r = parseDeviceProbeOutput(rootedOut, '6b02d1a8')
  assert.equal(r.brand, 'Xiaomi')
  assert.equal(r.sdkInt, 37)
  assert.equal(r.httpProxy, '')
  assert.equal(r.vpnActive, true)
  assert.equal(r.rootAvailable, true)
  assert.equal(r.caTrust.moduleInstalled, true)
  assert.equal(r.caTrust.injecting, false)
  assert.equal(r.caTrust.certInstalled, true)
  assert.deepEqual(r.unpin.targets, ['ai.astmora.pinselftest'])

  const nonRootOut = [
    '===PROPS===',
    'Google|Pixel 9|15|35|127.0.0.1:18888',
    '===ROOT===',
    'no',
    '===CA_MOD===',
    'no',
    '===UNPIN_MOD===',
    'no',
  ].join('\n')
  const nr = parseDeviceProbeOutput(nonRootOut, '6b02d1a8')
  assert.equal(nr.rootAvailable, false)
  assert.equal(nr.httpProxy, '127.0.0.1:18888')
  assert.equal(nr.caTrust.moduleInstalled, false)
  assert.equal(nr.unpin.moduleInstalled, false)
})

test('diagnoseAppCaptureReadiness classifies all 5 tiers accurately', () => {
  const t1 = diagnoseAppCaptureReadiness({
    packageName: 'ai.astmora.pinselftest',
    targetSdk: 34,
    deviceSdk: 37,
    rootAvailable: true,
    caTrust: { moduleInstalled: true, overlayActive: true, certInstalled: true },
    unpin: { moduleInstalled: true, targets: ['ai.astmora.pinselftest'] },
  })
  assert.equal(t1.tier, 'ready_root_unpin')
  assert.equal(t1.inUnpinWhitelist, true)

  const t2 = diagnoseAppCaptureReadiness({
    packageName: 'com.example.app',
    targetSdk: 34,
    deviceSdk: 37,
    rootAvailable: true,
    caTrust: { moduleInstalled: true, overlayActive: true, certInstalled: true },
    unpin: { moduleInstalled: true, targets: [] },
  })
  assert.equal(t2.tier, 'ready_root_ca')

  const t3 = diagnoseAppCaptureReadiness({
    packageName: 'com.example.app',
    targetSdk: 34,
    deviceSdk: 37,
    rootAvailable: true,
    caTrust: { moduleInstalled: true, overlayActive: false, certInstalled: false },
    unpin: { moduleInstalled: false, targets: [] },
  })
  assert.equal(t3.tier, 'needs_system_ca')

  const t4 = diagnoseAppCaptureReadiness({
    packageName: 'com.legacy.app',
    targetSdk: 23,
    deviceSdk: 35,
    rootAvailable: false,
    caTrust: { moduleInstalled: false },
    unpin: { moduleInstalled: false },
  })
  assert.equal(t4.tier, 'ready_nonroot_legacy')

  const t5 = diagnoseAppCaptureReadiness({
    packageName: 'com.modern.app',
    targetSdk: 34,
    deviceSdk: 35,
    rootAvailable: false,
    caTrust: { moduleInstalled: false },
    unpin: { moduleInstalled: false },
  })
  assert.equal(t5.tier, 'nonroot_blocked')
})

test('AdbCaptureBridge installSystemCa, manageUnpin, inspectApp with mocked adb', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'ns-adb-test-'))
  try {
    const ca = new LocalCertificateAuthority(tmpDir)
    const hash = ca.getSubjectHashOld()
    const calls = []
    let certInstalled = false
    let targets = []

    const mockExecAdb = async (args) => {
      calls.push(args)
      if (args[0] === 'version') return { stdout: 'Android Debug Bridge version 1.0.41', stderr: '' }
      if (args[0] === 'devices') {
        return { stdout: 'List of devices attached\n198.51.100.42:5555 device model:2206122SC\n', stderr: '' }
      }
      if (args[0] === 'mdns') return { stdout: 'List of discovered mdns services\n', stderr: '' }
      if (args[2] === 'push') return { stdout: '1 file pushed.', stderr: '' }
      if (args[2] === 'shell' && String(args[3]).includes('===PROPS===')) {
        return {
          stdout: [
            '===PROPS===',
            'Xiaomi|2206122SC|17|37|:0',
            '===ROOT===',
            'yes',
            '===CA_MOD===',
            'yes',
            '===CA_STATUS===',
            `SDK=37  overlay=yes  blocked=no\nbase=143  stage=${certInstalled ? 144 : 143}  added=${certInstalled ? 1 : 0}\n追加的证书:\n${certInstalled ? `  ${hash}.0\n` : ''}`,
            '===CA_FILES===',
            certInstalled ? `${hash}.0` : '',
            '===UNPIN_MOD===',
            'yes',
            '===UNPIN_STATUS===',
            `白名单条目数: ${targets.length}\n${targets.map((t) => `  - ${t}`).join('\n')}`,
          ].join('\n'),
          stderr: '',
        }
      }
      if (args[2] === 'shell' && String(args[3]).includes('__ASTMORA_INSTALL_CA_EOF__')) {
        certInstalled = true
        return {
          stdout: `CERT_FILE=${hash}.0\n===CA_STATUS===\nSDK=37  overlay=yes  blocked=no\nbase=143  stage=144  added=1\n追加的证书:\n  ${hash}.0\n`,
          stderr: '',
        }
      }
      if (args[2] === 'shell' && String(args[3]).includes('--add "ai.astmora.pinselftest"')) {
        targets = ['ai.astmora.pinselftest']
        return { stdout: '白名单条目数: 1\n  - ai.astmora.pinselftest\n', stderr: '' }
      }
      if (args[2] === 'shell' && args[3] === 'am' && args[4] === 'force-stop') {
        return { stdout: '', stderr: '' }
      }
      if (args[2] === 'shell' && args[3] === 'dumpsys' && args[4] === 'package') {
        return {
          stdout: 'Package [ai.astmora.pinselftest]\n  versionName=1.0\n  minSdk=24 targetSdk=34\n  pkgFlags=[ DEBUGGABLE ]\n',
          stderr: '',
        }
      }
      return { stdout: '', stderr: '' }
    }

    const bridge = new AdbCaptureBridge({ dataDir: tmpDir, ca, execAdb: mockExecAdb })

    const installRes = await bridge.installSystemCa('198.51.100.42:5555')
    assert.equal(installRes.ok, true)
    assert.equal(installRes.certFile, `${hash}.0`)
    assert.equal(installRes.overlayActive, true)

    const unpinRes = await bridge.manageUnpin('198.51.100.42:5555', {
      action: 'add',
      target: 'ai.astmora.pinselftest',
      forceStop: true,
    })
    assert.equal(unpinRes.ok, true)
    assert.equal(unpinRes.forcedStop, true)
    assert.deepEqual(unpinRes.unpin.targets, ['ai.astmora.pinselftest'])

    const inspectRes = await bridge.inspectApp('198.51.100.42:5555', 'ai.astmora.pinselftest')
    assert.equal(inspectRes.ok, true)
    assert.equal(inspectRes.targetSdk, 34)
    assert.equal(inspectRes.debuggable, true)
    assert.equal(inspectRes.tier, 'ready_root_unpin')
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})

test('classifyTlsHandshakeFailure detects client CA rejection and ALPN mismatch', () => {
  assert.equal(
    classifyTlsHandshakeFailure('ERR_SSL_TLS_ALERT_CERTIFICATE_UNKNOWN: 0A000416:ssl3_read_bytes:tls alert certificate unknown'),
    'client_ca_reject',
  )
  assert.equal(
    classifyTlsHandshakeFailure('ERR_SSL_TLSV1_ALERT_UNKNOWN_CA: 0A000418:tlsv1 alert unknown ca'),
    'client_ca_reject',
  )
  assert.equal(
    classifyTlsHandshakeFailure('ERR_SSL_NO_APPLICATION_PROTOCOL: 0A0000EB:SSL routines:tls_handle_alpn:no application protocol'),
    'alpn_mismatch',
  )
  assert.equal(classifyTlsHandshakeFailure('ECONNRESET'), 'other')
})

test('buildTransparentIptablesScript validates ports/uid and includes loop-prevention guards', () => {
  assert.deepEqual(normalizeTransparentPorts(undefined), [80, 443, 8080])
  assert.deepEqual(normalizeTransparentPorts('80, 443, 8080, 443'), [80, 443, 8080])
  assert.throws(() => normalizeTransparentPorts([]))

  const scriptAll = buildTransparentIptablesScript({ phonePort: 18888, ports: [80, 443] })
  assert.match(scriptAll, /--uid-owner 0 -j RETURN/)
  assert.match(scriptAll, /--uid-owner 2000 -j RETURN/)
  assert.match(scriptAll, /-d 127\.0\.0\.0\/8 -j RETURN/)
  assert.match(scriptAll, /-p tcp --dport 443 -j REDIRECT --to-ports 18888/)

  const scriptSingle = buildTransparentIptablesScript({ phonePort: 18888, ports: [80, 443, 8080], targetUid: 10185 })
  assert.match(scriptSingle, /-p tcp -m owner --uid-owner 10185 --dport 8080 -j REDIRECT --to-ports 18888/)
  assert.throws(() => buildTransparentIptablesScript({ phonePort: 18888, ports: [443], targetUid: 0 }))

  const cleanup = buildTransparentCleanupScript()
  assert.match(cleanup, /iptables -t nat -X ASTMORA_NS_CAP/)
})

test('CaptureProxyEngine transparently intercepts raw HTTP and raw TLS ClientHello without CONNECT', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'ns-trans-test-'))
  const originHttp = http.createServer((req, res) => {
    res.writeHead(200, { 'content-type': 'application/json' })
    res.end(JSON.stringify({ ok: true, path: req.url, host: req.headers.host }))
  })
  await new Promise((r) => originHttp.listen(0, '127.0.0.1', r))
  const originPort = originHttp.address().port

  const store = new NetStudioStore(tmpDir)
  store.updateSettings({ upstreamMode: 'direct', autoStartProxy: false })
  const ca = new LocalCertificateAuthority(tmpDir)
  const proxy = new CaptureProxyEngine({ store, ca, onEvent: () => {} })

  try {
    await proxy.start({ bindHost: '127.0.0.1', port: 0 })
    const proxyPort = proxy.boundPort

    // 1. Raw transparent HTTP (relative path + Host: 127.0.0.1:<originPort>, no proxy URL)
    const rawResp = await new Promise((resolve, reject) => {
      const sock = net.connect(proxyPort, '127.0.0.1', () => {
        sock.write(`GET /hello-transparent HTTP/1.1\r\nHost: 127.0.0.1:${originPort}\r\nConnection: close\r\n\r\n`)
      })
      let data = ''
      sock.on('data', (c) => { data += c.toString('utf8') })
      sock.on('end', () => resolve(data))
      sock.on('error', reject)
    })
    assert.match(rawResp, /HTTP\/1\.1 200 OK/)
    assert.match(rawResp, /"path":"\/hello-transparent"/)

    // 2. Raw transparent TLS ClientHello directly to proxy port (no HTTP CONNECT), verifying MITM cert issuance!
    const tlsMeta = await new Promise((resolve, reject) => {
      const sock = tls.connect(
        {
          host: '127.0.0.1',
          port: proxyPort,
          servername: 'transparent.example.test',
          ca: ca.getCertPem(),
          rejectUnauthorized: true,
        },
        () => {
          const cert = sock.getPeerCertificate()
          sock.end()
          resolve({ subjectCN: cert?.subject?.CN, issuerCN: cert?.issuer?.CN })
        },
      )
      sock.on('error', reject)
    })
    assert.equal(tlsMeta.subjectCN, 'transparent.example.test')
    assert.equal(tlsMeta.issuerCN, 'Astmora Net Studio Local Debug CA')
  } finally {
    await proxy.stop().catch(() => {})
    store.close()
    await new Promise((r) => originHttp.close(() => r()))
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})

test('OkHttpLogcatParser parses standard HttpLoggingInterceptor, custom okhttp JSON, and HTTP FAILED', () => {
  const captured = []
  const parser = new OkHttpLogcatParser({
    peerId: 'dev:logcat',
    peerName: 'Xiaomi',
    packageName: 'com.datalink.miyi',
    onFlow: (f) => captured.push(f),
  })

  // 1. Custom OkHttp format (GET + headers + multi-line ` body:{ ... }`)
  const customLines = [
    '01-01 02:40:31.763 10072 13270 I okhttp  : --> GET http://47.115.51.172:8080/api/homePage/getHomeTopPhoto?customerId=90014',
    '01-01 02:40:31.764 10072 13270 I okhttp  : token: tok_abc',
    '01-01 02:40:31.764 10072 13270 I okhttp  : phoneBrand: Xiaomi',
    '01-01 02:40:31.764 10072 13270 I okhttp  :  ',
    '01-01 02:40:31.958 10072 13270 I okhttp  :  body:{',
    '01-01 02:40:31.958 10072 13270 I okhttp  :   "code": 0,',
    '01-01 02:40:31.958 10072 13270 I okhttp  :   "message": "操作成功"',
    '01-01 02:40:31.958 10072 13270 I okhttp  : }  ',
  ]
  for (const line of customLines) parser.feedLine(line)

  assert.equal(captured.length, 1)
  assert.equal(captured[0].sourceKind, 'adb_logcat')
  assert.equal(captured[0].method, 'GET')
  assert.equal(captured[0].host, '47.115.51.172')
  assert.equal(captured[0].port, 8080)
  assert.equal(captured[0].statusCode, 200)
  assert.equal(captured[0].durationMs, 195)
  assert.equal(captured[0].reqHeaders.token, 'tok_abc')
  assert.match(captured[0].resBodyText, /"message": "操作成功"/)

  // 2. Standard OkHttp HttpLoggingInterceptor format (HTTPS POST)
  const stdLines = [
    '01-01 02:41:00.100 10072 14001 I okhttp.OkHttpClient: --> POST https://api.example.com/v1/login http/1.1',
    '01-01 02:41:00.100 10072 14001 I okhttp.OkHttpClient: Content-Type: application/json',
    '01-01 02:41:00.100 10072 14001 I okhttp.OkHttpClient: ',
    '01-01 02:41:00.100 10072 14001 I okhttp.OkHttpClient: {"user":"max"}',
    '01-01 02:41:00.100 10072 14001 I okhttp.OkHttpClient: --> END POST (14-byte body)',
    '01-01 02:41:00.142 10072 14001 I okhttp.OkHttpClient: <-- 201 Created https://api.example.com/v1/login (42ms)',
    '01-01 02:41:00.142 10072 14001 I okhttp.OkHttpClient: content-type: application/json',
    '01-01 02:41:00.142 10072 14001 I okhttp.OkHttpClient: ',
    '01-01 02:41:00.142 10072 14001 I okhttp.OkHttpClient: {"ok":true}',
    '01-01 02:41:00.142 10072 14001 I okhttp.OkHttpClient: <-- END HTTP (11-byte body)',
  ]
  for (const line of stdLines) parser.feedLine(line)

  assert.equal(captured.length, 2)
  assert.equal(captured[1].scheme, 'https')
  assert.equal(captured[1].statusCode, 201)
  assert.equal(captured[1].durationMs, 42)
  assert.equal(captured[1].reqBodyText, '{"user":"max"}')
  assert.equal(captured[1].resBodyText, '{"ok":true}')

  // 3. HTTP FAILED
  parser.feedLine('01-01 02:42:00.000 10072 14002 I okhttp  : --> GET https://bad.example.test/x')
  parser.feedLine('01-01 02:42:00.015 10072 14002 I okhttp  : <-- HTTP FAILED: java.net.UnknownHostException: bad.example.test')
  assert.equal(captured.length, 3)
  assert.equal(captured[2].statusCode, 0)
  assert.match(captured[2].errorText, /UnknownHostException/)

  const parsed = parseLogcatThreadtimeLine('01-01 02:40:31.958 10072 13270 I okhttp  :  body:{')
  assert.equal(parsed.message, ' body:{')
  assert.match(buildAndroidOkHttpSdkSnippet({ port: 18888 }), /\/_net_studio\/ingest/)
})

test('CaptureProxyEngine accepts zero-root POST /_net_studio/ingest on the fixed proxy port', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'ns-ingest-test-'))
  const store = new NetStudioStore(tmpDir)
  const ca = new LocalCertificateAuthority(tmpDir)
  const ingested = []
  const proxy = new CaptureProxyEngine({
    store,
    ca,
    onEvent: () => {},
    onIngest: (payload) => {
      ingested.push(payload)
      return { ok: true, count: 1, id: 'fl_test', seq: 1 }
    },
  })
  try {
    await proxy.start({ bindHost: '127.0.0.1', port: 0 })
    const res = await fetch(`http://127.0.0.1:${proxy.boundPort}/_net_studio/ingest`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        method: 'POST',
        url: 'https://api.myapp.test/v1/profile',
        statusCode: 200,
        resBody: '{"name":"alice"}',
        peerName: 'Pixel-NoRoot',
      }),
    })
    assert.equal(res.status, 200)
    const data = await res.json()
    assert.equal(data.ok, true)
    assert.equal(ingested.length, 1)
    assert.equal(ingested[0].url, 'https://api.myapp.test/v1/profile')
  } finally {
    await proxy.stop().catch(() => {})
    store.close()
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})

test('NetStudioStore App Capture Profiles CRUD persists, sanitizes, and rejects invalid configs', () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'ns-prof-test-'))
  try {
    const store = new NetStudioStore(tmpDir)
    assert.deepEqual(store.listAppProfiles(), [])

    const p1 = store.upsertAppProfile({
      name: '密友测试包',
      packageName: 'com.datalink.miyi',
      mode: 'logcat',
      logcatTags: 'okhttp, OkHttp',
      customPatterns: {
        reqRegex: '^\\[API\\]\\s+(GET|POST)\\s+(https?://\\S+)',
        resRegex: '^\\[API_RES\\]\\s+(\\d{3})\\s*(.*)$',
        errRegex: '^\\[API_ERR\\]\\s*(.*)$',
        resBodyPrefix: 'RESP:',
      },
      notes: '内部 beta 测试包',
    })
    assert.match(p1.id, /^prof_/)
    assert.equal(p1.packageName, 'com.datalink.miyi')
    assert.deepEqual(p1.logcatTags, ['okhttp', 'OkHttp'])
    assert.equal(p1.customPatterns.resBodyPrefix, 'RESP:')

    const p2 = store.upsertAppProfile({
      name: 'Root 透明示例',
      packageName: 'ai.astmora.pinselftest',
      mode: 'transparent',
      ports: '80, 443, 8443',
      autoUnpin: true,
    })
    assert.deepEqual(p2.ports, [80, 443, 8443])
    assert.equal(p2.autoUnpin, true)
    assert.equal(store.listAppProfiles().length, 2)

    // Update existing profile preserving createdAt
    const updated = store.upsertAppProfile({ id: p1.id, name: '密友 beta22', logcatTags: ['okhttp'] })
    assert.equal(updated.id, p1.id)
    assert.equal(updated.name, '密友 beta22')
    assert.equal(updated.createdAt, p1.createdAt)
    assert.deepEqual(updated.logcatTags, ['okhttp'])

    // Validation failures
    assert.throws(() => store.upsertAppProfile({ name: 'bad-pkg', packageName: 'bad..pkg' }))
    assert.throws(() => store.upsertAppProfile({ name: 'bad-mode', mode: 'invalid_mode' }))
    assert.throws(() => store.upsertAppProfile({ name: 'bad-regex', customPatterns: { reqRegex: '[unclosed(' } }))
    assert.throws(() => normalizeAppProfile({ name: 'bad-tag', logcatTags: ['bad tag!'] }))
    assert.throws(() => normalizeAppProfile({ name: 'bad-port', ports: 'abc' }))

    // Reopen SQLite DB to verify persistence & stable updatedAt on read
    const savedUpdatedAt = updated.updatedAt
    store.close()
    const store2 = new NetStudioStore(tmpDir)
    assert.equal(store2.listAppProfiles().length, 2)
    assert.equal(store2.getAppProfile(p1.id)?.name, '密友 beta22')
    assert.equal(store2.getAppProfile(p1.id)?.updatedAt, savedUpdatedAt)

    store2.deleteAppProfile(p1.id)
    assert.equal(store2.listAppProfiles().length, 1)
    assert.equal(store2.getAppProfile(p1.id), null)
    store2.close()
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})

test('OkHttpLogcatParser supports customPatterns (positional, named, async cross-thread, and errors)', () => {
  const captured = []
  const parser = new OkHttpLogcatParser({
    allowedTags: ['flutter', 'MyNet'],
    peerId: 'dev:logcat',
    peerName: 'Pixel · FlutterApp',
    packageName: 'com.demo.flutter',
    profileName: 'Flutter Dio',
    customPatterns: {
      reqRegex: '^\\[API\\]\\s+(GET|POST|PUT|DELETE)\\s+(https?://\\S+)',
      resRegex: '^\\[API_RES\\]\\s+(\\d{3})(?:\\s+(\\d+ms))?(?:\\s+(.*))?$',
      errRegex: '^\\[API_ERR\\]\\s*(.*)$',
      resBodyPrefix: 'RESP_BODY:',
    },
    onFlow: (f) => captured.push(f),
  })

  // 1. Positional single-line request + response with duration & JSON body
  parser.feedLine('01-01 03:00:01.000 5001 5010 I flutter : [API] POST https://api.demo.test/v1/orders')
  parser.feedLine('01-01 03:00:01.085 5001 5010 I flutter : [API_RES] 201 85ms {"id":42,"ok":true}')
  assert.equal(captured.length, 1)
  assert.equal(captured[0].method, 'POST')
  assert.equal(captured[0].url, 'https://api.demo.test/v1/orders')
  assert.equal(captured[0].statusCode, 201)
  assert.equal(captured[0].durationMs, 85)
  assert.equal(captured[0].resBodyText, '{"id":42,"ok":true}')
  assert.match(captured[0].notes, /配置档=Flutter Dio/)

  // 2. Cross-thread async response (req on tid 5010, res header + multi-line JSON body via resBodyPrefix on tid 5099)
  parser.feedLine('01-01 03:00:02.000 5001 5010 I MyNet   : [API] GET https://api.demo.test/v1/feed')
  parser.feedLine('01-01 03:00:02.120 5001 5099 I MyNet   : [API_RES] 200')
  parser.feedLine('01-01 03:00:02.121 5001 5099 I MyNet   : RESP_BODY:{')
  parser.feedLine('01-01 03:00:02.121 5001 5099 I MyNet   :   "items": [1, 2, 3]')
  parser.feedLine('01-01 03:00:02.121 5001 5099 I MyNet   : }')
  assert.equal(captured.length, 2)
  assert.equal(captured[1].statusCode, 200)
  assert.match(captured[1].resBodyText, /"items": \[1, 2, 3\]/)

  // 3. Custom error line on another thread in same PID
  parser.feedLine('01-01 03:00:03.000 5001 5010 I flutter : [API] GET https://api.demo.test/v1/fail')
  parser.feedLine('01-01 03:00:03.250 5001 5088 I flutter : [API_ERR] DioException: connection timeout')
  assert.equal(captured.length, 3)
  assert.equal(captured[2].statusCode, 0)
  assert.equal(captured[2].durationMs, 250)
  assert.match(captured[2].errorText, /connection timeout/)

  // 4. Named capture groups + numeric response body must not be treated as duration
  const namedCaptured = []
  const namedParser = new OkHttpLogcatParser({
    allowedTags: ['CustomHttp'],
    customPatterns: {
      reqRegex: '^REQ\\s+(?<method>GET|POST)\\s+(?<url>https?://\\S+)(?:\\s+BODY=(?<body>.*))?$',
      resRegex: '^RES\\s+(?<status>\\d{3})\\s+(?<duration>\\d+)\\s+(?<body>.*)$',
    },
    onFlow: (f) => namedCaptured.push(f),
  })
  namedParser.feedLine('01-01 03:01:00.000 6001 6002 I CustomHttp: REQ POST https://svc.test/count BODY={"a":1}')
  namedParser.feedLine('01-01 03:01:00.030 6001 6002 I CustomHttp: RES 200 30 999')
  assert.equal(namedCaptured.length, 1)
  assert.equal(namedCaptured[0].reqBodyText, '{"a":1}')
  assert.equal(namedCaptured[0].statusCode, 200)
  assert.equal(namedCaptured[0].durationMs, 30)
  assert.equal(namedCaptured[0].resBodyText, '999')
})

test('createNetStudioRuntime exposes profiles.* RPCs and validates adb.startProfile', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'ns-srv-prof-'))
  const rt = await createNetStudioRuntime({ port: 0, dataDir: tmpDir, autoStartProxy: false })
  try {
    const emptyList = await rt.rpcHandlers['profiles.list']()
    assert.equal(emptyList.ok, true)
    assert.deepEqual(emptyList.items, [])

    const created = await rt.rpcHandlers['profiles.upsert']({
      name: '测试配置档',
      packageName: 'com.datalink.miyi',
      mode: 'logcat',
      logcatTags: ['okhttp'],
    })
    assert.equal(created.ok, true)
    assert.equal(created.items.length, 1)

    const st = await rt.rpcHandlers.status()
    assert.equal(st.appProfiles.length, 1)
    assert.equal(st.appProfiles[0].id, created.profile.id)

    await assert.rejects(
      () => rt.rpcHandlers['adb.startProfile']({ serial: '198.51.100.42:5555', profileId: 'prof_missing' }),
      /未找到指定的应用抓包配置档/,
    )

    const deleted = await rt.rpcHandlers['profiles.delete']({ id: created.profile.id })
    assert.equal(deleted.ok, true)
    assert.equal(deleted.items.length, 0)
  } finally {
    await rt.close()
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})

test('unified astmora_capture module artifact resolution, probe detection, and HTTP download', async () => {
  const artifacts = listModuleArtifacts()
  assert.equal(artifacts.length, 3)
  const suite = resolveModuleArtifact('capture')
  assert.equal(suite.moduleId, 'astmora_capture')
  assert.equal(suite.filename, 'astmora-capture.zip')
  assert.equal(suite.available, true)
  assert.ok(suite.sizeBytes > 10000)
  assert.throws(() => resolveModuleArtifact('unknown'))

  // Probe output reporting unified astmora_capture module ID
  const suiteProbe = parseDeviceProbeOutput(
    [
      '===PROPS===',
      'OPPO|PKU110|17|37|null',
      '===ROOT===',
      'yes',
      '===CA_MOD===',
      'yes',
      '===CA_MOD_ID===',
      'astmora_capture',
      '===CA_LOCK===',
      'no',
      '===CA_STATUS===',
      'SDK=37  overlay=yes  blocked=no\nbase=143  stage=144  added=1\n  /apex/com.android.conscrypt/cacerts overlay=yes\n追加的证书:\n  6b02d1a8.0',
      '===CA_FILES===',
      '6b02d1a8.0',
      '===UNPIN_MOD===',
      'yes',
      '===UNPIN_MOD_ID===',
      'astmora_capture',
      '===UNPIN_STATUS===',
      '白名单条目数: 0',
    ].join('\n'),
    '6b02d1a8',
  )
  assert.equal(suiteProbe.caTrust.moduleInstalled, true)
  assert.equal(suiteProbe.caTrust.moduleId, 'astmora_capture')
  assert.equal(suiteProbe.caTrust.certInstalled, true)
  assert.equal(suiteProbe.unpin.moduleInstalled, true)
  assert.equal(suiteProbe.unpin.moduleId, 'astmora_capture')

  // Verify GET /modules/astmora-capture.zip & modules.list RPC
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'ns-mod-dl-'))
  const rt = await createNetStudioRuntime({ port: 0, dataDir: tmpDir, autoStartProxy: false })
  try {
    const mods = await rt.rpcHandlers['modules.list']()
    assert.equal(mods.ok, true)
    assert.equal(mods.items.find((x) => x.kind === 'capture')?.available, true)

    const res = await fetch(`http://127.0.0.1:${rt.appPort}/modules/astmora-capture.zip`)
    assert.equal(res.status, 200)
    const buf = Buffer.from(await res.arrayBuffer())
    assert.equal(buf[0], 0x50) // 'P'
    assert.equal(buf[1], 0x4b) // 'K' (ZIP magic)
    assert.equal(buf.length, suite.sizeBytes)

    const badRes = await fetch(`http://127.0.0.1:${rt.appPort}/modules/../../etc/passwd`)
    assert.equal(badRes.status, 404)
  } finally {
    await rt.close()
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})

test('NetStudioStore supports hideRawTcp, exactHost, excludeHosts, contentTypeKind=json, and apiTotal/topHosts', () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'ns-filter-test-'))
  try {
    const store = new NetStudioStore(tmpDir)
    store.insertFlow({ protocol: 'https', method: 'GET', host: 'api.miyi.test', url: 'https://api.miyi.test/v1/a', statusCode: 200, contentType: 'application/json', resBodyText: '{"ok":true}', sourceKind: 'mesh_peer' })
    store.insertFlow({ protocol: 'https', method: 'POST', host: 'logs.umeng.test', url: 'https://logs.umeng.test/up', statusCode: 200, contentType: 'text/plain', resBodyText: 'ok', sourceKind: 'mesh_peer' })
    store.insertFlow({ protocol: 'tcp', method: 'TCP', host: '8.8.8.8', port: 53, url: 'tcp://8.8.8.8:53', statusCode: 0, sourceKind: 'mesh_peer' })

    const stats = store.getStats()
    assert.equal(stats.total, 3)
    assert.equal(stats.apiTotal, 2)
    assert.equal(stats.tcpTotal, 1)
    assert.equal(stats.topHosts.find((x) => x.host === 'api.miyi.test')?.httpCount, 1)
    assert.equal(stats.topHosts.find((x) => x.host === '8.8.8.8')?.httpCount, 0)

    assert.equal(store.listFlows({ hideRawTcp: true }).total, 2)
    assert.equal(store.listFlows({ hideRawTcp: true, excludeHosts: ['logs.umeng.test'] }).total, 1)
    assert.equal(store.listFlows({ exactHost: 'api.miyi.test' }).total, 1)
    assert.equal(store.listFlows({ contentTypeKind: 'json' }).total, 1)
    assert.equal(store.listFlows({ sourceKind: 'mobile', hideRawTcp: true }).total, 2)
    store.close()
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})

test('deduplicateAdbDevices merges multiple transports of the same physical phone by hardwareSerial', () => {
  const merged = deduplicateAdbDevices([
    { serial: 'adb-ba258c18-8WEFfn._adb-tls-connect._tcp', state: 'device', hardwareSerial: 'ba258c18', model: '2206122SC', capturing: false },
    { serial: '198.51.100.42:5555', state: 'device', hardwareSerial: 'ba258c18', model: '2206122SC', capturing: false },
    { serial: 'adb-297c58df-Xvsjc5._adb-tls-connect._tcp', state: 'device', hardwareSerial: '297c58df', model: 'PKU110', capturing: false },
  ])
  assert.equal(merged.length, 2)
  assert.equal(merged[0].serial, '198.51.100.42:5555')
  assert.deepEqual(merged[0].aliasSerials, ['adb-ba258c18-8WEFfn._adb-tls-connect._tcp'])
  assert.equal(merged[1].serial, 'adb-297c58df-Xvsjc5._adb-tls-connect._tcp')
  assert.deepEqual(merged[1].aliasSerials, [])

  // Active capturing transport takes priority even if it is mDNS
  const activeWins = deduplicateAdbDevices([
    { serial: 'ba258c18', state: 'device', hardwareSerial: 'ba258c18', capturing: false },
    { serial: 'adb-ba258c18-8WEFfn._adb-tls-connect._tcp', state: 'device', hardwareSerial: 'ba258c18', capturing: true },
  ])
  assert.equal(activeWins.length, 1)
  assert.equal(activeWins[0].serial, 'adb-ba258c18-8WEFfn._adb-tls-connect._tcp')
})

test('ApkDebugPatcher patches real APKs (existing NSC & no NSC), aligns, signs, and serves via RPC/HTTP', async () => {
  const tools = discoverAndroidBuildTools()
  const selftestApk = path.resolve(
    path.dirname(new URL(import.meta.url).pathname),
    '../../../../astmora-app/scripts/zygisk-unpin/selftest/build/aligned.apk',
  )
  assert.ok(fs.existsSync(selftestApk), `selftest APK missing at ${selftestApk}`)

  // 1. Pure-JS AXML encoder + buffer transform (no external tools required)
  const nscBuf = encodeNetworkSecurityConfigAxml({ embedCaResId: 0x7f040000, allowCleartext: true })
  assert.equal(nscBuf.readUInt16LE(0), 0x0003) // RES_XML_TYPE
  assert.equal(nscBuf.readUInt32LE(4), nscBuf.length)

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'ns-apk-patch-test-'))
  const rt = await createNetStudioRuntime({ port: 0, dataDir: tmpDir, autoStartProxy: false })
  try {
    const rawBuf = fs.readFileSync(selftestApk)
    const transformed = patchApkBuffer(rawBuf, {
      caCertPem: rt.ca.getCertPem(),
      embedCa: true,
      allowCleartext: true,
      makeDebuggable: false,
    })
    assert.equal(transformed.manifestBefore.packageName, 'ai.astmora.pinselftest')
    assert.equal(transformed.replacedPreviousNsc, true)
    assert.equal(transformed.manifestAfter.networkSecurityConfigResId, transformed.nscResId)
    assert.equal(transformed.manifestAfter.usesCleartextTraffic, true)

    const outEntries = readZipEntries(transformed.buffer)
    const arscEntry = outEntries.find((e) => e.name === 'resources.arsc')
    assert.ok(arscEntry)
    assert.equal(arscEntry.method, 0, 'resources.arsc must be STORED (uncompressed) for Android 11+')
    assert.ok(outEntries.find((e) => e.name === 'res/xml/astmora_net_studio_nsc.xml'))
    const caEntry = outEntries.find((e) => e.name === 'res/raw/astmora_net_studio_ca.pem')
    assert.ok(caEntry)
    assert.equal(extractZipEntryData(caEntry).toString('utf8'), rt.ca.getCertPem())
    // Old META-INF signature files must be stripped
    assert.equal(outEntries.some((e) => /^META-INF\/.*\.(SF|RSA|DSA|EC)$/i.test(e.name)), false)

    // Re-patching an already-patched APK stays valid and idempotent
    const repatched = patchApkBuffer(transformed.buffer, {
      caCertPem: rt.ca.getCertPem(),
      embedCa: true,
      allowCleartext: true,
    })
    assert.equal(repatched.manifestAfter.packageName, 'ai.astmora.pinselftest')
    assert.equal(inspectManifestAxml(extractZipEntryData(readZipEntries(repatched.buffer).find((e) => e.name === 'AndroidManifest.xml'))).usesCleartextTraffic, true)

    // 2. End-to-end RPC (`apk.status`, `apk.inspect`, `apk.patch`) + HTTP download when build-tools exist
    const st = await rt.rpcHandlers['apk.status']()
    assert.equal(st.ok, true)
    assert.equal(st.apk.caHash, rt.ca.getSubjectHashOld())

    const insp = await rt.rpcHandlers['apk.inspect']({ apkPath: selftestApk })
    assert.equal(insp.ok, true)
    assert.equal(insp.info.packageName, 'ai.astmora.pinselftest')
    assert.equal(insp.info.targetSdkVersion, 34)

    if (tools.available) {
      const patched = await rt.rpcHandlers['apk.patch']({
        apkPath: selftestApk,
        embedCa: true,
        allowCleartext: true,
        makeDebuggable: false,
      })
      assert.equal(patched.ok, true)
      assert.equal(patched.packageName, 'ai.astmora.pinselftest')
      assert.equal(patched.embedCa, true)
      assert.equal(patched.replacedPreviousNsc, true)
      assert.ok(fs.existsSync(patched.outputPath))

      // Verify alignment and v1/v2/v3 signature using real Android build-tools
      execFileSync(tools.zipalign, ['-c', '-P', '16', '4', patched.outputPath])
      const verifyOut = execFileSync(tools.apksigner, ['verify', '--print-certs', patched.outputPath], {
        encoding: 'utf8',
      })
      assert.match(verifyOut, /Astmora Net Studio Debug Signer/)

      // Verify aapt2 parses manifest & new resources cleanly
      if (tools.aapt2) {
        const resDump = execFileSync(tools.aapt2, ['dump', 'resources', patched.outputPath], {
          encoding: 'utf8',
        })
        assert.match(resDump, /xml\/astmora_net_studio_nsc/)
        assert.match(resDump, /raw\/astmora_net_studio_ca/)
      }

      // Verify HTTP download route + path traversal rejection
      const base = path.basename(patched.outputPath)
      const dlRes = await fetch(`http://127.0.0.1:${rt.appPort}/apk-patch/download?file=${encodeURIComponent(base)}`)
      assert.equal(dlRes.status, 200)
      const dlBuf = Buffer.from(await dlRes.arrayBuffer())
      assert.equal(dlBuf[0], 0x50)
      assert.equal(dlBuf[1], 0x4b)

      const travRes = await fetch(`http://127.0.0.1:${rt.appPort}/apk-patch/download?file=../../etc/passwd`)
      assert.equal(travRes.status, 400)
    }
  } finally {
    await rt.close()
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})

test('buildCodeSnippets generates curl, fetch, python requests, and kotlin okhttp snippets', () => {
  const snips = buildCodeSnippets({
    method: 'POST',
    url: 'https://api.example.com/v1/order?id=42',
    reqHeaders: {
      'content-type': 'application/json',
      authorization: 'Bearer tok_123',
      'content-length': '18',
      host: 'api.example.com',
    },
    reqBodyText: '{"ok":true,"n":1}',
  })
  assert.match(snips.curl, /curl[\s\\]+-X[\s\\]+POST/)
  assert.match(snips.fetch, /await fetch\("https:\/\/api\.example\.com\/v1\/order\?id=42"/)
  assert.match(snips.fetch, /JSON\.stringify\(/)
  assert.match(snips.python, /import requests/)
  assert.match(snips.python, /"ok": True/)
  assert.match(snips.python, /json=payload/)
  assert.match(snips.kotlin, /OkHttpClient\(\)/)
  assert.match(snips.kotlin, /\.toRequestBody\(/)
  assert.doesNotMatch(snips.fetch, /content-length/i)
})

test('AdbCaptureBridge rescueNetwork & configureMeshCapture backup/bypass/restore with mocked adb', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'ns-mesh-ctl-'))
  try {
    const ca = new LocalCertificateAuthority(tmpDir)
    let exitNode = 'db7af4a8438f9ff209c8aa64cb9bcbdff729c2989e204bd1d2762bb1f50cbbb3'
    let tunActive = false
    let bypassChina = true
    let excludeRoutes = []
    let uidRuleAdded = false
    const hostId = 'ab7ae1fb09bd7289fefb061e36c8875cc4ea70b1c1e33a038a1dcd2f18b0e864'

    const mockExecAdb = async (args) => {
      const cmd = args.join(' ')
      if (args[0] === 'version') return { stdout: 'Android Debug Bridge version 1.0.41', stderr: '' }
      if (args[0] === 'devices') return { stdout: 'List of devices attached\nadb-297c58df._adb-tls-connect._tcp device model:PKU110\n', stderr: '' }
      if (args[0] === 'mdns') return { stdout: 'List of discovered mdns services\n', stderr: '' }
      if (cmd.includes('__ASTMORA_PMESH_EOF__')) {
        return {
          stdout: [
            '===MESH_NET===',
            JSON.stringify({
              ok: true,
              self_node_id: 'e26f77ec594eac7ac3463568a6a8d5c495eec069ec9262219e552dabedf11ede',
              effective_exit_node_id: exitNode,
              effective_exit_node_name: exitNode === hostId ? 'home-server' : 'server-214',
              tun_exit_active: tunActive,
              config: {
                bypass_china_ips: bypassChina,
                bypass_lan: true,
                exclude_routes: excludeRoutes,
              },
              available_exit_nodes: [{ node_id: hostId, name: 'home-server', online: true, advertise_exit: true }],
            }),
            '===MESH_SELF===',
            JSON.stringify({ account_handle: 'tester@example.com', device_name: 'TestPhone', mesh_ip: '198.51.100.2' }),
            '===VPN_INFO===',
            'VPN:com.kkrainbow.easytier lp{{InterfaceName: tun0 DnsAddresses: [ /203.0.113.101 ] Routes: [ 203.0.113.101/32 -> 0.0.0.0 tun0 mtu 0,198.51.100.0/24 -> 0.0.0.0 tun0 mtu 0 ]}} OwnerUid: 10414',
          ].join('\n'),
          stderr: '',
        }
      }
      if (cmd.includes('__ASTMORA_MESH_ON_EOF__')) {
        exitNode = hostId
        tunActive = true
        bypassChina = false
        excludeRoutes = ['203.0.113.101/32', '198.51.100.0/24', '8.8.8.8/32', '1.1.1.1/32']
        uidRuleAdded = cmd.includes('uidrange 10414-10414 goto 5200')
        return { stdout: '', stderr: '' }
      }
      if (cmd.includes('__ASTMORA_MESH_OFF_EOF__')) {
        exitNode = 'db7af4a8438f9ff209c8aa64cb9bcbdff729c2989e204bd1d2762bb1f50cbbb3'
        tunActive = false
        bypassChina = true
        excludeRoutes = []
        uidRuleAdded = false
        return { stdout: '', stderr: '' }
      }
      return { stdout: '', stderr: '' }
    }

    const bridge = new AdbCaptureBridge({ dataDir: tmpDir, ca, execAdb: mockExecAdb })
    const rescued = await bridge.rescueNetwork('adb-297c58df._adb-tls-connect._tcp')
    assert.equal(rescued.ok, true)
    assert.equal(rescued.httpProxyCleared, true)
    assert.equal(rescued.iptablesCleared, true)

    const enabled = await bridge.configureMeshCapture('adb-297c58df._adb-tls-connect._tcp', {
      action: 'enable',
      hostNodeId: hostId,
      hostDeviceName: 'home-server',
    })
    assert.equal(enabled.ok, true)
    assert.equal(uidRuleAdded, true)
    assert.equal(enabled.phoneMesh.tunExitActive, true)
    assert.equal(enabled.phoneMesh.hasBackup, true)
    assert.equal(enabled.phoneMesh.coexistingVpn.ownerUid, 10414)

    const restored = await bridge.configureMeshCapture('adb-297c58df._adb-tls-connect._tcp', { action: 'restore' })
    assert.equal(restored.ok, true)
    assert.equal(restored.phoneMesh.tunExitActive, false)
    assert.equal(restored.phoneMesh.hasBackup, false)
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})

test('flows.repeat replays a captured flow N times with latency stats', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'ns-repeat-test-'))
  let hits = 0
  const srv = http.createServer((req, res) => {
    hits += 1
    res.writeHead(200, { 'content-type': 'application/json' })
    res.end(JSON.stringify({ hit: hits }))
  })
  await new Promise((r) => srv.listen(0, '127.0.0.1', r))
  const srvPort = srv.address().port

  const rt = await createNetStudioRuntime({ port: 0, dataDir: tmpDir, autoStartProxy: false })
  rt.store.updateSettings({ upstreamMode: 'direct' })
  try {
    const first = await rt.rpcHandlers['composer.send']({
      method: 'GET',
      url: `http://127.0.0.1:${srvPort}/ping`,
    })
    assert.equal(first.flow.codeSnippets.curl.includes('/ping'), true)
    assert.equal(first.flow.codeSnippets.python.includes('requests.request'), true)

    const rep = await rt.rpcHandlers['flows.repeat']({
      id: first.flow.id,
      count: 3,
      intervalMs: 10,
      concurrency: 2,
    })
    assert.equal(rep.ok, true)
    assert.equal(rep.count, 3)
    assert.equal(rep.succeeded, 3)
    assert.equal(rep.failed, 0)
    assert.equal(rep.items.length, 3)
    assert.equal(hits, 4)
  } finally {
    await rt.close()
    await new Promise((r) => srv.close(() => r()))
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})
