import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  ArrowUp,
  Brain,
  BrainCircuit,
  Check,
  ChevronDown,
  GitBranch,
  Globe,
  Loader2,
  MessageSquare,
  Mic,
  Monitor,
  PanelLeft,
  Paperclip,
  Plus,
  Search,
  ShieldAlert,
  ShieldCheck,
  Smartphone,
  Sparkles,
  Users,
  X,
  Zap,
} from 'lucide-react'
import {
  type ClipboardEvent,
  type DragEvent,
  type FormEvent,
  type KeyboardEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react'

import {
  type AcpAgentOption,
  type Agent,
  type AgentWindow,
  type ModelCatalog,
  type SecurityPermissionMode,
  type UploadedChatFile,
  composeAttachmentMessage,
  effectiveGroupKind,
  getAutonomyOverview,
  getHubGatekeeper,
  getSecurityPolicy,
  listAgents,
  listDeviceAcpAgents,
  listGroups,
  listLlmProviders,
  loadModelCatalog,
  makeGroupAgentParam,
  openWindow,
  postGroupMessage,
  probeAcpAgent,
  saveModel,
  saveReasoning,
  saveWindowAcp,
  saveWindowWorkClient,
  updateSecurityPolicy,
  uploadChatFile,
} from '@/api'
import { listClients, type WorkClient } from '@/client'
import { AstmoraRobotAvatar } from '@/components/astmora-robot-avatar'
import { openCommandMenu } from '@/components/command-menu'
import { AppErrorBoundary } from '@/components/error-boundary'
import { GroupChatPane } from '@/components/group-chat-pane'
import { openHubConsole } from '@/components/home/hub-gatekeeper-dialog'
import { ensureMessagesRoster } from '@/components/layout/app-sidebar'
import { LlmSetupBanner } from '@/components/llm-setup-banner'
import {
  acpDefaultModeValue,
  acpPermissionOptions,
  formatModelEngineButtonSummary,
  isRemoteAcpDevice,
  ModelEngineDialog,
} from '@/components/model-engine-dialog'
import { SidebarTrigger } from '@/components/ui/sidebar'
import { VoiceCallDialog } from '@/components/voice-call-dialog'
import { queueLauncherPrompt } from '@/lib/launcher-handoff'
import { resolveLlmReadiness } from '@/lib/llm-readiness'
import { isCleanHumanSessionWindow } from '@/lib/recent-sessions'
import { useVoiceCapabilityEnabled } from '@/lib/system-capabilities'
import { useIsTabActive, useTabRouteSearch } from '@/lib/tab-route-context'
import { cleanAgentName, sortAgents } from '@/people'
import { Messages } from '@/screens/messages'
import { SPACE_SWITCHED_EVENT } from '@/server-base'

type LauncherPopover = 'agent' | 'session' | 'effort' | 'device' | 'security' | null

const NEW_SESSION_VALUE = '__new__'

function getTimeGreeting(now: Date): string {
  const h = now.getHours()
  if (h >= 5 && h < 12) return '早安，今天准备处理什么？'
  if (h >= 12 && h < 18) return '午安，今天准备处理什么？'
  return '晚安，今天准备处理什么？'
}

function effortDisplay(effort: string): string {
  if (effort === 'max') return '最深'
  if (effort === 'high') return '深度'
  return '均衡'
}

function securityDisplay(mode: SecurityPermissionMode): string {
  if (mode === 'read_only') return '只读模式'
  if (mode === 'danger_full_access') return '完全权限'
  return '工作区可写'
}

function windowDisplayTitle(win: AgentWindow): string {
  const raw = (win.title || '').trim()
  if (raw) return raw
  if (win.id === 'main') return '主会话'
  return win.id
}

function readHomeRailOpen(): boolean {
  try {
    const raw = localStorage.getItem('astmora.home.conv-open')
    if (raw === '0' || raw === 'false') return false
  } catch {
    // Ignore storage errors.
  }
  return true
}

type DraftAcpSelection = {
  agent: string
  model: string
  device: string
  mode: string
}

export function Home() {
  const {
    agent: routeAgent = '',
    window: routeWindow = '',
    group: routeGroup = '',
  } = useTabRouteSearch('/home')

  if (routeGroup) {
    return <StandaloneGroupView groupId={routeGroup} />
  }
  if (routeAgent) {
    return (
      <Messages
        standalone={{
          agent: routeAgent,
          window: routeWindow || 'main',
        }}
      />
    )
  }
  return <HomeLauncher />
}

function StandaloneGroupView({ groupId }: { groupId: string }) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const groupsQuery = useQuery({
    queryKey: ['groups'],
    queryFn: () => listGroups('mine'),
    staleTime: 10_000,
    retry: false,
  })
  const group = (groupsQuery.data?.groups ?? []).find((g) => g.id === groupId) ?? null
  return (
    <main className="flex h-full min-h-0 flex-1 bg-background text-foreground">
      <AppErrorBoundary scope="panel" label="群聊" resetKeys={[groupId]}>
        <GroupChatPane
          groupId={groupId}
          group={group}
          selfNodeId={groupsQuery.data?.selfNodeId}
          selfDeviceName={groupsQuery.data?.selfDeviceName}
          rosterOpen={true}
          onOpenRoster={() => {}}
          onBackMobile={() => void navigate({ to: '/home', search: {} })}
          onGroupRemoved={() => {
            void queryClient.invalidateQueries({ queryKey: ['groups'] })
            void navigate({ to: '/home', search: {} })
          }}
        />
      </AppErrorBoundary>
    </main>
  )
}

