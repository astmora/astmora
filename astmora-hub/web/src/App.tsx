import {
  Cpu,
  CreditCard,
  FileText,
  Globe,
  LayoutDashboard,
  LogOut,
  Menu,
  MonitorPlay,
  Moon,
  Network,
  Radio,
  RefreshCw,
  Sun,
  Users,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useRef, useState } from 'react'

import {
  adminApi,
  HubApiError,
  type AdminAccount,
  type AdminAuditLog,
  type AdminControlSession,
  type AdminDevice,
  type AdminDomainRoute,
  type AdminMeshGroup,
  type AdminOverview,
  type AdminRelay,
  type BillingConfig,
  type BillingPlan,
  type EnterpriseLicenseStatus,
} from './api'
import {
  AccountsPanel,
  AuditPanel,
  DomainRoutesPanel,
  SessionsPanel,
} from './components/AccountsRoutesAudit'
import { BillingPanel } from './components/BillingPanel'
import { DevicesPanel, GroupsPanel } from './components/DevicesAndGroups'
import { LoginGate } from './components/LoginGate'
import { OverviewPanel, RelaysPanel } from './components/OverviewAndRelays'
import { AstmoraLogo, ConfirmDialog, InputDialog } from './components/ui'

const KEY_STORAGE = 'astmora_hub_admin_key_v1'
const THEME_STORAGE = 'astmora_hub_theme_v1'

type TabId =
  | 'overview'
  | 'billing'
  | 'relays'
  | 'devices'
  | 'groups'
  | 'domains'
  | 'accounts'
  | 'sessions'
  | 'audit'

type ConfirmState = {
  title: string
  description: string
  confirmLabel: string
  danger?: boolean
  run: () => Promise<void>
} | null

type InputState = {
  title: string
  description: string
  placeholder: string
  initialValue?: string
  confirmLabel: string
  run: (val: string) => Promise<void>
} | null

