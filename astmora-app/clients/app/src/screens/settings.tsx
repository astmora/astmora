import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Link, useNavigate } from '@tanstack/react-router'
import { useTabRouteSearch } from '@/lib/tab-route-context'
import {
  ArrowUpDown,
  ChevronRight,
  Cpu,
  CreditCard,
  Info,
  KeyRound,
  MessagesSquare,
  Monitor,
  MonitorSmartphone,
  Network,
  Puzzle,
  Server,
  Shield,
  SlidersHorizontal,
  Sun,
} from 'lucide-react'

import { BillingPlanCard } from '@/components/billing-plan-card'
import { ChannelsManager } from '@/components/channels-manager'
import { ClientManager } from '@/components/client-manager'
import { ComputeShareCard } from '@/components/compute-share-card'
import { ConfigCenter } from '@/components/config-center'
import { DeviceHostsHub } from '@/components/device-hosts-hub'
import { DesktopPetCard } from '@/components/desktop-pet-card'
import { DeviceManager } from '@/components/device-manager'
import { EnhancedCapabilitiesCard } from '@/components/enhanced-capabilities-card'
import { LlmProviderManager } from '@/components/llm-provider-manager'
import { ModelGroupsCard } from '@/components/model-groups-card'
import { NetworkManagementPanel } from '@/components/network-management-panel'
import { PhoneBar } from '@/components/phone-bar'
import { fetchPlugins } from '@/components/plugins/api'
import { SecurityPolicyManager } from '@/components/security-policy-manager'
import { Separator } from '@/components/ui/separator'
import { SettingsGroup, SettingsListRow, SettingsRow } from '@/components/ui/settings-rows'
import { SidebarTrigger } from '@/components/ui/sidebar'
import { WebAccessCard } from '@/components/web-access-card'
import {
  AboutAstmoraSection,
  DesktopTrayCard,
  useAvailableUpdate,
} from '@/components/update-manager'
import { WebDavCard } from '@/components/files/WebDavCard'
import { VaultStorageCard } from '@/components/library/VaultStorageCard'
import {
  DEFAULT_SETTINGS_TAB,
  SETTINGS_TAB_LABELS,
  type SettingsTab,
} from '@/lib/settings-tabs'
import { WORKBENCH_THEMES, useTheme } from '@/theme'

export type { SettingsTab }

const SETTINGS_TABS: Array<{
  id: SettingsTab
  label: string
  desc: string
  icon: typeof Server
}> = [
  {
    id: 'devices',
    label: SETTINGS_TAB_LABELS.devices,
    desc: '多设备添加与切换接入、在线终端与工作客户端',
    icon: MonitorSmartphone,
  },
  {
    id: 'billing',
    label: SETTINGS_TAB_LABELS.billing,
    desc: '个人版方案梯度、全免费/订阅模式状态、设备配额与模型额度',
    icon: CreditCard,
  },
  {
    id: 'network',
    label: SETTINGS_TAB_LABELS.network,
    desc: '虚拟网卡 (TUN)、出口节点、智能分流代理、子网跳板与端口转发',
    icon: Network,
  },
  {
    id: 'host',
    label: SETTINGS_TAB_LABELS.host,
    desc: '本机 Web 远程访问、WebDAV 磁盘挂载与工作区存储',
    icon: Server,
  },
  {
    id: 'channels',
    label: SETTINGS_TAB_LABELS.channels,
    desc: '个人微信、企业微信、飞书、Telegram 与自定义 Webhook 接入',
    icon: MessagesSquare,
  },
  {
    id: 'models',
    label: SETTINGS_TAB_LABELS.models,
    desc: 'LLM API 渠道、模型路由、本地 ACP 引擎与算力分享',
    icon: Cpu,
  },
  {
    id: 'security',
    label: SETTINGS_TAB_LABELS.security,
    desc: '权限沙箱、审批规则与外部系统凭证 Vault',
    icon: Shield,
  },
  {
    id: 'general',
    label: SETTINGS_TAB_LABELS.general,
    desc: '悬浮机器人、主题配色与插件能力',
    icon: Sun,
  },
  {
    id: 'advanced',
    label: SETTINGS_TAB_LABELS.advanced,
    desc: '服务端环境变量、代理与 .env 导入导出',
    icon: SlidersHorizontal,
  },
  {
    id: 'about',
    label: SETTINGS_TAB_LABELS.about,
    desc: '版本信息、软件更新检查与发布中心',
    icon: Info,
  },
]

const PRIMARY_THEMES = WORKBENCH_THEMES.filter((item) => item.group === 'primary')
const LIGHT_VARIANTS = [
  { id: 'light' as const, label: '纯净白', swatch: '#FFFFFF' },
  ...WORKBENCH_THEMES.filter((item) => item.group === 'variant' && item.tone === 'light'),
]
const DARK_VARIANTS = [
  { id: 'dark' as const, label: '青松', swatch: '#2D8B62' },
  ...WORKBENCH_THEMES.filter((item) => item.group === 'variant' && item.tone !== 'light'),
]

