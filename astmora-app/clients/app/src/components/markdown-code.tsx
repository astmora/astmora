import { Check, ChevronDown, Copy, FileCode, FileText, Folder, Terminal, WrapText } from 'lucide-react'
import {
  createContext,
  isValidElement,
  useContext,
  useMemo,
  useState,
  type MouseEvent,
  type ReactNode,
} from 'react'

import { ActionCard, parseActionCardPayload } from '@/components/action-card'
import { diffLineCode, parseUnifiedFiles, presentDiff, type DiffLine, type DiffSegment } from '@/lib/diff-view'
import { highlightCode, type HighlightStyle, type HighlightToken } from '@/lib/highlight'
import {
  classifyInlineSyntax,
  detectFenceLanguage,
  type WorkspacePathTarget,
} from '@/lib/inline-code-semantics'

export const SYNTAX_COLOR: Record<HighlightStyle, string> = {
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

const COLLAPSE_LINE_LIMIT = 36

const MarkdownPreContext = createContext(false)

function extractText(node: ReactNode): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node)
  if (Array.isArray(node)) return node.map(extractText).join('')
  if (isValidElement(node) && node.props && typeof node.props === 'object' && 'children' in node.props) {
    return extractText((node.props as { children?: ReactNode }).children)
  }
  return ''
}

export function copyTextToClipboard(text: string): Promise<boolean> {
  if (window.isSecureContext && navigator.clipboard?.writeText) {
    return navigator.clipboard
      .writeText(text)
      .then(() => true)
      .catch(() => fallbackCopy(text))
  }
  return Promise.resolve(fallbackCopy(text))
}

function fallbackCopy(text: string) {
  const area = document.createElement('textarea')
  area.value = text
  area.setAttribute('readonly', 'true')
  area.style.position = 'fixed'
  area.style.top = '0'
  area.style.left = '0'
  area.style.opacity = '0'
  document.body.appendChild(area)
  area.select()
  let ok = false
  try {
    ok = document.execCommand('copy')
  } catch {
    ok = false
  }
  area.remove()
  return ok
}

function sanitizeInlineTokens(
  tokens: HighlightToken[],
  lang: 'sh' | 'json' | 'js',
): HighlightToken[] {
  return tokens.map((token) => {
    if (token.style === 'type' && /^[A-Z0-9_]+$/.test(token.text)) {
      return { text: token.text, style: null }
    }
    if (lang === 'sh' && token.style === 'keyword') {
      return { text: token.text, style: 'function' }
    }
    return token
  })
}

export function TokenRuns({ tokens }: { tokens: HighlightToken[] }) {
  return (
    <>
      {tokens.map((token, index) =>
        token.style ? (
          <span key={index} style={{ color: SYNTAX_COLOR[token.style] }}>
            {token.text}
          </span>
        ) : (
          <span key={index}>{token.text}</span>
        ),
      )}
    </>
  )
}

export function SubtleFileIcon({
  target,
  className = 'me-1 inline-block -translate-y-[1px] shrink-0 text-muted-foreground transition-colors group-hover/file:text-link',
}: {
  target: Pick<WorkspacePathTarget, 'isDirectory' | 'displayBase'>
  className?: string
}) {
  if (target.isDirectory) {
    return <Folder size={11.5} strokeWidth={1.65} className={className} aria-hidden />
  }
  if (/\.(?:md|mdx|txt)$/i.test(target.displayBase)) {
    return <FileText size={11.5} strokeWidth={1.65} className={className} aria-hidden />
  }
  return <FileCode size={11.5} strokeWidth={1.65} className={className} aria-hidden />
}

function RouteSegments({ route }: { route: string }) {
  const parts = route.split(/(:[A-Za-z0-9_]+|\{[A-Za-z0-9_]+\})/g)
  return (
    <>
      {parts.map((part, index) => {
        if (!part) return null
        if (part.startsWith(':') || (part.startsWith('{') && part.endsWith('}'))) {
          return (
            <span key={index} style={{ color: SYNTAX_COLOR.property }}>
              {part}
            </span>
          )
        }
        return (
          <span key={index} className="text-foreground">
            {part}
          </span>
        )
      })}
    </>
  )
}

