/**
 * Unified Zero-Dependency Capture Proxy Engine for Astmora Net Studio.
 *
 * Accepts on a single TCP port:
 * 1. Standard HTTP proxy requests (`GET http://... HTTP/1.1`)
 * 2. HTTPS / TCP `CONNECT host:port` tunnels — including Astmora Mesh `forward.rs`
 *    transparent phone/peer streams carrying `X-Astmora-Capture: 1` & `X-Astmora-Peer`
 * 3. SOCKS5 (`0x05`) proxy connections
 *
 * Inside tunnels, peeks initial bytes to auto-classify:
 * - TLS ClientHello (0x16 0x03): MITM decrypt (via LocalCertificateAuthority) OR raw TLS passthrough
 * - Plaintext HTTP/1.1 & WebSocket Upgrade
 * - Raw TCP binary protocol (captures bidirectional Hex/Text frames)
 *
 * Also serves the virtual CA download portal at `http://net-studio.ca/` for 1-tap mobile CA install.
 */

import crypto from 'node:crypto'
import http from 'node:http'
import https from 'node:https'
import net from 'node:net'
import { Duplex } from 'node:stream'
import tls from 'node:tls'
import vm from 'node:vm'

import {
  decompressBody,
  extractAiMetadata,
  formatHexDump,
  isLikelyUtf8Text,
} from './protocol.mjs'

const VIRTUAL_CA_HOSTS = new Set(['net-studio.ca', 'ca.astmora.local', 'astmora.ca'])
const HTTP_METHOD_PREFIXES = ['GET ', 'POST ', 'PUT ', 'DELETE ', 'PATCH ', 'HEAD ', 'OPTIONS ', 'TRACE ']
const HOP_BY_HOP_HEADERS = new Set([
  'connection',
  'keep-alive',
  'proxy-connection',
  'proxy-authenticate',
  'proxy-authorization',
  'te',
  'trailers',
  'upgrade',
])

function formatNetError(err) {
  if (!err) return '未知网络错误'
  if (Array.isArray(err.errors) && err.errors.length > 0) {
    const details = err.errors
      .map((sub) => {
        const code = sub?.code ? `${sub.code}` : ''
        const addr = sub?.address ? `${sub.address}${sub.port ? `:${sub.port}` : ''}` : ''
        const msg = sub?.message || ''
        return [code, addr, !code ? msg : ''].filter(Boolean).join(' ')
      })
      .filter(Boolean)
    if (details.length > 0) return details.slice(0, 3).join('; ')
  }
  const code = err.code ? `${err.code}: ` : ''
  const msg = err.message || String(err)
  return msg.startsWith(code) ? msg : `${code}${msg}`
}

function stripHopByHopHeaders(headers = {}, preserveUpgrade = false) {
  const out = {}
  const connTokens = new Set()
  const rawConn = headers.connection
  if (typeof rawConn === 'string') {
    for (const tok of rawConn.split(',')) {
      const clean = tok.trim().toLowerCase()
      if (clean) connTokens.add(clean)
    }
  }
  for (const [k, v] of Object.entries(headers)) {
    const lk = k.toLowerCase()
    if (lk === 'upgrade' && preserveUpgrade) {
      out[k] = v
      continue
    }
    if (HOP_BY_HOP_HEADERS.has(lk) || connTokens.has(lk)) continue
    out[k] = v
  }
  return out
}

