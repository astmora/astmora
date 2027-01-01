import { useQuery, useQueryClient } from '@tanstack/react-query'
import {
  AlertTriangle,
  ArrowDown,
  AudioLines,
  Brain,
  Check,
  ChevronDown,
  ChevronRight,
  CornerDownRight,
  Crown,
  Loader2,
  MapPin,
  Maximize2,
  Minimize2,
  Paperclip,
  Plus,
  RefreshCw,
  SendHorizontal,
  Shield,
  Sparkles,
  Square,
  Terminal,
  Wrench,
  X,
} from 'lucide-react'
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ChangeEvent,
  type CSSProperties,
  type KeyboardEvent,
} from 'react'
import { insertTextIntoInput, useClipboardFilePaste } from '@/lib/use-clipboard-file-paste'

import {
  attachmentLimitMessage,
  composeAttachmentMessage,
  listChoices,
  loadJournal,
  openWindow,
  steerChat,
  uploadChatFile,
  type Agent,
  type JournalEntry,
  type SecurityApprovalDecision,
  type SecurityApprovalRequest,
  type UploadedChatFile,
} from '@/api'
import { SingleApprovalCard } from '@/components/approval-card'
import { ChatMarkdownBody } from '@/components/chat-markdown-body'
import { SingleChoiceCard } from '@/components/choice-card'
import { Select } from '@/components/ui/select'
import { VoiceCallDialog } from '@/components/voice-call-dialog'
import { useVoiceCapabilityEnabled } from '@/lib/system-capabilities'
import { Face } from '@/face'
import { classifySystemInjectedMessage, formatCompactSessionLabel } from '@/lib/chat-chrome'
import { splitInjectedPageContext } from '@/lib/page-context'
import { classifyCommandRisks } from '@/lib/process-step'
import {
  buildInitialDemoMessages,
  normalizeWorldSessionId,
  worldTurnKey,
  type WorldChatToolStep,
  type WorldDemoMessage,
  type WorldLiveTurn,
} from '@/lib/world-chat-state'
import type { WorldApprovalLike, WorldWorker } from '@/lib/world-scene-model'

const WORLD_LIGHT_VARS: CSSProperties = {
  '--background': '#faf7f2',
  '--foreground': '#1e242c',
  '--panel': '#f3eee5',
  '--card': '#ffffff',
  '--card-foreground': '#1e242c',
  '--popover': '#fffdf9',
  '--popover-foreground': '#1e242c',
  '--code-bg': '#f1ece3',
  '--surface-3': '#e3dacb',
  '--user-bubble': '#e6f2ec',
  '--user-bubble-border': '#c2dfd0',
  '--primary': '#0f766e',
  '--primary-foreground': '#ffffff',
  '--secondary': '#eee8dd',
  '--secondary-foreground': '#1e242c',
  '--muted': '#efe9de',
  '--muted-foreground': '#5c554b',
  '--extra-muted': '#82796c',
  '--accent': '#e7dfd1',
  '--accent-foreground': '#1e242c',
  '--brand': '#0f766e',
  '--on-brand': '#ffffff',
  '--brand-bright': '#14968c',
  '--link': '#0f766e',
  '--destructive': '#be3b2f',
  '--border': '#ddd4c6',
  '--border-accent': '#c9beac',
  '--input': '#d5cbb9',
  '--status-online': '#1d9a50',
  '--status-running': '#207de0',
  '--status-warning': '#b45309',
  '--status-success': '#16774e',
  '--prose-heading-accent': '#1e242c',
  '--hl-keyword': '#cf222e',
  '--hl-comment': '#59636e',
  '--hl-string': '#0a3069',
  '--hl-number': '#0550ae',
  '--hl-literal': '#0550ae',
  '--hl-function': '#8250df',
  '--hl-definition': '#8250df',
  '--hl-class': '#953800',
  '--hl-type': '#cf222e',
  '--hl-property': '#0550ae',
  '--hl-variable': '#1f2328',
  '--hl-operator': '#0550ae',
  '--hl-punctuation': '#1f2328',
  '--hl-regexp': '#0a3069',
  '--hl-escape': '#0550ae',
  colorScheme: 'light',
} as CSSProperties

const WORLD_DARK_VARS: CSSProperties = {
  '--background': '#0b111c',
  '--foreground': '#f1f5f9',
  '--panel': '#0f172a',
  '--card': '#111827',
  '--card-foreground': '#f1f5f9',
  '--popover': '#172033',
  '--popover-foreground': '#f1f5f9',
  '--code-bg': '#151e2f',
  '--surface-3': '#273449',
  '--user-bubble': '#112a27',
  '--user-bubble-border': '#1d4d44',
  '--primary': '#10b981',
  '--primary-foreground': '#052e16',
  '--secondary': '#1e293b',
  '--secondary-foreground': '#f1f5f9',
  '--muted': '#1a2436',
  '--muted-foreground': '#94a3b8',
  '--extra-muted': '#64748b',
  '--accent': '#1e293b',
  '--accent-foreground': '#f1f5f9',
  '--brand': '#10b981',
  '--on-brand': '#ffffff',
  '--brand-bright': '#34d399',
  '--link': '#34d399',
  '--destructive': '#f87171',
  '--border': '#253145',
  '--border-accent': '#334155',
  '--input': '#1e293b',
  '--status-online': '#34c769',
  '--status-running': '#56aaf7',
  '--status-warning': '#f59e0b',
  '--status-success': '#34d399',
  '--prose-heading-accent': '#e2e8f0',
  '--hl-keyword': '#ff7b72',
  '--hl-comment': '#8b949e',
  '--hl-string': '#a5d6ff',
  '--hl-number': '#79c0ff',
  '--hl-literal': '#79c0ff',
  '--hl-function': '#d2a8ff',
  '--hl-definition': '#d2a8ff',
  '--hl-class': '#ffa657',
  '--hl-type': '#ff7b72',
  '--hl-property': '#79c0ff',
  '--hl-variable': '#c9d1d9',
  '--hl-operator': '#79c0ff',
  '--hl-punctuation': '#c9d1d9',
  '--hl-regexp': '#a5d6ff',
  '--hl-escape': '#79c0ff',
  colorScheme: 'dark',
} as CSSProperties

function shortClock(ts?: string): string {
  if (!ts) return ''
  const d = new Date(ts)
  if (Number.isNaN(d.getTime())) return ''
  return d.toLocaleTimeString('zh-CN', {
    hour: '2-digit',
    minute: '2-digit',
    hour12: false,
  })
}

function statusDotClass(status: WorldWorker['status']): string {
  switch (status) {
    case 'working':
      return 'bg-emerald-500 animate-pulse'
    case 'approval':
      return 'bg-amber-500 animate-pulse'
    case 'error':
      return 'bg-rose-500'
    default:
      return 'bg-slate-400'
  }
}

