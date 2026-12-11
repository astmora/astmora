import { Check, Copy, Folder } from 'lucide-react'
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'

import { copyTextToClipboard } from '@/components/markdown-code'
import { diffLineCode, receiptPieces, type DiffLine, type DiffSegment } from '@/lib/diff-view'
import { highlightCode, type HighlightStyle, type HighlightToken } from '@/lib/highlight'

const COLOR: Record<HighlightStyle, string> = {
  keyword: 'var(--hl-keyword)',
  comment: 'var(--hl-comment)',
  string: 'var(--hl-string)',
  number: 'var(--hl-number)',
  literal: 'var(--hl-literal)',
  function: 'var(--hl-function)',
  definition: 'var(--hl-definition)',
  class: 'var(--hl-class)',
  type: 'var(--hl-type)',
  property: 'var(--hl-property)',
  variable: 'var(--hl-variable)',
  operator: 'var(--hl-operator)',
  punctuation: 'var(--hl-punctuation)',
  regexp: 'var(--hl-regexp)',
  escape: 'var(--hl-escape)',
}

function Tokens({ tokens }: { tokens: HighlightToken[] }) {
  return (
    <>
      {tokens.map((token, index) =>
        token.style ? (
          <span key={index} style={{ color: COLOR[token.style] }}>
            {token.text}
          </span>
        ) : (
          <span key={index}>{token.text}</span>
        ),
      )}
    </>
  )
}

export function HighlightedText({ text, language }: { text: string; language: string }) {
  const tokens = useMemo(() => highlightCode(text, language)[0] ?? [], [text, language])
  if (tokens.length === 0) return <>{text}</>
  return <Tokens tokens={tokens} />
}

function shortenCwd(cwd: string): string {
  return cwd.replace(/^\/(?:home|Users)\/[^/]+/, '~')
}

function CopyMiniButton({ text, label }: { text: string; label: string }) {
  const [copied, setCopied] = useState(false)

  useEffect(() => {
    if (!copied) return
    const timer = window.setTimeout(() => setCopied(false), 1200)
    return () => window.clearTimeout(timer)
  }, [copied])

  if (!text) return null

  return (
    <button
      type="button"
      title={`复制${label}`}
      aria-label={`复制${label}`}
      onClick={(event) => {
        event.stopPropagation()
        void copyTextToClipboard(text).then((ok) => {
          if (ok) setCopied(true)
        })
      }}
      className="inline-flex size-5 items-center justify-center rounded text-muted-foreground/75 transition-colors hover:bg-accent hover:text-foreground"
    >
      {copied ? <Check size={11} className="text-status-online" /> : <Copy size={11} />}
    </button>
  )
}

function Segments({ segments, type }: { segments: DiffSegment[]; type: 'add' | 'remove' }) {
  const changed = type === 'add' ? 'bg-[rgba(46,160,67,0.40)]' : 'bg-[rgba(248,81,73,0.35)]'
  return segments.map((segment, index) => (
    <span key={index} className={segment.changed ? changed : undefined}>
      {segment.text}
    </span>
  ))
}

function DiffRow({ line }: { line: DiffLine }) {
  if (line.type === 'header') {
    return <div className="bg-muted/70 px-2.5 whitespace-pre text-muted-foreground">{line.content || ' '}</div>
  }
  const bg =
    line.type === 'add' ? 'bg-[rgba(46,160,67,0.15)]' : line.type === 'remove' ? 'bg-[rgba(248,81,73,0.10)]' : ''
  const gutter =
    line.type === 'add'
      ? 'text-[#1a7f37] dark:text-[#7ee787]'
      : line.type === 'remove'
        ? 'text-[#cf222e] dark:text-[#ffa198]'
        : 'text-transparent'
  const mark = line.type === 'add' ? '+' : line.type === 'remove' ? '-' : ' '
  const code = diffLineCode(line)
  return (
    <div className={`flex w-max min-w-full ${bg}`}>
      <span className={`w-5 shrink-0 select-none text-center ${gutter}`}>{mark}</span>
      <span className="whitespace-pre pe-3">
        {line.tokens ? (
          <Tokens tokens={line.tokens.length > 0 ? line.tokens : [{ text: ' ', style: null }]} />
        ) : line.segments && (line.type === 'add' || line.type === 'remove') ? (
          <Segments segments={line.segments} type={line.type} />
        ) : (
          code || ' '
        )}
      </span>
    </div>
  )
}