function wildcardMatch(pattern, value) {
  const p = String(pattern || '').trim().toLowerCase()
  const v = String(value || '').trim().toLowerCase()
  if (!p || p === '*') return true
  if (p === v) return true
  const escaped = p.replace(/[.+?^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '.*')
  return new RegExp(`^${escaped}$`, 'i').test(v)
}

function ruleMatchesRequest(rule, reqInfo) {
  const m = rule.match || {}
  if (Array.isArray(m.hosts) && m.hosts.length > 0) {
    if (!m.hosts.some((pat) => wildcardMatch(pat, reqInfo.host))) return false
  }
  if (m.host && !wildcardMatch(m.host, reqInfo.host)) return false
  if (m.method && String(m.method).toUpperCase() !== String(reqInfo.method || '').toUpperCase()) {
    return false
  }
  if (m.pathContains && !String(reqInfo.path || '').includes(String(m.pathContains))) {
    return false
  }
  if (m.urlPattern) {
    try {
      if (!new RegExp(m.urlPattern, 'i').test(reqInfo.url || '')) return false
    } catch {
      if (!String(reqInfo.url || '').includes(String(m.urlPattern))) return false
    }
  }
  if (m.sourceKind && m.sourceKind !== 'all' && m.sourceKind !== reqInfo.sourceKind) {
    return false
  }
  return true
}

function isLoopbackHost(host) {
  const h = String(host || '').trim().replace(/^\[|\]$/g, '').toLowerCase()
  return h === 'localhost' || h === '::1' || h.startsWith('127.')
}

function isBlockedDirectHostForMeshPeer(host) {
  const h = String(host || '').trim().replace(/^\[|\]$/g, '').toLowerCase()
  if (!h || h === 'localhost' || h.endsWith('.localhost') || h === '::1' || h === '0.0.0.0') {
    return true
  }
  if (h.startsWith('127.') || h.startsWith('169.254.')) return true
  return false
}

/**
 * Extracts TLS SNI hostname from a ClientHello buffer without consuming it.
 */
export function extractTlsSni(buf) {
  if (!buf || buf.length < 43) return null
  if (buf[0] !== 0x16 || buf[1] !== 0x03) return null
  const recordLen = buf.readUInt16BE(3)
  if (buf.length < 5 + Math.min(recordLen, 38)) return null
  let pos = 5
  if (buf[pos] !== 0x01) return null // ClientHello
  pos += 4 // handshake type(1) + len(3)
  pos += 2 // client_version
  pos += 32 // random
  if (pos >= buf.length) return null
  const sidLen = buf[pos]
  pos += 1 + sidLen
  if (pos + 2 > buf.length) return null
  const csLen = buf.readUInt16BE(pos)
  pos += 2 + csLen
  if (pos + 1 > buf.length) return null
  const compLen = buf[pos]
  pos += 1 + compLen
  if (pos + 2 > buf.length) return null
  const extEnd = Math.min(buf.length, pos + 2 + buf.readUInt16BE(pos))
  pos += 2
  while (pos + 4 <= extEnd) {
    const extType = buf.readUInt16BE(pos)
    const extLen = buf.readUInt16BE(pos + 2)
    pos += 4
    if (pos + extLen > extEnd) break
    if (extType === 0x0000 && extLen >= 5) {
      let sPos = pos + 2 // skip server_name_list length
      while (sPos + 3 <= pos + extLen) {
        const nameType = buf[sPos]
        const nameLen = buf.readUInt16BE(sPos + 1)
        sPos += 3
        if (nameType === 0x00 && sPos + nameLen <= pos + extLen) {
          return buf.subarray(sPos, sPos + nameLen).toString('ascii')
        }
        sPos += nameLen
      }
    }
    pos += extLen
  }
  return null
}

/**
 * Minimal RFC 6455 WebSocket frame stream decoder (non-intrusive observer).
 */
class WsFrameObserver {
  constructor(direction, onFrame) {
    this.direction = direction
    this.onFrame = onFrame
    this.buf = Buffer.alloc(0)
  }

  push(chunk) {
    if (!chunk || chunk.length === 0) return
    this.buf = this.buf.length > 0 ? Buffer.concat([this.buf, chunk]) : Buffer.from(chunk)
    // Prevent unbounded buffering on huge binary streams
    if (this.buf.length > 2 * 1024 * 1024) {
      this.buf = this.buf.subarray(this.buf.length - 65536)
    }
    while (this.buf.length >= 2) {
      const b0 = this.buf[0]
      const b1 = this.buf[1]
      const opcode = b0 & 0x0f
      const masked = Boolean(b1 & 0x80)
      let payloadLen = b1 & 0x7f
      let offset = 2
      if (payloadLen === 126) {
        if (this.buf.length < offset + 2) return
        payloadLen = this.buf.readUInt16BE(offset)
        offset += 2
      } else if (payloadLen === 127) {
        if (this.buf.length < offset + 8) return
        const hi = this.buf.readUInt32BE(offset)
        const lo = this.buf.readUInt32BE(offset + 4)
        payloadLen = hi * 0x100000000 + lo
        offset += 8
      }
      if (payloadLen > 1024 * 1024) {
        // Frame too large to capture in full; reset observer buffer safely
        this.buf = Buffer.alloc(0)
        return
      }
      const maskLen = masked ? 4 : 0
      if (this.buf.length < offset + maskLen + payloadLen) return
      const maskKey = masked ? this.buf.subarray(offset, offset + 4) : null
      offset += maskLen
      const payload = Buffer.from(this.buf.subarray(offset, offset + payloadLen))
      this.buf = this.buf.subarray(offset + payloadLen)
      if (maskKey) {
        for (let i = 0; i < payload.length; i += 1) {
          payload[i] ^= maskKey[i & 3]
        }
      }
      const opcodeNames = { 0: 'cont', 1: 'text', 2: 'binary', 8: 'close', 9: 'ping', 10: 'pong' }
      const kind = opcodeNames[opcode] || `op:${opcode}`
      const text =
        opcode === 1 || (opcode === 0 && isLikelyUtf8Text(payload))
          ? payload.toString('utf8').slice(0, 8192)
          : formatHexDump(payload, 512)
      this.onFrame({
        dir: this.direction,
        kind,
        size: payload.length,
        time: Date.now(),
        payload: text,
      })
    }
  }
}

function parseAuthority(raw, defaultPort = 443) {
  const s = String(raw || '').trim()
  if (s.startsWith('[')) {
    const end = s.indexOf(']')
    const host = end > 0 ? s.slice(1, end) : s
    const rest = end > 0 ? s.slice(end + 1) : ''
    const port = rest.startsWith(':') ? Number.parseInt(rest.slice(1), 10) || defaultPort : defaultPort
    return { host, port }
  }
  const colon = s.lastIndexOf(':')
  if (colon > 0) {
    const p = Number.parseInt(s.slice(colon + 1), 10)
    if (p > 0 && p <= 65535) {
      return { host: s.slice(0, colon), port: p }
    }
  }
  return { host: s, port: defaultPort }
}

function parseUpstreamProxyUrl(rawUrl) {
  if (!rawUrl) return null
  const s = String(rawUrl).trim()
  if (!s) return null
  const normalized = s.includes('://') ? s : `http://${s}`
  try {
    const u = new URL(normalized)
    return {
      protocol: u.protocol.replace(':', '').toLowerCase(),
      host: u.hostname,
      port: Number(u.port) || (u.protocol === 'socks5:' ? 1080 : 8080),
      auth: u.username
        ? `Basic ${Buffer.from(`${decodeURIComponent(u.username)}:${decodeURIComponent(u.password)}`).toString('base64')}`
        : null,
    }
  } catch {
    return null
  }
}

/**
 * Bridges a pre-peeked initial buffer + underlying TCP socket as a JS Duplex stream so
 * `new tls.TLSSocket(duplex, { isServer: true })` receives the already-read TLS ClientHello
 * bytes via Node's JSStreamSocket instead of bypassing JS Readable buffers on raw TCP handles.
 */
class PrependSocketDuplex extends Duplex {
  constructor(prefixBuf, rawSocket) {
    super()
    this.rawSocket = rawSocket
    this.remoteAddress = rawSocket.remoteAddress
    this.remotePort = rawSocket.remotePort
    this.pendingPrefix = prefixBuf && prefixBuf.length > 0 ? Buffer.from(prefixBuf) : null
    this.attached = false

    rawSocket.pause()
    rawSocket.on('data', (chunk) => {
      if (!this.push(chunk)) {
        rawSocket.pause()
      }
    })
    rawSocket.on('end', () => this.push(null))
    rawSocket.on('close', () => {
      if (!this.destroyed) this.destroy()
    })
    rawSocket.on('error', (err) => this.destroy(err))
  }

  setNoDelay(enable) {
    this.rawSocket.setNoDelay?.(enable)
    return this
  }

  setTimeout(ms, cb) {
    this.rawSocket.setTimeout?.(ms, cb)
    return this
  }

  _read() {
    if (this.pendingPrefix) {
      const first = this.pendingPrefix
      this.pendingPrefix = null
      if (!this.push(first)) return
    }
    if (!this.attached) {
      this.attached = true
    }
    this.rawSocket.resume()
  }

  _write(chunk, encoding, callback) {
    if (this.rawSocket.destroyed) {
      callback(new Error('Underlying socket destroyed'))
      return
    }
    this.rawSocket.write(chunk, encoding, callback)
  }

  _final(callback) {
    if (!this.rawSocket.destroyed) this.rawSocket.end()
    callback()
  }

  _destroy(err, callback) {
    if (!this.rawSocket.destroyed) this.rawSocket.destroy()
    callback(err)
  }
}

export function classifyTlsHandshakeFailure(msg) {
  const text = String(msg || '')
  if (/unknown ca|certificate unknown|bad certificate|0A000416|0A000418|alert/i.test(text)) {
    return 'client_ca_reject'
  }
  if (/no application protocol|ERR_SSL_NO_APPLICATION_PROTOCOL|0A0000EB/i.test(text)) {
    return 'alpn_mismatch'
  }
  return 'other'
}

export class CaptureProxyEngine {
  constructor({ store, ca, onEvent, onIngest, resolvePeerName, getMeshExitProxyAddr }) {
    this.store = store
    this.ca = ca
    this.onEvent = onEvent || (() => {})
    this.onIngest = onIngest || null
    this.resolvePeerName = resolvePeerName || ((id) => id)
    this.getMeshExitProxyAddr = getMeshExitProxyAddr || (() => null)

    this.server = null
    this.mitmHttpServer = null
    this.running = false
    this.boundHost = '127.0.0.1'
    this.boundPort = 0
    this.activeConnections = 0
    this.totalHandled = 0
    this.breakpoints = new Map() // bpId -> { id, flowId, phase, data, resolve, timer, createdAt }
    this.autoBypassHosts = new Set() // session-scoped hosts auto-bypassed after client TLS CA rejection
    this.taggedListeners = new Map() // peerId -> { server, port, sockets, sourceKind, peerId, peerName }
    this.mainSockets = new Set()
    this.httpAgent = new http.Agent({ keepAlive: true, maxSockets: 64, keepAliveMsecs: 15000 })
    this.httpsAgentInsecure = new https.Agent({ keepAlive: true, maxSockets: 64, keepAliveMsecs: 15000, rejectUnauthorized: false })
    this.httpsAgentStrict = new https.Agent({ keepAlive: true, maxSockets: 64, keepAliveMsecs: 15000, rejectUnauthorized: true })
    this.initInternalHttpServer()
  }

  initInternalHttpServer() {
    this.mitmHttpServer = http.createServer((req, res) => {
      this.handleHttpRequest(req, res).catch((err) => {
        if (!res.headersSent) {
          res.writeHead(502, { 'content-type': 'text/plain; charset=utf-8' })
          res.end(`Net Studio Proxy Error: ${err?.message || err}`)
        } else {
          try {
            res.end()
          } catch {
            // ignore
          }
        }
      })
    })
    this.mitmHttpServer.on('upgrade', (req, clientSocket, head) => {
      this.handleWebSocketUpgrade(req, clientSocket, head).catch(() => {
        try {
          clientSocket.destroy()
        } catch {
          // ignore
        }
      })
    })
    this.mitmHttpServer.on('connect', (req, clientSocket, head) => {
      this.handleConnectTunnel(req, clientSocket, head).catch(() => {
        try {
          clientSocket.destroy()
        } catch {
          // ignore
        }
      })
    })
    this.mitmHttpServer.on('clientError', (_err, sock) => {
      try {
        sock.destroy()
      } catch {
        // ignore
      }
    })
  }

  status() {
    return {
      running: this.running,
      bindHost: this.boundHost,
      port: this.boundPort,
      activeConnections: this.activeConnections,
      totalHandled: this.totalHandled,
      autoBypassHosts: Array.from(this.autoBypassHosts),
      pendingBreakpoints: this.listPendingBreakpoints(),
    }
  }

  clearAutoBypassHosts() {
    this.autoBypassHosts.clear()
    this.onEvent('proxy_status', this.status())
  }

  /**
   * Opens a dedicated ephemeral loopback TCP listener whose connections are automatically
   * attributed to a specific device (e.g. ADB phone `Xiaomi 2206122SC`).
   */
  async startTaggedListener({ sourceKind = 'adb_device', peerId, peerName }) {
    const key = String(peerId || '').trim()
    if (!key) throw new Error('startTaggedListener requires peerId')
    const existing = this.taggedListeners.get(key)
    if (existing) return existing.port

    const sockets = new Set()
    const srv = net.createServer((socket) => {
      this.activeConnections += 1
      sockets.add(socket)
      socket.__astmoraDefaultSource = { sourceKind, peerId: key, peerName: peerName || key }
      socket.on('close', () => {
        sockets.delete(socket)
        this.activeConnections = Math.max(0, this.activeConnections - 1)
      })
      socket.on('error', () => {})
      this.dispatchRawConnection(socket)
    })
    await new Promise((resolve, reject) => {
      srv.once('error', reject)
      srv.listen(0, '127.0.0.1', () => {
        srv.off('error', reject)
        resolve()
      })
    })
    const addr = srv.address()
    const port = typeof addr === 'object' && addr ? addr.port : 0
    this.taggedListeners.set(key, { server: srv, port, sockets, sourceKind, peerId: key, peerName: peerName || key })
    return port
  }

  async stopTaggedListener(peerId) {
    const key = String(peerId || '').trim()
    const entry = this.taggedListeners.get(key)
    if (!entry) return
    this.taggedListeners.delete(key)
    for (const sock of entry.sockets) {
      try {
        sock.destroy()
      } catch {
        // ignore
      }
    }
    entry.sockets.clear()
    await new Promise((resolve) => entry.server.close(() => resolve()))
  }

  listPendingBreakpoints() {
    return Array.from(this.breakpoints.values()).map((bp) => ({
      id: bp.id,
      flowId: bp.flowId,
      phase: bp.phase,
      createdAt: bp.createdAt,
      snapshot: bp.snapshot,
    }))
  }

  resolveBreakpoint(bpId, resolution = {}) {
    const bp = this.breakpoints.get(bpId)
    if (!bp) return false
    clearTimeout(bp.timer)
    this.breakpoints.delete(bpId)
    bp.resolve(resolution)
    this.onEvent('breakpoint_resolved', { id: bpId, flowId: bp.flowId })
    return true
  }

  async start({ bindHost, port } = {}) {
    if (this.running) {
      return this.status()
    }
    const settings = this.store.getSettings()
    const targetHost = bindHost || settings.proxyBind || '127.0.0.1'
    const targetPort = port !== undefined ? Number(port) : Number(settings.proxyPort) || 18888

    await new Promise((resolve, reject) => {
      const tcpServer = net.createServer((socket) => {
        this.activeConnections += 1
        this.mainSockets.add(socket)
        socket.on('close', () => {
          this.mainSockets.delete(socket)
          this.activeConnections = Math.max(0, this.activeConnections - 1)
        })
        socket.on('error', () => {})
        this.dispatchRawConnection(socket)
      })
      tcpServer.once('error', reject)
      tcpServer.listen(targetPort, targetHost, () => {
        tcpServer.off('error', reject)
        this.server = tcpServer
        const addr = tcpServer.address()
        this.boundHost = typeof addr === 'object' && addr ? addr.address : targetHost
        this.boundPort = typeof addr === 'object' && addr ? addr.port : targetPort
        this.running = true
        resolve()
      })
    })
    this.onEvent('proxy_status', this.status())
    return this.status()
  }

  async stop() {
    // Release any pending breakpoints cleanly
    for (const [bpId] of this.breakpoints) {
      this.resolveBreakpoint(bpId, { action: 'resume' })
    }
    for (const peerId of Array.from(this.taggedListeners.keys())) {
      await this.stopTaggedListener(peerId)
    }
    this.httpAgent.destroy()
    this.httpsAgentInsecure.destroy()
    this.httpsAgentStrict.destroy()
    if (!this.server) {
      this.running = false
      this.boundPort = 0
      return this.status()
    }
    const srv = this.server
    this.server = null
    this.running = false
    this.boundPort = 0
    for (const sock of this.mainSockets) {
      try {
        sock.destroy()
      } catch {
        // ignore
      }
    }
    this.mainSockets.clear()
    await new Promise((resolve) => srv.close(() => resolve()))
    this.onEvent('proxy_status', this.status())
    return this.status()
  }

  /**
   * Auto-detect SOCKS5 (0x05), transparent TLS ClientHello (0x16 0x03, e.g. via iptables REDIRECT),
   * vs HTTP / CONNECT on the same listening port.
   */
  dispatchRawConnection(socket) {
    socket.setNoDelay(true)
    const onFirstChunk = (chunk) => {
      if (!chunk || chunk.length === 0) {
        socket.destroy()
        return
      }
      if (chunk[0] === 0x05) {
        this.handleSocks5(socket, chunk).catch(() => {
          try {
            socket.destroy()
          } catch {
            // ignore
          }
        })
      } else if (chunk.length >= 2 && chunk[0] === 0x16 && chunk[1] === 0x03) {
        this.handleTransparentTls(socket, chunk).catch(() => {
          try {
            socket.destroy()
          } catch {
            // ignore
          }
        })
      } else {
        socket.unshift(chunk)
        this.mitmHttpServer.emit('connection', socket)
      }
    }
    socket.once('data', onFirstChunk)
  }

  /**
   * Handles raw transparent TLS connections (e.g. Android Root `iptables -j REDIRECT` without HTTP CONNECT).
   * Buffers until the full TLS ClientHello record is available, extracts SNI, and delegates to `inspectTunnelStream`.
   */
  async handleTransparentTls(socket, firstChunk) {
    let buf = Buffer.from(firstChunk)
    const needLen = () => (buf.length >= 5 ? Math.min(4096, 5 + buf.readUInt16BE(3)) : 5)
    if (buf.length < needLen()) {
      await new Promise((resolve) => {
        const timer = setTimeout(() => {
          cleanup()
          resolve()
        }, 1500)
        const onData = (d) => {
          buf = Buffer.concat([buf, d])
          if (buf.length >= needLen() || buf.length >= 4096) {
            cleanup()
            resolve()
          }
        }
        const onDone = () => {
          cleanup()
          resolve()
        }
        const cleanup = () => {
          clearTimeout(timer)
          socket.off('data', onData)
          socket.off('end', onDone)
          socket.off('close', onDone)
          socket.off('error', onDone)
        }
        socket.on('data', onData)
        socket.once('end', onDone)
        socket.once('close', onDone)
        socket.once('error', onDone)
      })
    }

    const sni = extractTlsSni(buf)
    if (!sni) {
      socket.destroy()
      return
    }
    const defSrc = socket.__astmoraDefaultSource || {}
    await this.inspectTunnelStream({
      clientSocket: socket,
      initialHead: buf,
      targetHost: sni,
      targetPort: 443,
      sourceKind: defSrc.sourceKind || 'local_proxy',
      peerId: defSrc.peerId || '',
      peerName: defSrc.peerName || '',
      clientAddr: socket.remoteAddress || '',
    })
  }

  // -------------------------------------------------------------------------
  // SOCKS5 handler (supports NO-AUTH CONNECT + hands stream to tunnel inspector)
  // -------------------------------------------------------------------------

  async handleSocks5(socket, firstChunk) {
    let buf = Buffer.from(firstChunk)
    const readExact = async (need) => {
      while (buf.length < need) {
        const more = await new Promise((resolve, reject) => {
          const onData = (d) => {
            cleanup()
            resolve(d)
          }
          const onEnd = () => {
            cleanup()
            reject(new Error('EOF'))
          }
          const onErr = (e) => {
            cleanup()
            reject(e)
          }
          const cleanup = () => {
            socket.off('data', onData)
            socket.off('end', onEnd)
            socket.off('error', onErr)
          }
          socket.once('data', onData)
          socket.once('end', onEnd)
          socket.once('error', onErr)
        })
        buf = Buffer.concat([buf, more])
      }
      const out = buf.subarray(0, need)
      buf = buf.subarray(need)
      return out
    }

    const hdr = await readExact(2)
    const nMethods = hdr[1]
    await readExact(nMethods)
    socket.write(Buffer.from([0x05, 0x00])) // No auth

    const reqHdr = await readExact(4)
    if (reqHdr[0] !== 0x05 || reqHdr[1] !== 0x01) {
      socket.write(Buffer.from([0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0]))
      socket.end()
      return
    }
    const atyp = reqHdr[3]
    let host = ''
    if (atyp === 0x01) {
      const ip = await readExact(4)
      host = `${ip[0]}.${ip[1]}.${ip[2]}.${ip[3]}`
    } else if (atyp === 0x03) {
      const len = (await readExact(1))[0]
      host = (await readExact(len)).toString('utf8')
    } else if (atyp === 0x04) {
      const ip6 = await readExact(16)
      const groups = []
      for (let i = 0; i < 16; i += 2) groups.push(ip6.readUInt16BE(i).toString(16))
      host = groups.join(':')
    } else {
      socket.destroy()
      return
    }
    const portBuf = await readExact(2)
    const port = portBuf.readUInt16BE(0)

    const defSrc = socket.__astmoraDefaultSource || {}
    socket.write(Buffer.from([0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0]))
    await this.inspectTunnelStream({
      clientSocket: socket,
      initialHead: buf,
      targetHost: host,
      targetPort: port,
      sourceKind: defSrc.sourceKind || 'local_proxy',
      peerId: defSrc.peerId || '',
      peerName: defSrc.peerName || '',
      clientAddr: socket.remoteAddress || '',
    })
  }

  // -------------------------------------------------------------------------
  // CONNECT tunnel handler (Desktop browsers + Astmora Mesh `forward.rs` phone flows)
  // -------------------------------------------------------------------------

  async handleConnectTunnel(req, clientSocket, head) {
    const { host, port } = parseAuthority(req.url, 443)
    const defSrc = clientSocket.__astmoraDefaultSource || {}
    const isMeshCapture = req.headers['x-astmora-capture'] === '1'
    const peerId = String(req.headers['x-astmora-peer'] || defSrc.peerId || '').trim()
    const sourceKind = isMeshCapture ? 'mesh_peer' : defSrc.sourceKind || (peerId ? 'mesh_peer' : 'local_proxy')
    const peerName = isMeshCapture
      ? this.resolvePeerName(peerId)
      : defSrc.peerName || (peerId ? this.resolvePeerName(peerId) : '')

    if (!host || port <= 0) {
      clientSocket.write('HTTP/1.1 400 Bad Request\r\n\r\n')
      clientSocket.destroy()
      return
    }

    // Prevent self-loop
    if ((host === '127.0.0.1' || host === 'localhost') && port === this.boundPort) {
      clientSocket.write('HTTP/1.1 508 Loop Detected\r\n\r\n')
      clientSocket.destroy()
      return
    }

    clientSocket.write('HTTP/1.1 200 Connection Established\r\nConnection: keep-alive\r\n\r\n')
    await this.inspectTunnelStream({
      clientSocket,
      initialHead: head && head.length > 0 ? head : Buffer.alloc(0),
      targetHost: host,
      targetPort: port,
      sourceKind,
      peerId,
      peerName,
      clientAddr: clientSocket.remoteAddress || '',
    })
  }

  shouldDecryptHost(host) {
    const settings = this.store.getSettings()
    const mode = settings.mitmMode || 'all_except_bypass'
    if (mode === 'passthrough_only') return false

    const rules = this.store.listRules().filter((r) => r.enabled)
    const bypassRules = rules.filter((r) => r.kind === 'decrypt_bypass')
    const allowRules = rules.filter((r) => r.kind === 'decrypt_allow')

    const matchesHostRule = (r) => {
      const m = r.match || {}
      if (Array.isArray(m.hosts) && m.hosts.some((pat) => wildcardMatch(pat, host))) return true
      if (m.host && wildcardMatch(m.host, host)) return true
      return false
    }

    if (mode === 'whitelist') {
      return allowRules.some(matchesHostRule)
    }
    // all_except_bypass
    if (allowRules.some(matchesHostRule)) return true
    if (bypassRules.some(matchesHostRule)) return false
    if (settings.autoBypassPinning !== false && this.autoBypassHosts.has(String(host || '').toLowerCase())) {
      return false
    }
    return true
  }

  async inspectTunnelStream({
    clientSocket,
    initialHead,
    targetHost,
    targetPort,
    sourceKind,
    peerId,
    peerName,
    clientAddr,
  }) {
    let firstBytes = initialHead && initialHead.length > 0 ? Buffer.from(initialHead) : null
    if (!firstBytes) {
      firstBytes = await new Promise((resolve) => {
        const timer = setTimeout(() => {
          cleanup()
          resolve(null)
        }, 12000)
        const onData = (d) => {
          cleanup()
          resolve(d)
        }
        const onEnd = () => {
          cleanup()
          resolve(null)
        }
        const cleanup = () => {
          clearTimeout(timer)
          clientSocket.off('data', onData)
          clientSocket.off('end', onEnd)
          clientSocket.off('close', onEnd)
          clientSocket.off('error', onEnd)
        }
        clientSocket.once('data', onData)
        clientSocket.once('end', onEnd)
        clientSocket.once('close', onEnd)
        clientSocket.once('error', onEnd)
      })
    }

    if (!firstBytes || firstBytes.length === 0) {
      try {
        clientSocket.destroy()
      } catch {
        // ignore
      }
      return
    }

    // 1. TLS ClientHello (0x16 0x03)
    const isTls = firstBytes.length >= 2 && firstBytes[0] === 0x16 && firstBytes[1] === 0x03
    if (isTls) {
      const sni = extractTlsSni(firstBytes)
      const effectiveHost = sni || targetHost
      if (this.shouldDecryptHost(effectiveHost)) {
        await this.terminateTlsAndInspect({
          clientSocket,
          firstBytes,
          host: effectiveHost,
          connectHost: targetHost,
          port: targetPort,
          sourceKind,
          peerId,
          peerName,
          clientAddr,
        })
      } else {
        await this.proxyOpaqueTunnel({
          clientSocket,
          firstBytes,
          host: effectiveHost,
          connectHost: targetHost,
          port: targetPort,
          protocol: 'https',
          mitmMode: 'passthrough',
          sourceKind,
          peerId,
          peerName,
          clientAddr,
        })
      }
      return
    }

    // 2. Plaintext HTTP inside tunnel (e.g. phone port 80 routed via Mesh exit_stack -> forward.rs)
    const prefix = firstBytes.subarray(0, 10).toString('ascii')
    if (HTTP_METHOD_PREFIXES.some((m) => prefix.startsWith(m))) {
      clientSocket.__astmoraMeta = {
        sourceKind,
        peerId,
        peerName,
        targetHost,
        targetPort,
        scheme: 'http',
        mitmMode: 'plain',
        clientAddr,
      }
      clientSocket.unshift(firstBytes)
      this.mitmHttpServer.emit('connection', clientSocket)
      return
    }

    // 3. Raw TCP binary protocol (MQTT, Redis, MySQL, game sockets, custom mobile TCP)
    await this.proxyOpaqueTunnel({
      clientSocket,
      firstBytes,
      host: targetHost,
      connectHost: targetHost,
      port: targetPort,
      protocol: 'tcp',
      mitmMode: 'raw_tcp',
      sourceKind,
      peerId,
      peerName,
      clientAddr,
    })
  }

  async terminateTlsAndInspect({
    clientSocket,
    firstBytes,
    host,
    connectHost,
    port,
    sourceKind,
    peerId,
    peerName,
    clientAddr,
  }) {
    const startedAt = Date.now()
    let certPair
    try {
      const extraSans = connectHost && connectHost !== host ? [connectHost] : []
      certPair = this.ca.createSecureContext(host, extraSans)
    } catch (err) {
      this.recordTlsFailure({ host, port, sourceKind, peerId, peerName, clientAddr, startedAt, errorText: `证书签发失败: ${formatNetError(err)}` })
      clientSocket.destroy()
      return
    }

    const bridgedSocket = new PrependSocketDuplex(firstBytes, clientSocket)
    const tlsSocket = new tls.TLSSocket(bridgedSocket, {
      isServer: true,
      key: certPair.key,
      cert: certPair.cert,
      minVersion: 'TLSv1.2',
      ALPNProtocols: ['http/1.1'],
    })
    tlsSocket.__astmoraMeta = {
      sourceKind,
      peerId,
      peerName,
      targetHost: host,
      connectHost,
      targetPort: port,
      scheme: 'https',
      mitmMode: 'decrypted',
      clientAddr,
    }

    let handshaked = false
    tlsSocket.once('secure', () => {
      handshaked = true
    })
    tlsSocket.on('error', (err) => {
      if (!handshaked) {
        const msg = formatNetError(err)
        const failureKind = classifyTlsHandshakeFailure(msg)
        const settings = this.store.getSettings()
        let hint
        if (failureKind === 'client_ca_reject') {
          if (settings.autoBypassPinning !== false && host) {
            this.autoBypassHosts.add(String(host).toLowerCase())
            this.onEvent('proxy_status', this.status())
            hint = `客户端拒绝本机 CA（未信任 CA 或启用了 SSL Pinning），已自动将 ${host} 加入本次会话透传白名单，重试将自动恢复：${msg}`
          } else {
            hint = `TLS 握手被客户端拒绝（未信任本机 CA 或应用启用了 SSL Pinning，可点击一键加入透传白名单）：${msg}`
          }
        } else if (failureKind === 'alpn_mismatch') {
          if (settings.autoBypassPinning !== false && host) {
            this.autoBypassHosts.add(String(host).toLowerCase())
            this.onEvent('proxy_status', this.status())
            hint = `客户端仅协商非 HTTP/1.1 协议（ALPN 不匹配，可能为纯 HTTP/2 或私有 TLS 协议），已自动将 ${host} 加入本次会话透传白名单，重试将自动恢复：${msg}`
          } else {
            hint = `TLS 握手 ALPN 不匹配（非 HTTP/1.1 协议，可点击一键加入透传白名单）：${msg}`
          }
        } else {
          hint = `TLS 握手失败：${msg}`
        }
        this.recordTlsFailure({ host, port, sourceKind, peerId, peerName, clientAddr, startedAt, errorText: hint })
      }
      try {
        tlsSocket.destroy()
      } catch {
        // ignore
      }
    })

    this.mitmHttpServer.emit('connection', tlsSocket)
  }

  recordTlsFailure({ host, port, sourceKind, peerId, peerName, clientAddr, startedAt, errorText }) {
    const now = Date.now()
    const { id, seq } = this.store.insertFlow({
      startedAt,
      endedAt: now,
      durationMs: Math.max(0, now - startedAt),
      sourceKind,
      peerId,
      peerName,
      clientAddr,
      protocol: 'https',
      method: 'TLS',
      scheme: 'https',
      host,
      port,
      path: '/',
      url: `https://${host}${port === 443 ? '' : `:${port}`}`,
      statusCode: 0,
      statusText: 'TLS_ERROR',
      mitmMode: 'decrypted',
      upstreamMode: this.store.getSettings().upstreamMode || 'direct',
      errorText,
    })
    this.onEvent('flow_updated', this.store.getFlow(id))
    return { id, seq }
  }

  // -------------------------------------------------------------------------
  // Upstream connection builder (direct / Astmora Mesh Exit Proxy / custom proxy)
  // -------------------------------------------------------------------------

  async openUpstreamSocket({ host, port, useTls, servername, sourceKind }) {
    const settings = this.store.getSettings()
    if (sourceKind === 'mesh_peer' && !settings.allowMeshLocalDev && isBlockedDirectHostForMeshPeer(host)) {
      throw new Error(`安全策略拒绝 Mesh 设备访问本机回环/保留地址: ${host}`)
    }

    const mode = settings.upstreamMode || 'mesh_exit'
    let proxySpec = null
    let effectiveMode = 'direct'

    if (!isLoopbackHost(host)) {
      if (mode === 'mesh_exit') {
        const exitAddr = this.getMeshExitProxyAddr()
        if (exitAddr) {
          proxySpec = parseUpstreamProxyUrl(exitAddr)
          effectiveMode = 'mesh_exit'
        }
      } else if (mode === 'custom_proxy' && settings.customUpstreamProxy) {
        proxySpec = parseUpstreamProxyUrl(settings.customUpstreamProxy)
        if (proxySpec) effectiveMode = 'custom_proxy'
      }
    }

    // Upstream proxy failover: a proxy that refuses/fails CONNECT never delivered any byte to the
    // origin, so retrying directly is safe for every method (no duplicated request).
    const fallbackEnabled = settings.upstreamFallbackDirect !== false
    const cacheKey = proxySpec ? `${effectiveMode}:${host}:${port}` : ''
    let rawSocket
    let fallbackNote = ''

    if (proxySpec) {
      if ((proxySpec.host === '127.0.0.1' || proxySpec.host === 'localhost') && proxySpec.port === this.boundPort) {
        throw new Error('上游代理不能指向抓包引擎自身端口')
      }
      if (fallbackEnabled && this.getDirectFallbackUntil(cacheKey)) {
        fallbackNote = `上游代理 (${effectiveMode}) 近期不可用，已按缓存直连`
        effectiveMode = 'direct'
        rawSocket = await this.dialDirectSocket(host, port)
      } else {
        try {
          rawSocket = await this.dialViaHttpConnectProxy(proxySpec, host, port)
        } catch (err) {
          if (!fallbackEnabled) throw err
          this.markDirectFallback(cacheKey)
          fallbackNote = `上游代理 (${effectiveMode}) 不可用，已自动回退直连：${formatNetError(err)}`
          effectiveMode = 'direct'
          rawSocket = await this.dialDirectSocket(host, port)
        }
      }
    } else {
      rawSocket = await this.dialDirectSocket(host, port)
    }

    if (!useTls) {
      return { socket: rawSocket, upstreamMode: effectiveMode, fallbackNote }
    }

    const sniHost = net.isIP(servername || host) ? undefined : servername || host
    const tlsSock = await new Promise((resolve, reject) => {
      const t = tls.connect({
        socket: rawSocket,
        servername: sniHost,
        rejectUnauthorized: Boolean(settings.verifyUpstreamTls),
        ALPNProtocols: ['http/1.1'],
      })
      const onSecure = () => {
        t.off('error', onErr)
        resolve(t)
      }
      const onErr = (err) => {
        t.off('secureConnect', onSecure)
        reject(err)
      }
      t.once('secureConnect', onSecure)
      t.once('error', onErr)
    })
    return { socket: tlsSock, upstreamMode: effectiveMode, fallbackNote }
  }

  dialDirectSocket(host, port) {
    return new Promise((resolve, reject) => {
      const s = net.connect({ host, port, timeout: 10000 })
      s.setNoDelay(true)
      const onConnect = () => {
        s.off('error', onErr)
        s.off('timeout', onTimeout)
        resolve(s)
      }
      const onErr = (err) => {
        s.off('connect', onConnect)
        s.off('timeout', onTimeout)
        reject(new Error(`连接 ${host}:${port} 失败 (${formatNetError(err)})`))
      }
      const onTimeout = () => {
        s.destroy()
        reject(new Error(`连接上游 ${host}:${port} 超时`))
      }
      s.once('connect', onConnect)
      s.once('error', onErr)
      s.once('timeout', onTimeout)
    })
  }

  getDirectFallbackUntil(key) {
    if (!key) return 0
    if (!this.directFallbackUntil) this.directFallbackUntil = new Map()
    const until = this.directFallbackUntil.get(key)
    if (!until) return 0
    if (until <= Date.now()) {
      this.directFallbackUntil.delete(key)
      return 0
    }
    return until
  }

  markDirectFallback(key) {
    if (!key) return
    if (!this.directFallbackUntil) this.directFallbackUntil = new Map()
    const map = this.directFallbackUntil
    map.set(key, Date.now() + 60_000)
    if (map.size > 500) {
      const now = Date.now()
      for (const [k, v] of map) {
        if (v <= now) map.delete(k)
      }
    }
  }

  async dialViaHttpConnectProxy(proxySpec, targetHost, targetPort) {
    const authority = targetHost.includes(':') && !targetHost.startsWith('[')
      ? `[${targetHost}]:${targetPort}`
      : `${targetHost}:${targetPort}`

    return await new Promise((resolve, reject) => {
      const sock = net.connect({ host: proxySpec.host, port: proxySpec.port, timeout: 12000 })
      sock.setNoDelay(true)
      let hdrBuf = Buffer.alloc(0)
      const cleanup = () => {
        sock.off('error', onErr)
        sock.off('timeout', onTimeout)
        sock.off('data', onData)
      }
      const onErr = (err) => {
        cleanup()
        reject(new Error(`上游代理连接失败: ${err?.message || err}`))
      }
      const onTimeout = () => {
        cleanup()
        sock.destroy()
        reject(new Error('上游代理 CONNECT 超时'))
      }
      const onData = (chunk) => {
        hdrBuf = Buffer.concat([hdrBuf, chunk])
        const idx = hdrBuf.indexOf('\r\n\r\n')
        if (idx === -1) {
          if (hdrBuf.length > 8192) {
            cleanup()
            sock.destroy()
            reject(new Error('上游代理响应头过长'))
          }
          return
        }
        cleanup()
        const headText = hdrBuf.subarray(0, idx).toString('latin1')
        const statusLine = headText.split('\r\n')[0] || ''
        if (!/^HTTP\/1\.[01]\s+200\b/.test(statusLine)) {
          sock.destroy()
          reject(new Error(`上游代理拒绝 CONNECT: ${statusLine}`))
          return
        }
        const rest = hdrBuf.subarray(idx + 4)
        if (rest.length > 0) sock.unshift(rest)
        resolve(sock)
      }
      sock.once('error', onErr)
      sock.once('timeout', onTimeout)
      sock.once('connect', () => {
        const lines = [
          `CONNECT ${authority} HTTP/1.1`,
          `Host: ${authority}`,
          'Proxy-Connection: keep-alive',
        ]
        if (proxySpec.auth) lines.push(`Proxy-Authorization: ${proxySpec.auth}`)
        lines.push('', '')
        sock.write(lines.join('\r\n'))
        sock.on('data', onData)
      })
    })
  }

  // -------------------------------------------------------------------------
  // Opaque TLS Passthrough & Raw TCP Tunnel Recorder
  // -------------------------------------------------------------------------

  async proxyOpaqueTunnel({
    clientSocket,
    firstBytes,
    host,
    connectHost,
    port,
    protocol,
    mitmMode,
    sourceKind,
    peerId,
    peerName,
    clientAddr,
  }) {
    this.totalHandled += 1
    const startedAt = Date.now()
    const scheme = protocol === 'https' ? 'https' : 'tcp'
    const defaultPort = protocol === 'https' ? 443 : 0
    const url = `${scheme}://${host}${port && port !== defaultPort ? `:${port}` : ''}`

    const { id } = this.store.insertFlow({
      startedAt,
      sourceKind,
      peerId,
      peerName,
      clientAddr,
      protocol,
      method: protocol === 'https' ? 'TUNNEL' : 'TCP',
      scheme,
      host,
      port,
      path: '/',
      url,
      statusCode: 0,
      statusText: 'CONNECTING',
      mitmMode,
      upstreamMode: this.store.getSettings().upstreamMode || 'direct',
    })
    this.onEvent('flow_started', this.store.getFlow(id))

    let clientClosedEarly = false
    const onEarlyClose = () => {
      clientClosedEarly = true
    }
    clientSocket.once('close', onEarlyClose)

    let upstream
    let upstreamMode = 'direct'
    try {
      const opened = await this.openUpstreamSocket({
        host: connectHost || host,
        port,
        useTls: false,
        sourceKind,
      })
      upstream = opened.socket
      upstreamMode = opened.upstreamMode
      if (opened.fallbackNote) {
        this.store.updateFlow(id, { notes: opened.fallbackNote })
      }
    } catch (err) {
      clientSocket.off('close', onEarlyClose)
      const now = Date.now()
      this.store.updateFlow(id, {
        endedAt: now,
        durationMs: Math.max(0, now - startedAt),
        statusText: 'ERR',
        errorText: formatNetError(err),
      })
      this.onEvent('flow_updated', this.store.getFlow(id))
      try {
        clientSocket.destroy()
      } catch {
        // ignore
      }
      return
    }
    clientSocket.off('close', onEarlyClose)
    if (clientClosedEarly || clientSocket.destroyed) {
      upstream.destroy()
      const now = Date.now()
      this.store.updateFlow(id, {
        endedAt: now,
        durationMs: Math.max(0, now - startedAt),
        statusText: 'ABORTED',
        upstreamMode,
      })
      this.onEvent('flow_updated', this.store.getFlow(id))
      return
    }

    let reqBytes = 0
    let resBytes = 0
    const frames = []
    const MAX_RAW_FRAMES = 40
    const captureFrame = (dir, chunk) => {
      if (mitmMode !== 'raw_tcp' || frames.length >= MAX_RAW_FRAMES || !chunk.length) return
      const preview = isLikelyUtf8Text(chunk)
        ? chunk.subarray(0, 2048).toString('utf8')
        : formatHexDump(chunk, 512)
      frames.push({ dir, kind: 'tcp', size: chunk.length, time: Date.now(), payload: preview })
    }

    reqBytes += firstBytes.length
    captureFrame('up', firstBytes)
    upstream.write(firstBytes)
    this.store.updateFlow(id, {
      statusCode: 200,
      statusText: 'ACTIVE',
      upstreamMode,
      reqSize: reqBytes,
    })
    this.onEvent('flow_updated', this.store.getFlow(id))

    let finalized = false
    const finalize = (errText = '') => {
      if (finalized) return
      finalized = true
      const now = Date.now()
      this.store.updateFlow(id, {
        endedAt: now,
        durationMs: Math.max(0, now - startedAt),
        statusCode: errText ? 0 : 200,
        statusText: errText ? 'ERR' : mitmMode === 'passthrough' ? 'PASSTHROUGH' : 'TCP_OK',
        reqSize: reqBytes,
        resSize: resBytes,
        upstreamMode,
        wsFrames: frames,
        errorText: errText,
      })
      this.onEvent('flow_updated', this.store.getFlow(id))
    }

    clientSocket.on('data', (chunk) => {
      reqBytes += chunk.length
      captureFrame('up', chunk)
      if (!upstream.destroyed) upstream.write(chunk)
    })
    upstream.on('data', (chunk) => {
      resBytes += chunk.length
      captureFrame('down', chunk)
      if (!clientSocket.destroyed) clientSocket.write(chunk)
    })
    clientSocket.on('end', () => upstream.end())
    upstream.on('end', () => clientSocket.end())
    clientSocket.on('error', (e) => {
      upstream.destroy()
      finalize(e?.message || '')
    })
    upstream.on('error', (e) => {
      clientSocket.destroy()
      finalize(e?.message || '')
    })
    clientSocket.on('close', () => finalize())
    upstream.on('close', () => finalize())
  }

  // -------------------------------------------------------------------------
  // HTTP / HTTPS / SSE Request Interceptor (with Mock, Rewrite, Breakpoint, Scripts)
  // -------------------------------------------------------------------------

  serveVirtualCaPortal(req, res) {
    let urlPath = '/'
    try {
      urlPath = new URL(req.url || '/', 'http://net-studio.ca').pathname
    } catch {
      urlPath = (req.url || '/').split('?')[0]
    }
    if (urlPath === '/ca.crt' || urlPath === '/ca.der' || urlPath === '/ssl') {
      const der = this.ca.getCertDer()
      res.writeHead(200, {
        'content-type': 'application/x-x509-ca-cert',
        'content-disposition': 'attachment; filename="astmora-net-studio-ca.crt"',
        'content-length': der.length,
        'cache-control': 'no-store',
      })
      res.end(der)
      return
    }
    if (urlPath === '/ca.pem') {
      const pem = this.ca.getCertPem()
      res.writeHead(200, {
        'content-type': 'application/x-pem-file',
        'content-disposition': 'attachment; filename="astmora-net-studio-ca.pem"',
        'content-length': Buffer.byteLength(pem),
        'cache-control': 'no-store',
      })
      res.end(pem)
      return
    }
    const info = this.ca.getInfo()
    const html = `<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Astmora 抓包工作台 · 根证书安装</title>
<style>
body{font-family:system-ui,-apple-system,sans-serif;background:#0f172a;color:#e2e8f0;margin:0;padding:24px;line-height:1.6}
.card{max-width:520px;margin:0 auto;background:#1e293b;border:1px solid #334155;border-radius:16px;padding:24px}
h1{font-size:20px;margin:0 0 8px;color:#38bdf8}
.fp{font-family:monospace;font-size:12px;background:#0f172a;padding:10px;border-radius:8px;word-break:break-all;color:#94a3b8}
.btn{display:block;text-align:center;background:#0ea5e9;color:#fff;text-decoration:none;padding:13px 18px;border-radius:10px;font-weight:600;margin:16px 0}
.btn.sec{background:#334155}
ol{padding-left:20px;color:#cbd5e1;font-size:14px}
</style></head><body><div class="card">
<h1>Astmora 抓包工作台 · 本机调试根证书</h1>
<p>当前设备已成功接入抓包通道。如需解密调试自己可控应用的 HTTPS 流量，请下载并信任下方本地 CA 证书：</p>
<a class="btn" href="/ca.crt">下载 CA 证书（Android / Windows / macOS 推荐 .crt）</a>
<a class="btn sec" href="/ca.pem">下载 PEM 格式（.pem）</a>
<div class="fp">SHA-256: ${info.sha256Fingerprint}</div>
<ol>
<li><b>Android</b>：下载后进入「设置 → 安全 → 加密与凭据 → 安装证书 → CA 证书」选择刚下载的文件。</li>
<li><b>iOS</b>：Safari 下载后进入「设置 → 通用 → VPN 与设备管理」安装描述文件，再到「关于本机 → 证书信任设置」开启完全信任。</li>
<li><b>仅限调试</b>：完成调试后可随时在系统设置中移除该根证书。</li>
</ol>
</div></body></html>`
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
    res.end(html)
  }

  async handleHttpRequest(req, res) {
    this.totalHandled += 1
    const startedAt = Date.now()
    const meta = req.socket?.__astmoraMeta || {}
    const settings = this.store.getSettings()
    const maxBodyBytes = Math.max(64 * 1024, Number(settings.maxBodyBytes) || 2 * 1024 * 1024)

    let scheme = meta.scheme || 'http'
    let host = meta.targetHost || ''
    let port = meta.targetPort || (scheme === 'https' ? 443 : 80)
    let reqPath = req.url || '/'

    if (/^https?:\/\//i.test(req.url || '')) {
      const parsed = new URL(req.url)
      scheme = parsed.protocol.replace(':', '').toLowerCase()
      host = parsed.hostname
      port = Number(parsed.port) || (scheme === 'https' ? 443 : 80)
      reqPath = `${parsed.pathname}${parsed.search}`
    } else if (!host) {
      const parsedHost = parseAuthority(req.headers.host || '', scheme === 'https' ? 443 : 80)
      host = parsedHost.host
      port = parsedHost.port
    }

    // Zero-root App SDK direct ingest on the fixed proxy port (`POST /_net_studio/ingest`).
    // Allows Android/iOS/Web debug builds to report plaintext HTTP/HTTPS over `adb reverse` or LAN
    // without setting http_proxy, installing any CA cert, or requiring root.
    if (!meta.scheme && (reqPath === '/_net_studio/ingest' || reqPath.startsWith('/_net_studio/ingest?'))) {
      const corsHeaders = {
        'access-control-allow-origin': '*',
        'access-control-allow-methods': 'POST, OPTIONS',
        'access-control-allow-headers': 'content-type',
        'cache-control': 'no-store',
      }
      if ((req.method || '').toUpperCase() === 'OPTIONS') {
        res.writeHead(204, corsHeaders)
        res.end()
        return
      }
      if ((req.method || '').toUpperCase() !== 'POST') {
        res.writeHead(405, { ...corsHeaders, 'content-type': 'application/json; charset=utf-8' })
        res.end(JSON.stringify({ ok: false, error: 'Method Not Allowed' }))
        return
      }
      try {
        const chunks = []
        let total = 0
        for await (const chunk of req) {
          const b = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
          total += b.length
          if (total > 4 * 1024 * 1024) throw new Error('Ingest body too large')
          chunks.push(b)
        }
        const parsed = JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}')
        const result = this.onIngest ? this.onIngest(parsed) : { ok: false, error: 'Ingest handler unavailable' }
        const body = JSON.stringify(result)
        res.writeHead(200, { ...corsHeaders, 'content-type': 'application/json; charset=utf-8', 'content-length': Buffer.byteLength(body) })
        res.end(body)
      } catch (err) {
        const body = JSON.stringify({ ok: false, error: err?.message || String(err) })
        res.writeHead(400, { ...corsHeaders, 'content-type': 'application/json; charset=utf-8', 'content-length': Buffer.byteLength(body) })
        res.end(body)
      }
      return
    }

    if (
      VIRTUAL_CA_HOSTS.has(String(host || '').toLowerCase()) ||
      (!meta.scheme && !/^https?:\/\//i.test(req.url || '') && port === this.boundPort)
    ) {
      this.serveVirtualCaPortal(req, res)
      return
    }

    const defSrc = req.socket?.__astmoraDefaultSource || {}
    const sourceKind = meta.sourceKind || defSrc.sourceKind || 'local_proxy'
    const peerId = meta.peerId || defSrc.peerId || ''
    const peerName = meta.peerName || defSrc.peerName || (peerId ? this.resolvePeerName(peerId) : '')
    const clientAddr = meta.clientAddr || req.socket?.remoteAddress || ''
    const mitmMode = meta.mitmMode || (scheme === 'https' ? 'decrypted' : 'plain')

    // Read full request body (bounded capture, full forward)
    const reqChunks = []
    let reqTotalBytes = 0
    let reqCapturedBytes = 0
    let reqTruncated = false
    for await (const chunk of req) {
      const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
      reqTotalBytes += buf.length
      if (reqCapturedBytes < maxBodyBytes) {
        const take = buf.subarray(0, Math.min(buf.length, maxBodyBytes - reqCapturedBytes))
        reqChunks.push(take)
        reqCapturedBytes += take.length
        if (take.length < buf.length) reqTruncated = true
      } else {
        reqTruncated = true
      }
    }
    let reqBodyBuf = Buffer.concat(reqChunks)
    const reqDecodedBuf = decompressBody(reqBodyBuf, req.headers['content-encoding'])
    let reqBodyText = isLikelyUtf8Text(reqDecodedBuf) ? reqDecodedBuf.toString('utf8') : ''

    const reqHeaders = {}
    for (const [k, v] of Object.entries(req.headers)) {
      const lk = k.toLowerCase()
      if (lk === 'proxy-connection' || lk === 'proxy-authorization') continue
      reqHeaders[k] = v
    }

    const defaultPort = scheme === 'https' ? 443 : 80
    let targetHost = meta.connectHost || host
    let targetPort = port
    let method = (req.method || 'GET').toUpperCase()
    let fullUrl = `${scheme}://${host}${port !== defaultPort ? `:${port}` : ''}${reqPath}`

    const matchedRules = []
    const rules = this.store.listRules().filter((r) => r.enabled)

    // 1. Evaluate request rules (rewrite / map_remote / mock / breakpoint)
    let mockResponse = null
    let hitBreakpoint = false
    const reqCtx = { method, scheme, host, port, path: reqPath, url: fullUrl, sourceKind, headers: reqHeaders, body: reqBodyText }

    for (const rule of rules) {
      if (!['mock', 'rewrite', 'map_remote', 'breakpoint'].includes(rule.kind)) continue
      if (!ruleMatchesRequest(rule, reqCtx)) continue
      matchedRules.push({ id: rule.id, name: rule.name, kind: rule.kind })
      this.store.incrementRuleHit(rule.id)

      if (rule.kind === 'rewrite' && rule.action?.request) {
        const act = rule.action.request
        if (act.setHeaders && typeof act.setHeaders === 'object') {
          for (const [hk, hv] of Object.entries(act.setHeaders)) reqHeaders[hk.toLowerCase()] = String(hv)
        }
        if (Array.isArray(act.removeHeaders)) {
          for (const hk of act.removeHeaders) delete reqHeaders[String(hk).toLowerCase()]
        }
        if (act.bodyReplace && typeof act.bodyReplace.find === 'string') {
          reqBodyText = reqBodyText.replaceAll(act.bodyReplace.find, String(act.bodyReplace.replace ?? ''))
          reqBodyBuf = Buffer.from(reqBodyText, 'utf8')
          reqHeaders['content-length'] = String(reqBodyBuf.length)
          delete reqHeaders['content-encoding']
        }
      } else if (rule.kind === 'map_remote' && rule.action?.targetUrl) {
        try {
          const mapped = new URL(rule.action.targetUrl)
          scheme = mapped.protocol.replace(':', '').toLowerCase()
          host = mapped.hostname
          targetHost = mapped.hostname
          port = Number(mapped.port) || (scheme === 'https' ? 443 : 80)
          targetPort = port
          if (mapped.pathname && mapped.pathname !== '/') {
            reqPath = `${mapped.pathname}${mapped.search || ''}`
          }
          reqHeaders.host = port === (scheme === 'https' ? 443 : 80) ? host : `${host}:${port}`
          fullUrl = `${scheme}://${reqHeaders.host}${reqPath}`
        } catch {
          // ignore malformed targetUrl
        }
      } else if (rule.kind === 'mock') {
        mockResponse = rule.action || {}
        break
      } else if (rule.kind === 'breakpoint' && rule.action?.phase !== 'response') {
        hitBreakpoint = true
      }
    }

    // 2. Run enabled JS hook scripts (onRequest)
    const scripts = this.store.listScripts().filter((s) => s.enabled && wildcardMatch(s.matchHost, host))
    for (const scr of scripts) {
      const hookRes = this.runUserScript(scr, 'onRequest', {
        method,
        url: fullUrl,
        host,
        path: reqPath,
        headers: reqHeaders,
        body: reqBodyText,
      })
      if (hookRes?.mock) {
        mockResponse = hookRes.mock
        matchedRules.push({ id: scr.id, name: `脚本: ${scr.name}`, kind: 'script_mock' })
        break
      }
      if (hookRes?.modified) {
        method = hookRes.ctx.method || method
        reqPath = hookRes.ctx.path || reqPath
        if (hookRes.ctx.body !== reqBodyText) {
          reqBodyText = String(hookRes.ctx.body ?? '')
          reqBodyBuf = Buffer.from(reqBodyText, 'utf8')
          reqHeaders['content-length'] = String(reqBodyBuf.length)
          delete reqHeaders['content-encoding']
        }
        matchedRules.push({ id: scr.id, name: `脚本: ${scr.name}`, kind: 'script' })
      }
    }

    // Insert initial flow record
    const { id: flowId } = this.store.insertFlow({
      startedAt,
      sourceKind,
      peerId,
      peerName,
      clientAddr,
      protocol: scheme === 'https' ? 'https' : 'http',
      method,
      scheme,
      host,
      port,
      path: reqPath,
      url: fullUrl,
      statusCode: 0,
      statusText: hitBreakpoint ? 'PAUSED' : 'PENDING',
      reqSize: reqTotalBytes,
      reqHeaders,
      reqBodyBlob: reqBodyBuf.length <= maxBodyBytes ? reqBodyBuf : null,
      reqBodyText,
      reqTruncated,
      mitmMode,
      upstreamMode: mockResponse ? 'mock' : settings.upstreamMode || 'direct',
      matchedRules,
    })
    this.onEvent('flow_started', this.store.getFlow(flowId))

    // 3. Interactive Breakpoint pause (request phase)
    if (hitBreakpoint && !mockResponse) {
      const bpRes = await this.waitForBreakpoint(flowId, 'request', {
        method,
        url: fullUrl,
        host,
        path: reqPath,
        headers: { ...reqHeaders },
        body: reqBodyText,
      })
      if (bpRes?.action === 'abort') {
        res.writeHead(502, { 'content-type': 'text/plain; charset=utf-8' })
        res.end('Request aborted by Net Studio breakpoint')
        this.store.updateFlow(flowId, {
          endedAt: Date.now(),
          durationMs: Date.now() - startedAt,
          statusCode: 502,
          statusText: 'ABORTED',
          errorText: '已被断点手动中止',
        })
        this.onEvent('flow_updated', this.store.getFlow(flowId))
        return
      }
      if (bpRes?.action === 'mock' && bpRes.mock) {
        mockResponse = bpRes.mock
      } else if (bpRes?.patch) {
        if (bpRes.patch.method) method = String(bpRes.patch.method).toUpperCase()
        if (bpRes.patch.path) reqPath = String(bpRes.patch.path)
        if (bpRes.patch.headers && typeof bpRes.patch.headers === 'object') {
          for (const k of Object.keys(reqHeaders)) delete reqHeaders[k]
          Object.assign(reqHeaders, bpRes.patch.headers)
        }
        if (typeof bpRes.patch.body === 'string' && bpRes.patch.body !== reqBodyText) {
          reqBodyText = bpRes.patch.body
          reqBodyBuf = Buffer.from(reqBodyText, 'utf8')
          reqHeaders['content-length'] = String(reqBodyBuf.length)
          delete reqHeaders['content-encoding']
        }
        fullUrl = `${scheme}://${host}${port !== defaultPort ? `:${port}` : ''}${reqPath}`
        this.store.updateFlow(flowId, {
          method,
          path: reqPath,
          url: fullUrl,
          reqHeaders,
          reqBodyBlob: reqBodyBuf,
          reqBodyText,
          reqSize: reqBodyBuf.length,
        })
      }
    }

    // 4. Serve Mock response directly if matched
    if (mockResponse) {
      const statusCode = Number(mockResponse.statusCode) || 200
      const mockBodyStr = typeof mockResponse.body === 'string'
        ? mockResponse.body
        : JSON.stringify(mockResponse.body ?? { ok: true, mockedBy: 'net-studio' }, null, 2)
      const mockBuf = Buffer.from(mockBodyStr, 'utf8')
      const mockHeaders = {
        'content-type': mockResponse.contentType || 'application/json; charset=utf-8',
        'x-net-studio-mock': '1',
        ...(mockResponse.headers || {}),
        'content-length': String(mockBuf.length),
      }
      if (Number(mockResponse.delayMs) > 0) {
        await new Promise((r) => setTimeout(r, Math.min(30000, Number(mockResponse.delayMs))))
      }
      res.writeHead(statusCode, mockHeaders)
      res.end(mockBuf)
      const now = Date.now()
      this.store.updateFlow(flowId, {
        endedAt: now,
        durationMs: Math.max(0, now - startedAt),
        statusCode,
        statusText: 'MOCKED',
        contentType: mockHeaders['content-type'],
        resSize: mockBuf.length,
        resHeaders: mockHeaders,
        resBodyBlob: mockBuf,
        resBodyText: mockBodyStr,
        upstreamMode: 'mock',
        timings: { ttfbMs: Math.max(0, now - startedAt), totalMs: Math.max(0, now - startedAt) },
      })
      this.onEvent('flow_updated', this.store.getFlow(flowId))
      return
    }

    // 5. Dial upstream & proxy response (Keep-Alive pooled for direct; CONNECT tunnel for mesh_exit/custom_proxy)
    const outHeaders = stripHopByHopHeaders(reqHeaders)
    if (!outHeaders.host) {
      outHeaders.host = port === defaultPort ? host : `${host}:${port}`
    }
    if (reqBodyBuf.length > 0 && !outHeaders['transfer-encoding']) {
      outHeaders['content-length'] = String(reqBodyBuf.length)
    }

    const dialStart = Date.now()
    const wantUpstreamMode = settings.upstreamMode || 'mesh_exit'
    const bypassUpstreamProxy = isLoopbackHost(targetHost)
    const hasMeshExitProxy = !bypassUpstreamProxy && wantUpstreamMode === 'mesh_exit' && Boolean(this.getMeshExitProxyAddr())
    const hasCustomProxy = !bypassUpstreamProxy && wantUpstreamMode === 'custom_proxy' && Boolean(settings.customUpstreamProxy)
    const usePooledDirectAgent = !hasMeshExitProxy && !hasCustomProxy

    if (sourceKind === 'mesh_peer' && !settings.allowMeshLocalDev && isBlockedDirectHostForMeshPeer(targetHost)) {
      const now = Date.now()
      const msg = `安全策略拒绝 Mesh 设备访问本机回环/保留地址: ${targetHost}`
      if (!res.headersSent) {
        res.writeHead(403, { 'content-type': 'text/plain; charset=utf-8' })
        res.end(msg)
      }
      this.store.updateFlow(flowId, {
        endedAt: now,
        durationMs: Math.max(0, now - startedAt),
        statusCode: 403,
        statusText: 'FORBIDDEN',
        errorText: msg,
      })
      this.onEvent('flow_updated', this.store.getFlow(flowId))
      return
    }

    let upstreamReq
    let effectiveUpstreamMode = 'direct'
    let connectMs = 0

    if (usePooledDirectAgent) {
      const mod = scheme === 'https' ? https : http
      const agent =
        scheme === 'https'
          ? settings.verifyUpstreamTls
            ? this.httpsAgentStrict
            : this.httpsAgentInsecure
          : this.httpAgent
      const sniHost = net.isIP(host) ? undefined : host
      upstreamReq = mod.request({
        host: targetHost,
        port: targetPort,
        method,
        path: reqPath,
        headers: outHeaders,
        agent,
        timeout: 20000,
        ...(scheme === 'https' ? { servername: sniHost } : {}),
      })
    } else {
      let opened
      try {
        opened = await this.openUpstreamSocket({
          host: targetHost,
          port: targetPort,
          useTls: scheme === 'https',
          servername: host,
          sourceKind,
        })
      } catch (err) {
        const now = Date.now()
        const msg = formatNetError(err)
        if (!res.headersSent) {
          res.writeHead(502, { 'content-type': 'text/plain; charset=utf-8' })
          res.end(`Upstream connect failed: ${msg}`)
        }
        this.store.updateFlow(flowId, {
          endedAt: now,
          durationMs: Math.max(0, now - startedAt),
          statusCode: 502,
          statusText: 'BAD_GATEWAY',
          errorText: msg,
        })
        this.onEvent('flow_updated', this.store.getFlow(flowId))
        return
      }
      connectMs = Date.now() - dialStart
      effectiveUpstreamMode = opened.upstreamMode
      if (opened.fallbackNote) {
        this.store.updateFlow(flowId, { notes: opened.fallbackNote })
      }
      upstreamReq = http.request({
        createConnection: () => opened.socket,
        method,
        path: reqPath,
        headers: outHeaders,
        timeout: 20000,
      })
    }

    const hasResponseMutator =
      scripts.length > 0 ||
      rules.some(
        (r) =>
          (r.kind === 'rewrite' && r.action?.response && ruleMatchesRequest(r, reqCtx)) ||
          (r.kind === 'breakpoint' && r.action?.phase === 'response' && ruleMatchesRequest(r, reqCtx)),
      )

    await new Promise((resolve) => {
      let finished = false
      const done = () => {
        if (!finished) {
          finished = true
          resolve()
        }
      }

      upstreamReq.on('error', (err) => {
        const now = Date.now()
        const msg = formatNetError(err)
        if (!res.headersSent) {
          res.writeHead(502, { 'content-type': 'text/plain; charset=utf-8' })
          res.end(`Upstream request failed: ${msg}`)
        } else {
          try {
            res.end()
          } catch {
            // ignore
          }
        }
        this.store.updateFlow(flowId, {
          endedAt: now,
          durationMs: Math.max(0, now - startedAt),
          statusCode: 502,
          statusText: 'UPSTREAM_ERR',
          upstreamMode: effectiveUpstreamMode,
          errorText: msg,
        })
        this.onEvent('flow_updated', this.store.getFlow(flowId))
        done()
      })

      upstreamReq.on('timeout', () => {
        upstreamReq.destroy(new Error(`上游响应超时 (${host}:${port})`))
      })

      upstreamReq.on('response', async (upRes) => {
        const ttfbMs = Date.now() - startedAt
        let ttftMs = null
        let statusCode = upRes.statusCode || 200
        let statusText = upRes.statusMessage || ''
        // Strip hop-by-hop headers (especially `connection: close`) so mobile TLS Keep-Alive stays open!
        const resHeaders = stripHopByHopHeaders(upRes.headers)
        const contentType = String(resHeaders['content-type'] || '')
        const isSse = contentType.toLowerCase().includes('text/event-stream')
        const noBodyStatus = statusCode === 204 || statusCode === 304 || method === 'HEAD'
        const streamImmediately = isSse || !hasResponseMutator

        if (streamImmediately) {
          res.writeHead(statusCode, statusText, resHeaders)
        }

        const resChunks = []
        let resTotalBytes = 0
        let resCapturedBytes = 0
        let resTruncated = false

        upRes.on('data', (chunk) => {
          const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
          if (ttftMs === null && buf.length > 0) {
            ttftMs = Date.now() - startedAt
          }
          resTotalBytes += buf.length
          if (resCapturedBytes < maxBodyBytes) {
            const take = buf.subarray(0, Math.min(buf.length, maxBodyBytes - resCapturedBytes))
            resChunks.push(take)
            resCapturedBytes += take.length
            if (take.length < buf.length) resTruncated = true
          } else {
            resTruncated = true
          }
          if (streamImmediately && !res.writableEnded) {
            res.write(buf)
          }
        })

        upRes.on('end', async () => {
          let rawBuf = Buffer.concat(resChunks)
          let decodedBuf = decompressBody(rawBuf, resHeaders['content-encoding'])
          let resBodyText = isLikelyUtf8Text(decodedBuf) ? decodedBuf.toString('utf8') : ''
          let mutated = false

          if (!streamImmediately) {
            // Apply response rewrite rules
            for (const rule of rules) {
              if (rule.kind === 'rewrite' && rule.action?.response && ruleMatchesRequest(rule, reqCtx)) {
                const act = rule.action.response
                if (act.statusCode) statusCode = Number(act.statusCode)
                if (act.setHeaders && typeof act.setHeaders === 'object') {
                  for (const [hk, hv] of Object.entries(act.setHeaders)) resHeaders[hk.toLowerCase()] = String(hv)
                }
                if (Array.isArray(act.removeHeaders)) {
                  for (const hk of act.removeHeaders) delete resHeaders[String(hk).toLowerCase()]
                }
                if (act.bodyReplace && typeof act.bodyReplace.find === 'string') {
                  resBodyText = resBodyText.replaceAll(act.bodyReplace.find, String(act.bodyReplace.replace ?? ''))
                  mutated = true
                }
              }
            }

            // Apply response JS scripts
            for (const scr of scripts) {
              const hookRes = this.runUserScript(scr, 'onResponse', {
                method,
                url: fullUrl,
                host,
                path: reqPath,
                statusCode,
                headers: resHeaders,
                body: resBodyText,
              })
              if (hookRes?.modified) {
                statusCode = Number(hookRes.ctx.statusCode) || statusCode
                if (hookRes.ctx.body !== resBodyText) {
                  resBodyText = String(hookRes.ctx.body ?? '')
                  mutated = true
                }
              }
            }

            // Apply response breakpoint
            const hasResBp = rules.some(
              (r) => r.kind === 'breakpoint' && r.action?.phase === 'response' && ruleMatchesRequest(r, reqCtx),
            )
            if (hasResBp) {
              const bpRes = await this.waitForBreakpoint(flowId, 'response', {
                method,
                url: fullUrl,
                statusCode,
                headers: { ...resHeaders },
                body: resBodyText,
              })
              if (bpRes?.patch) {
                if (bpRes.patch.statusCode) statusCode = Number(bpRes.patch.statusCode)
                if (bpRes.patch.headers && typeof bpRes.patch.headers === 'object') {
                  for (const k of Object.keys(resHeaders)) delete resHeaders[k]
                  Object.assign(resHeaders, bpRes.patch.headers)
                }
                if (typeof bpRes.patch.body === 'string' && bpRes.patch.body !== resBodyText) {
                  resBodyText = bpRes.patch.body
                  mutated = true
                }
              }
            }

            let outBuf = rawBuf
            if (mutated && !noBodyStatus) {
              outBuf = Buffer.from(resBodyText, 'utf8')
              delete resHeaders['content-encoding']
              delete resHeaders['transfer-encoding']
              resHeaders['content-length'] = String(outBuf.length)
              decodedBuf = outBuf
              resTotalBytes = outBuf.length
            }
            if (!res.headersSent) {
              res.writeHead(statusCode, statusText, resHeaders)
            }
            if (noBodyStatus) res.end()
            else res.end(outBuf)
          } else if (!res.writableEnded) {
            res.end()
          }

          const endedAt = Date.now()
          const durationMs = Math.max(0, endedAt - startedAt)
          const timings = { connectMs, ttfbMs, ttftMs, totalMs: durationMs }
          const aiMeta = extractAiMetadata({
            url: fullUrl,
            contentType,
            reqBodyText,
            resBodyText,
            timings,
          })

          this.store.updateFlow(flowId, {
            endedAt,
            durationMs,
            protocol: isSse ? 'sse' : scheme === 'https' ? 'https' : 'http',
            statusCode,
            statusText,
            contentType,
            resSize: resTotalBytes,
            resHeaders,
            resBodyBlob: decodedBuf.length <= maxBodyBytes ? decodedBuf : null,
            resBodyText,
            resTruncated,
            upstreamMode: effectiveUpstreamMode,
            timings,
            aiMeta,
          })
          this.onEvent('flow_updated', this.store.getFlow(flowId))
          done()
        })

        upRes.on('error', (err) => {
          const now = Date.now()
          if (!res.writableEnded) res.end()
          this.store.updateFlow(flowId, {
            endedAt: now,
            durationMs: Math.max(0, now - startedAt),
            statusCode,
            errorText: err?.message || String(err),
          })
          this.onEvent('flow_updated', this.store.getFlow(flowId))
          done()
        })
      })

      if (reqBodyBuf.length > 0) {
        upstreamReq.write(reqBodyBuf)
      }
      upstreamReq.end()
    })
  }

  // -------------------------------------------------------------------------
  // WebSocket Upgrade Proxy + Live Frame Decoder
  // -------------------------------------------------------------------------

  async handleWebSocketUpgrade(req, clientSocket, head) {
    this.totalHandled += 1
    const startedAt = Date.now()
    const meta = req.socket?.__astmoraMeta || {}
    const scheme = meta.scheme === 'https' ? 'wss' : 'ws'
    const host = meta.targetHost || parseAuthority(req.headers.host || '', scheme === 'wss' ? 443 : 80).host
    const port = meta.targetPort || parseAuthority(req.headers.host || '', scheme === 'wss' ? 443 : 80).port
    const reqPath = req.url || '/'
    const defaultPort = scheme === 'wss' ? 443 : 80
    const url = `${scheme}://${host}${port !== defaultPort ? `:${port}` : ''}${reqPath}`

    const sourceKind = meta.sourceKind || 'local_proxy'
    const peerId = meta.peerId || ''
    const peerName = meta.peerName || (peerId ? this.resolvePeerName(peerId) : '')

    const { id: flowId } = this.store.insertFlow({
      startedAt,
      sourceKind,
      peerId,
      peerName,
      clientAddr: meta.clientAddr || clientSocket.remoteAddress || '',
      protocol: scheme,
      method: 'WS',
      scheme,
      host,
      port,
      path: reqPath,
      url,
      statusCode: 101,
      statusText: 'Switching Protocols',
      reqHeaders: req.headers,
      mitmMode: meta.mitmMode || (scheme === 'wss' ? 'decrypted' : 'plain'),
    })
    this.onEvent('flow_started', this.store.getFlow(flowId))

    let opened
    try {
      opened = await this.openUpstreamSocket({
        host: meta.connectHost || host,
        port,
        useTls: scheme === 'wss',
        servername: host,
        sourceKind,
      })
    } catch (err) {
      clientSocket.write('HTTP/1.1 502 Bad Gateway\r\n\r\n')
      clientSocket.destroy()
      this.store.updateFlow(flowId, {
        endedAt: Date.now(),
        durationMs: Date.now() - startedAt,
        statusCode: 502,
        errorText: err?.message || String(err),
      })
      this.onEvent('flow_updated', this.store.getFlow(flowId))
      return
    }

    const upstream = opened.socket
    if (opened.fallbackNote) {
      this.store.updateFlow(flowId, { notes: opened.fallbackNote })
    }
    const headerLines = [`${req.method || 'GET'} ${reqPath} HTTP/1.1`]
    for (const [k, v] of Object.entries(req.headers)) {
      if (Array.isArray(v)) {
        for (const item of v) headerLines.push(`${k}: ${item}`)
      } else if (v !== undefined) {
        headerLines.push(`${k}: ${v}`)
      }
    }
    headerLines.push('', '')
    upstream.write(headerLines.join('\r\n'))
    if (head && head.length > 0) upstream.write(head)

    const frames = []
    let reqBytes = 0
    let resBytes = 0
    let handshakeDone = false
    let resHdrBuf = Buffer.alloc(0)

    const recordFrame = (f) => {
      if (frames.length < 200) {
        frames.push(f)
        this.store.updateFlow(flowId, { wsFrames: frames, reqSize: reqBytes, resSize: resBytes })
        this.onEvent('ws_frame', { flowId, frame: f })
      }
    }
    const upObs = new WsFrameObserver('up', recordFrame)
    const downObs = new WsFrameObserver('down', recordFrame)

    clientSocket.on('data', (chunk) => {
      reqBytes += chunk.length
      if (handshakeDone) upObs.push(chunk)
      if (!upstream.destroyed) upstream.write(chunk)
    })

    upstream.on('data', (chunk) => {
      if (!handshakeDone) {
        resHdrBuf = Buffer.concat([resHdrBuf, chunk])
        const idx = resHdrBuf.indexOf('\r\n\r\n')
        if (idx !== -1) {
          handshakeDone = true
          const headBytes = resHdrBuf.subarray(0, idx + 4)
          const tail = resHdrBuf.subarray(idx + 4)
          clientSocket.write(headBytes)
          if (tail.length > 0) {
            resBytes += tail.length
            downObs.push(tail)
            clientSocket.write(tail)
          }
        }
        return
      }
      resBytes += chunk.length
      downObs.push(chunk)
      if (!clientSocket.destroyed) clientSocket.write(chunk)
    })

    let closed = false
    const finish = () => {
      if (closed) return
      closed = true
      const now = Date.now()
      this.store.updateFlow(flowId, {
        endedAt: now,
        durationMs: Math.max(0, now - startedAt),
        reqSize: reqBytes,
        resSize: resBytes,
        upstreamMode: opened.upstreamMode,
        wsFrames: frames,
      })
      this.onEvent('flow_updated', this.store.getFlow(flowId))
    }

    clientSocket.on('close', () => {
      upstream.destroy()
      finish()
    })
    upstream.on('close', () => {
      clientSocket.destroy()
      finish()
    })
    clientSocket.on('error', () => upstream.destroy())
    upstream.on('error', () => clientSocket.destroy())
  }

  // -------------------------------------------------------------------------
  // Sandboxed JS Hook Script Runner & Breakpoint Waiter
  // -------------------------------------------------------------------------

  runUserScript(script, hookName, ctx) {
    if (!script.code || !script.code.includes(hookName)) return null
    try {
      const before = JSON.stringify(ctx)
      const sandbox = {
        console: { log: () => {}, warn: () => {}, error: () => {} },
        URL,
        URLSearchParams,
        Buffer,
        JSON,
        Date,
        Math,
        exports: {},
        module: { exports: {} },
      }
      const wrapped = `(function(exports, module) {\n${script.code}\n;if (typeof onRequest === 'function') exports.onRequest = onRequest;\nif (typeof onResponse === 'function') exports.onResponse = onResponse;\n})(exports, module);`
      vm.runInNewContext(wrapped, sandbox, { timeout: 300 })
      const fn = sandbox.module.exports?.[hookName] || sandbox.exports?.[hookName]
      if (typeof fn !== 'function') return null
      const ret = fn(ctx)
      this.store.recordScriptResult(script.id, '')
      if (ret && typeof ret === 'object' && ret.mock) {
        return { mock: ret.mock, ctx, modified: true }
      }
      const after = JSON.stringify(ctx)
      return { ctx, modified: before !== after }
    } catch (err) {
      this.store.recordScriptResult(script.id, err?.message || String(err))
      return null
    }
  }

  waitForBreakpoint(flowId, phase, snapshot) {
    const bpId = `bp_${crypto.randomUUID().slice(0, 8)}`
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        this.breakpoints.delete(bpId)
        this.onEvent('breakpoint_resolved', { id: bpId, flowId, timedOut: true })
        resolve({ action: 'resume' })
      }, 90000)
      const entry = { id: bpId, flowId, phase, snapshot, resolve, timer, createdAt: Date.now() }
      this.breakpoints.set(bpId, entry)
      this.onEvent('breakpoint_paused', { id: bpId, flowId, phase, snapshot, createdAt: entry.createdAt })
    })
  }

  // -------------------------------------------------------------------------
  // Built-in Composer / Replay Engine (uses same upstream routing & records flow)
  // -------------------------------------------------------------------------

  async sendComposerRequest({ method = 'GET', url, headers = {}, body = '' }) {
    const startedAt = Date.now()
    const parsed = new URL(url)
    const scheme = parsed.protocol.replace(':', '').toLowerCase()
    const host = parsed.hostname
    const defaultPort = scheme === 'https' ? 443 : 80
    const port = Number(parsed.port) || defaultPort
    const reqPath = `${parsed.pathname}${parsed.search}`
    const cleanMethod = String(method || 'GET').toUpperCase()
    const bodyBuf = body ? Buffer.from(String(body), 'utf8') : Buffer.alloc(0)
    const outHeaders = {}
    for (const [k, v] of Object.entries(headers || {})) {
      const lk = k.toLowerCase()
      if (['host', 'content-length', 'connection', 'proxy-connection'].includes(lk)) continue
      outHeaders[k] = v
    }
    outHeaders.host = port === defaultPort ? host : `${host}:${port}`
    if (bodyBuf.length > 0) outHeaders['content-length'] = String(bodyBuf.length)

    const { id: flowId } = this.store.insertFlow({
      startedAt,
      sourceKind: 'composer',
      peerId: '',
      peerName: 'Composer',
      protocol: scheme,
      method: cleanMethod,
      scheme,
      host,
      port,
      path: reqPath,
      url: parsed.toString(),
      statusCode: 0,
      statusText: 'PENDING',
      reqSize: bodyBuf.length,
      reqHeaders: outHeaders,
      reqBodyBlob: bodyBuf,
      reqBodyText: body ? String(body) : '',
      mitmMode: 'plain',
    })
    this.onEvent('flow_started', this.store.getFlow(flowId))

    try {
      const dialStart = Date.now()
      const opened = await this.openUpstreamSocket({
        host,
        port,
        useTls: scheme === 'https',
        servername: host,
        sourceKind: 'composer',
      })
      const connectMs = Date.now() - dialStart

      await new Promise((resolve, reject) => {
        const req = http.request({
          createConnection: () => opened.socket,
          method: cleanMethod,
          path: reqPath,
          headers: outHeaders,
        })
        req.on('error', reject)
        req.on('response', (upRes) => {
          const ttfbMs = Date.now() - startedAt
          let ttftMs = null
          const chunks = []
          upRes.on('data', (c) => {
            if (ttftMs === null) ttftMs = Date.now() - startedAt
            chunks.push(Buffer.isBuffer(c) ? c : Buffer.from(c))
          })
          upRes.on('end', () => {
            const raw = Buffer.concat(chunks)
            const decoded = decompressBody(raw, upRes.headers['content-encoding'])
            const resText = isLikelyUtf8Text(decoded) ? decoded.toString('utf8') : ''
            const endedAt = Date.now()
            const durationMs = Math.max(0, endedAt - startedAt)
            const ct = String(upRes.headers['content-type'] || '')
            const timings = { connectMs, ttfbMs, ttftMs, totalMs: durationMs }
            const aiMeta = extractAiMetadata({
              url: parsed.toString(),
              contentType: ct,
              reqBodyText: body ? String(body) : '',
              resBodyText: resText,
              timings,
            })
            this.store.updateFlow(flowId, {
              endedAt,
              durationMs,
              protocol: ct.includes('text/event-stream') ? 'sse' : scheme,
              statusCode: upRes.statusCode || 200,
              statusText: upRes.statusMessage || '',
              contentType: ct,
              resSize: raw.length,
              resHeaders: upRes.headers,
              resBodyBlob: decoded,
              resBodyText: resText,
              upstreamMode: opened.upstreamMode,
              timings,
              aiMeta,
            })
            this.onEvent('flow_updated', this.store.getFlow(flowId))
            resolve()
          })
          upRes.on('error', reject)
        })
        if (bodyBuf.length > 0) req.write(bodyBuf)
        req.end()
      })
    } catch (err) {
      const now = Date.now()
      this.store.updateFlow(flowId, {
        endedAt: now,
        durationMs: Math.max(0, now - startedAt),
        statusCode: 0,
        statusText: 'ERR',
        errorText: err?.message || String(err),
      })
      this.onEvent('flow_updated', this.store.getFlow(flowId))
    }
    return this.store.getFlow(flowId)
  }
}
