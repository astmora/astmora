import { apiUrl, SPACE_SWITCHED_EVENT } from './server-base'

export type WorkClientAcpAgent = {
  id: string
  name: string
  available: boolean
}

export type WorkClient = {
  id: string
  kind: string
  role: string
  name: string
  workspace: string
  address: string
  os: string
  online: boolean
  connections: number
  hands: boolean
  fsHands?: boolean
  shellHands?: boolean
  source?: string
  acpAgents: WorkClientAcpAgent[]
  lastSeen: string
  createdAt: string
  work: boolean
  isLocal?: boolean
}

type Row = Record<string, unknown>

function asClient(value: unknown): WorkClient | null {
  if (!value || typeof value !== 'object') return null
  const row = value as Row
  const id = typeof row.id === 'string' ? row.id : ''
  if (!id) return null
  const acpAgents: WorkClientAcpAgent[] = Array.isArray(row.acp_agents)
    ? row.acp_agents.flatMap((item) => {
        if (!item || typeof item !== 'object') return []
        const a = item as Row
        const aid = typeof a.id === 'string' ? a.id : ''
        if (!aid) return []
        return [
          {
            id: aid,
            name: typeof a.name === 'string' && a.name ? a.name : aid,
            available: a.available === true,
          },
        ]
      })
    : []
  return {
    id,
    kind: typeof row.kind === 'string' ? row.kind : '',
    role: typeof row.role === 'string' ? row.role : '',
    name: typeof row.name === 'string' ? row.name : '',
    workspace: typeof row.workspace === 'string' ? row.workspace : '',
    address: typeof row.address === 'string' ? row.address : '',
    os: row.os === 'windows' || row.os === 'linux' || row.os === 'macos' ? row.os : '',
    online: row.online === true,
    connections: typeof row.connections === 'number' ? row.connections : 0,
    hands: row.hands === true,
    fsHands: row.fs_hands === true,
    shellHands: row.shell_hands === true,
    source: typeof row.source === 'string' ? row.source : undefined,
    acpAgents,
    lastSeen: typeof row.last_seen === 'string' ? row.last_seen : '',
    createdAt: typeof row.created_at === 'string' ? row.created_at : '',
    work: row.work === true,
    isLocal: row.is_local === true,
  }
}

async function readError(response: Response, fallback: string) {
  if (response.status === 404 && fallback === '客户端没有读到') return '服务还没有客户端名单'
  const text = (await response.text()).trim()
  if (!text) return fallback
  try {
    const body = JSON.parse(text) as { error?: unknown }
    if (body.error === 'client_online') return '这个客户端还在线'
    if (body.error === 'client_not_found') return '没有这个客户端'
  } catch {
    return text
  }
  return fallback
}

let clientsEndpointUnavailable = false

export function resetClientsEndpointState() {
  clientsEndpointUnavailable = false
}

if (typeof window !== 'undefined') {
  window.addEventListener(SPACE_SWITCHED_EVENT, resetClientsEndpointState)
}

export async function listClients(): Promise<WorkClient[]> {
  if (clientsEndpointUnavailable) return []
  const response = await fetch(apiUrl('/api/clients'), { headers: { accept: 'application/json' } })
  if (response.status === 404) {
    clientsEndpointUnavailable = true
    return []
  }
  if (!response.ok) throw new Error(await readError(response, '客户端没有读到'))
  const body = (await response.json()) as { clients?: unknown }
  if (!Array.isArray(body.clients)) return []
  return body.clients.map(asClient).filter((item): item is WorkClient => item !== null)
}

export async function forgetClient(id: string) {
  const response = await fetch(apiUrl(`/api/clients/${encodeURIComponent(id)}`), { method: 'DELETE' })
  if (!response.ok) throw new Error(await readError(response, '没有忘掉'))
}

export async function useWorkClient(id: string) {
  const response = await fetch(apiUrl(`/api/clients/${encodeURIComponent(id)}/work`), { method: 'PUT' })
  if (!response.ok) throw new Error(await readError(response, '没有换成这台客户端'))
}

export async function clearWorkClient() {
  const response = await fetch(apiUrl('/api/work-client'), { method: 'DELETE' })
  if (!response.ok) throw new Error(await readError(response, '没有取消工作客户端'))
}

export function clientRoleLabel(role: string): string {
  if (role === 'hands') return '命令行'
  if (role === 'moralink') return 'MoraLink'
  return ''
}

export function isMoraLinkClient(item: WorkClient): boolean {
  return item.source === 'moralink' || item.role === 'moralink' || item.id.startsWith('ml:')
}

/**
 * Native devices joined to the active host via 主机模式 / 接入模式 (excluding MoraLink plugin assets
 * and ACP-only CLI records without mounted filesystem hands).
 */
export function isJoinedFileClient(item: WorkClient): boolean {
  if (isMoraLinkClient(item)) return false
  return item.hands || item.kind === 'desktop'
}

export function isRemotePeerClient(item: WorkClient, localDeviceId?: string): boolean {
  if (item.isLocal || isMoraLinkClient(item)) return false
  if (localDeviceId && item.id === localDeviceId) return false
  return (
    item.role === 'hands' ||
    item.role === 'acp' ||
    item.hands ||
    item.acpAgents.some((agent) => agent.available)
  )
}

export function peerClientHasAcp(item: WorkClient): boolean {
  return item.acpAgents.some((agent) => agent.available)
}
