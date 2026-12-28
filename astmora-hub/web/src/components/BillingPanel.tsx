import {
  Check,
  Coins,
  CreditCard,
  Edit3,
  KeyRound,
  Save,
  Shield,
  Sparkles,
  ToggleLeft,
  ToggleRight,
  Trash2,
  Upload,
  X,
} from 'lucide-react'
import { useEffect, useState } from 'react'

import type {
  AdminGatewayStatus,
  BillingConfig,
  BillingPlan,
  EnterpriseLicenseStatus,
  SignedEnterpriseLicense,
} from '../api'
import { Badge } from './ui'

function fmtPrice(cents: number, currency: string): string {
  if (cents <= 0) return '免费'
  const sym = currency === 'USD' ? '$' : '¥'
  const val = cents / 100
  return `${sym}${Number.isInteger(val) ? val : val.toFixed(2)}`
}

export function BillingPanel({
  billing,
  plans,
  enterpriseLicense,
  gatewayStatus,
  busy,
  onSaveConfig,
  onSavePlan,
  onSaveGateway,
  onInstallLicense,
  onDeleteLicense,
}: {
  billing: BillingConfig | null
  plans: BillingPlan[]
  enterpriseLicense: EnterpriseLicenseStatus | null
  gatewayStatus: AdminGatewayStatus | null
  busy: boolean
  onSaveConfig: (patch: {
    edition?: 'personal_saas' | 'enterprise'
    billing_mode?: 'free_all' | 'subscription'
    free_all_effective_plan_id?: string
    self_serve_checkout_enabled?: boolean
    notice?: string
  }) => Promise<void>
  onSavePlan: (
    planId: string,
    patch: {
      name?: string
      description?: string
      price_monthly_cents?: number
      price_yearly_cents?: number
      limits?: BillingPlan['limits']
      is_public?: boolean
    },
  ) => Promise<void>
  onSaveGateway: (patch: {
    enabled?: boolean
    router_url?: string
    router_public_url?: string
    router_admin_token?: string
    internal_token?: string
    default_model?: string
    models?: string[]
  }) => Promise<void>
  onInstallLicense: (signed: SignedEnterpriseLicense) => Promise<void>
  onDeleteLicense: () => Promise<void>
}) {
  const [edition, setEdition] = useState<'personal_saas' | 'enterprise'>(
    billing?.edition ?? 'personal_saas',
  )
  const [mode, setMode] = useState<'free_all' | 'subscription'>(
    billing?.billing_mode ?? 'free_all',
  )
  const [freeAllPlan, setFreeAllPlan] = useState<string>(
    billing?.free_all_effective_plan_id ?? 'max',
  )
  const [selfServe, setSelfServe] = useState<boolean>(
    billing?.self_serve_checkout_enabled ?? false,
  )
  const [notice, setNotice] = useState<string>(billing?.notice ?? '')
  const [editingPlan, setEditingPlan] = useState<BillingPlan | null>(null)
  const [licenseDraft, setLicenseDraft] = useState('')
  const [licenseError, setLicenseError] = useState('')
  const [gwEnabled, setGwEnabled] = useState<boolean>(gatewayStatus?.config.enabled ?? false)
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

  useEffect(() => {
    if (!gatewayStatus) return
    setGwEnabled(gatewayStatus.config.enabled)
    setGwRouterUrl(gatewayStatus.config.router_url || '')
    setGwPublicUrl(gatewayStatus.config.router_public_url || '')
    setGwDefaultModel(gatewayStatus.config.default_model || '')
    setGwModelsCsv((gatewayStatus.config.models || []).join(', '))
  }, [gatewayStatus])

  useEffect(() => {
    if (!billing) return
    setEdition(billing.edition)
    setMode(billing.billing_mode)
    setFreeAllPlan(billing.free_all_effective_plan_id || 'max')
    setSelfServe(Boolean(billing.self_serve_checkout_enabled))
    setNotice(billing.notice ?? '')
  }, [billing])

  const isSub = mode === 'subscription'

  return (
    <div className="space-y-6">
      {/* Top Global Switch Card */}
      <div className="rounded-2xl border border-line bg-elevated p-5 shadow-[var(--shadow-card)]">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <div className="flex items-center gap-2">
              <CreditCard className="size-4 text-brand" />
              <h2 className="text-sm font-semibold text-fg">
                个人 SaaS / 双版本商业模式总开关
              </h2>
              <Badge tone={isSub ? 'amber' : 'jade'} dot="on">
                {isSub ? '订阅收费模式（已生效）' : '全免费开放模式'}
              </Badge>
            </div>
            <p className="mt-1.5 text-xs text-fg-secondary">
              支持在线零重启热切换：切换为「全免费」时所有账号自动解锁全量个人权益、不拦截配额；切换为「订阅收费」时立即按各账号套餐配额执行门禁，并通过
              WebSocket 通知在线设备实时刷新签名权益令牌。
            </p>
          </div>
          <div className="flex items-center gap-2">
            <Badge tone="sky">
              {edition === 'enterprise' ? '企业私有化版' : '个人 SaaS 版'}
            </Badge>
          </div>
        </div>

        {/* Mode Selector Cards */}
        <div className="mt-4 grid grid-cols-1 gap-3 md:grid-cols-2">
          <button
            type="button"
            onClick={() => setMode('free_all')}
            className={`rounded-xl border p-4 text-left transition-colors ${
              mode === 'free_all'
                ? 'border-emerald-500/60 bg-emerald-500/8 ring-1 ring-emerald-500/30'
                : 'border-line bg-bg/50 hover:border-line-strong'
            }`}
          >
            <div className="flex items-center justify-between">
              <span className="flex items-center gap-2 text-xs font-semibold text-fg">
                <Sparkles className="size-4 text-emerald-500" />
                全免费开放模式（free_all）
              </span>
              {mode === 'free_all' && <Check className="size-4 text-emerald-500" />}
            </div>
            <p className="mt-1.5 text-[11.5px] leading-relaxed text-fg-secondary">
              适合冷启动与公测拉新：零付费门禁，所有注册用户自动享有下方指定的解锁档位能力；后台照常统计真实设备数、群组数与用量，随时一键切入订阅。
            </p>
          </button>

          <button
            type="button"
            onClick={() => setMode('subscription')}
            className={`rounded-xl border p-4 text-left transition-colors ${
              mode === 'subscription'
                ? 'border-amber-500/60 bg-amber-500/8 ring-1 ring-amber-500/30'
                : 'border-line bg-bg/50 hover:border-line-strong'
            }`}
          >
            <div className="flex items-center justify-between">
              <span className="flex items-center gap-2 text-xs font-semibold text-fg">
                <Shield className="size-4 text-amber-500" />
                订阅收费模式（subscription）
              </span>
              {mode === 'subscription' && <Check className="size-4 text-amber-500" />}
            </div>
            <p className="mt-1.5 text-[11.5px] leading-relaxed text-fg-secondary">
              按账号有效订阅套餐（Free / Pro / Max）实时执行设备上限、群组上限与域名路由配额；已有存量设备保留不断开，仅新增超额资源返回
              HTTP 402 引导升级。
            </p>
          </button>
        </div>

        {/* Detailed Switches */}
        <div className="mt-4 grid grid-cols-1 gap-3.5 md:grid-cols-3">
          <label className="block space-y-1.5">
            <span className="text-[11px] font-medium text-fg-secondary">发行版本（Edition）</span>
            <select
              value={edition}
              onChange={(e) => setEdition(e.target.value as 'personal_saas' | 'enterprise')}
              className="h-9 w-full rounded-xl border border-line bg-bg px-3 text-xs text-fg outline-none focus:border-brand"
            >
              <option value="personal_saas">个人 SaaS 版（personal_saas）</option>
              <option value="enterprise">企业私有化版（enterprise · 预留）</option>
            </select>
          </label>

          <label className="block space-y-1.5">
            <span className="text-[11px] font-medium text-fg-secondary">
              全免费模式下解锁档位
            </span>
            <select
              value={freeAllPlan}
              onChange={(e) => setFreeAllPlan(e.target.value)}
              className="h-9 w-full rounded-xl border border-line bg-bg px-3 text-xs text-fg outline-none focus:border-brand"
            >
              {plans.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name}（{p.id}）
                </option>
              ))}
            </select>
          </label>

          <div className="space-y-1.5">
            <span className="block text-[11px] font-medium text-fg-secondary">
              自助套餐切换（联调 / 体验）
            </span>
            <button
              type="button"
              onClick={() => setSelfServe((v) => !v)}
              className="flex h-9 w-full items-center justify-between rounded-xl border border-line bg-bg px-3 text-xs text-fg hover:border-line-strong"
            >
              <span>{selfServe ? '允许用户免支付直接切换套餐' : '关闭（走支付或管理员授权）'}</span>
              {selfServe ? (
                <ToggleRight className="size-5 text-emerald-500" />
              ) : (
                <ToggleLeft className="size-5 text-fg-muted" />
              )}
            </button>
          </div>
        </div>

        <div className="mt-3.5 flex flex-wrap items-end gap-3">
          <label className="min-w-[260px] flex-1 space-y-1.5">
            <span className="text-[11px] font-medium text-fg-secondary">
              客户端顶部提示文案（可选，留空隐藏）
            </span>
            <input
              value={notice}
              onChange={(e) => setNotice(e.target.value)}
              placeholder="例如：公测期间个人版全功能限时免费开放"
              className="h-9 w-full rounded-xl border border-line bg-bg px-3 text-xs text-fg outline-none focus:border-brand"
            />
          </label>
          <button
            type="button"
            disabled={busy}
            onClick={() =>
              void onSaveConfig({
                edition,
                billing_mode: mode,
                free_all_effective_plan_id: freeAllPlan,
                self_serve_checkout_enabled: selfServe,
                notice,
              })
            }
            className="inline-flex h-9 items-center gap-1.5 rounded-xl bg-brand px-4 text-xs font-medium text-white shadow-sm hover:opacity-95 disabled:opacity-50"
          >
            <Save className="size-3.5" />
            <span>保存并立即生效</span>
          </button>
        </div>
      </div>

      {/* Plans Table */}
      <div className="overflow-hidden rounded-2xl border border-line bg-elevated shadow-[var(--shadow-card)]">
        <div className="flex items-center justify-between border-b border-line px-5 py-3.5">
          <div>
            <h3 className="text-sm font-semibold text-fg">套餐梯度与配额定义</h3>
            <p className="mt-0.5 text-[11.5px] text-fg-muted">
              配额填 0 表示不限制。修改后立即对所有新请求生效，并推送在线设备刷新权益。
            </p>
          </div>
          <Badge tone="neutral">{plans.length} 个档位</Badge>
        </div>
        <div className="overflow-x-auto">
          <table className="w-full min-w-[820px] border-collapse text-left">
            <thead>
              <tr className="border-b border-line bg-subtle/50 text-[11px] font-medium text-fg-muted">
                <th className="px-4 py-3">套餐</th>
                <th className="px-4 py-3">定价（月 / 年）</th>
                <th className="px-4 py-3">设备上限</th>
                <th className="px-4 py-3">群聊 / Mesh 组</th>
                <th className="px-4 py-3">公网域名</th>
                <th className="px-4 py-3">月模型额度</th>
                <th className="px-4 py-3">可见性</th>
                <th className="px-4 py-3 text-right">操作</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-line text-xs">
              {plans.map((p) => (
                <tr key={p.id} className="hover:bg-subtle/35">
                  <td className="px-4 py-3">
                    <div className="flex items-center gap-2 font-medium text-fg">
                      <span>{p.name}</span>
                      <span className="rounded bg-subtle px-1.5 py-0.5 font-mono text-[10px] text-fg-muted">
                        {p.id}
                      </span>
                    </div>
                    <div className="mt-0.5 max-w-xs truncate text-[11px] text-fg-muted">
                      {p.description}
                    </div>
                  </td>
                  <td className="px-4 py-3 font-mono text-fg">
                    {fmtPrice(p.price_monthly_cents, p.currency)} /{' '}
                    {fmtPrice(p.price_yearly_cents, p.currency)}
                  </td>
                  <td className="px-4 py-3 font-mono text-fg">
                    {p.limits.max_devices === 0 ? '不限' : `${p.limits.max_devices} 台`}
                  </td>
                  <td className="px-4 py-3 font-mono text-fg">
                    {p.limits.max_groups === 0 ? '不限' : p.limits.max_groups} /{' '}
                    {p.limits.max_mesh_groups === 0 ? '不限' : p.limits.max_mesh_groups}
                  </td>
                  <td className="px-4 py-3 font-mono text-fg">
                    {p.limits.max_domain_routes === 0 ? '不限' : `${p.limits.max_domain_routes} 条`}
                  </td>
                  <td className="px-4 py-3 font-mono text-fg">
                    <span className="inline-flex items-center gap-1">
                      <Coins className="size-3 text-amber-500" />
                      {p.limits.monthly_credits.toLocaleString()}
                    </span>
                  </td>
                  <td className="px-4 py-3">
                    <Badge tone={p.is_public ? 'jade' : 'neutral'}>
                      {p.is_public ? '公开订阅' : '内部/企业预留'}
                    </Badge>
                  </td>
                  <td className="px-4 py-3 text-right">
                    <button
                      type="button"
                      onClick={() => setEditingPlan({ ...p, limits: { ...p.limits } })}
                      className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-subtle px-2.5 text-[11px] font-medium text-fg hover:border-line-strong"
                    >
                      <Edit3 className="size-3" />
                      <span>编辑配额</span>
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>

      {/* Offline Enterprise Ed25519 License Card */}
      <div className="rounded-2xl border border-line bg-elevated p-5 shadow-[var(--shadow-card)]">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <div className="flex items-center gap-2">
              <KeyRound className="size-4 text-brand" />
              <h2 className="text-sm font-semibold text-fg">
                企业版离线授权证书（Ed25519 License）
              </h2>
              <Badge
                tone={
                  enterpriseLicense?.installed
                    ? enterpriseLicense.valid
                      ? 'jade'
                      : 'rose'
                    : 'neutral'
                }
                dot={enterpriseLicense?.installed && enterpriseLicense.valid ? 'on' : 'off'}
              >
                {enterpriseLicense?.installed
                  ? enterpriseLicense.valid
                    ? '已激活并验签通过'
                    : '证书失效或已过期'
                  : '未安装离线证书'}
              </Badge>
            </div>
            <p className="mt-1.5 text-xs text-fg-secondary">
              用于私有化部署环境的离线企业授权：Hub 使用发行方 Ed25519 公钥（
              <code className="font-mono text-[11px] text-fg">
                {enterpriseLicense?.expected_issuer_key
                  ? `${enterpriseLicense.expected_issuer_key.slice(0, 16)}…`
                  : '未加载'}
              </code>
              ）本地验签，无需外网连接即可解锁企业席位、SSO、RBAC 与审计导出能力。
            </p>
          </div>
          {enterpriseLicense?.installed && (
            <button
              type="button"
              disabled={busy}
              onClick={() => void onDeleteLicense()}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 text-xs font-medium text-rose-500 hover:bg-rose-500/15 disabled:opacity-50"
            >
              <Trash2 className="size-3.5" />
              <span>吊销证书</span>
            </button>
          )}
        </div>

        {enterpriseLicense?.license && (
          <div className="mt-4 grid grid-cols-2 gap-3 rounded-xl border border-line bg-bg/60 p-3.5 text-xs md:grid-cols-4">
            <div>
              <div className="text-[11px] text-fg-muted">授权组织</div>
              <div className="mt-0.5 font-medium text-fg">
                {enterpriseLicense.license.license.org_name}
              </div>
            </div>
            <div>
              <div className="text-[11px] text-fg-muted">证书 ID</div>
              <div className="mt-0.5 font-mono text-fg">
                {enterpriseLicense.license.license.id}
              </div>
            </div>
            <div>
              <div className="text-[11px] text-fg-muted">席位 / 设备上限</div>
              <div className="mt-0.5 font-mono text-fg">
                {enterpriseLicense.license.license.max_seats || '不限'} 席位 /{' '}
                {enterpriseLicense.license.license.max_devices || '不限'} 设备
              </div>
            </div>
            <div>
              <div className="text-[11px] text-fg-muted">有效期至</div>
              <div className="mt-0.5 font-mono text-fg">
                {new Date(enterpriseLicense.license.license.expires_at * 1000).toLocaleString(
                  'zh-CN',
                )}
              </div>
            </div>
          </div>
        )}

        <div className="mt-4 space-y-2">
          <label className="block text-[11px] font-medium text-fg-secondary">
            导入签名证书 JSON（SignedEnterpriseLicense）
          </label>
          <textarea
            value={licenseDraft}
            onChange={(e) => {
              setLicenseDraft(e.target.value)
              setLicenseError('')
            }}
            rows={4}
            placeholder='{"license":{"id":"lic_...","org_name":"Acme","edition":"enterprise","max_seats":100,"max_devices":500,"features":["enterprise_sso"],"issued_at":...,"expires_at":...},"issuer_key":"...","sig_ed25519":"..."}'
            className="w-full rounded-xl border border-line bg-bg p-3 font-mono text-[11.5px] text-fg outline-none focus:border-brand"
          />
          {licenseError && <p className="text-xs text-rose-500">{licenseError}</p>}
          <div className="flex justify-end">
            <button
              type="button"
              disabled={busy || !licenseDraft.trim()}
              onClick={async () => {
                setLicenseError('')
                let parsed: SignedEnterpriseLicense
                try {
                  parsed = JSON.parse(licenseDraft) as SignedEnterpriseLicense
                  if (!parsed?.license?.id || !parsed?.sig_ed25519) {
                    throw new Error('缺少 license.id 或 sig_ed25519 字段')
                  }
                } catch (err) {
                  setLicenseError(
                    `JSON 格式校验失败：${err instanceof Error ? err.message : String(err)}`,
                  )
                  return
                }
                await onInstallLicense(parsed)
                setLicenseDraft('')
              }}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-white hover:opacity-95 disabled:opacity-50"
            >
              <Upload className="size-3.5" />
              <span>验签并安装证书</span>
            </button>
          </div>
        </div>
      </div>

      {/* Official AI Gateway (astmora-router bridge) Card */}
      <div className="rounded-2xl border border-line bg-elevated p-5 shadow-[var(--shadow-card)]">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <div className="flex items-center gap-2">
              <Sparkles className="size-4 text-brand" />
              <h2 className="text-sm font-semibold text-fg">
                官方 AI 模型网关桥接（astmora-router）
              </h2>
              <Badge
                tone={
                  gatewayStatus?.active && gatewayStatus.router_reachable
                    ? 'jade'
                    : gatewayStatus?.active
                      ? 'amber'
                      : 'neutral'
                }
                dot={gatewayStatus?.active && gatewayStatus.router_reachable ? 'on' : 'off'}
              >
                {gatewayStatus?.active && gatewayStatus.router_reachable
                  ? `已连通 · ${gatewayStatus.provisioned_accounts} 账号已发 Key`
                  : gatewayStatus?.active
                    ? '已启用但 Router 不可达'
                    : '未启用（纯 BYOK 模式）'}
              </Badge>
            </div>
            <p className="mt-1.5 text-xs text-fg-secondary">
              连接独立部署的 <code className="font-mono">astmora-router</code>：用户登录 Hub
              后自动签发专属 Key 并注入工作台，免配置 API Key 即可对话与联网；Token 消耗实时回传至
              Hub Credits 账本。
            </p>
          </div>
          {gatewayStatus?.router_status && (
            <div className="flex flex-wrap items-center gap-2 text-xs">
              <Badge tone="sky">
                上游渠道 {gatewayStatus.router_status.upstreams?.length ?? 0} 条
              </Badge>
              {(gatewayStatus.router_status.alerts?.length ?? 0) > 0 && (
                <Badge tone="amber">
                  额度预警 {gatewayStatus.router_status.alerts?.length} 条
                </Badge>
              )}
            </div>
          )}
        </div>

        {gatewayStatus?.router_error && (
          <div className="mt-3 rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-600 dark:text-amber-300">
            Router 连通探针异常：{gatewayStatus.router_error}
          </div>
        )}

        <div className="mt-4 grid grid-cols-1 gap-3 md:grid-cols-2">
          <label className="space-y-1 text-xs">
            <span className="text-fg-secondary">Router 内网管理地址（Hub 调签发 API 用）</span>
            <input
              type="text"
              value={gwRouterUrl}
              onChange={(e) => setGwRouterUrl(e.target.value)}
              placeholder="http://astmora-router:20168"
              className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
            />
          </label>
          <label className="space-y-1 text-xs">
            <span className="text-fg-secondary">Router 公网推理地址（发给客户端工作台用）</span>
            <input
              type="text"
              value={gwPublicUrl}
              onChange={(e) => setGwPublicUrl(e.target.value)}
              placeholder="https://router.astmora.ai"
              className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
            />
          </label>
          <label className="space-y-1 text-xs">
            <span className="text-fg-secondary">
              Router Admin Token
              {gatewayStatus?.config.router_admin_token_configured
                ? `（已配置：${gatewayStatus.config.router_admin_token_masked}，留空保持不变）`
                : ''}
            </span>
            <input
              type="password"
              value={gwAdminToken}
              onChange={(e) => setGwAdminToken(e.target.value)}
              placeholder={
                gatewayStatus?.config.router_admin_token_configured
                  ? '留空保留现有密钥'
                  : '填入 astmora-router 的 admin_token'
              }
              className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
            />
          </label>
          <label className="space-y-1 text-xs">
            <span className="text-fg-secondary">
              内部扣费回调密钥（与 Router ROUTER_HUB_INTERNAL_TOKEN 一致）
              {gatewayStatus?.config.internal_token_configured
                ? ` · 已配置：${gatewayStatus.config.internal_token_masked}`
                : ''}
            </span>
            <input
              type="password"
              value={gwInternalToken}
              onChange={(e) => setGwInternalToken(e.target.value)}
              placeholder={
                gatewayStatus?.config.internal_token_configured
                  ? '留空保留现有密钥'
                  : '自定义共享密钥'
              }
              className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
            />
          </label>
          <label className="space-y-1 text-xs">
            <span className="text-fg-secondary">默认推荐模型（可选，留空自动取首个可用模型）</span>
            <input
              type="text"
              value={gwDefaultModel}
              onChange={(e) => setGwDefaultModel(e.target.value)}
              placeholder="deepseek-chat"
              className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
            />
          </label>
          <label className="space-y-1 text-xs">
            <span className="text-fg-secondary">优先展示模型列表（逗号分隔，可选）</span>
            <input
              type="text"
              value={gwModelsCsv}
              onChange={(e) => setGwModelsCsv(e.target.value)}
              placeholder="deepseek-chat, claude-sonnet-4"
              className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-xs text-fg outline-none focus:border-brand"
            />
          </label>
        </div>

        <div className="mt-4 flex flex-wrap items-center justify-between gap-3">
          <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-fg">
            <input
              type="checkbox"
              checked={gwEnabled}
              onChange={(e) => setGwEnabled(e.target.checked)}
              className="size-3.5 accent-brand"
            />
            <span>启用 Hub ↔ Router 官方托管模型网关</span>
          </label>
          <button
            type="button"
            disabled={busy}
            onClick={async () => {
              await onSaveGateway({
                enabled: gwEnabled,
                router_url: gwRouterUrl.trim(),
                router_public_url: gwPublicUrl.trim() || gwRouterUrl.trim(),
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
            className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-white hover:opacity-95 disabled:opacity-50"
          >
            <Save className="size-3.5" />
            <span>保存网关桥接配置</span>
          </button>
        </div>
      </div>

      {/* Inline Plan Editor Modal */}
      {editingPlan && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-[2px]">
          <div className="w-full max-w-lg rounded-2xl border border-line bg-elevated p-5 shadow-[var(--shadow-modal)]">
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold text-fg">
                编辑套餐：{editingPlan.name}（{editingPlan.id}）
              </h3>
              <button
                type="button"
                onClick={() => setEditingPlan(null)}
                className="rounded-lg p-1 text-fg-muted hover:bg-subtle hover:text-fg"
              >
                <X className="size-4" />
              </button>
            </div>
            <div className="mt-4 grid grid-cols-2 gap-3 text-xs">
              <label className="col-span-2 space-y-1">
                <span className="text-[11px] text-fg-secondary">套餐名称</span>
                <input
                  value={editingPlan.name}
                  onChange={(e) => setEditingPlan({ ...editingPlan, name: e.target.value })}
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="col-span-2 space-y-1">
                <span className="text-[11px] text-fg-secondary">简介</span>
                <input
                  value={editingPlan.description}
                  onChange={(e) => setEditingPlan({ ...editingPlan, description: e.target.value })}
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1">
                <span className="text-[11px] text-fg-secondary">月价（分，3900 = ¥39）</span>
                <input
                  type="number"
                  min={0}
                  value={editingPlan.price_monthly_cents}
                  onChange={(e) =>
                    setEditingPlan({
                      ...editingPlan,
                      price_monthly_cents: Math.max(0, Number(e.target.value) || 0),
                    })
                  }
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1">
                <span className="text-[11px] text-fg-secondary">年价（分，39000 = ¥390）</span>
                <input
                  type="number"
                  min={0}
                  value={editingPlan.price_yearly_cents}
                  onChange={(e) =>
                    setEditingPlan({
                      ...editingPlan,
                      price_yearly_cents: Math.max(0, Number(e.target.value) || 0),
                    })
                  }
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1">
                <span className="text-[11px] text-fg-secondary">设备上限（0=不限）</span>
                <input
                  type="number"
                  min={0}
                  value={editingPlan.limits.max_devices}
                  onChange={(e) =>
                    setEditingPlan({
                      ...editingPlan,
                      limits: {
                        ...editingPlan.limits,
                        max_devices: Math.max(0, Number(e.target.value) || 0),
                      },
                    })
                  }
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1">
                <span className="text-[11px] text-fg-secondary">公网域名上限（0=不限）</span>
                <input
                  type="number"
                  min={0}
                  value={editingPlan.limits.max_domain_routes}
                  onChange={(e) =>
                    setEditingPlan({
                      ...editingPlan,
                      limits: {
                        ...editingPlan.limits,
                        max_domain_routes: Math.max(0, Number(e.target.value) || 0),
                      },
                    })
                  }
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1">
                <span className="text-[11px] text-fg-secondary">协作群上限（0=不限）</span>
                <input
                  type="number"
                  min={0}
                  value={editingPlan.limits.max_groups}
                  onChange={(e) =>
                    setEditingPlan({
                      ...editingPlan,
                      limits: {
                        ...editingPlan.limits,
                        max_groups: Math.max(0, Number(e.target.value) || 0),
                      },
                    })
                  }
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="space-y-1">
                <span className="text-[11px] text-fg-secondary">Mesh 分组上限（0=不限）</span>
                <input
                  type="number"
                  min={0}
                  value={editingPlan.limits.max_mesh_groups}
                  onChange={(e) =>
                    setEditingPlan({
                      ...editingPlan,
                      limits: {
                        ...editingPlan.limits,
                        max_mesh_groups: Math.max(0, Number(e.target.value) || 0),
                      },
                    })
                  }
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="col-span-2 space-y-1">
                <span className="text-[11px] text-fg-secondary">每月官方模型额度（Credits）</span>
                <input
                  type="number"
                  min={0}
                  value={editingPlan.limits.monthly_credits}
                  onChange={(e) =>
                    setEditingPlan({
                      ...editingPlan,
                      limits: {
                        ...editingPlan.limits,
                        monthly_credits: Math.max(0, Number(e.target.value) || 0),
                      },
                    })
                  }
                  className="h-8 w-full rounded-lg border border-line bg-bg px-2.5 font-mono text-fg outline-none focus:border-brand"
                />
              </label>
            </div>
            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setEditingPlan(null)}
                className="h-8 rounded-lg border border-line px-3 text-xs text-fg-secondary hover:text-fg"
              >
                取消
              </button>
              <button
                type="button"
                disabled={busy}
                onClick={async () => {
                  await onSavePlan(editingPlan.id, {
                    name: editingPlan.name,
                    description: editingPlan.description,
                    price_monthly_cents: editingPlan.price_monthly_cents,
                    price_yearly_cents: editingPlan.price_yearly_cents,
                    limits: editingPlan.limits,
                    is_public: editingPlan.is_public,
                  })
                  setEditingPlan(null)
                }}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-white hover:opacity-95 disabled:opacity-50"
              >
                <Save className="size-3.5" />
                <span>保存套餐</span>
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
