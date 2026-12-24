import { apiUrl, authHeaders } from '@/server-base'

export type ChannelKind = 'wechat_ilink' | 'wecom' | 'feishu' | 'telegram' | 'webhook'
export type SessionMode = 'per_peer' | 'main'
export type ChannelRunState = 'stopped' | 'starting' | 'waiting_qr' | 'connected' | 'error'

export type ChannelRuntimeStatus = {
  state: ChannelRunState
  connected_account?: string
  last_error?: string
  last_event_at?: string
  inbound_count: number
  outbound_count: number
}

export type ChannelRecord = {
  id: string
  kind: ChannelKind
  kind_label: string
  name: string
  enabled: boolean
  default_agent_id: string
  require_binding: boolean
  allowed_peers: string[]
  session_mode: SessionMode
  config: Record<string, unknown>
  webhook_path?: string
  status: ChannelRuntimeStatus
  created_at: string
  updated_at: string
}

export type ChannelBindingRecord = {
  id: string
  channel_id: string
  external_user_id: string
  agent_id: string
  device_id: string
  user_alias: string
  session_mode_override?: SessionMode | null
  created_at: string
  updated_at: string
}

export type LegacyOpeniLinkBinding = {
  open_id: string
  agent_id: string
  device_id: string
  user_alias: string
  created_at: string
  updated_at: string
}

export type QrLoginStatusView = {
  status: 'idle' | 'wait' | 'scanned' | 'confirmed' | 'expired' | 'error' | string
  qrcode_token: string
  qr_content: string
  qr_svg: string
  ilink_bot_id?: string
  ilink_user_id?: string
  message: string
  updated_at: string
}

export type WeComAiBotStatus = {
  id: string
  name: string
  is_default: boolean
  enabled: boolean
  configured: boolean
  credential_saved: boolean
  connected: boolean
  authenticated: boolean
  state: string
  bot_id: string
  ws_url: string
  default_agent_id: string
  welcome_text: string
  last_error?: string
  last_connected_at?: string
  last_message_at?: string
  messages_received: number
  messages_replied: number
  files_received: number
  files_sent: number
  bindings_count: number
  reconnect_attempts: number
  bots?: WeComAiBotStatus[]
}

export type UpsertChannelPayload = {
  id?: string
  kind?: ChannelKind
  name?: string
  enabled?: boolean
  default_agent_id?: string
  require_binding?: boolean
  allowed_peers?: string[]
  session_mode?: SessionMode
  config?: Record<string, unknown>
}

export type UpsertBindingPayload = {
  id?: string
  channel_id: string
  external_user_id: string
  agent_id: string
  device_id?: string
  user_alias?: string
  session_mode_override?: SessionMode | null
}

function buildHeaders(hasJsonBody = false): Record<string, string> {
  return {
    accept: 'application/json',
    ...authHeaders(),
    ...(hasJsonBody ? { 'content-type': 'application/json' } : {}),
  }
}

async function requestJson<T>(
  path: string,
  init: RequestInit | undefined,
  fallbackError: string,
): Promise<T> {
  const response = await fetch(apiUrl(path), {
    ...init,
    cache: 'no-store',
  })
  const payload = (await response.json().catch(() => null)) as
    | (Record<string, unknown> & { error?: string; message?: string })
    | null
  if (!response.ok) {
    throw new Error(
      (typeof payload?.message === 'string' && payload.message) ||
        (typeof payload?.error === 'string' && payload.error) ||
        fallbackError,
    )
  }
  return payload as T
}

export async function fetchChannels(): Promise<ChannelRecord[]> {
  const data = await requestJson<{ channels?: ChannelRecord[] }>(
    '/api/channels',
    { headers: buildHeaders() },
    '读取消息通道列表失败',
  )
  return Array.isArray(data.channels) ? data.channels : []
}

