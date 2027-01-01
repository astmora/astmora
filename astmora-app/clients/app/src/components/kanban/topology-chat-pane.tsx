import { Select } from '@/components/ui/select'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import {
  AudioLines,
  ChevronDown,
  ChevronRight,
  ExternalLink,
  GripHorizontal,
  Loader2,
  MapPin,
  Maximize2,
  Minimize2,
  Paperclip,
  RefreshCw,
  SendHorizontal,
  Sparkles,
  Square,
  X,
} from 'lucide-react'
import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from 'react'

import {
  attachmentLimitMessage,
  composeAttachmentMessage,
  loadJournal,
  sendChat,
  stopChat,
  uploadChatFile,
  type JournalEntry,
  type RunEvent,
  type UploadedChatFile,
} from '@/api'
import { ChatMarkdownBody } from '@/components/chat-markdown-body'
import { VoiceCallDialog } from '@/components/voice-call-dialog'
import { splitValidAttachments } from '@/lib/clipboard-paste'
import { insertTextIntoInput, useClipboardFilePaste } from '@/lib/use-clipboard-file-paste'
import { useVoiceCapabilityEnabled } from '@/lib/system-capabilities'
import { Face } from '@/face'
import { classifySystemInjectedMessage } from '@/lib/chat-chrome'
import { splitInjectedPageContext } from '@/lib/page-context'

export type TopologyChatTargetOption = {
  key: string
  agentId: string
  sessionId: string
  label: string
  badge?: string
}

export type TopologyChatBeforeSendResult = {
  content: string
  images?: Array<{ mime_type: string; data_base64: string }>
  statusHint?: string
}

