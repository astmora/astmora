import { parseLlmProtocol, type LlmProtocol } from '../lib/runtime-stream'
import { apiUrl } from '../server-base'
import { fetchWithTimeout, jsonHeaders, readError, stringList, type Row } from './shared'
import {
  isOfficialProviderId,
  type LlmModelConfig,
  type LlmProviderAuthMode,
  type LlmProviderInput,
  type LlmProviderOAuthSummary,
  type LlmProviderProbeInput,
  type LlmProviderScanReport,
  type LlmProviderTestReport,
  type LlmProviderView,
  type OpenAiOAuthFlowStatus,
  type OpenAiOAuthStatusReport,
  type StartOpenAiOAuthResult,
} from './types'

export type ComputeSharePeer = {
  nodeId: string
  name: string
  os: string
  online: boolean
  computeOnly: boolean
  grantId: string
  providers: Array<{
    id: string
    vendor: string
    protocol: string
    modelCount: number
  }>
  acpAgents: Array<{ id: string; name: string; available: boolean }>
}

export type ComputeShareBoundPeer = {
  nodeId: string
  name: string
  online: boolean
  boundAt: string
}

export type ComputeShareRecord = {
  id: string
  name: string
  enabled: boolean
  providerIds: string[]
  acpIds: string[]
  key: string
  keyCode: string
  keyExpiresAt: string
  keyExpired: boolean
  boundPeers: ComputeShareBoundPeer[]
  createdAt: string
  updatedAt: string
}

export type ComputeShareState = {
  records: ComputeShareRecord[]
  providerIds: string[]
  acpIds: string[]
  updatedAt: string
  providers: Array<{
    id: string
    vendor: string
    baseUrl: string
    hasApiKey: boolean
    enabled: boolean
    modelCount: number
    protocol: string
  }>
  acpAgents: Array<{ id: string; name: string; available: boolean }>
  peers: ComputeSharePeer[]
}

export type ComputeShareKey = {
  code: string
  pairUri: string
  expiresAt: string
  scopes: string[]
}

function parseComputeShareRecord(item: unknown): ComputeShareRecord | null {
  if (!item || typeof item !== 'object') return null
  const row = item as Row
  const id = typeof row.id === 'string' ? row.id : ''
  if (!id) return null
  const rawBound = Array.isArray(row.bound_peers) ? row.bound_peers : []
  return {
    id,
    name: typeof row.name === 'string' && row.name ? row.name : id,
    enabled: row.enabled !== false,
    providerIds: stringList(row.provider_ids),
    acpIds: stringList(row.acp_ids),
    key: typeof row.key === 'string' ? row.key : '',
    keyCode: typeof row.key_code === 'string' ? row.key_code : '',
    keyExpiresAt: typeof row.key_expires_at === 'string' ? row.key_expires_at : '',
    keyExpired: row.key_expired === true,
    boundPeers: rawBound.flatMap((bp) => {
      if (!bp || typeof bp !== 'object') return []
      const bpr = bp as Row
      const nodeId = typeof bpr.node_id === 'string' ? bpr.node_id : ''
      if (!nodeId) return []
      return [
        {
          nodeId,
          name: typeof bpr.name === 'string' && bpr.name ? bpr.name : nodeId.slice(0, 10),
          online: bpr.online === true,
          boundAt: typeof bpr.bound_at === 'string' ? bpr.bound_at : '',
        },
      ]
    }),
    createdAt: typeof row.created_at === 'string' ? row.created_at : '',
    updatedAt: typeof row.updated_at === 'string' ? row.updated_at : '',
  }
}

