import { Code2, Eye } from 'lucide-react'
import { chatTheme, Markdown, type MarkdownTheme } from 'reachat'
import { ThemeProvider as BlocksThemeProvider, theme as blocksTheme } from 'reablocks'
import remarkGfm from 'remark-gfm'
import { useMemo, useState, type ReactNode } from 'react'

import { CALLOUT_META, extractCallout } from '@/components/chat-markdown-body'
import { createMarkdownCodeComponents } from '@/components/markdown-code'

const REMARK_PLUGINS = [remarkGfm]
const REHYPE_PLUGINS: [] = []

const DOC_MARKDOWN_THEME: MarkdownTheme = {
  ...chatTheme.messages.message.markdown,
  p: 'mb-2.5 text-[13.5px] leading-[1.7] text-foreground/92 whitespace-pre-wrap [overflow-wrap:anywhere] last:mb-0',
  a: 'text-link underline underline-offset-3 [overflow-wrap:anywhere]',
  inlineCode:
    'rounded-[5px] border border-border/65 bg-code-bg px-1.5 py-0.5 font-mono text-[0.88em] text-foreground [overflow-wrap:anywhere]',
  code: 'my-2.5 max-w-full overflow-x-auto rounded-xl bg-code-bg p-3 font-mono text-[12px] leading-[1.6]',
  toolbar: 'hidden',
  copy: 'hidden',
  ul: 'mb-2.5 list-disc space-y-1 ps-5 text-[13.5px] leading-[1.68] text-foreground/92',
  ol: 'mb-2.5 list-decimal space-y-1 ps-5 text-[13.5px] leading-[1.68] text-foreground/92',
  li: '[overflow-wrap:anywhere]',
  h1: 'mb-3 mt-1 border-b border-border/65 pb-1.5 text-[16.5px] font-semibold tracking-tight text-foreground first:mt-0',
  h2: 'mb-2 mt-5 text-[15px] font-semibold tracking-tight text-[var(--prose-heading-accent)] first:mt-0',
  h3: 'mb-1.5 mt-4 text-[14px] font-semibold text-foreground first:mt-0',
  h4: 'mb-1 mt-3 text-[13px] font-medium text-foreground',
  h5: 'mb-1 mt-2.5 text-[12.5px] font-medium text-foreground',
  h6: 'mb-1 mt-2.5 text-[12px] font-medium text-muted-foreground',
  table: 'w-full border-collapse text-left text-[12.5px]',
  th: 'border-b border-border bg-muted/55 px-3 py-2 text-[11.5px] font-semibold tracking-wide text-muted-foreground [overflow-wrap:anywhere]',
  td: 'border-b border-border/55 px-3 py-2 align-top text-foreground/92 [overflow-wrap:anywhere]',
  hr: 'my-4 border-border/75',
}