export function DiffBlock({
  path,
  lines,
  frameless = false,
}: {
  path: string
  lines: DiffLine[]
  frameless?: boolean
}) {
  let add = 0
  let remove = 0
  for (const line of lines) {
    if (line.type === 'add') add += 1
    else if (line.type === 'remove') remove += 1
  }
  return (
    <div
      className={
        frameless
          ? 'font-mono text-[11.5px] leading-[1.55]'
          : 'overflow-hidden rounded-xl border border-border/80 bg-panel/75 font-mono text-[11.5px] leading-[1.55] shadow-2xs'
      }
    >
      {!frameless || path ? (
        <div
          className={
            frameless
              ? 'mb-1 flex items-center gap-2 border-b border-border/50 pb-1 text-[11px]'
              : 'flex items-center gap-2 border-b border-border/70 bg-muted/40 px-3 py-1.5 text-[11px]'
          }
        >
          <span className="min-w-0 flex-1 truncate text-foreground/85">{path || 'diff'}</span>
          {add > 0 ? <span className="text-[#1a7f37] dark:text-[#7ee787] tabular-nums">+{add}</span> : null}
          {remove > 0 ? <span className="text-[#cf222e] dark:text-[#ffa198] tabular-nums">-{remove}</span> : null}
        </div>
      ) : null}
      <div className={frameless ? 'overflow-x-auto' : 'overflow-x-auto py-1'}>
        {lines.map((line, index) => (
          <DiffRow key={index} line={line} />
        ))}
      </div>
    </div>
  )
}

export function CodeBlock({
  path,
  language,
  code,
  hidden,
  frameless = false,
}: {
  path: string
  language: string
  code: string
  hidden: number
  frameless?: boolean
}) {
  const lines = useMemo(() => highlightCode(code, language || null), [code, language])
  return (
    <div
      className={
        frameless
          ? 'font-mono text-[11.5px] leading-[1.55]'
          : 'overflow-hidden rounded-xl border border-border/80 bg-panel/75 font-mono text-[11.5px] leading-[1.55] shadow-2xs'
      }
    >
      {!frameless || path ? (
        <div
          className={
            frameless
              ? 'mb-1 flex items-center justify-between gap-2 border-b border-border/50 pb-1 text-[11px] text-muted-foreground'
              : 'flex items-center justify-between gap-2 border-b border-border/70 bg-muted/40 px-3 py-1.5 text-[11px] text-muted-foreground'
          }
        >
          <span className="min-w-0 truncate font-sans text-[11px] font-medium text-foreground/80">
            {path || language || 'code'}
          </span>
          <CopyMiniButton text={code} label="代码" />
        </div>
      ) : null}
      <div className={frameless ? 'overflow-x-auto' : 'overflow-x-auto py-1.5'}>
        {lines.map((tokens, index) => (
          <div key={index} className={frameless ? 'w-max min-w-full whitespace-pre' : 'w-max min-w-full whitespace-pre px-3'}>
            <Tokens tokens={tokens.length > 0 ? tokens : [{ text: ' ', style: null }]} />
          </div>
        ))}
      </div>
      {hidden > 0 ? (
        <div
          className={
            frameless
              ? 'mt-1 border-t border-border/45 pt-1 text-[10.5px] text-muted-foreground'
              : 'border-t border-border/50 px-3 py-1 text-[10.5px] text-muted-foreground'
          }
        >
          … 已省略其余 {hidden} 行
        </div>
      ) : null}
    </div>
  )
}

const MAX_OUTPUT_CHARS_COLLAPSED = 8_000
const MAX_OUTPUT_LINES_COLLAPSED = 160

