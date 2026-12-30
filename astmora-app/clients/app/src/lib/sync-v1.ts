import {
  apiUrl,
  appendActiveDeviceToken,
  getConnectionProfile,
  isConnectedToRemoteHost,
} from '../server-base.ts'

export type StateSyncRecord = {
  namespace: string
  key: string
  seq: number
  rev: number
  updated_at_ms: number
  origin_node_id: string
  deleted: boolean
  value: unknown
}

export type StateExchangeRequest = {
  namespaces: string[]
  since_cursor: number
  push_ops?: Array<Omit<StateSyncRecord, 'seq'> & { seq?: number }>
}

export type StateExchangeResponse = {
  ok: boolean
  server_cursor: number
  applied: number
  skipped: number
  deleted: number
  pull_ops: StateSyncRecord[]
}

export type SyncDeltaEvent = {
  kind: string
  namespace?: string
  scope?: string
  cursor: number
  origin_node_id?: string
}

const SYNC_CURSOR_PREFIX = 'astmora.sync.v1.cursor.'

function syncOriginNodeId(): string {
  const profile = getConnectionProfile()
  return profile?.meshNodeId?.trim() || 'web-client'
}

export function readSyncCursor(hostKey: string): number {
  try {
    const raw = localStorage.getItem(`${SYNC_CURSOR_PREFIX}${hostKey}`)
    const parsed = raw ? Number(raw) : 0
    return Number.isFinite(parsed) && parsed > 0 ? parsed : 0
  } catch {
    return 0
  }
}

export function writeSyncCursor(hostKey: string, cursor: number): void {
  try {
    localStorage.setItem(`${SYNC_CURSOR_PREFIX}${hostKey}`, String(Math.max(0, Math.floor(cursor))))
  } catch {
    // ignore storage quota errors
  }
}

export async function exchangeSyncState(
  req: StateExchangeRequest,
): Promise<StateExchangeResponse> {
  const res = await fetch(apiUrl('/api/sync/v1/state/exchange'), {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify(req),
  })
  if (!res.ok) {
    throw new Error(`State Sync v1 exchange 失败 (HTTP ${res.status})`)
  }
  return (await res.json()) as StateExchangeResponse
}

export async function listSyncNamespace(
  namespace: string,
): Promise<{ server_cursor: number; records: StateSyncRecord[] }> {
  const res = await fetch(apiUrl(`/api/sync/v1/state/${encodeURIComponent(namespace)}`), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!res.ok) {
    throw new Error(`读取同步命名空间 ${namespace} 失败 (HTTP ${res.status})`)
  }
  const body = (await res.json()) as {
    server_cursor?: number
    records?: StateSyncRecord[]
  }
  return {
    server_cursor: typeof body.server_cursor === 'number' ? body.server_cursor : 0,
    records: Array.isArray(body.records) ? body.records : [],
  }
}

export async function upsertSyncKey(
  namespace: string,
  key: string,
  value: unknown,
  rev: number,
  deleted = false,
): Promise<StateExchangeResponse> {
  return exchangeSyncState({
    namespaces: [namespace],
    since_cursor: 0,
    push_ops: [
      {
        namespace,
        key,
        rev: Math.max(1, rev),
        updated_at_ms: Date.now(),
        origin_node_id: syncOriginNodeId(),
        deleted,
        value: deleted ? null : value,
      },
    ],
  })
}

export type SyncChannelStatus = 'connected' | 'reconnecting' | 'unsupported'

export type SubscribeSyncEventsOptions = {
  /** Grace window before surfacing a transient SSE disconnect as `reconnecting`. Default: 1500ms. */
  disconnectGraceMs?: number
  /** Initial reconnect delay when `EventSource` enters `CLOSED` on transient failure. Default: 2000ms. */
  reconnectBaseMs?: number
  /** Maximum reconnect backoff delay. Default: 15000ms. */
  reconnectMaxMs?: number
  /** Optional rich status callback distinguishing `unsupported` (401/403/404) from `reconnecting`. */
  onChannelStatus?: (status: SyncChannelStatus) => void
}

const TERMINAL_SYNC_UNSUPPORTED_STATUSES = new Set([401, 403, 404, 405, 501])
const MAX_SILENT_SSE_RETRIES_WHEN_HOST_REACHABLE = 3

