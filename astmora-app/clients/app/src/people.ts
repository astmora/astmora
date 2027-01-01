import type { Agent } from './api'

const HUB = 'intelligence-hub'
export const BUILTIN_APP_BUILDER_ID = 'app-builder'

export function isBuiltinSystemAgentId(id: string): boolean {
  const clean = id.trim().toLowerCase()
  return clean === HUB || clean === BUILTIN_APP_BUILDER_ID
}

export function baseDisplayName(agent: Agent) {
  const nick = agent.nickname?.trim()
  if (nick) return nick
  const name = agent.name.trim()
  if (name && name !== agent.id) return name
  return agent.roleName.trim() || name || agent.id
}

export function resolvedDeviceName(agent: Agent, deviceNameOverride?: string) {
  if (agent.id === HUB) return ''
  return (
    deviceNameOverride?.trim() ||
    agent.deviceName?.trim() ||
    agent.deviceId?.trim() ||
    ''
  )
}

export function cleanAgentName(agent: Agent, deviceNameOverride?: string) {
  const base = baseDisplayName(agent)
  const dev = resolvedDeviceName(agent, deviceNameOverride)
  if (!dev) return base
  const suffix = ` - ${dev}`
  return base.endsWith(suffix) ? base.slice(0, -suffix.length).trim() || base : base
}

export function hubDisplayName(agents?: readonly Agent[] | null): string {
  const hub = agents?.find((agent) => agent.id === HUB)
  return hub ? cleanAgentName(hub) : '智能中枢'
}

export function formatAgentDisplayName(
  base: string,
  deviceName?: string,
  isHub?: boolean,
) {
  const cleanBase = base.trim()
  if (isHub) return cleanBase
  const cleanDevice = (deviceName ?? '').trim()
  if (!cleanDevice) return cleanBase
  const suffix = ` - ${cleanDevice}`
  return cleanBase.endsWith(suffix) ? cleanBase : `${cleanBase}${suffix}`
}

export function displayName(agent: Agent, deviceNameOverride?: string) {
  return formatAgentDisplayName(
    baseDisplayName(agent),
    deviceNameOverride?.trim() || agent.deviceName,
    agent.id === HUB,
  )
}

export function subtitle(agent: Agent) {
  const baseTitle = baseDisplayName(agent)
  const role = agent.roleName.trim()
  if (role && role !== baseTitle) return role
  const origName = agent.name.trim()
  if (agent.nickname?.trim() && origName && origName !== baseTitle && origName !== agent.id) {
    return origName
  }
  if (agent.status === 'running') return '正在忙'
  if (agent.status === 'failed') return '出错了'
  return ''
}

export function sortAgents(agents: Agent[]) {
  return [...agents].sort((left, right) => {
    if (left.id === HUB) return -1
    if (right.id === HUB) return 1
    const leftBuiltin = isBuiltinSystemAgentId(left.id)
    const rightBuiltin = isBuiltinSystemAgentId(right.id)
    if (leftBuiltin !== rightBuiltin) return leftBuiltin ? -1 : 1
    const delta = right.updatedAt.localeCompare(left.updatedAt)
    if (delta !== 0) return delta
    return displayName(left).localeCompare(displayName(right), 'zh')
  })
}
