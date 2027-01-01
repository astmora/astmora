import {
  Activity,
  Check,
  Coins,
  Copy,
  Edit3,
  Eye,
  Gauge,
  GitBranch,
  KeyRound,
  Plus,
  Power,
  RefreshCw,
  Save,
  Search,
  Server,
  Settings2,
  Sparkles,
  Trash2,
  Upload,
  X,
  Zap,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useState } from 'react'

import {
  adminApi,
  type AdminGatewayLogsResponse,
  type AdminGatewayQuotasResponse,
  type AdminGatewayStatus,
  type EmbeddedGatewayPricing,
  type EmbeddedModelRoute,
  type EmbeddedUpstreamInput,
  type EmbeddedUpstreamView,
  type GatewayApiKeyItem,
  type GatewayRequestDetail,
  type GatewayUpstreamTestResult,
} from '../api'
import { Badge } from './ui'

type SubTab = 'providers' | 'models' | 'keys' | 'quotas' | 'logs' | 'settings'

type UpstreamEditorDraft = {
  isNew: boolean
  previousName?: string
  name: string
  base_url: string
  generic_url: string
  responses_url: string
  anthropic_url: string
  api_key: string
  api_key_masked: string
  models_text: string
  exclude_models_text: string
  models_path: string
  auth_mode: string
  protocol: string
  header_profile: string
  priority: number
  first_byte_timeout_ms: number
  cooldown_ms: number
  credential: string
  credential_account: string
  lock_models: boolean
  exclusive: boolean
  enabled: boolean
  quota_provider: string
  quota_url: string
}

function emptyDraft(nextPriority = 100): UpstreamEditorDraft {
  return {
    isNew: true,
    name: '',
    base_url: '',
    generic_url: '',
    responses_url: '',
    anthropic_url: '',
    api_key: '',
    api_key_masked: '',
    models_text: '',
    exclude_models_text: '',
    models_path: '',
    auth_mode: 'bearer',
    protocol: '',
    header_profile: 'none',
    priority: nextPriority,
    first_byte_timeout_ms: 15000,
    cooldown_ms: 30000,
    credential: '',
    credential_account: '',
    lock_models: false,
    exclusive: false,
    enabled: true,
    quota_provider: '',
    quota_url: '',
  }
}

function fromView(u: EmbeddedUpstreamView): UpstreamEditorDraft {
  return {
    isNew: false,
    previousName: u.name,
    name: u.name,
    base_url: u.base_url || '',
    generic_url: u.generic_url || '',
    responses_url: u.responses_url || '',
    anthropic_url: u.anthropic_url || '',
    api_key: '',
    api_key_masked: u.api_key_masked || '',
    models_text: (u.models || []).join('\n'),
    exclude_models_text: (u.exclude_models || []).join('\n'),
    models_path: u.models_path || '',
    auth_mode: u.auth_mode || 'bearer',
    protocol: u.protocol || '',
    header_profile: u.header_profile || 'none',
    priority: u.priority ?? 100,
    first_byte_timeout_ms: u.first_byte_timeout_ms ?? 15000,
    cooldown_ms: u.cooldown_ms ?? 30000,
    credential: u.credential || '',
    credential_account: u.credential_account || '',
    lock_models: Boolean(u.lock_models),
    exclusive: Boolean(u.exclusive),
    enabled: u.enabled !== false,
    quota_provider: u.quota?.provider || '',
    quota_url: u.quota?.quota_url || '',
  }
}

function viewToInput(u: EmbeddedUpstreamView): EmbeddedUpstreamInput {
  return {
    name: u.name,
    previous_name: u.name,
    base_url: u.base_url,
    generic_url: u.generic_url || '',
    responses_url: u.responses_url || '',
    anthropic_url: u.anthropic_url || '',
    api_key: '',
    models: u.models || [],
    exclude_models: u.exclude_models || [],
    models_path: u.models_path || null,
    auth_mode: u.auth_mode || 'bearer',
    protocol: u.protocol || null,
    header_profile: u.header_profile || 'none',
    priority: u.priority ?? 100,
    first_byte_timeout_ms: u.first_byte_timeout_ms ?? 15000,
    cooldown_ms: u.cooldown_ms ?? 30000,
    credential: u.credential ?? null,
    credential_account: u.credential_account ?? null,
    lock_models: Boolean(u.lock_models),
    exclusive: Boolean(u.exclusive),
    enabled: u.enabled !== false,
    quota: u.quota ?? null,
  }
}

function draftToInput(d: UpstreamEditorDraft): EmbeddedUpstreamInput {
  const models = d.models_text
    .split(/[\n,]/)
    .map((s) => s.trim())
    .filter(Boolean)
  const exclude_models = d.exclude_models_text
    .split(/[\n,]/)
    .map((s) => s.trim())
    .filter(Boolean)
  const quotaProvider = d.quota_provider.trim()
  const quotaUrl = d.quota_url.trim()
  return {
    name: d.name.trim(),
    previous_name: d.previousName,
    base_url: d.base_url.trim() || d.generic_url.trim() || d.anthropic_url.trim() || d.responses_url.trim(),
    generic_url: d.generic_url.trim(),
    responses_url: d.responses_url.trim(),
    anthropic_url: d.anthropic_url.trim(),
    api_key: d.api_key.trim(),
    models,
    exclude_models,
    models_path: d.models_path.trim() || null,
    auth_mode: d.auth_mode || 'bearer',
    protocol: d.protocol ? d.protocol : null,
    header_profile: d.header_profile || 'none',
    priority: Number(d.priority) || 100,
    first_byte_timeout_ms: Number(d.first_byte_timeout_ms) || 15000,
    cooldown_ms: Number(d.cooldown_ms) || 30000,
    credential: d.credential.trim() || '',
    credential_account: d.credential_account.trim() || '',
    lock_models: d.lock_models,
    exclusive: d.exclusive,
    enabled: d.enabled,
    quota:
      quotaProvider || quotaUrl
        ? {
            provider: quotaProvider || null,
            quota_url: quotaUrl || null,
          }
        : null,
  }
}