export async function getComputeShare(options?: { refresh?: boolean }): Promise<ComputeShareState> {
  const path = options?.refresh ? '/api/compute-share?refresh=1' : '/api/compute-share'
  const response = await fetch(apiUrl(path), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '算力分享没有读到'))
  const body = (await response.json()) as Row
  const rawRecords = Array.isArray(body.records) ? body.records : []
  const providers = Array.isArray(body.providers) ? body.providers : []
  const acpAgents = Array.isArray(body.acp_agents) ? body.acp_agents : []
  const peers = Array.isArray(body.peers) ? body.peers : []
  return {
    records: rawRecords
      .map(parseComputeShareRecord)
      .filter((r): r is ComputeShareRecord => r !== null),
    providerIds: stringList(body.provider_ids),
    acpIds: stringList(body.acp_ids),
    updatedAt: typeof body.updated_at === 'string' ? body.updated_at : '',
    providers: providers.flatMap((item) => {
      if (!item || typeof item !== 'object') return []
      const row = item as Row
      const id = typeof row.id === 'string' ? row.id : ''
      if (!id) return []
      return [
        {
          id,
          vendor: typeof row.vendor === 'string' ? row.vendor : '',
          baseUrl: typeof row.base_url === 'string' ? row.base_url : '',
          hasApiKey: row.has_api_key === true,
          enabled: row.enabled !== false,
          modelCount: typeof row.model_count === 'number' ? row.model_count : 0,
          protocol: typeof row.protocol === 'string' ? row.protocol : '',
        },
      ]
    }),
    acpAgents: acpAgents.flatMap((item) => {
      if (!item || typeof item !== 'object') return []
      const row = item as Row
      const id = typeof row.id === 'string' ? row.id : ''
      if (!id) return []
      return [
        {
          id,
          name: typeof row.name === 'string' && row.name ? row.name : id,
          available: row.available === true,
        },
      ]
    }),
    peers: peers.flatMap((item) => {
      if (!item || typeof item !== 'object') return []
      const row = item as Row
      const nodeId = typeof row.node_id === 'string' ? row.node_id : ''
      if (!nodeId) return []
      const peerProviders = Array.isArray(row.providers) ? row.providers : []
      const peerAcps = Array.isArray(row.acp_agents) ? row.acp_agents : []
      return [
        {
          nodeId,
          name: typeof row.name === 'string' && row.name ? row.name : '共享设备',
          os: typeof row.os === 'string' ? row.os : '',
          online: row.online === true,
          computeOnly: row.compute_only === true,
          grantId: typeof row.grant_id === 'string' ? row.grant_id : '',
          providers: peerProviders.flatMap((p) => {
            if (!p || typeof p !== 'object') return []
            const pr = p as Row
            const pid = typeof pr.id === 'string' ? pr.id : ''
            if (!pid) return []
            return [
              {
                id: pid,
                vendor: typeof pr.vendor === 'string' ? pr.vendor : '',
                protocol: typeof pr.protocol === 'string' ? pr.protocol : '',
                modelCount: typeof pr.model_count === 'number' ? pr.model_count : 0,
              },
            ]
          }),
          acpAgents: peerAcps.flatMap((a) => {
            if (!a || typeof a !== 'object') return []
            const ar = a as Row
            const aid = typeof ar.id === 'string' ? ar.id : ''
            if (!aid) return []
            return [
              {
                id: aid,
                name: typeof ar.name === 'string' && ar.name ? ar.name : aid,
                available: ar.available === true,
              },
            ]
          }),
        },
      ]
    }),
  }
}

export async function saveComputeShare(providerIds: string[], acpIds: string[]): Promise<void> {
  const response = await fetch(apiUrl('/api/compute-share'), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ provider_ids: providerIds, acp_ids: acpIds }),
  })
  if (!response.ok) throw new Error(await readError(response, '保存算力分享失败'))
}

export async function createComputeShareKey(
  providerIds: string[],
  acpIds: string[],
): Promise<ComputeShareKey> {
  const response = await fetch(apiUrl('/api/compute-share/key'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ provider_ids: providerIds, acp_ids: acpIds }),
  })
  if (!response.ok) throw new Error(await readError(response, '生成算力分享密钥失败'))
  const body = (await response.json()) as Row
  return {
    code: typeof body.code === 'string' ? body.code : '',
    pairUri: typeof body.pair_uri === 'string' ? body.pair_uri : '',
    expiresAt: typeof body.expires_at === 'string' ? body.expires_at : '',
    scopes: stringList(body.scopes),
  }
}

export async function createComputeShareRecord(input: {
  name?: string
  providerIds: string[]
  acpIds: string[]
  enabled?: boolean
}): Promise<ComputeShareRecord> {
  const response = await fetchWithTimeout(
    apiUrl('/api/compute-share/records'),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({
        name: input.name?.trim() || undefined,
        provider_ids: input.providerIds,
        acp_ids: input.acpIds,
        enabled: input.enabled ?? true,
      }),
    },
    15_000,
    '生成算力分享密钥超时，请检查 Mesh 连接状态后重试',
  )
  if (!response.ok) throw new Error(await readError(response, '新增算力分享失败'))
  const body = (await response.json()) as Row
  const parsed = parseComputeShareRecord(body.record)
  if (!parsed) throw new Error('新增算力分享返回数据无效')
  return parsed
}

