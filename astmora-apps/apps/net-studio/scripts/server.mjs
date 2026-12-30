/**
 * Astmora Net Studio — L2 Managed Node.js Backend (`http_service`).
 *
 * Zero external npm dependencies. Exposes:
 * - `GET  /health`           L2 health check
 * - `POST /rpc`              Unified RPC for Native Zero-Iframe UI & `astmora app call net-studio`
 * - `GET  /events`           Realtime SSE stream of captured flows & breakpoint notifications
 * - `GET  /ca/cert.crt`      Downloadable DER X.509 Root CA certificate
 * - `GET  /ca/cert.pem`      Downloadable PEM X.509 Root CA certificate
 * - `GET  /ca/qr.svg`        Scannable QR code SVG for mobile CA installation
 * - `GET  /export/har`       Export captured flows as HAR 1.2 JSON
 */

import http from 'node:http'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

import { AdbCaptureBridge } from './adb.mjs'
import { generateQrSvg, LocalCertificateAuthority } from './ca.mjs'
import {
  buildCurlCommand,
  buildHarExport,
  decodeProtobufSchemaless,
  detectContentKind,
  diffFlows,
  formatHexDump,
} from './protocol.mjs'
import { CaptureProxyEngine } from './proxy.mjs'
import { NetStudioStore } from './store.mjs'

function parseCliArgs(argv) {
  const out = { port: 0, dataDir: '' }
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i]
    if (a === '--port' && argv[i + 1]) {
      out.port = Number.parseInt(argv[i + 1], 10) || 0
      i += 1
    } else if (a.startsWith('--port=')) {
      out.port = Number.parseInt(a.slice(7), 10) || 0
    } else if (a === '--data-dir' && argv[i + 1]) {
      out.dataDir = argv[i + 1]
      i += 1
    } else if (a.startsWith('--data-dir=')) {
      out.dataDir = a.slice(11)
    }
  }
  return out
}

function readRuntimeEnv() {
  const cli = parseCliArgs(process.argv.slice(2))
  const appId = String(process.env.ASTMORA_APP_ID || process.env.ASTMORA_PLUGIN_ID || 'net-studio').trim()
  const serverUrl = String(process.env.ASTMORA_SERVER_URL || 'http://127.0.0.1:8000').replace(/\/+$/, '')
  const apiBase = String(
    process.env.ASTMORA_APP_API_BASE ||
      process.env.ASTMORA_PLUGIN_API_BASE ||
      `${serverUrl}/api/plugins/${encodeURIComponent(appId)}`,
  ).replace(/\/+$/, '')
  const hostToken = String(
    process.env.ASTMORA_APP_HOST_TOKEN || process.env.ASTMORA_PLUGIN_HOST_TOKEN || '',
  ).trim()
  const port = cli.port || Number(process.env.ASTMORA_APP_PORT || process.env.ASTMORA_PLUGIN_PORT || 0) || 18910
  const dataDir =
    cli.dataDir ||
    process.env.ASTMORA_APP_DATA_DIR ||
    process.env.ASTMORA_PLUGIN_DATA_DIR ||
    path.join(os.tmpdir(), 'astmora-net-studio')
  return { appId, serverUrl, apiBase, hostToken, port, dataDir }
}

function sendJson(res, statusCode, payload) {
  const body = JSON.stringify(payload)
  res.writeHead(statusCode, {
    'content-type': 'application/json; charset=utf-8',
    'content-length': Buffer.byteLength(body),
    'cache-control': 'no-store',
  })
  res.end(body)
}

async function readJsonBody(req, maxBytes = 4 * 1024 * 1024) {
  const chunks = []
  let total = 0
  for await (const chunk of req) {
    const b = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
    total += b.length
    if (total > maxBytes) throw new Error('Request body too large')
    chunks.push(b)
  }
  const raw = Buffer.concat(chunks).toString('utf8').trim()
  if (!raw) return {}
  return JSON.parse(raw)
}

