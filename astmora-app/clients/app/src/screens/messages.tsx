import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { useIsTabActive, useTabRouteSearch } from '@/lib/tab-route-context'
import { consumeLauncherPrompt } from '@/lib/launcher-handoff'
import {
  AlertTriangle,
  Archive,
  ArrowDown,
  ArrowLeft,
  Brain,
  ChevronDown,
  ChevronRight,
  FolderTree,
  GitBranch,
  Globe,
  Laptop,
  LayoutDashboard,
  Layers,
  Loader2,
  MessageSquare,
  PanelLeft,
  PanelRight,
  Plus,
  Sparkles,
  SquareTerminal,
  Users,
  X,
} from 'lucide-react'
import {
  CreateGroupDialog,
  GroupChatPane,
  JoinGroupDialog,
} from '@/components/group-chat-pane'
import { MeshRemoteAgentPane } from '@/components/mesh-remote-agent-pane'
import { GROUP_MENTIONS_EVENT, getMentionedGroupIds } from '@/components/group-notifier'
import { type ProcessBadge, type RightWorkbenchTab } from '@/components/right-workbench'
import { isWorkbenchPluginTabId, PLUGIN_OPEN_PANEL_EVENT } from '@/lib/plugin-contributions'
import type { ChangesSection } from '@/components/workbench-changes-pane'
import { type WorkbenchFileMutation } from '@/components/workbench-files-pane'
import {
  formatFileTabLabels,
  type WorkspaceFileTab,
  WorkspaceFileTabPane,
} from '@/components/workspace-file-tab-pane'
import { HubBrainsFloatingPill } from '@/components/home/hub-brains-pill'
import { LiveSwarmPill, type LiveSwarmAgentItem } from '@/components/chat/live-swarm-pill'
import { SessionTasksStrip } from '@/components/chat/session-tasks-strip'
import { openDecisionModal } from '@/components/decision-modal'
import { VoiceCallDialog } from '@/components/voice-call-dialog'
import { useVoiceCapabilityEnabled } from '@/lib/system-capabilities'
import { SubtleFileIcon } from '@/components/markdown-code'
import {
  OPEN_WORKBENCH_VIRTUAL_SCREEN_EVENT,
  setVirtualScreenTarget,
  startVirtualScreen,
} from '@/lib/virtual-screen-store'
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
} from 'react'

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
} from '@/components/agent-context-menu'
import { createWorkspaceTab } from '@/lib/workspace-tabs-store'
import { openCommandMenu } from '@/components/command-menu'
import { CredentialRequestBannerStack } from '@/components/credential-prompt-modal'
import { normalizeBoardSession } from '@/components/chat-board-pane'
import { ChoiceCardStack } from '@/components/choice-card'
import { parseSlashInput, type SlashCommandId } from '@/lib/slash-commands'
import {
  normalizePendingSteers,
  type LoopWarningState,
  type TokenUsage,
} from '@/lib/runtime-stream'
import {
  clampRosterWidth,
  defaultRosterWidth,
  maxRosterWidth,
  readRosterWidth,
  ROSTER_MIN,
  writeRosterWidth,
} from '@/lib/roster-width'
import {
  buildFlatWindowTabs,
  formatCompactSessionLabel,
  isGroupChatWindow,
  isHubMindWindow,
  isSystemCreatedWindow,
} from '@/lib/chat-chrome'
import { classifyChatError, resolveLlmReadiness } from '@/lib/llm-readiness'
import { LlmSetupBanner } from '@/components/llm-setup-banner'
import {
  clearServiceNotices,
  closeWindow,
  computeGroupUnreadSummary,
  forkWindow,
  getBoardSnapshot,
  getGroupSettings,
  getSecurityPolicy,
  getSessionContext,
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
  stopChat,
  watchEvents,
  type Agent,
  type RunEvent,
  type RunFrame,
} from '../api'
import { isRemotePeerClient, listClients } from '../client'
import {
  describeLiveTool,
  formatCompletedToolSummary,
  formatLiveToolHeadline,
  formatLiveToolPreview,
  isSearchToolName,
  summarizeStepsActivity,
} from '../lib/live-activity'
import {
  foldLive,
  foldLiveAnswerState,
  foldResumedBatch,
  isResumedAnswerLanded,
  isThinkingTitle,
  liveThinkingStep,
  normalizeProseForMatch,
  resolveVisibleLiveAnswer,
  turnSessionKey,
  type ResumedRun,
  type Step,
} from '../lib/resumed-run'
import { apiUrl, isTauriDesktop } from '../server-base'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { PhoneBar } from '@/components/phone-bar'
import { ServiceNoticesPane } from '@/components/service-notices-pane'
import { Separator } from '@/components/ui/separator'
import { useIsMobile } from '@/hooks/use-mobile'
import type { WorkspacePathTarget } from '@/lib/inline-code-semantics'
import {
  buildAgentDirectoryEntries,
  type CleanRecentSession,
} from '@/lib/recent-sessions'
import { GroupAvatar } from '../face'
import { cleanAgentName, displayName, resolvedDeviceName, sortAgents, subtitle } from '../people'
import { HomeLauncher } from './home'