export function subscribeSyncEvents(
  onDelta: (ev: SyncDeltaEvent) => void,
  onStatusChange?: (connected: boolean) => void,
  options?: SubscribeSyncEventsOptions,
): () => void {
  if (typeof EventSource === 'undefined') return () => {}

  const disconnectGraceMs = Math.max(0, options?.disconnectGraceMs ?? 1500)
  const reconnectBaseMs = Math.max(100, options?.reconnectBaseMs ?? 2000)
  const reconnectMaxMs = Math.max(reconnectBaseMs, options?.reconnectMaxMs ?? 15000)

  let disposed = false
  let es: EventSource | null = null
  let graceTimer: ReturnType<typeof setTimeout> | null = null
  let retryTimer: ReturnType<typeof setTimeout> | null = null
  let probeController: AbortController | null = null
  let probeInFlight = false
  let connectEpoch = 0
  let retryAttempt = 0
  let consecutiveHealthySseCloses = 0
  let lastEmitted: SyncChannelStatus | null = null

  const emitStatus = (status: SyncChannelStatus) => {
    if (disposed || lastEmitted === status) return
    lastEmitted = status
    options?.onChannelStatus?.(status)
    onStatusChange?.(status !== 'reconnecting')
  }

  const clearTimers = () => {
    if (graceTimer != null) {
      globalThis.clearTimeout(graceTimer)
      graceTimer = null
    }
    if (retryTimer != null) {
      globalThis.clearTimeout(retryTimer)
      retryTimer = null
    }
  }

  const abortProbe = () => {
    if (probeController) {
      probeController.abort()
      probeController = null
    }
    probeInFlight = false
  }

  const closeCurrent = () => {
    if (es) {
      es.onopen = null
      es.onerror = null
      es.close()
      es = null
    }
  }

  const scheduleReconnect = (delayMs?: number) => {
    if (disposed || retryTimer != null) return
    const backoff =
      delayMs ?? Math.min(reconnectMaxMs, reconnectBaseMs * 2 ** Math.min(retryAttempt, 4))
    retryAttempt += 1
    retryTimer = globalThis.setTimeout(() => {
      retryTimer = null
      if (!disposed) connect()
    }, backoff)
  }

  const probeSyncAvailability = async (): Promise<'ok' | 'unsupported' | 'unreachable'> => {
    if (typeof fetch !== 'function') return 'unreachable'
    abortProbe()
    const controller = typeof AbortController === 'function' ? new AbortController() : null
    probeController = controller
    probeInFlight = true
    const timeoutId =
      controller && typeof globalThis.setTimeout === 'function'
        ? globalThis.setTimeout(() => controller.abort(), 4000)
        : null
    try {
      const res = await fetch(appendActiveDeviceToken(apiUrl('/api/sync/v1/state/ui_state')), {
        method: 'GET',
        headers: { accept: 'application/json' },
        cache: 'no-store',
        signal: controller?.signal,
      })
      if (res.ok) return 'ok'
      if (TERMINAL_SYNC_UNSUPPORTED_STATUSES.has(res.status)) return 'unsupported'
      return 'unreachable'
    } catch {
      return 'unreachable'
    } finally {
      if (timeoutId != null) globalThis.clearTimeout(timeoutId)
      if (probeController === controller) probeController = null
      probeInFlight = false
    }
  }

  const markConnected = () => {
    if (disposed) return
    connectEpoch += 1
    clearTimers()
    abortProbe()
    retryAttempt = 0
    consecutiveHealthySseCloses = 0
    emitStatus('connected')
  }

  const handleError = (source: EventSource) => {
    if (disposed || source !== es) return
    const closedByBrowser = source.readyState === EventSource.CLOSED
    if (closedByBrowser) {
      closeCurrent()
    }
    if (probeInFlight) return

    const epoch = connectEpoch
    void probeSyncAvailability().then((result) => {
      if (disposed || epoch !== connectEpoch) return
      if (!closedByBrowser && es === source && source.readyState === EventSource.OPEN) {
        return
      }
      if (result === 'unsupported') {
        clearTimers()
        closeCurrent()
        emitStatus('unsupported')
        return
      }
      if (result === 'ok') {
        emitStatus('connected')
        if (closedByBrowser) {
          consecutiveHealthySseCloses += 1
          if (consecutiveHealthySseCloses <= MAX_SILENT_SSE_RETRIES_WHEN_HOST_REACHABLE) {
            scheduleReconnect()
          }
        }
        return
      }
      if (graceTimer == null && lastEmitted !== 'reconnecting') {
        graceTimer = globalThis.setTimeout(() => {
          graceTimer = null
          if (!disposed && epoch === connectEpoch && (!es || es.readyState !== EventSource.OPEN)) {
            emitStatus('reconnecting')
          }
        }, disconnectGraceMs)
      }
      if (closedByBrowser || !es) {
        scheduleReconnect()
      }
    })
  }

  const connect = () => {
    if (disposed) return
    connectEpoch += 1
    closeCurrent()
    const url = appendActiveDeviceToken(apiUrl('/api/sync/v1/events'))
    const source = new EventSource(url)
    es = source

    const handleDelta = (raw: MessageEvent) => {
      if (disposed || source !== es) return
      markConnected()
      try {
        const parsed = JSON.parse(String(raw.data || '{}')) as SyncDeltaEvent
        onDelta(parsed)
      } catch {
        // ignore malformed event frame
      }
    }

    source.addEventListener('ready', () => {
      if (disposed || source !== es) return
      markConnected()
    })
    source.addEventListener('state.changed', handleDelta as EventListener)
    source.addEventListener('fs.changed', handleDelta as EventListener)
    source.onopen = () => {
      if (disposed || source !== es) return
      markConnected()
    }
    source.onerror = () => {
      handleError(source)
    }
  }

  const onWake = () => {
    if (disposed || lastEmitted === 'unsupported') return
    if (!es || es.readyState === EventSource.CLOSED) {
      if (retryTimer != null) {
        globalThis.clearTimeout(retryTimer)
        retryTimer = null
      }
      retryAttempt = 0
      connect()
    }
  }

  const onVisibility = () => {
    if (typeof document !== 'undefined' && document.visibilityState === 'visible') {
      onWake()
    }
  }

  if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
    window.addEventListener('online', onWake)
  }
  if (typeof document !== 'undefined' && typeof document.addEventListener === 'function') {
    document.addEventListener('visibilitychange', onVisibility)
  }

  connect()

  return () => {
    disposed = true
    connectEpoch += 1
    clearTimers()
    abortProbe()
    closeCurrent()
    if (typeof window !== 'undefined' && typeof window.removeEventListener === 'function') {
      window.removeEventListener('online', onWake)
    }
    if (typeof document !== 'undefined' && typeof document.removeEventListener === 'function') {
      document.removeEventListener('visibilitychange', onVisibility)
    }
  }
}

