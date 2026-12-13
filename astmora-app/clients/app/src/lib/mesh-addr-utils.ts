export type MemberAddrSummary = {
  lanIps: string[]
  wanIps: string[]
  relayHost: string | null
}

function stripSocketPort(raw: string): string | null {
  const trimmed = raw.trim()
  if (!trimmed) return null
  if (trimmed.startsWith('[')) {
    const end = trimmed.indexOf(']')
    if (end <= 1) return null
    return trimmed.slice(1, end).trim()
  }
  const firstColon = trimmed.indexOf(':')
  const lastColon = trimmed.lastIndexOf(':')
  if (firstColon !== -1 && firstColon === lastColon) {
    return trimmed.slice(0, lastColon).trim()
  }
  return trimmed
}

function parseIpv4Octets(ip: string): [number, number, number, number] | null {
  const parts = ip.split('.')
  if (parts.length !== 4) return null
  const nums = parts.map((p) => (/^\d+$/.test(p) ? Number(p) : -1))
  if (nums.some((n) => n < 0 || n > 255)) return null
  return [nums[0], nums[1], nums[2], nums[3]]
}

function classifyIp(ip: string): 'lan' | 'wan' | 'ignore' {
  const lower = ip.toLowerCase()
  const v4 = parseIpv4Octets(lower)
  if (v4) {
    const [a, b, c] = v4
    if (a === 0 || a === 127) return 'ignore'
    if (a === 169 && b === 254) return 'ignore'
    if (a >= 224) return 'ignore'
    // Exclude overlay virtual subnets (Astmora Mesh 100.88/16 and legacy overlay 10.123.45/24)
    if (a === 100 && b === 88) return 'ignore'
    if (a === 10 && b === 123 && c === 45) return 'ignore'
    // RFC 1918 private LAN ranges + CGNAT carrier LAN
    if (a === 10) return 'lan'
    if (a === 172 && b >= 16 && b <= 31) return 'lan'
    if (a === 192 && b === 168) return 'lan'
    if (a === 100 && b >= 64 && b <= 127) return 'lan'
    return 'wan'
  }
  // IPv6
  if (!lower.includes(':')) return 'ignore'
  if (lower === '::' || lower === '::1') return 'ignore'
  if (lower.startsWith('fe80:') || lower.startsWith('ff')) return 'ignore'
  if (lower.startsWith('::ffff:')) {
    return classifyIp(lower.slice('::ffff:'.length))
  }
  if (lower.startsWith('fc') || lower.startsWith('fd')) return 'lan'
  return 'wan'
}

export function extractRelayHost(relayUrl?: string | null): string | null {
  const raw = (relayUrl ?? '').trim()
  if (!raw) return null
  try {
    const parsed = new URL(raw)
    return parsed.hostname || null
  } catch {
    return raw.replace(/^https?:\/\//i, '').replace(/\/.*$/, '') || null
  }
}

export function summarizeMemberAddrs(
  directAddrs?: string[] | null,
  relayUrl?: string | null,
): MemberAddrSummary {
  const lanSet = new Set<string>()
  const wanV4Set = new Set<string>()
  const wanV6Set = new Set<string>()

  for (const raw of directAddrs ?? []) {
    const ip = stripSocketPort(raw)
    if (!ip) continue
    const kind = classifyIp(ip)
    if (kind === 'lan') {
      lanSet.add(ip)
    } else if (kind === 'wan') {
      if (ip.includes(':')) {
        wanV6Set.add(ip)
      } else {
        wanV4Set.add(ip)
      }
    }
  }

  return {
    lanIps: Array.from(lanSet),
    wanIps: [...Array.from(wanV4Set), ...Array.from(wanV6Set)],
    relayHost: extractRelayHost(relayUrl),
  }
}

export function formatTunBytes(bytes?: number | null): string {
  const value = typeof bytes === 'number' && Number.isFinite(bytes) ? Math.max(0, bytes) : 0
  if (value < 1024) return `${value} B`
  if (value < 1024 * 1024) return `${(value / 1024).toFixed(1)} KB`
  if (value < 1024 * 1024 * 1024) return `${(value / (1024 * 1024)).toFixed(1)} MB`
  return `${(value / (1024 * 1024 * 1024)).toFixed(2)} GB`
}
