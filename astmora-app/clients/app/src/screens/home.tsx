import { Select } from '@/components/ui/select'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  AlarmClock,
  ArrowUpRight,
  BellRing,
  BookmarkPlus,
  Check,
  Compass,
  Cpu,
  Database,
  ExternalLink,
  Folder,
  Globe,
  LayoutGrid,
  LocateFixed,
  MessageSquare,
  Minus,
  MoonStar,
  Plus,
  Puzzle,
  RefreshCw,
  Search,
  Send,
  ShieldCheck,
  Sparkles,
  Sun,
  Sunset,
  Trash2,
  X,
} from 'lucide-react'
import { type FormEvent, useEffect, useMemo, useState } from 'react'

import {
  type Agent,
  createSchedule,
  getBoardSnapshot,
  getHubGatekeeper,
  listAgents,
  listLlmProviders,
  loadModelCatalog,
  listServiceNotices,
  SERVICE_NOTICES_ID,
} from '@/api'
import { listClients } from '@/client'
import { resolveLlmReadiness } from '@/lib/llm-readiness'
import { LlmSetupBanner } from '@/components/llm-setup-banner'
import { HubGatekeeperDialog } from '@/components/home/hub-gatekeeper-dialog'
import { openCommandMenu } from '@/components/command-menu'
import {
  ActivityWaveChart,
  DayRhythmArc,
  LiveTopologyMap,
  ProgressArcGauge,
} from '@/components/home/home-visuals'
import { api as libraryApi } from '@/components/library/api'
import { fetchPlugins } from '@/components/plugins/api'
import { fetchTriggersOverview } from '@/components/triggers/api'
import { SidebarTrigger } from '@/components/ui/sidebar'
import { isLegacyDevicesRoutePath } from '@/lib/settings-tabs'
import { deviceId } from '@/device'
import {
  type HomeCanvasMode,
  type HomeShortcut,
  type HomeShortcutKind,
  type HomeTodoFilter,
  type HomeTodoItem,
  loadHomeCanvasMode,
  loadHomeNote,
  loadHomeShortcuts,
  loadHomeTodos,
  saveHomeCanvasMode,
  saveHomeNote,
  saveHomeShortcuts,
  saveHomeTodos,
} from '@/lib/home-store'
import { cleanAgentName, sortAgents } from '@/people'
import { activeSpaceSummary, apiUrl, SPACE_SWITCHED_EVENT } from '@/server-base'

type LibraryHealthSummary = {
  embedder?: string
  llm_model?: string
  core_memory_stats?: {
    active_hot?: number
    active_archive?: number
    pinned?: number
    embedded_active?: number
  }
  stats?: {
    kb_active_docs?: number
    kb_collections?: number
    media_total_assets?: number
  }
}

const WEEKDAYS = ['星期日', '星期一', '星期二', '星期三', '星期四', '星期五', '星期六']

const SUGGESTED_TODOS = ['整理今日工作重点', '检查在线设备与运行状态']

function pad2(n: number) {
  return String(Math.max(0, Math.floor(n))).padStart(2, '0')
}

function getGreetingInfo(now: Date) {
  const h = now.getHours()
  if (h >= 5 && h < 12) {
    return { en: 'Good Morning.', zh: '早安', phase: '上午时段', icon: 'morning' as const }
  }
  if (h >= 12 && h < 18) {
    return { en: 'Good Afternoon.', zh: '午安', phase: '午后时段', icon: 'afternoon' as const }
  }
  return { en: 'Good Evening.', zh: '晚安', phase: '夜间时段', icon: 'evening' as const }
}

function formatScheduleTime(iso: string): string {
  if (!iso) return ''
  const parsed = new Date(iso)
  if (Number.isNaN(parsed.getTime())) return ''
  return `${pad2(parsed.getHours())}:${pad2(parsed.getMinutes())}`
}

function resolveSpaceKey() {
  const space = activeSpaceSummary()
  return {
    id: space.daemonId || (space.isRemote ? space.url : 'local'),
    name: space.name,
    isRemote: space.isRemote,
  }
}

async function dispatchAgentPrompt(agentId: string, message: string) {
  const response = await fetch(apiUrl(`/api/agent/${encodeURIComponent(agentId)}/chat`), {
    method: 'POST',
    headers: {
      accept: 'text/event-stream',
      'content-type': 'application/json',
      'x-astmora-device': deviceId(),
    },
    body: JSON.stringify({
      message,
      session_id: 'main',
      interrupt: false,
    }),
  })
  if (!response.ok) {
    const detail = (await response.text()).trim()
    throw new Error(detail || `发送失败 (HTTP ${response.status})`)
  }
  void response.body?.cancel().catch(() => undefined)
}

