import {
  Activity,
  AlertTriangle,
  ArrowRight,
  Cpu,
  Globe,
  KeyRound,
  MonitorPlay,
  Network,
  Radio,
  ShieldCheck,
  Sparkles,
  Store,
  Trash2,
  Users,
} from 'lucide-react'

import {
  fmtTime,
  relTime,
  shortId,
  type AdminOverview,
  type AdminRelay,
  type HubNetConfig,
} from '../api'
import { Badge, CopyPill, EmptyState } from './ui'

function ratioPct(part: number, total: number): number {
  if (total <= 0) return 0
  return Math.min(100, Math.max(0, Math.round((part / total) * 100)))
}

export function OverviewPanel({
  overview,
  relaysCount,
  domainRoutesCount,
  onNavigate,
  onCopy,
  onUpdateHubNet,
  onEditHubNetSuffix,
}: {
  overview: AdminOverview | null
  relaysCount: number
  domainRoutesCount: number
  onNavigate: (tab: string) => void
  onCopy?: (label: string, val: string) => void
  onUpdateHubNet: (next: HubNetConfig) => void
  onEditHubNetSuffix: (current: HubNetConfig) => void
}) {
  const s = overview?.stats
  const h = overview?.hub
  const providers = h?.auth_providers
  const hubnet: HubNetConfig = h?.hubnet ?? {
    enabled: false,
    domain_suffix: 'mora',
    allow_self_claim_domain: true,
  }

  const pendingReviews =
    (s?.pending_market_apps ?? 0) + (s?.pending_store_packages ?? 0)
  const effectiveRelays = Math.max(relaysCount, (s?.edge_relays_total ?? 0) + 1)
  const effectiveRoutes = s?.domain_routes_total ?? domainRoutesCount
  const deviceOnlinePct = ratioPct(s?.online_devices ?? 0, s?.total_devices ?? 0)
  const exitOnlinePct = ratioPct(s?.exit_nodes_online ?? 0, s?.exit_nodes_total ?? 0)
  const relayOnlinePct = ratioPct(s?.total_relays_online ?? 1, effectiveRelays)

  const publicUrlIsInsecureIp =
    Boolean(h?.public_hub_url) &&
    /^http:\/\/\d{1,3}(?:\.\d{1,3}){3}(?::\d+)?/.test(h?.public_hub_url || '') &&
    !h?.public_hub_url?.startsWith('http://127.')

  const metrics = [
    {
      label: '在线设备',
      value: `${s?.online_devices ?? 0}`,
      total: `/ ${s?.total_devices ?? 0}`,
      sub: `在线率 ${deviceOnlinePct}% · 已吊销 ${s?.revoked_devices ?? 0} 台`,
      barPct: deviceOnlinePct,
      barColor: 'bg-emerald-500',
      icon: Cpu,
      accent: 'text-emerald-500',
      tab: 'devices',
    },
    {
      label: '在线中继池',
      value: `${s?.total_relays_online ?? 1}`,
      total: `/ ${effectiveRelays} 节点`,
      sub: `内置 1 · 边缘 ${s?.edge_relays_online ?? 0}/${s?.edge_relays_total ?? 0}`,
      barPct: relayOnlinePct,
      barColor: 'bg-sky-500',
      icon: Radio,
      accent: 'text-sky-500',
      tab: 'relays',
    },
    {
      label: '可用出口节点',
      value: `${s?.exit_nodes_online ?? 0}`,
      total: `/ ${s?.exit_nodes_total ?? 0}`,
      sub: '仅限同账号或同分组使用',
      barPct: exitOnlinePct,
      barColor: 'bg-violet-500',
      icon: Globe,
      accent: 'text-violet-500',
      tab: 'devices',
    },
    {
      label: '注册账号',
      value: `${s?.registered_accounts ?? 0}`,
      total: `账号`,
      sub: `总主体 ${s?.total_accounts ?? 0} · 付费 ${s?.paid_accounts ?? 0} · 禁用 ${s?.disabled_accounts ?? 0}`,
      icon: Users,
      accent: 'text-fg',
      tab: 'accounts',
    },
    {
      label: 'Mesh 分组 & 路由',
      value: `${s?.total_groups ?? 0}`,
      total: `分组`,
      sub: `公网域名路由 ${s?.domain_routes_enabled ?? effectiveRoutes}/${effectiveRoutes} 条启用`,
      icon: Network,
      accent: 'text-fg',
      tab: 'groups',
    },
    {
      label: 'AI 网关 & 远控',
      value: `${s?.gateway_upstreams_count ?? 0}`,
      total: `渠道 · ${s?.gateway_models_count ?? 0} 模型`,
      sub: `活跃远控会话 ${s?.active_control_sessions ?? 0} · 心跳 TTL ${h?.addr_ttl_secs ?? 300}s`,
      icon: Sparkles,
      accent: 'text-amber-500',
      tab: 'gateway',
    },
  ]

  return (
    <div className="space-y-6">
      {/* Contextual Action Alerts */}
      {(pendingReviews > 0 || publicUrlIsInsecureIp) && (
        <div className="space-y-2.5">
          {pendingReviews > 0 && (
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-amber-500/30 bg-amber-500/8 px-4 py-3 text-xs">
              <div className="flex items-center gap-2.5 text-amber-700 dark:text-amber-300">
                <Store className="size-4 shrink-0" />
                <span>
                  开放平台有 <strong>{pendingReviews}</strong> 项待审核申请（本地应用包{' '}
                  {s?.pending_store_packages ?? 0} · 在线应用 {s?.pending_market_apps ?? 0}
                  ），等待管理员审核上架。
                </span>
              </div>
              <button
                type="button"
                onClick={() => onNavigate('market_apps')}
                className="inline-flex h-7 items-center gap-1 rounded-full bg-amber-500 px-3 text-[11px] font-semibold text-white transition-opacity hover:opacity-90"
              >
                <span>前往审核</span>
                <ArrowRight className="size-3" />
              </button>
            </div>
          )}

          {publicUrlIsInsecureIp && (
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-rose-500/30 bg-rose-500/8 px-4 py-3 text-xs text-rose-700 dark:text-rose-300">
              <div className="flex items-center gap-2.5">
                <AlertTriangle className="size-4 shrink-0" />
                <span>
                  配置提醒：<code className="font-mono">ASTMORA_HUB_PUBLIC_URL</code> 当前为明文 IP（
                  <code className="font-mono">{h?.public_hub_url}</code>
                  ），建议改为 HTTPS 正式域名（如{' '}
                  <code className="font-mono">https://{window.location.host}</code>
                  ）以启用 WebCodecs 硬件远控与剪贴板安全上下文。
                </span>
              </div>
            </div>
          )}
        </div>
      )}

      {/* KPI Metric Grid */}
      <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2 xl:grid-cols-3">
        {metrics.map((m) => {
          const Icon = m.icon
          return (
            <button
              key={m.label}
              type="button"
              onClick={() => onNavigate(m.tab)}
              className="surface-card surface-card-interactive group p-5 text-left"
            >
              <div className="flex items-center justify-between">
                <span className="text-xs font-medium text-fg-secondary">{m.label}</span>
                <div className="flex size-8 items-center justify-center rounded-xl border border-line bg-subtle text-fg-muted transition-colors group-hover:border-line-strong group-hover:text-fg">
                  <Icon className="size-4" />
                </div>
              </div>
              <div className="mt-3 flex items-baseline gap-1.5">
                <span className={`text-3xl font-semibold tracking-tight tabular-nums ${m.accent}`}>
                  {m.value}
                </span>
                <span className="text-xs text-fg-muted">{m.total}</span>
              </div>
              {typeof m.barPct === 'number' && (
                <div className="mt-2.5 h-1 w-full overflow-hidden rounded-full bg-subtle">
                  <div
                    className={`h-full rounded-full transition-all duration-500 ${m.barColor}`}
                    style={{ width: `${m.barPct}%` }}
                  />
                </div>
              )}
              <div className="mt-2 flex items-center justify-between gap-2 text-[11.5px] text-fg-muted">
                <span className="truncate">{m.sub}</span>
                <ArrowRight className="size-3 shrink-0 opacity-0 transition-all group-hover:translate-x-0.5 group-hover:opacity-100" />
              </div>
            </button>
          )
        })}
      </div>

      {/* Infrastructure & Auth Status */}
      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
        <div className="surface-card p-5">
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-2">
              <ShieldCheck className="size-4 text-brand" />
              <h2 className="text-sm font-semibold text-fg">账号与认证方式状态</h2>
            </div>
            <Badge tone={h?.allow_register ? 'jade' : 'amber'}>
              {h?.allow_register ? '开放注册' : '关闭公开注册'}
            </Badge>
          </div>
          <p className="mt-1.5 text-xs text-fg-secondary">
            客户端默认接入本 Hub 进行账号注册与登录，登录后自动加入个人专属加密组网。
          </p>
          <div className="mt-4 grid grid-cols-2 gap-2.5">
            {[
              { label: '密码登录', enabled: providers?.password ?? true, env: '内置启用' },
              {
                label: '邮箱验证码',
                enabled: providers?.email_code ?? false,
                env: 'SMTP / Resend',
              },
              {
                label: 'Google OAuth',
                enabled: providers?.google ?? false,
                env: 'GOOGLE_CLIENT_ID',
              },
              {
                label: 'GitHub OAuth',
                enabled: providers?.github ?? false,
                env: 'GITHUB_CLIENT_ID',
              },
            ].map((item) => (
              <div
                key={item.label}
                className="flex items-center justify-between rounded-xl border border-line bg-subtle/60 px-3 py-2.5"
              >
                <div className="min-w-0">
                  <div className="text-xs font-medium text-fg">{item.label}</div>
                  <div className="truncate font-mono text-[10.5px] text-fg-muted">{item.env}</div>
                </div>
                <Badge tone={item.enabled ? 'jade' : 'neutral'} dot={item.enabled ? 'on' : 'off'}>
                  {item.enabled ? '已启用' : '未配置'}
                </Badge>
              </div>
            ))}
          </div>
        </div>

        <div className="surface-card p-5">
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-2">
              <Activity className="size-4 text-sky-500" />
              <h2 className="text-sm font-semibold text-fg">Hub 控制面与中继端点</h2>
            </div>
            <Badge tone="sky">{effectiveRelays} 个中继</Badge>
          </div>
          <p className="mt-1.5 text-xs text-fg-secondary">
            内置 iroh-relay 与 QUIC Address Discovery（QAD）提供 NAT 打洞探测与中继兜底。
          </p>
          <dl className="mt-4 space-y-2 text-xs">
            <div className="flex items-center justify-between gap-3 rounded-xl border border-line bg-subtle/60 px-3 py-2">
              <dt className="shrink-0 text-fg-secondary">Public Hub URL</dt>
              <dd className="min-w-0">
                <CopyPill
                  value={h?.public_hub_url || window.location.origin}
                  onCopied={(v) => onCopy?.('Public Hub URL', v)}
                />
              </dd>
            </div>
            <div className="flex items-center justify-between gap-3 rounded-xl border border-line bg-subtle/60 px-3 py-2">
              <dt className="shrink-0 text-fg-secondary">内置 Relay URL</dt>
              <dd className="min-w-0">
                {h?.relay_url ? (
                  <CopyPill
                    value={h.relay_url}
                    onCopied={(v) => onCopy?.('内置 Relay URL', v)}
                  />
                ) : (
                  <span className="font-mono text-fg-muted">-</span>
                )}
              </dd>
            </div>
            <div className="flex items-center justify-between gap-3 rounded-xl border border-line bg-subtle/60 px-3 py-2">
              <dt className="shrink-0 text-fg-secondary">泛域名基础域</dt>
              <dd className="font-mono text-fg">*.{h?.public_domain_base || 'astmora.ai'}</dd>
            </div>
            <div className="flex items-center justify-between gap-3 rounded-xl border border-line bg-subtle/60 px-3 py-2">
              <dt className="flex items-center gap-1.5 text-fg-secondary">
                <KeyRound className="size-3.5 text-fg-muted" />
                <span>QAD UDP 端口</span>
              </dt>
              <dd className="font-mono text-fg">
                {h?.relay_quic_port ? `UDP ${h.relay_quic_port}` : '未启用'}
              </dd>
            </div>
          </dl>
        </div>
      </div>

      {/* HubNet (Global Private Network) Card */}
      <div className="surface-card p-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <Network className="size-4 text-brand" />
            <h2 className="text-sm font-semibold text-fg">全局私网（HubNet）与私网泛域名</h2>
            <Badge tone={hubnet.enabled ? 'jade' : 'neutral'} dot={hubnet.enabled ? 'on' : 'off'}>
              {hubnet.enabled ? '已开启' : '未开启'}
            </Badge>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              onClick={() => onEditHubNetSuffix(hubnet)}
              className="inline-flex h-8 items-center gap-1.5 rounded-xl border border-line bg-subtle px-3 text-xs font-medium text-fg hover:border-line-strong"
            >
              <span>修改私网后缀（.{hubnet.domain_suffix}）</span>
            </button>
            <button
              type="button"
              onClick={() =>
                onUpdateHubNet({
                  ...hubnet,
                  allow_self_claim_domain: !hubnet.allow_self_claim_domain,
                })
              }
              className="inline-flex h-8 items-center gap-1.5 rounded-xl border border-line bg-subtle px-3 text-xs font-medium text-fg hover:border-line-strong"
            >
              <span>
                设备自助申域名：{hubnet.allow_self_claim_domain ? '允许' : '仅管理员'}
              </span>
            </button>
            <button
              type="button"
              onClick={() =>
                onUpdateHubNet({
                  ...hubnet,
                  enabled: !hubnet.enabled,
                })
              }
              className={`inline-flex h-8 items-center gap-1.5 rounded-xl px-3.5 text-xs font-semibold transition-colors ${
                hubnet.enabled
                  ? 'border border-amber-500/30 bg-amber-500/12 text-amber-700 hover:bg-amber-500/20 dark:text-amber-300'
                  : 'bg-brand text-white hover:opacity-95'
              }`}
            >
              <span>{hubnet.enabled ? '关闭全局私网' : '开启全局私网'}</span>
            </button>
          </div>
        </div>
        <p className="mt-2 text-xs leading-relaxed text-fg-secondary">
          开启后，本 Hub 下所有入网设备组成统一全局私网（设备即 IP，仅开放 L3 网络层穿透，严禁跨账号访问工作台、远程桌控与个人跳板）。
          设备申请的唯一域名支持真泛解析：全局私网 <code className="font-mono">*.&lt;设备&gt;.{hubnet.domain_suffix}</code>，个人私网（同账号） <code className="font-mono">*.&lt;设备&gt;.astmora</code>。
        </p>
      </div>

      {/* Quick Shortcuts Strip */}
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-line bg-subtle/40 px-4 py-3 text-xs">
        <div className="flex items-center gap-2 text-fg-secondary">
          <MonitorPlay className="size-4 text-brand" />
          <span>按</span>
          <span className="kbd-chip">⌘K</span>
          <span>或</span>
          <span className="kbd-chip">Ctrl+K</span>
          <span>随时全局检索模块、设备与账号。</span>
        </div>
        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={() => onNavigate('gateway')}
            className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-elevated px-2.5 text-[11px] font-medium text-fg hover:border-line-strong"
          >
            <Sparkles className="size-3 text-brand" />
            <span>管理 AI 网关</span>
          </button>
          <button
            type="button"
            onClick={() => onNavigate('sessions')}
            className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-elevated px-2.5 text-[11px] font-medium text-fg hover:border-line-strong"
          >
            <MonitorPlay className="size-3 text-sky-500" />
            <span>查看远控会话</span>
          </button>
        </div>
      </div>
    </div>
  )
}

