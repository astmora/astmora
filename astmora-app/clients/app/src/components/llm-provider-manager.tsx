import { Select } from '@/components/ui/select'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  Activity,
  AlertCircle,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Cpu,
  ExternalLink,
  KeyRound,
  Loader2,
  LogIn,
  LogOut,
  Pencil,
  Plus,
  RefreshCw,
  Search,
  SquareTerminal,
  Trash2,
  UserCheck,
  Zap,
} from 'lucide-react'
import { useEffect, useState } from 'react'

import { groupModelsByPrefix } from '@/lib/model-groups'
import { formatProtocolLabel } from '@/lib/runtime-stream'
import { isTauriDesktop } from '@/server-base'

import {
  cancelOpenAiOAuth,
  completeOpenAiOAuth,
  deleteLlmModel,
  deleteLlmProvider,
  getOpenAiOAuthStatus,
  listLlmModels,
  listLlmProviders,
  loadModelCatalog,
  logoutProviderOAuth,
  probeAcpAgent,
  probeLlmProvider,
  scanLlmProviders,
  startOpenAiOAuth,
  testLlmProvider,
  upsertLlmModel,
  upsertLlmProvider,
  type LlmProtocol,
  type LlmProviderOAuthSummary,
  type LlmProviderScanReport,
  type LlmProviderTestReport,
  type LlmProviderView,
  type ModelCatalog,
  type StartOpenAiOAuthResult,
} from '@/api'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'

type ProviderPreset = {
  id: string
  label: string
  vendor: string
  baseUrl: string
  protocol: LlmProtocol
}

const PROVIDER_PRESETS: ProviderPreset[] = [
  {
    id: 'openai',
    label: 'OpenAI',
    vendor: 'openai',
    baseUrl: 'https://api.openai.com/v1',
    protocol: 'openai_responses',
  },
  {
    id: 'anthropic',
    label: 'Anthropic Claude',
    vendor: 'anthropic',
    baseUrl: 'https://api.anthropic.com',
    protocol: 'anthropic_messages',
  },
  {
    id: 'ark',
    label: '火山方舟 Ark',
    vendor: 'ark',
    baseUrl: 'https://ark.cn-beijing.volces.com/api/v3',
    protocol: 'openai_responses',
  },
  {
    id: 'deepseek',
    label: 'DeepSeek',
    vendor: 'deepseek',
    baseUrl: 'https://api.deepseek.com/v1',
    protocol: 'openai_chat',
  },
  {
    id: 'kimi',
    label: 'Moonshot / Kimi',
    vendor: 'kimi',
    baseUrl: 'https://api.moonshot.cn/v1',
    protocol: 'openai_chat',
  },
  {
    id: 'minimax',
    label: 'MiniMax',
    vendor: 'minimax',
    baseUrl: 'https://api.minimax.chat/v1',
    protocol: 'openai_chat',
  },
  {
    id: 'openrouter',
    label: 'OpenRouter',
    vendor: 'openrouter',
    baseUrl: 'https://openrouter.ai/api/v1',
    protocol: 'openai_chat',
  },
]

const PROTOCOL_OPTIONS: ReadonlyArray<readonly [LlmProtocol, string]> = [
  ['openai_responses', 'Responses'],
  ['openai_chat', 'Chat Completions'],
  ['anthropic_messages', 'Anthropic'],
]

function ProtocolToggle({
  value,
  onChange,
}: {
  value: LlmProtocol
  onChange: (next: LlmProtocol) => void
}) {
  return (
    <div className="inline-flex flex-wrap rounded-md border border-border-accent p-0.5">
      {PROTOCOL_OPTIONS.map(([val, label]) => (
        <button
          key={val}
          type="button"
          onClick={() => onChange(val)}
          className={`rounded px-2.5 py-1 text-[11px] transition-colors ${
            value === val
              ? 'bg-muted font-medium text-foreground'
              : 'text-muted-foreground hover:text-foreground'
          }`}
        >
          {label}
        </button>
      ))}
    </div>
  )
}

function formatContextTokens(tokens: number): string {
  if (!tokens || tokens <= 0) return ''
  if (tokens >= 1_000_000) {
    const m = tokens / 1_000_000
    return `${Number.isInteger(m) ? m : m.toFixed(1)}M`
  }
  return `${Math.round(tokens / 1000)}k`
}

function isOpenAiOAuthEligible(
  id: string,
  vendor: string,
  baseUrl: string,
  oauth?: LlmProviderOAuthSummary | null,
): boolean {
  if (oauth?.connected) return true
  const normId = id.trim().toLowerCase()
  const normVendor = vendor.trim().toLowerCase()
  const normBase = baseUrl.trim().toLowerCase()
  return (
    normVendor === 'openai' ||
    normId === 'openai' ||
    normBase.startsWith('https://api.openai.com')
  )
}

function openExternalAuthUrl(url: string) {
  const target = url.trim()
  if (!target) return
  if (isTauriDesktop()) {
    const win = window as unknown as {
      __TAURI__?: { core?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> } }
      __TAURI_INTERNALS__?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> }
    }
    const invoke = win.__TAURI__?.core?.invoke ?? win.__TAURI_INTERNALS__?.invoke
    if (typeof invoke === 'function') {
      void invoke('open_external_url', { url: target }).catch(() => {
        window.open(target, '_blank', 'noopener,noreferrer')
      })
      return
    }
  }
  window.open(target, '_blank', 'noopener,noreferrer')
}