export async function createChannel(body: UpsertChannelPayload): Promise<ChannelRecord> {
  const data = await requestJson<{ channel: ChannelRecord }>(
    '/api/channels',
    {
      method: 'POST',
      headers: buildHeaders(true),
      body: JSON.stringify(body),
    },
    '创建消息通道失败',
  )
  return data.channel
}

export async function updateChannel(
  id: string,
  body: UpsertChannelPayload,
): Promise<ChannelRecord> {
  const data = await requestJson<{ channel: ChannelRecord }>(
    `/api/channels/${encodeURIComponent(id)}`,
    {
      method: 'PUT',
      headers: buildHeaders(true),
      body: JSON.stringify(body),
    },
    '保存消息通道配置失败',
  )
  return data.channel
}

export async function deleteChannel(id: string): Promise<void> {
  await requestJson(
    `/api/channels/${encodeURIComponent(id)}`,
    {
      method: 'DELETE',
      headers: buildHeaders(),
    },
    '删除消息通道失败',
  )
}

export async function toggleChannel(id: string, enabled?: boolean): Promise<ChannelRecord> {
  const data = await requestJson<{ channel: ChannelRecord }>(
    `/api/channels/${encodeURIComponent(id)}/toggle`,
    {
      method: 'POST',
      headers: buildHeaders(true),
      body: JSON.stringify(enabled === undefined ? {} : { enabled }),
    },
    '切换通道状态失败',
  )
  return data.channel
}

export async function restartChannel(id: string): Promise<ChannelRecord> {
  const data = await requestJson<{ channel: ChannelRecord }>(
    `/api/channels/${encodeURIComponent(id)}/restart`,
    {
      method: 'POST',
      headers: buildHeaders(),
    },
    '重启消息通道失败',
  )
  return data.channel
}

export async function testChannel(id: string, to: string, text: string): Promise<void> {
  await requestJson(
    `/api/channels/${encodeURIComponent(id)}/test`,
    {
      method: 'POST',
      headers: buildHeaders(true),
      body: JSON.stringify({ to, text }),
    },
    '发送测试消息失败',
  )
}

export async function startWechatQrLogin(id: string): Promise<QrLoginStatusView> {
  const data = await requestJson<{ qr: QrLoginStatusView }>(
    `/api/channels/${encodeURIComponent(id)}/wechat/qr`,
    {
      method: 'POST',
      headers: buildHeaders(),
    },
    '获取微信登录二维码失败',
  )
  return data.qr
}

export async function pollWechatQrLogin(id: string): Promise<QrLoginStatusView> {
  const data = await requestJson<{ qr: QrLoginStatusView }>(
    `/api/channels/${encodeURIComponent(id)}/wechat/qr`,
    {
      headers: buildHeaders(),
    },
    '查询微信扫码状态失败',
  )
  return data.qr
}

export async function logoutWechatChannel(id: string): Promise<ChannelRecord> {
  const data = await requestJson<{ channel: ChannelRecord }>(
    `/api/channels/${encodeURIComponent(id)}/wechat/logout`,
    {
      method: 'POST',
      headers: buildHeaders(),
    },
    '退出微信登录失败',
  )
  return data.channel
}

export async function fetchChannelBindings(channelId?: string): Promise<{
  bindings: ChannelBindingRecord[]
  legacy_openilink_bindings: LegacyOpeniLinkBinding[]
}> {
  const qs = channelId ? `?channel_id=${encodeURIComponent(channelId)}` : ''
  const data = await requestJson<{
    bindings?: ChannelBindingRecord[]
    legacy_openilink_bindings?: LegacyOpeniLinkBinding[]
  }>(`/api/channels/bindings${qs}`, { headers: buildHeaders() }, '读取用户绑定列表失败')
  return {
    bindings: Array.isArray(data.bindings) ? data.bindings : [],
    legacy_openilink_bindings: Array.isArray(data.legacy_openilink_bindings)
      ? data.legacy_openilink_bindings
      : [],
  }
}

