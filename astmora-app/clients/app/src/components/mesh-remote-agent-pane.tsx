import { useQuery, useQueryClient } from '@tanstack/react-query'
import {
  ArrowLeft,
  ArrowUp,
  CircleStop,
  Laptop,
  Loader2,
  PanelLeft,
  Plus,
  RefreshCw,
  Wrench,
} from 'lucide-react'
import { useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react'

import {
  createRemoteAgentSession,
  listRemoteAgentSessions,
  loadRemoteAgentHistory,
  stopRemoteAgent,
  streamRemoteAgentChat,
  type MeshPeerAgentsGroup,
  type MeshRemoteAgentCard,
  type RemoteAgentHistoryMessage,
} from '@/api'
import { ChatMarkdownBody } from '@/components/chat-markdown-body'
import { PhoneBar } from '@/components/phone-bar'
import { Face } from '@/face'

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
  const [pendingUserMsg, setPendingUserMsg] = useState('')
  const [streamingText, setStreamingText] = useState('')
  const [activeTool, setActiveTool] = useState('')
  const [error, setError] = useState('')
  const abortRef = useRef<AbortController | null>(null)
  const bottomRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    setSessionId('main')
    setPendingUserMsg('')
    setStreamingText('')
    setActiveTool('')
    setError('')
    abortRef.current?.abort()
    abortRef.current = null
    setSending(false)
  }, [nodeId, agentId])

  const sessionsQuery = useQuery({
    queryKey: ['mesh-remote-sessions', nodeId, agentId],
    queryFn: () => listRemoteAgentSessions(nodeId, agentId),
    staleTime: 10_000,
    retry: false,
  })

  const historyQuery = useQuery({
    queryKey: ['mesh-remote-history', nodeId, agentId, sessionId],
    queryFn: () => loadRemoteAgentHistory(nodeId, agentId, sessionId, 80),
    staleTime: 4_000,
    retry: false,
  })

  const displayTitle = useMemo(() => {
    return (
      agentCard?.nickname?.trim() ||
      agentCard?.name?.trim() ||
      agentId
    )
  }, [agentCard, agentId])

  const deviceLabel = peer?.device_name || nodeId.slice(0, 12)
  const deviceOnline = peer ? peer.node_online : true

  const messages: RemoteAgentHistoryMessage[] = historyQuery.data ?? []

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: 'smooth', block: 'end' })
  }, [messages.length, pendingUserMsg, streamingText])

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

    if (sending) {
      // Steer active remote turn
      try {
        await streamRemoteAgentChat(nodeId, agentId, {
          message: clean,
          sessionId,
          steer: true,
          onEvent: () => {},
        })
      } catch (caught) {
        setError(caught instanceof Error ? caught.message : '远端插话失败')
      }
      return
    }

    setSending(true)
    setPendingUserMsg(clean)
    setStreamingText('')
    setActiveTool('')
    const ac = new AbortController()
    abortRef.current = ac

    let accText = ''
    try {
      await streamRemoteAgentChat(nodeId, agentId, {
        message: clean,
        sessionId,
        signal: ac.signal,
        onEvent: (ev) => {
          const kind = String(ev.type ?? ev.kind ?? '')
          if (kind === 'text_delta' || kind === 'TextDelta') {
            const delta = typeof ev.delta === 'string' ? ev.delta : typeof ev.text === 'string' ? ev.text : ''
            if (delta) {
              accText += delta
              setStreamingText(accText)
            }
          } else if (kind === 'tool_start' || kind === 'ToolStart') {
            const name = typeof ev.name === 'string' ? ev.name : typeof ev.tool === 'string' ? ev.tool : 'tool'
            setActiveTool(name)
          } else if (kind === 'tool_end' || kind === 'ToolEnd') {
            setActiveTool('')
          } else if (kind === 'error' || kind === 'Error') {
            const msg = typeof ev.message === 'string' ? ev.message : typeof ev.error === 'string' ? ev.error : '远端智能体执行出错'
            setError(msg)
          } else if (kind === 'done' || kind === 'Done') {
            const finalContent = typeof ev.content === 'string' ? ev.content : ''
            if (finalContent && !accText) {
              accText = finalContent
              setStreamingText(accText)
            }
            setActiveTool('')
          }
        },
      })
    } catch (caught) {
      if ((caught as Error)?.name !== 'AbortError') {
        setError(caught instanceof Error ? caught.message : '连接远端智能体失败')
      }
    } finally {
      abortRef.current = null
      setSending(false)
      setActiveTool('')
      setPendingUserMsg('')
      setStreamingText('')
      void queryClient.invalidateQueries({
        queryKey: ['mesh-remote-history', nodeId, agentId, sessionId],
      })
      void queryClient.invalidateQueries({
        queryKey: ['mesh-remote-sessions', nodeId, agentId],
      })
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
      setActiveTool('')
    }
  }

  function onComposerKeyDown(event: ReactKeyboardEvent<HTMLTextAreaElement>) {
    if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault()
      void handleSend()
    }
  }

  const sessions = sessionsQuery.data ?? []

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
        subtitle={`运行于 ${deviceLabel} · ${deviceOnline ? '同账号在线' : '离线'}`}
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
          <Face name={displayTitle} seed={`${nodeId}:${agentId}`} className="size-7 text-[11px]" />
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
            className="h-7 max-w-[160px] rounded-md border border-border bg-card px-2 text-xs text-foreground"
          >
            <option value="main">主会话 (main)</option>
            {sessions
              .filter((s) => s.id !== 'main')
              .map((s) => (
                <option key={s.id} value={s.id}>
                  {s.title?.trim() || s.id}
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

      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-4">
        <div className="mx-auto flex w-full max-w-3xl flex-col gap-3">
          {historyQuery.isLoading && (
            <div className="flex items-center justify-center gap-2 py-10 text-xs text-muted-foreground">
              <Loader2 size={14} className="animate-spin" />
              <span>正在通过同账号 Mesh 隧道读取 {deviceLabel} 上的会话…</span>
            </div>
          )}

          {historyQuery.isError && (
            <div className="rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
              {historyQuery.error instanceof Error
                ? historyQuery.error.message
                : '无法读取远端智能体会话记录'}
            </div>
          )}

          {!historyQuery.isLoading && messages.length === 0 && !pendingUserMsg && (
            <div className="rounded-xl border border-dashed border-border bg-muted/20 px-5 py-8 text-center">
              <p className="text-sm font-medium text-foreground">
                正在直连 {deviceLabel} 上的「{displayTitle}」
              </p>
              <p className="mt-1 text-xs text-muted-foreground">
                对话直接运行在对端设备，使用对端本地记忆、工作区与工具，无需切换当前主机空间。
              </p>
            </div>
          )}

          {messages.map((m, idx) => {
            const mine = m.role === 'user'
            return (
              <div key={m.seq ?? idx} className={`flex ${mine ? 'justify-end' : 'justify-start'}`}>
                <div
                  className={`max-w-[85%] rounded-2xl px-3.5 py-2.5 text-sm ${
                    mine
                      ? 'bg-primary/12 text-foreground'
                      : 'border border-border/70 bg-card text-foreground'
                  }`}
                >
                  <ChatMarkdownBody text={m.text} mine={mine} />
                </div>
              </div>
            )
          })}

          {pendingUserMsg && (
            <div className="flex justify-end">
              <div className="max-w-[85%] rounded-2xl bg-primary/12 px-3.5 py-2.5 text-sm text-foreground">
                <ChatMarkdownBody text={pendingUserMsg} mine={true} />
              </div>
            </div>
          )}

          {(sending || streamingText) && (
            <div className="flex justify-start">
              <div className="max-w-[85%] rounded-2xl border border-border/70 bg-card px-3.5 py-2.5 text-sm text-foreground">
                {activeTool && (
                  <div className="mb-1.5 inline-flex items-center gap-1.5 rounded-md bg-muted px-2 py-0.5 font-mono text-[11px] text-muted-foreground">
                    <Wrench size={11} className="animate-pulse" />
                    <span>正在执行 {activeTool}…</span>
                  </div>
                )}
                {streamingText ? (
                  <ChatMarkdownBody text={streamingText} mine={false} streaming={sending} />
                ) : (
                  <div className="flex items-center gap-2 text-xs text-muted-foreground">
                    <Loader2 size={13} className="animate-spin" />
                    <span>{displayTitle} 思考中…</span>
                  </div>
                )}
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
                ? sending
                  ? `继续补充插话给 ${deviceLabel} · ${displayTitle}…`
                  : `直接给 ${deviceLabel} 上的 ${displayTitle} 发消息…（Enter 发送，Shift+Enter 换行）`
                : `${deviceLabel} 当前离线，待上线后可继续对话`
            }
            className="max-h-36 min-h-[28px] flex-1 resize-none bg-transparent text-sm text-foreground outline-none placeholder:text-muted-foreground disabled:opacity-50"
          />
          {sending ? (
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
