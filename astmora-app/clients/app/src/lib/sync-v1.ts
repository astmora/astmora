import { apiUrl, getConnectionProfile, isConnectedToRemoteHost } from '@/server-base'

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

export function subscribeSyncEvents(
  onDelta: (ev: SyncDeltaEvent) => void,
  onStatusChange?: (connected: boolean) => void,
): () => void {
  if (typeof EventSource === 'undefined') return () => {}
  const es = new EventSource(apiUrl('/api/sync/v1/events'))
  const handle = (raw: MessageEvent) => {
    try {
      const parsed = JSON.parse(String(raw.data || '{}')) as SyncDeltaEvent
      onDelta(parsed)
    } catch {
      // ignore malformed event frame
    }
  }
  es.addEventListener('state.changed', handle as EventListener)
  es.addEventListener('fs.changed', handle as EventListener)
  es.onopen = () => onStatusChange?.(true)
  es.onerror = () => onStatusChange?.(false)
  return () => {
    es.close()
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