export function Home() {
  const navigate = useNavigate()
  const queryClient = useQueryClient()

  const [now, setNow] = useState(() => new Date())
  const [spaceInfo, setSpaceInfo] = useState(resolveSpaceKey)
  const [todos, setTodos] = useState<HomeTodoItem[]>(() => loadHomeTodos(resolveSpaceKey().id))
  const [todoFilter, setTodoFilter] = useState<HomeTodoFilter>('today')
  const [todoInput, setTodoInput] = useState('')
  const [note, setNote] = useState(() => loadHomeNote(resolveSpaceKey().id))
  const [noteSaving, setNoteSaving] = useState(false)
  const [noteFeedback, setNoteFeedback] = useState<string | null>(null)
  const [todoFeedback, setTodoFeedback] = useState<string | null>(null)
  const [delegatingId, setDelegatingId] = useState<string | null>(null)
  const [schedulingId, setSchedulingId] = useState<string | null>(null)

  const [shortcuts, setShortcuts] = useState<HomeShortcut[]>(() =>
    loadHomeShortcuts(resolveSpaceKey().id),
  )
  const [canvasMode, setCanvasMode] = useState<HomeCanvasMode>(() =>
    loadHomeCanvasMode(resolveSpaceKey().id),
  )
  const [topologyZoom, setTopologyZoom] = useState(1)
  const [showAddShortcut, setShowAddShortcut] = useState(false)
  const [shortcutKind, setShortcutKind] = useState<HomeShortcutKind>('url')
  const [shortcutTitle, setShortcutTitle] = useState('')
  const [shortcutTarget, setShortcutTarget] = useState('')

  const [commandInput, setCommandInput] = useState('')
  const [selectedAgentId, setSelectedAgentId] = useState('')
  const [sendingCommand, setSendingCommand] = useState(false)
  const [commandError, setCommandError] = useState<string | null>(null)
  const [gatekeeperOpen, setGatekeeperOpen] = useState(false)

  useEffect(() => {
    const timer = window.setInterval(() => setNow(new Date()), 1000)
    return () => window.clearInterval(timer)
  }, [])

  useEffect(() => {
    const syncSpace = () => {
      const next = resolveSpaceKey()
      setSpaceInfo(next)
      setTodos(loadHomeTodos(next.id))
      setNote(loadHomeNote(next.id))
      setShortcuts(loadHomeShortcuts(next.id))
      setCanvasMode(loadHomeCanvasMode(next.id))
    }
    window.addEventListener(SPACE_SWITCHED_EVENT, syncSpace)
    return () => window.removeEventListener(SPACE_SWITCHED_EVENT, syncSpace)
  }, [])

  const agentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    staleTime: 10_000,
    refetchInterval: 20_000,
  })
  const llmProvidersQuery = useQuery({
    queryKey: ['llm-providers'],
    queryFn: listLlmProviders,
    staleTime: 15_000,
    retry: false,
  })
  const modelCatalogQuery = useQuery({
    queryKey: ['model-catalog'],
    queryFn: () => loadModelCatalog(),
    staleTime: 30_000,
    retry: false,
  })
  const llmReadiness = resolveLlmReadiness({
    providersPending: llmProvidersQuery.isLoading,
    providersCount: llmProvidersQuery.data?.length ?? 0,
    providersError: llmProvidersQuery.isError,
    envModels: modelCatalogQuery.data?.models ?? [],
    acpAvailable: (modelCatalogQuery.data?.acpAgents ?? []).filter((agent) => agent.available).length,
  })
  const clientsQuery = useQuery({
    queryKey: ['clients'],
    queryFn: listClients,
    staleTime: 10_000,
    refetchInterval: 20_000,
  })
  const boardQuery = useQuery({
    queryKey: ['board', ''],
    queryFn: () => getBoardSnapshot(),
    staleTime: 8_000,
    refetchInterval: 15_000,
  })
  const triggersQuery = useQuery({
    queryKey: ['triggers'],
    queryFn: () => fetchTriggersOverview(false),
    staleTime: 15_000,
    refetchInterval: 30_000,
  })
  const noticesQuery = useQuery({
    queryKey: ['service-notices'],
    queryFn: () => listServiceNotices(50),
    staleTime: 10_000,
    refetchInterval: 20_000,
  })
  const pluginsQuery = useQuery({
    queryKey: ['plugins'],
    queryFn: fetchPlugins,
    staleTime: 15_000,
    retry: false,
  })
  const libraryQuery = useQuery({
    queryKey: ['home-library-health'],
    queryFn: () => libraryApi<LibraryHealthSummary>('/api/library/health'),
    staleTime: 20_000,
    retry: false,
  })
  const gatekeeperQuery = useQuery({
    queryKey: ['hub-gatekeeper'],
    queryFn: getHubGatekeeper,
    staleTime: 10_000,
    retry: false,
  })

  useEffect(() => {
    const onSignal = () => {
      void queryClient.invalidateQueries({ queryKey: ['hub-gatekeeper'] })
    }
    window.addEventListener('astmora:hub-gatekeeper', onSignal)
    return () => window.removeEventListener('astmora:hub-gatekeeper', onSignal)
  }, [queryClient])

  const sortedAgents = useMemo(() => sortAgents(agentsQuery.data ?? []), [agentsQuery.data])
  const primaryAgent: Agent | null = useMemo(() => {
    if (sortedAgents.length === 0) return null
    return sortedAgents.find((a) => a.id === 'intelligence-hub') ?? sortedAgents[0]
  }, [sortedAgents])

  const activeCommandAgentId = useMemo(() => {
    if (selectedAgentId && sortedAgents.some((a) => a.id === selectedAgentId)) {
      return selectedAgentId
    }
    return primaryAgent?.id ?? ''
  }, [primaryAgent, selectedAgentId, sortedAgents])

  const primaryClients = clientsQuery.data ?? []
  const onlineClients = useMemo(
    () => primaryClients.filter((c) => c.online),
    [primaryClients],
  )
  const workClient =
    onlineClients.find((c) => c.work) ??
    primaryClients.find((c) => c.work) ??
    onlineClients[0] ??
    null

  const runningAgents = sortedAgents.filter((a) => a.status === 'running')
  const boardSnap = boardQuery.data
  const busyWindows = boardSnap?.counts.busy_windows ?? 0
  const runningNodes = boardSnap?.counts.running_nodes ?? 0
  const upcomingFireTimes = useMemo(() => {
    const times: string[] = []
    for (const t of triggersQuery.data?.triggers ?? []) {
      if (t.enabled && t.next_fire_at) times.push(t.next_fire_at)
    }
    for (const s of triggersQuery.data?.agent_schedules ?? []) {
      if (s.next_fire_at) times.push(s.next_fire_at)
    }
    return times.sort((a, b) => a.localeCompare(b))
  }, [triggersQuery.data])
  const activeTriggerCount =
    (triggersQuery.data?.summary.enabled ?? 0) +
    (triggersQuery.data?.summary.agent_schedule_count ?? 0)
  const nextTriggerFireAt = upcomingFireTimes[0] ?? ''
  const unreadNotices = noticesQuery.data?.unreadCount ?? 0

  const pluginsSummary = pluginsQuery.data?.summary
  const pluginsEnabled = pluginsSummary?.enabled ?? 0
  const pluginsTotal = pluginsSummary?.total ?? 0
  const pluginsOnline = pluginsSummary?.online ?? 0

  const memStats = libraryQuery.data?.core_memory_stats
  const kbStats = libraryQuery.data?.stats
  const activeHotMem = memStats?.active_hot ?? 0
  const activeArchiveMem = memStats?.active_archive ?? 0
  const kbDocs = kbStats?.kb_active_docs ?? 0
  const totalKnowledge = activeHotMem + activeArchiveMem + kbDocs

  // Todo stats & filtering
  const todayTodos = todos.filter((t) => t.scope === 'today')
  const todayDone = todayTodos.filter((t) => t.done).length
  const totalDone = todos.filter((t) => t.done).length
  const progressBase = todayTodos.length > 0 ? todayTodos.length : todos.length
  const progressCompleted = todayTodos.length > 0 ? todayDone : totalDone
  const progressPercent =
    progressBase > 0 ? Math.round((progressCompleted / progressBase) * 100) : 0

  const visibleTodos = useMemo(() => {
    if (todoFilter === 'today') return todos.filter((t) => t.scope === 'today')
    if (todoFilter === 'done') return todos.filter((t) => t.done)
    return todos
  }, [todoFilter, todos])

  // Pulse wave series derived cleanly from real system activity + time cadence
  const pulsePoints = useMemo(() => {
    const base = 18 + sortedAgents.length * 6 + onlineClients.length * 5
    const activeBoost = runningAgents.length * 22 + busyWindows * 10 + runningNodes * 14
    const hourBias = (now.getHours() % 6) * 4
    return [
      base,
      base + 12,
      base + 6,
      base + 22 + hourBias,
      base + 15,
      base + 26 + activeBoost * 0.45,
      base + 18,
      base + 30 + activeBoost * 0.65,
      base + 21,
      base + 36 + activeBoost,
      base + 28 + activeBoost * 0.8,
      base + 34 + activeBoost,
    ]
  }, [
    busyWindows,
    now,
    onlineClients.length,
    runningAgents.length,
    runningNodes,
    sortedAgents.length,
  ])

  const dayProgress = useMemo(() => {
    const minutes = now.getHours() * 60 + now.getMinutes()
    const start = 6 * 60
    const end = 24 * 60
    return Math.min(1, Math.max(0, (minutes - start) / (end - start)))
  }, [now])

  const greeting = getGreetingInfo(now)
  const clockHm = `${pad2(now.getHours())}:${pad2(now.getMinutes())}`
  const clockSec = pad2(now.getSeconds())
  const dateText = `${now.getFullYear()}年${now.getMonth() + 1}月${now.getDate()}日 · ${WEEKDAYS[now.getDay()]}`

  const persistTodos = (next: HomeTodoItem[]) => {
    setTodos(next)
    saveHomeTodos(spaceInfo.id, next)
  }

  const showTransientTodoFeedback = (msg: string) => {
    setTodoFeedback(msg)
    window.setTimeout(() => {
      setTodoFeedback((cur) => (cur === msg ? null : cur))
    }, 2600)
  }

  const handleAddTodo = (titleRaw: string) => {
    const title = titleRaw.trim()
    if (!title) return
    const newItem: HomeTodoItem = {
      id: `td-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
      title,
      done: false,
      createdAt: new Date().toISOString(),
      scope: 'today',
    }
    persistTodos([newItem, ...todos])
    setTodoInput('')
    if (todoFilter === 'done') setTodoFilter('today')
  }

  const handleToggleTodo = (id: string) => {
    persistTodos(todos.map((item) => (item.id === id ? { ...item, done: !item.done } : item)))
  }

  const handleDeleteTodo = (id: string) => {
    persistTodos(todos.filter((item) => item.id !== id))
  }

  const handleDelegateTodo = async (item: HomeTodoItem) => {
    if (!primaryAgent || delegatingId) return
    setDelegatingId(item.id)
    try {
      await dispatchAgentPrompt(
        primaryAgent.id,
        `请帮我处理这项待办任务，并给出执行结果或下一步建议：\n「${item.title}」`,
      )
      persistTodos(
        todos.map((t) => (t.id === item.id ? { ...t, delegatedAgentId: primaryAgent.id } : t)),
      )
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      void queryClient.invalidateQueries({ queryKey: ['board', ''] })
      void navigate({ to: '/', search: { agent: primaryAgent.id, window: '' } })
    } catch (err) {
      showTransientTodoFeedback(`委派失败：${(err as Error).message}`)
    } finally {
      setDelegatingId(null)
    }
  }

  const handleScheduleTodo = async (item: HomeTodoItem) => {
    if (!primaryAgent || schedulingId) return
    setSchedulingId(item.id)
    try {
      await createSchedule({
        agentId: primaryAgent.id,
        delay: { amount: 30, unit: 'minute' },
        content: `待办提醒：${item.title}`,
      })
      const stamp = new Date(Date.now() + 30 * 60 * 1000).toISOString()
      persistTodos(todos.map((t) => (t.id === item.id ? { ...t, scheduledAt: stamp } : t)))
      void queryClient.invalidateQueries({ queryKey: ['schedules'] })
    void queryClient.invalidateQueries({ queryKey: ['triggers'] })
      void queryClient.invalidateQueries({ queryKey: ['board', ''] })
      showTransientTodoFeedback('已设定 30 分钟后提醒')
    } catch (err) {
      showTransientTodoFeedback(`设定提醒失败：${(err as Error).message}`)
    } finally {
      setSchedulingId(null)
    }
  }

  const handleNoteChange = (nextText: string) => {
    setNote(nextText)
    saveHomeNote(spaceInfo.id, nextText)
  }

  const handleSaveNoteToMemory = async () => {
    const content = note.trim()
    if (!content || noteSaving) return
    setNoteSaving(true)
    setNoteFeedback(null)
    try {
      await libraryApi('/api/memories', {
        method: 'POST',
        body: JSON.stringify({
          scope: 'user',
          kind: 'fact',
          tier: 'hot',
          content,
          pinned: false,
        }),
      })
      setNoteFeedback('已写入核心记忆')
      void queryClient.invalidateQueries({ queryKey: ['home-library-health'] })
      window.setTimeout(() => {
        setNoteFeedback((cur) => (cur === '已写入核心记忆' ? null : cur))
      }, 2800)
    } catch (err) {
      setNoteFeedback(`写入失败：${(err as Error).message}`)
    } finally {
      setNoteSaving(false)
    }
  }

  const handleSwitchCanvasMode = (mode: HomeCanvasMode) => {
    setCanvasMode(mode)
    saveHomeCanvasMode(spaceInfo.id, mode)
  }

  const handleSendCommand = async (event: FormEvent) => {
    event.preventDefault()
    const msg = commandInput.trim()
    const targetAgent = activeCommandAgentId
    if (!msg || !targetAgent || sendingCommand) return
    setSendingCommand(true)
    setCommandError(null)
    try {
      await dispatchAgentPrompt(targetAgent, msg)
      setCommandInput('')
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      void queryClient.invalidateQueries({ queryKey: ['board', ''] })
      void navigate({ to: '/', search: { agent: targetAgent, window: '' } })
    } catch (err) {
      setCommandError((err as Error).message)
    } finally {
      setSendingCommand(false)
    }
  }

  const handleAddShortcut = (event: FormEvent) => {
    event.preventDefault()
    const title = shortcutTitle.trim()
    const target = shortcutTarget.trim()
    if (!title || !target) return
    const nextItem: HomeShortcut = {
      id: `sc-${Date.now()}`,
      title,
      subtitle: shortcutKind === 'url' ? '外部网址' : '站内捷径',
      kind: shortcutKind,
      target,
    }
    const next = [...shortcuts, nextItem].slice(0, 8)
    setShortcuts(next)
    saveHomeShortcuts(spaceInfo.id, next)
    setShortcutTitle('')
    setShortcutTarget('')
    setShowAddShortcut(false)
  }

  const handleRemoveShortcut = (id: string) => {
    const next = shortcuts.filter((s) => s.id !== id)
    setShortcuts(next)
    saveHomeShortcuts(spaceInfo.id, next)
  }

  const handleOpenShortcut = (item: HomeShortcut) => {
    if (item.kind === 'url') {
      const normalized = /^https?:\/\//i.test(item.target) ? item.target : `https://${item.target}`
      window.open(normalized, '_blank', 'noopener,noreferrer')
      return
    }
    if (item.kind === 'agent') {
      void navigate({ to: '/', search: { agent: item.target, window: '' } })
      return
    }
    if (item.target === '/files') {
      void navigate({ to: '/files', search: { path: '', client: '' } })
    } else if (item.target === '/contacts') {
      void navigate({ to: '/contacts', search: { agent: '' } })
    } else if (item.target === '/') {
      void navigate({ to: '/', search: { agent: '', window: '' } })
    } else if (isLegacyDevicesRoutePath(item.target)) {
      void navigate({ to: '/settings', search: { tab: 'devices' } })
    } else if (item.target === '/settings') {
      void navigate({ to: '/settings', search: {} })
    } else {
      void navigate({ to: item.target as '/library' | '/plugins' | '/settings' })
    }
  }

  const handleRefreshAll = () => {
    void queryClient.invalidateQueries({ queryKey: ['agents'] })
    void queryClient.invalidateQueries({ queryKey: ['clients'] })
    void queryClient.invalidateQueries({ queryKey: ['board', ''] })
    void queryClient.invalidateQueries({ queryKey: ['schedules'] })
    void queryClient.invalidateQueries({ queryKey: ['triggers'] })
    void queryClient.invalidateQueries({ queryKey: ['service-notices'] })
    void queryClient.invalidateQueries({ queryKey: ['plugins'] })
    void queryClient.invalidateQueries({ queryKey: ['home-library-health'] })
  }

  const deckWindows = useMemo(() => {
    const windows = boardSnap?.windows ?? []
    if (windows.length > 0) return windows.slice(0, 4)
    return sortedAgents.slice(0, 4).map((agent) => ({
      agent_id: agent.id,
      agent_name: cleanAgentName(agent),
      session_id: 'main',
      session_kind: 'main',
      running: agent.status === 'running',
      goal: agent.roleName || agent.model || '主会话就绪',
      current_focus: null,
      deferred_stack: [],
      updated_at: agent.updatedAt,
    }))
  }, [boardSnap?.windows, sortedAgents])

  return (
    <main className="home-canvas flex h-full min-h-0 flex-col overflow-y-auto pb-20 md:pb-6">
      {/* Mobile Header Strip */}
      <header className="flex h-12 shrink-0 items-center justify-between border-b border-border/60 px-4 md:hidden">
        <div className="flex items-center gap-2">
          <SidebarTrigger className="size-8 text-muted-foreground hover:text-foreground" />
          <span className="text-sm font-medium tracking-tight text-foreground">Astmora 首页</span>
        </div>
        <button
          type="button"
          onClick={openCommandMenu}
          aria-label="全局搜索"
          className="home-frosted-pill inline-flex size-8 items-center justify-center text-muted-foreground hover:text-foreground"
        >
          <Search size={15} strokeWidth={1.6} />
        </button>
      </header>

      <div className="mx-auto flex w-full max-w-[1440px] flex-1 flex-col gap-5 px-4 py-4 md:px-7 md:py-6">
        {llmReadiness === 'missing' && <LlmSetupBanner />}
        <div className="grid grid-cols-1 items-stretch gap-5 lg:grid-cols-[minmax(310px,33%)_1fr]">
          {/* ================= BLOCK 1: Top-Left Ambient Hero Card ================= */}
          <section
            aria-label="个人状态与时间"
            className="home-glass-card home-hero-card flex min-h-[290px] flex-col justify-between p-5 sm:p-6"
          >
            <div className="flex items-start justify-between gap-3">
              <div className="relative flex items-center gap-3">
                <span className="relative flex size-12 items-center justify-center rounded-2xl border border-border-accent bg-card/75 shadow-[0_0_28px_color-mix(in_srgb,var(--brand-bright)_22%,transparent)]">
                  {greeting.icon === 'morning' ? (
                    <Sun size={24} strokeWidth={1.6} className="text-amber-500 dark:text-amber-300" />
                  ) : greeting.icon === 'afternoon' ? (
                    <Sunset size={24} strokeWidth={1.6} className="text-status-running" />
                  ) : (
                    <MoonStar size={24} strokeWidth={1.6} className="text-status-running" />
                  )}
                  {runningAgents.length > 0 ? (
                    <span
                      title={`${runningAgents.length} 个智能体运行中`}
                      className="absolute -end-1 -top-1 size-2.5 rounded-full bg-status-running shadow-[0_0_10px_color-mix(in_srgb,var(--status-running)_85%,transparent)]"
                    />
                  ) : null}
                </span>
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="inline-flex items-center gap-1.5 rounded-full border border-border bg-secondary/75 px-2.5 py-0.5 text-[11px] font-medium text-muted-foreground">
                    <span
                      className={`size-1.5 rounded-full ${
                        runningAgents.length > 0 ? 'bg-status-running' : 'bg-status-online'
                      }`}
                    />
                    {runningAgents.length > 0
                      ? `${runningAgents.length} 个任务运行中`
                      : `${greeting.zh} · 中枢就绪`}
                  </span>
                  <button
                    type="button"
                    onClick={() => setGatekeeperOpen(true)}
                    title="配置智能中枢平衡守护与决策台账"
                    className="home-frosted-pill inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-[11px] font-medium text-foreground transition hover:border-link/45"
                  >
                    <ShieldCheck
                      size={12}
                      className={
                        gatekeeperQuery.data?.policy.enabled
                          ? 'text-emerald-500'
                          : 'text-muted-foreground'
                      }
                    />
                    <span>
                      中枢守护
                      {gatekeeperQuery.data?.policy.enabled ? ' · 平衡' : ' · 关闭'}
                    </span>
                    {(gatekeeperQuery.data?.recent_auto_count ?? 0) > 0 && (
                      <span className="tabular-nums text-[10px] text-muted-foreground">
                        {gatekeeperQuery.data?.recent_auto_count}
                      </span>
                    )}
                  </button>
                </div>
              </div>

              <button
                type="button"
                onClick={openCommandMenu}
                aria-label="全局搜索 (Ctrl K)"
                title="搜索与命令面板 (Ctrl K)"
                className="home-frosted-pill inline-flex size-10 shrink-0 items-center justify-center rounded-full text-muted-foreground transition hover:scale-105 hover:text-foreground"
              >
                <Search size={16} strokeWidth={1.6} />
              </button>
            </div>

            <div className="my-5 space-y-2">
              <div className="flex items-baseline gap-2">
                <span className="text-[52px] font-extralight leading-none tracking-tight text-foreground tabular-nums sm:text-[58px]">
                  {clockHm}
                </span>
                <span className="text-sm font-light text-muted-foreground tabular-nums">
                  :{clockSec}
                </span>
              </div>
              <div className="text-lg font-medium tracking-tight text-foreground">
                {greeting.en}
              </div>
              <p className="text-xs leading-relaxed text-muted-foreground">
                {primaryAgent
                  ? `${cleanAgentName(primaryAgent)}${primaryAgent.model ? ` · ${primaryAgent.model}` : ''} · ${sortedAgents.length} 个智能体待命`
                  : '等待智能体接入...'}
              </p>
            </div>

            <div className="space-y-2 border-t border-border pt-3.5 text-xs">
              <button
                type="button"
                onClick={() => void navigate({ to: '/settings', search: { tab: 'devices' } })}
                className="flex w-full items-center justify-between gap-2 rounded-lg py-0.5 text-left text-muted-foreground transition hover:text-foreground"
              >
                <span className="flex min-w-0 items-center gap-2">
                  <span
                    className={`size-2 shrink-0 rounded-full ${
                      onlineClients.length > 0
                        ? 'bg-status-online shadow-[0_0_8px_color-mix(in_srgb,var(--status-online)_75%,transparent)]'
                        : 'bg-extra-muted/60'
                    }`}
                  />
                  <span className="truncate font-medium text-foreground/90">{spaceInfo.name}</span>
                  {workClient ? (
                    <span className="truncate text-[11px] text-muted-foreground">
                      · {workClient.name}
                    </span>
                  ) : null}
                </span>
                <span className="shrink-0 text-[11px] tabular-nums">
                  {onlineClients.length}/{primaryClients.length} 在线
                </span>
              </button>

              <div className="flex items-center justify-between gap-2 text-muted-foreground">
                <span className="truncate">{dateText}</span>
                {unreadNotices > 0 ? (
                  <button
                    type="button"
                    onClick={() =>
                      void navigate({ to: '/', search: { agent: SERVICE_NOTICES_ID, window: '' } })
                    }
                    className="inline-flex shrink-0 items-center gap-1 rounded-full bg-destructive/15 px-2 py-0.5 text-[11px] font-medium text-destructive transition hover:bg-destructive/22"
                  >
                    <BellRing size={11} />
                    <span>{unreadNotices} 条通知</span>
                  </button>
                ) : (
                  <span className="shrink-0 text-[11px] text-muted-foreground/80">系统正常</span>
                )}
              </div>
            </div>
          </section>

          {/* ================= BLOCK 2: Top-Right Today's Highlight (3+3) ================= */}
          <section
            aria-label="今日态势总览"
            className="home-glass-card flex flex-col justify-between gap-3.5 p-5 sm:p-6"
          >
            <div className="flex items-center justify-between gap-3">
              <div className="flex items-baseline gap-2.5">
                <h2 className="text-sm font-medium tracking-tight text-foreground">
                  Today&apos;s Highlight
                </h2>
                <span className="text-[11px] text-muted-foreground">今日工作台态势</span>
              </div>
              <button
                type="button"
                onClick={handleRefreshAll}
                title="刷新实时数据"
                className="inline-flex size-7 items-center justify-center rounded-lg text-muted-foreground transition hover:bg-menu-hover hover:text-foreground"
              >
                <RefreshCw size={13.5} strokeWidth={1.6} />
              </button>
            </div>

            {/* Upper 3 glowing micro-chart sub-cards */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <button
                type="button"
                onClick={() =>
                  void navigate({ to: '/', search: { agent: primaryAgent?.id ?? '', window: '' } })
                }
                className="home-sub-card flex flex-col justify-between p-3.5 text-left"
              >
                <div className="flex items-center justify-between">
                  <span className="text-xs font-medium text-foreground/90">智能体脉动</span>
                  <span className="text-[10.5px] text-muted-foreground">24h</span>
                </div>
                <div className="my-1">
                  <ActivityWaveChart points={pulsePoints} />
                </div>
                <div className="flex items-baseline justify-between gap-2">
                  <span className="text-[22px] font-light tracking-tight text-foreground tabular-nums">
                    {pad2(busyWindows || sortedAgents.length)}
                    <span className="ms-1 text-[11px] font-normal text-muted-foreground">
                      {busyWindows > 0 ? '活跃窗口' : '就绪中枢'}
                    </span>
                  </span>
                  <span className="truncate text-[10.5px] text-muted-foreground">
                    {runningAgents.length > 0 ? `${runningAgents.length} 运行中` : '空闲待命'}
                  </span>
                </div>
              </button>

              <div className="home-sub-card flex flex-col justify-between p-3.5">
                <div className="flex items-center justify-between">
                  <span className="text-xs font-medium text-foreground/90">今日待办进度</span>
                  <span className="text-[10.5px] text-muted-foreground tabular-nums">
                    {progressPercent}%
                  </span>
                </div>
                <div className="my-0.5 flex items-center justify-center">
                  <ProgressArcGauge
                    percent={progressPercent}
                    centerText={`${progressCompleted}/${progressBase}`}
                    subText={progressBase === 0 ? '待添加任务' : '已完成 / 总计'}
                  />
                </div>
              </div>

              <button
                type="button"
                onClick={() => void navigate({ to: '/triggers' })}
                className="home-sub-card flex flex-col justify-between p-3.5 text-left"
              >
                <div className="flex items-center justify-between">
                  <span className="text-xs font-medium text-foreground/90">今日节律与触发器</span>
                  <span className="text-[10.5px] text-amber-600 dark:text-amber-300">
                    {activeTriggerCount > 0 ? `${activeTriggerCount} 项` : greeting.phase}
                  </span>
                </div>
                <div className="my-1">
                  <DayRhythmArc progress={dayProgress} />
                </div>
                <div className="flex items-center justify-between gap-2 text-[11px]">
                  <span className="text-muted-foreground">
                    下次触发{' '}
                    <strong className="font-medium text-foreground tabular-nums">
                      {nextTriggerFireAt ? formatScheduleTime(nextTriggerFireAt) || '已排期' : '暂无'}
                    </strong>
                  </span>
                  <span className="text-muted-foreground/80">24:00</span>
                </div>
              </button>
            </div>

            {/* Lower 3 compact stat tiles */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <button
                type="button"
                onClick={() => void navigate({ to: '/library' })}
                className="home-sub-card flex items-center justify-between gap-3 px-4 py-3 text-left"
              >
                <div className="min-w-0">
                  <div className="text-[11.5px] text-muted-foreground">资料库与记忆</div>
                  <div className="mt-0.5 text-[24px] font-light leading-tight text-foreground tabular-nums">
                    {pad2(totalKnowledge)}
                  </div>
                  <div className="mt-0.5 truncate text-[10.5px] text-muted-foreground">
                    热记忆 {activeHotMem} · 归档 {activeArchiveMem} · 文档 {kbDocs}
                  </div>
                </div>
                <span className="flex size-9 shrink-0 items-center justify-center rounded-xl border border-border bg-secondary/75 text-link">
                  <Database size={16} strokeWidth={1.6} />
                </span>
              </button>

              <button
                type="button"
                onClick={() => void navigate({ to: '/settings', search: { tab: 'devices' } })}
                className="home-sub-card flex items-center justify-between gap-3 px-4 py-3 text-left"
              >
                <div className="min-w-0">
                  <div className="text-[11.5px] text-muted-foreground">在线设备</div>
                  <div className="mt-0.5 text-[24px] font-light leading-tight text-foreground tabular-nums">
                    {pad2(onlineClients.length)}
                  </div>
                  <div className="mt-0.5 truncate text-[10.5px] text-muted-foreground">
                    {onlineClients.length > 0
                      ? onlineClients
                          .slice(0, 2)
                          .map((c) => c.name)
                          .join(' · ')
                      : `共 ${primaryClients.length} 台离线`}
                  </div>
                </div>
                <span className="flex size-9 shrink-0 items-center justify-center rounded-xl border border-border bg-secondary/75 text-status-running">
                  <Cpu size={16} strokeWidth={1.6} />
                </span>
              </button>

              <button
                type="button"
                onClick={() => void navigate({ to: '/plugins' })}
                className="home-sub-card flex items-center justify-between gap-3 px-4 py-3 text-left"
              >
                <div className="min-w-0">
                  <div className="text-[11.5px] text-muted-foreground">插件与能力</div>
                  <div className="mt-0.5 text-[24px] font-light leading-tight text-foreground tabular-nums">
                    {pad2(pluginsEnabled)}
                  </div>
                  <div className="mt-0.5 truncate text-[10.5px] text-muted-foreground">
                    {pluginsEnabled}/{pluginsTotal} 已启用 · {pluginsOnline} 在线
                  </div>
                </div>
                <span className="flex size-9 shrink-0 items-center justify-center rounded-xl border border-border bg-secondary/75 text-amber-600 dark:text-amber-400">
                  <Puzzle size={16} strokeWidth={1.6} />
                </span>
              </button>
            </div>
          </section>
        </div>

        {/* ================= BOTTOM ROW: Todo/Notes (33%) + Dual Hub Canvas (67%) ================= */}
        <div className="grid grid-cols-1 items-stretch gap-5 lg:grid-cols-[minmax(310px,33%)_1fr]">
          {/* ================= BLOCK 3: Bottom-Left Personal Todo + Quick Note ================= */}
          <section aria-label="个人待办与随手便签" className="flex min-h-0 flex-col gap-2.5">
            <div className="flex items-center justify-between px-1">
              <div className="flex items-center gap-2">
                <h2 className="text-sm font-medium tracking-tight text-foreground">今日待办</h2>
                <span className="rounded-full bg-secondary px-2 py-0.5 text-[10.5px] text-muted-foreground tabular-nums">
                  {todos.filter((t) => !t.done).length}
                </span>
              </div>
              <div className="inline-flex items-center rounded-full border border-border bg-card/75 p-0.5 text-[11px]">
                {(
                  [
                    { id: 'today', label: '今日' },
                    { id: 'all', label: '全部' },
                    { id: 'done', label: '已完成' },
                  ] as const
                ).map((tab) => (
                  <button
                    key={tab.id}
                    type="button"
                    onClick={() => setTodoFilter(tab.id)}
                    className={`rounded-full px-2.5 py-0.5 transition ${
                      todoFilter === tab.id
                        ? 'bg-secondary font-medium text-foreground shadow-xs'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    {tab.label}
                  </button>
                ))}
              </div>
            </div>

            <div className="home-glass-card flex flex-1 flex-col justify-between gap-3.5 p-4 sm:p-5">
              <div className="flex min-h-0 flex-col gap-3">
                <form
                  onSubmit={(e) => {
                    e.preventDefault()
                    handleAddTodo(todoInput)
                  }}
                  className="flex items-center gap-2 rounded-xl border border-border-accent/80 bg-background/85 px-3 py-1.5 transition-all focus-within:border-brand/55 focus-within:ring-[3px] focus-within:ring-brand/12 dark:bg-input/55 dark:focus-within:border-brand-bright/45"
                >
                  <Plus size={14} className="shrink-0 text-muted-foreground" />
                  <input
                    type="text"
                    value={todoInput}
                    onChange={(e) => setTodoInput(e.target.value)}
                    placeholder="添加待办，回车创建..."
                    className="min-w-0 flex-1 bg-transparent text-xs text-foreground placeholder:text-muted-foreground/70 focus:outline-none"
                  />
                  {todoInput.trim() ? (
                    <button
                      type="submit"
                      className="rounded-md border border-brand/30 bg-brand/18 px-2 py-0.5 text-[11px] font-medium text-link transition hover:bg-brand/26"
                    >
                      添加
                    </button>
                  ) : null}
                </form>

                {todoFeedback ? (
                  <div className="rounded-lg border border-link/30 bg-brand/12 px-2.5 py-1 text-[11px] text-link">
                    {todoFeedback}
                  </div>
                ) : null}

                <div className="max-h-[240px] min-h-[120px] space-y-1.5 overflow-y-auto pr-0.5">
                  {visibleTodos.length === 0 ? (
                    <div className="flex flex-col items-start gap-2.5 rounded-xl border border-dashed border-border p-3.5 text-xs text-muted-foreground">
                      <span>
                        {todoFilter === 'done'
                          ? '还没有已完成的待办。'
                          : '今天还没有待办事项，写一条或先试试：'}
                      </span>
                      {todoFilter !== 'done' ? (
                        <div className="flex flex-wrap gap-1.5">
                          {SUGGESTED_TODOS.map((sample) => (
                            <button
                              key={sample}
                              type="button"
                              onClick={() => handleAddTodo(sample)}
                              className="rounded-full border border-border bg-secondary/70 px-2.5 py-1 text-[11px] text-foreground/85 transition hover:border-link/45 hover:text-foreground"
                            >
                              + {sample}
                            </button>
                          ))}
                        </div>
                      ) : null}
                    </div>
                  ) : (
                    visibleTodos.map((item) => (
                      <div
                        key={item.id}
                        className="group flex items-center gap-2.5 rounded-xl px-2 py-1.5 transition hover:bg-menu-hover/70"
                      >
                        <button
                          type="button"
                          onClick={() => handleToggleTodo(item.id)}
                          aria-label={item.done ? '标记为未完成' : '标记为已完成'}
                          className={`flex size-4 shrink-0 items-center justify-center rounded-full border transition ${
                            item.done
                              ? 'border-link bg-brand/20 text-link'
                              : 'border-muted-foreground/45 text-transparent hover:border-link'
                          }`}
                        >
                          <Check size={10} strokeWidth={2.5} />
                        </button>

                        <span
                          className={`min-w-0 flex-1 truncate text-xs ${
                            item.done ? 'text-muted-foreground line-through' : 'text-foreground/95'
                          }`}
                        >
                          {item.title}
                        </span>

                        {item.delegatedAgentId ? (
                          <span className="shrink-0 rounded-full bg-brand/18 px-1.5 py-0.5 text-[10px] text-link">
                            AI 已接手
                          </span>
                        ) : item.scheduledAt ? (
                          <span className="shrink-0 rounded-full bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-700 dark:text-amber-300">
                            已设提醒
                          </span>
                        ) : null}

                        <div className="flex shrink-0 items-center gap-0.5 opacity-100 transition-opacity sm:opacity-0 sm:group-hover:opacity-100 sm:group-focus-within:opacity-100">
                          <button
                            type="button"
                            disabled={!primaryAgent || delegatingId === item.id}
                            onClick={() => void handleDelegateTodo(item)}
                            title="交给智能中枢处理"
                            aria-label="交给智能中枢处理"
                            className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition hover:bg-brand/15 hover:text-link disabled:opacity-40"
                          >
                            <Sparkles size={12.5} />
                          </button>
                          <button
                            type="button"
                            disabled={!primaryAgent || schedulingId === item.id}
                            onClick={() => void handleScheduleTodo(item)}
                            title="设定 30 分钟后提醒"
                            aria-label="设定 30 分钟后提醒"
                            className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition hover:bg-amber-500/15 hover:text-amber-600 disabled:opacity-40 dark:hover:text-amber-300"
                          >
                            <AlarmClock size={12.5} />
                          </button>
                          <button
                            type="button"
                            onClick={() => handleDeleteTodo(item.id)}
                            title="删除待办"
                            aria-label="删除待办"
                            className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition hover:bg-destructive/15 hover:text-destructive"
                          >
                            <Trash2 size={12.5} />
                          </button>
                        </div>
                      </div>
                    ))
                  )}
                </div>
              </div>

              {/* Bottom Elevated Spotlight Card: Quick Note */}
              <div className="home-inset-card p-3.5">
                <div className="mb-1.5 flex items-center justify-between gap-2">
                  <div className="flex items-center gap-2">
                    <span className="text-xs font-medium text-foreground">随手便签</span>
                    <span className="text-[10.5px] text-muted-foreground">Quick Note</span>
                  </div>
                  <button
                    type="button"
                    disabled={!note.trim() || noteSaving}
                    onClick={() => void handleSaveNoteToMemory()}
                    className="inline-flex items-center gap-1 rounded-full border border-border bg-card/85 px-2.5 py-0.5 text-[11px] font-medium text-foreground/90 transition hover:border-link/45 hover:text-link disabled:opacity-40"
                  >
                    <BookmarkPlus size={11.5} />
                    <span>{noteSaving ? '写入中...' : '存入记忆'}</span>
                  </button>
                </div>
                <textarea
                  rows={2}
                  value={note}
                  onChange={(e) => handleNoteChange(e.target.value)}
                  placeholder="记一条临时想法、灵感或关键备忘（自动保存，可一键存入核心记忆）..."
                  className="w-full resize-none bg-transparent text-xs leading-relaxed text-foreground/90 placeholder:text-muted-foreground/65 focus:outline-none"
                />
                {noteFeedback ? (
                  <div className="mt-1 text-[11px] text-link">{noteFeedback}</div>
                ) : null}
              </div>
            </div>
          </section>

          {/* ================= BLOCK 4: Bottom-Right Dual-Mode Hub Canvas ================= */}
          <section aria-label="主脑中枢与实时星图" className="flex min-h-0 flex-col gap-2.5">
            <div className="flex items-center justify-between px-1">
              <div className="flex items-center gap-2">
                <h2 className="text-sm font-medium tracking-tight text-foreground">
                  {canvasMode === 'deck' ? '主脑中枢' : '设备与智能体星图'}
                </h2>
                <span className="text-[11px] text-muted-foreground">
                  {canvasMode === 'deck' ? 'Command Deck & Quick Access' : 'Live Ambient Topology'}
                </span>
              </div>

              <div className="inline-flex items-center rounded-full border border-border bg-card/75 p-0.5 text-[11px]">
                <button
                  type="button"
                  onClick={() => handleSwitchCanvasMode('deck')}
                  className={`rounded-full px-2.5 py-0.5 transition ${
                    canvasMode === 'deck'
                      ? 'bg-secondary font-medium text-foreground shadow-xs'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  中枢工作台
                </button>
                <button
                  type="button"
                  onClick={() => handleSwitchCanvasMode('topology')}
                  className={`rounded-full px-2.5 py-0.5 transition ${
                    canvasMode === 'topology'
                      ? 'bg-secondary font-medium text-foreground shadow-xs'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  实时星图
                </button>
              </div>
            </div>

            <div className="home-glass-card home-dot-grid relative flex min-h-[380px] flex-1 flex-col justify-between overflow-hidden p-4 sm:p-5">
              {/* Subtle volumetric ambient corner aura */}
              <div
                aria-hidden="true"
                className="pointer-events-none absolute -right-24 -bottom-24 size-72 rounded-full bg-brand/10 blur-3xl dark:bg-status-running/12"
              />

              {canvasMode === 'deck' ? (
                <div className="relative z-10 flex flex-1 flex-col justify-between gap-4 pr-10 sm:pr-12">
                  {/* Direct Command Input */}
                  <div className="space-y-2.5">
                    <form
                      onSubmit={(e) => void handleSendCommand(e)}
                      className="flex flex-wrap items-center gap-2 rounded-2xl border border-border-accent/90 bg-card/90 p-2 shadow-[var(--shadow-card)] transition-all focus-within:border-brand/55 focus-within:ring-[3px] focus-within:ring-brand/14 dark:bg-input/65 dark:focus-within:border-brand-bright/45 sm:flex-nowrap"
                    >
                      <Select aria-label="选择接收指令的智能体"
                      value={activeCommandAgentId}
                      onChange={(e) => setSelectedAgentId(e.target.value)}
                      className="h-8 max-w-[160px] shrink-0 rounded-xl border border-border bg-popover px-2.5 text-xs font-medium text-popover-foreground focus:outline-none">{sortedAgents.length === 0 ? (
                        <option value="">无可用智能体</option>
                      ) : (
                        sortedAgents.map((agent) => (
                          <option key={agent.id} value={agent.id}>
                            {cleanAgentName(agent)}
                          </option>
                        ))
                      )}</Select>

                      <input
                        type="text"
                        value={commandInput}
                        onChange={(e) => setCommandInput(e.target.value)}
                        placeholder="向主脑直接派活或提问，回车直达对话..."
                        className="h-8 min-w-[180px] flex-1 bg-transparent px-1.5 text-xs text-foreground placeholder:text-muted-foreground/70 focus:outline-none"
                      />

                      <button
                        type="submit"
                        disabled={!commandInput.trim() || !activeCommandAgentId || sendingCommand}
                        className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-xl bg-brand px-3.5 text-xs font-medium text-on-brand shadow-[0_1px_2px_rgba(0,0,0,0.16),inset_0_1px_0_rgba(255,255,255,0.16)] transition hover:bg-brand/90 disabled:opacity-40"
                      >
                        <Send size={12.5} />
                        <span>{sendingCommand ? '发送中...' : '发送'}</span>
                      </button>
                    </form>

                    {commandError ? (
                      <div className="text-[11px] text-destructive">{commandError}</div>
                    ) : null}

                    {unreadNotices > 0 ? (
                      <button
                        type="button"
                        onClick={() =>
                          void navigate({
                            to: '/',
                            search: { agent: SERVICE_NOTICES_ID, window: '' },
                          })
                        }
                        className="flex w-full items-center justify-between gap-2 rounded-xl border border-destructive/30 bg-destructive/10 px-3 py-2 text-left text-xs text-destructive transition hover:bg-destructive/15"
                      >
                        <span className="flex items-center gap-2">
                          <BellRing size={13.5} />
                          <span>当前有 {unreadNotices} 条未读服务通知待查看</span>
                        </span>
                        <ArrowUpRight size={13.5} />
                      </button>
                    ) : null}
                  </div>

                  {/* Active Windows & Agents Grid */}
                  <div className="space-y-2">
                    <div className="flex items-center justify-between text-[11px] text-muted-foreground">
                      <span>活跃窗口与最近会话</span>
                      <button
                        type="button"
                        onClick={() =>
                          void navigate({
                            to: '/',
                            search: { agent: primaryAgent?.id ?? '', window: '' },
                          })
                        }
                        className="inline-flex items-center gap-1 hover:text-foreground"
                      >
                        <span>进入对话</span>
                        <ArrowUpRight size={11.5} />
                      </button>
                    </div>
                    <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                      {deckWindows.map((win) => {
                        const targetWindow =
                          win.session_id === 'main' || win.session_id === `user:${win.agent_id}`
                            ? ''
                            : win.session_id
                        const summary =
                          win.current_focus?.title ||
                          win.goal ||
                          (win.running ? '正在执行任务...' : '点击续接该会话')
                        return (
                          <button
                            key={`${win.agent_id}-${win.session_id}`}
                            type="button"
                            onClick={() =>
                              void navigate({
                                to: '/',
                                search: { agent: win.agent_id, window: targetWindow },
                              })
                            }
                            className="home-sub-card flex items-start justify-between gap-2.5 p-3 text-left"
                          >
                            <div className="min-w-0 space-y-1">
                              <div className="flex items-center gap-2">
                                <span
                                  className={`size-2 shrink-0 rounded-full ${
                                    win.running
                                      ? 'bg-status-running shadow-[0_0_8px_color-mix(in_srgb,var(--status-running)_80%,transparent)]'
                                      : 'bg-status-online/80'
                                  }`}
                                />
                                <span className="truncate text-xs font-medium text-foreground">
                                  {win.agent_name}
                                </span>
                              </div>
                              <p className="truncate text-[11px] text-muted-foreground">
                                {summary}
                              </p>
                            </div>
                            <ArrowUpRight
                              size={13.5}
                              className="mt-0.5 shrink-0 text-muted-foreground"
                            />
                          </button>
                        )
                      })}
                    </div>
                  </div>

                  {/* Floating Frosted Quick Access Pills */}
                  <div className="space-y-2">
                    <div className="flex items-center justify-between text-[11px] text-muted-foreground">
                      <span>快捷启动 · Quick Access</span>
                      <div className="flex items-center gap-3">
                        <button
                          type="button"
                          onClick={() => void navigate({ to: '/apps', search: {} })}
                          className="inline-flex items-center gap-1 hover:text-foreground"
                        >
                          <LayoutGrid size={11.5} />
                          <span>全部应用</span>
                        </button>
                        <button
                          type="button"
                          onClick={() => setShowAddShortcut((v) => !v)}
                          className="inline-flex items-center gap-1 hover:text-foreground"
                        >
                          <Plus size={11.5} />
                          <span>添加</span>
                        </button>
                      </div>
                    </div>
                    <div className="flex flex-wrap gap-2.5">
                      {shortcuts.map((item) => (
                        <div
                          key={item.id}
                          className="home-frosted-pill group relative flex items-center gap-2 px-3 py-2 transition hover:border-link/45"
                        >
                          <button
                            type="button"
                            onClick={() => handleOpenShortcut(item)}
                            className="flex items-center gap-2 text-left"
                          >
                            <span className="flex size-6 shrink-0 items-center justify-center rounded-lg bg-secondary text-link">
                              {item.kind === 'url' ? (
                                <Globe size={12.5} />
                              ) : item.kind === 'agent' ? (
                                <Sparkles size={12.5} />
                              ) : (
                                <Folder size={12.5} />
                              )}
                            </span>
                            <span className="min-w-0">
                              <span className="block truncate text-xs font-medium text-foreground">
                                {item.title}
                              </span>
                              <span className="block truncate text-[10px] text-muted-foreground">
                                {item.subtitle || item.target}
                              </span>
                            </span>
                            {item.kind === 'url' ? (
                              <ExternalLink size={11} className="ms-0.5 shrink-0 text-muted-foreground" />
                            ) : null}
                          </button>
                          <button
                            type="button"
                            onClick={() => handleRemoveShortcut(item.id)}
                            aria-label={`删除快捷入口 ${item.title}`}
                            className="ml-0.5 hidden size-4 items-center justify-center rounded-full text-muted-foreground hover:bg-menu-hover hover:text-foreground group-hover:inline-flex"
                          >
                            <X size={10} />
                          </button>
                        </div>
                      ))}
                    </div>
                  </div>
                </div>
              ) : (
                <div className="relative z-10 flex flex-1 flex-col justify-between pr-10 sm:pr-12">
                  <LiveTopologyMap
                    agents={sortedAgents}
                    clients={primaryClients}
                    memoryCount={activeHotMem + activeArchiveMem}
                    docCount={kbDocs}
                    pluginsEnabled={pluginsEnabled}
                    pluginsTotal={pluginsTotal}
                    zoom={topologyZoom}
                    onOpenAgent={(id) =>
                      void navigate({ to: '/', search: { agent: id, window: '' } })
                    }
                    onNavigate={(path) =>
                      path === '/projects'
                        ? void navigate({ to: '/apps', search: {} })
                        : path === '/devices'
                          ? void navigate({ to: '/settings', search: { tab: 'devices' } })
                          : void navigate({ to: path })
                    }
                  />

                  <div className="mt-2 flex flex-wrap gap-2">
                    <button
                      type="button"
                      onClick={() =>
                        void navigate({
                          to: '/',
                          search: { agent: primaryAgent?.id ?? '', window: '' },
                        })
                      }
                      className="home-frosted-pill flex items-center gap-2 px-3 py-1.5 text-xs text-foreground transition hover:border-link/45"
                    >
                      <Sparkles size={12.5} className="text-link" />
                      <span>{primaryAgent ? cleanAgentName(primaryAgent) : '进入主脑'}</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => void navigate({ to: '/library' })}
                      className="home-frosted-pill flex items-center gap-2 px-3 py-1.5 text-xs text-foreground transition hover:border-link/45"
                    >
                      <Database size={12.5} className="text-link" />
                      <span>资料库 · {totalKnowledge}</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => void navigate({ to: '/settings', search: { tab: 'devices' } })}
                      className="home-frosted-pill flex items-center gap-2 px-3 py-1.5 text-xs text-foreground transition hover:border-link/45"
                    >
                      <Cpu size={12.5} className="text-status-online" />
                      <span>设备 · {onlineClients.length} 在线</span>
                    </button>
                  </div>
                </div>
              )}

              {/* Add Shortcut Popover */}
              {showAddShortcut && canvasMode === 'deck' ? (
                <form
                  onSubmit={handleAddShortcut}
                  className="home-frosted-pill absolute right-14 bottom-4 z-20 w-[260px] space-y-2.5 p-3.5"
                >
                  <div className="flex items-center justify-between">
                    <span className="text-xs font-medium text-foreground">新增快捷入口</span>
                    <button
                      type="button"
                      onClick={() => setShowAddShortcut(false)}
                      className="text-muted-foreground hover:text-foreground"
                    >
                      <X size={13} />
                    </button>
                  </div>
                  <div className="grid grid-cols-2 gap-1 rounded-lg border border-border p-0.5 text-[11px]">
                    <button
                      type="button"
                      onClick={() => setShortcutKind('url')}
                      className={`rounded-md py-1 ${
                        shortcutKind === 'url'
                          ? 'bg-secondary font-medium text-foreground'
                          : 'text-muted-foreground'
                      }`}
                    >
                      网址书签
                    </button>
                    <button
                      type="button"
                      onClick={() => setShortcutKind('route')}
                      className={`rounded-md py-1 ${
                        shortcutKind === 'route'
                          ? 'bg-secondary font-medium text-foreground'
                          : 'text-muted-foreground'
                      }`}
                    >
                      站内页面
                    </button>
                  </div>
                  <input
                    type="text"
                    value={shortcutTitle}
                    onChange={(e) => setShortcutTitle(e.target.value)}
                    placeholder="名称（如 GitHub / 插件中心）"
                    className="w-full rounded-lg border border-border bg-background/75 px-2.5 py-1.5 text-xs text-foreground placeholder:text-muted-foreground/70 focus:border-link/60 focus:outline-none"
                  />
                  {shortcutKind === 'url' ? (
                    <input
                      type="text"
                      value={shortcutTarget}
                      onChange={(e) => setShortcutTarget(e.target.value)}
                      placeholder="https://..."
                      className="w-full rounded-lg border border-border bg-background/75 px-2.5 py-1.5 text-xs text-foreground placeholder:text-muted-foreground/70 focus:border-link/60 focus:outline-none"
                    />
                  ) : (
                    <Select value={shortcutTarget}
                    onChange={(e) => setShortcutTarget(e.target.value)}
                    className="w-full rounded-lg border border-border bg-popover px-2.5 py-1.5 text-xs text-popover-foreground focus:border-link/60 focus:outline-none"><option value="">选择站内页面...</option>
                    <option value="/library">资料库 (/library)</option>
                    <option value="/files">文件管理 (/files)</option>
                    <option value="/kanban">全局看板 (/kanban)</option>
                    <option value="/projects">项目管理 (/projects)</option>
                    <option value="/plugins">插件与能力 (/plugins)</option>
                    <option value="/settings?tab=devices">设备管理 (设置)</option>
                    <option value="/settings">系统设置 (/settings)</option></Select>
                  )}
                  <button
                    type="submit"
                    disabled={!shortcutTitle.trim() || !shortcutTarget.trim()}
                    className="w-full rounded-lg border border-brand/30 bg-brand/18 py-1.5 text-xs font-medium text-link transition hover:bg-brand/26 disabled:opacity-40"
                  >
                    保存快捷入口
                  </button>
                </form>
              ) : null}

              {/* Right Floating Vertical Control Pill */}
              <div className="home-frosted-pill absolute top-1/2 right-3.5 z-20 flex -translate-y-1/2 flex-col items-center gap-1 p-1.5">
                {canvasMode === 'deck' ? (
                  <>
                    <button
                      type="button"
                      onClick={() => setShowAddShortcut((v) => !v)}
                      title="新增快捷入口"
                      aria-label="新增快捷入口"
                      className="inline-flex size-8 items-center justify-center rounded-xl text-muted-foreground transition hover:bg-menu-hover hover:text-foreground"
                    >
                      <Plus size={15} />
                    </button>
                    <button
                      type="button"
                      onClick={() => handleSwitchCanvasMode('topology')}
                      title="切换至实时星图"
                      aria-label="切换至实时星图"
                      className="inline-flex size-8 items-center justify-center rounded-xl text-muted-foreground transition hover:bg-menu-hover hover:text-link"
                    >
                      <Compass size={15} />
                    </button>
                    <button
                      type="button"
                      onClick={() => void navigate({ to: '/', search: { agent: '', window: '' } })}
                      title="进入消息对话"
                      aria-label="进入消息对话"
                      className="inline-flex size-8 items-center justify-center rounded-xl text-muted-foreground transition hover:bg-menu-hover hover:text-foreground"
                    >
                      <MessageSquare size={15} />
                    </button>
                    <button
                      type="button"
                      onClick={handleRefreshAll}
                      title="刷新数据"
                      aria-label="刷新数据"
                      className="inline-flex size-8 items-center justify-center rounded-xl text-muted-foreground transition hover:bg-menu-hover hover:text-foreground"
                    >
                      <RefreshCw size={14} />
                    </button>
                  </>
                ) : (
                  <>
                    <button
                      type="button"
                      onClick={() => setTopologyZoom((z) => Math.min(1.25, +(z + 0.1).toFixed(2)))}
                      title="放大星图"
                      aria-label="放大星图"
                      className="inline-flex size-8 items-center justify-center rounded-xl text-muted-foreground transition hover:bg-menu-hover hover:text-foreground"
                    >
                      <Plus size={15} />
                    </button>
                    <button
                      type="button"
                      onClick={() => setTopologyZoom((z) => Math.max(0.85, +(z - 0.1).toFixed(2)))}
                      title="缩小星图"
                      aria-label="缩小星图"
                      className="inline-flex size-8 items-center justify-center rounded-xl text-muted-foreground transition hover:bg-menu-hover hover:text-foreground"
                    >
                      <Minus size={15} />
                    </button>
                    <button
                      type="button"
                      onClick={() => setTopologyZoom(1)}
                      title="重置缩放"
                      aria-label="重置缩放"
                      className="inline-flex size-8 items-center justify-center rounded-xl text-muted-foreground transition hover:bg-menu-hover hover:text-foreground"
                    >
                      <LocateFixed size={15} />
                    </button>
                    <button
                      type="button"
                      onClick={() => handleSwitchCanvasMode('deck')}
                      title="切回中枢工作台"
                      aria-label="切回中枢工作台"
                      className="inline-flex size-8 items-center justify-center rounded-xl text-muted-foreground transition hover:bg-menu-hover hover:text-link"
                    >
                      <LayoutGrid size={15} />
                    </button>
                  </>
                )}
              </div>
            </div>
          </section>
        </div>
      </div>
      <HubGatekeeperDialog open={gatekeeperOpen} onOpenChange={setGatekeeperOpen} />
    </main>
  )
}