function CommandReceiptBlock({
  command,
  cwd,
  exitCode,
  ok,
  stdout,
  stderr,
  stdoutLanguage,
  truncated,
  failed,
  expandedFull,
  onExpandFull,
  frameless = false,
}: {
  command: string
  cwd?: string
  exitCode?: number
  ok?: boolean
  stdout?: string
  stderr?: string
  stdoutLanguage?: string
  truncated?: boolean
  failed?: boolean
  expandedFull: boolean
  onExpandFull: () => void
  frameless?: boolean
}) {
  const { visibleStdout, stdoutWasCapped, totalStdoutChars } = useMemo(() => {
    if (!stdout) {
      return { visibleStdout: '', stdoutWasCapped: false, totalStdoutChars: 0 }
    }
    if (expandedFull) {
      return { visibleStdout: stdout, stdoutWasCapped: false, totalStdoutChars: stdout.length }
    }
    const lines = stdout.split('\n')
    let sliced = stdout
    let capped = false
    if (lines.length > MAX_OUTPUT_LINES_COLLAPSED) {
      sliced = lines.slice(0, MAX_OUTPUT_LINES_COLLAPSED).join('\n')
      capped = true
    }
    if (sliced.length > MAX_OUTPUT_CHARS_COLLAPSED) {
      sliced = sliced.slice(0, MAX_OUTPUT_CHARS_COLLAPSED)
      capped = true
    }
    return {
      visibleStdout: sliced,
      stdoutWasCapped: capped,
      totalStdoutChars: stdout.length,
    }
  }, [expandedFull, stdout])

  const commandLines = useMemo(() => (command ? highlightCode(command, 'sh') : []), [command])
  const stdoutJsonLines = useMemo(
    () => (visibleStdout && stdoutLanguage === 'json' ? highlightCode(visibleStdout, 'json') : null),
    [stdoutLanguage, visibleStdout],
  )

  const hasMeta = Boolean(cwd) || exitCode !== undefined || ok !== undefined || Boolean(command)
  const isFailure = Boolean(failed) || ok === false || (exitCode !== undefined && exitCode !== 0)
  const statusLabel =
    exitCode !== undefined ? `exit ${exitCode}` : ok === true ? '成功' : ok === false ? '失败' : ''
  const showMetaHeader = !frameless || Boolean(cwd) || Boolean(statusLabel)

  return (
    <div
      className={
        frameless
          ? 'space-y-1.5'
          : 'overflow-hidden rounded-xl border border-border/80 bg-panel/75 shadow-2xs'
      }
    >
      {hasMeta ? (
        <div className={frameless ? 'space-y-1' : 'space-y-1.5 bg-muted/35 px-3 py-2'}>
          {showMetaHeader ? (
            <div className="flex items-center justify-between gap-2 text-[10.5px]">
              <div className="flex min-w-0 items-center gap-1.5 text-muted-foreground">
                {cwd ? (
                  <span
                    title={cwd}
                    className="inline-flex min-w-0 items-center gap-1 rounded bg-background/60 px-1.5 py-px font-mono text-[10px] text-muted-foreground"
                  >
                    <Folder size={10} className="shrink-0 opacity-70" />
                    <span className="truncate">{shortenCwd(cwd)}</span>
                  </span>
                ) : (
                  <span className="font-medium text-muted-foreground/85">命令</span>
                )}
              </div>
              <div className="flex shrink-0 items-center gap-1.5">
                {statusLabel ? (
                  <span
                    className={`rounded-full px-1.5 py-px font-mono text-[10px] font-medium tabular-nums ${
                      isFailure
                        ? 'bg-destructive/15 text-destructive'
                        : 'bg-status-online/12 text-status-online'
                    }`}
                  >
                    {statusLabel}
                  </span>
                ) : null}
                {command ? <CopyMiniButton text={command} label="命令" /> : null}
              </div>
            </div>
          ) : null}

          {command ? (
            <div className="flex items-start gap-1.5 font-mono text-[11.5px] leading-[1.55] text-foreground/90">
              <span className="select-none text-muted-foreground/55">$</span>
              <div className="min-w-0 flex-1 space-y-px">
                {commandLines.map((tokens, index) => (
                  <div key={index} className="whitespace-pre-wrap [overflow-wrap:anywhere]">
                    <Tokens tokens={tokens.length > 0 ? tokens : [{ text: ' ', style: null }]} />
                  </div>
                ))}
              </div>
              {frameless && !showMetaHeader ? (
                <span className="shrink-0">
                  <CopyMiniButton text={command} label="命令" />
                </span>
              ) : null}
            </div>
          ) : null}
        </div>
      ) : null}

      {stdout ? (
        <div className={hasMeta ? (frameless ? 'border-t border-border/45 pt-1.5' : 'border-t border-border/60') : undefined}>
          <div
            className={
              frameless
                ? 'mb-1 flex items-center justify-between gap-2 text-[10px] text-muted-foreground/75'
                : 'flex items-center justify-between gap-2 bg-muted/20 px-3 py-1 text-[10px] text-muted-foreground/85'
            }
          >
            <span className="inline-flex items-center gap-1.5">
              <span>{stdoutLanguage === 'json' ? '输出 · JSON' : '输出'}</span>
              {truncated ? (
                <span className="rounded bg-muted px-1 py-px text-[9.5px] text-muted-foreground">
                  已截断
                </span>
              ) : null}
            </span>
            <CopyMiniButton text={stdout} label="输出" />
          </div>
          <div
            className={
              frameless
                ? 'font-mono text-[11.5px] leading-[1.55]'
                : 'px-3 py-2 font-mono text-[11.5px] leading-[1.55]'
            }
          >
            {stdoutJsonLines ? (
              <div className="space-y-px">
                {stdoutJsonLines.map((tokens, index) => (
                  <div key={index} className="whitespace-pre-wrap [overflow-wrap:anywhere]">
                    <Tokens tokens={tokens.length > 0 ? tokens : [{ text: ' ', style: null }]} />
                  </div>
                ))}
              </div>
            ) : (
              <pre className="whitespace-pre-wrap font-mono text-[11.5px] leading-[1.55] text-foreground/85 [overflow-wrap:anywhere]">
                {visibleStdout}
              </pre>
            )}
            {stdoutWasCapped ? (
              <button
                type="button"
                className="mt-1.5 rounded px-1.5 py-0.5 font-sans text-[11px] text-link hover:bg-accent"
                onClick={onExpandFull}
              >
                展开全部输出（共 {totalStdoutChars.toLocaleString()} 字）
              </button>
            ) : null}
          </div>
        </div>
      ) : null}

      {stderr ? (
        <div
          className={`${
            hasMeta || stdout ? 'border-t border-destructive/20' : ''
          } ${frameless ? 'rounded bg-destructive/[0.06] px-2 py-1.5' : 'bg-destructive/[0.06] px-3 py-2'}`}
        >
          <div className="mb-1 flex items-center justify-between gap-2 text-[10px] font-medium text-destructive/85">
            <span>错误输出</span>
            <CopyMiniButton text={stderr} label="错误输出" />
          </div>
          <pre className="whitespace-pre-wrap font-mono text-[11.5px] leading-[1.55] text-destructive [overflow-wrap:anywhere]">
            {stderr}
          </pre>
        </div>
      ) : null}

      {!stdout && !stderr && ok === true ? (
        <div
          className={
            frameless
              ? 'border-t border-border/45 pt-1 text-[11px] text-muted-foreground/65'
              : 'border-t border-border/50 px-3 py-1.5 text-[11px] text-muted-foreground/65'
          }
        >
          无输出
        </div>
      ) : null}
    </div>
  )
}