function statusText(status: WorldWorker['status']): string {
  switch (status) {
    case 'working':
      return '工作中'
    case 'approval':
      return '待审批'
    case 'error':
      return '异常'
    default:
      return '待命中'
  }
}

function toFullApprovalRequest(raw: WorldApprovalLike): SecurityApprovalRequest {
  const risk =
    raw.risk === 'critical' || raw.risk === 'high' || raw.risk === 'medium' || raw.risk === 'low'
      ? raw.risk
      : 'medium'
  return {
    id: raw.id,
    agent_id: raw.agent_id,
    session_id: raw.session_id,
    tool_name: raw.tool_name,
    risk,
    reason: raw.reason,
    summary: raw.summary,
    approval_key: raw.approval_key ?? `world:${raw.id}`,
    created_at: raw.created_at ?? new Date().toISOString(),
    source: raw.source,
    category: raw.category,
    title: raw.title,
    flow: raw.flow,
    stage_index: raw.stage_index,
    stage_total: raw.stage_total,
    stage_label: raw.stage_label,
    details: raw.details,
    allowed_decisions: raw.allowed_decisions,
    downgrade_label: raw.downgrade_label,
    hub_summary: raw.hub_summary,
    hub_recommendation: raw.hub_recommendation,
    resolved_by: raw.resolved_by,
  }
}

