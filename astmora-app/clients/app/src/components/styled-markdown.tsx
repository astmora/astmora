import { useMemo, type ComponentPropsWithoutRef, type ReactNode } from 'react'
import ReactMarkdown, { type Components } from 'react-markdown'
import type { PluggableList } from 'unified'

export type MarkdownTheme = {
  p?: string
  a?: string
  inlineCode?: string
  code?: string
  pre?: string
  toolbar?: string
  copy?: string
  ul?: string
  ol?: string
  li?: string
  h1?: string
  h2?: string
  h3?: string
  h4?: string
  h5?: string
  h6?: string
  table?: string
  thead?: string
  tbody?: string
  tr?: string
  th?: string
  td?: string
  hr?: string
  blockquote?: string
  strong?: string
  em?: string
  del?: string
  img?: string
}

export const DEFAULT_MARKDOWN_THEME: MarkdownTheme = {
  p: 'mb-2 leading-relaxed last:mb-0',
  a: 'text-link underline-offset-2 hover:underline',
  inlineCode: 'rounded bg-muted px-1 py-0.5 font-mono text-[0.88em]',
  code: 'my-2 block overflow-x-auto rounded-lg bg-muted p-3 font-mono text-xs',
  pre: 'my-2 overflow-x-auto',
  ul: 'mb-2 list-disc ps-5',
  ol: 'mb-2 list-decimal ps-5',
  li: 'leading-relaxed',
  h1: 'mt-4 mb-2 text-lg font-semibold first:mt-0',
  h2: 'mt-3.5 mb-2 text-base font-semibold first:mt-0',
  h3: 'mt-3 mb-1.5 text-sm font-semibold first:mt-0',
  h4: 'mt-2.5 mb-1 text-sm font-medium first:mt-0',
  h5: 'mt-2 mb-1 text-xs font-medium first:mt-0',
  h6: 'mt-2 mb-1 text-xs font-medium text-muted-foreground first:mt-0',
  table: 'w-full border-collapse text-left text-sm',
  th: 'border-b border-border px-2 py-1.5 font-medium',
  td: 'border-b border-border/60 px-2 py-1.5 align-top',
  hr: 'my-4 border-border',
  blockquote: 'my-3 border-s-2 border-border ps-3 text-muted-foreground',
  strong: 'font-semibold',
  em: 'italic',
  del: 'line-through opacity-80',
  img: 'my-2 max-w-full rounded-md',
}

function cn(...parts: Array<string | undefined>): string | undefined {
  const joined = parts.filter(Boolean).join(' ').trim()
  return joined || undefined
}

export function StyledMarkdown({
  children,
  theme = DEFAULT_MARKDOWN_THEME,
  remarkPlugins,
  rehypePlugins,
  customComponents,
}: {
  children: string
  theme?: MarkdownTheme
  remarkPlugins?: PluggableList
  rehypePlugins?: PluggableList
  customComponents?: Partial<Components> & Record<string, unknown>
}) {
  const components = useMemo<Components>(() => {
    const t = theme
    const defaults: Components = {
      p: ({ className, ...props }: ComponentPropsWithoutRef<'p'>) => (
        <p {...props} className={cn(t.p, className)} />
      ),
      a: ({ className, ...props }: ComponentPropsWithoutRef<'a'>) => (
        <a {...props} className={cn(t.a, className)} />
      ),
      ul: ({ className, ...props }: ComponentPropsWithoutRef<'ul'>) => (
        <ul {...props} className={cn(t.ul, className)} />
      ),
      ol: ({ className, ...props }: ComponentPropsWithoutRef<'ol'>) => (
        <ol {...props} className={cn(t.ol, className)} />
      ),
      li: ({ className, ...props }: ComponentPropsWithoutRef<'li'>) => (
        <li {...props} className={cn(t.li, className)} />
      ),
      h1: ({ className, ...props }: ComponentPropsWithoutRef<'h1'>) => (
        <h1 {...props} className={cn(t.h1, className)} />
      ),
      h2: ({ className, ...props }: ComponentPropsWithoutRef<'h2'>) => (
        <h2 {...props} className={cn(t.h2, className)} />
      ),
      h3: ({ className, ...props }: ComponentPropsWithoutRef<'h3'>) => (
        <h3 {...props} className={cn(t.h3, className)} />
      ),
      h4: ({ className, ...props }: ComponentPropsWithoutRef<'h4'>) => (
        <h4 {...props} className={cn(t.h4, className)} />
      ),
      h5: ({ className, ...props }: ComponentPropsWithoutRef<'h5'>) => (
        <h5 {...props} className={cn(t.h5, className)} />
      ),
      h6: ({ className, ...props }: ComponentPropsWithoutRef<'h6'>) => (
        <h6 {...props} className={cn(t.h6, className)} />
      ),
      table: ({ className, ...props }: ComponentPropsWithoutRef<'table'>) => (
        <table {...props} className={cn(t.table, className)} />
      ),
      thead: ({ className, ...props }: ComponentPropsWithoutRef<'thead'>) => (
        <thead {...props} className={cn(t.thead, className)} />
      ),
      tbody: ({ className, ...props }: ComponentPropsWithoutRef<'tbody'>) => (
        <tbody {...props} className={cn(t.tbody, className)} />
      ),
      tr: ({ className, ...props }: ComponentPropsWithoutRef<'tr'>) => (
        <tr {...props} className={cn(t.tr, className)} />
      ),
      th: ({ className, ...props }: ComponentPropsWithoutRef<'th'>) => (
        <th {...props} className={cn(t.th, className)} />
      ),
      td: ({ className, ...props }: ComponentPropsWithoutRef<'td'>) => (
        <td {...props} className={cn(t.td, className)} />
      ),
      hr: ({ className, ...props }: ComponentPropsWithoutRef<'hr'>) => (
        <hr {...props} className={cn(t.hr, className)} />
      ),
      blockquote: ({ className, ...props }: ComponentPropsWithoutRef<'blockquote'>) => (
        <blockquote {...props} className={cn(t.blockquote, className)} />
      ),
      strong: ({ className, ...props }: ComponentPropsWithoutRef<'strong'>) => (
        <strong {...props} className={cn(t.strong, className)} />
      ),
      em: ({ className, ...props }: ComponentPropsWithoutRef<'em'>) => (
        <em {...props} className={cn(t.em, className)} />
      ),
      del: ({ className, ...props }: ComponentPropsWithoutRef<'del'>) => (
        <del {...props} className={cn(t.del, className)} />
      ),
      img: ({ className, ...props }: ComponentPropsWithoutRef<'img'>) => (
        <img {...props} className={cn(t.img, className)} />
      ),
      pre: ({ className, children: preChildren, ...props }: ComponentPropsWithoutRef<'pre'> & { children?: ReactNode }) => (
        <pre {...props} className={cn(t.pre, className)}>
          {preChildren}
        </pre>
      ),
      code: ({ className, ...props }: ComponentPropsWithoutRef<'code'>) => (
        <code
          {...props}
          className={cn(className ? t.code : t.inlineCode, className)}
        />
      ),
    }
    if (!customComponents) return defaults
    return { ...defaults, ...(customComponents as Partial<Components>) }
  }, [customComponents, theme])

  return (
    <ReactMarkdown
      remarkPlugins={remarkPlugins}
      rehypePlugins={rehypePlugins}
      components={components}
    >
      {children}
    </ReactMarkdown>
  )
}
