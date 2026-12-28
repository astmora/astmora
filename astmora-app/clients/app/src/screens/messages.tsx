import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { useIsTabActive, useTabRouteSearch } from '@/lib/tab-route-context'
import { consumeLauncherPrompt } from '@/lib/launcher-handoff'
import {
  Activity,
  AlarmClock,
  AlertTriangle,
  Archive,
  ArrowDown,
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  ArrowUpRight,
  AudioLines,
  Bell,
  BellOff,
  Brain,
  Check,
  CheckCheck,
  ChevronDown,
  ChevronRight,
  CircleStop,
  Copy,
  CornerDownRight,
  Eye,
  FileDiff,
  FilePenLine,
  FolderTree,
  GitBranch,
  Globe,
  Laptop,
  LayoutDashboard,
  Layers,
  Loader2,
  Lock,
  MessageSquare,
  PanelLeft,
  PanelLeftClose,
  PanelRight,
  Paperclip,
  Pencil,
  Pin,
  PinOff,
  Plus,
  RefreshCw,
  Scan,
  Search,
  Settings,
  ShieldCheck,
  Sparkles,
  Split,
  Square,
  SquarePlus,
  SquareTerminal,
  Terminal,
  Trash2,
  User,
  UserPlus,
  Users,
  Wrench,
  X,
  Zap,
} from 'lucide-react'
import {
  CreateGroupDialog,
  GroupChatPane,
  JoinGroupDialog,
} from '@/components/group-chat-pane'
import { MeshRemoteAgentPane } from '@/components/mesh-remote-agent-pane'
import { GROUP_MENTIONS_EVENT, getMentionedGroupIds } from '@/components/group-notifier'
import { RightWorkbench, type ProcessBadge, type RightWorkbenchTab } from '@/components/right-workbench'
import { fetchPlugins } from '@/components/plugins/api'
import {
  dispatchPluginToast,
  isWorkbenchPluginTabId,
  matchPluginSlashCommands,
  parsePluginSlashInput,
  PLUGIN_CHAT_COMPOSE_EVENT,
  PLUGIN_OPEN_PANEL_EVENT,
  type ResolvedPluginSlashCommand,
} from '@/lib/plugin-contributions'
import { executePluginAction } from '@/lib/plugin-runtime-host'
import type { ChangesSection } from '@/components/workbench-changes-pane'
import { type WorkbenchFileMutation } from '@/components/workbench-files-pane'
import {
  formatFileTabLabels,
  type ResolvedWorkspaceEntry,
  type WorkspaceFileTab,
  WorkspaceFileTabPane,
} from '@/components/workspace-file-tab-pane'
import { ChatMarkdownBody, type ChatFileLinkHandler } from '@/components/chat-markdown-body'
import { HubBrainsFloatingPill } from '@/components/home/hub-brains-pill'
import { SessionTasksStrip } from '@/components/chat/session-tasks-strip'
import { VoiceCallDialog } from '@/components/voice-call-dialog'
import { useVoiceCapabilityEnabled } from '@/lib/system-capabilities'
import { copyTextToClipboard, SubtleFileIcon } from '@/components/markdown-code'
import { groupModelsByPrefix } from '@/lib/model-groups'
import { randomUuid } from '@/lib/random-id'
import {
  OPEN_WORKBENCH_VIRTUAL_SCREEN_EVENT,
  setVirtualScreenTarget,
  startVirtualScreen,
} from '@/lib/virtual-screen-store'
import {
  createContext,
  forwardRef,
  memo,
  useCallback,
  useContext,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from 'react'
import { createPortal } from 'react-dom'

import { ApprovalCardStack } from '@/components/approval-card'
import {
  AgentCreatorDialog,
  AgentQuickListDialog,
  FirstAgentOnboarding,
  SlashHelpDialog,
} from '@/components/agent-creator'
import {
  AgentRenameDialog,
  AgentRetireDialog,
  AgentTriggerDialog,
  retireBlockedReason,
} from '@/components/agent-context-menu'
import { ContextMenuSurface } from '@/components/ui/context-menu-surface'
import { createWorkspaceTab } from '@/lib/workspace-tabs-store'
import { openCommandMenu } from '@/components/command-menu'
import { CredentialRequestBannerStack } from '@/components/credential-prompt-modal'
import { normalizeBoardSession, ProcessBoardSplit } from '@/components/chat-board-pane'
import { ChoiceCardStack } from '@/components/choice-card'
import {
  getSlashArgMode,
  matchSlashCommands,
  parseSlashInput,
  type SlashCommandId,
} from '@/lib/slash-commands'
import {
  formatProtocolLabel,
  formatUsageSummary,
  normalizePendingSteers,
  type LoopWarningState,
  type TokenUsage,
} from '@/lib/runtime-stream'
import {
  clampRosterWidth,
  defaultRosterWidth,
  maxRosterWidth,
  readRosterWidth,
  ROSTER_MAX,
  ROSTER_MIN,
  writeRosterWidth,
} from '@/lib/roster-width'
import {
  buildFlatWindowTabs,
  classifySystemInjectedMessage,
  formatCompactSessionLabel,
  isGroupChatWindow,
  isHubMindWindow,
  isSystemCreatedWindow,
} from '@/lib/chat-chrome'
import { classifyChatError, resolveLlmReadiness } from '@/lib/llm-readiness'
import { LlmSetupBanner } from '@/components/llm-setup-banner'
import {
  attachmentLimitMessage,
  clearServiceNotices,
  closeWindow,
  composeAttachmentMessage,
  forkWindow,
  getBoardSnapshot,
  getGroupSettings,
  getSecurityPolicy,
  getSessionContext,
  imageExtensionForMime,
  isGovernanceAgentId,
  listAgents,
  listChoices,
  listCredentialRequests,
  listDeviceAcpAgents,
  listGroups,
  listMeshAgents,
  effectiveGroupKind,
  type GroupKind,
  type GroupView,
  type LocalGroupPolicy,
  listLlmProviders,
  listPendingApprovals,
  listServiceNotices,
  listWorktrees,
  loadJournal,
  loadModelCatalog,
  makeGroupAgentParam,
  makeMeshAgentParam,
  markGroupRead,
  markServiceNoticesRead,
  openWindow,
  parseGroupChatId,
  parseMeshAgentParam,
  probeAcpAgent,
  retireAgent,
  SERVICE_NOTICES_ID,
  type AcpAgentOption,
  type AgentTriggerMode,
  type ApiModelMeta,
  type ApiProviderGroup,
  type JournalPage,
  type ModelCatalog,
  type RetireSummary,
  type SecurityPermissionMode,
  requestRunReplay,
  saveAgentEmpowerment,
  saveAgentTrigger,
  saveModel,
  saveReasoning,
  saveWindowAcp,
  sendChat,
  steerChat,
  updateGroupPolicy,
  updateSecurityPolicy,
  uploadChatFile,
  stopChat,
  watchEvents,
  type Agent,
  type JournalEntry,
  type RunEvent,
  type RunFrame,
} from '../api'
import {
  dedupePeerClients,
  isRemotePeerClient,
  listClients,
  peerClientHasAcp,
  type WorkClient,
} from '../client'
import {
  describeLiveTool,
  formatCompletedToolSummary,
  formatLiveToolHeadline,
  formatLiveToolPreview,
  isSearchToolName,
  summarizeStepsActivity,
} from '../lib/live-activity'
import {
  findStep,
  foldLive,
  foldLiveAnswerState,
  foldResumedBatch,
  isResumedAnswerLanded,
  isThinkingTitle,
  joinReceipt,
  liveThinkingStep,
  resolveVisibleLiveAnswer,
  stepFromText,
  thoughtPreview,
  turnSessionKey,
  type ResumedRun,
  type Step,
} from '../lib/resumed-run'
import { apiUrl, SPACE_SWITCHED_EVENT } from '../server-base'
import {
  captureShellRegion,
  captureViewport,
  cropIsValid,
  desktopPayloadToFile,
  readDesktopClipboardImage,
  screenshotName,
  SHELL_SCREENSHOT_UNAVAILABLE,
  usesDesktopShellScreenshot,
  type DesktopImagePayload,
  type ScreenshotCrop,
} from '../screenshot'
import { isTauriDesktop } from '../server-base'
import { deviceKindLabel } from '@/device'
import { hapticSuccess, isTouchComposer } from '../interaction'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import {
  AiLoadingState,
  formatElapsed,
  PixelWaveLoader,
  ShimmerText,
} from '@/components/ui/ai-primitives'
import { Input } from '@/components/ui/input'
import { PhoneBar } from '@/components/phone-bar'
import { ServiceNoticesPane } from '@/components/service-notices-pane'
import { Separator } from '@/components/ui/separator'
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from '@/components/ui/sheet'
import { SidebarTrigger } from '@/components/ui/sidebar'
import { useIsMobile } from '@/hooks/use-mobile'
import { CodeBlock, DiffBlock, ExecutionReceipt } from '@/components/diff-view'
import { extractTurnChangedFiles } from '@/lib/diff-view'
import {
  buildProcessTimelineBlocks,
  formatTimelineStepVerb,
  parseActivityCommand,
  summarizeTurnSteps,
  type StepKind,
} from '@/lib/process-step'
import type { WorkspacePathTarget } from '@/lib/inline-code-semantics'
import { Face, GroupAvatar, inferAvatarActivity } from '../face'
import { cleanAgentName, displayName, resolvedDeviceName, sortAgents, subtitle } from '../people'

const ChatFileLinkContext = createContext<ChatFileLinkHandler | null>(null)
const ChatActionReplyContext = createContext<((reply: string) => void) | null>(null)

type RemoteFileEntry = { name: string; path: string; kind: string }

const NESTED_CODE_DIRS = new Set(['public', 'src', 'lib', 'test', 'app', 'domains'])
const FILE_TABS_KEY = 'astmora-chat-file-tabs'

function readFileTabs(): Record<string, WorkspaceFileTab[]> {
  try {
    const raw = sessionStorage.getItem(FILE_TABS_KEY)
    if (!raw) return {}
    const parsed: unknown = JSON.parse(raw)
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {}
    const out: Record<string, WorkspaceFileTab[]> = {}
    for (const [agent, list] of Object.entries(parsed as Record<string, unknown>)) {
      if (!Array.isArray(list)) continue
      const tabs: WorkspaceFileTab[] = []
      for (const item of list) {
        if (!item || typeof item !== 'object') continue
        const row = item as Record<string, unknown>
        if (
          typeof row.id === 'string' &&
          typeof row.path === 'string' &&
          (row.kind === 'file' || row.kind === 'directory')
        ) {
          tabs.push({
            id: row.id,
            path: row.path,
            kind: row.kind,
            client: typeof row.client === 'string' ? row.client : '',
            ...(typeof row.lineStart === 'number' ? { lineStart: row.lineStart } : {}),
            ...(typeof row.lineEnd === 'number' ? { lineEnd: row.lineEnd } : {}),
          })
        }
      }
      if (tabs.length > 0) out[agent] = tabs
    }
    return out
  } catch {
    return {}
  }
}

function writeFileTabs(next: Record<string, WorkspaceFileTab[]>) {
  try {
    sessionStorage.setItem(FILE_TABS_KEY, JSON.stringify(next))
  } catch {
    // Session storage may be unavailable in restricted frames.
  }
}

async function fetchDirItems(path: string, q = ''): Promise<RemoteFileEntry[]> {
  if (path.split('/').some((seg) => seg.startsWith('.'))) return []
  const params = new URLSearchParams({ path, q, limit: '200' })
  const response = await fetch(apiUrl(`/api/files?${params}`), { cache: 'no-store' })
  if (!response.ok) return []
  const body = (await response.json().catch(() => null)) as { items?: unknown } | null
  if (!body || !Array.isArray(body.items)) return []
  return body.items.flatMap((item) => {
    if (!item || typeof item !== 'object') return []
    const row = item as Record<string, unknown>
    if (typeof row.name !== 'string' || typeof row.path !== 'string' || typeof row.kind !== 'string') {
      return []
    }
    return [{ name: row.name, path: row.path, kind: row.kind }]
  })
}

async function buildAgentFileIndex(
  agentRelRoot: string,
): Promise<Map<string, 'file' | 'directory'>> {
  const map = new Map<string, 'file' | 'directory'>()
  const record = (items: RemoteFileEntry[]) => {
    for (const item of items) {
      map.set(item.path, item.kind === 'directory' ? 'directory' : 'file')
    }
  }

  const rootItems = await fetchDirItems('', '')
  record(rootItems)

  if (!agentRelRoot) return map
  map.set(agentRelRoot, 'directory')
  const agentItems = await fetchDirItems(agentRelRoot, '')
  record(agentItems)

  const childDirs = agentItems
    .filter(
      (item) =>
        item.kind === 'directory' &&
        !item.name.startsWith('.') &&
        item.name !== 'sessions' &&
        item.name !== 'node_modules',
    )
    .slice(0, 8)

  await Promise.all(
    childDirs.map(async (child) => {
      const subItems = await fetchDirItems(child.path, '')
      record(subItems)
      const nested = subItems
        .filter((item) => item.kind === 'directory' && NESTED_CODE_DIRS.has(item.name))
        .slice(0, 6)
      await Promise.all(
        nested.map(async (sub) => {
          record(await fetchDirItems(sub.path, ''))
        }),
      )
    }),
  )

  return map
}

function resolveIndexedEntry(
  rawPath: string,
  agentRelRoot: string,
  index: Map<string, 'file' | 'directory'>,
): ResolvedWorkspaceEntry | null {
  if (agentRelRoot && rawPath !== agentRelRoot && !rawPath.startsWith(`${agentRelRoot}/`)) {
    const scoped = `${agentRelRoot}/${rawPath}`
    const kind = index.get(scoped)
    if (kind) return { path: scoped, kind }
  }

  const directKind = index.get(rawPath)
  if (directKind) return { path: rawPath, kind: directKind }

  if (agentRelRoot) {
    const prefix = `${agentRelRoot}/`
    for (const [entryPath, kind] of index.entries()) {
      if (kind !== 'directory' || !entryPath.startsWith(prefix)) continue
      const rest = entryPath.slice(prefix.length)
      if (!rest.includes('/')) {
        const candidate = `${entryPath}/${rawPath}`
        const match = index.get(candidate)
        if (match) return { path: candidate, kind: match }
      }
    }
    if (!rawPath.includes('/')) {
      for (const [entryPath, kind] of index.entries()) {
        if (kind !== 'directory' || !entryPath.startsWith(prefix)) continue
        const parts = entryPath.slice(prefix.length).split('/')
        if (parts.length === 2 && NESTED_CODE_DIRS.has(parts[1])) {
          const candidate = `${entryPath}/${rawPath}`
          const match = index.get(candidate)
          if (match) return { path: candidate, kind: match }
        }
      }
    }
  }

  return null
}

async function pathEntryUnder(candidate: string): Promise<'file' | 'directory' | null> {
  const segments = candidate.split('/').filter(Boolean)
  if (segments.length === 0 || segments.some((seg) => seg.startsWith('.'))) return null
  let currentDir = ''
  let lastKind: 'file' | 'directory' = 'file'
  for (let index = 0; index < segments.length; index += 1) {
    const name = segments[index]
    const items = await fetchDirItems(currentDir, name)
    const expectedPath = currentDir ? `${currentDir}/${name}` : name
    const matched = items.find((item) => item.path === expectedPath)
    if (!matched) return null
    const kind = matched.kind === 'directory' ? 'directory' : 'file'
    if (index < segments.length - 1 && kind !== 'directory') return null
    lastKind = kind
    currentDir = expectedPath
  }
  return lastKind
}

function defaultAgentPath(rawPath: string, agentRelRoot: string): string {
  if (
    agentRelRoot &&
    rawPath !== agentRelRoot &&
    !rawPath.startsWith(`${agentRelRoot}/`) &&
    !rawPath.startsWith('projects/') &&
    !rawPath.startsWith('agents/')
  ) {
    return `${agentRelRoot}/${rawPath}`
  }
  return rawPath
}

async function resolveServerFilePath(
  rawPath: string,
  agentRelRoot: string,
): Promise<ResolvedWorkspaceEntry> {
  if (agentRelRoot && rawPath !== agentRelRoot && !rawPath.startsWith(`${agentRelRoot}/`)) {
    const scoped = `${agentRelRoot}/${rawPath}`
    const kind = await pathEntryUnder(scoped)
    if (kind) return { path: scoped, kind }
  }

  const directKind = await pathEntryUnder(rawPath)
  if (directKind) return { path: rawPath, kind: directKind }

  if (agentRelRoot) {
    const rootChildren = (await fetchDirItems(agentRelRoot)).filter(
      (item) => item.kind === 'directory' && !item.name.startsWith('.'),
    )
    for (const child of rootChildren) {
      const candidate = `${child.path}/${rawPath}`
      const kind = await pathEntryUnder(candidate)
      if (kind) return { path: candidate, kind }
    }
    if (!rawPath.includes('/')) {
      for (const child of rootChildren) {
        const subDirs = (await fetchDirItems(child.path)).filter(
          (item) => item.kind === 'directory' && NESTED_CODE_DIRS.has(item.name),
        )
        for (const sub of subDirs) {
          const candidate = `${sub.path}/${rawPath}`
          const kind = await pathEntryUnder(candidate)
          if (kind) return { path: candidate, kind }
        }
      }
    }
  }

  return { path: defaultAgentPath(rawPath, agentRelRoot), kind: 'missing' }
}

const MESSAGE_PAGE = 24
const PREVIEW_PAGE = 8
const EMPTY_STEPS: Step[] = []
const EMPTY_STRINGS: readonly string[] = []
const EMPTY_LINES: readonly Line[] = []

let rememberedDesktopAgent = ''

if (typeof window !== 'undefined') {
  window.addEventListener(SPACE_SWITCHED_EVENT, () => {
    rememberedDesktopAgent = ''
  })
}

type QueuedSend = { id: string; text: string }

/** Ids already handed to a send, so a strict remount does not post them twice. */
const launchedQueue = new Set<string>()
let queueSerial = 0

/** Local queue key. `crypto.randomUUID` is missing on plain http pages. */
function queueId() {
  queueSerial += 1
  const salt = Math.random().toString(36).slice(2, 10)
  return `q-${Date.now().toString(36)}-${queueSerial.toString(36)}-${salt}`
}

export function Messages({
  standalone,
}: {
  standalone?: {
    agent: string
    window: string
  }
} = {}) {
  const isStandalone = Boolean(standalone)
  const isTabActive = useIsTabActive()
  const isTabActiveRef = useRef(isTabActive)
  isTabActiveRef.current = isTabActive
  const routeSearch = useTabRouteSearch('/')
  const [standaloneFile, setStandaloneFile] = useState<{ path: string; line?: number } | null>(null)
  const requestedId = standalone ? standalone.agent : routeSearch.agent
  const windowId = standalone
    ? standalone.window === 'main'
      ? ''
      : standalone.window
    : routeSearch.window
  const requestedFile = standalone ? (standaloneFile?.path ?? '') : routeSearch.file
  const requestedLine = standalone ? standaloneFile?.line : routeSearch.line

  useEffect(() => {
    setStandaloneFile(null)
  }, [standalone?.agent, standalone?.window])
  const agentId =
    requestedId === 'governance' || isGovernanceAgentId(requestedId) ? '' : requestedId
  const isServiceNotices = agentId === SERVICE_NOTICES_ID
  const groupChatId = parseGroupChatId(agentId)
  const isGroupChat = Boolean(groupChatId)
  const meshRemoteTarget = parseMeshAgentParam(agentId)
  const isMeshRemoteChat = Boolean(meshRemoteTarget)
  const chatAgentId = isServiceNotices || isGroupChat || isMeshRemoteChat ? '' : agentId
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const [query, setQuery] = useState('')
  const [error, setError] = useState('')
  const [sessionErrors, setSessionErrors] = useState<Record<string, string>>({})
  // Every (agent, window) keeps its own turn keyed by `turnSessionKey`, so
  // switching between agents that both use `sessionId = "main"` never bleeds
  // one agent's pending bubble, live answer, or process steps into another.
  const [liveTurns, setLiveTurns] = useState<Record<string, WindowTurn>>({})
  const [resumed, setResumed] = useState<Record<string, ResumedRun>>({})
  const [liveBgMeta, setLiveBgMeta] = useState<
    Record<
      string,
      {
        action: string
        round: number
        startedAt: number
        toolName?: string
        searchCount: number
        toolCount: number
        toolPreview?: string
        overrideAction?: string
      }
    >
  >({})
  const [rosterFilter, setRosterFilter] = useState<'all' | 'active' | 'agents' | 'groups' | 'system'>('all')
  const [thinkings, setThinkings] = useState<Record<string, Step[]>>({})
  const [liveUsage, setLiveUsage] = useState<Record<string, TokenUsage>>({})
  const [loopWarnings, setLoopWarnings] = useState<Record<string, LoopWarningState>>({})
  const [pendingSteers, setPendingSteers] = useState<Record<string, string[]>>({})
  const [closing, setClosing] = useState('')
  const [switcherOpen, setSwitcherOpen] = useState(false)
  const [desktopTabsMenu, setDesktopTabsMenu] = useState<
    | { kind: 'children'; parentId: string; top: number; left: number }
    | { kind: 'archived'; top: number; left: number }
    | null
  >(null)
  const [desktopTabsQuery, setDesktopTabsQuery] = useState('')
  const desktopTabsMenuRef = useRef<HTMLDivElement | null>(null)
  const [createOpen, setCreateOpen] = useState(false)
  const [createTitle, setCreateTitle] = useState('')
  const [createError, setCreateError] = useState('')
  const [createWorktree, setCreateWorktree] = useState(false)
  const [creating, setCreating] = useState(false)
  const [agentCreatorOpen, setAgentCreatorOpen] = useState(false)
  const [agentCreatorBlueprint, setAgentCreatorBlueprint] = useState<string | undefined>(undefined)
  const [rosterMenu, setRosterMenu] = useState<
    | { kind: 'agent'; agent: Agent; title: string; x: number; y: number }
    | {
        kind: 'group'
        group: GroupView
        groupKind: GroupKind
        pinned: boolean
        muted: boolean
        unread: number
        x: number
        y: number
      }
    | { kind: 'notices'; unread: number; x: number; y: number }
    | { kind: 'background'; x: number; y: number }
    | null
  >(null)
  const [renameTarget, setRenameTarget] = useState<Agent | null>(null)
  const [triggerTarget, setTriggerTarget] = useState<Agent | null>(null)
  const [retireTarget, setRetireTarget] = useState<Agent | null>(null)
  const [retireSummary, setRetireSummary] = useState<RetireSummary | null>(null)
  const [rosterActionError, setRosterActionError] = useState('')
  const [rosterNotice, setRosterNotice] = useState('')
  const rosterNoticeTimerRef = useRef<number | null>(null)
  const flashRosterNotice = useCallback((message: string) => {
    setRosterNotice(message)
    if (rosterNoticeTimerRef.current !== null) {
      window.clearTimeout(rosterNoticeTimerRef.current)
    }
    rosterNoticeTimerRef.current = window.setTimeout(() => {
      setRosterNotice('')
      rosterNoticeTimerRef.current = null
    }, 2000)
  }, [])
  useEffect(() => {
    return () => {
      if (rosterNoticeTimerRef.current !== null) {
        window.clearTimeout(rosterNoticeTimerRef.current)
      }
    }
  }, [])

  const renameAgentMutation = useMutation({
    mutationFn: (input: { agentId: string; nickname: string }) =>
      saveAgentEmpowerment(input.agentId, { nickname: input.nickname }),
    onSuccess: (_data, vars) => {
      setRenameTarget(null)
      setRosterActionError('')
      flashRosterNotice('昵称已保存')
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      void queryClient.invalidateQueries({ queryKey: ['agent-document', vars.agentId] })
      void queryClient.invalidateQueries({ queryKey: ['agent-definition', vars.agentId] })
    },
    onError: (err) => setRosterActionError(err instanceof Error ? err.message : '保存昵称失败'),
  })

  const triggerAgentMutation = useMutation({
    mutationFn: (input: { agentId: string; trigger: AgentTriggerMode }) =>
      saveAgentTrigger(input.agentId, input.trigger),
    onSuccess: () => {
      setTriggerTarget(null)
      setRosterActionError('')
      flashRosterNotice('触发模式已保存')
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
    },
    onError: (err) => setRosterActionError(err instanceof Error ? err.message : '触发模式未保存'),
  })

  const stopAgentMutation = useMutation({
    mutationFn: (input: { agentId: string; session: string }) => stopChat(input.agentId, input.session),
    onSuccess: () => {
      setRosterActionError('')
      flashRosterNotice('已停止当前会话')
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
    },
    onError: (err) => flashRosterNotice(err instanceof Error ? err.message : '停止会话失败'),
  })

  const retireAgentMutation = useMutation({
    mutationFn: (targetId: string) => retireAgent(targetId),
    onSuccess: (summary) => {
      setRosterActionError('')
      setRetireSummary(summary)
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      queryClient.removeQueries({ queryKey: ['agent-document', summary.retiredAgentId] })
      queryClient.removeQueries({ queryKey: ['agent-definition', summary.retiredAgentId] })
      if (agentId === summary.retiredAgentId) {
        void navigate({ to: '/', search: { agent: '', window: '' } })
      }
    },
    onError: (err) => setRosterActionError(err instanceof Error ? err.message : '退役失败'),
  })

  const openRosterInNewTab = useCallback(
    (targetAgentParam: string) => {
      createWorkspaceTab('/')
      void navigate({ to: '/', search: { agent: targetAgentParam, window: '' } })
    },
    [navigate],
  )

  const toggleGroupPolicyFlag = useCallback(
    async (targetGroupId: string, field: 'pinned' | 'muted', nextValue: boolean) => {
      try {
        const overview = await getGroupSettings(targetGroupId)
        const base: LocalGroupPolicy = overview.policy ?? {
          speak_policy: 'mention_only',
          daily_wake_limit: 20,
          wakes_today: 0,
          wakes_date: '',
          approval_timeout_secs: 300,
          auto_upload_exports: true,
          custom_space_dir: null,
          pinned: false,
          muted: false,
        }
        await updateGroupPolicy(targetGroupId, { ...base, [field]: nextValue })
        void queryClient.invalidateQueries({ queryKey: ['groups'] })
        void queryClient.invalidateQueries({ queryKey: ['group-settings', targetGroupId] })
        flashRosterNotice(
          field === 'pinned'
            ? nextValue
              ? '已置顶群聊'
              : '已取消置顶'
            : nextValue
              ? '已开启免打扰'
              : '已恢复消息提醒',
        )
      } catch (err) {
        flashRosterNotice(err instanceof Error ? err.message : '更新群偏好失败')
      }
    },
    [flashRosterNotice, queryClient],
  )

  const markGroupAsReadFromMenu = useCallback(
    async (group: GroupView) => {
      try {
        await markGroupRead(group.id, group.latest_seq)
        void queryClient.invalidateQueries({ queryKey: ['groups'] })
        flashRosterNotice('已标为已读')
      } catch (err) {
        flashRosterNotice(err instanceof Error ? err.message : '标记已读失败')
      }
    },
    [flashRosterNotice, queryClient],
  )

  const markAllNoticesReadFromMenu = useCallback(async () => {
    try {
      await markServiceNoticesRead({ all: true })
      void queryClient.invalidateQueries({ queryKey: ['service-notices'] })
      flashRosterNotice('服务通知已全部标为已读')
    } catch (err) {
      flashRosterNotice(err instanceof Error ? err.message : '操作失败')
    }
  }, [flashRosterNotice, queryClient])

  const clearReadNoticesFromMenu = useCallback(async () => {
    try {
      await clearServiceNotices(true)
      void queryClient.invalidateQueries({ queryKey: ['service-notices'] })
      flashRosterNotice('已清空已读通知')
    } catch (err) {
      flashRosterNotice(err instanceof Error ? err.message : '清空失败')
    }
  }, [flashRosterNotice, queryClient])
  const [agentListOpen, setAgentListOpen] = useState(false)
  const [groupCreatorOpen, setGroupCreatorOpen] = useState(false)
  const [groupCreatorKind, setGroupCreatorKind] = useState<GroupKind>('local_chat')
  const openGroupCreator = useCallback((kind: GroupKind) => {
    setGroupCreatorKind(kind)
    setGroupCreatorOpen(true)
  }, [])
  const [groupJoinOpen, setGroupJoinOpen] = useState(false)
  const [mentionedGroupIds, setMentionedGroupIds] = useState<Set<string>>(() => getMentionedGroupIds())
  useEffect(() => {
    const syncMentions = () => setMentionedGroupIds(getMentionedGroupIds())
    window.addEventListener(GROUP_MENTIONS_EVENT, syncMentions)
    return () => window.removeEventListener(GROUP_MENTIONS_EVENT, syncMentions)
  }, [])
  const [slashHelpOpen, setSlashHelpOpen] = useState(false)
  const [onboardingDismissed, setOnboardingDismissed] = useState(() => {
    try {
      return sessionStorage.getItem('astmora:onboarding-dismissed') === '1'
    } catch {
      return false
    }
  })
  const [processOpen, setProcessOpen] = useState(() => (isStandalone ? false : readProcessOpen()))
  const setProcessOpenSafe = useCallback(
    (next: boolean | ((prev: boolean) => boolean)) => {
      if (isStandalone) {
        setProcessOpen(next)
      } else if (typeof next === 'function') {
        setProcessOpen((prev) => {
          const val = next(prev)
          writeProcessOpen(val, setProcessOpen)
          return val
        })
      } else {
        writeProcessOpen(next, setProcessOpen)
      }
    },
    [isStandalone],
  )
  const [processSheet, setProcessSheet] = useState(false)
  const [workbenchTab, setWorkbenchTab] = useState<RightWorkbenchTab>(readWorkbenchTab)
  const [changesSection, setChangesSection] = useState<ChangesSection>('worktrees')
  const isDesktopXl = useIsDesktopXl()
  const isMobile = useIsMobile()
  const [rosterOpen, setRosterOpen] = useState(readRosterOpen)
  const [rosterWidth, setRosterWidth] = useState(() => readRosterWidth())
  const rosterWidthRef = useRef(rosterWidth)
  rosterWidthRef.current = rosterWidth
  const [resizingRoster, setResizingRoster] = useState(false)
  const messagesMainRef = useRef<HTMLElement | null>(null)
  const rosterAsideRef = useRef<HTMLElement | null>(null)
  const rosterResizeCleanupRef = useRef<(() => void) | null>(null)

  useEffect(() => () => {
    rosterResizeCleanupRef.current?.()
  }, [])

  const applyRosterWidth = useCallback((next: number, containerWidth?: number) => {
    const value = clampRosterWidth(next, containerWidth)
    rosterWidthRef.current = value
    setRosterWidth(value)
    return value
  }, [])

  const onRosterResizeDown = useCallback(
    (event: ReactPointerEvent<HTMLDivElement>) => {
      if (event.button !== 0) return
      event.preventDefault()
      rosterResizeCleanupRef.current?.()

      const handle = event.currentTarget
      const pointerId = event.pointerId
      const startX = event.clientX
      const initialContainerWidth = messagesMainRef.current?.clientWidth
      const measuredWidth = rosterAsideRef.current?.getBoundingClientRect().width
      const startW = clampRosterWidth(
        measuredWidth && measuredWidth > 0 ? measuredWidth : rosterWidthRef.current,
        initialContainerWidth,
      )

      const prevCursor = document.body.style.cursor
      const prevUserSelect = document.body.style.userSelect
      document.body.style.cursor = 'col-resize'
      document.body.style.userSelect = 'none'
      setResizingRoster(true)

      try {
        handle.setPointerCapture(pointerId)
      } catch {
        // Synthetic pointer events may not support capture.
      }

      let finished = false
      const onMove = (ev: PointerEvent) => {
        if (ev.pointerId !== pointerId) return
        applyRosterWidth(startW + (ev.clientX - startX), messagesMainRef.current?.clientWidth)
      }
      const finish = (persist: boolean) => {
        if (finished) return
        finished = true
        window.removeEventListener('pointermove', onMove)
        window.removeEventListener('pointerup', onUp)
        window.removeEventListener('pointercancel', onCancel)
        handle.removeEventListener('lostpointercapture', onLostCapture)
        try {
          if (handle.hasPointerCapture(pointerId)) {
            handle.releasePointerCapture(pointerId)
          }
        } catch {
          // Ignore pointer capture release errors.
        }
        document.body.style.cursor = prevCursor
        document.body.style.userSelect = prevUserSelect
        setResizingRoster(false)
        rosterResizeCleanupRef.current = null
        if (persist) {
          writeRosterWidth(rosterWidthRef.current)
        }
      }
      const onUp = (ev: PointerEvent) => {
        if (ev.pointerId !== pointerId) return
        finish(true)
      }
      const onCancel = (ev: PointerEvent) => {
        if (ev.pointerId !== pointerId) return
        finish(true)
      }
      const onLostCapture = () => finish(true)

      rosterResizeCleanupRef.current = () => finish(false)
      window.addEventListener('pointermove', onMove)
      window.addEventListener('pointerup', onUp)
      window.addEventListener('pointercancel', onCancel)
      handle.addEventListener('lostpointercapture', onLostCapture)
    },
    [applyRosterWidth],
  )

  const resetRosterWidth = useCallback(() => {
    const next = applyRosterWidth(defaultRosterWidth(), messagesMainRef.current?.clientWidth)
    writeRosterWidth(next)
  }, [applyRosterWidth])

  const onRosterResizeKey = useCallback(
    (event: ReactKeyboardEvent<HTMLDivElement>) => {
      const containerWidth = messagesMainRef.current?.clientWidth
      const measuredWidth = rosterAsideRef.current?.getBoundingClientRect().width
      const current = clampRosterWidth(
        measuredWidth && measuredWidth > 0 ? measuredWidth : rosterWidthRef.current,
        containerWidth,
      )
      const step = event.shiftKey ? 48 : 16
      let next: number
      if (event.key === 'ArrowRight') next = current + step
      else if (event.key === 'ArrowLeft') next = current - step
      else if (event.key === 'Home') next = ROSTER_MIN
      else if (event.key === 'End') next = maxRosterWidth(containerWidth)
      else if (event.key === 'Enter' || event.key === '0') next = defaultRosterWidth()
      else return
      event.preventDefault()
      writeRosterWidth(applyRosterWidth(next, containerWidth))
    },
    [applyRosterWidth],
  )

  const selectWorkbenchTab = useCallback((next: RightWorkbenchTab) => {
    writeWorkbenchTab(next, setWorkbenchTab)
  }, [])

  const openWorkbenchTab = useCallback(
    (tab: RightWorkbenchTab) => {
      writeWorkbenchTab(tab, setWorkbenchTab)
      if (window.matchMedia('(min-width: 1280px)').matches) {
        setProcessOpenSafe(true)
      } else {
        setProcessSheet(true)
      }
    },
    [setProcessOpenSafe],
  )

  useEffect(() => {
    const onOpenVirtualScreen = () => {
      if (!isTabActiveRef.current) return
      openWorkbenchTab('screen')
    }
    window.addEventListener(OPEN_WORKBENCH_VIRTUAL_SCREEN_EVENT, onOpenVirtualScreen)
    return () => window.removeEventListener(OPEN_WORKBENCH_VIRTUAL_SCREEN_EVENT, onOpenVirtualScreen)
  }, [openWorkbenchTab])

  useEffect(() => {
    if (!isTauriDesktop() || typeof window === 'undefined') return
    const listen = (
      window as Window & {
        __TAURI__?: {
          event?: {
            listen?: <T>(
              event: string,
              cb: (ev: { payload: T }) => void,
            ) => Promise<() => void>
          }
        }
      }
    ).__TAURI__?.event?.listen
    if (typeof listen !== 'function') return
    let cancelled = false
    let unlisten: (() => void) | null = null
    void listen<{ device_id?: string; display?: string }>(
      'desktop://open-virtual-screen',
      (ev) => {
        if (!isTabActiveRef.current) return
        const devId = typeof ev?.payload?.device_id === 'string' ? ev.payload.device_id.trim() : ''
        const disp = typeof ev?.payload?.display === 'string' ? ev.payload.display.trim() : ''
        if (devId) {
          setVirtualScreenTarget({
            assetId: devId,
            ...(disp ? { display: disp } : {}),
          })
        } else if (disp) {
          setVirtualScreenTarget({ display: disp })
        }
        startVirtualScreen()
        openWorkbenchTab('screen')
      },
    )
      .then((fn) => {
        if (cancelled) fn()
        else unlisten = fn
      })
      .catch(() => {})
    return () => {
      cancelled = true
      unlisten?.()
    }
  }, [openWorkbenchTab])

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!isTabActiveRef.current) return
      if (event.ctrlKey && !event.altKey && !event.metaKey && event.key === '`') {
        event.preventDefault()
        if (window.matchMedia('(min-width: 1280px)').matches) {
          if (processOpen && workbenchTab === 'terminal') {
            setProcessOpenSafe(false)
          } else {
            writeWorkbenchTab('terminal', setWorkbenchTab)
            setProcessOpenSafe(true)
          }
        } else if (processSheet && workbenchTab === 'terminal') {
          setProcessSheet(false)
        } else {
          writeWorkbenchTab('terminal', setWorkbenchTab)
          setProcessSheet(true)
        }
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [processOpen, processSheet, setProcessOpenSafe, workbenchTab])

  useEffect(() => {
    if (!isStandalone) {
      setRosterOpen(readRosterOpen())
    }
    const onEnsureRoster = () => {
      if (isStandalone) return
      writeRosterOpen(true, setRosterOpen)
    }
    const onCollapseRoster = () => {
      if (isStandalone) return
      writeRosterOpen(false, setRosterOpen)
    }
    const onToggleRoster = () => {
      if (isStandalone || !isTabActiveRef.current) return
      setRosterOpen((prev) => {
        const next = !prev
        writeRosterOpen(next, setRosterOpen)
        return next
      })
    }
    const onToggleRightWorkbench = () => {
      if (!isTabActiveRef.current) return
      if (window.matchMedia('(min-width: 1280px)').matches) {
        setProcessOpenSafe((prev) => !prev)
      } else {
        setProcessSheet((prev) => !prev)
      }
    }
    const onOpenCreator = (event: Event) => {
      if (!isTabActiveRef.current) return
      const detail = (event as CustomEvent<{ blueprintId?: string }>).detail
      setAgentCreatorBlueprint(detail?.blueprintId)
      setAgentCreatorOpen(true)
    }
    const onOpenPluginPanel = (event: Event) => {
      if (!isTabActiveRef.current) return
      const detail = (event as CustomEvent<{ tabId?: string }>).detail
      const tabId = detail?.tabId
      if (!tabId || !isWorkbenchPluginTabId(tabId)) return
      writeWorkbenchTab(tabId, setWorkbenchTab)
      if (window.matchMedia('(min-width: 1280px)').matches) {
        setProcessOpenSafe(true)
      } else {
        setProcessSheet(true)
      }
    }
    window.addEventListener('astmora:ensure-roster', onEnsureRoster)
    window.addEventListener('astmora:collapse-roster', onCollapseRoster)
    window.addEventListener('astmora:toggle-roster', onToggleRoster)
    window.addEventListener('astmora:toggle-right-workbench', onToggleRightWorkbench)
    window.addEventListener('astmora:open-agent-creator', onOpenCreator)
    window.addEventListener(PLUGIN_OPEN_PANEL_EVENT, onOpenPluginPanel)
    return () => {
      window.removeEventListener('astmora:ensure-roster', onEnsureRoster)
      window.removeEventListener('astmora:collapse-roster', onCollapseRoster)
      window.removeEventListener('astmora:toggle-roster', onToggleRoster)
      window.removeEventListener('astmora:toggle-right-workbench', onToggleRightWorkbench)
      window.removeEventListener('astmora:open-agent-creator', onOpenCreator)
      window.removeEventListener(PLUGIN_OPEN_PANEL_EVENT, onOpenPluginPanel)
    }
  }, [isStandalone, setProcessOpenSafe])
  const [loadingEarlier, setLoadingEarlier] = useState(false)
  const [awayFromBottom, setAwayFromBottom] = useState(false)
  const [fileTabsByAgent, setFileTabsByAgent] = useState<Record<string, WorkspaceFileTab[]>>(readFileTabs)
  const [fileNotice, setFileNotice] = useState('')
  const [windowSession, setWindowSession] = useState('')
  const normalizedUrlRef = useRef('')
  const [outbox, setOutbox] = useState<Record<string, QueuedSend[]>>({})
  const [voiceCallOpen, setVoiceCallOpen] = useState(false)
  const voiceEnabled = useVoiceCapabilityEnabled()
  const [pumpNonce, setPumpNonce] = useState(0)
  const [drainHeld, setDrainHeld] = useState<Record<string, 'ack' | 'running'>>({})
  const [probingAcpAgent, setProbingAcpAgent] = useState('')
  const probedAcpRef = useRef<Set<string>>(new Set())
  const lastAcpProviderRef = useRef('')
  const composerRef = useRef<ComposerHandle>(null)
  const scrollerRef = useRef<HTMLDivElement>(null)
  const threadContentRef = useRef<HTMLDivElement>(null)
  const earlierAnchor = useRef<{ height: number; top: number } | null>(null)
  const pinnedToBottom = useRef(true)
  const userScrollGestureRef = useRef(false)
  const userScrollTimerRef = useRef(0)
  const threadScrollFrameRef = useRef(0)
  const lastThreadScrollTopRef = useRef(0)
  const tabsRef = useRef<HTMLDivElement>(null)
  const abortRef = useRef<Record<string, AbortController>>({})
  const replayTarget = useRef<{ agentId: string; session: string } | null>(null)
  const runGen = useRef<Record<string, number>>({})
  const suspendPump = useRef(false)
  const pumping = useRef<Set<string>>(new Set())
  const busyRef = useRef(false)
  const heldRef = useRef<Record<string, 'ack' | 'running'>>({})
  const holdGen = useRef<Record<string, number>>({})
  const submitRef = useRef<
    (message: string, opts?: { force?: boolean; interrupt?: boolean }) => Promise<void>
  >(async () => {})
  const steerRef = useRef<(message: string) => Promise<void>>(async () => {})

  const omitRecordKey = useCallback(<T,>(curr: Record<string, T>, key: string) => {
    if (!key || !(key in curr)) return curr
    const next = { ...curr }
    delete next[key]
    return next
  }, [])

  const applyRuntimeTelemetry = useCallback(
    (key: string, ev: RunEvent) => {
      if (!key) return
      const kind = ev.event
      if (kind === 'usage' && ev.usage) {
        const activeKey = replayTarget.current
          ? turnSessionKey(replayTarget.current.agentId, replayTarget.current.session)
          : ''
        if (activeKey && key !== activeKey) return
        const usage = ev.usage
        setLiveUsage((curr) => {
          const prev = curr[key]
          if (
            prev &&
            prev.prompt_tokens === usage.prompt_tokens &&
            prev.completion_tokens === usage.completion_tokens &&
            prev.total_tokens === usage.total_tokens &&
            prev.cached_tokens === usage.cached_tokens &&
            prev.reasoning_tokens === usage.reasoning_tokens
          ) {
            return curr
          }
          return { ...curr, [key]: usage }
        })
        return
      }
      if (kind === 'loop_warning') {
        setLoopWarnings((curr) => ({
          ...curr,
          [key]: {
            reason: ev.reason || '',
            repeatCount: ev.repeat_count ?? 0,
            circuitBroken: Boolean(ev.circuit_broken),
            at: Date.now(),
          },
        }))
        return
      }
      if (
        kind === 'steer_queued' ||
        kind === 'steer_applied' ||
        kind === 'started' ||
        kind === 'finished' ||
        kind === 'stopped' ||
        kind === 'error'
      ) {
        setPendingSteers((curr) => {
          const prev = curr[key] ?? []
          const next = normalizePendingSteers(prev, ev)
          if (next === prev) return curr
          if (next.length === 0) return omitRecordKey(curr, key)
          return { ...curr, [key]: next }
        })
      }
    },
    [omitRecordKey],
  )

  function setSessionError(key: string, message: string) {
    if (!key) return
    setSessionErrors((current) => {
      if (!message) {
        if (!(key in current)) return current
        const next = { ...current }
        delete next[key]
        return next
      }
      if (current[key] === message) return current
      return { ...current, [key]: message }
    })
  }

  function setSessionErrorClassified(key: string, raw: string | undefined, fallback: string) {
    setSessionError(key, classifyChatError(raw || fallback).message)
  }

  function holdDrain(key: string, phase: 'ack' | 'running') {
    if (!key) return
    const next = { ...heldRef.current, [key]: phase }
    heldRef.current = next
    setDrainHeld(next)
  }

  function releaseHold(key: string) {
    if (!key) return
    const expected = holdGen.current[key]
    delete holdGen.current[key]
    if (heldRef.current[key]) {
      const next = { ...heldRef.current }
      delete next[key]
      heldRef.current = next
      setDrainHeld(next)
    }
    if (expected !== undefined && runGen.current[key] === expected) {
      setLiveTurns((current) => clearWindowTurn(current, key))
    }
  }

  const agents = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    refetchInterval: (query) =>
      query.state.data?.some((item) => item.status === 'running') ? 12_000 : false,
  })
  const serviceNotices = useQuery({
    queryKey: ['service-notices'],
    queryFn: () => listServiceNotices(150),
    staleTime: 10_000,
  })
  const groupsQuery = useQuery({
    queryKey: ['groups'],
    queryFn: () => listGroups('mine'),
    staleTime: 10_000,
    refetchInterval: 30_000,
    retry: false,
  })
  const meshAgentsQuery = useQuery({
    queryKey: ['mesh-agents'],
    queryFn: () => listMeshAgents(false),
    staleTime: 20_000,
    refetchInterval: 45_000,
    retry: false,
  })
  const modelCatalog = useQuery({
    queryKey: ['model-catalog'],
    queryFn: () => loadModelCatalog(),
    staleTime: 30_000,
  })
  const llmProvidersQuery = useQuery({
    queryKey: ['llm-providers'],
    queryFn: listLlmProviders,
    staleTime: 15_000,
    retry: false,
  })
  const llmReadiness = resolveLlmReadiness({
    providersPending: llmProvidersQuery.isLoading,
    providersCount: llmProvidersQuery.data?.length ?? 0,
    providersError: llmProvidersQuery.isError,
    envModels: modelCatalog.data?.models ?? [],
    acpAvailable: (modelCatalog.data?.acpAgents ?? []).filter((agent) => agent.available).length,
  })
  const worktreesQuery = useQuery({
    queryKey: ['worktrees', chatAgentId],
    queryFn: () => listWorktrees(chatAgentId),
    enabled: Boolean(chatAgentId),
    staleTime: 10_000,
  })
  const activeWorktreeCount = useMemo(
    () =>
      (worktreesQuery.data ?? []).filter(
        (w) => w.status === 'active' || w.status === 'ready_for_review',
      ).length,
    [worktreesQuery.data],
  )
  const securityPolicy = useQuery({
    queryKey: ['security-policy'],
    queryFn: () => getSecurityPolicy(),
    staleTime: 30_000,
  })
  const securityMode: SecurityPermissionMode =
    securityPolicy.data?.policy?.mode ?? 'workspace_write'
  const [refreshingApiModels, setRefreshingApiModels] = useState(false)
  const modelsList = modelCatalog.data?.models ?? []
  const apiModelsMeta = modelCatalog.data?.apiModels ?? []
  const apiProvidersList = modelCatalog.data?.apiProviders ?? []
  const acpAgentsList = modelCatalog.data?.acpAgents ?? []
  const defaultApiModel = modelCatalog.data?.defaultModel ?? ''
  const hands = useQuery({ queryKey: ['clients'], queryFn: listClients, staleTime: 15_000 })
  // Model catalog fetch is what pulls shared ACP engines into the server cache.
  // Refresh the device list once that cache exists, so an external share shows up
  // in「已接入设备」on the same open instead of waiting out the clients stale time.
  useEffect(() => {
    if (!modelCatalog.dataUpdatedAt) return
    void queryClient.invalidateQueries({ queryKey: ['clients'] })
  }, [modelCatalog.dataUpdatedAt, queryClient])
  const deviceNameById = useMemo(() => {
    const map = new Map<string, string>()
    for (const client of hands.data ?? []) {
      const label = (client.name || '').trim()
      if (client.id && label) map.set(client.id, label)
    }
    return map
  }, [hands.data])
  const agentTitle = useCallback(
    (item: Agent) =>
      displayName(item, item.deviceId ? deviceNameById.get(item.deviceId) : undefined),
    [deviceNameById],
  )
  const filesRoot = useQuery({
    queryKey: ['files-root-path'],
    queryFn: async () => {
      const response = await fetch(apiUrl('/api/files?path=&limit=1'), { cache: 'no-store' })
      if (!response.ok) return ''
      const body = (await response.json().catch(() => null)) as { root_path?: unknown } | null
      return typeof body?.root_path === 'string' ? body.root_path : ''
    },
    staleTime: 300_000,
  })

  const selected = agents.data?.find((item) => item.id === chatAgentId) ?? null
  const openWindows = (selected?.windows ?? []).filter(
    (item) => !item.closedAt && !isLegacyTriadSessionId(item.id),
  )
  const archivedWindows = (selected?.windows ?? []).filter(
    (item) => Boolean(item.closedAt) && !isLegacyTriadSessionId(item.id),
  )
  const mainWindow =
    openWindows.find((item) => item.id === 'main' || item.id === `user:${chatAgentId}`) ??
    openWindows[0]
  const activeWindow =
    (selected?.windows ?? []).find((item) => item.id === windowId) ?? mainWindow
  const sessionId = chatAgentId ? (windowId || activeWindow?.id || 'main') : ''
  replayTarget.current = chatAgentId && sessionId ? { agentId: chatAgentId, session: sessionId } : null
  const pendingChoices = useQuery({
    queryKey: ['choices', chatAgentId, sessionId],
    queryFn: () => listChoices({ agent: chatAgentId, session: sessionId, pending: true }),
    enabled: Boolean(chatAgentId && sessionId),
    staleTime: 15_000,
  })
  const pendingApprovals = useQuery({
    queryKey: ['approvals', chatAgentId, sessionId],
    queryFn: () => listPendingApprovals({ agent: chatAgentId, session: sessionId }),
    enabled: Boolean(chatAgentId && sessionId),
    staleTime: 5_000,
  })
  const pendingCredentialRequests = useQuery({
    queryKey: ['credential-requests'],
    queryFn: () => listCredentialRequests(),
    refetchInterval: 5_000,
    staleTime: 2_000,
  })
  const isMainSession =
    !sessionId || sessionId === 'main' || sessionId === `user:${chatAgentId}`
  const chatBoard = useQuery({
    queryKey: ['board', chatAgentId],
    queryFn: () => getBoardSnapshot({ agent: chatAgentId }),
    enabled: Boolean(chatAgentId),
    staleTime: 4_000,
    refetchInterval: 8_000,
  })
  const normBoardSid = normalizeBoardSession(chatAgentId, sessionId)
  const chatContext = useQuery({
    queryKey: ['session-context', chatAgentId, normBoardSid],
    queryFn: () => getSessionContext(chatAgentId, normBoardSid),
    enabled: Boolean(chatAgentId && normBoardSid),
    staleTime: 4_000,
    refetchInterval: 12_000,
  })
  const processBadge = useMemo<ProcessBadge | undefined>(() => {
    const currentWindow = chatBoard.data?.windows.find(
      (w) =>
        w.agent_id === chatAgentId &&
        normalizeBoardSession(w.agent_id, w.session_id) === normBoardSid,
    )
    const goalText = currentWindow?.current_focus?.title || currentWindow?.goal?.trim() || ''
    const pendingCount =
      (currentWindow?.deferred_stack.length ?? 0) +
      (isMainSession ? (chatBoard.data?.schedules.length ?? 0) : 0)
    const budget = chatContext.data?.budget
    const pct = budget ? Math.round(Math.max(0, Math.min(1, budget.usageRatio)) * 100) : null
    const title = [
      '状态面板',
      goalText ? `目标：${goalText}` : '',
      pendingCount > 0 ? `待处理 ${pendingCount}` : '',
      pct !== null ? `上下文 ${pct}%` : '',
    ]
      .filter(Boolean)
      .join(' · ')
    const tone: ProcessBadge['tone'] | undefined = budget?.hardExceeded
      ? 'hard'
      : budget?.softExceeded
        ? 'soft'
        : goalText || pendingCount > 0
          ? 'goal'
          : undefined
    if (!tone) return undefined
    const label =
      pct !== null && (budget?.hardExceeded || budget?.softExceeded) ? `${pct}%` : undefined
    return { tone, label, title }
  }, [chatAgentId, chatBoard.data, chatContext.data, isMainSession, normBoardSid])
  const showAssistantTab = Boolean(
    selected && (selected.id === 'personal-assistant' || selected.coordinatorEnabled),
  )
  const name = selected ? agentTitle(selected) : ''
  const selectedBaseName = selected
    ? cleanAgentName(
        selected,
        selected.deviceId ? deviceNameById.get(selected.deviceId) : undefined,
      )
    : ''
  const selectedBoundDevice = selected
    ? resolvedDeviceName(
        selected,
        selected.deviceId ? deviceNameById.get(selected.deviceId) : undefined,
      )
    : ''
  const windowRunning = activeWindow?.status === 'running'
  // Plane 1: Agent's bound P2P device (workspace, files, API Hands). Empty = local device.
  const activeAgentDevice = selected?.deviceId || ''
  // Plane 2: Session's P2P ACP compute-sharing peer device (`local` = Center Host override, '' = inherit agent).
  const rawWindowAcpDevice = activeWindow?.acpDevice || ''
  const activeAcpDevice =
    rawWindowAcpDevice === 'local'
      ? 'local'
      : rawWindowAcpDevice || activeAgentDevice
  const isRemoteAcpCompute = Boolean(
    activeAcpDevice && activeAcpDevice !== 'server' && activeAcpDevice !== 'local',
  )
  const remoteDeviceAcpAgents = useQuery({
    queryKey: ['device-acp-agents', activeAcpDevice],
    queryFn: () => listDeviceAcpAgents(activeAcpDevice),
    enabled: isRemoteAcpCompute,
    staleTime: 15_000,
  })
  const effectiveAcpAgentsList = useMemo(() => {
    if (!isRemoteAcpCompute) return acpAgentsList
    const fetched = remoteDeviceAcpAgents.data ?? []
    if (fetched.length > 0) return fetched
    const peer = (hands.data ?? []).find((c) => c.id === activeAcpDevice)
    if (!peer) return []
    return peer.acpAgents.map((a) => ({
      id: a.id,
      name: a.name,
      available: a.available,
      modes: [],
      models: [],
      currentMode: '',
      currentModel: '',
    }))
  }, [acpAgentsList, activeAcpDevice, hands.data, isRemoteAcpCompute, remoteDeviceAcpAgents.data])
  const filesRootPath = (filesRoot.data ?? '').replace(/\\/g, '/').replace(/\/+$/, '')
  const agentWorkspace = (selected?.workspace ?? '').trim().replace(/\\/g, '/').replace(/\/+$/, '')
  const agentRelRoot = useMemo(() => {
    if (activeAgentDevice || !agentWorkspace) return ''
    if (filesRootPath) {
      if (agentWorkspace === filesRootPath) return ''
      if (agentWorkspace.startsWith(`${filesRootPath}/`)) {
        return agentWorkspace.slice(filesRootPath.length + 1)
      }
    }
    if (!agentWorkspace.startsWith('/') && !/^[A-Za-z]:/.test(agentWorkspace)) {
      return agentWorkspace
    }
    return ''
  }, [activeAgentDevice, agentWorkspace, filesRootPath])
  const agentFileIndex = useQuery({
    queryKey: ['agent-file-index', activeAgentDevice, agentRelRoot],
    queryFn: () => buildAgentFileIndex(agentRelRoot),
    enabled: !activeAgentDevice && Boolean(chatAgentId) && filesRoot.isSuccess,
    staleTime: 300_000,
    refetchOnWindowFocus: false,
  })
  const agentFileIndexDataRef = useRef(agentFileIndex.data)
  agentFileIndexDataRef.current = agentFileIndex.data
  const agentFileIndexReadyRef = useRef(agentFileIndex.isSuccess)
  agentFileIndexReadyRef.current = agentFileIndex.isSuccess
  const agentFileTabs = useMemo(
    () => (chatAgentId ? (fileTabsByAgent[chatAgentId] ?? []) : []),
    [chatAgentId, fileTabsByAgent],
  )
  const activeFileTab = useMemo(() => {
    if (!requestedFile) return null
    const expectedId = `${activeAgentDevice}:${requestedFile}`
    const direct = agentFileTabs.find((item) => item.id === expectedId || item.path === requestedFile)
    if (direct) return direct
    if (agentRelRoot) {
      const scoped = `${agentRelRoot}/${requestedFile}`
      return agentFileTabs.find((item) => item.path === scoped) ?? null
    }
    return null
  }, [activeAgentDevice, agentFileTabs, agentRelRoot, requestedFile])
  const tabLabels = useMemo(() => formatFileTabLabels(agentFileTabs), [agentFileTabs])

  useEffect(() => {
    if (!fileNotice) return
    const timer = window.setTimeout(() => setFileNotice(''), 2200)
    return () => window.clearTimeout(timer)
  }, [fileNotice])

  // The turn of the window on screen. Keyed by `(agent, session)` because
  // every agent's main session is named `"main"`.
  const sessionKey = turnSessionKey(chatAgentId, sessionId)
  const turn = sessionKey ? (liveTurns[sessionKey] ?? null) : null
  const sending = turn?.sending ?? false
  const pending = turn?.pending ?? ''
  const liveAnswer = turn?.liveAnswer ?? ''
  const live = useMemo(() => turn?.steps ?? [], [turn])
  if (windowSession !== sessionKey) {
    earlierAnchor.current = null
    pinnedToBottom.current = true
    setWindowSession(sessionKey)
    setLoadingEarlier(false)
    setAwayFromBottom(false)
    setError('')
  }

  useEffect(() => {
    const root = tabsRef.current
    if (!root) return
    const selector = activeFileTab
      ? `[data-file-tab="${CSS.escape(activeFileTab.id)}"]`
      : sessionId
        ? `[data-session="${CSS.escape(sessionId)}"]`
        : ''
    if (!selector) return
    const tab = root.querySelector<HTMLElement>(selector)
    tab?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
  }, [activeFileTab, sessionId, openWindows.length, agentFileTabs.length])

  const journal = useQuery({
    queryKey: ['journal', chatAgentId, sessionId],
    queryFn: async () => {
      const page = await loadJournal(chatAgentId, sessionId, { limit: MESSAGE_PAGE })
      const previous = queryClient.getQueryData<JournalPage>(['journal', chatAgentId, sessionId])
      return mergeJournalPage(previous, page)
    },
    enabled: chatAgentId.length > 0 && sessionId.length > 0,
    refetchInterval: windowRunning ? 12_000 : false,
  })

  const rosterKey = (agents.data ?? []).map((item) => item.id).join(',')
  const previews = useQuery({
    queryKey: ['previews', rosterKey],
    queryFn: async () => {
      const fresh = await loadRosterPreviews(agents.data ?? [])
      const previous =
        queryClient.getQueryData<Record<string, RosterPreview>>(['previews', rosterKey]) ?? {}
      return { ...previous, ...fresh }
    },
    enabled: rosterKey.length > 0,
    staleTime: 15_000,
  })

  const activeAcpAgent = activeWindow?.acpAgent || ''
  const probeAcpModels = useCallback(
    (provider: string, force = false, explicitDevice?: string) => {
      if (!provider || provider === 'api') return
      const rawDevice = explicitDevice !== undefined ? explicitDevice : activeAcpDevice
      const deviceScope =
        rawDevice && rawDevice !== 'server' && rawDevice !== 'local' ? rawDevice : ''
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
    [activeAcpDevice, queryClient],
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
    if (!activeAcpAgent) return
    lastAcpProviderRef.current = activeAcpAgent
    if (!modelCatalog.isSuccess) return
    probeAcpModels(activeAcpAgent)
  }, [activeAcpAgent, modelCatalog.isSuccess, probeAcpModels])

  // The run this window shows. The socket asks the server for the copy of
  // that run, so a reload mid-turn brings the thinking back.
  useEffect(() => {
    replayTarget.current = chatAgentId && sessionId ? { agentId: chatAgentId, session: sessionId } : null
    if (!chatAgentId || !sessionId) return
    const timer = window.setTimeout(() => requestRunReplay(chatAgentId, sessionId), 200)
    return () => window.clearTimeout(timer)
  }, [chatAgentId, sessionId])

  useEffect(() => {
    if (!selected || !journal.data || mainSessionOf(selected) !== sessionId) return
    const next = { text: previewOf(journal.data.entries), at: previewAt(journal.data.entries) }
    queryClient.setQueryData<Record<string, RosterPreview>>(
      ['previews', rosterKey],
      (current) => {
        const prev = current?.[selected.id]
        if (prev && prev.text === next.text && prev.at === next.at) return current
        return { ...(current ?? {}), [selected.id]: next }
      },
    )
  }, [selected, journal.data, sessionId, rosterKey, queryClient])

  useEffect(() => {
    let listTimer = 0
    let previewsTimer = 0
    let bgMetaTimer = 0
    const threadTimers = new Map<string, number>()
    const isTargetThread = (agent: string, session: string) => {
      const target = replayTarget.current
      if (!target || !agent || !session) return false
      return (
        agent === target.agentId &&
        turnSessionKey(agent, session) === turnSessionKey(target.agentId, target.session)
      )
    }
    const refreshLists = () => {
      listTimer = 0
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      void queryClient.invalidateQueries({ queryKey: ['clients'] })
    }
    const schedulePreviewsRefresh = () => {
      if (previewsTimer) return
      previewsTimer = window.setTimeout(() => {
        previewsTimer = 0
        void queryClient.invalidateQueries({ queryKey: ['previews'] })
      }, 3000)
    }
    const refreshThread = (agent: string, session: string) => {
      const key = `${agent}:${session}`
      const pending = threadTimers.get(key)
      if (pending !== undefined) {
        window.clearTimeout(pending)
        threadTimers.delete(key)
      }
      if (isTargetThread(agent, session)) {
        const target = replayTarget.current!
        void queryClient.invalidateQueries({
          queryKey: ['journal', target.agentId, target.session],
        })
      }
      schedulePreviewsRefresh()
    }
    const scheduleThreadRefresh = (agent: string, session: string) => {
      if (!isTargetThread(agent, session)) return
      const key = `${agent}:${session}`
      if (threadTimers.has(key)) return
      const timer = window.setTimeout(() => {
        threadTimers.delete(key)
        if (!isTargetThread(agent, session)) return
        const target = replayTarget.current!
        void queryClient.invalidateQueries({
          queryKey: ['journal', target.agentId, target.session],
        })
      }, 800)
      threadTimers.set(key, timer)
    }
    let lastFileIndexInvalidate = 0
    const pendingResumedFrames: RunFrame[] = []
    let resumedFlushTimer = 0
    const flushResumedFrames = () => {
      resumedFlushTimer = 0
      if (pendingResumedFrames.length === 0) return
      const batch = pendingResumedFrames.splice(0, pendingResumedFrames.length)
      const activeTarget = replayTarget.current
      const activeKey = activeTarget
        ? turnSessionKey(activeTarget.agentId, activeTarget.session)
        : ''
      setResumed((current) => {
        const folded = foldResumedBatch(current, batch)
        const keys = Object.keys(folded)
        if (keys.length <= 4) return folded
        const trimmed: Record<string, ResumedRun> = {}
        for (const key of keys.slice(-4)) {
          trimmed[key] = folded[key]
        }
        if (activeKey && folded[activeKey] && !(activeKey in trimmed)) {
          const dropKey = Object.keys(trimmed).find((k) => k !== activeKey)
          if (dropKey) delete trimmed[dropKey]
          trimmed[activeKey] = folded[activeKey]
        }
        return trimmed
      })
      for (const f of batch) {
        const k = turnSessionKey(f.agentId, f.session)
        if (!k) continue
        if (!f.replay && f.event.event === 'started') {
          setLoopWarnings((curr) => omitRecordKey(curr, k))
        }
        applyRuntimeTelemetry(k, f.event)
      }
    }
    type BgMetaEntry = {
      action: string
      round: number
      startedAt: number
      toolName?: string
      searchCount: number
      toolCount: number
      toolPreview?: string
      overrideAction?: string
    }
    type PendingBgMetaOp =
      | { kind: 'delete' }
      | { kind: 'started'; round?: number }
      | { kind: 'thinking'; round?: number }
      | { kind: 'patch_if_present'; action: string }
      | {
          kind: 'tools'
          round?: number
          calls: Array<{ name?: string; detail?: string; arguments?: unknown }>
        }
    const pendingBgMeta = new Map<string, PendingBgMetaOp[]>()
    const flushBgMeta = () => {
      bgMetaTimer = 0
      if (pendingBgMeta.size === 0) return
      const snapshot = Array.from(pendingBgMeta.entries())
      pendingBgMeta.clear()
      setLiveBgMeta((curr) => {
        let next: Record<string, BgMetaEntry> | null = null
        const now = Date.now()
        for (const [bgKey, ops] of snapshot) {
          const orig = curr[bgKey]
          let entry: BgMetaEntry | undefined = orig
          for (const op of ops) {
            if (op.kind === 'delete') {
              entry = undefined
            } else if (op.kind === 'started') {
              entry = {
                action: '正在思考',
                round: op.round && op.round > 0 ? op.round : 1,
                startedAt: now,
                toolName: undefined,
                searchCount: 0,
                toolCount: 0,
                toolPreview: undefined,
                overrideAction: undefined,
              }
            } else if (op.kind === 'thinking') {
              const round: number = op.round && op.round > 0 ? op.round : (entry?.round ?? 1)
              const searchCount: number = entry?.searchCount ?? 0
              const toolCount: number = entry?.toolCount ?? 0
              const action: string =
                formatLiveToolHeadline(searchCount, toolCount) ||
                entry?.action ||
                '正在思考'
              entry = {
                action,
                round,
                startedAt: entry?.startedAt || now,
                toolName: undefined,
                searchCount,
                toolCount,
                toolPreview: entry?.toolPreview,
                overrideAction: entry?.overrideAction,
              }
            } else if (op.kind === 'patch_if_present') {
              if (entry) {
                entry = {
                  ...entry,
                  action: op.action,
                  overrideAction: op.action,
                  toolName: undefined,
                }
              }
            } else if (op.kind === 'tools') {
              const round: number = op.round && op.round > 0 ? op.round : (entry?.round ?? 0) + 1
              let searchCount: number = entry?.searchCount ?? 0
              let toolCount: number = entry?.toolCount ?? 0
              let lastToolName: string | undefined = entry?.toolName
              let lastToolPreview: string | undefined = entry?.toolPreview
              for (const call of op.calls) {
                const name = call.name?.trim()
                if (name) {
                  if (isSearchToolName(name)) searchCount += 1
                  else toolCount += 1
                  lastToolName = name
                } else {
                  toolCount += 1
                }
                const preview = formatLiveToolPreview(name, call.arguments, call.detail)
                if (preview) lastToolPreview = preview
              }
              entry = {
                action:
                  formatLiveToolHeadline(searchCount, toolCount) || describeLiveTool(lastToolName),
                round,
                startedAt: entry?.startedAt || now,
                toolName: lastToolName,
                searchCount,
                toolCount,
                toolPreview: lastToolPreview,
                overrideAction: undefined,
              }
            }
          }
          if (!entry && !orig) continue
          if (
            entry &&
            orig &&
            entry.action === orig.action &&
            entry.round === orig.round &&
            entry.toolName === orig.toolName &&
            entry.searchCount === orig.searchCount &&
            entry.toolCount === orig.toolCount &&
            entry.toolPreview === orig.toolPreview &&
            entry.overrideAction === orig.overrideAction
          ) {
            continue
          }
          next ??= { ...curr }
          if (entry) next[bgKey] = entry
          else delete next[bgKey]
        }
        return next ?? curr
      })
    }
    const queueBgMetaOp = (bgKey: string, op: PendingBgMetaOp, immediate = false) => {
      if (op.kind === 'delete') {
        pendingBgMeta.set(bgKey, [op])
      } else {
        const list = pendingBgMeta.get(bgKey)
        if (list) {
          const tail = list[list.length - 1]
          if (tail && tail.kind === 'thinking' && op.kind === 'thinking') {
            list[list.length - 1] = {
              kind: 'thinking',
              round: op.round && op.round > 0 ? op.round : tail.round,
            }
          } else {
            list.push(op)
          }
        } else {
          pendingBgMeta.set(bgKey, [op])
        }
      }
      if (immediate) {
        window.clearTimeout(bgMetaTimer)
        flushBgMeta()
      } else if (!bgMetaTimer) {
        bgMetaTimer = window.setTimeout(flushBgMeta, 200)
      }
    }
    const stop = watchEvents(
      (frame) => {
        if (!frame) {
          void queryClient.invalidateQueries({ queryKey: ['clients'] })
          return
        }
        let isBoundary = false
        let immediateFlush = false
        if (!frame.replay) {
          const kind = frame.event.event
          const frameKey = turnSessionKey(frame.agentId, frame.session)
          const phase = frameKey ? heldRef.current[frameKey] : undefined
          if (phase === 'ack' && kind === 'started') {
            holdDrain(frameKey, 'running')
          } else if (
            phase === 'running' &&
            (kind === 'finished' || kind === 'stopped' || kind === 'error')
          ) {
            releaseHold(frameKey)
          }
          if (kind === 'compacted') {
            refreshThread(frame.agentId, frame.session)
            return
          }
          isBoundary =
            kind === 'started' || kind === 'finished' || kind === 'stopped' || kind === 'error'
          immediateFlush =
            isBoundary ||
            kind === 'steer_queued' ||
            kind === 'steer_applied' ||
            kind === 'loop_warning'
          if (isBoundary) {
            window.clearTimeout(listTimer)
            refreshLists()
            refreshThread(frame.agentId, frame.session)
            if (kind === 'finished') {
              void queryClient.invalidateQueries({ queryKey: ['worktrees'] })
              if (frame.agentId && replayTarget.current?.agentId === frame.agentId) {
                void queryClient.invalidateQueries({ queryKey: ['checkpoints', frame.agentId] })
              }
              const now = Date.now()
              if (now - lastFileIndexInvalidate > 30_000) {
                lastFileIndexInvalidate = now
                void queryClient.invalidateQueries({ queryKey: ['agent-file-index'] })
              }
            }
          } else {
            if (kind === 'tools_started' || kind === 'tool_finished' || kind === 'steer_applied') {
              scheduleThreadRefresh(frame.agentId, frame.session)
            }
            if (!listTimer) {
              listTimer = window.setTimeout(refreshLists, 6000)
            }
          }
        }
        const activeTarget = replayTarget.current
        const activeTargetKey = activeTarget
          ? turnSessionKey(activeTarget.agentId, activeTarget.session)
          : ''
        const incomingKey = turnSessionKey(frame.agentId, frame.session)
        if (activeTargetKey && incomingKey === activeTargetKey) {
          pendingResumedFrames.push(frame)
          if (immediateFlush) {
            window.clearTimeout(resumedFlushTimer)
            flushResumedFrames()
          } else if (!resumedFlushTimer) {
            resumedFlushTimer = window.setTimeout(flushResumedFrames, 80)
          }
        }
        if (frame.agentId && frame.session) {
          const bgKey = `${frame.agentId}:${frame.session}`
          const ev = frame.event
          const evKind = ev.event
          if (evKind === 'finished' || evKind === 'stopped' || evKind === 'error') {
            queueBgMetaOp(bgKey, { kind: 'delete' }, true)
          } else if (evKind === 'started') {
            queueBgMetaOp(
              bgKey,
              {
                kind: 'started',
                round: typeof ev.round === 'number' ? ev.round : undefined,
              },
              true,
            )
          } else if (evKind === 'thinking') {
            queueBgMetaOp(bgKey, {
              kind: 'thinking',
              round: typeof ev.round === 'number' ? ev.round : undefined,
            })
          } else if (evKind === 'steer_applied') {
            queueBgMetaOp(bgKey, { kind: 'patch_if_present', action: '已注入纠偏指令' })
          } else if (evKind === 'loop_warning' && ev.circuit_broken) {
            queueBgMetaOp(bgKey, { kind: 'patch_if_present', action: '触发循环熔断' })
          } else if (evKind === 'tools_started' || evKind === 'tool_call') {
            const calls =
              Array.isArray(ev.calls) && ev.calls.length > 0
                ? ev.calls
                : [{ name: ev.name, detail: ev.detail }]
            queueBgMetaOp(bgKey, {
              kind: 'tools',
              round: typeof ev.round === 'number' ? ev.round : undefined,
              calls,
            })
          }
        }
      },
      {
        replay: () => replayTarget.current,
        onServiceNotices: () => {
          void queryClient.invalidateQueries({ queryKey: ['service-notices'] })
          void queryClient.invalidateQueries({ queryKey: ['board'] })
        },
        onChoice: () => {
          void queryClient.invalidateQueries({ queryKey: ['choices'] })
          void queryClient.invalidateQueries({ queryKey: ['board'] })
        },
        onApproval: () => {
          void queryClient.invalidateQueries({ queryKey: ['approvals'] })
          void queryClient.invalidateQueries({ queryKey: ['board'] })
        },
        onCredentialRequest: () => {
          void queryClient.invalidateQueries({ queryKey: ['credential-requests'] })
          void queryClient.invalidateQueries({ queryKey: ['credentials'] })
        },
        onBoard: () => {
          void queryClient.invalidateQueries({ queryKey: ['board'] })
        },
        onGroup: (ev) => {
          if (ev.event === 'agent_typing') {
            window.dispatchEvent(new CustomEvent('astmora:group-typing', { detail: ev }))
            return
          }
          void queryClient.invalidateQueries({ queryKey: ['groups'] })
          if (ev.groupId) {
            if (ev.event === 'join_request' || ev.event === 'updated') {
              void queryClient.invalidateQueries({ queryKey: ['group-join-requests', ev.groupId] })
              void queryClient.invalidateQueries({ queryKey: ['group-members', ev.groupId] })
              void queryClient.invalidateQueries({ queryKey: ['group-agents', ev.groupId] })
              void queryClient.invalidateQueries({ queryKey: ['group-agent-settings', ev.groupId] })
              void queryClient.invalidateQueries({ queryKey: ['group-files', ev.groupId] })
            }
          }
        },
        onBrowserOpen: (ev) => {
          if (!isTabActiveRef.current) return
          const currentAgent = replayTarget.current?.agentId
          if (ev.agentId && currentAgent && ev.agentId !== currentAgent) {
            window.dispatchEvent(new CustomEvent('astmora:browser-open', { detail: ev }))
            return
          }
          writeWorkbenchTab('browser', setWorkbenchTab)
          if (window.matchMedia('(min-width: 1280px)').matches) {
            setProcessOpenSafe(true)
          } else {
            setProcessSheet(true)
          }
          window.dispatchEvent(new CustomEvent('astmora:browser-open', { detail: ev }))
        },
        onResync: () => {
          window.clearTimeout(listTimer)
          refreshLists()
          void queryClient.invalidateQueries({ queryKey: ['service-notices'] })
          void queryClient.invalidateQueries({ queryKey: ['choices'] })
          void queryClient.invalidateQueries({ queryKey: ['approvals'] })
          void queryClient.invalidateQueries({ queryKey: ['credential-requests'] })
          void queryClient.invalidateQueries({ queryKey: ['board'] })
          void queryClient.invalidateQueries({ queryKey: ['groups'] })
          const target = replayTarget.current
          if (target) refreshThread(target.agentId, target.session)
        },
      },
    )
    return () => {
      window.clearTimeout(listTimer)
      window.clearTimeout(previewsTimer)
      window.clearTimeout(bgMetaTimer)
      window.clearTimeout(resumedFlushTimer)
      pendingResumedFrames.length = 0
      pendingBgMeta.clear()
      for (const timer of threadTimers.values()) window.clearTimeout(timer)
      threadTimers.clear()
      stop()
    }
  }, [queryClient, applyRuntimeTelemetry, omitRecordKey])

  // The thinking of a turn that is over stays with the entry it belongs to,
  // so the journal run keeps it when the next turn starts.
  useEffect(() => {
    const found: Record<string, Step[]> = {}
    for (const [runKey, run] of Object.entries(resumed)) {
      if (!run.done || !run.assistantEntryId) continue
      const thinking = run.steps.filter(
        (step) => isThinkingTitle(step.title) && step.body.trim().length > 0,
      )
      if (thinking.length === 0) continue
      found[`${runKey}:${run.assistantEntryId}`] = thinking
    }
    if (Object.keys(found).length === 0) return
    setThinkings((cache) => {
      let changed = false
      const next = { ...cache }
      for (const [id, steps] of Object.entries(found)) {
        const current = next[id]
        if (
          current &&
          current.length === steps.length &&
          current[0]?.body === steps[0]?.body
        ) {
          continue
        }
        next[id] = steps
        changed = true
      }
      return changed ? next : cache
    })
  }, [resumed])

  const revealEarlier = useCallback(() => {
    const page = journal.data
    const oldest = page?.entries[0]?.id
    if (!page?.hasMore || loadingEarlier || !agentId || !sessionId || !oldest) return
    const node = scrollerRef.current
    if (node) earlierAnchor.current = { height: node.scrollHeight, top: node.scrollTop }
    pinnedToBottom.current = false
    setLoadingEarlier(true)
    const agent = agentId
    const session = sessionId
    void loadJournal(agent, session, { limit: MESSAGE_PAGE, before: oldest })
      .then((older) => {
        if (replayTarget.current?.agentId !== agent || replayTarget.current?.session !== session) {
          earlierAnchor.current = null
          return
        }
        queryClient.setQueryData<JournalPage>(['journal', agent, session], (current) =>
          current ? prependJournalPage(current, older) : older,
        )
      })
      .catch(() => {
        earlierAnchor.current = null
      })
      .finally(() => setLoadingEarlier(false))
  }, [agentId, journal.data, loadingEarlier, queryClient, sessionId])

  const markThreadUserGesture = useCallback(() => {
    userScrollGestureRef.current = true
    window.clearTimeout(userScrollTimerRef.current)
    userScrollTimerRef.current = window.setTimeout(() => {
      userScrollGestureRef.current = false
    }, 360)
  }, [])

  const onThreadKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLDivElement>) => {
      const key = event.key
      if (
        key === 'PageUp' ||
        key === 'PageDown' ||
        key === 'ArrowUp' ||
        key === 'ArrowDown' ||
        key === 'Home' ||
        key === 'End'
      ) {
        markThreadUserGesture()
      }
    },
    [markThreadUserGesture],
  )

  const snapThreadToBottom = useCallback((node: HTMLDivElement) => {
    node.scrollTop = node.scrollHeight
    lastThreadScrollTopRef.current = node.scrollTop
    setAwayFromBottom((current) => (current ? false : current))
  }, [])

  const queueThreadScrollToBottom = useCallback(() => {
    cancelAnimationFrame(threadScrollFrameRef.current)
    threadScrollFrameRef.current = requestAnimationFrame(() => {
      threadScrollFrameRef.current = 0
      const node = scrollerRef.current
      if (!node || earlierAnchor.current || !pinnedToBottom.current) return
      snapThreadToBottom(node)
    })
  }, [snapThreadToBottom])

  function onThreadScroll() {
    const node = scrollerRef.current
    if (!node) return
    const top = node.scrollTop
    const prevTop = lastThreadScrollTopRef.current
    const moved = Math.abs(top - prevTop) > 1
    const movedUp = top < prevTop - 1
    lastThreadScrollTopRef.current = top
    const dist = node.scrollHeight - top - node.clientHeight

    if (dist < 48) {
      pinnedToBottom.current = true
      setAwayFromBottom((current) => (current ? false : current))
      return
    }
    if ((userScrollGestureRef.current && moved) || movedUp) {
      pinnedToBottom.current = false
      const away = dist > 100
      setAwayFromBottom((current) => (current === away ? current : away))
      return
    }
    if (pinnedToBottom.current && !earlierAnchor.current) {
      queueThreadScrollToBottom()
      return
    }
    const away = dist > 100
    setAwayFromBottom((current) => (current === away ? current : away))
  }

  const scrollToLatest = useCallback(() => {
    const node = scrollerRef.current
    if (!node) return
    userScrollGestureRef.current = false
    window.clearTimeout(userScrollTimerRef.current)
    pinnedToBottom.current = true
    snapThreadToBottom(node)
    queueThreadScrollToBottom()
  }, [queueThreadScrollToBottom, snapThreadToBottom])

  const openFileTab = useCallback(
    (
      resolvedPath: string,
      kind: 'file' | 'directory',
      lineStart?: number,
      lineEnd?: number,
      replaceNav = false,
      editMode = false,
    ) => {
      if (!agentId || !resolvedPath) return
      const client = activeAgentDevice
      const id = `${client}:${resolvedPath}`
      setFileTabsByAgent((current) => {
        const list = current[agentId] ?? []
        const existingIndex = list.findIndex((item) => item.id === id)
        const prev = existingIndex >= 0 ? list[existingIndex] : null
        if (
          prev &&
          prev.path === resolvedPath &&
          prev.kind === kind &&
          prev.client === client &&
          prev.lineStart === lineStart &&
          prev.lineEnd === (lineStart ? lineEnd : undefined) &&
          Boolean(prev.editMode) === editMode
        ) {
          return current
        }
        const nextTab: WorkspaceFileTab = {
          id,
          path: resolvedPath,
          kind,
          client,
          ...(lineStart ? { lineStart } : {}),
          ...(lineStart && lineEnd ? { lineEnd } : {}),
          ...(editMode ? { editMode: true } : {}),
        }
        const nextList =
          existingIndex >= 0
            ? list.map((item, idx) => (idx === existingIndex ? nextTab : item))
            : [...list, nextTab]
        const nextMap = { ...current, [agentId]: nextList }
        writeFileTabs(nextMap)
        return nextMap
      })
      if (isStandalone) {
        setStandaloneFile({
          path: resolvedPath,
          ...(lineStart ? { line: lineStart } : {}),
        })
      } else {
        void navigate({
          to: '/',
          search: {
            agent: agentId,
            window: windowId,
            file: resolvedPath,
            ...(lineStart ? { line: lineStart } : {}),
          },
          replace: replaceNav,
        })
      }
    },
    [activeAgentDevice, agentId, isStandalone, navigate, windowId],
  )

  const openResolvedFileTab = useCallback(
    async (
      rawPath: string,
      fallbackKind: 'file' | 'directory',
      lineStart?: number,
      lineEnd?: number,
    ) => {
      if (!agentId || !rawPath) return
      if (activeAgentDevice) {
        openFileTab(rawPath, fallbackKind, lineStart, lineEnd)
        return
      }
      const indexedDirect = agentFileIndexDataRef.current?.get(rawPath)
      if (indexedDirect) {
        openFileTab(rawPath, indexedDirect, lineStart, lineEnd)
        return
      }
      const resolved = await resolveServerFilePath(rawPath, agentRelRoot)
      if (resolved.kind === 'missing') {
        setFileNotice(`工作区中暂未找到 ${rawPath}`)
        return
      }
      openFileTab(resolved.path, resolved.kind, lineStart, lineEnd)
    },
    [activeAgentDevice, agentId, agentRelRoot, openFileTab],
  )

  useEffect(() => {
    if (!agentId || !requestedFile) {
      normalizedUrlRef.current = ''
      return
    }
    if (
      !activeAgentDevice &&
      !requestedFile.startsWith('agents/') &&
      !requestedFile.startsWith('projects/') &&
      (!filesRoot.isSuccess || !selected)
    ) {
      return
    }
    const currentTabs = fileTabsByAgent[agentId] ?? []
    const existing = currentTabs.find(
      (item) =>
        item.path === requestedFile ||
        (agentRelRoot && item.path === `${agentRelRoot}/${requestedFile}`),
    )
    if (existing) {
      if (existing.path !== requestedFile) {
        const navKey = `${agentId}:${windowId}:${requestedFile}->${existing.path}:${requestedLine ?? ''}`
        if (normalizedUrlRef.current !== navKey) {
          normalizedUrlRef.current = navKey
          if (isStandalone) {
            setStandaloneFile({
              path: existing.path,
              ...(requestedLine ? { line: requestedLine } : {}),
            })
          } else {
            void navigate({
              to: '/',
              search: {
                agent: agentId,
                window: windowId,
                file: existing.path,
                ...(requestedLine ? { line: requestedLine } : {}),
              },
              replace: true,
            })
          }
        }
        return
      }
      if (requestedLine !== undefined && existing.lineStart !== requestedLine) {
        openFileTab(existing.path, existing.kind, requestedLine, existing.lineEnd, true)
      }
      return
    }
    let cancelled = false
    void (async () => {
      if (activeAgentDevice) {
        if (!cancelled) openFileTab(requestedFile, 'file', requestedLine, undefined, true)
        return
      }
      const resolved = await resolveServerFilePath(requestedFile, agentRelRoot)
      if (cancelled) return
      if (resolved.kind === 'missing') {
        setFileNotice(`工作区中暂未找到 ${requestedFile}`)
        if (isStandalone) {
          setStandaloneFile(null)
        } else {
          void navigate({ to: '/', search: { agent: agentId, window: windowId }, replace: true })
        }
        return
      }
      openFileTab(resolved.path, resolved.kind, requestedLine, undefined, true)
    })()
    return () => {
      cancelled = true
    }
  }, [
    activeAgentDevice,
    agentId,
    agentRelRoot,
    fileTabsByAgent,
    filesRoot.isSuccess,
    isStandalone,
    navigate,
    openFileTab,
    requestedFile,
    requestedLine,
    selected,
    windowId,
  ])

  const closeFileTab = useCallback(
    (tabId: string) => {
      if (!agentId) return
      const currentList = fileTabsByAgent[agentId] ?? []
      const closedIndex = currentList.findIndex((item) => item.id === tabId)
      if (closedIndex < 0) return
      const remaining = currentList.filter((item) => item.id !== tabId)
      const nextMap = { ...fileTabsByAgent }
      if (remaining.length > 0) nextMap[agentId] = remaining
      else delete nextMap[agentId]
      writeFileTabs(nextMap)
      setFileTabsByAgent(nextMap)

      if (activeFileTab?.id === tabId) {
        const nextTab = remaining[Math.min(closedIndex, remaining.length - 1)]
        if (isStandalone) {
          setStandaloneFile(
            nextTab
              ? {
                  path: nextTab.path,
                  ...(nextTab.lineStart ? { line: nextTab.lineStart } : {}),
                }
              : null,
          )
        } else if (nextTab) {
          void navigate({
            to: '/',
            search: {
              agent: agentId,
              window: windowId,
              file: nextTab.path,
              ...(nextTab.lineStart ? { line: nextTab.lineStart } : {}),
            },
          })
        } else {
          void navigate({ to: '/', search: { agent: agentId, window: windowId } })
        }
      }
    },
    [activeFileTab?.id, agentId, fileTabsByAgent, isStandalone, navigate, windowId],
  )

  const handleWorkbenchFileMutated = useCallback(
    (event: WorkbenchFileMutation) => {
      if (!agentId) return
      const client = activeAgentDevice
      const currentList = fileTabsByAgent[agentId] ?? []
      if (currentList.length === 0) return

      if (event.kind === 'deleted') {
        const prefix = `${event.path}/`
        const remaining = currentList.filter(
          (tab) => tab.client !== client || (tab.path !== event.path && !tab.path.startsWith(prefix)),
        )
        if (remaining.length === currentList.length) return
        const nextMap = { ...fileTabsByAgent }
        if (remaining.length > 0) nextMap[agentId] = remaining
        else delete nextMap[agentId]
        writeFileTabs(nextMap)
        setFileTabsByAgent(nextMap)
        if (
          activeFileTab &&
          activeFileTab.client === client &&
          (activeFileTab.path === event.path || activeFileTab.path.startsWith(prefix))
        ) {
          void navigate({ to: '/', search: { agent: agentId, window: windowId }, replace: true })
        }
        return
      }

      const prefix = `${event.from}/`
      let changed = false
      const updated = currentList.map((tab) => {
        if (tab.client !== client) return tab
        if (tab.path === event.from) {
          changed = true
          return { ...tab, id: `${client}:${event.to}`, path: event.to }
        }
        if (tab.path.startsWith(prefix)) {
          const nextPath = `${event.to}/${tab.path.slice(prefix.length)}`
          changed = true
          return { ...tab, id: `${client}:${nextPath}`, path: nextPath }
        }
        return tab
      })
      if (!changed) return
      const nextMap = { ...fileTabsByAgent, [agentId]: updated }
      writeFileTabs(nextMap)
      setFileTabsByAgent(nextMap)
      if (activeFileTab && activeFileTab.client === client) {
        if (activeFileTab.path === event.from) {
          void navigate({
            to: '/',
            search: { agent: agentId, window: windowId, file: event.to },
            replace: true,
          })
        } else if (activeFileTab.path.startsWith(prefix)) {
          const nextPath = `${event.to}/${activeFileTab.path.slice(prefix.length)}`
          void navigate({
            to: '/',
            search: { agent: agentId, window: windowId, file: nextPath },
            replace: true,
          })
        }
      }
    },
    [activeAgentDevice, activeFileTab, agentId, fileTabsByAgent, navigate, windowId],
  )

  const canOpenWorkspaceFile = useCallback(
    (target: WorkspacePathTarget) => {
      const idxMap = agentFileIndexDataRef.current
      if (activeAgentDevice || !agentFileIndexReadyRef.current || !idxMap) return true
      const hit = resolveIndexedEntry(target.path, agentRelRoot, idxMap)
      if (hit) return true
      return target.path.split('/').length >= 4
    },
    [activeAgentDevice, agentRelRoot],
  )

  const openWorkspaceFile = useCallback(
    (target: WorkspacePathTarget) => {
      void openResolvedFileTab(
        target.path,
        target.isDirectory ? 'directory' : 'file',
        target.lineStart,
        target.lineEnd,
      )
    },
    [openResolvedFileTab],
  )

  const workspaceFileHref = useCallback(
    (target: WorkspacePathTarget) => {
      const idxMap = agentFileIndexDataRef.current
      const indexed =
        !activeAgentDevice && idxMap
          ? resolveIndexedEntry(target.path, agentRelRoot, idxMap)
          : null
      const resolved =
        indexed?.path ?? (activeAgentDevice ? target.path : defaultAgentPath(target.path, agentRelRoot))
      const params = new URLSearchParams()
      if (agentId) params.set('agent', agentId)
      if (windowId) params.set('window', windowId)
      if (resolved) params.set('file', resolved)
      if (target.lineStart) params.set('line', String(target.lineStart))
      const qs = params.toString()
      return qs ? `/?${qs}` : '/'
    },
    [activeAgentDevice, agentId, agentRelRoot, windowId],
  )

  const fileLinkHandler = useMemo(
    () => ({
      onOpenFile: openWorkspaceFile,
      canOpenFile: canOpenWorkspaceFile,
      fileHrefBuilder: workspaceFileHref,
    }),
    [canOpenWorkspaceFile, openWorkspaceFile, workspaceFileHref],
  )

  useLayoutEffect(() => {
    const node = scrollerRef.current
    const anchor = earlierAnchor.current
    if (!node || !anchor) return
    earlierAnchor.current = null
    node.scrollTop = node.scrollHeight - anchor.height + anchor.top
    lastThreadScrollTopRef.current = node.scrollTop
    pinnedToBottom.current = false
  }, [journal.data])

  useLayoutEffect(() => {
    const node = scrollerRef.current
    if (!node || earlierAnchor.current) return
    if (pinnedToBottom.current) {
      snapThreadToBottom(node)
      queueThreadScrollToBottom()
      return
    }
    const dist = node.scrollHeight - node.scrollTop - node.clientHeight
    const away = dist > 100
    setAwayFromBottom((current) => (current === away ? current : away))
  }, [journal.data, pending, liveAnswer, sending, windowRunning, sessionKey, snapThreadToBottom, queueThreadScrollToBottom])

  useEffect(() => {
    const scroller = scrollerRef.current
    const content = threadContentRef.current
    if (!scroller || typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(() => {
      if (earlierAnchor.current) return
      if (pinnedToBottom.current) {
        queueThreadScrollToBottom()
      } else {
        const dist = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight
        const away = dist > 100
        setAwayFromBottom((current) => (current === away ? current : away))
      }
    })
    observer.observe(scroller)
    if (content) observer.observe(content)
    return () => {
      observer.disconnect()
      cancelAnimationFrame(threadScrollFrameRef.current)
      window.clearTimeout(userScrollTimerRef.current)
    }
  }, [chatAgentId, isServiceNotices, activeFileTab, sessionKey, snapThreadToBottom, queueThreadScrollToBottom])

  useEffect(() => {
    const viewport = window.visualViewport
    if (!viewport) return
    let height = viewport.height
    let frame = 0

    const stickToBottom = () => {
      frame = 0
      const nextHeight = viewport.height
      const node = scrollerRef.current
      if (node && pinnedToBottom.current && Math.abs(nextHeight - height) > 1) {
        node.scrollTop = node.scrollHeight
      }
      height = nextHeight
    }

    const onViewportResize = () => {
      if (frame === 0) frame = requestAnimationFrame(stickToBottom)
    }

    viewport.addEventListener('resize', onViewportResize)
    return () => {
      if (frame !== 0) cancelAnimationFrame(frame)
      viewport.removeEventListener('resize', onViewportResize)
    }
  }, [])

  useEffect(() => {
    setSwitcherOpen(false)
    setDesktopTabsMenu(null)
    setDesktopTabsQuery('')
  }, [agentId])

  useEffect(() => {
    if (!desktopTabsMenu) return
    const onPointerDown = (event: PointerEvent) => {
      const node = desktopTabsMenuRef.current
      if (node && event.target instanceof Node && !node.contains(event.target)) {
        setDesktopTabsMenu(null)
        setDesktopTabsQuery('')
      }
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        setDesktopTabsMenu(null)
        setDesktopTabsQuery('')
      }
    }
    window.addEventListener('pointerdown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    const onResize = () => {
      setDesktopTabsMenu(null)
      setDesktopTabsQuery('')
    }
    window.addEventListener('resize', onResize)
    return () => {
      window.removeEventListener('pointerdown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
      window.removeEventListener('resize', onResize)
    }
  }, [desktopTabsMenu])

  function openSwitcher() {
    composerRef.current?.blur()
    setSwitcherOpen(true)
    void queryClient.invalidateQueries({ queryKey: ['agents'] })
  }

  const openAgent = useCallback((id: string, nextWindow = '') => {
    setError('')
    setClosing('')
    if (isStandalone) {
      setStandaloneFile(null)
      void navigate({
        to: '/home',
        search: id ? { agent: id, window: nextWindow || 'main' } : {},
      })
      return
    }
    void navigate({ to: '/', search: { agent: id, window: nextWindow } })
  }, [isStandalone, navigate])

  const inspectBoardWindow = useCallback(
    (targetAgentId: string, targetSessionId: string, closeSheet = false) => {
      if (closeSheet) setProcessSheet(false)
      openAgent(
        targetAgentId,
        targetSessionId === 'main' || targetSessionId === `user:${targetAgentId}`
          ? ''
          : targetSessionId,
      )
    },
    [openAgent],
  )

  const refreshAgent = useCallback((next: Agent) => {
    queryClient.setQueryData<Agent[]>(['agents'], (current) =>
      current?.map((item) => (item.id === next.id ? next : item)),
    )
  }, [queryClient])

  const handleBindWorkspace = useCallback(
    async (dirPath: string) => {
      if (!selected?.id) return
      const updated = await saveAgentEmpowerment(selected.id, { workspace: dirPath })
      refreshAgent(updated)
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      void queryClient.invalidateQueries({ queryKey: ['agent-document', selected.id] })
    },
    [queryClient, refreshAgent, selected?.id],
  )

  const forkMessage = useCallback((messageId: string) => {
    if (!agentId || !sessionId || !messageId) return
    void forkWindow(agentId, sessionId, messageId)
      .then((next) => {
        refreshAgent(next)
        const created = next.windows.filter((item) => !item.closedAt).at(-1)
        if (created && created.id !== 'main' && created.id !== `user:${agentId}`) {
          openAgent(agentId, created.id)
        }
        setSwitcherOpen(false)
      })
      .catch((caught: unknown) => {
        setError(caught instanceof Error ? caught.message : '不能从这条消息分叉')
      })
  }, [agentId, sessionId, refreshAgent, openAgent])

  function openCreateDialog() {
    if (!selected || creating) return
    setCreateTitle('')
    setCreateError('')
    setCreateWorktree(false)
    setCreateOpen(true)
  }

  const createWindow = useCallback(async (title: string, worktree = false) => {
    const trimmedTitle = title.trim()
    if (!agentId || creating) return
    setCreating(true)
    setCreateError('')
    try {
      const next = await openWindow(
        agentId,
        trimmedTitle,
        worktree ? { worktree: true } : undefined,
      )
      refreshAgent(next)
      if (worktree) {
        void queryClient.invalidateQueries({ queryKey: ['worktrees'] })
      }
      const created = next.windows.filter((item) => !item.closedAt).at(-1)
      if (created && created.id !== 'main' && created.id !== `user:${agentId}`) {
        openAgent(agentId, created.id)
      }
      setSwitcherOpen(false)
      setCreateOpen(false)
    } catch (caught: unknown) {
      const msg = caught instanceof Error ? caught.message : '新建会话失败'
      setCreateError(msg)
      setError(msg)
    } finally {
      setCreating(false)
    }
  }, [agentId, creating, openAgent, queryClient, refreshAgent])

  const confirmCloseWindow = useCallback(
    (id: string) => {
      void closeWindow(agentId, id)
        .then((next) => {
          refreshAgent(next)
          void queryClient.invalidateQueries({ queryKey: ['worktrees'] })
          if (id === sessionId) openAgent(agentId)
        })
        .catch((caught: unknown) => {
          setError(caught instanceof Error ? caught.message : '关闭会话失败')
        })
        .finally(() => setClosing(''))
    },
    [agentId, openAgent, queryClient, refreshAgent, sessionId],
  )

  const closeIdleChildWindows = useCallback(
    (ids: string[]) => {
      if (ids.length === 0) return
      void (async () => {
        let latest = null
        let closedActive = false
        for (const id of ids) {
          try {
            latest = await closeWindow(agentId, id)
            if (id === sessionId) closedActive = true
          } catch {
            // ignore individual already-closed windows
          }
        }
        if (latest) {
          refreshAgent(latest)
        }
        void queryClient.invalidateQueries({ queryKey: ['worktrees'] })
        if (closedActive) openAgent(agentId)
      })().finally(() => {
        setClosing('')
        setDesktopTabsMenu(null)
        setDesktopTabsQuery('')
      })
    },
    [agentId, openAgent, queryClient, refreshAgent, sessionId],
  )

  const handleChangesRewound = useCallback(() => {
    if (chatAgentId && sessionId) {
      void queryClient.invalidateQueries({ queryKey: ['journal', chatAgentId, sessionId] })
      void queryClient.invalidateQueries({ queryKey: ['checkpoints', chatAgentId, sessionId] })
    }
    void queryClient.invalidateQueries({ queryKey: ['worktrees'] })
    void queryClient.invalidateQueries({ queryKey: ['agent-file-index'] })
  }, [chatAgentId, queryClient, sessionId])

  const handleWorktreesChanged = useCallback(() => {
    void queryClient.invalidateQueries({ queryKey: ['worktrees'] })
    void queryClient.invalidateQueries({ queryKey: ['agents'] })
    void queryClient.invalidateQueries({ queryKey: ['agent-file-index'] })
  }, [queryClient])

  const noticeItems = serviceNotices.data?.items ?? []
  const latestNotice = noticeItems[0] ?? null
  const noticeUnread = serviceNotices.data?.unreadCount ?? 0
  const showServiceNoticesRow = useMemo(() => {
    const needle = query.trim().toLowerCase()
    if (!needle) return true
    return [
      '服务通知',
      '通知',
      '报错',
      '错误',
      '警告',
      '告警',
      'service',
      'notice',
      'error',
      latestNotice?.title ?? '',
      latestNotice?.detail ?? '',
      latestNotice?.agentName ?? '',
    ]
      .join(' ')
      .toLowerCase()
      .includes(needle)
  }, [latestNotice, query])

  const visible = useMemo(() => {
    const needle = query.trim().toLowerCase()
    return sortByActivity(agents.data ?? [], previews.data ?? {}).filter((item) => {
      if (!needle) return true
      return [agentTitle(item), item.name, item.nickname, item.roleName, item.id]
        .join(' ')
        .toLowerCase()
        .includes(needle)
    })
  }, [agentTitle, agents.data, previews.data, query])

  const activeRosterCount = useMemo(() => {
    const runningAgents = (agents.data ?? []).filter((item) => item.status === 'running').length
    const readSeqs = groupsQuery.data?.readSeqs ?? {}
    const unreadGroups = (groupsQuery.data?.groups ?? []).filter(
      (g) => Math.max(0, g.latest_seq - (readSeqs[g.id] ?? 0)) > 0,
    ).length
    return runningAgents + unreadGroups + (noticeUnread > 0 ? 1 : 0)
  }, [agents.data, groupsQuery.data, noticeUnread])

  const displayedAgents = useMemo(() => {
    if (rosterFilter === 'groups') return []
    if (rosterFilter === 'active') return visible.filter((item) => item.status === 'running')
    if (rosterFilter === 'system') return visible.filter((item) => isGovernanceAgentId(item.id))
    if (rosterFilter === 'agents') return visible.filter((item) => !isGovernanceAgentId(item.id))
    return visible
  }, [rosterFilter, visible])

  const defaultDesktopAgent = useMemo(
    () => sortAgents(agents.data ?? [])[0]?.id ?? '',
    [agents.data],
  )

  useEffect(() => {
    if (!isStandalone && !isMobile && agentId) rememberedDesktopAgent = agentId
  }, [agentId, isMobile, isStandalone])

  useEffect(() => {
    if (isStandalone || !isTabActive || isMobile || agentId) return
    const target = rememberedDesktopAgent || visible[0]?.id || defaultDesktopAgent
    if (!target) return
    void navigate({ to: '/', search: { agent: target, window: '' }, replace: true })
  }, [agentId, defaultDesktopAgent, isMobile, isStandalone, isTabActive, navigate, visible])

  async function submit(
    message: string,
    opts?: { force?: boolean; interrupt?: boolean },
  ) {
    const force = opts?.force ?? false
    if (!selected || !sessionId || !message) return
    if (!force && sending && !turnAnswerLanded(lines, turn, effectiveWindowRunning)) return
    const session = sessionId
    const agent = selected.id
    const turnKey = turnSessionKey(agent, session)
    if (!turnKey) return
    const gen = (runGen.current[turnKey] ?? 0) + 1
    runGen.current[turnKey] = gen
    setError('')
    setSessionError(turnKey, '')
    setLiveUsage((curr) => omitRecordKey(curr, turnKey))
    setLoopWarnings((curr) => omitRecordKey(curr, turnKey))
    setPendingSteers((curr) => omitRecordKey(curr, turnKey))
    userScrollGestureRef.current = false
    window.clearTimeout(userScrollTimerRef.current)
    pinnedToBottom.current = true
    setAwayFromBottom(false)
    queueThreadScrollToBottom()
    const controller = new AbortController()
    abortRef.current[turnKey] = controller
    setLiveTurns((current) => ({
      ...current,
      [turnKey]: {
        steps: [liveThinkingStep('live-think')],
        sending: true,
        pending: message,
        closedAnswers: [],
        liveAnswer: '',
        anchor: lastMineId(lines),
        userEntryId: '',
        assistantEntryId: '',
      },
    }))
    let sawQueued = false
    let sawFinished = false
    let finishedUserId = ''
    let finishedAssistantId = ''
    let streamedProseNow = false
    let sawLiveProse = false
    const pendingEvents: RunEvent[] = []
    let flushTimer = 0
    const flushLiveEvents = () => {
      flushTimer = 0
      if (pendingEvents.length === 0) return
      const batch = pendingEvents.splice(0, pendingEvents.length)
      let shouldRefreshJournal = false
      for (const ev of batch) {
        if (ev.event === 'started') {
          streamedProseNow = false
          if (ev.user_entry_id) finishedUserId = ev.user_entry_id
        } else if (ev.event === 'answer_delta' && ev.text?.trim()) {
          streamedProseNow = true
          sawLiveProse = true
        } else if (ev.event === 'tools_started' || ev.event === 'tool_call') {
          if (streamedProseNow) {
            shouldRefreshJournal = true
            streamedProseNow = false
          }
        } else if (ev.event === 'finished') {
          sawFinished = true
          if (ev.assistant_entry_id && !sawQueued) {
            finishedAssistantId = ev.assistant_entry_id
          }
          if (ev.content?.trim()) sawLiveProse = true
        } else if (ev.event === 'steer_applied') {
          shouldRefreshJournal = true
        }
      }
      setLiveTurns((current) => {
        const open = current[turnKey]
        if (!open) return current
        let steps = open.steps
        let answerState = {
          closedAnswers: open.closedAnswers,
          liveAnswer: open.liveAnswer,
        }
        let userEntryId = open.userEntryId
        let assistantEntryId = open.assistantEntryId
        for (const ev of batch) {
          steps = foldLive(steps, ev)
          answerState = foldLiveAnswerState(answerState, ev)
          if (ev.event === 'started' && ev.user_entry_id) userEntryId = ev.user_entry_id
          if (ev.event === 'finished' && ev.assistant_entry_id && !sawQueued) {
            assistantEntryId = ev.assistant_entry_id
          }
        }
        return {
          ...current,
          [turnKey]: {
            ...open,
            steps,
            closedAnswers: answerState.closedAnswers,
            liveAnswer: answerState.liveAnswer,
            userEntryId,
            assistantEntryId,
          },
        }
      })
      for (const ev of batch) {
        applyRuntimeTelemetry(turnKey, ev)
      }
      if (shouldRefreshJournal) {
        void queryClient.invalidateQueries({ queryKey: ['journal', agent, session] })
      }
    }
    try {
      await sendChat(
        agent,
        message,
        session,
        (event) => {
          if (event.event === 'queued') {
            sawQueued = true
            holdGen.current[turnKey] = gen
            holdDrain(turnKey, 'ack')
          }
          if (event.event === 'error') setSessionErrorClassified(turnKey, event.message, '没有写完')
          pendingEvents.push(event)
          const immediate =
            event.event !== 'answer_delta' &&
            event.event !== 'thinking' &&
            event.event !== 'tool_output_delta' &&
            event.event !== 'usage'
          if (immediate) {
            window.clearTimeout(flushTimer)
            flushLiveEvents()
          } else if (!flushTimer) {
            flushTimer = window.setTimeout(flushLiveEvents, 64)
          }
        },
        controller.signal,
        opts?.interrupt ?? false,
      )
      window.clearTimeout(flushTimer)
      flushLiveEvents()
      if (runGen.current[turnKey] !== gen) return
      await queryClient.invalidateQueries({ queryKey: ['journal', agent, session] })
      void queryClient.invalidateQueries({ queryKey: ['worktrees'] })
      void queryClient.invalidateQueries({ queryKey: ['checkpoints', agent, session] })
      if (runGen.current[turnKey] !== gen || sawQueued) return
      const refreshedJournal = queryClient.getQueryData<JournalPage>(['journal', agent, session])
      const landedInJournal = Boolean(
        finishedAssistantId &&
          refreshedJournal?.entries.some((entry) => entry.id === finishedAssistantId),
      )
      if (landedInJournal) {
        setResumed((current) => {
          const open = current[turnKey]
          if (!open || open.done) return current
          if (open.userEntryId && finishedUserId && open.userEntryId !== finishedUserId) {
            return current
          }
          return {
            ...current,
            [turnKey]: { ...open, done: true, assistantEntryId: finishedAssistantId },
          }
        })
        setLiveTurns((current) => clearWindowTurn(current, turnKey))
      } else if (sawLiveProse && (!sawFinished || Boolean(finishedAssistantId))) {
        setLiveTurns((current) => {
          const open = current[turnKey]
          if (!open) return current
          return { ...current, [turnKey]: { ...open, sending: false, pending: '' } }
        })
        if (finishedAssistantId) {
          window.setTimeout(() => {
            if (runGen.current[turnKey] !== gen) return
            void queryClient.invalidateQueries({ queryKey: ['journal', agent, session] })
          }, 600)
        }
      } else {
        setLiveTurns((current) => clearWindowTurn(current, turnKey))
      }
    } catch (caught) {
      if (controller.signal.aborted || runGen.current[turnKey] !== gen) {
        if (runGen.current[turnKey] === gen) {
          setLiveTurns((current) => clearWindowTurn(current, turnKey))
        }
        return
      }
      setSessionErrorClassified(turnKey, caught instanceof Error ? caught.message : '', '没有发出去')
      setLiveTurns((current) => {
        const open = current[turnKey]
        if (!open) return current
        return { ...current, [turnKey]: { ...open, sending: false, pending: '' } }
      })
    } finally {
      if (abortRef.current[turnKey] === controller) delete abortRef.current[turnKey]
    }
  }

  const actionSubmitRef = useRef(submit)
  actionSubmitRef.current = submit
  useEffect(() => {
    if (!isTabActive || !selected || !sessionId) return
    const pending = consumeLauncherPrompt(selected.id, sessionId)
    if (!pending) return
    void actionSubmitRef.current?.(pending.message, { force: true })
  }, [isTabActive, selected, sessionId])
  const sendActionReply = useCallback((reply: string) => {
    void actionSubmitRef.current(reply)
  }, [])

  async function stop() {
    const session = sessionId
    const agent = selected?.id ?? ''
    const turnKey = turnSessionKey(agent, session)
    if (!turnKey) return
    const nextGen = (runGen.current[turnKey] ?? 0) + 1
    runGen.current[turnKey] = nextGen
    abortRef.current[turnKey]?.abort()
    setPendingSteers((curr) => omitRecordKey(curr, turnKey))
    if (heldRef.current[turnKey] || holdGen.current[turnKey] !== undefined) {
      delete holdGen.current[turnKey]
      if (heldRef.current[turnKey]) {
        const next = { ...heldRef.current }
        delete next[turnKey]
        heldRef.current = next
        setDrainHeld(next)
      }
    }
    if (!selected || !session) return
    try {
      await stopChat(selected.id, session)
    } catch (caught) {
      setSessionErrorClassified(turnKey, caught instanceof Error ? caught.message : '', '没有停下来')
    } finally {
      if (runGen.current[turnKey] === nextGen) {
        setLiveTurns((current) => clearWindowTurn(current, turnKey))
      }
    }
  }

  submitRef.current = submit

  const lines = useMemo(() => threadLines(journal.data?.entries ?? []), [journal.data])
  // A reloaded page has no local turn: the shared socket run keeps the reply
  // visible until the journal carries the closing assistant entry.
  const activeResumed = sessionKey ? (resumed[sessionKey] ?? null) : null
  const activeResumedRunning = Boolean(activeResumed && !activeResumed.done)
  const effectiveWindowRunning = windowRunning || activeResumedRunning
  // The answer is already in the journal. Drop the local turn once the closing
  // entry lands so the page does not stay on 回复中 or duplicate the reply.
  const turnLanded = hasTurnAnswerLanded(lines, turn, effectiveWindowRunning)
  const answerLanded = Boolean(turn?.sending && turnLanded)
  useEffect(() => {
    if (sessionKey && turnLanded && liveTurns[sessionKey]) {
      setLiveTurns((current) => clearWindowTurn(current, sessionKey))
    }
  }, [turnLanded, liveTurns, sessionKey])
  const stillSending = sending && !answerLanded
  const anchorNow = lastTurnAnchor(lines, true)
  const resumedAnswerLanded = isResumedAnswerLanded(
    activeResumed,
    lines,
    windowRunning,
    anchorNow,
  )
  const replying =
    stillSending ||
    ((windowRunning || activeResumedRunning) &&
      (anchorNow >= 0 ||
        Boolean(activeResumed?.liveAnswer) ||
        Boolean(activeResumed?.closedAnswers.length) ||
        Boolean(activeResumed?.steps.length)))
  const turnJournalReplies = useMemo(() => {
    const expectedUserId = turn?.userEntryId || activeResumed?.userEntryId || ''
    let anchor = -1
    if (expectedUserId) {
      anchor = indexOfLine(lines, expectedUserId)
    } else if (turn) {
      anchor = pendingAnchor(lines, turn)
    } else {
      anchor = anchorNow
    }
    if (anchor < 0) return EMPTY_LINES
    return lines.slice(anchor + 1).filter((line) => line.side === 'theirs')
  }, [activeResumed?.userEntryId, anchorNow, lines, turn])
  const activeTurnHasUnlandedProse = Boolean(
    turn && !turnLanded && (turn.liveAnswer.length > 0 || turn.closedAnswers.length > 0),
  )
  const displayedLiveAnswer = useMemo(() => {
    if (stillSending || activeTurnHasUnlandedProse) {
      return resolveVisibleLiveAnswer(
        {
          closedAnswers: turn?.closedAnswers ?? EMPTY_STRINGS,
          liveAnswer,
        },
        turnJournalReplies,
      )
    }
    if (resumedAnswerLanded || !activeResumed) return ''
    return resolveVisibleLiveAnswer(
      {
        closedAnswers: activeResumed.closedAnswers,
        liveAnswer: activeResumed.liveAnswer,
      },
      turnJournalReplies,
    )
  }, [
    activeResumed,
    activeTurnHasUnlandedProse,
    liveAnswer,
    resumedAnswerLanded,
    stillSending,
    turn?.closedAnswers,
    turnJournalReplies,
  ])
  const queued = sessionKey ? (outbox[sessionKey] ?? []) : []
  const activeUsage = sessionKey ? liveUsage[sessionKey] : undefined
  const activeSessionMeta = chatAgentId
    ? (liveBgMeta[`${chatAgentId}:${sessionId}`] ??
        (sessionKey ? liveBgMeta[sessionKey] : undefined) ??
        (isMainSession ? liveBgMeta[`${chatAgentId}:user:${chatAgentId}`] : undefined))
    : undefined
  const activeLoopWarning = sessionKey ? loopWarnings[sessionKey] : undefined
  const activePendingSteers = sessionKey ? (pendingSteers[sessionKey] ?? []) : []
  const windowBusy = stillSending || windowRunning || Boolean(sessionKey && drainHeld[sessionKey])
  busyRef.current = windowBusy

  useEffect(() => {
    if (!sessionKey || drainHeld[sessionKey] !== 'ack' || windowRunning) return
    const key = sessionKey
    const timer = window.setTimeout(() => releaseHold(key), 1500)
    return () => window.clearTimeout(timer)
  }, [sessionKey, drainHeld, windowRunning])

  useEffect(() => {
    const agent = selected?.id
    if (!agent || !sessionKey || suspendPump.current || pumping.current.has(sessionKey)) return
    if (stillSending || windowRunning || drainHeld[sessionKey]) return
    const next = outbox[sessionKey]?.[0]
    if (!next || launchedQueue.has(next.id)) return
    const key = sessionKey
    pumping.current.add(key)
    launchedQueue.add(next.id)
    setOutbox((current) => ({
      ...current,
      [key]: (current[key] ?? []).filter((item) => item.id !== next.id),
    }))
    void submitRef.current(next.text).finally(() => {
      pumping.current.delete(key)
      launchedQueue.delete(next.id)
      setPumpNonce((value) => value + 1)
    })
  }, [selected, sessionKey, stillSending, windowRunning, drainHeld, outbox, pumpNonce])

  function enqueueMessage(text: string) {
    const key = sessionKey
    const body = text.trim()
    if (!key || !body) return
    setOutbox((current) => ({
      ...current,
      [key]: [...(current[key] ?? []), { id: queueId(), text: body }],
    }))
  }

  function dropQueued(id: string) {
    const key = sessionKey
    if (!key || launchedQueue.has(id)) return
    setOutbox((current) => ({
      ...current,
      [key]: (current[key] ?? []).filter((item) => item.id !== id),
    }))
  }

  function sendQueuedNow(id: string) {
    const key = sessionKey
    if (!key || launchedQueue.has(id)) return
    const item = (outbox[key] ?? []).find((row) => row.id === id)
    if (!item) return
    setOutbox((current) => ({
      ...current,
      [key]: (current[key] ?? []).filter((row) => row.id !== id),
    }))
    void sendNow(item.text)
  }

  async function sendNow(text: string) {
    suspendPump.current = true
    try {
      if (busyRef.current) await stop()
      await submit(text, { force: true, interrupt: true })
    } finally {
      suspendPump.current = false
      setPumpNonce((value) => value + 1)
    }
  }

  async function steerMessage(text: string) {
    const body = text.trim()
    if (!selected || !sessionId || !body) return
    const agent = selected.id
    const session = sessionId
    const turnKey = turnSessionKey(agent, session)
    setError('')
    if (turnKey) setSessionError(turnKey, '')
    try {
      const res = await steerChat(agent, body, session)
      if (!res.queued) {
        await submit(body)
        return
      }
      if (turnKey) {
        applyRuntimeTelemetry(turnKey, {
          event: 'steer_queued',
          message: body,
          pending_count: res.queueLen,
        })
      }
    } catch (caught) {
      const msg = caught instanceof Error ? caught.message : '插队纠偏没有发出去'
      if (turnKey) setSessionError(turnKey, msg)
      else setError(msg)
    }
  }

  steerRef.current = steerMessage

  const runs = useMemo(
    () =>
      collectRuns(
        lines,
        live,
        stillSending,
        pending,
        {
          userEntryId: turn?.userEntryId ?? '',
          assistantEntryId: turn?.assistantEntryId ?? '',
        },
        activeResumed,
        windowRunning,
        thinkings,
        sessionKey,
      ),
    [
      lines,
      live,
      stillSending,
      pending,
      activeResumed,
      thinkings,
      sessionKey,
      windowRunning,
      turn,
    ],
  )
  const liveRun = useMemo(
    () => (runs.length > 0 && runs[runs.length - 1].live ? runs[runs.length - 1] : null),
    [runs],
  )
  const completedRunById = useMemo(() => {
    const map = new Map<string, ProcessRun>()
    for (const run of runs) {
      if (!run.live) map.set(run.id, run)
    }
    return map
  }, [runs])
  const bubbles = useMemo(
    () =>
      lines.filter(
        (line) =>
          line.side !== 'note' || line.text.length > 0 || completedRunById.has(line.id),
      ),
    [completedRunById, lines],
  )
  const activeLiveActivity = useMemo(() => {
    if (!replying) return null
    const fromSteps = liveRun ? summarizeStepsActivity(liveRun.steps) : null
    const searchCount = Math.max(activeSessionMeta?.searchCount ?? 0, fromSteps?.searchCount ?? 0)
    const toolCount = Math.max(activeSessionMeta?.toolCount ?? 0, fromSteps?.toolCount ?? 0)
    const toolPreview = activeSessionMeta?.toolPreview || fromSteps?.latestToolPreview || undefined
    const toolName = activeSessionMeta?.toolName || fromSteps?.latestToolName || undefined
    return { searchCount, toolCount, toolPreview, toolName }
  }, [replying, runs, activeSessionMeta])
  const visibleError = (sessionKey ? sessionErrors[sessionKey] : '') || error
  const showPending =
    pending.length > 0 && !pendingAlreadyShown(lines, pending, turn?.anchor ?? '')

  const openAgentCreator = useCallback((blueprintId?: string) => {
    setAgentCreatorBlueprint(blueprintId)
    setAgentCreatorOpen(true)
  }, [])

  const dismissOnboarding = useCallback(() => {
    setOnboardingDismissed(true)
    try {
      sessionStorage.setItem('astmora:onboarding-dismissed', '1')
    } catch {
      // Ignore storage errors in restricted environments.
    }
  }, [])

  const hasSpecialists = useMemo(
    () =>
      (agents.data ?? []).some(
        (item) => item.id !== 'intelligence-hub' && !isGovernanceAgentId(item.id),
      ),
    [agents.data],
  )
  const showFirstAgentOnboarding =
    !agents.isLoading && !agents.isError && !hasSpecialists && !onboardingDismissed

  const handleSlashCommand = useCallback(
    (commandId: SlashCommandId, rawArg: string) => {
      const arg = rawArg.trim()
      setError('')
      switch (commandId) {
        case 'create':
          openAgentCreator(arg || undefined)
          return
        case 'agents': {
          if (arg) {
            const needle = arg.toLowerCase()
            const all = agents.data ?? []
            const exact =
              all.find((item) => item.id.toLowerCase() === needle) ??
              all.find((item) => agentTitle(item).toLowerCase() === needle) ??
              all.find(
                (item) =>
                  item.id.toLowerCase().includes(needle) ||
                  agentTitle(item).toLowerCase().includes(needle) ||
                  item.roleName.toLowerCase().includes(needle),
              )
            if (exact) {
              openAgent(exact.id)
              return
            }
            setError(`未找到匹配「${arg}」的智能体，已打开列表`)
          }
          setAgentListOpen(true)
          return
        }
        case 'model':
          composerRef.current?.openEngineModal()
          return
        case 'new':
          if (arg) {
            void createWindow(arg)
          } else {
            openCreateDialog()
          }
          return
        case 'device': {
          if (!arg) {
            void navigate({ to: '/settings', search: { tab: 'devices' } })
            return
          }
          if (!selected) return
          if (selected.id === 'intelligence-hub') {
            setError('智能中枢默认运行在本机')
            return
          }
          const lower = arg.toLowerCase()
          const nextTarget = lower === 'server' || lower === 'local' || lower === '本机' ? '' : arg
          if (nextTarget) {
            const matched = (hands.data ?? []).find(
              (client) =>
                isRemotePeerClient(client) &&
                (client.id.toLowerCase() === lower ||
                  client.name.toLowerCase().includes(lower) ||
                  client.id.toLowerCase().includes(lower)),
            )
            if (!matched) {
              setError(`未找到在线对等设备「${arg}」`)
              return
            }
            void saveAgentEmpowerment(selected.id, { device_id: matched.id })
              .then((next) => {
                refreshAgent(next)
                void queryClient.invalidateQueries({ queryKey: ['agents'] })
                void queryClient.invalidateQueries({ queryKey: ['clients'] })
              })
              .catch((caught: unknown) => {
                setError(caught instanceof Error ? caught.message : '绑定设备没有保存')
              })
            return
          }
          void saveAgentEmpowerment(selected.id, { device_id: '' })
            .then((next) => {
              refreshAgent(next)
              void queryClient.invalidateQueries({ queryKey: ['agents'] })
              void queryClient.invalidateQueries({ queryKey: ['clients'] })
            })
            .catch((caught: unknown) => {
              setError(caught instanceof Error ? caught.message : '绑定设备没有保存')
            })
          return
        }
        case 'mode': {
          const lower = arg.toLowerCase()
          const resolved: SecurityPermissionMode | null =
            lower === 'read_only' || lower === 'readonly' || lower === 'ro'
              ? 'read_only'
              : lower === 'workspace_write' || lower === 'write'
                ? 'workspace_write'
                : lower === 'danger_full_access' || lower === 'full' || lower === 'auto'
                  ? 'danger_full_access'
                  : null
          if (!resolved) {
            setError(
              `当前权限模式：${securityModeLabel(securityMode)}（可选：/mode read_only | workspace_write | danger_full_access）`,
            )
            return
          }
          void updateSecurityPolicy({ mode: resolved })
            .then((snapshot) => {
              queryClient.setQueryData(['security-policy'], snapshot)
              void queryClient.invalidateQueries({ queryKey: ['config-center'] })
            })
            .catch((caught: unknown) => {
              setError(caught instanceof Error ? caught.message : '权限模式没有切换成功')
            })
          return
        }
        case 'steer': {
          if (!arg) {
            setError('用法：/steer <纠偏指令>（将在运行中注入，不打断当前任务）')
            return
          }
          if (activeAcpAgent && sessionId !== 'auto:coordinator') {
            setError('ACP 外部引擎暂不支持运行中插队纠偏，可直接排队或停止后重发')
            return
          }
          if (!busyRef.current) {
            void submitRef.current(arg)
            return
          }
          void steerRef.current(arg)
          return
        }
        case 'worktree':
          setChangesSection('worktrees')
          openWorkbenchTab('changes')
          return
        case 'rewind':
          setChangesSection('checkpoints')
          openWorkbenchTab('changes')
          return
        case 'stop':
          void stop()
          return
        case 'contacts':
          void navigate({ to: '/contacts', search: { agent: '' } })
          return
        case 'plugins':
          void navigate({ to: '/plugins', search: { tab: 'plugins' } })
          return
        case 'palette':
          openCommandMenu()
          return
        case 'settings':
          void navigate({ to: '/settings' })
          return
        case 'help':
          setSlashHelpOpen(true)
          return
      }
    },
    [
      activeAcpAgent,
      agents.data,
      createWindow,
      hands.data,
      navigate,
      openAgent,
      openAgentCreator,
      openWorkbenchTab,
      queryClient,
      refreshAgent,
      securityMode,
      selected,
      sessionId,
      stop,
    ],
  )

  return (
    <main ref={messagesMainRef} className="flex h-full bg-background text-foreground">
      {!isStandalone && (
      <aside
        ref={rosterAsideRef}
        style={isMobile ? undefined : { width: rosterWidth }}
        className={
          isMobile
            ? `${agentId ? 'hidden' : 'flex'} h-full min-h-0 w-full shrink-0 flex-col bg-background`
            : `${rosterOpen ? 'flex' : 'hidden'} relative h-full min-h-0 min-w-[240px] max-w-[50%] shrink-0 flex-col border-e border-sidebar-border bg-sidebar`
        }
      >
        <PhoneBar
          navigation={<SidebarTrigger />}
          title="消息"
          actions={
            <div className="flex items-center gap-1.5">
              <span className="text-xs text-muted-foreground tabular-nums">
                {agents.data ? `${agents.data.length} 人` : ''}
              </span>
              <button
                type="button"
                aria-label="创建智能体"
                title="创建智能体"
                className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                onClick={() => openAgentCreator()}
              >
                <Plus size={15} strokeWidth={1.6} />
              </button>
            </div>
          }
        />
        <div className="hidden h-11 shrink-0 items-center justify-between gap-2 border-b border-border px-3.5 md:flex">
          <div className="flex min-w-0 items-baseline gap-1.5">
            <h1 className="whitespace-nowrap text-[14px] font-medium text-foreground">消息</h1>
            {agents.data ? (
              <span className="text-xs tabular-nums text-muted-foreground">{agents.data.length}</span>
            ) : null}
          </div>
          <div className="flex shrink-0 items-center gap-0.5">
            <button
              type="button"
              aria-label="创建智能体"
              title="创建智能体 (/create)"
              className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              onClick={() => openAgentCreator()}
            >
              <Plus size={15} strokeWidth={1.6} />
            </button>
            <button
              type="button"
              aria-label="收起消息列表"
              title="收起消息列表"
              className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              onClick={() => writeRosterOpen(false, setRosterOpen)}
            >
              <PanelLeftClose size={15} strokeWidth={1.5} />
            </button>
          </div>
        </div>
        <div className="shrink-0 space-y-2 border-b border-border/60 px-2.5 py-2.5">
          <label className="flex h-8 items-center rounded-xl border border-border/70 bg-background/80 px-2.5 shadow-[0_1px_2px_rgba(0,0,0,0.025)] transition-all focus-within:border-[var(--list-selected-border)] focus-within:bg-background focus-within:ring-2 focus-within:ring-[var(--brand)]/10 dark:bg-card/60 dark:shadow-none md:h-7.5">
            <Search size={13.5} strokeWidth={1.6} className="me-1.5 shrink-0 text-muted-foreground" />
            <input
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder="搜索"
              className="w-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground outline-none"
            />
          </label>
          <div className="flex flex-wrap items-center gap-1" role="tablist" aria-label="消息标签过滤">
            {(
              [
                { id: 'all', label: '全部' },
                {
                  id: 'active',
                  label: activeRosterCount > 0 ? `活跃 ${activeRosterCount}` : '活跃',
                },
                { id: 'agents', label: '智能体' },
                { id: 'groups', label: '群聊' },
                { id: 'system', label: '系统' },
              ] as const
            ).map((pill) => {
              const active = rosterFilter === pill.id
              return (
                <button
                  key={pill.id}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  onClick={() => setRosterFilter(pill.id)}
                  className={`inline-flex h-6 items-center gap-1 rounded-full px-2.5 text-[11px] font-medium transition-all ${
                    active
                      ? 'bg-[var(--list-selected)] text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.04)] ring-1 ring-[var(--list-selected-border)] dark:shadow-none'
                      : 'text-muted-foreground hover:bg-muted/80 hover:text-foreground'
                  }`}
                >
                  {pill.id === 'active' && activeRosterCount > 0 && (
                    <span
                      className={`size-1.5 rounded-full ${active ? 'bg-emerald-500 dark:bg-emerald-400' : 'bg-status-running'}`}
                    />
                  )}
                  <span>{pill.label}</span>
                </button>
              )
            })}
          </div>
          {rosterFilter === 'groups' && (
            <div className="flex flex-wrap items-center gap-1 pt-0.5">
              <button
                type="button"
                onClick={() => openGroupCreator('local_chat')}
                className="inline-flex h-6 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] text-foreground transition-colors hover:bg-muted"
              >
                <Plus size={11} />
                <span>本地群</span>
              </button>
              <button
                type="button"
                onClick={() => openGroupCreator('mesh_e2ee')}
                className="inline-flex h-6 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] text-foreground transition-colors hover:bg-muted"
              >
                <Plus size={11} />
                <span>加密群</span>
              </button>
              <button
                type="button"
                onClick={() => setGroupJoinOpen(true)}
                className="inline-flex h-6 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              >
                <UserPlus size={11} />
                <span>加入</span>
              </button>
            </div>
          )}
        </div>
        <div
          className="min-h-0 flex-1 space-y-1 overflow-y-auto p-2 pb-[calc(env(safe-area-inset-bottom)+4.75rem)] md:pb-2"
          onContextMenu={(event) => {
            event.preventDefault()
            setRosterMenu({ kind: 'background', x: event.clientX, y: event.clientY })
          }}
        >
          {(() => {
            const qLower = query.trim().toLowerCase()
            const allGroups = groupsQuery.data?.groups ?? []
            const groupAvatars = groupsQuery.data?.groupAvatars ?? {}
            const readSeqs = groupsQuery.data?.readSeqs ?? {}
            const e2eeSet = new Set(groupsQuery.data?.e2eeGroups ?? [])
            const pinnedSet = new Set(groupsQuery.data?.pinnedGroups ?? [])
            const mutedSet = new Set(groupsQuery.data?.mutedGroups ?? [])
            const previewsMap = previews.data ?? {}

            const renderNoticeRow = () => {
              const isMenuTarget = rosterMenu?.kind === 'notices'
              return (
              <button
                key="__service_notices__"
                type="button"
                className={`flex w-full items-center gap-3 rounded-xl px-2.5 py-2.5 text-left transition-all duration-150 ${
                  isMenuTarget
                    ? 'bg-sidebar-hover ring-1 ring-brand/50'
                    : isServiceNotices
                      ? 'bg-[var(--list-selected)] shadow-[0_1px_3px_rgba(0,0,0,0.04)] ring-1 ring-[var(--list-selected-border)] dark:shadow-none'
                      : 'hover:bg-sidebar-hover/85'
                }`}
                onClick={() => openAgent(SERVICE_NOTICES_ID)}
                onContextMenu={(event) => {
                  event.preventDefault()
                  event.stopPropagation()
                  setRosterMenu({
                    kind: 'notices',
                    unread: noticeUnread,
                    x: event.clientX,
                    y: event.clientY,
                  })
                }}
              >
                <span className="relative shrink-0">
                  <span
                    className={`inline-flex size-10 items-center justify-center rounded-xl border ${
                      noticeUnread > 0 && latestNotice?.level === 'error'
                        ? 'border-destructive/30 bg-destructive/12 text-destructive'
                        : noticeUnread > 0
                          ? 'border-amber-500/30 bg-amber-500/12 text-amber-600 dark:text-amber-400'
                          : 'border-border bg-muted text-muted-foreground'
                    }`}
                  >
                    <Bell size={18} strokeWidth={1.7} />
                  </span>
                  {noticeUnread > 0 && (
                    <span className="absolute -end-1 -top-1 inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-destructive px-1 text-[10px] leading-none font-medium text-white tabular-nums">
                      {noticeUnread > 99 ? '99+' : noticeUnread}
                    </span>
                  )}
                </span>
                <span className="min-w-0 flex-1">
                  <span className="flex items-baseline gap-1.5">
                    <span
                      className={`min-w-0 flex-1 truncate text-[13.5px] text-foreground ${
                        isServiceNotices ? 'font-medium' : 'font-normal'
                      }`}
                    >
                      服务通知
                    </span>
                    <span className="shrink-0 rounded bg-muted px-1 py-0.5 text-[9.5px] font-medium leading-none text-muted-foreground">
                      系统
                    </span>
                    {latestNotice?.updatedAt && (
                      <span className="shrink-0 text-[11px] tabular-nums text-[var(--extra-muted)]">
                        {listTime(latestNotice.updatedAt)}
                      </span>
                    )}
                  </span>
                  <span className="mt-0.5 block truncate text-[12px] text-muted-foreground">
                    {latestNotice ? (
                      <>
                        <span
                          className={
                            latestNotice.level === 'error'
                              ? 'text-destructive'
                              : latestNotice.level === 'warning'
                                ? 'text-amber-600 dark:text-amber-400'
                                : ''
                          }
                        >
                          [{latestNotice.level === 'error' ? '错误' : latestNotice.level === 'warning' ? '警告' : '通知'}]
                        </span>{' '}
                        {latestNotice.agentName ? `${latestNotice.agentName} · ` : ''}
                        {latestNotice.title}
                        {latestNotice.count > 1 ? ` (×${latestNotice.count})` : ''}
                      </>
                    ) : (
                      '运行正常 · 暂无异常通知'
                    )}
                  </span>
                </span>
              </button>
              )
            }

            const renderGroupRow = (g: GroupView, kind: GroupKind) => {
              const active = groupChatId === g.id
              const isMenuTarget = rosterMenu?.kind === 'group' && rosterMenu.group.id === g.id
              const readSeq = readSeqs[g.id] ?? 0
              const unread = Math.max(0, g.latest_seq - readSeq)
              const encrypted = e2eeSet.has(g.id)
              const pinned = pinnedSet.has(g.id)
              const muted = mutedSet.has(g.id)
              const hasMention = mentionedGroupIds.has(g.id) && unread > 0 && !active
              const targetLabel = g.is_account_mesh_all
                ? `同账号组网全员自动同步 · ${g.member_count} 设备`
                : kind === 'local_chat'
                  ? `本地 · ${g.description || '离线可用'}`
                  : `${g.member_count} 成员${g.description ? ` · ${g.description}` : ''}`

              return (
                <button
                  key={`group:${g.id}`}
                  type="button"
                  onClick={() => openAgent(makeGroupAgentParam(g.id))}
                  onContextMenu={(event) => {
                    event.preventDefault()
                    event.stopPropagation()
                    setRosterMenu({
                      kind: 'group',
                      group: g,
                      groupKind: kind,
                      pinned,
                      muted,
                      unread,
                      x: event.clientX,
                      y: event.clientY,
                    })
                  }}
                  className={`flex w-full items-center gap-3 rounded-xl px-2.5 py-2.5 text-left transition-all duration-150 ${
                    isMenuTarget
                      ? 'bg-sidebar-hover ring-1 ring-brand/50'
                      : active
                        ? 'bg-[var(--list-selected)] shadow-[0_1px_3px_rgba(0,0,0,0.04)] ring-1 ring-[var(--list-selected-border)] dark:shadow-none'
                        : 'hover:bg-sidebar-hover/85'
                  }`}
                >
                  <span className="relative shrink-0">
                    <GroupAvatar
                      members={groupAvatars[g.id] ?? []}
                      fallbackName={g.name}
                      fallbackSeed={g.id}
                      size={40}
                    />
                    {unread > 0 && !active && (
                      muted && !hasMention ? (
                        <span className="absolute -end-0.5 -top-0.5 size-2 rounded-full bg-muted-foreground/70 ring-2 ring-sidebar" />
                      ) : (
                        <span className="absolute -end-1 -top-1 inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-destructive px-1 text-[10px] leading-none font-medium text-white tabular-nums">
                          {unread > 99 ? '99+' : unread}
                        </span>
                      )
                    )}
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="flex items-center justify-between gap-1.5">
                      <span className="flex min-w-0 items-center gap-1">
                        {pinned && (
                          <Pin
                            size={10.5}
                            className="shrink-0 text-amber-500 dark:text-amber-400"
                          />
                        )}
                        <span
                          className={`truncate text-[13.5px] text-foreground ${
                            active ? 'font-medium' : 'font-normal'
                          }`}
                        >
                          {g.name}
                        </span>
                        <span
                          className={`shrink-0 rounded px-1 py-0.5 text-[9.5px] font-medium leading-none ${
                            g.is_account_mesh_all
                              ? 'bg-brand/12 text-brand dark:bg-brand/18 dark:text-brand-bright'
                              : kind === 'local_chat'
                                ? 'bg-emerald-500/12 text-emerald-600 dark:text-emerald-400'
                                : 'bg-sky-500/12 text-sky-600 dark:text-sky-400'
                          }`}
                        >
                          {g.is_account_mesh_all
                            ? '组网全员'
                            : kind === 'local_chat'
                              ? '本地群'
                              : g.is_default
                                ? '官方群'
                                : '端到端群'}
                        </span>
                        {kind === 'mesh_e2ee' && encrypted && (
                          <Lock
                            size={11}
                            className="shrink-0 text-emerald-600 dark:text-emerald-400"
                          />
                        )}
                        {muted && (
                          <BellOff
                            size={10.5}
                            className="shrink-0 text-muted-foreground/75"
                          />
                        )}
                      </span>
                      {g.updated_at && (
                        <span className="shrink-0 text-[11px] tabular-nums text-[var(--extra-muted)]">
                          {listTime(g.updated_at)}
                        </span>
                      )}
                    </span>
                    <span className="mt-0.5 block truncate text-[12px] text-muted-foreground">
                      {hasMention && (
                        <span className="mr-1 font-medium text-destructive">[有人@我]</span>
                      )}
                      {targetLabel}
                    </span>
                  </span>
                </button>
              )
            }

            const renderAgentRow = (item: Agent) => {
              const title = agentTitle(item)
              const peer = item.deviceId
                ? (hands.data ?? []).find((c) => c.id === item.deviceId)
                : undefined
              const deviceLabel = resolvedDeviceName(item, peer?.name)
              const baseTitle = cleanAgentName(item, peer?.name)
              const deviceOnline = peer?.online ?? false
              const preview = previewsMap[item.id]
              const agentMeta =
                liveBgMeta[`${item.id}:main`] ??
                liveBgMeta[`${item.id}:user:${item.id}`] ??
                Object.entries(liveBgMeta).find(([k]) => k.startsWith(`${item.id}:`))?.[1]
              const avatarActivity = inferAvatarActivity({
                status: item.status,
                toolName: agentMeta?.toolName,
                actionText: agentMeta?.action,
              })
              const isHub = item.id === 'intelligence-hub'
              const isMenuTarget = rosterMenu?.kind === 'agent' && rosterMenu.agent.id === item.id
              return (
                <button
                  key={`agent:${item.id}`}
                  type="button"
                  title={title}
                  className={`flex w-full items-center gap-3 rounded-xl px-2.5 py-2.5 text-left transition-all duration-150 ${
                    isMenuTarget
                      ? 'bg-sidebar-hover ring-1 ring-brand/50'
                      : item.id === agentId
                        ? 'bg-[var(--list-selected)] shadow-[0_1px_3px_rgba(0,0,0,0.04)] ring-1 ring-[var(--list-selected-border)] dark:shadow-none'
                        : isHub
                          ? 'bg-brand/[0.04] ring-1 ring-brand/15 hover:bg-sidebar-hover/85'
                          : 'hover:bg-sidebar-hover/85'
                  }`}
                  onClick={() => openAgent(item.id)}
                  onContextMenu={(event) => {
                    event.preventDefault()
                    event.stopPropagation()
                    setRosterMenu({
                      kind: 'agent',
                      agent: item,
                      title: baseTitle,
                      x: event.clientX,
                      y: event.clientY,
                    })
                  }}
                >
                    <span className="relative shrink-0">
                      <Face
                        name={baseTitle}
                        seed={item.id}
                        motion="lazy"
                        status={item.status}
                        activity={avatarActivity}
                        className="size-10 text-[14px]"
                      />
                      {item.status === 'running' && (
                        <span className="absolute -end-0.5 -bottom-0.5 size-2.5 rounded-full border-2 border-background bg-status-running" />
                      )}
                    </span>
                    <span className="min-w-0 flex-1">
                      <span className="flex items-center justify-between gap-1.5">
                        <span className="flex min-w-0 items-center gap-1">
                          {isHub && (
                            <Pin
                              size={10.5}
                              aria-label="已置顶"
                              className="shrink-0 text-amber-500 dark:text-amber-400"
                            />
                          )}
                          <span
                            className={`truncate text-[13.5px] text-foreground ${
                              item.id === agentId ? 'font-medium' : 'font-normal'
                            }`}
                          >
                            {baseTitle}
                          </span>
                          {isHub ? (
                            <span className="shrink-0 rounded bg-brand/15 px-1 py-0.5 text-[9.5px] font-medium leading-none text-brand-bright">
                              中枢
                            </span>
                          ) : null}
                        </span>
                        {preview?.at && (
                          <span className="shrink-0 text-[11px] tabular-nums text-[var(--extra-muted)]">
                            {listTime(preview.at)}
                          </span>
                        )}
                      </span>
                      {deviceLabel && (
                        <span className="mt-1 flex items-center">
                          <span
                            className={`inline-flex max-w-full items-center gap-1 rounded border px-1.5 py-0.5 text-[10.5px] leading-tight font-medium ${
                              deviceOnline
                                ? 'border-border-accent bg-background/80 text-foreground/90'
                                : 'border-border/70 bg-muted/50 text-muted-foreground'
                            }`}
                          >
                            <span
                              className={`size-1.5 shrink-0 rounded-full ${
                                deviceOnline ? 'bg-emerald-500' : 'bg-muted-foreground/50'
                              }`}
                            />
                            <Laptop size={10} strokeWidth={1.6} className="shrink-0 opacity-80" />
                            <span className="break-all">{deviceLabel}</span>
                            {!deviceOnline && (
                              <span className="shrink-0 text-[9.5px] font-normal text-muted-foreground">
                                离线
                              </span>
                            )}
                          </span>
                        </span>
                      )}
                      <span className="mt-0.5 block truncate text-[12px] text-muted-foreground">
                        {preview?.text || subtitle(item) || '主会话'}
                      </span>
                    </span>
                  </button>
              )
            }

            type FlatEntry = {
              key: string
              rank: number
              updatedAt: string
              render: () => ReactNode
            }
            const entries: FlatEntry[] = []

            const includeNotice =
              showServiceNoticesRow &&
              (rosterFilter === 'all' ||
                rosterFilter === 'system' ||
                (rosterFilter === 'active' && noticeUnread > 0))
            if (includeNotice) {
              entries.push({
                key: '__notice__',
                rank: noticeUnread > 0 ? 90 : 30,
                updatedAt: latestNotice?.updatedAt || '',
                render: renderNoticeRow,
              })
            }

            const filteredGroups = allGroups.filter((g) => {
              const kind = effectiveGroupKind(g)
              if (kind === 'state_machine') return false
              const unread = Math.max(0, g.latest_seq - (readSeqs[g.id] ?? 0))
              if (rosterFilter === 'agents' || rosterFilter === 'system') return false
              if (rosterFilter === 'active' && unread === 0) return false
              if (!qLower) return true
              return (
                g.name.toLowerCase().includes(qLower) ||
                g.id.toLowerCase().includes(qLower) ||
                g.description.toLowerCase().includes(qLower)
              )
            })

            for (const g of filteredGroups) {
              const kind = effectiveGroupKind(g)
              const unread = Math.max(0, g.latest_seq - (readSeqs[g.id] ?? 0))
              const pinned = pinnedSet.has(g.id)
              entries.push({
                key: `group:${g.id}`,
                rank: pinned ? 75 : unread > 0 ? 60 : 35,
                updatedAt: g.updated_at || '',
                render: () => renderGroupRow(g, kind),
              })
            }

            for (const a of displayedAgents) {
              const at = previewsMap[a.id]?.at || a.updatedAt || ''
              const isHub = a.id === 'intelligence-hub'
              entries.push({
                key: `agent:${a.id}`,
                rank: isHub ? 100 : a.status === 'running' ? 80 : 40,
                updatedAt: at,
                render: () => renderAgentRow(a),
              })
            }

            entries.sort((a, b) => {
              if (a.rank !== b.rank) return b.rank - a.rank
              return b.updatedAt.localeCompare(a.updatedAt)
            })

            if (entries.length === 0 && !agents.isLoading && !agents.isError) {
              return (
                <div className="px-2.5 py-6 text-center">
                  <p className="text-xs text-muted-foreground">
                    {rosterFilter === 'active' ? '暂无进行中或未读的会话' : '暂无匹配会话'}
                  </p>
                  {rosterFilter !== 'all' && (
                    <button
                      type="button"
                      onClick={() => setRosterFilter('all')}
                      className="mt-2 inline-flex h-7 items-center rounded-md bg-secondary px-2.5 text-xs font-medium text-foreground transition-colors hover:bg-accent"
                    >
                      查看全部
                    </button>
                  )}
                </div>
              )
            }

            return (
              <>
                {entries.map((entry) => entry.render())}
                {rosterFilter !== 'groups' &&
                  rosterFilter !== 'system' &&
                  (meshAgentsQuery.data?.peers ?? []).some((p) => p.agents.length > 0) && (
                    <div className="mt-2 border-t border-border/60 pt-2">
                      <div className="flex items-center justify-between px-2.5 pb-1">
                        <span className="inline-flex items-center gap-1 text-[10.5px] font-medium text-muted-foreground">
                          <Laptop size={11} />
                          <span>同账号其他设备</span>
                        </span>
                        <button
                          type="button"
                          title="刷新同账号设备智能体"
                          onClick={() => void meshAgentsQuery.refetch()}
                          className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
                        >
                          <RefreshCw
                            size={11}
                            className={meshAgentsQuery.isFetching ? 'animate-spin' : ''}
                          />
                        </button>
                      </div>
                      {(meshAgentsQuery.data?.peers ?? []).map((peer) => {
                        const peerAgents = peer.agents.filter((ra) => {
                          if (rosterFilter === 'active' && !ra.busy) return false
                          if (!qLower) return true
                          return (
                            ra.name.toLowerCase().includes(qLower) ||
                            (ra.nickname || '').toLowerCase().includes(qLower) ||
                            ra.id.toLowerCase().includes(qLower) ||
                            peer.device_name.toLowerCase().includes(qLower)
                          )
                        })
                        if (peerAgents.length === 0) return null
                        return (
                          <div key={peer.node_id} className="mb-1">
                            <div className="flex items-center gap-1.5 px-2.5 py-0.5 text-[10px] text-muted-foreground/80">
                              <span
                                className={`size-1.5 rounded-full ${
                                  peer.node_online ? 'bg-emerald-500' : 'bg-muted-foreground/40'
                                }`}
                              />
                              <span className="truncate">{peer.device_name}</span>
                            </div>
                            {peerAgents.map((ra) => {
                              const param = makeMeshAgentParam(peer.node_id, ra.id)
                              const active = agentId === param
                              const label = ra.nickname?.trim() || ra.name || ra.id
                              return (
                                <button
                                  key={param}
                                  type="button"
                                  onClick={() => openAgent(param, '')}
                                  className={`flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left transition-colors ${
                                    active
                                      ? 'bg-accent text-foreground'
                                      : 'text-foreground/85 hover:bg-accent/60'
                                  }`}
                                >
                                  <span className="relative shrink-0">
                                    <Face
                                      name={label}
                                      seed={`${peer.node_id}:${ra.id}`}
                                      avatarUrl={ra.avatar_url ? apiUrl(ra.avatar_url) : undefined}
                                      className="size-7 text-[11px]"
                                    />
                                    {ra.busy && (
                                      <span className="absolute -end-0.5 -bottom-0.5 size-2 rounded-full border border-background bg-status-running" />
                                    )}
                                  </span>
                                  <span className="min-w-0 flex-1">
                                    <span className="block truncate text-[13px] font-medium">
                                      {label}
                                    </span>
                                    <span className="block truncate text-[11px] text-muted-foreground">
                                      {ra.description || peer.device_name}
                                    </span>
                                  </span>
                                </button>
                              )
                            })}
                          </div>
                        )
                      })}
                    </div>
                  )}
              </>
            )
          })()}
          {agents.isLoading && <p className="px-2.5 py-2 text-sm text-muted-foreground">正在读取…</p>}
          {agents.isError && (
            <p className="px-2.5 py-2 text-sm text-destructive">名单没有读到</p>
          )}
        </div>
        {!isMobile && rosterOpen && (
          <div
            role="separator"
            aria-orientation="vertical"
            aria-label="调整消息列表宽度"
            aria-valuemin={ROSTER_MIN}
            aria-valuemax={ROSTER_MAX}
            aria-valuenow={Math.round(rosterWidth)}
            tabIndex={0}
            title="拖动调整宽度，双击恢复默认"
            className={`absolute inset-y-0 -end-1.5 z-20 w-2 cursor-col-resize touch-none select-none after:absolute after:inset-y-0 after:start-0.5 after:transition-colors focus-visible:outline-none focus-visible:after:w-0.5 focus-visible:after:bg-foreground/50 ${
              resizingRoster
                ? 'after:w-0.5 after:bg-foreground/50'
                : 'after:w-px hover:after:w-0.5 hover:after:bg-foreground/40'
            }`}
            onPointerDown={onRosterResizeDown}
            onDoubleClick={resetRosterWidth}
            onKeyDown={onRosterResizeKey}
          />
        )}
      </aside>
      )}

      {isServiceNotices ? (
        <ServiceNoticesPane
          rosterOpen={rosterOpen}
          onOpenRoster={() => writeRosterOpen(true, setRosterOpen)}
          onBackMobile={() => openAgent('')}
          onJumpToAgent={(id, win) => openAgent(id, win ?? '')}
        />
      ) : isGroupChat ? (
        <GroupChatPane
          groupId={groupChatId}
          group={(groupsQuery.data?.groups ?? []).find((g) => g.id === groupChatId) ?? null}
          selfNodeId={groupsQuery.data?.selfNodeId}
          selfDeviceName={groupsQuery.data?.selfDeviceName}
          rosterOpen={rosterOpen}
          onOpenRoster={() => writeRosterOpen(true, setRosterOpen)}
          onBackMobile={() => openAgent('')}
          onGroupRemoved={() => {
            void groupsQuery.refetch()
            openAgent('')
          }}
        />
      ) : isMeshRemoteChat && meshRemoteTarget ? (
        <MeshRemoteAgentPane
          nodeId={meshRemoteTarget.nodeId}
          agentId={meshRemoteTarget.agentId}
          peer={(meshAgentsQuery.data?.peers ?? []).find(
            (p) => p.node_id === meshRemoteTarget.nodeId,
          )}
          agentCard={(meshAgentsQuery.data?.peers ?? [])
            .find((p) => p.node_id === meshRemoteTarget.nodeId)
            ?.agents.find((a) => a.id === meshRemoteTarget.agentId)}
          rosterOpen={rosterOpen}
          onOpenRoster={() => writeRosterOpen(true, setRosterOpen)}
          onBackMobile={() => openAgent('')}
        />
      ) : chatAgentId ? (
        <section className="flex min-h-0 min-w-0 flex-1 flex-col bg-background">
          <PhoneBar
            navigation={
              <button
                type="button"
                className="inline-flex size-8 items-center justify-center rounded-md hover:bg-accent"
                aria-label={activeFileTab ? '返回聊天' : isStandalone ? '返回指挥台' : '返回名单'}
                onClick={() =>
                  activeFileTab
                    ? isStandalone
                      ? setStandaloneFile(null)
                      : openAgent(agentId, windowId)
                    : isStandalone
                      ? void navigate({ to: '/home', search: {} })
                      : openAgent('')
                }
              >
                <ArrowLeft size={18} strokeWidth={1.5} />
              </button>
            }
            title={
              activeFileTab
                ? tabLabels[activeFileTab.id] || activeFileTab.path
                : selectedBaseName || name || agentId
            }
            subtitle={
              activeFileTab
                ? activeFileTab.path
                : !isMainSession && activeWindow
                  ? windowLabel(chatAgentId, activeWindow)
                  : selectedBoundDevice
                    ? `${selectedBoundDevice} · ${((hands.data ?? []).find((c) => c.id === activeAgentDevice)?.online ?? false) ? '在线' : '离线'}`
                    : selected
                      ? subtitle(selected) || '主会话'
                      : ''
            }
            onTitle={activeFileTab ? undefined : openSwitcher}
            titleLabel="选择其他会话"
            actions={
              <span className="flex items-center">
                <button
                  type="button"
                  className="inline-flex size-8 items-center justify-center"
                  aria-label={`${Math.max(openWindows.length, 1)} 个会话`}
                  aria-haspopup="dialog"
                  onClick={openSwitcher}
                >
                  <span className="inline-flex h-4 min-w-4 items-center justify-center rounded-sm border border-muted-foreground px-0.5 text-[10px] leading-none font-medium text-muted-foreground tabular-nums">
                    {Math.max(openWindows.length, 1)}
                  </span>
                </button>
                <button
                  type="button"
                  className="inline-flex size-8 items-center justify-center rounded-md text-brand-bright hover:bg-accent disabled:opacity-40"
                  aria-label="新建会话"
                  title="新建会话"
                  disabled={creating || !selected}
                  onClick={openCreateDialog}
                >
                  <Plus size={18} strokeWidth={1.75} />
                </button>
                <button
                  type="button"
                  className="inline-flex size-8 items-center justify-center rounded-md md:hidden"
                  aria-label="状态面板"
                  onClick={() => setProcessSheet(true)}
                >
                  <PanelRight size={18} strokeWidth={1.5} />
                </button>
              </span>
            }
          />
          <header className="hidden h-11 shrink-0 items-center gap-2 border-b border-border/70 bg-background px-3 md:flex">
            {!isStandalone && !rosterOpen && (
              <>
                <button
                  type="button"
                  aria-label="展开消息列表"
                  title="展开消息列表"
                  className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  onClick={() => writeRosterOpen(true, setRosterOpen)}
                >
                  <PanelLeft size={15} strokeWidth={1.5} />
                </button>
                <Separator orientation="vertical" className="h-4" />
              </>
            )}
            {activeAgentDevice && (() => {
              const boundPeer = (hands.data ?? []).find((c) => c.id === activeAgentDevice)
              const peerLabel = selectedBoundDevice || boundPeer?.name || activeAgentDevice
              const online = boundPeer?.online ?? false
              return (
                <>
                  <button
                    type="button"
                    title={`绑定设备：${peerLabel}（${online ? '在线' : '离线'}）· 点击查看智能体配置`}
                    onClick={() => void navigate({ to: '/contacts', search: { agent: agentId } })}
                    className={`inline-flex h-6 shrink-0 items-center gap-1.5 rounded-md border px-2 text-[11.5px] font-medium transition-colors ${
                      online
                        ? 'border-border-accent bg-muted/60 text-foreground hover:bg-muted'
                        : 'border-border bg-muted/40 text-muted-foreground hover:bg-muted hover:text-foreground'
                    }`}
                  >
                    <span
                      className={`size-1.5 shrink-0 rounded-full ${online ? 'bg-emerald-500' : 'bg-muted-foreground/50'}`}
                    />
                    <Laptop size={11.5} strokeWidth={1.6} className="shrink-0 opacity-80" />
                    <span className="whitespace-nowrap">{peerLabel}</span>
                    {!online && (
                      <span className="text-[10px] font-normal text-muted-foreground">离线</span>
                    )}
                  </button>
                  <Separator orientation="vertical" className="h-4" />
                </>
              )
            })()}
            {(() => {
              const regularWindows = openWindows.filter((item) => !isLegacyTriadSessionId(item.id))
              const { tabs, archivedList, activeArchivedWindow } = buildFlatWindowTabs(
                regularWindows,
                archivedWindows,
                sessionId,
                agentId,
              )

              const mainSessionLabel = selectedBaseName || name || '主会话'
              const archivedSlotActive = !activeFileTab && Boolean(activeArchivedWindow)
              const tabNeedle = desktopTabsQuery.trim().toLowerCase()
              const matchesChildNeedle = (item: { id: string; title: string }) => {
                if (!tabNeedle) return true
                const title = item.title || '会话'
                return (
                  title.toLowerCase().includes(tabNeedle) ||
                  item.id.toLowerCase().includes(tabNeedle)
                )
              }

              const openAnchoredMenu = (
                kind: 'children' | 'archived',
                el: HTMLElement,
                parentId?: string,
              ) => {
                const isSame =
                  kind === 'archived'
                    ? desktopTabsMenu?.kind === 'archived'
                    : desktopTabsMenu?.kind === 'children' && desktopTabsMenu.parentId === parentId
                if (isSame) {
                  setDesktopTabsMenu(null)
                  setDesktopTabsQuery('')
                  return
                }
                const anchor = el.closest('[data-tab-anchor]') ?? el
                const rect = anchor.getBoundingClientRect()
                const top = Math.round(rect.bottom + 6)
                const left = Math.max(8, Math.min(Math.round(rect.left), window.innerWidth - 348))
                setDesktopTabsQuery('')
                setDesktopTabsMenu(
                  kind === 'archived'
                    ? { kind: 'archived', top, left }
                    : { kind: 'children', parentId: parentId ?? '', top, left },
                )
              }

              const headerGroupAvatars = groupsQuery.data?.groupAvatars ?? {}
              const resolveGroupWindowMembers = (winId: string) =>
                winId.startsWith('group-') ? headerGroupAvatars[winId.slice(6)] ?? [] : []

              const activeArchivedCompact = activeArchivedWindow
                ? formatCompactSessionLabel(
                    activeArchivedWindow.title || activeArchivedWindow.id,
                    false,
                  )
                : null
              const filteredArchived = archivedList.filter(matchesChildNeedle)
              const activeChildrenTab =
                desktopTabsMenu?.kind === 'children'
                  ? (tabs.find((t) => t.window.id === desktopTabsMenu.parentId) ?? null)
                  : null
              const filteredChildren = activeChildrenTab
                ? activeChildrenTab.children.filter((entry) => matchesChildNeedle(entry.item))
                : []

              return (
                <div
                  ref={desktopTabsMenuRef}
                  className="flex min-w-0 flex-1 items-center gap-1"
                >
                  {/* 顶部平铺标题栏：所有顶层打开窗口横向平铺，子窗口折叠在其父窗口下 */}
                  <div
                    ref={tabsRef}
                    onWheel={(event) => {
                      const el = event.currentTarget
                      if (el.scrollWidth <= el.clientWidth) return
                      if (Math.abs(event.deltaY) > Math.abs(event.deltaX)) {
                        el.scrollLeft += event.deltaY
                      }
                    }}
                    onScroll={() => {
                      if (desktopTabsMenu?.kind === 'children') {
                        setDesktopTabsMenu(null)
                        setDesktopTabsQuery('')
                      }
                    }}
                    className="cap-scroll flex min-w-0 flex-1 items-center gap-1 overflow-x-auto pr-1"
                  >
                    {tabs.map((tab) => {
                      const win = tab.window
                      const isMain = tab.isMain
                      const isBackBrain = tab.isBackBrain
                      const isGroup = !isMain && !isBackBrain && isGroupChatWindow(win, agentId)
                      const isSystem =
                        !isMain && !isBackBrain && !isGroup && isSystemCreatedWindow(win, agentId)
                      const isParentActive =
                        !activeFileTab &&
                        (win.id === sessionId ||
                          (isMain && (sessionId === 'main' || sessionId === `user:${agentId}`)))
                      const parentCompact = isMain
                        ? { text: mainSessionLabel, full: mainSessionLabel }
                        : formatCompactSessionLabel(win.title || win.id, false)
                      const activeChildCompact = tab.activeChild
                        ? formatCompactSessionLabel(
                            tab.activeChild.item.title || tab.activeChild.item.id,
                            false,
                          )
                        : null
                      const groupMembers = isGroup ? resolveGroupWindowMembers(win.id) : []
                      const closable = !isMain && !isHubMindWindow(win)
                      const isMenuOpen =
                        desktopTabsMenu?.kind === 'children' &&
                        desktopTabsMenu.parentId === win.id

                      const renderLeadingIcon = (spinning: boolean, activeTone: boolean) => {
                        if (spinning) {
                          return (
                            <Loader2
                              size={12}
                              strokeWidth={1.6}
                              className="size-3 shrink-0 animate-spin text-status-running"
                              aria-label="运行中"
                            />
                          )
                        }
                        if (isGroup) {
                          if (groupMembers.length > 0) {
                            return (
                              <GroupAvatar
                                members={groupMembers}
                                fallbackName={parentCompact.text}
                                fallbackSeed={win.id}
                                size={15}
                              />
                            )
                          }
                          return (
                            <Users
                              size={12}
                              strokeWidth={1.6}
                              className={
                                activeTone
                                  ? 'shrink-0 text-emerald-600 opacity-90 dark:text-emerald-400'
                                  : 'shrink-0 text-emerald-600/80 dark:text-emerald-400/80'
                              }
                            />
                          )
                        }
                        if (isBackBrain) {
                          return <Brain size={12} strokeWidth={1.6} className="shrink-0 opacity-80" />
                        }
                        if (isSystem) {
                          return (
                            <Layers size={11.5} strokeWidth={1.6} className="shrink-0 opacity-75" />
                          )
                        }
                        if (isMain && isStandalone) {
                          return (
                            <Face
                              name={mainSessionLabel}
                              seed={agentId}
                              className="size-[16px] shrink-0 text-[8.5px]"
                            />
                          )
                        }
                        if (!isMain) {
                          return (
                            <MessageSquare
                              size={12}
                              strokeWidth={1.6}
                              className="shrink-0 opacity-75"
                            />
                          )
                        }
                        return null
                      }

                      if (tab.children.length === 0) {
                        return (
                          <div
                            key={win.id}
                            className={`group inline-flex h-7 max-w-[216px] flex-none items-center rounded-md text-[12.5px] transition-colors ${
                              isParentActive
                                ? isGroup
                                  ? 'border border-emerald-500/40 bg-emerald-500/10 font-medium text-foreground'
                                  : 'bg-[var(--list-selected)] font-medium text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.03)] ring-1 ring-[var(--list-selected-border)] dark:shadow-none'
                                : 'font-normal text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                            }`}
                          >
                            <button
                              type="button"
                              data-session={win.id}
                              title={parentCompact.full}
                              onClick={() => {
                                openAgent(agentId, isMain ? '' : win.id)
                                setDesktopTabsMenu(null)
                                setDesktopTabsQuery('')
                              }}
                              className={`inline-flex h-full min-w-0 items-center gap-1.5 ps-2 ${
                                closable ? 'pe-1' : 'pe-2'
                              }`}
                            >
                              {renderLeadingIcon(win.status === 'running', isParentActive)}
                              {parentCompact.badge ? (
                                <span
                                  className={`shrink-0 text-[10.5px] font-medium ${
                                    isGroup
                                      ? 'text-emerald-700 dark:text-emerald-300'
                                      : 'rounded bg-muted px-1 font-mono text-muted-foreground'
                                  }`}
                                >
                                  {parentCompact.badge}
                                </span>
                              ) : null}
                              <span className="min-w-0 truncate">{parentCompact.text}</span>
                            </button>
                            {closable && closing !== win.id && (
                              <button
                                type="button"
                                aria-label={`关闭 ${parentCompact.full}`}
                                onClick={(event) => {
                                  event.stopPropagation()
                                  setClosing(win.id)
                                }}
                                className={`me-1 inline-flex size-4 shrink-0 items-center justify-center rounded-sm text-muted-foreground/75 transition-opacity hover:bg-muted hover:text-foreground ${
                                  isParentActive ? 'opacity-100' : 'opacity-0 group-hover:opacity-100'
                                }`}
                              >
                                <X size={11} strokeWidth={1.5} />
                              </button>
                            )}
                            {closable && closing === win.id && (
                              <button
                                type="button"
                                onClick={(event) => {
                                  event.stopPropagation()
                                  confirmCloseWindow(win.id)
                                }}
                                className="me-1 shrink-0 rounded px-1 py-0.5 text-[10.5px] font-medium text-destructive hover:bg-destructive/10"
                              >
                                确认关闭
                              </button>
                            )}
                          </div>
                        )
                      }

                      return (
                        <div
                          key={win.id}
                          data-tab-anchor
                          className={`inline-flex h-7 flex-none items-center rounded-md text-[12.5px] transition-colors ${
                            isParentActive
                              ? isGroup
                                ? 'border border-emerald-500/40 bg-emerald-500/10 font-medium text-foreground'
                                : 'bg-[var(--list-selected)] font-medium text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.03)] ring-1 ring-[var(--list-selected-border)] dark:shadow-none'
                              : tab.activeChild
                                ? 'bg-muted/40 text-foreground'
                                : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                          }`}
                        >
                          <button
                            type="button"
                            data-session={win.id}
                            title={
                              tab.activeChild
                                ? `返回 ${parentCompact.full}`
                                : `${parentCompact.full}（含 ${tab.children.length} 个子窗口）`
                            }
                            onClick={() => {
                              openAgent(agentId, isMain ? '' : win.id)
                              setDesktopTabsMenu(null)
                              setDesktopTabsQuery('')
                            }}
                            className={`inline-flex h-full max-w-[160px] min-w-0 items-center gap-1.5 rounded-s-md ps-2 pe-1 ${
                              isParentActive ? 'font-medium text-foreground' : 'font-normal'
                            }`}
                          >
                            {renderLeadingIcon(win.status === 'running', isParentActive)}
                            {parentCompact.badge ? (
                              <span
                                className={`shrink-0 text-[10.5px] font-medium ${
                                  isGroup
                                    ? 'text-emerald-700 dark:text-emerald-300'
                                    : 'font-mono text-muted-foreground'
                                }`}
                              >
                                {parentCompact.badge}
                              </span>
                            ) : null}
                            <span className="min-w-0 truncate">{parentCompact.text}</span>
                          </button>

                          {tab.activeChild && activeChildCompact ? (
                            <button
                              type="button"
                              data-session={tab.activeChild.item.id}
                              aria-label={`${parentCompact.text}的子窗口`}
                              aria-expanded={isMenuOpen}
                              aria-haspopup="menu"
                              title={`${parentCompact.full} › ${activeChildCompact.full}\n点击切换 ${parentCompact.text} 的子窗口 (${tab.children.length})`}
                              onClick={(event) =>
                                openAnchoredMenu('children', event.currentTarget, win.id)
                              }
                              className="inline-flex h-full max-w-[184px] items-center gap-1 rounded-e-md border border-brand/35 bg-brand/10 px-1.5 text-[12px] font-medium text-foreground transition-colors hover:bg-brand/15"
                            >
                              <ChevronRight size={10.5} className="shrink-0 opacity-60" />
                              {tab.activeChild.item.status === 'running' ? (
                                <Loader2
                                  size={11.5}
                                  strokeWidth={1.6}
                                  className="size-3 shrink-0 animate-spin text-status-running"
                                  aria-label="运行中"
                                />
                              ) : (
                                <GitBranch size={11} strokeWidth={1.6} className="shrink-0 opacity-80" />
                              )}
                              {activeChildCompact.badge ? (
                                <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
                                  {activeChildCompact.badge}
                                </span>
                              ) : null}
                              <span className="min-w-0 truncate">{activeChildCompact.text}</span>
                              <span className="shrink-0 rounded bg-background/80 px-1 text-[10px] tabular-nums text-muted-foreground">
                                {tab.children.length}
                              </span>
                              <ChevronDown size={11} className="shrink-0 opacity-70" />
                            </button>
                          ) : (
                            <button
                              type="button"
                              aria-label={`${parentCompact.text}的子窗口`}
                              aria-expanded={isMenuOpen}
                              aria-haspopup="menu"
                              title={`展开 ${parentCompact.text} 的子窗口 (${tab.children.length})`}
                              onClick={(event) =>
                                openAnchoredMenu('children', event.currentTarget, win.id)
                              }
                              className="inline-flex h-full shrink-0 items-center gap-1 rounded-e-md px-1.5 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                            >
                              {tab.runningChildCount > 0 && win.status !== 'running' && (
                                <Loader2
                                  size={10.5}
                                  strokeWidth={1.8}
                                  className="size-2.5 shrink-0 animate-spin text-status-running"
                                  aria-label="子窗口运行中"
                                />
                              )}
                              <span className="rounded bg-muted px-1 text-[10px] tabular-nums text-muted-foreground">
                                {tab.children.length}
                              </span>
                              <ChevronDown size={11} className="opacity-75" />
                            </button>
                          )}
                        </div>
                      )
                    })}

                    {/* 打开的工作区文件标签（若有） */}
                    {agentFileTabs.length > 0 && (
                      <>
                        <Separator orientation="vertical" className="mx-0.5 h-3.5 shrink-0" />
                        {agentFileTabs.map((tab) => {
                          const active = activeFileTab?.id === tab.id
                          const label = tabLabels[tab.id] || tab.path
                          return (
                            <div
                              key={tab.id}
                              className={`group inline-flex h-7 max-w-[180px] flex-none items-center rounded-md font-mono text-[12px] transition-colors ${
                                active
                                  ? 'bg-muted font-medium text-foreground ring-1 ring-border/70'
                                  : 'font-normal text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                              }`}
                            >
                              <button
                                type="button"
                                data-file-tab={tab.id}
                                title={tab.path}
                                className="inline-flex h-full min-w-0 items-center gap-1.5 ps-2 pe-1"
                                onClick={() => {
                                  if (isStandalone) {
                                    setStandaloneFile({
                                      path: tab.path,
                                      ...(tab.lineStart ? { line: tab.lineStart } : {}),
                                    })
                                  } else {
                                    void navigate({
                                      to: '/',
                                      search: {
                                        agent: agentId,
                                        window: windowId,
                                        file: tab.path,
                                        ...(tab.lineStart ? { line: tab.lineStart } : {}),
                                      },
                                    })
                                  }
                                }}
                                onAuxClick={(event) => {
                                  if (event.button === 1) {
                                    event.preventDefault()
                                    closeFileTab(tab.id)
                                  }
                                }}
                              >
                                <SubtleFileIcon
                                  target={{
                                    isDirectory: tab.kind === 'directory',
                                    displayBase: label,
                                  }}
                                  className="size-3.5 shrink-0 text-muted-foreground"
                                />
                                <span className="min-w-0 truncate">{label}</span>
                              </button>
                              <button
                                type="button"
                                aria-label={`关闭 ${label}`}
                                className={`me-1 inline-flex size-4 shrink-0 items-center justify-center rounded-sm text-muted-foreground/75 transition-opacity hover:bg-muted hover:text-foreground ${
                                  active ? 'opacity-100' : 'opacity-0 group-hover:opacity-100'
                                }`}
                                onClick={(event) => {
                                  event.stopPropagation()
                                  closeFileTab(tab.id)
                                }}
                              >
                                <X size={11} strokeWidth={1.5} />
                              </button>
                            </div>
                          )
                        })}
                      </>
                    )}
                  </div>

                  {/* 归档窗口（固定在右侧；无归档时不渲染） */}
                  {archivedList.length > 0 && (
                    <div data-tab-anchor className="relative flex shrink-0 items-center">
                      {archivedSlotActive && activeArchivedWindow && activeArchivedCompact ? (
                        <button
                          type="button"
                          data-session={activeArchivedWindow.id}
                          aria-label="归档窗口"
                          aria-expanded={desktopTabsMenu?.kind === 'archived'}
                          aria-haspopup="menu"
                          title={`归档窗口：${activeArchivedCompact.full}`}
                          onClick={(event) => openAnchoredMenu('archived', event.currentTarget)}
                          className="inline-flex h-7 max-w-[200px] items-center gap-1.5 rounded-md border border-amber-500/40 bg-amber-500/10 px-2 text-[12.5px] font-medium text-foreground transition-colors"
                        >
                          <Archive
                            size={12}
                            strokeWidth={1.6}
                            className="shrink-0 text-amber-600 opacity-85 dark:text-amber-400"
                          />
                          <span className="shrink-0 text-[10.5px] font-medium text-amber-700 dark:text-amber-300">
                            归档
                          </span>
                          {activeArchivedCompact.badge ? (
                            <span className="shrink-0 font-mono text-[10.5px] text-muted-foreground">
                              {activeArchivedCompact.badge}
                            </span>
                          ) : null}
                          <span className="min-w-0 truncate">{activeArchivedCompact.text}</span>
                          {archivedList.length > 1 && (
                            <span className="shrink-0 rounded bg-background/80 px-1 text-[10px] tabular-nums text-muted-foreground">
                              {archivedList.length}
                            </span>
                          )}
                          <ChevronDown size={11.5} className="shrink-0 opacity-70" />
                        </button>
                      ) : (
                        <button
                          type="button"
                          aria-label="归档窗口"
                          aria-expanded={desktopTabsMenu?.kind === 'archived'}
                          aria-haspopup="menu"
                          title={`归档窗口 (${archivedList.length})`}
                          onClick={(event) => openAnchoredMenu('archived', event.currentTarget)}
                          className="inline-flex h-7 items-center gap-1.5 rounded-md px-2 text-[12.5px] font-normal text-muted-foreground transition-colors hover:bg-muted/60 hover:text-foreground"
                        >
                          <Archive
                            size={12}
                            strokeWidth={1.6}
                            className="shrink-0 text-amber-600/80 dark:text-amber-400/80"
                          />
                          <span className="whitespace-nowrap text-amber-700/85 dark:text-amber-300/85">
                            归档
                          </span>
                          <span className="shrink-0 rounded bg-muted px-1 text-[10px] tabular-nums text-muted-foreground">
                            {archivedList.length}
                          </span>
                          <ChevronDown size={11.5} className="shrink-0 opacity-75" />
                        </button>
                      )}
                    </div>
                  )}

                  <button
                    type="button"
                    className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-40"
                    aria-label="新建会话"
                    title="新建会话"
                    disabled={creating || !selected}
                    onClick={openCreateDialog}
                  >
                    <Plus size={14} strokeWidth={1.5} />
                  </button>

                  {/* 浮层菜单（fixed 定位避免被横向滚动容器裁剪） */}
                  {desktopTabsMenu?.kind === 'children' && activeChildrenTab && (
                    <div
                      role="menu"
                      aria-label="子窗口列表"
                      data-native-overlay="menu"
                      onContextMenu={(event) => {
                        if (!(event.target instanceof Element && event.target.closest('input'))) {
                          event.preventDefault()
                        }
                      }}
                      style={{ top: desktopTabsMenu.top, left: desktopTabsMenu.left }}
                      className="fixed z-50 flex max-h-[65vh] w-84 max-w-[calc(100vw-1rem)] flex-col rounded-xl border border-border-accent bg-popover p-1.5 shadow-[var(--shadow-popover)]"
                    >
                      {(() => {
                        const parentWin = activeChildrenTab.window
                        const parentIsMain = activeChildrenTab.isMain
                        const parentTitle = parentIsMain
                          ? mainSessionLabel
                          : formatCompactSessionLabel(parentWin.title || parentWin.id, false).text
                        const parentClosable = !parentIsMain && !isHubMindWindow(parentWin)
                        const idleClosableChildIds = activeChildrenTab.children
                          .map((entry) => entry.item)
                          .filter(
                            (child) =>
                              child.status !== 'running' &&
                              !isHubMindWindow(child) &&
                              child.id !== `user:${agentId}`,
                          )
                          .map((child) => child.id)
                        const bulkCloseKey = `__idle_children__:${parentWin.id}`
                        return (
                          <div className="mb-1 flex items-center justify-between gap-2 px-2 py-1 text-[11px] font-medium text-muted-foreground">
                            <span className="min-w-0 truncate">
                              {parentTitle} · 子窗口（{activeChildrenTab.children.length}）
                            </span>
                            <div className="flex shrink-0 items-center gap-2">
                              {activeChildrenTab.runningChildCount > 0 && (
                                <span className="text-status-running">
                                  {activeChildrenTab.runningChildCount} 运行中
                                </span>
                              )}
                              {idleClosableChildIds.length >= 2 && closing !== bulkCloseKey && (
                                <button
                                  type="button"
                                  aria-label={`清理 ${parentTitle} 的空闲子窗口`}
                                  onClick={() => setClosing(bulkCloseKey)}
                                  className="rounded px-1 py-0.5 text-[10.5px] text-muted-foreground hover:bg-muted hover:text-foreground"
                                >
                                  清理空闲 ({idleClosableChildIds.length})
                                </button>
                              )}
                              {idleClosableChildIds.length >= 2 && closing === bulkCloseKey && (
                                <button
                                  type="button"
                                  onClick={() => closeIdleChildWindows(idleClosableChildIds)}
                                  className="rounded px-1 py-0.5 text-[10.5px] font-medium text-destructive hover:bg-destructive/10"
                                >
                                  确认清理
                                </button>
                              )}
                              {parentClosable && closing !== parentWin.id && (
                                <button
                                  type="button"
                                  aria-label={`关闭 ${parentTitle}`}
                                  onClick={() => setClosing(parentWin.id)}
                                  className="rounded px-1 py-0.5 text-[10.5px] text-muted-foreground hover:bg-muted hover:text-foreground"
                                >
                                  关闭父窗
                                </button>
                              )}
                              {parentClosable && closing === parentWin.id && (
                                <button
                                  type="button"
                                  onClick={() => confirmCloseWindow(parentWin.id)}
                                  className="rounded px-1 py-0.5 text-[10.5px] font-medium text-destructive hover:bg-destructive/10"
                                >
                                  确认关闭
                                </button>
                              )}
                            </div>
                          </div>
                        )
                      })()}
                      {activeChildrenTab.children.length >= 6 && (
                        <label className="mb-1.5 flex h-7 shrink-0 items-center rounded-md bg-muted/80 px-2 focus-within:bg-muted focus-within:ring-1 focus-within:ring-border-accent">
                          <Search
                            size={12.5}
                            strokeWidth={1.6}
                            className="me-1.5 shrink-0 text-muted-foreground"
                          />
                          <input
                            autoFocus
                            value={desktopTabsQuery}
                            onChange={(event) => setDesktopTabsQuery(event.target.value)}
                            placeholder="搜索子窗口编号或标题…"
                            className="w-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground outline-none"
                          />
                        </label>
                      )}
                      <div className="min-h-0 flex-1 space-y-0.5 overflow-y-auto">
                        {filteredChildren.map((entry) => {
                          const item = entry.item
                          const active = !activeFileTab && item.id === sessionId
                          const title = item.title || item.id
                          const compact = formatCompactSessionLabel(title, false)
                          const isFork =
                            item.sessionKind === 'fork' || item.id.startsWith('fork-')
                          return (
                            <div
                              key={item.id}
                              style={
                                entry.depth > 1
                                  ? { paddingLeft: Math.min((entry.depth - 1) * 14, 42) }
                                  : undefined
                              }
                              className="group flex items-center gap-1 rounded-lg hover:bg-accent/60"
                            >
                              <button
                                type="button"
                                role="menuitem"
                                title={compact.full}
                                onClick={() => {
                                  openAgent(agentId, item.id)
                                  setDesktopTabsMenu(null)
                                  setDesktopTabsQuery('')
                                }}
                                className={`flex min-w-0 flex-1 items-start gap-2 rounded-lg px-2 py-1.5 text-left text-xs ${
                                  active
                                    ? 'bg-accent font-medium text-foreground'
                                    : 'text-foreground/90'
                                }`}
                              >
                                <span className="mt-0.5 flex size-3.5 shrink-0 items-center justify-center">
                                  {item.status === 'running' ? (
                                    <Loader2
                                      size={12}
                                      strokeWidth={1.6}
                                      className="animate-spin text-status-running"
                                    />
                                  ) : active ? (
                                    <Check
                                      size={12}
                                      strokeWidth={1.8}
                                      className="text-foreground"
                                    />
                                  ) : isFork ? (
                                    <GitBranch
                                      size={11.5}
                                      strokeWidth={1.5}
                                      className="text-muted-foreground"
                                    />
                                  ) : (
                                    <Layers
                                      size={11.5}
                                      strokeWidth={1.5}
                                      className="text-muted-foreground"
                                    />
                                  )}
                                </span>
                                <span className="min-w-0 flex-1">
                                  <span className="flex items-start gap-1.5">
                                    {compact.badge ? (
                                      <span className="mt-0.5 shrink-0 rounded bg-muted px-1 font-mono text-[10.5px] text-muted-foreground">
                                        {compact.badge}
                                      </span>
                                    ) : null}
                                    <span className="line-clamp-2 min-w-0 flex-1 break-words leading-snug">
                                      {compact.text}
                                    </span>
                                  </span>
                                </span>
                              </button>
                              {!isHubMindWindow(item) && closing !== item.id && (
                                <button
                                  type="button"
                                  aria-label={`关闭 ${title}`}
                                  onClick={() => setClosing(item.id)}
                                  className="me-1 inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
                                >
                                  <X size={12} strokeWidth={1.6} />
                                </button>
                              )}
                              {!isHubMindWindow(item) && closing === item.id && (
                                <button
                                  type="button"
                                  onClick={() => confirmCloseWindow(item.id)}
                                  className="me-1.5 shrink-0 rounded px-1.5 py-0.5 text-[11px] font-medium text-destructive hover:bg-destructive/10"
                                >
                                  确认关闭
                                </button>
                              )}
                            </div>
                          )
                        })}
                        {filteredChildren.length === 0 && (
                          <p className="px-2 py-3 text-center text-xs text-muted-foreground">
                            没有匹配的子窗口
                          </p>
                        )}
                      </div>
                    </div>
                  )}

                  {desktopTabsMenu?.kind === 'archived' && archivedList.length > 0 && (
                    <div
                      role="menu"
                      aria-label="归档窗口列表"
                      data-native-overlay="menu"
                      onContextMenu={(event) => {
                        if (!(event.target instanceof Element && event.target.closest('input'))) {
                          event.preventDefault()
                        }
                      }}
                      style={{ top: desktopTabsMenu.top, left: desktopTabsMenu.left }}
                      className="fixed z-50 flex max-h-[65vh] w-84 max-w-[calc(100vw-1rem)] flex-col rounded-xl border border-border-accent bg-popover p-1.5 shadow-[var(--shadow-popover)]"
                    >
                      <div className="mb-1 flex items-center justify-between px-2 py-1 text-[11px] font-medium text-muted-foreground">
                        <span>归档窗口（{archivedList.length}）</span>
                      </div>
                      {archivedList.length >= 6 && (
                        <label className="mb-1.5 flex h-7 shrink-0 items-center rounded-md bg-muted/80 px-2 focus-within:bg-muted focus-within:ring-1 focus-within:ring-border-accent">
                          <Search
                            size={12.5}
                            strokeWidth={1.6}
                            className="me-1.5 shrink-0 text-muted-foreground"
                          />
                          <input
                            autoFocus
                            value={desktopTabsQuery}
                            onChange={(event) => setDesktopTabsQuery(event.target.value)}
                            placeholder="搜索窗口编号或标题…"
                            className="w-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground outline-none"
                          />
                        </label>
                      )}
                      <div className="min-h-0 flex-1 space-y-0.5 overflow-y-auto">
                        {filteredArchived.map((item) => {
                          const active = !activeFileTab && item.id === sessionId
                          const title = item.title || item.id
                          const compact = formatCompactSessionLabel(title, false)
                          return (
                            <button
                              key={item.id}
                              type="button"
                              role="menuitem"
                              title={compact.full}
                              onClick={() => {
                                openAgent(agentId, item.id)
                                setDesktopTabsMenu(null)
                                setDesktopTabsQuery('')
                              }}
                              className={`flex w-full items-start gap-2 rounded-lg px-2 py-1.5 text-left text-xs transition-colors hover:bg-accent/60 ${
                                active
                                  ? 'bg-accent font-medium text-foreground'
                                  : 'text-foreground/85'
                              }`}
                            >
                              <span className="mt-0.5 flex size-3.5 shrink-0 items-center justify-center">
                                {active ? (
                                  <Check
                                    size={12}
                                    strokeWidth={1.8}
                                    className="text-foreground"
                                  />
                                ) : (
                                  <Archive
                                    size={11.5}
                                    strokeWidth={1.5}
                                    className="text-amber-600/80 dark:text-amber-400/80"
                                  />
                                )}
                              </span>
                              <span className="min-w-0 flex-1">
                                <span className="flex items-start gap-1.5">
                                  {compact.badge ? (
                                    <span className="mt-0.5 shrink-0 rounded bg-muted px-1 font-mono text-[10.5px] text-muted-foreground">
                                      {compact.badge}
                                    </span>
                                  ) : null}
                                  <span className="line-clamp-2 min-w-0 flex-1 break-words leading-snug">
                                    {compact.text}
                                  </span>
                                </span>
                              </span>
                            </button>
                          )
                        })}
                        {filteredArchived.length === 0 && (
                          <p className="px-2 py-3 text-center text-xs text-muted-foreground">
                            没有匹配的归档窗口
                          </p>
                        )}
                      </div>
                    </div>
                  )}
                </div>
              )
            })()}
            {isStandalone ? (
              !processOpen && (
                <div className="flex shrink-0 items-center gap-0.5">
                  {selected && <Separator orientation="vertical" className="mx-1 h-4 shrink-0" />}
                  <button
                    type="button"
                    aria-label="打开变更面板"
                    title="代码变更与 Git Worktree 审查"
                    onClick={() => openWorkbenchTab('changes')}
                    className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  >
                    <GitBranch size={13.5} strokeWidth={1.65} />
                    <span className="hidden lg:inline">变更</span>
                    {activeWorktreeCount > 0 ? (
                      <span className="rounded bg-brand/12 px-1 text-[10px] font-semibold text-brand tabular-nums dark:text-brand-bright">
                        {activeWorktreeCount}
                      </span>
                    ) : null}
                  </button>
                  <button
                    type="button"
                    aria-label="打开终端"
                    title="终端 (Ctrl + `)"
                    onClick={() => openWorkbenchTab('terminal')}
                    className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  >
                    <SquareTerminal size={13.5} strokeWidth={1.65} />
                    <span className="hidden lg:inline">终端</span>
                  </button>
                  <button
                    type="button"
                    aria-label="展开工作台"
                    title="展开右侧工作台（状态面板 · 变更 · 终端 · 浏览器 · 文件 · 虚拟屏）"
                    onClick={() => openWorkbenchTab('process')}
                    className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  >
                    {runs.some((run) => run.live) ? (
                      <Loader2 size={13.5} strokeWidth={1.6} className="animate-spin text-status-running" />
                    ) : (
                      <PanelRight size={13.5} strokeWidth={1.65} />
                    )}
                    <span className="hidden lg:inline">工作台</span>
                    {!runs.some((run) => run.live) && processBadge?.label ? (
                      <span
                        className={`rounded px-1 text-[10px] font-medium tabular-nums ${
                          processBadge.tone === 'hard'
                            ? 'bg-destructive/15 text-destructive'
                            : 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                        }`}
                      >
                        {processBadge.label}
                      </span>
                    ) : null}
                  </button>
                </div>
              )
            ) : (
            <div className={`flex shrink-0 items-center gap-0.5 ${processOpen ? 'xl:hidden' : ''}`}>
              {selected && <Separator orientation="vertical" className="mx-1 h-4 shrink-0" />}
              {showAssistantTab && (
                <button
                  type="button"
                  className="inline-flex h-7 items-center gap-1 rounded-md px-2 text-[12.5px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  aria-label="助理档案与提醒"
                  title="助理档案、记忆与定时提醒"
                  onClick={() => openWorkbenchTab('assistant')}
                >
                  <Sparkles size={14} strokeWidth={1.5} />
                  <span className="hidden lg:inline">助理</span>
                </button>
              )}
              <button
                type="button"
                className="inline-flex h-7 items-center gap-1 rounded-md px-2 text-[12.5px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                aria-label="状态面板"
                title={processBadge?.title || '状态面板'}
                onClick={() => openWorkbenchTab('process')}
              >
                {runs.some((run) => run.live) ? (
                  <Loader2 size={14} strokeWidth={1.5} className="animate-spin text-status-running" />
                ) : (
                  <LayoutDashboard size={14} strokeWidth={1.5} />
                )}
                <span className="hidden lg:inline">面板</span>
                {!runs.some((run) => run.live) && processBadge?.label ? (
                  <span
                    className={`rounded px-1 text-[10px] font-medium tabular-nums ${
                      processBadge.tone === 'hard'
                        ? 'bg-destructive/15 text-destructive'
                        : 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                    }`}
                  >
                    {processBadge.label}
                  </span>
                ) : !runs.some((run) => run.live) && processBadge?.tone === 'goal' ? (
                  <span
                    className="size-1.5 shrink-0 rounded-full bg-amber-500 dark:bg-amber-400"
                    aria-hidden
                  />
                ) : null}
              </button>
              <button
                type="button"
                className="inline-flex h-7 items-center gap-1 rounded-md px-2 text-[12.5px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                aria-label="打开变更面板"
                title="Git Worktree 与回合快照 (/worktree, /rewind)"
                onClick={() => openWorkbenchTab('changes')}
              >
                <GitBranch size={14} strokeWidth={1.5} />
                <span className="hidden lg:inline">变更</span>
                {activeWorktreeCount > 0 ? (
                  <span className="rounded bg-brand/15 px-1 text-[10px] text-brand-bright tabular-nums">
                    {activeWorktreeCount}
                  </span>
                ) : null}
              </button>
              <button
                type="button"
                className="inline-flex h-7 items-center gap-1 rounded-md px-2 text-[12.5px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                aria-label="打开终端"
                title="终端 (Ctrl + `)"
                onClick={() => openWorkbenchTab('terminal')}
              >
                <SquareTerminal size={14} strokeWidth={1.5} />
                <span className="hidden lg:inline">终端</span>
              </button>
              <button
                type="button"
                className="inline-flex h-7 items-center gap-1 rounded-md px-2 text-[12.5px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                aria-label="打开浏览器"
                title="浏览器"
                onClick={() => openWorkbenchTab('browser')}
              >
                <Globe size={14} strokeWidth={1.5} />
                <span className="hidden lg:inline">浏览器</span>
              </button>
              <button
                type="button"
                className="inline-flex h-7 items-center gap-1 rounded-md px-2 text-[12.5px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                aria-label="打开文件树"
                title="文件"
                onClick={() => openWorkbenchTab('files')}
              >
                <FolderTree size={14} strokeWidth={1.5} />
                <span className="hidden lg:inline">文件</span>
              </button>
            </div>
            )}
          </header>
          <SwitcherSheet
            open={switcherOpen}
            agentId={agentId}
            sessionId={sessionId}
            windows={openWindows}
            archivedWindows={archivedWindows}
            people={sortAgents(agents.data ?? [])}
            closing={closing}
            creatingDisabled={creating || !selected}
            onOpenChange={setSwitcherOpen}
            onOpenSession={(id) => {
              openAgent(agentId, id === 'main' || id === `user:${agentId}` ? '' : id)
              setSwitcherOpen(false)
            }}
            onOpenAgent={(id) => {
              openAgent(id)
              setSwitcherOpen(false)
            }}
            onCreate={() => {
              setSwitcherOpen(false)
              openCreateDialog()
            }}
            onAskClose={setClosing}
            onConfirmClose={confirmCloseWindow}
          />

          <Dialog
            open={createOpen}
            onOpenChange={(open) => {
              if (!creating || open) setCreateOpen(open)
            }}
          >
            <DialogContent className="max-w-sm">
              <form
                className="grid gap-4"
                onSubmit={(event) => {
                  event.preventDefault()
                  void createWindow(createTitle, createWorktree)
                }}
              >
                <DialogHeader>
                  <DialogTitle>新建会话</DialogTitle>
                  <DialogDescription>
                    可填写标题，或留空直接新建（发首条消息时自动命名）。
                  </DialogDescription>
                </DialogHeader>
                <Input
                  autoFocus
                  value={createTitle}
                  maxLength={48}
                  placeholder="会话标题（选填）"
                  aria-label="会话标题"
                  onChange={(event) => {
                    setCreateTitle(event.target.value)
                    if (createError) setCreateError('')
                  }}
                />
                {createError && <p className="text-xs text-destructive">{createError}</p>}
                <label className="flex cursor-pointer items-start gap-2 rounded-lg border border-border px-2.5 py-2 text-xs">
                  <input
                    type="checkbox"
                    checked={createWorktree}
                    disabled={creating}
                    onChange={(event) => setCreateWorktree(event.target.checked)}
                    className="mt-0.5 accent-brand"
                  />
                  <span className="min-w-0 flex-1 leading-4">
                    <span className="block font-medium text-foreground">
                      在隔离 Git Worktree 分支中运行
                    </span>
                    <span className="mt-0.5 block text-[11px] text-muted-foreground">
                      独立目录与分支改代码，互不干扰，完成后可在「变更」审阅并一键 Squash 合并。
                    </span>
                  </span>
                </label>
                <DialogFooter className="gap-2">
                  <button
                    type="button"
                    className="inline-flex h-8 min-w-18 items-center justify-center rounded-lg border border-border-accent px-3 text-xs font-normal text-foreground transition-colors hover:bg-muted disabled:opacity-40"
                    disabled={creating}
                    onClick={() => setCreateOpen(false)}
                  >
                    取消
                  </button>
                  <button
                    type="submit"
                    className="inline-flex h-8 min-w-18 items-center justify-center rounded-lg bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-40"
                    disabled={creating}
                  >
                    {creating ? '创建中…' : createTitle.trim() ? '创建' : '直接新建'}
                  </button>
                </DialogFooter>
              </form>
            </DialogContent>
          </Dialog>

          <div className="flex min-h-0 min-w-0 flex-1">
          <ChatActionReplyContext.Provider value={sendActionReply}>
          <ChatFileLinkContext.Provider value={fileLinkHandler}>
          <div className={activeFileTab ? 'hidden' : 'flex min-h-0 min-w-0 flex-1 flex-col'}>
          <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
          <div
            ref={scrollerRef}
            onScroll={onThreadScroll}
            onWheel={markThreadUserGesture}
            onTouchMove={markThreadUserGesture}
            onPointerDown={markThreadUserGesture}
            onKeyDown={onThreadKeyDown}
            className="app-chat-stream flex min-h-0 min-w-0 flex-1 flex-col overflow-x-hidden overflow-y-auto px-5 py-5 md:px-8"
            style={{ overflowAnchor: 'none' }}
          >
            <div
              ref={threadContentRef}
              className="mx-auto flex w-full max-w-[1440px] flex-col gap-4 pb-10"
            >
            {llmReadiness === 'missing' && !isServiceNotices && <LlmSetupBanner compact />}
            {journal.isLoading && bubbles.length === 0 && (
              <p className="text-sm text-muted-foreground">正在读取消息…</p>
            )}
            {journal.isError && <p className="text-sm text-destructive">消息没有读到</p>}
            {!journal.isLoading && !journal.isError && bubbles.length === 0 && !showPending && (
              showFirstAgentOnboarding ? (
                <FirstAgentOnboarding
                  existingAgents={agents.data ?? []}
                  canDismiss
                  onDismiss={dismissOnboarding}
                  onOpenFullCreator={openAgentCreator}
                  onCreated={(created) => openAgent(created.id)}
                />
              ) : (
                <div className="m-auto flex max-w-sm flex-col items-center gap-2 py-14 text-center">
                  <p className="text-sm font-normal text-foreground">{name || '消息'}</p>
                  <p className="text-xs text-muted-foreground">
                    在下方输入消息，发给{name || '对方'}
                  </p>
                  <div className="mt-1 flex flex-wrap items-center justify-center gap-1.5 text-[11px] text-muted-foreground">
                    <span>快捷命令：</span>
                    <button
                      type="button"
                      onClick={() => openAgentCreator()}
                      className="rounded border border-border bg-card px-1.5 py-0.5 font-mono text-foreground transition-colors hover:bg-muted"
                    >
                      /create
                    </button>
                    <button
                      type="button"
                      onClick={() => setAgentListOpen(true)}
                      className="rounded border border-border bg-card px-1.5 py-0.5 font-mono text-foreground transition-colors hover:bg-muted"
                    >
                      /agents
                    </button>
                    <button
                      type="button"
                      onClick={() => composerRef.current?.openEngineModal()}
                      className="rounded border border-border bg-card px-1.5 py-0.5 font-mono text-foreground transition-colors hover:bg-muted"
                    >
                      /model
                    </button>
                    <button
                      type="button"
                      onClick={() => setSlashHelpOpen(true)}
                      className="rounded border border-border bg-card px-1.5 py-0.5 font-mono text-foreground transition-colors hover:bg-muted"
                    >
                      /help
                    </button>
                  </div>
                </div>
              )
            )}
            {journal.data?.hasMore && (
              <button
                type="button"
                className="mx-auto rounded-full px-3 py-1 text-xs text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-40"
                disabled={loadingEarlier}
                onClick={revealEarlier}
              >
                {loadingEarlier ? '正在读取更早的消息…' : '更早的消息'}
              </button>
            )}
            {bubbles.map((line, index) => (
              <ThreadLine
                key={line.id}
                line={line}
                previous={bubbles[index - 1]}
                steps={completedRunById.get(line.id)?.steps ?? EMPTY_STEPS}
                onFork={forkMessage}
              />
            ))}
            {showPending && (
              <Bubble side="mine" text={pending} />
            )}
            {liveRun && liveRun.steps.length > 0 ? (
              <InlineLiveProcess
                steps={liveRun.steps}
                startedAt={activeSessionMeta?.startedAt}
                usage={activeUsage}
              />
            ) : null}
            {(replying ||
              activeTurnHasUnlandedProse ||
              (activeResumed?.done && !resumedAnswerLanded)) &&
              displayedLiveAnswer.length > 0 && (
                <Bubble
                  side="theirs"
                  text={displayedLiveAnswer}
                  streaming={
                    stillSending ||
                    (Boolean(activeResumed && !activeResumed.done) && !activeTurnHasUnlandedProse)
                  }
                />
              )}
            {replying && !(liveRun && liveRun.steps.length > 0) && (
              <ReplyingStatus
                label={
                  displayedLiveAnswer.length > 0
                    ? '回复中'
                    : activeSessionMeta?.overrideAction ||
                      formatLiveToolHeadline(
                        activeLiveActivity?.searchCount ?? 0,
                        activeLiveActivity?.toolCount ?? 0,
                      ) ||
                      activeSessionMeta?.action ||
                      '正在思考'
                }
                detail={
                  displayedLiveAnswer.length > 0
                    ? formatCompletedToolSummary(
                        activeLiveActivity?.searchCount ?? 0,
                        activeLiveActivity?.toolCount ?? 0,
                      ) || undefined
                    : activeLiveActivity?.toolPreview
                }
                startedAt={activeSessionMeta?.startedAt}
                usage={activeUsage}
              />
            )}
            </div>
          </div>
          {awayFromBottom && (
            <div className="pointer-events-none absolute inset-x-0 bottom-3 z-20 flex justify-center">
              <button
                type="button"
                aria-label={replying ? '跳转到最新回复' : '回到底部'}
                onClick={scrollToLatest}
                className="pointer-events-auto inline-flex h-8 items-center gap-1.5 rounded-full border border-border-accent bg-card/95 px-3 text-xs font-normal text-foreground shadow-lg shadow-black/25 backdrop-blur-sm transition-colors hover:bg-accent"
              >
                {replying ? (
                  <span className="size-1.5 animate-pulse rounded-full bg-status-running" aria-hidden />
                ) : null}
                <ArrowDown size={13} strokeWidth={1.75} className="text-muted-foreground" />
                <span>{replying ? '最新回复' : '回到底部'}</span>
              </button>
            </div>
          )}
          </div>
          {visibleError && (
            <div className="px-4 pb-1">
              <p className="text-sm text-destructive">{visibleError}</p>
              {llmReadiness === 'missing' && (
                <button
                  type="button"
                  onClick={() => void navigate({ to: '/settings', search: { tab: 'models' } })}
                  className="mt-1 inline-flex h-7 items-center gap-1.5 rounded-md border border-border-accent bg-background px-2.5 text-xs font-medium text-foreground transition-colors hover:bg-muted"
                >
                  前往设置配置模型
                </button>
              )}
            </div>
          )}
          {fileNotice && <p className="px-4 pb-1 text-xs text-muted-foreground">{fileNotice}</p>}
          {activeLoopWarning && (
            <div className="px-4">
              <div
                role="status"
                className={`mx-auto mb-2 flex w-full max-w-[1440px] items-start gap-2 rounded-xl border px-3 py-2 text-xs ${
                  activeLoopWarning.circuitBroken
                    ? 'border-destructive/35 bg-destructive/10 text-destructive'
                    : 'border-amber-500/35 bg-amber-500/10 text-amber-700 dark:text-amber-300'
                }`}
              >
                <AlertTriangle size={14} strokeWidth={1.75} className="mt-0.5 shrink-0" />
                <div className="min-w-0 flex-1 space-y-0.5">
                  <p className="font-medium">
                    {activeLoopWarning.circuitBroken
                      ? `检测到连续重复调用${activeLoopWarning.repeatCount > 0 ? `（${activeLoopWarning.repeatCount} 次）` : ''}，已触发循环熔断`
                      : `检测到重复工具调用${activeLoopWarning.repeatCount > 0 ? `（${activeLoopWarning.repeatCount} 次）` : ''}，已提示模型调整策略`}
                  </p>
                  {activeLoopWarning.reason ? (
                    <p className="break-words opacity-90">{activeLoopWarning.reason}</p>
                  ) : null}
                </div>
                <button
                  type="button"
                  aria-label="关闭循环预警"
                  onClick={() =>
                    sessionKey && setLoopWarnings((curr) => omitRecordKey(curr, sessionKey))
                  }
                  className="inline-flex size-5 shrink-0 items-center justify-center rounded opacity-70 transition-opacity hover:opacity-100"
                >
                  <X size={13} strokeWidth={1.75} />
                </button>
              </div>
            </div>
          )}
          <CredentialRequestBannerStack
            requests={(pendingCredentialRequests.data?.items ?? []).filter(
              (r) => !chatAgentId || r.agentId === chatAgentId,
            )}
            onChanged={() => {
              void queryClient.invalidateQueries({ queryKey: ['credential-requests'] })
              void queryClient.invalidateQueries({ queryKey: ['credentials'] })
            }}
          />
          <ApprovalCardStack
            approvals={pendingApprovals.data?.items ?? []}
            onResolved={() => {
              void queryClient.invalidateQueries({ queryKey: ['approvals'] })
            }}
          />
          <ChoiceCardStack
            cards={pendingChoices.data?.items ?? []}
            onChanged={() => {
              void queryClient.invalidateQueries({ queryKey: ['choices'] })
            }}
          />
          <SessionTasksStrip
            agentId={chatAgentId || 'intelligence-hub'}
            sessionId={sessionId}
            onOpenSession={(aid, sid) => openAgent(aid, sid)}
          />
          <HubBrainsFloatingPill
            enabled={Boolean(chatAgentId)}
            agentId={chatAgentId || 'intelligence-hub'}
            activeSessionId={sessionId}
            onOpenBrain={(sid) => openAgent(chatAgentId || 'intelligence-hub', sid)}
          />
          <Composer
            ref={composerRef}
            name={name}
            ready={selected !== null}
            busy={windowBusy}
            queue={queued}
            pendingSteers={activePendingSteers}
            agents={agents.data ?? []}
            onSlashCommand={handleSlashCommand}
            model={selected?.model || defaultApiModel || modelsList[0] || ''}
            defaultModel={defaultApiModel}
            models={modelsList}
            apiModels={apiModelsMeta}
            apiProviders={apiProvidersList}
            apiRefreshing={refreshingApiModels}
            onRefreshApi={refreshApiModels}
            onOpenSettings={() => void navigate({ to: '/settings', search: { tab: 'models' } })}
            effort={selected?.reasoningEffort || 'low'}
            securityMode={securityMode}
            onSecurityMode={(mode) => {
              void updateSecurityPolicy({ mode })
                .then((snapshot) => {
                  queryClient.setQueryData(['security-policy'], snapshot)
                  void queryClient.invalidateQueries({ queryKey: ['config-center'] })
                })
                .catch((caught: unknown) => {
                  setError(caught instanceof Error ? caught.message : '权限模式没有切换成功')
                })
            }}
            onSend={(message) => void submit(message)}
            onEnqueue={enqueueMessage}
            onSteer={(message) => void steerMessage(message)}
            onSendNow={(message) => void sendNow(message)}
            onSendQueued={sendQueuedNow}
            onRemoveQueued={dropQueued}
            onStop={() => void stop()}
            onModel={(value) => {
              if (!selected) return
              void saveModel(selected.id, value)
                .then(refreshAgent)
                .catch((caught: unknown) => {
                  setError(caught instanceof Error ? caught.message : '设置没有保存')
                })
            }}
            onEffort={(value) => {
              if (!selected) return
              void saveReasoning(selected.id, value)
                .then(refreshAgent)
                .catch((caught: unknown) => {
                  setError(caught instanceof Error ? caught.message : '设置没有保存')
                })
            }}
            agentDevice={activeAgentDevice}
            clients={hands.data ?? []}
            onRefreshPeers={() => {
              void queryClient.invalidateQueries({ queryKey: ['clients'] })
              void queryClient.invalidateQueries({ queryKey: ['device-acp-agents'] })
            }}
            onOpenDevices={() => void navigate({ to: '/settings', search: { tab: 'devices' } })}
            acpDevice={activeAcpDevice}
            acpAgent={activeWindow?.acpAgent || ''}
            acpMode={activeWindow?.acpMode || ''}
            acpModel={activeWindow?.acpModel || ''}
            localAcpAgents={acpAgentsList}
            acpAgents={effectiveAcpAgentsList}
            acpProbing={Boolean(activeAcpAgent && probingAcpAgent === activeAcpAgent)}
            onRefreshAcp={(provider, deviceId) => probeAcpModels(provider, true, deviceId)}
            lastAcpProvider={lastAcpProviderRef.current}
            acpDisabled={sessionId === 'auto:coordinator'}
            onAcpAgent={(value, deviceId) => {
              if (!selected || !sessionId) return
              const nextProvider = value === 'api' ? '' : value
              const nextDevice = deviceId !== undefined ? deviceId : activeAcpDevice
              if (nextProvider) {
                lastAcpProviderRef.current = nextProvider
              }
              void saveWindowAcp(
                selected.id,
                sessionId,
                nextProvider,
                deviceId !== undefined ? { acpDevice: nextDevice } : undefined,
              )
                .then((next) => {
                  refreshAgent(next)
                  if (nextProvider) {
                    probeAcpModels(nextProvider, false, nextDevice)
                    if (nextDevice) {
                      void queryClient.invalidateQueries({
                        queryKey: ['device-acp-agents', nextDevice],
                      })
                    }
                  } else {
                    void queryClient.invalidateQueries({ queryKey: ['model-catalog'] })
                  }
                })
                .catch((caught: unknown) => {
                  setError(caught instanceof Error ? caught.message : '对话引擎没有切换成功')
                })
            }}
            onAcpMode={(mode) => {
              if (!selected || !sessionId || !activeWindow?.acpAgent) return
              void saveWindowAcp(selected.id, sessionId, activeWindow.acpAgent, {
                mode,
              })
                .then(refreshAgent)
                .catch((caught: unknown) => {
                  setError(caught instanceof Error ? caught.message : '权限模式没有切换成功')
                })
            }}
            onAcpModel={(modelValue) => {
              if (!selected || !sessionId || !activeWindow?.acpAgent) return
              void saveWindowAcp(selected.id, sessionId, activeWindow.acpAgent, {
                model: modelValue === 'default' ? '' : modelValue,
              })
                .then(refreshAgent)
                .catch((caught: unknown) => {
                  setError(caught instanceof Error ? caught.message : 'ACP 模型没有切换成功')
                })
            }}
            onOpenVoice={voiceEnabled ? () => setVoiceCallOpen(true) : undefined}
            onError={setError}
          />
          <VoiceCallDialog
            open={voiceCallOpen}
            onOpenChange={setVoiceCallOpen}
            agentId={selected?.id || 'intelligence-hub'}
            agentName={name || '智能中枢'}
            sessionId={sessionId || 'main'}
            sessionTitle={activeWindow?.title}
            onTurnCompleted={() => {
              void queryClient.invalidateQueries({ queryKey: ['timeline'] })
              void queryClient.invalidateQueries({ queryKey: ['agents'] })
            }}
            onOpenSettings={() => void navigate({ to: '/settings', search: { tab: 'models' } })}
          />
          </div>
          </ChatFileLinkContext.Provider>
          </ChatActionReplyContext.Provider>
          {activeFileTab ? (
            <WorkspaceFileTabPane
              tab={activeFileTab}
              agentRelRoot={agentRelRoot}
              onOpenPathTab={(path, kind, lineStart) =>
                void openResolvedFileTab(path, kind, lineStart)
              }
              onOpenInFiles={(path, lineStart) =>
                void navigate({
                  to: '/files',
                  search: {
                    path,
                    client: activeFileTab.client,
                    ...(lineStart ? { line: lineStart } : {}),
                  },
                })
              }
            />
          ) : null}
          {processOpen && isDesktopXl && (
            <RightWorkbench
              agentId={agentId}
              sessionId={sessionId || 'main'}
              workspace={selected?.workspace}
              agentRelRoot={agentRelRoot}
              workClient={activeAgentDevice}
              activeFilePath={activeFileTab?.path}
              tab={workbenchTab}
              onTabChange={selectWorkbenchTab}
              runsCount={runs.length}
              liveRun={runs.some((run) => run.live)}
              processBadge={processBadge}
              processBody={
                <ProcessBoardSplit
                  agentId={chatAgentId}
                  sessionId={sessionId}
                  isMainSession={isMainSession}
                  live={runs.some((run) => run.live)}
                  runsCount={runs.length}
                  liveUsageText={formatUsageSummary(activeUsage)}
                  board={chatBoard.data}
                  onInspectWindow={(targetAgentId, targetSessionId) =>
                    inspectBoardWindow(targetAgentId, targetSessionId, false)
                  }
                />
              }
              changesCount={activeWorktreeCount}
              changesSection={changesSection}
              onChangesSectionChange={setChangesSection}
              onRewound={handleChangesRewound}
              onWorktreesChanged={handleWorktreesChanged}
              showAssistantTab={showAssistantTab}
              coordinatorEnabled={selected?.coordinatorEnabled ?? false}
              coordinatorWakeAt={selected?.coordinatorWakeAt ?? ''}
              onOpenCoordinator={() => openAgent(agentId, 'auto:coordinator')}
              onQuickReply={(text) => void submit(text)}
              onInsertContext={(text, files) => composerRef.current?.insertContext(text, files)}
              onSelectFile={(path, kind, opts) =>
                openFileTab(path, kind, undefined, undefined, false, Boolean(opts?.edit))
              }
              onFileMutated={handleWorkbenchFileMutated}
              onBindWorkspace={handleBindWorkspace}
              onOpenInFilesApp={(path) =>
                void navigate({
                  to: '/files',
                  search: {
                    path,
                    client: activeAgentDevice,
                  },
                })
              }
              onClose={() => setProcessOpenSafe(false)}
            />
          )}
          </div>
          {!isDesktopXl && (
            <Sheet open={processSheet} onOpenChange={setProcessSheet}>
              <SheetContent side="right" className="w-full gap-0 p-0 sm:max-w-[26rem] [&>button]:hidden">
                <SheetHeader className="sr-only">
                  <SheetTitle>右侧工作台</SheetTitle>
                  <SheetDescription>助理档案、状态面板、终端、浏览器与工作区文件</SheetDescription>
                </SheetHeader>
                <RightWorkbench
                  mobileSheet
                  agentId={agentId}
                  sessionId={sessionId || 'main'}
                  workspace={selected?.workspace}
                  agentRelRoot={agentRelRoot}
                  workClient={activeAgentDevice}
                  activeFilePath={activeFileTab?.path}
                  tab={workbenchTab}
                  onTabChange={selectWorkbenchTab}
                  runsCount={runs.length}
                  liveRun={runs.some((run) => run.live)}
                  processBadge={processBadge}
                  processBody={
                    <ProcessBoardSplit
                      agentId={chatAgentId}
                      sessionId={sessionId}
                      isMainSession={isMainSession}
                      live={runs.some((run) => run.live)}
                      runsCount={runs.length}
                      liveUsageText={formatUsageSummary(activeUsage)}
                      board={chatBoard.data}
                      onInspectWindow={(targetAgentId, targetSessionId) =>
                        inspectBoardWindow(targetAgentId, targetSessionId, true)
                      }
                    />
                  }
                  changesCount={activeWorktreeCount}
                  changesSection={changesSection}
                  onChangesSectionChange={setChangesSection}
                  onRewound={handleChangesRewound}
                  onWorktreesChanged={handleWorktreesChanged}
                  showAssistantTab={showAssistantTab}
                  coordinatorEnabled={selected?.coordinatorEnabled ?? false}
                  coordinatorWakeAt={selected?.coordinatorWakeAt ?? ''}
                  onOpenCoordinator={() => {
                    setProcessSheet(false)
                    openAgent(agentId, 'auto:coordinator')
                  }}
                  onQuickReply={(text) => {
                    setProcessSheet(false)
                    void submit(text)
                  }}
                  onInsertContext={(text, files) => {
                    setProcessSheet(false)
                    composerRef.current?.insertContext(text, files)
                  }}
                  onSelectFile={(path, kind, opts) => {
                    openFileTab(path, kind, undefined, undefined, false, Boolean(opts?.edit))
                    setProcessSheet(false)
                  }}
                  onFileMutated={handleWorkbenchFileMutated}
                  onBindWorkspace={handleBindWorkspace}
                  onOpenInFilesApp={(path) => {
                    setProcessSheet(false)
                    void navigate({
                      to: '/files',
                      search: {
                        path,
                        client: activeAgentDevice,
                      },
                    })
                  }}
                  onClose={() => setProcessSheet(false)}
                />
              </SheetContent>
            </Sheet>
          )}
        </section>
      ) : (
        <section className="hidden min-w-0 flex-1 flex-col bg-background md:flex">
          <header className="flex h-11 shrink-0 items-center gap-2 border-b border-border px-3">
            {!rosterOpen && (
              <>
                <button
                  type="button"
                  aria-label="展开消息列表"
                  title="展开消息列表"
                  className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  onClick={() => writeRosterOpen(true, setRosterOpen)}
                >
                  <PanelLeft size={15} strokeWidth={1.5} />
                </button>
                <Separator orientation="vertical" className="h-4" />
              </>
            )}
            <span className="text-[14px] font-normal text-foreground">消息</span>
          </header>
          <div className="flex min-h-0 flex-1 overflow-y-auto px-4 py-6 md:px-6">
            {agents.isLoading ? (
              <p className="m-auto text-sm text-muted-foreground">正在读取…</p>
            ) : (
              <FirstAgentOnboarding
                existingAgents={agents.data ?? []}
                onOpenFullCreator={openAgentCreator}
                onCreated={(created) => openAgent(created.id)}
              />
            )}
          </div>
        </section>
      )}
      <AgentCreatorDialog
        open={agentCreatorOpen}
        onOpenChange={setAgentCreatorOpen}
        initialBlueprintId={agentCreatorBlueprint}
        existingAgents={agents.data ?? []}
        onCreated={(created) => openAgent(created.id)}
      />
      <CreateGroupDialog
        open={groupCreatorOpen}
        onOpenChange={setGroupCreatorOpen}
        initialKind={groupCreatorKind}
        hostLabel={groupsQuery.data?.selfDeviceName}
        onCreated={(created) => openAgent(makeGroupAgentParam(created.id))}
      />
      <JoinGroupDialog
        open={groupJoinOpen}
        onOpenChange={setGroupJoinOpen}
        onJoined={(joinedId) => openAgent(makeGroupAgentParam(joinedId))}
      />
      <AgentQuickListDialog
        open={agentListOpen}
        onOpenChange={setAgentListOpen}
        agents={agents.data ?? []}
        currentAgentId={chatAgentId}
        onSelectAgent={(id) => openAgent(id)}
        onOpenProfile={(id) => void navigate({ to: '/contacts', search: { agent: id } })}
        onOpenCreate={() => openAgentCreator()}
      />
      {rosterMenu?.kind === 'agent' && (() => {
        const target = rosterMenu.agent
        const blocked = retireBlockedReason(target.id)
        const runningWindow = target.windows.find((w) => w.status === 'running')
        const closeMenu = () => setRosterMenu(null)
        return (
          <ContextMenuSurface
            point={{ x: rosterMenu.x, y: rosterMenu.y }}
            ariaLabel={`${rosterMenu.title} 会话操作菜单`}
            onClose={closeMenu}
            repositionKey={`${target.id}:${blocked ? '1' : '0'}`}
            className="w-52 p-1"
          >
            <div className="truncate px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
              {rosterMenu.title}
            </div>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                closeMenu()
                openAgent(target.id)
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
            >
              <MessageSquare size={13} className="text-muted-foreground" />
              <span>打开会话</span>
            </button>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                closeMenu()
                openRosterInNewTab(target.id)
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
            >
              <SquarePlus size={13} className="text-muted-foreground" />
              <span>在新标签页打开</span>
            </button>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                closeMenu()
                void navigate({ to: '/contacts', search: { agent: target.id } })
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
            >
              <User size={13} className="text-muted-foreground" />
              <span>查看资料与头像</span>
            </button>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                closeMenu()
                void copyTextToClipboard(target.id).then((ok) =>
                  flashRosterNotice(ok ? `已复制 ID：${target.id}` : '复制失败'),
                )
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
            >
              <Copy size={13} className="text-muted-foreground" />
              <span>复制 ID</span>
            </button>
            <div className="my-1 h-px bg-border" />
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                closeMenu()
                setRosterActionError('')
                setRenameTarget(target)
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
            >
              <Pencil size={13} className="text-muted-foreground" />
              <span>修改昵称</span>
            </button>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                closeMenu()
                setRosterActionError('')
                setTriggerTarget(target)
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
            >
              <Activity size={13} className="text-muted-foreground" />
              <span>切换触发模式</span>
            </button>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                closeMenu()
                stopAgentMutation.mutate({
                  agentId: target.id,
                  session: runningWindow?.id || 'main',
                })
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
            >
              <Square size={13} className="text-muted-foreground" />
              <span>停止当前会话</span>
            </button>
            <div className="my-1 h-px bg-border" />
            <span className="block" title={blocked || undefined}>
              <button
                type="button"
                role="menuitem"
                disabled={Boolean(blocked)}
                title={blocked || undefined}
                onClick={() => {
                  if (blocked) return
                  closeMenu()
                  setRosterActionError('')
                  setRetireSummary(null)
                  setRetireTarget(target)
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-destructive hover:bg-destructive/12 disabled:cursor-not-allowed disabled:text-muted-foreground disabled:opacity-60"
              >
                <Trash2 size={13} />
                <span>退役</span>
              </button>
            </span>
            {blocked && (
              <p className="px-2.5 pt-1 pb-0.5 text-[10.5px] leading-4 text-muted-foreground">
                {blocked}
              </p>
            )}
          </ContextMenuSurface>
        )
      })()}

      {rosterMenu?.kind === 'group' && (() => {
        const { group, pinned, muted, unread } = rosterMenu
        const closeMenu = () => setRosterMenu(null)
        const groupParam = makeGroupAgentParam(group.id)
        return (
          <ContextMenuSurface
            point={{ x: rosterMenu.x, y: rosterMenu.y }}
            ariaLabel={`${group.name} 群聊操作菜单`}
            onClose={closeMenu}
            repositionKey={`${group.id}:${pinned ? 1 : 0}:${muted ? 1 : 0}:${unread}`}
            className="w-48 p-1"
          >
            <div className="truncate px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
              {group.name}
            </div>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                closeMenu()
                openAgent(groupParam)
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
            >
              <Users size={13} className="text-muted-foreground" />
              <span>打开群聊</span>
            </button>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                closeMenu()
                openRosterInNewTab(groupParam)
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
            >
              <SquarePlus size={13} className="text-muted-foreground" />
              <span>在新标签页打开</span>
            </button>
            <div className="my-1 h-px bg-border" />
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                closeMenu()
                void toggleGroupPolicyFlag(group.id, 'pinned', !pinned)
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
            >
              {pinned ? (
                <PinOff size={13} className="text-muted-foreground" />
              ) : (
                <Pin size={13} className="text-muted-foreground" />
              )}
              <span>{pinned ? '取消置顶' : '置顶群聊'}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                closeMenu()
                void toggleGroupPolicyFlag(group.id, 'muted', !muted)
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
            >
              {muted ? (
                <Bell size={13} className="text-muted-foreground" />
              ) : (
                <BellOff size={13} className="text-muted-foreground" />
              )}
              <span>{muted ? '恢复消息提醒' : '消息免打扰'}</span>
            </button>
            {unread > 0 && (
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  closeMenu()
                  void markGroupAsReadFromMenu(group)
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
              >
                <CheckCheck size={13} className="text-muted-foreground" />
                <span>标为已读（{unread}）</span>
              </button>
            )}
            <div className="my-1 h-px bg-border" />
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                closeMenu()
                void copyTextToClipboard(group.id).then((ok) =>
                  flashRosterNotice(ok ? `已复制群 ID：${group.id}` : '复制失败'),
                )
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
            >
              <Copy size={13} className="text-muted-foreground" />
              <span>复制群 ID</span>
            </button>
          </ContextMenuSurface>
        )
      })()}

      {rosterMenu?.kind === 'notices' && (() => {
        const { unread } = rosterMenu
        const closeMenu = () => setRosterMenu(null)
        return (
          <ContextMenuSurface
            point={{ x: rosterMenu.x, y: rosterMenu.y }}
            ariaLabel="服务通知操作菜单"
            onClose={closeMenu}
            repositionKey={unread}
            className="w-48 p-1"
          >
            <div className="truncate px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
              服务通知
            </div>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                closeMenu()
                openAgent(SERVICE_NOTICES_ID)
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
            >
              <Bell size={13} className="text-muted-foreground" />
              <span>打开服务通知</span>
            </button>
            <button
              type="button"
              role="menuitem"
              disabled={unread === 0}
              onClick={() => {
                closeMenu()
                void markAllNoticesReadFromMenu()
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover disabled:pointer-events-none disabled:opacity-45"
            >
              <CheckCheck size={13} className="text-muted-foreground" />
              <span>全部标为已读</span>
            </button>
            <div className="my-1 h-px bg-border" />
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                closeMenu()
                void clearReadNoticesFromMenu()
              }}
              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-destructive hover:bg-destructive/12"
            >
              <Trash2 size={13} />
              <span>清空已读通知</span>
            </button>
          </ContextMenuSurface>
        )
      })()}

      {rosterMenu?.kind === 'background' && (
        <ContextMenuSurface
          point={{ x: rosterMenu.x, y: rosterMenu.y }}
          ariaLabel="消息列表操作菜单"
          onClose={() => setRosterMenu(null)}
          className="w-48 p-1"
        >
          <div className="truncate px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
            消息列表
          </div>
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setRosterMenu(null)
              openAgentCreator()
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
          >
            <Plus size={13} className="text-muted-foreground" />
            <span>创建智能体…</span>
          </button>
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setRosterMenu(null)
              openGroupCreator('local_chat')
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
          >
            <Users size={13} className="text-muted-foreground" />
            <span>新建本地群聊…</span>
          </button>
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setRosterMenu(null)
              openGroupCreator('mesh_e2ee')
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
          >
            <Lock size={13} className="text-muted-foreground" />
            <span>新建端到端群…</span>
          </button>
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setRosterMenu(null)
              setGroupJoinOpen(true)
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
          >
            <UserPlus size={13} className="text-muted-foreground" />
            <span>加入群聊…</span>
          </button>
          <div className="my-1 h-px bg-border" />
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setRosterMenu(null)
              void queryClient.invalidateQueries({ queryKey: ['agents'] })
              void queryClient.invalidateQueries({ queryKey: ['groups'] })
              void queryClient.invalidateQueries({ queryKey: ['service-notices'] })
              void queryClient.invalidateQueries({ queryKey: ['previews'] })
              flashRosterNotice('已刷新消息列表')
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
          >
            <RefreshCw size={13} className="text-muted-foreground" />
            <span>刷新列表</span>
          </button>
        </ContextMenuSurface>
      )}

      {renameTarget && (
        <AgentRenameDialog
          agent={renameTarget}
          busy={renameAgentMutation.isPending}
          error={rosterActionError}
          onClose={() => {
            setRenameTarget(null)
            setRosterActionError('')
          }}
          onSubmit={(nickname) =>
            renameAgentMutation.mutate({ agentId: renameTarget.id, nickname })
          }
        />
      )}
      {triggerTarget && (
        <AgentTriggerDialog
          agent={triggerTarget}
          busy={triggerAgentMutation.isPending}
          error={rosterActionError}
          onClose={() => {
            setTriggerTarget(null)
            setRosterActionError('')
          }}
          onSubmit={(trigger) =>
            triggerAgentMutation.mutate({ agentId: triggerTarget.id, trigger })
          }
        />
      )}
      {retireTarget && (
        <AgentRetireDialog
          agent={retireTarget}
          busy={retireAgentMutation.isPending}
          error={rosterActionError}
          summary={retireSummary}
          onClose={() => {
            setRetireTarget(null)
            setRetireSummary(null)
            setRosterActionError('')
          }}
          onConfirm={(targetId) => retireAgentMutation.mutate(targetId)}
        />
      )}
      {rosterNotice && (
        <div
          role="status"
          className="pointer-events-none fixed bottom-6 left-1/2 z-50 -translate-x-1/2 rounded-xl border border-border-accent/90 bg-popover px-3.5 py-1.5 text-xs text-popover-foreground shadow-[var(--shadow-popover)]"
        >
          {rosterNotice}
        </div>
      )}
      <SlashHelpDialog
        open={slashHelpOpen}
        onOpenChange={setSlashHelpOpen}
        onRunCommand={(cmd) => {
          const parsed = parseSlashInput(cmd)
          if (parsed.kind === 'command') {
            handleSlashCommand(parsed.spec.id, parsed.arg)
          }
        }}
      />
    </main>
  )
}

type ProcessRun = {
  id: string
  at: string
  cue: string
  steps: Step[]
  live: boolean
  line: number
}

/**
 * The turn of one window. Every window keeps its own turn, so the process
 * panel of one window never shows the turn of another one.
 */
type WindowTurn = {
  /** The steps of the turn that is running now. */
  steps: Step[]
  /** True while the window is waiting for its answer. */
  sending: boolean
  /** The line the reader wrote, shown until the answer lands. */
  pending: string
  /** Pre-tool prose segments streamed earlier in this turn. */
  closedAnswers: string[]
  /** Reply text that has streamed in the latest round before the closing assistant entry lands. */
  liveAnswer: string
  /** The journal entry the turn started at. */
  anchor: string
  /** The journal entry of the user line that opened the turn. */
  userEntryId: string
  /** The journal entry of the answer that closed the turn. */
  assistantEntryId: string
}

/** Drop the turn of one window. The other windows keep theirs. */
function clearWindowTurn(current: Record<string, WindowTurn>, session: string) {
  if (!current[session]) return current
  const next = { ...current }
  delete next[session]
  return next
}

/**
 * Whether this turn's closing answer is already present in the journal.
 */
function hasTurnAnswerLanded(lines: Line[], turn: WindowTurn | null, windowRunning: boolean) {
  if (!turn) return false
  if (
    turn.assistantEntryId.length > 0 &&
    lines.some((line) => line.id === turn.assistantEntryId)
  ) {
    return true
  }
  // A window that is still running may already have shown one reply and then
  // kept going. Only a stopped window can be closed from the trailing reply.
  if (windowRunning) return false
  const named = indexOfLine(lines, turn.userEntryId)
  const anchor = named >= 0 ? named : pendingAnchor(lines, turn)
  return anchor >= 0 && hasClosingReply(lines, anchor)
}

/**
 * The answer is already in the journal, so this turn is over even when the
 * chat stream has not cleared its local sending flag yet.
 */
function turnAnswerLanded(lines: Line[], turn: WindowTurn | null, windowRunning: boolean) {
  return Boolean(turn?.sending && hasTurnAnswerLanded(lines, turn, windowRunning))
}

/** The user line of this turn, after the line that was already on screen. */
function pendingAnchor(lines: Line[], turn: WindowTurn) {
  const text = turn.pending.trim()
  if (!text) return -1
  const floor = indexOfLine(lines, turn.anchor)
  for (let index = lines.length - 1; index > floor; index -= 1) {
    const line = lines[index]
    if (line.side !== 'mine') continue
    if (line.text.trim() === text) return index
    return -1
  }
  return -1
}

/**
 * Every turn of the current window keeps its own run, so the execution panel
 * can show the whole process without the reader picking a chat record first.
 * The live run is the turn that is still running. The server names the two
 * entries of that turn, so the live copy is dropped the moment the journal
 * carries the same turn and the journal one stays.
 */
function collectRuns(
  lines: Line[],
  live: Step[],
  sending: boolean,
  pending: string,
  turn: { userEntryId: string; assistantEntryId: string },
  resumed: ResumedRun | null,
  windowRunning: boolean,
  thinkings: Record<string, Step[]>,
  sessionKey: string,
): ProcessRun[] {
  const runs: ProcessRun[] = []
  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index]
    // The journal keeps the receipts of the steps. The thinking of that turn
    // lives on the socket (or persisted history), so avoid duplicating it.
    const hasPersistedThinking = line.steps.some((step) => isThinkingTitle(step.title))
    const cached = hasPersistedThinking
      ? []
      : (thinkings[`${sessionKey}:${line.id}`] ?? [])
    if (line.steps.length === 0 && cached.length === 0) continue
    const previous = lines[index - 1]
    runs.push({
      id: line.id,
      at: line.at,
      cue: previous?.side === 'mine' ? plainText(previous.text).slice(0, 72) : '',
      steps: mergedSteps(line.steps, cached),
      live: false,
      line: index,
    })
  }
  const current = liveTurn(
    lines,
    runs,
    live,
    sending,
    pending,
    turn,
    resumed,
    // The reloaded page has not polled the agent list yet, so the socket run
    // itself proves the turn is still running.
    windowRunning || Boolean(resumed && !resumed.done),
  )
  if (!current) return runs

  // The turn is finished once its assistant entry sits in the journal. Until
  // then the journal only holds the tool rows of the running turn, and the
  // live copy is the one that shows the whole turn.
  const currentTurn =
    current.anchor >= 0 ? runs.filter((run) => run.line > current.anchor) : []
  const kept = runs.filter((run) => !currentTurn.includes(run))
  kept.push({
    // The turn id keeps the live copy apart from the journal copy, so a new
    // turn reads as a new last run for the panel.
    id: `live:${current.userEntryId || current.cue}`,
    at: '',
    cue: current.cue,
    steps: current.steps,
    live: true,
    line: lines.length,
  })
  return kept
}

type LiveTurn = {
  anchor: number
  userEntryId: string
  cue: string
  steps: Step[]
}

/**
 * The turn that is still running. A reader who reloads the page keeps that
 * turn in the panel: the journal names the turn, the shared socket carries
 * the rest of its process.
 */
function liveTurn(
  lines: Line[],
  runs: ProcessRun[],
  live: Step[],
  sending: boolean,
  pending: string,
  turn: { userEntryId: string; assistantEntryId: string },
  resumed: ResumedRun | null,
  windowRunning: boolean,
): LiveTurn | null {
  const journalSteps = (anchor: number) =>
    anchor < 0 ? [] : runs.filter((run) => run.line > anchor).flatMap((run) => run.steps)

  if (sending && live.length > 0) {
    const named = indexOfLine(lines, turn.userEntryId)
    const finished =
      (turn.assistantEntryId.length > 0 &&
        runs.some((run) => run.id === turn.assistantEntryId)) ||
      (!windowRunning && named >= 0 && hasClosingReply(lines, named))
    if (finished) return null
    return {
      anchor: indexOfLine(lines, turn.userEntryId),
      userEntryId: turn.userEntryId,
      cue: plainText(pending).slice(0, 72),
      steps: live,
    }
  }

  if (resumed) {
    const named = resumed.userEntryId ? indexOfLine(lines, resumed.userEntryId) : -1
    const open = lastTurnAnchor(lines, windowRunning)
    if (resumed.done) {
      // The turn is over. The journal carries it, so the panel shows the
      // journal copy of that turn instead of a second one.
      if (!resumed.assistantEntryId) return null
      if (lines.some((line) => line.id === resumed.assistantEntryId)) return null
      const anchor = named >= 0 ? named : open
      if (anchor < 0) return null
      if (!windowRunning && hasClosingReply(lines, anchor)) return null
      const later = lines.slice(anchor + 1).some((line) => isTurnOpener(line))
      if (later) return null
      const steps = mergedSteps(journalSteps(anchor), resumed.steps)
      if (steps.length === 0) return null
      return {
        anchor,
        userEntryId: resumed.userEntryId || lines[anchor].id,
        cue: plainText(lines[anchor].text).slice(0, 72),
        steps,
      }
    }
    const anchor = named >= 0 ? named : open
    // While the window is still running, progress text beside tool calls writes
    // intermediate `theirs` entries into the journal. Only treat a trailing reply
    // as closing the turn once the window has actually stopped running.
    if (!windowRunning && anchor >= 0 && hasClosingReply(lines, anchor)) return null
    return {
      anchor,
      userEntryId: resumed.userEntryId || (anchor >= 0 ? lines[anchor].id : ''),
      cue: anchor >= 0 ? plainText(lines[anchor].text).slice(0, 72) : '',
      steps: mergedSteps(journalSteps(anchor), resumed.steps),
    }
  }

  if (windowRunning) {
    const anchor = lastTurnAnchor(lines, true)
    if (anchor < 0) return null
    return {
      anchor,
      userEntryId: lines[anchor].id,
      cue: plainText(lines[anchor].text).slice(0, 72),
      steps: journalSteps(anchor),
    }
  }
  return null
}

function indexOfLine(lines: Line[], id: string) {
  if (!id) return -1
  return lines.findIndex((line) => line.id === id)
}

function isTurnOpener(line: Line) {
  return line.side === 'mine' || (line.side === 'note' && Boolean(line.wakeLabel))
}

/**
 * The last user or internal-wake line opening the current turn.
 * When `allowProgressReply` is true (window is actively running), intermediate
 * assistant progress bubbles do not close the turn.
 */
function lastTurnAnchor(lines: Line[], allowProgressReply: boolean) {
  let anchor = -1
  for (let index = 0; index < lines.length; index += 1) {
    if (isTurnOpener(lines[index])) anchor = index
  }
  if (anchor < 0) return -1
  if (!allowProgressReply && hasClosingReply(lines, anchor)) return -1
  return anchor
}

function isActiveLiveStep(step: Step) {
  return step.title === '正在思考'
}

/**
 * Merge persisted journal steps with live socket steps while preserving true
 * chronological order. Never yank all completed Thinking rows into a wall at
 * the top: prepend only journal steps missing from `live` (e.g. older steps
 * trimmed from replay), keep `live` in chronological order, and drop empty
 * completed thinking placeholders.
 */
function mergedSteps(journal: Step[], live: Step[]) {
  if (journal.length === 0) return live
  if (live.length === 0) return journal
  const cleanedLive = live.filter(
    (step) =>
      !(isThinkingTitle(step.title) && !isActiveLiveStep(step) && step.body.trim().length === 0),
  )
  if (cleanedLive.length === 0) return journal
  const hasNonThinking = cleanedLive.some((step) => !isThinkingTitle(step.title))
  if (!hasNonThinking) {
    const active = cleanedLive.filter(isActiveLiveStep)
    const done = cleanedLive.filter((step) => !isActiveLiveStep(step))
    return [...done, ...journal, ...active]
  }
  const missingJournal = journal.filter((step) => findStep(cleanedLive, step) < 0)
  return [...missingJournal, ...cleanedLive]
}

function hasClosingReply(lines: Line[], anchor: number) {
  for (let index = anchor + 1; index < lines.length; index += 1) {
    if (lines[index].side === 'theirs' && !lines[index].hasToolCalls) return true
  }
  return false
}

function hasExpandableStepBody(step: Step) {
  return step.body.trim().length > 0 || (step.liveOutput?.trim().length ?? 0) > 0
}

const TimelineThinkingBlock = memo(function TimelineThinkingBlock({
  step,
  isLive,
}: {
  step: Step
  isLive: boolean
}) {
  const [expanded, setExpanded] = useState(false)
  const rawBody = (step.liveOutput ? joinReceipt(step.body, step.liveOutput) : step.body).trim()
  const isLong = rawBody.length > 260 || rawBody.split('\n').length > 5

  return (
    <div className="space-y-1.5">
      <div className="flex items-center gap-1.5 text-[12.5px] text-muted-foreground">
        {isLive ? (
          <Loader2 size={13} strokeWidth={1.7} className="shrink-0 animate-spin text-status-running" />
        ) : (
          <Brain size={13.5} strokeWidth={1.65} className="shrink-0 opacity-75" />
        )}
        <span className="font-medium text-muted-foreground">{isLive ? '正在推理' : '推理'}</span>
      </div>
      {rawBody ? (
        <div className="ps-0.5 text-[13px] leading-relaxed whitespace-pre-wrap break-words text-foreground/85">
          <div className={expanded || !isLong ? '' : 'line-clamp-5'}>{rawBody}</div>
          {isLong ? (
            <button
              type="button"
              onClick={() => setExpanded((current) => !current)}
              className="mt-1 text-[11.5px] text-muted-foreground transition-colors hover:text-foreground"
            >
              {expanded ? '收起推理' : '展开全部'}
            </button>
          ) : null}
        </div>
      ) : isLive ? (
        <div className="ps-0.5 text-[12.5px] text-muted-foreground/70">正在梳理思路…</div>
      ) : null}
    </div>
  )
})

const ProcessTimelineTree = memo(function ProcessTimelineTree({
  steps,
  live,
}: {
  steps: Step[]
  live: boolean
}) {
  const [toolsOpen, setToolsOpen] = useState(true)
  const [manualOpen, setManualOpen] = useState<ReadonlySet<string>>(() => new Set())
  const listRef = useRef<HTMLDivElement | null>(null)
  const pinnedBottomRef = useRef(true)
  const blocks = useMemo(() => buildProcessTimelineBlocks(steps, { live }), [live, steps])

  const lastStepId = steps[steps.length - 1]?.id ?? ''
  useEffect(() => {
    if (!live || !toolsOpen) return
    const el = listRef.current
    if (!el || !pinnedBottomRef.current) return
    el.scrollTop = el.scrollHeight
  }, [lastStepId, live, steps.length, toolsOpen])

  function toggleStep(step: Step) {
    setManualOpen((current) => {
      const next = new Set(current)
      if (next.has(step.id)) next.delete(step.id)
      else next.add(step.id)
      return next
    })
  }

  if (blocks.length === 0) return null

  return (
    <div className="space-y-3">
      {blocks.map((block, blockIndex) => {
        if (block.kind === 'thinking') {
          return (
            <TimelineThinkingBlock
              key={`think-${block.step.id}-${blockIndex}`}
              step={block.step}
              isLive={block.isLive}
            />
          )
        }
        const groupLabel = block.summary.headline || `执行了 ${block.items.length} 步`
        return (
          <div key={`tools-${blockIndex}`} className="min-w-0">
            <button
              type="button"
              aria-expanded={toolsOpen}
              onClick={() => setToolsOpen((current) => !current)}
              className="inline-flex max-w-full items-center gap-1.5 rounded-md py-0.5 pe-1.5 text-left text-[12.5px] text-muted-foreground transition-colors hover:text-foreground"
            >
              <Wrench size={13} strokeWidth={1.65} className="shrink-0 opacity-75" />
              <span className="min-w-0 truncate">{groupLabel}</span>
              {block.summary.failedCount > 0 ? (
                <span className="shrink-0 rounded bg-destructive/12 px-1 py-px text-[10px] font-medium text-destructive">
                  {block.summary.failedCount} 失败
                </span>
              ) : null}
              {block.summary.dangerCount > 0 ? (
                <span className="shrink-0 rounded border border-amber-500/35 bg-amber-500/12 px-1 py-px text-[10px] font-medium text-amber-700 dark:text-amber-300">
                  {block.summary.dangerCount} 项高危
                </span>
              ) : null}
              <ChevronDown
                size={12.5}
                strokeWidth={1.7}
                className={`shrink-0 opacity-65 transition-transform duration-150 ${
                  toolsOpen ? 'rotate-0 text-foreground/80' : '-rotate-90'
                }`}
              />
            </button>

            {toolsOpen ? (
              <div
                ref={live ? listRef : undefined}
                onScroll={
                  live
                    ? (event) => {
                        const target = event.currentTarget
                        pinnedBottomRef.current =
                          target.scrollHeight - target.scrollTop - target.clientHeight < 28
                      }
                    : undefined
                }
                className={`ms-[6px] mt-1.5 space-y-0.5 border-s border-border/60 ps-3 ${
                  live && block.items.length > 8 ? 'max-h-72 overflow-y-auto pe-1' : ''
                }`}
              >
                {block.items.map((item, idx) => (
                  <ActivityRow
                    key={item.step.id}
                    step={item.step}
                    isLast={idx === block.items.length - 1}
                    spinning={item.isLive}
                    open={manualOpen.has(item.step.id) && hasExpandableStepBody(item.step)}
                    onToggle={() => toggleStep(item.step)}
                  />
                ))}
              </div>
            ) : null}
          </div>
        )
      })}
    </div>
  )
})

const InlineTurnProcess = memo(function InlineTurnProcess({
  steps,
  startedAt,
  at,
}: {
  steps: Step[]
  startedAt: string
  at: string
}) {
  const [open, setOpen] = useState(false)
  const summary = useMemo(() => summarizeTurnSteps(steps), [steps])
  const hasToolSteps = summary.toolCount > 0
  const duration = durationLabel(startedAt, at)
  const stamp = !duration && at ? executionStamp(at) : ''
  const leadingLabel = duration || stamp

  if (steps.length === 0) return null

  const showInlineHeadline = Boolean(summary.headline) && (!open || !leadingLabel || !hasToolSteps)

  return (
    <div className="mb-1.5 min-w-0 w-full">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((current) => !current)}
        className="inline-flex max-w-full items-center gap-1.5 rounded-md py-0.5 pe-1.5 text-left text-[12.5px] text-muted-foreground transition-colors hover:text-foreground"
      >
        {leadingLabel ? (
          <span className="shrink-0 font-medium text-muted-foreground/90">{leadingLabel}</span>
        ) : null}
        {leadingLabel && showInlineHeadline ? <span className="shrink-0 opacity-45">·</span> : null}
        {showInlineHeadline ? <span className="min-w-0 truncate">{summary.headline}</span> : null}
        {summary.failedCount > 0 ? (
          <span className="shrink-0 rounded bg-destructive/12 px-1 py-px text-[10px] font-medium text-destructive">
            {summary.failedCount} 失败
          </span>
        ) : null}
        {summary.dangerCount > 0 ? (
          <span className="shrink-0 rounded border border-amber-500/35 bg-amber-500/12 px-1 py-px text-[10px] font-medium text-amber-700 dark:text-amber-300">
            {summary.dangerCount} 项高危
          </span>
        ) : null}
        <ChevronDown
          size={13}
          strokeWidth={1.7}
          className={`shrink-0 transition-transform duration-150 ${
            open ? 'rotate-0 text-foreground/80' : '-rotate-90 opacity-60'
          }`}
        />
      </button>

      {open ? (
        <div className="mt-2 mb-2.5 w-full ps-0.5">
          <ProcessTimelineTree steps={steps} live={false} />
        </div>
      ) : null}
    </div>
  )
})

const TurnChangedFilesCard = memo(function TurnChangedFilesCard({
  steps,
}: {
  steps: Step[]
}) {
  const changed = useMemo(() => extractTurnChangedFiles(steps), [steps])
  const fileLinkHandler = useContext(ChatFileLinkContext)
  const [expandedPaths, setExpandedPaths] = useState<ReadonlySet<string>>(() => new Set())
  const [copiedPath, setCopiedPath] = useState('')

  useEffect(() => {
    if (!copiedPath) return
    const timer = window.setTimeout(() => setCopiedPath(''), 1200)
    return () => window.clearTimeout(timer)
  }, [copiedPath])

  if (changed.files.length === 0) return null

  function toggleFile(path: string) {
    setExpandedPaths((current) => {
      const next = new Set(current)
      if (next.has(path)) next.delete(path)
      else next.add(path)
      return next
    })
  }

  return (
    <div className="mt-2 w-full overflow-hidden rounded-xl border border-border/70 bg-panel/45">
      <div className="flex items-center justify-between gap-2 px-3 py-2 text-[12px]">
        <div className="flex min-w-0 items-center gap-2">
          <span className="font-medium text-foreground/90">
            {changed.files.length} 个已更改的文件
          </span>
          {changed.totalAdded > 0 ? (
            <span className="font-mono text-[11px] font-medium text-[#1a7f37] dark:text-[#7ee787] tabular-nums">
              +{changed.totalAdded}
            </span>
          ) : null}
          {changed.totalRemoved > 0 ? (
            <span className="font-mono text-[11px] font-medium text-[#cf222e] dark:text-[#ffa198] tabular-nums">
              -{changed.totalRemoved}
            </span>
          ) : null}
        </div>
      </div>

      <div className="divide-y divide-border/45 border-t border-border/50">
        {changed.files.map((file) => {
          const isOpen = expandedPaths.has(file.path)
          const isCopied = copiedPath === file.path
          const RowIcon = file.kind === 'write' ? FilePenLine : FileDiff
          return (
            <div key={file.path}>
              <div className="flex items-center gap-1.5 px-3 py-1.5 transition-colors hover:bg-muted/35">
                <button
                  type="button"
                  aria-expanded={isOpen}
                  onClick={() => toggleFile(file.path)}
                  className="flex min-w-0 flex-1 items-center gap-2 text-left"
                >
                  <RowIcon
                    size={13.5}
                    strokeWidth={1.65}
                    className="shrink-0 text-muted-foreground"
                  />
                  <span className="shrink-0 text-[12.5px] font-medium text-foreground">
                    {file.fileName}
                  </span>
                  {file.dirPath ? (
                    <span
                      title={file.path}
                      className="min-w-0 flex-1 truncate font-mono text-[11px] text-muted-foreground/75"
                    >
                      {file.dirPath}
                    </span>
                  ) : (
                    <span className="flex-1" />
                  )}
                  <span className="flex shrink-0 items-center gap-1.5 font-mono text-[11px] tabular-nums">
                    {file.added > 0 ? (
                      <span className="font-medium text-[#1a7f37] dark:text-[#7ee787]">
                        +{file.added}
                      </span>
                    ) : null}
                    {file.removed > 0 ? (
                      <span className="font-medium text-[#cf222e] dark:text-[#ffa198]">
                        -{file.removed}
                      </span>
                    ) : null}
                    {file.extLabel ? (
                      <span className="text-[10px] text-muted-foreground/75">
                        {file.extLabel}
                      </span>
                    ) : null}
                  </span>
                  <ChevronDown
                    size={13}
                    strokeWidth={1.65}
                    className={`shrink-0 text-muted-foreground/70 transition-transform duration-150 ${
                      isOpen ? 'rotate-180 text-foreground' : ''
                    }`}
                  />
                </button>

                <button
                  type="button"
                  title="复制文件路径"
                  aria-label={isCopied ? '已复制路径' : `复制 ${file.fileName} 路径`}
                  onClick={(event) => {
                    event.stopPropagation()
                    void copyTextToClipboard(file.path).then((ok) => {
                      if (!ok) return
                      hapticSuccess()
                      setCopiedPath(file.path)
                    })
                  }}
                  className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground/75 transition-colors hover:bg-accent hover:text-foreground"
                >
                  {isCopied ? (
                    <Check size={12.5} strokeWidth={1.7} className="text-status-online" />
                  ) : (
                    <Copy size={12.5} strokeWidth={1.6} />
                  )}
                </button>

                {fileLinkHandler ? (
                  <button
                    type="button"
                    title="在文件面板打开"
                    aria-label={`打开 ${file.fileName}`}
                    onClick={(event) => {
                      event.stopPropagation()
                      fileLinkHandler.onOpenFile({
                        raw: file.path,
                        path: file.path,
                        displayDir: file.dirPath,
                        displayBase: file.fileName,
                        isDirectory: false,
                      })
                    }}
                    className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground/75 transition-colors hover:bg-accent hover:text-foreground"
                  >
                    <ArrowUpRight size={13} strokeWidth={1.6} />
                  </button>
                ) : null}
              </div>

              {isOpen ? (
                <div className="max-h-80 space-y-2 overflow-y-auto border-t border-border/45 bg-background/55 px-3 py-2">
                  {file.blocks.map((block, index) =>
                    block.kind === 'diff' ? (
                      <DiffBlock key={index} path="" lines={block.lines} frameless />
                    ) : (
                      <CodeBlock
                        key={index}
                        path=""
                        language={block.language}
                        code={block.code}
                        hidden={block.hidden}
                        frameless
                      />
                    ),
                  )}
                </div>
              ) : null}
            </div>
          )
        })}
      </div>
    </div>
  )
})

const InlineLiveProcess = memo(function InlineLiveProcess({
  steps,
  startedAt,
  usage,
}: {
  steps: Step[]
  startedAt?: number
  usage?: TokenUsage
}) {
  const [open, setOpen] = useState(false)
  const [fallbackStart] = useState(() => Date.now())
  const effectiveStart = startedAt && startedAt > 0 ? startedAt : fallbackStart
  const [now, setNow] = useState(() => Date.now())

  useEffect(() => {
    setNow(Date.now())
    const timer = window.setInterval(() => setNow(Date.now()), 200)
    return () => window.clearInterval(timer)
  }, [effectiveStart])

  const latest = steps[steps.length - 1]
  const thinking = latest ? isThinkingTitle(latest.title) : false
  const specialTone = latest ? latest.tone === 'steer' || latest.tone === 'warning' : false
  const commands = useMemo(
    () =>
      !latest
        ? EMPTY_STEPS.map(() => '')
        : thinking
          ? ['']
          : specialTone
            ? [latest.summary || latest.title]
            : shellLines(latest),
    [latest, specialTone, thinking],
  )
  const displayBody = useMemo(
    () =>
      !latest
        ? ''
        : latest.liveOutput
          ? joinReceipt(latest.body, latest.liveOutput)
          : latest.body,
    [latest],
  )
  const parsed = useMemo(
    () =>
      parseActivityCommand(commands[0] ?? '', {
        thinking,
        tone: latest?.tone,
        failed: Boolean(latest?.failed),
        body: displayBody,
      }),
    [commands, displayBody, latest?.failed, latest?.tone, thinking],
  )

  if (!latest) return null

  const activeLive = latest.tone !== 'warning'
  const usageText = formatUsageSummary(usage)
  const elapsedText = formatElapsed(effectiveStart, now)
  const liveLabel = activeLive ? '工作中' : '处理中'
  const rollingVerb = formatTimelineStepVerb(parsed.kind, {
    live: activeLive,
    failed: Boolean(latest.failed),
    fallbackLabel: parsed.label,
  })
  const rollingDetail = parsed.detail
  const rollingKey = `${latest.id}:${rollingVerb}:${rollingDetail}`

  return (
    <div className="mb-1.5 min-w-0 w-full">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((current) => !current)}
        className="group flex w-full items-center gap-2 rounded-lg px-1 py-1 text-left transition-colors hover:bg-muted/35"
      >
        <PixelWaveLoader />
        <ShimmerText className="shrink-0 text-[12.5px] font-medium">
          {liveLabel}
        </ShimmerText>
        <span className="shrink-0 font-mono text-[11.5px] text-muted-foreground tabular-nums">
          {elapsedText}
        </span>
        <span className="shrink-0 text-muted-foreground/40">·</span>
        <span className="relative h-5 min-w-0 flex-1 overflow-hidden">
          <span
            key={rollingKey}
            className="astmora-ticker-roll flex h-5 min-w-0 items-center gap-1.5 text-[12.5px]"
          >
            <span className="shrink-0 text-muted-foreground/90">{rollingVerb}</span>
            {rollingDetail ? (
              <span
                title={rollingDetail}
                className={`min-w-0 flex-1 truncate text-muted-foreground ${
                  latest.tone === 'warning' || latest.tone === 'steer' || parsed.kind === 'think'
                    ? 'text-[12px]'
                    : 'font-mono text-[12px]'
                }`}
              >
                {rollingDetail}
              </span>
            ) : null}
          </span>
        </span>
        <span className="flex shrink-0 items-center gap-1.5 font-mono text-[10.5px] text-muted-foreground/65 tabular-nums">
          {usageText ? <span className="hidden md:inline">{usageText} ·</span> : null}
          <span>第 {steps.length} 步</span>
          <ChevronDown
            size={13}
            strokeWidth={1.7}
            className={`shrink-0 transition-transform duration-150 ${
              open ? 'rotate-0 text-foreground/80' : '-rotate-90 opacity-65 group-hover:opacity-100'
            }`}
          />
        </span>
      </button>

      {open ? (
        <div className="mt-2 mb-2.5 w-full ps-0.5">
          <ProcessTimelineTree steps={steps} live />
        </div>
      ) : null}
    </div>
  )
})

function executionStamp(iso: string) {
  const date = new Date(iso)
  if (Number.isNaN(date.getTime())) return ''
  const time = date.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit', hour12: false })
  const now = new Date()
  if (sameDay(date, now)) return time
  const yesterday = new Date(now)
  yesterday.setDate(now.getDate() - 1)
  if (sameDay(date, yesterday)) return `昨天 ${time}`
  return `${date.getMonth() + 1}月${date.getDate()}日`
}

function translateSegment(segment: string) {
  const trimmed = segment.trim()
  const rules: Array<[RegExp, string]> = [
    [/^(?:删除定时)\s*(.*)$/, 'schedule remove $1'],
    [/^(?:列出定时)\s*(.*)$/, 'schedule list $1'],
    [/^(?:已写入|写入)\s*(.*)$/, 'write $1'],
    [/^(?:已读取|读取)\s*(.*)$/, 'read $1'],
    [/^(?:已编辑|编辑|修改)\s*(.*)$/, 'edit $1'],
    [/^(?:已执行|执行|终端)\s*(.*)$/, '$1'],
    [/^(?:搜索)\s*(.*)$/, 'search $1'],
    [/^(?:列出)\s*(.*)$/, 'list $1'],
    [/^(?:定时)\s*(.*)$/, 'schedule $1'],
    [/^(?:开分支)\s*(.*)$/, 'fork $1'],
    [/^(?:移除)\s*(.*)$/, 'remove $1'],
    [/^(?:通知)\s*(.*)$/, 'notify $1'],
    [/^(?:增加)\s*(.*)$/, 'add $1'],
    [/^(?:设置)\s*(.*)$/, 'set $1'],
    [/^(?:送到)\s*(.*)$/, 'send $1'],
    [/^(?:正在处理|处理了一步)\s*(.*)$/, '$1'],
  ]
  for (const [pattern, replacement] of rules) {
    if (pattern.test(trimmed)) return trimmed.replace(pattern, replacement).replace(/\s+/g, ' ').trim()
  }
  return trimmed
}

function shellLines(step: Step) {
  const raw = [step.title, step.summary].filter(Boolean).join(' ').replace(/\s+/g, ' ').trim()
  const parts = raw.split('→').map((part) => part.trim()).filter(Boolean)
  const lines = (parts.length > 0 ? parts : ['']).map((part) => {
    const command = translateSegment(part)
    if (command && /[A-Za-z0-9]/.test(command)) return command
    return step.failed ? 'failed' : ''
  })
  return lines.length > 0 ? lines : [step.failed ? 'failed' : '']
}

const ActivityRow = memo(function ActivityRow({
  step,
  isLast: _isLast,
  spinning,
  open,
  onToggle,
}: {
  step: Step
  isLast: boolean
  spinning: boolean
  open: boolean
  onToggle: (row: HTMLElement) => void
}) {
  const thinking = isThinkingTitle(step.title)
  const specialTone = step.tone === 'steer' || step.tone === 'warning'
  const commands = useMemo(
    () => (thinking ? [''] : specialTone ? [step.summary || step.title] : shellLines(step)),
    [specialTone, step, thinking],
  )
  const displayBody = useMemo(
    () => (step.liveOutput ? joinReceipt(step.body, step.liveOutput) : step.body),
    [step.body, step.liveOutput],
  )
  const expandable = displayBody.trim().length > 0
  return (
    <div className="relative">
      {commands.map((command, index) => (
        <ActivityCommand
          key={`${step.id}-${index}`}
          command={command}
          body={index === 0 ? displayBody : undefined}
          thinking={thinking}
          tone={step.tone}
          failed={step.failed}
          live={spinning && index === commands.length - 1}
          open={open}
          expandable={expandable}
          onToggle={onToggle}
        />
      ))}
      {open ? (
        thinking ? (
          <div className="mt-1 mb-1.5 ms-5 whitespace-pre-wrap break-words text-[12.5px] leading-relaxed text-foreground/80">
            {displayBody.trim()}
          </div>
        ) : (
          <ExecutionReceipt
            body={displayBody}
            failed={step.failed}
            frameless
            containerClassName="mt-1 mb-1.5 ms-5 rounded-lg border border-border/50 bg-panel/45 px-2.5 py-2"
          />
        )
      ) : null}
    </div>
  )
})

function stepKindIcon(kind: StepKind) {
  switch (kind) {
    case 'think':
      return Brain
    case 'terminal':
      return Terminal
    case 'read':
      return Eye
    case 'write':
      return FilePenLine
    case 'edit':
      return FileDiff
    case 'search':
      return Search
    case 'web':
    case 'browser':
      return Globe
    case 'schedule':
      return AlarmClock
    case 'memory':
      return Sparkles
    case 'agent':
      return ArrowRight
    case 'steer':
      return CornerDownRight
    case 'warning':
      return AlertTriangle
    default:
      return Wrench
  }
}

function ActivityCommand({
  command,
  body,
  thinking,
  tone,
  failed,
  live,
  open,
  expandable,
  onToggle,
}: {
  command: string
  body?: string
  thinking: boolean
  tone?: 'warning' | 'steer'
  failed: boolean
  live: boolean
  open: boolean
  expandable: boolean
  onToggle: (row: HTMLElement) => void
}) {
  const parsed = useMemo(
    () => parseActivityCommand(command, { thinking, tone, failed, body }),
    [body, command, failed, thinking, tone],
  )
  const isAmberWarning = tone === 'warning' && !failed
  const isSteerTone = tone === 'steer' && !failed
  const activeLive = live && tone !== 'warning'
  const Icon = activeLive ? Loader2 : stepKindIcon(parsed.kind)
  const verbText = formatTimelineStepVerb(parsed.kind, {
    live: activeLive,
    failed,
    fallbackLabel: parsed.label,
  })
  const detailText = parsed.detail

  return (
    <button
      type="button"
      className={`group relative flex min-h-6 w-full items-center gap-2 rounded-md px-1.5 py-0.5 text-left text-[12.5px] leading-5 transition-colors ${
        open ? 'bg-muted/55' : expandable ? 'hover:bg-muted/40' : 'cursor-default'
      } ${
        failed
          ? 'text-destructive'
          : isAmberWarning
            ? 'text-amber-700 dark:text-amber-300'
            : activeLive
              ? 'text-foreground'
              : 'text-muted-foreground'
      }`}
      aria-expanded={expandable ? open : undefined}
      onClick={(event) => {
        if (expandable) onToggle(event.currentTarget)
      }}
    >
      <Icon
        size={13}
        strokeWidth={1.65}
        className={`shrink-0 ${
          failed
            ? 'text-destructive'
            : isAmberWarning
              ? 'text-amber-600 dark:text-amber-400'
              : isSteerTone
                ? 'text-brand-bright'
                : activeLive
                  ? 'animate-spin text-status-running'
                  : open
                    ? 'text-foreground/85'
                    : 'text-muted-foreground/70 group-hover:text-foreground/80'
        }`}
      />

      <span className="relative flex min-w-0 flex-1 items-center gap-1.5">
        <span
          className={`shrink-0 text-[12.5px] ${
            failed
              ? 'font-medium text-destructive'
              : isAmberWarning
                ? 'font-medium text-amber-600 dark:text-amber-400'
                : isSteerTone
                  ? 'font-medium text-brand-bright'
                  : activeLive
                    ? 'font-medium text-foreground'
                    : 'text-muted-foreground/90'
          }`}
        >
          {verbText}
        </span>
        {parsed.badge ? (
          <span className="shrink-0 rounded bg-muted/80 px-1.5 py-px font-mono text-[10px] text-muted-foreground">
            {parsed.badge}
          </span>
        ) : null}
        {parsed.risks && parsed.risks.length > 0 ? (
          <span className="flex shrink-0 items-center gap-1">
            {parsed.risks.slice(0, 2).map((risk) => (
              <span
                key={risk.kind}
                className={`shrink-0 rounded border px-1.5 py-px text-[10px] font-medium ${
                  risk.severity === 'danger'
                    ? 'border-destructive/30 bg-destructive/10 text-destructive'
                    : 'border-amber-500/30 bg-amber-500/10 text-amber-700 dark:text-amber-300'
                }`}
              >
                {risk.label}
              </span>
            ))}
          </span>
        ) : null}
        {detailText ? (
          <span
            title={detailText}
            className={`min-w-0 flex-1 truncate ${
              tone === 'warning' || tone === 'steer' || parsed.kind === 'think'
                ? 'text-[12px]'
                : 'font-mono text-[12px]'
            } ${
              failed
                ? 'text-destructive/90'
                : open || activeLive
                  ? 'text-foreground/90'
                  : parsed.kind === 'think'
                    ? 'text-muted-foreground/70 group-hover:text-muted-foreground'
                    : 'text-foreground/80 group-hover:text-foreground'
            }`}
          >
            {detailText}
          </span>
        ) : null}
        {failed ? (
          <span className="shrink-0 rounded bg-destructive/12 px-1.5 py-px text-[10px] font-medium text-destructive">
            失败
          </span>
        ) : null}
      </span>

      {expandable ? (
        <ChevronDown
          size={12}
          strokeWidth={1.75}
          className={`shrink-0 text-muted-foreground/55 transition-all duration-150 ${
            open ? 'rotate-0 text-foreground/80' : '-rotate-90 opacity-0 group-hover:opacity-100'
          }`}
        />
      ) : null}
    </button>
  )
}

const ROSTER_KEY = 'astmora-roster-open'
const PROCESS_KEY = 'astmora-run-process'
const WORKBENCH_TAB_KEY = 'astmora-workbench-tab'

function readWorkbenchTab(): RightWorkbenchTab {
  try {
    const raw = localStorage.getItem(WORKBENCH_TAB_KEY)
    if (
      raw === 'assistant' ||
      raw === 'changes' ||
      raw === 'terminal' ||
      raw === 'browser' ||
      raw === 'screen' ||
      raw === 'files'
    )
      return raw
    if (raw && isWorkbenchPluginTabId(raw)) return raw
    return 'process'
  } catch {
    return 'process'
  }
}

function writeWorkbenchTab(tab: RightWorkbenchTab, setTab: (value: RightWorkbenchTab) => void) {
  setTab(tab)
  try {
    localStorage.setItem(WORKBENCH_TAB_KEY, tab)
  } catch {
    // Tab state still persists for this session when storage is blocked.
  }
}

function useIsDesktopXl() {
  const [matches, setMatches] = useState(() =>
    typeof window !== 'undefined' ? window.matchMedia('(min-width: 1280px)').matches : true,
  )

  useEffect(() => {
    const media = window.matchMedia('(min-width: 1280px)')
    const onChange = () => setMatches(media.matches)
    onChange()
    media.addEventListener('change', onChange)
    return () => media.removeEventListener('change', onChange)
  }, [])

  return matches
}


function readProcessOpen() {
  try {
    if (localStorage.getItem(PROCESS_KEY) === 'closed') return false
    if (window.matchMedia('(max-width: 767px)').matches) return false
    return true
  } catch {
    return true
  }
}

function writeProcessOpen(open: boolean, setOpen: (value: boolean) => void) {
  setOpen(open)
  try {
    localStorage.setItem(PROCESS_KEY, open ? 'open' : 'closed')
  } catch {
    // The panel still toggles for this view when storage is blocked.
  }
}

function readRosterOpen() {
  try {
    return localStorage.getItem(ROSTER_KEY) !== 'closed'
  } catch {
    return true
  }
}

function writeRosterOpen(open: boolean, setOpen: (value: boolean) => void) {
  setOpen(open)
  try {
    localStorage.setItem(ROSTER_KEY, open ? 'open' : 'closed')
  } catch {
    // The list still toggles for this view when storage is blocked.
  }
  window.dispatchEvent(new CustomEvent('astmora:roster-changed', { detail: { open } }))
}

type ComposerHandle = {
  blur: () => void
  insertContext: (text: string, incomingFiles?: File[]) => void
  openEngineModal: () => void
}

type SlashPopupItem =
  | {
      kind: 'command'
      key: string
      cmd: string
      argHint?: string
      title: string
      description: string
      shortcut?: string
      commandId: SlashCommandId
    }
  | {
      kind: 'agent'
      key: string
      agent: Agent
      title: string
      description: string
    }
  | {
      kind: 'device'
      key: string
      value: string
      title: string
      description: string
    }
  | {
      kind: 'mode'
      key: string
      value: SecurityPermissionMode
      title: string
      description: string
    }
  | {
      kind: 'plugin-command'
      key: string
      cmd: string
      argHint?: string
      title: string
      description: string
      pluginName: string
      command: ResolvedPluginSlashCommand
    }

const Composer = forwardRef<
  ComposerHandle,
  {
    name: string
    ready: boolean
    busy: boolean
    queue: QueuedSend[]
    pendingSteers?: string[]
    agents?: Agent[]
    onSlashCommand?: (id: SlashCommandId, arg: string) => void
    model: string
    defaultModel?: string
    models: string[]
    apiModels?: ApiModelMeta[]
    apiProviders: ApiProviderGroup[]
    apiRefreshing?: boolean
    onRefreshApi?: () => void
    onOpenSettings?: () => void
    effort: string
    securityMode: SecurityPermissionMode
    onSecurityMode: (mode: SecurityPermissionMode) => void
    agentDevice: string
    clients: WorkClient[]
    onRefreshPeers?: () => void
    onOpenDevices?: () => void
    acpDevice: string
    acpAgent: string
    acpMode: string
    acpModel: string
    localAcpAgents: AcpAgentOption[]
    acpAgents: AcpAgentOption[]
    acpProbing?: boolean
    onRefreshAcp?: (provider: string, deviceId?: string) => void
    lastAcpProvider?: string
    acpDisabled?: boolean
    onAcpAgent: (value: string, deviceId?: string) => void
    onAcpMode: (value: string) => void
    onAcpModel: (value: string) => void
    onSend: (message: string) => void
    onEnqueue: (message: string) => void
    onSteer?: (message: string) => void
    onSendNow: (message: string) => void
    onSendQueued: (id: string) => void
    onRemoveQueued: (id: string) => void
    onStop: () => void
    onOpenVoice?: () => void
    onModel: (value: string) => void
    onEffort: (value: string) => void
    onError?: (message: string) => void
  }
>(function Composer(
  { name, ready, busy, queue, pendingSteers = [], agents = [], onSlashCommand, model, defaultModel, models, apiModels, apiProviders, apiRefreshing, onRefreshApi, onOpenSettings, effort, securityMode, onSecurityMode, agentDevice, clients, onRefreshPeers, onOpenDevices, acpDevice, acpAgent, acpMode, acpModel, localAcpAgents, acpAgents, acpProbing, onRefreshAcp, lastAcpProvider, acpDisabled, onAcpAgent, onAcpMode, onAcpModel, onSend, onEnqueue, onSteer, onSendNow, onSendQueued, onRemoveQueued, onStop, onOpenVoice, onModel, onEffort, onError },
  ref,
) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const pluginsQuery = useQuery({
    queryKey: ['plugins'],
    queryFn: fetchPlugins,
    staleTime: 20_000,
    retry: false,
  })
  const installedPlugins = pluginsQuery.data?.plugins ?? []
  const [draft, setDraft] = useState('')
  const [files, setFiles] = useState<PendingAttachment[]>([])
  const [uploading, setUploading] = useState(false)
  const [choiceOpen, setChoiceOpen] = useState(false)
  const [engineModalOpen, setEngineModalOpen] = useState(false)
  const [modalEngineTab, setModalEngineTab] = useState<'api' | 'acp'>('api')
  const [acpScope, setAcpScope] = useState<'local' | 'remote'>('local')
  const [draftRemoteDevice, setDraftRemoteDevice] = useState('')
  const [rescanningRemote, setRescanningRemote] = useState(false)
  const [selectedApiProvider, setSelectedApiProvider] = useState('all')
  const [selectedModelPrefix, setSelectedModelPrefix] = useState('all')
  const [expandedPrefixGroups, setExpandedPrefixGroups] = useState<Record<string, boolean>>({})
  const [modelSearch, setModelSearch] = useState('')
  const [shooting, setShooting] = useState(false)
  const [selecting, setSelecting] = useState(false)
  const [slashIndex, setSlashIndex] = useState(0)
  const [slashDismissed, setSlashDismissed] = useState(false)
  const slashListRef = useRef<HTMLDivElement>(null)
  const draftRef = useRef<HTMLTextAreaElement>(null)
  const fileRef = useRef<HTMLInputElement>(null)
  const filesRef = useRef(files)
  const shotLock = useRef(false)
  const delivering = useRef(false)
  const alive = useRef(true)
  const lastPasteAtRef = useRef(0)
  const nativePasteLockRef = useRef(false)
  filesRef.current = files

  const isRemoteAcpDevice = (id: string) => Boolean(id && id !== 'local' && id !== 'server')
  const localAcpTarget = agentDevice ? 'local' : ''
  const acpPeerDevices = useMemo(() => {
    const filtered = clients.filter((item) => {
      if (!isRemotePeerClient(item)) return false
      if (isRemoteAcpDevice(acpDevice) && item.id === acpDevice) return true
      return item.online && peerClientHasAcp(item)
    })
    const deduped = dedupePeerClients(filtered, [
      isRemoteAcpDevice(acpDevice) ? acpDevice : '',
      agentDevice || '',
    ])
    return [...deduped].sort((a, b) => {
      if (agentDevice && a.id === agentDevice && b.id !== agentDevice) return -1
      if (agentDevice && b.id === agentDevice && a.id !== agentDevice) return 1
      if (a.online !== b.online) return a.online ? -1 : 1
      const aCount = a.acpAgents.filter((x) => x.available).length
      const bCount = b.acpAgents.filter((x) => x.available).length
      if (aCount !== bCount) return bCount - aCount
      return (a.name || a.id).localeCompare(b.name || b.id, 'zh')
    })
  }, [acpDevice, agentDevice, clients])
  const hasRemotePeers = acpPeerDevices.length > 0 || isRemoteAcpDevice(acpDevice)
  const onlineAcpPeers = useMemo(
    () => acpPeerDevices.filter((item) => item.online && peerClientHasAcp(item)),
    [acpPeerDevices],
  )
  const activeModalRemoteDevice =
    acpScope === 'remote'
      ? draftRemoteDevice || (isRemoteAcpDevice(acpDevice) ? acpDevice : '') || onlineAcpPeers[0]?.id || ''
      : ''
  const modalRemoteAgentsQuery = useQuery({
    queryKey: ['device-acp-agents', activeModalRemoteDevice],
    queryFn: () => listDeviceAcpAgents(activeModalRemoteDevice),
    enabled: engineModalOpen && acpScope === 'remote' && Boolean(activeModalRemoteDevice),
    staleTime: 15_000,
  })
  const modalAcpAgents = useMemo<AcpAgentOption[]>(() => {
    if (acpScope === 'local') return localAcpAgents
    if (!activeModalRemoteDevice) return []
    const fetched = modalRemoteAgentsQuery.data ?? []
    if (fetched.length > 0) return fetched
    const peer = clients.find((c) => c.id === activeModalRemoteDevice)
    if (!peer) return []
    return peer.acpAgents.map((a) => ({
      id: a.id,
      name: a.name,
      available: a.available,
      modes: [],
      models: [],
      currentMode: '',
      currentModel: '',
    }))
  }, [acpScope, activeModalRemoteDevice, clients, localAcpAgents, modalRemoteAgentsQuery.data])

  const openEnginePicker = useCallback(() => {
    setModelSearch('')
    setSelectedModelPrefix('all')
    setExpandedPrefixGroups({})
    setModalEngineTab(acpAgent && !acpDisabled ? 'acp' : 'api')
    const hasLocal = localAcpAgents.some((item) => item.available)
    if (isRemoteAcpDevice(acpDevice)) {
      setAcpScope('remote')
      setDraftRemoteDevice(acpDevice)
    } else if (acpDevice === 'local' || hasLocal || onlineAcpPeers.length === 0) {
      setAcpScope('local')
      setDraftRemoteDevice(onlineAcpPeers[0]?.id ?? '')
    } else {
      setAcpScope('remote')
      setDraftRemoteDevice(onlineAcpPeers[0].id)
    }
    const owner = apiProviders.find((group) => group.models.includes(model))
    setSelectedApiProvider(owner?.id ?? (apiProviders.length === 1 ? apiProviders[0].id : 'all'))
    setEngineModalOpen(true)
  }, [acpAgent, acpDevice, acpDisabled, apiProviders, localAcpAgents, model, onlineAcpPeers])

  useImperativeHandle(
    ref,
    () => ({
      blur: () => draftRef.current?.blur(),
      insertContext: (text: string, incomingFiles?: File[]) => {
        if (incomingFiles && incomingFiles.length > 0) {
          addFiles(incomingFiles)
        }
        const trimmed = text.trim()
        if (trimmed) {
          setDraft((prev) => (prev.trim() ? `${prev.trimEnd()}\n\n${trimmed}` : trimmed))
        }
        requestAnimationFrame(() => draftRef.current?.focus())
      },
      openEngineModal: openEnginePicker,
    }),
    [openEnginePicker],
  )

  const slashPopupItems = useMemo<SlashPopupItem[]>(() => {
    if (!onSlashCommand || !draft.startsWith('/') || draft.startsWith('//') || draft.includes('\n')) {
      return []
    }
    const argMode = getSlashArgMode(draft)
    if (argMode.kind === 'agent') {
      const needle = argMode.query
      const resolveName = (item: Agent) => {
        const peerName = item.deviceId
          ? (clients.find((c) => c.id === item.deviceId)?.name ?? '')
          : ''
        return displayName(item, peerName)
      }
      return sortAgents(agents)
        .filter((item) => {
          if (!needle) return true
          return [resolveName(item), item.id, item.roleName, subtitle(item)]
            .join(' ')
            .toLowerCase()
            .includes(needle)
        })
        .slice(0, 10)
        .map((item) => ({
          kind: 'agent',
          key: `agent:${item.id}`,
          agent: item,
          title: resolveName(item),
          description: subtitle(item) || item.id,
        }))
    }
    if (argMode.kind === 'device') {
      const needle = argMode.query
      const entries: SlashPopupItem[] = [
        {
          kind: 'device',
          key: 'device:server',
          value: 'server',
          title: 'Server（本机服务端）',
          description: '切回在服务端本机执行工具与命令',
        },
        ...clients.map((client) => ({
          kind: 'device' as const,
          key: `device:${client.id}`,
          value: client.id,
          title: client.name || client.id,
          description: `${client.os || client.kind || 'device'} · ${client.id}`,
        })),
      ]
      return entries.filter((entry) =>
        !needle
          ? true
          : `${entry.title} ${entry.description}`.toLowerCase().includes(needle),
      )
    }
    if (argMode.kind === 'mode') {
      const needle = argMode.query
      const modes: SlashPopupItem[] = [
        {
          kind: 'mode',
          key: 'mode:read_only',
          value: 'read_only',
          title: 'read_only（只读）',
          description: '禁止写入文件与执行破坏性命令',
        },
        {
          kind: 'mode',
          key: 'mode:workspace_write',
          value: 'workspace_write',
          title: 'workspace_write（工作区写入）',
          description: '允许在工作区读写文件，高危命令需审批',
        },
        {
          kind: 'mode',
          key: 'mode:danger_full_access',
          value: 'danger_full_access',
          title: 'danger_full_access（完全权限）',
          description: '跳过常规审批，直接执行所有操作',
        },
      ]
      return modes.filter((entry) =>
        !needle
          ? true
          : `${entry.title} ${entry.description}`.toLowerCase().includes(needle),
      )
    }
    return [
      ...matchSlashCommands(draft).map((spec) => ({
        kind: 'command' as const,
        key: `cmd:${spec.id}`,
        cmd: spec.cmd,
        argHint: spec.argHint,
        title: spec.title,
        description: spec.description,
        shortcut: spec.shortcut,
        commandId: spec.id,
      })),
      ...matchPluginSlashCommands(installedPlugins, draft).map((pc) => ({
        kind: 'plugin-command' as const,
        key: `plugin-slash:${pc.key}`,
        cmd: pc.cmd,
        argHint: pc.argHint,
        title: pc.title,
        description: pc.description,
        pluginName: pc.pluginName,
        command: pc,
      })),
    ]
  }, [agents, clients, draft, installedPlugins, onSlashCommand])

  const slashPopupOpen = ready && !uploading && !slashDismissed && slashPopupItems.length > 0

  useEffect(() => {
    setSlashIndex(0)
    setSlashDismissed(false)
  }, [draft])

  useEffect(() => {
    if (!slashPopupOpen) return
    const activeEl = slashListRef.current?.querySelector<HTMLElement>('[data-slash-active="true"]')
    activeEl?.scrollIntoView({ block: 'nearest' })
  }, [slashIndex, slashPopupOpen])

  function runPluginSlashCommand(command: ResolvedPluginSlashCommand, arg: string) {
    setDraft('')
    setSlashDismissed(false)
    onError?.('')
    void executePluginAction(command.pluginId, command.action, {
      navigate: (opts) => navigate(opts as never),
      plugins: installedPlugins,
      args: arg,
      onSendPrompt: (text) => {
        if (busy) onEnqueue(text)
        else onSend(text)
      },
      onInsertPrompt: (text) => {
        setDraft((prev) => (prev.trim() ? `${prev.trimEnd()}\n\n${text}` : text))
        requestAnimationFrame(() => draftRef.current?.focus())
      },
    }).catch((err: unknown) => {
      const msg = err instanceof Error ? err.message : '执行插件斜杠命令失败'
      onError?.(msg)
      dispatchPluginToast(msg, 'error')
    })
  }

  function runSlashPopupItem(item: SlashPopupItem) {
    if (item.kind === 'plugin-command') {
      if (item.argHint) {
        setDraft(`${item.cmd} `)
        requestAnimationFrame(() => draftRef.current?.focus())
        return
      }
      runPluginSlashCommand(item.command, '')
      requestAnimationFrame(() => draftRef.current?.focus())
      return
    }
    if (!onSlashCommand) return
    setDraft('')
    setSlashDismissed(false)
    onError?.('')
    if (item.kind === 'command') {
      onSlashCommand(item.commandId, '')
    } else if (item.kind === 'agent') {
      onSlashCommand('agents', item.agent.id)
    } else if (item.kind === 'device') {
      onSlashCommand('device', item.value)
    } else if (item.kind === 'mode') {
      onSlashCommand('mode', item.value)
    }
    requestAnimationFrame(() => draftRef.current?.focus())
  }

  function autocompleteSlashItem(item: SlashPopupItem) {
    if (item.kind === 'command' || item.kind === 'plugin-command') {
      setDraft(item.argHint ? `${item.cmd} ` : item.cmd)
    } else if (item.kind === 'agent') {
      setDraft(`/agent ${item.agent.id}`)
    } else if (item.kind === 'device') {
      setDraft(`/device ${item.value}`)
    } else if (item.kind === 'mode') {
      setDraft(`/mode ${item.value}`)
    }
    requestAnimationFrame(() => draftRef.current?.focus())
  }

  useEffect(() => {
    const onPluginCompose = (event: Event) => {
      if (!ready) return
      const detail = (event as CustomEvent<{ mode?: string; text?: string }>).detail
      const text = typeof detail?.text === 'string' ? detail.text.trim() : ''
      if (!text) return
      if (detail?.mode === 'send') {
        if (busy) onEnqueue(text)
        else onSend(text)
      } else {
        setDraft((prev) => (prev.trim() ? `${prev.trimEnd()}\n\n${text}` : text))
        requestAnimationFrame(() => draftRef.current?.focus())
      }
    }
    window.addEventListener(PLUGIN_CHAT_COMPOSE_EVENT, onPluginCompose)
    return () => window.removeEventListener(PLUGIN_CHAT_COMPOSE_EVENT, onPluginCompose)
  }, [busy, onEnqueue, onSend, ready])

  useEffect(() => {
    alive.current = true
    return () => {
      alive.current = false
      for (const item of filesRef.current) {
        if (item.preview) URL.revokeObjectURL(item.preview)
      }
    }
  }, [])

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const target = event.target
      if (target instanceof HTMLElement && target.closest('[role="listbox"], [role="dialog"]')) return
      if (!(event.ctrlKey || event.metaKey) || event.key.toLowerCase() !== 'l') return
      event.preventDefault()
      draftRef.current?.focus()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [])

  const takeScreenshotRef = useRef<() => void>(() => {})

  const addFilesRef = useRef<(list: File[] | FileList) => void>(() => {})
  addFilesRef.current = addFiles

  useEffect(() => {
    if (!isTauriDesktop() || typeof window === 'undefined') return
    const listen = (
      window as Window & {
        __TAURI__?: {
          event?: {
            listen?: <T = unknown>(
              event: string,
              cb: (ev: { payload?: T }) => void,
            ) => Promise<() => void>
          }
        }
      }
    ).__TAURI__?.event?.listen
    if (typeof listen !== 'function') return
    let cancelled = false
    const unlisteners: Array<() => void> = []
    void Promise.all([
      listen('desktop://screenshot-requested', () => {
        takeScreenshotRef.current()
      }),
      listen<DesktopImagePayload>('desktop://screenshot-captured', (ev) => {
        const payload = ev?.payload
        if (!payload?.data_base64) return
        try {
          const file = desktopPayloadToFile(payload, screenshotName())
          addFilesRef.current([file])
        } catch {
          // ignore malformed screenshot payload
        }
      }),
    ])
      .then((fns) => {
        if (cancelled) {
          for (const fn of fns) fn()
        } else {
          unlisteners.push(...fns)
        }
      })
      .catch(() => {})
    return () => {
      cancelled = true
      for (const fn of unlisteners) fn()
    }
  }, [])

  function takeScreenshot() {
    if (shotLock.current || selecting || shooting) return
    if (!ready || uploading) return
    onError?.('')
    if (usesDesktopShellScreenshot()) {
      void captureFromShell()
      return
    }
    setSelecting(true)
  }
  takeScreenshotRef.current = takeScreenshot

  async function captureFromShell() {
    if (shotLock.current) return
    shotLock.current = true
    setShooting(true)
    onError?.('')
    try {
      const file = await captureShellRegion()
      if (!alive.current || !file) return
      addFiles([file])
    } catch (caught) {
      if (!alive.current) return
      if (caught instanceof Error && caught.message === SHELL_SCREENSHOT_UNAVAILABLE) {
        setSelecting(true)
        return
      }
      onError?.(caught instanceof Error && caught.message ? caught.message : '没有截到画面')
    } finally {
      shotLock.current = false
      if (alive.current) setShooting(false)
    }
  }

  async function tryPasteNativeDesktopImage() {
    if (!isTauriDesktop() || !ready || uploading || nativePasteLockRef.current) return
    nativePasteLockRef.current = true
    try {
      const file = await readDesktopClipboardImage()
      if (!alive.current || !file) return
      addFiles([file])
    } catch (caught) {
      if (!alive.current) return
      onError?.(caught instanceof Error && caught.message ? caught.message : '粘贴图片失败')
    } finally {
      nativePasteLockRef.current = false
    }
  }

  function cancelScreenshot() {
    if (shotLock.current) return
    setSelecting(false)
  }

  async function confirmScreenshot(crop: ScreenshotCrop | null) {
    if (shotLock.current) return
    shotLock.current = true
    setSelecting(false)
    setShooting(true)
    onError?.('')
    try {
      await nextFrame()
      await nextFrame()
      if (!alive.current) return
      const file = await captureViewport(crop)
      if (!alive.current) return
      addFiles([file])
    } catch (caught) {
      onError?.(caught instanceof Error && caught.message ? caught.message : '没有截到画面')
    } finally {
      shotLock.current = false
      setShooting(false)
    }
  }

  function addFiles(list: FileList | File[]) {
    const incoming = Array.from(list)
    if (incoming.length === 0) return
    const accepted: PendingAttachment[] = []
    let rejected = ''
    for (const file of incoming) {
      const reason = attachmentLimitMessage(file)
      if (reason) {
        rejected = reason
        continue
      }
      accepted.push({
        id: randomUuid(),
        file,
        preview: file.type.startsWith('image/') ? URL.createObjectURL(file) : '',
      })
    }
    if (accepted.length > 0) setFiles((current) => [...current, ...accepted])
    onError?.(rejected)
  }

  function removeFile(id: string) {
    setFiles((current) => {
      const found = current.find((item) => item.id === id)
      if (found?.preview) URL.revokeObjectURL(found.preview)
      return current.filter((item) => item.id !== id)
    })
  }

  const canSteer = Boolean(onSteer) && !(acpAgent && !acpDisabled)

  async function deliver(mode: 'send' | 'queue' | 'steer' | 'now', overrideMessage?: string) {
    const message = (overrideMessage ?? draft).trim()
    if (delivering.current || !ready || uploading || (!message && files.length === 0)) return
    delivering.current = true
    setUploading(true)
    onError?.('')
    try {
      const uploaded = []
      for (const item of files) uploaded.push(await uploadChatFile(item.file))
      const text = composeAttachmentMessage(message, uploaded)
      if (!text) return
      for (const item of files) {
        if (item.preview) URL.revokeObjectURL(item.preview)
      }
      setDraft('')
      setFiles([])
      setChoiceOpen(false)
      if (mode === 'steer') {
        if (onSteer) onSteer(text)
        else onEnqueue(text)
      } else if (mode === 'now') onSendNow(text)
      else if (mode === 'queue') onEnqueue(text)
      else onSend(text)
    } catch (caught) {
      onError?.(caught instanceof Error ? caught.message : '附件没有传上去')
    } finally {
      delivering.current = false
      setUploading(false)
    }
  }

  function send() {
    if (!ready || uploading || (!draft.trim() && files.length === 0)) return
    if (files.length === 0 && onSlashCommand) {
      const parsed = parseSlashInput(draft)
      if (parsed.kind === 'command') {
        setDraft('')
        onError?.('')
        onSlashCommand(parsed.spec.id, parsed.arg)
        return
      }
      if (parsed.kind === 'unknown') {
        const pluginSlash = parsePluginSlashInput(installedPlugins, draft)
        if (pluginSlash) {
          runPluginSlashCommand(pluginSlash.command, pluginSlash.arg)
          return
        }
        onError?.(
          `未识别的命令 ${parsed.rawCmd}，输入 /help 查看全部命令，或以 // 开头发送普通文本`,
        )
        return
      }
      if (parsed.kind === 'escaped') {
        if (busy) {
          setChoiceOpen(true)
          return
        }
        void deliver('send', parsed.text)
        return
      }
    }
    if (busy) {
      setChoiceOpen(true)
      return
    }
    void deliver('send')
  }

  const hasDraft = Boolean(draft.trim() || files.length)
  const canPressSend = ready && !uploading && hasDraft

  return (
    <form
      className="shrink-0 px-5 pt-1 pb-[max(0.75rem,env(safe-area-inset-bottom))] md:px-8"
      onSubmit={(event) => {
        event.preventDefault()
        send()
      }}
    >
      <div className="mx-auto w-full max-w-[1440px]">
        {pendingSteers.length > 0 && (
          <ul className="mb-2 flex flex-col gap-1.5">
            {pendingSteers.map((steerText, index) => (
              <li
                key={`${index}-${steerText.slice(0, 24)}`}
                className="flex items-center gap-2 rounded-xl border border-brand/30 bg-brand/10 px-3 py-1.5 text-xs"
              >
                <CornerDownRight
                  size={13}
                  strokeWidth={1.75}
                  className="shrink-0 text-brand-bright"
                />
                <span className="shrink-0 font-medium text-brand-bright">
                  插队纠偏 · 待下轮注入
                </span>
                <p className="min-w-0 flex-1 truncate text-foreground" title={steerText}>
                  {queueLabel(steerText)}
                </p>
              </li>
            ))}
          </ul>
        )}
        {queue.length > 0 && (
          <ul className="mb-2 flex flex-col gap-1.5">
            {queue.map((item) => (
              <li
                key={item.id}
                className="flex items-center gap-2 rounded-xl border border-border bg-muted px-3 py-2"
              >
                <p className="min-w-0 flex-1 truncate text-sm" title={item.text}>
                  {queueLabel(item.text)}
                </p>
                <button
                  type="button"
                  className="shrink-0 text-xs text-muted-foreground hover:text-foreground"
                  onClick={() => onSendQueued(item.id)}
                >
                  立即发送
                </button>
                <button
                  type="button"
                  aria-label="移除这条排队消息"
                  className="inline-flex size-7 shrink-0 items-center justify-center rounded-lg text-muted-foreground hover:bg-accent hover:text-foreground"
                  onClick={() => onRemoveQueued(item.id)}
                >
                  <Trash2 size={14} strokeWidth={1.5} />
                </button>
              </li>
            ))}
          </ul>
        )}
        <div
          className="composer-shell relative rounded-2xl border border-border-accent/90 bg-card px-4 pt-3 pb-2.5 shadow-[var(--shadow-card)] transition-all duration-150 focus-within:border-brand/55 focus-within:ring-[3px] focus-within:ring-brand/14 dark:focus-within:border-brand-bright/45 dark:focus-within:ring-brand-bright/14"
          onPaste={(event) => {
            lastPasteAtRef.current = Date.now()
            if (!ready || uploading) return
            try {
              const pasted = pastedFiles(event.clipboardData)
              if (pasted.length > 0) {
                event.preventDefault()
                addFiles(pasted)
                return
              }
              const plain = event.clipboardData?.getData('text/plain') ?? ''
              if (!plain && isTauriDesktop()) {
                void tryPasteNativeDesktopImage()
              }
            } catch (caught) {
              onError?.(caught instanceof Error && caught.message ? caught.message : '粘贴图片失败')
            }
          }}
        >
        {slashPopupOpen && (
          <div
            role="listbox"
            aria-label="斜杠快捷命令"
            className="absolute inset-x-0 bottom-full z-30 mb-2 overflow-hidden rounded-2xl border border-border-accent/90 bg-popover/95 text-popover-foreground shadow-[var(--shadow-popover)] backdrop-blur-xl"
          >
            <div className="flex items-center justify-between border-b border-border/70 px-3 py-1.5 text-[11px] text-muted-foreground">
              <span className="inline-flex items-center gap-1.5 font-medium text-foreground">
                <Terminal size={11.5} strokeWidth={1.7} />
                <span>快捷命令</span>
              </span>
              <span className="hidden sm:inline">↑↓ 选择 · Tab 补全 · Enter 执行 · Esc 关闭</span>
            </div>
            <div ref={slashListRef} className="max-h-60 space-y-0.5 overflow-y-auto p-1">
              {slashPopupItems.map((item, idx) => {
                const active = idx === slashIndex
                return (
                  <button
                    key={item.key}
                    type="button"
                    role="option"
                    aria-selected={active}
                    data-slash-active={active ? 'true' : undefined}
                    onMouseEnter={() => setSlashIndex(idx)}
                    onMouseDown={(event) => {
                      event.preventDefault()
                      runSlashPopupItem(item)
                    }}
                    className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left transition-colors ${
                      active ? 'bg-muted text-foreground' : 'text-foreground/90 hover:bg-muted/60'
                    }`}
                  >
                    {item.kind === 'agent' ? (
                      <>
                        <Face name={item.title} seed={item.agent.id} className="size-6 shrink-0 text-[10px]" />
                        <span className="min-w-0 flex-1">
                          <span className="flex items-center gap-1.5">
                            <span className="truncate text-xs font-medium">{item.title}</span>
                            <span className="font-mono text-[10.5px] text-muted-foreground">
                              {item.agent.id}
                            </span>
                          </span>
                          <span className="block truncate text-[11px] text-muted-foreground">
                            {item.description}
                          </span>
                        </span>
                      </>
                    ) : item.kind === 'command' ? (
                      <>
                        <span className="min-w-28 shrink-0 font-mono text-xs font-medium text-foreground">
                          {item.cmd}
                          {item.argHint ? (
                            <span className="ms-1 font-normal text-[10.5px] text-muted-foreground">
                              {item.argHint}
                            </span>
                          ) : null}
                        </span>
                        <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">
                          <span className="me-1.5 text-foreground/90">{item.title}</span>
                          <span className="hidden sm:inline">· {item.description}</span>
                        </span>
                        {item.shortcut ? (
                          <kbd className="shrink-0 rounded border border-border-accent bg-background px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                            {item.shortcut}
                          </kbd>
                        ) : null}
                      </>
                    ) : item.kind === 'plugin-command' ? (
                      <>
                        <span className="min-w-28 shrink-0 font-mono text-xs font-medium text-brand dark:text-brand-bright">
                          {item.cmd}
                          {item.argHint ? (
                            <span className="ms-1 font-normal text-[10.5px] text-muted-foreground">
                              {item.argHint}
                            </span>
                          ) : null}
                        </span>
                        <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">
                          <span className="me-1.5 text-foreground/90">{item.title}</span>
                          <span className="hidden sm:inline">· {item.description}</span>
                        </span>
                        <span className="shrink-0 rounded bg-brand/10 px-1.5 py-0.5 text-[10px] font-medium text-brand dark:text-brand-bright">
                          {item.pluginName}
                        </span>
                      </>
                    ) : (
                      <>
                        <span className="min-w-36 shrink-0 font-mono text-xs font-medium text-foreground">
                          {item.title}
                        </span>
                        <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">
                          {item.description}
                        </span>
                      </>
                    )}
                  </button>
                )
              })}
            </div>
          </div>
        )}
        {files.length > 0 && (
          <div className="mb-2 flex gap-2 overflow-x-auto">
            {files.map((item) => (
              <div
                key={item.id}
                className="relative flex h-16 w-16 shrink-0 items-center justify-center overflow-hidden rounded-xl bg-muted"
              >
                {item.preview ? (
                  <img src={item.preview} alt={item.file.name} className="h-full w-full object-cover" />
                ) : (
                  <span className="line-clamp-3 px-1 text-center text-[10px] leading-3 break-all text-muted-foreground">
                    {item.file.name}
                  </span>
                )}
                <button
                  type="button"
                  aria-label={`移除 ${item.file.name}`}
                  disabled={uploading}
                  className="absolute end-0.5 top-0.5 inline-flex size-4 items-center justify-center rounded-full bg-foreground/70 text-background"
                  onClick={() => removeFile(item.id)}
                >
                  <X size={10} />
                </button>
              </div>
            ))}
          </div>
        )}
        <div>
          <textarea
            ref={draftRef}
            rows={2}
            value={draft}
            disabled={!ready || uploading}
            placeholder={ready ? `给${name}发消息，或输入 / 使用快捷命令` : '先选一个人'}
            className="block max-h-40 min-h-11 w-full resize-none overflow-x-hidden overflow-y-auto bg-transparent text-[15px] leading-6 outline-none placeholder:text-muted-foreground"
            onChange={(event) => setDraft(event.target.value)}
            onKeyDown={(event) => {
              if (
                (event.ctrlKey || event.metaKey) &&
                !event.altKey &&
                event.key.toLowerCase() === 'v' &&
                isTauriDesktop() &&
                ready &&
                !uploading
              ) {
                const pressedAt = Date.now()
                window.setTimeout(() => {
                  if (!alive.current || lastPasteAtRef.current >= pressedAt) return
                  void tryPasteNativeDesktopImage()
                }, 50)
              }
              if (slashPopupOpen && !event.nativeEvent.isComposing) {
                if (event.key === 'ArrowDown' || (event.ctrlKey && event.key.toLowerCase() === 'n')) {
                  event.preventDefault()
                  setSlashIndex((idx) => (idx + 1) % slashPopupItems.length)
                  return
                }
                if (event.key === 'ArrowUp' || (event.ctrlKey && event.key.toLowerCase() === 'p')) {
                  event.preventDefault()
                  setSlashIndex((idx) => (idx - 1 + slashPopupItems.length) % slashPopupItems.length)
                  return
                }
                if (event.key === 'Escape') {
                  event.preventDefault()
                  setSlashDismissed(true)
                  return
                }
                if (event.key === 'Tab') {
                  event.preventDefault()
                  const picked = slashPopupItems[slashIndex]
                  if (picked) autocompleteSlashItem(picked)
                  return
                }
                if (event.key === 'Enter' && !event.shiftKey) {
                  event.preventDefault()
                  const picked = slashPopupItems[slashIndex]
                  if (picked) runSlashPopupItem(picked)
                  return
                }
              }
              if (
                !isTouchComposer &&
                event.key === 'Enter' &&
                !event.shiftKey &&
                !event.nativeEvent.isComposing
              ) {
                event.preventDefault()
                void send()
              }
            }}
          />
        </div>
        <div className="flex flex-wrap items-center gap-0.5 pt-1">
          <input
            ref={fileRef}
            type="file"
            multiple
            className="hidden"
            onChange={(event) => {
              if (event.target.files) addFiles(event.target.files)
              event.target.value = ''
            }}
          />
          <button
            type="button"
            aria-label="添加附件"
            disabled={!ready || uploading}
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-40"
            onClick={() => fileRef.current?.click()}
          >
            <Paperclip size={15} strokeWidth={1.5} />
          </button>
          <button
            type="button"
            aria-label="截图"
            disabled={!ready || uploading || shooting || selecting}
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-40"
            onClick={takeScreenshot}
          >
            {shooting ? <Loader2 size={15} strokeWidth={1.5} className="animate-spin" /> : <Scan size={15} strokeWidth={1.5} />}
          </button>
          <button
            type="button"
            aria-label="选择模型与引擎"
            title={(() => {
              if (acpAgent && !acpDisabled) {
                const effectiveBrain = isRemoteAcpDevice(acpDevice) ? acpDevice : ''
                const effectiveHands = agentDevice || ''
                const computeName = effectiveBrain
                  ? clients.find((c) => c.id === effectiveBrain)?.name || effectiveBrain
                  : '本机'
                const handsName = effectiveHands
                  ? clients.find((c) => c.id === effectiveHands)?.name || effectiveHands
                  : '本机'
                if (effectiveBrain !== effectiveHands) {
                  return `ACP 跨机算力共享：${computeName} 推理 → ${handsName} 执行`
                }
                return effectiveBrain ? `ACP 算力共享 · ${computeName}` : '选择模型与引擎'
              }
              const activeMeta = apiModels?.find((m) => m.id === model)
              if (activeMeta?.providerId.startsWith('share.') || model.startsWith('share~')) {
                const owner = apiProviders.find((g) => g.models.includes(model))
                const upstream = activeMeta?.upstreamModel || model.split('~')[3] || model
                return owner ? `算力共享 API · ${owner.name} / ${upstream}` : `算力共享 API · ${upstream}`
              }
              return model ? `模型与引擎 · ${model}` : '选择模型与引擎'
            })()}
            disabled={!ready || busy}
            onClick={openEnginePicker}
            className={`inline-flex h-7 max-w-64 items-center gap-1.5 rounded-lg border px-2 text-xs transition-colors disabled:opacity-40 ${
              acpAgent && !acpDisabled
                ? 'border-border/75 bg-secondary/65 text-foreground/90 hover:bg-secondary'
                : 'border-transparent text-muted-foreground hover:bg-muted hover:text-foreground'
            }`}
          >
            {(acpAgent && !acpDisabled && (isRemoteAcpDevice(acpDevice) || Boolean(agentDevice))) ||
            (!(acpAgent && !acpDisabled) && model.startsWith('share~')) ? (
              <Globe size={12.5} strokeWidth={1.6} className="shrink-0 text-brand dark:text-brand-bright" />
            ) : acpAgent && !acpDisabled ? (
              <span className="size-1.5 shrink-0 rounded-full bg-brand dark:bg-brand-bright" aria-hidden />
            ) : (
              <Zap size={13} strokeWidth={1.5} className="shrink-0" />
            )}
            <span className="truncate font-normal">
              {acpAgent && !acpDisabled
                ? (() => {
                    const summary = acpActiveModelSummary(acpModel, acpAgent, acpAgents, Boolean(acpProbing))
                    const effectiveBrain = isRemoteAcpDevice(acpDevice) ? acpDevice : ''
                    const effectiveHands = agentDevice || ''
                    const computeName = effectiveBrain
                      ? clients.find((c) => c.id === effectiveBrain)?.name || effectiveBrain
                      : '本机'
                    const handsName = effectiveHands
                      ? clients.find((c) => c.id === effectiveHands)?.name || effectiveHands
                      : '本机'
                    if (effectiveBrain !== effectiveHands) {
                      return `${summary} · ${computeName} → ${handsName}`
                    }
                    if (!effectiveBrain) return summary
                    return `${summary} · ${computeName}`
                  })()
                : (() => {
                    if (!model) return '默认模型'
                    const activeMeta = apiModels?.find((m) => m.id === model)
                    if (activeMeta?.providerId.startsWith('share.') || model.startsWith('share~')) {
                      const owner = apiProviders.find((g) => g.models.includes(model))
                      const peerShort = owner?.name.split(' · ')[0] || ''
                      const upstream =
                        activeMeta?.upstreamModel ||
                        (() => {
                          const part = model.split('~')[3]
                          if (!part) return model
                          try {
                            return decodeURIComponent(part)
                          } catch {
                            return part
                          }
                        })()
                      return peerShort ? `${upstream} · ${peerShort}` : upstream
                    }
                    return model
                  })()}
            </span>
            <ChevronDown size={12} strokeWidth={1.6} className="shrink-0 opacity-70" />
          </button>
          {!(acpAgent && !acpDisabled) ? (
            <>
              <MenuSelect
                label="思考程度"
                icon={<Brain size={14} strokeWidth={1.5} className="shrink-0" />}
                value={effort}
                display={effortLabel(effort)}
                disabled={!ready || busy}
                options={[
                  ['low', '低'],
                  ['high', '高'],
                  ['max', '最深'],
                ]}
                onChange={onEffort}
              />
              <MenuSelect
                label="权限模式"
                icon={<ShieldCheck size={14} strokeWidth={1.5} className="shrink-0" />}
                tone={securityMode === 'danger_full_access' ? 'brand' : 'plain'}
                emphasized={securityMode === 'danger_full_access'}
                value={securityMode}
                display={securityModeLabel(securityMode)}
                disabled={!ready || busy}
                options={[
                  ['read_only', '只读'],
                  ['workspace_write', '工作区写入'],
                  ['danger_full_access', '完全权限'],
                ]}
                onChange={(value) => onSecurityMode(value as SecurityPermissionMode)}
              />
            </>
          ) : (() => {
            const acpModes = acpPermissionOptions(acpAgent, acpAgents)
            const effectiveAcpMode = acpMode || acpDefaultModeValue(acpAgent, acpAgents)
            const activeLabel =
              acpModes.find(([id]) => id === effectiveAcpMode)?.[1] ?? effectiveAcpMode
            return (
              <MenuSelect
                label="权限模式"
                icon={<ShieldCheck size={14} strokeWidth={1.5} className="shrink-0" />}
                tone="brand"
                emphasized={effectiveAcpMode === 'full-access' || effectiveAcpMode === 'bypassPermissions'}
                value={effectiveAcpMode}
                display={activeLabel}
                disabled={!ready || busy}
                options={acpModes}
                onChange={onAcpMode}
              />
            )
          })()}
          <div className="ms-auto flex items-center gap-1.5">
            {onOpenVoice && (
              <button
                type="button"
                aria-label="语音对话"
                title={`与${name || '智能中枢'}语音对话`}
                disabled={!ready}
                onClick={onOpenVoice}
                className="inline-flex size-7 items-center justify-center rounded-full text-muted-foreground transition-colors hover:bg-emerald-600/12 hover:text-emerald-700 disabled:opacity-40 dark:hover:text-emerald-400"
              >
                <AudioLines size={15} strokeWidth={1.7} />
              </button>
            )}
            {busy && !hasDraft ? (
              <button
                type="button"
                aria-label="暂停"
                className="inline-flex size-7 items-center justify-center rounded-full text-foreground hover:bg-muted"
                onClick={onStop}
              >
                <CircleStop size={17} strokeWidth={1.5} />
              </button>
            ) : (
              <button
                type="submit"
                aria-label={uploading ? '正在上传' : '发送'}
                disabled={!canPressSend}
                className={`inline-flex size-7 items-center justify-center rounded-full transition-opacity ${
                  canPressSend
                    ? 'bg-foreground text-background hover:opacity-90'
                    : 'bg-muted text-muted-foreground opacity-40'
                }`}
              >
                {uploading ? <Loader2 size={15} strokeWidth={1.75} className="animate-spin" /> : <ArrowUp size={15} strokeWidth={2} />}
              </button>
            )}
          </div>
        </div>
        </div>
      </div>
      {selecting && (
        <ScreenshotSelectLayer onCancel={cancelScreenshot} onCapture={(crop) => void confirmScreenshot(crop)} />
      )}
      <Dialog
        open={choiceOpen}
        onOpenChange={(open) => {
          if (!uploading || open) setChoiceOpen(open)
        }}
      >
        <DialogContent
          className="max-w-sm"
          onOpenAutoFocus={(event) => event.preventDefault()}
        >
          <DialogHeader>
            <DialogTitle>这条消息怎么发</DialogTitle>
            <DialogDescription>
              {canSteer
                ? '窗口正在回复。推荐「插队纠偏」不打断当前进度，在下一轮工具边界直接注入；也可排队或打断重发。'
                : '窗口正在回复。可以立即发送，或先排在输入框上方。'}
            </DialogDescription>
          </DialogHeader>
          <DialogFooter className="flex-wrap gap-2">
            <button
              type="button"
              className="inline-flex h-8 min-w-18 items-center justify-center rounded-lg border border-border-accent px-3 text-xs font-normal text-foreground transition-colors hover:bg-muted disabled:opacity-40"
              disabled={uploading}
              onClick={() => void deliver('queue')}
            >
              加入队列
            </button>
            {canSteer ? (
              <>
                <button
                  type="button"
                  className="inline-flex h-8 min-w-18 items-center justify-center rounded-lg border border-border-accent px-3 text-xs font-normal text-foreground transition-colors hover:bg-muted disabled:opacity-40"
                  disabled={uploading}
                  onClick={() => void deliver('now')}
                >
                  打断重发
                </button>
                <button
                  type="button"
                  className="inline-flex h-8 min-w-18 items-center justify-center rounded-lg bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-40"
                  disabled={uploading}
                  onClick={() => void deliver('steer')}
                >
                  插队纠偏
                </button>
              </>
            ) : (
              <button
                type="button"
                className="inline-flex h-8 min-w-18 items-center justify-center rounded-lg bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-40"
                disabled={uploading}
                onClick={() => void deliver('now')}
              >
                立即发送
              </button>
            )}
          </DialogFooter>
        </DialogContent>
      </Dialog>
      <Dialog
        open={engineModalOpen}
        onOpenChange={(open) => {
          setEngineModalOpen(open)
          if (!open) setModelSearch('')
        }}
      >
        <DialogContent
          className="sm:max-w-lg"
          onOpenAutoFocus={(event) => event.preventDefault()}
        >
          <DialogHeader>
            <DialogTitle>模型与引擎</DialogTitle>
            <DialogDescription>
              按当前窗口选择 API 或 ACP 引擎及对应模型。
            </DialogDescription>
          </DialogHeader>
          {(() => {
            const hasLocalAcp = localAcpAgents.some((item) => item.available)
            const hasAcp =
              !acpDisabled &&
              (hasLocalAcp ||
                onlineAcpPeers.length > 0 ||
                hasRemotePeers ||
                Boolean(acpAgent))
            const isAcp = !acpDisabled && (Boolean(acpAgent) || modalEngineTab === 'acp')
            const modalMatchesLiveHost =
              (acpScope === 'local' && !isRemoteAcpDevice(acpDevice)) ||
              (acpScope === 'remote' && Boolean(activeModalRemoteDevice) && acpDevice === activeModalRemoteDevice)
            const activeProviderInModal = modalMatchesLiveHost ? acpAgent : ''
            const acpProviders = acpProviderOptions(activeProviderInModal, modalAcpAgents)
            const rawAcpModels = acpModelOptions(
              modalMatchesLiveHost ? acpModel : '',
              activeProviderInModal,
              modalAcpAgents,
            )
            const acpDefaultRow = rawAcpModels.find(([id]) => id === 'default') ?? null
            const acpNamedRows = rawAcpModels.filter(([id]) => id !== 'default')
            const allAcpPrefixGroups = groupModelsByPrefix(
              acpNamedRows,
              ([id]) => id,
              ([, label]) => label,
            )
            const activeAcpPrefix =
              selectedModelPrefix !== 'all' &&
              allAcpPrefixGroups.some((g) => g.key === selectedModelPrefix)
                ? selectedModelPrefix
                : 'all'
            const needle = modelSearch.trim().toLowerCase()
            const scopedAcpGroups =
              activeAcpPrefix === 'all'
                ? allAcpPrefixGroups
                : allAcpPrefixGroups.filter((g) => g.key === activeAcpPrefix)
            const filteredAcpGroups = needle
              ? scopedAcpGroups
                  .map((g) => ({
                    ...g,
                    entries: g.entries.filter(
                      (e) =>
                        e.id.toLowerCase().includes(needle) ||
                        e.fullLabel.toLowerCase().includes(needle) ||
                        g.label.toLowerCase().includes(needle),
                    ),
                  }))
                  .filter((g) => g.entries.length > 0)
              : scopedAcpGroups
            const acpMatchedCount = filteredAcpGroups.reduce((acc, g) => acc + g.entries.length, 0)
            const activeAcpModelId = acpModel || 'default'
            const defaultExpandedAcpKey =
              allAcpPrefixGroups.find((g) => g.entries.some((e) => e.id === activeAcpModelId))?.key ??
              allAcpPrefixGroups[0]?.key ??
              ''
            const collapseAcpByDefault =
              !needle && activeAcpPrefix === 'all' && allAcpPrefixGroups.length > 1 && acpNamedRows.length > 18

            const activeApiGroup =
              selectedApiProvider !== 'all'
                ? apiProviders.find((group) => group.id === selectedApiProvider) ?? null
                : null
            const scopedApiModels = activeApiGroup ? activeApiGroup.models : models
            const allApiPrefixGroups = groupModelsByPrefix(
              scopedApiModels,
              (item) => item,
              (item) => apiModels?.find((meta) => meta.id === item)?.upstreamModel || item,
            )
            const activeApiPrefix =
              selectedModelPrefix !== 'all' &&
              allApiPrefixGroups.some((g) => g.key === selectedModelPrefix)
                ? selectedModelPrefix
                : 'all'
            const scopedApiPrefixGroups =
              activeApiPrefix === 'all'
                ? allApiPrefixGroups
                : allApiPrefixGroups.filter((g) => g.key === activeApiPrefix)
            const filteredApiGroups = needle
              ? scopedApiPrefixGroups
                  .map((g) => ({
                    ...g,
                    entries: g.entries.filter((e) => {
                      const ownerName = apiProviders.find((p) => p.models.includes(e.id))?.name ?? ''
                      return (
                        e.id.toLowerCase().includes(needle) ||
                        e.fullLabel.toLowerCase().includes(needle) ||
                        ownerName.toLowerCase().includes(needle) ||
                        g.label.toLowerCase().includes(needle)
                      )
                    }),
                  }))
                  .filter((g) => g.entries.length > 0)
              : scopedApiPrefixGroups
            const apiMatchedCount = filteredApiGroups.reduce((acc, g) => acc + g.entries.length, 0)
            const defaultExpandedApiKey =
              allApiPrefixGroups.find((g) => g.entries.some((e) => e.id === model))?.key ??
              allApiPrefixGroups[0]?.key ??
              ''
            const collapseApiByDefault =
              !needle && activeApiPrefix === 'all' && allApiPrefixGroups.length > 1 && scopedApiModels.length > 18

            const isGroupExpanded = (scope: 'api' | 'acp', key: string, defaultKey: string, collapseDefault: boolean) => {
              if (needle || (scope === 'api' ? activeApiPrefix : activeAcpPrefix) !== 'all') return true
              const mapKey = `${scope}:${key}`
              if (mapKey in expandedPrefixGroups) return expandedPrefixGroups[mapKey]
              return collapseDefault ? key === defaultKey : true
            }
            const toggleGroupExpanded = (scope: 'api' | 'acp', key: string, current: boolean) => {
              const mapKey = `${scope}:${key}`
              setExpandedPrefixGroups((prev) => ({ ...prev, [mapKey]: !current }))
            }
            const resetPrefixFilter = () => {
              setModelSearch('')
              setSelectedModelPrefix('all')
              setExpandedPrefixGroups({})
            }

            return (
              <div className="min-w-0 space-y-4">
                {hasAcp ? (
                  <div className="space-y-1.5">
                    <div className="text-xs font-medium text-muted-foreground">引擎类型</div>
                    <div className="grid grid-cols-2 gap-1.5 rounded-lg bg-muted/60 p-1">
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => {
                          setModalEngineTab('api')
                          if (acpAgent) {
                            resetPrefixFilter()
                            onAcpAgent('api')
                          }
                        }}
                        className={`inline-flex h-8 items-center justify-center gap-1.5 rounded-md text-xs font-medium transition-colors disabled:opacity-40 ${
                          !isAcp
                            ? 'bg-background text-foreground shadow-xs'
                            : 'text-muted-foreground hover:text-foreground'
                        }`}
                      >
                        <Zap size={13} strokeWidth={1.6} />
                        API
                      </button>
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => {
                          setModalEngineTab('acp')
                          if (!acpAgent) {
                            resetPrefixFilter()
                            const preferredLocal =
                              (lastAcpProvider &&
                                localAcpAgents.find((item) => item.id === lastAcpProvider && item.available)?.id) ||
                              localAcpAgents.find((item) => item.available)?.id ||
                              ''
                            if (preferredLocal) {
                              setAcpScope('local')
                              onAcpAgent(preferredLocal, localAcpTarget)
                              return
                            }
                            const firstPeer = onlineAcpPeers[0]
                            const firstPeerProvider =
                              (lastAcpProvider &&
                                firstPeer?.acpAgents.find((a) => a.id === lastAcpProvider && a.available)?.id) ||
                              firstPeer?.acpAgents.find((a) => a.available)?.id ||
                              ''
                            if (firstPeer && firstPeerProvider) {
                              setAcpScope('remote')
                              setDraftRemoteDevice(firstPeer.id)
                              onAcpAgent(firstPeerProvider, firstPeer.id)
                            } else if (hasRemotePeers) {
                              setAcpScope('remote')
                            }
                          }
                        }}
                        className={`inline-flex h-8 items-center justify-center gap-1.5 rounded-md text-xs font-medium transition-colors disabled:opacity-40 ${
                          isAcp
                            ? 'bg-brand/15 text-brand-bright shadow-xs ring-1 ring-brand/30'
                            : 'text-muted-foreground hover:text-foreground'
                        }`}
                      >
                        <SquareTerminal size={13} strokeWidth={1.6} />
                        ACP
                      </button>
                    </div>
                  </div>
                ) : null}

                {isAcp ? (
                  <>
                    <div className="space-y-1.5">
                      <div className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                        <span>算力节点</span>
                        <span className="text-[11px] font-normal opacity-80">已接入设备算力共享</span>
                      </div>
                      <div className="grid grid-cols-2 gap-1.5 rounded-lg bg-muted/60 p-1">
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => {
                            setAcpScope('local')
                            resetPrefixFilter()
                            if (isRemoteAcpDevice(acpDevice)) {
                              const preferredLocal =
                                (acpAgent &&
                                  localAcpAgents.find((item) => item.id === acpAgent && item.available)?.id) ||
                                (lastAcpProvider &&
                                  localAcpAgents.find((item) => item.id === lastAcpProvider && item.available)?.id) ||
                                localAcpAgents.find((item) => item.available)?.id ||
                                ''
                              if (preferredLocal) {
                                onAcpAgent(preferredLocal, localAcpTarget)
                              }
                            }
                          }}
                          className={`inline-flex h-8 items-center justify-center gap-1.5 rounded-md text-xs font-medium transition-colors disabled:opacity-40 ${
                            acpScope === 'local'
                              ? 'bg-background text-foreground shadow-xs'
                              : 'text-muted-foreground hover:text-foreground'
                          }`}
                        >
                          <Laptop size={13} strokeWidth={1.6} />
                          <span className="truncate">Local · 本机</span>
                        </button>
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => {
                            setAcpScope('remote')
                            resetPrefixFilter()
                            const targetPeer =
                              (acpDevice && acpPeerDevices.find((p) => p.id === acpDevice)) ||
                              onlineAcpPeers[0] ||
                              null
                            if (targetPeer) {
                              setDraftRemoteDevice(targetPeer.id)
                              if (acpDevice !== targetPeer.id) {
                                const nextProvider =
                                  (acpAgent &&
                                    targetPeer.acpAgents.find((a) => a.id === acpAgent && a.available)?.id) ||
                                  (lastAcpProvider &&
                                    targetPeer.acpAgents.find((a) => a.id === lastAcpProvider && a.available)?.id) ||
                                  targetPeer.acpAgents.find((a) => a.available)?.id ||
                                  ''
                                if (nextProvider) {
                                  onAcpAgent(nextProvider, targetPeer.id)
                                }
                              }
                            }
                          }}
                          className={`inline-flex h-8 items-center justify-center gap-1.5 rounded-md text-xs font-medium transition-colors disabled:opacity-40 ${
                            acpScope === 'remote'
                              ? 'bg-brand/15 text-brand-bright shadow-xs ring-1 ring-brand/30'
                              : 'text-muted-foreground hover:text-foreground'
                          }`}
                        >
                          <Globe size={13} strokeWidth={1.6} />
                          <span>已接入设备</span>
                          {onlineAcpPeers.length > 0 && (
                            <span className="rounded bg-background/70 px-1 font-mono text-[10px] tabular-nums opacity-85">
                              {onlineAcpPeers.length}
                            </span>
                          )}
                        </button>
                      </div>
                    </div>

                    {(() => {
                      const modalBrain = acpScope === 'remote' ? activeModalRemoteDevice : ''
                      const effectiveHands = agentDevice || ''
                      if (!modalBrain && !effectiveHands) return null
                      if (modalBrain === effectiveHands) return null
                      const computeLabel = modalBrain
                        ? clients.find((c) => c.id === modalBrain)?.name || modalBrain
                        : '本机'
                      const handsLabel = effectiveHands
                        ? clients.find((c) => c.id === effectiveHands)?.name || effectiveHands
                        : '本机'
                      return (
                        <div className="rounded-lg border border-brand/30 bg-brand/8 px-3 py-2 text-[11px] leading-relaxed text-brand-bright">
                          跨机算力共享已启用：ACP 在「{computeLabel}」推理，文件与终端工具自动通过 MCP 路由到「{handsLabel}」执行。
                        </div>
                      )
                    })()}

                    {acpScope === 'remote' ? (
                      <div className="space-y-1.5">
                        <div className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                          <span>远程设备（含可用 ACP）</span>
                          <button
                            type="button"
                            disabled={busy || rescanningRemote}
                            onClick={() => {
                              setRescanningRemote(true)
                              onRefreshPeers?.()
                              const target = activeModalRemoteDevice
                              if (target) {
                                void listDeviceAcpAgents(target, true)
                                  .then((fresh) => {
                                    queryClient.setQueryData(['device-acp-agents', target], fresh)
                                  })
                                  .finally(() => setRescanningRemote(false))
                              } else {
                                window.setTimeout(() => setRescanningRemote(false), 350)
                              }
                            }}
                            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
                          >
                            <RefreshCw
                              size={10.5}
                              strokeWidth={1.7}
                              className={rescanningRemote ? 'animate-spin' : ''}
                            />
                            <span>刷新设备</span>
                          </button>
                        </div>
                        {acpPeerDevices.length > 0 ? (
                          <div className="max-h-36 space-y-1 overflow-y-auto rounded-lg border border-border-accent p-1">
                            {acpPeerDevices.map((peer) => {
                              const selectedPeer = peer.id === activeModalRemoteDevice
                              const availNames = peer.acpAgents
                                .filter((a) => a.available)
                                .map((a) => a.name || a.id)
                              const isAgentBound = Boolean(agentDevice && peer.id === agentDevice)
                              return (
                                <button
                                  key={peer.id}
                                  type="button"
                                  disabled={busy || (!peer.online && !selectedPeer)}
                                  onClick={() => {
                                    setDraftRemoteDevice(peer.id)
                                    resetPrefixFilter()
                                    if (!peer.online) return
                                    const nextProvider =
                                      (acpAgent &&
                                        peer.acpAgents.find((a) => a.id === acpAgent && a.available)?.id) ||
                                      (lastAcpProvider &&
                                        peer.acpAgents.find((a) => a.id === lastAcpProvider && a.available)?.id) ||
                                      peer.acpAgents.find((a) => a.available)?.id ||
                                      ''
                                    if (nextProvider) {
                                      onAcpAgent(nextProvider, peer.id)
                                    }
                                  }}
                                  className={`flex w-full items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors disabled:opacity-45 ${
                                    selectedPeer
                                      ? 'bg-brand/15 font-medium text-brand-bright'
                                      : 'text-foreground hover:bg-muted/70'
                                  }`}
                                >
                                  <div className="flex min-w-0 flex-1 items-center gap-2">
                                    <span
                                      className={`size-1.5 shrink-0 rounded-full ${
                                        peer.online ? 'bg-emerald-500' : 'bg-muted-foreground/45'
                                      }`}
                                    />
                                    <span className="truncate">{peer.name || peer.id}</span>
                                    {peer.os ? (
                                      <span className="shrink-0 rounded bg-muted px-1 py-0.5 text-[10px] font-normal text-muted-foreground">
                                        {peer.os}
                                      </span>
                                    ) : null}
                                    {isAgentBound ? (
                                      <span className="shrink-0 rounded bg-brand/15 px-1 py-0.5 text-[10px] font-normal text-brand-bright">
                                        绑定设备
                                      </span>
                                    ) : null}
                                    {!peer.online ? (
                                      <span className="shrink-0 text-[10px] font-normal text-muted-foreground">
                                        离线
                                      </span>
                                    ) : null}
                                  </div>
                                  <div className="flex shrink-0 items-center gap-1.5">
                                    {availNames.length > 0 && (
                                      <span className="max-w-36 truncate text-[11px] font-normal text-muted-foreground">
                                        {availNames.join(' · ')}
                                      </span>
                                    )}
                                    {selectedPeer && (
                                      <Check size={13} strokeWidth={2} className="shrink-0 text-brand-bright" />
                                    )}
                                  </div>
                                </button>
                              )
                            })}
                          </div>
                        ) : (
                          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-dashed border-border-accent px-3 py-2.5 text-xs text-muted-foreground">
                            <span className="min-w-0 flex-1">
                              暂无其他在线设备的可用 ACP；可在「模型与引擎 → 算力分享」接入他人算力密钥，或在「设备管理」组网连入其他电脑。
                            </span>
                            <div className="flex shrink-0 items-center gap-1.5">
                              {onOpenSettings ? (
                                <button
                                  type="button"
                                  onClick={() => {
                                    setEngineModalOpen(false)
                                    onOpenSettings()
                                  }}
                                  className="shrink-0 rounded-md border border-border bg-background px-2 py-1 text-[11px] text-foreground hover:bg-muted"
                                >
                                  去算力分享
                                </button>
                              ) : null}
                              {onOpenDevices ? (
                                <button
                                  type="button"
                                  onClick={() => {
                                    setEngineModalOpen(false)
                                    onOpenDevices()
                                  }}
                                  className="shrink-0 rounded-md border border-border bg-background px-2 py-1 text-[11px] text-foreground hover:bg-muted"
                                >
                                  去设备管理
                                </button>
                              ) : null}
                            </div>
                          </div>
                        )}
                      </div>
                    ) : null}

                    <div className="space-y-1.5">
                      <div className="text-xs font-medium text-muted-foreground">ACP 提供商</div>
                      {acpProviders.length > 0 ? (
                        <div className="flex flex-wrap gap-1.5">
                          {acpProviders.map(([id, label]) => {
                            const active = modalMatchesLiveHost && id === acpAgent
                            return (
                              <button
                                key={id}
                                type="button"
                                disabled={busy || (acpScope === 'remote' && !activeModalRemoteDevice)}
                                onClick={() => {
                                  if (!active) {
                                    resetPrefixFilter()
                                    onAcpAgent(id, acpScope === 'remote' ? activeModalRemoteDevice : localAcpTarget)
                                  }
                                }}
                                className={`inline-flex h-7 items-center gap-1 rounded-md border px-2.5 text-xs transition-colors disabled:opacity-40 ${
                                  active
                                    ? 'border-brand/45 bg-brand/15 font-medium text-brand-bright'
                                    : 'border-border-accent bg-transparent text-muted-foreground hover:bg-muted hover:text-foreground'
                                }`}
                              >
                                {label}
                              </button>
                            )
                          })}
                        </div>
                      ) : (
                        <div className="rounded-lg border border-dashed border-border-accent px-3 py-2 text-xs text-muted-foreground">
                          {acpScope === 'local'
                            ? '本机暂未检测到可用 ACP，可切换到 Remote 共享其他设备算力。'
                            : '请先选择上方一台在线且含 ACP 的设备。'}
                        </div>
                      )}
                    </div>

                    <div className="min-w-0 space-y-1.5">
                      <div className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                        <span>模型</span>
                        {acpProbing ? (
                          <span className="inline-flex items-center gap-1 text-[11px] font-normal">
                            <Loader2 size={11} className="animate-spin" />
                            正在探测模型列表…
                          </span>
                        ) : onRefreshAcp && activeProviderInModal ? (
                          <button
                            type="button"
                            disabled={busy}
                            onClick={() =>
                              onRefreshAcp(
                                activeProviderInModal,
                                acpScope === 'remote' ? activeModalRemoteDevice : '',
                              )
                            }
                            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
                          >
                            <RefreshCw size={10.5} strokeWidth={1.7} />
                            <span>重新探测</span>
                          </button>
                        ) : null}
                      </div>
                      {rawAcpModels.length > 6 ? (
                        <div className="relative">
                          <Search
                            size={13}
                            className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground"
                          />
                          <Input
                            value={modelSearch}
                            onChange={(e) => setModelSearch(e.target.value)}
                            placeholder="搜索模型…"
                            className="h-8 pl-8 text-xs"
                          />
                        </div>
                      ) : null}
                      {allAcpPrefixGroups.length > 1 ? (
                        <div className="flex max-h-24 flex-wrap items-center gap-1 overflow-y-auto">
                          <button
                            type="button"
                            disabled={busy}
                            onClick={() => setSelectedModelPrefix('all')}
                            className={`inline-flex h-6 shrink-0 items-center gap-1 rounded-md border px-2 text-[11px] transition-colors disabled:opacity-40 ${
                              activeAcpPrefix === 'all'
                                ? 'border-brand/45 bg-brand/15 font-medium text-brand-bright'
                                : 'border-border-accent bg-transparent text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                            }`}
                          >
                            <span>全部</span>
                            <span className="font-mono text-[10px] opacity-70 tabular-nums">
                              {acpNamedRows.length}
                            </span>
                          </button>
                          {allAcpPrefixGroups.map((group) => {
                            const active = activeAcpPrefix === group.key
                            return (
                              <button
                                key={group.key}
                                type="button"
                                disabled={busy}
                                onClick={() => setSelectedModelPrefix(group.key)}
                                className={`inline-flex h-6 shrink-0 items-center gap-1 rounded-md border px-2 text-[11px] transition-colors disabled:opacity-40 ${
                                  active
                                    ? 'border-brand/45 bg-brand/15 font-medium text-brand-bright'
                                    : 'border-border-accent bg-transparent text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                                }`}
                              >
                                <span>{group.label}</span>
                                <span className="font-mono text-[10px] opacity-70 tabular-nums">
                                  {group.entries.length}
                                </span>
                              </button>
                            )
                          })}
                        </div>
                      ) : null}
                      <div className="max-h-60 space-y-0.5 overflow-x-hidden overflow-y-auto rounded-lg border border-border-accent p-1">
                        {acpDefaultRow && (!needle || acpDefaultRow[1].toLowerCase().includes(needle)) ? (
                          <button
                            key={acpDefaultRow[0]}
                            type="button"
                            disabled={busy}
                            onClick={() => {
                              onAcpModel(acpDefaultRow[0])
                              setEngineModalOpen(false)
                            }}
                            className={`flex w-full items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors disabled:opacity-40 ${
                              activeAcpModelId === 'default'
                                ? 'bg-brand/12 font-medium text-brand-bright'
                                : 'text-foreground hover:bg-muted'
                            }`}
                          >
                            <span className="min-w-0 flex-1 truncate">{acpDefaultRow[1]}</span>
                            {activeAcpModelId === 'default' ? (
                              <Check size={13} strokeWidth={2} className="shrink-0" />
                            ) : null}
                          </button>
                        ) : null}
                        {filteredAcpGroups.map((group) => {
                          const showHeader = allAcpPrefixGroups.length > 1
                          const expanded = showHeader
                            ? isGroupExpanded('acp', group.key, defaultExpandedAcpKey, collapseAcpByDefault)
                            : true
                          const hasSelected = group.entries.some((e) => e.id === activeAcpModelId)
                          return (
                            <div key={group.key} className="space-y-0.5">
                              {showHeader ? (
                                <button
                                  type="button"
                                  disabled={busy}
                                  onClick={() => toggleGroupExpanded('acp', group.key, expanded)}
                                  className="flex w-full items-center justify-between gap-2 rounded-md px-2 py-1 text-left text-[11px] font-medium text-muted-foreground transition-colors hover:bg-muted/60 hover:text-foreground"
                                >
                                  <span className="inline-flex min-w-0 items-center gap-1">
                                    {expanded ? (
                                      <ChevronDown size={11} className="shrink-0 opacity-75" />
                                    ) : (
                                      <ChevronRight size={11} className="shrink-0 opacity-75" />
                                    )}
                                    <span className="truncate">{group.label}</span>
                                    {hasSelected && !expanded ? (
                                      <span className="size-1.5 shrink-0 rounded-full bg-brand-bright" />
                                    ) : null}
                                  </span>
                                  <span className="shrink-0 rounded bg-muted px-1.5 py-0.2 font-mono text-[10px] text-muted-foreground tabular-nums">
                                    {group.entries.length}
                                  </span>
                                </button>
                              ) : null}
                              {expanded
                                ? group.entries.map((entry) => {
                                    const active = activeAcpModelId === entry.id
                                    return (
                                      <button
                                        key={entry.id}
                                        type="button"
                                        title={entry.fullLabel}
                                        disabled={busy}
                                        onClick={() => {
                                          onAcpModel(entry.id)
                                          setEngineModalOpen(false)
                                        }}
                                        className={`flex w-full items-center justify-between gap-2 rounded-md py-1.5 text-left text-xs transition-colors disabled:opacity-40 ${
                                          showHeader ? 'ps-5 pe-2.5' : 'px-2.5'
                                        } ${
                                          active
                                            ? 'bg-brand/12 font-medium text-brand-bright'
                                            : 'text-foreground hover:bg-muted'
                                        }`}
                                      >
                                        <span className="min-w-0 flex-1 truncate">{entry.displayLabel}</span>
                                        {active ? <Check size={13} strokeWidth={2} className="shrink-0" /> : null}
                                      </button>
                                    )
                                  })
                                : null}
                            </div>
                          )
                        })}
                        {acpMatchedCount === 0 && (!acpDefaultRow || Boolean(needle)) ? (
                          <div className="px-2.5 py-3 text-center text-xs text-muted-foreground">
                            没有匹配的模型
                          </div>
                        ) : null}
                      </div>
                    </div>
                  </>
                ) : (
                  <>
                    {apiProviders.length > 0 ? (
                      <div className="space-y-1.5">
                        <div className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                          <span>API 渠道</span>
                          {onRefreshApi ? (
                            <button
                              type="button"
                              disabled={busy || apiRefreshing}
                              onClick={onRefreshApi}
                              className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
                            >
                              <RefreshCw
                                size={10.5}
                                strokeWidth={1.7}
                                className={apiRefreshing ? 'animate-spin' : ''}
                              />
                              <span>{apiRefreshing ? '扫描中…' : '扫描模型'}</span>
                            </button>
                          ) : null}
                        </div>
                        <div className="flex flex-wrap gap-1.5">
                          {apiProviders.length > 1 ? (
                            <button
                              type="button"
                              disabled={busy}
                              onClick={() => {
                                resetPrefixFilter()
                                setSelectedApiProvider('all')
                              }}
                              className={`inline-flex h-7 max-w-full shrink-0 items-center gap-1 rounded-md border px-2.5 text-xs transition-colors disabled:opacity-40 ${
                                selectedApiProvider === 'all' || !activeApiGroup
                                  ? 'border-foreground/30 bg-muted font-medium text-foreground'
                                  : 'border-border-accent bg-transparent text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                              }`}
                            >
                              <span>全部</span>
                              <span className="font-mono text-[10px] opacity-65 tabular-nums">
                                {models.length}
                              </span>
                            </button>
                          ) : null}
                          {apiProviders.map((group) => {
                            const active = activeApiGroup?.id === group.id
                            const isShared = group.id.startsWith('share.')
                            const displayName =
                              group.id === 'astmora-official'
                                ? '官方渠道'
                                : group.id === 'env-default' && group.name === 'env-default'
                                  ? '默认渠道'
                                  : group.name
                            return (
                              <button
                                key={group.id}
                                type="button"
                                title={`${displayName} (${group.models.length} 个模型)`}
                                disabled={busy}
                                onClick={() => {
                                  resetPrefixFilter()
                                  setSelectedApiProvider(group.id)
                                }}
                                className={`inline-flex h-7 max-w-full min-w-0 items-center gap-1.5 rounded-md border px-2.5 text-xs transition-colors disabled:opacity-40 ${
                                  active
                                    ? 'border-foreground/30 bg-muted font-medium text-foreground'
                                    : 'border-border-accent bg-transparent text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                                }`}
                              >
                                {isShared ? (
                                  <Globe size={11.5} strokeWidth={1.6} className="shrink-0 opacity-75" />
                                ) : null}
                                <span className="min-w-0 truncate">{displayName}</span>
                                <span className="shrink-0 font-mono text-[10px] opacity-65 tabular-nums">
                                  {group.models.length}
                                </span>
                              </button>
                            )
                          })}
                        </div>
                      </div>
                    ) : null}

                    <div className="min-w-0 space-y-1.5">
                      <div className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                        <span>模型</span>
                        {apiProviders.length === 0 && onRefreshApi ? (
                          <button
                            type="button"
                            disabled={busy || apiRefreshing}
                            onClick={onRefreshApi}
                            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
                          >
                            <RefreshCw
                              size={10.5}
                              strokeWidth={1.7}
                              className={apiRefreshing ? 'animate-spin' : ''}
                            />
                            <span>{apiRefreshing ? '扫描中…' : '刷新'}</span>
                          </button>
                        ) : null}
                      </div>
                      {scopedApiModels.length > 6 ? (
                        <div className="relative">
                          <Search
                            size={13}
                            className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground"
                          />
                          <Input
                            value={modelSearch}
                            onChange={(e) => setModelSearch(e.target.value)}
                            placeholder="搜索模型…"
                            className="h-8 pl-8 text-xs"
                          />
                        </div>
                      ) : null}
                      {allApiPrefixGroups.length > 1 ? (
                        <div className="flex max-h-24 flex-wrap items-center gap-1 overflow-y-auto">
                          <button
                            type="button"
                            disabled={busy}
                            onClick={() => setSelectedModelPrefix('all')}
                            className={`inline-flex h-6 shrink-0 items-center gap-1 rounded-md border px-2 text-[11px] transition-colors disabled:opacity-40 ${
                              activeApiPrefix === 'all'
                                ? 'border-foreground/30 bg-muted font-medium text-foreground'
                                : 'border-border-accent bg-transparent text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                            }`}
                          >
                            <span>全部</span>
                            <span className="font-mono text-[10px] opacity-70 tabular-nums">
                              {scopedApiModels.length}
                            </span>
                          </button>
                          {allApiPrefixGroups.map((group) => {
                            const active = activeApiPrefix === group.key
                            return (
                              <button
                                key={group.key}
                                type="button"
                                disabled={busy}
                                onClick={() => setSelectedModelPrefix(group.key)}
                                className={`inline-flex h-6 shrink-0 items-center gap-1 rounded-md border px-2 text-[11px] transition-colors disabled:opacity-40 ${
                                  active
                                    ? 'border-foreground/30 bg-muted font-medium text-foreground'
                                    : 'border-border-accent bg-transparent text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                                }`}
                              >
                                <span>{group.label}</span>
                                <span className="font-mono text-[10px] opacity-70 tabular-nums">
                                  {group.entries.length}
                                </span>
                              </button>
                            )
                          })}
                        </div>
                      ) : null}
                      <div className="max-h-60 space-y-0.5 overflow-x-hidden overflow-y-auto rounded-lg border border-border-accent p-1">
                        {filteredApiGroups.map((group) => {
                          const showHeader = allApiPrefixGroups.length > 1
                          const expanded = showHeader
                            ? isGroupExpanded('api', group.key, defaultExpandedApiKey, collapseApiByDefault)
                            : true
                          const hasSelected = group.entries.some((e) => e.id === model)
                          return (
                            <div key={group.key} className="space-y-0.5">
                              {showHeader ? (
                                <button
                                  type="button"
                                  disabled={busy}
                                  onClick={() => toggleGroupExpanded('api', group.key, expanded)}
                                  className="flex w-full items-center justify-between gap-2 rounded-md px-2 py-1 text-left text-[11px] font-medium text-muted-foreground transition-colors hover:bg-muted/60 hover:text-foreground"
                                >
                                  <span className="inline-flex min-w-0 items-center gap-1">
                                    {expanded ? (
                                      <ChevronDown size={11} className="shrink-0 opacity-75" />
                                    ) : (
                                      <ChevronRight size={11} className="shrink-0 opacity-75" />
                                    )}
                                    <span className="truncate">{group.label}</span>
                                    {hasSelected && !expanded ? (
                                      <span className="size-1.5 shrink-0 rounded-full bg-foreground" />
                                    ) : null}
                                  </span>
                                  <span className="shrink-0 rounded bg-muted px-1.5 py-0.2 font-mono text-[10px] text-muted-foreground tabular-nums">
                                    {group.entries.length}
                                  </span>
                                </button>
                              ) : null}
                              {expanded
                                ? group.entries.map((entry) => {
                                    const item = entry.id
                                    const active = item === model
                                    const meta = apiModels?.find((m) => m.id === item)
                                    const ctxLabel =
                                      meta && meta.contextTokens > 0
                                        ? meta.contextTokens >= 1_000_000
                                          ? `${(meta.contextTokens / 1_000_000).toFixed(meta.contextTokens % 1_000_000 === 0 ? 0 : 1)}M`
                                          : `${Math.round(meta.contextTokens / 1000)}k`
                                        : ''
                                    const protoLabel = formatProtocolLabel(meta?.protocol)
                                    const isSharedModel =
                                      meta?.providerId.startsWith('share.') || item.startsWith('share~')
                                    const sharedOwner = isSharedModel
                                      ? apiProviders.find((p) => p.models.includes(item))
                                      : undefined
                                    const sharedBadge =
                                      isSharedModel && !activeApiGroup
                                        ? sharedOwner?.name.split(' · ')[0] || '共享'
                                        : ''
                                    return (
                                      <button
                                        key={item}
                                        type="button"
                                        title={sharedOwner ? `${sharedOwner.name} / ${entry.displayLabel}` : item}
                                        disabled={busy}
                                        onClick={() => {
                                          onModel(item)
                                          setEngineModalOpen(false)
                                        }}
                                        className={`flex w-full items-center justify-between gap-2 rounded-md py-1.5 text-left text-xs transition-colors disabled:opacity-40 ${
                                          showHeader ? 'ps-5 pe-2.5' : 'px-2.5'
                                        } ${
                                          active
                                            ? 'bg-muted font-medium text-foreground'
                                            : 'text-foreground hover:bg-muted/70'
                                        }`}
                                      >
                                        <span className="flex min-w-0 flex-1 items-center gap-1.5">
                                          <span className="truncate">{entry.displayLabel}</span>
                                          {sharedBadge ? (
                                            <span className="inline-flex shrink-0 items-center gap-0.5 rounded bg-muted px-1.5 py-0.5 text-[10px] font-normal text-muted-foreground">
                                              <Globe size={9.5} strokeWidth={1.6} className="opacity-75" />
                                              <span className="max-w-28 truncate">{sharedBadge}</span>
                                            </span>
                                          ) : null}
                                          {defaultModel && item === defaultModel ? (
                                            <span className="shrink-0 text-[10.5px] font-normal text-muted-foreground">
                                              默认
                                            </span>
                                          ) : null}
                                        </span>
                                        <span className="flex shrink-0 items-center gap-1.5">
                                          {ctxLabel ? (
                                            <span className="rounded bg-background/80 px-1 py-0.5 font-mono text-[10px] text-muted-foreground tabular-nums">
                                              {ctxLabel}
                                            </span>
                                          ) : null}
                                          {protoLabel ? (
                                            <span className="rounded bg-background/80 px-1 py-0.5 text-[10px] text-muted-foreground">
                                              {protoLabel}
                                            </span>
                                          ) : null}
                                          {active ? <Check size={13} strokeWidth={2} className="shrink-0" /> : null}
                                        </span>
                                      </button>
                                    )
                                  })
                                : null}
                            </div>
                          )
                        })}
                        {apiMatchedCount === 0 ? (
                          <div className="space-y-2 px-2.5 py-4 text-center text-xs text-muted-foreground">
                            <p>{models.length === 0 ? '尚未配置 API 模型渠道' : '没有匹配的模型'}</p>
                            {models.length === 0 && onOpenSettings ? (
                              <button
                                type="button"
                                onClick={() => {
                                  setEngineModalOpen(false)
                                  onOpenSettings()
                                }}
                                className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border-accent bg-background px-2.5 text-xs text-foreground transition-colors hover:bg-muted"
                              >
                                <Settings size={12} strokeWidth={1.6} />
                                <span>前往设置配置 API 渠道</span>
                              </button>
                            ) : null}
                          </div>
                        ) : null}
                      </div>
                    </div>
                  </>
                )}
              </div>
            )
          })()}
        </DialogContent>
      </Dialog>
    </form>
  )
})

function queueLabel(text: string) {
  const line = text.split('\n').find((item) => item.trim()) ?? text
  return line.trim()
}

function ScreenshotSelectLayer({
  onCancel,
  onCapture,
}: {
  onCancel: () => void
  onCapture: (crop: ScreenshotCrop | null) => void
}) {
  const origin = useRef<{ x: number; y: number } | null>(null)
  const [crop, setCrop] = useState<ScreenshotCrop | null>(null)
  const [dragging, setDragging] = useState(false)
  const cropRef = useRef(crop)
  cropRef.current = crop

  useEffect(() => {
    const previousUserSelect = document.body.style.userSelect
    const previousOverflow = document.documentElement.style.overflow
    document.body.style.userSelect = 'none'
    document.documentElement.style.overflow = 'hidden'
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        event.stopPropagation()
        onCancel()
        return
      }
      const current = cropRef.current
      if (event.key === 'Enter' && cropIsValid(current)) {
        event.preventDefault()
        event.stopPropagation()
        onCapture(normalizeCrop(current))
      }
    }
    window.addEventListener('keydown', onKey, true)
    return () => {
      document.body.style.userSelect = previousUserSelect
      document.documentElement.style.overflow = previousOverflow
      window.removeEventListener('keydown', onKey, true)
    }
  }, [onCancel, onCapture])

  function point(event: ReactPointerEvent<HTMLDivElement>) {
    return {
      x: clampView(event.clientX, window.innerWidth),
      y: clampView(event.clientY, window.innerHeight),
    }
  }

  function onPointerDown(event: ReactPointerEvent<HTMLDivElement>) {
    if (event.button !== 0) return
    if (event.target instanceof Element && event.target.closest('[data-screenshot-action]')) return
    event.preventDefault()
    const start = point(event)
    origin.current = start
    setDragging(true)
    setCrop({ x: start.x, y: start.y, width: 0, height: 0 })
    event.currentTarget.setPointerCapture(event.pointerId)
  }

  function onPointerMove(event: ReactPointerEvent<HTMLDivElement>) {
    const start = origin.current
    if (!start) return
    setCrop(boxBetween(start, point(event)))
  }

  function onPointerUp() {
    const start = origin.current
    origin.current = null
    setDragging(false)
    if (!start) return
    setCrop((current) => (cropIsValid(current) ? normalizeCrop(current) : null))
  }

  const readyCrop = !dragging && cropIsValid(crop) && crop ? normalizeCrop(crop) : null
  const bar = readyCrop ? placeShotBar(readyCrop) : null

  return createPortal(
    <div
      data-screenshot-ui=""
      role="dialog"
      aria-label="自定义截图"
      className="fixed inset-0 z-[200] cursor-crosshair touch-none select-none"
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerUp}
      onContextMenu={(event) => event.preventDefault()}
    >
      {!(crop && crop.width > 0 && crop.height > 0) && <div className="pointer-events-none absolute inset-0 bg-black/45" />}
      {crop && crop.width > 0 && crop.height > 0 && (
        <div
          className="pointer-events-none absolute border-2 border-white"
          style={{
            left: crop.x,
            top: crop.y,
            width: Math.max(crop.width, 1),
            height: Math.max(crop.height, 1),
            boxShadow: '0 0 0 9999px rgba(0, 0, 0, 0.45)',
          }}
        >
          <span className="absolute bottom-1 left-1 rounded bg-black/70 px-1.5 py-0.5 text-[11px] leading-4 text-white">
            {Math.round(crop.width)} × {Math.round(crop.height)}
          </span>
        </div>
      )}
      <div
        data-screenshot-action=""
        className="absolute start-1/2 top-[max(0.75rem,env(safe-area-inset-top))] flex -translate-x-1/2 items-center gap-2 rounded-xl border border-white/20 bg-black/80 px-2 py-1.5 text-xs text-white shadow-lg"
      >
        <span className="px-1">拖拽框选，Esc 取消</span>
        <button
          type="button"
          className="inline-flex h-8 items-center rounded-lg px-2 font-medium hover:bg-white/10"
          onClick={onCancel}
        >
          取消
        </button>
        <button
          type="button"
          className="inline-flex h-8 items-center rounded-lg bg-white/15 px-2 font-medium hover:bg-white/25"
          onClick={() => onCapture(null)}
        >
          截取当前页面
        </button>
      </div>
      {readyCrop && bar && (
        <div
          data-screenshot-action=""
          className="absolute flex items-center gap-2 rounded-xl border border-white/20 bg-black/80 p-1.5 shadow-lg"
          style={{ left: bar.left, top: bar.top }}
        >
          <button
            type="button"
            className="inline-flex h-8 items-center rounded-lg px-2 text-xs font-medium text-white hover:bg-white/10"
            onClick={onCancel}
          >
            取消
          </button>
          <button
            type="button"
            className="inline-flex h-8 items-center rounded-lg bg-brand px-3 text-xs font-medium text-white"
            onClick={() => onCapture(readyCrop)}
          >
            截取选区
          </button>
        </div>
      )}
    </div>,
    document.body,
  )
}

function boxBetween(start: { x: number; y: number }, end: { x: number; y: number }): ScreenshotCrop {
  const x = Math.min(start.x, end.x)
  const y = Math.min(start.y, end.y)
  return { x, y, width: Math.abs(end.x - start.x), height: Math.abs(end.y - start.y) }
}

function normalizeCrop(crop: ScreenshotCrop): ScreenshotCrop {
  return {
    x: Math.round(crop.x),
    y: Math.round(crop.y),
    width: Math.round(crop.width),
    height: Math.round(crop.height),
  }
}

function placeShotBar(crop: ScreenshotCrop) {
  const width = 168
  const height = 44
  let left = crop.x + crop.width - width
  let top = crop.y + crop.height + 8
  if (left < 8) left = 8
  if (left + width > window.innerWidth - 8) left = Math.max(8, window.innerWidth - width - 8)
  if (top + height > window.innerHeight - 8) top = crop.y - height - 8
  if (top < 8) top = 8
  return { left, top }
}

function clampView(value: number, max: number) {
  return Math.min(max, Math.max(0, value))
}

function nextFrame() {
  return new Promise((resolve) => window.requestAnimationFrame(() => resolve(undefined)))
}

function isLegacyTriadSessionId(id: string): boolean {
  return (
    id === 'review' ||
    id === 'guardian' ||
    id === 'builder' ||
    id === 'coach' ||
    id.startsWith('evolve-')
  )
}

function windowLabel(
  agentId: string,
  item: { id: string; title: string },
  mainFallback = '主会话',
) {
  return item.title || (item.id === 'main' || item.id === `user:${agentId}` ? mainFallback : '会话')
}

function SwitcherSheet({
  open,
  agentId,
  sessionId,
  windows,
  archivedWindows = [],
  people,
  closing,
  creatingDisabled,
  onOpenChange,
  onOpenSession,
  onOpenAgent,
  onCreate,
  onAskClose,
  onConfirmClose,
}: {
  open: boolean
  agentId: string
  sessionId: string
  windows: Array<{
    id: string
    title: string
    status?: string
    windowType?: string
    parentSessionId?: string
    sessionKind?: string
    taskRef?: { ownerAgentId: string; taskId: string }
  }>
  archivedWindows?: Array<{ id: string; title: string; status?: string; closedAt?: string; windowType?: string }>
  people: Agent[]
  closing: string
  creatingDisabled: boolean
  onOpenChange: (open: boolean) => void
  onOpenSession: (id: string) => void
  onOpenAgent: (id: string) => void
  onCreate: () => void
  onAskClose: (id: string) => void
  onConfirmClose: (id: string) => void
}) {
  const [expandedParents, setExpandedParents] = useState<Record<string, boolean>>({})
  const [archivedExpanded, setArchivedExpanded] = useState(false)
  const baseSessions: typeof windows =
    windows.length > 0
      ? windows.filter((w) => !isLegacyTriadSessionId(w.id))
      : sessionId && !isLegacyTriadSessionId(sessionId)
        ? [{ id: sessionId, title: '', status: '' }]
        : []
  const { tabs, archivedList } = buildFlatWindowTabs(
    baseSessions,
    archivedWindows,
    sessionId,
    agentId,
  )
  const currentPerson = people.find((item) => item.id === agentId)
  const mainFallbackLabel = currentPerson ? cleanAgentName(currentPerson) : '主会话'
  const activeParentIds = tabs.filter((tab) => tab.activeChild !== null).map((tab) => tab.window.id).join(',')
  const inArchived = archivedList.some((w) => w.id === sessionId)
  useEffect(() => {
    if (!open) return
    if (activeParentIds) {
      setExpandedParents((prev) => {
        const next = { ...prev }
        for (const pid of activeParentIds.split(',')) {
          if (pid) next[pid] = true
        }
        return next
      })
    }
    setArchivedExpanded(inArchived)
  }, [open, sessionId, activeParentIds, inArchived])
  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent
        side="bottom"
        className="gap-0 rounded-t-3xl bg-background p-0 pb-[env(safe-area-inset-bottom)] [&>button]:hidden"
      >
        <SheetHeader className="gap-0 px-6 pt-3 pb-2 text-left">
          <div className="flex items-center justify-between gap-2">
            <SheetTitle className="text-base font-medium">会话列表</SheetTitle>
            <button
              type="button"
              disabled={creatingDisabled}
              onClick={onCreate}
              className="inline-flex h-7 items-center gap-1 rounded-full bg-brand/14 px-2.5 text-xs font-medium text-brand-bright transition-colors hover:bg-brand/20 disabled:opacity-40"
            >
              <Plus size={13} strokeWidth={1.75} />
              <span>新建</span>
            </button>
          </div>
          <SheetDescription className="sr-only">选择会话，或换一个人。</SheetDescription>
        </SheetHeader>
        <div className="max-h-[60vh] overflow-y-auto px-2 pb-2">
          <p className="px-3 pt-1 pb-1 text-xs text-muted-foreground">会话</p>
          {tabs.map((tab) => {
            const item = tab.window
            const title = windowLabel(agentId, item, mainFallbackLabel)
            const active =
              item.id === sessionId ||
              (tab.isMain && (sessionId === 'main' || sessionId === `user:${agentId}`))
            const closable =
              !tab.isMain &&
              !isHubMindWindow(item) &&
              !isLegacyTriadSessionId(item.id) &&
              item.id !== `user:${agentId}`
            const childrenExpanded = expandedParents[item.id] ?? tab.activeChild !== null
            const isGroup = !tab.isMain && !tab.isBackBrain && isGroupChatWindow(item, agentId)
            return (
              <div key={item.id}>
                <div className="flex items-center gap-1">
                  <button
                    type="button"
                    className={`flex min-h-11 min-w-0 flex-1 items-center gap-2 rounded-lg px-3 py-1.5 text-left text-sm ${active ? 'bg-accent font-medium' : 'hover:bg-accent'}`}
                    onClick={() => onOpenSession(item.id)}
                  >
                    {item.status === 'running' ? (
                      <Loader2 size={14} strokeWidth={1.5} className="size-3.5 shrink-0 animate-spin" aria-label="运行中" />
                    ) : tab.isBackBrain ? (
                      <Brain size={14} strokeWidth={1.6} className="size-3.5 shrink-0 opacity-80" />
                    ) : isGroup ? (
                      <Users size={14} strokeWidth={1.5} className="size-3.5 shrink-0 text-emerald-600/80 dark:text-emerald-400/80" />
                    ) : null}
                    <span className="min-w-0 flex-1">
                      <span className="block line-clamp-2 break-words leading-snug">{title}</span>
                      {(item.windowType || item.taskRef) && (
                        <span className="block truncate text-xs text-muted-foreground">
                          {[item.windowType, item.taskRef && `${item.taskRef.ownerAgentId} / ${item.taskRef.taskId}`].filter(Boolean).join(' · ')}
                        </span>
                      )}
                    </span>
                    {active && <Check size={16} strokeWidth={1.5} className="shrink-0 text-muted-foreground" />}
                  </button>
                  {closable && closing !== item.id && (
                    <button
                      type="button"
                      aria-label={`关闭 ${title}`}
                      className="inline-flex size-9 shrink-0 items-center justify-center rounded-lg text-muted-foreground hover:bg-accent"
                      onClick={() => onAskClose(item.id)}
                    >
                      <X size={16} strokeWidth={1.5} />
                    </button>
                  )}
                  {closing === item.id && (
                    <button
                      type="button"
                      className="shrink-0 px-2 text-xs text-destructive"
                      onClick={() => onConfirmClose(item.id)}
                    >
                      确认关闭
                    </button>
                  )}
                </div>

                {tab.children.length > 0 && (
                  <div className="ms-3 mb-1 border-s border-border/60 ps-2">
                    <button
                      type="button"
                      className="flex w-full items-center gap-1.5 rounded-lg px-2 py-1 text-left text-xs text-muted-foreground hover:bg-accent/60 hover:text-foreground"
                      onClick={() =>
                        setExpandedParents((prev) => ({
                          ...prev,
                          [item.id]: !childrenExpanded,
                        }))
                      }
                    >
                      {childrenExpanded ? (
                        <ChevronDown size={13} strokeWidth={1.6} className="shrink-0" />
                      ) : (
                        <ChevronRight size={13} strokeWidth={1.6} className="shrink-0" />
                      )}
                      <span>子窗口（{tab.children.length}）</span>
                      {tab.runningChildCount > 0 && (
                        <span className="text-[11px] text-status-running">
                          {tab.runningChildCount} 运行中
                        </span>
                      )}
                    </button>
                    {childrenExpanded && (
                      <div className="mt-0.5 space-y-0.5">
                        {tab.children.map((entry) => {
                          const child = entry.item
                          const childTitle = windowLabel(agentId, child)
                          const childCompact = formatCompactSessionLabel(childTitle, false)
                          const childActive = child.id === sessionId
                          const childClosable =
                            !isHubMindWindow(child) &&
                            !isLegacyTriadSessionId(child.id) &&
                            child.id !== `user:${agentId}`
                          return (
                            <div
                              key={child.id}
                              style={
                                entry.depth > 1
                                  ? { paddingLeft: Math.min((entry.depth - 1) * 12, 36) }
                                  : undefined
                              }
                              className="flex items-center gap-1"
                            >
                              <button
                                type="button"
                                className={`flex min-h-10 min-w-0 flex-1 items-center gap-2 rounded-lg px-2.5 text-left text-xs ${childActive ? 'bg-accent font-medium text-foreground' : 'text-foreground/85 hover:bg-accent/60'}`}
                                onClick={() => onOpenSession(child.id)}
                              >
                                {child.status === 'running' ? (
                                  <Loader2 size={13} strokeWidth={1.5} className="size-3.5 shrink-0 animate-spin text-status-running" aria-label="运行中" />
                                ) : (
                                  <GitBranch size={12.5} strokeWidth={1.5} className="shrink-0 text-muted-foreground" />
                                )}
                                <span className="min-w-0 flex-1 truncate">{childCompact.text}</span>
                                {childActive && <Check size={14} strokeWidth={1.5} className="shrink-0 text-muted-foreground" />}
                              </button>
                              {childClosable && closing !== child.id && (
                                <button
                                  type="button"
                                  aria-label={`关闭 ${childTitle}`}
                                  className="inline-flex size-8 shrink-0 items-center justify-center rounded-lg text-muted-foreground hover:bg-accent"
                                  onClick={() => onAskClose(child.id)}
                                >
                                  <X size={14} strokeWidth={1.5} />
                                </button>
                              )}
                              {closing === child.id && (
                                <button
                                  type="button"
                                  className="shrink-0 px-2 text-xs text-destructive"
                                  onClick={() => onConfirmClose(child.id)}
                                >
                                  确认关闭
                                </button>
                              )}
                            </div>
                          )
                        })}
                      </div>
                    )}
                  </div>
                )}
              </div>
            )
          })}
          {archivedWindows.length > 0 && (
            <div className="pt-2">
              <button
                type="button"
                className="flex w-full items-center gap-1.5 rounded-lg px-3 py-1.5 text-left text-xs text-muted-foreground hover:bg-accent/60 hover:text-foreground"
                onClick={() => setArchivedExpanded((v) => !v)}
              >
                {archivedExpanded ? (
                  <ChevronDown size={13} strokeWidth={1.6} className="shrink-0" />
                ) : (
                  <ChevronRight size={13} strokeWidth={1.6} className="shrink-0" />
                )}
                <span>已归档会话（{archivedWindows.length}）</span>
              </button>
              {archivedExpanded && (
                <div className="mt-0.5 space-y-0.5">
                  {archivedWindows.map((item) => {
                    const title = windowLabel(agentId, item)
                    const active = item.id === sessionId
                    return (
                      <button
                        key={item.id}
                        type="button"
                        className={`flex min-h-10 w-full items-center gap-2 rounded-lg px-3 text-left text-xs text-muted-foreground ${active ? 'bg-accent font-medium text-foreground' : 'hover:bg-accent hover:text-foreground'}`}
                        onClick={() => onOpenSession(item.id)}
                      >
                        <span className="min-w-0 flex-1 truncate">{title}</span>
                        <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px]">已归档</span>
                        {active && <Check size={14} strokeWidth={1.5} className="shrink-0 text-muted-foreground" />}
                      </button>
                    )
                  })}
                </div>
              )}
            </div>
          )}
          <p className="px-3 pt-3 pb-1 text-xs text-muted-foreground">其他人</p>
          {people.map((item) => {
            const baseTitle = cleanAgentName(item)
            const devName = resolvedDeviceName(item)
            const active = item.id === agentId
            return (
              <button
                key={item.id}
                type="button"
                className={`flex min-h-11 w-full items-center gap-3 rounded-lg px-3 py-1.5 text-left ${active ? 'bg-accent' : 'hover:bg-accent'}`}
                onClick={() => onOpenAgent(item.id)}
              >
                <Face name={baseTitle} seed={item.id} className="size-8 shrink-0 text-[12px]" />
                <span className="min-w-0 flex-1">
                  <span className="flex flex-wrap items-center gap-1.5">
                    <span className="truncate text-sm font-medium">{baseTitle}</span>
                    {devName && (
                      <span className="inline-flex shrink-0 items-center gap-1 rounded border border-border bg-background/80 px-1.5 py-0.5 text-[10.5px] leading-none font-medium text-foreground/85">
                        <Laptop size={10} strokeWidth={1.6} className="shrink-0 opacity-75" />
                        <span>{devName}</span>
                      </span>
                    )}
                  </span>
                  {subtitle(item) ? (
                    <span className="block truncate text-xs text-muted-foreground">{subtitle(item)}</span>
                  ) : null}
                </span>
                {active && <Check size={16} strokeWidth={1.5} className="shrink-0 text-muted-foreground" />}
              </button>
            )
          })}
        </div>
        <div className="border-t border-border px-6 py-3">
          <button
            type="button"
            className="inline-flex h-9 w-full items-center justify-center gap-2 rounded-lg bg-secondary text-sm font-medium text-secondary-foreground disabled:opacity-40"
            disabled={creatingDisabled}
            onClick={onCreate}
          >
            <Plus size={16} strokeWidth={1.5} />
            新会话
          </button>
        </div>
      </SheetContent>
    </Sheet>
  )
}


function acpProviderOptions(acpAgent: string, acpAgents: AcpAgentOption[]) {
  const options: Array<[string, string]> = []
  for (const item of acpAgents) {
    if (!item.available && item.id !== acpAgent) continue
    options.push([item.id, item.available ? item.name : `${item.name}（未安装）`])
  }
  if (acpAgent && !options.some(([value]) => value === acpAgent)) {
    options.push([acpAgent, acpAgent])
  }
  return options
}

function acpDefaultModeValue(acpAgent: string, acpAgents: AcpAgentOption[]) {
  const spec = acpAgents.find((item) => item.id === acpAgent)
  if (spec?.currentMode) return spec.currentMode
  if (spec?.modes.some((m) => m.id === 'default')) return 'default'
  if (spec?.modes.some((m) => m.id === 'auto')) return 'auto'
  return spec?.modes[0]?.id || 'auto'
}

function acpPermissionOptions(acpAgent: string, acpAgents: AcpAgentOption[]): Array<[string, string]> {
  const spec = acpAgents.find((item) => item.id === acpAgent)
  if (spec && spec.modes.length > 0) {
    return spec.modes.map((m) => [m.id, m.name])
  }
  return [
    ['read-only', '只读'],
    ['auto', '默认'],
    ['full-access', '完全访问'],
  ]
}

function acpActiveModelSummary(
  acpModel: string,
  acpAgent: string,
  acpAgents: AcpAgentOption[],
  probing = false,
) {
  const spec = acpAgents.find((item) => item.id === acpAgent)
  const providerName = spec?.name || acpAgent || 'ACP'
  if (acpModel && acpModel !== 'default') {
    return spec?.models.find((m) => m.id === acpModel)?.name || acpModel
  }
  if (spec?.currentModel) {
    return spec.models.find((m) => m.id === spec.currentModel)?.name || spec.currentModel
  }
  if (probing) return `${providerName} · 加载中…`
  return providerName
}

function acpModelOptions(
  acpModel: string,
  acpAgent: string,
  acpAgents: AcpAgentOption[],
): Array<[string, string]> {
  const spec = acpAgents.find((item) => item.id === acpAgent)
  const current = spec?.currentModel
  const currentLabel = current
    ? `默认 (${spec?.models.find((m) => m.id === current)?.name || current})`
    : '默认模型'
  const options: Array<[string, string]> = [['default', currentLabel]]
  for (const item of spec?.models ?? []) {
    options.push([item.id, item.name])
  }
  if (acpModel && !options.some(([value]) => value === acpModel)) {
    options.push([acpModel, acpModel])
  }
  return options
}

function MenuSelect({
  label,
  icon,
  value,
  display,
  options,
  disabled,
  onChange,
  caret = true,
  mark = true,
  tone = 'plain',
  emphasized = false,
}: {
  label: string
  icon?: ReactNode
  value: string
  display?: string
  options: Array<string | [string, string]>
  disabled?: boolean
  onChange: (value: string) => void
  caret?: boolean
  mark?: boolean
  tone?: 'plain' | 'brand'
  emphasized?: boolean
}) {
  const pairs = options.map((item) => (Array.isArray(item) ? item : [item, item]))
  const [open, setOpen] = useState(false)
  const rootRef = useRef<HTMLSpanElement>(null)
  const menuRef = useRef<HTMLDivElement>(null)
  const [box, setBox] = useState<{
    left: number
    top?: number
    bottom?: number
    minWidth: number
    maxWidth: number
    maxHeight: number
  } | null>(null)

  const place = () => {
    const node = rootRef.current
    if (!node) return
    const rect = node.getBoundingClientRect()
    const gap = 6
    const minWidth = Math.min(Math.max(rect.width, 196), window.innerWidth - 16)
    const left = Math.max(8, Math.min(rect.left, window.innerWidth - minWidth - 8))
    const maxWidth = Math.max(minWidth, Math.min(360, window.innerWidth - left - 8))
    const spaceAbove = rect.top - gap - 8
    const spaceBelow = window.innerHeight - rect.bottom - gap - 8
    const openBelow = spaceAbove < 180 && spaceBelow > spaceAbove
    if (openBelow) {
      setBox({
        left,
        top: rect.bottom + gap,
        minWidth,
        maxWidth,
        maxHeight: Math.max(140, Math.min(320, spaceBelow)),
      })
    } else {
      setBox({
        left,
        bottom: window.innerHeight - rect.top + gap,
        minWidth,
        maxWidth,
        maxHeight: Math.max(140, Math.min(320, spaceAbove)),
      })
    }
  }

  useEffect(() => {
    if (!open) return
    place()
    const onPointer = (event: PointerEvent) => {
      const target = event.target as Node
      if (rootRef.current?.contains(target) || menuRef.current?.contains(target)) return
      setOpen(false)
    }
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setOpen(false)
    }
    window.addEventListener('pointerdown', onPointer)
    window.addEventListener('keydown', onKey)
    window.addEventListener('resize', place)
    window.addEventListener('scroll', place, true)
    return () => {
      window.removeEventListener('pointerdown', onPointer)
      window.removeEventListener('keydown', onKey)
      window.removeEventListener('resize', place)
      window.removeEventListener('scroll', place, true)
    }
  }, [open])

  useEffect(() => {
    if (!open) return
    menuRef.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' })
  }, [open, box])

  return (
    <span ref={rootRef} className={`relative inline-flex ${caret ? 'max-w-44' : 'max-w-56'}`}>
      <button
        type="button"
        aria-label={label}
        aria-haspopup="listbox"
        aria-expanded={open}
        disabled={disabled}
        className={`inline-flex h-7 min-w-0 items-center gap-1.5 rounded-md px-2 text-[13px] font-normal transition-colors disabled:opacity-40 ${
          tone === 'brand' && emphasized
            ? `bg-muted text-foreground ring-1 ring-inset ring-border-accent`
            : open
              ? 'bg-muted text-foreground'
              : 'text-muted-foreground hover:bg-muted hover:text-foreground'
        }`}
        onClick={() => setOpen((next) => !next)}
      >
        {icon}
        <span className="truncate">{display || value || label}</span>
        {caret && <ChevronDown size={14} className="shrink-0 text-muted-foreground" />}
      </button>
      {open &&
        box &&
        createPortal(
          <div
            ref={menuRef}
            role="listbox"
            aria-label={label}
            data-native-overlay="menu"
            onContextMenu={(event) => event.preventDefault()}
            className="native-menu fixed z-50 overflow-y-auto rounded-xl border border-border-accent bg-popover p-1 text-xs text-popover-foreground shadow-[var(--shadow-popover)]"
            style={{
              left: box.left,
              ...(box.top !== undefined ? { top: box.top } : { bottom: box.bottom }),
              minWidth: box.minWidth,
              maxWidth: box.maxWidth,
              maxHeight: box.maxHeight,
            }}
          >
            {pairs.map(([option, text]) => {
              const active = option === value
              return (
                <button
                  key={option}
                  type="button"
                  role="option"
                  aria-selected={active}
                  className={`flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[13px] transition-colors hover:bg-menu-hover ${
                    active ? 'bg-menu-hover font-medium text-popover-foreground' : 'font-normal text-popover-foreground'
                  }`}
                  onClick={() => {
                    onChange(option)
                    setOpen(false)
                  }}
                >
                  <span className="min-w-0 flex-1">{text}</span>
                  {mark && active && <Check size={14} className="shrink-0" />}
                </button>
              )
            })}
          </div>,
          document.body,
        )}
    </span>
  )
}

type Line = {
  id: string
  side: 'mine' | 'theirs' | 'note'
  text: string
  at: string
  startedAt: string
  steps: Step[]
  source: string
  hasToolCalls?: boolean
  compaction?: boolean
  wakeLabel?: string
}

function lastMineId(lines: Line[]) {
  for (let index = lines.length - 1; index >= 0; index -= 1) {
    if (lines[index].side === 'mine') return lines[index].id
  }
  return ''
}

function pendingAlreadyShown(lines: Line[], pending: string, anchorId: string) {
  const text = pending.trim()
  if (!text) return false
  for (let index = lines.length - 1; index >= 0; index -= 1) {
    if (lines[index].side !== 'mine') continue
    if (lines[index].id === anchorId) return false
    return lines[index].text.trim() === text
  }
  return false
}

function stageNote(entry: JournalEntry): string {
  const detail = entry.detail.trim()
  if (!detail.startsWith('进入') && detail !== '结束当前阶段') return ''
  const loaded = entry.text
    .split('\n')
    .map((line) => line.trim())
    .find((line) => line.startsWith('进入') || line === '结束当前阶段')
  return loaded || detail
}

function compressionNote(text: string) {
  const raw = text.trim()
  if (!raw || /^已按 id 移除 \d+ 条记录。$/.test(raw)) return '已压缩较早的对话。'
  return raw
}

function parseInternalWake(entry: JournalEntry): { humanText?: string; wakeLabel?: string } {
  const stop = entry.stop.trim()
  if (!stop) return { humanText: entry.text }
  if (stop === 'inbox') {
    const rawLines = entry.text.trim().split('\n')
    const header = /^收件箱\s+\d+\s+封。/.test(rawLines[0] ?? '')
    if (header && rawLines.length >= 2) {
      const rest = rawLines.slice(1)
      const itemStarts = rest.filter((line) => /^\d+\.\s+来自\s+/.test(line))
      const allHuman =
        itemStarts.length > 0 && itemStarts.every((line) => /^\d+\.\s+来自\s+user\s+/.test(line))
      if (allHuman) {
        const cleaned = rest
          .map((line) => line.replace(/^\d+\.\s+来自\s+user\s+/, ''))
          .join('\n')
          .trim()
        return { humanText: cleaned || entry.text }
      }
    }
    const childMatch = entry.text.match(/子窗口\s+`[^`]+`（([^，）]+)/)
    if (childMatch?.[1]) {
      return { wakeLabel: `子窗口回执 · ${childMatch[1]}` }
    }
    return { wakeLabel: '收到窗口消息' }
  }
  if (stop === 'handoff') return { wakeLabel: '收到任务派单' }
  if (stop === 'schedule') return { wakeLabel: '定时唤醒' }
  return { wakeLabel: '系统唤醒' }
}

function threadLines(entries: JournalEntry[]): Line[] {
  const lines: Line[] = []
  let tools: JournalEntry[] = []
  let toolAt = ''
  let pendingStart = ''
  const takeSteps = () => {
    const steps = tools.map((item, index) =>
      stepFromText(item.id || `tool-${index}`, item.detail, item.text, item.ok),
    )
    tools = []
    return steps
  }
  const note = (
    id: string,
    text: string,
    at: string,
    steps: Step[],
    compaction = false,
    wakeLabel?: string,
  ) => {
    lines.push({ id, side: 'note', text, at, startedAt: '', steps, source: '', compaction, wakeLabel })
  }
  for (const entry of entries) {
    if (entry.kind === 'tool') {
      const stage = stageNote(entry)
      if (stage) {
        const steps = takeSteps()
        if (steps.length > 0) note(`tools-${entry.id}`, '', entry.at, steps)
        note(entry.id, stage, entry.at, [])
        continue
      }
      tools.push(entry)
      toolAt = entry.at
      continue
    }
    const steps = takeSteps()
    if (entry.kind === 'user') pendingStart = entry.at || pendingStart
    if (entry.kind === 'compression') {
      if (steps.length > 0) note(`tools-${entry.id}`, '', entry.at, steps)
      const text = compressionNote(entry.text)
      const previous = lines[lines.length - 1]
      if (previous?.side === 'note' && previous.text === text) continue
      note(entry.id, text, entry.at, [], true)
      continue
    }
    if (entry.kind === 'user' && steps.length > 0) {
      note(`tools-${entry.id}`, '', entry.at, steps)
    }
    if (!entry.text.trim()) {
      if (entry.kind === 'assistant' && steps.length > 0) {
        note(entry.id, '', entry.at, steps)
      }
      continue
    }
    if (entry.kind === 'assistant' && entry.stop === 'inbox') {
      if (steps.length > 0) note(entry.id, '', entry.at, steps)
      continue
    }
    if (entry.kind === 'user' && entry.stop) {
      const parsed = parseInternalWake(entry)
      if (parsed.wakeLabel) {
        note(entry.id, entry.text, entry.at, [], false, parsed.wakeLabel)
        continue
      }
      lines.push({
        id: entry.id,
        side: 'mine',
        text: parsed.humanText ?? entry.text,
        at: entry.at,
        startedAt: '',
        steps: [],
        source: entry.deviceName || deviceKindLabel(entry.deviceKind),
      })
      continue
    }
    const isProactive = entry.kind === 'assistant' && entry.origin === 'proactive'
    const startedAt = entry.kind === 'assistant' && !isProactive ? pendingStart : ''
    if (entry.kind === 'assistant' && !isProactive) pendingStart = ''
    const assistantThinking =
      entry.kind === 'assistant' && entry.detail.trim()
        ? [
            {
              id: `think-${entry.id}`,
              title: '思考已完成',
              summary: thoughtPreview(entry.detail),
              body: entry.detail,
              failed: false,
            },
          ]
        : []
    lines.push({
      id: entry.id,
      side: entry.kind === 'user' ? 'mine' : 'theirs',
      text: entry.text,
      at: entry.at,
      startedAt,
      steps: entry.kind === 'assistant' ? [...assistantThinking, ...steps] : [],
      source:
        entry.kind === 'user' ? entry.deviceName || deviceKindLabel(entry.deviceKind) : '',
      ...(entry.kind === 'assistant' && entry.hasToolCalls ? { hasToolCalls: true } : {}),
    })
  }
  const leftover = takeSteps()
  if (leftover.length > 0) note('tools-tail', '', toolAt, leftover)
  return lines
}

function compactionBadgeLabel(text: string) {
  const countMatch = text.match(/(\d+)\s*条/)
  return countMatch ? `上下文已压缩（${countMatch[1]} 条记录）` : '上下文已压缩'
}

function DividerReceiptPanel({
  label,
  actionCollapsed,
  actionExpanded,
  body,
}: {
  label: string
  actionCollapsed: string
  actionExpanded: string
  body: string
}) {
  const [expanded, setExpanded] = useState(false)
  const [copied, setCopied] = useState(false)

  useEffect(() => {
    if (!copied) return
    const timer = window.setTimeout(() => setCopied(false), 1200)
    return () => window.clearTimeout(timer)
  }, [copied])

  if (!body) {
    return (
      <div className="my-1 flex items-center gap-3 px-2">
        <span className="h-px flex-1 bg-border/60" />
        <span className="rounded-full border border-border/60 bg-muted/30 px-3 py-0.5 text-[11px] text-muted-foreground">
          {label}
        </span>
        <span className="h-px flex-1 bg-border/60" />
      </div>
    )
  }

  function onCopy() {
    void copyTextToClipboard(body).then((ok) => {
      if (!ok) return
      hapticSuccess()
      setCopied(true)
    })
  }

  return (
    <div className="my-1 flex flex-col items-center gap-2.5 px-2">
      <div className="flex w-full items-center gap-3">
        <span className="h-px flex-1 bg-border/60" />
        <button
          type="button"
          onClick={() => setExpanded((prev) => !prev)}
          aria-expanded={expanded}
          className="inline-flex items-center gap-1.5 rounded-full border border-border/80 bg-card/85 px-3 py-1 text-[11px] text-muted-foreground transition-colors hover:border-border-accent hover:bg-muted/70 hover:text-foreground"
        >
          <span>{label}</span>
          <span className="opacity-45">·</span>
          <span>{expanded ? actionExpanded : actionCollapsed}</span>
          <ChevronDown
            className={`size-3.5 transition-transform duration-150 ${expanded ? 'rotate-180' : ''}`}
          />
        </button>
        <span className="h-px flex-1 bg-border/60" />
      </div>
      {expanded && body && (
        <div className="relative w-full max-w-[1100px] rounded-xl border border-border bg-card/60 px-4 py-3 pe-10 text-[13.5px] leading-relaxed text-foreground/90">
          <button
            type="button"
            aria-label={copied ? '已复制回执内容' : '复制回执内容'}
            className="absolute top-2.5 end-2.5 inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            onClick={onCopy}
          >
            {copied ? (
              <Check size={13} strokeWidth={1.5} />
            ) : (
              <Copy size={13} strokeWidth={1.5} />
            )}
          </button>
          <MessageBody text={body} mine={false} compact />
        </div>
      )}
    </div>
  )
}

function CompactionDivider({ text }: { text: string }) {
  const trimmed = text.trim()
  const hasDetail = trimmed.length > 0 && trimmed !== '已压缩较早的对话。'
  const label = compactionBadgeLabel(trimmed)

  if (!hasDetail) {
    return (
      <div className="my-1 flex items-center gap-3 px-2">
        <span className="h-px flex-1 bg-border/60" />
        <span className="rounded-full border border-border/60 bg-muted/30 px-3 py-0.5 text-[11px] text-muted-foreground">
          {label}
        </span>
        <span className="h-px flex-1 bg-border/60" />
      </div>
    )
  }

  return (
    <DividerReceiptPanel
      label={label}
      actionCollapsed="查看说明"
      actionExpanded="收起说明"
      body={trimmed}
    />
  )
}

function InternalWakeDivider({ label, text }: { label: string; text: string }) {
  const trimmed = text.trim()
  return (
    <DividerReceiptPanel
      label={label}
      actionCollapsed="查看内容"
      actionExpanded="收起内容"
      body={trimmed}
    />
  )
}

const ThreadLine = memo(function ThreadLine({
  line,
  previous,
  steps = EMPTY_STEPS,
  onFork,
}: {
  line: Line
  previous?: Line
  steps?: Step[]
  onFork?: (id: string) => void
}) {
  const stamp = stampBetween(previous, line)
  const hideFooterDuration = steps.length > 0 && Boolean(durationLabel(line.startedAt, line.at))
  return (
    <div className="chat-thread-item flex flex-col gap-3">
      {stamp && <div className="text-center text-[11px] text-muted-foreground">{stamp}</div>}
      {line.side === 'note' && line.text && line.compaction && (
        <CompactionDivider text={line.text} />
      )}
      {line.side === 'note' && line.text && line.wakeLabel && !line.compaction && (
        <InternalWakeDivider label={line.wakeLabel} text={line.text} />
      )}
      {line.side === 'note' && line.text && !line.compaction && !line.wakeLabel && (
        <p className="text-center text-xs text-muted-foreground">{line.text}</p>
      )}
      {line.side === 'note' && !line.text && steps.length > 0 && (
        <div className="flex min-w-0 w-full flex-col items-start">
          <InlineTurnProcess steps={steps} startedAt={line.startedAt} at={line.at} />
          <TurnChangedFilesCard steps={steps} />
        </div>
      )}
      {line.side !== 'note' && (
        <Bubble
          side={line.side}
          text={line.text}
          source={line.source}
          header={
            line.side === 'theirs' && steps.length > 0 ? (
              <InlineTurnProcess steps={steps} startedAt={line.startedAt} at={line.at} />
            ) : null
          }
          footer={
            line.side === 'theirs' ? (
              <>
                {steps.length > 0 ? <TurnChangedFilesCard steps={steps} /> : null}
                <TurnFooter
                  text={line.text}
                  at={line.at}
                  startedAt={line.startedAt}
                  hideDuration={hideFooterDuration}
                  onFork={onFork ? () => onFork(line.id) : undefined}
                />
              </>
            ) : null
          }
        />
      )}
    </div>
  )
})

function ReplyingStatus({
  label,
  detail,
  startedAt,
  usage,
}: {
  label: string
  detail?: string
  startedAt?: number
  usage?: TokenUsage
}) {
  const summary = formatUsageSummary(usage)
  return (
    <div className="flex min-w-0 items-center px-1 py-0.5">
      <AiLoadingState
        label={label}
        detail={detail}
        startedAt={startedAt}
        meta={summary}
        className="min-w-0 flex-1"
      />
    </div>
  )
}

const USER_PREVIEW_THRESHOLD = 260

function Bubble({
  side,
  text,
  source,
  header,
  footer,
  streaming = false,
}: {
  side: 'mine' | 'theirs'
  text: string
  source?: string
  header?: ReactNode
  footer?: ReactNode
  streaming?: boolean
}) {
  const mine = side === 'mine'
  if (mine) {
    return <MineBubble text={text} source={source} />
  }
  return (
    <div className="flex min-w-0 w-full flex-col items-start">
      {header}
      <div className="w-full max-w-full py-1 text-[15px] leading-[1.6] text-foreground">
        <MessageBody text={text} mine={false} streaming={streaming} />
      </div>
      {footer}
    </div>
  )
}

function MineBubble({ text, source }: { text: string; source?: string }) {
  const bodyRef = useRef<HTMLDivElement>(null)
  const [expanded, setExpanded] = useState(false)
  const [overflowing, setOverflowing] = useState(false)
  const [copied, setCopied] = useState(false)
  const systemMeta = classifySystemInjectedMessage(text)

  useEffect(() => {
    setExpanded(false)
  }, [text])

  useEffect(() => {
    if (!copied) return
    const timer = window.setTimeout(() => setCopied(false), 1200)
    return () => window.clearTimeout(timer)
  }, [copied])

  useLayoutEffect(() => {
    if (systemMeta) return
    const el = bodyRef.current
    if (!el) return
    const measure = () => {
      const over = el.scrollHeight > USER_PREVIEW_THRESHOLD
      setOverflowing((prev) => (prev === over ? prev : over))
    }
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(measure)
    observer.observe(el)
    return () => observer.disconnect()
  }, [text, systemMeta])

  function onCopy() {
    void copyTextToClipboard(text).then((ok) => {
      if (!ok) return
      hapticSuccess()
      setCopied(true)
    })
  }

  if (systemMeta) {
    return (
      <div className="flex min-w-0 w-full justify-start">
        <div className="w-full max-w-[min(100%,46rem)] rounded-xl border border-border/60 bg-muted/30 px-3 py-2 text-xs text-muted-foreground">
          <div className="flex items-center gap-2">
            <span className="shrink-0 rounded-md border border-border/70 bg-background/70 px-1.5 py-0.5 text-[11px] font-medium text-foreground/80">
              {systemMeta.badge}
            </span>
            <span className="min-w-0 flex-1 truncate text-muted-foreground">
              {systemMeta.preview}
            </span>
            <button
              type="button"
              aria-expanded={expanded}
              onClick={() => setExpanded((value) => !value)}
              className="inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            >
              <span>{expanded ? '收起' : '详情'}</span>
              <ChevronDown
                size={12}
                strokeWidth={1.5}
                className={`transition-transform duration-150 ${expanded ? 'rotate-180' : ''}`}
              />
            </button>
          </div>
          {expanded ? (
            <div className="mt-2 border-t border-border/50 pt-2 text-[13px] leading-[1.55] text-foreground/90">
              <MessageBody text={text} mine={false} compact />
            </div>
          ) : null}
        </div>
      </div>
    )
  }

  return (
    <div className="flex min-w-0 w-full justify-end">
      <div className="group/mine relative flex min-w-0 max-w-[min(88%,42rem)] flex-col items-end">
        <div className="w-fit max-w-full rounded-[16px] rounded-tr-[5px] border border-user-bubble-border bg-user-bubble px-3.5 py-2.5 text-[14.5px] leading-[1.58] text-foreground shadow-[0_1px_2px_rgba(15,23,42,0.04)] dark:shadow-[inset_0_1px_0_rgba(255,255,255,0.03)]">
          <div className={overflowing && !expanded ? 'relative max-h-[220px] overflow-hidden' : ''}>
            <div ref={bodyRef}>
              <MessageBody text={text} mine />
            </div>
            {overflowing && !expanded ? (
              <div
                aria-hidden
                className="chat-user-fade pointer-events-none absolute inset-x-0 bottom-0 h-14"
              />
            ) : null}
          </div>
          {overflowing ? (
            <button
              type="button"
              aria-expanded={expanded}
              onClick={() => setExpanded((value) => !value)}
              className="mt-1.5 inline-flex items-center gap-1 text-xs text-muted-foreground transition-colors hover:text-foreground"
            >
              <span>{expanded ? '收起' : '展开全文'}</span>
              <ChevronDown
                size={13}
                strokeWidth={1.5}
                className={`transition-transform duration-150 ${expanded ? 'rotate-180' : ''}`}
              />
            </button>
          ) : null}
        </div>
        <button
          type="button"
          aria-label={copied ? '已复制' : '复制消息'}
          data-copied={copied ? 'true' : undefined}
          onClick={onCopy}
          className="mt-1 inline-flex size-6 items-center justify-center rounded-md text-muted-foreground opacity-75 transition-all hover:bg-accent hover:text-foreground focus-visible:opacity-100 md:absolute md:-start-8 md:bottom-0.5 md:mt-0 md:opacity-0 md:group-hover/mine:opacity-100 data-[copied=true]:opacity-100"
        >
          {copied ? (
            <Check size={13} strokeWidth={1.5} />
          ) : (
            <Copy size={13} strokeWidth={1.5} />
          )}
        </button>
        {source ? <p className="mt-1 text-[11px] text-muted-foreground">{source}</p> : null}
      </div>
    </div>
  )
}

function TurnFooter({
  text,
  at,
  startedAt,
  hideDuration = false,
  onFork,
}: {
  text: string
  at: string
  startedAt: string
  hideDuration?: boolean
  onFork?: () => void
}) {
  const [copied, setCopied] = useState(false)
  const [showTime, setShowTime] = useState(false)
  const [menuOpen, setMenuOpen] = useState(false)
  const rootRef = useRef<HTMLDivElement>(null)
  const duration = hideDuration ? '' : durationLabel(startedAt, at)
  const ended = endedLabel(at)
  const label = hideDuration
    ? showTime && ended
      ? ended
      : ''
    : showTime && ended
      ? ended
      : duration || ended

  useEffect(() => {
    if (!copied) return
    const timer = window.setTimeout(() => setCopied(false), 1200)
    return () => window.clearTimeout(timer)
  }, [copied])

  useEffect(() => {
    if (!menuOpen) return
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setMenuOpen(false)
    }
    const onPointer = (event: PointerEvent) => {
      if (!rootRef.current?.contains(event.target as Node)) setMenuOpen(false)
    }
    window.addEventListener('keydown', onKey)
    window.addEventListener('pointerdown', onPointer)
    return () => {
      window.removeEventListener('keydown', onKey)
      window.removeEventListener('pointerdown', onPointer)
    }
  }, [menuOpen])

  async function copy() {
    const ok = await copyTextToClipboard(text)
    if (!ok) {
      setCopied(false)
      return
    }
    hapticSuccess()
    setCopied(true)
  }

  return (
    <div ref={rootRef} className="mt-1 flex items-center gap-0.5 text-muted-foreground">
      <button
        type="button"
        aria-label={copied ? '已复制' : '复制消息'}
        className="inline-flex size-7 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
        onClick={() => void copy()}
      >
        {copied ? <Check size={14} strokeWidth={1.5} /> : <Copy size={14} strokeWidth={1.5} />}
      </button>
      {onFork && (
        <span className="relative">
          <button
            type="button"
            aria-label="分叉消息"
            aria-expanded={menuOpen}
            className="inline-flex size-7 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
            onClick={() => setMenuOpen((open) => !open)}
          >
            <Split size={14} strokeWidth={1.5} />
          </button>
          {menuOpen && (
            <div
              data-native-overlay="fork-menu"
              onContextMenu={(event) => event.preventDefault()}
              className="absolute bottom-full start-0 z-30 mb-1 min-w-36 rounded-xl border border-border-accent bg-popover p-1 text-popover-foreground shadow-[var(--shadow-popover)]"
            >
              <button
                type="button"
                className="block w-full rounded-md px-2.5 py-1.5 text-left text-xs whitespace-nowrap transition-colors hover:bg-menu-hover"
                onClick={() => {
                  setMenuOpen(false)
                  onFork()
                }}
              >
                分叉到新会话
              </button>
            </div>
          )}
        </span>
      )}
      {label && (
        <button
          type="button"
          className="px-1.5 text-xs text-muted-foreground"
          onMouseEnter={() => setShowTime(true)}
          onMouseLeave={() => setShowTime(false)}
          onClick={() => setShowTime((value) => !value)}
        >
          {label}
        </button>
      )}
    </div>
  )
}

function durationLabel(startedAt: string, endedAt: string) {
  const start = Date.parse(startedAt)
  const end = Date.parse(endedAt)
  if (!Number.isFinite(start) || !Number.isFinite(end) || end - start < 1000) return ''
  return `工作了 ${formatDuration(end - start)}`
}

function formatDuration(durationMs: number) {
  if (!Number.isFinite(durationMs) || durationMs < 0) return '0s'
  const totalSeconds = durationMs / 1000
  if (totalSeconds < 60) return `${Math.floor(totalSeconds)}s`
  const totalMinutes = Math.floor(totalSeconds / 60)
  if (totalMinutes < 60) {
    const seconds = Math.floor(totalSeconds) % 60
    return seconds === 0 ? `${totalMinutes}m` : `${totalMinutes}m ${seconds}s`
  }
  const hours = Math.floor(totalMinutes / 60)
  const minutes = totalMinutes % 60
  return minutes === 0 ? `${hours}h` : `${hours}h ${minutes}m`
}

function endedLabel(iso: string) {
  const date = new Date(iso)
  if (Number.isNaN(date.getTime())) return ''
  const time = clock(date)
  const now = new Date()
  if (sameDay(date, now)) return time
  const yesterday = new Date(now)
  yesterday.setDate(now.getDate() - 1)
  if (sameDay(date, yesterday)) return `昨天 ${time}`
  return `${date.getMonth() + 1}月${date.getDate()}日 ${time}`
}

const MessageBody = memo(function MessageBody({
  text,
  mine,
  compact = false,
  streaming = false,
}: {
  text: string
  mine: boolean
  compact?: boolean
  streaming?: boolean
}) {
  const fileLinks = useContext(ChatFileLinkContext)
  const actionReply = useContext(ChatActionReplyContext)
  return (
    <ChatMarkdownBody
      text={text}
      mine={mine}
      compact={compact}
      streaming={streaming}
      fileLinks={fileLinks}
      actionReply={actionReply}
    />
  )
})

type PendingAttachment = { id: string; file: File; preview: string }

function normalizePastedFile(file: File, index: number): File {
  if (!file.type.startsWith('image/')) return file
  const rawName = file.name.trim()
  const hasRealExtension = /\.[a-z0-9]{1,10}$/i.test(rawName)
  const genericBase = !rawName || /^(image|blob)(\.[a-z0-9]+)?$/i.test(rawName)
  if (hasRealExtension && !genericBase) return file
  const ext = imageExtensionForMime(file.type) || 'png'
  const when = new Date()
  const pad = (v: number) => String(v).padStart(2, '0')
  const stamp = `${when.getFullYear()}${pad(when.getMonth() + 1)}${pad(when.getDate())}-${pad(when.getHours())}${pad(when.getMinutes())}${pad(when.getSeconds())}`
  const name = `pasted-image-${stamp}-${index + 1}.${ext}`
  return new File([file], name, {
    type: file.type,
    lastModified: file.lastModified || Date.now(),
  })
}

function decodeHtmlClipboardImage(data: DataTransfer): File[] {
  const plain = data.getData('text/plain').trim()
  if (plain) return []
  const html = data.getData('text/html')
  if (!html) return []
  const match = html.match(/<img[^>]+src=["']data:(image\/[a-zA-Z0-9.+-]+);base64,([^"']+)["']/i)
  if (!match) return []
  const mime = match[1].toLowerCase()
  const b64 = match[2].replace(/\s+/g, '')
  const binary = atob(b64)
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i)
  }
  const file = new File([bytes], '', { type: mime })
  return [normalizePastedFile(file, 0)]
}

function pastedFiles(data: DataTransfer | null): File[] {
  if (!data) return []
  const fromItems: File[] = []
  for (const item of Array.from(data.items ?? [])) {
    if (item.kind !== 'file') continue
    const file = item.getAsFile()
    if (file) fromItems.push(file)
  }
  if (fromItems.length > 0) {
    return fromItems.map((file, idx) => normalizePastedFile(file, idx))
  }
  const fromFiles = Array.from(data.files ?? [])
  if (fromFiles.length > 0) {
    return fromFiles.map((file, idx) => normalizePastedFile(file, idx))
  }
  return decodeHtmlClipboardImage(data)
}

function plainText(text: string) {
  return text
    .replace(/```[a-zA-Z]*\n?/g, '')
    .replace(/```/g, '')
    .replace(/`([^`]*)`/g, '$1')
    .replace(/\*\*([^*]+)\*\*/g, '$1')
    .replace(/\s+/g, ' ')
    .trim()
}

type RosterPreview = { text: string; at: string }

function mainSessionOf(item: Agent) {
  return (
    item.windows.find(
      (window) => !window.closedAt && (window.id === 'main' || window.id === `user:${item.id}`),
    )?.id ??
    item.windows.find((window) => !window.closedAt)?.id ??
    'main'
  )
}

async function loadRosterPreviews(items: Agent[]) {
  const result: Record<string, RosterPreview> = {}
  await Promise.all(
    items.map(async (item) => {
      try {
        const page = await loadJournal(item.id, mainSessionOf(item), { limit: PREVIEW_PAGE })
        const text = previewOf(page.entries)
        const at = previewAt(page.entries)
        if (text) result[item.id] = { text, at }
      } catch {
        // A failed preview leaves the previous line in place.
      }
    }),
  )
  return result
}

function mergeJournalPage(previous: JournalPage | undefined, page: JournalPage): JournalPage {
  if (!previous || previous.entries.length === 0 || page.entries.length === 0) {
    return page.entries.length === 0 && previous ? previous : page
  }
  const anchor = page.entries[0]?.id
  const index = anchor ? previous.entries.findIndex((entry) => entry.id === anchor) : -1
  if (index > 0) {
    return {
      entries: [...previous.entries.slice(0, index), ...page.entries],
      hasMore: previous.hasMore,
    }
  }
  return page
}

function prependJournalPage(current: JournalPage, older: JournalPage): JournalPage {
  const seen = new Set(current.entries.map((entry) => entry.id))
  const prefix = older.entries.filter((entry) => entry.id && !seen.has(entry.id))
  return { entries: [...prefix, ...current.entries], hasMore: older.hasMore }
}

function sortByActivity(items: Agent[], previews: Record<string, RosterPreview>) {
  return [...items].sort((left, right) => {
    const leftIsHub = left.id === 'intelligence-hub'
    const rightIsHub = right.id === 'intelligence-hub'
    if (leftIsHub !== rightIsHub) return leftIsHub ? -1 : 1
    const leftAt = previews[left.id]?.at || left.updatedAt
    const rightAt = previews[right.id]?.at || right.updatedAt
    const delta = rightAt.localeCompare(leftAt)
    if (delta !== 0) return delta
    return displayName(left).localeCompare(displayName(right), 'zh')
  })
}

function previewOf(entries: JournalEntry[]) {
  for (let index = entries.length - 1; index >= 0; index -= 1) {
    const entry = entries[index]
    if (entry.kind !== 'user' && entry.kind !== 'assistant') continue
    if (entry.stop === 'inbox') continue
    const text = plainText(entry.text)
    if (!text) continue
    if (entry.kind === 'user') {
      const injected = classifySystemInjectedMessage(entry.text)
      if (injected) return `[${injected.badge}] ${injected.preview}`.slice(0, 80)
      return `你：${text.slice(0, 80)}`
    }
    return text.slice(0, 80)
  }
  return ''
}

function previewAt(entries: JournalEntry[]) {
  for (let index = entries.length - 1; index >= 0; index -= 1) {
    const entry = entries[index]
    if (entry.kind !== 'user' && entry.kind !== 'assistant') continue
    if (entry.stop === 'inbox') continue
    if (!plainText(entry.text)) continue
    return entry.at
  }
  return ''
}

function listTime(iso: string) {
  const date = new Date(iso)
  if (Number.isNaN(date.getTime())) return ''
  const now = new Date()
  if (sameDay(date, now)) return clock(date)
  const yesterday = new Date(now)
  yesterday.setDate(now.getDate() - 1)
  if (sameDay(date, yesterday)) return '昨天'
  if (date.getFullYear() === now.getFullYear()) return `${date.getMonth() + 1}/${date.getDate()}`
  return `${date.getFullYear()}/${date.getMonth() + 1}/${date.getDate()}`
}

function stampBetween(previous: Line | undefined, line: Line) {
  if (!line.at) return ''
  const date = new Date(line.at)
  if (Number.isNaN(date.getTime())) return ''
  if (previous?.at) {
    const earlier = new Date(previous.at)
    if (!Number.isNaN(earlier.getTime())) {
      const gap = date.getTime() - earlier.getTime()
      if (sameDay(date, earlier) && gap >= 0 && gap < 5 * 60 * 1000) return ''
    }
  }
  const time = clock(date)
  const now = new Date()
  if (sameDay(date, now)) return time
  const yesterday = new Date(now)
  yesterday.setDate(now.getDate() - 1)
  if (sameDay(date, yesterday)) return `昨天 ${time}`
  return `${date.getMonth() + 1}月${date.getDate()}日 ${time}`
}

function sameDay(left: Date, right: Date) {
  return left.toDateString() === right.toDateString()
}

function clock(date: Date) {
  return date.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit', hour12: false })
}

function effortLabel(value: string) {
  if (value === 'max') return '最深'
  if (value === 'high') return '高'
  return '低'
}

function securityModeLabel(mode: SecurityPermissionMode) {
  if (mode === 'read_only') return '只读'
  if (mode === 'danger_full_access') return '完全权限'
  return '写入'
}