export function App() {
  const [dark, setDark] = useState<boolean>(() => {
    try {
      return localStorage.getItem(THEME_STORAGE) !== 'light'
    } catch {
      return true
    }
  })

  const [adminKey, setAdminKey] = useState<string>(() => {
    try {
      return sessionStorage.getItem(KEY_STORAGE) || localStorage.getItem(KEY_STORAGE) || ''
    } catch {
      return ''
    }
  })
  const [loginBusy, setLoginBusy] = useState(false)
  const [loginError, setLoginError] = useState('')

  const [tab, setTab] = useState<TabId>('overview')
  const [mobileNavOpen, setMobileNavOpen] = useState(false)
  const [autoRefresh, setAutoRefresh] = useState(true)
  const [refreshing, setRefreshing] = useState(false)
  const [lastSync, setLastSync] = useState('')

  const [overview, setOverview] = useState<AdminOverview | null>(null)
  const [relays, setRelays] = useState<AdminRelay[]>([])
  const [devices, setDevices] = useState<AdminDevice[]>([])
  const [groups, setGroups] = useState<AdminMeshGroup[]>([])
  const [accounts, setAccounts] = useState<AdminAccount[]>([])
  const [sessions, setSessions] = useState<AdminControlSession[]>([])
  const [logs, setLogs] = useState<AdminAuditLog[]>([])
  const [domainRoutes, setDomainRoutes] = useState<AdminDomainRoute[]>([])
  const [domainBase, setDomainBase] = useState('astmora.ai')
  const [billingConfig, setBillingConfig] = useState<BillingConfig | null>(null)
  const [billingPlans, setBillingPlans] = useState<BillingPlan[]>([])
  const [enterpriseLicense, setEnterpriseLicense] = useState<EnterpriseLicenseStatus | null>(null)

  const [confirmState, setConfirmState] = useState<ConfirmState>(null)
  const [inputState, setInputState] = useState<InputState>(null)
  const [modalBusy, setModalBusy] = useState(false)

  const [toast, setToast] = useState<{ msg: string; err: boolean } | null>(null)
  const toastTimer = useRef<number | null>(null)

  useEffect(() => {
    document.documentElement.classList.toggle('dark', dark)
    try {
      localStorage.setItem(THEME_STORAGE, dark ? 'dark' : 'light')
    } catch {
      // ignore storage errors
    }
  }, [dark])

  const showToast = useCallback((msg: string, err = false) => {
    setToast({ msg, err })
    if (toastTimer.current !== null) window.clearTimeout(toastTimer.current)
    toastTimer.current = window.setTimeout(() => setToast(null), 3200)
  }, [])

  const clearAuth = useCallback((reason = '') => {
    try {
      sessionStorage.removeItem(KEY_STORAGE)
      localStorage.removeItem(KEY_STORAGE)
    } catch {
      // ignore
    }
    setAdminKey('')
    setLoginError(reason)
  }, [])

  const loadAll = useCallback(
    async (keyToUse: string, silent = false) => {
      if (!keyToUse) return
      if (!silent) setRefreshing(true)
      try {
        const [ov, rl, dv, gr, ac, cs, au, dr, bl, el] = await Promise.all([
          adminApi<AdminOverview>(keyToUse, '/api/v1/admin/overview'),
          adminApi<{ relays: AdminRelay[] }>(keyToUse, '/api/v1/admin/relays'),
          adminApi<{ devices: AdminDevice[] }>(keyToUse, '/api/v1/admin/devices'),
          adminApi<{ groups: AdminMeshGroup[] }>(keyToUse, '/api/v1/admin/mesh-groups'),
          adminApi<{ accounts: AdminAccount[] }>(keyToUse, '/api/v1/admin/accounts'),
          adminApi<{ sessions: AdminControlSession[] }>(
            keyToUse,
            '/api/v1/admin/control-sessions',
          ),
          adminApi<{ logs: AdminAuditLog[] }>(
            keyToUse,
            '/api/v1/admin/audit-logs?limit=100',
          ),
          adminApi<{ public_domain_base?: string; routes: AdminDomainRoute[] }>(
            keyToUse,
            '/api/v1/admin/domain-routes',
          ).catch(() => ({ public_domain_base: 'astmora.ai', routes: [] })),
          adminApi<{ billing: BillingConfig; plans: BillingPlan[] }>(
            keyToUse,
            '/api/v1/admin/billing/config',
          ).catch(() => ({ billing: null, plans: [] })),
          adminApi<EnterpriseLicenseStatus>(
            keyToUse,
            '/api/v1/admin/enterprise/license',
          ).catch(() => null),
        ])
        setOverview(ov)
        setRelays(rl.relays || [])
        setDevices(dv.devices || [])
        setGroups(gr.groups || [])
        setAccounts(ac.accounts || [])
        setSessions(cs.sessions || [])
        setLogs(au.logs || [])
        setDomainRoutes(dr.routes || [])
        if (dr.public_domain_base) setDomainBase(dr.public_domain_base)
        if (bl.billing) setBillingConfig(bl.billing)
        if (bl.plans) setBillingPlans(bl.plans)
        setEnterpriseLicense(el)
        setLastSync(new Date().toLocaleTimeString('zh-CN', { hour12: false }))
      } catch (caught) {
        if (caught instanceof HubApiError && (caught.status === 401 || caught.status === 403)) {
          clearAuth(caught.message)
          return
        }
        if (!silent) {
          showToast(
            `刷新失败：${caught instanceof Error ? caught.message : String(caught)}`,
            true,
          )
        }
      } finally {
        setRefreshing(false)
      }
    },
    [clearAuth, showToast],
  )

  useEffect(() => {
    if (!adminKey) return
    void loadAll(adminKey, false)
  }, [adminKey, loadAll])

  useEffect(() => {
    if (!adminKey || !autoRefresh) return
    const timer = window.setInterval(() => {
      void loadAll(adminKey, true)
    }, 15_000)
    return () => window.clearInterval(timer)
  }, [adminKey, autoRefresh, loadAll])

  const handleLogin = async (key: string, remember: boolean) => {
    setLoginBusy(true)
    setLoginError('')
    try {
      await adminApi<AdminOverview>(key, '/api/v1/admin/overview')
      try {
        sessionStorage.setItem(KEY_STORAGE, key)
        if (remember) localStorage.setItem(KEY_STORAGE, key)
        else localStorage.removeItem(KEY_STORAGE)
      } catch {
        // ignore
      }
      setAdminKey(key)
    } catch (caught) {
      setLoginError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setLoginBusy(false)
    }
  }

  const runAction = async (fn: () => Promise<void>) => {
    setModalBusy(true)
    try {
      await fn()
      setConfirmState(null)
      setInputState(null)
      await loadAll(adminKey, true)
    } catch (caught) {
      showToast(
        `操作失败：${caught instanceof Error ? caught.message : String(caught)}`,
        true,
      )
    } finally {
      setModalBusy(false)
    }
  }

  if (!adminKey) {
    return (
      <LoginGate
        error={loginError}
        busy={loginBusy}
        dark={dark}
        onToggleTheme={() => setDark((d) => !d)}
        onSubmit={(k, rem) => void handleLogin(k, rem)}
      />
    )
  }

  const navItems: Array<{
    id: TabId
    label: string
    icon: typeof LayoutDashboard
    count?: number
  }> = [
    { id: 'overview', label: '运行总览', icon: LayoutDashboard },
    { id: 'billing', label: '订阅与开关', icon: CreditCard },
    { id: 'relays', label: '中继与出口池', icon: Radio, count: relays.length },
    { id: 'devices', label: '设备与虚拟 IP', icon: Cpu, count: devices.length },
    { id: 'groups', label: 'Mesh 分组', icon: Network, count: groups.length },
    { id: 'domains', label: '公网域名路由', icon: Globe, count: domainRoutes.length },
    {
      id: 'accounts',
      label: '账号管理',
      icon: Users,
      count: accounts.filter((a) => a.auth_kind === 'password').length,
    },
    {
      id: 'sessions',
      label: '远控会话',
      icon: MonitorPlay,
      count: overview?.stats.active_control_sessions ?? sessions.length,
    },
    { id: 'audit', label: '审计日志', icon: FileText, count: logs.length },
  ]

  const currentNav = navItems.find((n) => n.id === tab) ?? navItems[0]

  const sidebarContent = (
    <div className="flex h-full flex-col">
      <div className="flex items-center justify-between gap-2 border-b border-line px-4 py-4">
        <div className="flex min-w-0 items-center gap-2.5">
          <div className="flex size-8 shrink-0 items-center justify-center rounded-xl border border-line-strong bg-subtle text-brand">
            <AstmoraLogo className="size-4" />
          </div>
          <div className="min-w-0">
            <div className="truncate text-sm font-semibold tracking-tight text-fg">
              Astmora Hub
            </div>
            <div className="truncate font-mono text-[10.5px] text-fg-muted">
              {overview?.hub.public_hub_url?.replace(/^https?:\/\//, '') ||
                window.location.host}
            </div>
          </div>
        </div>
        <button
          type="button"
          onClick={() => setMobileNavOpen(false)}
          className="rounded-lg p-1 text-fg-muted hover:bg-subtle hover:text-fg lg:hidden"
        >
          <X className="size-4" />
        </button>
      </div>

      <nav className="flex-1 space-y-1 overflow-y-auto px-3 py-3">
        {navItems.map((item) => {
          const Icon = item.icon
          const active = tab === item.id
          return (
            <button
              key={item.id}
              type="button"
              onClick={() => {
                setTab(item.id)
                setMobileNavOpen(false)
              }}
              className={`flex w-full items-center justify-between gap-2 rounded-xl px-3 py-2 text-left text-xs font-medium transition-colors ${
                active
                  ? 'bg-subtle text-fg ring-1 ring-line-strong'
                  : 'text-fg-secondary hover:bg-subtle/60 hover:text-fg'
              }`}
            >
              <span className="flex items-center gap-2.5">
                <Icon
                  className={`size-4 ${active ? 'text-brand' : 'text-fg-muted'}`}
                />
                <span>{item.label}</span>
              </span>
              {item.count !== undefined && (
                <span
                  className={`rounded-full px-2 py-0.5 font-mono text-[10.5px] tabular-nums ${
                    active ? 'bg-elevated text-fg' : 'bg-subtle text-fg-muted'
                  }`}
                >
                  {item.count}
                </span>
              )}
            </button>
          )
        })}
      </nav>

      <div className="space-y-2 border-t border-line p-3">
        <label className="flex cursor-pointer items-center justify-between rounded-xl border border-line bg-bg/60 px-3 py-2 text-[11.5px] text-fg-secondary select-none">
          <span>每 15 秒自动刷新</span>
          <input
            type="checkbox"
            checked={autoRefresh}
            onChange={(e) => setAutoRefresh(e.target.checked)}
            className="size-3.5 accent-emerald-500"
          />
        </label>
        <div className="flex items-center gap-1.5">
          <button
            type="button"
            onClick={() => setDark((d) => !d)}
            className="inline-flex h-8 flex-1 items-center justify-center gap-1.5 rounded-xl border border-line bg-bg/60 text-xs text-fg-secondary hover:border-line-strong hover:text-fg"
          >
            {dark ? <Sun className="size-3.5" /> : <Moon className="size-3.5" />}
            <span>{dark ? '浅色' : '深色'}</span>
          </button>
          <button
            type="button"
            onClick={() => clearAuth('')}
            className="inline-flex h-8 flex-1 items-center justify-center gap-1.5 rounded-xl border border-line bg-bg/60 text-xs text-fg-secondary hover:border-rose-500/30 hover:text-rose-500"
          >
            <LogOut className="size-3.5" />
            <span>退出</span>
          </button>
        </div>
      </div>
    </div>
  )

  return (
    <div className="flex min-h-screen bg-bg text-fg">
      {/* Desktop Sidebar */}
      <aside className="sticky top-0 hidden h-screen w-[244px] shrink-0 border-r border-line bg-elevated lg:block">
        {sidebarContent}
      </aside>

      {/* Mobile Drawer */}
      {mobileNavOpen && (
        <div
          className="fixed inset-0 z-40 bg-black/50 backdrop-blur-xs lg:hidden"
          onClick={() => setMobileNavOpen(false)}
        >
          <aside
            className="h-full w-[264px] border-r border-line bg-elevated"
            onClick={(e) => e.stopPropagation()}
          >
            {sidebarContent}
          </aside>
        </div>
      )}

      {/* Main Column */}
      <div className="flex min-w-0 flex-1 flex-col">
        <header className="sticky top-0 z-20 flex h-14 items-center justify-between gap-3 border-b border-line bg-[var(--bg-glass)] px-4 backdrop-blur-md sm:px-6">
          <div className="flex min-w-0 items-center gap-2.5">
            <button
              type="button"
              onClick={() => setMobileNavOpen(true)}
              aria-label="打开菜单"
              className="inline-flex size-8 items-center justify-center rounded-lg border border-line bg-elevated text-fg-secondary hover:text-fg lg:hidden"
            >
              <Menu className="size-4" />
            </button>
            <h1 className="truncate text-sm font-semibold text-fg">{currentNav.label}</h1>
            {lastSync && (
              <span className="hidden text-[11px] text-fg-muted sm:inline">
                · 同步于 {lastSync}
              </span>
            )}
          </div>

          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={refreshing}
              onClick={() => void loadAll(adminKey, false)}
              className="inline-flex h-8 items-center gap-1.5 rounded-xl border border-line bg-elevated px-3 text-xs font-medium text-fg transition-colors hover:border-line-strong hover:bg-subtle disabled:opacity-50"
            >
              <RefreshCw className={`size-3.5 ${refreshing ? 'animate-spin' : ''}`} />
              <span>刷新</span>
            </button>
          </div>
        </header>

        <main className="mx-auto w-full max-w-[1320px] flex-1 p-4 sm:p-6">
          {tab === 'overview' && (
            <OverviewPanel
              overview={overview}
              relaysCount={relays.length}
              domainRoutesCount={domainRoutes.length}
              onNavigate={(next) => setTab(next as TabId)}
            />
          )}

          {tab === 'relays' && (
            <RelaysPanel
              relays={relays}
              onCopy={(label, v) => showToast(`已复制 ${label}：${v}`)}
              onEvict={(r) =>
                setConfirmState({
                  title: `移出中继「${r.name}」`,
                  description:
                    '确认将该节点移出中继池？节点重启或下次心跳后会重新注册，如需永久下线请直接吊销对应设备。',
                  confirmLabel: '确认移出',
                  danger: true,
                  run: async () => {
                    await adminApi(
                      adminKey,
                      `/api/v1/admin/relays/${encodeURIComponent(r.node_id)}`,
                      { method: 'DELETE' },
                    )
                    showToast(`已将中继 ${r.name} 移出中继池`)
                  },
                })
              }
            />
          )}

          {tab === 'devices' && (
            <DevicesPanel
              devices={devices}
              onCopy={(label, v) => showToast(`已复制 ${label}：${v}`)}
              onEditIp={(d) =>
                setInputState({
                  title: `修改「${d.name}」虚拟 Mesh IP`,
                  description:
                    '填完整 IP（如 10.123.45.4）或直接填尾号（如 4）；若目标 IP 已被占用将自动与原设备互换。',
                  placeholder: '例如 10.123.45.4 或 4',
                  initialValue: d.mesh_ip || '',
                  confirmLabel: '保存 IP',
                  run: async (val) => {
                    const res = await adminApi<{ mesh_ip: string; swapped_node_id?: string }>(
                      adminKey,
                      `/api/v1/admin/devices/${encodeURIComponent(d.node_id)}/ip`,
                      { method: 'PATCH', body: JSON.stringify({ mesh_ip: val, swap: true }) },
                    )
                    showToast(
                      res.swapped_node_id
                        ? `已设为 ${res.mesh_ip}（已与原占用设备自动互换）`
                        : `已将 ${d.name} IP 设为 ${res.mesh_ip}`,
                    )
                  },
                })
              }
              onCompactIps={() =>
                setConfirmState({
                  title: '一键连号整理虚拟 Mesh IP',
                  description:
                    '将所有有效设备的 Mesh IP 按当前顺序重整为连续的 10.123.45.1, .2, .3 ... 并释放已吊销设备的空洞号码。',
                  confirmLabel: '开始整理',
                  run: async () => {
                    const res = await adminApi<{ updated_count?: number }>(
                      adminKey,
                      '/api/v1/admin/devices/compact-ips',
                      { method: 'POST', body: '{}' },
                    )
                    showToast(`IP 连号整理完成，共调整 ${res.updated_count ?? 0} 台设备`)
                  },
                })
              }
              onRevoke={(d) =>
                setConfirmState({
                  title: `吊销设备「${d.name}」`,
                  description: '吊销后该设备将立即断开组网、中继与出口权限，并释放其虚拟 IP。',
                  confirmLabel: '确认吊销',
                  danger: true,
                  run: async () => {
                    await adminApi(
                      adminKey,
                      `/api/v1/admin/devices/${encodeURIComponent(d.node_id)}/revoke`,
                      { method: 'POST' },
                    )
                    showToast(`已吊销设备 ${d.name}`)
                  },
                })
              }
              onRestore={(d) =>
                void runAction(async () => {
                  await adminApi(
                    adminKey,
                    `/api/v1/admin/devices/${encodeURIComponent(d.node_id)}/restore`,
                    { method: 'POST' },
                  )
                  showToast(`已恢复设备 ${d.name}`)
                })
              }
              onDelete={(d) =>
                setConfirmState({
                  title: `彻底删除设备「${d.name}」`,
                  description: '将释放其 10.123.45.x 虚拟 IP 并清理所有分组关系，此操作不可恢复。',
                  confirmLabel: '彻底删除',
                  danger: true,
                  run: async () => {
                    await adminApi(
                      adminKey,
                      `/api/v1/admin/devices/${encodeURIComponent(d.node_id)}`,
                      { method: 'DELETE' },
                    )
                    showToast(`已彻底删除设备 ${d.name}`)
                  },
                })
              }
            />
          )}

          {tab === 'groups' && (
            <GroupsPanel
              groups={groups}
              devices={devices}
              onCopy={(label, v) => showToast(`已复制 ${label}：${v}`)}
              onCreateGroup={() =>
                setInputState({
                  title: '新建自定义 Mesh 分组',
                  description: '输入分组名称，创建后将自动生成固定可复用邀请码。',
                  placeholder: '例如 研发测试集群',
                  confirmLabel: '创建分组',
                  run: async (name) => {
                    await adminApi(adminKey, '/api/v1/admin/mesh-groups', {
                      method: 'POST',
                      body: JSON.stringify({ name, description: '' }),
                    })
                    showToast(`已创建分组「${name}」`)
                  },
                })
              }
              onRotateInvite={(g) =>
                setConfirmState({
                  title: `刷新「${g.name}」固定邀请码`,
                  description: '旧邀请码将立即失效，已入组设备不受影响。',
                  confirmLabel: '刷新邀请码',
                  run: async () => {
                    const res = await adminApi<{ invite?: { code?: string } }>(
                      adminKey,
                      `/api/v1/admin/mesh-groups/${encodeURIComponent(g.id)}/invites/rotate`,
                      { method: 'POST' },
                    )
                    showToast(
                      res.invite?.code
                        ? `新邀请码：${res.invite.code}`
                        : '固定邀请码已刷新',
                    )
                  },
                })
              }
              onAddMember={(gid, nid) =>
                void runAction(async () => {
                  await adminApi(
                    adminKey,
                    `/api/v1/admin/mesh-groups/${encodeURIComponent(gid)}/members`,
                    { method: 'POST', body: JSON.stringify({ node_id: nid, role: 'member' }) },
                  )
                  showToast('已将设备加入分组')
                })
              }
              onRemoveMember={(g, nid, name) =>
                setConfirmState({
                  title: `移出成员「${name}」`,
                  description: `确认将「${name}」移出分组「${g.name}」？`,
                  confirmLabel: '确认移出',
                  danger: true,
                  run: async () => {
                    await adminApi(
                      adminKey,
                      `/api/v1/admin/mesh-groups/${encodeURIComponent(g.id)}/members/${encodeURIComponent(nid)}`,
                      { method: 'DELETE' },
                    )
                    showToast(`已移出成员 ${name}`)
                  },
                })
              }
              onDeleteGroup={(g) =>
                setConfirmState({
                  title: `解散分组「${g.name}」`,
                  description: '解散后组内成员互信关系将立即终止。',
                  confirmLabel: '确认解散',
                  danger: true,
                  run: async () => {
                    await adminApi(
                      adminKey,
                      `/api/v1/admin/mesh-groups/${encodeURIComponent(g.id)}`,
                      { method: 'DELETE' },
                    )
                    showToast(`已解散分组 ${g.name}`)
                  },
                })
              }
            />
          )}

          {tab === 'domains' && (
            <DomainRoutesPanel
              routes={domainRoutes}
              domainBase={domainBase}
              onCopy={(label, v) => showToast(`已复制 ${label}：${v}`)}
              onToggleEnabled={(r) =>
                void runAction(async () => {
                  await adminApi(
                    adminKey,
                    `/api/v1/admin/domain-routes/${encodeURIComponent(r.id)}`,
                    { method: 'PATCH', body: JSON.stringify({ enabled: !r.enabled }) },
                  )
                  showToast(`${r.fqdn} 已${r.enabled ? '暂停' : '启用'}`)
                })
              }
              onDelete={(r) =>
                setConfirmState({
                  title: `删除公网域名「${r.fqdn}」`,
                  description: '删除后该公网域名入口将立即失效。',
                  confirmLabel: '确认删除',
                  danger: true,
                  run: async () => {
                    await adminApi(
                      adminKey,
                      `/api/v1/admin/domain-routes/${encodeURIComponent(r.id)}`,
                      { method: 'DELETE' },
                    )
                    showToast(`已删除域名路由 ${r.fqdn}`)
                  },
                })
              }
            />
          )}

          {tab === 'billing' && (
            <BillingPanel
              billing={billingConfig}
              plans={billingPlans}
              enterpriseLicense={enterpriseLicense}
              busy={modalBusy}
              onSaveConfig={async (patch) => {
                await runAction(async () => {
                  await adminApi(adminKey, '/api/v1/admin/billing/config', {
                    method: 'PUT',
                    body: JSON.stringify(patch),
                  })
                  showToast(
                    patch.billing_mode === 'subscription'
                      ? '已切换至【订阅收费模式】，配额门禁即时生效'
                      : '已切换至【全免费开放模式】，所有个人版权益已解锁',
                  )
                })
              }}
              onSavePlan={async (planId, patch) => {
                await runAction(async () => {
                  await adminApi(
                    adminKey,
                    `/api/v1/admin/billing/plans/${encodeURIComponent(planId)}`,
                    {
                      method: 'PUT',
                      body: JSON.stringify(patch),
                    },
                  )
                  showToast(`已更新套餐「${planId}」配置`)
                })
              }}
              onInstallLicense={async (signed) => {
                await runAction(async () => {
                  await adminApi(adminKey, '/api/v1/admin/enterprise/license', {
                    method: 'POST',
                    body: JSON.stringify(signed),
                  })
                  showToast(`已安装企业离线授权证书（${signed.license.org_name}）`)
                })
              }}
              onDeleteLicense={async () => {
                setConfirmState({
                  title: '吊销企业离线授权证书',
                  description: '吊销后 Hub 将回退至个人 SaaS / 基础套餐配额，并立即通知在线设备刷新权益。确认继续？',
                  confirmLabel: '确认吊销',
                  danger: true,
                  run: async () => {
                    await adminApi(adminKey, '/api/v1/admin/enterprise/license', {
                      method: 'DELETE',
                    })
                    showToast('已吊销企业离线授权证书')
                  },
                })
              }}
            />
          )}

          {tab === 'accounts' && (
            <AccountsPanel
              accounts={accounts}
              plans={billingPlans}
              onSetPlan={(a, planId) =>
                void runAction(async () => {
                  await adminApi(
                    adminKey,
                    `/api/v1/admin/accounts/${encodeURIComponent(a.id)}/subscription`,
                    {
                      method: 'PUT',
                      body: JSON.stringify({
                        plan_id: planId,
                        duration_days: planId === 'free' ? null : 30,
                      }),
                    },
                  )
                  showToast(`已将 @${a.handle} 套餐调整为 ${planId}`)
                })
              }
              onToggleDisable={(a, disable) => {
                if (!disable) {
                  void runAction(async () => {
                    await adminApi(
                      adminKey,
                      `/api/v1/admin/accounts/${encodeURIComponent(a.id)}/disable`,
                      { method: 'POST', body: JSON.stringify({ disabled: false }) },
                    )
                    showToast(`已重新启用账号 @${a.handle}`)
                  })
                  return
                }
                setConfirmState({
                  title: `禁用账号 @${a.handle}`,
                  description: '将立即清空该账号全部会话并禁止重新登录。',
                  confirmLabel: '确认禁用',
                  danger: true,
                  run: async () => {
                    await adminApi(
                      adminKey,
                      `/api/v1/admin/accounts/${encodeURIComponent(a.id)}/disable`,
                      { method: 'POST', body: JSON.stringify({ disabled: true }) },
                    )
                    showToast(`已禁用账号 @${a.handle}`)
                  },
                })
              }}
            />
          )}

          {tab === 'sessions' && (
            <SessionsPanel
              sessions={sessions}
              onRevoke={(s) =>
                setConfirmState({
                  title: '强制断开独立远控会话',
                  description: `确认强制断开 ${s.controller_name} -> ${s.host_name} 的远控会话？`,
                  confirmLabel: '强制断开',
                  danger: true,
                  run: async () => {
                    await adminApi(
                      adminKey,
                      `/api/v1/admin/control-sessions/${encodeURIComponent(s.id)}`,
                      { method: 'DELETE' },
                    )
                    showToast('已强制断开远控会话')
                  },
                })
              }
            />
          )}

          {tab === 'audit' && <AuditPanel logs={logs} />}
        </main>
      </div>

      {/* Modals */}
      <ConfirmDialog
        open={confirmState !== null}
        title={confirmState?.title ?? ''}
        description={confirmState?.description ?? ''}
        confirmLabel={confirmState?.confirmLabel}
        danger={confirmState?.danger}
        busy={modalBusy}
        onConfirm={() => confirmState && void runAction(confirmState.run)}
        onClose={() => !modalBusy && setConfirmState(null)}
      />

      {inputState && (
        <InputDialog
          key={inputState.title + (inputState.initialValue ?? '')}
          open
          title={inputState.title}
          description={inputState.description}
          placeholder={inputState.placeholder}
          initialValue={inputState.initialValue}
          confirmLabel={inputState.confirmLabel}
          busy={modalBusy}
          onSubmit={(val) => void runAction(() => inputState.run(val))}
          onClose={() => !modalBusy && setInputState(null)}
        />
      )}

      {/* Toast */}
      {toast && (
        <div
          className={`fixed right-5 bottom-5 z-50 max-w-sm rounded-xl border px-4 py-2.5 text-xs font-medium shadow-[var(--shadow-modal)] ${
            toast.err
              ? 'border-rose-500/35 bg-elevated text-rose-600 dark:text-rose-300'
              : 'border-brand/35 bg-elevated text-fg'
          }`}
        >
          {toast.msg}
        </div>
      )}
    </div>
  )
}
