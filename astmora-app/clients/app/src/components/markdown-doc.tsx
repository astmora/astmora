import { Code2, Eye } from 'lucide-react'
import { chatTheme, Markdown, type MarkdownTheme } from 'reachat'
import { ThemeProvider as BlocksThemeProvider, theme as blocksTheme } from 'reablocks'
import remarkGfm from 'remark-gfm'
import { useMemo, useState, type ReactNode } from 'react'

import { createMarkdownCodeComponents } from '@/components/markdown-code'

const REMARK_PLUGINS = [remarkGfm]
const REHYPE_PLUGINS: [] = []

const DOC_MARKDOWN_THEME: MarkdownTheme = {
  ...chatTheme.messages.message.markdown,
  p: 'mb-2.5 text-[13px] leading-6 text-foreground/90 whitespace-pre-wrap [overflow-wrap:anywhere] last:mb-0',
  a: 'text-link underline underline-offset-2 [overflow-wrap:anywhere]',
  inlineCode:
    'rounded bg-muted px-1.5 py-0.5 font-mono text-[0.88em] text-foreground [overflow-wrap:anywhere]',
  code: 'my-2.5 max-w-full overflow-x-auto rounded-lg bg-code-bg p-3 font-mono text-[12px] leading-5',
  toolbar: 'hidden',
  copy: 'hidden',
  ul: 'mb-2.5 list-disc space-y-1 ps-5 text-[13px] leading-6 text-foreground/90',
  ol: 'mb-2.5 list-decimal space-y-1 ps-5 text-[13px] leading-6 text-foreground/90',
  li: '[overflow-wrap:anywhere]',
  h1: 'mb-3 mt-1 border-b border-border/60 pb-1.5 text-[16px] font-semibold tracking-tight text-foreground first:mt-0',
  h2: 'mb-2 mt-5 text-[14.5px] font-semibold tracking-tight text-foreground first:mt-0',
  h3: 'mb-1.5 mt-4 text-[13.5px] font-semibold text-foreground first:mt-0',
  h4: 'mb-1 mt-3 text-[13px] font-medium text-foreground',
  h5: 'mb-1 mt-2.5 text-[12.5px] font-medium text-foreground',
  h6: 'mb-1 mt-2.5 text-[12px] font-medium text-muted-foreground',
  table: 'my-3 w-full border-collapse text-left text-xs',
  th: 'border-b border-border bg-muted/40 px-2.5 py-1.5 font-medium text-foreground [overflow-wrap:anywhere]',
  td: 'border-b border-border/60 px-2.5 py-1.5 align-top text-foreground/90 [overflow-wrap:anywhere]',
  hr: 'my-4 border-border',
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
      blockquote: ({ children }: { children?: ReactNode }) => (
        <blockquote className="my-2.5 border-s-2 border-border-accent bg-muted/25 py-1 ps-3 pe-2 text-[12.5px] text-muted-foreground">
          {children}
        </blockquote>
      ),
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
            className="inline-flex shrink-0 items-center rounded-md border border-border bg-background p-0.5 text-[11px]"
            role="group"
            aria-label="文档视图切换"
          >
            <button
              type="button"
              onClick={() => setRawMode(false)}
              className={`inline-flex h-5.5 items-center gap-1 rounded px-2 transition-colors ${
                !rawMode
                  ? 'bg-muted font-medium text-foreground'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <Eye size={11} />
              <span>阅读</span>
            </button>
            <button
              type="button"
              onClick={() => setRawMode(true)}
              className={`inline-flex h-5.5 items-center gap-1 rounded px-2 transition-colors ${
                rawMode
                  ? 'bg-muted font-medium text-foreground'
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
