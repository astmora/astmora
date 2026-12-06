import { useQuery } from '@tanstack/react-query'
import { Link, useNavigate, useSearch } from '@tanstack/react-router'
import {
  ChevronRight,
  Cpu,
  KeyRound,
  Monitor,
  MonitorSmartphone,
  Puzzle,
  Server,
  Shield,
  SlidersHorizontal,
  Sun,
} from 'lucide-react'

import { ClientManager } from '@/components/client-manager'
import { ConfigCenter } from '@/components/config-center'
import { DeviceHostsHub } from '@/components/device-hosts-hub'
import { LlmProviderManager } from '@/components/llm-provider-manager'
import { PhoneBar } from '@/components/phone-bar'
import { fetchPlugins } from '@/components/plugins/api'
import { SecurityPolicyManager } from '@/components/security-policy-manager'
import { Separator } from '@/components/ui/separator'
import { SettingsGroup, SettingsListRow, SettingsRow } from '@/components/ui/settings-rows'
import { SidebarTrigger, useSidebar } from '@/components/ui/sidebar'
import { WebAccessCard } from '@/components/web-access-card'
import { AppUpdateCard } from '@/components/update-manager'
import { WebDavCard } from '@/components/files/WebDavCard'
import { VaultStorageCard } from '@/components/library/VaultStorageCard'
import { WORKBENCH_THEMES, useTheme } from '@/theme'

export type SettingsTab = 'host' | 'models' | 'security' | 'general' | 'advanced'

const SETTINGS_TABS: Array<{
  id: SettingsTab
  label: string
  desc: string
  icon: typeof Server
}> = [
  {
    id: 'host',
    label: '设备与连接',
    desc: '多设备添加与切换接入、本机二维码与 Web 访问',
    icon: Server,
  },
  {
    id: 'models',
    label: '模型与引擎',
    desc: 'LLM API 渠道、模型路由与本地 ACP 引擎',
    icon: Cpu,
  },
  {
    id: 'security',
    label: '安全与凭证',
    desc: '权限沙箱、审批规则与外部系统凭证 Vault',
    icon: Shield,
  },
  {
    id: 'general',
    label: '外观与扩展',
    desc: '主题配色、软件更新、托盘常驻与插件能力',
    icon: Sun,
  },
  {
    id: 'advanced',
    label: '高级配置',
    desc: '服务端环境变量、代理与 .env 导入导出',
    icon: SlidersHorizontal,
  },
]

const PRIMARY_THEMES = WORKBENCH_THEMES.filter((item) => item.group === 'primary')
const DARK_VARIANTS = [
  { id: 'dark' as const, label: '青松', swatch: '#2D8B62' },
  ...WORKBENCH_THEMES.filter((item) => item.group === 'variant'),
]

const ACTIVE_NAV_CLASS =
  'bg-background text-foreground font-medium shadow-[0_1px_2px_rgba(0,0,0,0.05)] ring-1 ring-border/80 dark:bg-muted dark:ring-border'
const INACTIVE_NAV_CLASS =
  'text-muted-foreground hover:bg-background/60 hover:text-foreground dark:hover:bg-muted/50'

