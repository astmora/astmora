import { useQuery } from '@tanstack/react-query'
import { useNavigate, useRouterState } from '@tanstack/react-router'
import {
  Bell,
  BookOpen,
  BrainCircuit,
  ClipboardList,
  Cpu,
  FileText,
  Folder,
  Home,
  Info,
  KeyRound,
  Laptop,
  LayoutGrid,
  MessageSquare,
  MonitorSmartphone,
  Network,
  Palette as PaletteIcon,
  PanelBottom,
  Plus,
  Puzzle,
  Server,
  Settings,
  Users,
  Zap,
} from 'lucide-react'
import { useEffect, useState } from 'react'

import { effectiveGroupKind, listAgents, listGroups, SERVICE_NOTICES_ID } from '@/api'
import { APPS_QUERY_KEY, fetchAppsState, openExternalUrl } from '@/components/apps/api'
import { AppTileIcon } from '@/components/apps/app-icon'
import { openHubConsole } from '@/components/home/hub-gatekeeper-dialog'
import { fetchPlugins } from '@/components/plugins/api'
import { collectPluginCommands, dispatchPluginToast } from '@/lib/plugin-contributions'
import { executePluginAction } from '@/lib/plugin-runtime-host'
import { buildSidebarNavItems } from '@/lib/sidebar-nav'
import {
  CommandDialog,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  CommandSeparator,
} from '@/components/ui/command'
import { Face, GroupAvatar } from '@/face'
import { searchWorkspaceFilesApi, type FileSearchHit } from '@/lib/file-ops'
import { toggleStatusBarVisible, useStatusBarVisible } from '@/lib/status-bar'
import { displayName, hubDisplayName, sortAgents, subtitle } from '@/people'
import {
  activeSpaceSummary,
  apiUrl,
  HOSTS_UPDATED_EVENT,
  listSavedHosts,
  openSpaceSwitcher,
  SPACE_SWITCHED_EVENT,
  switchToLocalSpace,
  switchToSavedHost,
  type ActiveSpaceSummary,
  type SavedHostProfile,
} from '@/server-base'
import { WORKBENCH_THEMES, useTheme } from '@/theme'

const OPEN_EVENT = 'astmora:open-command'

export function openCommandMenu() {
  window.dispatchEvent(new CustomEvent(OPEN_EVENT))
}

type KbSearchHit = {
  doc_id?: string
  title?: string
  heading_path?: string
  line_start?: number
  snippet?: string
}

