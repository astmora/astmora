import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  Activity,
  ArrowLeft,
  Check,
  Code2,
  Copy,
  Database,
  Eye,
  EyeOff,
  FileUp,
  Globe,
  History,
  KeyRound,
  Lock,
  Pencil,
  Play,
  Plus,
  Search,
  ShieldAlert,
  ShieldCheck,
  Terminal,
  Trash2,
  X,
} from 'lucide-react'
import { useMemo, useState } from 'react'

import {
  deleteCredential,
  listAgents,
  listCredentialAudit,
  listCredentials,
  revealCredential,
  testCredential,
  upsertCredential,
  type CredentialAuthPlacement,
  type CredentialKind,
  type CredentialTestResult,
  type CredentialView,
} from '@/api'
import { PaneHeader } from '@/components/pane-header'
import { PasswordCsvImportModal } from '@/components/password-csv-import-modal'
import { PhoneBar } from '@/components/phone-bar'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { SidebarTrigger } from '@/components/ui/sidebar'
import {
  backToCredentialVault,
  CREDENTIAL_TAB_OPTIONS,
  credentialTabClassName,
  openCredentialAudit,
  switchCredentialTab,
} from '@/lib/credential-tabs'

type KvRow = { id: string; key: string; value: string }

type PresetTemplate = {
  label: string
  id: string
  name: string
  kind: CredentialKind
  system: string
  baseUrl: string
  allowedHosts: string
  description: string
  secretKeys: string[]
  publicKeys: string[]
  envMapping: Array<[string, string]>
  authPlacement?: CredentialAuthPlacement
  headerName?: string
  headerPrefix?: string
}

const PRESETS: PresetTemplate[] = [
  {
    label: 'GitHub PAT',
    id: 'github-main',
    name: 'GitHub Personal Access Token',
    kind: 'bearer_token',
    system: 'github',
    baseUrl: 'https://api.github.com',
    allowedHosts: 'api.github.com, uploads.github.com',
    description: '用于操作 GitHub 仓库、Issue 与 Pull Request',
    secretKeys: ['token'],
    publicKeys: ['org'],
    envMapping: [['token', 'GITHUB_TOKEN']],
    authPlacement: 'header',
    headerName: 'Authorization',
    headerPrefix: 'Bearer ',
  },
  {
    label: 'OAuth2 / 开放平台应用',
    id: 'oauth-app',
    name: '开放平台 OAuth2 应用',
    kind: 'oauth2',
    system: 'oauth2',
    baseUrl: 'https://api.example.com',
    allowedHosts: 'api.example.com',
    description: '用于调用第三方开放平台 OAuth2 API（发送通知、读写文档等）',
    secretKeys: ['app_secret', 'access_token'],
    publicKeys: ['app_id'],
    envMapping: [
      ['app_id', 'APP_CLIENT_ID'],
      ['app_secret', 'APP_CLIENT_SECRET'],
    ],
  },
  {
    label: '数据库 (PG/MySQL/Redis)',
    id: 'prod-db',
    name: '业务数据库',
    kind: 'database',
    system: 'postgres',
    baseUrl: '',
    allowedHosts: '',
    description: '供 Agent 在 bash/pty 中注入 DATABASE_URL 执行只读或运维查询',
    secretKeys: ['dsn', 'password'],
    publicKeys: ['host', 'port', 'database', 'username'],
    envMapping: [['dsn', 'DATABASE_URL']],
  },
  {
    label: 'SSH 服务器',
    id: 'prod-ssh',
    name: '远程 Linux 服务器',
    kind: 'ssh_key',
    system: 'linux-ssh',
    baseUrl: '',
    allowedHosts: '',
    description: '执行 bash 时自动生成 0600 临时私钥文件 ($SSH_KEY_FILE) 并在结束后销毁',
    secretKeys: ['private_key', 'passphrase'],
    publicKeys: ['host', 'port', 'username'],
    envMapping: [
      ['host', 'SSH_HOST'],
      ['username', 'SSH_USER'],
    ],
  },
  {
    label: 'Web 后台账号',
    id: 'admin-portal',
    name: '外部系统 Web 登录账号',
    kind: 'basic_auth',
    system: 'web-portal',
    baseUrl: 'https://example.com/login',
    allowedHosts: 'example.com',
    description: '支持内置浏览器 browser_control(fill_credential) 无泄漏自动填充登录',
    secretKeys: ['password'],
    publicKeys: ['username'],
    envMapping: [],
  },
  {
    label: '网页账号密码 (含 2FA)',
    id: 'site-login-2fa',
    name: '网站登录账号 (含动态验证码)',
    kind: 'basic_auth',
    system: 'example.com',
    baseUrl: 'https://example.com',
    allowedHosts: 'example.com',
    description: '支持内置浏览器一键填充账号、密码及 RFC 6238 TOTP 动态验证码',
    secretKeys: ['password', 'totp_secret'],
    publicKeys: ['username'],
    envMapping: [],
  },
  {
    label: '通用 API Key',
    id: 'service-api',
    name: '第三方 REST API',
    kind: 'api_key',
    system: 'custom-api',
    baseUrl: 'https://api.example.com',
    allowedHosts: 'api.example.com',
    description: '通过 X-API-Key 或自定义请求头调用外部 API',
    secretKeys: ['api_key'],
    publicKeys: [],
    envMapping: [['api_key', 'SERVICE_API_KEY']],
    authPlacement: 'header',
    headerName: 'X-API-Key',
    headerPrefix: '',
  },
  {
    label: 'Cookie / 会话',
    id: 'web-cookie',
    name: '外部站点会话 Cookie',
    kind: 'cookie',
    system: 'web-session',
    baseUrl: 'https://example.com',
    allowedHosts: 'example.com',
    description: '携带 Cookie 请求受登录态保护的外部接口',
    secretKeys: ['cookie'],
    publicKeys: [],
    envMapping: [],
  },
]

const KIND_LABELS: Record<CredentialKind, string> = {
  bearer_token: 'Bearer / PAT',
  api_key: 'API Key',
  basic_auth: '账号密码',
  oauth2: 'OAuth2',
  database: '数据库',
  ssh_key: 'SSH 私钥',
  cookie: 'Cookie',
  custom: '自定义',
}

const ACTION_LABELS: Record<string, string> = {
  save: '保存凭证',
  update: '更新凭证',
  delete: '删除凭证',
  reveal: '人工查看明文',
  test: '连通性测试',
  http_request: 'HTTP 请求',
  bash_inject: 'Bash 注入',
  pty_inject: 'PTY 注入',
  browser_fill: '浏览器填充',
}

let rowSeq = 1
function nextRow(key = '', value = ''): KvRow {
  rowSeq += 1
  return { id: `r-${rowSeq}`, key, value }
}

function formatRelativeTime(iso: string): string {
  if (!iso) return '—'
  const dt = new Date(iso)
  if (Number.isNaN(dt.getTime())) return iso
  const diffSec = Math.floor((Date.now() - dt.getTime()) / 1000)
  if (diffSec < 60) return '刚刚'
  if (diffSec < 3600) return `${Math.floor(diffSec / 60)} 分钟前`
  if (diffSec < 86400) return `${Math.floor(diffSec / 3600)} 小时前`
  return dt.toLocaleString('zh-CN', {
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  })
}

function isMultilineSecretKey(key: string): boolean {
  const k = key.toLowerCase()
  return (
    k.includes('private_key') ||
    k.includes('pem') ||
    k.includes('cert') ||
    k.includes('cookie') ||
    k.includes('json')
  )
}

