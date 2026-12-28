import { useQuery, useQueryClient } from '@tanstack/react-query'
import {
  AlertTriangle,
  ArrowLeft,
  ArrowUp,
  Brain,
  CheckCircle2,
  ChevronRight,
  CircleStop,
  History,
  Laptop,
  Loader2,
  PanelLeft,
  Plus,
  RefreshCw,
  Wrench,
  XCircle,
} from 'lucide-react'
import { useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react'

import {
  attachRemoteAgentSessionStream,
  createRemoteAgentSession,
  listRemoteAgentSessions,
  loadRemoteAgentHistory,
  steerRemoteAgent,
  stopRemoteAgent,
  streamRemoteAgentChat,
  type MeshPeerAgentsGroup,
  type MeshRemoteAgentCard,
  type RemoteAgentHistoryMessage,
} from '@/api'
import { ChatMarkdownBody } from '@/components/chat-markdown-body'
import { PhoneBar } from '@/components/phone-bar'
import { Face } from '@/face'
import {
  applyRemoteAgentStreamEvent,
  createEmptyRemoteLiveTurn,
  formatRemoteSessionLabel,
  groupRemoteHistoryForDisplay,
  historyContainsLiveTurn,
  type RemoteAgentLiveTurnState,
  type RemoteAgentToolStep,
} from '@/lib/mesh-remote-agent'
import { apiUrl } from '@/server-base'

const HISTORY_PAGE_LIMIT = 100

function formatShortTime(iso?: string): string {
  if (!iso) return ''
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return ''
  const now = new Date()
  const sameDay =
    d.getFullYear() === now.getFullYear() &&
    d.getMonth() === now.getMonth() &&
    d.getDate() === now.getDate()
  const hh = String(d.getHours()).padStart(2, '0')
  const mm = String(d.getMinutes()).padStart(2, '0')
  if (sameDay) return `${hh}:${mm}`
  const mo = String(d.getMonth() + 1).padStart(2, '0')
  const da = String(d.getDate()).padStart(2, '0')
  return `${mo}-${da} ${hh}:${mm}`
}

function mergeHistoryPages(
  older: readonly RemoteAgentHistoryMessage[],
  latest: readonly RemoteAgentHistoryMessage[],
): RemoteAgentHistoryMessage[] {
  if (older.length === 0) return [...latest]
  if (latest.length === 0) return [...older]
  const bySeq = new Map<number, RemoteAgentHistoryMessage>()
  const unsequenced: RemoteAgentHistoryMessage[] = []
  for (const m of older) {
    if (m.seq !== undefined) bySeq.set(m.seq, m)
    else unsequenced.push(m)
  }
  for (const m of latest) {
    if (m.seq !== undefined) bySeq.set(m.seq, m)
    else unsequenced.push(m)
  }
  const sequenced = Array.from(bySeq.values()).sort((a, b) => (a.seq ?? 0) - (b.seq ?? 0))
  return [...sequenced, ...unsequenced]
}

function LiveToolList({ tools }: { tools: readonly RemoteAgentToolStep[] }) {
  if (tools.length === 0) return null
  return (
    <div className="mb-2 flex flex-col gap-1">
      {tools.map((tool) => (
        <div
          key={tool.id}
          className="inline-flex max-w-full items-center gap-1.5 rounded-md border border-border/60 bg-muted/60 px-2 py-1 font-mono text-[11px] text-muted-foreground"
        >
          {tool.status === 'running' ? (
            <Wrench size={11} className="shrink-0 animate-pulse text-primary" />
          ) : tool.status === 'error' ? (
            <XCircle size={11} className="shrink-0 text-destructive" />
          ) : (
            <CheckCircle2 size={11} className="shrink-0 text-emerald-600 dark:text-emerald-400" />
          )}
          <span className="shrink-0 font-medium text-foreground/85">{tool.name}</span>
          {tool.detail && <span className="truncate text-muted-foreground">· {tool.detail}</span>}
        </div>
      ))}
    </div>
  )
}

function LiveAssistantBubble({
  live,
  displayTitle,
  streaming,
}: {
  live: RemoteAgentLiveTurnState
  displayTitle: string
  streaming: boolean
}) {
  const hasVisibleContent = Boolean(
    live.thinking.trim() ||
      live.closedAnswers.length > 0 ||
      live.answer.trim() ||
      live.tools.length > 0,
  )

  return (
    <>
      {live.closedAnswers.map((seg, i) => (
        <div key={`closed-${i}`} className="flex justify-start">
          <div className="max-w-[85%] rounded-2xl border border-border/70 bg-card px-3.5 py-2.5 text-sm text-foreground">
            <ChatMarkdownBody text={seg} mine={false} />
          </div>
        </div>
      ))}

      {(streaming || hasVisibleContent) && (
        <div className="flex justify-start">
          <div className="max-w-[85%] rounded-2xl border border-border/70 bg-card px-3.5 py-2.5 text-sm text-foreground">
            {live.thinking.trim() && (
              <details
                open={streaming && !live.answer.trim()}
                className="group mb-2 rounded-lg border border-border/60 bg-muted/35 px-2.5 py-1.5 text-xs text-muted-foreground"
              >
                <summary className="flex cursor-pointer list-none items-center gap-1.5 font-medium text-muted-foreground select-none hover:text-foreground">
                  <Brain size={12} className={streaming && !live.answer.trim() ? 'animate-pulse' : ''} />
                  <span>{streaming && !live.answer.trim() ? '思考中…' : '思考过程'}</span>
                  <ChevronRight
                    size={12}
                    className="ms-auto transition-transform group-open:rotate-90"
                  />
                </summary>
                <div className="mt-1.5 max-h-48 overflow-y-auto whitespace-pre-wrap text-[11.5px] leading-relaxed text-muted-foreground/90">
                  {live.thinking}
                </div>
              </details>
            )}

            <LiveToolList tools={live.tools} />

            {live.warning && (
              <div className="mb-2 flex items-center gap-1.5 rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-1 text-[11px] text-amber-700 dark:text-amber-300">
                <AlertTriangle size={12} className="shrink-0" />
                <span>{live.warning}</span>
              </div>
            )}

            {live.answer ? (
              <ChatMarkdownBody text={live.answer} mine={false} streaming={streaming} />
            ) : streaming && !live.thinking.trim() && live.tools.every((t) => t.status !== 'running') ? (
              <div className="flex items-center gap-2 text-xs text-muted-foreground">
                <Loader2 size={13} className="animate-spin" />
                <span>{displayTitle} 思考中…</span>
              </div>
            ) : streaming && !live.answer ? (
              <div className="flex items-center gap-1.5 text-[11.5px] text-muted-foreground">
                <Loader2 size={12} className="animate-spin" />
                <span>
                  {live.tools.some((t) => t.status === 'running')
                    ? `正在执行工具…`
                    : `${displayTitle} 正在整理回复…`}
                </span>
              </div>
            ) : null}
          </div>
        </div>
      )}
    </>
  )
}

export function MeshRemoteAgentPane({
  nodeId,
  agentId,
  peer,
  agentCard,
  rosterOpen,
  onOpenRoster,
  onBackMobile,
}: {
  nodeId: string
  agentId: string
  peer?: MeshPeerAgentsGroup | null
  agentCard?: MeshRemoteAgentCard | null
  rosterOpen: boolean
  onOpenRoster: () => void
  onBackMobile: () => void
}) {
  const queryClient = useQueryClient()
  const [sessionId, setSessionId] = useState('main')
  const [draft, setDraft] = useState('')
  const [sending, setSending] = useState(false)
  const [liveTurn, setLiveTurn] = useState<RemoteAgentLiveTurnState | null>(null)
  const [attachedTurn, setAttachedTurn] = useState<RemoteAgentLiveTurnState | null>(null)
  const [olderMessages, setOlderMessages] = useState<RemoteAgentHistoryMessage[]>([])
  const [loadingOlder, setLoadingOlder] = useState(false)
  const [noMoreOlder, setNoMoreOlder] = useState(false)
  const [error, setError] = useState('')
  const abortRef = useRef<AbortController | null>(null)
  const attachAbortRef = useRef<AbortController | null>(null)
  const runTokenRef = useRef(0)
  const streamUnsupportedRef = useRef(false)
  const bottomRef = useRef<HTMLDivElement | null>(null)
  const scrollContainerRef = useRef<HTMLDivElement | null>(null)
  const wasNearBottomRef = useRef(true)

  useEffect(() => {
    setSessionId('main')
  }, [nodeId, agentId])

  useEffect(() => {
    runTokenRef.current += 1
    abortRef.current?.abort()
    abortRef.current = null
    attachAbortRef.current?.abort()
    attachAbortRef.current = null
    setSending(false)
    setLiveTurn(null)
    setAttachedTurn(null)
    setOlderMessages([])
    setLoadingOlder(false)
    setNoMoreOlder(false)
    setError('')
    wasNearBottomRef.current = true
  }, [nodeId, agentId, sessionId])

  useEffect(() => {
    return () => {
      abortRef.current?.abort()
      attachAbortRef.current?.abort()
    }
  }, [])

  const deviceLabel = peer?.device_name || nodeId.slice(0, 12)
  const deviceOnline = peer ? peer.node_online : true

  const sessionsQuery = useQuery({
    queryKey: ['mesh-remote-sessions', nodeId, agentId],
    queryFn: () => listRemoteAgentSessions(nodeId, agentId),
    staleTime: 4_000,
    refetchInterval: deviceOnline ? 6_000 : false,
    refetchOnWindowFocus: true,
    retry: false,
  })

  const sessions = sessionsQuery.data ?? []
  const currentSessionMeta = useMemo(
    () => sessions.find((s) => s.id === sessionId),
    [sessions, sessionId],
  )
  const remoteSessionRunning = currentSessionMeta?.status === 'running'

  const historyQuery = useQuery({
    queryKey: ['mesh-remote-history', nodeId, agentId, sessionId],
    queryFn: () => loadRemoteAgentHistory(nodeId, agentId, sessionId, HISTORY_PAGE_LIMIT),
    staleTime: 2_000,
    refetchInterval:
      deviceOnline && !sending ? (remoteSessionRunning ? 1_500 : 3_000) : false,
    refetchOnWindowFocus: true,
    retry: false,
  })

  const displayTitle = useMemo(() => {
    return agentCard?.nickname?.trim() || agentCard?.name?.trim() || agentId
  }, [agentCard, agentId])

  const remoteAvatarUrl = agentCard?.avatar_url ? apiUrl(agentCard.avatar_url) : undefined

  const latestMessages: RemoteAgentHistoryMessage[] = historyQuery.data ?? []
  const messages = useMemo(
    () => mergeHistoryPages(olderMessages, latestMessages),
    [olderMessages, latestMessages],
  )

  const displayItems = useMemo(() => groupRemoteHistoryForDisplay(messages), [messages])

  const earliestSeq = useMemo(() => {
    for (const m of messages) {
      if (m.seq !== undefined) return m.seq
    }
    return undefined
  }, [messages])

  const canLoadOlder =
    !noMoreOlder &&
    earliestSeq !== undefined &&
    earliestSeq > 1 &&
    (latestMessages.length >= HISTORY_PAGE_LIMIT || olderMessages.length > 0)

  // Clear finished optimistic liveTurn once the remote history poll/refetch includes it.
  useEffect(() => {
    if (!sending && liveTurn && historyContainsLiveTurn(messages, liveTurn)) {
      setLiveTurn(null)
    }
  }, [sending, liveTurn, messages])

  // If the remote session is already running (started on the peer or another client),
  // attach to its replay/live SSE stream when available so both devices stay in sync live.
  useEffect(() => {
    if (!deviceOnline || sending || !remoteSessionRunning || streamUnsupportedRef.current) {
      attachAbortRef.current?.abort()
      attachAbortRef.current = null
      if (!remoteSessionRunning) setAttachedTurn(null)
      return
    }

    const ac = new AbortController()
    attachAbortRef.current = ac
    let current = createEmptyRemoteLiveTurn('')
    setAttachedTurn(current)

    void (async () => {
      try {
        const res = await attachRemoteAgentSessionStream(nodeId, agentId, sessionId, {
          signal: ac.signal,
          onEvent: (ev) => {
            current = applyRemoteAgentStreamEvent(current, ev)
            setAttachedTurn(current)
          },
        })
        if (!res.supported) {
          streamUnsupportedRef.current = true
          setAttachedTurn(null)
        }
      } catch (caught) {
        if ((caught as Error)?.name === 'AbortError') return
        setAttachedTurn(null)
      } finally {
        if (attachAbortRef.current === ac) {
          attachAbortRef.current = null
        }
        if (!ac.signal.aborted) {
          await queryClient.refetchQueries({
            queryKey: ['mesh-remote-history', nodeId, agentId, sessionId],
            exact: true,
          })
          void queryClient.invalidateQueries({
            queryKey: ['mesh-remote-sessions', nodeId, agentId],
          })
          setAttachedTurn(null)
        }
      }
    })()

    return () => {
      ac.abort()
    }
  }, [deviceOnline, sending, remoteSessionRunning, nodeId, agentId, sessionId, queryClient])

  const liveContentFingerprint = liveTurn
    ? `${liveTurn.userMsg.length}:${liveTurn.answer.length}:${liveTurn.thinking.length}:${liveTurn.tools.length}:${liveTurn.closedAnswers.length}:${liveTurn.steers.length}`
    : ''
  const attachedContentFingerprint = attachedTurn
    ? `${attachedTurn.answer.length}:${attachedTurn.thinking.length}:${attachedTurn.tools.length}:${attachedTurn.closedAnswers.length}`
    : ''

  useEffect(() => {
    if (wasNearBottomRef.current) {
      bottomRef.current?.scrollIntoView({ behavior: sending ? 'auto' : 'smooth', block: 'end' })
    }
  }, [messages.length, liveContentFingerprint, attachedContentFingerprint, sending])

  function handleScroll() {
    const el = scrollContainerRef.current
    if (!el) return
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight
    wasNearBottomRef.current = distanceFromBottom < 120
  }

  async function handleLoadOlder() {
    if (loadingOlder || earliestSeq === undefined) return
    setLoadingOlder(true)
    setError('')
    try {
      const page = await loadRemoteAgentHistory(
        nodeId,
        agentId,
        sessionId,
        HISTORY_PAGE_LIMIT,
        earliestSeq,
      )
      if (page.length === 0) {
        setNoMoreOlder(true)
      } else {
        setOlderMessages((prev) => mergeHistoryPages(page, prev))
        if (page.length < HISTORY_PAGE_LIMIT) setNoMoreOlder(true)
      }
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '加载更早远端记录失败')
    } finally {
      setLoadingOlder(false)
    }
  }

  async function handleNewSession() {
    setError('')
    try {
      const created = await createRemoteAgentSession(nodeId, agentId)
      setSessionId(created.id)
      void queryClient.invalidateQueries({ queryKey: ['mesh-remote-sessions', nodeId, agentId] })
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '新建远端会话失败')
    }
  }

  async function handleSend() {
    const clean = draft.trim()
    if (!clean) return
    setError('')
    setDraft('')
    wasNearBottomRef.current = true

    if (sending || remoteSessionRunning) {
      // Steer active remote turn (works whether started locally or on the peer device).
      if (sending) {
        setLiveTurn((prev) =>
          prev
            ? {
                ...prev,
                steers:
                  prev.steers[prev.steers.length - 1] === clean
                    ? prev.steers
                    : [...prev.steers, clean],
              }
            : prev,
        )
      }
      try {
        await steerRemoteAgent(nodeId, agentId, clean, sessionId)
      } catch (caught) {
        // Fallback to `/chat` with `steer: true` in case an older peer only supports chat steer.
        try {
          await streamRemoteAgentChat(nodeId, agentId, {
            message: clean,
            sessionId,
            steer: true,
            onEvent: () => {},
          })
        } catch {
          setError(caught instanceof Error ? caught.message : '远端插话失败')
        }
      }
      return
    }

    attachAbortRef.current?.abort()
    attachAbortRef.current = null
    setAttachedTurn(null)

    const myToken = ++runTokenRef.current
    const targetNodeId = nodeId
    const targetAgentId = agentId
    const targetSessionId = sessionId

    let currentLive = createEmptyRemoteLiveTurn(clean)
    setSending(true)
    setLiveTurn(currentLive)
    const ac = new AbortController()
    abortRef.current = ac

    try {
      await streamRemoteAgentChat(targetNodeId, targetAgentId, {
        message: clean,
        sessionId: targetSessionId,
        signal: ac.signal,
        onEvent: (ev) => {
          if (runTokenRef.current !== myToken) return
          currentLive = applyRemoteAgentStreamEvent(currentLive, ev)
          setLiveTurn(currentLive)
          if (currentLive.error) {
            setError(currentLive.error)
          }
        },
      })
    } catch (caught) {
      if (runTokenRef.current === myToken && (caught as Error)?.name !== 'AbortError') {
        setError(caught instanceof Error ? caught.message : '连接远端智能体失败')
      }
    } finally {
      if (runTokenRef.current === myToken) {
        abortRef.current = null
        setSending(false)
        try {
          await queryClient.refetchQueries({
            queryKey: ['mesh-remote-history', targetNodeId, targetAgentId, targetSessionId],
            exact: true,
          })
        } catch {
          // Keep liveTurn rendered on screen until next successful poll syncs history.
        }
        void queryClient.invalidateQueries({
          queryKey: ['mesh-remote-sessions', targetNodeId, targetAgentId],
        })
        if (runTokenRef.current === myToken) {
          const latest =
            queryClient.getQueryData<RemoteAgentHistoryMessage[]>([
              'mesh-remote-history',
              targetNodeId,
              targetAgentId,
              targetSessionId,
            ]) ?? []
          const hasAnythingToKeep = Boolean(
            currentLive.userMsg.trim() ||
              currentLive.answer.trim() ||
              currentLive.closedAnswers.length > 0,
          )
          if (!hasAnythingToKeep || historyContainsLiveTurn(latest, currentLive)) {
            setLiveTurn(null)
          } else {
            // Preserve the completed turn on screen until the archive catches up.
            setLiveTurn({ ...currentLive, done: true })
          }
        }
      }
    }
  }

  async function handleStop() {
    abortRef.current?.abort()
    try {
      await stopRemoteAgent(nodeId, agentId, sessionId)
    } catch {
      // ignore stop errors when already finished
    } finally {
      setSending(false)
      void queryClient.invalidateQueries({
        queryKey: ['mesh-remote-sessions', nodeId, agentId],
      })
      void queryClient.invalidateQueries({
        queryKey: ['mesh-remote-history', nodeId, agentId, sessionId],
      })
    }
  }

  function onComposerKeyDown(event: ReactKeyboardEvent<HTMLTextAreaElement>) {
    if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault()
      void handleSend()
    }
  }

  const showLivePendingUser =
    Boolean(liveTurn?.userMsg) &&
    !(
      liveTurn?.userSeq !== undefined &&
      messages.some((m) => m.seq === liveTurn.userSeq)
    )

  const hasActiveRun = sending || remoteSessionRunning

  return (
    <section className="flex min-h-0 min-w-0 flex-1 flex-col bg-background">
      <PhoneBar
        navigation={
          <button
            type="button"
            className="inline-flex size-8 items-center justify-center rounded-md hover:bg-accent"
            aria-label="返回名单"
            onClick={onBackMobile}
          >
            <ArrowLeft size={18} strokeWidth={1.5} />
          </button>
        }
        title={displayTitle}
        subtitle={`运行于 ${deviceLabel} · ${deviceOnline ? '同账号直连 · 共享历史' : '离线'}`}
      />

      <header className="hidden h-12 shrink-0 items-center justify-between gap-2 border-b border-border/70 px-4 md:flex">
        <div className="flex min-w-0 items-center gap-2.5">
          {!rosterOpen && (
            <button
              type="button"
              onClick={onOpenRoster}
              className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground"
              title="展开会话列表"
            >
              <PanelLeft size={15} strokeWidth={1.6} />
            </button>
          )}
          <Face
            name={displayTitle}
            seed={`${nodeId}:${agentId}`}
            avatarUrl={remoteAvatarUrl}
            status={hasActiveRun ? 'running' : 'idle'}
            className="size-7 text-[11px]"
          />
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <span className="truncate text-sm font-medium text-foreground">{displayTitle}</span>
              <span
                className={`inline-flex shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 text-[10.5px] font-medium ${
                  deviceOnline
                    ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
                    : 'border-border bg-muted text-muted-foreground'
                }`}
              >
                <Laptop size={10.5} />
                <span className="max-w-[140px] truncate">{deviceLabel}</span>
                <span>{deviceOnline ? '直连' : '离线'}</span>
              </span>
              {remoteSessionRunning && !sending && (
                <span className="inline-flex shrink-0 items-center gap-1 rounded-full border border-primary/25 bg-primary/10 px-2 py-0.5 text-[10.5px] text-primary">
                  <Loader2 size={10} className="animate-spin" />
                  <span>对端运行中</span>
                </span>
              )}
            </div>
            {agentCard?.workspace && (
              <p className="truncate font-mono text-[10.5px] text-muted-foreground">
                {agentCard.workspace}
              </p>
            )}
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          <select
            aria-label="切换远端会话"
            value={sessionId}
            onChange={(e) => setSessionId(e.target.value)}
            className="h-7 max-w-[180px] rounded-md border border-border bg-card px-2 text-xs text-foreground"
          >
            <option value="main">主会话 (main)</option>
            {sessions
              .filter((s) => s.id !== 'main')
              .map((s) => (
                <option key={s.id} value={s.id}>
                  {formatRemoteSessionLabel(s)}
                </option>
              ))}
          </select>
          <button
            type="button"
            onClick={() => void handleNewSession()}
            title="新建远端会话窗口"
            className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-card px-2 text-xs text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Plus size={12} />
            <span>新窗口</span>
          </button>
          <button
            type="button"
            onClick={() => {
              void historyQuery.refetch()
              void sessionsQuery.refetch()
            }}
            title="刷新远端记录"
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <RefreshCw size={13} className={historyQuery.isFetching ? 'animate-spin' : ''} />
          </button>
        </div>
      </header>

      <div
        ref={scrollContainerRef}
        onScroll={handleScroll}
        className="min-h-0 flex-1 overflow-y-auto px-4 py-4"
      >
        <div className="mx-auto flex w-full max-w-3xl flex-col gap-3">
          {canLoadOlder && (
            <div className="flex justify-center">
              <button
                type="button"
                disabled={loadingOlder}
                onClick={() => void handleLoadOlder()}
                className="inline-flex items-center gap-1.5 rounded-full border border-border bg-card px-3 py-1 text-xs text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-50"
              >
                {loadingOlder ? (
                  <Loader2 size={12} className="animate-spin" />
                ) : (
                  <History size={12} />
                )}
                <span>{loadingOlder ? '正在加载更早记录…' : '加载更早聊天记录'}</span>
              </button>
            </div>
          )}

          {historyQuery.isLoading && messages.length === 0 && (
            <div className="flex items-center justify-center gap-2 py-10 text-xs text-muted-foreground">
              <Loader2 size={14} className="animate-spin" />
              <span>正在通过同账号 Mesh 隧道读取 {deviceLabel} 上的共享会话记录…</span>
            </div>
          )}

          {historyQuery.isError && (
            <div className="rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
              {historyQuery.error instanceof Error
                ? historyQuery.error.message
                : '无法读取远端智能体会话记录'}
            </div>
          )}

          {!historyQuery.isLoading &&
            messages.length === 0 &&
            !liveTurn &&
            !attachedTurn && (
              <div className="rounded-xl border border-dashed border-border bg-muted/20 px-5 py-8 text-center">
                <p className="text-sm font-medium text-foreground">
                  正在直连 {deviceLabel} 上的「{displayTitle}」
                </p>
                <p className="mt-1 text-xs text-muted-foreground">
                  聊天记录与对端设备实时共享，对话直接运行在对端工作区，无需切换当前主机空间。
                </p>
              </div>
            )}

          {displayItems.map((item) => {
            if (item.kind === 'tool_group') {
              const names = Array.from(
                new Set(item.tools.map((t) => t.toolName || 'tool')),
              ).slice(0, 3)
              const hasFail = item.tools.some((t) => t.toolOk === false)
              return (
                <div key={item.key} className="flex justify-start">
                  <details className="group max-w-[85%] rounded-xl border border-border/60 bg-muted/35 px-3 py-1.5 text-xs text-muted-foreground">
                    <summary className="flex cursor-pointer list-none items-center gap-1.5 select-none hover:text-foreground">
                      <Wrench
                        size={11}
                        className={hasFail ? 'text-destructive' : 'text-muted-foreground'}
                      />
                      <span>
                        已执行 {item.tools.length} 步工具
                        {names.length > 0 ? ` · ${names.join('、')}` : ''}
                      </span>
                      <ChevronRight
                        size={12}
                        className="ms-1 transition-transform group-open:rotate-90"
                      />
                    </summary>
                    <div className="mt-2 flex flex-col gap-1 border-t border-border/50 pt-1.5 font-mono text-[11px]">
                      {item.tools.map((t, idx) => (
                        <div key={t.seq ?? idx} className="flex items-center gap-1.5">
                          {t.toolOk === false ? (
                            <XCircle size={11} className="shrink-0 text-destructive" />
                          ) : (
                            <CheckCircle2
                              size={11}
                              className="shrink-0 text-emerald-600 dark:text-emerald-400"
                            />
                          )}
                          <span className="shrink-0 font-medium text-foreground/85">
                            {t.toolName || 'tool'}
                          </span>
                          {t.toolPath && (
                            <span className="truncate text-muted-foreground">· {t.toolPath}</span>
                          )}
                        </div>
                      ))}
                    </div>
                  </details>
                </div>
              )
            }

            const m = item.message
            const mine = m.role === 'user'
            const timeLabel = formatShortTime(m.createdAt)
            return (
              <div key={item.key} className={`flex flex-col ${mine ? 'items-end' : 'items-start'}`}>
                <div
                  className={`max-w-[85%] rounded-2xl px-3.5 py-2.5 text-sm ${
                    mine
                      ? 'bg-primary/12 text-foreground'
                      : 'border border-border/70 bg-card text-foreground'
                  }`}
                >
                  {!mine && m.thinking && (
                    <details className="group mb-2 rounded-lg border border-border/60 bg-muted/35 px-2.5 py-1.5 text-xs text-muted-foreground">
                      <summary className="flex cursor-pointer list-none items-center gap-1.5 font-medium select-none hover:text-foreground">
                        <Brain size={12} />
                        <span>思考过程</span>
                        <ChevronRight
                          size={12}
                          className="ms-auto transition-transform group-open:rotate-90"
                        />
                      </summary>
                      <div className="mt-1.5 max-h-48 overflow-y-auto whitespace-pre-wrap text-[11.5px] leading-relaxed text-muted-foreground/90">
                        {m.thinking}
                      </div>
                    </details>
                  )}
                  {m.text ? (
                    <ChatMarkdownBody text={m.text} mine={mine} />
                  ) : null}
                </div>
                {timeLabel && (
                  <span className="mt-0.5 px-1 text-[10px] text-muted-foreground/70">
                    {timeLabel}
                  </span>
                )}
              </div>
            )
          })}

          {showLivePendingUser && liveTurn && (
            <div className="flex justify-end">
              <div className="max-w-[85%] rounded-2xl bg-primary/12 px-3.5 py-2.5 text-sm text-foreground">
                <ChatMarkdownBody text={liveTurn.userMsg} mine={true} />
              </div>
            </div>
          )}

          {liveTurn?.steers.map((steerText, idx) => (
            <div key={`steer-${idx}`} className="flex flex-col items-end">
              <div className="max-w-[85%] rounded-2xl bg-primary/12 px-3.5 py-2.5 text-sm text-foreground">
                <ChatMarkdownBody text={steerText} mine={true} />
              </div>
              <span className="mt-0.5 px-1 text-[10px] text-muted-foreground/70">已插话排队</span>
            </div>
          ))}

          {liveTurn && (
            <LiveAssistantBubble
              live={liveTurn}
              displayTitle={displayTitle}
              streaming={sending}
            />
          )}

          {!liveTurn && attachedTurn && remoteSessionRunning && (
            <LiveAssistantBubble
              live={attachedTurn}
              displayTitle={displayTitle}
              streaming={true}
            />
          )}

          {!liveTurn && !attachedTurn && remoteSessionRunning && (
            <div className="flex justify-start">
              <div className="inline-flex items-center gap-2 rounded-2xl border border-border/70 bg-card px-3.5 py-2.5 text-xs text-muted-foreground">
                <Loader2 size={13} className="animate-spin" />
                <span>{displayTitle} 正在对端设备运行中，记录将自动同步…</span>
              </div>
            </div>
          )}

          {error && (
            <div className="rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
              {error}
            </div>
          )}
          <div ref={bottomRef} />
        </div>
      </div>

      <div className="shrink-0 border-t border-border/70 bg-background px-4 py-3">
        <div className="mx-auto flex w-full max-w-3xl items-end gap-2 rounded-xl border border-border bg-card px-3 py-2 focus-within:border-border-accent">
          <textarea
            rows={1}
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={onComposerKeyDown}
            disabled={!deviceOnline}
            placeholder={
              deviceOnline
                ? hasActiveRun
                  ? `继续补充插话给 ${deviceLabel} · ${displayTitle}…`
                  : `直接给 ${deviceLabel} 上的 ${displayTitle} 发消息…（Enter 发送，Shift+Enter 换行）`
                : `${deviceLabel} 当前离线，待上线后可继续对话`
            }
            className="max-h-36 min-h-[28px] flex-1 resize-none bg-transparent text-sm text-foreground outline-none placeholder:text-muted-foreground disabled:opacity-50"
          />
          {hasActiveRun ? (
            <button
              type="button"
              onClick={() => void handleStop()}
              className="inline-flex size-8 shrink-0 items-center justify-center rounded-lg bg-destructive/15 text-destructive hover:bg-destructive/25"
              title="停止远端生成"
            >
              <CircleStop size={16} />
            </button>
          ) : null}
          <button
            type="button"
            disabled={!deviceOnline || !draft.trim()}
            onClick={() => void handleSend()}
            className="inline-flex size-8 shrink-0 items-center justify-center rounded-lg bg-foreground text-background transition-opacity hover:opacity-90 disabled:opacity-35"
            title="发送"
          >
            <ArrowUp size={16} />
          </button>
        </div>
      </div>
    </section>
  )
}