function DiffSegments({ segments, type }: { segments: DiffSegment[]; type: 'add' | 'remove' }) {
  const changed = type === 'add' ? 'bg-[rgba(46,160,67,0.34)]' : 'bg-[rgba(248,81,73,0.30)]'
  return segments.map((segment, index) => (
    <span key={index} className={segment.changed ? changed : undefined}>
      {segment.text}
    </span>
  ))
}

function DiffBlockLine({ line, wrap }: { line: DiffLine; wrap: boolean }) {
  if (line.type === 'header') {
    return (
      <div className="bg-muted/70 px-3 py-0.5 text-[11px] whitespace-pre text-muted-foreground">
        {line.content || ' '}
      </div>
    )
  }
  const bg =
    line.type === 'add'
      ? 'bg-[rgba(46,160,67,0.13)]'
      : line.type === 'remove'
        ? 'bg-[rgba(248,81,73,0.11)]'
        : ''
  const gutter =
    line.type === 'add'
      ? 'text-[#1a7f37] dark:text-[#7ee787]'
      : line.type === 'remove'
        ? 'text-[#cf222e] dark:text-[#ffa198]'
        : 'text-transparent'
  const mark = line.type === 'add' ? '+' : line.type === 'remove' ? '-' : ' '
  const code = diffLineCode(line)
  return (
    <div className={`flex ${wrap ? 'w-full' : 'w-max min-w-full'} ${bg}`}>
      <span className={`w-6 shrink-0 select-none text-center ${gutter}`}>{mark}</span>
      <span className={`pe-3 ${wrap ? 'min-w-0 flex-1 whitespace-pre-wrap [overflow-wrap:anywhere]' : 'whitespace-pre'}`}>
        {line.tokens ? (
          <TokenRuns tokens={line.tokens.length > 0 ? line.tokens : [{ text: ' ', style: null }]} />
        ) : line.segments && (line.type === 'add' || line.type === 'remove') ? (
          <DiffSegments segments={line.segments} type={line.type} />
        ) : (
          code || ' '
        )}
      </span>
    </div>
  )
}

