import {
  AlertTriangle,
  ArrowLeft,
  Cpu,
  CreditCard,
  FileText,
  Globe,
  KeyRound,
  LayoutDashboard,
  Loader2,
  LogOut,
  Menu,
  MonitorPlay,
  Moon,
  Network,
  Radio,
  RefreshCw,
  Save,
  Search,
  Sparkles,
  Store,
  Sun,
  Users,
  X,
} from 'lucide-react'
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react'

import {
  adminApi,
  HubApiError,
  type AdminAccount,
  type AdminAuditLog,
  type AdminAuthProfile,
  type AdminControlSession,
  type AdminDevice,
  type AdminDomainRoute,
  type AdminGatewayStatus,
  type AdminMarketApp,
  type AdminMeshGroup,
  type AdminOverview,
  type AdminRelay,
  type AdminStorePackage,
  type BillingConfig,
  type BillingPlan,
  type EnterpriseLicenseStatus,
} from '../api'
import { navigateSpa, useSpaLocation } from '../lib/theme'
import {
  AstmoraLogo,
  CommandPalette,
  ConfirmDialog,
  InputDialog,
  type CommandItem,
} from './ui'

const OverviewPanel = lazy(() =>
  import('./OverviewAndRelays').then((m) => ({ default: m.OverviewPanel })),
)
const RelaysPanel = lazy(() =>
  import('./OverviewAndRelays').then((m) => ({ default: m.RelaysPanel })),
)
const DevicesPanel = lazy(() =>
  import('./DevicesAndGroups').then((m) => ({ default: m.DevicesPanel })),
)
const GroupsPanel = lazy(() =>
  import('./DevicesAndGroups').then((m) => ({ default: m.GroupsPanel })),
)
const AccountsPanel = lazy(() =>
  import('./AccountsRoutesAudit').then((m) => ({ default: m.AccountsPanel })),
)
const DomainRoutesPanel = lazy(() =>
  import('./AccountsRoutesAudit').then((m) => ({ default: m.DomainRoutesPanel })),
)
const SessionsPanel = lazy(() =>
  import('./AccountsRoutesAudit').then((m) => ({ default: m.SessionsPanel })),
)
const AuditPanel = lazy(() =>
  import('./AccountsRoutesAudit').then((m) => ({ default: m.AuditPanel })),
)
const BillingPanel = lazy(() =>
  import('./BillingPanel').then((m) => ({ default: m.BillingPanel })),
)
const GatewayPanel = lazy(() =>
  import('./GatewayPanel').then((m) => ({ default: m.GatewayPanel })),
)
const MarketAppsReviewPanel = lazy(() =>
  import('./MarketAppsReview').then((m) => ({ default: m.MarketAppsReviewPanel })),
)

export type TabId =
  | 'overview'
  | 'gateway'
  | 'billing'
  | 'relays'
  | 'devices'
  | 'groups'
  | 'market_apps'
  | 'domains'
  | 'accounts'
  | 'sessions'
  | 'audit'

const VALID_TABS: ReadonlySet<TabId> = new Set<TabId>([
  'overview',
  'gateway',
  'billing',
  'relays',
  'devices',
  'groups',
  'market_apps',
  'domains',
  'accounts',
  'sessions',
  'audit',
])

function parseTabFromPathname(pathname: string): TabId {
  const clean = pathname.replace(/^\/admin\/?/, '').split('/')[0]
  if (clean && VALID_TABS.has(clean as TabId)) {
    return clean as TabId
  }
  return 'overview'
}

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

function PanelFallback() {
  return (
    <div className="flex min-h-[260px] items-center justify-center rounded-2xl border border-line bg-elevated/60 text-xs text-fg-muted">
      <div className="flex items-center gap-2">
        <Loader2 className="size-4 animate-spin text-brand" />
        <span>正在加载视图…</span>
      </div>
    </div>
  )
}

