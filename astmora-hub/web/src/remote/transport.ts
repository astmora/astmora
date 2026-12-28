/**
 * Dual-mode browser remote-control transport:
 * 1. Primary: Direct Browser <-> Source PC WebRTC P2P DataChannel (signaled via Hub WS, zero video bandwidth on Hub).
 * 2. Fallback: Automatic seamless failover to Hub WebSocket -> iroh QUIC relay when the source PC is
 *    an older build without `webrtc_v1` or strict Symmetric NAT / corporate firewall blocks UDP P2P.
 */

export const WEBRTC_CHUNK_MAGIC = 0x05
export const WEBRTC_CHUNK_HEADER_BYTES = 9

export type WebRemoteTransportMode = 'connecting_p2p' | 'webrtc_p2p' | 'connecting_relay' | 'hub_fallback' | 'closed'

export type WebRemoteSessionInfo = {
  session_id: string
  session_token: string
  host_node_id: string
  host_name: string
  host_os: string
  host_arch: string
  invite_kind: 'one_time' | 'permanent'
  webrtc_supported: boolean
  ice_servers: string[]
  expires_at: string
}

export type StreamStartOptions = {
  codec: 'h264' | 'jpeg'
  fps: number
  bitrate_kbps: number
  max_edge: number
  quality: number
  audio: boolean
  hide_cursor: boolean
  lossless_refine: boolean
  display?: string
  display_id?: number
}

export type WebRemoteTransportCallbacks = {
  onModeChange: (mode: WebRemoteTransportMode, detail?: string) => void
  onTextMessage: (msg: Record<string, unknown>) => void
  onBinaryMessage: (buf: ArrayBuffer) => void
  onRevoked: (reason: string) => void
  onError: (message: string, fatal?: boolean) => void
}

type ChunkBucket = {
  total: number
  received: number
  parts: Array<Uint8Array | undefined>
  createdAt: number
}

type PendingRpc = {
  resolve: (result: unknown) => void
  reject: (err: Error) => void
  timer: number
}

function buildWsUrl(path: string): string {
  const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:'
  return `${proto}//${window.location.host}${path}`
}

function randomSignalId(): string {
  const bytes = new Uint8Array(8)
  if (typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
    crypto.getRandomValues(bytes)
  } else {
    for (let i = 0; i < bytes.length; i++) bytes[i] = Math.floor(Math.random() * 256)
  }
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('')
}

function parseIceServers(urls: string[]): RTCIceServer[] {
  const out: RTCIceServer[] = []
  for (const raw of urls) {
    const trimmed = raw.trim()
    if (!trimmed) continue
    // Support optional `turn:user:pass@host:port` shorthand as well as plain `stun:host:port`.
    const m = /^(turns?):\/\/?([^:@\s]+):([^@\s]+)@(.+)$/i.exec(trimmed)
    if (m) {
      out.push({
        urls: `${m[1].toLowerCase()}:${m[4]}`,
        username: decodeURIComponent(m[2]),
        credential: decodeURIComponent(m[3]),
      })
    } else {
      out.push({ urls: trimmed })
    }
  }
  if (out.length === 0) {
    out.push({ urls: 'stun:stun.miwifi.com:3478' }, { urls: 'stun:stun.l.google.com:19302' })
  }
  return out
}

export class WebRemoteTransport {
  private readonly session: WebRemoteSessionInfo
  private readonly startOptions: StreamStartOptions
  private readonly cb: WebRemoteTransportCallbacks

  private mode: WebRemoteTransportMode = 'closed'
  private disposed = false
  private p2pFallbackTriggered = false
  private signalId = randomSignalId()

  private signalWs: WebSocket | null = null
  private pc: RTCPeerConnection | null = null
  private dc: RTCDataChannel | null = null
  private fallbackWs: WebSocket | null = null
  private p2pTimer: number | null = null

  private chunkBuckets = new Map<number, ChunkBucket>()
  private pendingRpcs = new Map<string, PendingRpc>()
  private rpcSeq = 1