function InlineCodeSpan({
  raw,
  children,
  mine,
  onOpenFile,
  canOpenFile,
  fileHrefBuilder,
}: {
  raw: string
  children: ReactNode
  mine: boolean
  onOpenFile?: (target: WorkspacePathTarget) => void
  canOpenFile?: (target: WorkspacePathTarget) => boolean
  fileHrefBuilder?: (target: WorkspacePathTarget) => string
}) {
  const syntax = useMemo(() => (raw ? classifyInlineSyntax(raw) : { kind: 'plain' as const }), [raw])

  const baseClass = `rounded-[5px] px-1.5 py-[1px] font-mono text-[0.88em] text-foreground [overflow-wrap:anywhere] ${
    mine ? 'chat-inline-code-mine' : 'border border-border/65 bg-code-bg'
  }`

  if (syntax.kind === 'file') {
    const { target } = syntax
    const viewable = Boolean(onOpenFile) && (canOpenFile ? canOpenFile(target) : true)
    if (viewable && onOpenFile) {
      const href = fileHrefBuilder ? fileHrefBuilder(target) : undefined
      const handleClick = (event: MouseEvent<HTMLAnchorElement>) => {
        if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0) {
          return
        }
        const selected = window.getSelection()?.toString()
        if (selected && selected.trim().length > 0) return
        event.preventDefault()
        event.stopPropagation()
        onOpenFile(target)
      }

      return (
        <a
          href={href}
          title={target.lineStart ? `预览 ${target.path}:${target.lineStart}` : `预览 ${target.path}`}
          data-inline-kind="file"
          data-file-viewable="true"
          onClick={handleClick}
          className={`group/file ${baseClass} cursor-pointer no-underline transition-colors hover:bg-accent`}
        >
          <SubtleFileIcon target={target} />
          {target.displayDir ? (
            <span className="text-muted-foreground">{target.displayDir}</span>
          ) : null}
          <span className="text-foreground transition-colors group-hover/file:text-link">
            {target.displayBase}
          </span>
          {target.lineStart ? (
            <span style={{ color: SYNTAX_COLOR.number }}>
              :{target.lineStart}
              {target.lineEnd ? `-${target.lineEnd}` : ''}
            </span>
          ) : null}
        </a>
      )
    }

    return (
      <code data-inline-kind="file" className={baseClass}>
        <SubtleFileIcon
          target={target}
          className="me-1 inline-block -translate-y-[1px] shrink-0 text-muted-foreground"
        />
        {target.displayDir ? (
          <span className="text-muted-foreground">{target.displayDir}</span>
        ) : null}
        <span>{target.displayBase}</span>
        {target.lineStart ? (
          <span style={{ color: SYNTAX_COLOR.number }}>
            :{target.lineStart}
            {target.lineEnd ? `-${target.lineEnd}` : ''}
          </span>
        ) : null}
      </code>
    )
  }

  if (syntax.kind === 'route') {
    return (
      <code data-inline-kind="route" className={baseClass}>
        {syntax.method ? (
          <>
            <span style={{ color: SYNTAX_COLOR.function }}>{syntax.method}</span>{' '}
          </>
        ) : null}
        <RouteSegments route={syntax.route} />
      </code>
    )
  }

  if (syntax.kind === 'env') {
    const numeric = /^-?\d+(?:\.\d+)?$/.test(syntax.value)
    return (
      <code data-inline-kind="env" className={baseClass}>
        <span style={{ color: SYNTAX_COLOR.property }}>{syntax.name}</span>
        <span className="text-muted-foreground">=</span>
        <span style={{ color: numeric ? SYNTAX_COLOR.number : SYNTAX_COLOR.string }}>
          {syntax.value}
        </span>
      </code>
    )
  }

  if (syntax.kind === 'sh' || syntax.kind === 'json' || syntax.kind === 'js') {
    const tokens = sanitizeInlineTokens(highlightCode(raw, syntax.kind)[0] ?? [], syntax.kind)
    return (
      <code data-inline-kind={syntax.kind} className={baseClass}>
        {tokens.length > 0 ? <TokenRuns tokens={tokens} /> : children}
      </code>
    )
  }

  return <code className={baseClass}>{children}</code>
}