function HomeLauncher() {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const isTabActive = useIsTabActive()

  const [now, setNow] = useState(() => new Date())
  const [prompt, setPrompt] = useState('')
  const [agentSearch, setAgentSearch] = useState('')
  const [selectedTarget, setSelectedTarget] = useState('')
  const [selectedSessionId, setSelectedSessionId] = useState<string>(NEW_SESSION_VALUE)
  const [selectedClientId, setSelectedClientId] = useState<string>('')
  const [useWorktree, setUseWorktree] = useState(false)
  const [attachments, setAttachments] = useState<UploadedChatFile[]>([])
  const [uploadingFiles, setUploadingFiles] = useState(false)
  const [sending, setSending] = useState(false)
  const [statusError, setStatusError] = useState<string | null>(null)
  const [openPopover, setOpenPopover] = useState<LauncherPopover>(null)
  const [engineModalOpen, setEngineModalOpen] = useState(false)
  const [draftAcp, setDraftAcp] = useState<DraftAcpSelection | null>(null)
  const [refreshingApiModels, setRefreshingApiModels] = useState(false)
  const [probingAcpAgent, setProbingAcpAgent] = useState('')
  const [homeRailOpen, setHomeRailOpen] = useState<boolean>(readHomeRailOpen)
  const [robotPoked, setRobotPoked] = useState(false)
  const [voiceOpen, setVoiceOpen] = useState(false)
  const voiceEnabled = useVoiceCapabilityEnabled()
  const [draggingFile, setDraggingFile] = useState(false)

  const textareaRef = useRef<HTMLTextAreaElement | null>(null)
  const fileInputRef = useRef<HTMLInputElement | null>(null)
  const launcherRootRef = useRef<HTMLDivElement | null>(null)
  const composingRef = useRef(false)
  const lastCompositionEndAtRef = useRef(0)
  const probedAcpRef = useRef<Set<string>>(new Set())
  const lastAcpProviderRef = useRef('')

  useEffect(() => {
    const onRailChanged = (ev: Event) => {
      const detail = (ev as CustomEvent<{ open?: boolean }>).detail
      if (typeof detail?.open === 'boolean') setHomeRailOpen(detail.open)
    }
    window.addEventListener('astmora:home-rail-changed', onRailChanged)
    return () => window.removeEventListener('astmora:home-rail-changed', onRailChanged)
  }, [])

  useEffect(() => {
    const timer = window.setInterval(() => setNow(new Date()), 60_000)
    return () => window.clearInterval(timer)
  }, [])

  useEffect(() => {
    const syncSpace = () => {
      setSelectedClientId('')
      setSelectedSessionId(NEW_SESSION_VALUE)
      setUseWorktree(false)
    }
    window.addEventListener(SPACE_SWITCHED_EVENT, syncSpace)
    return () => window.removeEventListener(SPACE_SWITCHED_EVENT, syncSpace)
  }, [])

  useEffect(() => {
    if (!openPopover) return
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null
      if (!target) return
      const activePopoverEl = launcherRootRef.current?.querySelector(
        `[data-launcher-popover="${openPopover}"]`,
      )
      if (activePopoverEl?.contains(target)) return
      setOpenPopover(null)
    }
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === 'Escape') setOpenPopover(null)
    }
    window.addEventListener('pointerdown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    return () => {
      window.removeEventListener('pointerdown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
    }
  }, [openPopover])

  useEffect(() => {
    const el = textareaRef.current
    if (!el) return
    el.style.height = 'auto'
    el.style.height = `${Math.min(Math.max(el.scrollHeight, 50), 180)}px`
  }, [prompt])

  // Auto-focus composer when landing on /home launcher for keyboard-instant entry
  useEffect(() => {
    if (!isTabActive) return
    const timer = window.setTimeout(() => {
      const active = document.activeElement
      if (!active || active === document.body || launcherRootRef.current?.contains(active)) {
        textareaRef.current?.focus()
      }
    }, 60)
    return () => window.clearTimeout(timer)
  }, [isTabActive])

  const agentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    staleTime: 10_000,
    refetchInterval: 20_000,
  })
  const groupsQuery = useQuery({
    queryKey: ['groups'],
    queryFn: () => listGroups('mine'),
    staleTime: 15_000,
    retry: false,
  })
  const clientsQuery = useQuery({
    queryKey: ['clients'],
    queryFn: listClients,
    staleTime: 10_000,
    refetchInterval: 20_000,
    retry: false,
  })
  const securityPolicyQuery = useQuery({
    queryKey: ['security-policy'],
    queryFn: getSecurityPolicy,
    staleTime: 15_000,
    retry: false,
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
  const gatekeeperQuery = useQuery({
    queryKey: ['hub-gatekeeper'],
    queryFn: getHubGatekeeper,
    staleTime: 10_000,
    retry: false,
  })
  const autonomyOverviewQuery = useQuery({
    queryKey: ['autonomy-overview'],
    queryFn: () => getAutonomyOverview().catch(() => null),
    staleTime: 30_000,
    retry: false,
  })

  useEffect(() => {
    const onSignal = () => {
      void queryClient.invalidateQueries({ queryKey: ['hub-gatekeeper'] })
    }
    window.addEventListener('astmora:hub-gatekeeper', onSignal)
    return () => window.removeEventListener('astmora:hub-gatekeeper', onSignal)
  }, [queryClient])

  const llmReadiness = resolveLlmReadiness({
    providersPending: llmProvidersQuery.isLoading,
    providersCount: llmProvidersQuery.data?.length ?? 0,
    providersError: llmProvidersQuery.isError,
    envModels: modelCatalogQuery.data?.models ?? [],
    acpAvailable: (modelCatalogQuery.data?.acpAgents ?? []).filter((a) => a.available).length,
  })

  const sortedAgents = useMemo(() => sortAgents(agentsQuery.data ?? []), [agentsQuery.data])
  const groups = useMemo(
    () => (groupsQuery.data?.groups ?? []).filter((g) => effectiveGroupKind(g) !== 'state_machine'),
    [groupsQuery.data?.groups],
  )
  const filteredPickerAgents = useMemo(() => {
    const q = agentSearch.trim().toLowerCase()
    if (!q) return sortedAgents
    return sortedAgents.filter((a) =>
      `${cleanAgentName(a)} ${a.id} ${a.roleName || ''}`.toLowerCase().includes(q),
    )
  }, [agentSearch, sortedAgents])
  const filteredPickerGroups = useMemo(() => {
    const q = agentSearch.trim().toLowerCase()
    if (!q) return groups
    return groups.filter((g) => (g.name || g.id).toLowerCase().includes(q))
  }, [agentSearch, groups])

  const primaryAgent: Agent | null = useMemo(() => {
    if (sortedAgents.length === 0) return null
    return sortedAgents.find((a) => a.id === 'intelligence-hub') ?? sortedAgents[0]
  }, [sortedAgents])

  const isGroupTarget = selectedTarget.startsWith('group:')
  const selectedGroupId = isGroupTarget ? selectedTarget.slice('group:'.length) : ''
  const activeGroup = useMemo(
    () => (selectedGroupId ? groups.find((g) => g.id === selectedGroupId) ?? null : null),
    [groups, selectedGroupId],
  )

  const activeAgent: Agent | null = useMemo(() => {
    if (isGroupTarget) return null
    if (selectedTarget) {
      const found = sortedAgents.find((a) => a.id === selectedTarget)
      if (found) return found
    }
    return primaryAgent
  }, [isGroupTarget, primaryAgent, selectedTarget, sortedAgents])

  const agentHasWorkspace = Boolean(activeAgent?.workspace?.trim())
  const showWorktreeOption =
    !isGroupTarget && selectedSessionId === NEW_SESSION_VALUE && agentHasWorkspace

  useEffect(() => {
    if (!showWorktreeOption && useWorktree) {
      setUseWorktree(false)
    }
  }, [showWorktreeOption, useWorktree])

  const agentSessions = useMemo(() => {
    if (!activeAgent) return []
    const clean = (activeAgent.windows ?? []).filter((w) =>
      isCleanHumanSessionWindow(w, activeAgent.id),
    )
    return [...clean].sort((a, b) => {
      if (a.status === 'running' && b.status !== 'running') return -1
      if (b.status === 'running' && a.status !== 'running') return 1
      if (a.id === 'main' && b.id !== 'main') return -1
      if (b.id === 'main' && a.id !== 'main') return 1
      return (b.updatedAt || '').localeCompare(a.updatedAt || '')
    })
  }, [activeAgent])

  const activeWindow = useMemo(() => {
    if (!activeAgent || selectedSessionId === NEW_SESSION_VALUE) return null
    return agentSessions.find((w) => w.id === selectedSessionId) ?? null
  }, [activeAgent, agentSessions, selectedSessionId])

  const onlineClients = useMemo(
    () => (clientsQuery.data ?? []).filter((c) => c.online),
    [clientsQuery.data],
  )

  const selectedClient: WorkClient | null = useMemo(() => {
    if (!selectedClientId) return null
    return onlineClients.find((c) => c.id === selectedClientId) ?? null
  }, [onlineClients, selectedClientId])

  const securityMode: SecurityPermissionMode =
    securityPolicyQuery.data?.policy?.mode ?? 'workspace_write'

  const anyRunning = sortedAgents.some((a) => a.status === 'running')
  const gatekeeperNeedsAttention =
    (gatekeeperQuery.data?.pending_choices_count ?? 0) +
    (gatekeeperQuery.data?.pending_approvals_count ?? 0)
  const pendingEvolutionCount =
    (autonomyOverviewQuery.data?.pending_proposals?.length ?? 0) +
    (autonomyOverviewQuery.data?.recently_executed_proposals?.length ?? 0)

  const activeEffort = activeAgent?.reasoningEffort || 'low'
  const modelsList = modelCatalogQuery.data?.models ?? []
  const apiModelsMeta = modelCatalogQuery.data?.apiModels ?? []
  const apiProvidersList = modelCatalogQuery.data?.apiProviders ?? []
  const localAcpAgentsList = modelCatalogQuery.data?.acpAgents ?? []
  const defaultApiModel = modelCatalogQuery.data?.defaultModel ?? ''
  const activeModel = activeAgent?.model || defaultApiModel || modelsList[0] || ''

  const effectiveAcpAgent = activeWindow ? activeWindow.acpAgent || '' : draftAcp?.agent || ''
  const effectiveAcpModel = activeWindow ? activeWindow.acpModel || '' : draftAcp?.model || ''
  const effectiveAcpDevice = activeWindow ? activeWindow.acpDevice || '' : draftAcp?.device || ''
  const effectiveAcpMode = activeWindow ? activeWindow.acpMode || '' : draftAcp?.mode || ''
  const effectiveAgentDevice =
    selectedClientId || activeWindow?.workClient || activeAgent?.deviceId || ''

  const remoteAcpAgentsQuery = useQuery({
    queryKey: ['device-acp-agents', effectiveAcpDevice],
    queryFn: () => listDeviceAcpAgents(effectiveAcpDevice),
    enabled: isRemoteAcpDevice(effectiveAcpDevice),
    staleTime: 15_000,
    retry: false,
  })
  const effectiveAcpAgentsList = useMemo<AcpAgentOption[]>(() => {
    if (!isRemoteAcpDevice(effectiveAcpDevice)) return localAcpAgentsList
    const fetched = remoteAcpAgentsQuery.data ?? []
    if (fetched.length > 0) return fetched
    const peer = (clientsQuery.data ?? []).find((c) => c.id === effectiveAcpDevice)
    if (!peer) return localAcpAgentsList
    return peer.acpAgents.map((a) => ({
      id: a.id,
      name: a.name,
      available: a.available,
      modes: [],
      models: [],
      currentMode: '',
      currentModel: '',
    }))
  }, [clientsQuery.data, effectiveAcpDevice, localAcpAgentsList, remoteAcpAgentsQuery.data])

  useEffect(() => {
    setDraftAcp(null)
  }, [activeAgent?.id])

  const probeAcpModels = useCallback(
    (provider: string, force = false, explicitDevice?: string) => {
      if (!provider || provider === 'api') return
      const rawDevice = explicitDevice !== undefined ? explicitDevice : effectiveAcpDevice
      const deviceScope = isRemoteAcpDevice(rawDevice) ? rawDevice : ''
      const cacheKey = deviceScope ? `${deviceScope}:${provider}` : provider
      if (deviceScope) {
        const currentRemote = queryClient.getQueryData<AcpAgentOption[]>([
          'device-acp-agents',
          deviceScope,
        ])
        const existing = currentRemote?.find((item) => item.id === provider)
        if (!force && existing && existing.models.length > 0) return
      } else {
        const currentCatalog = queryClient.getQueryData<ModelCatalog>(['model-catalog'])
        const existing = currentCatalog?.acpAgents.find((item) => item.id === provider)
        if (!force && existing && existing.models.length > 0) return
      }
      if (!force && probedAcpRef.current.has(cacheKey)) return
      probedAcpRef.current.add(cacheKey)
      setProbingAcpAgent(provider)
      void probeAcpAgent(provider, force, deviceScope || undefined)
        .then((probed) => {
          if (!probed) return
          if (deviceScope) {
            queryClient.setQueryData<AcpAgentOption[]>(
              ['device-acp-agents', deviceScope],
              (prev) => {
                const list = prev ?? []
                const exists = list.some((item) => item.id === probed.id)
                return exists
                  ? list.map((item) => (item.id === probed.id ? probed : item))
                  : [...list, probed]
              },
            )
          } else {
            queryClient.setQueryData<ModelCatalog>(['model-catalog'], (prev) => {
              if (!prev) return prev
              const exists = prev.acpAgents.some((item) => item.id === probed.id)
              return {
                ...prev,
                acpAgents: exists
                  ? prev.acpAgents.map((item) => (item.id === probed.id ? probed : item))
                  : [...prev.acpAgents, probed],
              }
            })
          }
        })
        .catch(() => {
          probedAcpRef.current.delete(cacheKey)
        })
        .finally(() => {
          setProbingAcpAgent((current) => (current === provider ? '' : current))
        })
    },
    [effectiveAcpDevice, queryClient],
  )

  const refreshApiModels = useCallback(() => {
    if (refreshingApiModels) return
    setRefreshingApiModels(true)
    void loadModelCatalog({ probe: 'api', refresh: true })
      .then((fresh) => {
        queryClient.setQueryData<ModelCatalog>(['model-catalog'], fresh)
      })
      .finally(() => setRefreshingApiModels(false))
  }, [queryClient, refreshingApiModels])

  useEffect(() => {
    if (!effectiveAcpAgent) return
    lastAcpProviderRef.current = effectiveAcpAgent
    if (!modelCatalogQuery.isSuccess) return
    probeAcpModels(effectiveAcpAgent)
  }, [effectiveAcpAgent, modelCatalogQuery.isSuccess, probeAcpModels])

  const handleUploadFiles = async (fileList: FileList | File[]) => {
    const files = Array.from(fileList)
    if (files.length === 0 || uploadingFiles) return
    setUploadingFiles(true)
    setStatusError(null)
    try {
      const uploaded: UploadedChatFile[] = []
      for (const file of files) {
        const res = await uploadChatFile(file)
        uploaded.push(res)
      }
      setAttachments((prev) => [...prev, ...uploaded])
    } catch (err) {
      setStatusError(err instanceof Error ? err.message : '附件上传失败')
    } finally {
      setUploadingFiles(false)
    }
  }

  const handlePaste = (e: ClipboardEvent<HTMLTextAreaElement>) => {
    const files = Array.from(e.clipboardData?.files ?? [])
    if (files.length > 0) {
      e.preventDefault()
      void handleUploadFiles(files)
    }
  }

  const handleDrop = (e: DragEvent<HTMLFormElement>) => {
    e.preventDefault()
    setDraggingFile(false)
    const files = Array.from(e.dataTransfer?.files ?? [])
    if (files.length > 0) {
      void handleUploadFiles(files)
    }
  }

  const handleSelectEffort = async (effort: 'low' | 'high' | 'max') => {
    if (!activeAgent) return
    setOpenPopover(null)
    setStatusError(null)
    try {
      await saveReasoning(activeAgent.id, effort)
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
    } catch (err) {
      setStatusError(err instanceof Error ? err.message : '思考深度切换失败')
    }
  }

  const refreshAgentInCache = useCallback(
    (updated: Agent) => {
      queryClient.setQueryData<Agent[]>(['agents'], (prev) =>
        prev ? prev.map((a) => (a.id === updated.id ? updated : a)) : [updated],
      )
    },
    [queryClient],
  )

  const handleSelectModel = async (model: string) => {
    if (!activeAgent) return
    setStatusError(null)
    if (!activeWindow) {
      setDraftAcp(null)
    }
    try {
      const updated = await saveModel(activeAgent.id, model)
      refreshAgentInCache(updated)
    } catch (err) {
      setStatusError(err instanceof Error ? err.message : '模型切换失败')
    }
  }

  const handleSelectAcpAgent = async (value: string, deviceId?: string) => {
    if (!activeAgent) return
    setStatusError(null)
    const nextProvider = value === 'api' ? '' : value
    const nextDevice = deviceId !== undefined ? deviceId : effectiveAcpDevice
    if (nextProvider) {
      lastAcpProviderRef.current = nextProvider
    }
    if (!activeWindow) {
      if (!nextProvider) {
        setDraftAcp(null)
        void queryClient.invalidateQueries({ queryKey: ['model-catalog'] })
        return
      }
      setDraftAcp((prev) => ({
        agent: nextProvider,
        device: nextDevice,
        model: prev && prev.agent === nextProvider && prev.device === nextDevice ? prev.model : '',
        mode: prev && prev.agent === nextProvider ? prev.mode : '',
      }))
      probeAcpModels(nextProvider, false, nextDevice)
      if (isRemoteAcpDevice(nextDevice)) {
        void queryClient.invalidateQueries({ queryKey: ['device-acp-agents', nextDevice] })
      }
      return
    }
    try {
      const updated = await saveWindowAcp(
        activeAgent.id,
        activeWindow.id,
        nextProvider,
        deviceId !== undefined ? { acpDevice: nextDevice } : undefined,
      )
      refreshAgentInCache(updated)
      if (nextProvider) {
        probeAcpModels(nextProvider, false, nextDevice)
        if (isRemoteAcpDevice(nextDevice)) {
          void queryClient.invalidateQueries({ queryKey: ['device-acp-agents', nextDevice] })
        }
      } else {
        void queryClient.invalidateQueries({ queryKey: ['model-catalog'] })
      }
    } catch (err) {
      setStatusError(err instanceof Error ? err.message : '对话引擎切换失败')
    }
  }

  const handleSelectAcpModel = async (modelValue: string) => {
    if (!activeAgent || !effectiveAcpAgent) return
    setStatusError(null)
    const normalized = modelValue === 'default' ? '' : modelValue
    if (!activeWindow) {
      setDraftAcp((prev) => (prev ? { ...prev, model: normalized } : null))
      return
    }
    try {
      const updated = await saveWindowAcp(activeAgent.id, activeWindow.id, effectiveAcpAgent, {
        model: normalized,
      })
      refreshAgentInCache(updated)
    } catch (err) {
      setStatusError(err instanceof Error ? err.message : 'ACP 模型切换失败')
    }
  }

  const handleSelectAcpMode = async (mode: string) => {
    if (!activeAgent || !effectiveAcpAgent) return
    setOpenPopover(null)
    setStatusError(null)
    if (!activeWindow) {
      setDraftAcp((prev) => (prev ? { ...prev, mode } : null))
      return
    }
    try {
      const updated = await saveWindowAcp(activeAgent.id, activeWindow.id, effectiveAcpAgent, {
        mode,
      })
      refreshAgentInCache(updated)
    } catch (err) {
      setStatusError(err instanceof Error ? err.message : '权限模式切换失败')
    }
  }

  const handleSelectSecurityMode = async (mode: SecurityPermissionMode) => {
    setOpenPopover(null)
    setStatusError(null)
    try {
      await updateSecurityPolicy({ mode })
      void queryClient.invalidateQueries({ queryKey: ['security-policy'] })
    } catch (err) {
      setStatusError(err instanceof Error ? err.message : '权限模式切换失败')
    }
  }

  const handleSend = async (event?: FormEvent) => {
    event?.preventDefault()
    const rawText = prompt.trim()
    const finalMessage = composeAttachmentMessage(rawText, attachments).trim()
    if (!finalMessage || sending || uploadingFiles) return

    setSending(true)
    setStatusError(null)
    try {
      if (isGroupTarget && activeGroup) {
        await postGroupMessage(activeGroup.id, finalMessage)
        setPrompt('')
        setAttachments([])
        void queryClient.invalidateQueries({ queryKey: ['groups'] })
        ensureMessagesRoster()
        await navigate({
          to: '/',
          search: { agent: makeGroupAgentParam(activeGroup.id), window: '' },
        })
        return
      }

      const targetAgent = activeAgent ?? primaryAgent
      if (!targetAgent) {
        throw new Error('当前没有可用的智能体，请先在通讯录或设置中检查服务状态')
      }

      let targetWindowId = 'main'
      if (selectedSessionId === NEW_SESSION_VALUE) {
        const updatedAgent = await openWindow(
          targetAgent.id,
          '',
          showWorktreeOption && useWorktree ? { worktree: true } : undefined,
        )
        const created = updatedAgent.windows[updatedAgent.windows.length - 1]
        targetWindowId = created?.id || 'main'
        let latestAgent = updatedAgent
        if (draftAcp?.agent) {
          latestAgent = await saveWindowAcp(targetAgent.id, targetWindowId, draftAcp.agent, {
            ...(draftAcp.model ? { model: draftAcp.model } : {}),
            ...(draftAcp.mode ? { mode: draftAcp.mode } : {}),
            acpDevice: draftAcp.device,
          })
        }
        refreshAgentInCache(latestAgent)
      } else {
        targetWindowId = selectedSessionId || 'main'
      }

      if (selectedClientId) {
        await saveWindowWorkClient(targetAgent.id, targetWindowId, selectedClientId).catch(
          () => undefined,
        )
      }

      queueLauncherPrompt({
        agentId: targetAgent.id,
        sessionId: targetWindowId,
        message: finalMessage,
      })
      setPrompt('')
      setAttachments([])
      setUseWorktree(false)
      setDraftAcp(null)

      ensureMessagesRoster()
      await navigate({
        to: '/',
        search: {
          agent: targetAgent.id,
          window: targetWindowId === 'main' ? '' : targetWindowId,
        },
      })
    } catch (err) {
      setStatusError(err instanceof Error ? err.message : '发送失败')
    } finally {
      setSending(false)
    }
  }

  const handleTextareaKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    const isIme =
      composingRef.current ||
      e.nativeEvent.isComposing ||
      e.keyCode === 229 ||
      Date.now() - lastCompositionEndAtRef.current < 120
    if (e.key === 'Enter' && !e.shiftKey && !isIme) {
      e.preventDefault()
      void handleSend()
    }
  }

  const handlePokeRobot = () => {
    setRobotPoked(true)
    window.setTimeout(() => setRobotPoked(false), 900)
  }

  const targetDisplayName = isGroupTarget
    ? activeGroup?.name || '协作群聊'
    : activeAgent
      ? cleanAgentName(activeAgent)
      : '主脑'

  const sessionDisplayName =
    selectedSessionId === NEW_SESSION_VALUE
      ? '新窗口'
      : activeWindow
        ? windowDisplayTitle(activeWindow)
        : '主会话'

  const engineButtonSummary = formatModelEngineButtonSummary({
    model: activeModel,
    apiModels: apiModelsMeta,
    apiProviders: apiProvidersList,
    acpAgent: effectiveAcpAgent,
    acpModel: effectiveAcpModel,
    acpDevice: effectiveAcpDevice,
    acpAgents: effectiveAcpAgentsList,
    acpProbing: Boolean(effectiveAcpAgent && probingAcpAgent === effectiveAcpAgent),
    agentDevice: effectiveAgentDevice,
    clients: clientsQuery.data ?? [],
  })

  const canSend =
    (prompt.trim().length > 0 || attachments.length > 0) && !sending && !uploadingFiles

  return (
    <main
      ref={launcherRootRef}
      className="home-launcher-canvas relative flex h-full min-h-0 flex-col overflow-y-auto pb-20 md:pb-6"
    >
      <input
        ref={fileInputRef}
        type="file"
        multiple
        className="hidden"
        onChange={(e) => {
          if (e.target.files?.length) {
            void handleUploadFiles(e.target.files)
            e.target.value = ''
          }
        }}
      />

      {/* Mobile Header */}
      <header className="flex h-12 shrink-0 items-center justify-between border-b border-border/60 px-4 md:hidden">
        <div className="flex items-center gap-2">
          <SidebarTrigger className="size-8 text-muted-foreground hover:text-foreground" />
          <span className="text-sm font-semibold tracking-tight text-foreground">Astmora</span>
        </div>
        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={() =>
              openHubConsole(pendingEvolutionCount > 0 ? 'evolution' : 'overview')
            }
            aria-label="中枢控制台与后脑进化"
            className="relative inline-flex size-8 items-center justify-center rounded-lg text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <BrainCircuit size={15} strokeWidth={1.7} />
            {gatekeeperNeedsAttention + pendingEvolutionCount > 0 ? (
              <span className="absolute top-1.5 right-1.5 size-1.5 rounded-full bg-brand" />
            ) : null}
          </button>
          <button
            type="button"
            onClick={openCommandMenu}
            aria-label="全局搜索"
            className="inline-flex size-8 items-center justify-center rounded-lg text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Search size={15} strokeWidth={1.7} />
          </button>
        </div>
      </header>

      {/* Desktop Top Utility Row: rail reopen pill (when collapsed) + actionable Gatekeeper / Evolution pills */}
      {(!homeRailOpen || gatekeeperNeedsAttention > 0 || pendingEvolutionCount > 0) && (
        <div className="hidden h-12 shrink-0 items-center justify-between gap-2 px-5 pt-2 md:flex">
          <div className="flex items-center gap-1.5">
            {!homeRailOpen && (
              <>
                <button
                  type="button"
                  onClick={() => window.dispatchEvent(new CustomEvent('astmora:open-home-rail'))}
                  className="inline-flex h-7.5 items-center gap-1.5 rounded-lg border border-border/75 bg-card/80 px-2.5 text-[12px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                >
                  <PanelLeft size={13.5} strokeWidth={1.7} />
                  <span>展开会话栏</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    ensureMessagesRoster()
                    void navigate({ to: '/', search: { agent: '', window: '' } })
                  }}
                  className="inline-flex h-7.5 items-center gap-1.5 rounded-lg px-2.5 text-[12px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                >
                  <MessageSquare size={13} strokeWidth={1.7} />
                  <span>消息工作台</span>
                </button>
              </>
            )}
          </div>
          <div className="flex items-center gap-2">
            {pendingEvolutionCount > 0 && (
              <button
                type="button"
                onClick={() => openHubConsole('evolution')}
                className="inline-flex h-7.5 items-center gap-1.5 rounded-full border border-brand/30 bg-brand/10 px-2.5 text-[12px] font-medium text-brand transition-colors hover:bg-brand/15 dark:text-brand-bright"
              >
                <Sparkles size={12} />
                <span className="tabular-nums">{pendingEvolutionCount} 条进化建议</span>
              </button>
            )}
            {gatekeeperNeedsAttention > 0 && (
              <button
                type="button"
                onClick={() => openHubConsole('overview')}
                className="inline-flex h-7.5 items-center gap-1.5 rounded-full border border-amber-500/35 bg-amber-500/10 px-2.5 text-[12px] font-medium text-amber-700 transition-colors hover:bg-amber-500/15 dark:text-amber-300"
              >
                <span className="size-1.5 rounded-full bg-amber-500" />
                <span>{gatekeeperNeedsAttention} 项待确认</span>
              </button>
            )}
          </div>
        </div>
      )}

      {llmReadiness === 'missing' && (
        <div className="mx-auto w-full max-w-[820px] px-4 pt-2 2xl:max-w-[880px]">
          <LlmSetupBanner />
        </div>
      )}

      {/* Centered Editorial Launcher Stage */}
      <section className="flex flex-1 flex-col items-center px-4 py-4 md:px-10 md:pb-14">
        <div className="my-auto flex w-full max-w-[820px] flex-col items-center py-2 2xl:max-w-[880px]">
          {/* Original Living Hoodie Robot */}
          <button
            type="button"
            onClick={handlePokeRobot}
            aria-label="Astmora 智能中枢"
            className="group relative mb-3 flex h-[132px] w-[124px] shrink-0 cursor-pointer items-end justify-center pb-1.5 focus:outline-none"
          >
            <span
              aria-hidden="true"
              className="home-launcher-aura pointer-events-none absolute -inset-x-5 top-3 bottom-1 rounded-full"
            />
            <div className="relative z-10 transition-transform duration-300 group-hover:-translate-y-0.5">
              <AstmoraRobotAvatar
                mood={sending ? 'thinking' : anyRunning ? 'guide' : 'idle'}
                variant="living"
                size={122}
                clicked={robotPoked}
                noBackdrop
              />
            </div>
            <span
              aria-hidden="true"
              className="pointer-events-none absolute bottom-0 h-2 w-16 rounded-full bg-foreground/18 blur-[5px] dark:bg-black/50"
            />
          </button>

          {/* Calm Typographic Heading */}
          <h1 className="mb-6 text-center text-[24px] font-semibold tracking-[-0.028em] text-foreground md:text-[26px]">
            {getTimeGreeting(now)}
          </h1>

          {/* Tactile Borderless-Controls Composer */}
          <div className="w-full">
            <form
              onSubmit={(e) => void handleSend(e)}
              onDragOver={(e) => {
                e.preventDefault()
                setDraggingFile(true)
              }}
              onDragLeave={() => setDraggingFile(false)}
              onDrop={handleDrop}
              className={`home-launcher-composer relative flex min-h-[138px] flex-col justify-between rounded-[22px] px-5 pt-4.5 pb-3 md:px-5 ${
                draggingFile ? 'ring-2 ring-brand/45' : ''
              }`}
            >
              {attachments.length > 0 && (
                <div className="mb-2 flex flex-wrap gap-1.5">
                  {attachments.map((file, idx) => (
                    <span
                      key={`${file.path}-${idx}`}
                      className="inline-flex max-w-[220px] items-center gap-1.5 rounded-full border border-border bg-secondary/75 px-2.5 py-1 text-[11.5px] text-foreground"
                    >
                      <Paperclip size={11.5} className="shrink-0 text-muted-foreground" />
                      <span className="truncate">{file.name}</span>
                      <button
                        type="button"
                        aria-label={`移除 ${file.name}`}
                        onClick={() =>
                          setAttachments((prev) => prev.filter((_, i) => i !== idx))
                        }
                        className="rounded-full p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
                      >
                        <X size={11} />
                      </button>
                    </span>
                  ))}
                </div>
              )}

              <textarea
                ref={textareaRef}
                value={prompt}
                onChange={(e) => setPrompt(e.target.value)}
                onCompositionStart={() => {
                  composingRef.current = true
                }}
                onCompositionEnd={() => {
                  composingRef.current = false
                  lastCompositionEndAtRef.current = Date.now()
                }}
                onKeyDown={handleTextareaKeyDown}
                onPaste={handlePaste}
                rows={2}
                placeholder="交代任务、粘贴日志或图片，/ 调用技能，@ 呼叫助理或设备…"
                className="w-full resize-none bg-transparent text-[15px] leading-relaxed tracking-[-0.008em] text-foreground placeholder:text-muted-foreground/55 focus:outline-none"
              />

              {/* Clean Borderless Ghost Controls Row */}
              <div className="mt-4 flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-1">
                  <button
                    type="button"
                    aria-label="添加附件"
                    title="添加文件或图片"
                    disabled={uploadingFiles}
                    onClick={() => fileInputRef.current?.click()}
                    className="inline-flex size-[30px] items-center justify-center rounded-[9px] text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground disabled:opacity-50"
                  >
                    {uploadingFiles ? (
                      <Loader2 size={14.5} className="animate-spin" />
                    ) : (
                      <Plus size={15.5} strokeWidth={1.85} />
                    )}
                  </button>

                  {/* Delicate Jade Accent Pill: Active Agent / Group */}
                  <div className="relative" data-launcher-popover="agent">
                    <button
                      type="button"
                      aria-haspopup="menu"
                      aria-expanded={openPopover === 'agent'}
                      onClick={() => {
                        setAgentSearch('')
                        setOpenPopover((cur) => (cur === 'agent' ? null : 'agent'))
                      }}
                      className="inline-flex h-[30px] max-w-[170px] items-center gap-1.5 rounded-full border border-brand/20 bg-brand/10 px-2.5 text-[12.5px] font-medium text-brand transition-colors hover:bg-brand/15 dark:border-brand-bright/22 dark:bg-brand/14 dark:text-brand-bright"
                    >
                      {isGroupTarget ? (
                        <Users size={13} strokeWidth={1.85} className="shrink-0" />
                      ) : (
                        <span className="size-[5.5px] shrink-0 rounded-full bg-brand dark:bg-brand-bright" />
                      )}
                      <span className="truncate">{targetDisplayName}</span>
                      <ChevronDown size={12} className="shrink-0 opacity-75" />
                    </button>

                    {openPopover === 'agent' && (
                      <div
                        role="menu"
                        className="absolute bottom-full left-0 z-40 mb-2 flex max-h-[min(320px,48vh)] w-68 flex-col rounded-2xl border border-border-accent/90 bg-popover p-1.5 text-popover-foreground shadow-[var(--shadow-popover)]"
                      >
                        {sortedAgents.length > 6 && (
                          <label className="mb-1.5 flex h-8 shrink-0 items-center gap-1.5 rounded-xl bg-secondary/75 px-2.5">
                            <Search size={13} className="shrink-0 text-muted-foreground" />
                            <input
                              autoFocus
                              value={agentSearch}
                              onChange={(e) => setAgentSearch(e.target.value)}
                              placeholder={`搜索 ${sortedAgents.length} 位智能体或群聊…`}
                              className="w-full bg-transparent text-[12.5px] text-foreground placeholder:text-muted-foreground focus:outline-none"
                            />
                          </label>
                        )}
                        <div className="min-h-0 flex-1 overflow-y-auto">
                        <div className="px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
                          选择智能体
                        </div>
                        {filteredPickerAgents.map((agent) => {
                          const selected = !isGroupTarget && activeAgent?.id === agent.id
                          return (
                            <button
                              key={agent.id}
                              type="button"
                              onClick={() => {
                                setSelectedTarget(agent.id)
                                setSelectedSessionId(NEW_SESSION_VALUE)
                                setOpenPopover(null)
                              }}
                              className={`flex w-full items-center justify-between gap-2 rounded-xl px-2.5 py-2 text-left text-[13px] transition-colors ${
                                selected
                                  ? 'bg-brand/10 font-medium text-foreground'
                                  : 'text-foreground/90 hover:bg-menu-hover'
                              }`}
                            >
                              <span className="flex min-w-0 items-center gap-2">
                                <span
                                  className={`size-2 shrink-0 rounded-full ${
                                    agent.status === 'running'
                                      ? 'bg-status-running'
                                      : 'bg-status-online'
                                  }`}
                                />
                                <span className="flex min-w-0 flex-col">
                                  <span className="truncate">{cleanAgentName(agent)}</span>
                                  {agent.roleName && (
                                    <span className="truncate text-[11px] font-normal text-muted-foreground">
                                      {agent.roleName}
                                    </span>
                                  )}
                                </span>
                              </span>
                              {selected && (
                                <Check
                                  size={14}
                                  className="shrink-0 text-brand dark:text-brand-bright"
                                />
                              )}
                            </button>
                          )
                        })}

                        {filteredPickerGroups.length > 0 && (
                          <>
                            <div className="my-1 h-px bg-border/80" />
                            <div className="px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
                              协作群聊
                            </div>
                            {filteredPickerGroups.map((group) => {
                              const selected = isGroupTarget && activeGroup?.id === group.id
                              return (
                                <button
                                  key={group.id}
                                  type="button"
                                  onClick={() => {
                                    setSelectedTarget(`group:${group.id}`)
                                    setOpenPopover(null)
                                  }}
                                  className={`flex w-full items-center justify-between gap-2 rounded-xl px-2.5 py-2 text-left text-[13px] transition-colors ${
                                    selected
                                      ? 'bg-brand/10 font-medium text-foreground'
                                      : 'text-foreground/90 hover:bg-menu-hover'
                                  }`}
                                >
                                  <span className="flex min-w-0 items-center gap-2">
                                    <Users
                                      size={13.5}
                                      className="shrink-0 text-brand dark:text-brand-bright"
                                    />
                                    <span className="truncate">
                                      {group.name || `群聊 ${group.id.slice(0, 6)}`}
                                    </span>
                                    {group.is_account_mesh_all && (
                                      <span className="shrink-0 rounded bg-brand/12 px-1 py-0.5 text-[9.5px] font-medium leading-none text-brand dark:bg-brand/18 dark:text-brand-bright">
                                        组网全员
                                      </span>
                                    )}
                                  </span>
                                  {selected && (
                                    <Check
                                      size={14}
                                      className="shrink-0 text-brand dark:text-brand-bright"
                                    />
                                  )}
                                </button>
                              )
                            })}
                          </>
                        )}
                        {filteredPickerAgents.length === 0 && filteredPickerGroups.length === 0 && (
                          <p className="py-4 text-center text-xs text-muted-foreground">未找到匹配项</p>
                        )}
                        </div>
                      </div>
                    )}
                  </div>

                  {/* Borderless Ghost Session Picker */}
                  {!isGroupTarget && (
                    <div className="relative" data-launcher-popover="session">
                      <button
                        type="button"
                        aria-haspopup="menu"
                        aria-expanded={openPopover === 'session'}
                        onClick={() =>
                          setOpenPopover((cur) => (cur === 'session' ? null : 'session'))
                        }
                        className="inline-flex h-[30px] max-w-[160px] items-center gap-1 rounded-[9px] px-2.5 text-[12.5px] text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground"
                      >
                        <span className="truncate">{sessionDisplayName}</span>
                        <ChevronDown size={12} className="shrink-0 opacity-70" />
                      </button>

                      {openPopover === 'session' && (
                        <div
                          role="menu"
                          className="absolute bottom-full left-0 z-40 mb-2 max-h-[min(300px,46vh)] w-64 overflow-y-auto rounded-2xl border border-border-accent/90 bg-popover p-1.5 text-popover-foreground shadow-[var(--shadow-popover)]"
                        >
                          <button
                            type="button"
                            onClick={() => {
                              setSelectedSessionId(NEW_SESSION_VALUE)
                              setOpenPopover(null)
                            }}
                            className={`flex w-full items-center justify-between gap-2 rounded-xl px-2.5 py-2 text-left text-[13px] transition-colors ${
                              selectedSessionId === NEW_SESSION_VALUE
                                ? 'bg-brand/10 font-medium text-foreground'
                                : 'text-foreground/90 hover:bg-menu-hover'
                            }`}
                          >
                            <span className="inline-flex items-center gap-2">
                              <Plus size={14} className="text-brand dark:text-brand-bright" />
                              <span>新建独立窗口</span>
                            </span>
                            {selectedSessionId === NEW_SESSION_VALUE && (
                              <Check
                                size={14}
                                className="shrink-0 text-brand dark:text-brand-bright"
                              />
                            )}
                          </button>

                          {agentSessions.length > 0 && (
                            <>
                              <div className="my-1 h-px bg-border/80" />
                              <div className="px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
                                切换已有窗口
                              </div>
                              {agentSessions.map((win) => {
                                const selected = selectedSessionId === win.id
                                return (
                                  <button
                                    key={win.id}
                                    type="button"
                                    onClick={() => {
                                      setSelectedSessionId(win.id)
                                      setOpenPopover(null)
                                    }}
                                    className={`flex w-full items-center justify-between gap-2 rounded-xl px-2.5 py-2 text-left text-[13px] transition-colors ${
                                      selected
                                        ? 'bg-brand/10 font-medium text-foreground'
                                        : 'text-foreground/90 hover:bg-menu-hover'
                                    }`}
                                  >
                                    <span className="flex min-w-0 items-center gap-2">
                                      <span
                                        className={`size-1.5 shrink-0 rounded-full ${
                                          win.status === 'running'
                                            ? 'bg-status-running'
                                            : 'bg-muted-foreground/40'
                                        }`}
                                      />
                                      <span className="truncate">{windowDisplayTitle(win)}</span>
                                    </span>
                                    {selected && (
                                      <Check
                                        size={14}
                                        className="shrink-0 text-brand dark:text-brand-bright"
                                      />
                                    )}
                                  </button>
                                )
                              })}
                            </>
                          )}
                        </div>
                      )}
                    </div>
                  )}
                </div>

                {/* Right Ghost Group + Monochrome High-Contrast Send */}
                <div className="ms-auto flex items-center gap-1">
                  {!isGroupTarget && (
                    <>
                      <button
                        type="button"
                        aria-label="选择模型与引擎"
                        title={engineButtonSummary.title}
                        disabled={!activeAgent}
                        onClick={() => {
                          setOpenPopover(null)
                          setEngineModalOpen(true)
                        }}
                        className={`inline-flex h-[30px] max-w-[230px] items-center gap-1.5 rounded-[9px] border px-2.5 text-[12.5px] transition-colors disabled:opacity-50 ${
                          engineButtonSummary.isAcp
                            ? 'border-border/75 bg-secondary/70 text-foreground/90 hover:bg-secondary'
                            : 'border-transparent text-muted-foreground hover:bg-secondary hover:text-foreground'
                        }`}
                      >
                        {engineButtonSummary.isSharedOrRemote ? (
                          <Globe
                            size={12.5}
                            strokeWidth={1.7}
                            className="shrink-0 text-brand dark:text-brand-bright"
                          />
                        ) : engineButtonSummary.isAcp ? (
                          <span
                            className="size-1.5 shrink-0 rounded-full bg-brand dark:bg-brand-bright"
                            aria-hidden
                          />
                        ) : (
                          <Zap size={13} strokeWidth={1.6} className="shrink-0 opacity-80" />
                        )}
                        <span className="truncate">{engineButtonSummary.label}</span>
                        <ChevronDown size={12} className="shrink-0 opacity-70" />
                      </button>

                      {!engineButtonSummary.isAcp && (
                        <div className="relative" data-launcher-popover="effort">
                          <button
                            type="button"
                            aria-label="思考深度"
                            aria-haspopup="menu"
                            aria-expanded={openPopover === 'effort'}
                            disabled={!activeAgent}
                            onClick={() =>
                              setOpenPopover((cur) => (cur === 'effort' ? null : 'effort'))
                            }
                            className="inline-flex h-[30px] items-center gap-1 rounded-[9px] px-2 text-[12.5px] text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground disabled:opacity-50"
                          >
                            <Brain size={13} strokeWidth={1.6} className="shrink-0 opacity-80" />
                            <span>{effortDisplay(activeEffort)}</span>
                            <ChevronDown size={12} className="shrink-0 opacity-70" />
                          </button>

                          {openPopover === 'effort' && (
                            <div
                              role="menu"
                              className="absolute right-0 bottom-full z-40 mb-2 w-56 rounded-2xl border border-border-accent/90 bg-popover p-1.5 text-popover-foreground shadow-[var(--shadow-popover)]"
                            >
                              <div className="px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
                                思考深度
                              </div>
                              {(
                                [
                                  ['low', '均衡 · 快速响应'],
                                  ['high', '深度 · 复杂推理'],
                                  ['max', '最深 · 全力思考'],
                                ] as const
                              ).map(([val, text]) => {
                                const selected = activeEffort === val
                                return (
                                  <button
                                    key={val}
                                    type="button"
                                    onClick={() => void handleSelectEffort(val)}
                                    className={`flex w-full items-center justify-between rounded-xl px-2.5 py-1.5 text-left text-[13px] transition-colors ${
                                      selected
                                        ? 'bg-brand/10 font-medium text-foreground'
                                        : 'text-foreground/90 hover:bg-menu-hover'
                                    }`}
                                  >
                                    <span>{text}</span>
                                    {selected && (
                                      <Check
                                        size={14}
                                        className="text-brand dark:text-brand-bright"
                                      />
                                    )}
                                  </button>
                                )
                              })}
                            </div>
                          )}
                        </div>
                      )}
                    </>
                  )}

                  {!isGroupTarget && voiceEnabled && (
                    <button
                      type="button"
                      aria-label="语音通话"
                      title="开启语音对话"
                      disabled={!activeAgent}
                      onClick={() => setVoiceOpen(true)}
                      className="inline-flex size-[30px] items-center justify-center rounded-[9px] text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground disabled:opacity-45"
                    >
                      <Mic size={15} strokeWidth={1.7} />
                    </button>
                  )}

                  <button
                    type="submit"
                    aria-label="发送指令"
                    disabled={!canSend}
                    className="ml-1 inline-flex size-[32px] items-center justify-center rounded-full bg-foreground text-background transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-30"
                  >
                    {sending ? (
                      <Loader2 size={15} className="animate-spin" />
                    ) : (
                      <ArrowUp size={16} strokeWidth={2.2} />
                    )}
                  </button>
                </div>
              </div>
            </form>

            {statusError && (
              <div className="mt-2.5 flex items-center justify-between rounded-xl border border-destructive/30 bg-destructive/10 px-3.5 py-2 text-[12.5px] text-destructive">
                <span className="truncate">{statusError}</span>
                <button
                  type="button"
                  onClick={() => setStatusError(null)}
                  className="ml-2 shrink-0 opacity-75 hover:opacity-100"
                >
                  <X size={13} />
                </button>
              </div>
            )}

            {/* Whisper-Quiet Unboxed Context Bar */}
            <div className="mt-3.5 flex flex-wrap items-center justify-center gap-x-4 gap-y-1.5 text-[12px] text-muted-foreground/75">
              <div className="relative" data-launcher-popover="device">
                <button
                  type="button"
                  aria-haspopup="menu"
                  aria-expanded={openPopover === 'device'}
                  onClick={() =>
                    setOpenPopover((cur) => (cur === 'device' ? null : 'device'))
                  }
                  className="inline-flex items-center gap-1.5 rounded-md px-1.5 py-0.5 transition-colors hover:bg-accent/55 hover:text-foreground"
                >
                  {selectedClient?.kind === 'phone' || selectedClient?.kind === 'android' ? (
                    <Smartphone size={13} strokeWidth={1.75} className="opacity-80" />
                  ) : (
                    <Monitor size={13} strokeWidth={1.75} className="opacity-80" />
                  )}
                  <span className="max-w-[140px] truncate">
                    {selectedClient ? selectedClient.name || selectedClient.id : '本机执行'}
                  </span>
                  <ChevronDown size={11} className="opacity-60" />
                </button>

                {openPopover === 'device' && (
                  <div
                    role="menu"
                    className="absolute bottom-full left-1/2 z-40 mb-2 w-60 -translate-x-1/2 rounded-2xl border border-border-accent/90 bg-popover p-1.5 text-popover-foreground shadow-[var(--shadow-popover)]"
                  >
                    <div className="px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
                      执行节点（{onlineClients.length} 台在线）
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        setSelectedClientId('')
                        setOpenPopover(null)
                      }}
                      className={`flex w-full items-center justify-between rounded-xl px-2.5 py-1.5 text-left text-[12.5px] transition-colors ${
                        !selectedClientId
                          ? 'bg-brand/10 font-medium text-foreground'
                          : 'text-foreground/90 hover:bg-menu-hover'
                      }`}
                    >
                      <span>本机执行（默认）</span>
                      {!selectedClientId && (
                        <Check size={13.5} className="text-brand dark:text-brand-bright" />
                      )}
                    </button>
                    {onlineClients.map((client) => {
                      const selected = selectedClientId === client.id
                      return (
                        <button
                          key={client.id}
                          type="button"
                          onClick={() => {
                            setSelectedClientId(client.id)
                            setOpenPopover(null)
                          }}
                          className={`flex w-full items-center justify-between gap-2 rounded-xl px-2.5 py-1.5 text-left text-[12.5px] transition-colors ${
                            selected
                              ? 'bg-brand/10 font-medium text-foreground'
                              : 'text-foreground/90 hover:bg-menu-hover'
                          }`}
                        >
                          <span className="flex min-w-0 items-center gap-2">
                            <span className="size-1.5 shrink-0 rounded-full bg-status-online" />
                            <span className="truncate">{client.name || client.id}</span>
                          </span>
                          {selected && (
                            <Check
                              size={13.5}
                              className="shrink-0 text-brand dark:text-brand-bright"
                            />
                          )}
                        </button>
                      )
                    })}
                    <div className="my-1 h-px bg-border/80" />
                    <button
                      type="button"
                      value="/settings?tab=devices"
                      onClick={() => {
                        setOpenPopover(null)
                        void navigate({ to: '/settings', search: { tab: 'devices' } })
                      }}
                      className="flex w-full items-center justify-between rounded-xl px-2.5 py-1.5 text-left text-[12px] text-muted-foreground hover:bg-menu-hover hover:text-foreground"
                    >
                      <span>管理多端与 Mesh 设备…</span>
                    </button>
                  </div>
                )}
              </div>

              {showWorktreeOption && (
                <>
                  <span className="size-[3px] rounded-full bg-muted-foreground/35" aria-hidden />
                  <button
                    type="button"
                    aria-pressed={useWorktree}
                    onClick={() => setUseWorktree((v) => !v)}
                    title="在独立 Git Worktree 分支中隔离改动，完成后可一键审查合并"
                    className={`inline-flex items-center gap-1.5 rounded-md px-2 py-0.5 transition-colors ${
                      useWorktree
                        ? 'bg-brand/12 font-medium text-brand dark:bg-brand/18 dark:text-brand-bright'
                        : 'hover:bg-accent/55 hover:text-foreground'
                    }`}
                  >
                    <GitBranch size={12.5} strokeWidth={1.8} />
                    <span>{useWorktree ? 'Worktree 隔离已开启' : 'Worktree 隔离'}</span>
                  </button>
                </>
              )}

              <span className="size-[3px] rounded-full bg-muted-foreground/35" aria-hidden />

              <div className="relative" data-launcher-popover="security">
                {(() => {
                  const isAcpSecurity = !isGroupTarget && Boolean(effectiveAcpAgent)
                  const acpModes = isAcpSecurity
                    ? acpPermissionOptions(effectiveAcpAgent, effectiveAcpAgentsList)
                    : []
                  const activeAcpModeVal = isAcpSecurity
                    ? effectiveAcpMode ||
                      acpDefaultModeValue(effectiveAcpAgent, effectiveAcpAgentsList)
                    : ''
                  const activeAcpModeLabel =
                    acpModes.find(([id]) => id === activeAcpModeVal)?.[1] ?? activeAcpModeVal
                  const isHighRisk = isAcpSecurity
                    ? activeAcpModeVal === 'full-access' || activeAcpModeVal === 'bypassPermissions'
                    : securityMode === 'danger_full_access'
                  return (
                    <>
                      <button
                        type="button"
                        aria-haspopup="menu"
                        aria-expanded={openPopover === 'security'}
                        onClick={() =>
                          setOpenPopover((cur) => (cur === 'security' ? null : 'security'))
                        }
                        className={`inline-flex items-center gap-1.5 rounded-md px-1.5 py-0.5 transition-colors hover:bg-accent/55 ${
                          isHighRisk
                            ? 'text-amber-600 dark:text-amber-400'
                            : 'hover:text-foreground'
                        }`}
                      >
                        {isHighRisk ? (
                          <ShieldAlert size={13} strokeWidth={1.8} />
                        ) : (
                          <ShieldCheck size={13} strokeWidth={1.8} className="opacity-80" />
                        )}
                        <span>
                          {isAcpSecurity ? activeAcpModeLabel : securityDisplay(securityMode)}
                        </span>
                        <ChevronDown size={11} className="opacity-60" />
                      </button>

                      {openPopover === 'security' && (
                        <div
                          role="menu"
                          className="absolute right-0 bottom-full z-40 mb-2 w-60 rounded-2xl border border-border-accent/90 bg-popover p-1.5 text-popover-foreground shadow-[var(--shadow-popover)]"
                        >
                          <div className="px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
                            {isAcpSecurity ? 'ACP 权限模式' : '执行权限模式'}
                          </div>
                          {isAcpSecurity
                            ? acpModes.map(([modeId, modeLabel]) => {
                                const selected = activeAcpModeVal === modeId
                                return (
                                  <button
                                    key={modeId}
                                    type="button"
                                    onClick={() => void handleSelectAcpMode(modeId)}
                                    className={`flex w-full items-center justify-between gap-2 rounded-xl px-2.5 py-2 text-left transition-colors ${
                                      selected
                                        ? 'bg-brand/10 text-foreground'
                                        : 'text-foreground/90 hover:bg-menu-hover'
                                    }`}
                                  >
                                    <span className="text-[12.5px] font-medium">{modeLabel}</span>
                                    {selected && (
                                      <Check
                                        size={13.5}
                                        className="shrink-0 text-brand dark:text-brand-bright"
                                      />
                                    )}
                                  </button>
                                )
                              })
                            : (
                                [
                                  ['read_only', '只读模式', '仅读取与分析，不修改文件'],
                                  ['workspace_write', '工作区可写', '允许在当前工作区读写与运行'],
                                  ['danger_full_access', '完全权限', '放开沙箱与系统级操作限制'],
                                ] as const
                              ).map(([mode, label, desc]) => {
                                const selected = securityMode === mode
                                return (
                                  <button
                                    key={mode}
                                    type="button"
                                    onClick={() => void handleSelectSecurityMode(mode)}
                                    className={`flex w-full items-center justify-between gap-2 rounded-xl px-2.5 py-2 text-left transition-colors ${
                                      selected
                                        ? 'bg-brand/10 text-foreground'
                                        : 'text-foreground/90 hover:bg-menu-hover'
                                    }`}
                                  >
                                    <span className="flex min-w-0 flex-col">
                                      <span className="text-[12.5px] font-medium">{label}</span>
                                      <span className="text-[11px] text-muted-foreground">
                                        {desc}
                                      </span>
                                    </span>
                                    {selected && (
                                      <Check
                                        size={13.5}
                                        className="shrink-0 text-brand dark:text-brand-bright"
                                      />
                                    )}
                                  </button>
                                )
                              })}
                        </div>
                      )}
                    </>
                  )
                })()}
              </div>
            </div>
          </div>
        </div>
      </section>

      {activeAgent && (
        <ModelEngineDialog
          open={engineModalOpen}
          onOpenChange={setEngineModalOpen}
          description={
            activeWindow
              ? '为当前已选窗口选择 API 或 ACP 引擎及对应模型。'
              : '为本次新发起的任务选择 API 或 ACP 引擎及对应模型。'
          }
          busy={sending}
          model={activeModel}
          defaultModel={defaultApiModel}
          models={modelsList}
          apiModels={apiModelsMeta}
          apiProviders={apiProvidersList}
          apiRefreshing={refreshingApiModels}
          onRefreshApi={refreshApiModels}
          onOpenSettings={() => void navigate({ to: '/settings', search: { tab: 'models' } })}
          agentDevice={effectiveAgentDevice}
          clients={clientsQuery.data ?? []}
          onRefreshPeers={() => {
            void queryClient.invalidateQueries({ queryKey: ['clients'] })
            void queryClient.invalidateQueries({ queryKey: ['device-acp-agents'] })
          }}
          onOpenDevices={() => void navigate({ to: '/settings', search: { tab: 'devices' } })}
          acpDevice={effectiveAcpDevice}
          acpAgent={effectiveAcpAgent}
          acpModel={effectiveAcpModel}
          localAcpAgents={localAcpAgentsList}
          acpProbing={Boolean(effectiveAcpAgent && probingAcpAgent === effectiveAcpAgent)}
          onRefreshAcp={(provider, deviceId) => probeAcpModels(provider, true, deviceId)}
          lastAcpProvider={lastAcpProviderRef.current}
          onAcpAgent={(value, deviceId) => void handleSelectAcpAgent(value, deviceId)}
          onAcpModel={(modelValue) => void handleSelectAcpModel(modelValue)}
          onModel={(value) => void handleSelectModel(value)}
        />
      )}

      {activeAgent && (
        <VoiceCallDialog
          open={voiceOpen}
          onOpenChange={setVoiceOpen}
          agentId={activeAgent.id}
          agentName={cleanAgentName(activeAgent)}
          sessionId={selectedSessionId === NEW_SESSION_VALUE ? 'main' : selectedSessionId}
          sessionTitle={sessionDisplayName}
          onOpenSettings={() => {
            setVoiceOpen(false)
            void navigate({ to: '/settings', search: { tab: 'models' } })
          }}
        />
      )}
    </main>
  )
}
