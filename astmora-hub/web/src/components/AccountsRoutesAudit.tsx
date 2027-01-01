import {
  Ban,
  CheckCircle2,
  Code2,
  ExternalLink,
  FileText,
  Globe,
  Mail,
  MonitorPlay,
  Power,
  Search,
  Trash2,
  Users,
  X,
  XCircle,
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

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
import { Badge, CopyPill, EmptyState, PaginationBar } from './ui'

type AccountFilter = 'password' | 'anonymous' | 'all' | 'disabled'
const PAGE_SIZE = 25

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
  const [page, setPage] = useState(1)

  const counts = useMemo(
    () => ({
      password: accounts.filter((a) => a.auth_kind === 'password').length,
      anonymous: accounts.filter((a) => a.auth_kind !== 'password').length,
      all: accounts.length,
      disabled: accounts.filter((a) => Boolean(a.disabled_at)).length,
    }),
    [accounts],
  )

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

  useEffect(() => {
    setPage(1)
  }, [filter, query])

  const paged = useMemo(
    () => filtered.slice((page - 1) * PAGE_SIZE, page * PAGE_SIZE),
    [filtered, page],
  )

  const chips: Array<{ id: AccountFilter; label: string; count: number }> = [
    { id: 'password', label: '注册账号', count: counts.password },
    { id: 'anonymous', label: '历史匿名主体', count: counts.anonymous },
    { id: 'all', label: '全部', count: counts.all },
    { id: 'disabled', label: '已禁用', count: counts.disabled },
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
              className={`inline-flex h-8 items-center gap-1.5 rounded-full border px-3 text-xs font-medium transition-colors ${
                filter === c.id
                  ? 'border-brand/40 bg-emerald-500/12 text-brand-text'
                  : 'border-line bg-elevated text-fg-secondary hover:border-line-strong hover:text-fg'
              }`}
            >
              <span>{c.label}</span>
              <span className="font-mono text-[10.5px] opacity-75 tabular-nums">{c.count}</span>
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
          <>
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
                  {paged.map((a) => (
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
                      <td className="px-4 py-3 font-mono text-fg tabular-nums">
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
            <PaginationBar
              total={filtered.length}
              page={page}
              pageSize={PAGE_SIZE}
              onPageChange={setPage}
            />
          </>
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

type AuditCategory = 'all' | 'danger' | 'admin' | 'system'

function formatJsonPretty(raw: string): string {
  try {
    return JSON.stringify(JSON.parse(raw), null, 2)
  } catch {
    return raw
  }
}

export function AuditPanel({ logs }: { logs: AdminAuditLog[] }) {
  const [query, setQuery] = useState('')
  const [category, setCategory] = useState<AuditCategory>('all')
  const [selectedLog, setSelectedLog] = useState<AdminAuditLog | null>(null)

  useEffect(() => {
    if (!selectedLog) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setSelectedLog(null)
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [selectedLog])

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    return logs.filter((l) => {
      const isDanger =
        l.action.includes('revoke') ||
        l.action.includes('delete') ||
        l.action.includes('disable') ||
        l.action.includes('evict')
      const isAdmin = l.action.includes('admin')
      if (category === 'danger' && !isDanger) return false
      if (category === 'admin' && !isAdmin) return false
      if (category === 'system' && (isDanger || isAdmin)) return false
      if (!q) return true
      return [l.action, l.actor_name, l.actor_node_id, l.target, l.detail_json]
        .join(' ')
        .toLowerCase()
        .includes(q)
    })
  }, [logs, query, category])

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-1.5">
          {(
            [
              ['all', '全部记录'],
              ['admin', '管理操作'],
              ['danger', '高危 / 吊销'],
              ['system', '设备与常规'],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              onClick={() => setCategory(id)}
              className={`h-8 rounded-full border px-3 text-xs font-medium transition-colors ${
                category === id
                  ? 'border-brand/40 bg-emerald-500/12 text-brand-text'
                  : 'border-line bg-elevated text-fg-secondary hover:border-line-strong hover:text-fg'
              }`}
            >
              {label}
            </button>
          ))}
        </div>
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
          <EmptyState icon={<FileText className="size-5" />} title="暂无匹配的审计日志" />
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
                  <th className="px-4 py-3">详情（点击展开）</th>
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
                    <tr
                      key={l.id}
                      onClick={() => setSelectedLog(l)}
                      className="cursor-pointer transition-colors hover:bg-subtle/40"
                    >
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
                      <td className="max-w-[320px] px-4 py-3">
                        <div className="flex items-center gap-2">
                          <span className="truncate font-mono text-[11px] text-fg-muted">
                            {l.detail_json}
                          </span>
                          <Code2 className="size-3.5 shrink-0 text-fg-muted opacity-60" />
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

      {/* Audit Detail JSON Modal */}
      {selectedLog && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-xs"
          onClick={() => setSelectedLog(null)}
        >
          <div
            role="dialog"
            aria-modal="true"
            className="animate-modal-in w-full max-w-xl rounded-2xl border border-line-strong bg-elevated p-5 shadow-[var(--shadow-modal)]"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-start justify-between gap-3">
              <div>
                <div className="flex items-center gap-2">
                  <span className="font-mono text-xs text-fg-muted">#{selectedLog.id}</span>
                  <Badge tone="sky">{selectedLog.action}</Badge>
                </div>
                <p className="mt-1 text-xs text-fg-muted">{fmtTime(selectedLog.created_at)}</p>
              </div>
              <button
                type="button"
                onClick={() => setSelectedLog(null)}
                aria-label="关闭详情"
                className="rounded-lg p-1 text-fg-muted hover:bg-subtle hover:text-fg"
              >
                <X className="size-4" />
              </button>
            </div>

            <dl className="mt-4 grid grid-cols-1 gap-2 rounded-xl border border-line bg-bg/60 p-3 text-xs sm:grid-cols-2">
              <div>
                <dt className="text-[10.5px] text-fg-muted">操作主体</dt>
                <dd className="mt-0.5 font-mono text-fg">
                  {selectedLog.actor_name || selectedLog.actor_node_id || 'Hub Admin'}
                </dd>
              </div>
              <div>
                <dt className="text-[10.5px] text-fg-muted">目标对象</dt>
                <dd className="mt-0.5 break-all font-mono text-fg">{selectedLog.target}</dd>
              </div>
            </dl>

            <div className="mt-3 space-y-1.5">
              <div className="flex items-center justify-between">
                <span className="text-[11px] font-medium text-fg-secondary">事件详情 JSON</span>
                <CopyPill value={formatJsonPretty(selectedLog.detail_json)} display="复制 JSON" />
              </div>
              <pre className="max-h-72 overflow-auto rounded-xl border border-line bg-canvas p-3 font-mono text-[11.5px] leading-relaxed text-fg">
                {formatJsonPretty(selectedLog.detail_json)}
              </pre>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
