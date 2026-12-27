import { AlertTriangle, Info, Lightbulb, ShieldAlert, Sparkles } from 'lucide-react'
import remarkGfm from 'remark-gfm'
import {
  Children,
  cloneElement,
  isValidElement,
  memo,
  useMemo,
  type ReactElement,
  type ReactNode,
} from 'react'

import { createMarkdownCodeComponents, SubtleFileIcon } from '@/components/markdown-code'
import {
  DEFAULT_MARKDOWN_THEME,
  StyledMarkdown as Markdown,
  type MarkdownTheme,
} from '@/components/styled-markdown'
import {
  linkifyBareWorkspacePaths,
  parseWorkspacePathTarget,
  type WorkspacePathTarget,
} from '@/lib/inline-code-semantics'

export type ChatFileLinkHandler = {
  onOpenFile: (target: WorkspacePathTarget) => void
  canOpenFile: (target: WorkspacePathTarget) => boolean
  fileHrefBuilder: (target: WorkspacePathTarget) => string
}

export const CALLOUT_META: Record<
  string,
  { label: string; surface: string; accent: string; Icon: typeof Info }
> = {
  NOTE: {
    label: '说明',
    surface:
      'border-sky-500/25 bg-sky-500/[0.06] dark:border-sky-400/25 dark:bg-sky-400/[0.08]',
    accent: 'text-sky-600 dark:text-sky-400',
    Icon: Info,
  },
  TIP: {
    label: '提示',
    surface:
      'border-emerald-500/25 bg-emerald-500/[0.06] dark:border-emerald-400/25 dark:bg-emerald-400/[0.08]',
    accent: 'text-emerald-600 dark:text-emerald-400',
    Icon: Lightbulb,
  },
  IMPORTANT: {
    label: '重要',
    surface:
      'border-violet-500/25 bg-violet-500/[0.06] dark:border-violet-400/25 dark:bg-violet-400/[0.08]',
    accent: 'text-violet-600 dark:text-violet-400',
    Icon: Sparkles,
  },
  WARNING: {
    label: '注意',
    surface:
      'border-amber-500/30 bg-amber-500/[0.07] dark:border-amber-400/25 dark:bg-amber-400/[0.09]',
    accent: 'text-amber-700 dark:text-amber-400',
    Icon: AlertTriangle,
  },
  CAUTION: {
    label: '警告',
    surface:
      'border-rose-500/30 bg-rose-500/[0.07] dark:border-rose-400/25 dark:bg-rose-400/[0.09]',
    accent: 'text-rose-600 dark:text-rose-400',
    Icon: ShieldAlert,
  },
}

export function extractCallout(children: ReactNode): { kind: string; content: ReactNode[] } | null {
  const nodes = Children.toArray(children)
  const firstIndex = nodes.findIndex((node) => isValidElement(node))
  if (firstIndex < 0) return null
  const firstEl = nodes[firstIndex] as ReactElement<{ children?: ReactNode }>
  const inner = Children.toArray(firstEl.props?.children)
  const firstText = inner[0]
  if (typeof firstText !== 'string') return null
  const match = /^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\](?:\r?\n|[ \t]+|$)/i.exec(firstText)
  if (!match) return null
  const kind = match[1].toUpperCase()
  const remainder = firstText.slice(match[0].length)
  const nextInner = inner.slice(1)
  if (!remainder && isValidElement(nextInner[0]) && nextInner[0].type === 'br') {
    nextInner.shift()
  } else if (remainder) {
    nextInner.unshift(remainder)
  }
  const nextNodes = nodes.slice()
  if (nextInner.length > 0) {
    nextNodes[firstIndex] = cloneElement(firstEl, undefined, ...nextInner)
  } else {
    nextNodes.splice(firstIndex, 1)
  }
  return { kind, content: nextNodes }
}