export type ResumedSessionStreamFrame = {
  seq: number
  replay?: boolean
  replay_end?: boolean
  active?: boolean
  event?: Record<string, unknown>
}

/**
 * Resumes an in-flight (or recently finished within 60s) agent turn over SSE starting strictly
 * after `afterSeq`, enabling seamless continuation after laptop sleep or attach-mode reconnects.
 */
export async function resumeSessionStream(
  agentId: string,
  sessionId: string,
  afterSeq: number,
  onFrame: (frame: ResumedSessionStreamFrame) => void,
  signal?: AbortSignal,
): Promise<void> {
  const qs = new URLSearchParams({ after_seq: String(Math.max(0, afterSeq)) })
  const res = await fetch(
    apiUrl(
      `/api/agent/${encodeURIComponent(agentId)}/sessions/${encodeURIComponent(sessionId)}/stream?${qs.toString()}`,
    ),
    {
      headers: { accept: 'text/event-stream' },
      signal,
    },
  )
  if (!res.ok || !res.body) return
  const reader = res.body.getReader()
  const decoder = new TextDecoder()
  let buf = ''
  while (true) {
    const { done, value } = await reader.read()
    if (done) break
    buf += decoder.decode(value, { stream: true })
    let nl = buf.indexOf('\n')
    while (nl !== -1) {
      const line = buf.slice(0, nl).trim()
      buf = buf.slice(nl + 1)
      if (line.startsWith('data:')) {
        const raw = line.slice(5).trim()
        if (raw) {
          try {
            onFrame(JSON.parse(raw) as ResumedSessionStreamFrame)
          } catch {
            // ignore keepalive frames
          }
        }
      }
      nl = buf.indexOf('\n')
    }
  }
}

export function isAttachSyncActive(): boolean {
  return isConnectedToRemoteHost()
}
