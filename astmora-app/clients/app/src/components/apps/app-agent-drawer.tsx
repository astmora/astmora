import { Select } from '@/components/ui/select'
import {
  Camera,
  Eye,
  FileText,
  Hand,
  Loader2,
  MessageSquare,
  Paperclip,
  RotateCcw,
  SendHorizontal,
  ShieldAlert,
  Sparkles,
  Square,
  X,
} from 'lucide-react'
import { useEffect, useRef, useState, type KeyboardEvent } from 'react'

import {
  attachmentLimitMessage,
  composeAttachmentMessage,
  listAgents,
  sendChat,
  stopChat,
  uploadChatFile,
  type Agent,
  type RunEvent,
  type UploadedChatFile,
} from '@/api'
import { ChatMarkdownBody } from '@/components/chat-markdown-body'
import { appendBrowserAgentQuery, APPS_BROWSER_AGENT_ID } from '@/lib/apps-cdp-browser'
import type { OpenWebAppTab } from '@/lib/apps-tabs-store'
import { splitValidAttachments } from '@/lib/clipboard-paste'
import { insertTextIntoInput, useClipboardFilePaste } from '@/lib/use-clipboard-file-paste'
import {
  formatBrowserContextPrompt,
  formatLeaseRemaining,
  readPreferredCollabAgentId,
  writePreferredCollabAgentId,
  type BrowserLeaseMode,
  type BrowserPageContext,
  type BrowserTabLease,
} from '@/lib/browser-collab'
import { apiUrl } from '@/server-base'

type DrawerTurn = {
  id: string
  question: string
  includedContext: boolean
  includedScreenshot: boolean
  answer: string
  statusText?: string
  toolBadges: string[]
  error?: string
  streaming?: boolean
}

const QUICK_PROMPTS = [
  '总结当前页面要点',
  '排查页面报错 / 异常',
  '提取页面关键数据成表格',
]