export function buildChatMarkdownTheme(mine: boolean): MarkdownTheme {
  const base = DEFAULT_MARKDOWN_THEME
  return {
    ...base,
    p: mine
      ? 'mb-2 leading-[1.62] whitespace-pre-wrap [overflow-wrap:anywhere] last:mb-0'
      : 'mb-3 leading-[1.74] whitespace-pre-wrap [overflow-wrap:anywhere] last:mb-0',
    a: 'text-link font-medium underline-offset-3 hover:underline [overflow-wrap:anywhere]',
    inlineCode: `rounded-[5px] px-1.5 py-[1.5px] font-mono text-[0.86em] font-medium [overflow-wrap:anywhere] ${
      mine ? 'chat-inline-code-mine border border-brand/20' : 'border border-border bg-code-bg text-foreground'
    }`,
    code: 'my-3 max-w-full overflow-x-hidden rounded-xl border border-border/80 bg-code-bg p-3 text-[12.5px] leading-[1.6] whitespace-pre-wrap [overflow-wrap:anywhere]',
    toolbar: 'hidden',
    copy: 'hidden',
    ul: 'mb-3 list-disc space-y-1.5 ps-5 last:mb-0',
    ol: 'mb-3 list-decimal space-y-1.5 ps-5 last:mb-0',
    li: 'leading-[1.68] [overflow-wrap:anywhere]',
    h1: 'mt-5 mb-2.5 border-b border-border/70 pb-1.5 text-[17.5px] font-semibold tracking-tight text-foreground first:mt-0',
    h2: 'mt-4.5 mb-2 text-[15.5px] font-semibold tracking-tight text-[var(--prose-heading-accent)] first:mt-0',
    h3: 'mt-3.5 mb-1.5 text-[14.5px] font-semibold text-foreground first:mt-0',
    h4: 'mt-2.5 mb-1 text-sm font-medium text-foreground first:mt-0',
    h5: 'mt-2 mb-1 text-sm font-medium text-foreground first:mt-0',
    h6: 'mt-2 mb-1 text-sm font-medium text-muted-foreground first:mt-0',
    table: 'w-full border-collapse text-left text-[13px]',
    th: 'border-b border-border bg-muted/55 px-3 py-2 text-[11.5px] font-semibold tracking-wide text-muted-foreground [overflow-wrap:anywhere]',
    td: 'border-b border-border/55 px-3 py-2 align-top text-[13px] text-foreground/92 [overflow-wrap:anywhere]',
    hr: 'my-4 border-border/75',
  }
}

const remarkPlugins = [remarkGfm]
const rehypePlugins: [] = []
const mineMarkdownTheme = buildChatMarkdownTheme(true)
const theirsMarkdownTheme = buildChatMarkdownTheme(false)

function splitStreamingMarkdownBlocks(source: string): string[] {
  const blocks: string[] = []
  const lines = source.split('\n')
  let buf: string[] = []
  let inFence = false
  for (const line of lines) {
    const trimmed = line.trimStart()
    if (trimmed.startsWith('```') || trimmed.startsWith('~~~')) {
      inFence = !inFence
      buf.push(line)
      continue
    }
    if (!inFence && trimmed === '' && buf.length > 0) {
      blocks.push(buf.join('\n'))
      buf = []
      continue
    }
    buf.push(line)
  }
  if (buf.length > 0) blocks.push(buf.join('\n'))
  return blocks
}

const MENTION_REGEX = /(^|[\s,，。！？；：()（）【】])(@[\w\u4e00-\u9fa5\-·.]{1,36})/g

function decorateMentionText(text: string): ReactNode {
  if (!text.includes('@')) return text
  const parts: ReactNode[] = []
  let lastIndex = 0
  let match: RegExpExecArray | null
  MENTION_REGEX.lastIndex = 0
  while ((match = MENTION_REGEX.exec(text)) !== null) {
    const fullStart = match.index
    const prefix = match[1] ?? ''
    const mention = match[2] ?? ''
    const mentionStart = fullStart + prefix.length
    if (mentionStart > lastIndex) {
      parts.push(text.slice(lastIndex, mentionStart))
    }
    parts.push(
      <span
        key={`${mentionStart}-${mention}`}
        className="mx-0.5 inline-flex items-center rounded-md bg-blue-500/12 px-1.5 py-[0.5px] font-medium text-blue-600 dark:bg-blue-400/15 dark:text-blue-300"
      >
        {mention}
      </span>,
    )
    lastIndex = mentionStart + mention.length
  }
  if (lastIndex === 0) return text
  if (lastIndex < text.length) parts.push(text.slice(lastIndex))
  return parts
}

function decorateMentionChildren(children: ReactNode): ReactNode {
  return Children.map(children, (child) => {
    if (typeof child === 'string') return decorateMentionText(child)
    return child
  })
}

const MarkdownChunk = memo(function MarkdownChunk({
  content,
  theme,
  components,
}: {
  content: string
  theme: MarkdownTheme
  components: Record<string, unknown>
}) {
  return (
    <Markdown
      remarkPlugins={remarkPlugins}
      rehypePlugins={rehypePlugins}
      theme={theme}
      customComponents={components as never}
    >
      {content}
    </Markdown>
  )
})

