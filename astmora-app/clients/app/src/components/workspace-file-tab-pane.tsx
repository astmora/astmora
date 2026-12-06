import {
  Check,
  Copy,
  FileCode,
  FileText,
  Folder,
  FolderOpen,
  Loader2,
  Save,
  SquarePen,
  WrapText,
} from 'lucide-react'
import { chatTheme, Markdown, type MarkdownTheme } from 'reachat'
import { ThemeProvider as BlocksThemeProvider, theme as blocksTheme } from 'reablocks'
import remarkGfm from 'remark-gfm'
import { Fragment, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'

import {
  copyTextToClipboard,
  createMarkdownCodeComponents,
  TokenRuns,
} from '@/components/markdown-code'
import { ViewerHost, type TextPayload } from '@/components/files/viewers/ViewerHost'
import { saveTextFileApi } from '@/lib/file-ops'
import { highlightCode, languageFromPath } from '@/lib/highlight'
import {
  formatFileTabLabels,
  parseWorkspacePathTarget,
  type WorkspacePathTarget,
} from '@/lib/inline-code-semantics'
import { apiUrl } from '@/server-base'

export { formatFileTabLabels }

export type ResolvedWorkspaceEntry = {
  path: string
  kind: 'file' | 'directory' | 'missing'
}

export type WorkspaceFileTab = {
  id: string
  path: string
  kind: 'file' | 'directory'
  client: string
  lineStart?: number
  lineEnd?: number
  editMode?: boolean
}

type DirectoryItem = {
  name: string
  path: string
  kind: 'file' | 'directory'
  size: number
}

type LoadedTab =
  | { state: 'loading' }
  | { state: 'text'; content: string; size: number; revision: string; writable: boolean; maxTextSize: number }
  | { state: 'image'; url: string }
  | { state: 'directory'; items: DirectoryItem[] }
  | { state: 'empty'; message: string }

function formatFileSize(size: number) {
  if (size < 1024) return `${size} B`
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(size >= 10 * 1024 ? 0 : 1)} KB`
  return `${(size / 1024 / 1024).toFixed(1)} MB`
}

function byteLength(text: string) {
  return new TextEncoder().encode(text).length
}

function isMarkdownPath(path: string) {
  return /\.(?:md|mdx)$/i.test(path)
}

function resolveDocRelativePath(docPath: string, href: string): string | null {
  if (!href || /^(?:[a-z][a-z0-9+.-]*:|\/\/|#)/i.test(href)) return null
  const cleanHref = href.split('#')[0]
  if (!cleanHref) return null
  const parentParts = docPath.split('/').slice(0, -1)
  const stack = cleanHref.startsWith('/') ? [] : parentParts.slice()
  for (const part of cleanHref.split('/')) {
    if (!part || part === '.') continue
    if (part === '..') {
      if (stack.length === 0) return null
      stack.pop()
      continue
    }
    try {
      stack.push(decodeURIComponent(part))
    } catch {
      stack.push(part)
    }
  }
  return stack.join('/') || null
}

function previewUrl(client: string, path: string) {
  const params = new URLSearchParams({ path })
  if (client) return apiUrl(`/api/clients/${encodeURIComponent(client)}/files/preview?${params}`)
  return apiUrl(`/api/files/preview?${params}`)
}

function listUrl(client: string, path: string) {
  const params = new URLSearchParams({
    path,
    q: '',
    sort: 'name',
    descending: 'false',
    limit: '200',
    offset: '0',
  })
  if (client) return apiUrl(`/api/clients/${encodeURIComponent(client)}/files?${params}`)
  return apiUrl(`/api/files?${params}`)
}

function EntryIcon({ name, kind }: { name: string; kind: 'file' | 'directory' }) {
  if (kind === 'directory') {
    return (
      <Folder size={14} strokeWidth={1.6} className="shrink-0 text-muted-foreground" aria-hidden />
    )
  }
  if (/\.(?:md|mdx|txt)$/i.test(name)) {
    return (
      <FileText size={14} strokeWidth={1.6} className="shrink-0 text-muted-foreground" aria-hidden />
    )
  }
  return (
    <FileCode size={14} strokeWidth={1.6} className="shrink-0 text-muted-foreground" aria-hidden />
  )
}

const markdownRemarkPlugins = [remarkGfm]
const markdownRehypePlugins: [] = []
const tabMarkdownTheme: MarkdownTheme = {
  ...chatTheme.messages.message.markdown,
  p: 'mb-3 leading-6 whitespace-pre-wrap [overflow-wrap:anywhere] last:mb-0',
  a: 'text-link hover:underline [overflow-wrap:anywhere]',
  inlineCode: 'rounded-[5px] bg-code-bg px-1.5 py-[1px] font-mono text-[0.88em] [overflow-wrap:anywhere]',
  code: 'my-3 max-w-full overflow-x-auto rounded-lg bg-code-bg p-3 font-mono text-[12px] leading-5',
  toolbar: 'hidden',
  copy: 'hidden',
  ul: 'mb-3 list-disc space-y-1 ps-5',
  ol: 'mb-3 list-decimal space-y-1 ps-5',
  li: 'leading-6 [overflow-wrap:anywhere]',
  h1: 'mt-4 mb-2.5 text-xl font-semibold tracking-tight first:mt-0',
  h2: 'mt-4 mb-2 text-lg font-semibold first:mt-0',
  h3: 'mt-3.5 mb-1.5 text-base font-semibold first:mt-0',
  h4: 'mt-3 mb-1 text-sm font-semibold first:mt-0',
  table: 'my-3 w-full border-collapse text-left text-[13px]',
  th: 'border-b border-border bg-muted/65 px-3 py-2 text-xs font-medium text-foreground [overflow-wrap:anywhere]',
  td: 'border-b border-border/50 px-3 py-2 align-top text-[13px] [overflow-wrap:anywhere]',
  hr: 'my-4 border-border',
}

function HighlightedSourceBody({
  content,
  path,
  wrap,
  lineStart,
  lineEnd,
}: {
  content: string
  path: string
  wrap: boolean
  lineStart?: number
  lineEnd?: number
}) {
  const containerRef = useRef<HTMLDivElement>(null)
  const lines = useMemo(() => highlightCode(content, languageFromPath(path)), [content, path])
  const gutter = `${String(Math.max(lines.length, 1)).length + 2}ch`
  const start = lineStart ? lineStart - 1 : -1
  const end = lineEnd ? lineEnd - 1 : start

  useEffect(() => {
    if (start < 0 || !containerRef.current) return
    const row = containerRef.current.querySelector<HTMLElement>(`[data-tab-line="${start}"]`)
    row?.scrollIntoView({ block: 'center' })
  }, [path, start, lines.length])

  if (!content) {
    return <p className="p-6 text-sm text-muted-foreground">（空文件）</p>
  }

  return (
    <pre
      className={`m-0 py-3 font-mono text-[13px] leading-5 ${
        wrap ? 'overflow-x-hidden' : 'overflow-x-auto'
      }`}
      style={{ tabSize: 4 }}
    >
      <div ref={containerRef} className={wrap ? 'w-full' : 'w-max min-w-full'}>
        {lines.map((tokens, index) => {
          const highlighted = start >= 0 && index >= start && index <= end
          return (
            <div
              key={index}
              data-tab-line={index}
              className={`grid min-h-5 ${
                highlighted ? 'border-s-2 border-brand-bright bg-accent/75' : ''
              }`}
              style={{ gridTemplateColumns: `${gutter} ${wrap ? 'minmax(0, 1fr)' : 'max-content'}` }}
            >
              <span className="select-none pe-[1.5ch] text-right text-extra-muted tabular-nums">
                {index + 1}
              </span>
              <span
                className={`pe-4 ${
                  wrap ? 'min-w-0 whitespace-pre-wrap [overflow-wrap:anywhere]' : 'whitespace-pre'
                }`}
              >
                {tokens.length === 0 ? ' ' : <TokenRuns tokens={tokens} />}
              </span>
            </div>
          )
        })}
      </div>
    </pre>
  )
}

export function WorkspaceFileTabPane({
  tab,
  agentRelRoot,
  onOpenPathTab,
  onOpenInFiles,
}: {
  tab: WorkspaceFileTab
  agentRelRoot: string
  onOpenPathTab: (path: string, kind: 'file' | 'directory', lineStart?: number) => void
  onOpenInFiles: (path: string, line?: number) => void
}) {
  const isMarkdown = tab.kind === 'file' && isMarkdownPath(tab.path)
  const useViewerHost = tab.kind === 'file' && !tab.editMode && !tab.lineStart
  const fileName = tab.path.split('/').pop() || tab.path
  const [mode, setMode] = useState<'preview' | 'source'>(
    isMarkdown && !tab.lineStart && !tab.editMode ? 'preview' : 'source',
  )
  const [editing, setEditing] = useState(Boolean(tab.editMode))
  const [draft, setDraft] = useState('')
  const [saving, setSaving] = useState(false)
  const [saveNotice, setSaveNotice] = useState('')
  const [saveError, setSaveError] = useState('')
  const [wrap, setWrap] = useState(false)
  const [copied, setCopied] = useState(false)
  const [loaded, setLoaded] = useState<LoadedTab>({ state: 'loading' })

  useEffect(() => {
    setEditing(Boolean(tab.editMode))
    setSaveNotice('')
    setSaveError('')
    if (isMarkdown) {
      setMode(tab.lineStart || tab.editMode ? 'source' : 'preview')
    }
  }, [isMarkdown, tab.path, tab.lineStart, tab.editMode])

  useEffect(() => {
    if (!saveNotice) return
    const timer = window.setTimeout(() => setSaveNotice(''), 1800)
    return () => window.clearTimeout(timer)
  }, [saveNotice])

  useEffect(() => {
    if (!copied) return
    const timer = window.setTimeout(() => setCopied(false), 1200)
    return () => window.clearTimeout(timer)
  }, [copied])

  useEffect(() => {
    if (useViewerHost) return
    const controller = new AbortController()
    let cancelled = false
    let objectUrl = ''
    setLoaded({ state: 'loading' })

    void (async () => {
      try {
        if (tab.kind === 'directory') {
          const response = await fetch(listUrl(tab.client, tab.path), {
            cache: 'no-store',
            signal: controller.signal,
          })
          if (!response.ok) {
            if (!cancelled) setLoaded({ state: 'empty', message: '目录没有读到。' })
            return
          }
          const body = (await response.json().catch(() => null)) as { items?: unknown } | null
          if (cancelled) return
          const rawItems = Array.isArray(body?.items) ? body.items : []
          const items: DirectoryItem[] = rawItems.flatMap((row) => {
            if (!row || typeof row !== 'object') return []
            const entry = row as Record<string, unknown>
            if (
              typeof entry.name !== 'string' ||
              typeof entry.path !== 'string' ||
              (entry.kind !== 'file' && entry.kind !== 'directory')
            ) {
              return []
            }
            return [
              {
                name: entry.name,
                path: entry.path,
                kind: entry.kind,
                size: typeof entry.size === 'number' ? entry.size : 0,
              },
            ]
          })
          items.sort((left, right) => {
            if (left.kind !== right.kind) return left.kind === 'directory' ? -1 : 1
            return left.name.localeCompare(right.name, 'zh')
          })
          setLoaded({ state: 'directory', items })
          return
        }

        const response = await fetch(previewUrl(tab.client, tab.path), {
          cache: 'no-store',
          signal: controller.signal,
        })
        if (!response.ok) {
          if (!cancelled) setLoaded({ state: 'empty', message: '这个文件不能直接预览。' })
          return
        }
        const type = response.headers.get('content-type') ?? ''
        if (type.startsWith('image/')) {
          const blob = await response.blob()
          if (cancelled) return
          objectUrl = URL.createObjectURL(blob)
          setLoaded({ state: 'image', url: objectUrl })
          return
        }
        const body = (await response.json().catch(() => null)) as {
          kind?: unknown
          content?: unknown
          revision?: unknown
          writable?: unknown
          max_text_size?: unknown
        } | null
        if (cancelled) return
        if (body?.kind === 'text' && typeof body.content === 'string') {
          const revision = typeof body.revision === 'string' ? body.revision : ''
          setDraft(body.content)
          setLoaded({
            state: 'text',
            content: body.content,
            size: byteLength(body.content),
            revision,
            writable: body.writable !== false,
            maxTextSize: typeof body.max_text_size === 'number' ? body.max_text_size : 512 * 1024,
          })
          return
        }
        setLoaded({ state: 'empty', message: '这个文件暂不支持文本预览，可在文件管理中查看。' })
      } catch (cause) {
        if (cause instanceof DOMException && cause.name === 'AbortError') return
        if (!cancelled) setLoaded({ state: 'empty', message: '预览没有读到。' })
      }
    })()

    return () => {
      cancelled = true
      controller.abort()
      if (objectUrl) URL.revokeObjectURL(objectUrl)
    }
  }, [tab.client, tab.kind, tab.path, useViewerHost])

  const breadcrumbs = useMemo(() => {
    const crumbs: Array<{ label: string; path: string; isLast: boolean }> = []
    if (agentRelRoot && (tab.path === agentRelRoot || tab.path.startsWith(`${agentRelRoot}/`))) {
      const rootLabel = agentRelRoot.split('/').pop() || '工作区'
      const remainder = tab.path === agentRelRoot ? [] : tab.path.slice(agentRelRoot.length + 1).split('/')
      crumbs.push({ label: rootLabel, path: agentRelRoot, isLast: remainder.length === 0 })
      let acc = agentRelRoot
      remainder.forEach((seg, idx) => {
        acc = `${acc}/${seg}`
        crumbs.push({ label: seg, path: acc, isLast: idx === remainder.length - 1 })
      })
      return crumbs
    }
    const parts = tab.path.split('/').filter(Boolean)
    let acc = ''
    parts.forEach((seg, idx) => {
      acc = acc ? `${acc}/${seg}` : seg
      crumbs.push({ label: seg, path: acc, isLast: idx === parts.length - 1 })
    })
    return crumbs
  }, [agentRelRoot, tab.path])

  const markdownComponents = useMemo(() => {
    const openTarget = (target: WorkspacePathTarget) => {
      onOpenPathTab(
        target.path,
        target.isDirectory ? 'directory' : 'file',
        target.lineStart,
      )
    }
    const codeComponents = createMarkdownCodeComponents({
      compact: false,
      mine: false,
      onOpenFile: openTarget,
    })
    return {
      ...codeComponents,
      a: ({ href, children }: { href?: string; children?: ReactNode }) => {
        const rel = typeof href === 'string' ? resolveDocRelativePath(tab.path, href) : null
        const target = rel ? parseWorkspacePathTarget(rel, true) : null
        if (target) {
          return (
            <a
              href={href}
              className="text-link hover:underline [overflow-wrap:anywhere]"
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
                openTarget(target)
              }}
            >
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
    }
  }, [onOpenPathTab, tab.path])

  const textContent = loaded.state === 'text' ? loaded.content : ''
  const isWritable = loaded.state === 'text' && loaded.writable
  const isDirty = loaded.state === 'text' && draft !== loaded.content
  const tooBig = loaded.state === 'text' && byteLength(draft) > loaded.maxTextSize
  const lineCount =
    loaded.state === 'text' && (editing ? draft : textContent)
      ? (editing ? draft : textContent).split('\n').length
      : 0
  const showSource = !isMarkdown || mode === 'source'

  function copyContent(source: string) {
    if (!source) return
    void copyTextToClipboard(source).then((ok) => {
      if (ok) setCopied(true)
    })
  }

  async function saveDraftWith(
    revision: string,
    writable: boolean,
    maxTextSize: number,
    contentBefore: string,
    onSaved: (nextRevision: string) => void,
  ) {
    if (!writable || saving || draft === contentBefore || byteLength(draft) > maxTextSize) return
    setSaving(true)
    setSaveError('')
    setSaveNotice('')
    try {
      const saved = await saveTextFileApi(tab.client, tab.path, draft, revision || undefined)
      onSaved(saved.revision || revision)
      setSaveNotice('已保存')
    } catch (cause) {
      setSaveError(cause instanceof Error ? cause.message : '保存失败')
    } finally {
      setSaving(false)
    }
  }

  async function onSave() {
    if (loaded.state !== 'text') return
    await saveDraftWith(
      loaded.revision,
      loaded.writable,
      loaded.maxTextSize,
      loaded.content,
      (nextRevision) => {
        setLoaded({
          ...loaded,
          content: draft,
          size: byteLength(draft),
          revision: nextRevision,
        })
      },
    )
  }

  function renderTextControls(payload: TextPayload, reload?: () => void) {
    const dirty = draft !== payload.content
    const oversized = byteLength(draft) > payload.maxTextSize
    const lines = (editing ? draft : payload.content) ? (editing ? draft : payload.content).split('\n').length : 0
    return (
      <>
        {saveError ? (
          <span className="hidden max-w-44 shrink-0 truncate text-[11px] text-destructive sm:inline" title={saveError}>
            {saveError}
          </span>
        ) : saveNotice ? (
          <span className="hidden shrink-0 text-[11px] text-emerald-400 sm:inline">{saveNotice}</span>
        ) : editing && dirty ? (
          <span className="hidden shrink-0 text-[11px] text-amber-400 sm:inline">未保存</span>
        ) : (
          <span className="hidden shrink-0 text-[11px] tabular-nums text-muted-foreground sm:inline">
            {lines} 行 · {formatFileSize(byteLength(payload.content))}
          </span>
        )}
        {payload.writable ? (
          editing ? (
            <>
              <button
                type="button"
                disabled={saving}
                className="inline-flex h-6 items-center rounded border border-border px-2 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:opacity-40"
                onClick={() => {
                  setDraft(payload.content)
                  setEditing(false)
                  setSaveError('')
                }}
              >
                取消
              </button>
              <button
                type="button"
                disabled={!dirty || saving || oversized}
                title="保存（Ctrl+S）"
                className="inline-flex h-6 items-center gap-1 rounded bg-primary px-2 text-[11px] font-medium text-primary-foreground transition-colors hover:bg-primary/90 disabled:opacity-45"
                onClick={() => {
                  if (reload) {
                    void saveDraftWith(
                      payload.revision,
                      payload.writable,
                      payload.maxTextSize,
                      payload.content,
                      () => {
                        reload()
                        setEditing(false)
                      },
                    )
                  } else {
                    void onSave()
                  }
                }}
              >
                {saving ? <Loader2 size={11.5} className="animate-spin" /> : <Save size={11.5} strokeWidth={1.6} />}
                <span>{saving ? '保存中…' : '保存'}</span>
              </button>
            </>
          ) : (
            <button
              type="button"
              aria-label="编辑文件"
              className="inline-flex h-6 items-center gap-1 rounded px-2 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              onClick={() => {
                setDraft(payload.content)
                setEditing(true)
                setSaveError('')
                if (isMarkdown) setMode('source')
              }}
            >
              <SquarePen size={12} strokeWidth={1.5} />
              <span className="hidden sm:inline">编辑</span>
            </button>
          )
        ) : null}

        {!editing && isMarkdown ? (
          <div
            className="inline-flex h-6 overflow-hidden rounded-md border border-border bg-background/60"
            role="group"
            aria-label="Markdown 视图"
          >
            <button
              type="button"
              className={`px-2 text-[11px] transition-colors ${
                mode === 'preview'
                  ? 'bg-muted font-medium text-foreground'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
              onClick={() => setMode('preview')}
            >
              预览
            </button>
            <button
              type="button"
              className={`border-s border-border px-2 text-[11px] transition-colors ${
                mode === 'source'
                  ? 'bg-muted font-medium text-foreground'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
              onClick={() => setMode('source')}
            >
              源码
            </button>
          </div>
        ) : null}

        {showSource ? (
          <button
            type="button"
            aria-label={wrap ? '取消自动换行' : '自动换行'}
            aria-pressed={wrap}
            className={`inline-flex h-6 items-center gap-1 rounded px-2 text-[11px] transition-colors ${
              wrap
                ? 'bg-accent text-foreground'
                : 'text-muted-foreground hover:bg-accent hover:text-foreground'
            }`}
            onClick={() => setWrap((value) => !value)}
          >
            <WrapText size={12} strokeWidth={1.5} />
            <span className="hidden sm:inline">{wrap ? '换行开' : '换行'}</span>
          </button>
        ) : null}

        <button
          type="button"
          aria-label={copied ? '已复制文件内容' : '复制文件内容'}
          className="inline-flex h-6 items-center gap-1 rounded px-2 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          onClick={() => copyContent(editing ? draft : payload.content)}
        >
          {copied ? <Check size={12} strokeWidth={1.5} /> : <Copy size={12} strokeWidth={1.5} />}
          <span className="hidden sm:inline">{copied ? '已复制' : '复制'}</span>
        </button>
      </>
    )
  }

  function renderTextBody(payload: TextPayload, reload?: () => void) {
    if (editing && payload.writable) {
      return (
        <textarea
          value={draft}
          aria-label={`编辑 ${tab.path}`}
          spellCheck={false}
          autoCorrect="off"
          autoCapitalize="off"
          onChange={(event) => {
            setDraft(event.target.value)
            if (saveError) setSaveError('')
            if (saveNotice) setSaveNotice('')
          }}
          onKeyDown={(event) => {
            if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 's') {
              event.preventDefault()
              if (reload) {
                void saveDraftWith(
                  payload.revision,
                  payload.writable,
                  payload.maxTextSize,
                  payload.content,
                  () => {
                    reload()
                    setEditing(false)
                  },
                )
              } else {
                void onSave()
              }
              return
            }
            if (event.key === 'Tab') {
              event.preventDefault()
              const area = event.currentTarget
              const start = area.selectionStart
              const end = area.selectionEnd
              const next = `${draft.slice(0, start)}  ${draft.slice(end)}`
              setDraft(next)
              requestAnimationFrame(() => {
                area.selectionStart = start + 2
                area.selectionEnd = start + 2
              })
            }
          }}
          style={{ tabSize: 4 }}
          className="block h-full min-h-full w-full resize-none border-0 bg-background px-4 py-3 font-mono text-[13px] leading-5 text-foreground outline-none"
        />
      )
    }
    if (isMarkdown && mode === 'preview') {
      return (
        <BlocksThemeProvider theme={blocksTheme}>
          <div className="markdown-preview mx-auto max-w-3xl px-6 py-5 text-[14.5px] leading-relaxed text-foreground">
            <Markdown
              remarkPlugins={markdownRemarkPlugins}
              rehypePlugins={markdownRehypePlugins}
              theme={tabMarkdownTheme}
              customComponents={markdownComponents}
            >
              {payload.content}
            </Markdown>
          </div>
        </BlocksThemeProvider>
      )
    }
    return (
      <HighlightedSourceBody
        content={payload.content}
        path={tab.path}
        wrap={wrap}
        lineStart={tab.lineStart}
        lineEnd={tab.lineEnd}
      />
    )
  }

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col bg-background">
      <div className="flex h-9 shrink-0 items-center gap-2 border-b border-border bg-card/45 px-3.5 text-xs">
        <div
          className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto font-mono text-muted-foreground"
          title={tab.path}
        >
          {breadcrumbs.map((crumb, index) => (
            <Fragment key={crumb.path}>
              {index > 0 ? <span className="text-muted-foreground/50">/</span> : null}
              {crumb.isLast ? (
                <span className="truncate font-medium text-foreground">{crumb.label}</span>
              ) : (
                <button
                  type="button"
                  className="shrink-0 truncate rounded px-1 py-0.5 text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                  onClick={() => onOpenPathTab(crumb.path, 'directory')}
                >
                  {crumb.label}
                </button>
              )}
            </Fragment>
          ))}
        </div>

        {!useViewerHost && (
          <>
            {saveError ? (
              <span className="hidden max-w-44 shrink-0 truncate text-[11px] text-destructive sm:inline" title={saveError}>
                {saveError}
              </span>
            ) : saveNotice ? (
              <span className="hidden shrink-0 text-[11px] text-emerald-400 sm:inline">{saveNotice}</span>
            ) : isDirty ? (
              <span className="hidden shrink-0 text-[11px] text-amber-400 sm:inline">未保存</span>
            ) : loaded.state === 'text' ? (
              <span className="hidden shrink-0 text-[11px] tabular-nums text-muted-foreground sm:inline">
                {lineCount} 行 · {formatFileSize(loaded.size)}
              </span>
            ) : loaded.state === 'directory' ? (
              <span className="hidden shrink-0 text-[11px] tabular-nums text-muted-foreground sm:inline">
                {loaded.items.length} 项
              </span>
            ) : null}

            <div className="flex shrink-0 items-center gap-1">
              {loaded.state === 'text' && isWritable ? (
                editing ? (
                  <>
                    <button
                      type="button"
                      disabled={saving}
                      className="inline-flex h-6 items-center rounded border border-border px-2 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:opacity-40"
                      onClick={() => {
                        setDraft(loaded.content)
                        setEditing(false)
                        setSaveError('')
                      }}
                    >
                      取消
                    </button>
                    <button
                      type="button"
                      disabled={!isDirty || saving || tooBig}
                      title="保存（Ctrl+S）"
                      className="inline-flex h-6 items-center gap-1 rounded bg-primary px-2 text-[11px] font-medium text-primary-foreground transition-colors hover:bg-primary/90 disabled:opacity-45"
                      onClick={() => void onSave()}
                    >
                      {saving ? <Loader2 size={11.5} className="animate-spin" /> : <Save size={11.5} strokeWidth={1.6} />}
                      <span>{saving ? '保存中…' : '保存'}</span>
                    </button>
                  </>
                ) : (
                  <button
                    type="button"
                    aria-label="编辑文件"
                    className="inline-flex h-6 items-center gap-1 rounded px-2 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                    onClick={() => {
                      setDraft(loaded.content)
                      setEditing(true)
                      setSaveError('')
                      if (isMarkdown) setMode('source')
                    }}
                  >
                    <SquarePen size={12} strokeWidth={1.5} />
                    <span className="hidden sm:inline">编辑</span>
                  </button>
                )
              ) : null}

              {!editing && isMarkdown && loaded.state === 'text' ? (
                <div
                  className="inline-flex h-6 overflow-hidden rounded-md border border-border bg-background/60"
                  role="group"
                  aria-label="Markdown 视图"
                >
                  <button
                    type="button"
                    className={`px-2 text-[11px] transition-colors ${
                      mode === 'preview'
                        ? 'bg-muted font-medium text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                    onClick={() => setMode('preview')}
                  >
                    预览
                  </button>
                  <button
                    type="button"
                    className={`border-s border-border px-2 text-[11px] transition-colors ${
                      mode === 'source'
                        ? 'bg-muted font-medium text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                    onClick={() => setMode('source')}
                  >
                    源码
                  </button>
                </div>
              ) : null}

              {loaded.state === 'text' && showSource ? (
                <button
                  type="button"
                  aria-label={wrap ? '取消自动换行' : '自动换行'}
                  aria-pressed={wrap}
                  className={`inline-flex h-6 items-center gap-1 rounded px-2 text-[11px] transition-colors ${
                    wrap
                      ? 'bg-accent text-foreground'
                      : 'text-muted-foreground hover:bg-accent hover:text-foreground'
                  }`}
                  onClick={() => setWrap((value) => !value)}
                >
                  <WrapText size={12} strokeWidth={1.5} />
                  <span className="hidden sm:inline">{wrap ? '换行开' : '换行'}</span>
                </button>
              ) : null}

              {loaded.state === 'text' ? (
                <button
                  type="button"
                  aria-label={copied ? '已复制文件内容' : '复制文件内容'}
                  className="inline-flex h-6 items-center gap-1 rounded px-2 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                  onClick={() => copyContent(editing ? draft : textContent)}
                >
                  {copied ? <Check size={12} strokeWidth={1.5} /> : <Copy size={12} strokeWidth={1.5} />}
                  <span className="hidden sm:inline">{copied ? '已复制' : '复制'}</span>
                </button>
              ) : null}
            </div>
          </>
        )}

        <button
          type="button"
          className="inline-flex h-6 shrink-0 items-center gap-1 rounded border border-border-accent px-2 text-[11px] text-foreground transition-colors hover:bg-muted"
          onClick={() => onOpenInFiles(tab.path, tab.lineStart)}
        >
          <FolderOpen size={12} strokeWidth={1.5} className="text-muted-foreground" />
          <span>文件管理</span>
        </button>
      </div>

      {useViewerHost ? (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          <ViewerHost
            client={tab.client}
            path={tab.path}
            name={fileName}
            renderCodeOrMarkdown={({ text, reload }) => (
              <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
                <div className="flex h-8 shrink-0 items-center justify-end gap-1.5 border-b border-border/60 bg-card/20 px-3 text-xs">
                  {renderTextControls(text, reload)}
                </div>
                <div className="min-h-0 flex-1 overflow-auto bg-background">
                  {renderTextBody(text, reload)}
                </div>
              </div>
            )}
          />
        </div>
      ) : (
        <div className="min-h-0 flex-1 overflow-auto bg-background">
          {loaded.state === 'loading' ? (
            <p className="p-6 text-sm text-muted-foreground">正在读取…</p>
          ) : null}

          {loaded.state === 'text'
            ? renderTextBody({
                content: loaded.content,
                revision: loaded.revision,
                writable: loaded.writable,
                maxTextSize: loaded.maxTextSize,
              })
            : null}

        {loaded.state === 'image' ? (
          <div className="flex h-full items-center justify-center p-6">
            <img src={loaded.url} alt={tab.path} className="max-h-full max-w-full object-contain" />
          </div>
        ) : null}

        {loaded.state === 'directory' ? (
          loaded.items.length === 0 ? (
            <p className="p-6 text-sm text-muted-foreground">（空目录）</p>
          ) : (
            <div className="mx-auto max-w-4xl divide-y divide-border/50 py-1">
              {loaded.items.map((item) => (
                <button
                  key={item.path}
                  type="button"
                  className="flex w-full items-center gap-2.5 px-4 py-2 text-left transition-colors hover:bg-muted/60"
                  onClick={() => onOpenPathTab(item.path, item.kind)}
                >
                  <EntryIcon name={item.name} kind={item.kind} />
                  <span className="min-w-0 flex-1 truncate font-mono text-[13px] text-foreground">
                    {item.name}
                    {item.kind === 'directory' ? '/' : ''}
                  </span>
                  <span className="shrink-0 font-mono text-[11px] tabular-nums text-muted-foreground">
                    {item.kind === 'file' ? formatFileSize(item.size) : ''}
                  </span>
                </button>
              ))}
            </div>
          )
        ) : null}

        {loaded.state === 'empty' ? (
          <div className="flex h-full flex-col items-center justify-center gap-3 p-6 text-center">
            <p className="text-sm text-muted-foreground">{loaded.message}</p>
            <button
              type="button"
              className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border-accent px-3 text-xs text-foreground hover:bg-muted"
              onClick={() => onOpenInFiles(tab.path, tab.lineStart)}
            >
              <FolderOpen size={13} strokeWidth={1.5} className="text-muted-foreground" />
              <span>打开文件管理</span>
            </button>
          </div>
        ) : null}
        </div>
      )}
    </div>
  )
}