function CodeBlock({
  code,
  language,
  compact,
  mine,
}: {
  code: string
  language: string
  compact: boolean
  mine: boolean
}) {
  const [copied, setCopied] = useState(false)
  const [wrap, setWrap] = useState(false)
  const [expanded, setExpanded] = useState(false)

  const resolvedLang = useMemo(() => {
    const explicit = language.trim().toLowerCase()
    if (explicit) return explicit
    return detectFenceLanguage(code) ?? ''
  }, [code, language])

  const isDiff = resolvedLang === 'diff' || resolvedLang === 'patch'

  const diffFiles = useMemo(() => {
    if (!isDiff) return []
    const parsed = parseUnifiedFiles(code)
    return parsed.map((file) => ({
      path: file.path,
      lines: presentDiff(file.lines, file.path || null),
    }))
  }, [code, isDiff])

  const diffStats = useMemo(() => {
    let add = 0
    let remove = 0
    let lineCount = 0
    for (const file of diffFiles) {
      for (const line of file.lines) {
        lineCount += 1
        if (line.type === 'add') add += 1
        else if (line.type === 'remove') remove += 1
      }
    }
    return { add, remove, lineCount }
  }, [diffFiles])

  const codeLines = useMemo(
    () => (isDiff && diffFiles.length > 0 ? [] : highlightCode(code, resolvedLang || null)),
    [code, diffFiles.length, isDiff, resolvedLang],
  )

  const totalLines = isDiff && diffFiles.length > 0 ? diffStats.lineCount : codeLines.length
  const showLineNumbers =
    !isDiff &&
    !wrap &&
    totalLines >= 4 &&
    Boolean(resolvedLang) &&
    !['sh', 'shell', 'bash', 'zsh', 'text'].includes(resolvedLang)
  const gutterWidth = `${String(Math.max(totalLines, 1)).length + 1.5}ch`
  const collapsible = compact && totalLines > COLLAPSE_LINE_LIMIT
  const clipped = collapsible && !expanded

  async function onCopy() {
    const ok = await copyTextToClipboard(code)
    if (!ok) return
    setCopied(true)
    window.setTimeout(() => setCopied(false), 1400)
  }

  const isShellLang = ['sh', 'shell', 'bash', 'zsh', 'fish', 'powershell', 'ps1', 'cmd'].includes(
    resolvedLang,
  )

  return (
    <div
      data-code-block="true"
      className={
        mine
          ? 'my-2.5 overflow-hidden rounded-xl border border-border/85 bg-background/85 text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.035)] dark:bg-background/60 dark:shadow-none'
          : `${compact ? 'my-2.5' : 'my-3'} overflow-hidden rounded-xl border border-border/85 bg-code-bg text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.035)] dark:shadow-none`
      }
    >
      <div className="flex items-center justify-between gap-2 border-b border-border/70 bg-muted/50 px-3 py-1.5 text-[11px] text-muted-foreground">
        <div className="flex min-w-0 items-center gap-1.5">
          {isShellLang ? (
            <Terminal size={12} strokeWidth={1.6} className="shrink-0 opacity-75" />
          ) : (
            <FileCode size={12} strokeWidth={1.6} className="shrink-0 opacity-75" />
          )}
          <span className="truncate font-mono text-[11px] font-medium lowercase text-foreground/80">
            {resolvedLang || 'text'}
          </span>
          {!isDiff && totalLines >= 6 ? (
            <span className="hidden shrink-0 rounded-full bg-background/70 px-1.5 py-[0.5px] font-mono text-[10px] tabular-nums text-extra-muted sm:inline">
              {totalLines} 行
            </span>
          ) : null}
          {isDiff && diffFiles.length > 0 ? (
            <span className="flex shrink-0 items-center gap-1.5 font-mono text-[10.5px] tabular-nums">
              {diffStats.add > 0 ? (
                <span className="text-[#1a7f37] dark:text-[#7ee787]">+{diffStats.add}</span>
              ) : null}
              {diffStats.remove > 0 ? (
                <span className="text-[#cf222e] dark:text-[#ffa198]">-{diffStats.remove}</span>
              ) : null}
            </span>
          ) : null}
        </div>
        <div className="flex shrink-0 items-center gap-1">
          <button
            type="button"
            aria-label={wrap ? '取消自动换行' : '自动换行'}
            aria-pressed={wrap}
            className={`inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] transition-all ${
              wrap
                ? 'border-[var(--list-selected-border)] bg-[var(--list-selected)] font-medium text-foreground'
                : 'border-transparent text-muted-foreground hover:border-border/70 hover:bg-background/80 hover:text-foreground'
            }`}
            onClick={() => setWrap((value) => !value)}
          >
            <WrapText size={11.5} strokeWidth={1.6} />
            <span className="hidden sm:inline">{wrap ? '换行开' : '换行'}</span>
          </button>
          <button
            type="button"
            aria-label={copied ? '已复制代码' : '复制代码'}
            className={`inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] transition-all ${
              copied
                ? 'border-emerald-500/30 bg-emerald-500/10 font-medium text-emerald-600 dark:text-emerald-400'
                : 'border-transparent text-muted-foreground hover:border-border/70 hover:bg-background/80 hover:text-foreground'
            }`}
            onClick={() => void onCopy()}
          >
            {copied ? <Check size={11.5} strokeWidth={1.8} /> : <Copy size={11.5} strokeWidth={1.6} />}
            <span>{copied ? '已复制' : '复制'}</span>
          </button>
        </div>
      </div>

      <div className={clipped ? 'relative max-h-[340px] overflow-hidden' : ''}>
        {isDiff && diffFiles.length > 0 ? (
          <div className="overflow-x-auto py-2 font-mono text-[12px] leading-[1.6]">
            {diffFiles.map((file, fileIndex) => (
              <div key={`${file.path}-${fileIndex}`}>
                {file.path && (diffFiles.length > 1 || file.path !== 'diff') ? (
                  <div className="border-b border-border/50 bg-muted/40 px-3.5 py-1 text-[11px] text-muted-foreground">
                    {file.path}
                  </div>
                ) : null}
                {file.lines.map((line, lineIndex) => (
                  <DiffBlockLine key={lineIndex} line={line} wrap={wrap} />
                ))}
              </div>
            ))}
          </div>
        ) : (
          <pre
            className={`m-0 px-3.5 py-3 font-mono text-[12px] leading-[1.6] ${
              wrap ? 'overflow-x-hidden' : 'overflow-x-auto'
            }`}
            style={{ tabSize: 4 }}
          >
            <code className="block bg-transparent p-0 font-mono text-[12px] leading-[1.6]">
              {showLineNumbers ? (
                <div className="w-max min-w-full">
                  {codeLines.map((tokens, index) => (
                    <div
                      key={index}
                      className="grid"
                      style={{ gridTemplateColumns: `${gutterWidth} minmax(0, 1fr)` }}
                    >
                      <span className="select-none pe-3 text-right text-extra-muted/65 tabular-nums">
                        {index + 1}
                      </span>
                      <span className="whitespace-pre">
                        {tokens.length === 0 ? ' ' : <TokenRuns tokens={tokens} />}
                      </span>
                    </div>
                  ))}
                </div>
              ) : (
                codeLines.map((tokens, index) => (
                  <span
                    key={index}
                    className={`block ${
                      wrap ? 'whitespace-pre-wrap [overflow-wrap:anywhere]' : 'whitespace-pre'
                    }`}
                  >
                    {tokens.length === 0 ? ' ' : <TokenRuns tokens={tokens} />}
                  </span>
                ))
              )}
            </code>
          </pre>
        )}
        {clipped ? (
          <div className="pointer-events-none absolute inset-x-0 bottom-0 h-16 bg-gradient-to-t from-code-bg via-code-bg/85 to-transparent" />
        ) : null}
      </div>

      {collapsible ? (
        <div className="flex justify-center border-t border-border/60 bg-muted/35 py-1.5">
          <button
            type="button"
            className="inline-flex items-center gap-1 rounded-full border border-border/70 bg-background/80 px-3 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-background hover:text-foreground"
            onClick={() => setExpanded((value) => !value)}
          >
            <span>{expanded ? '收起代码' : `展开全部 ${totalLines} 行`}</span>
            <ChevronDown
              size={12}
              strokeWidth={1.5}
              className={`transition-transform duration-150 ${expanded ? 'rotate-180' : ''}`}
            />
          </button>
        </div>
      ) : null}
    </div>
  )
}