export function Settings() {
  const { tab: searchTab } = useSearch({ from: '/settings' })
  const navigate = useNavigate()
  const { open: sidebarOpen } = useSidebar()
  const activeTab: SettingsTab = searchTab ?? 'host'

  const pluginsQuery = useQuery({
    queryKey: ['plugins'],
    queryFn: fetchPlugins,
    staleTime: 15_000,
    retry: false,
  })
  const pluginSummary = pluginsQuery.data?.summary

  const setActiveTab = (nextTab: SettingsTab) => {
    void navigate({
      to: '/settings',
      search: { tab: nextTab },
      replace: true,
    })
  }

  const currentMeta = SETTINGS_TABS.find((item) => item.id === activeTab) ?? SETTINGS_TABS[0]
  const wideLayout = activeTab === 'models' || activeTab === 'advanced'

  return (
    <main className="flex h-full min-h-0 flex-col overflow-hidden bg-background">
      <PhoneBar navigation={<SidebarTrigger />} title="设置" subtitle={currentMeta.label} />

      {/* Mobile horizontal category switcher */}
      <nav
        aria-label="设置分类"
        className="flex shrink-0 gap-1 overflow-x-auto border-b border-border bg-background px-3 py-2 md:hidden"
      >
        {SETTINGS_TABS.map((item) => {
          const Icon = item.icon
          const selected = activeTab === item.id
          return (
            <button
              key={item.id}
              type="button"
              onClick={() => setActiveTab(item.id)}
              className={`inline-flex shrink-0 items-center gap-1.5 rounded-lg px-2.5 py-1.5 text-xs whitespace-nowrap transition-colors ${
                selected
                  ? 'bg-muted font-medium text-foreground'
                  : 'text-muted-foreground hover:bg-muted/50 hover:text-foreground'
              }`}
            >
              <Icon size={13} strokeWidth={1.6} />
              <span>{item.label}</span>
            </button>
          )
        })}
      </nav>

      {/* Desktop Left-Right Split Layout (aligned seamlessly with Plugins / Files / Messages) */}
      <div className="grid min-h-0 flex-1 overflow-hidden md:grid-cols-[13.5rem_minmax(0,1fr)]">
        {/* Desktop left category sidebar */}
        <aside
          aria-label="设置导航"
          className="hidden min-h-0 flex-col border-e border-border bg-panel md:flex"
        >
          <div className="flex h-11 shrink-0 items-center gap-2 border-b border-border px-3">
            {!sidebarOpen && (
              <>
                <SidebarTrigger className="size-7 text-muted-foreground hover:text-foreground" />
                <Separator orientation="vertical" className="h-3.5" />
              </>
            )}
            <h2 className="text-sm font-medium text-foreground">设置</h2>
          </div>

          <div className="min-h-0 flex-1 overflow-y-auto px-2 py-2.5">
            <div className="space-y-0.5">
              <p className="px-2 pb-1 text-[11px] font-medium text-muted-foreground">系统配置</p>
              {SETTINGS_TABS.map((item) => {
                const Icon = item.icon
                const selected = activeTab === item.id
                return (
                  <button
                    key={item.id}
                    type="button"
                    aria-current={selected ? 'page' : undefined}
                    onClick={() => setActiveTab(item.id)}
                    className={`flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition-all ${
                      selected ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
                    }`}
                  >
                    <Icon size={13.5} strokeWidth={1.6} className="shrink-0" />
                    <span className="truncate">{item.label}</span>
                  </button>
                )
              })}
            </div>
          </div>

          <div className="shrink-0 space-y-0.5 border-t border-border p-2.5">
            <p className="px-2 pb-1 text-[11px] font-medium text-muted-foreground">快捷入口</p>
            <Link
              to="/plugins"
              className="flex items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-xs text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground"
            >
              <span className="inline-flex min-w-0 items-center gap-2">
                <Puzzle size={13} strokeWidth={1.6} className="shrink-0" />
                <span className="truncate">插件与能力</span>
              </span>
              {pluginSummary && (
                <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] tabular-nums text-muted-foreground">
                  {pluginSummary.enabled}/{pluginSummary.total}
                </span>
              )}
            </Link>
            <Link
              to="/credentials"
              className="flex items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-xs text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground"
            >
              <span className="inline-flex min-w-0 items-center gap-2">
                <KeyRound size={13} strokeWidth={1.6} className="shrink-0" />
                <span className="truncate">系统凭证 Vault</span>
              </span>
              <ChevronRight size={12} className="shrink-0 opacity-60" />
            </Link>
            <Link
              to="/devices"
              className="flex items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-xs text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground"
            >
              <span className="inline-flex min-w-0 items-center gap-2">
                <MonitorSmartphone size={13} strokeWidth={1.6} className="shrink-0" />
                <span className="truncate">设备管理</span>
              </span>
              <ChevronRight size={12} className="shrink-0 opacity-60" />
            </Link>
          </div>
        </aside>

        {/* Main category content pane */}
        <section className="flex min-h-0 min-w-0 flex-col overflow-hidden">
          <div className="hidden h-11 shrink-0 items-center gap-2.5 border-b border-border px-6 md:flex">
            <h1 className="shrink-0 text-sm font-medium text-foreground">{currentMeta.label}</h1>
            <span className="text-muted-foreground/40">·</span>
            <p className="min-w-0 truncate text-xs text-muted-foreground">{currentMeta.desc}</p>
          </div>

          <div className="min-h-0 flex-1 overflow-y-auto px-4 py-5 pb-[calc(env(safe-area-inset-bottom)+5rem)] md:px-6 md:py-6 md:pb-[max(1.5rem,env(safe-area-inset-bottom))]">
            <div className={`w-full space-y-6 ${wideLayout ? 'max-w-5xl' : 'max-w-4xl'}`}>
              {activeTab === 'host' && (
                <div className="space-y-6">
                  <DeviceHostsHub />
                  <WebAccessCard />
                  <WebDavCard />
                  <VaultStorageCard />
                </div>
              )}

              {activeTab === 'models' && <LlmProviderManager />}

              {activeTab === 'security' && (
                <div className="space-y-6">
                  <SecurityPolicyManager />
                  <SettingsGroup
                    title="外部系统凭证 (Vault)"
                    description="AES-256-GCM 加密托管 API Token、OAuth2、数据库、SSH 私钥与 Web 登录凭据。"
                    label="外部系统凭证"
                  >
                    <SettingsListRow
                      to="/credentials"
                      icon={<KeyRound size={16} strokeWidth={1.6} />}
                      title="打开外部系统凭证管理"
                      description="支持智能体无明文注入调用与操作审计。"
                    />
                  </SettingsGroup>
                </div>
              )}

              {activeTab === 'general' && (
                <div className="space-y-6">
                  <AppearanceSection />
                  <AppUpdateCard />
                  <SettingsGroup
                    title="扩展与设备入口"
                    description="管理插件技能包、市场以及远程工作设备。"
                    label="扩展与设备"
                  >
                    <SettingsListRow
                      to="/plugins"
                      icon={<Puzzle size={16} strokeWidth={1.6} />}
                      title="插件与能力"
                      description="统一管理 Skill 插件、SOP 技能包、官方插件市场与外部服务。"
                      badge={
                        pluginSummary ? (
                          <span className="rounded bg-muted px-1.5 py-0.5 text-[11px] tabular-nums text-muted-foreground">
                            {pluginSummary.enabled}/{pluginSummary.total} 已启用
                          </span>
                        ) : null
                      }
                    />
                    <SettingsListRow
                      to="/devices"
                      icon={<MonitorSmartphone size={16} strokeWidth={1.6} />}
                      title="设备管理"
                      description="查看当前接入的全盘工作节点、手机桌面与 ACP 状态。"
                    />
                  </SettingsGroup>
                  <ClientManager />
                </div>
              )}

              {activeTab === 'advanced' && <ConfigCenter />}
            </div>
          </div>
        </section>
      </div>
    </main>
  )
}

