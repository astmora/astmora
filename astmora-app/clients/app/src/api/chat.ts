import { deviceId } from '../device'
import { randomUuid } from '../lib/random-id'
import { mapSseRunEvent, type RunEvent } from '../lib/runtime-stream'
import { apiUrl, resolveLocalOriginDevice } from '../server-base'
import { jsonHeaders, liveSockets, readError, type Row } from './shared'
import { normalizeSessionForNext } from './types'

function extractUploadedImagePaths(message: string): string[] {
  const paths: string[] = []
  const pattern = /!\[[^\]]*]\(\/api\/files\/download\?path=([^)\s]+)\)/g
  for (const match of message.matchAll(pattern)) {
    const raw = match[1]
    if (!raw) continue
    try {
      const decoded = decodeURIComponent(raw)
      if (decoded && !paths.includes(decoded)) paths.push(decoded)
    } catch {
      // ignore malformed URI sequence
    }
  }
  return paths
}

export async function sendChat(
  agent: string,
  message: string,
  session: string,
  onEvent: (event: RunEvent) => void,
  signal?: AbortSignal,
  interrupt = false,
  steer = false,
  images?: Array<{ mime_type: string; data_base64: string }>,
) {
  const sessionId = normalizeSessionForNext(agent, session)
  const attachmentPaths = extractUploadedImagePaths(message)
  const originDevice = await resolveLocalOriginDevice().catch(() => null)
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/chat`), {
    method: 'POST',
    headers: {
      accept: 'text/event-stream',
      'content-type': 'application/json',
      'x-astmora-device': deviceId(),
      ...(originDevice?.deviceId ? { 'x-astmora-origin-device-id': originDevice.deviceId } : {}),
      ...(originDevice?.platform ? { 'x-astmora-origin-platform': originDevice.platform } : {}),
    },
    body: JSON.stringify({
      message,
      session_id: sessionId,
      interrupt,
      ...(steer ? { steer: true } : {}),
      ...(attachmentPaths.length > 0 ? { attachment_paths: attachmentPaths } : {}),
      ...(images && images.length > 0 ? { images } : {}),
      ...(originDevice?.deviceId ? { origin_device_id: originDevice.deviceId } : {}),
      ...(originDevice?.deviceName ? { origin_device_name: originDevice.deviceName } : {}),
      ...(originDevice?.platform ? { origin_platform: originDevice.platform } : {}),
    }),
    signal,
  })
  if (!response.ok || !response.body) {
    throw new Error(await readError(response, '没有发出去'))
  }
  const reader = response.body.getReader()
  const decoder = new TextDecoder()
  let pending = ''
  while (true) {
    const { value, done } = await reader.read()
    if (done) break
    pending += decoder.decode(value, { stream: true })
    const frames = pending.split('\n\n')
    pending = frames.pop() ?? ''
    for (const frame of frames) {
      const line = frame.split('\n').find((item) => item.startsWith('data:'))
      if (!line) continue
      const payload = line.slice(5).trim()
      if (!payload || payload === '[DONE]') continue
      const parsed = JSON.parse(payload) as Row
      const mapped = mapSseRunEvent(parsed)
      if (mapped) onEvent(mapped)
    }
  }
}

const CHAT_UPLOAD_DIR = 'projects/astmora'
const IMAGE_BYTES = 8 * 1024 * 1024
const SERVER_FILE_BYTES = 20 * 1024 * 1024

export type UploadedChatFile = {
  name: string
  path: string
  url: string
  mime: string
}

/** Local guard before the 20 MB server limit. Images stay at the 8 MB chat cap. */
export function attachmentLimitMessage(file: File) {
  if (file.type.startsWith('image/') && file.size > IMAGE_BYTES) return '图片超过 8 MB'
  if (file.size > SERVER_FILE_BYTES) return '一次最多 20 MB'
  return ''
}

export function composeAttachmentMessage(text: string, files: UploadedChatFile[]) {
  const lines: string[] = []
  const body = text.trim()
  if (body) lines.push(body)
  for (const file of files) {
    const label = file.name.trim().replace(/[\r\n"]/g, '_') || '附件'
    const ref = file.url || file.path
    lines.push(ref ? `附件 ${label} ${ref}` : `附件 ${label}`)
    if (file.mime.startsWith('image/') && file.url) {
      const alt = label.replace(/[[\]]/g, '') || '图片'
      lines.push(`![${alt}](${file.url})`)
    }
  }
  return lines.join('\n').trim()
}

export function displayToolName(raw: string): string {
  const trimmed = raw.trim() || 'tool'
  return trimmed.startsWith('mcp__astmora-core__')
    ? trimmed.slice('mcp__astmora-core__'.length) || trimmed
    : trimmed
}

export function compactToolArgSummary(args: unknown): string {
  if (!args || typeof args !== 'object') return ''
  if (!Array.isArray(args)) {
    const obj = args as Record<string, unknown>
    for (const key of ['command', 'path', 'file_path', 'pattern', 'action', 'goal', 'query', 'url']) {
      const val = obj[key]
      if (typeof val === 'string') {
        const compact = val.replace(/\s+/g, ' ').trim()
        if (compact) return compact.slice(0, 120)
      }
    }
    if (Object.keys(obj).length === 0) return ''
  }
  const raw = JSON.stringify(args)
  if (!raw || raw === '{}' || raw === '[]') return ''
  return raw.slice(0, 120)
}

export function imageExtensionForMime(mime?: string): string {
  const clean = (mime ?? '').split(';')[0].trim().toLowerCase()
  switch (clean) {
    case 'image/png':
      return 'png'
    case 'image/jpeg':
    case 'image/jpg':
      return 'jpg'
    case 'image/webp':
      return 'webp'
    case 'image/gif':
      return 'gif'
    case 'image/bmp':
      return 'bmp'
    case 'image/svg+xml':
      return 'svg'
    default:
      if (clean.startsWith('image/')) {
        const sub = clean.slice('image/'.length).replace(/[^a-z0-9]/g, '')
        if (sub) return sub
      }
      return ''
  }
}

function safeUploadFileName(value: string, mime?: string) {
  const raw = value.trim().replaceAll('\\', '/').split('/').pop() ?? ''
  const cleaned = raw
    .replace(/[\u0000-\u001f/\\:"]/g, '')
    .replace(/\s+/g, '_')
    .replace(/^_+|_+$/g, '')
  const fallbackExt = imageExtensionForMime(mime) || 'bin'
  const base = cleaned || `attachment-${Date.now()}.${fallbackExt}`
  const dot = base.lastIndexOf('.')
  const stem = (dot <= 0 ? base : base.slice(0, dot)).slice(0, 120)
  const rawExt = dot <= 0 || dot === base.length - 1 ? '' : base.slice(dot + 1, dot + 21)
  const extension = rawExt || imageExtensionForMime(mime)
  const suffix = extension ? `.${extension}` : ''
  const id = randomUuid().replaceAll('-', '').slice(0, 8)
  return `${Date.now()}-${id}-${stem}${suffix}`
}

export async function uploadChatFile(file: File): Promise<UploadedChatFile> {
  const stored = safeUploadFileName(file.name, file.type)
  const key = randomUuid()
  const response = await fetch(
    apiUrl(
      `/api/files/upload?path=${encodeURIComponent(CHAT_UPLOAD_DIR)}&name=${encodeURIComponent(stored)}&idempotency_key=${encodeURIComponent(key)}`,
    ),
    {
      method: 'POST',
      headers: { 'content-type': 'application/octet-stream', accept: 'application/json' },
      body: file,
    },
  )
  if (!response.ok) {
    const detail = await readError(response, '附件没有传上去')
    if (response.status === 413 || detail.includes('file_too_large')) throw new Error('一次最多 20 MB')
    throw new Error(detail || '附件没有传上去')
  }
  const body = (await response.json()) as { entry?: { path?: unknown; size?: unknown } }
  const storedPath = typeof body.entry?.path === 'string' ? body.entry.path : ''
  if (!storedPath) throw new Error('附件没有传上去')
  return {
    name: file.name.trim() || stored,
    path: storedPath,
    url: apiUrl(`/api/files/download?path=${encodeURIComponent(storedPath)}`),
    mime: file.type || 'application/octet-stream',
  }
}

export async function stopChat(agent: string, session: string) {
  const sessionId = normalizeSessionForNext(agent, session)
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/stop`), {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ session_id: sessionId }),
  })
  if (!response.ok) throw new Error(await readError(response, '没有停下来'))
}