function TextBlock({
  text,
  failed,
  frameless = false,
}: {
  text: string
  failed?: boolean
  frameless?: boolean
}) {
  const shell = text.startsWith('$ ')
  const lines = useMemo(() => (shell ? highlightCode(text, 'sh') : null), [shell, text])
  const tone = failed ? 'text-destructive' : 'text-foreground/80'

  if (!lines) {
    if (frameless) {
      return (
        <pre
          className={`whitespace-pre-wrap font-mono text-[11.5px] leading-[1.55] [overflow-wrap:anywhere] ${tone}`}
        >
          {text}
        </pre>
      )
    }
    return (
      <div
        className={`rounded-xl border px-3 py-2 shadow-2xs ${
          failed ? 'border-destructive/30 bg-destructive/[0.05]' : 'border-border/75 bg-panel/65'
        }`}
      >
        <pre
          className={`whitespace-pre-wrap font-mono text-[11.5px] leading-[1.55] [overflow-wrap:anywhere] ${tone}`}
        >
          {text}
        </pre>
      </div>
    )
  }

  return (
    <div
      className={
        frameless
          ? 'font-mono text-[11.5px] leading-[1.55]'
          : 'rounded-xl border border-border/75 bg-panel/65 px-3 py-2 font-mono text-[11.5px] leading-[1.55] shadow-2xs'
      }
    >
      {lines.map((tokens, index) => (
        <div key={index} className={`whitespace-pre-wrap [overflow-wrap:anywhere] ${tone}`}>
          <Tokens tokens={tokens.length > 0 ? tokens : [{ text: ' ', style: null }]} />
        </div>
      ))}
    </div>
  )
}

const MAX_RECEIPT_PARSE_COLLAPSED = 200_000
const MAX_TEXT_CHARS_COLLAPSED = 10_000
const MAX_DIFF_LINES_COLLAPSED = 120