  constructor(
    session: WebRemoteSessionInfo,
    startOptions: StreamStartOptions,
    cb: WebRemoteTransportCallbacks,
  ) {
    this.session = session
    this.startOptions = startOptions
    this.cb = cb
  }

  getMode(): WebRemoteTransportMode {
    return this.mode
  }

  connect(): void {
    if (this.disposed) return
    const canTryWebRtc =
      this.session.webrtc_supported &&
      typeof window !== 'undefined' &&
      typeof window.RTCPeerConnection === 'function'

    if (canTryWebRtc) {
      this.startWebRtcP2P()
    } else {
      this.startHubFallback('目标主机暂不支持 WebRTC P2P，使用 Hub 中继连接')
    }
  }

  private setMode(next: WebRemoteTransportMode, detail?: string): void {
    this.mode = next
    if (!this.disposed) {
      this.cb.onModeChange(next, detail)
    }
  }

  private startWebRtcP2P(): void {
    this.setMode('connecting_p2p', '正在通过 Hub 发现源电脑并建立 WebRTC P2P 直连…')
    this.signalId = randomSignalId()

    const sigPath = `/api/v1/web-remote/sessions/${encodeURIComponent(this.session.session_id)}/signal?token=${encodeURIComponent(this.session.session_token)}`
    const ws = new WebSocket(buildWsUrl(sigPath))
    this.signalWs = ws

    // If ICE/DTLS/DataChannel does not open within 6 seconds (e.g. Symmetric NAT / UDP blocked),
    // seamlessly fall back to Hub WebSocket relay without forcing the user to re-enter the code.
    this.p2pTimer = window.setTimeout(() => {
      if (!this.disposed && this.mode === 'connecting_p2p') {
        this.triggerFallback('P2P NAT 打洞超时，已自动切换 Hub 中继兜底')
      }
    }, 6500)

    ws.onopen = () => {
      if (this.disposed || this.p2pFallbackTriggered) return
      void this.beginPeerOffer()
    }

    ws.onmessage = (ev) => {
      if (this.disposed || typeof ev.data !== 'string') return
      try {
        const msg = JSON.parse(ev.data) as Record<string, unknown>
        const type = String(msg.type || '')
        if (type === 'revoked') {
          this.close()
          this.cb.onRevoked(String(msg.reason || 'revoked'))
          return
        }
        if (msg.signal_id && String(msg.signal_id) !== this.signalId) return
        if (type === 'answer' && typeof msg.sdp === 'string' && this.pc) {
          void this.pc
            .setRemoteDescription({ type: 'answer', sdp: msg.sdp })
            .catch((err) => {
              this.triggerFallback(`WebRTC 应答协商失败（${String(err)}），切换 Hub 中继`)
            })
        } else if (type === 'candidate' && typeof msg.candidate === 'string' && this.pc) {
          const candStr = msg.candidate.trim()
          if (candStr) {
            void this.pc
              .addIceCandidate({ candidate: candStr, sdpMid: '0', sdpMLineIndex: 0 })
              .catch(() => {})
          }
        } else if (type === 'error') {
          if (this.mode === 'connecting_p2p') {
            this.triggerFallback(
              `${String(msg.message || 'P2P 信令失败')}，自动切换 Hub 中继`,
            )
          }
        }
      } catch {
        // Ignore malformed signal frames
      }
    }

    ws.onerror = () => {
      if (!this.disposed && this.mode === 'connecting_p2p') {
        this.triggerFallback('信令通道异常，切换 Hub 中继')
      }
    }

    ws.onclose = () => {
      if (!this.disposed && this.mode === 'connecting_p2p') {
        this.triggerFallback('信令连接关闭，切换 Hub 中继')
      }
    }
  }