function DemoApprovalBox({
  approval,
  isLight,
  onResolve,
}: {
  approval: WorldApprovalLike
  isLight: boolean
  onResolve: (decision: SecurityApprovalDecision) => void
}) {
  const risks = useMemo(() => {
    const parts = [approval.summary]
    const cmd = approval.details?.command
    if (typeof cmd === 'string' && cmd.trim()) parts.push(cmd)
    return classifyCommandRisks(parts.join('\n'))
  }, [approval.details, approval.summary])

  const highRisk = approval.risk === 'critical' || approval.risk === 'high'
  const [armed, setArmed] = useState<SecurityApprovalDecision | null>(null)

  useEffect(() => {
    setArmed(null)
  }, [approval.id])

  useEffect(() => {
    if (!armed) return
    const timer = window.setTimeout(() => setArmed(null), 5000)
    return () => window.clearTimeout(timer)
  }, [armed])

  function handleAllow(decision: SecurityApprovalDecision) {
    if (highRisk && risks.some((r) => r.severity === 'danger') && armed !== decision) {
      setArmed(decision)
      return
    }
    setArmed(null)
    onResolve(decision)
  }

  return (
    <div
      className={`space-y-2 rounded-xl border p-2.5 text-xs ${
        isLight
          ? 'border-amber-300 bg-amber-50/95 text-slate-800'
          : 'border-amber-500/30 bg-amber-500/10 text-slate-100'
      }`}
    >
      <div className="flex items-center justify-between gap-2">
        <span
          className={`inline-flex items-center gap-1.5 font-medium ${
            isLight ? 'text-amber-800' : 'text-amber-200'
          }`}
        >
          <AlertTriangle size={13} className={isLight ? 'text-amber-600' : 'text-amber-400'} />
          {approval.title || `待审批 · ${approval.tool_name}`}
        </span>
        <span
          className={`rounded border px-1.5 py-0.5 font-mono text-[10px] uppercase ${
            isLight
              ? 'border-amber-400/50 bg-amber-100 text-amber-900'
              : 'border-amber-400/30 bg-amber-500/15 text-amber-200'
          }`}
        >
          {approval.risk}
        </span>
      </div>

      {risks.length > 0 && (
        <div className="flex flex-wrap gap-1">
          {risks.map((flag) => (
            <span
              key={flag.kind}
              className={`rounded border px-1.5 py-0.5 text-[10px] font-medium ${
                flag.severity === 'danger'
                  ? isLight
                    ? 'border-rose-300 bg-rose-100 text-rose-800'
                    : 'border-rose-500/40 bg-rose-500/15 text-rose-200'
                  : isLight
                    ? 'border-amber-300 bg-amber-100 text-amber-800'
                    : 'border-amber-500/35 bg-amber-500/15 text-amber-200'
              }`}
            >
              {flag.label}
            </span>
          ))}
        </div>
      )}

      <div
        className={`rounded-lg border px-2.5 py-1.5 font-mono text-[11px] break-all ${
          isLight
            ? 'border-stone-300 bg-white/90 text-slate-900'
            : 'border-slate-700/80 bg-slate-950/75 text-slate-100'
        }`}
      >
        {approval.summary}
      </div>
      <p className={`text-[11px] leading-4 ${isLight ? 'text-slate-600' : 'text-slate-300'}`}>
        {approval.reason}
      </p>

      <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
        <button
          type="button"
          onClick={() => handleAllow('allow_once')}
          className={`inline-flex h-7 items-center gap-1 rounded-lg px-2.5 text-[11px] font-medium text-white transition-colors ${
            armed === 'allow_once'
              ? 'bg-rose-600 hover:bg-rose-500'
              : 'bg-emerald-600 hover:bg-emerald-500'
          }`}
        >
          <Check size={12} />
          <span>{armed === 'allow_once' ? '再次点击确认放行' : '允许本次'}</span>
        </button>
        {approval.downgrade_label && (
          <button
            type="button"
            onClick={() => onResolve('downgrade')}
            className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[11px] ${
              isLight
                ? 'border-stone-300 bg-white text-slate-800 hover:bg-stone-100'
                : 'border-slate-600/80 bg-slate-800/80 text-slate-100 hover:bg-slate-700'
            }`}
          >
            <Shield size={12} />
            <span>{approval.downgrade_label}</span>
          </button>
        )}
        <button
          type="button"
          onClick={() => onResolve('deny')}
          className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[11px] ${
            isLight
              ? 'border-stone-300 bg-white/85 text-slate-600 hover:border-rose-400 hover:text-rose-700'
              : 'border-slate-700 bg-slate-900/80 text-slate-300 hover:border-rose-500/40 hover:text-rose-200'
          }`}
        >
          <X size={12} />
          <span>拒绝</span>
        </button>
      </div>
    </div>
  )
}

function LiveToolRow({
  step,
  expanded,
  onToggle,
}: {
  step: WorldChatToolStep
  expanded: boolean
  onToggle: () => void
}) {
  const hasOutput = Boolean(step.output.trim())
  return (
    <div className="rounded-lg border border-border/80 bg-muted/45 px-2 py-1 text-[11px]">
      <button
        type="button"
        disabled={!hasOutput}
        onClick={onToggle}
        className={`flex w-full items-center gap-1.5 text-left ${hasOutput ? 'cursor-pointer' : 'cursor-default'}`}
      >
        {step.status === 'running' ? (
          <Loader2 size={11} className="shrink-0 animate-spin text-brand" />
        ) : step.status === 'error' ? (
          <X size={11} className="shrink-0 text-destructive" />
        ) : (
          <Check size={11} className="shrink-0 text-status-success" />
        )}
        <span className="shrink-0 font-mono font-medium text-foreground">{step.name}</span>
        {step.detail && (
          <span className="min-w-0 flex-1 truncate font-mono text-[10.5px] text-muted-foreground">
            {step.detail}
          </span>
        )}
        {hasOutput && (
          <span className="shrink-0 text-muted-foreground">
            {expanded ? <ChevronDown size={11} /> : <ChevronRight size={11} />}
          </span>
        )}
      </button>
      {expanded && hasOutput && (
        <pre className="mt-1.5 max-h-40 overflow-auto whitespace-pre-wrap break-all rounded border border-border/60 bg-background/80 p-2 font-mono text-[10.5px] leading-4 text-foreground/85">
          {step.output}
        </pre>
      )}
    </div>
  )
}

export type WorldChatDrawerProps = {
  worker: WorldWorker
  selectionSeq?: number
  agent?: Agent | null
  mode: 'live' | 'demo'
  isLight: boolean
  isTabActive: boolean
  liveTurns: Record<string, WorldLiveTurn>
  pendingApprovals: SecurityApprovalRequest[]
  demoMessages: WorldDemoMessage[]
  demoTyping: boolean
  onSendLiveMessage: (params: {
    worker: WorldWorker
    sessionId: string
    message: string
  }) => Promise<void>
  onStopLiveTurn: (agentId: string, sessionId: string) => void
  onDismissLiveTurn: (agentId: string, sessionId: string) => void
  onDemoSend: (worker: WorldWorker, text: string) => void
  onApprovalResolved: () => void
  onResolveDemoApproval: (
    worker: WorldWorker,
    approval: WorldApprovalLike,
    decision: SecurityApprovalDecision,
  ) => void
  onClose: () => void
}

export function WorldChatDrawer({
  worker,
  selectionSeq = 0,
  agent,
  mode,
  isLight,
  isTabActive,
  liveTurns,
  pendingApprovals,
  demoMessages,
  demoTyping,
  onSendLiveMessage,
  onStopLiveTurn,
  onDismissLiveTurn,
  onDemoSend,
  onApprovalResolved,
  onResolveDemoApproval,
  onClose,
}: WorldChatDrawerProps) {
  const qc = useQueryClient()

  const defaultSessionId = normalizeWorldSessionId(worker.agentId, worker.sessionId)
  const [activeSessionId, setActiveSessionId] = useState<string>(defaultSessionId)
  const [expanded, setExpanded] = useState(false)
  const [draftByTarget, setDraftByTarget] = useState<Record<string, string>>({})
  const [attachments, setAttachments] = useState<UploadedChatFile[]>([])
  const [uploading, setUploading] = useState(false)
  const [uploadError, setUploadError] = useState('')
  const [steering, setSteering] = useState(false)
  const [steerNotice, setSteerNotice] = useState('')
  const [creatingSession, setCreatingSession] = useState(false)
  const [voiceCallOpen, setVoiceCallOpen] = useState(false)
  const voiceEnabled = useVoiceCapabilityEnabled()
  const [expandedIds, setExpandedIds] = useState<Record<string, boolean>>({})
  const [olderEntries, setOlderEntries] = useState<JournalEntry[]>([])
  const [loadingOlder, setLoadingOlder] = useState(false)
  const [olderExhausted, setOlderExhausted] = useState(false)
  const [showJumpBottom, setShowJumpBottom] = useState(false)

  const scrollRef = useRef<HTMLDivElement | null>(null)
  const textareaRef = useRef<HTMLTextAreaElement | null>(null)
  const fileInputRef = useRef<HTMLInputElement | null>(null)
  const nearBottomRef = useRef(true)

  // Sync active session ONLY when the user switches to a different agent or explicitly clicks
  // a worker in the 3D scene — never clobber an active new session when the same agent's
  // backing snapshot worker key transitions between `main` and a running session.
  const workerSessionIdRef = useRef(defaultSessionId)
  workerSessionIdRef.current = defaultSessionId
  useEffect(() => {
    setActiveSessionId(workerSessionIdRef.current)
    setUploadError('')
    setSteerNotice('')
    setAttachments([])
  }, [worker.agentId, selectionSeq])

  const targetKey = worldTurnKey(worker.agentId, activeSessionId)
  const activeTurn = mode === 'live' ? liveTurns[targetKey] : undefined
  const isStreaming = Boolean(activeTurn?.streaming)
  const draft = draftByTarget[targetKey] ?? ''

  const setDraft = useCallback(
    (next: string) => {
      setDraftByTarget((prev) => (prev[targetKey] === next ? prev : { ...prev, [targetKey]: next }))
    },
    [targetKey],
  )

  // Reset pagination & jump to bottom whenever target conversation changes
  useEffect(() => {
    setOlderEntries([])
    setOlderExhausted(false)
    setShowJumpBottom(false)
    nearBottomRef.current = true
  }, [mode, targetKey])

  // Auto-resize composer textarea cleanly
  useEffect(() => {
    const el = textareaRef.current
    if (!el) return
    el.style.height = '0px'
    const next = Math.min(112, Math.max(36, el.scrollHeight))
    el.style.height = `${next}px`
  }, [draft, targetKey])

  const sessionOptions = useMemo(() => {
    const seen = new Set<string>()
    const opts: Array<{ id: string; label: string }> = []
    const pushOpt = (rawId: string, rawTitle?: string | null) => {
      const id = normalizeWorldSessionId(worker.agentId, rawId)
      if (seen.has(id)) return
      seen.add(id)
      const isMain = id === 'main'
      const compact = formatCompactSessionLabel(rawTitle || (isMain ? '主会话' : id), isMain)
      const label = compact.badge ? `${compact.badge} · ${compact.text}` : compact.text
      opts.push({ id, label })
    }

    pushOpt(worker.sessionId, worker.sessionId === 'main' ? '主会话' : undefined)
    for (const win of agent?.windows ?? []) {
      if (win.closedAt) continue
      pushOpt(win.id, win.title)
    }
    pushOpt(activeSessionId)
    return opts
  }, [activeSessionId, agent?.windows, worker.agentId, worker.sessionId])

  const currentSessionLabel =
    sessionOptions.find((opt) => opt.id === activeSessionId)?.label ||
    (activeSessionId === 'main' ? '主会话' : activeSessionId)

  const journalQuery = useQuery({
    queryKey: ['world-chat-journal', worker.agentId, activeSessionId],
    queryFn: () => loadJournal(worker.agentId, activeSessionId, { limit: 60 }),
    enabled: isTabActive && mode === 'live' && Boolean(worker.agentId),
    staleTime: 3_000,
    refetchInterval:
      isTabActive && mode === 'live' && !isStreaming
        ? worker.status === 'working' || worker.status === 'approval'
          ? 3_000
          : 10_000
        : false,
    retry: false,
  })

  const choicesQuery = useQuery({
    queryKey: ['world-pending-choices', worker.agentId, activeSessionId],
    queryFn: () =>
      listChoices({ agent: worker.agentId, session: activeSessionId, pending: true }),
    enabled: isTabActive && mode === 'live' && Boolean(worker.agentId),
    staleTime: 2_500,
    refetchInterval: isTabActive && mode === 'live' ? 4_000 : false,
    retry: false,
  })

  const mergedJournalEntries = useMemo(() => {
    const latest = journalQuery.data?.entries ?? []
    if (olderEntries.length === 0) return latest
    const seen = new Set<string>()
    const combined: JournalEntry[] = []
    for (const entry of [...olderEntries, ...latest]) {
      if (entry.id && seen.has(entry.id)) continue
      if (entry.id) seen.add(entry.id)
      combined.push(entry)
    }
    return combined
  }, [journalQuery.data?.entries, olderEntries])

  const visibleJournalEntries = useMemo(
    () =>
      mergedJournalEntries.filter(
        (e) =>
          (e.kind === 'user' || e.kind === 'assistant' || e.kind === 'tool') &&
          e.stop !== 'inbox',
      ),
    [mergedJournalEntries],
  )

  const canLoadOlder =
    mode === 'live' &&
    !olderExhausted &&
    Boolean(journalQuery.data?.hasMore) &&
    visibleJournalEntries.length > 0

  const effectiveDemoMessages = useMemo(() => {
    if (mode !== 'demo') return []
    return demoMessages.length > 0 ? demoMessages : buildInitialDemoMessages(worker)
  }, [demoMessages, mode, worker])

  const matchingLiveApprovals = useMemo(() => {
    if (mode !== 'live') return []
    const matched = pendingApprovals.filter((req) => {
      if (req.agent_id !== worker.agentId) return false
      const reqSid = normalizeWorldSessionId(req.agent_id, req.session_id)
      return reqSid === activeSessionId
    })
    if (
      activeSessionId === defaultSessionId &&
      worker.approval &&
      !matched.some((req) => req.id === worker.approval!.id)
    ) {
      const fromLive = pendingApprovals.find((req) => req.id === worker.approval!.id)
      matched.push(fromLive ?? toFullApprovalRequest(worker.approval))
    }
    return matched
  }, [activeSessionId, defaultSessionId, mode, pendingApprovals, worker.agentId, worker.approval])

  const pendingChoices = useMemo(
    () => (mode === 'live' ? choicesQuery.data?.items ?? [] : []),
    [choicesQuery.data?.items, mode],
  )

  const scrollToBottom = useCallback((smooth = false) => {
    const el = scrollRef.current
    if (!el) return
    el.scrollTo({ top: el.scrollHeight, behavior: smooth ? 'smooth' : 'auto' })
    nearBottomRef.current = true
    setShowJumpBottom(false)
  }, [])

  // Auto-scroll when transcript updates and user is near the bottom
  useEffect(() => {
    if (nearBottomRef.current) {
      scrollToBottom(false)
    } else if (isStreaming || demoTyping) {
      setShowJumpBottom(true)
    }
  }, [
    visibleJournalEntries.length,
    effectiveDemoMessages.length,
    activeTurn?.answer,
    activeTurn?.statusText,
    activeTurn?.tools.length,
    activeTurn?.error,
    demoTyping,
    isStreaming,
    targetKey,
    scrollToBottom,
  ])

  const handleScroll = () => {
    const el = scrollRef.current
    if (!el) return
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight
    const near = distanceFromBottom < 100
    nearBottomRef.current = near
    if (near) setShowJumpBottom(false)
  }

  const toggleExpand = (id: string) => {
    setExpandedIds((prev) => ({ ...prev, [id]: !prev[id] }))
  }

  const handleLoadOlder = async () => {
    if (loadingOlder || !canLoadOlder) return
    const firstId = visibleJournalEntries[0]?.id
    if (!firstId) return
    const scroller = scrollRef.current
    const prevScrollHeight = scroller?.scrollHeight ?? 0
    const prevScrollTop = scroller?.scrollTop ?? 0
    setLoadingOlder(true)
    try {
      const page = await loadJournal(worker.agentId, activeSessionId, {
        limit: 60,
        before: firstId,
      })
      if (page.entries.length === 0) {
        setOlderExhausted(true)
      } else {
        setOlderEntries((prev) => [...page.entries, ...prev])
        if (!page.hasMore) setOlderExhausted(true)
        requestAnimationFrame(() => {
          if (!scroller) return
          const delta = scroller.scrollHeight - prevScrollHeight
          scroller.scrollTop = prevScrollTop + delta
        })
      }
    } finally {
      setLoadingOlder(false)
    }
  }

  const handleCreateNewSession = async () => {
    if (mode !== 'live' || creatingSession) return
    setCreatingSession(true)
    try {
      const updated = await openWindow(worker.agentId, '')
      const latestWin = updated.windows[updated.windows.length - 1]
      if (latestWin?.id) {
        setActiveSessionId(normalizeWorldSessionId(worker.agentId, latestWin.id))
      }
      void qc.invalidateQueries({ queryKey: ['agents'] })
      window.setTimeout(() => textareaRef.current?.focus(), 60)
    } catch (err) {
      setUploadError(err instanceof Error ? err.message : '新建会话失败')
    } finally {
      setCreatingSession(false)
    }
  }

  const handleFilesSelected = async (files: FileList | File[]) => {
    if (mode !== 'live' || uploading) return
    const list = Array.from(files)
    if (list.length === 0) return
    setUploadError('')
    setUploading(true)
    try {
      const uploaded: UploadedChatFile[] = []
      for (const file of list) {
        const limitErr = attachmentLimitMessage(file)
        if (limitErr) {
          setUploadError(`${file.name}：${limitErr}`)
          continue
        }
        const res = await uploadChatFile(file)
        uploaded.push(res)
      }
      if (uploaded.length > 0) {
        setAttachments((prev) => [...prev, ...uploaded])
      }
    } catch (err) {
      setUploadError(err instanceof Error ? err.message : '附件上传失败')
    } finally {
      setUploading(false)
    }
  }

  const handleFileInputChange = (e: ChangeEvent<HTMLInputElement>) => {
    if (e.target.files?.length) {
      void handleFilesSelected(e.target.files)
    }
    e.target.value = ''
  }

  const clipboardPaste = useClipboardFilePaste({
    enabled: mode === 'live' && !uploading,
    onFiles: (files) => void handleFilesSelected(files),
    onError: (msg) => setUploadError(msg),
    onRestoreText: (text) =>
      insertTextIntoInput(textareaRef.current, text, (updater) =>
        setDraft(updater(textareaRef.current?.value ?? draft)),
      ),
  })
  const handlePaste = clipboardPaste.handlePaste

  const handleSubmit = async () => {
    const body =
      mode === 'live' ? composeAttachmentMessage(draft, attachments) : draft.trim()
    if (!body) return

    if (mode === 'demo') {
      if (demoTyping) return
      setDraft('')
      nearBottomRef.current = true
      onDemoSend(worker, body)
      return
    }

    if (isStreaming) {
      if (steering) return
      setSteering(true)
      setUploadError('')
      try {
        await steerChat(worker.agentId, body, activeSessionId)
        setDraft('')
        setAttachments([])
        setSteerNotice('已插队纠偏')
        window.setTimeout(() => setSteerNotice(''), 2500)
      } catch (err) {
        setUploadError(err instanceof Error ? err.message : '插队发送失败')
      } finally {
        setSteering(false)
      }
      return
    }

    setDraft('')
    setAttachments([])
    setUploadError('')
    nearBottomRef.current = true
    await onSendLiveMessage({
      worker,
      sessionId: activeSessionId,
      message: body,
    })
  }

  const handleKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    clipboardPaste.handleKeyDown(e)
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault()
      void handleSubmit()
    }
  }

  const showLiveOptimisticTurn = Boolean(activeTurn)
  const hasComposerPayload = Boolean(draft.trim() || attachments.length > 0)
  const showTaskBanner = Boolean(
    worker.liveTool || (worker.taskTitle && !worker.taskTitle.startsWith('待命中')),
  )

  return (
    <aside
      aria-label={`与 ${worker.name} 直接对话`}
      style={isLight ? WORLD_LIGHT_VARS : WORLD_DARK_VARS}
      className={`pointer-events-auto absolute top-14 right-3 bottom-[58px] z-30 flex flex-col overflow-hidden rounded-2xl border select-text backdrop-blur-xl transition-[width] duration-200 ${
        expanded
          ? 'w-[min(680px,calc(100vw-24px))]'
          : 'w-[min(440px,calc(100vw-24px))]'
      } ${
        isLight
          ? 'border-stone-300/90 bg-[#faf7f2]/95 text-slate-900 shadow-[0_14px_40px_rgba(36,28,18,0.14)]'
          : 'dark border-slate-700/75 bg-slate-950/92 text-slate-100 shadow-[0_16px_48px_rgba(0,0,0,0.6)]'
      }`}
    >
      {/* Header */}
      <div className="flex shrink-0 items-start justify-between gap-2 border-b border-border/80 bg-panel/75 px-3.5 py-2.5">
        <div className="flex min-w-0 flex-1 items-start gap-2.5">
          <Face
            name={worker.name}
            seed={worker.agentId}
            className="mt-0.5 size-7 shrink-0 text-[10px]"
          />
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-1.5">
              {worker.isHubCommander ? (
                <Crown
                  size={12.5}
                  className={isLight ? 'text-amber-600' : 'text-amber-400'}
                />
              ) : (
                <span className={`size-2 shrink-0 rounded-full ${statusDotClass(worker.status)}`} />
              )}
              <h3 className="truncate text-[13.5px] font-semibold text-foreground">
                {worker.name}
              </h3>
              {worker.badge && worker.badge !== worker.name && (
                <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                  {worker.badge}
                </span>
              )}
              <span className="rounded border border-border px-1.5 py-0.5 text-[10px] text-muted-foreground">
                {isStreaming ? '回复中' : statusText(worker.status)}
              </span>
            </div>
            <div className="mt-0.5 flex items-center gap-1 text-[11px] text-muted-foreground">
              <span className="shrink-0 font-mono text-[10.5px] text-foreground/75">
                {worker.projectSlug}
              </span>
              {worker.model && (
                <>
                  <span className="shrink-0">·</span>
                  <span className="shrink-0 font-mono text-[10.5px]">{worker.model}</span>
                </>
              )}
              {worker.roleLabel && (
                <>
                  <span className="shrink-0">·</span>
                  <span className="min-w-0 truncate" title={worker.roleLabel}>
                    {worker.roleLabel}
                  </span>
                </>
              )}
            </div>
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-0.5">
          {mode === 'live' && (
            <button
              type="button"
              aria-label="刷新对话记录"
              title="刷新对话记录"
              onClick={() => {
                void journalQuery.refetch()
                void choicesQuery.refetch()
              }}
              className="inline-flex size-7 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            >
              <RefreshCw size={12.5} className={journalQuery.isFetching ? 'animate-spin' : ''} />
            </button>
          )}
          <button
            type="button"
            aria-label={expanded ? '恢复侧栏宽度' : '加宽对话面板'}
            title={expanded ? '恢复侧栏宽度' : '加宽对话面板'}
            onClick={() => setExpanded((prev) => !prev)}
            className="inline-flex size-7 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          >
            {expanded ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
          </button>
          <button
            type="button"
            aria-label="关闭对话"
            title="收起对话面板"
            onClick={onClose}
            className="inline-flex size-7 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          >
            <X size={14} />
          </button>
        </div>
      </div>

      {/* Session bar + Live Task Strip */}
      <div className="shrink-0 space-y-1.5 border-b border-border/70 bg-panel/40 px-3 py-2 text-[11px]">
        {mode === 'live' ? (
          <div className="flex items-center gap-1.5">
            <span className="shrink-0 text-[10.5px] text-muted-foreground">会话</span>
            <Select
              aria-label="切换智能体会话"
              size="xs"
              variant="compact"
              surface={isLight ? 'theme' : 'dark'}
              value={activeSessionId}
              onChange={(e) => setActiveSessionId(e.target.value)}
              className="min-w-0 flex-1"
            >
              {sessionOptions.map((opt) => (
                <option key={opt.id} value={opt.id}>
                  {opt.label}
                </option>
              ))}
            </Select>
            <button
              type="button"
              disabled={creatingSession}
              title="新建独立会话"
              aria-label="新建独立会话"
              onClick={() => void handleCreateNewSession()}
              className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border bg-card/85 px-2 text-[10.5px] font-medium text-muted-foreground transition-colors hover:border-brand/50 hover:text-foreground disabled:opacity-50"
            >
              {creatingSession ? <Loader2 size={11} className="animate-spin" /> : <Plus size={11} />}
              <span>新会话</span>
            </button>
          </div>
        ) : (
          <div className="flex items-center justify-between gap-2 text-[10.5px] text-muted-foreground">
            <span>演示模式 · 原地交互对话</span>
            <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px]">
              {worker.sessionId}
            </span>
          </div>
        )}

        {showTaskBanner && (
          <div className="flex items-center gap-1.5 rounded-lg border border-border/70 bg-card/70 px-2 py-1 text-[11px]">
            <Terminal size={11} className="shrink-0 text-brand" />
            <span className="min-w-0 flex-1 truncate text-foreground/90">
              {worker.liveTool || worker.taskTitle}
            </span>
          </div>
        )}
      </div>

      {/* Scrollable Message Transcript */}
      <div
        ref={scrollRef}
        onScroll={handleScroll}
        className="relative min-h-0 flex-1 space-y-2.5 overflow-y-auto px-3.5 py-3 text-xs"
      >
        {canLoadOlder && (
          <div className="flex justify-center pb-1">
            <button
              type="button"
              disabled={loadingOlder}
              onClick={() => void handleLoadOlder()}
              className="inline-flex items-center gap-1.5 rounded-full border border-border bg-card/85 px-3 py-1 text-[11px] text-muted-foreground transition-colors hover:border-brand/50 hover:text-foreground disabled:opacity-50"
            >
              {loadingOlder && <Loader2 size={11} className="animate-spin" />}
              <span>{loadingOlder ? '加载中…' : '加载更早消息'}</span>
            </button>
          </div>
        )}

        {mode === 'live' ? (
          journalQuery.isLoading && !showLiveOptimisticTurn ? (
            <div className="flex h-36 items-center justify-center gap-2 text-muted-foreground">
              <Loader2 size={14} className="animate-spin text-brand" />
              <span>正在载入 {worker.name} 的对话记录…</span>
            </div>
          ) : journalQuery.isError && !showLiveOptimisticTurn ? (
            <div className="flex h-36 flex-col items-center justify-center gap-2 text-center text-muted-foreground">
              <p className="text-destructive">
                加载对话失败：
                {journalQuery.error instanceof Error ? journalQuery.error.message : '未知错误'}
              </p>
              <button
                type="button"
                onClick={() => void journalQuery.refetch()}
                className="rounded-lg border border-border bg-card px-3 py-1 text-[11px] text-foreground hover:bg-accent"
              >
                重试
              </button>
            </div>
          ) : visibleJournalEntries.length === 0 && !showLiveOptimisticTurn ? (
            <div className="flex h-40 flex-col items-center justify-center gap-2 px-4 text-center text-muted-foreground">
              <Sparkles size={18} className="text-brand/75" />
              <p className="text-xs font-medium text-foreground">
                直接和 {worker.name} 对话
              </p>
              <p className="text-[11px] leading-5">
                会话「{currentSessionLabel}」还没有消息，在下方输入即可原地发送，无需切换页面。
              </p>
            </div>
          ) : (
            visibleJournalEntries.map((entry, idx) => {
              const key = entry.id || `entry-${idx}`

              if (entry.kind === 'tool') {
                const isOpen = Boolean(expandedIds[`tool-${key}`])
                const hasReceipt = Boolean(entry.text.trim())
                return (
                  <div key={key} className="flex justify-start">
                    <div className="max-w-[94%] rounded-lg border border-border/75 bg-muted/45 px-2.5 py-1 text-[11px]">
                      <button
                        type="button"
                        disabled={!hasReceipt}
                        onClick={() => toggleExpand(`tool-${key}`)}
                        className={`flex w-full items-center gap-1.5 text-left ${
                          hasReceipt ? 'cursor-pointer' : 'cursor-default'
                        }`}
                      >
                        <Wrench
                          size={10.5}
                          className={`shrink-0 ${
                            entry.ok === false ? 'text-destructive' : 'text-brand'
                          }`}
                        />
                        <span className="min-w-0 flex-1 truncate font-mono text-[10.5px] text-muted-foreground">
                          {entry.detail || '工具调用'}
                        </span>
                        {hasReceipt && (
                          <span className="shrink-0 text-muted-foreground">
                            {isOpen ? <ChevronDown size={11} /> : <ChevronRight size={11} />}
                          </span>
                        )}
                      </button>
                      {isOpen && hasReceipt && (
                        <pre className="mt-1.5 max-h-44 overflow-auto whitespace-pre-wrap break-all rounded border border-border/60 bg-background/85 p-2 font-mono text-[10.5px] leading-4 text-foreground/85">
                          {entry.text}
                        </pre>
                      )}
                    </div>
                  </div>
                )
              }

              if (entry.kind === 'user') {
                const sysMeta = classifySystemInjectedMessage(entry.text)
                if (sysMeta) {
                  const isOpen = Boolean(expandedIds[`sys-${key}`])
                  return (
                    <div key={key} className="flex justify-start">
                      <div className="max-w-[94%] rounded-xl border border-border/80 bg-muted/55 px-2.5 py-1.5 text-[11px]">
                        <div className="flex items-center gap-1.5">
                          <span className="shrink-0 rounded bg-background/80 px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground">
                            {sysMeta.badge}
                          </span>
                          <span className="min-w-0 flex-1 truncate text-muted-foreground">
                            {sysMeta.preview}
                          </span>
                          <button
                            type="button"
                            onClick={() => toggleExpand(`sys-${key}`)}
                            className="inline-flex shrink-0 items-center gap-0.5 text-[10.5px] text-brand hover:underline"
                          >
                            {isOpen ? <ChevronDown size={11} /> : <ChevronRight size={11} />}
                            <span>{isOpen ? '收起' : '详情'}</span>
                          </button>
                        </div>
                        {isOpen && (
                          <div className="mt-1.5 border-t border-border/60 pt-1.5 text-[11px] whitespace-pre-wrap break-words text-foreground/85">
                            {entry.text}
                          </div>
                        )}
                      </div>
                    </div>
                  )
                }

                const injectedPage = splitInjectedPageContext(entry.text)
                if (injectedPage) {
                  const isOpen = Boolean(expandedIds[`page-${key}`])
                  return (
                    <div key={key} className="flex flex-col items-end gap-0.5">
                      <div className="max-w-[88%] rounded-[14px] border border-user-bubble-border bg-user-bubble px-3 py-2 text-[12.5px] leading-relaxed text-foreground shadow-2xs">
                        <p className="whitespace-pre-wrap break-words">
                          {injectedPage.userQuestion}
                        </p>
                        <div className="mt-1.5 flex items-center justify-between gap-2 border-t border-border/40 pt-1 text-[10px] text-muted-foreground">
                          <span className="inline-flex min-w-0 items-center gap-1 truncate">
                            <MapPin size={9.5} className="shrink-0 text-brand" />
                            <span className="truncate">{injectedPage.pageTitle}</span>
                          </span>
                          <button
                            type="button"
                            onClick={() => toggleExpand(`page-${key}`)}
                            className="inline-flex shrink-0 items-center gap-0.5 text-[10px] text-brand hover:underline"
                          >
                            {isOpen ? <ChevronDown size={10} /> : <ChevronRight size={10} />}
                            <span>{isOpen ? '收起' : '上下文'}</span>
                          </button>
                        </div>
                        {isOpen && (
                          <div className="mt-1.5 max-h-40 overflow-y-auto rounded bg-background/75 p-2 font-mono text-[10px] leading-4 whitespace-pre-wrap break-words text-foreground/80">
                            {injectedPage.contextBlock}
                          </div>
                        )}
                      </div>
                      {entry.at && (
                        <span className="px-1 font-mono text-[9.5px] text-muted-foreground/80">
                          {shortClock(entry.at)}
                        </span>
                      )}
                    </div>
                  )
                }

                return (
                  <div key={key} className="flex flex-col items-end gap-0.5">
                    <div className="max-w-[86%] rounded-[14px] border border-user-bubble-border bg-user-bubble px-3 py-2 text-[12.5px] leading-relaxed whitespace-pre-wrap break-words text-foreground shadow-2xs">
                      {entry.text}
                    </div>
                    {entry.at && (
                      <span className="px-1 font-mono text-[9.5px] text-muted-foreground/80">
                        {shortClock(entry.at)}
                      </span>
                    )}
                  </div>
                )
              }

              const hasThinking = Boolean(entry.detail.trim())
              const thinkingOpen = Boolean(expandedIds[`think-${key}`])
              return (
                <div key={key} className="flex flex-col items-start gap-0.5">
                  <div className="min-w-0 max-w-[94%] rounded-xl border border-border/80 bg-card/90 px-3 py-2 text-[12.5px] text-foreground shadow-2xs">
                    {hasThinking && (
                      <div className="mb-1.5">
                        <button
                          type="button"
                          onClick={() => toggleExpand(`think-${key}`)}
                          className="inline-flex items-center gap-1 text-[10.5px] text-muted-foreground hover:text-foreground"
                        >
                          <Brain size={11} className="text-brand" />
                          <span>思考过程</span>
                          {thinkingOpen ? <ChevronDown size={10.5} /> : <ChevronRight size={10.5} />}
                        </button>
                        {thinkingOpen && (
                          <div className="mt-1 max-h-40 overflow-y-auto rounded-lg border border-border/60 bg-muted/50 px-2.5 py-1.5 text-[11px] leading-5 whitespace-pre-wrap text-muted-foreground">
                            {entry.detail}
                          </div>
                        )}
                      </div>
                    )}
                    <ChatMarkdownBody text={entry.text} compact={true} />
                  </div>
                  {entry.at && (
                    <span className="px-1 font-mono text-[9.5px] text-muted-foreground/80">
                      {shortClock(entry.at)}
                    </span>
                  )}
                </div>
              )
            })
          )
        ) : (
          effectiveDemoMessages.map((msg) =>
            msg.role === 'user' ? (
              <div key={msg.id} className="flex flex-col items-end gap-0.5">
                <div className="max-w-[86%] rounded-[14px] border border-user-bubble-border bg-user-bubble px-3 py-2 text-[12.5px] leading-relaxed whitespace-pre-wrap break-words text-foreground shadow-2xs">
                  {msg.text}
                </div>
                <span className="px-1 font-mono text-[9.5px] text-muted-foreground/80">
                  {shortClock(msg.ts)}
                </span>
              </div>
            ) : (
              <div key={msg.id} className="flex flex-col items-start gap-0.5">
                <div className="min-w-0 max-w-[94%] rounded-xl border border-border/80 bg-card/90 px-3 py-2 text-[12.5px] text-foreground shadow-2xs">
                  {msg.toolBadge && (
                    <div className="mb-1.5 inline-flex max-w-full items-center gap-1 rounded-md border border-border/75 bg-muted/55 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                      <Terminal size={10} className="shrink-0 text-brand" />
                      <span className="truncate">{msg.toolBadge}</span>
                    </div>
                  )}
                  <ChatMarkdownBody text={msg.text} compact={true} />
                </div>
                <span className="px-1 font-mono text-[9.5px] text-muted-foreground/80">
                  {shortClock(msg.ts)}
                </span>
              </div>
            ),
          )
        )}

        {/* Active Live Streaming Turn */}
        {mode === 'live' && activeTurn && (
          <>
            <div className="flex flex-col items-end gap-0.5">
              <div className="max-w-[86%] rounded-[14px] border border-user-bubble-border bg-user-bubble px-3 py-2 text-[12.5px] leading-relaxed whitespace-pre-wrap break-words text-foreground shadow-2xs">
                {activeTurn.userText}
              </div>
              <span className="px-1 font-mono text-[9.5px] text-muted-foreground/80">
                {shortClock(activeTurn.startedAt)}
              </span>
            </div>

            <div className="flex justify-start">
              <div className="min-w-0 max-w-[94%] space-y-2 rounded-xl border border-brand/40 bg-card/95 px-3 py-2.5 text-[12.5px] text-foreground shadow-2xs">
                {activeTurn.thinking.trim() && (
                  <div>
                    <button
                      type="button"
                      onClick={() => toggleExpand(`live-think-${targetKey}`)}
                      className="inline-flex items-center gap-1 text-[10.5px] text-muted-foreground hover:text-foreground"
                    >
                      <Brain size={11} className="text-brand" />
                      <span>思考过程</span>
                      {expandedIds[`live-think-${targetKey}`] ? (
                        <ChevronDown size={10.5} />
                      ) : (
                        <ChevronRight size={10.5} />
                      )}
                    </button>
                    {expandedIds[`live-think-${targetKey}`] && (
                      <div className="mt-1 max-h-36 overflow-y-auto rounded-lg border border-border/60 bg-muted/50 px-2.5 py-1.5 text-[11px] leading-5 whitespace-pre-wrap text-muted-foreground">
                        {activeTurn.thinking}
                      </div>
                    )}
                  </div>
                )}

                {activeTurn.tools.length > 0 && (
                  <div className="space-y-1">
                    {activeTurn.tools.map((step) => (
                      <LiveToolRow
                        key={step.id}
                        step={step}
                        expanded={Boolean(expandedIds[`live-tool-${step.id}`])}
                        onToggle={() => toggleExpand(`live-tool-${step.id}`)}
                      />
                    ))}
                  </div>
                )}

                {activeTurn.answer ? (
                  <ChatMarkdownBody
                    text={activeTurn.answer}
                    compact={true}
                    streaming={activeTurn.streaming}
                  />
                ) : activeTurn.statusText ? (
                  <div className="flex items-center gap-2 text-[11.5px] text-brand">
                    {activeTurn.streaming && <Loader2 size={12} className="animate-spin" />}
                    <span>{activeTurn.statusText}</span>
                  </div>
                ) : null}

                {activeTurn.answer && activeTurn.statusText && (
                  <div className="flex items-center gap-1.5 text-[10.5px] text-brand">
                    {activeTurn.streaming && <Loader2 size={11} className="animate-spin" />}
                    <span>{activeTurn.statusText}</span>
                  </div>
                )}

                {activeTurn.error && (
                  <div className="flex items-start justify-between gap-2 rounded-lg border border-destructive/35 bg-destructive/10 px-2.5 py-1.5 text-[11px] text-destructive">
                    <span className="min-w-0 flex-1 break-words">{activeTurn.error}</span>
                    <button
                      type="button"
                      aria-label="关闭错误提示"
                      onClick={() => onDismissLiveTurn(worker.agentId, activeSessionId)}
                      className="shrink-0 opacity-75 hover:opacity-100"
                    >
                      <X size={11.5} />
                    </button>
                  </div>
                )}
              </div>
            </div>
          </>
        )}

        {/* Demo Typing Indicator */}
        {mode === 'demo' && demoTyping && (
          <div className="flex justify-start">
            <div className="inline-flex items-center gap-2 rounded-xl border border-brand/35 bg-card/90 px-3 py-2 text-[11.5px] text-brand">
              <Loader2 size={12} className="animate-spin" />
              <span>{worker.name} 正在工位处理并整理回复…</span>
            </div>
          </div>
        )}
      </div>

      {/* Scroll-to-bottom Floating Chip */}
      {showJumpBottom && (
        <div className="pointer-events-none relative h-0">
          <button
            type="button"
            onClick={() => scrollToBottom(true)}
            className="pointer-events-auto absolute right-4 -top-9 inline-flex items-center gap-1 rounded-full border border-border bg-card/95 px-2.5 py-1 text-[10.5px] font-medium text-foreground shadow-md hover:border-brand/60"
          >
            <ArrowDown size={11} />
            <span>回到底部</span>
          </button>
        </div>
      )}

      {/* Inline Pending Approvals & Choices */}
      {((mode === 'live' && (matchingLiveApprovals.length > 0 || pendingChoices.length > 0)) ||
        (mode === 'demo' && Boolean(worker.approval))) && (
        <div className="max-h-60 shrink-0 space-y-2 overflow-y-auto border-t border-border/80 bg-panel/60 px-3 py-2.5">
          {mode === 'live' &&
            matchingLiveApprovals.map((req) => (
              <SingleApprovalCard
                key={req.id}
                request={req}
                onResolved={() => {
                  onApprovalResolved()
                  void journalQuery.refetch()
                }}
              />
            ))}

          {mode === 'live' &&
            pendingChoices.map((card) => (
              <SingleChoiceCard
                key={card.id}
                card={card}
                onChanged={() => {
                  void choicesQuery.refetch()
                  void journalQuery.refetch()
                }}
              />
            ))}

          {mode === 'demo' && worker.approval && (
            <DemoApprovalBox
              approval={worker.approval}
              isLight={isLight}
              onResolve={(decision) =>
                onResolveDemoApproval(worker, worker.approval!, decision)
              }
            />
          )}
        </div>
      )}

      {/* Direct Chat Composer */}
      <div className="shrink-0 space-y-1.5 border-t border-border/80 bg-panel/75 px-3 py-2.5">
        {attachments.length > 0 && (
          <div className="flex flex-wrap gap-1.5">
            {attachments.map((file) => (
              <span
                key={file.path}
                className="inline-flex max-w-[200px] items-center gap-1 rounded-lg border border-border bg-card px-2 py-0.5 text-[10.5px] text-foreground"
              >
                <span className="truncate">{file.name}</span>
                <button
                  type="button"
                  aria-label={`移除 ${file.name}`}
                  onClick={() =>
                    setAttachments((prev) => prev.filter((item) => item.path !== file.path))
                  }
                  className="text-muted-foreground hover:text-destructive"
                >
                  <X size={10.5} />
                </button>
              </span>
            ))}
          </div>
        )}

        {(uploadError || steerNotice) && (
          <div
            className={`text-[10.5px] ${
              uploadError ? 'text-destructive' : 'text-status-success'
            }`}
          >
            {uploadError || steerNotice}
          </div>
        )}

        <div className="flex items-end gap-1.5">
          {mode === 'live' && (
            <>
              <input
                ref={fileInputRef}
                type="file"
                multiple
                onChange={handleFileInputChange}
                className="hidden"
              />
              <button
                type="button"
                disabled={uploading}
                aria-label="添加附件"
                title="上传文件或图片（也可直接粘贴图片）"
                onClick={() => fileInputRef.current?.click()}
                className="inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-xl border border-border bg-card/90 text-muted-foreground transition-colors hover:border-brand/50 hover:text-foreground disabled:opacity-45"
              >
                {uploading ? <Loader2 size={14} className="animate-spin" /> : <Paperclip size={14} />}
              </button>
            </>
          )}

          <textarea
            ref={textareaRef}
            rows={1}
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={handleKeyDown}
            onPaste={handlePaste}
            placeholder={
              isStreaming
                ? `输入内容并回车可向 ${worker.name} 插队纠偏…`
                : `直接与 ${worker.name} 对话（Enter 发送，Shift+Enter 换行）…`
            }
            className="max-h-28 min-h-[36px] flex-1 resize-none rounded-xl border border-border bg-card/95 px-3 py-2 text-xs leading-5 text-foreground placeholder:text-muted-foreground/75 outline-none focus:border-brand/65"
          />

          {mode === 'live' && voiceEnabled && (
            <button
              type="button"
              aria-label="语音对话"
              title={`与 ${worker.name} 实时语音对话`}
              onClick={() => setVoiceCallOpen(true)}
              className="inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-xl border border-border bg-card/90 text-muted-foreground transition-colors hover:border-brand/50 hover:text-brand"
            >
              <AudioLines size={14.5} />
            </button>
          )}

          {mode === 'live' && isStreaming ? (
            <div className="flex shrink-0 items-center gap-1">
              {hasComposerPayload && (
                <button
                  type="button"
                  disabled={steering}
                  aria-label="插队纠偏"
                  title="不中断当前执行，向智能体插队补充指令"
                  onClick={() => void handleSubmit()}
                  className="inline-flex h-9 items-center gap-1 rounded-xl border border-brand/45 bg-brand/15 px-2.5 text-xs font-medium text-brand transition-colors hover:bg-brand/25 disabled:opacity-45"
                >
                  <CornerDownRight size={12.5} />
                  <span>插队</span>
                </button>
              )}
              <button
                type="button"
                aria-label="停止生成"
                onClick={() => onStopLiveTurn(worker.agentId, activeSessionId)}
                className="inline-flex h-9 items-center gap-1 rounded-xl border border-destructive/45 bg-destructive/15 px-2.5 text-xs font-medium text-destructive transition-colors hover:bg-destructive/25"
              >
                <Square size={11.5} />
                <span>停止</span>
              </button>
            </div>
          ) : (
            <button
              type="button"
              aria-label="发送消息"
              disabled={!hasComposerPayload || uploading || demoTyping}
              onClick={() => void handleSubmit()}
              className="inline-flex h-9 shrink-0 items-center gap-1 rounded-xl bg-primary px-3 text-xs font-medium text-primary-foreground transition-opacity hover:opacity-90 disabled:opacity-40"
            >
              <SendHorizontal size={13} />
              <span>发送</span>
            </button>
          )}
        </div>
      </div>

      {mode === 'live' && (
        <VoiceCallDialog
          open={voiceCallOpen}
          onOpenChange={setVoiceCallOpen}
          agentId={worker.agentId}
          agentName={worker.name}
          sessionId={activeSessionId}
          sessionTitle={currentSessionLabel}
          onTurnCompleted={() => {
            void qc.invalidateQueries({
              queryKey: ['world-chat-journal', worker.agentId, activeSessionId],
            })
            void qc.invalidateQueries({ queryKey: ['journal', worker.agentId, activeSessionId] })
          }}
        />
      )}
    </aside>
  )
}
