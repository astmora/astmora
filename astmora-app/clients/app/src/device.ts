import { apiUrl } from './server-base'

const ID_KEY = 'astmora.device.id'

export type Device = {
  id: string
  clientType: string
  kind: string
  name: string
  online: boolean
  control: boolean
  connections: number
  lastSeen: string
  createdAt: string
}

type Row = Record<string, unknown>

function createDeviceId(): string {
  const bytes = new Uint8Array(16)
  if (typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
    crypto.getRandomValues(bytes)
  } else {
    for (let index = 0; index < bytes.length; index += 1) bytes[index] = Math.floor(Math.random() * 256)
  }
  bytes[6] = (bytes[6] & 0x0f) | 0x40
  bytes[8] = (bytes[8] & 0x3f) | 0x80
  const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('')
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`
}

export function deviceId(): string {
  const current = localStorage.getItem(ID_KEY) ?? ''
  if (/^[A-Za-z0-9_-]{1,80}$/.test(current)) return current
  const created = createDeviceId()
  localStorage.setItem(ID_KEY, created)
  return created
}

export function deviceKindLabel(kind: string): string {
  if (kind === 'desktop') return '桌面端'
  if (kind === 'web') return '网页'
  if (kind === 'android') return '手机'
  if (kind === 'cli') return '电脑'
  return ''
}

const BROWSER_TITLE = /^(?:Chrome|Edge|Firefox|Safari|网页)(?: · .*|$)/

export function browserPlaceholder(name: string): boolean {
  const trimmed = name.trim()
  return trimmed === '' || BROWSER_TITLE.test(trimmed)
}

export function deviceTitle(device: Pick<Device, 'kind' | 'clientType' | 'name'>): string {
  const name = device.name.trim()
  if (deviceGroup(device) === 'phone' && browserPlaceholder(name)) return '安卓手机'
  if (name) return name
  return deviceKindLabel(device.kind) || '设备'
}

export type PhoneStatus = {
  manufacturer: string
  model: string
  androidVersion: string
}

export function phoneModelLabel(status: PhoneStatus): string {
  const manufacturer = status.manufacturer.trim()
  const model = status.model.trim()
  if (!model) return manufacturer
  if (!manufacturer || model.toLowerCase().includes(manufacturer.toLowerCase())) return model
  return `${manufacturer} ${model}`
}

export function webIdentity(name: string): { title: string; system: string } {
  const parts = name.split(' · ').map((part) => part.trim()).filter(Boolean)
  if (parts.length >= 2) return { title: parts[0], system: parts.slice(1).join(' · ') }
  return { title: parts[0] || '网页', system: '' }
}

export function localBrowserVersion(): string {
  if (typeof navigator === 'undefined') return ''
  const ua = navigator.userAgent
  const match = /Edg\/([\d.]+)/.exec(ua) || /Chrome\/([\d.]+)/.exec(ua) || /Firefox\/([\d.]+)/.exec(ua) || /Version\/([\d.]+)/.exec(ua)
  if (!match) return ''
  return match[1].split('.').slice(0, 2).join('.')
}

export async function deviceStatus(id: string): Promise<PhoneStatus | null> {
  const response = await fetch(apiUrl(`/api/devices/${encodeURIComponent(id)}/status`), {
    headers: { accept: 'application/json' },
  })
  if (!response.ok) return null
  const body = (await response.json()) as Record<string, unknown>
  const manufacturer = typeof body.manufacturer === 'string' ? body.manufacturer.trim() : ''
  const model = typeof body.model === 'string' ? body.model.trim() : ''
  const androidVersion = typeof body.androidVersion === 'string' ? body.androidVersion.trim() : ''
  if (!manufacturer && !model) return null
  return { manufacturer, model, androidVersion }
}

export type DeviceGroup = 'web' | 'computer' | 'phone'

export function deviceGroup(device: Pick<Device, 'kind' | 'clientType'>): DeviceGroup | null {
  if (
    device.kind === 'cli' ||
    device.clientType === 'cli' ||
    device.kind === 'desktop' ||
    device.clientType === 'desktop'
  ) {
    return 'computer'
  }
  if (device.kind === 'android' || device.clientType === 'mobile') return 'phone'
  if (device.kind === 'web' || device.clientType === 'browser') return 'web'
  return null
}

export function suggestedDeviceName(): string {
  const ua = navigator.userAgent
  const browser = /Edg\//.test(ua)
    ? 'Edge'
    : /Chrome\//.test(ua)
      ? 'Chrome'
      : /Firefox\//.test(ua)
        ? 'Firefox'
        : /Safari\//.test(ua)
          ? 'Safari'
          : '网页'
  const os = /Android/.test(ua)
    ? 'Android'
    : /iPhone|iPad/.test(ua)
      ? 'iOS'
      : /Mac OS/.test(ua)
        ? 'macOS'
        : /Windows/.test(ua)
          ? 'Windows'
          : /Linux/.test(ua)
            ? 'Linux'
            : ''
  return os ? `${browser} · ${os}` : browser
}

function asDevice(value: unknown): Device | null {
  if (!value || typeof value !== 'object') return null
  const row = value as Row
  const id = typeof row.id === 'string' ? row.id : ''
  if (!id) return null
  return {
    id,
    clientType: typeof row.client_type === 'string' ? row.client_type : '',
    kind: typeof row.kind === 'string' ? row.kind : '',
    name: typeof row.name === 'string' ? row.name : '',
    online: row.online === true,
    control: row.control === true,
    connections: typeof row.connections === 'number' ? row.connections : 0,
    lastSeen: typeof row.last_seen === 'string' ? row.last_seen : '',
    createdAt: typeof row.created_at === 'string' ? row.created_at : '',
  }
}

async function readError(response: Response, fallback: string) {
  const text = (await response.text()).trim()
  if (!text) return fallback
  try {
    const body = JSON.parse(text) as { error?: unknown }
    if (body.error === 'device_online') return '这台还在线'
    if (body.error === 'device_not_found') return '没有这台设备'
    if (body.error === 'device_name_invalid') return '名字空了，或超过 64 个字'
    if (typeof body.error === 'string' && body.error.trim()) return body.error.trim()
  } catch {
    return text
  }
  return fallback
}

export async function listDevices(): Promise<Device[]> {
  const response = await fetch(apiUrl('/api/devices'), { headers: { accept: 'application/json' } })
  if (!response.ok) throw new Error(await readError(response, '设备没有读到'))
  const body = (await response.json()) as { devices?: unknown }
  if (!Array.isArray(body.devices)) return []
  return body.devices.map(asDevice).filter((item): item is Device => item !== null)
}

export async function renameDevice(id: string, name: string): Promise<Device> {
  const response = await fetch(apiUrl(`/api/devices/${encodeURIComponent(id)}`), {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({ name }),
  })
  if (!response.ok) throw new Error(await readError(response, '名字没有改成'))
  const device = asDevice(await response.json())
  if (!device) throw new Error('名字没有改成')
  return device
}

export async function forgetDevice(id: string) {
  const response = await fetch(apiUrl(`/api/devices/${encodeURIComponent(id)}`), { method: 'DELETE' })
  if (!response.ok) throw new Error(await readError(response, '没有忘掉'))
}