export function AdminConsole({
  adminKey,
  initialProfile,
  dark,
  onToggleTheme,
  onPersistCredential,
  onLogout,
  onAuthExpired,
}: {
  adminKey: string
  initialProfile: AdminAuthProfile | null
  dark: boolean
  onToggleTheme: () => void
  onPersistCredential: (cred: string, remember: boolean) => void
  onLogout: () => Promise<void>
  onAuthExpired: (reason: string) => void
}) {
  const { pathname } = useSpaLocation()
  const tab = useMemo(() => parseTabFromPathname(pathname), [pathname])

  const selectTab = useCallback((next: TabId) => {
    navigateSpa(next === 'overview' ? '/admin' : `/admin/${next}`)
  }, [])

  const [mobileNavOpen, setMobileNavOpen] = useState(false)
  const [cmdOpen, setCmdOpen] = useState(false)
  const [autoRefresh, setAutoRefresh] = useState(true)
  const [pageVisible, setPageVisible] = useState(
    () => typeof document === 'undefined' || !document.hidden,
  )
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
  const [marketApps, setMarketApps] = useState<AdminMarketApp[]>([])
  const [storePackages, setStorePackages] = useState<AdminStorePackage[]>([])
  const [domainBase, setDomainBase] = useState('astmora.ai')
  const [billingConfig, setBillingConfig] = useState<BillingConfig | null>(null)
  const [billingPlans, setBillingPlans] = useState<BillingPlan[]>([])
  const [enterpriseLicense, setEnterpriseLicense] = useState<EnterpriseLicenseStatus | null>(null)
  const [gatewayStatus, setGatewayStatus] = useState<AdminGatewayStatus | null>(null)
  const [adminProfile, setAdminProfile] = useState<AdminAuthProfile | null>(initialProfile)

  const [credModalOpen, setCredModalOpen] = useState(false)
  const [credCurrentPass, setCredCurrentPass] = useState('')
  const [credNewUser, setCredNewUser] = useState('')
  const [credNewPass, setCredNewPass] = useState('')
  const [credConfirmPass, setCredConfirmPass] = useState('')
  const [credError, setCredError] = useState('')

  const [confirmState, setConfirmState] = useState<ConfirmState>(null)
  const [inputState, setInputState] = useState<InputState>(null)
  const [modalBusy, setModalBusy] = useState(false)

  const [toast, setToast] = useState<{ msg: string; err: boolean } | null>(null)
  const toastTimer = useRef<number | null>(null)
  const profileLoadedRef = useRef<boolean>(Boolean(initialProfile))

  const showToast = useCallback((msg: string, err = false) => {
    setToast({ msg, err })
    if (toastTimer.current !== null) window.clearTimeout(toastTimer.current)
    toastTimer.current = window.setTimeout(() => setToast(null), 3200)
  }, [])

  // On-demand tab loader: fetches lightweight overview + ONLY the active tab's endpoints.
  const loadTabData = useCallback(
    async (activeTab: TabId, silent = false) => {
      if (!adminKey) return
      if (!silent) setRefreshing(true)
      try {
        const tasks: Array<Promise<void>> = [
          adminApi<AdminOverview>(adminKey, '/api/v1/admin/overview').then((ov) => {
            setOverview(ov)
            if (ov.hub.public_domain_base) setDomainBase(ov.hub.public_domain_base)
          }),
        ]

        if (!profileLoadedRef.current) {
          tasks.push(
            adminApi<AdminAuthProfile>(adminKey, '/api/v1/admin/auth/me')
              .then((me) => {
                setAdminProfile(me)
                profileLoadedRef.current = true
              })
              .catch(() => {}),
          )
        }

        if (activeTab === 'relays') {
          tasks.push(
            adminApi<{ relays: AdminRelay[] }>(adminKey, '/api/v1/admin/relays').then((rl) =>
              setRelays(rl.relays || []),
            ),
          )
        } else if (activeTab === 'devices') {
          tasks.push(
            adminApi<{ devices: AdminDevice[] }>(adminKey, '/api/v1/admin/devices').then((dv) =>
              setDevices(dv.devices || []),
            ),
          )
        } else if (activeTab === 'groups') {
          tasks.push(
            adminApi<{ groups: AdminMeshGroup[] }>(adminKey, '/api/v1/admin/mesh-groups').then(
              (gr) => setGroups(gr.groups || []),
            ),
            adminApi<{ devices: AdminDevice[] }>(adminKey, '/api/v1/admin/devices').then((dv) =>
              setDevices(dv.devices || []),
            ),
          )
        } else if (activeTab === 'market_apps') {
          tasks.push(
            adminApi<{ apps: AdminMarketApp[] }>(adminKey, '/api/v1/admin/market-apps')
              .then((ma) => setMarketApps(ma.apps || []))
              .catch(() => setMarketApps([])),
            adminApi<{ packages: AdminStorePackage[] }>(adminKey, '/api/v1/admin/store-packages')
              .then((sp) => setStorePackages(sp.packages || []))
              .catch(() => setStorePackages([])),
          )
        } else if (activeTab === 'domains') {
          tasks.push(
            adminApi<{ public_domain_base?: string; routes: AdminDomainRoute[] }>(
              adminKey,
              '/api/v1/admin/domain-routes',
            )
              .then((dr) => {
                setDomainRoutes(dr.routes || [])
                if (dr.public_domain_base) setDomainBase(dr.public_domain_base)
              })
              .catch(() => setDomainRoutes([])),
          )
        } else if (activeTab === 'gateway') {
          tasks.push(
            adminApi<AdminGatewayStatus>(adminKey, '/api/v1/admin/gateway')
              .then(setGatewayStatus)
              .catch(() => setGatewayStatus(null)),
          )
        } else if (activeTab === 'billing') {
          tasks.push(
            adminApi<{ billing: BillingConfig; plans: BillingPlan[] }>(
              adminKey,
              '/api/v1/admin/billing/config',
            )
              .then((bl) => {
                if (bl.billing) setBillingConfig(bl.billing)
                if (bl.plans) setBillingPlans(bl.plans)
              })
              .catch(() => {}),
            adminApi<EnterpriseLicenseStatus>(adminKey, '/api/v1/admin/enterprise/license')
              .then(setEnterpriseLicense)
              .catch(() => setEnterpriseLicense(null)),
            adminApi<AdminGatewayStatus>(adminKey, '/api/v1/admin/gateway')
              .then(setGatewayStatus)
              .catch(() => {}),
          )
        } else if (activeTab === 'accounts') {
          tasks.push(
            adminApi<{ accounts: AdminAccount[] }>(adminKey, '/api/v1/admin/accounts').then((ac) =>
              setAccounts(ac.accounts || []),
            ),
            adminApi<{ billing: BillingConfig; plans: BillingPlan[] }>(
              adminKey,
              '/api/v1/admin/billing/config',
            )
              .then((bl) => {
                if (bl.billing) setBillingConfig(bl.billing)
                if (bl.plans) setBillingPlans(bl.plans)
              })
              .catch(() => {}),
          )
        } else if (activeTab === 'sessions') {
          tasks.push(
            adminApi<{ sessions: AdminControlSession[] }>(
              adminKey,
              '/api/v1/admin/control-sessions',
            ).then((cs) => setSessions(cs.sessions || [])),
          )
        } else if (activeTab === 'audit') {
          tasks.push(
            adminApi<{ logs: AdminAuditLog[] }>(
              adminKey,
              '/api/v1/admin/audit-logs?limit=150',
            ).then((au) => setLogs(au.logs || [])),
          )
        }

        await Promise.all(tasks)
        setLastSync(new Date().toLocaleTimeString('zh-CN', { hour12: false }))
      } catch (caught) {
        if (caught instanceof HubApiError && (caught.status === 401 || caught.status === 403)) {
          onAuthExpired(caught.message)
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
    [adminKey, onAuthExpired, showToast],
  )

  useEffect(() => {
    void loadTabData(tab, false)
  }, [tab, loadTabData])

  // Pause background polling when browser tab is hidden; resume immediately on return.
  useEffect(() => {
    const onVis = () => {
      const visible = !document.hidden
      setPageVisible(visible)
      if (visible && autoRefresh) {
        void loadTabData(tab, true)
      }
    }
    document.addEventListener('visibilitychange', onVis)
    return () => document.removeEventListener('visibilitychange', onVis)
  }, [autoRefresh, tab, loadTabData])

  useEffect(() => {
    if (!autoRefresh || !pageVisible) return
    const timer = window.setInterval(() => {
      void loadTabData(tab, true)
    }, 15_000)
    return () => window.clearInterval(timer)
  }, [autoRefresh, pageVisible, tab, loadTabData])

  // Global keyboard shortcuts: Cmd/Ctrl+K for Command Palette, Escape for credentials modal.
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault()
        setCmdOpen((v) => !v)
      } else if (e.key === 'Escape' && credModalOpen && !modalBusy) {
        setCredModalOpen(false)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [credModalOpen, modalBusy])

  const openCredentialsModal = useCallback(() => {
    setCredCurrentPass('')
    setCredNewUser(adminProfile?.username ?? '')
    setCredNewPass('')
    setCredConfirmPass('')
    setCredError('')
    setCredModalOpen(true)
  }, [adminProfile?.username])

  const handleSaveCredentials = async () => {
    setCredError('')
    const trimmedUser = credNewUser.trim()
    if (trimmedUser.length < 2) {
      setCredError('管理员用户名至少需要 2 个字符')
      return
    }
    if (credNewPass && credNewPass.length < 6) {
      setCredError('新密码至少需要 6 个字符')
      return
    }
    if (credNewPass !== credConfirmPass) {
      setCredError('两次输入的新密码不一致')
      return
    }
    const isSession = adminProfile?.auth_mode !== 'admin_key' && adminKey.startsWith('admsess.')
    if (isSession && !credCurrentPass) {
      setCredError('请输入当前密码以验证身份')
      return
    }
    setModalBusy(true)
    try {
      const resp = await adminApi<{
        ok: boolean
        username: string
        is_default_password: boolean
        token: string
        updated_at: string
      }>(adminKey, '/api/v1/admin/auth/credentials', {
        method: 'PUT',
        body: JSON.stringify({
          current_password: credCurrentPass || undefined,
          new_username: trimmedUser,
          new_password: credNewPass || undefined,
        }),
      })
      if (isSession && resp.token) {
        const hadLocal = Boolean(
          (() => {
            try {
              return localStorage.getItem('astmora_hub_admin_key_v1')
            } catch {
              return null
            }
          })(),
        )
        onPersistCredential(resp.token, hadLocal)
      }
      setAdminProfile((prev) => ({
        username: resp.username,
        is_default_password: resp.is_default_password,
        auth_mode: prev?.auth_mode ?? 'session',
        updated_at: resp.updated_at,
      }))
      setCredModalOpen(false)
      showToast(`已更新管理员账号为「${resp.username}」`)
    } catch (caught) {
      setCredError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setModalBusy(false)
    }
  }

  const runAction = useCallback(
    async (fn: () => Promise<void>) => {
      setModalBusy(true)
      try {
        await fn()
        setConfirmState(null)
        setInputState(null)
        await loadTabData(tab, true)
      } catch (caught) {
        showToast(
          `操作失败：${caught instanceof Error ? caught.message : String(caught)}`,
          true,
        )
      } finally {
        setModalBusy(false)
      }
    },
    [loadTabData, showToast, tab],
  )

  const stats = overview?.stats
  const pendingReviewCount =
    (stats?.pending_store_packages ??
      storePackages.filter((p) => p.review_status === 'pending').length) +
    (stats?.pending_market_apps ??
      marketApps.filter((a) => a.review_status === 'pending').length)
  const totalReviewCount =
    (stats?.total_store_packages ?? storePackages.length) +
    (stats?.total_market_apps ?? marketApps.length)

  type NavItem = {
    id: TabId
    label: string
    icon: typeof LayoutDashboard
    count?: number
    highlight?: 'amber'
  }

  const navGroups: Array<{ title: string; items: NavItem[] }> = useMemo(
    () => [
      {
        title: '核心总览',
        items: [{ id: 'overview', label: '运行总览', icon: LayoutDashboard }],
      },
      {
        title: '网络与接入',
        items: [
          {
            id: 'relays',
            label: '中继与出口池',
            icon: Radio,
            count:
              relays.length || (stats ? (stats.edge_relays_total ?? 0) + 1 : undefined),
          },
          {
            id: 'devices',
            label: '设备与虚拟 IP',
            icon: Cpu,
            count: stats?.total_devices ?? (devices.length || undefined),
          },
          {
            id: 'groups',
            label: 'Mesh 分组',
            icon: Network,
            count: stats?.total_groups ?? (groups.length || undefined),
          },
          {
            id: 'domains',
            label: '公网域名路由',
            icon: Globe,
            count: stats?.domain_routes_total ?? (domainRoutes.length || undefined),
          },
          {
            id: 'sessions',
            label: '远控会话',
            icon: MonitorPlay,
            count: stats?.active_control_sessions,
          },
        ],
      },
      {
        title: 'AI 与开放生态',
        items: [
          {
            id: 'gateway',
            label: 'AI 网关与渠道',
            icon: Sparkles,
            count:
              gatewayStatus?.embedded?.upstreams?.length ?? stats?.gateway_upstreams_count,
          },
          {
            id: 'market_apps',
            label: '应用审核',
            icon: Store,
            count: pendingReviewCount > 0 ? pendingReviewCount : totalReviewCount || undefined,
            highlight: pendingReviewCount > 0 ? 'amber' : undefined,
          },
        ],
      },
      {
        title: '商业与治理',
        items: [
          { id: 'billing', label: '订阅与开关', icon: CreditCard },
          {
            id: 'accounts',
            label: '账号管理',
            icon: Users,
            count: stats?.registered_accounts,
          },
          {
            id: 'audit',
            label: '审计日志',
            icon: FileText,
            count: stats?.audit_logs_total ?? (logs.length || undefined),
          },
        ],
      },
    ],
    [
      stats,
      relays.length,
      devices.length,
      groups.length,
      domainRoutes.length,
      gatewayStatus?.embedded?.upstreams?.length,
      pendingReviewCount,
      totalReviewCount,
      logs.length,
    ],
  )

  const allNavItems = useMemo(() => navGroups.flatMap((g) => g.items), [navGroups])
  const currentNav = allNavItems.find((n) => n.id === tab) ?? allNavItems[0]

  const commandItems: CommandItem[] = useMemo(() => {
    const list: CommandItem[] = []
    for (const grp of navGroups) {
      for (const item of grp.items) {
        const Icon = item.icon
        list.push({
          id: `tab:${item.id}`,
          group: grp.title,
          label: item.label,
          badge: grp.title,
          icon: <Icon className="size-4" />,
          run: () => selectTab(item.id),
        })
      }
    }
    list.push(
      {
        id: 'act:refresh',
        group: '快捷操作',
        label: '立即刷新当前视图',
        keywords: 'reload sync',
        icon: <RefreshCw className="size-4" />,
        run: () => void loadTabData(tab, false),
      },
      {
        id: 'act:remote',
        group: '快捷操作',
        label: '打开 Web 浏览器远控入口',
        subtitle: '/remote',
        keywords: 'webrtc desktop screen',
        icon: <MonitorPlay className="size-4" />,
        run: () => navigateSpa('/remote'),
      },
      {
        id: 'act:portal',
        group: '快捷操作',
        label: '返回 Astmora Hub 首页门户',
        subtitle: '/',
        keywords: 'home portal',
        icon: <ArrowLeft className="size-4" />,
        run: () => navigateSpa('/'),
      },
      {
        id: 'act:theme',
        group: '快捷操作',
        label: dark ? '切换为浅色主题' : '切换为深色主题',
        keywords: 'dark light theme',
        icon: dark ? <Sun className="size-4" /> : <Moon className="size-4" />,
        run: onToggleTheme,
      },
      {
        id: 'act:password',
        group: '快捷操作',
        label: '修改管理员账号与密码',
        keywords: 'credentials password security',
        icon: <KeyRound className="size-4" />,
        run: openCredentialsModal,
      },
    )
    for (const d of devices.slice(0, 12)) {
      list.push({
        id: `dev:${d.node_id}`,
        group: '设备',
        label: d.name,
        subtitle: `${d.mesh_ip || '-'} · @${d.account_handle || 'anon'}`,
        keywords: `${d.node_id} ${d.mesh_domain || ''}`,
        icon: <Cpu className="size-4" />,
        badge: d.online ? '在线设备' : '离线设备',
        run: () => selectTab('devices'),
      })
    }
    for (const a of accounts.slice(0, 10)) {
      list.push({
        id: `acc:${a.id}`,
        group: '账号',
        label: `@${a.handle}`,
        subtitle: a.email || a.id,
        icon: <Users className="size-4" />,
        badge: a.plan_id || 'free',
        run: () => selectTab('accounts'),
      })
    }
    return list
  }, [
    navGroups,
    selectTab,
    loadTabData,
    tab,
    dark,
    onToggleTheme,
    openCredentialsModal,
    devices,
    accounts,
  ])

  const sidebarContent = (
    <div className="flex h-full flex-col">
      <div className="flex items-center justify-between gap-2 border-b border-sidebar-line px-4 py-3.5">
        <button
          type="button"
          onClick={() => navigateSpa('/')}
          title="返回 Hub 首页"
          className="group flex min-w-0 items-center gap-2.5 text-left"
        >
          <div className="flex size-8 shrink-0 items-center justify-center rounded-xl border border-sidebar-line bg-sidebar-hover text-brand-text transition-colors group-hover:border-brand/40">
            <AstmoraLogo className="size-4" />
          </div>
          <div className="min-w-0">
            <div className="truncate text-sm font-semibold tracking-tight text-fg">
              Astmora Hub
            </div>
            <div className="truncate font-mono text-[10.5px] text-fg-muted">
              {window.location.host}
            </div>
          </div>
        </button>
        <button
          type="button"
          onClick={() => setMobileNavOpen(false)}
          aria-label="关闭侧边栏"
          className="rounded-lg p-1 text-fg-muted hover:bg-subtle hover:text-fg lg:hidden"
        >
          <X className="size-4" />
        </button>
      </div>

      <nav className="flex-1 space-y-4 overflow-y-auto px-3 py-3.5">
        {navGroups.map((group) => (
          <div key={group.title} className="space-y-0.5">
            <div className="px-3 pb-1 text-[10.5px] font-semibold tracking-wider text-fg-muted uppercase">
              {group.title}
            </div>
            {group.items.map((item) => {
              const Icon = item.icon
              const active = tab === item.id
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={() => {
                    selectTab(item.id)
                    setMobileNavOpen(false)
                  }}
                  className={`flex w-full items-center justify-between gap-2 rounded-lg px-3 py-2 text-left text-[12.5px] font-medium transition-colors ${
                    active
                      ? 'bg-sidebar-selected text-fg ring-1 ring-brand/25'
                      : 'text-fg-secondary hover:bg-sidebar-hover hover:text-fg'
                  }`}
                >
                  <span className="flex min-w-0 items-center gap-2.5">
                    <Icon
                      className={`size-4 shrink-0 ${active ? 'text-brand-text' : 'text-fg-muted'}`}
                    />
                    <span className="truncate">{item.label}</span>
                  </span>
                  {item.count !== undefined && (
                    <span
                      className={`rounded-full px-2 py-0.5 font-mono text-[10.5px] tabular-nums ${
                        item.highlight === 'amber'
                          ? 'bg-amber-500/20 font-semibold text-amber-600 dark:text-amber-300'
                          : active
                            ? 'bg-brand/15 font-semibold text-brand-text'
                            : 'bg-sidebar-hover text-fg-secondary'
                      }`}
                    >
                      {item.count}
                    </span>
                  )}
                </button>
              )
            })}
          </div>
        ))}
      </nav>

      <div className="space-y-2 border-t border-sidebar-line p-3">
        <button
          type="button"
          onClick={() => navigateSpa('/remote')}
          className="flex w-full items-center justify-between rounded-lg border border-sidebar-line bg-sidebar-hover/80 px-3 py-2 text-[11.5px] font-medium text-fg transition-colors hover:border-brand/35 hover:bg-sidebar-selected"
        >
          <span className="flex items-center gap-2">
            <MonitorPlay className="size-3.5 text-brand-text" />
            <span>Web 浏览器远控</span>
          </span>
          <span className="font-mono text-[10px] text-fg-muted">/remote</span>
        </button>

        <label className="flex cursor-pointer items-center justify-between rounded-lg border border-sidebar-line bg-sidebar-hover/50 px-3 py-2 text-[11.5px] text-fg-secondary select-none">
          <span className="flex items-center gap-1.5">
            <span
              className={`size-1.5 rounded-full ${
                autoRefresh && pageVisible ? 'bg-emerald-500 animate-live-dot' : 'bg-fg-muted/50'
              }`}
            />
            <span>15s 智能同步</span>
          </span>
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
            onClick={onToggleTheme}
            className="inline-flex h-8 flex-1 items-center justify-center gap-1.5 rounded-lg border border-sidebar-line bg-sidebar-hover/50 text-xs text-fg-secondary transition-colors hover:border-line-strong hover:text-fg"
          >
            {dark ? <Sun className="size-3.5" /> : <Moon className="size-3.5" />}
            <span>{dark ? '浅色' : '深色'}</span>
          </button>
          <button
            type="button"
            onClick={() => void onLogout()}
            className="inline-flex h-8 flex-1 items-center justify-center gap-1.5 rounded-lg border border-sidebar-line bg-sidebar-hover/50 text-xs text-fg-secondary transition-colors hover:border-rose-500/30 hover:text-rose-500"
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
      <aside className="sticky top-0 hidden h-screen w-[240px] shrink-0 border-r border-sidebar-line bg-sidebar lg:block">
        {sidebarContent}
      </aside>

      {/* Mobile Drawer */}
      {mobileNavOpen && (
        <div
          className="fixed inset-0 z-40 bg-black/50 backdrop-blur-xs lg:hidden"
          onClick={() => setMobileNavOpen(false)}
        >
          <aside
            className="h-full w-[264px] border-r border-sidebar-line bg-sidebar"
            onClick={(e) => e.stopPropagation()}
          >
            {sidebarContent}
          </aside>
        </div>
      )}

      {/* Main Column */}
      <div className="flex min-w-0 flex-1 flex-col">
        <header className="nav-glass sticky top-0 z-20 flex h-13 items-center justify-between gap-3 border-b border-line px-4 sm:px-6 lg:px-7">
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
              <span className="hidden items-center gap-1.5 text-[11.5px] text-fg-secondary sm:inline-flex">
                <span className="text-fg-muted">·</span>
                <span className="tabular-nums">同步于 {lastSync}</span>
              </span>
            )}
          </div>

          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => setCmdOpen(true)}
              className="hidden h-8 items-center gap-2 rounded-lg border border-line bg-elevated px-2.5 text-xs text-fg-secondary transition-colors hover:border-line-strong hover:text-fg md:inline-flex"
            >
              <Search className="size-3.5 text-fg-muted" />
              <span>搜索模块或操作…</span>
              <span className="kbd-chip">⌘K</span>
            </button>
            <button
              type="button"
              onClick={openCredentialsModal}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-elevated px-3 text-xs font-medium text-fg transition-colors hover:border-line-strong hover:bg-subtle"
              title="修改管理员账号与密码"
            >
              <KeyRound className="size-3.5 text-brand-text" />
              <span className="hidden sm:inline">{adminProfile?.username ?? 'admin'} · </span>
              <span>改密</span>
            </button>
            <button
              type="button"
              disabled={refreshing}
              onClick={() => void loadTabData(tab, false)}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-elevated px-3 text-xs font-medium text-fg transition-colors hover:border-line-strong hover:bg-subtle disabled:opacity-50"
            >
              <RefreshCw className={`size-3.5 ${refreshing ? 'animate-spin' : ''}`} />
              <span className="hidden sm:inline">刷新</span>
            </button>
          </div>
        </header>

        {adminProfile?.is_default_password && (
          <div className="border-b border-amber-500/30 bg-amber-500/10 px-4 py-2.5 sm:px-6 lg:px-7">
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-amber-700 dark:text-amber-300">
              <div className="flex items-center gap-2">
                <AlertTriangle className="size-4 shrink-0" />
                <span>
                  安全提示：当前仍在使用初始默认密码，建议立即修改为高强度管理员密码。
                </span>
              </div>
              <button
                type="button"
                onClick={openCredentialsModal}
                className="rounded-full bg-amber-500 px-3 py-1 text-[11px] font-semibold text-white hover:opacity-95"
              >
                立即修改
              </button>
            </div>
          </div>
        )}

        <main className="w-full flex-1 px-4 py-5 sm:px-6 lg:px-7">
          <div key={tab} className="animate-tab-enter">
            <Suspense fallback={<PanelFallback />}>
              {tab === 'overview' && (
                <OverviewPanel
                  overview={overview}
                  relaysCount={relays.length}
                  domainRoutesCount={domainRoutes.length}
                  onNavigate={(next) => selectTab(next as TabId)}
                  onCopy={(label, v) => showToast(`已复制 ${label}：${v}`)}
                  onUpdateHubNet={(nextCfg) =>
                    void runAction(async () => {
                      const res = await adminApi<{
                        hubnet?: { enabled: boolean; domain_suffix: string }
                      }>(adminKey, '/api/v1/admin/hubnet', {
                        method: 'PUT',
                        body: JSON.stringify(nextCfg),
                      })
                      showToast(
                        res.hubnet?.enabled
                          ? `全局私网已开启（后缀 .${res.hubnet.domain_suffix}）`
                          : '全局私网配置已更新',
                      )
                    })
                  }
                  onEditHubNetSuffix={(cur) =>
                    setInputState({
                      title: '修改全局私网域名后缀',
                      description:
                        '仅支持单段小写私网后缀（如 mora、mesh、internal、lan），禁止使用 astmora / local / 公网顶级域。',
                      placeholder: '例如 mora 或 mesh',
                      initialValue: cur.domain_suffix || 'mora',
                      confirmLabel: '保存后缀',
                      run: async (val) => {
                        const res = await adminApi<{ hubnet?: { domain_suffix: string } }>(
                          adminKey,
                          '/api/v1/admin/hubnet',
                          {
                            method: 'PUT',
                            body: JSON.stringify({ ...cur, domain_suffix: val }),
                          },
                        )
                        showToast(
                          `全局私网域名后缀已更新为 .${res.hubnet?.domain_suffix || val}`,
                        )
                      },
                    })
                  }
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
                  hubnetSuffix={overview?.hub?.hubnet?.domain_suffix || 'mora'}
                  onCopy={(label, v) => showToast(`已复制 ${label}：${v}`)}
                  onRename={(d) =>
                    setInputState({
                      title: `修改设备「${d.name}」名称`,
                      description:
                        '请输入新的设备显示名称（1-64 个字符），保存后将实时同步至全网节点。',
                      placeholder: '例如 客厅工作站',
                      initialValue: d.name || '',
                      confirmLabel: '保存名称',
                      run: async (val) => {
                        const res = await adminApi<{ name: string }>(
                          adminKey,
                          `/api/v1/admin/devices/${encodeURIComponent(d.node_id)}/name`,
                          { method: 'PATCH', body: JSON.stringify({ name: val }) },
                        )
                        showToast(`已将设备改名为「${res.name || val}」`)
                      },
                    })
                  }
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
                  onEditDomain={(d) => {
                    const suffix = overview?.hub?.hubnet?.domain_suffix || 'mora'
                    setInputState({
                      title: `设置「${d.name}」私网域名`,
                      description: `输入 2~63 位小写字母/数字/连字符（例如 las-test → las-test.${suffix} 与 *.las-test.${suffix}）；留空或填 "-" 可释放当前域名。`,
                      placeholder: '例如 las-test（留空释放）',
                      initialValue: d.mesh_domain || '',
                      confirmLabel: '保存域名',
                      run: async (val) => {
                        const clean = val.trim() === '-' ? '' : val.trim()
                        const res = await adminApi<{ mesh_domain?: string | null }>(
                          adminKey,
                          `/api/v1/admin/devices/${encodeURIComponent(d.node_id)}/domain`,
                          {
                            method: 'PATCH',
                            body: JSON.stringify({ mesh_domain: clean || null }),
                          },
                        )
                        showToast(
                          res.mesh_domain
                            ? `已绑定私网域名 ${res.mesh_domain}.${suffix}`
                            : `已释放设备 ${d.name} 的私网域名`,
                        )
                      },
                    })
                  }}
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
                          res.invite?.code ? `新邀请码：${res.invite.code}` : '固定邀请码已刷新',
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

              {tab === 'market_apps' && (
                <MarketAppsReviewPanel
                  packages={storePackages}
                  apps={marketApps}
                  onApprovePackage={(pkg) =>
                    void runAction(async () => {
                      await adminApi(
                        adminKey,
                        `/api/v1/admin/store-packages/${encodeURIComponent(pkg.id)}/review`,
                        {
                          method: 'PATCH',
                          body: JSON.stringify({ status: 'approved', review_note: null }),
                        },
                      )
                      showToast(`已审核通过并上架本地应用「${pkg.name}」v${pkg.version}`)
                    })
                  }
                  onRejectPackage={(pkg) =>
                    setInputState({
                      title: `驳回「${pkg.name}」v${pkg.version} 上架申请`,
                      description: '请输入驳回原因（开发者修正打包后可重新提交审核）。',
                      placeholder: '例如：权限说明不完整 / 存在多余调试文件',
                      confirmLabel: '确认驳回',
                      run: async (note) => {
                        await adminApi(
                          adminKey,
                          `/api/v1/admin/store-packages/${encodeURIComponent(pkg.id)}/review`,
                          {
                            method: 'PATCH',
                            body: JSON.stringify({ status: 'rejected', review_note: note }),
                          },
                        )
                        showToast(`已驳回「${pkg.name}」v${pkg.version}`)
                      },
                    })
                  }
                  onSuspendPackage={(pkg) =>
                    setInputState({
                      title: `下架封禁「${pkg.name}」v${pkg.version}`,
                      description: '封禁后该版本将立即从全网应用商店下架，且开发者无法覆盖重传。',
                      placeholder: '请输入下架原因',
                      confirmLabel: '确认封禁下架',
                      run: async (note) => {
                        await adminApi(
                          adminKey,
                          `/api/v1/admin/store-packages/${encodeURIComponent(pkg.id)}/review`,
                          {
                            method: 'PATCH',
                            body: JSON.stringify({ status: 'suspended', review_note: note }),
                          },
                        )
                        showToast(`已封禁下架「${pkg.name}」v${pkg.version}`)
                      },
                    })
                  }
                  onDeletePackage={(pkg) =>
                    setConfirmState({
                      title: `删除应用包「${pkg.name}」v${pkg.version}`,
                      description: '删除后该版本的数据库记录和服务器上的 .tar.gz 原包将被永久清除。',
                      confirmLabel: '确认删除',
                      danger: true,
                      run: async () => {
                        await adminApi(
                          adminKey,
                          `/api/v1/admin/store-packages/${encodeURIComponent(pkg.id)}`,
                          { method: 'DELETE' },
                        )
                        showToast(`已删除应用包「${pkg.name}」v${pkg.version}`)
                      },
                    })
                  }
                  onDownloadPackage={(pkg) => {
                    void (async () => {
                      try {
                        const res = await fetch(
                          `/api/v1/admin/store-packages/${encodeURIComponent(pkg.id)}/download`,
                          { headers: { 'X-Astmora-Hub-Key': adminKey }, cache: 'no-store' },
                        )
                        if (!res.ok) throw new Error(`HTTP ${res.status}`)
                        const blob = await res.blob()
                        const url = URL.createObjectURL(blob)
                        const a = document.createElement('a')
                        a.href = url
                        a.download = `${pkg.app_id}-${pkg.version}.tar.gz`
                        document.body.appendChild(a)
                        a.click()
                        a.remove()
                        URL.revokeObjectURL(url)
                      } catch (e) {
                        showToast(
                          `下载失败：${e instanceof Error ? e.message : String(e)}`,
                          true,
                        )
                      }
                    })()
                  }}
                  onApprove={(app) =>
                    void runAction(async () => {
                      await adminApi(
                        adminKey,
                        `/api/v1/admin/market-apps/${encodeURIComponent(app.id)}/review`,
                        {
                          method: 'PATCH',
                          body: JSON.stringify({ status: 'approved', review_note: null }),
                        },
                      )
                      showToast(`已审核通过并上架在线应用「${app.name}」`)
                    })
                  }
                  onReject={(app) =>
                    setInputState({
                      title: `驳回「${app.name}」上架申请`,
                      description: '请输入驳回原因（将展示给发布者，修改后可重新提交审核）。',
                      placeholder: '例如：简介不清晰 / 访问链接或体验账号不可用',
                      confirmLabel: '确认驳回',
                      run: async (note) => {
                        await adminApi(
                          adminKey,
                          `/api/v1/admin/market-apps/${encodeURIComponent(app.id)}/review`,
                          {
                            method: 'PATCH',
                            body: JSON.stringify({ status: 'rejected', review_note: note }),
                          },
                        )
                        showToast(`已驳回「${app.name}」`)
                      },
                    })
                  }
                  onSuspend={(app) =>
                    setInputState({
                      title: `下架封禁「${app.name}」`,
                      description:
                        '封禁后该应用将立即从全网「在线应用」中消失，且发布者无法自行重新提交。',
                      placeholder: '请输入下架原因',
                      confirmLabel: '确认封禁下架',
                      run: async (note) => {
                        await adminApi(
                          adminKey,
                          `/api/v1/admin/market-apps/${encodeURIComponent(app.id)}/review`,
                          {
                            method: 'PATCH',
                            body: JSON.stringify({ status: 'suspended', review_note: note }),
                          },
                        )
                        showToast(`已封禁下架「${app.name}」`)
                      },
                    })
                  }
                  onDelete={(app) =>
                    setConfirmState({
                      title: `删除在线应用记录「${app.name}」`,
                      description: '删除后该在线应用的审核与上架记录将永久移除。',
                      confirmLabel: '确认删除',
                      danger: true,
                      run: async () => {
                        await adminApi(
                          adminKey,
                          `/api/v1/admin/market-apps/${encodeURIComponent(app.id)}`,
                          { method: 'DELETE' },
                        )
                        showToast(`已删除在线应用记录「${app.name}」`)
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

              {tab === 'gateway' && (
                <GatewayPanel
                  adminKey={adminKey}
                  gatewayStatus={gatewayStatus}
                  busy={modalBusy}
                  onSaveGateway={async (patch) => {
                    await runAction(async () => {
                      await adminApi(adminKey, '/api/v1/admin/gateway', {
                        method: 'PUT',
                        body: JSON.stringify(patch),
                      })
                      showToast('已保存官方 AI 网关配置并通知在线设备刷新')
                    })
                  }}
                  onSaveEmbeddedGateway={async (payload) => {
                    await runAction(async () => {
                      await adminApi(adminKey, '/api/v1/admin/gateway/upstreams', {
                        method: 'PUT',
                        body: JSON.stringify(payload),
                      })
                      showToast('已保存网关上游与计费配置')
                    })
                  }}
                  onScanEmbeddedModels={async () => {
                    await runAction(async () => {
                      await adminApi(adminKey, '/api/v1/admin/gateway/models/scan', {
                        method: 'POST',
                      })
                      showToast('已完成全量上游模型扫描并更新目录')
                    })
                  }}
                  onImportGatewayYaml={async (payload) => {
                    await runAction(async () => {
                      await adminApi(adminKey, '/api/v1/admin/gateway/import-yaml', {
                        method: 'POST',
                        body: JSON.stringify(payload),
                      })
                      showToast('已导入旧版 Router 配置到 Hub 数据库并刷新模型列表')
                    })
                  }}
                  onRefresh={async () => {
                    await loadTabData(tab, true)
                  }}
                  onNotify={(msg, isError) => showToast(msg, isError)}
                />
              )}

              {tab === 'billing' && (
                <BillingPanel
                  billing={billingConfig}
                  plans={billingPlans}
                  enterpriseLicense={enterpriseLicense}
                  gatewayStatus={gatewayStatus}
                  busy={modalBusy}
                  onOpenGatewayTab={() => selectTab('gateway')}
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
                      description:
                        '吊销后 Hub 将回退至个人 SaaS / 基础套餐配额，并立即通知在线设备刷新权益。确认继续？',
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
            </Suspense>
          </div>
        </main>
      </div>

      {/* Command Palette (Cmd/Ctrl+K) */}
      <CommandPalette open={cmdOpen} items={commandItems} onClose={() => setCmdOpen(false)} />

      {/* Credentials Modal */}
      {credModalOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-xs"
          onClick={() => !modalBusy && setCredModalOpen(false)}
        >
          <div
            role="dialog"
            aria-modal="true"
            className="animate-modal-in w-full max-w-md rounded-2xl border border-line-strong bg-elevated p-5 shadow-[var(--shadow-modal)]"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between">
              <div className="flex items-center gap-2">
                <KeyRound className="size-4 text-brand" />
                <h3 className="text-sm font-semibold text-fg">修改管理员账号与密码</h3>
              </div>
              <button
                type="button"
                onClick={() => !modalBusy && setCredModalOpen(false)}
                aria-label="关闭弹窗"
                className="rounded-lg p-1 text-fg-muted hover:bg-subtle hover:text-fg"
              >
                <X className="size-4" />
              </button>
            </div>
            <p className="mt-1.5 text-xs text-fg-secondary">
              修改后立即持久化到 Hub 数据库，同时使其他浏览器旧会话失效。
            </p>
            <div className="mt-4 space-y-3 text-xs">
              {adminProfile?.auth_mode !== 'admin_key' && adminKey.startsWith('admsess.') && (
                <label className="block space-y-1">
                  <span className="text-[11px] font-medium text-fg-secondary">当前密码</span>
                  <input
                    type="password"
                    autoFocus
                    autoComplete="current-password"
                    value={credCurrentPass}
                    onChange={(e) => setCredCurrentPass(e.target.value)}
                    placeholder="输入当前管理员密码"
                    className="h-9 w-full rounded-xl border border-line bg-bg px-3 text-fg outline-none focus:border-brand"
                  />
                </label>
              )}
              <label className="block space-y-1">
                <span className="text-[11px] font-medium text-fg-secondary">管理员用户名</span>
                <input
                  type="text"
                  autoComplete="username"
                  value={credNewUser}
                  onChange={(e) => setCredNewUser(e.target.value)}
                  placeholder="输入管理员用户名"
                  className="h-9 w-full rounded-xl border border-line bg-bg px-3 text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="block space-y-1">
                <span className="text-[11px] font-medium text-fg-secondary">
                  新密码（留空则仅修改用户名，建议 12 位以上）
                </span>
                <input
                  type="password"
                  autoComplete="new-password"
                  value={credNewPass}
                  onChange={(e) => setCredNewPass(e.target.value)}
                  placeholder="输入新的强密码…"
                  className="h-9 w-full rounded-xl border border-line bg-bg px-3 text-fg outline-none focus:border-brand"
                />
              </label>
              <label className="block space-y-1">
                <span className="text-[11px] font-medium text-fg-secondary">确认新密码</span>
                <input
                  type="password"
                  autoComplete="new-password"
                  value={credConfirmPass}
                  onChange={(e) => setCredConfirmPass(e.target.value)}
                  placeholder="再次输入新密码…"
                  className="h-9 w-full rounded-xl border border-line bg-bg px-3 text-fg outline-none focus:border-brand"
                />
              </label>
              {credError && (
                <div className="rounded-xl border border-rose-500/25 bg-rose-500/10 px-3 py-2 text-xs text-rose-500">
                  {credError}
                </div>
              )}
            </div>
            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                disabled={modalBusy}
                onClick={() => setCredModalOpen(false)}
                className="h-8 rounded-lg border border-line px-3 text-xs text-fg-secondary hover:text-fg"
              >
                取消
              </button>
              <button
                type="button"
                disabled={modalBusy}
                onClick={() => void handleSaveCredentials()}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-white hover:opacity-95 disabled:opacity-50"
              >
                <Save className="size-3.5" />
                <span>保存修改</span>
              </button>
            </div>
          </div>
        </div>
      )}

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
          className={`animate-modal-in fixed right-5 bottom-5 z-50 max-w-sm rounded-xl border px-4 py-2.5 text-xs font-medium shadow-[var(--shadow-modal)] ${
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