export function GatewayPanel({
  adminKey,
  gatewayStatus,
  busy,
  onSaveGateway,
  onSaveEmbeddedGateway,
  onScanEmbeddedModels,
  onImportGatewayYaml,
  onRefresh,
  onNotify,
}: {
  adminKey: string
  gatewayStatus: AdminGatewayStatus | null
  busy: boolean
  onSaveGateway: (patch: {
    mode?: 'embedded' | 'external'
    enabled?: boolean
    router_url?: string
    router_public_url?: string
    router_admin_token?: string
    internal_token?: string
    default_model?: string
    models?: string[]
  }) => Promise<void>
  onSaveEmbeddedGateway: (payload: {
    upstreams?: EmbeddedUpstreamInput[]
    pricing?: EmbeddedGatewayPricing
    scan_after_save?: boolean
  }) => Promise<void>
  onScanEmbeddedModels: () => Promise<void>
  onImportGatewayYaml: (payload: {
    yaml: string
    merge: boolean
    scan_after_import: boolean
  }) => Promise<void>
  onRefresh: () => Promise<void>
  onNotify: (msg: string, isError?: boolean) => void
}) {
  const [subTab, setSubTab] = useState<SubTab>('providers')
  const [copiedKey, setCopiedKey] = useState<string>('')

  // Providers state
  const [editor, setEditor] = useState<UpstreamEditorDraft | null>(null)
  const [probing, setProbing] = useState(false)
  const [togglingName, setTogglingName] = useState<string>('')
  const [testingNames, setTestingNames] = useState<Record<string, boolean>>({})
  const [testResults, setTestResults] = useState<Record<string, GatewayUpstreamTestResult>>({})
  const [importYamlOpen, setImportYamlOpen] = useState(false)
  const [importYamlText, setImportYamlText] = useState('')
  const [importYamlMerge, setImportYamlMerge] = useState(true)

  // Models & Routes & Pricing state
  const [modelSearch, setModelSearch] = useState('')
  const [providerFilter, setProviderFilter] = useState('')
  const [routeEditor, setRouteEditor] = useState<{
    model: string
    strategy: 'failover' | 'round_robin'
    hops: Array<{ upstream: string; model: string }>
  } | null>(null)
  const [pricingDraft, setPricingDraft] = useState<EmbeddedGatewayPricing>({
    default_input_credits_per_1k: 1,
    default_output_credits_per_1k: 2,
    web_search_credits: 100,
    model_pricing: [],
  })

  // Keys state
  const [keys, setKeys] = useState<GatewayApiKeyItem[]>([])
  const [keysLoading, setKeysLoading] = useState(false)
  const [createKeyOpen, setCreateKeyOpen] = useState(false)
  const [newKeyName, setNewKeyName] = useState('')
  const [newKeyDailyReq, setNewKeyDailyReq] = useState('')
  const [newKeyMonthlyTok, setNewKeyMonthlyTok] = useState('')

  // Quotas state
  const [quotas, setQuotas] = useState<AdminGatewayQuotasResponse | null>(null)
  const [quotasLoading, setQuotasLoading] = useState(false)

  // Logs state
  const [logsResp, setLogsResp] = useState<AdminGatewayLogsResponse | null>(null)
  const [logsLoading, setLogsLoading] = useState(false)
  const [logsHours, setLogsHours] = useState<number>(24)
  const [logDetail, setLogDetail] = useState<GatewayRequestDetail | null>(null)

  // Settings state
  const [gwMode, setGwMode] = useState<'embedded' | 'external'>(
    gatewayStatus?.mode ?? 'embedded',
  )
  const [gwEnabled, setGwEnabled] = useState<boolean>(gatewayStatus?.config.enabled ?? true)
  const [gwRouterUrl, setGwRouterUrl] = useState<string>(gatewayStatus?.config.router_url ?? '')
  const [gwPublicUrl, setGwPublicUrl] = useState<string>(
    gatewayStatus?.config.router_public_url ?? '',
  )
  const [gwAdminToken, setGwAdminToken] = useState<string>('')
  const [gwInternalToken, setGwInternalToken] = useState<string>('')
  const [gwDefaultModel, setGwDefaultModel] = useState<string>(
    gatewayStatus?.config.default_model ?? '',
  )
  const [gwModelsCsv, setGwModelsCsv] = useState<string>(
    (gatewayStatus?.config.models ?? []).join(', '),
  )
  const [alertWebhook, setAlertWebhook] = useState<string>(
    gatewayStatus?.embedded?.alert_webhook ?? '',
  )
  const [alertTesting, setAlertTesting] = useState(false)
  const [alertSaving, setAlertSaving] = useState(false)

  useEffect(() => {
    if (!gatewayStatus) return
    setGwMode(gatewayStatus.mode || 'embedded')
    setGwEnabled(gatewayStatus.config.enabled)
    setGwRouterUrl(gatewayStatus.config.router_url || '')
    setGwPublicUrl(gatewayStatus.config.router_public_url || '')
    setGwDefaultModel(gatewayStatus.config.default_model || '')
    setGwModelsCsv((gatewayStatus.config.models || []).join(', '))
    setAlertWebhook(gatewayStatus.embedded?.alert_webhook || '')
    if (gatewayStatus.embedded?.pricing) {
      setPricingDraft({
        default_input_credits_per_1k: gatewayStatus.embedded.pricing.default_input_credits_per_1k,
        default_output_credits_per_1k: gatewayStatus.embedded.pricing.default_output_credits_per_1k,
        web_search_credits: gatewayStatus.embedded.pricing.web_search_credits,
        model_pricing: [...(gatewayStatus.embedded.pricing.model_pricing || [])],
      })
    }
  }, [gatewayStatus])

  const upstreams = useMemo(
    () => gatewayStatus?.embedded?.upstreams ?? [],
    [gatewayStatus],
  )
  const modelCatalog = useMemo(() => {
    if (gatewayStatus?.embedded?.model_catalog?.length) {
      return gatewayStatus.embedded.model_catalog
    }
    return (gatewayStatus?.embedded?.models ?? []).map((id) => ({ id, provider: '-' }))
  }, [gatewayStatus])
  const availableModelsSet = useMemo(
    () => new Set(gatewayStatus?.embedded?.models ?? []),
    [gatewayStatus],
  )
  const modelRoutesMap = useMemo(() => {
    const map = new Map<string, EmbeddedModelRoute>()
    for (const r of gatewayStatus?.embedded?.model_routes ?? []) {
      map.set(r.public_model, r)
    }
    return map
  }, [gatewayStatus])

  const loadKeys = useCallback(async () => {
    setKeysLoading(true)
    try {
      const res = await adminApi<{ keys: GatewayApiKeyItem[] }>(
        adminKey,
        '/api/v1/admin/gateway/keys',
      )
      setKeys(res.keys || [])
    } catch (e) {
      onNotify(`加载 API Keys 失败：${e instanceof Error ? e.message : String(e)}`, true)
    } finally {
      setKeysLoading(false)
    }
  }, [adminKey, onNotify])

  const loadQuotas = useCallback(
    async (force = false) => {
      setQuotasLoading(true)
      try {
        const res = await adminApi<AdminGatewayQuotasResponse>(
          adminKey,
          `/api/v1/admin/gateway/quotas${force ? '?refresh=1' : ''}`,
        )
        setQuotas(res)
      } catch (e) {
        onNotify(`查询上游额度失败：${e instanceof Error ? e.message : String(e)}`, true)
      } finally {
        setQuotasLoading(false)
      }
    },
    [adminKey, onNotify],
  )

  const loadLogs = useCallback(
    async (hours = logsHours, beforeId?: number) => {
      setLogsLoading(true)
      try {
        const qs = new URLSearchParams({ limit: '50' })
        if (hours > 0) qs.set('hours', String(hours))
        if (beforeId) qs.set('before_id', String(beforeId))
        const res = await adminApi<AdminGatewayLogsResponse>(
          adminKey,
          `/api/v1/admin/gateway/logs?${qs.toString()}`,
        )
        if (beforeId && logsResp) {
          setLogsResp({
            ...res,
            requests: [...logsResp.requests, ...res.requests],
          })
        } else {
          setLogsResp(res)
        }
      } catch (e) {
        onNotify(`加载网关日志失败：${e instanceof Error ? e.message : String(e)}`, true)
      } finally {
        setLogsLoading(false)
      }
    },
    [adminKey, logsHours, logsResp, onNotify],
  )

  useEffect(() => {
    if (subTab === 'keys') void loadKeys()
    if (subTab === 'quotas' && !quotas) void loadQuotas(false)
    if (subTab === 'logs' && !logsResp) void loadLogs(logsHours)
  }, [subTab]) // eslint-disable-line react-hooks/exhaustive-deps

  const copyText = (txt: string, tag: string) => {
    void navigator.clipboard.writeText(txt)
    setCopiedKey(tag)
    onNotify('已复制到剪贴板')
    setTimeout(() => setCopiedKey((c) => (c === tag ? '' : c)), 1800)
  }

  const handleSaveEditor = async () => {
    if (!editor) return
    const input = draftToInput(editor)
    if (!input.name || !input.base_url) {
      onNotify('渠道名称和地址不能为空', true)
      return
    }
    const existingInputs = upstreams.map(viewToInput)
    const nextList = editor.isNew
      ? [...existingInputs, input]
      : existingInputs.map((item) => (item.name === editor.previousName ? input : item))
    await onSaveEmbeddedGateway({ upstreams: nextList, scan_after_save: false })
    setEditor(null)
  }

  const handleDeleteUpstream = async (name: string) => {
    const nextList = upstreams.filter((u) => u.name !== name).map(viewToInput)
    await onSaveEmbeddedGateway({ upstreams: nextList, scan_after_save: false })
  }

  const handleToggleUpstream = async (name: string, nextEnabled: boolean) => {
    setTogglingName(name)
    try {
      await adminApi(
        adminKey,
        `/api/v1/admin/gateway/upstreams/${encodeURIComponent(name)}/toggle`,
        { method: 'POST', body: JSON.stringify({ enabled: nextEnabled }) },
      )
      onNotify(nextEnabled ? `已启用渠道「${name}」并重置健康状态` : `已停用渠道「${name}」，其独占模型已自动排除`)
      await onRefresh()
    } catch (e) {
      onNotify(`切换状态失败：${e instanceof Error ? e.message : String(e)}`, true)
    } finally {
      setTogglingName('')
    }
  }

  const handleTestUpstream = async (name: string, silent = false) => {
    setTestingNames((prev) => ({ ...prev, [name]: true }))
    try {
      const res = await adminApi<GatewayUpstreamTestResult>(
        adminKey,
        `/api/v1/admin/gateway/upstreams/${encodeURIComponent(name)}/test`,
        { method: 'POST', body: JSON.stringify({}) },
      )
      setTestResults((prev) => ({ ...prev, [name]: res }))
      if (!silent) {
        if (res.ok) {
          onNotify(`渠道「${name}」测活成功（${res.model} · ${res.latency_ms}ms）`)
        } else {
          onNotify(
            `渠道「${name}」测活异常${res.held ? '（已自动熔断排除）' : ''}：${res.error || `HTTP ${res.status}`}`,
            true,
          )
        }
      }
      await onRefresh()
      return res
    } catch (e) {
      if (!silent) {
        onNotify(`测活失败：${e instanceof Error ? e.message : String(e)}`, true)
      }
      return null
    } finally {
      setTestingNames((prev) => ({ ...prev, [name]: false }))
    }
  }

  const handleTestAllUpstreams = async () => {
    const enabledList = upstreams.filter((u) => u.enabled !== false)
    if (enabledList.length === 0) return
    onNotify(`开始并发测活 ${enabledList.length} 条已启用渠道...`)
    const results = await Promise.all(enabledList.map((u) => handleTestUpstream(u.name, true)))
    const okCount = results.filter((r) => r?.ok).length
    const failCount = results.filter((r) => r && !r.ok).length
    onNotify(
      `全部测活完成：${okCount} 条正常，${failCount} 条异常${failCount > 0 ? '（熔断渠道已自动从客户端隐藏）' : ''}`,
      failCount > 0,
    )
  }

  const handleProbeModels = async () => {
    if (!editor) return
    setProbing(true)
    try {
      const input = draftToInput(editor)
      const res = await adminApi<{ models: string[] }>(
        adminKey,
        '/api/v1/admin/gateway/upstreams/probe-models',
        { method: 'POST', body: JSON.stringify(input) },
      )
      setEditor({ ...editor, models_text: (res.models || []).join('\n') })
      onNotify(`探测成功，发现 ${(res.models || []).length} 个模型`)
    } catch (e) {
      onNotify(`探测失败：${e instanceof Error ? e.message : String(e)}`, true)
    } finally {
      setProbing(false)
    }
  }

  const handleSaveRoute = async () => {
    if (!routeEditor) return
    try {
      await adminApi(
        adminKey,
        `/api/v1/admin/gateway/routes/${encodeURIComponent(routeEditor.model)}`,
        {
          method: 'PUT',
          body: JSON.stringify({
            strategy: routeEditor.strategy,
            hops: routeEditor.hops.filter((h) => h.upstream.trim()),
          }),
        },
      )
      onNotify(`已保存模型「${routeEditor.model}」路由链路`)
      setRouteEditor(null)
      await onRefresh()
    } catch (e) {
      onNotify(`保存路由失败：${e instanceof Error ? e.message : String(e)}`, true)
    }
  }

  const handleCreateKey = async () => {
    if (!newKeyName.trim()) {
      onNotify('请输入 Key 名称', true)
      return
    }
    try {
      const res = await adminApi<{ plaintext: string }>(adminKey, '/api/v1/admin/gateway/keys', {
        method: 'POST',
        body: JSON.stringify({
          name: newKeyName.trim(),
          daily_limit: Number(newKeyDailyReq) > 0 ? Number(newKeyDailyReq) : null,
          monthly_token_limit: Number(newKeyMonthlyTok) > 0 ? Number(newKeyMonthlyTok) : null,
        }),
      })
      setCreateKeyOpen(false)
      setNewKeyName('')
      setNewKeyDailyReq('')
      setNewKeyMonthlyTok('')
      if (res.plaintext) copyText(res.plaintext, 'new-key')
      onNotify('已创建 API Key 并自动复制到剪贴板')
      await loadKeys()
    } catch (e) {
      onNotify(`创建 Key 失败：${e instanceof Error ? e.message : String(e)}`, true)
    }
  }

  const handleRevokeKey = async (id: number) => {
    try {
      await adminApi(adminKey, `/api/v1/admin/gateway/keys/${id}`, { method: 'DELETE' })
      onNotify('已吊销该 API Key')
      await loadKeys()
    } catch (e) {
      onNotify(`吊销失败：${e instanceof Error ? e.message : String(e)}`, true)
    }
  }

  const filteredModels = useMemo(() => {
    const q = modelSearch.trim().toLowerCase()
    return modelCatalog.filter((m) => {
      if (providerFilter && m.provider !== providerFilter) return false
      if (q && !m.id.toLowerCase().includes(q) && !m.provider.toLowerCase().includes(q)) return false
      return true
    })
  }, [modelCatalog, modelSearch, providerFilter])

  const endpointBase = `${gatewayStatus?.public_endpoint || window.location.origin}/v1`

  const subTabs: Array<{ id: SubTab; label: string; icon: typeof Server; count?: number }> = [
    { id: 'providers', label: '渠道管理', icon: Server, count: upstreams.length },
    { id: 'models', label: '模型路由与定价', icon: GitBranch, count: modelCatalog.length },
    { id: 'keys', label: 'API Keys', icon: KeyRound, count: keys.length || undefined },
    { id: 'quotas', label: '上游额度', icon: Gauge },
    { id: 'logs', label: '调用日志与统计', icon: Activity },
    { id: 'settings', label: '网关设置', icon: Settings2 },
  ]

  return (
    <div className="space-y-4">
      {/* Top Gateway Summary Bar */}
      <div className="rounded-xl border border-line bg-elevated px-4 py-3 shadow-[var(--shadow-card)]">
        <div className="flex flex-wrap items-center justify-between gap-2.5">
          <div className="flex flex-wrap items-center gap-2.5">
            <Sparkles className="size-4 text-brand-text" />
            <h2 className="text-sm font-semibold text-fg">Astmora Hub 原生 AI 模型网关</h2>
            <Badge
              tone={gatewayStatus?.active && gatewayStatus.router_reachable ? 'jade' : 'amber'}
              dot={gatewayStatus?.active && gatewayStatus.router_reachable ? 'on' : 'off'}
            >
              {gatewayStatus?.active
                ? gatewayStatus.mode === 'embedded'
                  ? '内置同进程运行中'
                  : '外部 Router 已连通'
                : '未激活'}
            </Badge>
            <button
              type="button"
              onClick={() => copyText(endpointBase, 'endpoint')}
              className="inline-flex items-center gap-1.5 rounded-lg border border-line bg-bg px-2.5 py-1 font-mono text-[11px] text-fg-secondary transition-colors hover:border-line-strong hover:text-fg"
              title="复制客户端推理端点"
            >
              <span>{endpointBase}</span>
              {copiedKey === 'endpoint' ? (
                <Check className="size-3 text-emerald-500" />
              ) : (
                <Copy className="size-3" />
              )}
            </button>
          </div>
          <div className="flex flex-wrap items-center gap-1.5 text-xs">
            <Badge tone="sky">渠道 {upstreams.length}</Badge>
            <Badge tone="jade">模型 {modelCatalog.length}</Badge>
            <Badge tone="neutral">已发账号 Key {gatewayStatus?.provisioned_accounts ?? 0}</Badge>
          </div>
        </div>

        {/* Sub-tabs */}
        <div className="mt-3 flex flex-wrap gap-1 border-t border-line pt-2.5">
          {subTabs.map((t) => {
            const Icon = t.icon
            const active = subTab === t.id
            return (
              <button
                key={t.id}
                type="button"
                onClick={() => setSubTab(t.id)}
                className={`inline-flex h-8 items-center gap-1.5 rounded-lg border px-3 text-xs font-medium transition-colors ${
                  active
                    ? 'border-[var(--accent-border)] bg-[var(--accent-soft)] text-brand-text'
                    : 'border-transparent bg-transparent text-fg-secondary hover:bg-subtle/70 hover:text-fg'
                }`}
              >
                <Icon className="size-3.5" />
                <span>{t.label}</span>
                {t.count !== undefined && (
                  <span
                    className={`rounded-full px-1.5 py-0.5 font-mono text-[10px] tabular-nums ${
                      active ? 'bg-brand/20 text-brand-text' : 'bg-subtle text-fg-secondary'
                    }`}
                  >
                    {t.count}
                  </span>
                )}
              </button>
            )
          })}
        </div>
      </div>

      {/* Sub-tab 1: Providers / Upstreams */}
      {subTab === 'providers' && (
        <div className="overflow-hidden rounded-2xl border border-line bg-elevated shadow-[var(--shadow-card)]">
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line px-5 py-3.5">
            <div>
              <h3 className="text-sm font-semibold text-fg">上游供应商渠道管理</h3>
              <p className="mt-0.5 text-[11.5px] text-fg-muted">
                支持 OpenAI Chat / Responses / Anthropic Messages 三协议独立地址与自动互转、OAuth 凭证、故障转移和联网搜索聚合（MiniMax / GLM）。
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                onClick={() => setImportYamlOpen(true)}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-bg px-3 text-xs font-medium text-fg hover:border-line-strong"
              >
                <Upload className="size-3.5" />
                <span>导入 config.yaml</span>
              </button>
              <button
                type="button"
                disabled={busy || upstreams.length === 0 || Object.values(testingNames).some(Boolean)}
                onClick={() => void handleTestAllUpstreams()}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-bg px-3 text-xs font-medium text-fg hover:border-line-strong disabled:opacity-50"
              >
                <Zap className="size-3.5 text-amber-500" />
                <span>全部测活</span>
              </button>
              <button
                type="button"
                disabled={busy || upstreams.length === 0}
                onClick={() => void onScanEmbeddedModels()}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-bg px-3 text-xs font-medium text-fg hover:border-line-strong disabled:opacity-50"
              >
                <RefreshCw className="size-3.5" />
                <span>扫描全部模型</span>
              </button>
              <button
                type="button"
                onClick={() => setEditor(emptyDraft((upstreams.length + 1) * 10))}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-white hover:opacity-95"
              >
                <Plus className="size-3.5" />
                <span>新增渠道</span>
              </button>
            </div>
          </div>

          {upstreams.length === 0 ? (
            <div className="px-6 py-10 text-center text-xs text-fg-muted">
              暂无上游渠道。点击右上角「新增渠道」或「导入 config.yaml」开始配置。
            </div>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full min-w-[880px] border-collapse text-left text-xs">
                <thead>
                  <tr className="border-b border-line bg-subtle/40 text-[11px] font-medium text-fg-muted">
                    <th className="px-4 py-3">渠道名 / 标签</th>
                    <th className="px-4 py-3">协议地址</th>
                    <th className="px-4 py-3">密钥 / 凭证</th>
                    <th className="px-4 py-3">模型数</th>
                    <th className="px-4 py-3">优先级</th>
                    <th className="px-4 py-3">状态</th>
                    <th className="px-4 py-3 text-right">操作</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-line">
                  {upstreams.map((u) => {
                    const isEnabled = u.enabled !== false
                    const probe = testResults[u.name]
                    const isTesting = Boolean(testingNames[u.name])
                    return (
                    <tr
                      key={u.name}
                      className={`hover:bg-subtle/30 ${!isEnabled ? 'opacity-60' : ''}`}
                    >
                      <td className="px-4 py-3">
                        <div className="font-mono font-semibold text-fg">{u.name}</div>
                        <div className="mt-1 flex flex-wrap gap-1">
                          {!isEnabled && <Badge tone="neutral">已停用</Badge>}
                          {u.auth_mode === 'api_key' && <Badge tone="neutral">x-api-key</Badge>}
                          {u.header_profile && u.header_profile !== 'none' && (
                            <Badge tone="sky">{u.header_profile}</Badge>
                          )}
                          {u.lock_models && <Badge tone="amber">锁定模型</Badge>}
                          {u.exclusive && <Badge tone="amber">独占</Badge>}
                          {(u.exclude_models?.length ?? 0) > 0 && (
                            <Badge tone="neutral">排除 {u.exclude_models!.length} 项</Badge>
                          )}
                        </div>
                      </td>
                      <td className="px-4 py-3 font-mono text-[11px] text-fg-secondary">
                        <div className="max-w-xs truncate" title={u.base_url}>
                          {u.base_url}
                        </div>
                        <div className="mt-0.5 flex flex-wrap gap-1 text-[10px] text-fg-muted">
                          {u.generic_url && <span>Chat</span>}
                          {u.responses_url && <span>Responses</span>}
                          {u.anthropic_url && <span>Anthropic</span>}
                        </div>
                      </td>
                      <td className="px-4 py-3 font-mono text-[11px] text-fg-muted">
                        {u.credential ? (
                          <span className="text-sky-500" title={u.credential}>
                            OAuth 凭证
                          </span>
                        ) : (
                          u.api_key_masked || '-'
                        )}
                      </td>
                      <td className="px-4 py-3 font-mono text-fg">{u.models.length}</td>
                      <td className="px-4 py-3 font-mono text-fg">{u.priority}</td>
                      <td className="px-4 py-3">
                        <div className="flex flex-col items-start gap-1">
                          {!isEnabled ? (
                            <Badge tone="neutral">已停用（已排除）</Badge>
                          ) : u.hold ? (
                            <Badge tone="rose">熔断 {u.hold_status}（已排除）</Badge>
                          ) : u.cooling ? (
                            <Badge tone="amber">冷却中（已排除）</Badge>
                          ) : u.healthy === false ? (
                            <Badge tone="amber">失败 {u.consecutive_failures}</Badge>
                          ) : (
                            <Badge tone="jade" dot="on">
                              健康{u.last_latency_ms ? ` · ${u.last_latency_ms}ms` : ''}
                            </Badge>
                          )}
                          {probe && (
                            <span
                              title={probe.error || `${probe.model} HTTP ${probe.status}`}
                              className={`max-w-[180px] truncate font-mono text-[10px] ${
                                probe.ok ? 'text-emerald-500' : 'text-rose-500'
                              }`}
                            >
                              {probe.ok
                                ? `✓ ${probe.model} (${probe.latency_ms}ms)`
                                : `✗ ${probe.error || `HTTP ${probe.status}`}`}
                            </span>
                          )}
                        </div>
                      </td>
                      <td className="px-4 py-3 text-right">
                        <div className="inline-flex items-center gap-1.5">
                          <button
                            type="button"
                            disabled={busy || isTesting || !isEnabled}
                            onClick={() => void handleTestUpstream(u.name)}
                            className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-bg px-2 text-[11px] font-medium text-fg hover:border-line-strong disabled:opacity-45"
                            title="发最小探活请求验证连通性与密钥"
                          >
                            <Zap className={`size-3 text-amber-500 ${isTesting ? 'animate-pulse' : ''}`} />
                            <span>{isTesting ? '探测中' : '测活'}</span>
                          </button>
                          <button
                            type="button"
                            disabled={busy || togglingName === u.name}
                            onClick={() => void handleToggleUpstream(u.name, !isEnabled)}
                            className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2 text-[11px] font-medium disabled:opacity-45 ${
                              isEnabled
                                ? 'border-line bg-bg text-fg-secondary hover:border-amber-500/40 hover:text-amber-500'
                                : 'border-emerald-500/35 bg-emerald-500/10 text-emerald-500 hover:bg-emerald-500/20'
                            }`}
                            title={isEnabled ? '暂停该渠道（保留配置，自动排除其模型）' : '重新启用该渠道'}
                          >
                            <Power className="size-3" />
                            <span>{isEnabled ? '停用' : '启用'}</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => setEditor(fromView(u))}
                            className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-bg px-2.5 text-[11px] font-medium text-fg hover:border-line-strong"
                          >
                            <Edit3 className="size-3" />
                            <span>编辑</span>
                          </button>
                          <button
                            type="button"
                            disabled={busy}
                            onClick={() => void handleDeleteUpstream(u.name)}
                            className="inline-flex h-7 items-center gap-1 rounded-lg border border-rose-500/30 bg-rose-500/10 px-2 text-[11px] text-rose-500 hover:bg-rose-500/20 disabled:opacity-50"
                            title="删除渠道"
                          >
                            <Trash2 className="size-3" />
                          </button>
                        </div>
                      </td>
                    </tr>
                    )
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}

      {/* Sub-tab 2: Models, Multi-hop Routes & Credits Pricing */}
      {subTab === 'models' && (
        <div className="space-y-5">
          {/* Models & Routes Table */}
          <div className="overflow-hidden rounded-2xl border border-line bg-elevated shadow-[var(--shadow-card)]">
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line px-5 py-3.5">
              <div>
                <h3 className="text-sm font-semibold text-fg">
                  公开模型目录与多跳路由（{filteredModels.length} / {modelCatalog.length}）
                </h3>
                <p className="mt-0.5 text-[11.5px] text-fg-muted">
                  为任意模型指定首选渠道与多跳故障转移 / 轮询链路，支持跨渠道模型名映射。
                </p>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <div className="relative">
                  <Search className="pointer-events-none absolute top-2 left-2.5 size-3.5 text-fg-muted" />
                  <input
                    value={modelSearch}
                    onChange={(e) => setModelSearch(e.target.value)}
                    placeholder="搜索模型名..."
                    className="h-8 w-48 rounded-lg border border-line bg-bg pr-2.5 pl-8 text-xs text-fg outline-none focus:border-brand"
                  />
                </div>
                <select
                  value={providerFilter}
                  onChange={(e) => setProviderFilter(e.target.value)}
                  className="h-8 rounded-lg border border-line bg-bg px-2.5 text-xs text-fg outline-none focus:border-brand"
                >
                  <option value="">全部渠道</option>
                  {upstreams.map((u) => (
                    <option key={u.name} value={u.name}>
                      {u.name} ({u.models.length})
                    </option>
                  ))}
                </select>
              </div>
            </div>
            <div className="max-h-[460px] overflow-auto">
              <table className="w-full min-w-[720px] border-collapse text-left text-xs">
                <thead className="sticky top-0 bg-elevated">
                  <tr className="border-b border-line bg-subtle/40 text-[11px] font-medium text-fg-muted">
                    <th className="px-4 py-2.5">公开模型 ID</th>
                    <th className="px-4 py-2.5">主提供渠道</th>
                    <th className="px-4 py-2.5">路由策略 / 多跳链</th>
                    <th className="px-4 py-2.5 text-right">操作</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-line">
                  {filteredModels.map((m) => {
                    const route = modelRoutesMap.get(m.id)
                    const hops = route?.hops?.length
                      ? route.hops
                      : route
                        ? [{ upstream: route.upstream, model: route.upstream_model }]
                        : []
                    return (
                      <tr key={m.id} className="hover:bg-subtle/30">
                        <td className="px-4 py-2.5 font-mono font-medium text-fg">
                          <span>{m.id}</span>
                          {!availableModelsSet.has(m.id) && (
                            <span className="ml-2">
                              <Badge tone="rose">已自动排除</Badge>
                            </span>
                          )}
                        </td>
                        <td className="px-4 py-2.5">
                          <Badge tone="sky">{m.provider}</Badge>
                        </td>
                        <td className="px-4 py-2.5 font-mono text-[11px] text-fg-secondary">
                          {route ? (
                            <span className="inline-flex flex-wrap items-center gap-1.5">
                              <Badge tone="amber">
                                {route.strategy === 'round_robin' ? '轮询' : '故障转移'}
                              </Badge>
                              <span>
                                {hops.map((h) => `${h.upstream}:${h.model}`).join(' → ')}
                              </span>
                            </span>
                          ) : (
                            <span className="text-fg-muted">自动按优先级故障转移</span>
                          )}
                        </td>
                        <td className="px-4 py-2.5 text-right">
                          <button
                            type="button"
                            onClick={() =>
                              setRouteEditor({
                                model: m.id,
                                strategy: route?.strategy ?? 'failover',
                                hops:
                                  hops.length > 0
                                    ? hops.map((h) => ({ ...h }))
                                    : [{ upstream: m.provider, model: m.id }],
                              })
                            }
                            className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-bg px-2.5 text-[11px] font-medium text-fg hover:border-line-strong"
                          >
                            <GitBranch className="size-3" />
                            <span>配置路由</span>
                          </button>
                        </td>
                      </tr>
                    )
                  })}
                </tbody>
              </table>
            </div>
          </div>

          {/* Credits Pricing Rules */}
          <div className="rounded-2xl border border-line bg-elevated p-5 shadow-[var(--shadow-card)]">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <h3 className="flex items-center gap-2 text-sm font-semibold text-fg">
                  <Coins className="size-4 text-amber-500" />
                  <span>Credits 计费费率表（含 Prompt Cache 折扣）</span>
                </h3>
                <p className="mt-0.5 text-[11.5px] text-fg-muted">
                  按模型通配符顺序匹配（如 <code className="font-mono">claude-*</code>、<code className="font-mono">deepseek-*</code>），未命中时走默认费率；缓存读取留空默认按输入价 0.25x 计费。
                </p>
              </div>
              <button
                type="button"
                onClick={() =>
                  setPricingDraft((p) => ({
                    ...p,
                    model_pricing: [
                      ...p.model_pricing,
                      {
                        model: 'claude-*',
                        input_credits_per_1k: 4,
                        output_credits_per_1k: 16,
                        cache_read_credits_per_1k: 0.4,
                      },
                    ],
                  }))
                }
                className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand/12 px-2.5 text-[11px] font-medium text-brand hover:bg-brand/20"
              >
                <Plus className="size-3" />
                <span>新增模型费率</span>
              </button>
            </div>

            <div className="mt-4 grid grid-cols-1 gap-3 md:grid-cols-3">
              <label className="space-y-1 text-xs">
                <span className="text-fg-secondary">默认输入（Credits / 1K tokens）</span>
                <input
                  type="number"
                  step="0.1"
                  min={0}
                  value={pricingDraft.default_input_credits_per_1k}
                  onChange={(e) =>
                    setPricingDraft((p) => ({
                      ...p,
                      default_input_credits_per_1k: Math.max(0, Number(e.target.value) || 0),
                    }))
                  }
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1 text-xs">
                <span className="text-fg-secondary">默认输出（Credits / 1K tokens）</span>
                <input
                  type="number"
                  step="0.1"
                  min={0}
                  value={pricingDraft.default_output_credits_per_1k}
                  onChange={(e) =>
                    setPricingDraft((p) => ({
                      ...p,
                      default_output_credits_per_1k: Math.max(0, Number(e.target.value) || 0),
                    }))
                  }
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1 text-xs">
                <span className="text-fg-secondary">联网搜索（Credits / 次）</span>
                <input
                  type="number"
                  min={0}
                  value={pricingDraft.web_search_credits}
                  onChange={(e) =>
                    setPricingDraft((p) => ({
                      ...p,
                      web_search_credits: Math.max(0, Math.round(Number(e.target.value) || 0)),
                    }))
                  }
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
                />
              </label>
            </div>

            {pricingDraft.model_pricing.length > 0 && (
              <div className="mt-3 space-y-2">
                {pricingDraft.model_pricing.map((rule, idx) => (
                  <div
                    key={idx}
                    className="grid grid-cols-1 gap-2 rounded-lg border border-line bg-bg/60 p-2.5 text-xs md:grid-cols-12"
                  >
                    <label className="space-y-1 md:col-span-4">
                      <span className="text-[10.5px] text-fg-muted">模型通配符</span>
                      <input
                        value={rule.model}
                        onChange={(e) =>
                          setPricingDraft((p) => ({
                            ...p,
                            model_pricing: p.model_pricing.map((r, i) =>
                              i === idx ? { ...r, model: e.target.value } : r,
                            ),
                          }))
                        }
                        className="h-7 w-full rounded border border-line bg-elevated px-2 font-mono text-xs text-fg outline-none focus:border-brand"
                      />
                    </label>
                    <label className="space-y-1 md:col-span-2">
                      <span className="text-[10.5px] text-fg-muted">输入 / 1K</span>
                      <input
                        type="number"
                        step="0.1"
                        min={0}
                        value={rule.input_credits_per_1k}
                        onChange={(e) =>
                          setPricingDraft((p) => ({
                            ...p,
                            model_pricing: p.model_pricing.map((r, i) =>
                              i === idx
                                ? { ...r, input_credits_per_1k: Math.max(0, Number(e.target.value) || 0) }
                                : r,
                            ),
                          }))
                        }
                        className="h-7 w-full rounded border border-line bg-elevated px-2 font-mono text-xs text-fg outline-none focus:border-brand"
                      />
                    </label>
                    <label className="space-y-1 md:col-span-2">
                      <span className="text-[10.5px] text-fg-muted">输出 / 1K</span>
                      <input
                        type="number"
                        step="0.1"
                        min={0}
                        value={rule.output_credits_per_1k}
                        onChange={(e) =>
                          setPricingDraft((p) => ({
                            ...p,
                            model_pricing: p.model_pricing.map((r, i) =>
                              i === idx
                                ? { ...r, output_credits_per_1k: Math.max(0, Number(e.target.value) || 0) }
                                : r,
                            ),
                          }))
                        }
                        className="h-7 w-full rounded border border-line bg-elevated px-2 font-mono text-xs text-fg outline-none focus:border-brand"
                      />
                    </label>
                    <label className="space-y-1 md:col-span-3">
                      <span className="text-[10.5px] text-fg-muted">缓存读取 / 1K（可选）</span>
                      <input
                        type="number"
                        step="0.05"
                        min={0}
                        value={rule.cache_read_credits_per_1k ?? ''}
                        placeholder="默认 0.25x"
                        onChange={(e) =>
                          setPricingDraft((p) => ({
                            ...p,
                            model_pricing: p.model_pricing.map((r, i) =>
                              i === idx
                                ? {
                                    ...r,
                                    cache_read_credits_per_1k:
                                      e.target.value === '' ? null : Math.max(0, Number(e.target.value) || 0),
                                  }
                                : r,
                            ),
                          }))
                        }
                        className="h-7 w-full rounded border border-line bg-elevated px-2 font-mono text-xs text-fg outline-none focus:border-brand"
                      />
                    </label>
                    <div className="flex items-end justify-end md:col-span-1">
                      <button
                        type="button"
                        onClick={() =>
                          setPricingDraft((p) => ({
                            ...p,
                            model_pricing: p.model_pricing.filter((_, i) => i !== idx),
                          }))
                        }
                        className="inline-flex size-7 items-center justify-center rounded border border-rose-500/30 bg-rose-500/10 text-rose-500 hover:bg-rose-500/20"
                      >
                        <Trash2 className="size-3.5" />
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            )}

            <div className="mt-4 flex justify-end">
              <button
                type="button"
                disabled={busy}
                onClick={() => void onSaveEmbeddedGateway({ pricing: pricingDraft })}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-white hover:opacity-95 disabled:opacity-50"
              >
                <Save className="size-3.5" />
                <span>保存计费费率</span>
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Sub-tab 3: Gateway API Keys */}
      {subTab === 'keys' && (
        <div className="overflow-hidden rounded-2xl border border-line bg-elevated shadow-[var(--shadow-card)]">
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line px-5 py-3.5">
            <div>
              <h3 className="text-sm font-semibold text-fg">网关 API Keys 租户管理</h3>
              <p className="mt-0.5 text-[11.5px] text-fg-muted">
                包含 Hub 账号自动签发的官方 Key 与手动创建的外部/测试 Key（AES-256-GCM 加密存库）。
              </p>
            </div>
            <div className="flex items-center gap-2">
              <button
                type="button"
                disabled={keysLoading}
                onClick={() => void loadKeys()}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-bg px-3 text-xs text-fg hover:border-line-strong"
              >
                <RefreshCw className={`size-3.5 ${keysLoading ? 'animate-spin' : ''}`} />
                <span>刷新</span>
              </button>
              <button
                type="button"
                onClick={() => setCreateKeyOpen(true)}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-white hover:opacity-95"
              >
                <Plus className="size-3.5" />
                <span>创建独立 Key</span>
              </button>
            </div>
          </div>
          {keys.length === 0 ? (
            <div className="px-6 py-10 text-center text-xs text-fg-muted">
              暂无网关 API Key。用户登录工作台后会自动签发，也可手动创建独立 Key 给外部工具调用。
            </div>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full min-w-[820px] border-collapse text-left text-xs">
                <thead>
                  <tr className="border-b border-line bg-subtle/40 text-[11px] font-medium text-fg-muted">
                    <th className="px-4 py-3">名称 / 来源</th>
                    <th className="px-4 py-3">Key 前缀</th>
                    <th className="px-4 py-3">请求 (今日 / 总计)</th>
                    <th className="px-4 py-3">Tokens (今日 / 30d)</th>
                    <th className="px-4 py-3">累计 Credits</th>
                    <th className="px-4 py-3">状态</th>
                    <th className="px-4 py-3 text-right">操作</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-line">
                  {keys.map((k) => (
                    <tr key={k.id} className="hover:bg-subtle/30">
                      <td className="px-4 py-3">
                        <div className="font-medium text-fg">{k.name}</div>
                        <div className="mt-0.5 text-[10.5px] text-fg-muted">
                          {k.external_account_id ? `Hub 账号绑定` : '手动独立 Key'}
                        </div>
                      </td>
                      <td className="px-4 py-3 font-mono text-[11px] text-fg-secondary">
                        {k.key_prefix}…
                      </td>
                      <td className="px-4 py-3 font-mono text-fg">
                        {k.today_count} / {k.total_count}
                      </td>
                      <td className="px-4 py-3 font-mono text-fg">
                        {k.today_tokens.toLocaleString()} / {k.month_tokens.toLocaleString()}
                      </td>
                      <td className="px-4 py-3 font-mono text-amber-500">
                        {k.credits_used.toLocaleString()}
                      </td>
                      <td className="px-4 py-3">
                        {k.revoked ? (
                          <Badge tone="neutral">已吊销</Badge>
                        ) : k.credits_depleted ? (
                          <Badge tone="amber">余额耗尽 (402)</Badge>
                        ) : (
                          <Badge tone="jade" dot="on">
                            正常
                          </Badge>
                        )}
                      </td>
                      <td className="px-4 py-3 text-right">
                        <div className="inline-flex items-center gap-1.5">
                          {k.plaintext && !k.revoked && (
                            <button
                              type="button"
                              onClick={() => copyText(k.plaintext!, `key-${k.id}`)}
                              className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-bg px-2 text-[11px] text-fg hover:border-line-strong"
                            >
                              {copiedKey === `key-${k.id}` ? (
                                <Check className="size-3 text-emerald-500" />
                              ) : (
                                <Copy className="size-3" />
                              )}
                              <span>复制</span>
                            </button>
                          )}
                          {!k.revoked && (
                            <button
                              type="button"
                              onClick={() => void handleRevokeKey(k.id)}
                              className="inline-flex h-7 items-center gap-1 rounded-lg border border-rose-500/30 bg-rose-500/10 px-2 text-[11px] text-rose-500 hover:bg-rose-500/20"
                            >
                              <Trash2 className="size-3" />
                              <span>吊销</span>
                            </button>
                          )}
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}

      {/* Sub-tab 4: Upstream Quotas */}
      {subTab === 'quotas' && (
        <div className="overflow-hidden rounded-2xl border border-line bg-elevated shadow-[var(--shadow-card)]">
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line px-5 py-3.5">
            <div>
              <h3 className="text-sm font-semibold text-fg">上游额度监控与预警</h3>
              <p className="mt-0.5 text-[11.5px] text-fg-muted">
                自动识别 MiniMax Coding Plan、GLM Coding Plan、OpenAI Billing 剩余额度，支持低额度自动降权与耗尽熔断。
              </p>
            </div>
            <button
              type="button"
              disabled={quotasLoading}
              onClick={() => void loadQuotas(true)}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-white hover:opacity-95 disabled:opacity-50"
            >
              <RefreshCw className={`size-3.5 ${quotasLoading ? 'animate-spin' : ''}`} />
              <span>实时刷新上游额度</span>
            </button>
          </div>
          <div className="divide-y divide-line">
            {(quotas?.upstreams ?? []).map((row) => {
              const pct = row.snapshot?.remaining_percent
              return (
                <div
                  key={row.upstream}
                  className="flex flex-wrap items-center justify-between gap-4 px-5 py-3.5 text-xs"
                >
                  <div className="min-w-[200px] space-y-1">
                    <div className="flex items-center gap-2">
                      <span className="font-mono font-semibold text-fg">{row.upstream}</span>
                      <Badge
                        tone={
                          row.status === 'disabled' || row.status === 'local_only'
                            ? 'neutral'
                            : row.alert_level === 'exhausted' || row.hold || row.status === 'error'
                              ? 'rose'
                              : row.alert_level === 'critical' || row.alert_level === 'warn' || row.status === 'low' || row.status === 'cooling'
                                ? 'amber'
                                : 'jade'
                        }
                      >
                        {row.hold
                          ? `熔断 ${row.hold_status}`
                          : row.status === 'local_only'
                            ? '仅本地统计'
                            : row.status === 'disabled'
                              ? '已停用'
                              : row.status === 'ok'
                                ? '额度正常'
                                : row.status}
                      </Badge>
                      {row.provider && <Badge tone="neutral">{row.provider}</Badge>}
                    </div>
                    <div className="font-mono text-[11px] text-fg-muted">{row.base_url}</div>
                    {row.error && <div className="text-[11px] text-amber-500">{row.error}</div>}
                  </div>
                  <div className="min-w-[220px] flex-1">
                    {pct !== undefined && pct !== null ? (
                      <div>
                        <div className="flex justify-between font-mono text-[11px] text-fg-secondary">
                          <span>剩余 {pct.toFixed(1)}%</span>
                          {row.snapshot?.remaining !== undefined &&
                            row.snapshot?.total !== undefined && (
                              <span>
                                {row.snapshot.remaining} / {row.snapshot.total}{' '}
                                {row.snapshot.unit || ''}
                              </span>
                            )}
                        </div>
                        <div className="mt-1.5 h-2 overflow-hidden rounded-full bg-subtle">
                          <div
                            className={`h-full rounded-full ${
                              pct <= 5
                                ? 'bg-rose-500'
                                : pct <= 20
                                  ? 'bg-amber-500'
                                  : 'bg-emerald-500'
                            }`}
                            style={{ width: `${Math.max(2, Math.min(100, pct))}%` }}
                          />
                        </div>
                      </div>
                    ) : (
                      <div className="text-[11px] text-fg-muted">
                        30天本地统计：{row.local_30d?.requests ?? 0} 次请求 ·{' '}
                        {(row.local_30d?.total_tokens ?? 0).toLocaleString()} Tokens
                      </div>
                    )}
                  </div>
                </div>
              )
            })}
            {!quotasLoading && (quotas?.upstreams?.length ?? 0) === 0 && (
              <div className="px-6 py-10 text-center text-xs text-fg-muted">
                暂无上游渠道数据。
              </div>
            )}
          </div>
        </div>
      )}

      {/* Sub-tab 5: Request Logs & Usage Analytics */}
      {subTab === 'logs' && (
        <div className="space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="inline-flex items-center gap-0.5 rounded-lg border border-line bg-elevated p-0.5">
              {[
                { h: 24, label: '近 24 小时' },
                { h: 24 * 7, label: '近 7 天' },
                { h: 0, label: '全部历史' },
              ].map((opt) => (
                <button
                  key={opt.h}
                  type="button"
                  onClick={() => {
                    setLogsHours(opt.h)
                    void loadLogs(opt.h)
                  }}
                  className={`h-7 rounded-md px-3 text-xs font-medium transition-colors ${
                    logsHours === opt.h
                      ? 'bg-[var(--accent-soft)] text-brand-text ring-1 ring-[var(--accent-border)]'
                      : 'text-fg-secondary hover:text-fg'
                  }`}
                >
                  {opt.label}
                </button>
              ))}
            </div>
            <div className="flex items-center gap-2">
              {logsResp && logsResp.billing_enforced === false && (
                <Badge tone="neutral">免费/免扣模式 · 仅统计参考用量</Badge>
              )}
              <button
                type="button"
                disabled={logsLoading}
                onClick={() => void loadLogs(logsHours)}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-elevated px-3 text-xs font-medium text-fg transition-colors hover:border-line-strong hover:bg-subtle"
              >
                <RefreshCw className={`size-3.5 ${logsLoading ? 'animate-spin' : ''}`} />
                <span>刷新日志</span>
              </button>
            </div>
          </div>

          {logsResp && (() => {
            const totalReq = logsResp.totals.requests
            const failedReq = logsResp.totals.failed_requests ?? 0
            const okReq = Math.max(0, totalReq - failedReq)
            const successRate = totalReq > 0 ? ((okReq / totalReq) * 100).toFixed(1) : '100.0'
            const modelMax = Math.max(1, ...(logsResp.by_model ?? []).slice(0, 8).map((r) => r.requests))
            const upstreamRows = (logsResp.by_upstream ?? []).filter(
              (r) => r.dim && r.dim !== '-',
            )
            const upstreamMax = Math.max(1, ...upstreamRows.slice(0, 8).map((r) => r.requests))
            const billingEnforced = logsResp.billing_enforced !== false
            const formatKeyLabel = (raw: string) => {
              if (!raw) return { tag: null as string | null, label: '-' }
              if (raw.startsWith('hub:acc_')) {
                const id = raw.slice(4)
                const short = id.length > 14 ? `${id.slice(0, 8)}…${id.slice(-4)}` : id
                return { tag: 'Hub', label: short }
              }
              if (raw.startsWith('hub:')) {
                return { tag: 'Hub', label: raw.slice(4) }
              }
              return { tag: null, label: raw }
            }
            return (
              <>
                <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 xl:grid-cols-5">
                  <div className="rounded-xl border border-line bg-elevated px-4 py-3.5">
                    <div className="text-[11.5px] text-fg-secondary">累计请求</div>
                    <div className="mt-1 font-mono text-lg font-semibold tabular-nums text-fg">
                      {totalReq.toLocaleString()}
                    </div>
                  </div>
                  <div className="rounded-xl border border-line bg-elevated px-4 py-3.5">
                    <div className="flex items-center justify-between text-[11.5px] text-fg-secondary">
                      <span>成功率</span>
                      {failedReq > 0 && (
                        <span className="font-mono text-[10.5px] text-rose-500 dark:text-rose-400">
                          失败 {failedReq.toLocaleString()}
                        </span>
                      )}
                    </div>
                    <div
                      className={`mt-1 font-mono text-lg font-semibold tabular-nums ${
                        failedReq === 0
                          ? 'text-brand-text'
                          : Number(successRate) >= 95
                            ? 'text-fg'
                            : 'text-amber-500 dark:text-amber-400'
                      }`}
                    >
                      {successRate}%
                    </div>
                  </div>
                  <div className="rounded-xl border border-line bg-elevated px-4 py-3.5">
                    <div className="text-[11.5px] text-fg-secondary">输入 Tokens</div>
                    <div className="mt-1 font-mono text-lg font-semibold tabular-nums text-fg">
                      {logsResp.totals.input_tokens.toLocaleString()}
                    </div>
                  </div>
                  <div className="rounded-xl border border-line bg-elevated px-4 py-3.5">
                    <div className="text-[11.5px] text-fg-secondary">输出 Tokens</div>
                    <div className="mt-1 font-mono text-lg font-semibold tabular-nums text-fg">
                      {logsResp.totals.output_tokens.toLocaleString()}
                    </div>
                  </div>
                  <div className="rounded-xl border border-line bg-elevated px-4 py-3.5">
                    <div className="text-[11.5px] text-fg-secondary">总计 Tokens</div>
                    <div className="mt-1 font-mono text-lg font-semibold tabular-nums text-fg">
                      {logsResp.totals.total_tokens.toLocaleString()}
                    </div>
                  </div>
                </div>

                {(logsResp.by_model?.length || upstreamRows.length) ? (
                  <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
                    <div className="rounded-xl border border-line bg-elevated p-4">
                      <div className="flex items-center justify-between">
                        <span className="text-xs font-semibold text-fg">按模型用量 Top</span>
                        <span className="text-[11px] text-fg-muted">请求数 · Tokens · 均延</span>
                      </div>
                      <div className="mt-3 space-y-2 text-[11.5px]">
                        {(logsResp.by_model ?? []).slice(0, 8).map((r) => {
                          const pct = Math.max(2, Math.round((r.requests / modelMax) * 100))
                          return (
                            <div key={r.dim} className="space-y-1">
                              <div className="flex items-center justify-between gap-3 font-mono">
                                <span className="truncate font-medium text-fg">{r.dim}</span>
                                <span className="shrink-0 tabular-nums text-fg-secondary">
                                  {r.requests.toLocaleString()} 次 · {r.total_tokens.toLocaleString()} tok ·{' '}
                                  {r.avg_latency_ms}ms
                                </span>
                              </div>
                              <div className="h-1 w-full overflow-hidden rounded-full bg-subtle">
                                <div
                                  className="h-full rounded-full bg-brand/65"
                                  style={{ width: `${pct}%` }}
                                />
                              </div>
                            </div>
                          )
                        })}
                      </div>
                    </div>
                    <div className="rounded-xl border border-line bg-elevated p-4">
                      <div className="flex items-center justify-between">
                        <span className="text-xs font-semibold text-fg">按渠道用量 Top</span>
                        <span className="text-[11px] text-fg-muted">已排除未路由失败请求</span>
                      </div>
                      <div className="mt-3 space-y-2 text-[11.5px]">
                        {upstreamRows.slice(0, 8).map((r) => {
                          const pct = Math.max(2, Math.round((r.requests / upstreamMax) * 100))
                          return (
                            <div key={r.dim} className="space-y-1">
                              <div className="flex items-center justify-between gap-3 font-mono">
                                <span className="truncate font-medium text-fg">{r.dim}</span>
                                <span className="shrink-0 tabular-nums text-fg-secondary">
                                  {r.requests.toLocaleString()} 次 · {r.total_tokens.toLocaleString()} tok ·{' '}
                                  {r.avg_latency_ms}ms
                                </span>
                              </div>
                              <div className="h-1 w-full overflow-hidden rounded-full bg-subtle">
                                <div
                                  className="h-full rounded-full bg-sky-500/65"
                                  style={{ width: `${pct}%` }}
                                />
                              </div>
                            </div>
                          )
                        })}
                        {upstreamRows.length === 0 && (
                          <div className="py-4 text-center text-xs text-fg-muted">暂无渠道用量记录</div>
                        )}
                      </div>
                    </div>
                  </div>
                ) : null}

                <div className="overflow-hidden rounded-xl border border-line bg-elevated shadow-[var(--shadow-card)]">
                  <div className="overflow-x-auto">
                    <table className="w-full min-w-[880px] border-collapse text-left text-xs">
                      <thead>
                        <tr className="border-b border-line bg-subtle/50 text-[11px] font-medium text-fg-secondary">
                          <th className="px-4 py-2.5">时间</th>
                          <th className="px-4 py-2.5">Key / 账号</th>
                          <th className="px-4 py-2.5">模型</th>
                          <th className="px-4 py-2.5">上游</th>
                          <th className="px-4 py-2.5">状态</th>
                          <th className="px-4 py-2.5">Tokens</th>
                          <th className="px-4 py-2.5">
                            {billingEnforced ? 'Credits' : '参考用量'}
                          </th>
                          <th className="px-4 py-2.5">延迟</th>
                          <th className="px-4 py-2.5 text-right">排障</th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-line font-mono text-[11.5px]">
                        {logsResp.requests.map((r) => {
                          const keyMeta = formatKeyLabel(r.key_name)
                          const realFailover =
                            r.failover_from && r.failover_from !== r.upstream ? r.failover_from : null
                          const hasUpstream = Boolean(r.upstream && r.upstream !== '-')
                          return (
                            <tr key={r.id} className="transition-colors hover:bg-subtle/35">
                              <td className="px-4 py-2.5 whitespace-nowrap tabular-nums text-fg-secondary">
                                {new Date(r.ts * 1000).toLocaleString('zh-CN', { hour12: false })}
                              </td>
                              <td className="px-4 py-2.5 text-fg" title={r.key_name || undefined}>
                                <span className="inline-flex items-center gap-1.5">
                                  {keyMeta.tag && (
                                    <span className="rounded bg-subtle px-1.5 py-0.5 font-sans text-[10px] font-medium text-fg-secondary">
                                      {keyMeta.tag}
                                    </span>
                                  )}
                                  <span>{keyMeta.label}</span>
                                </span>
                              </td>
                              <td className="px-4 py-2.5 font-medium text-fg">{r.model || '-'}</td>
                              <td className="px-4 py-2.5 text-fg-secondary">
                                {hasUpstream ? (
                                  <>
                                    <span>{r.upstream}</span>
                                    {realFailover && (
                                      <span className="ml-1.5 text-amber-500 dark:text-amber-400">
                                        (←{realFailover})
                                      </span>
                                    )}
                                  </>
                                ) : (
                                  <span className="font-sans text-fg-muted">未路由</span>
                                )}
                              </td>
                              <td className="px-4 py-2.5">
                                <Badge
                                  tone={
                                    r.status && r.status >= 200 && r.status < 300
                                      ? 'jade'
                                      : r.status === 402
                                        ? 'amber'
                                        : 'rose'
                                  }
                                >
                                  {r.status ?? 'ERR'}
                                </Badge>
                              </td>
                              <td className="px-4 py-2.5 tabular-nums text-fg">
                                {r.input_tokens.toLocaleString()}/{r.output_tokens.toLocaleString()}
                              </td>
                              <td className="px-4 py-2.5 tabular-nums">
                                {r.credits_cost > 0 ? (
                                  billingEnforced ? (
                                    <span className="text-amber-600 dark:text-amber-400">
                                      -{r.credits_cost}
                                    </span>
                                  ) : (
                                    <span
                                      className="font-sans text-fg-muted"
                                      title={`免费/免扣模式，仅折合估算 ${r.credits_cost} Credits，不扣余额`}
                                    >
                                      免扣 <span className="font-mono">({r.credits_cost})</span>
                                    </span>
                                  )
                                ) : (
                                  <span className="text-fg-muted">0</span>
                                )}
                              </td>
                              <td className="px-4 py-2.5 tabular-nums text-fg-secondary">
                                {r.latency_ms}ms
                              </td>
                              <td className="px-4 py-2.5 text-right">
                                <button
                                  type="button"
                                  onClick={async () => {
                                    try {
                                      const res = await adminApi<{ detail: GatewayRequestDetail }>(
                                        adminKey,
                                        `/api/v1/admin/gateway/logs/${r.id}`,
                                      )
                                      setLogDetail(res.detail)
                                    } catch (e) {
                                      onNotify(
                                        `加载详情失败：${e instanceof Error ? e.message : String(e)}`,
                                        true,
                                      )
                                    }
                                  }}
                                  className="inline-flex h-6.5 items-center gap-1 rounded-md border border-line bg-bg px-2.5 font-sans text-[11px] font-medium text-fg transition-colors hover:border-line-strong hover:bg-subtle"
                                >
                                  <Eye className="size-3 text-fg-secondary" />
                                  <span>详情</span>
                                </button>
                              </td>
                            </tr>
                          )
                        })}
                      </tbody>
                    </table>
                  </div>
                  {logsResp.requests.length === 0 && (
                    <div className="px-6 py-8 text-center text-xs text-fg-muted">
                      该时间窗口内暂无调用记录。
                    </div>
                  )}
                  {logsResp.has_more && logsResp.requests.length > 0 && (
                    <div className="border-t border-line p-3 text-center">
                      <button
                        type="button"
                        disabled={logsLoading}
                        onClick={() =>
                          void loadLogs(
                            logsHours,
                            logsResp.requests[logsResp.requests.length - 1]?.id,
                          )
                        }
                        className="h-8 rounded-lg border border-line bg-bg px-4 text-xs font-medium text-fg transition-colors hover:border-line-strong hover:bg-subtle"
                      >
                        加载更早记录
                      </button>
                    </div>
                  )}
                </div>
              </>
            )
          })()}
        </div>
      )}

      {/* Sub-tab 6: Gateway Mode & Public Settings */}
      {subTab === 'settings' && (
        <div className="rounded-2xl border border-line bg-elevated p-5 shadow-[var(--shadow-card)]">
          <h3 className="text-sm font-semibold text-fg">网关运行模式与客户端下发设置</h3>
          <div className="mt-3 flex flex-wrap gap-2">
            <button
              type="button"
              onClick={() => setGwMode('embedded')}
              className={`inline-flex h-8 items-center gap-1.5 rounded-lg border px-3 text-xs font-medium ${
                gwMode === 'embedded'
                  ? 'border-brand bg-brand/10 text-brand'
                  : 'border-line bg-bg text-fg-secondary'
              }`}
            >
              <Server className="size-3.5" />
              <span>内置同进程网关（推荐 · 单库）</span>
            </button>
            <button
              type="button"
              onClick={() => setGwMode('external')}
              className={`inline-flex h-8 items-center gap-1.5 rounded-lg border px-3 text-xs font-medium ${
                gwMode === 'external'
                  ? 'border-brand bg-brand/10 text-brand'
                  : 'border-line bg-bg text-fg-secondary'
              }`}
            >
              <KeyRound className="size-3.5" />
              <span>外部独立 Router（海外中转）</span>
            </button>
          </div>

          <div className="mt-4 grid grid-cols-1 gap-3 md:grid-cols-2">
            {gwMode === 'external' && (
              <>
                <label className="space-y-1 text-xs">
                  <span className="text-fg-secondary">外部 Router 内网管理地址</span>
                  <input
                    value={gwRouterUrl}
                    onChange={(e) => setGwRouterUrl(e.target.value)}
                    placeholder="http://astmora-router:20168"
                    className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
                  />
                </label>
                <label className="space-y-1 text-xs">
                  <span className="text-fg-secondary">
                    Router Admin Token
                    {gatewayStatus?.config.router_admin_token_configured
                      ? `（已存 ${gatewayStatus.config.router_admin_token_masked}）`
                      : ''}
                  </span>
                  <input
                    type="password"
                    value={gwAdminToken}
                    onChange={(e) => setGwAdminToken(e.target.value)}
                    placeholder="留空保持不变"
                    className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
                  />
                </label>
                <label className="space-y-1 text-xs">
                  <span className="text-fg-secondary">
                    内部扣费回调密钥
                    {gatewayStatus?.config.internal_token_configured
                      ? `（已存 ${gatewayStatus.config.internal_token_masked}）`
                      : ''}
                  </span>
                  <input
                    type="password"
                    value={gwInternalToken}
                    onChange={(e) => setGwInternalToken(e.target.value)}
                    placeholder="留空保持不变"
                    className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
                  />
                </label>
              </>
            )}
            <label className="space-y-1 text-xs">
              <span className="text-fg-secondary">客户端公网推理基址（不含 /v1）</span>
              <input
                value={gwPublicUrl}
                onChange={(e) => setGwPublicUrl(e.target.value)}
                placeholder="https://hub.astmora.ai"
                className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
              />
            </label>
            <label className="space-y-1 text-xs">
              <span className="text-fg-secondary">默认推荐模型（留空自动取首个可用模型）</span>
              <input
                value={gwDefaultModel}
                onChange={(e) => setGwDefaultModel(e.target.value)}
                placeholder="glm-5.3"
                className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
              />
            </label>
            <label className="space-y-1 text-xs md:col-span-2">
              <span className="text-fg-secondary">优先展示模型列表（逗号分隔，可选）</span>
              <input
                value={gwModelsCsv}
                onChange={(e) => setGwModelsCsv(e.target.value)}
                placeholder="glm-5.3, claude-sonnet-4, gpt-6-sol"
                className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
              />
            </label>
          </div>

          <div className="mt-4 flex flex-wrap items-center justify-between gap-3 border-t border-line pt-3">
            <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-fg">
              <input
                type="checkbox"
                checked={gwEnabled}
                onChange={(e) => setGwEnabled(e.target.checked)}
                className="size-3.5 accent-brand"
              />
              <span>启用官方托管 AI 网关（关闭后客户端退回纯 BYOK）</span>
            </label>
            <button
              type="button"
              disabled={busy}
              onClick={async () => {
                await onSaveGateway({
                  mode: gwMode,
                  enabled: gwEnabled,
                  router_url: gwRouterUrl.trim(),
                  router_public_url:
                    gwMode === 'external'
                      ? gwPublicUrl.trim() || gwRouterUrl.trim()
                      : gwPublicUrl.trim(),
                  ...(gwAdminToken.trim() ? { router_admin_token: gwAdminToken.trim() } : {}),
                  ...(gwInternalToken.trim() ? { internal_token: gwInternalToken.trim() } : {}),
                  default_model: gwDefaultModel.trim(),
                  models: gwModelsCsv
                    .split(',')
                    .map((s) => s.trim())
                    .filter(Boolean),
                })
                setGwAdminToken('')
                setGwInternalToken('')
              }}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-4 text-xs font-medium text-white hover:opacity-95 disabled:opacity-50"
            >
              <Save className="size-3.5" />
              <span>保存设置</span>
            </button>
          </div>
        </div>
      )}

      {subTab === 'settings' && (
        <div className="rounded-xl border border-line bg-elevated p-5 shadow-[var(--shadow-card)]">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h3 className="text-sm font-semibold text-fg">上游异常与额度告警 Webhook</h3>
              <p className="mt-0.5 text-[11.5px] text-fg-secondary">
                渠道熔断（401/403/429）、连续失败冷却、故障恢复或配额预警时自动推送（兼容飞书 / Slack / Discord / 自定义 JSON Webhook）。
              </p>
            </div>
          </div>
          <div className="mt-3 flex flex-wrap items-center gap-2">
            <input
              value={alertWebhook}
              onChange={(e) => setAlertWebhook(e.target.value)}
              placeholder="https://open.feishu.cn/open-apis/bot/v2/hook/... 或 Slack / Discord Webhook"
              className="h-8 min-w-[260px] flex-1 rounded-lg border border-line bg-bg px-3 font-mono text-xs text-fg outline-none focus:border-brand"
            />
            <button
              type="button"
              disabled={alertTesting || !alertWebhook.trim()}
              onClick={async () => {
                setAlertTesting(true)
                try {
                  const res = await adminApi<{ status: number }>(
                    adminKey,
                    '/api/v1/admin/gateway/alerts/test',
                    {
                      method: 'POST',
                      body: JSON.stringify({ webhook: alertWebhook.trim() }),
                    },
                  )
                  onNotify(`测试告警推送成功（HTTP ${res.status}）`)
                } catch (e) {
                  onNotify(
                    `测试告警失败：${e instanceof Error ? e.message : String(e)}`,
                    true,
                  )
                } finally {
                  setAlertTesting(false)
                }
              }}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-bg px-3 text-xs font-medium text-fg transition-colors hover:border-line-strong hover:bg-subtle disabled:opacity-45"
            >
              <Zap className="size-3.5 text-amber-500" />
              <span>{alertTesting ? '推送中…' : '测试推送'}</span>
            </button>
            <button
              type="button"
              disabled={alertSaving}
              onClick={async () => {
                setAlertSaving(true)
                try {
                  await adminApi(adminKey, '/api/v1/admin/gateway/upstreams', {
                    method: 'PUT',
                    body: JSON.stringify({ alert_webhook: alertWebhook.trim() }),
                  })
                  onNotify(
                    alertWebhook.trim()
                      ? '已保存告警 Webhook'
                      : '已清空告警 Webhook',
                  )
                  await onRefresh()
                } catch (e) {
                  onNotify(
                    `保存告警 Webhook 失败：${e instanceof Error ? e.message : String(e)}`,
                    true,
                  )
                } finally {
                  setAlertSaving(false)
                }
              }}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-white hover:opacity-95 disabled:opacity-50"
            >
              <Save className="size-3.5" />
              <span>保存 Webhook</span>
            </button>
          </div>

          {(gatewayStatus?.embedded?.events?.length ?? 0) > 0 && (
            <div className="mt-4 border-t border-line pt-3">
              <div className="text-xs font-medium text-fg-secondary">最近网关运维事件</div>
              <div className="mt-2 space-y-1.5">
                {(gatewayStatus?.embedded?.events ?? []).slice(0, 8).map((ev) => (
                  <div
                    key={ev.id}
                    className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line bg-bg px-3 py-1.5 text-[11.5px]"
                  >
                    <div className="flex min-w-0 items-center gap-2">
                      <Badge
                        tone={
                          ev.level === 'error'
                            ? 'rose'
                            : ev.level === 'warning'
                              ? 'amber'
                              : 'jade'
                        }
                      >
                        {ev.kind}
                      </Badge>
                      <span className="font-medium text-fg">{ev.title}</span>
                      <span className="truncate text-fg-secondary">{ev.detail}</span>
                    </div>
                    <span className="shrink-0 font-mono text-[10.5px] tabular-nums text-fg-muted">
                      {new Date(ev.ts_ms).toLocaleString('zh-CN', { hour12: false })}
                    </span>
                  </div>
                ))}
              </div>
            </div>
          )}
        </div>
      )}

      {/* Upstream Create / Edit Modal */}
      {editor && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-[2px]">
          <div className="max-h-[90vh] w-full max-w-2xl overflow-y-auto rounded-2xl border border-line bg-elevated p-5 shadow-[var(--shadow-modal)]">
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold text-fg">
                {editor.isNew ? '新增上游渠道' : `编辑渠道：${editor.previousName}`}
              </h3>
              <button
                type="button"
                onClick={() => setEditor(null)}
                className="rounded-lg p-1 text-fg-muted hover:bg-subtle hover:text-fg"
              >
                <X className="size-4" />
              </button>
            </div>

            <div className="mt-4 grid grid-cols-1 gap-3 text-xs md:grid-cols-2">
              <label className="space-y-1">
                <span className="text-[11px] text-fg-secondary">渠道名（唯一）</span>
                <input
                  value={editor.name}
                  onChange={(e) => setEditor({ ...editor, name: e.target.value })}
                  placeholder="deepseek"
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1">
                <span className="text-[11px] text-fg-secondary">优先级（数字越小越优先）</span>
                <input
                  type="number"
                  value={editor.priority}
                  onChange={(e) => setEditor({ ...editor, priority: Number(e.target.value) || 100 })}
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1 md:col-span-2">
                <span className="text-[11px] text-fg-secondary">主地址（base_url）</span>
                <input
                  value={editor.base_url}
                  onChange={(e) => setEditor({ ...editor, base_url: e.target.value })}
                  placeholder="https://api.deepseek.com/v1"
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1">
                <span className="text-[11px] text-fg-secondary">OpenAI Chat 地址（generic_url，可选）</span>
                <input
                  value={editor.generic_url}
                  onChange={(e) => setEditor({ ...editor, generic_url: e.target.value })}
                  placeholder="留空按 base_url 推断"
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1">
                <span className="text-[11px] text-fg-secondary">Responses 地址（responses_url，可选）</span>
                <input
                  value={editor.responses_url}
                  onChange={(e) => setEditor({ ...editor, responses_url: e.target.value })}
                  placeholder="https://.../v1"
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1 md:col-span-2">
                <span className="text-[11px] text-fg-secondary">Anthropic Messages 地址（anthropic_url，可选）</span>
                <input
                  value={editor.anthropic_url}
                  onChange={(e) => setEditor({ ...editor, anthropic_url: e.target.value })}
                  placeholder="https://open.bigmodel.cn/api/anthropic"
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1 md:col-span-2">
                <span className="text-[11px] text-fg-secondary">
                  API Key
                  {editor.api_key_masked ? `（已保存 ${editor.api_key_masked}，留空保持不变）` : ''}
                </span>
                <input
                  type="password"
                  value={editor.api_key}
                  onChange={(e) => setEditor({ ...editor, api_key: e.target.value })}
                  placeholder={editor.api_key_masked ? '留空保持原密钥' : 'sk-...'}
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1">
                <span className="text-[11px] text-fg-secondary">认证方式</span>
                <select
                  value={editor.auth_mode}
                  onChange={(e) => setEditor({ ...editor, auth_mode: e.target.value })}
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 text-fg outline-none focus:border-brand"
                >
                  <option value="bearer">Authorization: Bearer</option>
                  <option value="api_key">x-api-key</option>
                </select>
              </label>
              <label className="space-y-1">
                <span className="text-[11px] text-fg-secondary">Header Profile</span>
                <select
                  value={editor.header_profile}
                  onChange={(e) => setEditor({ ...editor, header_profile: e.target.value })}
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 text-fg outline-none focus:border-brand"
                >
                  <option value="none">默认无特殊头</option>
                  <option value="browser">Browser（过 Cloudflare）</option>
                  <option value="grok_cli">Grok CLI</option>
                  <option value="openai_codex">OpenAI Codex</option>
                </select>
              </label>
              <label className="space-y-1">
                <span className="text-[11px] text-fg-secondary">OAuth 凭证文件路径（可选）</span>
                <input
                  value={editor.credential}
                  onChange={(e) => setEditor({ ...editor, credential: e.target.value })}
                  placeholder="/opt/astmora-router/credentials/..."
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1">
                <span className="text-[11px] text-fg-secondary">额度适配器（可选）</span>
                <select
                  value={editor.quota_provider}
                  onChange={(e) => setEditor({ ...editor, quota_provider: e.target.value })}
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 text-fg outline-none focus:border-brand"
                >
                  <option value="">自动识别</option>
                  <option value="minimax_coding_plan">MiniMax Coding Plan</option>
                  <option value="glm_coding_plan">GLM Coding Plan</option>
                  <option value="openai_billing">OpenAI Billing</option>
                </select>
              </label>
              <div className="space-y-1 md:col-span-2">
                <div className="flex items-center justify-between">
                  <span className="text-[11px] text-fg-secondary">
                    模型列表（每行或逗号分隔；可点击右侧实时探测）
                  </span>
                  <button
                    type="button"
                    disabled={probing}
                    onClick={() => void handleProbeModels()}
                    className="inline-flex h-6 items-center gap-1 rounded border border-brand/40 bg-brand/10 px-2 text-[11px] font-medium text-brand hover:bg-brand/20 disabled:opacity-50"
                  >
                    <RefreshCw className={`size-3 ${probing ? 'animate-spin' : ''}`} />
                    <span>探测上游模型</span>
                  </button>
                </div>
                <textarea
                  rows={4}
                  value={editor.models_text}
                  onChange={(e) => setEditor({ ...editor, models_text: e.target.value })}
                  placeholder="gpt-5&#10;claude-sonnet-4"
                  className="w-full rounded-lg border border-line bg-bg p-2.5 font-mono text-[11.5px] text-fg outline-none focus:border-brand"
                />
              </div>
              <div className="space-y-1.5 md:col-span-2">
                <div className="flex flex-wrap items-center justify-between gap-1.5">
                  <span className="text-fg-secondary">
                    排除模型规则（每行或逗号分隔，支持 <code className="font-mono">*</code> 通配符，自动从客户端隐藏）
                  </span>
                  <div className="flex flex-wrap gap-1">
                    {['token:*', '假流式/*', '无抗截断/*', '*（填表）*'].map((pat) => (
                      <button
                        key={pat}
                        type="button"
                        onClick={() => {
                          const existing = editor.exclude_models_text
                            .split(/[\n,]/)
                            .map((s) => s.trim())
                            .filter(Boolean)
                          if (!existing.includes(pat)) {
                            setEditor({
                              ...editor,
                              exclude_models_text: [...existing, pat].join('\n'),
                            })
                          }
                        }}
                        className="rounded border border-line bg-subtle px-1.5 py-0.5 font-mono text-[10px] text-fg-secondary hover:border-brand hover:text-brand"
                      >
                        + {pat}
                      </button>
                    ))}
                  </div>
                </div>
                <textarea
                  rows={2}
                  value={editor.exclude_models_text}
                  onChange={(e) => setEditor({ ...editor, exclude_models_text: e.target.value })}
                  placeholder="token:*&#10;假流式/*&#10;无抗截断/*"
                  className="w-full rounded-lg border border-line bg-bg p-2.5 font-mono text-[11.5px] text-fg outline-none focus:border-brand"
                />
              </div>
              <div className="flex flex-wrap gap-4 md:col-span-2">
                <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-fg">
                  <input
                    type="checkbox"
                    checked={editor.enabled}
                    onChange={(e) => setEditor({ ...editor, enabled: e.target.checked })}
                    className="size-3.5 accent-brand"
                  />
                  <span>启用该渠道</span>
                </label>
                <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-fg">
                  <input
                    type="checkbox"
                    checked={editor.lock_models}
                    onChange={(e) => setEditor({ ...editor, lock_models: e.target.checked })}
                    className="size-3.5 accent-brand"
                  />
                  <span>锁定模型列表（定时扫描不覆盖）</span>
                </label>
                <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-fg">
                  <input
                    type="checkbox"
                    checked={editor.exclusive}
                    onChange={(e) => setEditor({ ...editor, exclusive: e.target.checked })}
                    className="size-3.5 accent-brand"
                  />
                  <span>独占模型（从聚合渠道中移除同名模型）</span>
                </label>
              </div>
            </div>

            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setEditor(null)}
                className="h-8 rounded-lg border border-line px-3 text-xs text-fg-secondary hover:text-fg"
              >
                取消
              </button>
              <button
                type="button"
                disabled={busy}
                onClick={() => void handleSaveEditor()}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-4 text-xs font-medium text-white hover:opacity-95 disabled:opacity-50"
              >
                <Save className="size-3.5" />
                <span>保存渠道</span>
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Route Chain Editor Modal */}
      {routeEditor && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-[2px]">
          <div className="w-full max-w-xl rounded-2xl border border-line bg-elevated p-5 shadow-[var(--shadow-modal)]">
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold text-fg">
                配置模型路由：<code className="font-mono">{routeEditor.model}</code>
              </h3>
              <button
                type="button"
                onClick={() => setRouteEditor(null)}
                className="rounded-lg p-1 text-fg-muted hover:bg-subtle hover:text-fg"
              >
                <X className="size-4" />
              </button>
            </div>
            <div className="mt-3 space-y-3 text-xs">
              <label className="block space-y-1">
                <span className="text-fg-secondary">调度策略</span>
                <select
                  value={routeEditor.strategy}
                  onChange={(e) =>
                    setRouteEditor({
                      ...routeEditor,
                      strategy: e.target.value as 'failover' | 'round_robin',
                    })
                  }
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 text-fg outline-none focus:border-brand"
                >
                  <option value="failover">Failover（按顺序故障转移）</option>
                  <option value="round_robin">Round Robin（轮询负载均衡）</option>
                </select>
              </label>

              <div className="space-y-2">
                <div className="flex items-center justify-between">
                  <span className="text-fg-secondary">转发跳列表（留空保存即恢复自动路由）</span>
                  <button
                    type="button"
                    onClick={() =>
                      setRouteEditor({
                        ...routeEditor,
                        hops: [
                          ...routeEditor.hops,
                          { upstream: upstreams[0]?.name || '', model: routeEditor.model },
                        ],
                      })
                    }
                    className="inline-flex h-6 items-center gap-1 rounded bg-brand/12 px-2 text-[11px] font-medium text-brand"
                  >
                    <Plus className="size-3" />
                    <span>增加一跳</span>
                  </button>
                </div>
                {routeEditor.hops.map((hop, idx) => (
                  <div key={idx} className="flex items-center gap-2">
                    <span className="w-5 font-mono text-fg-muted">#{idx + 1}</span>
                    <select
                      value={hop.upstream}
                      onChange={(e) =>
                        setRouteEditor({
                          ...routeEditor,
                          hops: routeEditor.hops.map((h, i) =>
                            i === idx ? { ...h, upstream: e.target.value } : h,
                          ),
                        })
                      }
                      className="h-8 flex-1 rounded-lg border border-line bg-bg px-2 font-mono text-fg"
                    >
                      {upstreams.map((u) => (
                        <option key={u.name} value={u.name}>
                          {u.name}
                        </option>
                      ))}
                    </select>
                    <input
                      value={hop.model}
                      onChange={(e) =>
                        setRouteEditor({
                          ...routeEditor,
                          hops: routeEditor.hops.map((h, i) =>
                            i === idx ? { ...h, model: e.target.value } : h,
                          ),
                        })
                      }
                      placeholder="上游模型 ID"
                      className="h-8 flex-1 rounded-lg border border-line bg-bg px-2 font-mono text-fg"
                    />
                    <button
                      type="button"
                      onClick={() =>
                        setRouteEditor({
                          ...routeEditor,
                          hops: routeEditor.hops.filter((_, i) => i !== idx),
                        })
                      }
                      className="inline-flex size-8 items-center justify-center rounded-lg border border-rose-500/30 bg-rose-500/10 text-rose-500"
                    >
                      <Trash2 className="size-3.5" />
                    </button>
                  </div>
                ))}
              </div>
            </div>
            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setRouteEditor(null)}
                className="h-8 rounded-lg border border-line px-3 text-xs text-fg-secondary"
              >
                取消
              </button>
              <button
                type="button"
                onClick={() => void handleSaveRoute()}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-4 text-xs font-medium text-white"
              >
                <Save className="size-3.5" />
                <span>保存路由</span>
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Create Standalone Key Modal */}
      {createKeyOpen && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-[2px]">
          <div className="w-full max-w-md rounded-2xl border border-line bg-elevated p-5 shadow-[var(--shadow-modal)]">
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold text-fg">创建独立网关 API Key</h3>
              <button
                type="button"
                onClick={() => setCreateKeyOpen(false)}
                className="rounded-lg p-1 text-fg-muted hover:bg-subtle hover:text-fg"
              >
                <X className="size-4" />
              </button>
            </div>
            <div className="mt-4 space-y-3 text-xs">
              <label className="block space-y-1">
                <span className="text-fg-secondary">名称</span>
                <input
                  value={newKeyName}
                  onChange={(e) => setNewKeyName(e.target.value)}
                  placeholder="例如：claude-code-laptop"
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="block space-y-1">
                <span className="text-fg-secondary">每日请求次数上限（可选，留空不限）</span>
                <input
                  type="number"
                  min={0}
                  value={newKeyDailyReq}
                  onChange={(e) => setNewKeyDailyReq(e.target.value)}
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="block space-y-1">
                <span className="text-fg-secondary">30 天 Token 上限（可选，留空不限）</span>
                <input
                  type="number"
                  min={0}
                  value={newKeyMonthlyTok}
                  onChange={(e) => setNewKeyMonthlyTok(e.target.value)}
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
            </div>
            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setCreateKeyOpen(false)}
                className="h-8 rounded-lg border border-line px-3 text-xs text-fg-secondary"
              >
                取消
              </button>
              <button
                type="button"
                onClick={() => void handleCreateKey()}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-4 text-xs font-medium text-white"
              >
                <Plus className="size-3.5" />
                <span>生成 Key</span>
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Request Body Detail Modal */}
      {logDetail && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-[2px]">
          <div className="max-h-[88vh] w-full max-w-3xl overflow-y-auto rounded-2xl border border-line bg-elevated p-5 shadow-[var(--shadow-modal)]">
            <div className="flex items-center justify-between">
              <h3 className="font-mono text-sm font-semibold text-fg">
                请求 #{logDetail.id} · {logDetail.model} ({logDetail.upstream})
              </h3>
              <button
                type="button"
                onClick={() => setLogDetail(null)}
                className="rounded-lg p-1 text-fg-muted hover:bg-subtle hover:text-fg"
              >
                <X className="size-4" />
              </button>
            </div>
            <div className="mt-3 grid grid-cols-2 gap-2 rounded-xl border border-line bg-bg/60 p-3 font-mono text-[11px] md:grid-cols-4">
              <div>状态：{logDetail.status ?? 'ERR'}</div>
              <div>耗时：{logDetail.latency_ms}ms</div>
              <div>
                Tokens：{logDetail.input_tokens}/{logDetail.output_tokens}
              </div>
              <div>IP：{logDetail.client_ip || '-'}</div>
              {logDetail.error && (
                <div className="col-span-full text-rose-500">错误：{logDetail.error}</div>
              )}
            </div>
            <div className="mt-3 space-y-3 text-xs">
              <div>
                <div className="mb-1 font-medium text-fg-secondary">
                  请求正文{logDetail.request_truncated ? '（已截断）' : ''}
                </div>
                <pre className="max-h-60 overflow-auto rounded-xl border border-line bg-bg p-3 font-mono text-[11px] whitespace-pre-wrap text-fg">
                  {logDetail.request_body || '（无正文记录）'}
                </pre>
              </div>
              <div>
                <div className="mb-1 font-medium text-fg-secondary">
                  响应正文{logDetail.response_truncated ? '（已截断）' : ''}
                </div>
                <pre className="max-h-72 overflow-auto rounded-xl border border-line bg-bg p-3 font-mono text-[11px] whitespace-pre-wrap text-fg">
                  {logDetail.response_body || '（无正文记录）'}
                </pre>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* Legacy Router config.yaml Import Modal */}
      {importYamlOpen && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-[2px]">
          <div className="w-full max-w-xl rounded-2xl border border-line bg-elevated p-5 shadow-[var(--shadow-modal)]">
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold text-fg">导入旧版 astmora-router config.yaml</h3>
              <button
                type="button"
                onClick={() => setImportYamlOpen(false)}
                className="rounded-lg p-1 text-fg-muted hover:bg-subtle hover:text-fg"
              >
                <X className="size-4" />
              </button>
            </div>
            <textarea
              value={importYamlText}
              onChange={(e) => setImportYamlText(e.target.value)}
              rows={10}
              placeholder="粘贴旧版 config.yaml 内容..."
              className="mt-3 w-full rounded-xl border border-line bg-bg p-3 font-mono text-[11.5px] text-fg outline-none focus:border-brand"
            />
            <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
              <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-fg">
                <input
                  type="checkbox"
                  checked={importYamlMerge}
                  onChange={(e) => setImportYamlMerge(e.target.checked)}
                  className="size-3.5 accent-brand"
                />
                <span>合并到现有渠道（取消勾选将替换）</span>
              </label>
              <div className="flex gap-2">
                <button
                  type="button"
                  onClick={() => setImportYamlOpen(false)}
                  className="h-8 rounded-lg border border-line px-3 text-xs text-fg-secondary"
                >
                  取消
                </button>
                <button
                  type="button"
                  disabled={busy || !importYamlText.trim()}
                  onClick={async () => {
                    await onImportGatewayYaml({
                      yaml: importYamlText,
                      merge: importYamlMerge,
                      scan_after_import: true,
                    })
                    setImportYamlText('')
                    setImportYamlOpen(false)
                  }}
                  className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-white disabled:opacity-50"
                >
                  <Upload className="size-3.5" />
                  <span>导入并持久化</span>
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
