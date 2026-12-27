import {
  Check,
  Coins,
  CreditCard,
  Loader2,
  RefreshCw,
  ShieldCheck,
  Sparkles,
  WifiOff,
} from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'

import {
  fetchBillingStatus,
  requestBillingCheckout,
  type BillingPlanView,
  type BillingStatusView,
} from '@/server-base'

function formatCents(cents: number, currency: string): string {
  if (cents <= 0) return '¥0'
  const sym = currency === 'USD' ? '$' : '¥'
  const val = cents / 100
  return `${sym}${Number.isInteger(val) ? val : val.toFixed(2)}`
}

const FEATURE_LABELS: Record<string, string> = {
  mesh_relay_fast: '官方高速 Mesh 中继',
  remote_control: '跨设备原生远控',
  domain_routes: '自定义公网域名入口',
  e2ee_sync: 'E2EE 跨端加密同步',
  im_channels: '微信 / 企微 / 飞书通道',
  compute_share: '跨机算力安全分享',
  cloud_space: '云端常驻托管工作空间',
  enterprise_rbac: '企业组织与 RBAC 权限',
  enterprise_policy_lock: '集中安全策略锁',
  enterprise_audit_export: '全量合规审计导出',
  enterprise_sso: '企业 SSO / LDAP 登录',
}

function QuotaMeter({
  label,
  current,
  limit,
  enforced,
}: {
  label: string
  current: number
  limit: number
  enforced: boolean
}) {
  const unlimited = !enforced || limit <= 0
  const pct = unlimited ? 0 : Math.min(100, Math.round((current / limit) * 100))
  const nearLimit = !unlimited && current >= limit
  return (
    <div className="rounded-lg border border-border bg-background/70 p-3">
      <div className="flex items-center justify-between text-xs">
        <span className="text-muted-foreground">{label}</span>
        <span className={`font-mono font-medium ${nearLimit ? 'text-amber-600 dark:text-amber-400' : 'text-foreground'}`}>
          {current} / {unlimited ? '不限' : limit}
        </span>
      </div>
      <div className="mt-2 h-1.5 overflow-hidden rounded-full bg-muted">
        <div
          className={`h-full rounded-full transition-all ${
            nearLimit
              ? 'bg-amber-500'
              : unlimited
                ? 'w-1/4 bg-emerald-500/45'
                : 'bg-emerald-500'
          }`}
          style={unlimited ? undefined : { width: `${Math.max(pct, current > 0 ? 6 : 0)}%` }}
        />
      </div>
    </div>
  )
}

