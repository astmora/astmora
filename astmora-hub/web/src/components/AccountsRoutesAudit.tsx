import {
  Ban,
  CheckCircle2,
  ExternalLink,
  FileText,
  Globe,
  Mail,
  MonitorPlay,
  Power,
  Search,
  Trash2,
  Users,
  XCircle,
} from 'lucide-react'
import { useMemo, useState } from 'react'

import {
  fmtTime,
  relTime,
  shortId,
  type AdminAccount,
  type AdminAuditLog,
  type AdminControlSession,
  type AdminDomainRoute,
  type BillingPlan,
} from '../api'
import { Badge, CopyPill, EmptyState } from './ui'

type AccountFilter = 'password' | 'anonymous' | 'all' | 'disabled'

export function AccountsPanel({
  accounts,
  plans = [],
  onSetPlan,
  onToggleDisable,
}: {
  accounts: AdminAccount[]
  plans?: BillingPlan[]
  onSetPlan?: (account: AdminAccount, planId: string) => void
  onToggleDisable: (account: AdminAccount, disabled: boolean) => void
}) {
  const [filter, setFilter] = useState<AccountFilter>('password')
  const [query, setQuery] = useState('')

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    return accounts.filter((a) => {
      if (filter === 'password' && a.auth_kind !== 'password') return false
      if (filter === 'anonymous' && a.auth_kind === 'password') return false
      if (filter === 'disabled' && !a.disabled_at) return false
      if (q) {
        const hay = [a.handle, a.email, a.display_name, a.id, a.auth_kind]
          .join(' ')
          .toLowerCase()
        if (!hay.includes(q)) return false
      }
      return true
    })
  }, [accounts, filter, query])

  const chips: Array<{ id: AccountFilter; label: string }> = [
    { id: 'password', label: '注册账号' },
    { id: 'anonymous', label: '历史匿名主体' },
    { id: 'all', label: '全部' },
    { id: 'disabled', label: '已禁用' },
  ]

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap gap-1.5">
          {chips.map((c) => (
            <button
              key={c.id}
              type="button"
              onClick={() => setFilter(c.id)}
              className={`h-8 rounded-full border px-3 text-xs font-medium transition-colors ${
                filter === c.id
                  ? 'border-brand/40 bg-emerald-500/12 text-brand-text'
                  : 'border-line bg-elevated text-fg-secondary hover:border-line-strong hover:text-fg'
              }`}
            >
              {c.label}
            </button>
          ))}
        </div>
        <div className="relative">
          <Search className="pointer-events-none absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-fg-muted" />
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="搜索用户名 / 邮箱 / 账号 ID…"
            className="h-8 w-64 rounded-xl border border-line bg-elevated pr-3 pl-8 text-xs text-fg outline-none focus:border-brand"
          />
        </div>
      </div>

      <div className="overflow-hidden rounded-2xl border border-line bg-elevated shadow-[var(--shadow-card)]">
        {filtered.length === 0 ? (
          <EmptyState
            icon={<Users className="size-5" />}
            title="没有匹配的账号"
            description="当用户通过邮箱验证码、注册页或 Google / GitHub 登录后将自动出现在此处。"
          />
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full min-w-[780px] border-collapse text-left">
              <thead>
                <tr className="border-b border-line bg-subtle/50 text-[11px] font-medium text-fg-muted">
                  <th className="px-4 py-3">账号 / 邮箱</th>
                  <th className="px-4 py-3">类型</th>
                  <th className="px-4 py-3">订阅套餐</th>
                  <th className="px-4 py-3">状态</th>
                  <th className="px-4 py-3">设备（在线 / 总计）</th>
                  <th className="px-4 py-3">默认分组 ID</th>
                  <th className="px-4 py-3">注册时间</th>
                  <th className="px-4 py-3 text-right">操作</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line text-xs">
                {filtered.map((a) => (
                  <tr key={a.id} className="transition-colors hover:bg-subtle/35">
                    <td className="px-4 py-3">
                      <div className="font-medium text-fg">
                        @{a.handle}
                        {a.display_name && a.display_name !== a.handle && (
                          <span className="ml-1.5 text-[11px] font-normal text-fg-muted">
                            ({a.display_name})
                          </span>
                        )}
                      </div>
                      <div className="mt-0.5 flex flex-wrap items-center gap-2 text-[11px] text-fg-muted">
                        {a.email && (
                          <span className="inline-flex items-center gap-1 text-fg-secondary">
                            <Mail className="size-3" />
                            {a.email}
                          </span>
                        )}
                        <span className="font-mono">{a.id}</span>
                      </div>
                    </td>
                    <td className="px-4 py-3">
                      {a.auth_kind === 'password' ? (
                        <Badge tone="jade">正式账号</Badge>
                      ) : (
                        <Badge tone="neutral">匿名主体</Badge>
                      )}
                    </td>
                    <td className="px-4 py-3">
                      {onSetPlan && plans.length > 0 ? (
                        <select
                          value={a.plan_id || 'free'}
                          onChange={(e) => onSetPlan(a, e.target.value)}
                          className="h-7 rounded-lg border border-line bg-bg px-2 text-[11px] font-medium text-fg outline-none focus:border-brand"
                        >
                          {plans.map((p) => (
                            <option key={p.id} value={p.id}>
                              {p.name}
                            </option>
                          ))}
                        </select>
                      ) : (
                        <Badge tone={a.plan_id && a.plan_id !== 'free' ? 'amber' : 'neutral'}>
                          {a.plan_id || 'free'}
                        </Badge>
                      )}
                      {typeof a.credits_balance === 'number' && a.credits_balance !== 0 && (
                        <div className="mt-0.5 font-mono text-[10.5px] text-fg-muted">
                          额度 {a.credits_balance.toLocaleString()}
                        </div>
                      )}
                    </td>
                    <td className="px-4 py-3">
                      {a.disabled_at ? (
                        <Badge tone="rose" dot="danger">
                          已禁用
                        </Badge>
                      ) : (
                        <Badge tone="jade" dot="on">
                          正常
                        </Badge>
                      )}
                    </td>
                    <td className="px-4 py-3 font-mono text-fg">
                      {a.online_device_count} / {a.device_count}
                    </td>
                    <td className="px-4 py-3 font-mono text-[11px] text-fg-muted">
                      {a.default_group_id || '-'}
                    </td>
                    <td className="px-4 py-3 text-fg-muted">{fmtTime(a.created_at)}</td>
                    <td className="px-4 py-3 text-right">
                      {a.disabled_at ? (
                        <button
                          type="button"
                          onClick={() => onToggleDisable(a, false)}
                          className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-subtle px-2.5 text-[11px] font-medium text-fg hover:border-line-strong"
                        >
                          <CheckCircle2 className="size-3 text-emerald-500" />
                          <span>重新启用</span>
                        </button>
                      ) : (
                        <button
                          type="button"
                          onClick={() => onToggleDisable(a, true)}
                          className="inline-flex h-7 items-center gap-1 rounded-lg border border-rose-500/25 bg-rose-500/10 px-2.5 text-[11px] font-medium text-rose-600 hover:bg-rose-500/20 dark:text-rose-300"
                        >
                          <Ban className="size-3" />
                          <span>禁用</span>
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

export function DomainRoutesPanel({
  routes,
  domainBase,
  onCopy,
  onToggleEnabled,
  onDelete,
}: {
  routes: AdminDomainRoute[]
  domainBase: string
  onCopy: (label: string, value: string) => void
  onToggleEnabled: (route: AdminDomainRoute) => void
  onDelete: (route: AdminDomainRoute) => void
}) {
  return (
    <div className="space-y-4">
      <p className="text-xs text-fg-secondary">
        管理泛域名公网入口路由（<span className="font-mono text-fg">*.{domainBase}</span>
        ），由 Edge Ingress 通过加密 Mesh 隧道回源至目标设备端口。
      </p>

      <div className="overflow-hidden rounded-2xl border border-line bg-elevated shadow-[var(--shadow-card)]">
        {routes.length === 0 ? (
          <EmptyState
            icon={<Globe className="size-5" />}
            title="暂无公网域名路由"
            description={`在客户端或 CLI 创建 <slug>.${domainBase} 域名映射后将展示在此处。`}
          />
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full min-w-[780px] border-collapse text-left">
              <thead>
                <tr className="border-b border-line bg-subtle/50 text-[11px] font-medium text-fg-muted">
                  <th className="px-4 py-3">公网域名</th>
                  <th className="px-4 py-3">状态</th>
                  <th className="px-4 py-3">目标设备</th>
                  <th className="px-4 py-3">回源目标</th>
                  <th className="px-4 py-3">更新时间</th>
                  <th className="px-4 py-3 text-right">操作</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line text-xs">
                {routes.map((r) => (
                  <tr key={r.id} className="transition-colors hover:bg-subtle/35">
                    <td className="px-4 py-3">
                      <div className="flex items-center gap-2">
                        <CopyPill
                          value={`https://${r.fqdn}`}
                          display={r.fqdn}
                          accent
                          onCopied={(v) => onCopy('域名地址', v)}
                        />
                        <a
                          href={`https://${r.fqdn}`}
                          target="_blank"
                          rel="noreferrer"
                          className="text-fg-muted hover:text-fg"
                          title="在新标签页访问"
                        >
                          <ExternalLink className="size-3.5" />
                        </a>
                      </div>
                    </td>
                    <td className="px-4 py-3">
                      {r.enabled ? (
                        <Badge tone="jade" dot="on">
                          已启用
                        </Badge>
                      ) : (
                        <Badge tone="neutral" dot="off">
                          已暂停
                        </Badge>
                      )}
                    </td>
                    <td className="px-4 py-3">
                      <div className="font-medium text-fg">{r.node_name || shortId(r.node_id)}</div>
                      <div className="font-mono text-[11px] text-fg-muted">{shortId(r.node_id)}</div>
                    </td>
                    <td className="px-4 py-3 font-mono text-fg-secondary">
                      {r.target_kind} · {r.target_host || '127.0.0.1'}:{r.target_port}
                    </td>
                    <td className="px-4 py-3 text-fg-muted">{fmtTime(r.updated_at)}</td>
                    <td className="px-4 py-3">
                      <div className="flex justify-end gap-1.5">
                        <button
                          type="button"
                          onClick={() => onToggleEnabled(r)}
                          className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-subtle px-2.5 text-[11px] font-medium text-fg hover:border-line-strong"
                        >
                          <Power className="size-3" />
                          <span>{r.enabled ? '暂停' : '启用'}</span>
                        </button>
                        <button
                          type="button"
                          onClick={() => onDelete(r)}
                          className="inline-flex h-7 items-center gap-1 rounded-lg border border-rose-500/25 bg-rose-500/10 px-2 text-[11px] font-medium text-rose-600 hover:bg-rose-500/20 dark:text-rose-300"
                        >
                          <Trash2 className="size-3" />
                        </button>
                      </div>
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

export function SessionsPanel({
  sessions,
  onRevoke,
}: {
  sessions: AdminControlSession[]
  onRevoke: (session: AdminControlSession) => void
}) {
  return (
    <div className="space-y-4">
      <p className="text-xs text-fg-secondary">
        展示通过独立远控邀请码建立的远控会话，支持随时强制断开并实时踢出控制端。
      </p>

      <div className="overflow-hidden rounded-2xl border border-line bg-elevated shadow-[var(--shadow-card)]">
        {sessions.length === 0 ? (
          <EmptyState
            icon={<MonitorPlay className="size-5" />}
            title="暂无独立远控会话"
            description="使用 9 位远控邀请码发起远程控制后将实时展示在此处。"
          />
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full min-w-[780px] border-collapse text-left">
              <thead>
                <tr className="border-b border-line bg-subtle/50 text-[11px] font-medium text-fg-muted">
                  <th className="px-4 py-3">会话 ID</th>
                  <th className="px-4 py-3">被控主机</th>
                  <th className="px-4 py-3">控制端</th>
                  <th className="px-4 py-3">邀请类型</th>
                  <th className="px-4 py-3">状态</th>
                  <th className="px-4 py-3">创建 / 过期</th>
                  <th className="px-4 py-3 text-right">操作</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line text-xs">
                {sessions.map((s) => (
                  <tr key={s.id} className="transition-colors hover:bg-subtle/35">
                    <td className="px-4 py-3 font-mono text-fg-secondary">{shortId(s.id)}</td>
                    <td className="px-4 py-3">
                      <div className="font-medium text-fg">{s.host_name}</div>
                      <div className="font-mono text-[11px] text-fg-muted">
                        {shortId(s.host_node_id)}
                      </div>
                    </td>
                    <td className="px-4 py-3">
                      <div className="font-medium text-fg">{s.controller_name}</div>
                      <div className="font-mono text-[11px] text-fg-muted">
                        {shortId(s.controller_node_id)}
                      </div>
                    </td>
                    <td className="px-4 py-3">
                      <Badge tone="sky">{s.invite_kind}</Badge>
                    </td>
                    <td className="px-4 py-3">
                      {s.status === 'active' ? (
                        <Badge tone="jade" dot="on">
                          活跃
                        </Badge>
                      ) : (
                        <Badge tone="neutral">{s.status}</Badge>
                      )}
                    </td>
                    <td className="px-4 py-3 text-fg-muted">
                      <div>{fmtTime(s.created_at)}</div>
                      <div className="text-[11px]">{relTime(s.expires_at)}</div>
                    </td>
                    <td className="px-4 py-3 text-right">
                      {s.status === 'active' ? (
                        <button
                          type="button"
                          onClick={() => onRevoke(s)}
                          className="inline-flex h-7 items-center gap-1 rounded-lg border border-rose-500/25 bg-rose-500/10 px-2.5 text-[11px] font-medium text-rose-600 hover:bg-rose-500/20 dark:text-rose-300"
                        >
                          <XCircle className="size-3" />
                          <span>强制断开</span>
                        </button>
                      ) : (
                        <span className="text-fg-muted">-</span>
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

export function AuditPanel({ logs }: { logs: AdminAuditLog[] }) {
  const [query, setQuery] = useState('')

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return logs
    return logs.filter((l) =>
      [l.action, l.actor_name, l.actor_node_id, l.target, l.detail_json]
        .join(' ')
        .toLowerCase()
        .includes(q),
    )
  }, [logs, query])

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="text-xs text-fg-secondary">
          展示最近 100 条控制面审计记录（注册、吊销、中继变更、管理操作等）。
        </p>
        <div className="relative">
          <Search className="pointer-events-none absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-fg-muted" />
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="过滤动作 / 目标 / 详情…"
            className="h-8 w-60 rounded-xl border border-line bg-elevated pr-3 pl-8 text-xs text-fg outline-none focus:border-brand"
          />
        </div>
      </div>

      <div className="overflow-hidden rounded-2xl border border-line bg-elevated shadow-[var(--shadow-card)]">
        {filtered.length === 0 ? (
          <EmptyState icon={<FileText className="size-5" />} title="暂无审计日志" />
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full min-w-[820px] border-collapse text-left">
              <thead>
                <tr className="border-b border-line bg-subtle/50 text-[11px] font-medium text-fg-muted">
                  <th className="px-4 py-3">ID</th>
                  <th className="px-4 py-3">时间</th>
                  <th className="px-4 py-3">动作</th>
                  <th className="px-4 py-3">操作主体</th>
                  <th className="px-4 py-3">目标</th>
                  <th className="px-4 py-3">详情</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line text-xs">
                {filtered.map((l) => {
                  const tone =
                    l.action.includes('revoke') ||
                    l.action.includes('delete') ||
                    l.action.includes('disable') ||
                    l.action.includes('evict')
                      ? 'rose'
                      : l.action.includes('admin')
                        ? 'amber'
                        : 'sky'
                  return (
                    <tr key={l.id} className="transition-colors hover:bg-subtle/35">
                      <td className="px-4 py-3 font-mono text-fg-muted">#{l.id}</td>
                      <td className="px-4 py-3 whitespace-nowrap text-fg-muted">
                        {fmtTime(l.created_at)}
                      </td>
                      <td className="px-4 py-3">
                        <Badge tone={tone}>{l.action}</Badge>
                      </td>
                      <td className="px-4 py-3">
                        {l.actor_name ? (
                          <span>
                            {l.actor_name}{' '}
                            <span className="font-mono text-[11px] text-fg-muted">
                              ({shortId(l.actor_node_id)})
                            </span>
                          </span>
                        ) : l.actor_node_id ? (
                          <span className="font-mono text-fg-secondary">
                            {shortId(l.actor_node_id)}
                          </span>
                        ) : (
                          <Badge tone="violet">Hub Admin</Badge>
                        )}
                      </td>
                      <td className="px-4 py-3 font-mono text-fg-secondary">
                        {shortId(l.target)}
                      </td>
                      <td
                        title={l.detail_json}
                        className="max-w-[320px] truncate px-4 py-3 font-mono text-[11px] text-fg-muted"
                      >
                        {l.detail_json}
                      </td>
                    </tr>
                  )
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  )
}