export async function updateComputeShareRecord(
  id: string,
  patch: {
    name?: string
    enabled?: boolean
    providerIds?: string[]
    acpIds?: string[]
  },
): Promise<ComputeShareRecord> {
  const response = await fetchWithTimeout(
    apiUrl(`/api/compute-share/records/${encodeURIComponent(id)}`),
    {
      method: 'PATCH',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({
        ...(patch.name !== undefined ? { name: patch.name } : {}),
        ...(patch.enabled !== undefined ? { enabled: patch.enabled } : {}),
        ...(patch.providerIds !== undefined ? { provider_ids: patch.providerIds } : {}),
        ...(patch.acpIds !== undefined ? { acp_ids: patch.acpIds } : {}),
      }),
    },
    10_000,
    '保存算力分享超时，请稍后重试',
  )
  if (!response.ok) throw new Error(await readError(response, '更新算力分享失败'))
  const body = (await response.json()) as Row
  const parsed = parseComputeShareRecord(body.record)
  if (!parsed) throw new Error('更新算力分享返回数据无效')
  return parsed
}

export async function rotateComputeShareRecordKey(id: string): Promise<ComputeShareRecord> {
  const response = await fetchWithTimeout(
    apiUrl(`/api/compute-share/records/${encodeURIComponent(id)}/rotate-key`),
    {
      method: 'POST',
      headers: jsonHeaders,
    },
    15_000,
    '刷新分享密钥超时，请检查 Mesh 连接状态后重试',
  )
  if (!response.ok) throw new Error(await readError(response, '刷新分享密钥失败'))
  const body = (await response.json()) as Row
  const parsed = parseComputeShareRecord(body.record)
  if (!parsed) throw new Error('刷新分享密钥返回数据无效')
  return parsed
}

export async function deleteComputeShareRecord(id: string): Promise<void> {
  const response = await fetchWithTimeout(
    apiUrl(`/api/compute-share/records/${encodeURIComponent(id)}`),
    {
      method: 'DELETE',
      headers: jsonHeaders,
    },
    10_000,
    '删除算力分享超时，请稍后重试',
  )
  if (!response.ok) throw new Error(await readError(response, '删除算力分享失败'))
}

export async function revokeComputeShare(): Promise<void> {
  const response = await fetch(apiUrl('/api/compute-share'), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '关闭算力分享失败'))
}


function parseProviderOAuthSummary(raw: unknown): LlmProviderOAuthSummary | undefined {
  if (!raw || typeof raw !== 'object') return undefined
  const row = raw as Row
  if (typeof row.connected !== 'boolean') return undefined
  return {
    connected: row.connected,
    vendor: typeof row.vendor === 'string' ? row.vendor : 'openai',
    accountEmail: typeof row.account_email === 'string' && row.account_email ? row.account_email : undefined,
    accountName: typeof row.account_name === 'string' && row.account_name ? row.account_name : undefined,
    hasDirectUsage: row.has_direct_usage === true,
    expiresAt: typeof row.expires_at === 'string' && row.expires_at ? row.expires_at : undefined,
    needsReauth: row.needs_reauth === true,
  }
}

function parseLlmProviderView(row: Row, fallback?: Partial<LlmProviderInput>): LlmProviderView | null {
  const id = typeof row.id === 'string' && row.id ? row.id : fallback?.id ?? ''
  if (!id) return null
  const hasApiKey = row.has_api_key === true
  const oauth = parseProviderOAuthSummary(row.oauth)
  const rawMode = typeof row.auth_mode === 'string' ? row.auth_mode : ''
  const authMode: LlmProviderAuthMode =
    rawMode === 'api_key' || rawMode === 'oauth' || rawMode === 'none'
      ? rawMode
      : hasApiKey
        ? 'api_key'
        : oauth?.connected
          ? 'oauth'
          : 'none'
  return {
    id,
    vendor: typeof row.vendor === 'string' ? row.vendor : fallback?.vendor ?? '',
    baseUrl: typeof row.base_url === 'string' ? row.base_url : fallback?.base_url ?? '',
    hasApiKey,
    authMode,
    oauth,
    defaultProtocol: parseLlmProtocol(row.default_protocol ?? fallback?.default_protocol),
    enabled: row.enabled !== false,
    builtin: row.builtin === true || isOfficialProviderId(id),
  }
}

