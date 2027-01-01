import {
  parseRemoteAgentHistoryResponse,
  parseRemoteAgentSessionsResponse,
  parseSseLinesFromBuffer,
  type RemoteAgentHistoryMessage,
  type RemoteAgentSessionItem,
} from '../lib/mesh-remote-agent'
import { apiUrl, resolveLocalOriginDevice } from '../server-base'
import { jsonHeaders, readError } from './shared'

// ---------------------------------------------------------------------------
// Same-Account Mesh Agent Discovery & Zero-Space-Switch Direct Chat (M1)
// ---------------------------------------------------------------------------

export const MESH_AGENT_PREFIX = 'mesh:'

export function makeMeshAgentParam(nodeId: string, agentId: string): string {
  return `${MESH_AGENT_PREFIX}${nodeId.trim()}:${agentId.trim()}`
}

export function parseMeshAgentParam(
  agentParam?: string | null,
): { nodeId: string; agentId: string } | null {
  if (!agentParam || !agentParam.startsWith(MESH_AGENT_PREFIX)) return null
  const rest = agentParam.slice(MESH_AGENT_PREFIX.length)
  const idx = rest.indexOf(':')
  if (idx <= 0 || idx >= rest.length - 1) return null
  const nodeId = rest.slice(0, idx).trim()
  const agentId = rest.slice(idx + 1).trim()
  if (!nodeId || !agentId) return null
  return { nodeId, agentId }
}

export type MeshRemoteAgentCard = {
  id: string
  name: string
  nickname?: string | null
  description: string
  category: string
  is_hub?: boolean
  avatar_url?: string | null
  workspace?: string | null
  bound_device_id?: string | null
  engine?: string
  busy?: boolean
  status?: string
  updated_at?: string
}

export type MeshPeerAgentsGroup = {
  node_id: string
  device_name: string
  os: string
  arch: string
  node_online: boolean
  stale?: boolean
  error?: string | null
  fetched_at: string
  agents: MeshRemoteAgentCard[]
}

export type MeshAgentsDiscoveryResponse = {
  ok: boolean
  self_node_id: string
  self_device_name: string
  local_sharing: Record<string, boolean>
  peers: MeshPeerAgentsGroup[]
}

