import { memo, useContext, useEffect, useMemo, useRef, useState } from 'react'
import {
  AlarmClock,
  AlertTriangle,
  ArrowRight,
  ArrowUpRight,
  Brain,
  Check,
  ChevronDown,
  Copy,
  CornerDownRight,
  Eye,
  FileDiff,
  FilePenLine,
  Globe,
  Loader2,
  Search,
  Sparkles,
  Terminal,
  Wrench,
} from 'lucide-react'
import { CodeBlock, DiffBlock, ExecutionReceipt } from '@/components/diff-view'
import { copyTextToClipboard } from '@/components/markdown-code'
import { formatElapsed, PixelWaveLoader, ShimmerText } from '@/components/ui/ai-primitives'
import { extractTurnChangedFiles } from '@/lib/diff-view'
import {
  buildProcessTimelineBlocks,
  formatTimelineStepVerb,
  parseActivityCommand,
  summarizeTurnSteps,
  type StepKind,
} from '@/lib/process-step'
import { formatUsageSummary, type TokenUsage } from '@/lib/runtime-stream'
import { hapticSuccess } from '../../interaction'
import { isThinkingTitle, joinReceipt, type Step } from '../../lib/resumed-run'
import { ChatFileLinkContext } from './contexts'
import {
  durationLabel,
  EMPTY_STEPS,
  executionStamp,
  hasExpandableStepBody,
  shellLines,
} from './turn-utils'

export const TimelineThinkingBlock = memo(function TimelineThinkingBlock({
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

export const ProcessTimelineTree = memo(function ProcessTimelineTree({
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

export const InlineTurnProcess = memo(function InlineTurnProcess({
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

export const TurnChangedFilesCard = memo(function TurnChangedFilesCard({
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

export const InlineLiveProcess = memo(function InlineLiveProcess({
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


export const ActivityRow = memo(function ActivityRow({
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

export function stepKindIcon(kind: StepKind) {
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

export function ActivityCommand({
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

