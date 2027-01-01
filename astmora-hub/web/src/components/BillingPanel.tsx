import {
  ArrowRight,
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
  onOpenGatewayTab,
  onSaveConfig,
  onSavePlan,
  onInstallLicense,
  onDeleteLicense,
}: {
  billing: BillingConfig | null
  plans: BillingPlan[]
  enterpriseLicense: EnterpriseLicenseStatus | null
  gatewayStatus: AdminGatewayStatus | null
  busy: boolean
  onOpenGatewayTab?: () => void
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
            placeholder='{"license":{"id":"lic_...","org_name":"Acme","edition":"enterprise","max_seats":100,"max_devices":500,"features":["enterprise_sso"],"issued_at":...,"expires_at":...},"issuer_key":"...","signature":"..."}'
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
                  const raw = JSON.parse(licenseDraft) as Partial<SignedEnterpriseLicense> & {
                    sig_ed25519?: string
                  }
                  const sig = raw?.signature || raw?.sig_ed25519
                  if (!raw?.license?.id || !sig || !raw?.issuer_key) {
                    throw new Error('缺少 license.id、issuer_key 或 signature 字段')
                  }
                  parsed = {
                    license: raw.license,
                    issuer_key: raw.issuer_key,
                    signature: sig,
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

      {/* Compact Official AI Gateway Summary Card (Full console moved to top-level "AI 网关与渠道" tab) */}
      <div className="rounded-2xl border border-line bg-elevated p-5 shadow-[var(--shadow-card)]">
        <div className="flex flex-wrap items-center justify-between gap-4">
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <Sparkles className="size-4 text-brand" />
              <h2 className="text-sm font-semibold text-fg">
                官方 AI 模型网关（内置 astmora-router 引擎）
              </h2>
              <Badge
                tone={
                  gatewayStatus?.active && gatewayStatus.router_reachable
                    ? 'jade'
                    : gatewayStatus?.mode === 'embedded' && !gatewayStatus?.active
                      ? 'amber'
                      : 'neutral'
                }
                dot={gatewayStatus?.active && gatewayStatus.router_reachable ? 'on' : 'off'}
              >
                {gatewayStatus?.active && gatewayStatus.router_reachable
                  ? `${gatewayStatus.mode === 'embedded' ? '内置运行中' : '外部已连通'} · ${gatewayStatus.provisioned_accounts} 账号已发 Key`
                  : gatewayStatus?.mode === 'embedded'
                    ? '待添加上游渠道（纯 BYOK 模式）'
                    : gatewayStatus?.active
                      ? '外部 Router 不可达'
                      : '未启用（纯 BYOK 模式）'}
              </Badge>
            </div>
            <p className="mt-1.5 text-xs text-fg-secondary">
              端点{' '}
              <code className="font-mono text-[11px] text-fg">
                {gatewayStatus?.public_endpoint ? `${gatewayStatus.public_endpoint}/v1` : '/v1'}
              </code>
              ，已加载{' '}
              <strong className="font-medium text-fg">
                {gatewayStatus?.embedded?.upstreams?.length ??
                  gatewayStatus?.router_status?.upstreams?.length ??
                  0}
              </strong>{' '}
              条上游渠道、
              <strong className="font-medium text-fg">
                {gatewayStatus?.embedded?.models?.length ??
                  gatewayStatus?.router_status?.models_count ??
                  0}
              </strong>{' '}
              个模型。渠道管理、模型路由链、Credits 计费定价、API Keys、上游额度与调用日志已升级为独立控制台。
            </p>
          </div>
          {onOpenGatewayTab && (
            <button
              type="button"
              onClick={onOpenGatewayTab}
              className="inline-flex h-9 shrink-0 items-center gap-1.5 rounded-xl bg-brand px-4 text-xs font-medium text-white shadow-sm hover:opacity-95"
            >
              <span>前往「AI 网关与渠道」管理</span>
              <ArrowRight className="size-3.5" />
            </button>
          )}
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