import { ChatActionReplyContext, ChatFileLinkContext } from './messages/contexts'
import {
  buildAgentFileIndex,
  defaultAgentPath,
  readFileTabs,
  resolveIndexedEntry,
  resolveServerFilePath,
  writeFileTabs,
} from './messages/file-tabs'
import {
  readProcessOpen,
  readRosterOpen,
  readWorkbenchTab,
  useIsDesktopXl,
  writeProcessOpen,
  writeRosterOpen,
  writeWorkbenchTab,
} from './messages/storage'
import {
  clearWindowTurn,
  collectRuns,
  EMPTY_LINES,
  EMPTY_STEPS,
  EMPTY_STRINGS,
  hasTurnAnswerLanded,
  indexOfLine,
  isLegacyTriadSessionId,
  isRestartInterruptedPreview,
  lastMineId,
  lastTurnAnchor,
  launchedQueue,
  LAUNCHER_AGENT_ID,
  latestPreviewSessionOf,
  loadRosterPreviews,
  mainSessionOf,
  mergeJournalPage,
  MESSAGE_PAGE,
  normRosterSessionKey,
  pendingAlreadyShown,
  pendingAnchor,
  prependJournalPage,
  previewAt,
  previewOf,
  queueId,
  securityModeLabel,
  threadLines,
  turnAnswerLanded,
  windowLabel,
  type ProcessRun,
  type QueuedSend,
  type RosterPreview,
  type WindowTurn,
} from './messages/turn-utils'
import { InlineLiveProcess } from './messages/process-timeline'
import { Composer, type ComposerHandle } from './messages/composer'
import { RosterContextMenus, type RosterMenuState } from './messages/context-menus'
import { DesktopTabsOverlayMenus } from './messages/desktop-tabs-menu'
import { RosterSidebar } from './messages/roster-sidebar'
import { SwitcherSheet } from './messages/switcher-sheet'
import { Bubble, ReplyingStatus, ThreadLine } from './messages/thread-line'
import { MessagesWorkbenchPanel } from './messages/workbench-panel'