export function LlmProviderManager() {
  const queryClient = useQueryClient()
  const providersQuery = useQuery({
    queryKey: ['llm-providers'],
    queryFn: listLlmProviders,
  })
  const modelsQuery = useQuery({
    queryKey: ['llm-models'],
    queryFn: listLlmModels,
  })
  const catalogQuery = useQuery({
    queryKey: ['model-catalog'],
    queryFn: () => loadModelCatalog(),
    staleTime: 15_000,
    refetchInterval: (query) => (query.state.data?.scanning ? 1500 : false),
  })

  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const [probingId, setProbingId] = useState('')
  const [catalogSearch, setCatalogSearch] = useState('')
  const [expandedCatalogGroups, setExpandedCatalogGroups] = useState<Record<string, boolean>>({})

  // Provider dialog state
  const [providerDialogOpen, setProviderDialogOpen] = useState(false)
  const [editingExisting, setEditingExisting] = useState(false)
  const [provId, setProvId] = useState('')
  const [provVendor, setProvVendor] = useState('')
  const [provBaseUrl, setProvBaseUrl] = useState('')
  const [provApiKey, setProvApiKey] = useState('')
  const [provAuthMode, setProvAuthMode] = useState<'api_key' | 'oauth'>('api_key')
  const [provOAuth, setProvOAuth] = useState<LlmProviderOAuthSummary | null>(null)
  const [oauthFlow, setOAuthFlow] = useState<StartOpenAiOAuthResult | null>(null)
  const [oauthManualOpen, setOAuthManualOpen] = useState(false)
  const [oauthManualUrl, setOAuthManualUrl] = useState('')
  const [oauthCopied, setOAuthCopied] = useState(false)
  const [provProtocol, setProvProtocol] = useState<LlmProtocol>('openai_responses')
  const [provEnabled, setProvEnabled] = useState(true)
  const [provTestModel, setProvTestModel] = useState('')
  const [probeReport, setProbeReport] = useState<LlmProviderScanReport | null>(null)
  const [testReport, setTestReport] = useState<LlmProviderTestReport | null>(null)
  const [dialogError, setDialogError] = useState('')

  // Custom model route dialog state
  const [modelDialogOpen, setModelDialogOpen] = useState(false)
  const [routeId, setRouteId] = useState('')
  const [routeProviderId, setRouteProviderId] = useState('')
  const [routeUpstream, setRouteUpstream] = useState('')
  const [routeProtocol, setRouteProtocol] = useState<LlmProtocol>('openai_chat')
  const [routeContext, setRouteContext] = useState('128000')

  const invalidateAll = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ['llm-providers'] }),
      queryClient.invalidateQueries({ queryKey: ['llm-models'] }),
      queryClient.invalidateQueries({ queryKey: ['model-catalog'] }),
    ])
  }

  const saveProviderMutation = useMutation({
    mutationFn: upsertLlmProvider,
    onSuccess: async () => {
      setError('')
      setDialogError('')
      setProviderDialogOpen(false)
      setNotice('渠道已保存，可点击「扫描模型」拉取上游可用模型')
      await invalidateAll()
    },
    onError: (err: Error) => {
      setError(err.message)
      setDialogError(err.message)
    },
  })

  const probeProviderMutation = useMutation({
    mutationFn: probeLlmProvider,
    onSuccess: async (report) => {
      setDialogError('')
      setProbeReport(report)
      if (editingExisting && report.ok) {
        await queryClient.invalidateQueries({ queryKey: ['model-catalog'] })
      }
    },
    onError: (err: Error) => {
      setDialogError(err.message)
    },
  })

  const testProviderMutation = useMutation({
    mutationFn: testLlmProvider,
    onSuccess: async (report) => {
      setDialogError('')
      setTestReport(report)
      if (editingExisting && report.ok && report.discoveredModels.length > 0) {
        await queryClient.invalidateQueries({ queryKey: ['model-catalog'] })
      }
    },
    onError: (err: Error) => {
      setDialogError(err.message)
    },
  })

  const deleteProviderMutation = useMutation({
    mutationFn: deleteLlmProvider,
    onSuccess: async () => {
      setError('')
      setNotice('渠道已删除')
      await invalidateAll()
    },
    onError: (err: Error) => setError(err.message),
  })

  const scanMutation = useMutation({
    mutationFn: scanLlmProviders,
    onSuccess: async (result) => {
      setError('')
      setNotice(`已扫描到 ${result.discoveredCount} 个上游 API 模型`)
      await invalidateAll()
    },
    onError: (err: Error) => setError(err.message),
  })

  const saveModelMutation = useMutation({
    mutationFn: upsertLlmModel,
    onSuccess: async () => {
      setError('')
      setModelDialogOpen(false)
      setNotice('模型路由已保存')
      await invalidateAll()
    },
    onError: (err: Error) => setError(err.message),
  })

  const deleteModelMutation = useMutation({
    mutationFn: deleteLlmModel,
    onSuccess: async () => {
      setError('')
      setNotice('模型路由已删除')
      await invalidateAll()
    },
    onError: (err: Error) => setError(err.message),
  })

  const startOpenAiOAuthMutation = useMutation({
    mutationFn: startOpenAiOAuth,
    onSuccess: (flow) => {
      setDialogError('')
      setOAuthFlow(flow)
      setOAuthManualOpen(false)
      setOAuthManualUrl('')
      setOAuthCopied(false)
      openExternalAuthUrl(flow.authorizeUrl)
    },
    onError: (err: Error) => {
      setDialogError(err.message)
    },
  })

  const completeOpenAiOAuthMutation = useMutation({
    mutationFn: ({ flowId, callbackUrl }: { flowId: string; callbackUrl: string }) =>
      completeOpenAiOAuth(flowId, callbackUrl),
    onSuccess: async (report) => {
      await handleOAuthStatusReport(report)
    },
    onError: (err: Error) => {
      setDialogError(err.message)
    },
  })

  const logoutOAuthMutation = useMutation({
    mutationFn: logoutProviderOAuth,
    onSuccess: async () => {
      setDialogError('')
      setProvOAuth(null)
      setOAuthFlow(null)
      setProbeReport(null)
      setTestReport(null)
      setNotice('已退出 OpenAI 账号登录')
      await invalidateAll()
    },
    onError: (err: Error) => {
      setDialogError(err.message)
    },
  })

  async function handleOAuthStatusReport(report: {
    status: string
    error: string
    oauth?: LlmProviderOAuthSummary
    provider?: LlmProviderView
  }) {
    if (report.status === 'pending') return
    if (report.status === 'succeeded') {
      const nextId = report.provider?.id || provId.trim() || 'openai'
      const nextBaseUrl = report.provider?.baseUrl || provBaseUrl.trim() || 'https://api.openai.com/v1'
      const nextProtocol = report.provider?.defaultProtocol || 'openai_responses'
      setOAuthFlow(null)
      setOAuthManualOpen(false)
      setOAuthManualUrl('')
      setDialogError('')
      setEditingExisting(true)
      setProvId(nextId)
      setProvVendor('openai')
      setProvBaseUrl(nextBaseUrl)
      setProvProtocol(nextProtocol)
      setProvApiKey('')
      setProvAuthMode('oauth')
      setProvOAuth(report.oauth ?? report.provider?.oauth ?? null)
      const label =
        report.oauth?.accountEmail || report.oauth?.accountName || 'OpenAI 账号'
      setNotice(`已登录 ${label}（ChatGPT 订阅额度），正在扫描可用模型…`)
      await invalidateAll()
      probeProviderMutation.mutate({
        id: nextId,
        vendor: 'openai',
        base_url: nextBaseUrl,
        api_key: '',
        default_protocol: nextProtocol,
      })
      return
    }
    setOAuthFlow(null)
    if (report.status !== 'cancelled') {
      setDialogError(report.error || 'OpenAI 授权未完成，请重试。')
    }
  }

  useEffect(() => {
    if (!providerDialogOpen || !oauthFlow) return
    let stopped = false
    const timer = window.setInterval(() => {
      void getOpenAiOAuthStatus(oauthFlow.flowId)
        .then((report) => {
          if (stopped) return
          if (report.status !== 'pending') {
            void handleOAuthStatusReport(report)
          }
        })
        .catch(() => {})
    }, 1200)
    return () => {
      stopped = true
      window.clearInterval(timer)
    }
  }, [providerDialogOpen, oauthFlow])

  function handleProviderDialogOpenChange(nextOpen: boolean) {
    if (!nextOpen && oauthFlow) {
      void cancelOpenAiOAuth(oauthFlow.flowId)
      setOAuthFlow(null)
      setOAuthManualOpen(false)
      setOAuthManualUrl('')
    }
    setProviderDialogOpen(nextOpen)
  }

  function openAddProvider(preset?: ProviderPreset) {
    if (oauthFlow) {
      void cancelOpenAiOAuth(oauthFlow.flowId)
    }
    setEditingExisting(false)
    setProvId(preset?.id ?? '')
    setProvVendor(preset?.vendor ?? '')
    setProvBaseUrl(preset?.baseUrl ?? '')
    setProvApiKey('')
    setProvAuthMode('api_key')
    setProvOAuth(null)
    setOAuthFlow(null)
    setOAuthManualOpen(false)
    setOAuthManualUrl('')
    setProvProtocol(preset?.protocol ?? 'openai_responses')
    setProvEnabled(true)
    setProvTestModel('')
    setProbeReport(null)
    setTestReport(null)
    setDialogError('')
    setError('')
    setProviderDialogOpen(true)
  }

  function openEditProvider(item: LlmProviderView) {
    if (oauthFlow) {
      void cancelOpenAiOAuth(oauthFlow.flowId)
    }
    setEditingExisting(true)
    setProvId(item.id)
    setProvVendor(item.vendor)
    setProvBaseUrl(item.baseUrl)
    setProvApiKey('')
    setProvAuthMode(item.authMode === 'oauth' || item.oauth?.connected ? 'oauth' : 'api_key')
    setProvOAuth(item.oauth ?? null)
    setOAuthFlow(null)
    setOAuthManualOpen(false)
    setOAuthManualUrl('')
    setProvProtocol(item.defaultProtocol)
    setProvEnabled(item.enabled)
    setProvTestModel('')
    setProbeReport(null)
    setTestReport(null)
    setDialogError('')
    setError('')
    setProviderDialogOpen(true)
  }

  function buildProviderProbePayload() {
    return {
      id: provId.trim(),
      vendor: provVendor.trim(),
      base_url: provBaseUrl.trim(),
      api_key: provAuthMode === 'oauth' ? '' : provApiKey.trim(),
      default_protocol: provProtocol,
    }
  }

  function openAddModel() {
    const firstProv = providersQuery.data?.[0]
    setRouteId('')
    setRouteProviderId(firstProv?.id ?? '')
    setRouteUpstream('')
    setRouteProtocol(firstProv?.defaultProtocol ?? 'openai_chat')
    setRouteContext('128000')
    setError('')
    setModelDialogOpen(true)
  }

  async function handleProbeAcp(id: string) {
    setProbingId(id)
    setError('')
    try {
      const probed = await probeAcpAgent(id, true)
      if (probed) {
        queryClient.setQueryData<ModelCatalog>(['model-catalog'], (prev) => {
          if (!prev) return prev
          const exists = prev.acpAgents.some((a) => a.id === probed.id)
          return {
            ...prev,
            acpAgents: exists
              ? prev.acpAgents.map((a) => (a.id === probed.id ? probed : a))
              : [...prev.acpAgents, probed],
          }
        })
        setNotice(`${probed.name} 探测完成：${probed.models.length} 个模型，${probed.modes.length} 个权限模式`)
      }
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '探测 ACP 引擎失败')
    } finally {
      setProbingId((curr) => (curr === id ? '' : curr))
    }
  }

  const providers = providersQuery.data ?? []
  const savedRoutes = modelsQuery.data?.models ?? []
  const savedRouteIds = new Set(savedRoutes.map((m) => m.id))
  const catalogApiModels = catalogQuery.data?.apiModels ?? []
  const catalogScanning = catalogQuery.data?.scanning === true
  const acpAgents = catalogQuery.data?.acpAgents ?? []
  const availableAcp = acpAgents.filter((a) => a.available)

  return (
    <section className="space-y-4" aria-label="模型渠道与引擎">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
        <div className="min-w-0 flex-1 space-y-1">
          <h2 className="text-sm font-medium text-foreground">模型渠道与引擎</h2>
          <p className="text-xs text-muted-foreground">
            管理内核 LLM API 渠道与模型路由，并探测本机可用的 ACP 外部引擎。
          </p>
        </div>
        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
          <button
            type="button"
            disabled={scanMutation.isPending || providers.length === 0}
            onClick={() => scanMutation.mutate()}
            className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border-accent px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-40"
          >
            <RefreshCw
              size={12}
              strokeWidth={1.6}
              className={scanMutation.isPending || catalogScanning ? 'animate-spin' : ''}
            />
            <span>
              {scanMutation.isPending
                ? '扫描中…'
                : catalogScanning
                  ? '后台扫描中…'
                  : '扫描模型'}
            </span>
          </button>
          <button
            type="button"
            onClick={() => openAddProvider()}
            className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-2.5 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90"
          >
            <Plus size={12.5} strokeWidth={1.8} />
            <span>添加 API 渠道</span>
          </button>
        </div>
      </div>

      {notice && (
        <div className="flex items-center gap-2 rounded-lg border border-border bg-card px-3 py-2 text-xs text-foreground">
          <Check size={13} className="shrink-0 text-status-online" />
          <span>{notice}</span>
        </div>
      )}
      {error && <p className="text-xs text-destructive">{error}</p>}

      <div className="grid gap-4 lg:grid-cols-2">
        {/* Left column: API Providers + API Models */}
        <div className="space-y-3">
          <div className="overflow-hidden rounded-lg border border-border bg-card">
            <div className="flex items-center justify-between border-b border-border px-3.5 py-2.5">
              <span className="inline-flex items-center gap-1.5 text-xs font-medium text-foreground">
                <Zap size={13} strokeWidth={1.6} className="text-muted-foreground" />
                API 渠道
                <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] font-normal text-muted-foreground tabular-nums">
                  {providers.length}
                </span>
              </span>
              {providers.length > 0 && (
                <button
                  type="button"
                  onClick={openAddModel}
                  className="inline-flex items-center gap-1 text-[11px] text-muted-foreground transition-colors hover:text-foreground"
                >
                  <Plus size={11} />
                  <span>手动添加模型</span>
                </button>
              )}
            </div>

            {providersQuery.isLoading ? (
              <p className="px-3.5 py-5 text-xs text-muted-foreground">正在读取渠道…</p>
            ) : providers.length === 0 ? (
              <div className="space-y-3 px-3.5 py-5">
                <p className="text-xs text-muted-foreground">
                  尚未配置 API 渠道。选择一个常用预设快速接入，或点击上方「添加 API 渠道」。
                </p>
                <div className="flex flex-wrap gap-1.5">
                  {PROVIDER_PRESETS.map((preset) => (
                    <button
                      key={preset.id}
                      type="button"
                      onClick={() => openAddProvider(preset)}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent bg-background px-2.5 text-xs text-foreground transition-colors hover:bg-muted"
                    >
                      <Plus size={11} className="text-muted-foreground" />
                      <span>{preset.label}</span>
                    </button>
                  ))}
                </div>
              </div>
            ) : (
              <ul className="divide-y divide-border">
                {providers.map((item) => (
                  <li
                    key={item.id}
                    className="flex items-center gap-3 px-3.5 py-2.5 transition-colors hover:bg-muted/40"
                  >
                    <span
                      className={`size-2 shrink-0 rounded-full ${
                        item.enabled ? 'bg-status-online' : 'bg-muted-foreground/40'
                      }`}
                    />
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="truncate text-xs font-medium text-foreground">{item.id}</span>
                        {item.vendor && item.vendor !== item.id && (
                          <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                            {item.vendor}
                          </span>
                        )}
                        <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                          {formatProtocolLabel(item.defaultProtocol) || 'Chat'}
                        </span>
                        {item.oauth?.connected ? (
                          <span
                            title={
                              item.oauth.accountEmail
                                ? `已登录 ChatGPT 账号：${item.oauth.accountEmail}`
                                : '已登录 OpenAI / ChatGPT 账号'
                            }
                            className={`inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-[10px] ${
                              item.oauth.needsReauth
                                ? 'bg-amber-500/15 text-amber-600 dark:text-amber-300'
                                : 'bg-status-online/12 text-status-online'
                            }`}
                          >
                            <UserCheck size={10} />
                            <span>
                              {item.oauth.needsReauth ? '需重新登录' : 'ChatGPT 账号'}
                            </span>
                          </span>
                        ) : item.hasApiKey ? (
                          <span
                            title="已配置 API Key"
                            className="inline-flex items-center gap-0.5 text-[10px] text-status-online"
                          >
                            <KeyRound size={10} />
                          </span>
                        ) : null}
                      </div>
                      <p className="mt-0.5 truncate font-mono text-[11px] text-muted-foreground">
                        {item.baseUrl}
                      </p>
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      <button
                        type="button"
                        aria-label={`编辑 ${item.id}`}
                        onClick={() => openEditProvider(item)}
                        className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                      >
                        <Pencil size={12.5} strokeWidth={1.6} />
                      </button>
                      <button
                        type="button"
                        aria-label={`删除 ${item.id}`}
                        disabled={deleteProviderMutation.isPending}
                        onClick={() => deleteProviderMutation.mutate(item.id)}
                        className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-destructive/10 hover:text-destructive disabled:opacity-40"
                      >
                        <Trash2 size={12.5} strokeWidth={1.6} />
                      </button>
                    </div>
                  </li>
                ))}
              </ul>
            )}
          </div>

          {catalogApiModels.length > 0 && (() => {
            const needle = catalogSearch.trim().toLowerCase()
            const filtered = needle
              ? catalogApiModels.filter(
                  (m) =>
                    m.id.toLowerCase().includes(needle) ||
                    m.providerId.toLowerCase().includes(needle),
                )
              : catalogApiModels
            const groups = groupModelsByPrefix(filtered, (m) => m.id)
            const showGroupHeaders = groups.length > 1
            const collapseByDefault = !needle && showGroupHeaders && filtered.length > 16
            return (
              <div className="overflow-hidden rounded-lg border border-border bg-card">
                <div className="flex items-center justify-between gap-2 border-b border-border px-3.5 py-2">
                  <span className="inline-flex items-center gap-1.5 text-xs font-medium text-foreground">
                    <Cpu size={13} strokeWidth={1.6} className="text-muted-foreground" />
                    已就绪 API 模型
                    <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] font-normal text-muted-foreground tabular-nums">
                      {catalogApiModels.length}
                    </span>
                  </span>
                  {catalogApiModels.length > 6 && (
                    <div className="relative w-40">
                      <Search
                        size={11.5}
                        className="pointer-events-none absolute top-1/2 left-2 -translate-y-1/2 text-muted-foreground"
                      />
                      <Input
                        value={catalogSearch}
                        onChange={(e) => setCatalogSearch(e.target.value)}
                        placeholder="搜索模型…"
                        className="h-6.5 pl-6.5 text-[11px]"
                      />
                    </div>
                  )}
                </div>
                <div className="max-h-96 divide-y divide-border overflow-y-auto">
                  {groups.length === 0 ? (
                    <p className="px-3.5 py-4 text-center text-xs text-muted-foreground">
                      没有匹配的模型
                    </p>
                  ) : (
                    groups.map((group, idx) => {
                      const expanded = !showGroupHeaders || Boolean(needle)
                        ? true
                        : (expandedCatalogGroups[group.key] ?? (collapseByDefault ? idx === 0 : true))
                      return (
                        <div key={group.key}>
                          {showGroupHeaders && (
                            <button
                              type="button"
                              onClick={() =>
                                setExpandedCatalogGroups((prev) => ({
                                  ...prev,
                                  [group.key]: !expanded,
                                }))
                              }
                              className="flex w-full items-center justify-between gap-2 bg-muted/35 px-3.5 py-1.5 text-left text-[11px] font-medium text-muted-foreground transition-colors hover:bg-muted/65 hover:text-foreground"
                            >
                              <span className="inline-flex items-center gap-1.5">
                                {expanded ? <ChevronDown size={11.5} /> : <ChevronRight size={11.5} />}
                                <span>{group.label}</span>
                              </span>
                              <span className="rounded bg-background/80 px-1.5 py-0.2 font-mono text-[10px] tabular-nums">
                                {group.entries.length}
                              </span>
                            </button>
                          )}
                          {expanded && (
                            <ul className="divide-y divide-border/70">
                              {group.entries.map((entry) => {
                                const m = entry.item
                                return (
                                  <li
                                    key={`${m.providerId}:${m.id}`}
                                    className={`flex items-center justify-between gap-2 py-2 text-xs ${
                                      showGroupHeaders ? 'ps-6 pe-3.5' : 'px-3.5'
                                    }`}
                                  >
                                    <div className="min-w-0 flex-1">
                                      <span
                                        title={m.id}
                                        className="block truncate font-mono text-[11.5px] text-foreground"
                                      >
                                        {entry.displayLabel}
                                      </span>
                                      <span className="text-[10.5px] text-muted-foreground">
                                        {m.providerId}
                                        {m.contextTokens > 0 ? ` · ${formatContextTokens(m.contextTokens)}` : ''}
                                        {' · '}
                                        {formatProtocolLabel(m.protocol) || 'Chat'}
                                      </span>
                                    </div>
                                    {savedRouteIds.has(m.id) && (
                                      <button
                                        type="button"
                                        aria-label={`删除模型路由 ${m.id}`}
                                        disabled={deleteModelMutation.isPending}
                                        onClick={() => deleteModelMutation.mutate(m.id)}
                                        className="inline-flex size-6 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                                      >
                                        <Trash2 size={11.5} />
                                      </button>
                                    )}
                                  </li>
                                )
                              })}
                            </ul>
                          )}
                        </div>
                      )
                    })
                  )}
                </div>
              </div>
            )
          })()}
        </div>

        {/* Right column: Local ACP Agents */}
        <div className="overflow-hidden rounded-lg border border-border bg-card">
          <div className="flex items-center justify-between border-b border-border px-3.5 py-2.5">
            <span className="inline-flex items-center gap-1.5 text-xs font-medium text-foreground">
              <SquareTerminal size={13} strokeWidth={1.6} className="text-muted-foreground" />
              本机 ACP 引擎
              <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] font-normal text-muted-foreground tabular-nums">
                {availableAcp.length} / {acpAgents.length}
              </span>
            </span>
          </div>
          {catalogQuery.isLoading ? (
            <p className="px-3.5 py-5 text-xs text-muted-foreground">正在检测本机 ACP 引擎…</p>
          ) : acpAgents.length === 0 ? (
            <p className="px-3.5 py-5 text-xs text-muted-foreground">暂无 ACP 引擎目录。</p>
          ) : (
            <ul className="max-h-[28rem] divide-y divide-border overflow-y-auto">
              {[...acpAgents]
                .sort((a, b) => Number(b.available) - Number(a.available))
                .map((agent) => {
                  const isProbing = probingId === agent.id
                  return (
                    <li
                      key={agent.id}
                      className="flex items-center gap-3 px-3.5 py-2.5 transition-colors hover:bg-muted/40"
                    >
                      <span
                        className={`size-2 shrink-0 rounded-full ${
                          agent.available ? 'bg-status-online' : 'bg-muted-foreground/35'
                        }`}
                      />
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1.5">
                          <span className="truncate text-xs font-medium text-foreground">
                            {agent.name}
                          </span>
                          <span className="font-mono text-[10.5px] text-muted-foreground">
                            acp:{agent.id}
                          </span>
                        </div>
                        <p className="mt-0.5 truncate text-[11px] text-muted-foreground">
                          {agent.available
                            ? agent.models.length > 0
                              ? `${agent.models.length} 个模型${agent.currentModel ? ` · 默认 ${agent.currentModel}` : ''}`
                              : agent.modes.length > 0
                                ? `已就绪 · ${agent.modes.length} 个权限模式（点击探测获取模型）`
                                : '已安装 · 点击探测获取模型与模式'
                            : '未检测到本地 CLI'}
                        </p>
                      </div>
                      {agent.available && (
                        <button
                          type="button"
                          disabled={isProbing}
                          onClick={() => void handleProbeAcp(agent.id)}
                          className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border-accent px-2 text-[11px] text-foreground transition-colors hover:bg-muted disabled:opacity-40"
                        >
                          {isProbing ? (
                            <Loader2 size={11} className="animate-spin" />
                          ) : (
                            <RefreshCw size={11} strokeWidth={1.6} />
                          )}
                          <span>{isProbing ? '探测中' : '探测'}</span>
                        </button>
                      )}
                    </li>
                  )
                })}
            </ul>
          )}
        </div>
      </div>

      {/* Add / Edit Provider Dialog */}
      <Dialog open={providerDialogOpen} onOpenChange={handleProviderDialogOpenChange}>
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-lg">
          <form
            className="space-y-3.5"
            onSubmit={(event) => {
              event.preventDefault()
              if (!provId.trim() || !provBaseUrl.trim()) return
              saveProviderMutation.mutate({
                id: provId.trim(),
                vendor: provVendor.trim(),
                base_url: provBaseUrl.trim(),
                api_key: provAuthMode === 'oauth' ? '' : provApiKey.trim(),
                default_protocol: provProtocol,
                enabled: provEnabled,
              })
            }}
          >
            <DialogHeader>
              <DialogTitle>{editingExisting ? `编辑渠道 · ${provId}` : '添加 API 渠道'}</DialogTitle>
              <DialogDescription>
                配置兼容 OpenAI Chat / Responses / Anthropic 协议的 LLM 服务商，支持直接扫描模型与连接测试。
              </DialogDescription>
            </DialogHeader>

            {!editingExisting && (
              <div className="flex flex-wrap gap-1.5">
                {PROVIDER_PRESETS.map((preset) => (
                  <button
                    key={preset.id}
                    type="button"
                    onClick={() => {
                      setProvId(preset.id)
                      setProvVendor(preset.vendor)
                      setProvBaseUrl(preset.baseUrl)
                      setProvProtocol(preset.protocol)
                      if (preset.id !== 'openai') {
                        setProvAuthMode('api_key')
                        setProvOAuth(null)
                      }
                      setProbeReport(null)
                      setTestReport(null)
                      setDialogError('')
                    }}
                    className="rounded-md border border-border-accent px-2 py-1 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  >
                    {preset.label}
                  </button>
                ))}
              </div>
            )}

            <div className="grid grid-cols-2 gap-2.5">
              <label className="space-y-1 text-xs">
                <span className="text-muted-foreground">渠道 ID</span>
                <Input
                  value={provId}
                  disabled={editingExisting}
                  onChange={(e) => setProvId(e.target.value)}
                  placeholder="例如 openai / ark"
                  className="h-8 text-xs"
                  required
                />
              </label>
              <label className="space-y-1 text-xs">
                <span className="text-muted-foreground">厂商标识 (可选)</span>
                <Input
                  value={provVendor}
                  onChange={(e) => setProvVendor(e.target.value)}
                  placeholder="openai / ark / deepseek"
                  className="h-8 text-xs"
                />
              </label>
            </div>

            <label className="block space-y-1 text-xs">
              <span className="text-muted-foreground">Base URL</span>
              <Input
                value={provBaseUrl}
                onChange={(e) => setProvBaseUrl(e.target.value)}
                placeholder="https://api.openai.com/v1"
                className="h-8 font-mono text-xs"
                required
              />
            </label>

            {isOpenAiOAuthEligible(provId, provVendor, provBaseUrl, provOAuth) && (
              <div className="space-y-1 text-xs">
                <span className="block text-muted-foreground">认证方式</span>
                <div className="inline-flex rounded-md border border-border-accent p-0.5">
                  <button
                    type="button"
                    onClick={() => {
                      setProvAuthMode('api_key')
                      setDialogError('')
                    }}
                    className={`rounded px-2.5 py-1 text-[11px] transition-colors ${
                      provAuthMode === 'api_key'
                        ? 'bg-muted font-medium text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    API Key
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setProvAuthMode('oauth')
                      if (!provId.trim()) setProvId('openai')
                      if (!provVendor.trim()) setProvVendor('openai')
                      if (!provBaseUrl.trim()) setProvBaseUrl('https://api.openai.com/v1')
                      setProvProtocol('openai_responses')
                      setDialogError('')
                    }}
                    className={`rounded px-2.5 py-1 text-[11px] transition-colors ${
                      provAuthMode === 'oauth'
                        ? 'bg-muted font-medium text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    OpenAI / ChatGPT 账号登录
                  </button>
                </div>
              </div>
            )}

            {provAuthMode === 'oauth' &&
            isOpenAiOAuthEligible(provId, provVendor, provBaseUrl, provOAuth) ? (
              <div className="space-y-2.5 rounded-lg border border-border bg-muted/25 p-3">
                {provOAuth?.connected && !oauthFlow ? (
                  <div className="space-y-2">
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0 space-y-0.5">
                        <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
                          <UserCheck size={13} className="shrink-0 text-status-online" />
                          <span className="truncate">
                            {provOAuth.accountEmail || provOAuth.accountName || '已登录 OpenAI 账号'}
                          </span>
                        </div>
                        <p className="text-[11px] text-muted-foreground">
                          {provOAuth.needsReauth
                            ? '登录凭证已过期，请点击重新授权。'
                            : '已授权使用 ChatGPT 订阅额度（Responses 协议，Token 自动续期）。'}
                        </p>
                      </div>
                      <div className="flex shrink-0 items-center gap-1.5">
                        <button
                          type="button"
                          disabled={startOpenAiOAuthMutation.isPending}
                          onClick={() => {
                            setDialogError('')
                            startOpenAiOAuthMutation.mutate({
                              provider_id: provId.trim() || 'openai',
                              base_url: provBaseUrl.trim() || 'https://api.openai.com/v1',
                              default_protocol: 'openai_responses',
                              enabled: provEnabled,
                            })
                          }}
                          className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent bg-background px-2 text-[11px] text-foreground transition-colors hover:bg-muted disabled:opacity-40"
                        >
                          <RefreshCw size={11} />
                          <span>重新授权</span>
                        </button>
                        <button
                          type="button"
                          disabled={logoutOAuthMutation.isPending}
                          onClick={() => logoutOAuthMutation.mutate(provId.trim() || 'openai')}
                          className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent bg-background px-2 text-[11px] text-muted-foreground transition-colors hover:border-destructive/40 hover:text-destructive disabled:opacity-40"
                        >
                          <LogOut size={11} />
                          <span>退出登录</span>
                        </button>
                      </div>
                    </div>
                  </div>
                ) : oauthFlow ? (
                  <div className="space-y-2.5">
                    <div className="flex items-center justify-between gap-2">
                      <span className="inline-flex items-center gap-1.5 text-xs font-medium text-foreground">
                        <Loader2 size={13} className="animate-spin text-brand" />
                        <span>等待浏览器完成 OpenAI 授权…</span>
                      </span>
                      <button
                        type="button"
                        onClick={() => {
                          void cancelOpenAiOAuth(oauthFlow.flowId)
                          setOAuthFlow(null)
                          setOAuthManualOpen(false)
                          setOAuthManualUrl('')
                        }}
                        className="text-[11px] text-muted-foreground hover:text-foreground"
                      >
                        取消
                      </button>
                    </div>
                    <p className="text-[11px] leading-relaxed text-muted-foreground">
                      请在刚打开的浏览器页面登录 ChatGPT 并勾选允许使用订阅额度；完成后将自动回传至 Astmora。
                    </p>
                    <div className="flex flex-wrap items-center gap-1.5">
                      <button
                        type="button"
                        onClick={() => openExternalAuthUrl(oauthFlow.authorizeUrl)}
                        className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent bg-background px-2.5 text-[11px] text-foreground transition-colors hover:bg-muted"
                      >
                        <ExternalLink size={11} />
                        <span>重新打开授权页</span>
                      </button>
                      <button
                        type="button"
                        onClick={() => {
                          void navigator.clipboard?.writeText(oauthFlow.authorizeUrl)
                          setOAuthCopied(true)
                          window.setTimeout(() => setOAuthCopied(false), 1800)
                        }}
                        className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent bg-background px-2.5 text-[11px] text-foreground transition-colors hover:bg-muted"
                      >
                        {oauthCopied ? <Check size={11} className="text-status-online" /> : <Copy size={11} />}
                        <span>{oauthCopied ? '已复制链接' : '复制授权链接'}</span>
                      </button>
                      <button
                        type="button"
                        onClick={() => setOAuthManualOpen((prev) => !prev)}
                        className="ml-auto text-[11px] text-muted-foreground underline-offset-2 hover:text-foreground hover:underline"
                      >
                        {oauthManualOpen ? '收起手动回调' : '远程/未自动回跳？手动粘贴回调链接'}
                      </button>
                    </div>
                    {oauthManualOpen && (
                      <div className="space-y-1.5 rounded-md border border-border bg-background/60 p-2.5">
                        <p className="text-[10.5px] text-muted-foreground">
                          若浏览器跳转到 <span className="font-mono">127.0.0.1</span> 提示无法访问（如连接远程主机），请复制地址栏中的完整 URL 粘贴到下方：
                        </p>
                        <div className="flex items-center gap-1.5">
                          <Input
                            value={oauthManualUrl}
                            onChange={(e) => setOAuthManualUrl(e.target.value)}
                            placeholder="http://127.0.0.1:1455/auth/callback?code=...&state=..."
                            className="h-7.5 flex-1 font-mono text-[11px]"
                          />
                          <button
                            type="button"
                            disabled={
                              completeOpenAiOAuthMutation.isPending || !oauthManualUrl.trim()
                            }
                            onClick={() => {
                              setDialogError('')
                              completeOpenAiOAuthMutation.mutate({
                                flowId: oauthFlow.flowId,
                                callbackUrl: oauthManualUrl.trim(),
                              })
                            }}
                            className="inline-flex h-7.5 shrink-0 items-center rounded-md bg-brand px-2.5 text-[11px] font-medium text-on-brand hover:bg-brand/90 disabled:opacity-40"
                          >
                            {completeOpenAiOAuthMutation.isPending ? '验证中…' : '完成登录'}
                          </button>
                        </div>
                      </div>
                    )}
                  </div>
                ) : (
                  <div className="space-y-2">
                    <p className="text-[11px] leading-relaxed text-muted-foreground">
                      通过 OpenAI 官方 Sign in with ChatGPT 登录，直接使用你的 ChatGPT Plus / Pro / Team / Enterprise 订阅额度调用模型，无需 API Key，也无需安装 Codex CLI。
                    </p>
                    <button
                      type="button"
                      disabled={startOpenAiOAuthMutation.isPending}
                      onClick={() => {
                        setDialogError('')
                        startOpenAiOAuthMutation.mutate({
                          provider_id: provId.trim() || 'openai',
                          base_url: provBaseUrl.trim() || 'https://api.openai.com/v1',
                          default_protocol: 'openai_responses',
                          enabled: provEnabled,
                        })
                      }}
                      className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-40"
                    >
                      {startOpenAiOAuthMutation.isPending ? (
                        <Loader2 size={13} className="animate-spin" />
                      ) : (
                        <LogIn size={13} />
                      )}
                      <span>
                        {startOpenAiOAuthMutation.isPending
                          ? '正在准备授权页…'
                          : '使用 OpenAI / ChatGPT 账号登录'}
                      </span>
                    </button>
                  </div>
                )}
              </div>
            ) : (
              <label className="block space-y-1 text-xs">
                <span className="text-muted-foreground">API Key</span>
                <Input
                  type="password"
                  value={provApiKey}
                  onChange={(e) => setProvApiKey(e.target.value)}
                  placeholder={editingExisting ? '留空则保留当前已保存的 Key' : 'sk-...'}
                  className="h-8 font-mono text-xs"
                />
              </label>
            )}

            <div className="flex items-center justify-between gap-3">
              <div className="space-y-1 text-xs">
                <span className="block text-muted-foreground">默认协议</span>
                <ProtocolToggle value={provProtocol} onChange={setProvProtocol} />
              </div>
              <label className="inline-flex cursor-pointer items-center gap-2 pt-4 text-xs text-foreground">
                <input
                  type="checkbox"
                  checked={provEnabled}
                  onChange={(e) => setProvEnabled(e.target.checked)}
                  className="accent-brand"
                />
                <span>启用</span>
              </label>
            </div>

            {/* Inline Model Scan & Connection Test Panel */}
            {(() => {
              const scannedModels =
                probeReport?.modelIds.length
                  ? probeReport.modelIds
                  : testReport?.discoveredModels ?? []
              const existingModels = editingExisting
                ? catalogApiModels
                    .filter((m) => m.providerId === provId)
                    .map((m) => m.id)
                : []
              const candidateModels =
                scannedModels.length > 0 ? scannedModels : existingModels
              const isProbing = probeProviderMutation.isPending
              const isTesting = testProviderMutation.isPending
              const canRunAction = Boolean(provBaseUrl.trim()) && !isProbing && !isTesting

              return (
                <div className="space-y-2.5 rounded-lg border border-border bg-muted/25 p-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-[11.5px] font-medium text-foreground">
                      模型扫描与连通测试
                    </span>
                    <div className="flex items-center gap-1.5">
                      <button
                        type="button"
                        disabled={!canRunAction}
                        onClick={() => {
                          setDialogError('')
                          probeProviderMutation.mutate(buildProviderProbePayload())
                        }}
                        className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border-accent bg-background px-2.5 text-[11.5px] text-foreground transition-colors hover:bg-muted disabled:opacity-40"
                      >
                        <RefreshCw
                          size={11.5}
                          strokeWidth={1.7}
                          className={isProbing ? 'animate-spin' : ''}
                        />
                        <span>{isProbing ? '扫描中…' : '扫描模型'}</span>
                      </button>
                      <button
                        type="button"
                        disabled={!canRunAction}
                        onClick={() => {
                          setDialogError('')
                          testProviderMutation.mutate({
                            ...buildProviderProbePayload(),
                            model: provTestModel.trim() || undefined,
                          })
                        }}
                        className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border-accent bg-background px-2.5 text-[11.5px] text-foreground transition-colors hover:bg-muted disabled:opacity-40"
                      >
                        {isTesting ? (
                          <Loader2 size={11.5} className="animate-spin" />
                        ) : (
                          <Activity size={11.5} strokeWidth={1.7} />
                        )}
                        <span>{isTesting ? '测试中…' : '测试连接'}</span>
                      </button>
                    </div>
                  </div>

                  <label className="block space-y-1 text-xs">
                    <span className="text-[11px] text-muted-foreground">
                      测试模型 (可选，留空则自动扫描并选取)
                    </span>
                    <Input
                      value={provTestModel}
                      onChange={(e) => setProvTestModel(e.target.value)}
                      placeholder={
                        candidateModels[0]
                          ? `留空默认尝试，例如 ${candidateModels[0]}`
                          : '例如 gpt-4o-mini / claude-sonnet-4-5'
                      }
                      className="h-7.5 font-mono text-[11.5px]"
                    />
                  </label>

                  {dialogError && (
                    <div className="flex items-start gap-1.5 rounded-md border border-destructive/30 bg-destructive/10 px-2.5 py-2 text-[11.5px] text-destructive">
                      <AlertCircle size={13} className="mt-0.5 shrink-0" />
                      <span className="break-all">{dialogError}</span>
                    </div>
                  )}

                  {testReport && (
                    <div
                      className={`space-y-1 rounded-md border px-2.5 py-2 text-[11.5px] ${
                        testReport.ok
                          ? 'border-status-online/30 bg-status-online/10 text-foreground'
                          : 'border-destructive/30 bg-destructive/10 text-destructive'
                      }`}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="inline-flex items-center gap-1.5 font-medium">
                          {testReport.ok ? (
                            <Check size={12.5} className="shrink-0 text-status-online" />
                          ) : (
                            <AlertCircle size={12.5} className="shrink-0" />
                          )}
                          <span>
                            {testReport.ok ? '测试通过' : '测试失败'}
                            {testReport.model ? ` · ${testReport.model}` : ''}
                          </span>
                        </span>
                        <span className="shrink-0 font-mono text-[10.5px] text-muted-foreground tabular-nums">
                          {formatProtocolLabel(testReport.protocol) || 'Chat'}
                          {testReport.latencyMs > 0 ? ` · ${testReport.latencyMs} ms` : ''}
                        </span>
                      </div>
                      {testReport.ok && testReport.replyPreview && (
                        <p className="truncate font-mono text-[11px] text-muted-foreground">
                          回复：{testReport.replyPreview}
                        </p>
                      )}
                      {!testReport.ok && testReport.error && (
                        <p className="break-all text-[11px]">{testReport.error}</p>
                      )}
                      {!testReport.ok && testReport.endpointUrl && (
                        <p className="truncate font-mono text-[10.5px] text-muted-foreground">
                          请求地址：{testReport.endpointUrl}
                        </p>
                      )}
                    </div>
                  )}

                  {probeReport && (
                    <div
                      className={`space-y-1.5 rounded-md border px-2.5 py-2 text-[11.5px] ${
                        probeReport.ok
                          ? 'border-border bg-background/70 text-foreground'
                          : 'border-destructive/30 bg-destructive/10 text-destructive'
                      }`}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="inline-flex items-center gap-1.5 font-medium">
                          {probeReport.ok ? (
                            <Check size={12.5} className="shrink-0 text-status-online" />
                          ) : (
                            <AlertCircle size={12.5} className="shrink-0" />
                          )}
                          <span>
                            {probeReport.ok
                              ? probeReport.discoveredCount > 0
                                ? `扫描到 ${probeReport.discoveredCount} 个模型`
                                : '接口已连通，但未返回模型列表'
                              : '模型扫描失败'}
                          </span>
                        </span>
                        <span className="shrink-0 font-mono text-[10.5px] text-muted-foreground tabular-nums">
                          {probeReport.statusCode ? `HTTP ${probeReport.statusCode}` : ''}
                          {probeReport.latencyMs > 0
                            ? `${probeReport.statusCode ? ' · ' : ''}${probeReport.latencyMs} ms`
                            : ''}
                        </span>
                      </div>
                      {!probeReport.ok && probeReport.error && (
                        <p className="break-all text-[11px]">{probeReport.error}</p>
                      )}
                      {probeReport.ok && probeReport.modelIds.length > 0 && (
                        <div className="space-y-1">
                          <p className="text-[10.5px] text-muted-foreground">
                            点击模型可填入上方「测试模型」：
                          </p>
                          <div className="flex max-h-28 flex-wrap gap-1 overflow-y-auto pr-0.5">
                            {probeReport.modelIds.map((modelId) => {
                              const selected = provTestModel.trim() === modelId
                              return (
                                <button
                                  key={modelId}
                                  type="button"
                                  onClick={() =>
                                    setProvTestModel((prev) =>
                                      prev.trim() === modelId ? '' : modelId,
                                    )
                                  }
                                  className={`max-w-full truncate rounded border px-1.5 py-0.5 font-mono text-[10.5px] transition-colors ${
                                    selected
                                      ? 'border-brand/35 bg-brand/14 font-medium text-brand dark:border-brand-bright/35 dark:bg-brand/20 dark:text-brand-bright'
                                      : 'border-border-accent bg-muted/40 text-foreground hover:bg-muted'
                                  }`}
                                  title={modelId}
                                >
                                  {modelId}
                                </button>
                              )
                            })}
                          </div>
                        </div>
                      )}
                    </div>
                  )}
                </div>
              )
            })()}

            <DialogFooter className="gap-2 pt-1">
              <button
                type="button"
                onClick={() => handleProviderDialogOpenChange(false)}
                className="inline-flex h-8 items-center rounded-lg border border-border-accent px-3 text-xs text-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="submit"
                disabled={saveProviderMutation.isPending || !provId.trim() || !provBaseUrl.trim()}
                className="inline-flex h-8 items-center rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90 disabled:opacity-40"
              >
                {saveProviderMutation.isPending ? '保存中…' : '保存渠道'}
              </button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Add Custom Model Route Dialog */}
      <Dialog open={modelDialogOpen} onOpenChange={setModelDialogOpen}>
        <DialogContent className="max-w-md">
          <form
            className="space-y-3.5"
            onSubmit={(event) => {
              event.preventDefault()
              const id = routeId.trim()
              const pid = routeProviderId.trim()
              if (!id || !pid) return
              saveModelMutation.mutate({
                id,
                provider_id: pid,
                upstream_model: routeUpstream.trim() || id,
                protocol: routeProtocol,
                context_tokens: Number(routeContext) || 128000,
                enabled: true,
              })
            }}
          >
            <DialogHeader>
              <DialogTitle>添加自定义模型路由</DialogTitle>
              <DialogDescription>
                当上游渠道不支持 `/v1/models` 自动发现时，可手动绑定逻辑模型 ID。
              </DialogDescription>
            </DialogHeader>

            <div className="grid grid-cols-2 gap-2.5">
              <label className="space-y-1 text-xs">
                <span className="text-muted-foreground">模型 ID</span>
                <Input
                  value={routeId}
                  onChange={(e) => setRouteId(e.target.value)}
                  placeholder="例如 claude-sonnet-4-5"
                  className="h-8 font-mono text-xs"
                  required
                />
              </label>
              <label className="space-y-1 text-xs">
                <span className="text-muted-foreground">所属渠道</span>
                <Select value={routeProviderId}
                onChange={(e) => {
                  const nextPid = e.target.value
                  setRouteProviderId(nextPid)
                  const picked = providers.find((p) => p.id === nextPid)
                  if (picked) setRouteProtocol(picked.defaultProtocol)
                }}
                className="h-8 w-full rounded-md border border-border-accent bg-background px-2 text-xs text-foreground"
                required>{providers.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.id}
                  </option>
                ))}</Select>
              </label>
            </div>

            <div className="grid grid-cols-2 gap-2.5">
              <label className="space-y-1 text-xs">
                <span className="text-muted-foreground">上游模型名 (留空同 ID)</span>
                <Input
                  value={routeUpstream}
                  onChange={(e) => setRouteUpstream(e.target.value)}
                  placeholder="ep-xxx 或模型名"
                  className="h-8 font-mono text-xs"
                />
              </label>
              <label className="space-y-1 text-xs">
                <span className="text-muted-foreground">上下文窗口 (tokens)</span>
                <Input
                  type="number"
                  min={4096}
                  step={1024}
                  value={routeContext}
                  onChange={(e) => setRouteContext(e.target.value)}
                  className="h-8 font-mono text-xs"
                />
              </label>
            </div>

            <div className="space-y-1 text-xs">
              <span className="block text-muted-foreground">请求协议</span>
              <ProtocolToggle value={routeProtocol} onChange={setRouteProtocol} />
            </div>

            <DialogFooter className="gap-2 pt-1">
              <button
                type="button"
                onClick={() => setModelDialogOpen(false)}
                className="inline-flex h-8 items-center rounded-lg border border-border-accent px-3 text-xs text-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="submit"
                disabled={saveModelMutation.isPending || !routeId.trim() || !routeProviderId.trim()}
                className="inline-flex h-8 items-center rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90 disabled:opacity-40"
              >
                {saveModelMutation.isPending ? '保存中…' : '保存模型'}
              </button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </section>
  )
}