function detectLanIpv4() {
  const ifaces = os.networkInterfaces()
  for (const [name, addrs] of Object.entries(ifaces)) {
    if (!addrs) continue
    const lower = name.toLowerCase()
    if (lower.startsWith('lo') || lower.startsWith('docker') || lower.startsWith('br-') || lower.startsWith('veth')) {
      continue
    }
    for (const a of addrs) {
      if (a.family === 'IPv4' && !a.internal) return a.address
    }
  }
  return '127.0.0.1'
}

export async function createNetStudioRuntime(overrides = {}) {
  const env = { ...readRuntimeEnv(), ...overrides }
  const store = new NetStudioStore(env.dataDir)
  const ca = new LocalCertificateAuthority(env.dataDir)
  const adb = new AdbCaptureBridge({ dataDir: env.dataDir, ca })

  // Live Mesh snapshot synced from Astmora Host server
  const meshState = {
    connected: false,
    meshReady: false,
    selfNodeId: '',
    deviceName: os.hostname(),
    meshIp: null,
    meshDomain: null,
    advertiseExit: false,
    captureProxyPort: null,
    exitProxyActive: false,
    exitProxyAddr: null,
    effectiveExitNodeName: null,
    peers: [],
    lastError: '',
  }

  const sseClients = new Set()
  const broadcast = (eventType, payload) => {
    const frame = `event: ${eventType}\ndata: ${JSON.stringify(payload)}\n\n`
    for (const res of sseClients) {
      if (res.writableEnded) {
        sseClients.delete(res)
        continue
      }
      try {
        res.write(frame)
      } catch {
        sseClients.delete(res)
      }
    }
  }

  const resolvePeerName = (peerId) => {
    if (!peerId) return ''
    const found = meshState.peers.find((p) => p.node_id === peerId)
    if (found) return `${found.name}${found.os ? ` (${found.os})` : ''}`
    return peerId.slice(0, 12)
  }

  const proxy = new CaptureProxyEngine({
    store,
    ca,
    onEvent: (eventType, payload) => {
      if (eventType === 'flow_started' || eventType === 'flow_updated') {
        if (!payload) return
        // Send compact summary over SSE to keep UI snappy
        const summary = {
          seq: payload.seq,
          id: payload.id,
          startedAt: payload.startedAt,
          durationMs: payload.durationMs,
          sourceKind: payload.sourceKind,
          peerId: payload.peerId,
          peerName: payload.peerName,
          protocol: payload.protocol,
          method: payload.method,
          scheme: payload.scheme,
          host: payload.host,
          port: payload.port,
          path: payload.path,
          url: payload.url,
          statusCode: payload.statusCode,
          statusText: payload.statusText,
          contentType: payload.contentType,
          reqSize: payload.reqSize,
          resSize: payload.resSize,
          mitmMode: payload.mitmMode,
          upstreamMode: payload.upstreamMode,
          matchedRules: payload.matchedRules,
          errorText: payload.errorText,
          starred: payload.starred,
          isAi: Boolean(payload.aiMeta?.isAi),
          aiModel: payload.aiMeta?.model || null,
          aiTokens: payload.aiMeta?.usage?.totalTokens || null,
          ttftMs: payload.aiMeta?.ttftMs ?? null,
        }
        broadcast(eventType, summary)
      } else {
        broadcast(eventType, payload)
      }
    },
    resolvePeerName,
    getMeshExitProxyAddr: () => (meshState.exitProxyActive ? meshState.exitProxyAddr : null),
  })

  async function refreshFallbackMeshStatus() {
    try {
      const netRes = await fetch(`${env.serverUrl}/api/mesh/network/status`, {
        headers: { accept: 'application/json' },
      })
      if (!netRes.ok) return false
      const net = await netRes.json().catch(() => ({}))
      meshState.connected = true
      meshState.meshReady = Boolean(net.mesh_ready)
      meshState.selfNodeId = net.self_node_id || meshState.selfNodeId
      meshState.advertiseExit = Boolean(net.config?.advertise_exit)
      meshState.captureProxyPort = net.capture_proxy_port ?? null
      meshState.exitProxyActive = Boolean(net.proxy_active)
      meshState.exitProxyAddr = net.proxy_addr || null
      meshState.effectiveExitNodeName = net.effective_exit_node_name || null
      if (Array.isArray(net.available_exit_nodes)) {
        meshState.peers = net.available_exit_nodes.filter((p) => p.node_id !== meshState.selfNodeId)
      }
      return true
    } catch {
      return false
    }
  }

  async function callHostCaptureSink(method, body = null) {
    if (!env.hostToken || !env.apiBase) {
      const ok = await refreshFallbackMeshStatus()
      if (!ok) {
        meshState.connected = false
        meshState.lastError = '独立运行模式（未注入 Astmora Host 令牌，仅启用本地/ADB 代理模式）'
      }
      return meshState
    }
    try {
      const res = await fetch(`${env.apiBase}/runtime/mesh/capture-sink`, {
        method,
        headers: {
          accept: 'application/json',
          'x-astmora-plugin-host-token': env.hostToken,
          ...(body !== null ? { 'content-type': 'application/json' } : {}),
        },
        ...(body !== null ? { body: JSON.stringify(body) } : {}),
      })
      const data = await res.json().catch(() => ({}))
      if (!res.ok || data.ok === false) {
        if (res.status === 404) {
          await refreshFallbackMeshStatus()
          meshState.lastError =
            method === 'POST'
              ? '当前运行中的 astmora 服务尚未更新 Mesh 透明引流接口（已自动识别本机 Mesh 出口代理，手机可直接使用 ADB 抓包）'
              : ''
          broadcast('mesh_status', meshState)
          return meshState
        }
        meshState.lastError = data.error || `Host Mesh API HTTP ${res.status}`
        return meshState
      }
      meshState.connected = true
      meshState.meshReady = Boolean(data.mesh_ready)
      meshState.selfNodeId = data.self_node_id || ''
      meshState.deviceName = data.device_name || os.hostname()
      meshState.meshIp = data.mesh_ip || null
      meshState.meshDomain = data.mesh_domain || null
      meshState.advertiseExit = Boolean(data.advertise_exit)
      meshState.captureProxyPort = data.capture_proxy_port ?? null
      meshState.exitProxyActive = Boolean(data.exit_proxy_active)
      meshState.exitProxyAddr = data.exit_proxy_addr || null
      meshState.effectiveExitNodeName = data.effective_exit_node_name || null
      meshState.peers = Array.isArray(data.peers) ? data.peers : []
      meshState.lastError = ''
      broadcast('mesh_status', meshState)
      return meshState
    } catch (err) {
      await refreshFallbackMeshStatus()
      meshState.lastError = err?.message || String(err)
      return meshState
    }
  }

  async function setMeshCaptureEnabled(enabled, autoAdvertiseExit = true) {
    store.updateSettings({ meshCaptureEnabled: Boolean(enabled) })
    if (enabled) {
      if (!proxy.running) {
        await proxy.start()
      }
      await callHostCaptureSink('POST', {
        port: proxy.boundPort,
        auto_advertise_exit: autoAdvertiseExit ? true : undefined,
      })
    } else {
      await callHostCaptureSink('POST', { port: null })
    }
    return { proxy: proxy.status(), mesh: meshState }
  }

  function buildCaInstallMeta() {
    const info = ca.getInfo()
    const lanIp = detectLanIpv4()
    const proxyPort = proxy.boundPort || store.getSettings().proxyPort || 18888
    const virtualCaUrl = 'http://net-studio.ca/'
    const directDownloadUrl = `http://net-studio.ca/ca.crt`
    const qrSvg = generateQrSvg(virtualCaUrl, { size: 176 })
    return {
      ...info,
      virtualCaUrl,
      directDownloadUrl,
      lanProxyHint: `${lanIp}:${proxyPort}`,
      meshProxyHint: meshState.meshIp ? `${meshState.meshIp}:${proxyPort}` : null,
      qrSvg,
    }
  }

  function enrichFlowDetail(flow) {
    if (!flow) return null
    const reqBuf = flow.reqBodyBase64 ? Buffer.from(flow.reqBodyBase64, 'base64') : Buffer.alloc(0)
    const resBuf = flow.resBodyBase64 ? Buffer.from(flow.resBodyBase64, 'base64') : Buffer.alloc(0)
    const reqKind = detectContentKind(flow.reqHeaders?.['content-type'], reqBuf)
    const resKind = detectContentKind(flow.contentType || flow.resHeaders?.['content-type'], resBuf)
    return {
      ...flow,
      reqKind,
      resKind,
      reqHex: reqBuf.length > 0 ? formatHexDump(reqBuf, 4096) : '',
      resHex: resBuf.length > 0 ? formatHexDump(resBuf, 8192) : '',
      reqProtobuf: reqKind === 'protobuf' || (!flow.reqBodyText && reqBuf.length > 2)
        ? decodeProtobufSchemaless(reqBuf, flow.reqHeaders?.['content-type'])
        : null,
      resProtobuf: resKind === 'protobuf' || (!flow.resBodyText && resBuf.length > 2)
        ? decodeProtobufSchemaless(resBuf, flow.contentType)
        : null,
      curl: buildCurlCommand(flow),
    }
  }

  const rpcHandlers = {
    async status() {
      if (env.hostToken) await callHostCaptureSink('GET')
      const adbInfo = await adb.listDevices().catch(() => ({ available: false, devices: [], mdns: [], active: [] }))
      return {
        ok: true,
        proxy: proxy.status(),
        mesh: meshState,
        adb: adbInfo,
        settings: store.getSettings(),
        stats: store.getStats(),
        ca: {
          commonName: 'Astmora Net Studio Local Debug CA',
          sha256Fingerprint: ca.getInfo().sha256Fingerprint,
          virtualCaUrl: 'http://net-studio.ca/',
        },
      }
    },

    async 'adb.devices'() {
      const info = await adb.listDevices()
      return { ok: true, adb: info }
    },

    async 'adb.connect'(params = {}) {
      const res = await adb.connectEndpoint(params.address)
      broadcast('adb_status', res.state)
      return { ok: res.ok, message: res.message, adb: res.state }
    },

    async 'adb.start'(params = {}) {
      if (!proxy.running) {
        await proxy.start()
      }
      const serial = String(params.serial || '').trim()
      const current = await adb.listDevices()
      const found = current.devices.find((d) => d.serial === serial)
      const label = found ? [found.brand, found.model].filter(Boolean).join(' ') || serial : serial
      const taggedPort = await proxy.startTaggedListener({
        sourceKind: 'adb_device',
        peerId: serial,
        peerName: label,
      })
      const res = await adb.startCapture(serial, proxy.boundPort, taggedPort)
      broadcast('adb_status', res.state)
      return { ok: true, session: res.session, adb: res.state, proxy: proxy.status() }
    },

    async 'adb.stop'(params = {}) {
      const serial = String(params.serial || '').trim()
      const res = await adb.stopCapture(serial)
      await proxy.stopTaggedListener(serial)
      broadcast('adb_status', res.state)
      return { ok: true, serial: res.serial, adb: res.state }
    },

    async 'mitm.clearAutoBypass'() {
      proxy.clearAutoBypassHosts()
      return { ok: true, proxy: proxy.status() }
    },

    async 'adb.pushCa'(params = {}) {
      return await adb.pushCaCert(params.serial)
    },

    async 'proxy.start'(params = {}) {
      const patch = {}
      if (params.port !== undefined) patch.proxyPort = Number(params.port)
      if (params.bindHost !== undefined) patch.proxyBind = String(params.bindHost)
      if (Object.keys(patch).length > 0) store.updateSettings(patch)
      if (proxy.running && (params.port !== undefined || params.bindHost !== undefined)) {
        await proxy.stop()
      }
      const st = await proxy.start({ port: params.port, bindHost: params.bindHost })
      if (store.getSettings().meshCaptureEnabled && env.hostToken) {
        await callHostCaptureSink('POST', { port: st.port })
      }
      return { ok: true, proxy: st, mesh: meshState }
    },

    async 'proxy.stop'() {
      if (meshState.captureProxyPort && env.hostToken) {
        await callHostCaptureSink('POST', { port: null })
      }
      const st = await proxy.stop()
      return { ok: true, proxy: st, mesh: meshState }
    },

    async 'mesh.sync'(params = {}) {
      if (typeof params.enabled === 'boolean') {
        const res = await setMeshCaptureEnabled(
          params.enabled,
          params.autoAdvertiseExit !== false,
        )
        return { ok: true, ...res }
      }
      await callHostCaptureSink('GET')
      return { ok: true, proxy: proxy.status(), mesh: meshState }
    },

    async 'settings.update'(params = {}) {
      const prev = store.getSettings()
      const next = store.updateSettings(params || {})
      const needRestart =
        proxy.running &&
        (prev.proxyPort !== next.proxyPort || prev.proxyBind !== next.proxyBind)
      if (needRestart) {
        await proxy.stop()
        const st = await proxy.start({ port: next.proxyPort, bindHost: next.proxyBind })
        if (next.meshCaptureEnabled && env.hostToken) {
          await callHostCaptureSink('POST', { port: st.port })
        }
      }
      return { ok: true, settings: next, proxy: proxy.status() }
    },

    async 'flows.list'(params = {}) {
      return { ok: true, ...store.listFlows(params || {}), stats: store.getStats() }
    },

    async 'flows.search'(params = {}) {
      return { ok: true, ...store.listFlows({ ...(params || {}), q: params.q || params.query || '' }) }
    },

    async 'flows.get'(params = {}) {
      const flow = store.getFlow(String(params.id || ''))
      if (!flow) throw new Error('未找到指定抓包记录')
      return { ok: true, flow: enrichFlowDetail(flow) }
    },

    async 'flows.star'(params = {}) {
      const id = String(params.id || '')
      const cur = store.getFlow(id)
      if (!cur) throw new Error('未找到指定抓包记录')
      const starred = params.starred !== undefined ? Boolean(params.starred) : !cur.starred
      store.updateFlow(id, { starred })
      return { ok: true, id, starred }
    },

    async 'flows.note'(params = {}) {
      const id = String(params.id || '')
      store.updateFlow(id, { notes: String(params.notes || '') })
      return { ok: true, id }
    },

    async 'flows.clear'(params = {}) {
      store.clearFlows({ keepStarred: params.keepStarred !== false })
      broadcast('flows_cleared', { keepStarred: params.keepStarred !== false })
      return { ok: true, stats: store.getStats() }
    },

    async 'flows.diff'(params = {}) {
      const a = store.getFlow(String(params.leftId || ''))
      const b = store.getFlow(String(params.rightId || ''))
      if (!a || !b) throw new Error('对比需要提供两条有效的流量 ID（leftId, rightId）')
      return { ok: true, diff: diffFlows(a, b) }
    },

    async 'flows.replay'(params = {}) {
      const orig = store.getFlow(String(params.id || ''))
      if (!orig) throw new Error('未找到要重放的流量')
      const flow = await proxy.sendComposerRequest({
        method: params.method || orig.method,
        url: params.url || orig.url,
        headers: params.headers || orig.reqHeaders,
        body: params.body !== undefined ? params.body : orig.reqBodyText,
      })
      return { ok: true, flow: enrichFlowDetail(flow) }
    },

    async 'composer.send'(params = {}) {
      if (!params.url) throw new Error('缺少请求 URL')
      const flow = await proxy.sendComposerRequest({
        method: params.method || 'GET',
        url: params.url,
        headers: params.headers || {},
        body: params.body || '',
      })
      return { ok: true, flow: enrichFlowDetail(flow) }
    },

    async 'rules.list'() {
      return { ok: true, items: store.listRules() }
    },

    async 'rules.upsert'(params = {}) {
      const rule = store.upsertRule(params)
      return { ok: true, rule, items: store.listRules() }
    },

    async 'rules.delete'(params = {}) {
      store.deleteRule(String(params.id || ''))
      return { ok: true, items: store.listRules() }
    },

    async 'scripts.list'() {
      return { ok: true, items: store.listScripts() }
    },

    async 'scripts.upsert'(params = {}) {
      const script = store.upsertScript(params)
      return { ok: true, script, items: store.listScripts() }
    },

    async 'scripts.delete'(params = {}) {
      store.deleteScript(String(params.id || ''))
      return { ok: true, items: store.listScripts() }
    },

    async 'breakpoints.list'() {
      return { ok: true, items: proxy.listPendingBreakpoints() }
    },

    async 'breakpoints.resolve'(params = {}) {
      const ok = proxy.resolveBreakpoint(String(params.id || ''), {
        action: params.action || 'resume',
        patch: params.patch || null,
        mock: params.mock || null,
      })
      return { ok, items: proxy.listPendingBreakpoints() }
    },

    async 'ca.info'() {
      return { ok: true, ca: buildCaInstallMeta() }
    },

    async 'ca.regenerate'() {
      ca.regenerate()
      return { ok: true, ca: buildCaInstallMeta() }
    },

    async 'export.har'(params = {}) {
      const flows = Array.isArray(params.ids) && params.ids.length > 0
        ? store.getFlowsByIds(params.ids)
        : store.listFlows({ limit: Math.min(200, Number(params.limit) || 100) }).items.map((x) => store.getFlow(x.id)).filter(Boolean)
      return { ok: true, har: buildHarExport(flows) }
    },
  }

  // HTTP App Server
  const appServer = http.createServer(async (req, res) => {
    try {
      const url = new URL(req.url || '/', 'http://127.0.0.1')
      const pathname = url.pathname

      if (req.method === 'GET' && pathname === '/health') {
        sendJson(res, 200, {
          ok: true,
          app: 'net-studio',
          version: '1.0.0',
          proxyRunning: proxy.running,
          proxyPort: proxy.boundPort,
          meshCapturePort: meshState.captureProxyPort,
        })
        return
      }

      if (req.method === 'GET' && pathname === '/events') {
        res.writeHead(200, {
          'content-type': 'text/event-stream; charset=utf-8',
          'cache-control': 'no-cache, no-transform',
          connection: 'keep-alive',
        })
        res.write(`event: hello\ndata: ${JSON.stringify({ proxy: proxy.status(), mesh: meshState })}\n\n`)
        sseClients.add(res)
        req.on('close', () => sseClients.delete(res))
        return
      }

      if (req.method === 'GET' && pathname === '/ca/cert.crt') {
        const der = ca.getCertDer()
        res.writeHead(200, {
          'content-type': 'application/x-x509-ca-cert',
          'content-disposition': 'attachment; filename="astmora-net-studio-ca.crt"',
          'content-length': der.length,
        })
        res.end(der)
        return
      }

      if (req.method === 'GET' && pathname === '/ca/cert.pem') {
        const pem = ca.getCertPem()
        res.writeHead(200, {
          'content-type': 'application/x-pem-file',
          'content-disposition': 'attachment; filename="astmora-net-studio-ca.pem"',
          'content-length': Buffer.byteLength(pem),
        })
        res.end(pem)
        return
      }

      if (req.method === 'GET' && pathname === '/ca/qr.svg') {
        const svg = buildCaInstallMeta().qrSvg
        res.writeHead(200, { 'content-type': 'image/svg+xml; charset=utf-8' })
        res.end(svg)
        return
      }

      if (req.method === 'GET' && pathname === '/export/har') {
        const idsParam = url.searchParams.get('ids')
        const ids = idsParam ? idsParam.split(',').filter(Boolean) : []
        const { har } = await rpcHandlers['export.har']({ ids })
        const body = JSON.stringify(har, null, 2)
        res.writeHead(200, {
          'content-type': 'application/json; charset=utf-8',
          'content-disposition': 'attachment; filename="net-studio-capture.har"',
          'content-length': Buffer.byteLength(body),
        })
        res.end(body)
        return
      }

      if (req.method === 'POST' && pathname === '/rpc') {
        const body = await readJsonBody(req)
        const methodName = String(body.method || '').trim()
        const params = body.params && typeof body.params === 'object' ? body.params : {}
        const handler = rpcHandlers[methodName]
        if (!handler) {
          sendJson(res, 404, { ok: false, error: `未知 RPC 方法: ${methodName}` })
          return
        }
        const result = await handler(params)
        sendJson(res, 200, result)
        return
      }

      sendJson(res, 404, { ok: false, error: 'Not Found' })
    } catch (err) {
      sendJson(res, 500, { ok: false, error: err?.message || String(err) })
    }
  })

  // Periodic SSE keepalive ping & Mesh peer refresh
  const heartbeat = setInterval(() => {
    for (const res of sseClients) {
      if (!res.writableEnded) {
        try {
          res.write(': ping\n\n')
        } catch {
          sseClients.delete(res)
        }
      }
    }
  }, 20000)
  heartbeat.unref()

  // Auto-start capture proxy according to persisted settings
  const initialSettings = store.getSettings()
  if (initialSettings.autoStartProxy !== false && overrides.autoStartProxy !== false) {
    try {
      await proxy.start({
        bindHost: initialSettings.proxyBind,
        port: overrides.proxyPort !== undefined ? overrides.proxyPort : initialSettings.proxyPort,
      })
    } catch {
      // Fall back to ephemeral port if default port is already occupied
      await proxy.start({ bindHost: initialSettings.proxyBind, port: 0 })
    }
  }

  // Sync initial Mesh state (and re-attach capture sink if user left it enabled)
  if (env.hostToken) {
    await callHostCaptureSink('GET')
    if (initialSettings.meshCaptureEnabled && proxy.running) {
      await callHostCaptureSink('POST', { port: proxy.boundPort })
    }
  }

  await new Promise((resolve, reject) => {
    appServer.once('error', reject)
    appServer.listen(env.port, '127.0.0.1', () => {
      appServer.off('error', reject)
      resolve()
    })
  })
  const boundAddr = appServer.address()
  const appPort = typeof boundAddr === 'object' && boundAddr ? boundAddr.port : env.port

  const close = async () => {
    clearInterval(heartbeat)
    for (const res of sseClients) {
      try {
        res.end()
      } catch {
        // ignore
      }
    }
    sseClients.clear()
    if (meshState.captureProxyPort && env.hostToken) {
      await callHostCaptureSink('POST', { port: null }).catch(() => {})
    }
    await adb.stopAll().catch(() => {})
    await proxy.stop().catch(() => {})
    await new Promise((resolve) => appServer.close(() => resolve()))
    store.close()
  }

  return {
    appServer,
    appPort,
    proxy,
    store,
    ca,
    meshState,
    rpcHandlers,
    close,
  }
}

// Run as standalone managed service when executed directly
const isMain = process.argv[1] && path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url))
if (isMain) {
  createNetStudioRuntime()
    .then((rt) => {
      const shutdown = async () => {
        await rt.close()
        process.exit(0)
      }
      process.once('SIGTERM', shutdown)
      process.once('SIGINT', shutdown)
      process.stderr.write(
        `[net-studio] service=127.0.0.1:${rt.appPort} proxy=${rt.proxy.boundHost}:${rt.proxy.boundPort}\n`,
      )
    })
    .catch((err) => {
      process.stderr.write(`[net-studio] startup failed: ${err?.stack || err}\n`)
      process.exit(1)
    })
}