  private async beginPeerOffer(): Promise<void> {
    try {
      const pc = new RTCPeerConnection({
        iceServers: parseIceServers(this.session.ice_servers),
      })
      this.pc = pc

      const dc = pc.createDataChannel('astmora-control', { ordered: true })
      dc.binaryType = 'arraybuffer'
      this.dc = dc

      dc.onopen = () => {
        if (this.disposed || this.p2pFallbackTriggered) return
        if (this.p2pTimer !== null) {
          window.clearTimeout(this.p2pTimer)
          this.p2pTimer = null
        }
        this.setMode('webrtc_p2p', '已与源电脑建立端到端 WebRTC P2P 直连')
        this.sendJson({
          type: 'start',
          ...this.startOptions,
        })
      }

      dc.onmessage = (ev) => {
        if (this.disposed) return
        if (typeof ev.data === 'string') {
          this.handleIncomingText(ev.data)
        } else if (ev.data instanceof ArrayBuffer) {
          this.handleIncomingBinary(ev.data)
        } else if (ev.data instanceof Blob) {
          void ev.data.arrayBuffer().then((buf) => {
            if (!this.disposed) this.handleIncomingBinary(buf)
          })
        }
      }

      dc.onclose = () => {
        if (this.disposed) return
        if (this.mode === 'webrtc_p2p') {
          this.cb.onError('WebRTC P2P 直连已断开', true)
          this.setMode('closed')
        }
      }

      pc.onicecandidate = (ev) => {
        if (this.disposed || this.p2pFallbackTriggered) return
        if (ev.candidate?.candidate && this.signalWs?.readyState === WebSocket.OPEN) {
          this.signalWs.send(
            JSON.stringify({
              type: 'candidate',
              signal_id: this.signalId,
              candidate: ev.candidate.candidate,
            }),
          )
        }
      }

      pc.oniceconnectionstatechange = () => {
        if (this.disposed || this.p2pFallbackTriggered) return
        if (pc.iceConnectionState === 'failed') {
          if (this.mode === 'connecting_p2p') {
            this.triggerFallback('NAT 打洞失败，已自动切换 Hub 中继兜底')
          } else if (this.mode === 'webrtc_p2p') {
            this.cb.onError('WebRTC P2P 网络中断，正在切换 Hub 中继重连…', false)
            this.triggerFallback('P2P 中断，切换 Hub 中继')
          }
        }
      }

      const offer = await pc.createOffer()
      await pc.setLocalDescription(offer)

      // Briefly wait up to 300ms for initial local/STUN candidates to land inside the SDP offer.
      if (pc.iceGatheringState !== 'complete') {
        await new Promise<void>((resolve) => {
          const done = () => {
            pc.removeEventListener('icegatheringstatechange', onState)
            resolve()
          }
          const onState = () => {
            if (pc.iceGatheringState === 'complete') done()
          }
          pc.addEventListener('icegatheringstatechange', onState)
          window.setTimeout(done, 300)
        })
      }

      const finalSdp = pc.localDescription?.sdp || offer.sdp
      if (!finalSdp || this.disposed || this.p2pFallbackTriggered) return
      if (this.signalWs?.readyState === WebSocket.OPEN) {
        this.signalWs.send(
          JSON.stringify({
            type: 'offer',
            signal_id: this.signalId,
            sdp: finalSdp,
          }),
        )
      }
    } catch (err) {
      if (!this.disposed && !this.p2pFallbackTriggered) {
        this.triggerFallback(`初始化 WebRTC 失败（${String(err)}），切换 Hub 中继`)
      }
    }
  }

  private triggerFallback(reason: string): void {
    if (this.disposed || this.p2pFallbackTriggered) return
    this.p2pFallbackTriggered = true
    if (this.p2pTimer !== null) {
      window.clearTimeout(this.p2pTimer)
      this.p2pTimer = null
    }
    if (this.signalWs?.readyState === WebSocket.OPEN) {
      try {
        this.signalWs.send(JSON.stringify({ type: 'close', signal_id: this.signalId }))
      } catch {
        // ignore
      }
    }
    try {
      this.dc?.close()
    } catch {
      // ignore
    }
    try {
      this.pc?.close()
    } catch {
      // ignore
    }
    this.dc = null
    this.pc = null
    try {
      this.signalWs?.close()
    } catch {
      // ignore
    }
    this.signalWs = null
    this.startHubFallback(reason)
  }