export function RelaysPanel({
  relays,
  onCopy,
  onEvict,
}: {
  relays: AdminRelay[]
  onCopy: (label: string, val: string) => void
  onEvict: (relay: AdminRelay) => void
}) {
  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-xs text-fg-secondary">
          中继池负责全网打洞加速（global）或组内中继（group）；仅标记「出口」且同账号/同分组设备可用作公网出口。
        </p>
      </div>

      <div className="overflow-hidden rounded-2xl border border-line bg-elevated shadow-[var(--shadow-card)]">
        {relays.length === 0 ? (
          <EmptyState
            icon={<Radio className="size-5" />}
            title="暂无中继节点"
            description="使用 astmora-node --enable-relay 注册边缘中继后将自动显示在此处。"
          />
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full min-w-[820px] border-collapse text-left">
              <thead>
                <tr className="border-b border-line bg-subtle/50 text-[11px] font-medium text-fg-muted">
                  <th className="px-4 py-3">中继节点</th>
                  <th className="px-4 py-3">状态</th>
                  <th className="px-4 py-3">Relay URL</th>
                  <th className="px-4 py-3">QAD 端口</th>
                  <th className="px-4 py-3">范围</th>
                  <th className="px-4 py-3">区域</th>
                  <th className="px-4 py-3">能力</th>
                  <th className="px-4 py-3">有效期</th>
                  <th className="px-4 py-3 text-right">操作</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line text-xs">
                {relays.map((r) => (
                  <tr key={r.node_id} className="transition-colors hover:bg-subtle/35">
                    <td className="px-4 py-3">
                      <div className="font-medium text-fg">{r.name}</div>
                      <div className="mt-0.5 font-mono text-[11px] text-fg-muted">
                        {r.mesh_ip ? `${r.mesh_ip} · ` : ''}
                        {shortId(r.node_id)}
                      </div>
                    </td>
                    <td className="px-4 py-3">
                      {r.online ? (
                        <Badge tone="jade" dot="on">
                          在线
                        </Badge>
                      ) : (
                        <Badge tone="neutral" dot="off">
                          离线
                        </Badge>
                      )}
                    </td>
                    <td className="px-4 py-3">
                      <CopyPill
                        value={r.relay_url}
                        onCopied={(v) => onCopy('Relay URL', v)}
                      />
                    </td>
                    <td className="px-4 py-3 font-mono text-fg-secondary">
                      {r.quic_port ? `UDP ${r.quic_port}` : '-'}
                    </td>
                    <td className="px-4 py-3">
                      {r.scope === 'global' ? (
                        <Badge tone="sky">global 全局</Badge>
                      ) : (
                        <Badge tone="amber">group 组内</Badge>
                      )}
                    </td>
                    <td className="px-4 py-3">
                      <Badge tone="neutral">{r.region || '-'}</Badge>
                    </td>
                    <td className="px-4 py-3">
                      <div className="flex flex-wrap gap-1">
                        <Badge tone={r.is_builtin ? 'jade' : 'neutral'}>
                          {r.is_builtin ? 'Hub 内置' : '边缘中继'}
                        </Badge>
                        {r.advertise_exit && <Badge tone="violet">出口 Exit</Badge>}
                      </div>
                    </td>
                    <td className="px-4 py-3">
                      <div className="text-fg">{relTime(r.expires_at)}</div>
                      <div className="text-[11px] text-fg-muted">{fmtTime(r.updated_at)}</div>
                    </td>
                    <td className="px-4 py-3 text-right">
                      {r.is_builtin ? (
                        <span className="text-[11px] text-fg-muted">常驻内置</span>
                      ) : (
                        <button
                          type="button"
                          onClick={() => onEvict(r)}
                          className="inline-flex h-7 items-center gap-1 rounded-lg border border-rose-500/25 bg-rose-500/10 px-2.5 text-[11px] font-medium text-rose-600 transition-colors hover:bg-rose-500/20 dark:text-rose-300"
                        >
                          <Trash2 className="size-3" />
                          <span>移出</span>
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  )
}