export async function listLlmProviders(): Promise<LlmProviderView[]> {
  const response = await fetch(apiUrl('/api/llm/providers'), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '模型渠道列表没有读到'))
  const body = (await response.json()) as Row
  const list = Array.isArray(body.providers) ? body.providers : []
  return list.flatMap((item) => {
    if (!item || typeof item !== 'object') return []
    const parsed = parseLlmProviderView(item as Row)
    return parsed ? [parsed] : []
  })
}

export async function upsertLlmProvider(input: LlmProviderInput): Promise<LlmProviderView> {
  const response = await fetch(apiUrl('/api/llm/providers'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) throw new Error(await readError(response, '保存渠道失败'))
  const body = (await response.json()) as Row
  const row = (body.provider ?? body) as Row
  return (
    parseLlmProviderView(row, input) ?? {
      id: input.id,
      vendor: input.vendor,
      baseUrl: input.base_url,
      hasApiKey: Boolean(input.api_key),
      authMode: input.api_key ? 'api_key' : 'none',
      defaultProtocol: input.default_protocol,
      enabled: input.enabled,
      builtin: isOfficialProviderId(input.id),
    }
  )
}

export async function setLlmProviderEnabled(
  id: string,
  enabled: boolean,
): Promise<LlmProviderView> {
  const response = await fetch(
    apiUrl(`/api/llm/providers/${encodeURIComponent(id)}/enabled`),
    {
      method: 'PATCH',
      headers: { ...jsonHeaders, 'content-type': 'application/json' },
      body: JSON.stringify({ enabled }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '切换渠道状态失败'))
  const body = (await response.json()) as Row
  const row = (body.provider ?? body) as Row
  return (
    parseLlmProviderView(row, { id, enabled }) ?? {
      id,
      vendor: '',
      baseUrl: '',
      hasApiKey: false,
      authMode: 'none',
      defaultProtocol: 'openai_chat',
      enabled,
      builtin: isOfficialProviderId(id),
    }
  )
}

export async function startOpenAiOAuth(input?: {
  provider_id?: string
  base_url?: string
  default_protocol?: LlmProtocol
  enabled?: boolean
}): Promise<StartOpenAiOAuthResult> {
  const response = await fetch(apiUrl('/api/llm/providers/oauth/openai/start'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input ?? {}),
  })
  if (!response.ok) throw new Error(await readError(response, '发起 OpenAI 登录失败'))
  const body = (await response.json()) as Row
  return {
    flowId: typeof body.flow_id === 'string' ? body.flow_id : '',
    providerId: typeof body.provider_id === 'string' ? body.provider_id : 'openai',
    authorizeUrl: typeof body.authorize_url === 'string' ? body.authorize_url : '',
    redirectUri: typeof body.redirect_uri === 'string' ? body.redirect_uri : '',
    expiresInSecs: typeof body.expires_in_secs === 'number' ? body.expires_in_secs : 300,
  }
}

function parseOpenAiOAuthStatus(body: Row): OpenAiOAuthStatusReport {
  const rawStatus = typeof body.status === 'string' ? body.status : 'failed'
  const status: OpenAiOAuthFlowStatus =
    rawStatus === 'pending' ||
    rawStatus === 'succeeded' ||
    rawStatus === 'failed' ||
    rawStatus === 'expired' ||
    rawStatus === 'cancelled'
      ? rawStatus
      : 'failed'
  return {
    flowId: typeof body.flow_id === 'string' ? body.flow_id : '',
    providerId: typeof body.provider_id === 'string' ? body.provider_id : 'openai',
    status,
    error: typeof body.error === 'string' ? body.error : '',
    oauth: parseProviderOAuthSummary(body.oauth),
    provider:
      body.provider && typeof body.provider === 'object'
        ? parseLlmProviderView(body.provider as Row) ?? undefined
        : undefined,
  }
}

export async function getOpenAiOAuthStatus(flowId: string): Promise<OpenAiOAuthStatusReport> {
  const response = await fetch(
    apiUrl(`/api/llm/providers/oauth/openai/status/${encodeURIComponent(flowId)}`),
    {
      headers: jsonHeaders,
      cache: 'no-store',
    },
  )
  if (!response.ok) throw new Error(await readError(response, '查询 OpenAI 登录状态失败'))
  return parseOpenAiOAuthStatus((await response.json()) as Row)
}

export async function completeOpenAiOAuth(
  flowId: string,
  callbackUrl: string,
): Promise<OpenAiOAuthStatusReport> {
  const response = await fetch(apiUrl('/api/llm/providers/oauth/openai/complete'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ flow_id: flowId, callback_url: callbackUrl }),
  })
  if (!response.ok) throw new Error(await readError(response, '提交 OpenAI 回调链接失败'))
  return parseOpenAiOAuthStatus((await response.json()) as Row)
}