export function createMarkdownCodeComponents({
  compact = false,
  mine = false,
  onOpenFile,
  canOpenFile,
  fileHrefBuilder,
  onActionReply,
}: {
  compact?: boolean
  mine?: boolean
  onOpenFile?: (target: WorkspacePathTarget) => void
  canOpenFile?: (target: WorkspacePathTarget) => boolean
  fileHrefBuilder?: (target: WorkspacePathTarget) => string
  onActionReply?: (reply: string) => void
} = {}) {
  return {
    pre: ({ children }: { children?: ReactNode }) => (
      <MarkdownPreContext.Provider value={true}>{children}</MarkdownPreContext.Provider>
    ),
    code: ({ className, children }: { className?: string; children?: ReactNode }) => {
      const inPre = useContext(MarkdownPreContext)
      const match = /language-([\w+-]+)/.exec(className ?? '')
      const isBlock = inPre || Boolean(match)
      const raw = extractText(children)
      if (!isBlock) {
        return (
          <InlineCodeSpan
            raw={raw}
            mine={mine}
            onOpenFile={onOpenFile}
            canOpenFile={canOpenFile}
            fileHrefBuilder={fileHrefBuilder}
          >
            {children}
          </InlineCodeSpan>
        )
      }
      const code = raw.replace(/\n$/, '')
      const language = match?.[1] ?? ''
      if (
        !mine &&
        language.toLowerCase() === 'astmora-actions' &&
        (parseActionCardPayload(code) !== null ||
          (code.trim().startsWith('{') && !code.trim().endsWith('}')))
      ) {
        return <ActionCard code={code} onSelectReply={onActionReply} />
      }
      return <CodeBlock code={code} language={language} compact={compact} mine={mine} />
    },
  }
}