export function Credentials() {
  const queryClient = useQueryClient()
  const [tab, setTab] = useState<'vault' | 'audit'>('vault')
  const [kindFilter, setKindFilter] = useState<string>('all')
  const [search, setSearch] = useState('')
  const [auditFilterId, setAuditFilterId] = useState<string>('')
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')

  // Revealed secrets state per credential ID
  const [revealedMap, setRevealedMap] = useState<Record<string, Record<string, string>>>({})
  const [copiedKey, setCopiedKey] = useState('')

  // Live connectivity test results per credential ID
  const [testResults, setTestResults] = useState<Record<string, CredentialTestResult>>({})
  const [testingId, setTestingId] = useState('')

  // Usage snippet modal
  const [usageCred, setUsageCred] = useState<CredentialView | null>(null)

  // Create / Edit modal state
  const [editOpen, setEditOpen] = useState(false)
  const [csvImportOpen, setCsvImportOpen] = useState(false)
  const [editingId, setEditingId] = useState<string | null>(null)
  const [formId, setFormId] = useState('')
  const [formName, setFormName] = useState('')
  const [formKind, setFormKind] = useState<CredentialKind>('bearer_token')
  const [formSystem, setFormSystem] = useState('')
  const [formBaseUrl, setFormBaseUrl] = useState('')
  const [formAllowedHosts, setFormAllowedHosts] = useState('')
  const [formTags, setFormTags] = useState('')
  const [formDescription, setFormDescription] = useState('')
  const [formScope, setFormScope] = useState('global')
  const [formRequireApproval, setFormRequireApproval] = useState(false)
  const [formEnabled, setFormEnabled] = useState(true)
  const [formExpiresAt, setFormExpiresAt] = useState('')
  const [formPlacement, setFormPlacement] = useState<CredentialAuthPlacement>('auto')
  const [formHeaderName, setFormHeaderName] = useState('')
  const [formHeaderPrefix, setFormHeaderPrefix] = useState('')
  const [formQueryParam, setFormQueryParam] = useState('')
  const [secretRows, setSecretRows] = useState<KvRow[]>([nextRow('token', '')])
  const [existingSecretKeys, setExistingSecretKeys] = useState<string[]>([])
  const [removedSecretKeys, setRemovedSecretKeys] = useState<string[]>([])
  const [publicRows, setPublicRows] = useState<KvRow[]>([])
  const [envRows, setEnvRows] = useState<KvRow[]>([])

  // Confirm delete state
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null)

  // Single source of truth for 凭证库 ⇄ 审计日志 switching (desktop header + mobile strip).
  const tabState = { tab, auditFilterId }
  const openVault = () => {
    const next = backToCredentialVault(tabState)
    setAuditFilterId(next.auditFilterId)
    setTab(next.tab)
  }
  const openAuditAll = () => {
    const next = switchCredentialTab(tabState, 'audit')
    setAuditFilterId(next.auditFilterId)
    setTab(next.tab)
  }
  const openAuditFor = (credentialId: string) => {
    const next = openCredentialAudit(tabState, credentialId)
    setAuditFilterId(next.auditFilterId)
    setTab(next.tab)
  }

  const credQuery = useQuery({
    queryKey: ['credentials'],
    queryFn: () => listCredentials({ includeDisabled: true }),
    staleTime: 10_000,
  })
  const agentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    staleTime: 30_000,
  })
  const auditQuery = useQuery({
    queryKey: ['credential-audit', auditFilterId],
    queryFn: () => listCredentialAudit(auditFilterId || undefined, 100),
    enabled: tab === 'audit',
    staleTime: 5_000,
  })

  const invalidate = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ['credentials'] }),
      queryClient.invalidateQueries({ queryKey: ['credential-audit'] }),
    ])
  }

  const saveMutation = useMutation({
    mutationFn: ({
      payload,
      targetId,
    }: {
      payload: Parameters<typeof upsertCredential>[0]
      targetId?: string
    }) => upsertCredential(payload, targetId),
    onSuccess: async (saved) => {
      setError('')
      setEditOpen(false)
      setRevealedMap((prev) => {
        const next = { ...prev }
        delete next[saved.id]
        return next
      })
      setNotice(`凭证「${saved.name}」(${saved.id}) 已加密保存，Agent 可按权限直接调用外部系统`)
      await invalidate()
    },
    onError: (err: Error) => setError(err.message),
  })

  const toggleMutation = useMutation({
    mutationFn: ({ id, enabled }: { id: string; enabled: boolean }) =>
      upsertCredential({ id, enabled, merge_secrets: true }, id),
    onSuccess: async (saved) => {
      setError('')
      setNotice(`已${saved.enabled ? '启用' : '停用'}凭证 ${saved.id}`)
      await invalidate()
    },
    onError: (err: Error) => setError(err.message),
  })

  const deleteMutation = useMutation({
    mutationFn: deleteCredential,
    onSuccess: async (_, id) => {
      setConfirmDeleteId(null)
      setError('')
      setNotice(`已永久删除凭证 ${id}`)
      setRevealedMap((prev) => {
        const next = { ...prev }
        delete next[id]
        return next
      })
      await invalidate()
    },
    onError: (err: Error) => setError(err.message),
  })

  function applyPreset(preset: PresetTemplate) {
    setFormId(preset.id)
    setFormName(preset.name)
    setFormKind(preset.kind)
    setFormSystem(preset.system)
    setFormBaseUrl(preset.baseUrl)
    setFormAllowedHosts(preset.allowedHosts)
    setFormDescription(preset.description)
    setSecretRows(preset.secretKeys.map((k) => nextRow(k, '')))
    setPublicRows(preset.publicKeys.map((k) => nextRow(k, '')))
    setEnvRows(preset.envMapping.map(([k, v]) => nextRow(k, v)))
    setFormPlacement(preset.authPlacement ?? 'auto')
    setFormHeaderName(preset.headerName ?? '')
    setFormHeaderPrefix(preset.headerPrefix ?? '')
    setFormQueryParam('')
  }

  function openCreateDialog() {
    setEditingId(null)
    setFormId('')
    setFormName('')
    setFormKind('bearer_token')
    setFormSystem('')
    setFormBaseUrl('')
    setFormAllowedHosts('')
    setFormTags('')
    setFormDescription('')
    setFormScope('global')
    setFormRequireApproval(false)
    setFormEnabled(true)
    setFormExpiresAt('')
    setFormPlacement('auto')
    setFormHeaderName('')
    setFormHeaderPrefix('')
    setFormQueryParam('')
    setSecretRows([nextRow('token', '')])
    setExistingSecretKeys([])
    setRemovedSecretKeys([])
    setPublicRows([])
    setEnvRows([])
    setError('')
    setEditOpen(true)
  }

  function openEditDialog(cred: CredentialView) {
    setEditingId(cred.id)
    setFormId(cred.id)
    setFormName(cred.name)
    setFormKind(cred.kind)
    setFormSystem(cred.system)
    setFormBaseUrl(cred.baseUrl)
    setFormAllowedHosts(cred.allowedHosts.join(', '))
    setFormTags(cred.tags.join(', '))
    setFormDescription(cred.description)
    setFormScope(cred.scope || 'global')
    setFormRequireApproval(cred.requireApproval)
    setFormEnabled(cred.enabled)
    setFormExpiresAt(cred.expiresAt ? cred.expiresAt.slice(0, 16) : '')
    setFormPlacement(cred.authSpec.placement ?? 'auto')
    setFormHeaderName(cred.authSpec.header_name ?? '')
    setFormHeaderPrefix(cred.authSpec.header_prefix ?? '')
    setFormQueryParam(cred.authSpec.query_param ?? '')
    setExistingSecretKeys(cred.fieldKeys)
    setRemovedSecretKeys([])
    setSecretRows(
      cred.fieldKeys.length > 0
        ? cred.fieldKeys.map((k) => nextRow(k, ''))
        : [nextRow('token', '')],
    )
    setPublicRows(Object.entries(cred.publicFields).map(([k, v]) => nextRow(k, v)))
    setEnvRows(Object.entries(cred.envMapping).map(([k, v]) => nextRow(k, v)))
    setError('')
    setEditOpen(true)
  }

  async function handleRevealToggle(id: string) {
    if (revealedMap[id]) {
      setRevealedMap((prev) => {
        const next = { ...prev }
        delete next[id]
        return next
      })
      return
    }
    try {
      setError('')
      const secrets = await revealCredential(id)
      setRevealedMap((prev) => ({ ...prev, [id]: secrets }))
      void queryClient.invalidateQueries({ queryKey: ['credential-audit'] })
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '读取明文失败')
    }
  }

  async function handleTest(cred: CredentialView) {
    setTestingId(cred.id)
    setError('')
    try {
      const result = await testCredential(cred.id)
      setTestResults((prev) => ({ ...prev, [cred.id]: result }))
      await invalidate()
    } catch (caught) {
      setTestResults((prev) => ({
        ...prev,
        [cred.id]: {
          ok: false,
          latencyMs: 0,
          error: caught instanceof Error ? caught.message : '测试失败',
        },
      }))
    } finally {
      setTestingId('')
    }
  }

  async function copyText(tag: string, text: string) {
    try {
      await navigator.clipboard.writeText(text)
      setCopiedKey(tag)
      window.setTimeout(() => setCopiedKey((cur) => (cur === tag ? '' : cur)), 1500)
    } catch {
      // ignore clipboard errors
    }
  }

  const data = credQuery.data
  const items = data?.items ?? []
  const summary = data?.summary

  const filteredItems = useMemo(() => {
    const q = search.trim().toLowerCase()
    return items.filter((item) => {
      if (kindFilter !== 'all' && item.kind !== kindFilter) return false
      if (!q) return true
      return (
        item.id.toLowerCase().includes(q) ||
        item.name.toLowerCase().includes(q) ||
        item.system.toLowerCase().includes(q) ||
        item.baseUrl.toLowerCase().includes(q) ||
        item.description.toLowerCase().includes(q) ||
        item.tags.some((t) => t.toLowerCase().includes(q)) ||
        Object.values(item.envMapping).some((ev) => ev.toLowerCase().includes(q))
      )
    })
  }, [items, kindFilter, search])

  const scopeOptions = useMemo(() => {
    const opts: Array<{ value: string; label: string }> = [
      { value: 'global', label: '全局共享 (global)' },
    ]
    const seenDomains = new Set<string>()
    for (const agent of agentsQuery.data ?? []) {
      const label = agent.nickname?.trim() || agent.name || agent.id
      opts.push({ value: `agent:${agent.id}`, label: `仅智能体：${label} (agent:${agent.id})` })
      for (const proj of agent.ownedProjects) {
        const clean = proj.trim().replace(/^\/+|\/+$/g, '')
        if (clean && !seenDomains.has(clean)) {
          seenDomains.add(clean)
          opts.push({ value: `domain:${clean}`, label: `仅项目域：${clean} (domain:${clean})` })
        }
      }
    }
    return opts
  }, [agentsQuery.data])

  function handleSubmitForm(e: React.FormEvent) {
    e.preventDefault()
    const cleanId = formId.trim()
    if (!cleanId) return

    const secrets: Record<string, string> = {}
    for (const row of secretRows) {
      const k = row.key.trim()
      if (!k) continue
      if (row.value !== '' || !editingId) {
        secrets[k] = row.value
      }
    }
    const publicFields: Record<string, string> = {}
    for (const row of publicRows) {
      const k = row.key.trim()
      const v = row.value.trim()
      if (k && v) publicFields[k] = v
    }
    const envMapping: Record<string, string> = {}
    for (const row of envRows) {
      const k = row.key.trim()
      const v = row.value.trim()
      if (k && v) envMapping[k] = v
    }
    const allowedHosts = formAllowedHosts
      .split(/[,\n]+/)
      .map((s) => s.trim())
      .filter(Boolean)
    const tags = formTags
      .split(/[,\s]+/)
      .map((s) => s.trim())
      .filter(Boolean)

    let expiresAt: string | null = null
    if (formExpiresAt.trim()) {
      const dt = new Date(formExpiresAt)
      if (!Number.isNaN(dt.getTime())) {
        expiresAt = dt.toISOString()
      }
    }

    saveMutation.mutate({
      targetId: editingId ?? undefined,
      payload: {
        id: cleanId,
        name: formName.trim() || cleanId,
        kind: formKind,
        system: formSystem.trim(),
        base_url: formBaseUrl.trim(),
        allowed_hosts: allowedHosts,
        tags,
        description: formDescription.trim(),
        scope: formScope.trim() || 'global',
        public_fields: publicFields,
        secrets,
        merge_secrets: true,
        remove_secret_fields: removedSecretKeys,
        env_mapping: envMapping,
        auth_spec: {
          placement: formPlacement,
          ...(formHeaderName.trim() ? { header_name: formHeaderName.trim() } : {}),
          ...(formHeaderPrefix ? { header_prefix: formHeaderPrefix } : {}),
          ...(formQueryParam.trim() ? { query_param: formQueryParam.trim() } : {}),
        },
        require_approval: formRequireApproval,
        enabled: formEnabled,
        expires_at: expiresAt,
      },
    })
  }

  return (
    <main className="flex h-full min-h-0 flex-col overflow-hidden bg-background">
      <PaneHeader
        title="凭证管理"
        actions={
          <div className="flex items-center gap-1.5">
            <div className="inline-flex rounded-md border border-border bg-card p-0.5 text-xs">
              {CREDENTIAL_TAB_OPTIONS.map((option) => (
                <button
                  key={option.id}
                  type="button"
                  data-testid={`credentials-tab-${option.id}`}
                  aria-pressed={tab === option.id}
                  onClick={() => (option.id === 'vault' ? openVault() : openAuditAll())}
                  className={credentialTabClassName(tab === option.id)}
                >
                  {option.id === 'vault' ? <KeyRound size={12} /> : <History size={12} />}
                  <span>{option.label}</span>
                </button>
              ))}
            </div>
            <button
              type="button"
              onClick={() => setCsvImportOpen(true)}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-card px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              <FileUp size={13} strokeWidth={1.7} />
              <span>导入密码 CSV</span>
            </button>
            <button
              type="button"
              onClick={openCreateDialog}
              className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-2.5 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90"
            >
              <Plus size={13} strokeWidth={1.8} />
              <span>新增凭证</span>
            </button>
          </div>
        }
      />
      <PhoneBar
        navigation={<SidebarTrigger />}
        title="凭证管理"
        subtitle="外部系统加密凭证库"
        actions={
          <button
            type="button"
            onClick={openCreateDialog}
            className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-2.5 text-xs font-medium text-on-brand shadow-xs"
          >
            <Plus size={12.5} />
            <span>新增</span>
          </button>
        }
      />

      {/* Mobile-only 凭证库 ⇄ 审计日志 switch (PaneHeader is hidden below md). */}
      <div
        className="shrink-0 px-3 pb-2 md:hidden"
        data-testid="credentials-mobile-tabs"
        role="tablist"
        aria-label="凭证管理视图切换"
      >
        <div className="grid grid-cols-2 gap-1 rounded-md border border-border bg-card p-0.5 text-xs">
          {CREDENTIAL_TAB_OPTIONS.map((option) => (
            <button
              key={option.id}
              type="button"
              role="tab"
              data-testid={`credentials-mobile-tab-${option.id}`}
              aria-selected={tab === option.id}
              onClick={() => (option.id === 'vault' ? openVault() : openAuditAll())}
              className={credentialTabClassName(tab === option.id, 'touch')}
            >
              {option.id === 'vault' ? <KeyRound size={13} /> : <History size={13} />}
              <span>{option.label}</span>
            </button>
          ))}
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto px-3 py-4 pb-[calc(env(safe-area-inset-bottom)+5rem)] md:px-6 md:py-5 md:pb-6">
        <div className="mx-auto max-w-7xl space-y-4">
          {/* Vault architecture banner + summary stats */}
          <div className="grid gap-3 md:grid-cols-4">
            <div className="rounded-lg border border-border bg-card p-3.5 md:col-span-2">
              <div className="flex items-center gap-2 text-xs font-medium text-foreground">
                <ShieldCheck size={14} className="text-status-online" />
                <span>AES-256-GCM 静态加密 · Agent 零明文调用外部系统</span>
              </div>
              <p className="mt-1.5 text-[11.5px] leading-relaxed text-muted-foreground">
                统一托管外部系统 API Token、OAuth2、数据库 DSN、SSH 私钥与 Web 登录凭据。Agent 通过{' '}
                <code className="rounded bg-muted px-1 py-0.5 font-mono text-[10.5px] text-foreground">
                  credential
                </code>{' '}
                发起鉴权 HTTP 请求、通过{' '}
                <code className="rounded bg-muted px-1 py-0.5 font-mono text-[10.5px] text-foreground">
                  bash/pty(credentials=[...])
                </code>{' '}
                注入子进程环境（自动输出脱敏与临时私钥销毁），或通过内置浏览器安全自动填表。
              </p>
            </div>
            <div className="grid grid-cols-2 gap-2.5 md:col-span-2">
              <StatCard
                label="已托管凭证"
                value={summary ? `${summary.enabled} / ${summary.total}` : '—'}
                hint={summary && summary.expired > 0 ? `${summary.expired} 项已过期` : '启用 / 总数'}
              />
              <StatCard
                label="Agent 调用 / 审批保护"
                value={summary ? `${summary.totalUses}` : '—'}
                hint={summary ? `${summary.requireApproval} 项开启人工审批` : '累计调用次数'}
              />
            </div>
          </div>

          {notice && (
            <div className="flex items-center justify-between gap-2 rounded-lg border border-border bg-card px-3 py-2 text-xs text-foreground">
              <span className="inline-flex items-center gap-2">
                <Check size={13} className="shrink-0 text-status-online" />
                {notice}
              </span>
              <button
                type="button"
                onClick={() => setNotice('')}
                className="text-muted-foreground hover:text-foreground"
              >
                <X size={13} />
              </button>
            </div>
          )}
          {error && (
            <div className="flex items-center justify-between gap-2 rounded-lg border border-destructive/35 bg-destructive/10 px-3 py-2 text-xs text-destructive">
              <span>{error}</span>
              <button type="button" onClick={() => setError('')}>
                <X size={13} />
              </button>
            </div>
          )}

          {tab === 'vault' ? (
            <>
              {/* Filter bar */}
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-1">
                  <button
                    type="button"
                    onClick={() => setKindFilter('all')}
                    className={`h-7 rounded-md px-2.5 text-xs transition-colors ${
                      kindFilter === 'all'
                        ? 'bg-muted font-medium text-foreground'
                        : 'text-muted-foreground hover:bg-muted/50 hover:text-foreground'
                    }`}
                  >
                    全部 ({items.length})
                  </button>
                  {(Object.keys(KIND_LABELS) as CredentialKind[]).map((kind) => {
                    const count = items.filter((item) => item.kind === kind).length
                    if (count === 0 && kindFilter !== kind) return null
                    return (
                      <button
                        key={kind}
                        type="button"
                        onClick={() => setKindFilter(kind)}
                        className={`h-7 rounded-md px-2.5 text-xs transition-colors ${
                          kindFilter === kind
                            ? 'bg-muted font-medium text-foreground'
                            : 'text-muted-foreground hover:bg-muted/50 hover:text-foreground'
                        }`}
                      >
                        {KIND_LABELS[kind]} ({count})
                      </button>
                    )
                  })}
                </div>
                <div className="relative w-full sm:w-64">
                  <Search
                    size={12.5}
                    className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground"
                  />
                  <Input
                    value={search}
                    onChange={(e) => setSearch(e.target.value)}
                    placeholder="搜索 ID、系统、域名、环境变量…"
                    className="h-7 pl-7 text-xs"
                  />
                </div>
              </div>

              {/* Credential list */}
              {credQuery.isLoading ? (
                <div className="rounded-lg border border-border bg-card p-6 text-xs text-muted-foreground">
                  正在读取加密凭证库…
                </div>
              ) : filteredItems.length === 0 ? (
                <div className="rounded-lg border border-dashed border-border bg-card/50 p-8 text-center">
                  <KeyRound size={24} className="mx-auto text-muted-foreground/60" />
                  <p className="mt-2 text-sm font-medium text-foreground">
                    {items.length === 0 ? '还没有保存任何外部系统凭证' : '没有匹配的凭证'}
                  </p>
                  <p className="mt-1 text-xs text-muted-foreground">
                    点击右上角「新增凭证」选择模板快速配置，或在对话中直接让 Agent 调用{' '}
                    <code className="font-mono">credential(action=&quot;save&quot;)</code> 保存。
                  </p>
                  {items.length === 0 && (
                    <div className="mt-4 flex flex-wrap justify-center gap-1.5">
                      {PRESETS.slice(0, 5).map((preset) => (
                        <button
                          key={preset.id}
                          type="button"
                          onClick={() => {
                            openCreateDialog()
                            applyPreset(preset)
                          }}
                          className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-xs text-foreground transition-colors hover:bg-muted"
                        >
                          <Plus size={11.5} />
                          <span>{preset.label}</span>
                        </button>
                      ))}
                      <button
                        type="button"
                        data-testid="credentials-empty-audit"
                        onClick={openAuditAll}
                        className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-xs text-foreground transition-colors hover:bg-muted"
                      >
                        <History size={11.5} />
                        <span>查看审计日志</span>
                      </button>
                    </div>
                  )}
                </div>
              ) : (
                <div className="grid gap-3 lg:grid-cols-2">
                  {filteredItems.map((cred) => {
                    const revealed = revealedMap[cred.id]
                    const testRes = testResults[cred.id]
                    const isConfirmingDel = confirmDeleteId === cred.id
                    return (
                      <article
                        key={cred.id}
                        className={`flex flex-col justify-between gap-3 rounded-lg border bg-card p-3.5 transition-colors ${
                          cred.enabled ? 'border-border' : 'border-border/60 opacity-75'
                        }`}
                      >
                        <div className="space-y-2.5">
                          {/* Top row: name + badges */}
                          <div className="flex items-start justify-between gap-2">
                            <div className="min-w-0 space-y-1">
                              <div className="flex flex-wrap items-center gap-1.5">
                                <KindIcon kind={cred.kind} />
                                <h3 className="truncate text-sm font-medium text-foreground">
                                  {cred.name}
                                </h3>
                                <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10.5px] text-foreground">
                                  {cred.id}
                                </code>
                              </div>
                              <div className="flex flex-wrap items-center gap-1 text-[10.5px]">
                                <span className="rounded bg-muted px-1.5 py-0.5 text-muted-foreground">
                                  {KIND_LABELS[cred.kind]}
                                </span>
                                {cred.system && (
                                  <span className="rounded bg-sky-500/12 px-1.5 py-0.5 text-sky-500">
                                    {cred.system}
                                  </span>
                                )}
                                <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-muted-foreground">
                                  {cred.scope}
                                </span>
                                {cred.requireApproval && (
                                  <span className="inline-flex items-center gap-0.5 rounded bg-amber-500/15 px-1.5 py-0.5 text-amber-500">
                                    <Lock size={9.5} />
                                    需审批
                                  </span>
                                )}
                                {!cred.enabled && (
                                  <span className="rounded bg-muted px-1.5 py-0.5 text-muted-foreground">
                                    已停用
                                  </span>
                                )}
                                {cred.isExpired && (
                                  <span className="inline-flex items-center gap-0.5 rounded bg-destructive/15 px-1.5 py-0.5 text-destructive">
                                    <ShieldAlert size={9.5} />
                                    已过期
                                  </span>
                                )}
                                {cred.tags.map((t) => (
                                  <span
                                    key={t}
                                    className="rounded border border-border px-1.5 py-0.5 text-muted-foreground"
                                  >
                                    #{t}
                                  </span>
                                ))}
                              </div>
                            </div>

                            <button
                              type="button"
                              title={cred.enabled ? '点击停用' : '点击启用'}
                              disabled={toggleMutation.isPending}
                              onClick={() =>
                                toggleMutation.mutate({ id: cred.id, enabled: !cred.enabled })
                              }
                              className={`shrink-0 rounded-full px-2 py-0.5 text-[10.5px] font-medium transition-colors ${
                                cred.enabled
                                  ? 'bg-status-online/15 text-status-online hover:bg-status-online/25'
                                  : 'bg-muted text-muted-foreground hover:text-foreground'
                              }`}
                            >
                              {cred.enabled ? '启用' : '停用'}
                            </button>
                          </div>

                          {cred.description && (
                            <p className="text-xs leading-relaxed text-muted-foreground">
                              {cred.description}
                            </p>
                          )}

                          {/* Endpoint & hosts */}
                          {(cred.baseUrl || cred.allowedHosts.length > 0) && (
                            <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-muted-foreground">
                              {cred.baseUrl && (
                                <span className="inline-flex min-w-0 items-center gap-1 font-mono">
                                  <Globe size={11} className="shrink-0" />
                                  <span className="truncate">{cred.baseUrl}</span>
                                </span>
                              )}
                              {cred.allowedHosts.length > 0 && (
                                <span className="font-mono text-[10.5px]">
                                  白名单: {cred.allowedHosts.join(', ')}
                                </span>
                              )}
                            </div>
                          )}

                          {/* Public fields */}
                          {Object.keys(cred.publicFields).length > 0 && (
                            <div className="flex flex-wrap gap-1.5">
                              {Object.entries(cred.publicFields).map(([k, v]) => (
                                <span
                                  key={k}
                                  className="inline-flex items-center gap-1 rounded border border-border/80 bg-background px-2 py-0.5 font-mono text-[11px] text-foreground"
                                >
                                  <span className="text-muted-foreground">{k}:</span>
                                  <span>{v}</span>
                                </span>
                              ))}
                            </div>
                          )}

                          {/* Encrypted secret fields */}
                          <div className="space-y-1.5 rounded-md border border-border/80 bg-background/70 p-2.5">
                            <div className="flex items-center justify-between text-[11px] text-muted-foreground">
                              <span className="inline-flex items-center gap-1 font-medium text-foreground/85">
                                <KeyRound size={11} />
                                加密密钥字段 ({cred.fieldKeys.length})
                              </span>
                              {cred.fieldKeys.length > 0 && (
                                <button
                                  type="button"
                                  onClick={() => void handleRevealToggle(cred.id)}
                                  className="inline-flex items-center gap-1 text-[11px] text-muted-foreground transition-colors hover:text-foreground"
                                >
                                  {revealed ? <EyeOff size={11.5} /> : <Eye size={11.5} />}
                                  <span>{revealed ? '隐藏明文' : '查看明文'}</span>
                                </button>
                              )}
                            </div>
                            {cred.fieldKeys.length === 0 ? (
                              <p className="text-[11px] text-muted-foreground/70">尚未设置密钥字段</p>
                            ) : (
                              <div className="space-y-1">
                                {cred.fieldKeys.map((field) => {
                                  const plain = revealed?.[field]
                                  const displayVal = plain ?? cred.secretPreviews[field] ?? '••••••'
                                  const envTarget = cred.envMapping[field]
                                  const copyTag = `${cred.id}:${field}`
                                  return (
                                    <div
                                      key={field}
                                      className="flex items-center justify-between gap-2 rounded bg-muted/40 px-2 py-1 font-mono text-[11px]"
                                    >
                                      <div className="flex min-w-0 flex-1 items-center gap-1.5">
                                        <span className="shrink-0 text-muted-foreground">{field}</span>
                                        {envTarget && (
                                          <span className="shrink-0 rounded bg-emerald-500/12 px-1 py-0.2 text-[10px] text-emerald-500">
                                            → {envTarget}
                                          </span>
                                        )}
                                        <span className="truncate text-foreground">{displayVal}</span>
                                      </div>
                                      {plain && (
                                        <button
                                          type="button"
                                          onClick={() => void copyText(copyTag, plain)}
                                          className="inline-flex shrink-0 items-center gap-0.5 text-[10.5px] text-muted-foreground hover:text-foreground"
                                        >
                                          {copiedKey === copyTag ? (
                                            <Check size={11} className="text-status-online" />
                                          ) : (
                                            <Copy size={11} />
                                          )}
                                        </button>
                                      )}
                                    </div>
                                  )
                                })}
                              </div>
                            )}
                          </div>

                          {/* Connectivity test banner */}
                          {testRes && (
                            <div
                              className={`flex items-center justify-between gap-2 rounded-md border px-2.5 py-1.5 text-[11px] ${
                                testRes.ok
                                  ? 'border-status-online/35 bg-status-online/10 text-foreground'
                                  : 'border-destructive/35 bg-destructive/10 text-destructive'
                              }`}
                            >
                              <span className="truncate">
                                {testRes.ok
                                  ? `连通成功 · HTTP ${testRes.status ?? 200} (${testRes.latencyMs}ms)`
                                  : `连通失败 · ${testRes.error ?? `HTTP ${testRes.status ?? 'ERR'}`} (${testRes.latencyMs}ms)`}
                              </span>
                              <button
                                type="button"
                                onClick={() =>
                                  setTestResults((prev) => {
                                    const next = { ...prev }
                                    delete next[cred.id]
                                    return next
                                  })
                                }
                              >
                                <X size={11.5} />
                              </button>
                            </div>
                          )}
                        </div>

                        {/* Footer: usage stats + action buttons */}
                        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border/70 pt-2.5">
                          <div className="flex items-center gap-2 text-[11px] text-muted-foreground tabular-nums">
                            <span className="inline-flex items-center gap-1">
                              <Activity size={11} />
                              调用 {cred.useCount} 次
                            </span>
                            <span>·</span>
                            <span>最近 {formatRelativeTime(cred.lastUsedAt)}</span>
                          </div>
                          <div className="flex flex-wrap items-center gap-1">
                            {cred.baseUrl && (
                              <button
                                type="button"
                                disabled={testingId === cred.id}
                                onClick={() => void handleTest(cred)}
                                className="inline-flex h-6.5 items-center gap-1 rounded border border-border px-2 text-[11px] text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                              >
                                <Play size={10.5} />
                                <span>{testingId === cred.id ? '测试中…' : '测试'}</span>
                              </button>
                            )}
                            <button
                              type="button"
                              onClick={() => setUsageCred(cred)}
                              className="inline-flex h-6.5 items-center gap-1 rounded border border-border px-2 text-[11px] text-foreground transition-colors hover:bg-muted"
                            >
                              <Code2 size={11} />
                              <span>用法</span>
                            </button>
                            <button
                              type="button"
                              onClick={() => openAuditFor(cred.id)}
                              className="inline-flex h-6.5 items-center gap-1 rounded border border-border px-2 text-[11px] text-foreground transition-colors hover:bg-muted"
                            >
                              <History size={11} />
                              <span>日志</span>
                            </button>
                            <button
                              type="button"
                              onClick={() => openEditDialog(cred)}
                              className="inline-flex h-6.5 items-center gap-1 rounded border border-border px-2 text-[11px] text-foreground transition-colors hover:bg-muted"
                            >
                              <Pencil size={10.5} />
                              <span>编辑</span>
                            </button>
                            {isConfirmingDel ? (
                              <div className="inline-flex items-center gap-1">
                                <button
                                  type="button"
                                  disabled={deleteMutation.isPending}
                                  onClick={() => deleteMutation.mutate(cred.id)}
                                  className="inline-flex h-6.5 items-center rounded bg-destructive px-2 text-[11px] font-medium text-white hover:opacity-90"
                                >
                                  确认删除
                                </button>
                                <button
                                  type="button"
                                  onClick={() => setConfirmDeleteId(null)}
                                  className="inline-flex h-6.5 items-center rounded border border-border px-1.5 text-[11px] text-muted-foreground hover:text-foreground"
                                >
                                  取消
                                </button>
                              </div>
                            ) : (
                              <button
                                type="button"
                                title="删除凭证"
                                onClick={() => setConfirmDeleteId(cred.id)}
                                className="inline-flex size-6.5 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-destructive/10 hover:text-destructive"
                              >
                                <Trash2 size={12} />
                              </button>
                            )}
                          </div>
                        </div>
                      </article>
                    )
                  })}
                </div>
              )}
            </>
          ) : (
            /* Audit logs tab */
            <div className="space-y-3">
              {/* Mobile-only back path: card 「日志」 used to be a one-way dead end. */}
              <div className="flex flex-wrap items-center gap-2 md:hidden">
                <button
                  type="button"
                  data-testid="credentials-audit-back"
                  onClick={openVault}
                  className="inline-flex h-8 items-center gap-1 rounded-md border border-border bg-card px-2.5 text-xs text-foreground transition-colors hover:bg-muted"
                >
                  <ArrowLeft size={13} />
                  <span>返回凭证库</span>
                </button>
                {auditFilterId && (
                  <span className="text-[11px] text-muted-foreground">
                    筛选「{auditFilterId}」已保留，返回后再次进入仍然生效
                  </span>
                )}
              </div>
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2 text-xs text-muted-foreground">
                  <span>凭证调用与操作审计日志（最近 100 条）</span>
                  {auditFilterId && (
                    <span className="inline-flex items-center gap-1 rounded bg-muted px-2 py-0.5 font-mono text-foreground">
                      {auditFilterId}
                      <button
                        type="button"
                        onClick={() => setAuditFilterId('')}
                        className="text-muted-foreground hover:text-foreground"
                      >
                        <X size={11} />
                      </button>
                    </span>
                  )}
                </div>
                <select
                  value={auditFilterId}
                  onChange={(e) => setAuditFilterId(e.target.value)}
                  className="h-7 rounded-md border border-border-accent/90 bg-card/85 px-2 text-xs text-foreground outline-none dark:bg-input/70"
                >
                  <option value="">全部凭证</option>
                  {items.map((c) => (
                    <option key={c.id} value={c.id}>
                      {c.name} ({c.id})
                    </option>
                  ))}
                </select>
              </div>
              <div className="overflow-hidden rounded-lg border border-border bg-card">
                {auditQuery.isLoading ? (
                  <p className="p-5 text-xs text-muted-foreground">正在读取审计日志…</p>
                ) : (auditQuery.data ?? []).length === 0 ? (
                  <p className="p-6 text-center text-xs text-muted-foreground">暂无审计记录</p>
                ) : (
                  <ul className="divide-y divide-border">
                    {(auditQuery.data ?? []).map((entry) => (
                      <li
                        key={entry.id}
                        className="flex flex-col gap-1 px-3.5 py-2.5 text-xs sm:flex-row sm:items-center sm:justify-between"
                      >
                        <div className="min-w-0 space-y-0.5">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span
                              className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                                entry.ok
                                  ? 'bg-status-online/15 text-status-online'
                                  : 'bg-destructive/15 text-destructive'
                              }`}
                            >
                              {entry.ok ? '成功' : '拦截/失败'}
                            </span>
                            <code className="font-mono font-medium text-foreground">
                              {entry.credentialId}
                            </code>
                            <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-foreground">
                              {ACTION_LABELS[entry.action] ?? entry.action}
                            </span>
                            <span className="font-mono text-[11px] text-muted-foreground">
                              {entry.actor}
                              {entry.sessionId ? ` / ${entry.sessionId}` : ''}
                            </span>
                          </div>
                          {(entry.target || entry.detail) && (
                            <p className="truncate font-mono text-[11px] text-muted-foreground">
                              {entry.target ? `${entry.target} · ` : ''}
                              {entry.detail}
                            </p>
                          )}
                        </div>
                        <span className="shrink-0 text-[11px] text-muted-foreground tabular-nums">
                          {formatRelativeTime(entry.createdAt)}
                        </span>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            </div>
          )}
        </div>
      </div>

      {/* Create / Edit Credential Dialog */}
      <Dialog open={editOpen} onOpenChange={setEditOpen}>
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>{editingId ? `编辑凭证：${editingId}` : '新增外部系统凭证'}</DialogTitle>
            <DialogDescription>
              所有密钥字段使用 AES-256-GCM 静态加密存储在本地 SQLite；Agent 调用时自动注入并对输出脱敏。
            </DialogDescription>
          </DialogHeader>

          {!editingId && (
            <div className="space-y-1.5">
              <p className="text-[11px] font-medium text-muted-foreground">常用外部系统模板（一键预填）</p>
              <div className="flex flex-wrap gap-1.5">
                {PRESETS.map((preset) => (
                  <button
                    key={preset.id}
                    type="button"
                    onClick={() => applyPreset(preset)}
                    className="rounded-md border border-border bg-muted/40 px-2 py-1 text-[11px] text-foreground transition-colors hover:bg-muted"
                  >
                    {preset.label}
                  </button>
                ))}
              </div>
            </div>
          )}

          <form className="space-y-3.5" onSubmit={handleSubmitForm}>
            <div className="grid gap-2.5 sm:grid-cols-2">
              <div className="space-y-1">
                <label className="text-xs font-medium text-foreground">凭证 ID (Slug)</label>
                <Input
                  required
                  disabled={Boolean(editingId)}
                  value={formId}
                  onChange={(e) => setFormId(e.target.value)}
                  placeholder="例如 github-main、oauth-app、prod-db"
                  className="font-mono text-xs"
                />
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium text-foreground">显示名称</label>
                <Input
                  value={formName}
                  onChange={(e) => setFormName(e.target.value)}
                  placeholder="例如 GitHub 主仓库 PAT"
                  className="text-xs"
                />
              </div>
            </div>

            <div className="grid gap-2.5 sm:grid-cols-3">
              <div className="space-y-1">
                <label className="text-xs font-medium text-foreground">凭证类型</label>
                <select
                  value={formKind}
                  onChange={(e) => setFormKind(e.target.value as CredentialKind)}
                  className="block h-9 w-full rounded-lg border border-border-accent/90 bg-card/85 px-2.5 text-xs text-foreground outline-none dark:bg-input/70"
                >
                  {(Object.keys(KIND_LABELS) as CredentialKind[]).map((k) => (
                    <option key={k} value={k}>
                      {KIND_LABELS[k]}
                    </option>
                  ))}
                </select>
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium text-foreground">外部系统标识</label>
                <Input
                  value={formSystem}
                  onChange={(e) => setFormSystem(e.target.value)}
                  placeholder="github / oauth2 / postgres / jira"
                  className="font-mono text-xs"
                />
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium text-foreground">可见范围 (Scope)</label>
                <select
                  value={formScope}
                  onChange={(e) => setFormScope(e.target.value)}
                  className="block h-9 w-full rounded-lg border border-border-accent/90 bg-card/85 px-2.5 text-xs text-foreground outline-none dark:bg-input/70"
                >
                  {scopeOptions.map((opt) => (
                    <option key={opt.value} value={opt.value}>
                      {opt.label}
                    </option>
                  ))}
                  {!scopeOptions.some((o) => o.value === formScope) && formScope && (
                    <option value={formScope}>{formScope}</option>
                  )}
                </select>
              </div>
            </div>

            <div className="grid gap-2.5 sm:grid-cols-2">
              <div className="space-y-1">
                <label className="text-xs font-medium text-foreground">Base URL / 登录入口（可选）</label>
                <Input
                  value={formBaseUrl}
                  onChange={(e) => setFormBaseUrl(e.target.value)}
                  placeholder="https://api.github.com"
                  className="font-mono text-xs"
                />
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium text-foreground">允许访问域名白名单（防泄露）</label>
                <Input
                  value={formAllowedHosts}
                  onChange={(e) => setFormAllowedHosts(e.target.value)}
                  placeholder="留空自动锁定 Base URL 域名；支持 *.example.com"
                  className="font-mono text-xs"
                />
              </div>
            </div>

            <div className="grid gap-2.5 sm:grid-cols-2">
              <div className="space-y-1">
                <label className="text-xs font-medium text-foreground">用途说明（Agent 可见）</label>
                <Input
                  value={formDescription}
                  onChange={(e) => setFormDescription(e.target.value)}
                  placeholder="说明适用仓库、权限范围或操作注意事项"
                  className="text-xs"
                />
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium text-foreground">标签（逗号分隔）</label>
                <Input
                  value={formTags}
                  onChange={(e) => setFormTags(e.target.value)}
                  placeholder="prod, ci, readonly"
                  className="text-xs"
                />
              </div>
            </div>

            {/* Secret Fields */}
            <div className="space-y-2 rounded-lg border border-border bg-muted/20 p-3">
              <div className="flex items-center justify-between">
                <div>
                  <p className="text-xs font-medium text-foreground">加密密钥字段 (Secrets)</p>
                  <p className="text-[11px] text-muted-foreground">
                    {editingId
                      ? '编辑时留空将保留原加密值不变；填写新值将安全轮换覆盖。'
                      : '例如 token、api_key、password、private_key、dsn、cookie。'}
                  </p>
                </div>
                <button
                  type="button"
                  onClick={() => setSecretRows((prev) => [...prev, nextRow('', '')])}
                  className="inline-flex h-6.5 items-center gap-1 rounded border border-border bg-background px-2 text-[11px] text-foreground hover:bg-muted"
                >
                  <Plus size={11} />
                  <span>添加字段</span>
                </button>
              </div>
              <div className="space-y-2">
                {secretRows.map((row) => {
                  const isExisting = existingSecretKeys.includes(row.key)
                  const multiline = isMultilineSecretKey(row.key)
                  return (
                    <div key={row.id} className="flex items-start gap-2">
                      <Input
                        value={row.key}
                        onChange={(e) =>
                          setSecretRows((prev) =>
                            prev.map((r) => (r.id === row.id ? { ...r, key: e.target.value } : r)),
                          )
                        }
                        placeholder="字段名 (如 token)"
                        className="w-36 shrink-0 font-mono text-xs"
                      />
                      {multiline ? (
                        <textarea
                          rows={3}
                          value={row.value}
                          onChange={(e) =>
                            setSecretRows((prev) =>
                              prev.map((r) =>
                                r.id === row.id ? { ...r, value: e.target.value } : r,
                              ),
                            )
                          }
                          placeholder={
                            isExisting ? '已加密保存，留空则保持不变' : '粘贴私钥 PEM 或 Cookie 内容'
                          }
                          className="min-w-0 flex-1 rounded-md border border-input bg-background p-2 font-mono text-xs text-foreground outline-none focus:border-foreground"
                        />
                      ) : (
                        <Input
                          type="password"
                          value={row.value}
                          onChange={(e) =>
                            setSecretRows((prev) =>
                              prev.map((r) =>
                                r.id === row.id ? { ...r, value: e.target.value } : r,
                              ),
                            )
                          }
                          placeholder={isExisting ? '已加密保存，留空保持不变' : '输入密钥明文'}
                          className="min-w-0 flex-1 font-mono text-xs"
                        />
                      )}
                      <button
                        type="button"
                        onClick={() => {
                          if (isExisting) {
                            setRemovedSecretKeys((prev) =>
                              prev.includes(row.key) ? prev : [...prev, row.key],
                            )
                          }
                          setSecretRows((prev) => prev.filter((r) => r.id !== row.id))
                        }}
                        className="inline-flex size-9 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                      >
                        <X size={13} />
                      </button>
                    </div>
                  )
                })}
              </div>
            </div>

            {/* Public metadata + Env mapping */}
            <div className="grid gap-3 sm:grid-cols-2">
              <div className="space-y-2 rounded-lg border border-border p-2.5">
                <div className="flex items-center justify-between">
                  <p className="text-xs font-medium text-foreground">公开元字段（非敏感）</p>
                  <button
                    type="button"
                    onClick={() => setPublicRows((prev) => [...prev, nextRow('', '')])}
                    className="inline-flex h-6 items-center gap-0.5 rounded border border-border px-1.5 text-[10.5px] hover:bg-muted"
                  >
                    <Plus size={10} />
                    添加
                  </button>
                </div>
                {publicRows.length === 0 ? (
                  <p className="text-[11px] text-muted-foreground">
                    如 username、host、port、region、org
                  </p>
                ) : (
                  <div className="space-y-1.5">
                    {publicRows.map((row) => (
                      <div key={row.id} className="flex items-center gap-1.5">
                        <Input
                          value={row.key}
                          onChange={(e) =>
                            setPublicRows((prev) =>
                              prev.map((r) =>
                                r.id === row.id ? { ...r, key: e.target.value } : r,
                              ),
                            )
                          }
                          placeholder="键"
                          className="h-8 w-24 font-mono text-xs"
                        />
                        <Input
                          value={row.value}
                          onChange={(e) =>
                            setPublicRows((prev) =>
                              prev.map((r) =>
                                r.id === row.id ? { ...r, value: e.target.value } : r,
                              ),
                            )
                          }
                          placeholder="值"
                          className="h-8 min-w-0 flex-1 font-mono text-xs"
                        />
                        <button
                          type="button"
                          onClick={() =>
                            setPublicRows((prev) => prev.filter((r) => r.id !== row.id))
                          }
                          className="text-muted-foreground hover:text-destructive"
                        >
                          <X size={12} />
                        </button>
                      </div>
                    ))}
                  </div>
                )}
              </div>

              <div className="space-y-2 rounded-lg border border-border p-2.5">
                <div className="flex items-center justify-between">
                  <p className="text-xs font-medium text-foreground">环境变量映射 (bash/pty/MCP)</p>
                  <button
                    type="button"
                    onClick={() => setEnvRows((prev) => [...prev, nextRow('', '')])}
                    className="inline-flex h-6 items-center gap-0.5 rounded border border-border px-1.5 text-[10.5px] hover:bg-muted"
                  >
                    <Plus size={10} />
                    添加
                  </button>
                </div>
                {envRows.length === 0 ? (
                  <p className="text-[11px] text-muted-foreground">
                    例如 token → GITHUB_TOKEN、dsn → DATABASE_URL
                  </p>
                ) : (
                  <div className="space-y-1.5">
                    {envRows.map((row) => (
                      <div key={row.id} className="flex items-center gap-1.5">
                        <Input
                          value={row.key}
                          onChange={(e) =>
                            setEnvRows((prev) =>
                              prev.map((r) =>
                                r.id === row.id ? { ...r, key: e.target.value } : r,
                              ),
                            )
                          }
                          placeholder="字段名"
                          className="h-8 w-24 font-mono text-xs"
                        />
                        <Input
                          value={row.value}
                          onChange={(e) =>
                            setEnvRows((prev) =>
                              prev.map((r) =>
                                r.id === row.id ? { ...r, value: e.target.value } : r,
                              ),
                            )
                          }
                          placeholder="ENV_VAR"
                          className="h-8 min-w-0 flex-1 font-mono text-xs"
                        />
                        <button
                          type="button"
                          onClick={() => setEnvRows((prev) => prev.filter((r) => r.id !== row.id))}
                          className="text-muted-foreground hover:text-destructive"
                        >
                          <X size={12} />
                        </button>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>

            {/* HTTP Auth Injection Spec */}
            <div className="grid gap-2.5 rounded-lg border border-border p-2.5 sm:grid-cols-4">
              <div className="space-y-1">
                <label className="text-[11px] font-medium text-foreground">HTTP 鉴权方式</label>
                <select
                  value={formPlacement}
                  onChange={(e) => setFormPlacement(e.target.value as CredentialAuthPlacement)}
                  className="block h-8 w-full rounded-lg border border-border-accent/90 bg-card/85 px-2 text-xs text-foreground outline-none dark:bg-input/70"
                >
                  <option value="auto">自动推断</option>
                  <option value="header">请求头 (Header)</option>
                  <option value="query">Query 参数</option>
                  <option value="basic">HTTP Basic</option>
                  <option value="cookie">Cookie</option>
                  <option value="none">不自动注入</option>
                </select>
              </div>
              <div className="space-y-1">
                <label className="text-[11px] font-medium text-foreground">Header 名（可选）</label>
                <Input
                  value={formHeaderName}
                  onChange={(e) => setFormHeaderName(e.target.value)}
                  placeholder="Authorization / X-API-Key"
                  className="h-8 font-mono text-xs"
                />
              </div>
              <div className="space-y-1">
                <label className="text-[11px] font-medium text-foreground">Header 前缀（可选）</label>
                <Input
                  value={formHeaderPrefix}
                  onChange={(e) => setFormHeaderPrefix(e.target.value)}
                  placeholder="Bearer "
                  className="h-8 font-mono text-xs"
                />
              </div>
              <div className="space-y-1">
                <label className="text-[11px] font-medium text-foreground">过期时间（可选）</label>
                <Input
                  type="datetime-local"
                  value={formExpiresAt}
                  onChange={(e) => setFormExpiresAt(e.target.value)}
                  className="h-8 text-xs"
                />
              </div>
            </div>

            {/* Security toggles */}
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border bg-muted/25 px-3 py-2.5 text-xs">
              <label className="flex cursor-pointer items-center gap-2">
                <input
                  type="checkbox"
                  checked={formRequireApproval}
                  onChange={(e) => setFormRequireApproval(e.target.checked)}
                  className="size-3.5 accent-foreground"
                />
                <span>高敏感保护：Agent 每次使用前弹窗审批</span>
              </label>
              <label className="flex cursor-pointer items-center gap-2">
                <input
                  type="checkbox"
                  checked={formEnabled}
                  onChange={(e) => setFormEnabled(e.target.checked)}
                  className="size-3.5 accent-foreground"
                />
                <span>启用该凭证</span>
              </label>
            </div>

            <DialogFooter>
              <button
                type="button"
                onClick={() => setEditOpen(false)}
                className="inline-flex h-8 items-center rounded-md border border-border px-3 text-xs text-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="submit"
                disabled={saveMutation.isPending || !formId.trim()}
                className="inline-flex h-8 items-center rounded-lg bg-brand px-3.5 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90 disabled:opacity-40"
              >
                {saveMutation.isPending ? '加密保存中…' : '加密保存'}
              </button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Agent Usage Guide Dialog */}
      <Dialog open={Boolean(usageCred)} onOpenChange={(open) => !open && setUsageCred(null)}>
        <DialogContent className="sm:max-w-xl">
          <DialogHeader>
            <DialogTitle>Agent 调用指引 · {usageCred?.id}</DialogTitle>
            <DialogDescription>
              智能体会自动在系统提示词中感知可用凭证目录，无需向模型暴露明文即可操控外部系统。
            </DialogDescription>
          </DialogHeader>
          {usageCred && (
            <div className="space-y-3 text-xs">
              <UsageCodeBlock
                title="1. 鉴权 HTTP API 调用（自动注入认证头 + 响应脱敏）"
                code={`credential(action="http_request", id="${usageCred.id}", method="GET", url="/...")`}
              />
              <UsageCodeBlock
                title="2. Bash / PTY 子进程安全注入（仅注入当前命令，输出自动脱敏）"
                code={`bash(command="${
                  usageCred.kind === 'ssh_key'
                    ? 'ssh -i "$SSH_KEY_FILE" $SSH_USER@$SSH_HOST uptime'
                    : usageCred.kind === 'database'
                      ? 'psql "$DATABASE_URL" -c "SELECT 1"'
                      : Object.values(usageCred.envMapping)[0]
                        ? `echo "Using $${Object.values(usageCred.envMapping)[0]}"`
                        : 'env | grep ASTMORA_CRED'
                }", credentials=["${usageCred.id}"])`}
              />
              <UsageCodeBlock
                title="3. 内置浏览器无泄漏自动填表（受域名白名单保护）"
                code={`browser_control(action="fill_credential", credential_id="${usageCred.id}", username_selector="input[name=username]", password_selector="input[type=password]", submit=true)`}
              />
            </div>
          )}
        </DialogContent>
      </Dialog>

      <PasswordCsvImportModal
        open={csvImportOpen}
        onOpenChange={setCsvImportOpen}
        onImported={async (_, toast) => {
          setError('')
          setNotice(toast)
          await invalidate()
        }}
      />
    </main>
  )
}

function StatCard({ label, value, hint }: { label: string; value: string; hint: string }) {
  return (
    <div className="flex flex-col justify-between rounded-lg border border-border bg-card p-3.5">
      <span className="text-[11px] text-muted-foreground">{label}</span>
      <span className="mt-1 text-xl font-semibold tracking-tight text-foreground tabular-nums">
        {value}
      </span>
      <span className="mt-0.5 text-[11px] text-muted-foreground">{hint}</span>
    </div>
  )
}

function KindIcon({ kind }: { kind: CredentialKind }) {
  switch (kind) {
    case 'database':
      return <Database size={14} className="shrink-0 text-muted-foreground" />
    case 'ssh_key':
      return <Terminal size={14} className="shrink-0 text-muted-foreground" />
    case 'cookie':
    case 'basic_auth':
      return <Globe size={14} className="shrink-0 text-muted-foreground" />
    default:
      return <KeyRound size={14} className="shrink-0 text-muted-foreground" />
  }
}

function UsageCodeBlock({ title, code }: { title: string; code: string }) {
  const [copied, setCopied] = useState(false)
  return (
    <div className="space-y-1">
      <div className="flex items-center justify-between">
        <span className="font-medium text-foreground">{title}</span>
        <button
          type="button"
          onClick={async () => {
            await navigator.clipboard.writeText(code)
            setCopied(true)
            window.setTimeout(() => setCopied(false), 1200)
          }}
          className="inline-flex items-center gap-1 text-[11px] text-muted-foreground hover:text-foreground"
        >
          {copied ? <Check size={11} className="text-status-online" /> : <Copy size={11} />}
          <span>{copied ? '已复制' : '复制'}</span>
        </button>
      </div>
      <pre className="overflow-x-auto rounded-md border border-border bg-muted/40 p-2.5 font-mono text-[11px] text-foreground">
        {code}
      </pre>
    </div>
  )
}