export async function listMeshAgents(refresh = false): Promise<MeshAgentsDiscoveryResponse> {
  const qs = refresh ? '?refresh=true' : ''
  const response = await fetch(apiUrl(`/api/mesh/agents${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '拉取同账号组内智能体失败'))
  return (await response.json()) as MeshAgentsDiscoveryResponse
}

export async function updateSelfAgentMeshShare(
  agentId: string,
  meshShared: boolean,
): Promise<{ ok: boolean; agent_id: string; mesh_shared: boolean }> {
  const response = await fetch(
    apiUrl(`/api/mesh/agents/self/${encodeURIComponent(agentId)}`),
    {
      method: 'PATCH',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({ mesh_shared: meshShared }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '更新智能体组内共享设置失败'))
  return (await response.json()) as { ok: boolean; agent_id: string; mesh_shared: boolean }
}

export async function listRemoteAgentSessions(
  nodeId: string,
  agentId: string,
): Promise<RemoteAgentSessionItem[]> {
  const response = await fetch(
    apiUrl(
      `/api/mesh/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}/sessions`,
    ),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '读取远端智能体会话列表失败'))
  const body = (await response.json()) as unknown
  return parseRemoteAgentSessionsResponse(body)
}

export async function createRemoteAgentSession(
  nodeId: string,
  agentId: string,
  title?: string,
): Promise<RemoteAgentSessionItem> {
  const response = await fetch(
    apiUrl(
      `/api/mesh/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}/sessions`,
    ),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify(title ? { title } : {}),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '新建远端会话窗口失败'))
  const body = (await response.json()) as Record<string, unknown>
  const sess = (body.session && typeof body.session === 'object' ? body.session : body) as Record<
    string,
    unknown
  >
  return {
    id: String(sess.id ?? sess.session_id ?? 'main'),
    title: typeof sess.title === 'string' ? sess.title : title,
    status: typeof sess.status === 'string' ? sess.status : 'idle',
  }
}

export async function loadRemoteAgentHistory(
  nodeId: string,
  agentId: string,
  sessionId = 'main',
  limit = 80,
  beforeSeq?: number,
): Promise<RemoteAgentHistoryMessage[]> {
  const params = new URLSearchParams({ session_id: sessionId, limit: String(limit) })
  if (typeof beforeSeq === 'number' && Number.isInteger(beforeSeq) && beforeSeq > 0) {
    params.set('before_seq', String(beforeSeq))
  }
  const response = await fetch(
    apiUrl(
      `/api/mesh/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}/history?${params.toString()}`,
    ),
    { headers: jsonHeaders, cache: 'no-store' },
  )
  if (!response.ok) throw new Error(await readError(response, '读取远端对话记录失败'))
  const body = (await response.json()) as unknown
  return parseRemoteAgentHistoryResponse(body)
}

export async function streamRemoteAgentChat(
  nodeId: string,
  agentId: string,
  opts: {
    message: string
    sessionId?: string
    steer?: boolean
    interrupt?: boolean
    signal?: AbortSignal
    onEvent: (ev: Record<string, unknown>) => void
  },
): Promise<void> {
  const originDevice = await resolveLocalOriginDevice().catch(() => null)
  const response = await fetch(
    apiUrl(`/api/mesh/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}/chat`),
    {
      method: 'POST',
      headers: {
        ...jsonHeaders,
        'content-type': 'application/json',
        accept: 'text/event-stream',
        ...(originDevice?.deviceId ? { 'x-astmora-origin-device-id': originDevice.deviceId } : {}),
        ...(originDevice?.platform ? { 'x-astmora-origin-platform': originDevice.platform } : {}),
      },
      body: JSON.stringify({
        message: opts.message,
        session_id: opts.sessionId || 'main',
        steer: Boolean(opts.steer),
        interrupt: Boolean(opts.interrupt),
        ...(originDevice?.deviceId ? { origin_device_id: originDevice.deviceId } : {}),
        ...(originDevice?.deviceName ? { origin_device_name: originDevice.deviceName } : {}),
        ...(originDevice?.platform ? { origin_platform: originDevice.platform } : {}),
      }),
      signal: opts.signal,
    },
  )
  if (!response.ok) throw new Error(await readError(response, '发送远端消息失败'))
  const reader = response.body?.getReader()
  if (!reader) return
  const decoder = new TextDecoder()
  let buffer = ''
  while (true) {
    const { done, value } = await reader.read()
    if (done) {
      const tail = buffer + decoder.decode()
      const { events } = parseSseLinesFromBuffer(tail, true)
      for (const ev of events) opts.onEvent(ev)
      break
    }
    buffer += decoder.decode(value, { stream: true })
    const { events, remaining } = parseSseLinesFromBuffer(buffer, false)
    buffer = remaining
    for (const ev of events) opts.onEvent(ev)
  }
}

export async function steerRemoteAgent(
  nodeId: string,
  agentId: string,
  message: string,
  sessionId = 'main',
): Promise<{ ok: boolean; queued?: boolean; queue_len?: number }> {
  const originDevice = await resolveLocalOriginDevice().catch(() => null)
  const response = await fetch(
    apiUrl(`/api/mesh/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}/steer`),
    {
      method: 'POST',
      headers: {
        ...jsonHeaders,
        'content-type': 'application/json',
        ...(originDevice?.deviceId ? { 'x-astmora-origin-device-id': originDevice.deviceId } : {}),
        ...(originDevice?.platform ? { 'x-astmora-origin-platform': originDevice.platform } : {}),
      },
      body: JSON.stringify({
        message,
        session_id: sessionId || 'main',
        ...(originDevice?.deviceId ? { origin_device_id: originDevice.deviceId } : {}),
        ...(originDevice?.deviceName ? { origin_device_name: originDevice.deviceName } : {}),
        ...(originDevice?.platform ? { origin_platform: originDevice.platform } : {}),
      }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '远端插话失败'))
  return (await response.json()) as { ok: boolean; queued?: boolean; queue_len?: number }
}

export async function attachRemoteAgentSessionStream(
  nodeId: string,
  agentId: string,
  sessionId = 'main',
  opts: {
    afterSeq?: number
    signal?: AbortSignal
    onEvent: (ev: Record<string, unknown>) => void
  },
): Promise<{ supported: boolean }> {
  const qs = opts.afterSeq && opts.afterSeq > 0 ? `?after_seq=${opts.afterSeq}` : ''
  const response = await fetch(
    apiUrl(
      `/api/mesh/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}/sessions/${encodeURIComponent(sessionId || 'main')}/stream${qs}`,
    ),
    {
      method: 'GET',
      headers: {
        accept: 'text/event-stream',
      },
      cache: 'no-store',
      signal: opts.signal,
    },
  )
  if (response.status === 404 || response.status === 405 || response.status === 501) {
    return { supported: false }
  }
  if (!response.ok) throw new Error(await readError(response, '订阅远端实时流失败'))
  const reader = response.body?.getReader()
  if (!reader) return { supported: true }
  const decoder = new TextDecoder()
  let buffer = ''
  while (true) {
    const { done, value } = await reader.read()
    if (done) {
      const tail = buffer + decoder.decode()
      const { events } = parseSseLinesFromBuffer(tail, true)
      for (const ev of events) opts.onEvent(ev)
      break
    }
    buffer += decoder.decode(value, { stream: true })
    const { events, remaining } = parseSseLinesFromBuffer(buffer, false)
    buffer = remaining
    for (const ev of events) opts.onEvent(ev)
  }
  return { supported: true }
}

export async function stopRemoteAgent(
  nodeId: string,
  agentId: string,
  sessionId = 'main',
): Promise<void> {
  const response = await fetch(
    apiUrl(`/api/mesh/agents/${encodeURIComponent(nodeId)}/${encodeURIComponent(agentId)}/stop`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({ session_id: sessionId }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '停止远端智能体失败'))
}