  private startHubFallback(reason: string): void {
    if (this.disposed) return
    this.setMode('connecting_relay', reason)
    // Optimize default stream envelope for WAN/relay hops (smooth 60fps @ <=4.5Mbps, no PNG refine floods).
    const relayBitrate = Math.min(this.startOptions.bitrate_kbps, 4500)
    const relayMaxEdge = Math.min(this.startOptions.max_edge, 1920)
    const params = new URLSearchParams()
    params.set('token', this.session.session_token)
    params.set('codec', this.startOptions.codec)
    params.set('fps', String(this.startOptions.fps))
    params.set('bitrate_kbps', String(relayBitrate))
    params.set('max_edge', String(relayMaxEdge))
    params.set('quality', String(Math.min(this.startOptions.quality, 76)))
    params.set('audio', this.startOptions.audio ? 'true' : 'false')
    params.set('hide_cursor', this.startOptions.hide_cursor ? 'true' : 'false')
    params.set('lossless_refine', 'false')
    if (this.startOptions.display && this.startOptions.display !== 'auto') {
      params.set('display', this.startOptions.display)
    }
    if (typeof this.startOptions.display_id === 'number' && this.startOptions.display_id > 0) {
      params.set('display_id', String(this.startOptions.display_id))
    }

    const wsPath = `/api/v1/web-remote/sessions/${encodeURIComponent(this.session.session_id)}/stream?${params.toString()}`
    const ws = new WebSocket(buildWsUrl(wsPath))
    ws.binaryType = 'arraybuffer'
    this.fallbackWs = ws

    ws.onopen = () => {
      if (!this.disposed) {
        this.setMode('hub_fallback', '已通过 Hub 中继通道连接源电脑')
      }
    }

    ws.onmessage = (ev) => {
      if (this.disposed) return
      if (typeof ev.data === 'string') {
        this.handleIncomingText(ev.data)
      } else if (ev.data instanceof ArrayBuffer) {
        this.handleIncomingBinary(ev.data)
      } else if (ev.data instanceof Blob) {
        void ev.data.arrayBuffer().then((buf) => {
          if (!this.disposed) this.handleIncomingBinary(buf)
        })
      }
    }

    ws.onerror = () => {
      if (!this.disposed) {
        this.cb.onError('Hub 中继画面流连接异常', true)
      }
    }

    ws.onclose = () => {
      if (!this.disposed && this.mode !== 'closed') {
        this.setMode('closed')
        this.cb.onError('远控连接已关闭', true)
      }
    }
  }

  private handleIncomingText(raw: string): void {
    try {
      const msg = JSON.parse(raw) as Record<string, unknown>
      if (msg.type === 'rpc_resp' && typeof msg.id === 'string') {
        const pending = this.pendingRpcs.get(msg.id)
        if (pending) {
          window.clearTimeout(pending.timer)
          this.pendingRpcs.delete(msg.id)
          if (msg.ok) {
            pending.resolve(msg.result)
          } else {
            pending.reject(new Error(String(msg.error || '远控指令执行失败')))
          }
        }
        return
      }
      if (msg.type === 'error' && msg.code === 'session_revoked') {
        this.close()
        this.cb.onRevoked('session_revoked')
        return
      }
      this.cb.onTextMessage(msg)
    } catch {
      // ignore malformed JSON
    }
  }