export function Messages() {
  const isTabActive = useIsTabActive()
  const isTabActiveRef = useRef(isTabActive)
  isTabActiveRef.current = isTabActive
  const routeSearch = useTabRouteSearch('/')
  const requestedId = routeSearch.agent
  const windowId = routeSearch.window
  const requestedFile = routeSearch.file
  const requestedLine = routeSearch.line

  const agentId =
    requestedId === 'governance' || isGovernanceAgentId(requestedId) ? '' : requestedId
  const isServiceNotices = agentId === SERVICE_NOTICES_ID
  const isLauncherView = !agentId || agentId === LAUNCHER_AGENT_ID
  const groupChatId = parseGroupChatId(agentId)
  const isGroupChat = Boolean(groupChatId)
  const meshRemoteTarget = parseMeshAgentParam(agentId)
  const isMeshRemoteChat = Boolean(meshRemoteTarget)
  const chatAgentId =
    isServiceNotices || isGroupChat || isMeshRemoteChat || isLauncherView ? '' : agentId
  const normalizedRouteWindow =
    !windowId || windowId === 'main' || windowId === `user:${chatAgentId}` ? '' : windowId
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const [query, setQuery] = useState('')
  const [groupQuery, setGroupQuery] = useState('')
  const [rosterTab, setRosterTab] = useState<'agents' | 'groups'>(() =>
    isGroupChat ? 'groups' : 'agents',
  )
  const [rosterIncludeSystem, setRosterIncludeSystem] = useState(false)
  const [rosterRunningOnly, setRosterRunningOnly] = useState(false)
  const [rosterFilterOpen, setRosterFilterOpen] = useState(false)
  const [expandedAgents, setExpandedAgents] = useState<Record<string, boolean>>({})
  const [closingRosterWindowKey, setClosingRosterWindowKey] = useState('')
  const [creatingWindowForAgent, setCreatingWindowForAgent] = useState('')
  const [dismissedInterruptBanner, setDismissedInterruptBanner] = useState(false)
  const [resumingInterrupted, setResumingInterrupted] = useState(false)
  const rosterFilterRef = useRef<HTMLDivElement | null>(null)
  const prevGroupChatIdRef = useRef(groupChatId)
  const prevChatTargetRef = useRef(chatAgentId || (isMeshRemoteChat ? agentId : ''))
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
  const [rosterMenu, setRosterMenu] = useState<RosterMenuState>(null)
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
  const [processOpen, setProcessOpen] = useState(() => readProcessOpen())
  const setProcessOpenSafe = useCallback(
    (next: boolean | ((prev: boolean) => boolean)) => {
      if (typeof next === 'function') {
        setProcessOpen((prev) => {
          const val = next(prev)
          writeProcessOpen(val, setProcessOpen)
          return val
        })
      } else {
        writeProcessOpen(next, setProcessOpen)
      }
    },
    [],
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
    const prevGroup = prevGroupChatIdRef.current
    const curTarget = chatAgentId || (isMeshRemoteChat ? agentId : '')
    const prevTarget = prevChatTargetRef.current
    prevGroupChatIdRef.current = groupChatId
    prevChatTargetRef.current = curTarget
    if (groupChatId && groupChatId !== prevGroup) {
      setRosterTab('groups')
    } else if (curTarget && curTarget !== prevTarget) {
      setRosterTab('agents')
    }
  }, [agentId, chatAgentId, groupChatId, isMeshRemoteChat])

  useEffect(() => {
    if (!rosterFilterOpen) return
    const onPointerDown = (ev: PointerEvent) => {
      const target = ev.target as Node | null
      if (!target) return
      if (!rosterFilterRef.current?.contains(target)) setRosterFilterOpen(false)
    }
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') setRosterFilterOpen(false)
    }
    window.addEventListener('pointerdown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    return () => {
      window.removeEventListener('pointerdown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
    }
  }, [rosterFilterOpen])

  useEffect(() => {
    setRosterOpen(readRosterOpen())
    const onEnsureRoster = () => {
      writeRosterOpen(true, setRosterOpen)
    }
    const onCollapseRoster = () => {
      writeRosterOpen(false, setRosterOpen)
    }
    const onToggleRoster = () => {
      if (!isTabActiveRef.current) return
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
  }, [setProcessOpenSafe])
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
  const allPendingApprovalsQuery = useQuery({
    queryKey: ['approvals', 'all-pending'],
    queryFn: () => listPendingApprovals(),
    staleTime: 10_000,
    refetchInterval: 15_000,
    retry: false,
  })
  const allPendingChoicesQuery = useQuery({
    queryKey: ['choices', 'all-pending'],
    queryFn: () => listChoices({ pending: true }),
    staleTime: 10_000,
    refetchInterval: 15_000,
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
    const goalText = currentWindow?.goal?.trim() || ''
    const pendingCount = isMainSession ? (chatBoard.data?.schedules.length ?? 0) : 0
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
    if (!selected || !journal.data) return
    const isHumanSession =
      mainSessionOf(selected) === sessionId || sessionId.startsWith('chat-')
    if (!isHumanSession) return
    const text = previewOf(journal.data.entries)
    if (!text) return
    const next = { text, at: previewAt(journal.data.entries) }
    const isLatestWindow = latestPreviewSessionOf(selected) === sessionId
    queryClient.setQueryData<Record<string, RosterPreview>>(
      ['previews', rosterKey],
      (current) => {
        const prev = current?.[selected.id]
        if (prev && prev.text === next.text && prev.at === next.at) return current
        if (!isLatestWindow && prev?.at && next.at && next.at < prev.at) return current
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
    },
    [activeAgentDevice, agentId, navigate, windowId],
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
        void navigate({ to: '/', search: { agent: agentId, window: windowId }, replace: true })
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
        if (nextTab) {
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
    [activeFileTab?.id, agentId, fileTabsByAgent, navigate, windowId],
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
    const normalizedWin =
      !nextWindow || nextWindow === 'main' || nextWindow === `user:${id}` ? '' : nextWindow
    void navigate({ to: '/', search: { agent: id, window: normalizedWin } })
  }, [navigate])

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

  const noticeUnread = serviceNotices.data?.unreadCount ?? 0
  const urgentNoticeUnread = useMemo(
    () =>
      (serviceNotices.data?.items ?? []).filter(
        (item) => !item.read && item.level === 'error',
      ).length,
    [serviceNotices.data?.items],
  )

  const pendingSessionKeys = useMemo(() => {
    const set = new Set<string>()
    for (const item of allPendingApprovalsQuery.data?.items ?? []) {
      const aid = item.agent_id || ''
      const sid = item.session_id || 'main'
      if (aid) set.add(normRosterSessionKey(aid, sid))
    }
    for (const item of allPendingChoicesQuery.data?.items ?? []) {
      const aid = item.agent_id || ''
      const sid = item.session_id || 'main'
      if (aid) set.add(normRosterSessionKey(aid, sid))
    }
    return set
  }, [allPendingApprovalsQuery.data?.items, allPendingChoicesQuery.data?.items])

  const agentsById = useMemo(() => {
    const map = new Map<string, Agent>()
    for (const item of agents.data ?? []) {
      map.set(item.id, item)
    }
    return map
  }, [agents.data])

  const agentsForDirectory = useMemo(() => {
    const previewsMap = previews.data ?? {}
    return (agents.data ?? []).map((item) => {
      const previewAtIso = previewsMap[item.id]?.at
      if (previewAtIso && previewAtIso > (item.updatedAt || '')) {
        return { ...item, updatedAt: previewAtIso }
      }
      return item
    })
  }, [agents.data, previews.data])

  const directory = useMemo(
    () =>
      buildAgentDirectoryEntries(agentsForDirectory, {
        includeSystem: rosterIncludeSystem,
        runningOnly: rosterRunningOnly,
        query,
        pendingSessionKeys,
      }),
    [agentsForDirectory, pendingSessionKeys, query, rosterIncludeSystem, rosterRunningOnly],
  )

  const activeExpertEntries = useMemo(
    () => directory.expertEntries.filter((entry) => entry.running || entry.pendingDecision),
    [directory.expertEntries],
  )
  const idleExpertEntries = useMemo(
    () => directory.expertEntries.filter((entry) => !entry.running && !entry.pendingDecision),
    [directory.expertEntries],
  )
  const liveSwarmItems = useMemo<LiveSwarmAgentItem[]>(() => {
    const all = [
      ...(directory.hubEntry ? [directory.hubEntry] : []),
      ...directory.expertEntries,
    ]
    return all
      .filter((entry) => entry.running || entry.pendingDecision)
      .map((entry) => {
        const runningWin = entry.windows.find((w) => w.running)
        const pendingWin = entry.windows.find((w) => w.pendingDecision)
        const targetWin = runningWin ?? pendingWin
        const agentMeta =
          (targetWin?.windowId
            ? liveBgMeta[`${entry.agentId}:${targetWin.windowId}`]
            : undefined) ??
          liveBgMeta[`${entry.agentId}:main`] ??
          liveBgMeta[`${entry.agentId}:user:${entry.agentId}`] ??
          Object.entries(liveBgMeta).find(([k]) => k.startsWith(`${entry.agentId}:`))?.[1]
        return {
          agentId: entry.agentId,
          label: entry.label,
          running: entry.running,
          pendingDecision: entry.pendingDecision,
          actionText: entry.running ? agentMeta?.action || undefined : undefined,
          sessionId: targetWin?.windowId || '',
        }
      })
  }, [directory.expertEntries, directory.hubEntry, liveBgMeta])

  const headerSwarmItems = useMemo(
    () => liveSwarmItems.filter((item) => item.agentId !== chatAgentId),
    [chatAgentId, liveSwarmItems],
  )
  const totalPendingDecisionCount =
    (allPendingApprovalsQuery.data?.items?.length ?? 0) +
    (allPendingChoicesQuery.data?.items?.length ?? 0)
  const stoppingSwarmAgentId = stopAgentMutation.isPending
    ? (stopAgentMutation.variables?.agentId ?? '')
    : ''

  const interruptedEntries = useMemo(() => {
    const previewsMap = previews.data ?? {}
    const all = [
      ...(directory.hubEntry ? [directory.hubEntry] : []),
      ...directory.expertEntries,
    ]
    return all.filter(
      (entry) => !entry.running && isRestartInterruptedPreview(previewsMap[entry.agentId]?.text),
    )
  }, [directory.expertEntries, directory.hubEntry, previews.data])

  const handleResumeAllInterrupted = useCallback(async () => {
    if (resumingInterrupted || interruptedEntries.length === 0) return
    setResumingInterrupted(true)
    const targets = interruptedEntries.map((entry) => {
      const agentObj = agentsById.get(entry.agentId)
      return {
        agentId: entry.agentId,
        sessionId: agentObj ? latestPreviewSessionOf(agentObj) : 'main',
      }
    })
    try {
      const settled = await Promise.all(
        targets.map(
          ({ agentId: targetId, sessionId: targetSid }) =>
            new Promise<boolean>((resolve) => {
              let done = false
              const finish = (ok: boolean) => {
                if (done) return
                done = true
                resolve(ok)
              }
              const timer = window.setTimeout(() => finish(true), 1200)
              void sendChat(targetId, '继续', targetSid, () => {
                window.clearTimeout(timer)
                finish(true)
              })
                .then(() => {
                  window.clearTimeout(timer)
                  finish(true)
                })
                .catch(() => {
                  window.clearTimeout(timer)
                  finish(false)
                })
                .finally(() => {
                  void queryClient.invalidateQueries({ queryKey: ['agents'] })
                  void queryClient.invalidateQueries({ queryKey: ['previews'] })
                })
            }),
        ),
      )
      const resumedCount = settled.filter(Boolean).length
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      void queryClient.invalidateQueries({ queryKey: ['previews'] })
      if (resumedCount > 0) {
        setDismissedInterruptBanner(true)
        flashRosterNotice(`已续跑 ${resumedCount} 个暂停任务`)
      } else {
        flashRosterNotice('续跑请求未成功，请点击单个会话重试')
      }
    } finally {
      setResumingInterrupted(false)
    }
  }, [agentsById, flashRosterNotice, interruptedEntries, queryClient, resumingInterrupted])

  const groupUnreadSummary = computeGroupUnreadSummary(groupsQuery.data)
  const totalGroupUnread = groupUnreadSummary.loudUnread

  const groupsList = useMemo(() => {
    const raw = (groupsQuery.data?.groups ?? []).filter(
      (g) => effectiveGroupKind(g) !== 'state_machine',
    )
    const readSeqs = groupsQuery.data?.readSeqs ?? {}
    const pinnedSet = new Set(groupsQuery.data?.pinnedGroups ?? [])
    const mutedSet = new Set(groupsQuery.data?.mutedGroups ?? [])
    const e2eeSet = new Set(groupsQuery.data?.e2eeGroups ?? [])
    const q = groupQuery.trim().toLowerCase()
    return [...raw]
      .filter((g) => {
        if (!q) return true
        return `${g.name || ''} ${g.description || ''} ${g.id}`.toLowerCase().includes(q)
      })
      .map((g) => ({
        group: g,
        kind: effectiveGroupKind(g),
        pinned: pinnedSet.has(g.id) || Boolean(g.is_account_mesh_all),
        muted: mutedSet.has(g.id),
        encrypted: e2eeSet.has(g.id),
        mentioned: mentionedGroupIds.has(g.id),
        unread: Math.max(0, (g.latest_seq ?? 0) - (readSeqs[g.id] ?? 0)),
      }))
      .sort((a, b) => {
        const aMeshAll = Boolean(a.group.is_account_mesh_all)
        const bMeshAll = Boolean(b.group.is_account_mesh_all)
        if (aMeshAll !== bMeshAll) return aMeshAll ? -1 : 1
        if (a.pinned !== b.pinned) return a.pinned ? -1 : 1
        return (b.group.updated_at || b.group.created_at || '').localeCompare(
          a.group.updated_at || a.group.created_at || '',
        )
      })
  }, [groupsQuery.data, groupQuery, mentionedGroupIds])

  const pinnedGroups = useMemo(() => groupsList.filter((g) => g.pinned), [groupsList])
  const regularGroups = useMemo(() => groupsList.filter((g) => !g.pinned), [groupsList])

  const isMacPlatform =
    typeof navigator !== 'undefined' && /mac|iphone|ipad/i.test(navigator.platform || '')

  const toggleAgentExpanded = useCallback((e: ReactMouseEvent, targetAgentId: string) => {
    e.preventDefault()
    e.stopPropagation()
    setExpandedAgents((prev) => ({ ...prev, [targetAgentId]: !prev[targetAgentId] }))
  }, [])

  const handleRosterNewWindow = useCallback(
    async (e: ReactMouseEvent, targetAgentId: string) => {
      e.preventDefault()
      e.stopPropagation()
      if (creatingWindowForAgent) return
      setCreatingWindowForAgent(targetAgentId)
      try {
        const updated = await openWindow(targetAgentId, '')
        refreshAgent(updated)
        const created = updated.windows.filter((w) => !w.closedAt).at(-1)
        openAgent(
          targetAgentId,
          created?.id && created.id !== 'main' && created.id !== `user:${targetAgentId}`
            ? created.id
            : '',
        )
      } catch {
        openAgent(targetAgentId, '')
      } finally {
        setCreatingWindowForAgent('')
      }
    },
    [creatingWindowForAgent, openAgent, refreshAgent],
  )

  const handleRosterCloseWindow = useCallback(
    async (e: ReactMouseEvent, item: CleanRecentSession) => {
      e.preventDefault()
      e.stopPropagation()
      if (!item.windowId || closingRosterWindowKey) return
      setClosingRosterWindowKey(item.key)
      try {
        const updated = await closeWindow(item.agentId, item.windowId)
        refreshAgent(updated)
        void queryClient.invalidateQueries({ queryKey: ['worktrees'] })
        if (chatAgentId === item.agentId && normalizedRouteWindow === item.windowId) {
          openAgent(item.agentId, '')
        }
      } catch {
        // ignore transient close error
      } finally {
        setClosingRosterWindowKey('')
      }
    },
    [chatAgentId, closingRosterWindowKey, normalizedRouteWindow, openAgent, queryClient, refreshAgent],
  )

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
    const anchorBeforeSend = lastMineId(lines)
    setLiveTurns((current) => ({
      ...current,
      [turnKey]: {
        steps: [liveThinkingStep('live-think')],
        sending: true,
        pending: message,
        closedAnswers: [],
        liveAnswer: '',
        anchor: anchorBeforeSend,
        userEntryId: '',
        assistantEntryId: '',
      },
    }))
    let sawQueued = false
    let sawFinished = false
    let finishedUserId = ''
    let finishedAssistantId = ''
    let finishedContent = ''
    let streamedLatestRound = ''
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
          streamedLatestRound = ''
          if (ev.user_entry_id) finishedUserId = ev.user_entry_id
        } else if (ev.event === 'answer_delta') {
          if (ev.text) streamedLatestRound += ev.text
          if (ev.text?.trim()) {
            streamedProseNow = true
            sawLiveProse = true
          }
        } else if (ev.event === 'tools_started' || ev.event === 'tool_call') {
          if (streamedProseNow) {
            shouldRefreshJournal = true
            streamedProseNow = false
          }
          streamedLatestRound = ''
        } else if (ev.event === 'finished') {
          sawFinished = true
          if (ev.assistant_entry_id && !sawQueued) {
            finishedAssistantId = ev.assistant_entry_id
          }
          if (ev.content?.trim()) {
            sawLiveProse = true
            finishedContent = ev.content
          }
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
      const refreshedEntries = refreshedJournal?.entries ?? []
      const exactLanded = Boolean(
        finishedAssistantId &&
          refreshedEntries.some((entry) => entry.id === finishedAssistantId),
      )
      const expectedFinalProse = normalizeProseForMatch(finishedContent || streamedLatestRound)
      let proseMatchedEntryId = ''
      if (!exactLanded && sawFinished && expectedFinalProse) {
        const floorIndex = anchorBeforeSend
          ? refreshedEntries.findIndex((entry) => entry.id === anchorBeforeSend)
          : -1
        for (let i = refreshedEntries.length - 1; i > floorIndex; i -= 1) {
          const entry = refreshedEntries[i]
          if (
            entry.kind === 'assistant' &&
            !entry.hasToolCalls &&
            normalizeProseForMatch(entry.text) === expectedFinalProse
          ) {
            proseMatchedEntryId = entry.id
            break
          }
        }
      }
      const landedAssistantId = exactLanded ? finishedAssistantId : proseMatchedEntryId
      const landedInJournal = Boolean(landedAssistantId)
      if (landedInJournal) {
        setResumed((current) => {
          const open = current[turnKey]
          if (!open || open.done) return current
          if (open.userEntryId && finishedUserId && open.userEntryId !== finishedUserId) {
            return current
          }
          return {
            ...current,
            [turnKey]: { ...open, done: true, assistantEntryId: landedAssistantId },
          }
        })
        setLiveTurns((current) => clearWindowTurn(current, turnKey))
      } else if (sawLiveProse && (!sawFinished || Boolean(finishedAssistantId))) {
        setLiveTurns((current) => {
          const open = current[turnKey]
          if (!open) return current
          return { ...current, [turnKey]: { ...open, sending: false } }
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
    let anchor = expectedUserId ? indexOfLine(lines, expectedUserId) : -1
    if (anchor < 0 && turn) {
      anchor = pendingAnchor(lines, turn)
      if (anchor < 0) {
        const floor = turn.anchor ? indexOfLine(lines, turn.anchor) : -1
        if ((!turn.anchor || floor >= 0) && anchorNow > floor) {
          anchor = anchorNow
        }
      }
    } else if (anchor < 0) {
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
      <RosterSidebar
        rosterAsideRef={rosterAsideRef}
        rosterFilterRef={rosterFilterRef}
        isMobile={isMobile}
        rosterWidth={rosterWidth}
        rosterOpen={rosterOpen}
        resizingRoster={resizingRoster}
        agentId={agentId}
        chatAgentId={chatAgentId}
        normalizedRouteWindow={normalizedRouteWindow}
        groupChatId={groupChatId}
        isLauncherView={isLauncherView}
        isServiceNotices={isServiceNotices}
        isMacPlatform={isMacPlatform}
        agentsCount={agents.data?.length}
        agentsLoading={agents.isLoading}
        agentsError={agents.isError}
        agentsById={agentsById}
        handsList={hands.data ?? []}
        previewsMap={previews.data}
        liveBgMeta={liveBgMeta}
        rosterTab={rosterTab}
        setRosterTab={setRosterTab}
        query={query}
        setQuery={setQuery}
        groupQuery={groupQuery}
        setGroupQuery={setGroupQuery}
        rosterFilterOpen={rosterFilterOpen}
        setRosterFilterOpen={setRosterFilterOpen}
        rosterRunningOnly={rosterRunningOnly}
        setRosterRunningOnly={setRosterRunningOnly}
        rosterIncludeSystem={rosterIncludeSystem}
        setRosterIncludeSystem={setRosterIncludeSystem}
        directory={directory}
        activeExpertEntries={activeExpertEntries}
        idleExpertEntries={idleExpertEntries}
        interruptedEntries={interruptedEntries}
        dismissedInterruptBanner={dismissedInterruptBanner}
        setDismissedInterruptBanner={setDismissedInterruptBanner}
        resumingInterrupted={resumingInterrupted}
        handleResumeAllInterrupted={handleResumeAllInterrupted}
        expandedAgents={expandedAgents}
        toggleAgentExpanded={toggleAgentExpanded}
        creatingWindowForAgent={creatingWindowForAgent}
        handleRosterNewWindow={handleRosterNewWindow}
        closingRosterWindowKey={closingRosterWindowKey}
        handleRosterCloseWindow={handleRosterCloseWindow}
        meshPeers={meshAgentsQuery.data?.peers ?? []}
        meshFetching={meshAgentsQuery.isFetching}
        onRefetchMesh={() => void meshAgentsQuery.refetch()}
        groupsList={groupsList}
        pinnedGroups={pinnedGroups}
        regularGroups={regularGroups}
        totalGroupUnread={totalGroupUnread}
        groupsError={groupsQuery.isError}
        groupAvatars={groupsQuery.data?.groupAvatars ?? {}}
        rosterMenu={rosterMenu}
        setRosterMenu={setRosterMenu}
        noticeUnread={noticeUnread}
        urgentNoticeUnread={urgentNoticeUnread}
        markAllNoticesReadFromMenu={markAllNoticesReadFromMenu}
        agentTitle={agentTitle}
        openAgent={openAgent}
        openAgentCreator={openAgentCreator}
        openGroupCreator={openGroupCreator}
        onOpenGroupJoin={() => setGroupJoinOpen(true)}
        onCollapseRoster={() => writeRosterOpen(false, setRosterOpen)}
        onNavigateContacts={() => void navigate({ to: '/contacts', search: { agent: '' } })}
        onRosterResizeDown={onRosterResizeDown}
        resetRosterWidth={resetRosterWidth}
        onRosterResizeKey={onRosterResizeKey}
      />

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
                aria-label={activeFileTab ? '返回聊天' : '返回名单'}
                onClick={() =>
                  activeFileTab ? openAgent(agentId, windowId) : openAgent('')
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
            {!rosterOpen && (
              <>
                <button
                  type="button"
                  aria-label="展开会话栏"
                  title="展开会话栏"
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
              const { tabs: rawTabs, archivedList, activeArchivedWindow } = buildFlatWindowTabs(
                regularWindows,
                archivedWindows,
                sessionId,
                agentId,
              )
              const tabs = rawTabs.filter(
                (t) =>
                  !isGroupChatWindow(t.window, agentId) ||
                  t.window.id === sessionId ||
                  t.activeChild !== null,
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
                                  void navigate({
                                    to: '/',
                                    search: {
                                      agent: agentId,
                                      window: windowId,
                                      file: tab.path,
                                      ...(tab.lineStart ? { line: tab.lineStart } : {}),
                                    },
                                  })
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
                          title={`历史归档窗口 (${archivedList.length})`}
                          onClick={(event) => openAnchoredMenu('archived', event.currentTarget)}
                          className="inline-flex h-7 items-center gap-1 rounded-md px-1.5 text-[11.5px] font-normal text-muted-foreground/70 transition-colors hover:bg-muted/60 hover:text-foreground"
                        >
                          <Archive
                            size={12.5}
                            strokeWidth={1.6}
                            className="shrink-0 opacity-75"
                          />
                          <span className="tabular-nums">{archivedList.length}</span>
                          <ChevronDown size={11} className="shrink-0 opacity-60" />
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
                  <DesktopTabsOverlayMenus
                    menu={desktopTabsMenu}
                    activeChildrenTab={activeChildrenTab ?? null}
                    filteredChildren={filteredChildren}
                    archivedList={archivedList}
                    filteredArchived={filteredArchived}
                    mainSessionLabel={mainSessionLabel}
                    agentId={agentId}
                    sessionId={sessionId}
                    hasActiveFileTab={Boolean(activeFileTab)}
                    closing={closing}
                    query={desktopTabsQuery}
                    onQueryChange={setDesktopTabsQuery}
                    onSetClosing={setClosing}
                    onCloseIdleChildren={closeIdleChildWindows}
                    onConfirmCloseWindow={confirmCloseWindow}
                    onSelectWindow={(windowId) => {
                      openAgent(agentId, windowId)
                      setDesktopTabsMenu(null)
                      setDesktopTabsQuery('')
                    }}
                  />
                </div>
              )
            })()}
            <LiveSwarmPill
              items={headerSwarmItems}
              stoppingAgentId={stoppingSwarmAgentId}
              onInspectAgent={(aid, sid) => openAgent(aid, sid ?? '')}
              onStopAgent={(aid, sid) =>
                stopAgentMutation.mutate({ agentId: aid, session: sid || 'main' })
              }
              onOpenDecisions={() => openDecisionModal()}
              onOpenTasks={() => void navigate({ to: '/tasks', search: {} })}
            />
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
              className="mx-auto flex w-full max-w-[840px] flex-col gap-4 pb-10"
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
            {(() => {
              let lastAssistantLineId = ''
              if (!replying && !showPending) {
                for (let idx = bubbles.length - 1; idx >= 0; idx -= 1) {
                  if (bubbles[idx]?.side === 'theirs') {
                    lastAssistantLineId = bubbles[idx]!.id
                    break
                  }
                }
              }
              return bubbles.map((line, index) => (
                <ThreadLine
                  key={line.id}
                  line={line}
                  previous={bubbles[index - 1]}
                  steps={completedRunById.get(line.id)?.steps ?? EMPTY_STEPS}
                  isLastAssistant={Boolean(lastAssistantLineId && line.id === lastAssistantLineId)}
                  onQuickDirective={(directive) => {
                    if (directive.kind === 'open-changes') {
                      openWorkbenchTab('changes')
                    } else if (directive.reply) {
                      sendActionReply(directive.reply)
                    }
                  }}
                  onFork={forkMessage}
                />
              ))
            })()}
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
          <div
            aria-hidden="true"
            className="pointer-events-none absolute inset-x-0 bottom-0 z-10 h-6 bg-gradient-to-t from-background via-background/70 to-transparent"
          />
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
                className={`mx-auto mb-2 flex w-full max-w-[840px] items-start gap-2 rounded-xl border px-3 py-2 text-xs ${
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
          {isDesktopXl && (
            <MessagesWorkbenchPanel
              mode="desktop"
              open={processOpen}
              onOpenChange={setProcessOpenSafe}
              agentId={agentId}
              chatAgentId={chatAgentId}
              sessionId={sessionId}
              isMainSession={isMainSession}
              workspace={selected?.workspace}
              agentRelRoot={agentRelRoot}
              workClient={activeAgentDevice}
              activeFilePath={activeFileTab?.path}
              tab={workbenchTab}
              onTabChange={selectWorkbenchTab}
              runsCount={runs.length}
              liveRun={runs.some((run) => run.live)}
              activeUsage={activeUsage}
              processBadge={processBadge}
              board={chatBoard.data}
              hubName={selectedBaseName || name || '中枢主脑'}
              liveSwarmItems={liveSwarmItems}
              interruptedCount={interruptedEntries.length}
              resumingInterrupted={resumingInterrupted}
              pendingDecisionCount={totalPendingDecisionCount}
              activeWorktreeCount={activeWorktreeCount}
              stoppingAgentId={stoppingSwarmAgentId}
              changesSection={changesSection}
              onChangesSectionChange={setChangesSection}
              onRewound={handleChangesRewound}
              onWorktreesChanged={handleWorktreesChanged}
              showAssistantTab={showAssistantTab}
              coordinatorEnabled={selected?.coordinatorEnabled ?? false}
              coordinatorWakeAt={selected?.coordinatorWakeAt ?? ''}
              onInspectAgent={(aid, sid) => openAgent(aid, sid ?? '')}
              onStopAgent={(aid, sid) =>
                stopAgentMutation.mutate({ agentId: aid, session: sid || 'main' })
              }
              onResumeAllInterrupted={() => void handleResumeAllInterrupted()}
              onOpenTasks={() => void navigate({ to: '/tasks', search: {} })}
              onInspectBoardWindow={inspectBoardWindow}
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
            />
          )}
          </div>
          {!isDesktopXl && (
            <MessagesWorkbenchPanel
              mode="mobile"
              open={processSheet}
              onOpenChange={setProcessSheet}
              agentId={agentId}
              chatAgentId={chatAgentId}
              sessionId={sessionId}
              isMainSession={isMainSession}
              workspace={selected?.workspace}
              agentRelRoot={agentRelRoot}
              workClient={activeAgentDevice}
              activeFilePath={activeFileTab?.path}
              tab={workbenchTab}
              onTabChange={selectWorkbenchTab}
              runsCount={runs.length}
              liveRun={runs.some((run) => run.live)}
              activeUsage={activeUsage}
              processBadge={processBadge}
              board={chatBoard.data}
              hubName={selectedBaseName || name || '中枢主脑'}
              liveSwarmItems={liveSwarmItems}
              interruptedCount={interruptedEntries.length}
              resumingInterrupted={resumingInterrupted}
              pendingDecisionCount={totalPendingDecisionCount}
              activeWorktreeCount={activeWorktreeCount}
              stoppingAgentId={stoppingSwarmAgentId}
              changesSection={changesSection}
              onChangesSectionChange={setChangesSection}
              onRewound={handleChangesRewound}
              onWorktreesChanged={handleWorktreesChanged}
              showAssistantTab={showAssistantTab}
              coordinatorEnabled={selected?.coordinatorEnabled ?? false}
              coordinatorWakeAt={selected?.coordinatorWakeAt ?? ''}
              onInspectAgent={(aid, sid) => openAgent(aid, sid ?? '')}
              onStopAgent={(aid, sid) =>
                stopAgentMutation.mutate({ agentId: aid, session: sid || 'main' })
              }
              onResumeAllInterrupted={() => void handleResumeAllInterrupted()}
              onOpenTasks={() => void navigate({ to: '/tasks', search: {} })}
              onInspectBoardWindow={inspectBoardWindow}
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
            />
          )}
        </section>
      ) : agents.isSuccess && (agents.data?.length ?? 0) === 0 ? (
        <section className="hidden min-w-0 flex-1 flex-col bg-background md:flex">
          <header className="flex h-11 shrink-0 items-center gap-2 border-b border-border px-3">
            {!rosterOpen && (
              <>
                <button
                  type="button"
                  aria-label="展开会话栏"
                  title="展开会话栏"
                  className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  onClick={() => writeRosterOpen(true, setRosterOpen)}
                >
                  <PanelLeft size={15} strokeWidth={1.5} />
                </button>
                <Separator orientation="vertical" className="h-4" />
              </>
            )}
            <span className="text-[14px] font-normal text-foreground">指挥台</span>
          </header>
          <div className="flex min-h-0 flex-1 overflow-y-auto px-4 py-6 md:px-6">
            <FirstAgentOnboarding
              existingAgents={agents.data ?? []}
              onOpenFullCreator={openAgentCreator}
              onCreated={(created) => openAgent(created.id)}
            />
          </div>
        </section>
      ) : (
        <div
          className={
            isMobile
              ? agentId === LAUNCHER_AGENT_ID
                ? 'flex min-h-0 min-w-0 flex-1'
                : 'hidden'
              : 'flex min-h-0 min-w-0 flex-1'
          }
        >
          <HomeLauncher
            rosterOpen={rosterOpen}
            onOpenRoster={() => writeRosterOpen(true, setRosterOpen)}
            onBackMobile={isMobile ? () => openAgent('') : undefined}
          />
        </div>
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
      <RosterContextMenus
        menu={rosterMenu}
        onClose={() => setRosterMenu(null)}
        onOpenAgent={(id) => openAgent(id)}
        onOpenInNewTab={openRosterInNewTab}
        onOpenProfile={(id) => void navigate({ to: '/contacts', search: { agent: id } })}
        onFlashNotice={flashRosterNotice}
        onStartRename={(target) => {
          setRosterActionError('')
          setRenameTarget(target)
        }}
        onStartTrigger={(target) => {
          setRosterActionError('')
          setTriggerTarget(target)
        }}
        onStopAgent={(aid, sid) => stopAgentMutation.mutate({ agentId: aid, session: sid })}
        onStartRetire={(target) => {
          setRosterActionError('')
          setRetireSummary(null)
          setRetireTarget(target)
        }}
        onToggleGroupPolicy={(gid, flag, next) => void toggleGroupPolicyFlag(gid, flag, next)}
        onMarkGroupRead={(group) => void markGroupAsReadFromMenu(group)}
        onMarkAllNoticesRead={() => void markAllNoticesReadFromMenu()}
        onClearReadNotices={() => void clearReadNoticesFromMenu()}
        onOpenAgentCreator={() => openAgentCreator()}
        onOpenGroupCreator={openGroupCreator}
        onOpenGroupJoin={() => setGroupJoinOpen(true)}
        onRefreshAll={() => {
          void queryClient.invalidateQueries({ queryKey: ['agents'] })
          void queryClient.invalidateQueries({ queryKey: ['groups'] })
          void queryClient.invalidateQueries({ queryKey: ['service-notices'] })
          void queryClient.invalidateQueries({ queryKey: ['previews'] })
          flashRosterNotice('已刷新消息列表')
        }}
      />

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