export async function upsertChannelBinding(
  body: UpsertBindingPayload,
): Promise<ChannelBindingRecord> {
  const data = await requestJson<{ binding: ChannelBindingRecord }>(
    '/api/channels/bindings',
    {
      method: 'POST',
      headers: buildHeaders(true),
      body: JSON.stringify(body),
    },
    '保存用户绑定失败',
  )
  return data.binding
}

export async function deleteChannelBinding(id: string): Promise<void> {
  await requestJson(
    `/api/channels/bindings/${encodeURIComponent(id)}`,
    {
      method: 'DELETE',
      headers: buildHeaders(),
    },
    '删除用户绑定失败',
  )
}

export async function fetchWeComAiBotStatus(): Promise<WeComAiBotStatus> {
  return requestJson<WeComAiBotStatus>(
    '/api/wecom/status',
    { headers: buildHeaders() },
    '读取企业微信智能机器人状态失败',
  )
}

export async function fetchWeComAiBots(): Promise<WeComAiBotStatus[]> {
  const data = await requestJson<{ bots: WeComAiBotStatus[] }>(
    '/api/wecom/bots',
    { headers: buildHeaders() },
    '读取企业微信机器人列表失败',
  )
  return Array.isArray(data.bots) ? data.bots : []
}

export async function createWeComAiBot(body: {
  id?: string
  name: string
  enabled?: boolean
  bot_id: string
  secret: string
  ws_url?: string
  default_agent_id?: string
  welcome_text?: string
}): Promise<WeComAiBotStatus> {
  const data = await requestJson<{ bot: WeComAiBotStatus }>(
    '/api/wecom/bots',
    {
      method: 'POST',
      headers: buildHeaders(true),
      body: JSON.stringify(body),
    },
    '新增企业微信智能机器人失败',
  )
  return data.bot
}

export async function updateWeComAiBot(
  id: string,
  body: {
    name?: string
    enabled?: boolean
    bot_id?: string
    secret?: string
    ws_url?: string
    default_agent_id?: string
    welcome_text?: string
  },
): Promise<WeComAiBotStatus> {
  const data = await requestJson<{ bot: WeComAiBotStatus }>(
    `/api/wecom/bots/${encodeURIComponent(id)}`,
    {
      method: 'PUT',
      headers: buildHeaders(true),
      body: JSON.stringify(body),
    },
    '保存企业微信智能机器人配置失败',
  )
  return data.bot
}

export async function deleteWeComAiBot(id: string): Promise<void> {
  await requestJson(
    `/api/wecom/bots/${encodeURIComponent(id)}`,
    {
      method: 'DELETE',
      headers: buildHeaders(),
    },
    '删除企业微信智能机器人失败',
  )
}

export async function reconnectWeComAiBotById(id: string): Promise<WeComAiBotStatus> {
  const data = await requestJson<{ bot: WeComAiBotStatus }>(
    `/api/wecom/bots/${encodeURIComponent(id)}/reconnect`,
    {
      method: 'POST',
      headers: buildHeaders(),
    },
    '重连企业微信智能机器人失败',
  )
  return data.bot
}

export async function updateWeComAiBotConfig(body: {
  name?: string
  enabled?: boolean
  bot_id?: string
  secret?: string
  ws_url?: string
  default_agent_id?: string
  welcome_text?: string
}): Promise<WeComAiBotStatus> {
  const data = await requestJson<{ status: WeComAiBotStatus }>(
    '/api/wecom/config',
    {
      method: 'PUT',
      headers: buildHeaders(true),
      body: JSON.stringify(body),
    },
    '保存企业微信智能机器人配置失败',
  )
  return data.status
}

export async function reconnectWeComAiBot(): Promise<WeComAiBotStatus> {
  const data = await requestJson<{ status: WeComAiBotStatus }>(
    '/api/wecom/reconnect',
    {
      method: 'POST',
      headers: buildHeaders(),
    },
    '重连企业微信智能机器人失败',
  )
  return data.status
}