export function TopologyChatPane({
  agentId,
  sessionId,
  agentLabel,
  sessionLabel,
  modelLabel,
  targetOptions,
  selectedProject = '',
  selectedIssueId = 0,
  enabled = true,
  autoFocusTick = 0,
  prefillRequest = null,
  isExpanded = false,
  draggable = false,
  variant = 'floating',
  headerExtra = null,
  quickPromptsOverride,
  composerPlaceholder,
  beforeSend,
  onSelectTarget,
  onOpenFullChat,
  onToggleExpand,
  onClose,
  onHeaderPointerDown,
  onHeaderDoubleClick,
  onStreamingChange,
}: {
  agentId: string
  sessionId: string
  agentLabel: string
  sessionLabel: string
  modelLabel?: string
  targetOptions: TopologyChatTargetOption[]
  selectedProject?: string
  selectedIssueId?: number
  enabled?: boolean
  autoFocusTick?: number
  prefillRequest?: { text: string; nonce: number } | null
  isExpanded?: boolean
  draggable?: boolean
  variant?: 'floating' | 'docked'
  headerExtra?: ReactNode
  quickPromptsOverride?: string[]
  composerPlaceholder?: string
  beforeSend?: (
    userText: string,
    signal: AbortSignal,
  ) => Promise<TopologyChatBeforeSendResult | void>
  onSelectTarget: (agentId: string, sessionId: string) => void
  onOpenFullChat: (agentId: string, sessionId: string) => void
  onToggleExpand?: () => void
  onClose?: () => void
  onHeaderPointerDown?: (e: ReactPointerEvent<HTMLDivElement>) => void
  onHeaderDoubleClick?: () => void
  onStreamingChange?: (streaming: boolean) => void
}) {
  const qc = useQueryClient()
  const targetKey = `${agentId}::${sessionId}`
  const targetKeyRef = useRef(targetKey)
  targetKeyRef.current = targetKey

  const [draft, setDraft] = useState('')
  const [attachments, setAttachments] = useState<UploadedChatFile[]>([])
  const [uploading, setUploading] = useState(false)
  const [streaming, setStreaming] = useState(false)
  const [pendingUserText, setPendingUserText] = useState('')
  const [streamAnswer, setStreamAnswer] = useState('')
  const [liveStatus, setLiveStatus] = useState('')
  const [streamError, setStreamError] = useState('')
  const [expandedSysIds, setExpandedSysIds] = useState<Record<string, boolean>>({})
  const [voiceCallOpen, setVoiceCallOpen] = useState(false)
  const voiceEnabled = useVoiceCapabilityEnabled()

  const abortRef = useRef<AbortController | null>(null)
  const scrollRef = useRef<HTMLDivElement | null>(null)
  const textareaRef = useRef<HTMLTextAreaElement | null>(null)

  // Cancel active stream and clear transient stream buffers when switching target
  useEffect(() => {
    abortRef.current?.abort()
    abortRef.current = null
    setStreaming(false)
    setPendingUserText('')
    setStreamAnswer('')
    setLiveStatus('')
    setStreamError('')
    setAttachments([])
  }, [agentId, sessionId])

  useEffect(() => {
    return () => {
      abortRef.current?.abort()
    }
  }, [])

  useEffect(() => {
    onStreamingChange?.(streaming)
  }, [streaming, onStreamingChange])

  useEffect(() => {
    if (autoFocusTick > 0) {
      const id = window.setTimeout(() => textareaRef.current?.focus(), 60)
      return () => window.clearTimeout(id)
    }
  }, [autoFocusTick])

  useEffect(() => {
    if (prefillRequest?.nonce && prefillRequest.text.trim()) {
      setDraft(prefillRequest.text)
      const id = window.setTimeout(() => textareaRef.current?.focus(), 60)
      return () => window.clearTimeout(id)
    }
  }, [prefillRequest?.nonce, prefillRequest?.text])

  const journalQuery = useQuery({
    queryKey: ['topology-chat-journal', agentId, sessionId],
    queryFn: () => loadJournal(agentId, sessionId, { limit: 80 }),
    enabled,
    staleTime: 4_000,
    refetchInterval: enabled && !streaming ? 15_000 : false,
    retry: false,
  })

  const visibleEntries = useMemo(() => {
    const raw = journalQuery.data?.entries ?? []
    return raw
      .filter((e: JournalEntry) => (e.kind === 'user' || e.kind === 'assistant') && e.stop !== 'inbox')
      .slice(-24)
  }, [journalQuery.data?.entries])

  // Auto-scroll transcript to bottom when entries or streaming output change
  useEffect(() => {
    const el = scrollRef.current
    if (!el) return
    el.scrollTop = el.scrollHeight
  }, [visibleEntries.length, streamAnswer, pendingUserText, liveStatus, targetKey])

  const quickPrompts = useMemo(() => {
    if (quickPromptsOverride && quickPromptsOverride.length > 0) {
      return quickPromptsOverride
    }
    const list: string[] = []
    if (selectedIssueId > 0) list.push(`分析 #${selectedIssueId}`)
    if (selectedProject) list.push(`汇报 ${selectedProject} 进度`)
    list.push('盘点当前阻塞', '给下步推进建议', '检查门禁与脏树')
    return list.slice(0, 4)
  }, [quickPromptsOverride, selectedIssueId, selectedProject])

  const handleUploadFiles = async (fileList: FileList | File[]) => {
    if (uploading || streaming) return
    const { valid, error: limitErr } = splitValidAttachments(fileList, attachmentLimitMessage)
    if (valid.length === 0) {
      if (limitErr) setStreamError(limitErr)
      return
    }
    setUploading(true)
    setStreamError(limitErr)
    try {
      const uploaded: UploadedChatFile[] = []
      for (const file of valid) uploaded.push(await uploadChatFile(file))
      setAttachments((prev) => [...prev, ...uploaded])
    } catch (err) {
      setStreamError(err instanceof Error ? err.message : '附件上传失败')
    } finally {
      setUploading(false)
    }
  }

  const clipboardPaste = useClipboardFilePaste({
    enabled: !uploading && !streaming && Boolean(agentId),
    onFiles: (files) => void handleUploadFiles(files),
    onError: (msg) => setStreamError(msg),
    onRestoreText: (text) => insertTextIntoInput(textareaRef.current, text, setDraft),
  })

  const handleSend = async (textOverride?: string) => {
    const rawText = (textOverride ?? draft).trim()
    const content = textOverride !== undefined ? rawText : composeAttachmentMessage(rawText, attachments)
    if (!content || streaming || uploading || !agentId) return
    const activeTargetKey = targetKey
    const controller = new AbortController()
    abortRef.current = controller

    setDraft('')
    if (textOverride === undefined) setAttachments([])
    setPendingUserText(content)
    setStreamAnswer('')
    setLiveStatus(beforeSend ? '正在准备页面上下文…' : '连接中…')
    setStreamError('')
    setStreaming(true)

    try {
      let outboundContent = content
      let outboundImages: Array<{ mime_type: string; data_base64: string }> | undefined
      if (beforeSend) {
        const prepared = await beforeSend(content, controller.signal)
        if (controller.signal.aborted || targetKeyRef.current !== activeTargetKey) return
        if (prepared) {
          outboundContent = prepared.content
          outboundImages = prepared.images
          if (prepared.statusHint) setLiveStatus(prepared.statusHint)
        }
      }
      setLiveStatus('连接中…')

      await sendChat(
        agentId,
        outboundContent,
        sessionId,
        (event: RunEvent) => {
          if (targetKeyRef.current !== activeTargetKey) return
          if (event.event === 'queued') {
            setLiveStatus('已排队等待执行…')
          } else if (event.event === 'thinking') {
            setLiveStatus('正在思考…')
          } else if (event.event === 'tools_started') {
            const toolName = event.calls?.[0]?.name || 'tool'
            setLiveStatus(`调用 ${toolName}…`)
          } else if (event.event === 'tool_finished') {
            setLiveStatus('工具完成，整理中…')
          } else if (event.event === 'answer_delta') {
            setLiveStatus('')
            if (event.text) setStreamAnswer((prev) => prev + event.text)
          } else if (event.event === 'finished') {
            if (event.content && event.content.trim()) {
              setStreamAnswer((prev) => (prev.trim() ? prev : event.content ?? ''))
            }
            setLiveStatus('')
          } else if (event.event === 'error') {
            setStreamError(event.message || '执行出错')
            setLiveStatus('')
          }
        },
        controller.signal,
        false,
        false,
        outboundImages,
      )
      if (targetKeyRef.current === activeTargetKey) {
        await Promise.allSettled([
          qc.invalidateQueries({ queryKey: ['topology-chat-journal', agentId, sessionId] }),
          qc.invalidateQueries({ queryKey: ['journal', agentId, sessionId] }),
          qc.invalidateQueries({ queryKey: ['runtime-overview'] }),
          qc.invalidateQueries({ queryKey: ['work-issues'] }),
          qc.invalidateQueries({ queryKey: ['hub-autonomy'] }),
        ])
        setPendingUserText('')
        setStreamAnswer('')
      }
    } catch (err) {
      if (controller.signal.aborted) return
      if (targetKeyRef.current === activeTargetKey) {
        setStreamError(err instanceof Error ? err.message : '发送失败')
      }
    } finally {
      if (targetKeyRef.current === activeTargetKey) {
        setStreaming(false)
        setLiveStatus('')
        abortRef.current = null
      }
    }
  }

  const handleStop = () => {
    abortRef.current?.abort()
    abortRef.current = null
    setStreaming(false)
    setLiveStatus('')
    void stopChat(agentId, sessionId).catch(() => {})
  }

  const handleKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    clipboardPaste.handleKeyDown(e)
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault()
      void handleSend()
    }
  }

  const toggleSysCard = (id: string) => {
    setExpandedSysIds((prev) => ({ ...prev, [id]: !prev[id] }))
  }

  const showOptimisticTurn =
    Boolean(pendingUserText) &&
    (streaming || Boolean(streamAnswer) || Boolean(streamError))

  return (
    <section
      aria-label={variant === 'docked' ? '工作台侧边对话窗口' : '中枢实时对话窗口'}
      className={
        variant === 'docked'
          ? 'flex h-full min-h-0 w-full flex-col overflow-hidden bg-background/95 backdrop-blur-sm'
          : 'cyber-float-chat flex h-full min-h-0 w-full flex-col overflow-hidden rounded-2xl border border-brand/40'
      }
    >
      {/* Header */}
      <div
        onPointerDown={onHeaderPointerDown}
        onDoubleClick={onHeaderDoubleClick}
        className={`flex h-11 shrink-0 items-center gap-1.5 border-b border-border/80 bg-panel/80 px-3 select-none ${
          draggable && !isExpanded ? 'cursor-grab active:cursor-grabbing' : ''
        }`}
      >
        {draggable && !isExpanded ? (
          <GripHorizontal size={13} className="shrink-0 text-muted-foreground/70" />
        ) : null}
        <span
          className={`size-2 shrink-0 rounded-full ${
            streaming
              ? 'animate-ping bg-brand shadow-[0_0_8px_var(--brand)]'
              : 'bg-status-online shadow-[0_0_8px_var(--status-online)]'
          }`}
        />
        <Face name={agentLabel} seed={agentId} className="size-5 shrink-0 text-[9px]" />
        <Select aria-label="切换对话对象"
        value={targetKey}
        onChange={(e) => {
          const picked = targetOptions.find((opt) => opt.key === e.target.value)
          if (picked) onSelectTarget(picked.agentId, picked.sessionId)
        }}
        className="h-7 min-w-0 flex-1 truncate rounded-md border border-border bg-background/85 px-2 text-xs font-medium text-foreground outline-none focus:border-brand/60">{targetOptions.map((opt) => (
          <option key={opt.key} value={opt.key}>
            {opt.label}
            {opt.badge ? ` (${opt.badge})` : ''}
          </option>
        ))}</Select>
        {modelLabel ? (
          <span className="hidden shrink-0 rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground sm:inline">
            {modelLabel}
          </span>
        ) : null}
        <button
          type="button"
          aria-label="刷新对话"
          title="刷新对话记录"
          onClick={() => void journalQuery.refetch()}
          className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
        >
          <RefreshCw size={12} className={journalQuery.isFetching ? 'animate-spin' : ''} />
        </button>
        {onToggleExpand ? (
          <button
            type="button"
            aria-label={isExpanded ? '切回悬浮窗' : '居中展开对话'}
            title={isExpanded ? '切回右下角悬浮窗' : '居中放大对话'}
            onClick={onToggleExpand}
            className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          >
            {isExpanded ? <Minimize2 size={12} /> : <Maximize2 size={12} />}
          </button>
        ) : null}
        <button
          type="button"
          aria-label="全屏打开对话"
          title="在消息页中全屏打开当前对话"
          onClick={() => onOpenFullChat(agentId, sessionId)}
          className="inline-flex h-6 shrink-0 items-center gap-1 rounded-md border border-border bg-background/80 px-2 text-[11px] text-muted-foreground transition-colors hover:border-brand/45 hover:text-foreground"
        >
          <ExternalLink size={11} />
          <span className="hidden xl:inline">全屏</span>
        </button>
        {onClose ? (
          <button
            type="button"
            aria-label="收起对话"
            title={variant === 'docked' ? '收起面板 (Ctrl+J)' : '收起至悬浮球 (Esc)'}
            onClick={onClose}
            className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-destructive/15 hover:text-destructive"
          >
            <X size={13} />
          </button>
        ) : null}
      </div>

      {headerExtra}

      {/* Scrollable Transcript */}
      <div
        ref={scrollRef}
        className="min-h-0 flex-1 space-y-2.5 overflow-y-auto px-3.5 py-3 text-xs"
      >
        {journalQuery.isLoading ? (
          <div className="flex h-36 items-center justify-center gap-2 text-muted-foreground">
            <Loader2 size={14} className="animate-spin text-brand" />
            <span>正在载入 {sessionLabel} 对话…</span>
          </div>
        ) : journalQuery.isError ? (
          <div className="flex h-32 flex-col items-center justify-center gap-2 text-center text-muted-foreground">
            <p className="text-destructive">加载历史失败：{journalQuery.error instanceof Error ? journalQuery.error.message : '未知错误'}</p>
            <button
              type="button"
              onClick={() => void journalQuery.refetch()}
              className="rounded-md border border-border px-2.5 py-1 text-[11px] hover:bg-accent"
            >
              重试
            </button>
          </div>
        ) : visibleEntries.length === 0 && !showOptimisticTurn ? (
          <div className="flex h-36 flex-col items-center justify-center gap-1.5 text-center text-muted-foreground">
            <Sparkles size={18} className="text-brand/70" />
            <p className="text-xs font-medium text-foreground/85">{agentLabel} · {sessionLabel}</p>
            <p className="text-[11px]">在此直接下达调度或诊断指令，下方快捷胶囊可一键填入上下文。</p>
          </div>
        ) : (
          visibleEntries.map((entry, idx) => {
            const key = entry.id || `${idx}`
            if (entry.kind === 'user') {
              const sysMeta = classifySystemInjectedMessage(entry.text)
              if (sysMeta) {
                const isOpen = Boolean(expandedSysIds[key])
                return (
                  <div key={key} className="flex justify-start">
                    <div className="max-w-[92%] rounded-xl border border-border/80 bg-muted/55 px-2.5 py-1.5 text-[11px]">
                      <div className="flex items-center gap-1.5">
                        <span className="shrink-0 rounded bg-background/80 px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground">
                          {sysMeta.badge}
                        </span>
                        <span className="min-w-0 flex-1 truncate text-muted-foreground">
                          {sysMeta.preview}
                        </span>
                        <button
                          type="button"
                          onClick={() => toggleSysCard(key)}
                          className="inline-flex shrink-0 items-center gap-0.5 text-[10.5px] text-brand hover:underline"
                        >
                          {isOpen ? <ChevronDown size={11} /> : <ChevronRight size={11} />}
                          <span>{isOpen ? '收起' : '详情'}</span>
                        </button>
                      </div>
                      {isOpen ? (
                        <div className="mt-1.5 border-t border-border/60 pt-1.5 text-[11px] text-foreground/85 whitespace-pre-wrap break-words">
                          {entry.text}
                        </div>
                      ) : null}
                    </div>
                  </div>
                )
              }

              const injectedPage = splitInjectedPageContext(entry.text)
              if (injectedPage) {
                const isOpen = Boolean(expandedSysIds[key])
                return (
                  <div key={key} className="flex flex-col items-end gap-1">
                    <div className="max-w-[88%] rounded-[14px] border border-user-bubble-border bg-user-bubble px-3 py-2 text-[12.5px] leading-relaxed text-foreground shadow-2xs">
                      <p className="whitespace-pre-wrap break-words">
                        {injectedPage.userQuestion}
                      </p>
                      <div className="mt-1.5 flex items-center justify-between gap-2 border-t border-border/40 pt-1 text-[10px] text-muted-foreground">
                        <span className="inline-flex min-w-0 items-center gap-1 truncate">
                          <MapPin size={9.5} className="shrink-0 text-violet-500" />
                          <span className="truncate">{injectedPage.pageTitle}</span>
                        </span>
                        <button
                          type="button"
                          onClick={() => toggleSysCard(key)}
                          className="inline-flex shrink-0 items-center gap-0.5 text-[10px] text-brand hover:underline"
                        >
                          {isOpen ? <ChevronDown size={10} /> : <ChevronRight size={10} />}
                          <span>{isOpen ? '收起上下文' : '页面上下文'}</span>
                        </button>
                      </div>
                      {isOpen ? (
                        <div className="mt-1.5 max-h-40 overflow-y-auto rounded bg-background/70 p-2 font-mono text-[10px] leading-4 text-foreground/80 whitespace-pre-wrap break-words">
                          {injectedPage.contextBlock}
                        </div>
                      ) : null}
                    </div>
                  </div>
                )
              }

              return (
                <div key={key} className="flex justify-end">
                  <div className="max-w-[85%] rounded-[14px] border border-user-bubble-border bg-user-bubble px-3 py-2 text-[12.5px] leading-relaxed text-foreground shadow-2xs whitespace-pre-wrap break-words">
                    {entry.text}
                  </div>
                </div>
              )
            }

            return (
              <div key={key} className="flex justify-start">
                <div className="min-w-0 max-w-[92%] rounded-xl border border-border/75 bg-card/85 px-3 py-2 text-[12.5px] text-foreground">
                  <ChatMarkdownBody text={entry.text} compact={true} />
                </div>
              </div>
            )
          })
        )}

        {showOptimisticTurn ? (
          <>
            <div className="flex justify-end">
              <div className="max-w-[85%] rounded-[14px] border border-user-bubble-border bg-user-bubble px-3 py-2 text-[12.5px] leading-relaxed text-foreground shadow-2xs whitespace-pre-wrap break-words">
                {pendingUserText}
              </div>
            </div>
            <div className="flex justify-start">
              <div className="min-w-0 max-w-[92%] rounded-xl border border-brand/35 bg-card/90 px-3 py-2 text-[12.5px] text-foreground">
                {streamAnswer ? (
                  <ChatMarkdownBody text={streamAnswer} compact={true} streaming={streaming} />
                ) : liveStatus ? (
                  <div className="flex items-center gap-2 text-[11.5px] text-brand">
                    <Loader2 size={12} className="animate-spin" />
                    <span>{liveStatus}</span>
                  </div>
                ) : null}
                {streamError ? (
                  <p className="mt-1 text-[11px] text-destructive">{streamError}</p>
                ) : null}
                {streamAnswer && liveStatus ? (
                  <div className="mt-1.5 flex items-center gap-1.5 text-[10.5px] text-brand">
                    <Loader2 size={11} className="animate-spin" />
                    <span>{liveStatus}</span>
                  </div>
                ) : null}
              </div>
            </div>
          </>
        ) : null}
      </div>

      {/* Quick Context Chips + Input Composer */}
      <div className="shrink-0 space-y-2 border-t border-border/80 bg-panel/65 px-3 py-2">
        <div className="flex flex-wrap items-center gap-1.5">
          {quickPrompts.map((prompt) => (
            <button
              key={prompt}
              type="button"
              onClick={() => {
                setDraft(prompt)
                textareaRef.current?.focus()
              }}
              className="inline-flex h-5 items-center rounded-full border border-border bg-background/80 px-2 text-[10.5px] text-muted-foreground transition-colors hover:border-brand/45 hover:text-foreground"
            >
              {prompt}
            </button>
          ))}
        </div>

        {attachments.length > 0 && (
          <div className="flex flex-wrap gap-1.5">
            {attachments.map((file, idx) => (
              <span
                key={`${file.path}-${idx}`}
                className="inline-flex max-w-[200px] items-center gap-1.5 rounded-lg border border-border bg-background/90 px-2 py-0.5 text-[11px] text-foreground"
              >
                {file.mime.startsWith('image/') && file.url ? (
                  <img src={file.url} alt={file.name} className="size-4 shrink-0 rounded object-cover" />
                ) : (
                  <Paperclip size={11} className="shrink-0 text-muted-foreground" />
                )}
                <span className="truncate">{file.name}</span>
                <button
                  type="button"
                  aria-label={`移除 ${file.name}`}
                  onClick={() => setAttachments((prev) => prev.filter((_, i) => i !== idx))}
                  className="rounded p-0.5 text-muted-foreground hover:bg-muted hover:text-foreground"
                >
                  <X size={10} />
                </button>
              </span>
            ))}
          </div>
        )}

        <div className="flex items-end gap-2">
          <textarea
            ref={textareaRef}
            rows={1}
            value={draft}
            disabled={uploading}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={handleKeyDown}
            onPaste={clipboardPaste.handlePaste}
            placeholder={composerPlaceholder || `给 ${agentLabel} 发指令（支持粘贴图片）…`}
            className="max-h-24 min-h-[34px] flex-1 resize-none rounded-xl border border-border bg-background/90 px-3 py-2 text-xs text-foreground placeholder:text-muted-foreground/75 outline-none focus:border-brand/60"
          />
          {voiceEnabled && (
            <button
              type="button"
              aria-label="语音对话"
              title={`与 ${agentLabel} 实时语音对话`}
              onClick={() => setVoiceCallOpen(true)}
              className="inline-flex h-[34px] w-[34px] shrink-0 items-center justify-center rounded-xl border border-border bg-background/90 text-muted-foreground transition-colors hover:border-emerald-600/45 hover:bg-emerald-600/10 hover:text-emerald-700 dark:hover:text-emerald-400"
            >
              <AudioLines size={15} strokeWidth={1.7} />
            </button>
          )}
          {streaming ? (
            <button
              type="button"
              aria-label="停止生成"
              onClick={handleStop}
              className="inline-flex h-[34px] shrink-0 items-center gap-1 rounded-xl border border-destructive/45 bg-destructive/15 px-3 text-xs font-medium text-destructive transition-colors hover:bg-destructive/25"
            >
              <Square size={12} />
              <span>停止</span>
            </button>
          ) : (
            <button
              type="button"
              aria-label="发送指令"
              disabled={uploading || (!draft.trim() && attachments.length === 0)}
              onClick={() => void handleSend()}
              className="inline-flex h-[34px] shrink-0 items-center gap-1 rounded-xl bg-primary px-3 text-xs font-medium text-primary-foreground transition-opacity hover:opacity-90 disabled:opacity-40"
            >
              {uploading ? <Loader2 size={13} className="animate-spin" /> : <SendHorizontal size={13} />}
              <span>发送</span>
            </button>
          )}
        </div>
      </div>
      <VoiceCallDialog
        open={voiceCallOpen}
        onOpenChange={setVoiceCallOpen}
        agentId={agentId}
        agentName={agentLabel}
        sessionId={sessionId}
        sessionTitle={sessionLabel}
        onTurnCompleted={() => {
          void qc.invalidateQueries({ queryKey: ['topology-chat-journal', agentId, sessionId] })
          void qc.invalidateQueries({ queryKey: ['timeline'] })
        }}
      />
    </section>
  )
}