export const ChatMarkdownBody = memo(function ChatMarkdownBody({
  text,
  mine = false,
  compact = false,
  streaming = false,
  linkifyWorkspacePaths = true,
  highlightMentions = false,
  fileLinks = null,
  actionReply = null,
}: {
  text: string
  mine?: boolean
  compact?: boolean
  streaming?: boolean
  linkifyWorkspacePaths?: boolean
  highlightMentions?: boolean
  fileLinks?: ChatFileLinkHandler | null
  actionReply?: ((reply: string) => void) | null
}) {
  const markdownComponents = useMemo(() => {
    const codeComponents = createMarkdownCodeComponents({
      compact: true,
      mine,
      onOpenFile: fileLinks?.onOpenFile,
      canOpenFile: fileLinks?.canOpenFile,
      fileHrefBuilder: fileLinks?.fileHrefBuilder,
      onActionReply: actionReply ?? undefined,
    })
    const baseComponents: Record<string, unknown> = {
      ...codeComponents,
      a: ({ href, children }: { href?: string; children?: ReactNode }) => {
        const target = typeof href === 'string' ? parseWorkspacePathTarget(href, true) : null
        if (target && fileLinks) {
          if (!fileLinks.canOpenFile(target)) {
            return <span className="[overflow-wrap:anywhere]">{children}</span>
          }
          return (
            <a
              href={fileLinks.fileHrefBuilder(target)}
              data-inline-kind="file"
              data-file-viewable="true"
              className="group/file inline text-link no-underline hover:underline [overflow-wrap:anywhere]"
              onClick={(event) => {
                if (
                  event.metaKey ||
                  event.ctrlKey ||
                  event.shiftKey ||
                  event.altKey ||
                  event.button !== 0
                ) {
                  return
                }
                event.preventDefault()
                fileLinks.onOpenFile(target)
              }}
            >
              <SubtleFileIcon target={target} />
              {children}
            </a>
          )
        }
        const external = typeof href === 'string' && /^(?:https?:|mailto:)/i.test(href)
        return (
          <a
            href={href}
            className="text-link hover:underline [overflow-wrap:anywhere]"
            target={external ? '_blank' : undefined}
            rel={external ? 'noreferrer' : undefined}
          >
            {children}
          </a>
        )
      },
      table: ({ children }: { children?: ReactNode }) => (
        <div className="my-3 overflow-x-auto rounded-xl border border-border/80 bg-card/55 shadow-[0_1px_2px_rgba(0,0,0,0.025)] dark:shadow-none">
          <table className="w-full border-collapse text-left text-[13px]">{children}</table>
        </div>
      ),
      blockquote: ({ children }: { children?: ReactNode }) => {
        const callout = extractCallout(children)
        if (callout) {
          const meta = CALLOUT_META[callout.kind] ?? CALLOUT_META.NOTE
          const { Icon } = meta
          return (
            <blockquote
              data-callout={callout.kind.toLowerCase()}
              className={`my-3 rounded-xl border px-3.5 py-2.5 text-[13.5px] leading-[1.65] text-foreground/92 ${meta.surface}`}
            >
              <div
                className={`mb-1.5 flex items-center gap-1.5 text-[11.5px] font-semibold tracking-wide ${meta.accent}`}
              >
                <Icon size={14} strokeWidth={1.75} className="shrink-0" />
                <span>{meta.label}</span>
              </div>
              {callout.content}
            </blockquote>
          )
        }
        return (
          <blockquote
            className={`my-3 rounded-e-xl border-s-[3px] px-3.5 py-2 text-[13.5px] leading-[1.65] ${
              mine
                ? 'border-s-[var(--brand)]/50 bg-black/[0.03] text-foreground/90 dark:bg-white/[0.04]'
                : 'border-s-[var(--brand)]/55 bg-muted/40 text-foreground/85'
            }`}
          >
            {children}
          </blockquote>
        )
      },
    }
    if (highlightMentions) {
      const pClass = mine ? mineMarkdownTheme.p : theirsMarkdownTheme.p
      const liClass = mine ? mineMarkdownTheme.li : theirsMarkdownTheme.li
      baseComponents.p = ({ children }: { children?: ReactNode }) => (
        <p className={pClass}>{decorateMentionChildren(children)}</p>
      )
      baseComponents.li = ({ children }: { children?: ReactNode }) => (
        <li className={liClass}>{decorateMentionChildren(children)}</li>
      )
    }
    return baseComponents
  }, [actionReply, fileLinks, highlightMentions, mine])

  const formattedText = useMemo(
    () => (mine || !linkifyWorkspacePaths ? text : linkifyBareWorkspacePaths(text)),
    [linkifyWorkspacePaths, mine, text],
  )
  const streamBlocks = useMemo(
    () =>
      streaming && formattedText.length > 240 ? splitStreamingMarkdownBlocks(formattedText) : null,
    [formattedText, streaming],
  )
  const theme = mine ? mineMarkdownTheme : theirsMarkdownTheme

  if (!text.trim()) return null
  return (
    <div className={compact ? 'chat-markdown text-[13.5px]' : 'chat-markdown'}>
      {streamBlocks && streamBlocks.length > 1 ? (
        streamBlocks.map((block, index) => (
          <MarkdownChunk
            key={index}
            content={block}
            theme={theme}
            components={markdownComponents}
          />
        ))
      ) : (
        <Markdown
          remarkPlugins={remarkPlugins}
          rehypePlugins={rehypePlugins}
          theme={theme}
          customComponents={markdownComponents as never}
        >
          {formattedText}
        </Markdown>
      )}
    </div>
  )
})