export function BillingPlanCard() {
  const [status, setStatus] = useState<BillingStatusView | null>(null)
  const [loading, setLoading] = useState(true)
  const [cycle, setCycle] = useState<'monthly' | 'yearly'>('monthly')
  const [busyPlanId, setBusyPlanId] = useState<string | null>(null)
  const [feedback, setFeedback] = useState<{ ok: boolean; text: string } | null>(null)

  const load = useCallback(async (forceRefresh = false) => {
    setLoading(true)
    try {
      const data = await fetchBillingStatus(forceRefresh)
      setStatus(data)
    } catch (caught) {
      setFeedback({
        ok: false,
        text: caught instanceof Error ? caught.message : String(caught),
      })
    } finally {
      setLoading(false)
    }
  }, [])

  useEffect(() => {
    void load(false)
  }, [load])

  const handleSelectPlan = async (plan: BillingPlanView) => {
    setBusyPlanId(plan.id)
    setFeedback(null)
    try {
      const res = await requestBillingCheckout(plan.id, cycle)
      setFeedback({ ok: res.ok, text: res.message })
      if (res.checkout_url) {
        window.open(res.checkout_url, '_blank', 'noopener,noreferrer')
      }
      await load(true)
    } catch (caught) {
      setFeedback({
        ok: false,
        text: caught instanceof Error ? caught.message : String(caught),
      })
    } finally {
      setBusyPlanId(null)
    }
  }

  const billing = status?.billing
  const ent = status?.entitlement
  const isFreeAll = (billing?.billing_mode ?? 'free_all') === 'free_all'
  const isSubscription = billing?.billing_mode === 'subscription'

  return (
    <section className="space-y-5" aria-label="个人版方案与订阅权益">
      {/* Current Mode & Account Summary */}
      <div className="rounded-xl border border-border bg-card p-5">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-1">
            <div className="flex flex-wrap items-center gap-2">
              <CreditCard size={16} className="text-emerald-600 dark:text-emerald-400" />
              <h2 className="text-sm font-semibold text-foreground">
                {status?.edition === 'enterprise' ? 'Astmora 企业私有化版' : 'Astmora 个人 SaaS 版'}
              </h2>
              {isFreeAll ? (
                <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/12 px-2.5 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
                  <Sparkles size={11} />
                  当前全免费开放
                </span>
              ) : (
                <span className="inline-flex items-center gap-1 rounded-full bg-amber-500/12 px-2.5 py-0.5 text-[11px] font-medium text-amber-700 dark:text-amber-300">
                  订阅模式 · {ent?.effective_plan_name || '个人免费版'}
                </span>
              )}
              {status?.signature_verified && (
                <span className="inline-flex items-center gap-1 rounded-full border border-border bg-muted/50 px-2 py-0.5 text-[10.5px] text-muted-foreground">
                  <ShieldCheck size={11} className="text-emerald-500" />
                  Ed25519 已验签
                </span>
              )}
              {status?.offline_grace_active && (
                <span className="inline-flex items-center gap-1 rounded-full border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 text-[10.5px] text-amber-600 dark:text-amber-300">
                  <WifiOff size={11} />
                  离线宽限缓存
                </span>
              )}
            </div>
            <p className="text-xs text-muted-foreground">
              {isFreeAll
                ? `当前 Hub 处于全免费模式，所有已登录账号自动解锁「${ent?.effective_plan_name || '个人旗舰版'}」个人权益，零付费限制。`
                : `当前生效方案为「${ent?.effective_plan_name || '个人免费版'}」，配额实时与 ${status?.hub_url || 'Astmora Hub'} 同步。`}
            </p>
            {billing?.notice && (
              <p className="mt-1.5 rounded-lg border border-emerald-500/20 bg-emerald-500/8 px-3 py-1.5 text-xs text-emerald-700 dark:text-emerald-300">
                {billing.notice}
              </p>
            )}
          </div>
          <button
            type="button"
            disabled={loading}
            onClick={() => void load(true)}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border bg-background px-3 text-xs font-medium text-foreground hover:bg-muted/60 disabled:opacity-50"
          >
            {loading ? <Loader2 size={13} className="animate-spin" /> : <RefreshCw size={13} />}
            <span>刷新权益</span>
          </button>
        </div>

        {/* Live Usage Meters */}
        {ent && (
          <div className="mt-4 grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
            <QuotaMeter
              label="已绑定设备"
              current={ent.usage.active_devices}
              limit={ent.limits.max_devices}
              enforced={ent.billing_enforced}
            />
            <QuotaMeter
              label="协作群聊"
              current={ent.usage.owned_groups}
              limit={ent.limits.max_groups}
              enforced={ent.billing_enforced}
            />
            <QuotaMeter
              label="Mesh 分组"
              current={ent.usage.owned_mesh_groups}
              limit={ent.limits.max_mesh_groups}
              enforced={ent.billing_enforced}
            />
            <QuotaMeter
              label="公网域名路由"
              current={ent.usage.domain_routes}
              limit={ent.limits.max_domain_routes}
              enforced={ent.billing_enforced}
            />
          </div>
        )}

        {ent && (
          <div className="mt-3 flex flex-wrap items-center justify-between gap-2 border-t border-border pt-3 text-xs text-muted-foreground">
            <span className="inline-flex items-center gap-1.5">
              <Coins size={13} className="text-amber-500" />
              官方模型额度余额：
              <strong className="font-mono text-foreground">
                {ent.usage.credits_balance.toLocaleString()}
              </strong>
              <span className="text-[11px]">（近 30 天已用 {ent.usage.credits_used_30d.toLocaleString()}）</span>
            </span>
            {ent.subscription.current_period_end && (
              <span>
                订阅有效期至：{new Date(ent.subscription.current_period_end).toLocaleDateString('zh-CN')}
              </span>
            )}
          </div>
        )}

        {status?.error && !status.hub_reachable && (
          <p className="mt-3 rounded-lg bg-muted/50 px-3 py-2 text-xs text-muted-foreground">
            暂未连上 Hub（{status.error}）；本地工作台与 BYOK 模型继续正常可用。
          </p>
        )}

        {feedback && (
          <div
            className={`mt-3 rounded-lg border px-3 py-2 text-xs ${
              feedback.ok
                ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
                : 'border-amber-500/30 bg-amber-500/10 text-amber-700 dark:text-amber-300'
            }`}
          >
            {feedback.text}
          </div>
        )}
      </div>

      {/* Personal Plan Catalog */}
      {status && status.plans.length > 0 && (
        <div className="space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h3 className="text-sm font-medium text-foreground">个人版方案梯度</h3>
              <p className="text-xs text-muted-foreground">
                {isFreeAll
                  ? '全免费开放期以下套餐仅作权益参考；开启订阅模式后按所选方案生效。'
                  : '选择适合你设备数量与云端互联需求的个人版方案。'}
              </p>
            </div>
            <div className="inline-flex rounded-lg border border-border bg-muted/40 p-0.5 text-xs">
              <button
                type="button"
                onClick={() => setCycle('monthly')}
                className={`rounded-md px-2.5 py-1 font-medium transition-colors ${
                  cycle === 'monthly'
                    ? 'bg-background text-foreground shadow-xs'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                按月
              </button>
              <button
                type="button"
                onClick={() => setCycle('yearly')}
                className={`rounded-md px-2.5 py-1 font-medium transition-colors ${
                  cycle === 'yearly'
                    ? 'bg-background text-foreground shadow-xs'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                按年省 17%
              </button>
            </div>
          </div>

          <div className="grid grid-cols-1 gap-4 lg:grid-cols-3">
            {status.plans.map((plan) => {
              const isCurrent = ent?.effective_plan_id === plan.id
              const isAssigned = ent?.assigned_plan_id === plan.id
              const priceCents =
                cycle === 'yearly' ? plan.price_yearly_cents : plan.price_monthly_cents
              const unit = cycle === 'yearly' ? '/ 年' : '/ 月'
              return (
                <div
                  key={plan.id}
                  className={`flex flex-col justify-between rounded-xl border p-4 transition-colors ${
                    isCurrent
                      ? 'border-emerald-500/50 bg-emerald-500/[0.03]'
                      : 'border-border bg-card'
                  }`}
                >
                  <div>
                    <div className="flex items-center justify-between gap-2">
                      <h4 className="text-sm font-semibold text-foreground">{plan.name}</h4>
                      {isCurrent && (
                        <span className="rounded-full bg-emerald-500/15 px-2 py-0.5 text-[10.5px] font-medium text-emerald-700 dark:text-emerald-300">
                          {isFreeAll ? '当前已免费解锁' : '当前生效'}
                        </span>
                      )}
                    </div>
                    <p className="mt-1 min-h-[2rem] text-xs text-muted-foreground">
                      {plan.description}
                    </p>
                    <div className="mt-3 flex items-baseline gap-1">
                      <span className="font-mono text-2xl font-semibold text-foreground">
                        {isFreeAll ? '¥0' : formatCents(priceCents, plan.currency)}
                      </span>
                      <span className="text-xs text-muted-foreground">
                        {isFreeAll ? '限时全免费' : priceCents > 0 ? unit : '永久免费'}
                      </span>
                    </div>

                    <ul className="mt-4 space-y-1.5 border-t border-border pt-3 text-xs text-muted-foreground">
                      <li className="flex items-center gap-1.5">
                        <Check size={13} className="shrink-0 text-emerald-500" />
                        <span>
                          最多 {plan.limits.max_devices === 0 ? '不限' : plan.limits.max_devices} 台设备
                        </span>
                      </li>
                      <li className="flex items-center gap-1.5">
                        <Check size={13} className="shrink-0 text-emerald-500" />
                        <span>
                          {plan.limits.max_groups === 0 ? '不限' : plan.limits.max_groups} 协作群 ·{' '}
                          {plan.limits.max_domain_routes === 0 ? '不限' : plan.limits.max_domain_routes}{' '}
                          公网域名
                        </span>
                      </li>
                      {plan.limits.monthly_credits > 0 && (
                        <li className="flex items-center gap-1.5">
                          <Check size={13} className="shrink-0 text-emerald-500" />
                          <span>每月 {plan.limits.monthly_credits.toLocaleString()} 官方模型额度</span>
                        </li>
                      )}
                      {plan.features.map((feat) => (
                        <li key={feat} className="flex items-center gap-1.5">
                          <Check size={13} className="shrink-0 text-emerald-500" />
                          <span>{FEATURE_LABELS[feat] ?? feat}</span>
                        </li>
                      ))}
                    </ul>
                  </div>

                  <div className="mt-4 pt-2">
                    <button
                      type="button"
                      disabled={isFreeAll || (isSubscription && isAssigned) || busyPlanId !== null}
                      onClick={() => void handleSelectPlan(plan)}
                      className={`inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-lg text-xs font-medium transition-colors ${
                        isFreeAll || (isSubscription && isAssigned)
                          ? 'border border-border bg-muted/40 text-muted-foreground'
                          : 'bg-emerald-600 text-white hover:bg-emerald-700 disabled:opacity-50'
                      }`}
                    >
                      {busyPlanId === plan.id && <Loader2 size={13} className="animate-spin" />}
                      <span>
                        {isFreeAll
                          ? '全免费期已自动开放'
                          : isAssigned
                            ? '当前方案'
                            : priceCents === 0
                              ? '切换至免费版'
                              : `升级至 ${plan.name}`}
                      </span>
                    </button>
                  </div>
                </div>
              )
            })}
          </div>
        </div>
      )}
    </section>
  )
}