export function AppAgentDrawer({
  tab,
  inCdpMode,
  activeLease,
  onLeaseChange,
  onSwitchToCdp,
  onClose,
}: {
  tab: OpenWebAppTab
  inCdpMode: boolean
  activeLease: BrowserTabLease | null
  onLeaseChange: (lease: BrowserTabLease | null) => void
  onSwitchToCdp: () => void
  onClose: () => void
}) {
  const [agents, setAgents] = useState<Agent[]>([])
  const [loadingAgents, setLoadingAgents] = useState(true)
  const [selectedAgentId, setSelectedAgentId] = useState<string>(() => readPreferredCollabAgentId())
  const [sessionEpoch, setSessionEpoch] = useState<number>(() => Date.now())
  const [includeContext, setIncludeContext] = useState(true)
  const [includeScreenshot, setIncludeScreenshot] = useState(true)
  const [leaseBusy, setLeaseBusy] = useState(false)
  const [leaseError, setLeaseError] = useState('')
  const [draft, setDraft] = useState('')
  const [attachments, setAttachments] = useState<UploadedChatFile[]>([])
  const [uploading, setUploading] = useState(false)
  const [uploadError, setUploadError] = useState('')
  const [turns, setTurns] = useState<DrawerTurn[]>([])
  const [streaming, setStreaming] = useState(false)
  const [nowMs, setNowMs] = useState(() => Date.now())

  const abortRef = useRef<AbortController | null>(null)
  const scrollRef = useRef<HTMLDivElement | null>(null)
  const textareaRef = useRef<HTMLTextAreaElement | null>(null)

  useEffect(() => {
    let cancelled = false
    setLoadingAgents(true)
    void listAgents()
      .then((list) => {
        if (cancelled) return
        setAgents(list)
        setSelectedAgentId((prev) => {
          if (prev && list.some((a) => a.id === prev)) return prev
          const preferred = list.find((a) => a.id === 'hub') ?? list[0]
          const next = preferred?.id ?? ''
          if (next) writePreferredCollabAgentId(next)
          return next
        })
      })
      .catch(() => {})
      .finally(() => {
        if (!cancelled) setLoadingAgents(false)
      })
    return () => {
      cancelled = true
    }
  }, [])

  useEffect(() => {
    if (!activeLease) return
    setNowMs(Date.now())
    const id = window.setInterval(() => setNowMs(Date.now()), 1000)
    return () => window.clearInterval(id)
  }, [activeLease])

  useEffect(() => {
    const node = scrollRef.current
    if (!node) return
    node.scrollTop = node.scrollHeight
  }, [turns])

  useEffect(() => {
    return () => {
      abortRef.current?.abort()
    }
  }, [])

  const effectiveLeaseForSelected =
    activeLease && activeLease.grantee_agent_id === selectedAgentId ? activeLease.mode : null

  const handleSelectAgent = (nextId: string) => {
    setSelectedAgentId(nextId)
    writePreferredCollabAgentId(nextId)
    setLeaseError('')
  }

  const handleResetChat = () => {
    abortRef.current?.abort()
    abortRef.current = null
    setStreaming(false)
    setTurns([])
    setSessionEpoch(Date.now())
  }

  const handleSetLeaseMode = async (mode: 'none' | BrowserLeaseMode) => {
    if (!inCdpMode || leaseBusy) return
    setLeaseError('')
    setLeaseBusy(true)
    try {
      if (mode === 'none') {
        if (activeLease) {
          await fetch(apiUrl(`/api/browser/leases/${encodeURIComponent(activeLease.lease_id)}`), {
            method: 'DELETE',
          })
          onLeaseChange(null)
        }
        return
      }
      if (!selectedAgentId) {
        setLeaseError('请先选择目标 Agent')
        return
      }
      const res = await fetch(apiUrl('/api/browser/leases'), {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({
          grantee_agent_id: selectedAgentId,
          source_profile: APPS_BROWSER_AGENT_ID,
          target_tab_id: tab.cdpTabId ?? null,
          mode,
          ttl_secs: 600,
          require_high_risk_approval: true,
          tab_title: tab.title,
          tab_url: tab.url,
        }),
      })
      const data = (await res.json()) as { ok?: boolean; lease?: BrowserTabLease; error?: string; message?: string }
      if (!res.ok || !data.ok || !data.lease) {
        throw new Error(data.message || data.error || '授权失败')
      }
      onLeaseChange(data.lease)
    } catch (err) {
      setLeaseError(err instanceof Error ? err.message : '授权变更失败')
    } finally {
      setLeaseBusy(false)
    }
  }

  const handleUploadFiles = async (fileList: FileList | File[]) => {
    if (uploading || streaming) return
    const { valid, error: limitErr } = splitValidAttachments(fileList, attachmentLimitMessage)
    if (valid.length === 0) {
      if (limitErr) setUploadError(limitErr)
      return
    }
    setUploading(true)
    setUploadError(limitErr)
    try {
      const uploaded: UploadedChatFile[] = []
      for (const file of valid) uploaded.push(await uploadChatFile(file))
      setAttachments((prev) => [...prev, ...uploaded])
    } catch (err) {
      setUploadError(err instanceof Error ? err.message : '附件上传失败')
    } finally {
      setUploading(false)
    }
  }

  const clipboardPaste = useClipboardFilePaste({
    enabled: !uploading && !streaming && Boolean(selectedAgentId),
    onFiles: (files) => void handleUploadFiles(files),
    onError: (msg) => setUploadError(msg),
    onRestoreText: (text) => insertTextIntoInput(textareaRef.current, text, setDraft),
  })

  const handleSend = async (overrideText?: string) => {
    const rawQuestion = (overrideText ?? draft).trim()
    const question =
      overrideText !== undefined ? rawQuestion : composeAttachmentMessage(rawQuestion, attachments)
    if (!question || streaming || uploading || !selectedAgentId) return
    if (!overrideText) {
      setDraft('')
      setAttachments([])
      setUploadError('')
    }

    const turnId = `turn-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`
    const wantContext = inCdpMode && (includeContext || includeScreenshot)
    const wantShot = inCdpMode && includeScreenshot
    const sessionId = `apps-collab-${tab.tabId}-${sessionEpoch}`

    setTurns((prev) => [
      ...prev,
      {
        id: turnId,
        question,
        includedContext: wantContext,
        includedScreenshot: wantShot,
        answer: '',
        statusText: wantContext ? '正在采集页面上下文…' : '正在发送给 Agent…',
        toolBadges: [],
        streaming: true,
      },
    ])
    setStreaming(true)

    const controller = new AbortController()
    abortRef.current = controller

    const patchTurn = (updater: (cur: DrawerTurn) => DrawerTurn) => {
      setTurns((prev) => prev.map((t) => (t.id === turnId ? updater(t) : t)))
    }

    try {
      let pageCtx: BrowserPageContext | null = null
      if (wantContext) {
        try {
          const ctxRes = await fetch(apiUrl(appendBrowserAgentQuery('/api/browser/context')), {
            method: 'POST',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({
              tab_id: tab.cdpTabId ?? null,
              include_screenshot: wantShot,
            }),
            signal: controller.signal,
          })
          if (ctxRes.ok) {
            pageCtx = (await ctxRes.json()) as BrowserPageContext
          }
        } catch {
          // Proceed cleanly with text prompt if context fetch is aborted or unavailable
        }
      }

      const fullPrompt = formatBrowserContextPrompt({
        question,
        context: includeContext ? pageCtx : pageCtx ? { ...pageCtx, text: '', selection: '', snapshot: null } : null,
        leaseMode: effectiveLeaseForSelected,
        includeErrors: includeContext,
      })

      const images =
        wantShot && pageCtx?.screenshot?.data_base64
          ? [{ mime_type: pageCtx.screenshot.mime_type || 'image/png', data_base64: pageCtx.screenshot.data_base64 }]
          : undefined

      patchTurn((t) => ({
        ...t,
        includedContext: Boolean(pageCtx) && includeContext,
        includedScreenshot: Boolean(images && images.length > 0),
        statusText: 'Agent 思考中…',
      }))

      await sendChat(
        selectedAgentId,
        fullPrompt,
        sessionId,
        (event: RunEvent) => {
          if (event.event === 'thinking') {
            patchTurn((t) => ({ ...t, statusText: '正在思考…' }))
          } else if (event.event === 'tools_started') {
            const toolName = event.calls?.[0]?.name || 'tool'
            patchTurn((t) => ({
              ...t,
              statusText: `调用 ${toolName}…`,
              toolBadges: t.toolBadges.includes(toolName) ? t.toolBadges : [...t.toolBadges, toolName],
            }))
          } else if (event.event === 'tool_finished') {
            patchTurn((t) => ({ ...t, statusText: '工具完成，整理回答…' }))
          } else if (event.event === 'answer_delta') {
            const delta = event.text || ''
            patchTurn((t) => ({
              ...t,
              statusText: '',
              answer: t.answer + delta,
            }))
          } else if (event.event === 'finished') {
            patchTurn((t) => ({
              ...t,
              statusText: '',
              answer: t.answer.trim() ? t.answer : event.content || t.answer,
              streaming: false,
            }))
          } else if (event.event === 'error') {
            patchTurn((t) => ({
              ...t,
              statusText: '',
              error: event.message || '执行出错',
              streaming: false,
            }))
          }
        },
        controller.signal,
        false,
        false,
        images,
      )

      patchTurn((t) => ({ ...t, streaming: false, statusText: '' }))
    } catch (err) {
      if (controller.signal.aborted) {
        patchTurn((t) => ({ ...t, streaming: false, statusText: '' }))
      } else {
        patchTurn((t) => ({
          ...t,
          streaming: false,
          statusText: '',
          error: err instanceof Error ? err.message : '发送失败',
        }))
      }
    } finally {
      if (abortRef.current === controller) {
        abortRef.current = null
      }
      setStreaming(false)
    }
  }

  const handleStop = () => {
    const sid = `apps-collab-${tab.tabId}-${sessionEpoch}`
    abortRef.current?.abort()
    abortRef.current = null
    setStreaming(false)
    setTurns((prev) => prev.map((t) => (t.streaming ? { ...t, streaming: false, statusText: '' } : t)))
    if (selectedAgentId) {
      void stopChat(selectedAgentId, sid).catch(() => {})
    }
  }

  const handleComposerKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    clipboardPaste.handleKeyDown(e)
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault()
      void handleSend()
    }
  }

  return (
    <aside
      aria-label="应用页 Agent 协作抽屉"
      className="flex h-full min-h-0 w-[370px] shrink-0 flex-col border-l border-border bg-card/95 backdrop-blur-sm sm:w-[410px]"
    >
      {/* Header */}
      <div className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-border px-3">
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <Sparkles size={15} className="shrink-0 text-violet-500" />
          <span className="shrink-0 text-[12.5px] font-semibold text-foreground">问 Agent</span>
          <Select aria-label="选择协作 Agent"
          value={selectedAgentId}
          disabled={loadingAgents || streaming}
          onChange={(e) => handleSelectAgent(e.target.value)}
          className="h-7 min-w-0 flex-1 rounded-md border border-border bg-background px-2 text-[12px] text-foreground outline-none focus:border-primary">{loadingAgents && <option value="">加载 Agent…</option>}
          {agents.map((a) => (
            <option key={a.id} value={a.id}>
              {a.nickname || a.name || a.id}
            </option>
          ))}</Select>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          <button
            type="button"
            onClick={handleResetChat}
            title="新建独立会话"
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          >
            <RotateCcw size={13} />
          </button>
          <button
            type="button"
            onClick={onClose}
            title="收起协作抽屉"
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          >
            <X size={14} />
          </button>
        </div>
      </div>

      {/* Mode & Tab Lease controls */}
      <div className="shrink-0 space-y-2 border-b border-border/80 bg-muted/30 px-3 py-2.5 text-[11.5px]">
        {!inCdpMode ? (
          <div className="flex items-center justify-between gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-2.5 py-2 text-amber-700 dark:text-amber-300">
            <div className="flex min-w-0 items-center gap-1.5">
              <ShieldAlert size={14} className="shrink-0" />
              <span className="truncate">需先切换「托管内核」以读屏或借用登录态</span>
            </div>
            <button
              type="button"
              onClick={onSwitchToCdp}
              className="shrink-0 rounded-md bg-primary px-2 py-1 text-[11px] font-medium text-primary-foreground hover:bg-primary/90"
            >
              切到托管内核
            </button>
          </div>
        ) : (
          <>
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                onClick={() => setIncludeContext((v) => !v)}
                className={`inline-flex items-center gap-1 rounded-md border px-2 py-1 text-[11px] transition-colors ${
                  includeContext
                    ? 'border-primary/40 bg-primary/10 font-medium text-primary'
                    : 'border-border bg-background/70 text-muted-foreground hover:text-foreground'
                }`}
              >
                <FileText size={12} />
                附带正文与报错
              </button>
              <button
                type="button"
                onClick={() => setIncludeScreenshot((v) => !v)}
                className={`inline-flex items-center gap-1 rounded-md border px-2 py-1 text-[11px] transition-colors ${
                  includeScreenshot
                    ? 'border-primary/40 bg-primary/10 font-medium text-primary'
                    : 'border-border bg-background/70 text-muted-foreground hover:text-foreground'
                }`}
              >
                <Camera size={12} />
                附带截图
              </button>
            </div>

            <div className="space-y-1">
              <div className="flex items-center justify-between text-[11px] text-muted-foreground">
                <span>登录态借用授权（{tab.title || '当前页'}）</span>
                {activeLease && (
                  <span className="font-mono text-[10.5px] text-violet-500">
                    {formatLeaseRemaining(activeLease.expires_at_ms, nowMs)}
                  </span>
                )}
              </div>
              <div className="grid grid-cols-3 gap-1 rounded-lg border border-border/80 bg-background/80 p-0.5">
                <button
                  type="button"
                  disabled={leaseBusy}
                  onClick={() => void handleSetLeaseMode('none')}
                  className={`inline-flex items-center justify-center gap-1 rounded-md px-1.5 py-1 text-[11px] transition-colors ${
                    !activeLease
                      ? 'bg-accent font-medium text-foreground'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  <MessageSquare size={11} />
                  仅提问
                </button>
                <button
                  type="button"
                  disabled={leaseBusy}
                  onClick={() => void handleSetLeaseMode('read_only')}
                  className={`inline-flex items-center justify-center gap-1 rounded-md px-1.5 py-1 text-[11px] transition-colors ${
                    effectiveLeaseForSelected === 'read_only'
                      ? 'bg-violet-500/15 font-medium text-violet-500'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  <Eye size={11} />
                  只读读屏
                </button>
                <button
                  type="button"
                  disabled={leaseBusy}
                  onClick={() => void handleSetLeaseMode('interactive')}
                  className={`inline-flex items-center justify-center gap-1 rounded-md px-1.5 py-1 text-[11px] transition-colors ${
                    effectiveLeaseForSelected === 'interactive'
                      ? 'bg-violet-600 font-medium text-white'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  <Hand size={11} />
                  允许操作
                </button>
              </div>
              {leaseError && <p className="text-[11px] text-destructive">{leaseError}</p>}
            </div>
          </>
        )}
      </div>

      {/* Messages area */}
      <div ref={scrollRef} className="min-h-0 flex-1 space-y-3 overflow-y-auto px-3 py-3">
        {turns.length === 0 ? (
          <div className="flex h-full flex-col justify-center gap-3 text-center">
            <div className="mx-auto flex size-10 items-center justify-center rounded-full bg-violet-500/10 text-violet-500">
              <Sparkles size={18} />
            </div>
            <div className="space-y-1 px-2">
              <p className="text-[13px] font-medium text-foreground">
                基于「{tab.title || '当前应用'}」直接向 Agent 提问
              </p>
              <p className="text-[11.5px] leading-relaxed text-muted-foreground">
                会自动附带渲染后正文、Console/Network 报错与页面截图；开启「允许操作」后还能让 Agent 复用当前已登录状态替你操作（高危按钮自动弹窗确认）。
              </p>
            </div>
            <div className="flex flex-wrap justify-center gap-1.5 pt-1">
              {QUICK_PROMPTS.map((qp) => (
                <button
                  key={qp}
                  type="button"
                  onClick={() => void handleSend(qp)}
                  className="rounded-full border border-border bg-background/80 px-2.5 py-1 text-[11.5px] text-foreground transition-colors hover:border-violet-500/40 hover:bg-violet-500/10"
                >
                  {qp}
                </button>
              ))}
            </div>
          </div>
        ) : (
          turns.map((turn) => (
            <div key={turn.id} className="space-y-2">
              {/* User bubble */}
              <div className="flex flex-col items-end gap-1">
                <div className="max-w-[90%] rounded-2xl rounded-tr-sm bg-primary px-3 py-2 text-[12.5px] leading-relaxed text-primary-foreground">
                  <p className="whitespace-pre-wrap [overflow-wrap:anywhere]">{turn.question}</p>
                </div>
                {(turn.includedContext || turn.includedScreenshot) && (
                  <span className="text-[10px] text-muted-foreground">
                    已附带页面上下文{turn.includedScreenshot ? ' · 含截图' : ''}
                  </span>
                )}
              </div>

              {/* Assistant bubble */}
              <div className="rounded-2xl rounded-tl-sm border border-border/80 bg-background/90 px-3 py-2.5 text-[12.5px] text-foreground">
                {turn.toolBadges.length > 0 && (
                  <div className="mb-1.5 flex flex-wrap gap-1">
                    {turn.toolBadges.map((tool) => (
                      <span
                        key={tool}
                        className="rounded bg-violet-500/10 px-1.5 py-0.5 font-mono text-[10px] text-violet-500"
                      >
                        {tool}
                      </span>
                    ))}
                  </div>
                )}

                {turn.answer ? (
                  <ChatMarkdownBody text={turn.answer} compact streaming={Boolean(turn.streaming)} />
                ) : turn.error ? null : (
                  <div className="flex items-center gap-1.5 text-[12px] text-muted-foreground">
                    <Loader2 size={13} className="animate-spin text-violet-500" />
                    <span>{turn.statusText || '正在处理…'}</span>
                  </div>
                )}

                {turn.streaming && turn.answer && turn.statusText && (
                  <div className="mt-1.5 flex items-center gap-1.5 text-[11px] text-muted-foreground">
                    <Loader2 size={12} className="animate-spin text-violet-500" />
                    <span>{turn.statusText}</span>
                  </div>
                )}

                {turn.error && (
                  <p className="mt-1 text-[12px] text-destructive">{turn.error}</p>
                )}
              </div>
            </div>
          ))
        )}
      </div>

      {/* Composer */}
      <div className="shrink-0 space-y-1.5 border-t border-border bg-background/85 p-2.5">
        {uploadError && <p className="px-1 text-[11px] text-destructive">{uploadError}</p>}
        {attachments.length > 0 && (
          <div className="flex flex-wrap gap-1.5">
            {attachments.map((file, idx) => (
              <span
                key={`${file.path}-${idx}`}
                className="inline-flex max-w-[180px] items-center gap-1.5 rounded-lg border border-border bg-card px-2 py-0.5 text-[11px] text-foreground"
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
        <div className="flex items-end gap-2 rounded-xl border border-border bg-card px-2.5 py-1.5 focus-within:border-primary/60">
          <textarea
            ref={textareaRef}
            value={draft}
            disabled={uploading}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={handleComposerKeyDown}
            onPaste={clipboardPaste.handlePaste}
            rows={2}
            placeholder="就当前页面向 Agent 提问，或粘贴图片/下达指令… (Enter 发送)"
            className="max-h-28 min-h-[40px] flex-1 resize-none bg-transparent py-1 text-[12.5px] leading-relaxed text-foreground outline-none placeholder:text-muted-foreground"
          />
          {streaming ? (
            <button
              type="button"
              onClick={handleStop}
              title="停止生成"
              className="mb-0.5 inline-flex size-8 shrink-0 items-center justify-center rounded-lg bg-destructive text-destructive-foreground hover:bg-destructive/90"
            >
              <Square size={13} />
            </button>
          ) : (
            <button
              type="button"
              disabled={uploading || (!draft.trim() && attachments.length === 0) || !selectedAgentId}
              onClick={() => void handleSend()}
              title="发送"
              className="mb-0.5 inline-flex size-8 shrink-0 items-center justify-center rounded-lg bg-primary text-primary-foreground transition-colors hover:bg-primary/90 disabled:opacity-40"
            >
              {uploading ? <Loader2 size={14} className="animate-spin" /> : <SendHorizontal size={14} />}
            </button>
          )}
        </div>
      </div>
    </aside>
  )
}