export function CommandMenu() {
  const [open, setOpen] = useState(false)
  const [search, setSearch] = useState('')
  const [fileHits, setFileHits] = useState<FileSearchHit[]>([])
  const [kbHits, setKbHits] = useState<KbSearchHit[]>([])
  const [searchingFiles, setSearchingFiles] = useState(false)
  const navigate = useNavigate()
  const { theme, setTheme } = useTheme()
  const statusBarVisible = useStatusBarVisible()
  const [savedHosts, setSavedHosts] = useState<SavedHostProfile[]>(() => listSavedHosts())
  const [currentSpace, setCurrentSpace] = useState<ActiveSpaceSummary>(() => activeSpaceSummary())
  const fileClient = useRouterState({
    select: (state) => {
      if (!state.location.pathname.startsWith('/files')) return ''
      const search = state.location.search as { client?: unknown }
      return typeof search.client === 'string' ? search.client : ''
    },
  })
  const agents = useQuery({ queryKey: ['agents'], queryFn: listAgents, enabled: open })
  const hubName = hubDisplayName(agents.data)
  const groupsQuery = useQuery({
    queryKey: ['groups'],
    queryFn: () => listGroups('mine'),
    enabled: open,
    staleTime: 10_000,
    retry: false,
  })
  const visibleGroups = (groupsQuery.data?.groups ?? []).filter(
    (g) => effectiveGroupKind(g) !== 'state_machine',
  )
  const appsState = useQuery({
    queryKey: APPS_QUERY_KEY,
    queryFn: fetchAppsState,
    enabled: open,
    staleTime: 15_000,
    retry: false,
  })
  const pluginsState = useQuery({
    queryKey: ['plugins'],
    queryFn: fetchPlugins,
    enabled: open,
    staleTime: 15_000,
    retry: false,
  })
  const pluginNavItems = buildSidebarNavItems(pluginsState.data?.plugins ?? [], [], {
    includeHiddenPlugins: true,
  })
  const pluginCommands = collectPluginCommands(pluginsState.data?.plugins ?? [])

  useEffect(() => {
    if (!open) {
      setSearch('')
      setFileHits([])
      setKbHits([])
      setSearchingFiles(false)
      return
    }
    const q = search.trim()
    if (fileClient || q.length < 2) {
      setFileHits([])
      setKbHits([])
      setSearchingFiles(false)
      return
    }
    const controller = new AbortController()
    let cancelled = false
    setSearchingFiles(true)
    const timer = window.setTimeout(() => {
      void (async () => {
        try {
          const [filesRes, kbRes] = await Promise.all([
            searchWorkspaceFilesApi({ q, includeContent: true, limit: 8 })
              .then((res) => res.items)
              .catch(() => [] as FileSearchHit[]),
            fetch(apiUrl('/api/library/kb/search'), {
              method: 'POST',
              headers: { 'Content-Type': 'application/json' },
              body: JSON.stringify({ scope: { agent_id: '', is_hub: true }, query: q, limit: 6 }),
              signal: controller.signal,
            })
              .then((r) => (r.ok ? r.json() : null))
              .then((body: { hits?: KbSearchHit[] } | null) =>
                Array.isArray(body?.hits) ? body.hits : ([] as KbSearchHit[]),
              )
              .catch(() => [] as KbSearchHit[]),
          ])
          if (!cancelled) {
            setFileHits(filesRes)
            setKbHits(kbRes)
          }
        } finally {
          if (!cancelled) setSearchingFiles(false)
        }
      })()
    }, 180)
    return () => {
      cancelled = true
      controller.abort()
      window.clearTimeout(timer)
    }
  }, [fileClient, open, search])

  useEffect(() => {
    const syncSpace = () => {
      setSavedHosts(listSavedHosts())
      setCurrentSpace(activeSpaceSummary())
    }
    window.addEventListener(HOSTS_UPDATED_EVENT, syncSpace)
    window.addEventListener(SPACE_SWITCHED_EVENT, syncSpace)
    return () => {
      window.removeEventListener(HOSTS_UPDATED_EVENT, syncSpace)
      window.removeEventListener(SPACE_SWITCHED_EVENT, syncSpace)
    }
  }, [])

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key.toLowerCase() !== 'k' || !(event.metaKey || event.ctrlKey)) return
      event.preventDefault()
      setOpen((value) => !value)
    }
    const onOpen = () => setOpen(true)
    window.addEventListener('keydown', onKey)
    window.addEventListener(OPEN_EVENT, onOpen)
    return () => {
      window.removeEventListener('keydown', onKey)
      window.removeEventListener(OPEN_EVENT, onOpen)
    }
  }, [])

  return (
    <CommandDialog open={open} onOpenChange={setOpen} title="搜索" description="搜索消息、工作区文件或跳转到页面">
      <CommandInput
        value={search}
        onValueChange={setSearch}
        placeholder="搜索消息、工作区文件、资料库或页面…"
      />
      <CommandList>
        <CommandEmpty>{agents.isLoading || searchingFiles ? '正在读取…' : '没有匹配结果'}</CommandEmpty>
        {!fileClient && fileHits.length > 0 && (
          <>
            <CommandGroup heading="工作区文件">
              {fileHits.map((hit) => {
                const line = hit.snippets[0]?.line
                const snippet = hit.snippets[0]?.text ?? ''
                return (
                  <CommandItem
                    key={`file:${hit.path}`}
                    value={`文件 file ${search} ${hit.name} ${hit.path} ${snippet}`}
                    onSelect={() => {
                      setOpen(false)
                      void navigate({
                        to: '/files',
                        search: line
                          ? { path: hit.path, client: fileClient, line }
                          : { path: hit.path, client: fileClient },
                      })
                    }}
                  >
                    <FileText size={16} strokeWidth={1.5} className="text-brand" />
                    <span className="truncate font-normal">{hit.name}</span>
                    <span className="ms-auto max-w-[46%] truncate font-mono text-[11px] text-muted-foreground">
                      {line ? `${hit.path}:L${line}` : hit.path}
                    </span>
                  </CommandItem>
                )
              })}
            </CommandGroup>
            <CommandSeparator />
          </>
        )}
        {!fileClient && kbHits.length > 0 && (
          <>
            <CommandGroup heading="资料库知识">
              {kbHits.map((hit, idx) => (
                <CommandItem
                  key={`kb:${hit.doc_id ?? ''}:${idx}`}
                  value={`资料库 knowledge ${search} ${hit.title ?? ''} ${hit.heading_path ?? ''} ${hit.snippet ?? ''}`}
                  onSelect={() => {
                    setOpen(false)
                    void navigate({ to: '/library' })
                  }}
                >
                  <BookOpen size={16} strokeWidth={1.5} className="text-emerald-400" />
                  <span className="truncate font-normal">{hit.title || hit.heading_path || '知识条目'}</span>
                  <span className="ms-auto max-w-[46%] truncate text-[11px] text-muted-foreground">
                    {hit.heading_path || hit.snippet || '资料库'}
                  </span>
                </CommandItem>
              ))}
            </CommandGroup>
            <CommandSeparator />
          </>
        )}
        <CommandGroup heading="消息">
          <CommandItem
            value="创建智能体 新建专家 角色模板 蓝图 create agent spawn template blueprint"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/', search: { agent: '', window: '' } })
              requestAnimationFrame(() => {
                window.dispatchEvent(new CustomEvent('astmora:open-agent-creator'))
              })
            }}
          >
            <Plus size={16} strokeWidth={1.6} className="text-muted-foreground" />
            <span className="truncate font-normal">创建智能体 / 专家</span>
            <span className="ms-auto truncate text-xs text-muted-foreground">选择角色模板或自由配置</span>
          </CommandItem>
          <CommandItem
            value="服务通知 报错 错误 警告 告警 service notices alerts"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/', search: { agent: SERVICE_NOTICES_ID, window: '' } })
            }}
          >
            <Bell size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span className="truncate font-normal">服务通知</span>
            <span className="ms-auto truncate text-xs text-muted-foreground">系统报错与告警</span>
          </CommandItem>
          {sortAgents(agents.data ?? []).map((item) => {
            const title = displayName(item)
            const role = subtitle(item)
            return (
              <CommandItem
                key={item.id}
                value={`${title} ${role} ${item.id}`}
                onSelect={() => {
                  setOpen(false)
                  void navigate({ to: '/', search: { agent: item.id, window: '' } })
                }}
              >
                <Face name={title} seed={item.id} className="size-5 text-[10px]" />
                <span className="truncate font-normal">{title}</span>
                {role && <span className="ms-auto truncate text-xs text-muted-foreground">{role}</span>}
              </CommandItem>
            )
          })}
        </CommandGroup>
        {visibleGroups.length > 0 && (
          <>
            <CommandSeparator />
            <CommandGroup heading="协作群聊">
              {visibleGroups.map((g) => {
                const kind = effectiveGroupKind(g)
                const tag = g.is_account_mesh_all
                  ? '组网全员'
                  : kind === 'local_chat'
                    ? '本地群'
                    : g.is_default
                      ? '官方群'
                      : '加密群'
                return (
                  <CommandItem
                    key={`group:${g.id}`}
                    value={`群聊 group ${tag} ${g.name || ''} ${g.description || ''} ${g.id}`}
                    onSelect={() => {
                      setOpen(false)
                      void navigate({ to: '/home', search: { group: g.id } })
                    }}
                  >
                    <GroupAvatar
                      members={groupsQuery.data?.groupAvatars?.[g.id] ?? []}
                      fallbackName={g.name || '群聊'}
                      fallbackSeed={g.id}
                      size={20}
                    />
                    <span className="truncate font-normal">
                      {g.name || `群聊 ${g.id.slice(0, 6)}`}
                    </span>
                    <span className="ms-auto shrink-0 text-xs text-muted-foreground">
                      {tag} · {g.member_count ?? 0} 成员
                    </span>
                  </CommandItem>
                )
              })}
            </CommandGroup>
          </>
        )}
        <CommandSeparator />
        <CommandGroup heading="模式与主机切换">
          <CommandItem
            value="主机模式 本机中枢 host local space 空间 主机 切换 localhost"
            onSelect={() => {
              setOpen(false)
              void switchToLocalSpace().catch(() => openSpaceSwitcher())
            }}
          >
            <Laptop size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>主机模式（本机中枢）</span>
            {!currentSpace.isRemote && (
              <span className="ms-auto text-xs text-muted-foreground">当前</span>
            )}
          </CommandItem>
          {savedHosts.map((host) => {
            const isCurrent =
              currentSpace.isRemote &&
              (currentSpace.daemonId === host.daemonId || currentSpace.url === host.activeUrl)
            return (
              <CommandItem
                key={host.daemonId}
                value={`接入模式 join host space 空间 主机 切换 ${host.name} ${host.daemonId} ${host.activeUrl}`}
                onSelect={() => {
                  setOpen(false)
                  void switchToSavedHost(host).catch(() => openSpaceSwitcher())
                }}
              >
                <Server size={16} strokeWidth={1.5} className="text-muted-foreground" />
                <span className="truncate font-normal">接入模式 → {host.name}</span>
                <span className="ms-auto truncate font-mono text-xs text-muted-foreground">
                  {isCurrent ? '当前' : host.activeUrl}
                </span>
              </CommandItem>
            )
          })}
        </CommandGroup>
        <CommandSeparator />
        {pluginCommands.length > 0 && (
          <>
            <CommandGroup heading="插件命令">
              {pluginCommands.map((cmd) => (
                <CommandItem
                  key={`plugin-cmd:${cmd.key}`}
                  value={`插件 命令 plugin command ${cmd.category} ${cmd.pluginName} ${cmd.title} ${cmd.description} ${cmd.id}`}
                  onSelect={() => {
                    setOpen(false)
                    void executePluginAction(cmd.pluginId, cmd.action, {
                      navigate: (opts) => navigate(opts as never),
                      plugins: pluginsState.data?.plugins ?? [],
                    }).catch((err: unknown) => {
                      dispatchPluginToast(
                        err instanceof Error ? err.message : '执行插件命令失败',
                        'error',
                      )
                    })
                  }}
                >
                  <Puzzle size={15} strokeWidth={1.6} className="text-brand dark:text-brand-bright" />
                  <span className="truncate font-normal">
                    <span className="me-1.5 text-muted-foreground">{cmd.category}:</span>
                    <span>{cmd.title}</span>
                  </span>
                  {cmd.shortcut ? (
                    <kbd className="ms-auto shrink-0 rounded border border-border-accent bg-background px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                      {cmd.shortcut}
                    </kbd>
                  ) : cmd.description ? (
                    <span className="ms-auto max-w-[40%] truncate text-xs text-muted-foreground">
                      {cmd.description}
                    </span>
                  ) : null}
                </CommandItem>
              ))}
            </CommandGroup>
            <CommandSeparator />
          </>
        )}
        {pluginNavItems.length > 0 && (
          <>
            <CommandGroup heading="工作台应用">
              {pluginNavItems.map((nav) => (
                <CommandItem
                  key={nav.entryKey}
                  value={`工作台应用 应用 插件 app plugin nav ${nav.title} ${nav.sourceId} ${nav.url} ${nav.subtitle ?? ''}`}
                  onSelect={() => {
                    setOpen(false)
                    if (nav.openMode === 'external') {
                      void openExternalUrl(nav.url).catch(() => {})
                    } else {
                      void navigate({ to: '/ext', search: { id: nav.entryKey } })
                    }
                  }}
                >
                  <AppTileIcon
                    size="sm"
                    item={{
                      title: nav.title,
                      kind: 'web',
                      target: nav.url,
                      lan_url: nav.lanUrl,
                      icon_kind: nav.iconKind,
                      icon_value: nav.iconValue,
                      accent_color: nav.accentColor,
                    }}
                  />
                  <span className="truncate font-normal">{nav.title}</span>
                  <span className="ms-auto max-w-[44%] truncate text-xs text-muted-foreground">
                    {nav.openMode === 'external' ? '外部打开' : '工作台应用'}
                  </span>
                </CommandItem>
              ))}
            </CommandGroup>
            <CommandSeparator />
          </>
        )}
        {(appsState.data?.items?.length ?? 0) > 0 && (
          <>
            <CommandGroup heading="常用应用与网页">
              {(appsState.data?.items ?? []).slice(0, 12).map((app) => (
                <CommandItem
                  key={`app:${app.id}`}
                  value={`应用 app ${app.title} ${app.subtitle} ${app.target} ${app.lan_url}`}
                  onSelect={() => {
                    setOpen(false)
                    void navigate({ to: '/apps', search: { launch: app.id } })
                  }}
                >
                  <AppTileIcon item={app} size="sm" />
                  <span className="truncate font-normal">{app.title}</span>
                  <span className="ms-auto max-w-[44%] truncate text-xs text-muted-foreground">
                    {app.kind === 'local'
                      ? '本机软件'
                      : app.subtitle || app.target}
                  </span>
                </CommandItem>
              ))}
            </CommandGroup>
            <CommandSeparator />
          </>
        )}
        <CommandGroup heading="页面">
          <CommandItem
            value="应用 应用中心 应用商店 启动台 桌面 常用软件 常用网页 apps store launchpad desktop"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/apps', search: {} })
            }}
          >
            <LayoutGrid size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>应用中心 · 工作台应用与网页</span>
            <span className="ms-auto truncate text-xs text-muted-foreground">工作台应用、应用商店、本地软件与网页</span>
          </CommandItem>
          <CommandItem
            value="首页 个人中枢 仪表盘 home dashboard"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/home' })
            }}
          >
            <Home size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>首页 · 个人中枢</span>
            <span className="ms-auto truncate text-xs text-muted-foreground">暗黑微光个人工作台</span>
          </CommandItem>
          <CommandItem
            value="消息 messages chat"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/', search: { agent: '', window: '' } })
            }}
          >
            <MessageSquare size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>消息</span>
          </CommandItem>
          <CommandItem
            value="文件管理 files"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/files', search: { path: '', client: fileClient } })
            }}
          >
            <Folder size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>文件管理</span>
          </CommandItem>
          <CommandItem
            value="资料库 记忆 知识库 文档 媒体 星图 library memory vault kb media"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/library' })
            }}
          >
            <BookOpen size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>资料库</span>
            <span className="ms-auto truncate text-xs text-muted-foreground">记忆流水线、文档知识与媒体库</span>
          </CommandItem>
          <CommandItem
            value="能力中心 技能 扩展 插件管理 外部服务 插件 capabilities skills plugins external blueprints mcp"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/plugins' })
            }}
          >
            <Puzzle size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>能力中心</span>
            <span className="ms-auto truncate text-xs text-muted-foreground">智能体技能、系统扩展、角色模板与 MCP 服务</span>
          </CommandItem>
          <CommandItem
            value="任务中心 工单 任务卡 执行链路 验收 diff tasks tickets work orders"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/tasks', search: {} })
            }}
          >
            <ClipboardList size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>任务中心</span>
            <span className="ms-auto truncate text-xs text-muted-foreground">全智能体任务卡、执行链路、隔离分支验收与复盘</span>
          </CommandItem>
          <CommandItem
            value="触发器 定时 cron webhook 外部触发 自动化 脚本 triggers schedule"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/triggers' })
            }}
          >
            <Zap size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>触发器</span>
            <span className="ms-auto truncate text-xs text-muted-foreground">定时任务、外部 Webhook 与自动化脚本</span>
          </CommandItem>
          <CommandItem
            value={`${hubName} 智能中枢 自动优化 优化建议 检查 巡检 设置 hub console gatekeeper autonomy evolution patrol`}
            onSelect={() => {
              setOpen(false)
              openHubConsole('evolution')
            }}
          >
            <BrainCircuit size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>{hubName} · 自动优化</span>
            <span className="ms-auto truncate text-xs text-muted-foreground">查看优化建议、自动处理与运行状态</span>
          </CommandItem>
          <CommandItem
            value="凭证管理 密钥 外部系统 token secret credentials vault"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/credentials' })
            }}
          >
            <KeyRound size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>凭证管理</span>
            <span className="ms-auto truncate text-xs text-muted-foreground">外部系统加密凭证库</span>
          </CommandItem>
          <CommandItem
            value="通讯录 contacts"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/contacts', search: { agent: '' } })
            }}
          >
            <Users size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>通讯录</span>
          </CommandItem>
          <CommandItem
            value="设备管理 devices hosts"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/settings', search: { tab: 'devices' } })
            }}
          >
            <MonitorSmartphone size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>设备管理</span>
            <span className="ms-auto truncate text-xs text-muted-foreground">设置 · 多设备接入与在线终端</span>
          </CommandItem>
          <CommandItem
            value="网络管理 虚拟网卡 tun 出口代理 子网跳板 network proxy exit"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/settings', search: { tab: 'network' } })
            }}
          >
            <Network size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>网络管理 · 虚拟网卡</span>
            <span className="ms-auto truncate text-xs text-muted-foreground">设置 · 虚拟网卡 (TUN)、出口与跳板</span>
          </CommandItem>
          <CommandItem
            value="模型与引擎 算力分享 models providers acp compute share"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/settings', search: { tab: 'models' } })
            }}
          >
            <Cpu size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>模型与引擎 · 算力分享</span>
            <span className="ms-auto truncate text-xs text-muted-foreground">设置 · API 渠道、ACP 与算力分享</span>
          </CommandItem>
          <CommandItem
            value="关于 检查更新 版本 发布中心 about update version"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/settings', search: { tab: 'about' } })
            }}
          >
            <Info size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>关于 · 检查更新</span>
            <span className="ms-auto truncate text-xs text-muted-foreground">设置 · 版本信息与软件更新</span>
          </CommandItem>
          <CommandItem
            value="设置 settings"
            onSelect={() => {
              setOpen(false)
              void navigate({ to: '/settings' })
            }}
          >
            <Settings size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>设置</span>
          </CommandItem>
        </CommandGroup>
        <CommandSeparator />
        <CommandGroup heading="外观">
          <CommandItem
            value="底部栏 状态栏 statusbar bottom bar 切换 显示 隐藏"
            onSelect={() => {
              toggleStatusBarVisible()
              setOpen(false)
            }}
          >
            <PanelBottom size={16} strokeWidth={1.5} className="text-muted-foreground" />
            <span>{statusBarVisible ? '隐藏底部状态栏' : '显示底部状态栏'}</span>
            <span className="ms-auto text-xs text-muted-foreground">
              {statusBarVisible ? '已开启' : '已隐藏'}
            </span>
          </CommandItem>
          {WORKBENCH_THEMES.map((item) => (
            <CommandItem
              key={item.id}
              value={`主题 theme ${item.id} ${item.label}`}
              onSelect={() => {
                setTheme(item.id)
                setOpen(false)
              }}
            >
              {item.swatch ? (
                <span
                  className="size-3.5 shrink-0 rounded-full border border-border-accent"
                  style={{ backgroundColor: item.swatch }}
                />
              ) : (
                <PaletteIcon size={16} strokeWidth={1.5} className="text-muted-foreground" />
              )}
              <span>主题：{item.label}</span>
              {theme === item.id && <span className="ms-auto text-xs text-muted-foreground">当前</span>}
            </CommandItem>
          ))}
        </CommandGroup>
      </CommandList>
    </CommandDialog>
  )
}