export function MarkdownDoc({
  content,
  emptyText = '(暂无文档内容)',
  compact = false,
  maxHeightClass,
}: {
  content: string
  emptyText?: string
  compact?: boolean
  maxHeightClass?: string
}) {
  const components = useMemo(
    () => ({
      ...createMarkdownCodeComponents({ compact }),
      a: ({ href, children }: { href?: string; children?: ReactNode }) => {
        const external = typeof href === 'string' && /^(?:https?:|mailto:)/i.test(href)
        return (
          <a
            href={href}
            className={DOC_MARKDOWN_THEME.a}
            target={external ? '_blank' : undefined}
            rel={external ? 'noreferrer' : undefined}
          >
            {children}
          </a>
        )
      },
      table: ({ children }: { children?: ReactNode }) => (
        <div className="my-3 overflow-x-auto rounded-xl border border-border/80 bg-card/55 shadow-[0_1px_2px_rgba(0,0,0,0.025)] dark:shadow-none">
          <table className={DOC_MARKDOWN_THEME.table}>{children}</table>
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
              className={`my-3 rounded-xl border px-3.5 py-2.5 text-[13px] leading-[1.65] text-foreground/92 ${meta.surface}`}
            >
              <div
                className={`mb-1.5 flex items-center gap-1.5 text-[11.5px] font-semibold tracking-wide ${meta.accent}`}
              >
                <Icon size={13.5} strokeWidth={1.75} className="shrink-0" />
                <span>{meta.label}</span>
              </div>
              {callout.content}
            </blockquote>
          )
        }
        return (
          <blockquote className="my-3 rounded-e-xl border-s-[3px] border-s-[var(--brand)]/55 bg-muted/40 px-3.5 py-2 text-[13px] leading-[1.65] text-foreground/85">
            {children}
          </blockquote>
        )
      },
    }),
    [compact],
  )

  if (!content.trim()) {
    return <p className="text-xs text-muted-foreground">{emptyText}</p>
  }

  return (
    <BlocksThemeProvider theme={blocksTheme}>
      <div
        className={`markdown-preview min-w-0 text-foreground ${maxHeightClass ? `${maxHeightClass} overflow-y-auto` : ''}`}
      >
        <Markdown
          remarkPlugins={REMARK_PLUGINS}
          rehypePlugins={REHYPE_PLUGINS}
          theme={DOC_MARKDOWN_THEME}
          customComponents={components}
        >
          {content}
        </Markdown>
      </div>
    </BlocksThemeProvider>
  )
}

export function MarkdownDocSection({
  title,
  icon,
  content,
  emptyText = '(暂无文档内容)',
  loading = false,
  loadingText = '正在加载文档…',
  error = '',
  compact = false,
  maxHeightClass,
}: {
  title: string
  icon?: ReactNode
  content: string
  emptyText?: string
  loading?: boolean
  loadingText?: string
  error?: string
  compact?: boolean
  maxHeightClass?: string
}) {
  const [rawMode, setRawMode] = useState(false)

  return (
    <section className="overflow-hidden rounded-xl border border-border bg-card">
      <div className="flex items-center justify-between gap-2 border-b border-border/70 bg-muted/20 px-4 py-2.5">
        <div className="flex min-w-0 items-center gap-1.5 text-xs font-medium text-muted-foreground">
          {icon}
          <span className="truncate">{title}</span>
        </div>
        {content.trim() && !loading && !error && (
          <div
            className="inline-flex shrink-0 items-center rounded-full border border-border/80 bg-muted/60 p-0.5 text-[11px]"
            role="group"
            aria-label="文档视图切换"
          >
            <button
              type="button"
              onClick={() => setRawMode(false)}
              className={`inline-flex h-5.5 items-center gap-1 rounded-full px-2.5 transition-all ${
                !rawMode
                  ? 'bg-background font-medium text-foreground shadow-2xs ring-1 ring-border/60'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <Eye size={11} />
              <span>阅读</span>
            </button>
            <button
              type="button"
              onClick={() => setRawMode(true)}
              className={`inline-flex h-5.5 items-center gap-1 rounded-full px-2.5 transition-all ${
                rawMode
                  ? 'bg-background font-medium text-foreground shadow-2xs ring-1 ring-border/60'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <Code2 size={11} />
              <span>源码</span>
            </button>
          </div>
        )}
      </div>

      <div className="p-4 md:p-5">
        {loading && !content ? (
          <p className="text-xs text-muted-foreground">{loadingText}</p>
        ) : error ? (
          <p className="text-xs text-destructive" role="alert">
            {error}
          </p>
        ) : rawMode ? (
          <pre
            className={`overflow-x-auto whitespace-pre-wrap rounded-lg border border-border/70 bg-code-bg p-4 font-mono text-[12px] leading-6 text-foreground ${
              maxHeightClass ? `${maxHeightClass} overflow-y-auto` : ''
            }`}
          >
            {content || emptyText}
          </pre>
        ) : (
          <MarkdownDoc
            content={content}
            emptyText={emptyText}
            compact={compact}
            maxHeightClass={maxHeightClass}
          />
        )}
      </div>
    </section>
  )
}