const ACTIVE_NAV_CLASS =
  'bg-[var(--list-selected)] text-foreground font-medium shadow-[0_1px_2px_rgba(0,0,0,0.04)] ring-1 ring-[var(--list-selected-border)]'
const INACTIVE_NAV_CLASS =
  'text-muted-foreground hover:bg-background/70 hover:text-foreground dark:hover:bg-muted/50'

type ModelsSubTab = 'providers' | 'groups' | 'capabilities' | 'share'

const MODELS_SUB_TABS: ReadonlyArray<{
  id: ModelsSubTab
  label: string
  icon: typeof Cpu
}> = [
  { id: 'providers', label: '渠道与模型', icon: Cpu },
  { id: 'groups', label: '能力分组', icon: ArrowUpDown },
  { id: 'capabilities', label: '增强能力', icon: SlidersHorizontal },
  { id: 'share', label: '算力分享', icon: KeyRound },
]

export function Settings() {
  const { tab: searchTab } = useTabRouteSearch('/settings')
  const navigate = useNavigate()
  const activeTab: SettingsTab = searchTab ?? DEFAULT_SETTINGS_TAB
  const [modelsSubTab, setModelsSubTab] = useState<ModelsSubTab>('providers')
  const availableUpdate = useAvailableUpdate()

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
  const wideLayout =
    activeTab === 'devices' ||
    activeTab === 'network' ||
    activeTab === 'models' ||
    activeTab === 'advanced' ||
    activeTab === 'channels'

  return (
    <main className="flex h-full min-h-0 flex-col overflow-hidden bg-background">
      <PhoneBar navigation={<SidebarTrigger />} title="设置" subtitle={currentMeta.label} />

      {/* Mobile horizontal category switcher */}
      <nav
        aria-label="设置分类"
        className="flex shrink-0 gap-1.5 overflow-x-auto border-b border-border/55 bg-background px-3.5 py-2.5 md:hidden"
      >
        {SETTINGS_TABS.map((item) => {
          const Icon = item.icon
          const selected = activeTab === item.id
          return (
            <button
              key={item.id}
              type="button"
              onClick={() => setActiveTab(item.id)}
              className={`inline-flex h-8 shrink-0 items-center gap-1.5 rounded-full px-3 text-[12.5px] whitespace-nowrap transition-all active:scale-95 ${
                selected
                  ? 'bg-brand font-semibold text-on-brand'
                  : 'bg-muted/70 font-medium text-muted-foreground hover:bg-muted hover:text-foreground'
              }`}
            >
              <Icon size={13.5} strokeWidth={1.7} />
              <span>{item.label}</span>
              {item.id === 'about' && availableUpdate ? (
                <span
                  aria-label="发现新版本"
                  className="size-1.5 shrink-0 rounded-full bg-amber-500"
                />
              ) : null}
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
          <div className="flex h-11 shrink-0 items-center gap-2 border-b border-border/70 px-3.5">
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
                    {item.id === 'about' && availableUpdate ? (
                      <span
                        aria-label="发现新版本"
                        className="ms-auto size-1.5 shrink-0 rounded-full bg-amber-500"
                      />
                    ) : null}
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
                <span className="truncate">能力中心</span>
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
          </div>
        </aside>

        {/* Main category content pane */}
        <section className="flex min-h-0 min-w-0 flex-col overflow-hidden">
          <div className="hidden h-11 shrink-0 items-center border-b border-border px-6 md:flex">
            <div
              className={`mx-auto flex w-full items-center gap-2.5 ${
                wideLayout ? 'max-w-[1600px]' : 'max-w-[1280px]'
              }`}
            >
              <h1 className="shrink-0 text-sm font-medium text-foreground">{currentMeta.label}</h1>
              <span className="text-muted-foreground/40">·</span>
              <p className="min-w-0 truncate text-xs text-muted-foreground">{currentMeta.desc}</p>
            </div>
          </div>

          <div className="min-h-0 flex-1 overflow-y-auto px-4 py-5 pb-[calc(env(safe-area-inset-bottom)+5rem)] md:px-6 md:py-6 md:pb-[max(1.5rem,env(safe-area-inset-bottom))]">
            <div className={`mx-auto w-full space-y-6 ${wideLayout ? 'max-w-[1600px]' : 'max-w-[1280px]'}`}>
              {activeTab === 'devices' && (
                <div className="space-y-6">
                  <DeviceHostsHub />
                  <Separator />
                  <div className="grid grid-cols-1 items-start gap-6 xl:grid-cols-2">
                    <section className="space-y-2.5" aria-label="在线终端与手脚客户端">
                      <div className="flex flex-col gap-0.5">
                        <h2 className="text-sm font-medium text-foreground">当前主机在线终端</h2>
                        <p className="text-xs text-muted-foreground">
                          已连接到当前接入主机的网页、电脑工作端和手机端。
                        </p>
                      </div>
                      <DeviceManager />
                    </section>
                    <ClientManager />
                  </div>
                </div>
              )}

              {activeTab === 'billing' && <BillingPlanCard />}

              {activeTab === 'network' && <NetworkManagementPanel />}

              {activeTab === 'host' && (
                <div className="space-y-6">
                  <WebAccessCard />
                  <WebDavCard />
                  <VaultStorageCard />
                </div>
              )}

              {activeTab === 'channels' && <ChannelsManager />}

              {activeTab === 'models' && (
                <div className="space-y-4">
                  <div
                    role="tablist"
                    aria-label="模型与引擎分区"
                    className="flex flex-wrap items-center gap-1 border-b border-border pb-3"
                  >
                    {MODELS_SUB_TABS.map((sub) => {
                      const SubIcon = sub.icon
                      const active = modelsSubTab === sub.id
                      return (
                        <button
                          key={sub.id}
                          type="button"
                          role="tab"
                          aria-selected={active}
                          onClick={() => setModelsSubTab(sub.id)}
                          className={`inline-flex h-8 items-center gap-1.5 rounded-lg px-3 text-xs transition-all ${
                            active
                              ? ACTIVE_NAV_CLASS
                              : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                          }`}
                        >
                          <SubIcon size={13} strokeWidth={1.65} className="shrink-0" />
                          <span>{sub.label}</span>
                        </button>
                      )
                    })}
                  </div>
                  {modelsSubTab === 'providers' && <LlmProviderManager />}
                  {modelsSubTab === 'groups' && <ModelGroupsCard />}
                  {modelsSubTab === 'capabilities' && <EnhancedCapabilitiesCard />}
                  {modelsSubTab === 'share' && <ComputeShareCard />}
                </div>
              )}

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
                  <DesktopPetCard />
                  <AppearanceSection />
                  <DesktopTrayCard />
                  <SettingsGroup
                    title="插件与扩展"
                    description="管理插件、官方市场与角色模板。"
                    label="插件与扩展"
                  >
                    <SettingsListRow
                      to="/plugins"
                      icon={<Puzzle size={16} strokeWidth={1.6} />}
                      title="能力中心"
                      description="统一管理智能体技能、系统扩展、角色模板、能力市场与 MCP 服务（带界面微应用请前往应用中心）。"
                      badge={
                        pluginSummary ? (
                          <span className="rounded bg-muted px-1.5 py-0.5 text-[11px] tabular-nums text-muted-foreground">
                            {pluginSummary.enabled}/{pluginSummary.total} 已启用
                          </span>
                        ) : null
                      }
                    />
                  </SettingsGroup>
                </div>
              )}

              {activeTab === 'advanced' && <ConfigCenter />}

              {activeTab === 'about' && <AboutAstmoraSection />}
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
      description="界面亮暗模式与柔和浅色、深色配色方案。"
      label="外观"
    >
      <SettingsRow
        title="主题模式"
        description="切换浅色、深色或跟随系统。"
        control={
          <div className="inline-grid grid-cols-3 gap-1 rounded-xl bg-muted/80 p-1">
            {PRIMARY_THEMES.map((item) => {
              const selected =
                theme === item.id ||
                (item.id === 'light' && theme === 'ivory')
              return (
                <button
                  key={item.id}
                  type="button"
                  aria-pressed={selected}
                  onClick={() => setTheme(item.id)}
                  className={`inline-flex h-7 items-center justify-center gap-1.5 rounded-lg px-2.5 text-xs transition-all ${
                    selected
                      ? 'bg-background font-medium text-foreground shadow-2xs ring-1 ring-border/60 dark:bg-surface-3/70 dark:ring-border'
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
        title="浅色主题变体"
        description="默认纯净白，或切换更柔和护眼的暖纸 (Ivory) 配色。"
        control={
          <div className="flex flex-wrap gap-1.5 sm:justify-end">
            {LIGHT_VARIANTS.map((item) => {
              const selected = theme === item.id
              return (
                <button
                  key={item.id}
                  type="button"
                  aria-pressed={selected}
                  onClick={() => setTheme(item.id)}
                  className={`inline-flex h-7 items-center gap-1.5 rounded-lg border px-2.5 text-xs transition-all ${
                    selected
                      ? 'border-[var(--list-selected-border)] bg-[var(--list-selected)] font-medium text-foreground shadow-2xs'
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
                  className={`inline-flex h-7 items-center gap-1.5 rounded-lg border px-2.5 text-xs transition-all ${
                    selected
                      ? 'border-[var(--list-selected-border)] bg-[var(--list-selected)] font-medium text-foreground shadow-2xs'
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
