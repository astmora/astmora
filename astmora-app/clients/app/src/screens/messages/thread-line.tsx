import {
  memo,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react'
import { Check, ChevronDown, Copy, GitBranch, Sparkles, Split } from 'lucide-react'
import { ChatMarkdownBody } from '@/components/chat-markdown-body'
import { copyTextToClipboard } from '@/components/markdown-code'
import { AiLoadingState } from '@/components/ui/ai-primitives'
import { classifySystemInjectedMessage, parseSystemHandoverCard } from '@/lib/chat-chrome'
import { extractQuickDirectives, type QuickDirective } from '@/lib/quick-directives'
import { formatUsageSummary, type TokenUsage } from '@/lib/runtime-stream'
import { hapticSuccess } from '../../interaction'
import type { Step } from '../../lib/resumed-run'
import { ChatActionReplyContext, ChatFileLinkContext } from './contexts'
import { InlineTurnProcess, TurnChangedFilesCard } from './process-timeline'
import {
  compactionBadgeLabel,
  durationLabel,
  EMPTY_STEPS,
  endedLabel,
  stampBetween,
  type Line,
} from './turn-utils'

export function DividerReceiptPanel({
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

export function CompactionDivider({ text }: { text: string }) {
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

export function InternalWakeDivider({ label, text }: { label: string; text: string }) {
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

export function QuickDirectiveBar({
  directives,
  onTrigger,
}: {
  directives: readonly QuickDirective[]
  onTrigger?: (directive: QuickDirective) => void
}) {
  const [chosenId, setChosenId] = useState('')
  const sig = directives.map((d) => d.id).join('|')

  useEffect(() => {
    setChosenId('')
  }, [sig])

  if (directives.length === 0 || !onTrigger) return null

  return (
    <div
      role="group"
      aria-label="快捷批示"
      className="mt-2 flex flex-wrap items-center gap-1.5"
    >
      {directives.map((item) => {
        const picked = chosenId === item.id
        const disabled = Boolean(chosenId) && item.kind === 'reply'
        return (
          <button
            key={item.id}
            type="button"
            disabled={disabled}
            onClick={() => {
              if (item.kind === 'reply') setChosenId(item.id)
              onTrigger(item)
            }}
            className={`inline-flex h-7 items-center gap-1.5 rounded-full border px-3 text-[12px] font-medium transition-all disabled:opacity-45 ${
              picked
                ? 'border-brand/40 bg-brand/15 text-brand dark:text-brand-bright'
                : item.tone === 'primary'
                  ? 'border-brand/30 bg-brand/[0.09] text-brand hover:bg-brand/16 dark:border-brand-bright/25 dark:bg-brand/14 dark:text-brand-bright'
                  : 'border-border/80 bg-card/75 text-foreground/85 hover:border-border-accent hover:bg-accent hover:text-foreground'
            }`}
          >
            {picked ? (
              <Check size={12} strokeWidth={2} className="shrink-0" />
            ) : item.kind === 'open-changes' ? (
              <GitBranch size={12} strokeWidth={1.75} className="shrink-0" />
            ) : item.tone === 'primary' ? (
              <Sparkles size={11.5} strokeWidth={1.8} className="shrink-0" />
            ) : null}
            <span>{picked ? `已批示：${item.label}` : item.label}</span>
          </button>
        )
      })}
    </div>
  )
}

export const ThreadLine = memo(function ThreadLine({
  line,
  previous,
  steps = EMPTY_STEPS,
  isLastAssistant = false,
  onQuickDirective,
  onFork,
}: {
  line: Line
  previous?: Line
  steps?: Step[]
  isLastAssistant?: boolean
  onQuickDirective?: (directive: QuickDirective) => void
  onFork?: (id: string) => void
}) {
  const stamp = stampBetween(previous, line)
  const hideFooterDuration = steps.length > 0 && Boolean(durationLabel(line.startedAt, line.at))
  const quickDirectives = useMemo(
    () => (isLastAssistant && line.side === 'theirs' ? extractQuickDirectives(line.text) : []),
    [isLastAssistant, line.side, line.text],
  )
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
                {quickDirectives.length > 0 ? (
                  <QuickDirectiveBar
                    directives={quickDirectives}
                    onTrigger={onQuickDirective}
                  />
                ) : null}
                <TurnFooter
                  text={line.text}
                  at={line.at}
                  startedAt={line.startedAt}
                  hideDuration={hideFooterDuration}
                  hasTopStamp={Boolean(stamp)}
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

export function ReplyingStatus({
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

export const USER_PREVIEW_THRESHOLD = 260

export function Bubble({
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
    <div className="group/turn flex min-w-0 w-full flex-col items-start">
      {header}
      <div className="w-full max-w-full py-1 text-[15px] leading-[1.68] text-foreground">
        <MessageBody text={text} mine={false} streaming={streaming} />
      </div>
      {footer}
    </div>
  )
}

export function MineBubble({ text, source }: { text: string; source?: string }) {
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
    const card = parseSystemHandoverCard(systemMeta)
    const statusDotClass =
      card.status === 'done'
        ? 'bg-emerald-500'
        : card.status === 'failed'
          ? 'bg-destructive'
          : card.status === 'running'
            ? 'bg-status-running animate-pulse'
            : 'bg-muted-foreground/60'
    const statusToneClass =
      card.status === 'done'
        ? 'text-emerald-600 dark:text-emerald-400'
        : card.status === 'failed'
          ? 'text-destructive'
          : card.status === 'running'
            ? 'text-status-running'
            : 'text-muted-foreground'
    return (
      <div className="flex min-w-0 w-full justify-start">
        <div className="w-full max-w-[min(100%,46rem)] rounded-xl border border-border/65 bg-card/55 px-3 py-2 text-xs shadow-[inset_0_1px_0_rgba(255,255,255,0.03)]">
          <div className="flex items-center gap-2">
            <span className={`size-1.5 shrink-0 rounded-full ${statusDotClass}`} aria-hidden />
            {card.actor ? (
              <span className="shrink-0 font-medium text-foreground/90">{card.actor}</span>
            ) : null}
            <span
              className={`shrink-0 rounded-md bg-muted/75 px-1.5 py-0.5 text-[10.5px] font-medium ${statusToneClass}`}
            >
              {card.statusLabel}
            </span>
            <span className="min-w-0 flex-1 truncate text-muted-foreground" title={card.title}>
              {card.title}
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

export function TurnFooter({
  text,
  at,
  startedAt,
  hideDuration = false,
  hasTopStamp = false,
  onFork,
}: {
  text: string
  at: string
  startedAt: string
  hideDuration?: boolean
  hasTopStamp?: boolean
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
      : duration || (hasTopStamp ? '' : ended)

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
    <div
      ref={rootRef}
      className="mt-1 flex items-center gap-0.5 text-muted-foreground opacity-55 transition-opacity duration-150 group-hover/turn:opacity-100 focus-within:opacity-100"
    >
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


export const MessageBody = memo(function MessageBody({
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