export const ExecutionReceipt = memo(function ExecutionReceipt({
  body,
  failed,
  fixedHeightClass,
  frameless = false,
  stepKey,
  emptyPlaceholder,
  containerClassName,
}: {
  body: string
  failed?: boolean
  fixedHeightClass?: string
  frameless?: boolean
  stepKey?: string
  emptyPlaceholder?: string
  containerClassName?: string
}) {
  const [expandedFull, setExpandedFull] = useState(false)
  const truncatedBody = !expandedFull && body.length > MAX_RECEIPT_PARSE_COLLAPSED
  const effectiveBody = truncatedBody ? body.slice(0, MAX_RECEIPT_PARSE_COLLAPSED) : body
  const pieces = useMemo(() => receiptPieces(effectiveBody), [effectiveBody])
  const boxRef = useRef<HTMLDivElement>(null)
  const followTail = useRef(Boolean(fixedHeightClass))

  useLayoutEffect(() => {
    setExpandedFull(false)
    followTail.current = Boolean(fixedHeightClass)
    const box = boxRef.current
    if (box) box.scrollTop = 0
  }, [stepKey, fixedHeightClass])

  // Height follows the receipt (or stays fixed in spotlight mode). Past the box limit it scrolls,
  // and a streaming tail stays in view only while the reader is already there.
  useLayoutEffect(() => {
    const box = boxRef.current
    if (!box) return
    const overflow = box.scrollHeight - box.clientHeight
    if (overflow <= 4) {
      followTail.current = true
      return
    }
    if (followTail.current) box.scrollTop = box.scrollHeight
  }, [effectiveBody, pieces.length])

  if (pieces.length === 0 && !fixedHeightClass) return null

  return (
    <div className={containerClassName ?? 'mt-1 mb-2.5 ps-6 pe-1'}>
      <div
        ref={boxRef}
        className={
          fixedHeightClass
            ? `space-y-2 overflow-y-auto ${fixedHeightClass}`
            : 'max-h-80 space-y-2 overflow-y-auto'
        }
        onScroll={() => {
          const box = boxRef.current
          if (!box) return
          followTail.current = box.scrollHeight - box.clientHeight - box.scrollTop < 24
        }}
      >
        {pieces.length === 0 ? (
          <div className="py-0.5 text-[11px] text-muted-foreground/55">
            {emptyPlaceholder ?? '等待输出…'}
          </div>
        ) : null}
        {pieces.map((piece, index) => {
          if (piece.kind === 'command') {
            return (
              <CommandReceiptBlock
                key={index}
                command={piece.command}
                cwd={piece.cwd}
                exitCode={piece.exitCode}
                ok={piece.ok}
                stdout={piece.stdout}
                stderr={piece.stderr}
                stdoutLanguage={piece.stdoutLanguage}
                truncated={piece.truncated}
                failed={failed}
                expandedFull={expandedFull}
                onExpandFull={() => setExpandedFull(true)}
                frameless={frameless}
              />
            )
          }
          if (piece.kind === 'diff') {
            const visibleLines =
              !expandedFull && piece.lines.length > MAX_DIFF_LINES_COLLAPSED
                ? piece.lines.slice(0, MAX_DIFF_LINES_COLLAPSED)
                : piece.lines
            return <DiffBlock key={index} path={piece.path} lines={visibleLines} frameless={frameless} />
          }
          if (piece.kind === 'code') {
            return (
              <CodeBlock
                key={index}
                path={piece.path}
                language={piece.language}
                code={piece.code}
                hidden={piece.hidden}
                frameless={frameless}
              />
            )
          }
          const cappedText =
            !expandedFull && piece.text.length > MAX_TEXT_CHARS_COLLAPSED
              ? `${piece.text.slice(0, MAX_TEXT_CHARS_COLLAPSED)}…`
              : piece.text
          return (
            <div key={index} className="space-y-1">
              <TextBlock text={cappedText} failed={failed} frameless={frameless} />
              {!expandedFull && piece.text.length > MAX_TEXT_CHARS_COLLAPSED ? (
                <button
                  type="button"
                  className="rounded px-1.5 py-0.5 text-[11px] text-link hover:bg-accent"
                  onClick={() => setExpandedFull(true)}
                >
                  展开全部（共 {piece.text.length.toLocaleString()} 字）
                </button>
              ) : null}
            </div>
          )
        })}
        {truncatedBody ? (
          <button
            type="button"
            className="rounded px-1.5 py-0.5 text-[11px] text-link hover:bg-accent"
            onClick={() => setExpandedFull(true)}
          >
            输出较长（已显示前 {MAX_RECEIPT_PARSE_COLLAPSED.toLocaleString()} 字 / 共{' '}
            {body.length.toLocaleString()} 字），点击展开全部
          </button>
        ) : null}
      </div>
    </div>
  )
})