export async function cancelOpenAiOAuth(flowId: string): Promise<void> {
  await fetch(apiUrl(`/api/llm/providers/oauth/openai/cancel/${encodeURIComponent(flowId)}`), {
    method: 'POST',
    headers: jsonHeaders,
  }).catch(() => {})
}

export async function logoutProviderOAuth(
  providerId: string,
): Promise<{ loggedOut: boolean; provider?: LlmProviderView }> {
  const response = await fetch(
    apiUrl(`/api/llm/providers/${encodeURIComponent(providerId)}/oauth/logout`),
    {
      method: 'POST',
      headers: jsonHeaders,
    },
  )
  if (!response.ok) throw new Error(await readError(response, '退出 OpenAI 登录失败'))
  const body = (await response.json()) as Row
  return {
    loggedOut: body.logged_out === true,
    provider:
      body.provider && typeof body.provider === 'object'
        ? parseLlmProviderView(body.provider as Row) ?? undefined
        : undefined,
  }
}

export async function deleteLlmProvider(id: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/llm/providers/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok && response.status !== 404) {
    throw new Error(await readError(response, '删除渠道失败'))
  }
}

export async function scanLlmProviders(): Promise<{ discoveredCount: number; modelIds: string[] }> {
  const response = await fetch(apiUrl('/api/llm/providers/scan'), {
    method: 'POST',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '扫描模型失败'))
  const body = (await response.json()) as Row
  const modelIds = Array.isArray(body.model_ids)
    ? body.model_ids.filter((m): m is string => typeof m === 'string')
    : []
  return {
    discoveredCount:
      typeof body.discovered_count === 'number' ? body.discovered_count : modelIds.length,
    modelIds,
  }
}