function AppearanceSection() {
  const { theme, setTheme } = useTheme()

  return (
    <SettingsGroup
      title="外观"
      description="界面亮暗模式与深色配色方案。"
      label="外观"
    >
      <SettingsRow
        title="主题模式"
        description="切换浅色、深色或跟随系统。"
        control={
          <div className="inline-grid grid-cols-3 gap-1 rounded-lg bg-muted p-1">
            {PRIMARY_THEMES.map((item) => {
              const selected = theme === item.id
              return (
                <button
                  key={item.id}
                  type="button"
                  aria-pressed={selected}
                  onClick={() => setTheme(item.id)}
                  className={`inline-flex h-7 items-center justify-center gap-1.5 rounded-md px-2.5 text-xs transition-colors ${
                    selected
                      ? 'bg-background font-medium text-foreground shadow-2xs dark:bg-surface-3/70'
                      : 'font-normal text-muted-foreground hover:text-foreground'
                  }`}
                >
                  {item.id === 'light' ? (
                    <Sun size={12} strokeWidth={1.5} />
                  ) : item.id === 'system' ? (
                    <Monitor size={12} strokeWidth={1.5} />
                  ) : (
                    <span
                      className="size-2.5 rounded-full border border-border-accent"
                      style={{ backgroundColor: item.swatch }}
                    />
                  )}
                  <span>{item.label}</span>
                </button>
              )
            })}
          </div>
        }
      />
      <SettingsRow
        title="深色主题变体"
        description="默认青松深色，或切换冷灰、午夜、暖陶、雾蓝与纯黑。"
        control={
          <div className="flex flex-wrap gap-1.5 sm:justify-end">
            {DARK_VARIANTS.map((item) => {
              const selected = theme === item.id
              return (
                <button
                  key={item.id}
                  type="button"
                  aria-pressed={selected}
                  onClick={() => setTheme(item.id)}
                  className={`inline-flex h-7 items-center gap-1.5 rounded-md border px-2.5 text-xs transition-colors ${
                    selected
                      ? 'border-foreground bg-muted font-medium text-foreground'
                      : 'border-border bg-background font-normal text-muted-foreground hover:border-border-accent hover:text-foreground'
                  }`}
                >
                  <span
                    className="size-2.5 shrink-0 rounded-full border border-border-accent"
                    style={{ backgroundColor: item.swatch }}
                  />
                  <span>{item.label}</span>
                </button>
              )
            })}
          </div>
        }
      />
    </SettingsGroup>
  )
}
