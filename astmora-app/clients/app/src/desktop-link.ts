import { apiUrl } from './server-base'

export type DesktopKind = 'terminal' | 'rdp'

export type DesktopTarget = {
  address: string
  user: string
}

const STORAGE_KEY = 'astmora.desktop-targets'

type Stored = Record<string, DesktopTarget>

function readAll(): Stored {
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    if (!raw) return {}
    const parsed = JSON.parse(raw) as unknown
    if (!parsed || typeof parsed !== 'object') return {}
    return parsed as Stored
  } catch {
    return {}
  }
}

export function readDesktopTarget(id: string): DesktopTarget {
  const row = readAll()[id]
  return {
    address: typeof row?.address === 'string' ? row.address : '',
    user: typeof row?.user === 'string' ? row.user : '',
  }
}

export function writeDesktopTarget(id: string, target: DesktopTarget) {
  const all = readAll()
  all[id] = {
    address: target.address.trim(),
    user: target.user.trim(),
  }
  localStorage.setItem(STORAGE_KEY, JSON.stringify(all))
}

const ERROR_TEXT: Record<string, string> = {
  address_invalid: '地址不对。填主机名或 IPv4。',
  user_invalid: '登录名不对。',
  kind_invalid: '不知道要打开哪一种。',
  desktop_unavailable: '这台机器上没有终端或 RDP 客户端。',
  desktop_failed: '没有打开。',
  write_forbidden_remote: '这一下只能从这台工作台发出。',
  write_token_unavailable: '还没准备好，先刷新页面再试。',
}

export async function openDesktop(kind: DesktopKind, target: DesktopTarget): Promise<string> {
  const response = await fetch(apiUrl('/api/desktop/connect'), {
    method: 'POST',
    headers: { accept: 'application/json', 'content-type': 'application/json' },
    body: JSON.stringify({
      kind,
      address: target.address.trim(),
      user: target.user.trim(),
    }),
  })
  const body = (await response.json().catch(() => null)) as { error?: string; via?: string } | null
  if (!response.ok) {
    const code = body?.error ?? ''
    throw new Error(ERROR_TEXT[code] ?? '没有打开。')
  }
  if (body?.via === 'rdp-profile' || body?.via === 'rdp-win') return '已打开 RDP。'
  return '已打开终端。'
}