  private handleIncomingBinary(buf: ArrayBuffer): void {
    if (buf.byteLength > WEBRTC_CHUNK_HEADER_BYTES) {
      const head = new Uint8Array(buf, 0, 1)[0]
      if (head === WEBRTC_CHUNK_MAGIC) {
        const view = new DataView(buf)
        const msgId = view.getUint32(1, false)
        const idx = view.getUint16(5, false)
        const total = view.getUint16(7, false)
        if (total === 0 || idx >= total) return
        let bucket = this.chunkBuckets.get(msgId)
        if (!bucket) {
          if (this.chunkBuckets.size > 32) {
            const now = performance.now()
            for (const [k, v] of this.chunkBuckets.entries()) {
              if (now - v.createdAt > 5000) this.chunkBuckets.delete(k)
            }
          }
          bucket = {
            total,
            received: 0,
            parts: new Array<Uint8Array | undefined>(total),
            createdAt: performance.now(),
          }
          this.chunkBuckets.set(msgId, bucket)
        }
        if (!bucket.parts[idx]) {
          bucket.parts[idx] = new Uint8Array(buf.slice(WEBRTC_CHUNK_HEADER_BYTES))
          bucket.received += 1
        }
        if (bucket.received === bucket.total) {
          this.chunkBuckets.delete(msgId)
          let totalBytes = 0
          for (const p of bucket.parts) totalBytes += p ? p.byteLength : 0
          const merged = new Uint8Array(totalBytes)
          let offset = 0
          for (const p of bucket.parts) {
            if (!p) return
            merged.set(p, offset)
            offset += p.byteLength
          }
          this.cb.onBinaryMessage(merged.buffer)
        }
        return
      }
    }
    this.cb.onBinaryMessage(buf)
  }

  sendJson(payload: Record<string, unknown>): boolean {
    if (this.disposed) return false
    const raw = JSON.stringify(payload)
    if (this.mode === 'webrtc_p2p' && this.dc?.readyState === 'open') {
      try {
        this.dc.send(raw)
        return true
      } catch {
        return false
      }
    }
    if (this.mode === 'hub_fallback' && this.fallbackWs?.readyState === WebSocket.OPEN) {
      try {
        this.fallbackWs.send(raw)
        return true
      } catch {
        return false
      }
    }
    return false
  }

  async invokeRpc(action: string, params: Record<string, unknown> = {}): Promise<unknown> {
    if (this.disposed) throw new Error('远控会话已关闭')
    if (this.mode === 'webrtc_p2p' && this.dc?.readyState === 'open') {
      const id = `rpc_${this.rpcSeq++}`
      return await new Promise((resolve, reject) => {
        const timer = window.setTimeout(() => {
          this.pendingRpcs.delete(id)
          reject(new Error('P2P 远控指令超时'))
        }, 12_000)
        this.pendingRpcs.set(id, { resolve, reject, timer })
        if (!this.sendJson({ type: 'rpc', id, action, params })) {
          window.clearTimeout(timer)
          this.pendingRpcs.delete(id)
          reject(new Error('P2P 数据通道未就绪'))
        }
      })
    }

    const res = await fetch(
      `/api/v1/web-remote/sessions/${encodeURIComponent(this.session.session_id)}/invoke`,
      {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          'X-Web-Remote-Token': this.session.session_token,
        },
        body: JSON.stringify({ action, params }),
      },
    )
    const data = (await res.json().catch(() => ({}))) as {
      ok?: boolean
      result?: unknown
      message?: string
    }
    if (!res.ok || !data.ok) {
      throw new Error(data.message || `远控指令失败（HTTP ${res.status}）`)
    }
    return data.result
  }

  close(): void {
    if (this.disposed) return
    this.disposed = true
    if (this.p2pTimer !== null) {
      window.clearTimeout(this.p2pTimer)
      this.p2pTimer = null
    }
    for (const [, p] of this.pendingRpcs.entries()) {
      window.clearTimeout(p.timer)
      p.reject(new Error('远控连接已断开'))
    }
    this.pendingRpcs.clear()
    this.chunkBuckets.clear()
    if (this.signalWs?.readyState === WebSocket.OPEN) {
      try {
        this.signalWs.send(JSON.stringify({ type: 'close', signal_id: this.signalId }))
      } catch {
        // ignore
      }
    }
    try {
      this.dc?.close()
    } catch {
      // ignore
    }
    try {
      this.pc?.close()
    } catch {
      // ignore
    }
    try {
      this.signalWs?.close()
    } catch {
      // ignore
    }
    try {
      this.fallbackWs?.close()
    } catch {
      // ignore
    }
    this.dc = null
    this.pc = null
    this.signalWs = null
    this.fallbackWs = null
    this.mode = 'closed'
  }
}