export type SteerResult = {
  ok: boolean
  queued: boolean
  queueLen: number
}

export async function steerChat(
  agent: string,
  message: string,
  session: string,
): Promise<SteerResult> {
  const sessionId = normalizeSessionForNext(agent, session)
  const attachmentPaths = extractUploadedImagePaths(message)
  const originDevice = await resolveLocalOriginDevice().catch(() => null)
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agent)}/steer`), {
    method: 'POST',
    headers: {
      ...jsonHeaders,
      'content-type': 'application/json',
      'x-astmora-device': deviceId(),
      ...(originDevice?.deviceId ? { 'x-astmora-origin-device-id': originDevice.deviceId } : {}),
      ...(originDevice?.platform ? { 'x-astmora-origin-platform': originDevice.platform } : {}),
    },
    body: JSON.stringify({
      message,
      session_id: sessionId,
      ...(attachmentPaths.length > 0 ? { attachment_paths: attachmentPaths } : {}),
      ...(originDevice?.deviceId ? { origin_device_id: originDevice.deviceId } : {}),
      ...(originDevice?.deviceName ? { origin_device_name: originDevice.deviceName } : {}),
      ...(originDevice?.platform ? { origin_platform: originDevice.platform } : {}),
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '插队纠偏没有发出去'))
  const body = (await response.json()) as Row
  const queueLen = typeof body.queue_len === 'number' ? body.queue_len : 0
  return {
    ok: body.ok !== false,
    queued: body.queued === true || queueLen > 0,
    queueLen,
  }
}


export function requestRunReplay(agentId: string, session: string) {
  if (!agentId || !session) return
  const text = replayRequest(agentId, session)
  for (const socket of liveSockets) {
    if (socket.readyState === WebSocket.OPEN) socket.send(text)
  }
}

export function replayRequest(agentId: string, session: string) {
  return JSON.stringify({
    type: 'session',
    message: {
      type: 'replay_run_request',
      requestId: `replay-${agentId}-${Date.now()}`,
      agentId,
      session,
    },
  })
}

export type ChoiceOption = {
  id: string
  label: string
  desc?: string
  recommended?: boolean
}

export const GOVERNANCE_AGENT_IDS = ['audit-officer', 'gate-officer', 'build-officer'] as const

const LEGACY_GOVERNANCE_ALIASES: Record<string, (typeof GOVERNANCE_AGENT_IDS)[number]> = {
  'audit-officer': 'audit-officer',
  'triad:reviewer': 'audit-officer',
  'triad-reviewer': 'audit-officer',
  'gate-officer': 'gate-officer',
  'triad:guardian': 'gate-officer',
  'triad-guardian': 'gate-officer',
  'build-officer': 'build-officer',
  'triad:builder': 'build-officer',
  'triad-builder': 'build-officer',
}

export function canonicalGovernanceAgentId(id?: string | null): string | null {
  if (!id) return null
  return LEGACY_GOVERNANCE_ALIASES[id.trim().toLowerCase()] ?? null
}

export function isGovernanceAgentId(id?: string | null): boolean {
  return canonicalGovernanceAgentId(id) !== null
}

export type GatekeeperState = 'direct_to_user' | 'hub_reviewing' | 'hub_resolved' | 'escalated_to_user'

export type ChoiceCard = {
  id: string
  agent_id: string
  agent_name?: string
  session_id: string
  title: string
  prompt?: string
  mode: 'single' | 'multi'
  options: ChoiceOption[]
  allow_custom: boolean
  delivery: 'auto' | 'chat' | 'overlay'
  status: 'pending' | 'answered' | 'cancelled'
  gatekeeper_state?: GatekeeperState
  hub_summary?: string | null
  hub_recommendation?: string | null
  resolved_by?: string | null
  selected_ids?: string[]
  selected_labels?: string[]
  custom_text?: string
  created_at: string
  answered_at?: string
}

export async function listChoices(params?: {
  agent?: string
  session?: string
  pending?: boolean
}): Promise<{ items: ChoiceCard[]; pending_count: number }> {
  const qs = new URLSearchParams()
  if (params?.agent) qs.set('agent', params.agent)
  if (params?.session) qs.set('session', params.session)
  if (params?.pending) qs.set('pending', 'true')
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const response = await fetch(apiUrl(`/api/choices${suffix}`), { headers: jsonHeaders })
  if (!response.ok) return { items: [], pending_count: 0 }
  return (await response.json()) as { items: ChoiceCard[]; pending_count: number }
}

export async function answerChoice(
  id: string,
  payload: { selected_ids: string[]; custom_text?: string },
): Promise<ChoiceCard> {
  const response = await fetch(apiUrl(`/api/choices/${encodeURIComponent(id)}/answer`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!response.ok) throw new Error(await readError(response, '提交选择失败'))
  return (await response.json()) as ChoiceCard
}

export async function cancelChoice(id: string): Promise<ChoiceCard> {
  const response = await fetch(apiUrl(`/api/choices/${encodeURIComponent(id)}/cancel`), {
    method: 'POST',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '关闭卡片失败'))
  return (await response.json()) as ChoiceCard
}