export async function probeLlmProvider(input: LlmProviderProbeInput): Promise<LlmProviderScanReport> {
  const response = await fetch(apiUrl('/api/llm/providers/probe'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) throw new Error(await readError(response, '扫描渠道模型失败'))
  const body = (await response.json()) as Row
  const modelIds = Array.isArray(body.model_ids)
    ? body.model_ids.filter((m): m is string => typeof m === 'string')
    : []
  return {
    ok: body.ok === true,
    url: typeof body.url === 'string' ? body.url : '',
    statusCode: typeof body.status_code === 'number' ? body.status_code : null,
    latencyMs: typeof body.latency_ms === 'number' ? body.latency_ms : 0,
    discoveredCount:
      typeof body.discovered_count === 'number' ? body.discovered_count : modelIds.length,
    modelIds,
    error: typeof body.error === 'string' ? body.error : '',
  }
}

export async function testLlmProvider(
  input: LlmProviderProbeInput & { model?: string },
): Promise<LlmProviderTestReport> {
  const response = await fetch(apiUrl('/api/llm/providers/test'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) throw new Error(await readError(response, '测试渠道失败'))
  const body = (await response.json()) as Row
  const discoveredModels = Array.isArray(body.discovered_models)
    ? body.discovered_models.filter((m): m is string => typeof m === 'string')
    : []
  return {
    ok: body.ok === true,
    protocol: parseLlmProtocol(body.protocol),
    endpointUrl: typeof body.endpoint_url === 'string' ? body.endpoint_url : '',
    model: typeof body.model === 'string' ? body.model : '',
    statusCode: typeof body.status_code === 'number' ? body.status_code : null,
    latencyMs: typeof body.latency_ms === 'number' ? body.latency_ms : 0,
    replyPreview: typeof body.reply_preview === 'string' ? body.reply_preview : '',
    discoveredModels,
    error: typeof body.error === 'string' ? body.error : '',
  }
}

export async function listLlmModels(): Promise<{ defaultModel: string; models: LlmModelConfig[] }> {
  const response = await fetch(apiUrl('/api/llm/models'), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '模型路由没有读到'))
  const body = (await response.json()) as Row
  const raw = Array.isArray(body.models) ? body.models : []
  const models: LlmModelConfig[] = raw.flatMap((item) => {
    if (!item || typeof item !== 'object') return []
    const row = item as Row
    const id = typeof row.id === 'string' ? row.id : ''
    if (!id) return []
    return [
      {
        id,
        providerId: typeof row.provider_id === 'string' ? row.provider_id : '',
        upstreamModel: typeof row.upstream_model === 'string' ? row.upstream_model : id,
        protocol: parseLlmProtocol(row.protocol),
        endpointPath: typeof row.endpoint_path === 'string' ? row.endpoint_path : '',
        contextTokens: typeof row.context_tokens === 'number' ? row.context_tokens : 128000,
        enabled: row.enabled !== false,
      },
    ]
  })
  return {
    defaultModel: typeof body.default_model === 'string' ? body.default_model : '',
    models,
  }
}

export async function upsertLlmModel(input: {
  id: string
  provider_id: string
  upstream_model: string
  protocol: LlmProtocol
  endpoint_path?: string
  context_tokens: number
  enabled: boolean
}): Promise<void> {
  const response = await fetch(apiUrl('/api/llm/models'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({
      ...input,
      endpoint_path: input.endpoint_path?.trim() ? input.endpoint_path.trim() : null,
    }),
  })
  if (!response.ok) throw new Error(await readError(response, '保存模型路由失败'))
}

export async function deleteLlmModel(id: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/llm/models/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok && response.status !== 404) {
    throw new Error(await readError(response, '删除模型路由失败'))
  }
}

export type LlmModelGroup = {
  id: string
  name: string
  description: string
  members: string[]
  capability_tags: string[]
  fallback_policy: 'same_group_only' | 'allow_cross_group' | 'fallback_group'
  fallback_group: string
  enabled: boolean
}

export type LlmModelGroupInput = {
  id: string
  name: string
  description: string
  members: string[]
  capability_tags: string[]
  fallback_policy: LlmModelGroup['fallback_policy']
  fallback_group: string
  enabled: boolean
}

export async function listLlmModelGroups(): Promise<LlmModelGroup[]> {
  const response = await fetch(apiUrl('/api/llm/model-groups'), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '能力分组没有读到'))
  const body = (await response.json()) as Row
  const raw = Array.isArray(body.groups) ? body.groups : []
  return raw.flatMap((item) => {
    if (!item || typeof item !== 'object') return []
    const row = item as Row
    const id = typeof row.id === 'string' ? row.id : ''
    if (!id) return []
    const policyRaw = typeof row.fallback_policy === 'string' ? row.fallback_policy : ''
    const policy: LlmModelGroup['fallback_policy'] =
      policyRaw === 'allow_cross_group' || policyRaw === 'fallback_group' ? policyRaw : 'same_group_only'
    return [
      {
        id,
        name: typeof row.name === 'string' ? row.name : id,
        description: typeof row.description === 'string' ? row.description : '',
        members: Array.isArray(row.members)
          ? row.members.filter((m): m is string => typeof m === 'string')
          : [],
        capability_tags: Array.isArray(row.capability_tags)
          ? row.capability_tags.filter((t): t is string => typeof t === 'string')
          : [],
        fallback_policy: policy,
        fallback_group: typeof row.fallback_group === 'string' ? row.fallback_group : '',
        enabled: row.enabled !== false,
      },
    ]
  })
}

export async function upsertLlmModelGroup(input: LlmModelGroupInput): Promise<void> {
  const response = await fetch(apiUrl('/api/llm/model-groups'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(input),
  })
  if (!response.ok) throw new Error(await readError(response, '保存能力分组失败'))
}

export async function deleteLlmModelGroup(id: string): Promise<void> {
  const response = await fetch(apiUrl(`/api/llm/model-groups/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: jsonHeaders,
  })
  if (!response.ok && response.status !== 404) {
    throw new Error(await readError(response, '删除能力分组失败'))
  }
}

