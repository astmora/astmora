import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, useNavigate } from '@tanstack/react-router'
import { useTabRouteSearch } from '@/lib/tab-route-context'
import {
  ArrowLeft as WbArrowLeft,
  ArrowRight as WbArrowRight,
  ArrowUp as WbArrowUp,
  BookOpen as WbBookOpen,
  Check as WbCheck,
  ChevronDown as WbChevronDown,
  Clock as WbClock,
  Columns3 as WbColumns3,
  Eye as WbEye,
  EyeOff as WbEyeOff,
  FolderPlus as WbFolderPlus,
  Globe as WbGlobe,
  LayoutGrid as WbLayoutGrid,
  List as WbList,
  PanelRight as WbPanelRight,
  Plus as WbPlus,
  Share2 as WbShare2,
  SortAsc as WbSortAsc,
  SortDesc as WbSortDesc,
  Star as WbStar,
  Tag as WbTag,
  Trash2 as WbTrash2,
  Upload as WbUpload,
  X as WbX,
} from 'lucide-react'
import { FileExplorerViews } from '@/components/files/FileExplorerViews'
import { FileInspectorPanel } from '@/components/files/FileInspectorPanel'
import { FileSearchPanel } from '@/components/files/FileSearchPanel'
import { FileShareDialog, FileSharesListView } from '@/components/files/FileShareDialog'
import { FileTrashView } from '@/components/files/FileTrashView'
import { FileUploadDrawer, OfflineFetchDialog, type UploadTaskItem } from '@/components/files/FileUploadDrawer'
import { ViewerHost } from '@/components/files/viewers/ViewerHost'
import { NEW_FILE_TEMPLATES } from '@/lib/file-viewers'
import { randomUuid } from '@/lib/random-id'
import {
  ChevronDown,
  ChevronRight,
  ClipboardPaste,
  Copy,
  CopyPlus,
  Download,
  FileArchive,
  FileAudio,
  FileCode,
  FileCog,
  FileImage,
  FileJson,
  FilePlus,
  FileSpreadsheet,
  FileTerminal,
  FileText,
  FileType,
  FileVideo,
  Folder,
  FolderInput,
  FolderOpen,
  FolderPlus,
  Link2,
  Pencil,
  RefreshCw,
  Scissors,
  Search,
  Share2,
  Trash2,
  Upload,
  type LucideIcon,
} from 'lucide-react'
import { chatTheme, Markdown, type MarkdownTheme } from 'reachat'
import { ThemeProvider as BlocksThemeProvider, theme as blocksTheme } from 'reablocks'
import remarkGfm from 'remark-gfm'
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { createPortal } from 'react-dom'

import { dedupePeerClients, isJoinedFileClient, listClients } from '@/client'
import {
  FileActionContextMenu,
  FileActionDialog,
  type ContextMenuEntry,
  type FileDialogEntry,
  type FileDialogState,
} from '@/components/file-context-menu'
import { createMarkdownCodeComponents } from '@/components/markdown-code'
import { PhoneBar } from '@/components/phone-bar'
import { Separator } from '@/components/ui/separator'
import { SidebarTrigger, useSidebar } from '@/components/ui/sidebar'
import {
  copyFileApi,
  createFileApi,
  deleteFileApi,
  downloadFileApi,
  isDriveListRoot,
  isWindowsDriveRoot,
  joinFilePath,
  mkdirApi,
  parentFilePath,
  renameFileApi,
  suggestDuplicateName,
  uploadFileApi,
  useFileClipboard,
  batchFileOpsApi,
  chunkedUploadFileApi,
  listVirtualViewApi,
  searchWorkspaceFilesApi,
  updateFileMetaApi,
  type DroppedUploadItem,
  type ExtendedFileEntry,
  type FileSearchHit,
  type FileSortField,
  type FileViewMode,
} from '@/lib/file-ops'
import { highlightCode, languageFromPath, type HighlightStyle } from '@/lib/highlight'
import { cleanDisplayPath } from '@/lib/utils'
import {
  activeSpaceSummary,
  apiUrl,
  HOSTS_UPDATED_EVENT,
  SPACE_SWITCHED_EVENT,
  type ActiveSpaceSummary,
} from '@/server-base'

type FileEntry = ExtendedFileEntry

type FileListing = {
  path: string
  rootPath: string
  items: FileEntry[]
  total: number
  nextOffset: number | null
}

const CODE_EXT = new Set('ts tsx js jsx mjs cjs py rs go java c h cpp hpp cc hh cs php rb swift kt kts vue svelte sql lua zig scala dart css scss less html htm xml'.split(' '))
const DATA_EXT = new Set('json yaml yml toml xml ini cfg conf'.split(' '))
const IMAGE_EXT = new Set('png jpg jpeg gif webp svg bmp ico avif heic'.split(' '))
const AUDIO_EXT = new Set('mp3 wav ogg flac m4a aac opus'.split(' '))
const VIDEO_EXT = new Set('mp4 webm mov mkv avi m4v'.split(' '))
const ARCHIVE_EXT = new Set('zip tar gz tgz bz2 7z rar xz'.split(' '))
const SHELL_EXT = new Set('sh bash zsh ps1 fish'.split(' '))
const SHEET_EXT = new Set('csv tsv xls xlsx'.split(' '))
const DOC_EXT = new Set('md mdx txt rst adoc'.split(' '))
const CONFIG_EXT = new Set('env lock editorconfig gitignore npmrc nvmrc dockerfile makefile'.split(' '))

const SAVE_ERROR: Record<string, string> = {
  write_forbidden: '这里不能保存。',
  write_forbidden_remote: '从这台机器以外保存被关掉了。',
  write_token_unavailable: '保存还没准备好，先刷新页面再试。',
  file_revision_conflict: '文件已经变了。重新读取后再改。',
  text_too_large: '内容太长，不能保存。',
  preview_unsupported: '内容里有不能保存的字符。',
  file_type_restricted: '这个文件不能按文本保存。',
  file_managed_path: '这个位置不能改。',
  client_offline: '这台客户端不在线。',
  client_not_found: '没有这个客户端。',
  client_command_failed: '客户端没有完成命令。',
  path_not_relative: '路径不能超出这台客户端的工作区。',
  preview_too_large: '文件太大，不能在这里保存。',
}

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

function asEntry(value: unknown): FileEntry | null {
  if (!value || typeof value !== 'object') return null
  const row = value as Record<string, unknown>
  if (typeof row.name !== 'string' || typeof row.path !== 'string') return null
  if (row.kind !== 'file' && row.kind !== 'directory') return null
  return {
    name: row.name,
    path: row.path,
    kind: row.kind,
    size: typeof row.size === 'number' ? row.size : 0,
    modifiedAt: typeof row.modified_at === 'string' ? row.modified_at : '',
    revision: typeof row.revision === 'string' ? row.revision : '',
    category: typeof row.category === 'string' ? row.category : undefined,
    starred: row.starred === true,
    tags: Array.isArray(row.tags) ? row.tags.filter((t): t is string => typeof t === 'string') : [],
    lockedBy:
      typeof row.locked_by === 'string'
        ? row.locked_by
        : typeof row.lockedBy === 'string'
          ? row.lockedBy
          : null,
  }
}

async function listDirectory(
  client: string,
  path: string,
  offset: number,
  q = '',
  opts?: { sort?: FileSortField; descending?: boolean; showHidden?: boolean },
): Promise<FileListing> {
  const params = new URLSearchParams({
    path,
    q,
    sort: opts?.sort ?? 'name',
    descending: opts?.descending ? 'true' : 'false',
    limit: '500',
    offset: String(offset),
  })
  if (opts?.showHidden) params.set('show_hidden', 'true')
  const url = client
    ? apiUrl(`/api/clients/${encodeURIComponent(client)}/files?${params}`)
    : apiUrl(`/api/files?${params}`)
  const response = await fetch(url, { cache: 'no-store' })
  if (!response.ok) {
    const body = (await response.json().catch(() => null)) as { error?: string } | null
    const code = body?.error ?? ''
    if (code === 'client_offline') throw new Error('这台客户端不在线')
    if (code === 'client_not_found') throw new Error('没有这个客户端')
    throw new Error('目录没有读到')
  }
  const body: unknown = await response.json()
  if (!body || typeof body !== 'object') throw new Error('目录没有读到')
  const row = body as Record<string, unknown>
  const items = Array.isArray(row.items)
    ? row.items.flatMap((item) => {
        const entry = asEntry(item)
        return entry ? [entry] : []
      })
    : []
  return {
    path: typeof row.path === 'string' ? row.path : path,
    rootPath: typeof row.root_path === 'string' ? row.root_path : '',
    items,
    total: typeof row.total === 'number' ? row.total : items.length,
    nextOffset: typeof row.next_offset === 'number' ? row.next_offset : null,
  }
}

function fileHref(client: string, action: '/download' | '/content' | '/preview', path: string) {
  const params = new URLSearchParams({ path })
  if (client) {
    return apiUrl(`/api/clients/${encodeURIComponent(client)}/files${action}?${params}`)
  }
  return apiUrl(`/api/files${action}?${params}`)
}

function fileSize(size: number) {
  if (size < 1024) return `${size} B`
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(size >= 10 * 1024 ? 0 : 1)} KB`
  return `${(size / 1024 / 1024).toFixed(1)} MB`
}

function when(value: string) {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return ''
  return date.toLocaleString('zh-CN', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' })
}

function fileExtension(name: string) {
  const base = name.split('/').pop() ?? name
  const lower = base.toLowerCase()
  if (lower.startsWith('.') && !lower.slice(1).includes('.')) return lower.slice(1)
  const dot = lower.lastIndexOf('.')
  if (dot <= 0) return lower === 'dockerfile' || lower === 'makefile' ? lower : ''
  return lower.slice(dot + 1)
}

const LANG_TONE: Record<string, string> = {
  ts: 'var(--hl-keyword)',
  tsx: 'var(--hl-keyword)',
  js: 'var(--hl-number)',
  jsx: 'var(--hl-number)',
  mjs: 'var(--hl-number)',
  cjs: 'var(--hl-number)',
  py: 'var(--hl-string)',
  rs: 'var(--hl-class)',
  go: 'var(--hl-function)',
  java: 'var(--hl-class)',
  c: 'var(--hl-number)',
  cpp: 'var(--hl-number)',
  cs: 'var(--hl-class)',
  kt: 'var(--hl-function)',
  php: 'var(--hl-keyword)',
  css: 'var(--hl-type)',
  scss: 'var(--hl-type)',
  less: 'var(--hl-type)',
  html: 'var(--hl-keyword)',
  vue: 'var(--brand)',
  svelte: 'var(--hl-keyword)',
  sql: 'var(--hl-operator)',
  json: 'var(--hl-number)',
  yaml: 'var(--hl-literal)',
  yml: 'var(--hl-literal)',
  toml: 'var(--hl-property)',
  md: 'var(--hl-comment)',
  mdx: 'var(--hl-comment)',
  sh: 'var(--hl-string)',
  bash: 'var(--hl-string)',
  zsh: 'var(--hl-string)',
}

function fileIconFor(name: string): { Icon: LucideIcon; color: string } {
  const ext = fileExtension(name)
  const tone = LANG_TONE[ext]
  if (IMAGE_EXT.has(ext)) return { Icon: FileImage, color: tone ?? 'var(--hl-class)' }
  if (AUDIO_EXT.has(ext)) return { Icon: FileAudio, color: tone ?? 'var(--hl-type)' }
  if (VIDEO_EXT.has(ext)) return { Icon: FileVideo, color: tone ?? 'var(--hl-keyword)' }
  if (ARCHIVE_EXT.has(ext)) return { Icon: FileArchive, color: tone ?? 'var(--hl-operator)' }
  if (SHELL_EXT.has(ext)) return { Icon: FileTerminal, color: tone ?? 'var(--hl-string)' }
  if (SHEET_EXT.has(ext)) return { Icon: FileSpreadsheet, color: tone ?? 'var(--brand)' }
  if (ext === 'pdf') return { Icon: FileType, color: 'var(--destructive)' }
  if (DATA_EXT.has(ext)) return { Icon: FileJson, color: tone ?? 'var(--hl-number)' }
  if (CODE_EXT.has(ext)) return { Icon: FileCode, color: tone ?? 'var(--hl-function)' }
  if (CONFIG_EXT.has(ext)) return { Icon: FileCog, color: tone ?? 'var(--hl-property)' }
  if (DOC_EXT.has(ext)) return { Icon: FileType, color: tone ?? 'var(--hl-comment)' }
  return { Icon: FileText, color: tone ?? 'var(--muted-foreground)' }
}

function fileBadge(name: string): { label: string; color: string } | null {
  const ext = fileExtension(name)
  if (!ext || ext.length > 4) return null
  return { label: ext, color: LANG_TONE[ext] ?? fileIconFor(name).color }
}

function lineGutter(lineCount: number) {
  return `${String(Math.max(lineCount, 1)).length + 2}ch`
}

function FileGlyph({ name, size, open }: { name: string; size: number; open?: boolean }) {
  if (open !== undefined) {
    const Icon = open ? FolderOpen : Folder
    return <Icon size={size} className="shrink-0" style={{ color: 'var(--brand)' }} aria-hidden />
  }
  const { Icon, color } = fileIconFor(name)
  return <Icon size={size} className="shrink-0" style={{ color }} aria-hidden />
}

function byteLength(value: string) {
  return new TextEncoder().encode(value).length
}

function parentPath(path: string) {
  const parts = path.split('/').filter(Boolean)
  parts.pop()
  return parts.join('/')
}

function directoryOpen(dir: string, selected: string, manual: Record<string, boolean>) {
  if (dir === '') return true
  if (Object.prototype.hasOwnProperty.call(manual, dir)) return manual[dir]
  if (!selected) return false
  return selected === dir || selected.startsWith(`${dir}/`)
}

function CodeLines({
  content,
  path,
  activeLine = null,
}: {
  content: string
  path: string
  activeLine?: number | null
}) {
  const containerRef = useRef<HTMLDivElement>(null)
  const lines = useMemo(() => highlightCode(content, languageFromPath(path)), [content, path])
  const gutter = lineGutter(lines.length)

  useEffect(() => {
    if (activeLine == null || !containerRef.current) return
    const target = containerRef.current.querySelector<HTMLElement>(`[data-code-line="${activeLine}"]`)
    target?.scrollIntoView({ block: 'center' })
  }, [activeLine, path, lines.length])

  return (
    <div ref={containerRef} className="w-max min-w-full">
      {lines.map((tokens, index) => (
        <div
          key={index}
          data-code-line={index}
          className={`grid min-h-5 ${activeLine === index ? 'border-s-2 border-brand-bright bg-accent/80' : ''}`}
          style={{ gridTemplateColumns: `${gutter} max-content` }}
        >
          <span className="select-none pe-[1.5ch] text-right text-muted-foreground tabular-nums">{index + 1}</span>
          <span className="whitespace-pre pe-4">
            {tokens.length === 0
              ? ' '
              : tokens.map((token, tokenIndex) =>
                  token.style ? (
                    <span key={tokenIndex} style={{ color: COLOR[token.style] }}>
                      {token.text}
                    </span>
                  ) : (
                    <span key={tokenIndex}>{token.text}</span>
                  ),
                )}
          </span>
        </div>
      ))}
    </div>
  )
}

function TextPreview({
  content,
  path,
  activeLine = null,
}: {
  content: string
  path: string
  activeLine?: number | null
}) {
  if (!content) return <p className="p-4 text-sm text-muted-foreground">（空文件）</p>
  return (
    <pre className="m-0 min-h-0 flex-1 overflow-auto py-3 font-mono text-[13px] leading-5" style={{ tabSize: 4 }}>
      <CodeLines content={content} path={path} activeLine={activeLine} />
    </pre>
  )
}

function isMarkdownPath(path: string) {
  const ext = fileExtension(path)
  return ext === 'md' || ext === 'mdx'
}

function resolveRelativePath(markdownPath: string, ref: string) {
  if (!ref || /^(?:[a-z][a-z0-9+.-]*:|\/\/|#)/i.test(ref)) return null
  const base = ref.startsWith('/') ? '' : parentPath(markdownPath)
  const stack: string[] = []
  for (const part of `${base}/${ref}`.split('/')) {
    if (!part || part === '.') continue
    if (part === '..') {
      stack.pop()
      continue
    }
    try {
      stack.push(decodeURIComponent(part))
    } catch {
      stack.push(part)
    }
  }
  const path = stack.join('/')
  return path || null
}

function markdownAssetUrl(client: string, markdownPath: string, src: string | undefined) {
  if (!src || /^(?:[a-z][a-z0-9+.-]*:|\/\/|#)/i.test(src)) return src
  if (client) return undefined
  const path = resolveRelativePath(markdownPath, src)
  return path ? fileHref('', '/content', path) : undefined
}

function resolveMarkdownLink(markdownPath: string, href: string) {
  const trimmed = href.trim()
  if (!trimmed || /^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.test(trimmed)) return null
  const cut = trimmed.search(/[?#]/)
  const raw = cut >= 0 ? trimmed.slice(0, cut) : trimmed
  if (!raw) return null
  return resolveRelativePath(markdownPath, raw)
}

function filePageUrl(path: string, client = '') {
  const url = new URL('/files', window.location.origin)
  url.searchParams.set('path', path)
  if (client) url.searchParams.set('client', client)
  return url.toString()
}

function copyWithTextarea(value: string) {
  const area = document.createElement('textarea')
  area.value = value
  area.setAttribute('readonly', 'true')
  area.style.position = 'fixed'
  area.style.top = '0'
  area.style.left = '0'
  area.style.opacity = '0'
  document.body.appendChild(area)
  area.focus()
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

async function copyText(value: string) {
  const legacy = copyWithTextarea(value)
  if (!window.isSecureContext || !navigator.clipboard?.writeText) return legacy
  try {
    await navigator.clipboard.writeText(value)
    return true
  } catch {
    return legacy
  }
}

const markdownRemarkPlugins = [remarkGfm]
const markdownRehypePlugins: [] = []
const fileMarkdownTheme: MarkdownTheme = {
  ...chatTheme.messages.message.markdown,
  p: 'mb-3 leading-6 whitespace-pre-wrap [overflow-wrap:anywhere] last:mb-0',
  a: 'text-link underline [overflow-wrap:anywhere]',
  inlineCode: 'rounded bg-muted px-1 py-0.5 font-mono text-[0.92em] [overflow-wrap:anywhere]',
  code: 'my-3 max-w-full overflow-x-auto rounded-lg bg-muted p-3 font-mono text-[12px] leading-5',
  toolbar: 'hidden',
  copy: 'hidden',
  ul: 'mb-3 list-disc ps-5',
  ol: 'mb-3 list-decimal ps-5',
  li: 'mb-1 [overflow-wrap:anywhere]',
  h1: 'mb-3 text-xl font-semibold tracking-tight',
  h2: 'mb-2 mt-5 text-lg font-semibold',
  h3: 'mb-2 mt-4 text-base font-semibold',
  h4: 'mb-1 mt-3 text-sm font-semibold',
  h5: 'mb-1 mt-3 text-sm font-medium',
  h6: 'mb-1 mt-3 text-sm font-medium',
  table: 'my-3 w-full border-collapse text-left text-sm',
  th: 'border-b border-border px-2 py-1.5 font-medium [overflow-wrap:anywhere]',
  td: 'border-b border-border/70 px-2 py-1.5 align-top [overflow-wrap:anywhere]',
  hr: 'my-4 border-border',
}

type MarkdownMode = 'preview' | 'split' | 'edit'

function MarkdownModes({ mode, onChange }: { mode: MarkdownMode; onChange: (mode: MarkdownMode) => void }) {
  const items: Array<[MarkdownMode, string]> = [
    ['preview', '预览'],
    ['split', '分栏'],
    ['edit', '编辑'],
  ]
  return (
    <div className="inline-flex h-7 shrink-0 overflow-hidden rounded-lg border border-border" role="group" aria-label="Markdown 视图">
      {items.map(([id, label], index) => (
        <button
          key={id}
          type="button"
          aria-pressed={mode === id}
          className={`px-2.5 text-xs ${index > 0 ? 'border-s border-border' : ''} ${mode === id ? 'bg-accent text-foreground' : 'text-muted-foreground hover:bg-accent/70'}`}
          onClick={() => onChange(id)}
        >
          {label}
        </button>
      ))}
    </div>
  )
}

function MarkdownPreview({
  client,
  content,
  path,
  onOpenPath,
}: {
  client: string
  content: string
  path: string
  onOpenPath: (path: string) => void
}) {
  const components = useMemo(
    () => ({
      ...createMarkdownCodeComponents(),
      a: ({ href, children }: { href?: string; children?: ReactNode }) => {
        const target = typeof href === 'string' ? resolveMarkdownLink(path, href) : null
        if (target) {
          return (
            <a
              href={filePageUrl(target, client)}
              className={fileMarkdownTheme.a}
              onClick={(event) => {
                if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0) return
                event.preventDefault()
                onOpenPath(target)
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
            className={fileMarkdownTheme.a}
            target={external ? '_blank' : undefined}
            rel={external ? 'noreferrer' : undefined}
          >
            {children}
          </a>
        )
      },
      img: ({ src, alt }: { src?: string; alt?: string }) => (
        <img alt={alt ?? ''} src={markdownAssetUrl(client, path, src)} className="my-3 max-h-[32rem] max-w-full rounded-md" />
      ),
      blockquote: ({ children }: { children?: ReactNode }) => (
        <blockquote className="my-3 border-s-2 border-border ps-3 text-muted-foreground">{children}</blockquote>
      ),
    }),
    [client, onOpenPath, path],
  )
  if (!content.trim()) return <p className="min-h-0 flex-1 p-4 text-sm text-muted-foreground">（空文件）</p>
  return (
    <BlocksThemeProvider theme={blocksTheme}>
      <div className="markdown-preview min-h-0 min-w-0 flex-1 overflow-auto px-6 py-5 text-sm text-foreground">
        <div className="max-w-4xl">
          <Markdown
            remarkPlugins={markdownRemarkPlugins}
            rehypePlugins={markdownRehypePlugins}
            theme={fileMarkdownTheme}
            customComponents={components}
          >
            {content}
          </Markdown>
        </div>
      </div>
    </BlocksThemeProvider>
  )
}

function shiftIndent(value: string, start: number, end: number, outdent: boolean) {
  const multi = value.slice(start, end).includes('\n')
  if (!outdent && !multi) {
    const insert = '  '
    return {
      value: value.slice(0, start) + insert + value.slice(end),
      start: start + insert.length,
      end: start + insert.length,
    }
  }
  const from = value.lastIndexOf('\n', Math.max(0, start - 1)) + 1
  let toPoint = end
  if (toPoint > start && value[toPoint - 1] === '\n') toPoint -= 1
  const newline = value.indexOf('\n', Math.max(from, toPoint))
  const to = newline < 0 ? value.length : newline
  const lines = value.slice(from, to).split('\n')
  let cursor = from
  let nextStart = start
  let nextEnd = end
  const nextLines = lines.map((line) => {
    const lineFrom = cursor
    cursor += line.length + 1
    if (outdent) {
      const cut = /^(?: {1,2}|\t)/.exec(line)?.[0].length ?? 0
      if (start > lineFrom) nextStart -= Math.min(cut, start - lineFrom)
      if (end > lineFrom) nextEnd -= Math.min(cut, end - lineFrom)
      return line.slice(cut)
    }
    if (start >= lineFrom) nextStart += 2
    if (end >= lineFrom) nextEnd += 2
    return `  ${line}`
  })
  return {
    value: value.slice(0, from) + nextLines.join('\n') + value.slice(to),
    start: Math.max(from, nextStart),
    end: Math.max(from, nextStart, nextEnd),
  }
}

function HighlightedCode({ content, path }: { content: string; path: string }) {
  const lines = useMemo(() => highlightCode(content, languageFromPath(path)), [content, path])
  return lines.map((tokens, index) => (
    <span key={index}>
      {index > 0 ? '\n' : null}
      {tokens.map((token, tokenIndex) =>
        token.style ? (
          <span key={tokenIndex} style={{ color: COLOR[token.style] }}>
            {token.text}
          </span>
        ) : (
          <span key={tokenIndex}>{token.text}</span>
        ),
      )}
    </span>
  ))
}

function HighlightedEditor({
  path,
  value,
  onChange,
  onSave,
}: {
  path: string
  value: string
  onChange: (value: string) => void
  onSave: () => void
}) {
  const gutterRef = useRef<HTMLPreElement>(null)
  const colorRef = useRef<HTMLPreElement>(null)
  const areaRef = useRef<HTMLTextAreaElement>(null)
  const pending = useRef<{ start: number; end: number } | null>(null)
  const lineCount = Math.max(value.split('\n').length, 1)
  const gutter = lineGutter(lineCount)
  const sync = () => {
    const area = areaRef.current
    if (!area) return
    if (gutterRef.current) gutterRef.current.scrollTop = area.scrollTop
    if (colorRef.current) {
      colorRef.current.scrollTop = area.scrollTop
      colorRef.current.scrollLeft = area.scrollLeft
    }
  }
  useLayoutEffect(() => {
    const area = areaRef.current
    const mark = pending.current
    if (area && mark) {
      pending.current = null
      area.selectionStart = mark.start
      area.selectionEnd = mark.end
    }
    sync()
  })
  return (
    <div className="flex min-h-0 flex-1 overflow-hidden font-mono text-[13px] leading-5">
      <pre
        ref={gutterRef}
        aria-hidden
        className="m-0 shrink-0 select-none overflow-hidden border-e border-border py-3 pe-[1.5ch] text-right text-muted-foreground tabular-nums"
        style={{ width: gutter, tabSize: 4 }}
      >
        {Array.from({ length: lineCount }, (_, index) => String(index + 1)).join('\n')}
      </pre>
      <div className="relative min-h-0 min-w-0 flex-1">
        <pre
          ref={colorRef}
          aria-hidden
          className="pointer-events-none absolute inset-0 m-0 overflow-hidden whitespace-pre py-3 pe-4 text-foreground"
          style={{ tabSize: 4 }}
        >
          <HighlightedCode content={value} path={path} />
        </pre>
        <textarea
          ref={areaRef}
          value={value}
          aria-label={`编辑 ${path}`}
          spellCheck={false}
          autoCorrect="off"
          autoCapitalize="off"
          wrap="off"
          onChange={(event) => onChange(event.target.value)}
          onScroll={sync}
          onKeyDown={(event) => {
            if ((event.ctrlKey || event.metaKey) && event.key === 's') {
              event.preventDefault()
              onSave()
              return
            }
            if (event.key !== 'Tab' && event.key !== 'Enter') return
            if (event.key === 'Enter' && (event.metaKey || event.ctrlKey || event.altKey)) return
            event.preventDefault()
            const area = event.currentTarget
            const start = area.selectionStart
            const end = area.selectionEnd
            if (event.key === 'Enter') {
              const lineStart = value.lastIndexOf('\n', start - 1) + 1
              const indent = value.slice(lineStart, start).match(/^[ \t]*/)?.[0] ?? ''
              const insert = `\n${indent}`
              pending.current = { start: start + insert.length, end: start + insert.length }
              onChange(value.slice(0, start) + insert + value.slice(end))
              return
            }
            const next = shiftIndent(value, start, end, event.shiftKey)
            pending.current = { start: next.start, end: next.end }
            onChange(next.value)
          }}
          className="absolute inset-0 m-0 resize-none overflow-auto border-0 bg-transparent py-3 pe-4 text-transparent outline-none selection:bg-brand/25 selection:text-transparent"
          style={{ tabSize: 4, caretColor: 'var(--foreground)', WebkitTextFillColor: 'transparent' }}
        />
      </div>
    </div>
  )
}

function useDeferredPreview(value: string) {
  const [shown, setShown] = useState(value)
  useEffect(() => {
    if (shown === value) return
    const timer = window.setTimeout(() => setShown(value), 150)
    return () => window.clearTimeout(timer)
  }, [shown, value])
  return shown
}

function TextEditor({
  client,
  path,
  content,
  revision,
  writable,
  maxTextSize,
  activeLine = null,
  onSaved,
  onReload,
  onOpenPath,
}: {
  client: string
  path: string
  content: string
  revision: string
  writable: boolean
  maxTextSize: number
  activeLine?: number | null
  onSaved: () => void
  onReload: () => void
  onOpenPath: (path: string) => void
}) {
  const markdown = isMarkdownPath(path)
  const [editing, setEditing] = useState(false)
  const [mode, setMode] = useState<MarkdownMode>(activeLine != null ? 'edit' : 'preview')
  const [draft, setDraft] = useState(content)
  const [base, setBase] = useState(content)
  const [currentRevision, setCurrentRevision] = useState(revision)
  const [saving, setSaving] = useState(false)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const [conflict, setConflict] = useState(false)
  const dirty = draft !== base
  const previewContent = useDeferredPreview(draft)
  const tooBig = byteLength(draft) > maxTextSize

  useEffect(() => {
    if (markdown && activeLine != null) setMode('edit')
  }, [activeLine, markdown])

  const save = async () => {
    if (!writable || saving || !dirty || tooBig) return
    setSaving(true)
    setError('')
    setNotice('')
    try {
      const response = await fetch(client ? apiUrl(`/api/clients/${encodeURIComponent(client)}/files/text`) : apiUrl('/api/files/text'), {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({
          path,
          content: draft,
          expected_revision: currentRevision,
          idempotency_key: randomUuid(),
        }),
      })
      const body = (await response.json().catch(() => null)) as { error?: string; entry?: { revision?: string } } | null
      if (!response.ok) {
        const code = body?.error ?? ''
        if (code === 'file_revision_conflict') setConflict(true)
        setError(SAVE_ERROR[code] ?? '没有保存。')
        return
      }
      const nextRevision = body?.entry?.revision
      if (typeof nextRevision !== 'string' || !nextRevision) {
        setError('没有保存。')
        return
      }
      setCurrentRevision(nextRevision)
      setBase(draft)
      setConflict(false)
      setNotice('已保存')
      onSaved()
    } catch {
      setError('没有保存。')
    } finally {
      setSaving(false)
    }
  }

  const composing = markdown ? mode !== 'preview' : editing
  const showWriteActions = writable && (composing || dirty)
  const changeDraft = (value: string) => {
    setDraft(value)
    setNotice('')
    setError('')
  }
  const sourcePane = writable && composing ? (
    <HighlightedEditor path={path} value={draft} onChange={changeDraft} onSave={() => void save()} />
  ) : (
    <TextPreview content={markdown ? draft : base} path={path} activeLine={activeLine} />
  )
  const discard = () => {
    setDraft(base)
    setEditing(false)
    setMode('preview')
    setError('')
    setNotice('')
    setConflict(false)
  }

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col">
      <div className="flex shrink-0 items-center gap-2 border-b border-border px-4 py-1.5">
        {markdown ? (
          <MarkdownModes mode={mode} onChange={setMode} />
        ) : (
          <span className="text-xs text-muted-foreground">{writable ? '可编辑源码' : '只读预览'}</span>
        )}
        <span className={`min-w-0 flex-1 truncate text-xs ${error ? 'text-destructive' : 'text-muted-foreground'}`}>
          {error || (tooBig ? '内容太长，不能保存。' : notice || (dirty ? '未保存' : markdown && !writable ? '只读' : ''))}
        </span>
        {conflict && (
          <button
            type="button"
            className="inline-flex h-7 items-center rounded-lg border border-border px-2.5 text-xs text-muted-foreground hover:bg-accent"
            onClick={onReload}
          >
            重新读取
          </button>
        )}
        {showWriteActions ? (
          <>
            <button
              type="button"
              className="inline-flex h-7 items-center rounded-lg border border-border px-2.5 text-xs text-muted-foreground hover:bg-accent"
              onClick={discard}
            >
              取消
            </button>
            {dirty && !tooBig && (
              <span className="shrink-0 text-[10px] text-muted-foreground">Ctrl+S</span>
            )}
            <button
              type="button"
              className="inline-flex h-7 items-center rounded-lg bg-primary px-2.5 text-xs text-primary-foreground disabled:opacity-50"
              disabled={!dirty || saving || tooBig}
              onClick={() => void save()}
            >
              {saving ? '正在保存…' : '保存'}
            </button>
          </>
        ) : (
          !markdown && writable && (
            <button
              type="button"
              className="inline-flex h-7 items-center rounded-lg border border-border px-2.5 text-xs text-muted-foreground hover:bg-accent"
              onClick={() => {
                setEditing(true)
                setNotice('')
                setError('')
              }}
            >
              编辑
            </button>
          )
        )}
      </div>
      {markdown && mode === 'split' ? (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden md:flex-row">
          <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden border-b border-border md:border-e md:border-b-0">
            {sourcePane}
          </div>
          <MarkdownPreview client={client} content={previewContent} path={path} onOpenPath={onOpenPath} />
        </div>
      ) : markdown && mode === 'preview' ? (
        <MarkdownPreview client={client} content={previewContent} path={path} onOpenPath={onOpenPath} />
      ) : (
        sourcePane
      )}
    </div>
  )
}

function FileBody({
  client,
  entry,
  activeLine = null,
  onSaved,
  onOpenPath,
}: {
  client: string
  entry: FileEntry
  activeLine?: number | null
  onSaved: () => void
  onOpenPath: (path: string) => void
}) {
  const queryClient = useQueryClient()
  const [lineText, setLineText] = useState<{
    content: string
    revision: string
    writable: boolean
    maxTextSize: number
  } | null>(null)
  const [lineGen, setLineGen] = useState(0)

  useEffect(() => {
    if (!activeLine) {
      setLineText(null)
      return
    }
    const controller = new AbortController()
    let cancelled = false
    void fetch(fileHref(client, '/preview', entry.path), {
      cache: 'no-store',
      signal: controller.signal,
    })
      .then(async (res) => {
        if (!res.ok) return
        const body = (await res.json().catch(() => null)) as Record<string, unknown> | null
        if (!cancelled && body?.kind === 'text' && typeof body.content === 'string') {
          const rev = typeof body.revision === 'string' ? body.revision : ''
          setLineText({
            content: body.content,
            revision: rev,
            writable: body.writable === true && rev.length > 0,
            maxTextSize: typeof body.max_text_size === 'number' ? body.max_text_size : 512 * 1024,
          })
        }
      })
      .catch(() => {})
    return () => {
      cancelled = true
      controller.abort()
    }
  }, [activeLine, client, entry.path, lineGen])

  if (activeLine && lineText) {
    return (
      <TextEditor
        client={client}
        path={entry.path}
        content={lineText.content}
        revision={lineText.revision}
        writable={lineText.writable}
        maxTextSize={lineText.maxTextSize}
        activeLine={activeLine}
        onSaved={onSaved}
        onReload={() => setLineGen((v) => v + 1)}
        onOpenPath={onOpenPath}
      />
    )
  }

  return (
    <ViewerHost
      client={client}
      path={entry.path}
      name={entry.name}
      size={entry.size}
      onSaved={onSaved}
      onExtracted={() => {
        void queryClient.invalidateQueries({ queryKey: ['files'] })
      }}
      renderCodeOrMarkdown={({ text, reload }) => (
        <TextEditor
          client={client}
          path={entry.path}
          content={text.content}
          revision={text.revision || entry.revision}
          writable={text.writable && (text.revision.length > 0 || entry.revision.length > 0)}
          maxTextSize={text.maxTextSize}
          activeLine={activeLine}
          onSaved={onSaved}
          onReload={reload}
          onOpenPath={onOpenPath}
        />
      )}
    />
  )
}

const SYSTEM_HIDDEN_FILE_NAMES = new Set([
  '_ai',
  '_templates',
  'vault.yaml',
  '__pycache__',
  'node_modules',
])

const SHOW_SYSTEM_FILES_KEY = 'astmora.files.showSystemFiles'

function readShowSystemFiles(): boolean {
  try {
    return localStorage.getItem(SHOW_SYSTEM_FILES_KEY) === '1'
  } catch {
    return false
  }
}

function isSystemHiddenFileName(name: string): boolean {
  return name.startsWith('.') || SYSTEM_HIDDEN_FILE_NAMES.has(name)
}

function TreeLevel({
  client,
  path,
  depth,
  selected,
  contextTargetPath,
  cutPath,
  needle,
  showSystemFiles,
  manual,
  onToggle,
  onChoose,
  onMenu,
}: {
  client: string
  path: string
  depth: number
  selected: string
  contextTargetPath: string
  cutPath: string
  needle: string
  showSystemFiles: boolean
  manual: Record<string, boolean>
  onToggle: (dir: string) => void
  onChoose: (entry: FileEntry) => void
  onMenu: (entry: FileEntry, point: { x: number; y: number }) => void
}) {
  const listing = useQuery({
    queryKey: ['files', client, path],
    queryFn: () => listDirectory(client, path, 0),
    staleTime: 30_000,
  })
  const [more, setMore] = useState<{ stamp: number; items: FileEntry[]; nextOffset: number | null } | null>(null)
  const [loadingMore, setLoadingMore] = useState(false)
  const stamp = listing.dataUpdatedAt
  const extra = more?.stamp === stamp ? more.items : []
  const nextOffset = more?.stamp === stamp ? more.nextOffset : (listing.data?.nextOffset ?? null)
  const items = [...(listing.data?.items ?? []), ...extra].filter((item) => {
    if (!needle && !showSystemFiles && isSystemHiddenFileName(item.name)) return false
    return !needle || item.name.toLowerCase().includes(needle)
  })

  const loadMore = async () => {
    if (nextOffset == null || loadingMore) return
    setLoadingMore(true)
    try {
      const next = await listDirectory(client, path, nextOffset)
      setMore({
        stamp,
        items: [...extra, ...next.items],
        nextOffset: next.nextOffset,
      })
    } finally {
      setLoadingMore(false)
    }
  }

  if (listing.isLoading) {
    return <p className="px-3 py-2 text-sm text-muted-foreground" style={{ paddingLeft: `${depth * 14 + 12}px` }}>正在读取…</p>
  }
  if (listing.isError) {
    const message = listing.error instanceof Error ? listing.error.message : '目录没有读到'
    return <p className="px-3 py-2 text-sm text-destructive" style={{ paddingLeft: `${depth * 14 + 12}px` }}>{message}</p>
  }
  if (items.length === 0 && nextOffset == null) {
    return (
      <p className="px-3 py-2 text-sm text-muted-foreground" style={{ paddingLeft: `${depth * 14 + 12}px` }}>
        {needle ? '没有匹配的文件。' : '这里没有文件。'}
      </p>
    )
  }

  return (
    <ul role="group">
      {items.map((entry) => {
        const open = entry.kind === 'directory' && directoryOpen(entry.path, selected, manual)
        const active = entry.path === selected
        const isMenuTarget = entry.path === contextTargetPath
        const isCut = cutPath === entry.path
        return (
          <li key={entry.path} role="none">
            <div
              className={`flex items-center gap-1 pe-2 ${
                isMenuTarget
                  ? 'bg-accent/80 text-accent-foreground ring-1 ring-inset ring-brand/50'
                  : active
                    ? 'bg-accent text-accent-foreground'
                    : 'hover:bg-accent/60'
              } ${isCut ? 'opacity-50' : ''}`}
              style={{ paddingLeft: `${depth * 14 + 4}px` }}
              onContextMenu={(event) => {
                event.preventDefault()
                event.stopPropagation()
                onMenu(entry, { x: event.clientX, y: event.clientY })
              }}
            >
              {entry.kind === 'directory' ? (
                <button
                  type="button"
                  className="inline-flex size-6 shrink-0 items-center justify-center rounded text-muted-foreground"
                  aria-label={open ? `折叠 ${entry.name}` : `展开 ${entry.name}`}
                  onClick={() => onToggle(entry.path)}
                >
                  <ChevronRight size={14} className={open ? 'rotate-90' : undefined} />
                </button>
              ) : (
                <span className="size-6 shrink-0" />
              )}
              <button
                type="button"
                role="treeitem"
                aria-expanded={entry.kind === 'directory' ? open : undefined}
                aria-current={active ? 'true' : undefined}
                title={entry.path}
                className="flex min-w-0 flex-1 items-center gap-1.5 py-1.5 text-left text-sm"
                onClick={() => (entry.kind === 'directory' ? onToggle(entry.path) : onChoose(entry))}
              >
                <FileGlyph name={entry.name} size={15} open={entry.kind === 'directory' ? open : undefined} />
                <span className="min-w-0 flex-1 truncate">{entry.name}</span>
                {entry.kind === 'file' && fileBadge(entry.name) && (
                  <span
                    className="shrink-0 ps-2 font-mono text-[10px] uppercase tracking-wide"
                    style={{ color: fileBadge(entry.name)?.color }}
                  >
                    {fileBadge(entry.name)?.label}
                  </span>
                )}
              </button>
            </div>
            {open && (
              <TreeLevel
                client={client}
                path={entry.path}
                depth={depth + 1}
                selected={selected}
                contextTargetPath={contextTargetPath}
                cutPath={cutPath}
                needle={needle}
                showSystemFiles={showSystemFiles}
                manual={manual}
                onToggle={onToggle}
                onChoose={onChoose}
                onMenu={onMenu}
              />
            )}
          </li>
        )
      })}
      {nextOffset != null && (
        <li>
          <button
            type="button"
            className="py-1.5 text-xs text-muted-foreground hover:text-foreground disabled:opacity-50"
            style={{ paddingLeft: `${depth * 14 + 28}px` }}
            disabled={loadingMore}
            onClick={() => void loadMore()}
          >
            {loadingMore ? '正在读取…' : '继续加载'}
          </button>
        </li>
      )}
    </ul>
  )
}

type FilesMenuState =
  | { kind: 'entry'; x: number; y: number; entry: FileEntry }
  | { kind: 'background'; x: number; y: number }

function DownloadButton({ onClick }: { onClick: () => void }) {
  return (
    <button
      type="button"
      className="inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md border border-border-accent px-2.5 text-xs font-normal text-foreground hover:bg-muted"
      onClick={onClick}
    >
      <Download size={13} strokeWidth={1.5} />
      下载
    </button>
  )
}

function ShareButton({ onClick }: { onClick: () => void }) {
  return (
    <button
      type="button"
      className="inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md border border-border-accent px-2.5 text-xs font-normal text-foreground hover:bg-muted"
      onClick={onClick}
    >
      <Share2 size={13} strokeWidth={1.5} />
      分享
    </button>
  )
}

function LocationMenu({
  client,
  options,
  onChange,
}: {
  client: string
  options: { id: string; label: string }[]
  onChange: (next: string) => void
}) {
  const [open, setOpen] = useState(false)
  const buttonRef = useRef<HTMLButtonElement>(null)
  const menuRef = useRef<HTMLDivElement>(null)
  const [box, setBox] = useState({ left: 0, top: 0, width: 0, ready: false })
  const current = options.find((item) => item.id === client)?.label ?? '本机主机'
  const close = useCallback(() => setOpen(false), [])

  useLayoutEffect(() => {
    if (!open) return
    const button = buttonRef.current
    const menu = menuRef.current
    if (!button || !menu) return
    const anchor = button.getBoundingClientRect()
    const height = menu.getBoundingClientRect().height
    const width = Math.max(anchor.width, 176)
    const left = Math.max(8, Math.min(anchor.left, window.innerWidth - width - 8))
    const below = anchor.bottom + 4
    const top = below + height > window.innerHeight - 8 ? Math.max(8, anchor.top - height - 4) : below
    setBox({ left, top, width, ready: true })
  }, [open, options, client])

  useEffect(() => {
    if (!open) return
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') close()
    }
    const onPointer = (event: PointerEvent) => {
      const target = event.target as Node
      if (buttonRef.current?.contains(target) || menuRef.current?.contains(target)) return
      close()
    }
    window.addEventListener('keydown', onKey)
    window.addEventListener('resize', close)
    window.addEventListener('pointerdown', onPointer)
    return () => {
      window.removeEventListener('keydown', onKey)
      window.removeEventListener('resize', close)
      window.removeEventListener('pointerdown', onPointer)
    }
  }, [open, close])

  return (
    <div className="min-w-0 flex-1">
      <button
        ref={buttonRef}
        type="button"
        aria-label="位置"
        aria-haspopup="listbox"
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
        className="flex h-9 w-full min-w-0 items-center gap-1 text-start text-sm text-foreground"
      >
        <span className="min-w-0 flex-1 truncate">{current}</span>
        <ChevronDown size={14} className="shrink-0 text-muted-foreground" />
      </button>
      {open && createPortal(
        <div
          ref={menuRef}
          role="listbox"
          aria-label="位置"
          data-native-overlay="menu"
          onContextMenu={(event) => event.preventDefault()}
          className="fixed z-50 max-h-72 overflow-y-auto rounded-xl border border-border-accent/90 bg-popover p-1 text-popover-foreground shadow-[var(--shadow-popover)]"
          style={{ left: box.left, top: box.top, width: box.width || undefined, visibility: box.ready ? 'visible' : 'hidden' }}
        >
          {options.map((item) => {
            const selected = item.id === client
            return (
              <button
                key={item.id || 'server'}
                type="button"
                role="option"
                aria-selected={selected}
                className={`flex w-full items-center rounded-md px-2.5 py-1.5 text-left text-sm hover:bg-menu-hover ${selected ? 'bg-menu-hover text-popover-foreground' : 'text-popover-foreground'}`}
                onClick={() => {
                  onChange(item.id)
                  close()
                }}
              >
                <span className="truncate">{item.label}</span>
              </button>
            )
          })}
        </div>,
        document.body,
      )}
    </div>
  )
}

export function Files() {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const { open: sidebarOpen } = useSidebar()
  const { path, client, line } = useTabRouteSearch('/files')
  const clients = useQuery({ queryKey: ['clients'], queryFn: listClients, refetchInterval: 15_000 })
  const [query, setQuery] = useState('')
  const [manual, setManual] = useState<Record<string, boolean>>({})
  const [previewKey, setPreviewKey] = useState(0)
  const [menu, setMenu] = useState<FilesMenuState | null>(null)
  const [dialog, setDialog] = useState<FileDialogState | null>(null)
  const [toast, setToast] = useState('')
  const [space, setSpace] = useState<ActiveSpaceSummary>(() => activeSpaceSummary())
  const [clipboard, setClipboard] = useFileClipboard()
  const uploadInputRef = useRef<HTMLInputElement>(null)
  const uploadFolderInputRef = useRef<HTMLInputElement>(null)
  const uploadTargetDirRef = useRef<string>('')
  const uploadAbortsRef = useRef<Map<string, AbortController>>(new Map())

  const [viewMode, setViewModeState] = useState<FileViewMode>(() => {
    try {
      const saved = localStorage.getItem('astmora.files.viewMode')
      if (saved === 'grid' || saved === 'list' || saved === 'columns') return saved
    } catch {}
    return 'list'
  })
  const setViewMode = useCallback((next: FileViewMode) => {
    setViewModeState(next)
    try {
      localStorage.setItem('astmora.files.viewMode', next)
    } catch {}
  }, [])

  const [sortField, setSortFieldState] = useState<FileSortField>(() => {
    try {
      const saved = localStorage.getItem('astmora.files.sortField')
      if (saved === 'name' || saved === 'size' || saved === 'modified' || saved === 'kind') return saved
    } catch {}
    return 'name'
  })
  const [sortDesc, setSortDescState] = useState<boolean>(() => {
    try {
      return localStorage.getItem('astmora.files.sortDesc') === '1'
    } catch {}
    return false
  })
  const setSort = useCallback((field: FileSortField, desc: boolean) => {
    setSortFieldState(field)
    setSortDescState(desc)
    try {
      localStorage.setItem('astmora.files.sortField', field)
      localStorage.setItem('astmora.files.sortDesc', desc ? '1' : '0')
    } catch {}
  }, [])

  type VirtualMode = 'tree' | 'recent' | 'starred' | 'shares' | 'trash' | 'tag'
  const [virtualMode, setVirtualMode] = useState<VirtualMode>('tree')
  const [activeTag, setActiveTag] = useState('')
  const [inspectorOpen, setInspectorOpen] = useState(false)
  const [selectedPaths, setSelectedPaths] = useState<Set<string>>(() => new Set())
  const [anchorPath, setAnchorPath] = useState<string | null>(null)
  const [workspaceSearch, setWorkspaceSearch] = useState(false)
  const [searchIncludeContent, setSearchIncludeContent] = useState(true)
  const [searchCategory, setSearchCategory] = useState('all')
  const [searchHits, setSearchHits] = useState<FileSearchHit[]>([])
  const [searchLoading, setSearchLoading] = useState(false)
  const [uploadTasks, setUploadTasks] = useState<UploadTaskItem[]>([])
  const [uploadDrawerOpen, setUploadDrawerOpen] = useState(true)
  const [offlineFetchOpen, setOfflineFetchOpen] = useState(false)
  const [shareTarget, setShareTarget] = useState<{ path: string; isDir: boolean } | null>(null)
  const [newMenuOpen, setNewMenuOpen] = useState(false)
  const [uploadMenuOpen, setUploadMenuOpen] = useState(false)
  const [sortMenuOpen, setSortMenuOpen] = useState(false)
  const [showSystemFiles, setShowSystemFiles] = useState<boolean>(readShowSystemFiles)
  const toggleShowSystemFiles = () => {
    setShowSystemFiles((prev) => {
      const next = !prev
      try {
        localStorage.setItem(SHOW_SYSTEM_FILES_KEY, next ? '1' : '0')
      } catch {
        // ignore storage errors
      }
      return next
    })
  }
  const [editingCrumb, setEditingCrumb] = useState(false)
  const [crumbDraft, setCrumbDraft] = useState('')
  const [batchMoveOpen, setBatchMoveOpen] = useState(false)
  const [batchMoveDraft, setBatchMoveDraft] = useState('')
  const [batchTagOpen, setBatchTagOpen] = useState(false)
  const [batchTagDraft, setBatchTagDraft] = useState('')
  const [columnSnapshots, setColumnSnapshots] = useState<
    Array<{ dirPath: string; label: string; items: FileEntry[] }>
  >([])
  const toolbarMenusRef = useRef<HTMLDivElement>(null)
  const historyRef = useRef<{ stack: string[]; index: number }>({ stack: [path], index: 0 })
  const historyNavigatingRef = useRef(false)
  const prevClientRef = useRef(client)
  const latestPathRef = useRef(path)
  latestPathRef.current = path
  const [historyState, setHistoryState] = useState({ canBack: false, canForward: false })

  useEffect(() => {
    const syncSpace = () => setSpace(activeSpaceSummary())
    window.addEventListener(SPACE_SWITCHED_EVENT, syncSpace)
    window.addEventListener(HOSTS_UPDATED_EVENT, syncSpace)
    return () => {
      window.removeEventListener(SPACE_SWITCHED_EVENT, syncSpace)
      window.removeEventListener(HOSTS_UPDATED_EVENT, syncSpace)
    }
  }, [])
  const root = useQuery({
    queryKey: ['files', client, ''],
    queryFn: () => listDirectory(client, '', 0),
    staleTime: 30_000,
  })
  const driveListRoot = useMemo(
    () => isDriveListRoot(client, '', root.data?.items ?? []),
    [client, root.data?.items],
  )
  const parent = parentPath(path)
  const parentListing = useQuery({
    queryKey: ['files', client, parent],
    queryFn: () => listDirectory(client, parent, 0),
    enabled: path.length > 0,
    staleTime: 30_000,
  })
  const found = parentListing.data?.items.find((item) => item.path === path) ?? null
  const needsSearch = Boolean(path && parentListing.data && !found && parentListing.data.nextOffset != null)
  const searched = useQuery({
    queryKey: ['files-find', client, path],
    queryFn: () => listDirectory(client, parent, 0, path.split('/').pop() ?? ''),
    enabled: needsSearch,
  })
  const entry = found ?? searched.data?.items.find((item) => item.path === path) ?? null
  const currentDirPath = !path ? '' : entry?.kind === 'directory' ? entry.path : parent
  const dirListing = useQuery({
    queryKey: ['files', client, currentDirPath, sortField, sortDesc],
    queryFn: () => listDirectory(client, currentDirPath, 0, '', { sort: sortField, descending: sortDesc }),
    enabled: virtualMode === 'tree',
    staleTime: 30_000,
  })
  const virtualListing = useQuery({
    queryKey: ['files-virtual', virtualMode, activeTag],
    queryFn: () =>
      listVirtualViewApi(
        virtualMode === 'tag' ? 'tag' : (virtualMode as 'recent' | 'starred'),
        activeTag,
      ),
    enabled: !client && (virtualMode === 'recent' || virtualMode === 'starred' || virtualMode === 'tag'),
    staleTime: 10_000,
  })
  const tagsListing = useQuery({
    queryKey: ['files-tags'],
    queryFn: () => listVirtualViewApi('tags'),
    enabled: !client,
    staleTime: 30_000,
  })

  const needle = query.trim().toLowerCase()
  const selectedClient = clients.data?.find((item) => item.id === client)
  const here = path.split('/').filter(Boolean).at(-1) || selectedClient?.name || '工作区'

  const displayedItems = useMemo<FileEntry[]>(() => {
    if (!client && (virtualMode === 'recent' || virtualMode === 'starred' || virtualMode === 'tag')) {
      const mapped = (virtualListing.data?.items ?? []).map((it) => ({
        name: it.name,
        path: it.path,
        kind: it.kind,
        category: it.category,
        size: it.size,
        modifiedAt: it.modified_at,
        revision: it.revision,
        starred: it.starred,
        tags: it.tags,
        action: it.action,
      }))
      return needle ? mapped.filter((it) => it.name.toLowerCase().includes(needle)) : mapped
    }
    const base = dirListing.data?.items ?? []
    const visible =
      !needle && !showSystemFiles
        ? base.filter((it) => !isSystemHiddenFileName(it.name))
        : base
    return needle && !workspaceSearch
      ? visible.filter((it) => it.name.toLowerCase().includes(needle))
      : visible
  }, [client, dirListing.data?.items, needle, showSystemFiles, virtualListing.data?.items, virtualMode, workspaceSearch])

  useEffect(() => {
    setManual({})
    setQuery('')
    setMenu(null)
    setDialog(null)
    setVirtualMode('tree')
    setWorkspaceSearch(false)
    setSelectedPaths(new Set())
    setAnchorPath(null)
    if (prevClientRef.current !== client) {
      prevClientRef.current = client
      historyRef.current = { stack: [latestPathRef.current], index: 0 }
      historyNavigatingRef.current = false
      setHistoryState({ canBack: false, canForward: false })
    }
  }, [client])

  useEffect(() => {
    if (historyNavigatingRef.current) {
      historyNavigatingRef.current = false
      return
    }
    const h = historyRef.current
    if (h.stack[h.index] !== path) {
      const nextStack = [...h.stack.slice(0, h.index + 1), path].slice(-40)
      const nextIndex = nextStack.length - 1
      historyRef.current = { stack: nextStack, index: nextIndex }
      setHistoryState({ canBack: nextIndex > 0, canForward: false })
    }
  }, [path])

  useEffect(() => {
    if (!newMenuOpen && !uploadMenuOpen && !sortMenuOpen) return
    const closeAll = () => {
      setNewMenuOpen(false)
      setUploadMenuOpen(false)
      setSortMenuOpen(false)
    }
    const onDown = (ev: PointerEvent) => {
      if (!toolbarMenusRef.current?.contains(ev.target as Node)) {
        closeAll()
      }
    }
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') closeAll()
    }
    window.addEventListener('pointerdown', onDown)
    window.addEventListener('keydown', onKey)
    return () => {
      window.removeEventListener('pointerdown', onDown)
      window.removeEventListener('keydown', onKey)
    }
  }, [newMenuOpen, sortMenuOpen, uploadMenuOpen])

  useEffect(() => {
    if (viewMode !== 'columns' || virtualMode !== 'tree') {
      setColumnSnapshots([])
      return
    }
    const segments = currentDirPath.split('/').filter(Boolean)
    const dirs: Array<{ dirPath: string; label: string }> = [{ dirPath: '', label: '工作区根目录' }]
    let acc = ''
    for (const seg of segments) {
      acc = acc ? `${acc}/${seg}` : seg
      dirs.push({ dirPath: acc, label: seg })
    }
    const recentDirs = dirs.slice(-4)
    let cancelled = false
    void Promise.all(
      recentDirs.map(async (d) => {
        try {
          const listing = await listDirectory(client, d.dirPath, 0, '', {
            sort: sortField,
            descending: sortDesc,
          })
          return { dirPath: d.dirPath, label: d.label, items: listing.items }
        } catch {
          return { dirPath: d.dirPath, label: d.label, items: [] as FileEntry[] }
        }
      }),
    ).then((snaps) => {
      if (!cancelled) setColumnSnapshots(snaps)
    })
    return () => {
      cancelled = true
    }
  }, [client, currentDirPath, sortDesc, sortField, viewMode, virtualMode, dirListing.dataUpdatedAt])

  useEffect(() => {
    if (client || !workspaceSearch) {
      setSearchLoading(false)
      return
    }
    const q = query.trim()
    if (!q && searchCategory === 'all') {
      setSearchHits([])
      setSearchLoading(false)
      return
    }
    let cancelled = false
    setSearchLoading(true)
    const timer = window.setTimeout(() => {
      void searchWorkspaceFilesApi({
        q,
        includeContent: searchIncludeContent,
        category: searchCategory === 'all' ? undefined : searchCategory,
        limit: 80,
      })
        .then((res) => {
          if (!cancelled) setSearchHits(res.items)
        })
        .catch(() => {
          if (!cancelled) setSearchHits([])
        })
        .finally(() => {
          if (!cancelled) setSearchLoading(false)
        })
    }, 200)
    return () => {
      cancelled = true
      window.clearTimeout(timer)
    }
  }, [client, query, searchCategory, searchIncludeContent, workspaceSearch])

  useEffect(() => {
    setManual((current) => {
      const parts = path.split('/').filter(Boolean)
      let acc = ''
      let changed = false
      const next = { ...current }
      for (const part of parts.slice(0, -1)) {
        acc = acc ? `${acc}/${part}` : part
        if (next[acc] === false) {
          delete next[acc]
          changed = true
        }
      }
      return changed ? next : current
    })
  }, [path])

  useEffect(() => {
    if (!toast) return
    const timer = window.setTimeout(() => setToast(''), 2200)
    return () => window.clearTimeout(timer)
  }, [toast])

  const choose = (item: FileEntry) => {
    setVirtualMode('tree')
    setWorkspaceSearch(false)
    setSelectedPaths(new Set([item.path]))
    setAnchorPath(item.path)
    void navigate({ to: '/files', search: { path: item.path, client }, replace: true })
  }

  const openPath = useCallback((nextPath: string, targetLine?: number) => {
    setVirtualMode('tree')
    setWorkspaceSearch(false)
    setSelectedPaths(new Set())
    if (nextPath) {
      setManual((current) => {
        const next = { ...current }
        let acc = ''
        for (const part of nextPath.split('/').filter(Boolean)) {
          acc = acc ? `${acc}/${part}` : part
          next[acc] = true
        }
        return next
      })
    }
    void navigate({
      to: '/files',
      search: targetLine ? { path: nextPath, client, line: targetLine } : { path: nextPath, client },
    })
  }, [client, navigate])

  const openEntry = useCallback((item: FileEntry) => {
    setVirtualMode('tree')
    setWorkspaceSearch(false)
    setSelectedPaths(new Set())
    if (item.kind === 'directory') setManual((current) => ({ ...current, [item.path]: true }))
    void navigate({ to: '/files', search: { path: item.path, client }, replace: true })
  }, [client, navigate])

  const goBack = useCallback(() => {
    const h = historyRef.current
    if (h.index <= 0) return
    const nextIdx = h.index - 1
    historyRef.current = { stack: h.stack, index: nextIdx }
    historyNavigatingRef.current = true
    setHistoryState({ canBack: nextIdx > 0, canForward: nextIdx < h.stack.length - 1 })
    void navigate({ to: '/files', search: { path: h.stack[nextIdx] ?? '', client }, replace: true })
  }, [client, navigate])

  const goForward = useCallback(() => {
    const h = historyRef.current
    if (h.index >= h.stack.length - 1) return
    const nextIdx = h.index + 1
    historyRef.current = { stack: h.stack, index: nextIdx }
    historyNavigatingRef.current = true
    setHistoryState({ canBack: nextIdx > 0, canForward: nextIdx < h.stack.length - 1 })
    void navigate({ to: '/files', search: { path: h.stack[nextIdx] ?? '', client }, replace: true })
  }, [client, navigate])

  const goUp = useCallback(() => {
    if (!path) return
    const p = parentPath(path)
    openPath(p)
  }, [openPath, path])

  const showMenu = useCallback((item: FileEntry, point: { x: number; y: number }) => {
    setMenu({ kind: 'entry', ...point, entry: item })
  }, [])

  const closeMenu = useCallback(() => setMenu(null), [])

  const reportCopy = useCallback(async (value: string, success: string) => {
    setToast((await copyText(value)) ? success : '没有复制成功')
  }, [])

  const invalidateFiles = useCallback(() => {
    void queryClient.invalidateQueries({ queryKey: ['files'] })
    void queryClient.invalidateQueries({ queryKey: ['files-find'] })
    void queryClient.invalidateQueries({ queryKey: ['files-virtual'] })
    void queryClient.invalidateQueries({ queryKey: ['files-tags'] })
  }, [queryClient])

  const sharePath = useCallback((target: string, knownDir?: boolean) => {
    if (!client && target) {
      const isDir =
        knownDir ??
        ((entry?.path === target && entry.kind === 'directory') ||
          displayedItems.some((it) => it.path === target && it.kind === 'directory'))
      setShareTarget({ path: target, isDir })
      return
    }
    void reportCopy(filePageUrl(target, client), '已复制分享链接')
  }, [client, displayedItems, entry?.kind, entry?.path, reportCopy])

  const expandDir = useCallback((dirPath: string) => {
    if (!dirPath) return
    setManual((current) => ({ ...current, [dirPath]: true }))
  }, [])

  const downloadEntry = useCallback(async (item: FileEntry) => {
    try {
      await downloadFileApi(client, item.path, item.name)
      setToast(`开始下载 ${item.name}`)
    } catch (cause) {
      setToast(cause instanceof Error ? cause.message : '没有下载')
    }
  }, [client])

  const openUploadPicker = useCallback((targetDir: string) => {
    uploadTargetDirRef.current = targetDir
    uploadInputRef.current?.click()
  }, [])

  const openUploadFolderPicker = useCallback((targetDir: string) => {
    uploadTargetDirRef.current = targetDir
    uploadFolderInputRef.current?.click()
  }, [])

  const enqueueDroppedOrPickedFiles = useCallback(async (targetDir: string, items: DroppedUploadItem[]) => {
    if (items.length === 0) return
    setUploadDrawerOpen(true)
    let okCount = 0
    for (const item of items) {
      const taskId = `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`
      const relSubDir = item.relDir.replace(/^\/+|\/+$/g, '')
      const finalDir = relSubDir
        ? targetDir
          ? joinFilePath(targetDir, relSubDir)
          : relSubDir
        : targetDir
      const controller = new AbortController()
      uploadAbortsRef.current.set(taskId, controller)
      setUploadTasks((prev) => [
        {
          id: taskId,
          name: relSubDir ? `${relSubDir}/${item.file.name}` : item.file.name,
          targetDir: finalDir,
          loadedBytes: 0,
          totalBytes: item.file.size,
          status: 'uploading',
        },
        ...prev,
      ])
      try {
        if (!client) {
          await chunkedUploadFileApi(finalDir, item.file, {
            signal: controller.signal,
            onProgress: (loadedBytes, totalBytes) => {
              setUploadTasks((prev) =>
                prev.map((t) => (t.id === taskId ? { ...t, loadedBytes, totalBytes } : t)),
              )
            },
          })
        } else {
          await uploadFileApi(client, finalDir, item.file)
        }
        okCount += 1
        setUploadTasks((prev) =>
          prev.map((t) =>
            t.id === taskId ? { ...t, loadedBytes: t.totalBytes, status: 'done' } : t,
          ),
        )
      } catch (cause) {
        const aborted = controller.signal.aborted
        const msg = cause instanceof Error ? cause.message : `上传 ${item.file.name} 失败`
        setUploadTasks((prev) =>
          prev.map((t) =>
            t.id === taskId ? { ...t, status: aborted ? 'canceled' : 'error', error: aborted ? undefined : msg } : t,
          ),
        )
      } finally {
        uploadAbortsRef.current.delete(taskId)
      }
    }
    expandDir(targetDir)
    invalidateFiles()
    if (okCount > 0) {
      setToast(okCount === 1 ? `已上传 ${items[0].file.name}` : `已上传 ${okCount} 个文件`)
    }
  }, [client, expandDir, invalidateFiles])

  const handleUploadSelected = async (fileList: FileList | null) => {
    if (!fileList || fileList.length === 0) return
    const targetDir = uploadTargetDirRef.current
    const items: DroppedUploadItem[] = Array.from(fileList).map((file) => {
      const webkitRel = (file as File & { webkitRelativePath?: string }).webkitRelativePath || ''
      const parts = webkitRel.replace(/^\/+/, '').split('/').filter(Boolean)
      const relDir = parts.length > 1 ? parts.slice(0, -1).join('/') : ''
      return { file, relDir }
    })
    await enqueueDroppedOrPickedFiles(targetDir, items)
  }

  const handleCreateFile = async (parentDir: string, name: string) => {
    const target = joinFilePath(parentDir, name)
    const created = await createFileApi(client, target, '')
    expandDir(parentDir)
    invalidateFiles()
    setToast(`已新建文件 ${name}`)
    void navigate({ to: '/files', search: { path: created.path, client }, replace: true })
  }

  const handleCreateFolder = async (parentDir: string, name: string) => {
    const target = joinFilePath(parentDir, name)
    await mkdirApi(client, target)
    expandDir(parentDir)
    invalidateFiles()
    setToast(`已新建文件夹 ${name}`)
  }

  const handleRename = async (item: FileDialogEntry, newName: string) => {
    const parentDir = parentFilePath(item.path)
    const nextPath = joinFilePath(parentDir, newName)
    await renameFileApi(client, item.path, nextPath)
    if (clipboard && clipboard.clientId === client && clipboard.path === item.path) {
      setClipboard(null)
    }
    if (path === item.path) {
      void navigate({ to: '/files', search: { path: nextPath, client }, replace: true })
    } else if (path.startsWith(`${item.path}/`)) {
      const updated = `${nextPath}/${path.slice(item.path.length + 1)}`
      void navigate({ to: '/files', search: { path: updated, client }, replace: true })
    }
    invalidateFiles()
    setToast(`已重命名为 ${newName}`)
  }

  const handleMove = async (item: FileDialogEntry, targetPath: string) => {
    await renameFileApi(client, item.path, targetPath)
    if (clipboard && clipboard.clientId === client && clipboard.path === item.path) {
      setClipboard(null)
    }
    const targetParent = parentFilePath(targetPath)
    expandDir(targetParent)
    if (path === item.path) {
      void navigate({ to: '/files', search: { path: targetPath, client }, replace: true })
    } else if (path.startsWith(`${item.path}/`)) {
      const updated = `${targetPath}/${path.slice(item.path.length + 1)}`
      void navigate({ to: '/files', search: { path: updated, client }, replace: true })
    }
    invalidateFiles()
    setToast(`已移动 ${item.name}`)
  }

  const handleDelete = async (item: FileDialogEntry) => {
    await deleteFileApi(client, item.path, !client ? item.revision : undefined)
    if (clipboard && clipboard.clientId === client && clipboard.path === item.path) {
      setClipboard(null)
    }
    if (path === item.path || path.startsWith(`${item.path}/`)) {
      void navigate({ to: '/files', search: { path: parentFilePath(item.path), client }, replace: true })
    }
    invalidateFiles()
    setToast(`已删除 ${item.name}`)
  }

  const handleDuplicate = async (item: FileEntry) => {
    const parentDir = parentFilePath(item.path)
    try {
      const listing = await listDirectory(client, parentDir, 0)
      const siblingNames = new Set(listing.items.map((it) => it.name))
      const nextName = suggestDuplicateName(item.name, item.kind, siblingNames)
      const targetPath = joinFilePath(parentDir, nextName)
      await copyFileApi(client, item.path, targetPath)
      invalidateFiles()
      setToast(`已创建副本 ${nextName}`)
    } catch (cause) {
      setToast(cause instanceof Error ? cause.message : '创建副本失败')
    }
  }

  const handleIngestToLibrary = async (item: FileEntry) => {
    try {
      const res = await fetch(apiUrl('/api/library/ingest-workspace-file'), {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ path: item.path }),
      })
      const data = (await res.json().catch(() => ({}))) as {
        ok?: boolean
        kind?: 'document' | 'media'
        error?: string
        document?: { title?: string }
        asset?: { filename?: string }
      }
      if (!res.ok) {
        throw new Error(data.error || `收录失败 (HTTP ${res.status})`)
      }
      if (data.kind === 'media') {
        setToast(`已收录媒体「${data.asset?.filename || item.name}」到资料库图床`)
      } else {
        setToast(`已收录文档「${data.document?.title || item.name}」到资料库并建向量索引`)
      }
    } catch (cause) {
      setToast(cause instanceof Error ? cause.message : '收录到资料库失败')
    }
  }

  const handlePasteInto = async (targetDir: string) => {
    if (!clipboard || clipboard.clientId !== client) return
    try {
      const listing = await listDirectory(client, targetDir, 0)
      const siblingNames = new Set(listing.items.map((it) => it.name))
      let targetName = clipboard.name
      if (clipboard.mode === 'copy' && siblingNames.has(targetName)) {
        targetName = suggestDuplicateName(clipboard.name, clipboard.kind, siblingNames)
      }
      const destPath = joinFilePath(targetDir, targetName)
      if (clipboard.mode === 'cut') {
        if (destPath === clipboard.path) {
          setClipboard(null)
          return
        }
        await renameFileApi(client, clipboard.path, destPath)
        setClipboard(null)
        if (path === clipboard.path) {
          void navigate({ to: '/files', search: { path: destPath, client }, replace: true })
        }
        expandDir(targetDir)
        invalidateFiles()
        setToast(`已移动 ${targetName}`)
      } else {
        await copyFileApi(client, clipboard.path, destPath)
        expandDir(targetDir)
        invalidateFiles()
        setToast(`已粘贴 ${targetName}`)
      }
    } catch (cause) {
      setToast(cause instanceof Error ? cause.message : '粘贴失败')
    }
  }

  const buildMenuItems = (): ContextMenuEntry[] => {
    if (!menu) return []
    const canPasteHere = Boolean(clipboard && clipboard.clientId === client)

    if (menu.kind === 'background') {
      const items: ContextMenuEntry[] = []
      if (!driveListRoot) {
        items.push(
          {
            kind: 'item',
            key: 'new-file',
            label: '新建文件…',
            icon: FilePlus,
            onSelect: () => setDialog({ kind: 'new-file', parentDir: '' }),
          },
          {
            kind: 'item',
            key: 'new-folder',
            label: '新建文件夹…',
            icon: FolderPlus,
            onSelect: () => setDialog({ kind: 'new-folder', parentDir: '' }),
          },
          {
            kind: 'item',
            key: 'upload',
            label: '上传文件…',
            icon: Upload,
            onSelect: () => openUploadPicker(''),
          },
        )
        if (canPasteHere && clipboard) {
          items.push({
            kind: 'item',
            key: 'paste',
            label: `粘贴「${clipboard.name}」`,
            icon: ClipboardPaste,
            onSelect: () => void handlePasteInto(''),
          })
        }
        items.push({ kind: 'separator', key: 'sep-bg' })
      }
      items.push({
        kind: 'item',
        key: 'refresh',
        label: '刷新目录树',
        icon: RefreshCw,
        onSelect: refresh,
      })
      return items
    }

    const item = menu.entry
    const isDir = item.kind === 'directory'
    const isDriveRoot = isDir && isWindowsDriveRoot(item.path)
    const items: ContextMenuEntry[] = []

    if (isDir) {
      const open = directoryOpen(item.path, path, manual)
      items.push(
        {
          kind: 'item',
          key: 'open-dir',
          label: open ? '折叠文件夹' : '展开文件夹',
          icon: open ? Folder : FolderOpen,
          onSelect: () => toggle(item.path),
        },
        { kind: 'separator', key: 'sep-dir-create' },
        {
          kind: 'item',
          key: 'new-file',
          label: '新建文件…',
          icon: FilePlus,
          onSelect: () => setDialog({ kind: 'new-file', parentDir: item.path }),
        },
        {
          kind: 'item',
          key: 'new-folder',
          label: '新建文件夹…',
          icon: FolderPlus,
          onSelect: () => setDialog({ kind: 'new-folder', parentDir: item.path }),
        },
        {
          kind: 'item',
          key: 'upload',
          label: '上传文件到此目录…',
          icon: Upload,
          onSelect: () => openUploadPicker(item.path),
        },
      )
      if (canPasteHere && clipboard) {
        items.push({
          kind: 'item',
          key: 'paste',
          label: `粘贴「${clipboard.name}」`,
          icon: ClipboardPaste,
          onSelect: () => void handlePasteInto(item.path),
        })
      }
      if (!isDriveRoot) {
        items.push(
          { kind: 'separator', key: 'sep-dir-edit' },
          {
            kind: 'item',
            key: 'rename',
            label: '重命名…',
            icon: Pencil,
            onSelect: () => setDialog({ kind: 'rename', entry: item }),
          },
          {
            kind: 'item',
            key: 'duplicate',
            label: '创建副本',
            icon: CopyPlus,
            onSelect: () => void handleDuplicate(item),
          },
          {
            kind: 'item',
            key: 'copy',
            label: '复制',
            icon: Copy,
            onSelect: () => {
              setClipboard({ mode: 'copy', clientId: client, path: item.path, name: item.name, kind: 'directory' })
              setToast(`已复制 ${item.name}，在目标目录右键粘贴`)
            },
          },
          {
            kind: 'item',
            key: 'cut',
            label: '剪切',
            icon: Scissors,
            onSelect: () => {
              setClipboard({ mode: 'cut', clientId: client, path: item.path, name: item.name, kind: 'directory' })
              setToast(`已剪切 ${item.name}，在目标目录右键粘贴`)
            },
          },
          {
            kind: 'item',
            key: 'move',
            label: '移动到…',
            icon: FolderInput,
            onSelect: () => setDialog({ kind: 'move', entry: item }),
          },
        )
      }
      items.push(
        { kind: 'separator', key: 'sep-dir-util' },
        {
          kind: 'item',
          key: 'refresh-dir',
          label: '刷新此目录',
          icon: RefreshCw,
          onSelect: () => {
            expandDir(item.path)
            void queryClient.invalidateQueries({ queryKey: ['files', client, item.path] })
          },
        },
        {
          kind: 'item',
          key: 'copy-path',
          label: '复制路径',
          icon: Link2,
          onSelect: () => void reportCopy(item.path, '已复制路径'),
        },
        {
          kind: 'item',
          key: 'share',
          label: '分享链接',
          icon: Share2,
          onSelect: () => sharePath(item.path),
        },
      )
      if (!isDriveRoot) {
        items.push(
          { kind: 'separator', key: 'sep-dir-del' },
          {
            kind: 'item',
            key: 'delete',
            label: '删除…',
            icon: Trash2,
            destructive: true,
            onSelect: () => setDialog({ kind: 'delete', entry: item }),
          },
        )
      }
      return items
    }

    const fileParent = parentFilePath(item.path)
    items.push(
      {
        kind: 'item',
        key: 'open',
        label: '打开',
        icon: FileText,
        onSelect: () => openEntry(item),
      },
      { kind: 'separator', key: 'sep-file-edit' },
      {
        kind: 'item',
        key: 'rename',
        label: '重命名…',
        icon: Pencil,
        onSelect: () => setDialog({ kind: 'rename', entry: item }),
      },
      {
        kind: 'item',
        key: 'duplicate',
        label: '创建副本',
        icon: CopyPlus,
        onSelect: () => void handleDuplicate(item),
      },
      {
        kind: 'item',
        key: 'copy',
        label: '复制',
        icon: Copy,
        onSelect: () => {
          setClipboard({ mode: 'copy', clientId: client, path: item.path, name: item.name, kind: 'file' })
          setToast(`已复制 ${item.name}，在目标目录右键粘贴`)
        },
      },
      {
        kind: 'item',
        key: 'cut',
        label: '剪切',
        icon: Scissors,
        onSelect: () => {
          setClipboard({ mode: 'cut', clientId: client, path: item.path, name: item.name, kind: 'file' })
          setToast(`已剪切 ${item.name}，在目标目录右键粘贴`)
        },
      },
      {
        kind: 'item',
        key: 'move',
        label: '移动到…',
        icon: FolderInput,
        onSelect: () => setDialog({ kind: 'move', entry: item }),
      },
      { kind: 'separator', key: 'sep-file-sibling' },
      {
        kind: 'item',
        key: 'new-file-here',
        label: '同级新建文件…',
        icon: FilePlus,
        onSelect: () => setDialog({ kind: 'new-file', parentDir: fileParent }),
      },
      {
        kind: 'item',
        key: 'new-folder-here',
        label: '同级新建文件夹…',
        icon: FolderPlus,
        onSelect: () => setDialog({ kind: 'new-folder', parentDir: fileParent }),
      },
      { kind: 'separator', key: 'sep-file-util' },
      {
        kind: 'item',
        key: 'download',
        label: '下载',
        icon: Download,
        onSelect: () => void downloadEntry(item),
      },
      {
        kind: 'item',
        key: 'copy-path',
        label: '复制路径',
        icon: Link2,
        onSelect: () => void reportCopy(item.path, '已复制路径'),
      },
      {
        kind: 'item',
        key: 'share',
        label: !client ? '外链分享 / 收集箱…' : '分享链接',
        icon: Share2,
        onSelect: () => sharePath(item.path, item.kind === 'directory'),
      },
      ...(!client
        ? [
            {
              kind: 'item' as const,
              key: 'ingest-library',
              label: '收录到资料库',
              icon: WbBookOpen,
              onSelect: () => void handleIngestToLibrary(item),
            },
            {
              kind: 'item' as const,
              key: 'toggle-star',
              label: item.starred ? '取消收藏' : '加入收藏',
              icon: WbStar,
              onSelect: () => {
                void updateFileMetaApi({ path: item.path, starred: !item.starred })
                  .then(() => {
                    invalidateFiles()
                    setToast(item.starred ? '已取消收藏' : '已加入收藏')
                  })
                  .catch((e) => setToast(e instanceof Error ? e.message : '操作失败'))
              },
            },
            {
              kind: 'item' as const,
              key: 'inspect',
              label: '属性 / 版本 / 锁定',
              icon: WbPanelRight,
              onSelect: () => {
                setSelectedPaths(new Set([item.path]))
                setInspectorOpen(true)
              },
            },
          ]
        : []),
      { kind: 'separator', key: 'sep-file-del' },
      {
        kind: 'item',
        key: 'delete',
        label: '删除…',
        icon: Trash2,
        destructive: true,
        onSelect: () => setDialog({ kind: 'delete', entry: item }),
      },
    )
    return items
  }

  const locationOptions = useMemo(() => {
    const hostLabel = space.isRemote ? `主机 · ${space.name}` : '本机主机'
    const options = [{ id: '', label: hostLabel }]
    const joined = dedupePeerClients(
      (clients.data ?? []).filter(isJoinedFileClient),
      [client],
    )
      .slice()
      .sort((a, b) => Number(b.online) - Number(a.online) || a.name.localeCompare(b.name, 'zh'))
    for (const item of joined) {
      options.push({ id: item.id, label: `${item.name}${item.online ? '' : '（离线）'}` })
    }
    if (client && !options.some((item) => item.id === client)) {
      const matched = clients.data?.find((item) => item.id === client)
      options.push({
        id: client,
        label: matched ? `${matched.name}${matched.online ? '' : '（离线）'}` : '未知客户端',
      })
    }
    return options
  }, [client, clients.data, space.isRemote, space.name])

  const chooseLocation = (next: string) => {
    setManual({})
    setQuery('')
    setVirtualMode('tree')
    setWorkspaceSearch(false)
    setSelectedPaths(new Set())
    void navigate({ to: '/files', search: { path: '', client: next } })
  }

  const toggle = (dir: string) => {
    setManual((current) => ({ ...current, [dir]: !directoryOpen(dir, path, current) }))
  }

  const refreshListing = () => {
    void queryClient.invalidateQueries({ queryKey: ['files'] })
    void queryClient.invalidateQueries({ queryKey: ['files-find'] })
    void queryClient.invalidateQueries({ queryKey: ['files-virtual'] })
    void queryClient.invalidateQueries({ queryKey: ['files-tags'] })
  }

  const refresh = () => {
    setPreviewKey((value) => value + 1)
    refreshListing()
  }

  const toggleSelect = useCallback((targetPath: string, additive: boolean) => {
    setSelectedPaths((prev) => {
      const next = additive ? new Set(prev) : new Set<string>()
      if (additive && next.has(targetPath)) {
        next.delete(targetPath)
      } else {
        next.add(targetPath)
      }
      return next
    })
    setAnchorPath(targetPath)
  }, [])

  const rangeSelect = useCallback(
    (targetPath: string) => {
      const paths = displayedItems.map((it) => it.path)
      const targetIdx = paths.indexOf(targetPath)
      if (targetIdx < 0) {
        toggleSelect(targetPath, false)
        return
      }
      const anchorIdx = anchorPath ? paths.indexOf(anchorPath) : -1
      const start = anchorIdx >= 0 ? Math.min(anchorIdx, targetIdx) : targetIdx
      const end = anchorIdx >= 0 ? Math.max(anchorIdx, targetIdx) : targetIdx
      setSelectedPaths(new Set(paths.slice(start, end + 1)))
    },
    [anchorPath, displayedItems, toggleSelect],
  )

  const handleSortHeader = useCallback(
    (field: FileSortField) => {
      if (sortField === field) {
        setSort(field, !sortDesc)
      } else {
        setSort(field, false)
      }
    },
    [setSort, sortDesc, sortField],
  )

  const moveEntryIntoDir = useCallback(
    async (srcPath: string, targetDir: string) => {
      const base = srcPath.split('/').filter(Boolean).pop()
      if (!base) return
      const srcParent = parentFilePath(srcPath)
      if (srcParent === targetDir) return
      if (targetDir === srcPath || targetDir.startsWith(`${srcPath}/`)) {
        setToast('不能移动到自身子目录')
        return
      }
      const destPath = joinFilePath(targetDir, base)
      try {
        await renameFileApi(client, srcPath, destPath)
        setToast(`已移动到 ${targetDir || '根目录'}`)
        refreshListing()
      } catch (e) {
        setToast(e instanceof Error ? e.message : '移动失败')
      }
    },
    [client],
  )

  const createFromTemplate = async (templateId: string) => {
    const tpl = NEW_FILE_TEMPLATES.find((t) => t.id === templateId)
    if (!tpl) return
    setNewMenuOpen(false)
    const targetDir = currentDirPath
    const siblingNames = new Set(displayedItems.map((it) => it.name))
    const nextName = siblingNames.has(tpl.defaultName)
      ? suggestDuplicateName(tpl.defaultName, 'file', siblingNames)
      : tpl.defaultName
    const targetPath = joinFilePath(targetDir, nextName)
    try {
      const created = await createFileApi(client, targetPath, tpl.content)
      expandDir(targetDir)
      invalidateFiles()
      openPath(created.path)
      setToast(`已创建 ${nextName}`)
    } catch (e) {
      setToast(e instanceof Error ? e.message : '创建失败')
    }
  }

  const runBatchOp = async (
    op: 'trash' | 'move' | 'star' | 'tag',
    opts?: { targetDir?: string; starred?: boolean; tags?: string[] },
  ) => {
    const paths = Array.from(selectedPaths)
    if (paths.length === 0 || client) return
    try {
      const res = await batchFileOpsApi({
        op,
        paths,
        target_dir: opts?.targetDir,
        starred: opts?.starred,
        tags: opts?.tags,
      })
      setSelectedPaths(new Set())
      refreshListing()
      if (res.errors.length > 0) {
        setToast(`成功 ${res.succeeded.length} 项，失败 ${res.errors.length} 项`)
      } else {
        setToast(`已批量处理 ${res.succeeded.length} 项`)
      }
    } catch (e) {
      setToast(e instanceof Error ? e.message : '批量操作失败')
    }
  }

  const breadcrumbs = useMemo(() => {
    const segs = path.split('/').filter(Boolean)
    const crumbs: Array<{ label: string; path: string }> = [{ label: '工作区根目录', path: '' }]
    let acc = ''
    for (const seg of segs) {
      acc = acc ? `${acc}/${seg}` : seg
      crumbs.push({ label: seg, path: acc })
    }
    return crumbs
  }, [path])

  const selectedSinglePath = selectedPaths.size === 1 ? Array.from(selectedPaths)[0] : ''
  const inspectedPath =
    !client && virtualMode === 'tree' && !workspaceSearch
      ? entry?.kind === 'file'
        ? entry.path
        : selectedSinglePath || path
      : ''

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null
      if (
        target &&
        (target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          target.tagName === 'SELECT' ||
          target.isContentEditable ||
          target.closest('[data-excalidraw], [role="dialog"]'))
      ) {
        return
      }
      if (event.altKey && event.key === 'ArrowLeft') {
        event.preventDefault()
        goBack()
        return
      }
      if (event.altKey && event.key === 'ArrowRight') {
        event.preventDefault()
        goForward()
        return
      }
      if (event.altKey && event.key === 'ArrowUp') {
        event.preventDefault()
        goUp()
        return
      }
      if (event.altKey && event.key === '1') {
        event.preventDefault()
        setViewMode('list')
        return
      }
      if (event.altKey && event.key === '2') {
        event.preventDefault()
        setViewMode('grid')
        return
      }
      if (event.altKey && event.key === '3') {
        event.preventDefault()
        setViewMode('columns')
        return
      }
      if (!event.ctrlKey && !event.metaKey && !event.altKey && event.key === ']' && !client) {
        event.preventDefault()
        setInspectorOpen((v) => !v)
        return
      }
      if (event.key === 'F2' && selectedSinglePath) {
        const matched = displayedItems.find((it) => it.path === selectedSinglePath)
        if (matched) {
          event.preventDefault()
          setDialog({ kind: 'rename', entry: matched })
        }
        return
      }
      if (event.key === 'Delete' && selectedPaths.size > 0 && !client) {
        event.preventDefault()
        void runBatchOp('trash')
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [client, displayedItems, goBack, goForward, goUp, selectedPaths, selectedSinglePath, setViewMode])

  const contextTargetPath = menu?.kind === 'entry' ? menu.entry.path : ''
  const cutPath =
    clipboard?.mode === 'cut' && clipboard.clientId === client ? clipboard.path : ''

  const knownTags = tagsListing.data?.tags ?? []

  return (
    <main className="flex h-full min-h-0 flex-col">
      <input
        ref={uploadInputRef}
        type="file"
        multiple
        className="hidden"
        onChange={(event) => {
          void handleUploadSelected(event.target.files)
          event.target.value = ''
        }}
      />
      <input
        ref={(el) => {
          uploadFolderInputRef.current = el
          if (el) el.setAttribute('webkitdirectory', '')
        }}
        type="file"
        multiple
        className="hidden"
        onChange={(event) => {
          void handleUploadSelected(event.target.files)
          event.target.value = ''
        }}
      />
      <PhoneBar
        navigation={<SidebarTrigger />}
        title="文件管理"
        subtitle={here}
        actions={
          <button
            type="button"
            className="inline-flex size-9 items-center justify-center rounded-lg text-muted-foreground hover:bg-accent"
            aria-label="刷新"
            onClick={refresh}
          >
            <RefreshCw size={16} />
          </button>
        }
      />
      <div className="flex min-h-0 flex-1 flex-col md:flex-row">
        <aside
          aria-label="文件树"
          className={`flex min-h-0 w-full flex-col overflow-hidden border-border md:h-full md:w-72 md:shrink-0 md:border-e md:bg-panel ${path ? 'h-[42%] border-b md:border-b-0' : 'h-full md:h-full'}`}
        >
          <div className="flex h-11 shrink-0 items-center gap-1.5 border-b border-border px-3 text-sm">
            {!sidebarOpen && (
              <>
                <SidebarTrigger className="hidden size-7 shrink-0 text-muted-foreground hover:bg-accent hover:text-foreground md:inline-flex" />
                <Separator orientation="vertical" className="hidden h-4 md:block" />
              </>
            )}
            <span className="shrink-0 text-xs text-muted-foreground">位置</span>
            <LocationMenu client={client} options={locationOptions} onChange={chooseLocation} />
            {!driveListRoot && (
              <>
                <button
                  type="button"
                  className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground"
                  aria-label="新建文件"
                  title="新建文件"
                  onClick={() => setDialog({ kind: 'new-file', parentDir: '' })}
                >
                  <FilePlus size={14} strokeWidth={1.5} />
                </button>
                <button
                  type="button"
                  className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground"
                  aria-label="新建文件夹"
                  title="新建文件夹"
                  onClick={() => setDialog({ kind: 'new-folder', parentDir: '' })}
                >
                  <FolderPlus size={14} strokeWidth={1.5} />
                </button>
                <button
                  type="button"
                  className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground"
                  aria-label="上传文件"
                  title="上传文件"
                  onClick={() => openUploadPicker('')}
                >
                  <Upload size={14} strokeWidth={1.5} />
                </button>
              </>
            )}
            <button
              type="button"
              className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground"
              aria-label="刷新"
              title={cleanDisplayPath(
                client
                  ? (clients.data?.find((item) => item.id === client)?.workspace || clients.data?.find((item) => item.id === client)?.name || '客户端')
                  : (root.data?.rootPath || '工作区'),
              )}
              onClick={refresh}
            >
              <RefreshCw size={14} strokeWidth={1.5} />
            </button>
          </div>
          <div className="flex h-9 shrink-0 items-center gap-1.5 border-b border-border px-3">
            <Search size={14} strokeWidth={1.5} className="shrink-0 text-muted-foreground" />
            <input
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Enter' && !client && query.trim()) {
                  setVirtualMode('tree')
                  setWorkspaceSearch(true)
                }
              }}
              placeholder={workspaceSearch ? '搜索全工作区文件名与内容…' : '筛选名称（Enter 全区搜索）'}
              aria-label="搜索或筛选工作区文件"
              className="min-w-0 flex-1 bg-transparent text-sm outline-none"
            />
            {query && (
              <button
                type="button"
                aria-label="清除搜索"
                onClick={() => {
                  setQuery('')
                  setWorkspaceSearch(false)
                }}
                className="text-muted-foreground hover:text-foreground"
              >
                <WbX size={13} />
              </button>
            )}
            {!client && (
              <button
                type="button"
                title={workspaceSearch ? '切换为当前目录过滤' : '切换为全工作区递归+全文搜索'}
                onClick={() => {
                  setVirtualMode('tree')
                  setWorkspaceSearch((v) => !v)
                }}
                className={`shrink-0 rounded px-1.5 py-0.5 text-[10.5px] transition-colors ${
                  workspaceSearch
                    ? 'bg-primary/15 text-primary font-medium'
                    : 'text-muted-foreground hover:bg-accent hover:text-foreground'
                }`}
              >
                全区
              </button>
            )}
          </div>

          {!client && (
            <div className="shrink-0 space-y-1.5 border-b border-border/80 px-2.5 py-2 text-[11.5px]">
              <div className="grid grid-cols-2 gap-1">
                <button
                  type="button"
                  onClick={() => {
                    setVirtualMode('tree')
                    setWorkspaceSearch(false)
                  }}
                  className={`flex items-center gap-1.5 rounded-md px-2 py-1 text-left transition-colors ${
                    virtualMode === 'tree' && !workspaceSearch
                      ? 'bg-accent font-medium text-foreground'
                      : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                  }`}
                >
                  <FolderOpen size={13} className="text-brand" />
                  <span>工作区</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setVirtualMode('recent')
                    setWorkspaceSearch(false)
                  }}
                  className={`flex items-center gap-1.5 rounded-md px-2 py-1 text-left transition-colors ${
                    virtualMode === 'recent'
                      ? 'bg-accent font-medium text-foreground'
                      : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                  }`}
                >
                  <WbClock size={13} className="text-sky-400" />
                  <span>最近</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setVirtualMode('starred')
                    setWorkspaceSearch(false)
                  }}
                  className={`flex items-center gap-1.5 rounded-md px-2 py-1 text-left transition-colors ${
                    virtualMode === 'starred'
                      ? 'bg-accent font-medium text-foreground'
                      : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                  }`}
                >
                  <WbStar size={13} className="text-amber-400" />
                  <span>收藏</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setVirtualMode('shares')
                    setWorkspaceSearch(false)
                  }}
                  className={`flex items-center gap-1.5 rounded-md px-2 py-1 text-left transition-colors ${
                    virtualMode === 'shares'
                      ? 'bg-accent font-medium text-foreground'
                      : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                  }`}
                >
                  <WbShare2 size={13} className="text-emerald-400" />
                  <span>外链分享</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setVirtualMode('trash')
                    setWorkspaceSearch(false)
                  }}
                  className={`flex items-center gap-1.5 rounded-md px-2 py-1 text-left transition-colors ${
                    virtualMode === 'trash'
                      ? 'bg-accent font-medium text-foreground'
                      : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                  }`}
                >
                  <WbTrash2 size={13} className="text-rose-400" />
                  <span>回收站</span>
                </button>
                <Link
                  to="/library"
                  className="flex items-center gap-1.5 rounded-md px-2 py-1 text-left text-muted-foreground transition-colors hover:bg-muted/60 hover:text-foreground"
                >
                  <WbBookOpen size={13} className="text-[var(--brand-bright)]" />
                  <span>资料库</span>
                </Link>
              </div>
              {knownTags.length > 0 && (
                <div className="flex flex-wrap items-center gap-1 pt-0.5">
                  <WbTag size={11} className="text-muted-foreground" />
                  {knownTags.slice(0, 8).map((t) => (
                    <button
                      key={t.tag}
                      type="button"
                      onClick={() => {
                        setActiveTag(t.tag)
                        setVirtualMode('tag')
                        setWorkspaceSearch(false)
                      }}
                      className={`rounded-full px-2 py-0.5 text-[10.5px] transition-colors ${
                        virtualMode === 'tag' && activeTag === t.tag
                          ? 'bg-primary text-primary-foreground'
                          : 'bg-muted text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      #{t.tag}
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}

          <div
            className="min-h-0 flex-1 overflow-y-auto py-1"
            role="tree"
            aria-label="工作区文件"
            onContextMenu={(event) => {
              event.preventDefault()
              setMenu({ kind: 'background', x: event.clientX, y: event.clientY })
            }}
          >
            <TreeLevel
              key={client || '__host__'}
              client={client}
              path=""
              depth={0}
              selected={path}
              contextTargetPath={contextTargetPath}
              cutPath={cutPath}
              needle={needle}
              showSystemFiles={showSystemFiles}
              manual={manual}
              onToggle={toggle}
              onChoose={choose}
              onMenu={showMenu}
            />
          </div>
        </aside>

        <div className="flex min-h-0 min-w-0 flex-1 flex-row overflow-hidden pb-[calc(env(safe-area-inset-bottom)+4.5rem)] md:pb-0">
          <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden" aria-label="文件预览">
            <div
              ref={toolbarMenusRef}
              className="flex h-11 shrink-0 items-center gap-1.5 border-b border-border bg-card/35 px-3 text-xs"
            >
              <div className="flex shrink-0 items-center gap-0.5">
                <button
                  type="button"
                  disabled={!historyState.canBack}
                  title="后退 (Alt+Left)"
                  aria-label="后退"
                  onClick={goBack}
                  className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-35"
                >
                  <WbArrowLeft size={14} />
                </button>
                <button
                  type="button"
                  disabled={!historyState.canForward}
                  title="前进 (Alt+Right)"
                  aria-label="前进"
                  onClick={goForward}
                  className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-35"
                >
                  <WbArrowRight size={14} />
                </button>
                <button
                  type="button"
                  disabled={!path}
                  title="返回上级 (Alt+Up)"
                  aria-label="上级目录"
                  onClick={goUp}
                  className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-35"
                >
                  <WbArrowUp size={14} />
                </button>
              </div>

              <div className="min-w-0 flex-1">
                {virtualMode !== 'tree' ? (
                  <div className="flex items-center gap-2 font-medium text-foreground">
                    <span>
                      {virtualMode === 'recent'
                        ? '最近文件'
                        : virtualMode === 'starred'
                          ? '收藏夹'
                          : virtualMode === 'shares'
                            ? '外链分享与收集箱'
                            : virtualMode === 'trash'
                              ? '回收站'
                              : `标签 #${activeTag}`}
                    </span>
                    <button
                      type="button"
                      onClick={() => setVirtualMode('tree')}
                      className="rounded border border-border px-2 py-0.5 text-[11px] font-normal text-muted-foreground hover:bg-accent hover:text-foreground"
                    >
                      返回工作区
                    </button>
                  </div>
                ) : editingCrumb ? (
                  <form
                    onSubmit={(ev) => {
                      ev.preventDefault()
                      const next = crumbDraft.trim().replace(/^\/+/, '')
                      setEditingCrumb(false)
                      openPath(next)
                    }}
                    className="flex items-center gap-1"
                  >
                    <input
                      autoFocus
                      value={crumbDraft}
                      onChange={(ev) => setCrumbDraft(ev.target.value)}
                      onBlur={() => setEditingCrumb(false)}
                      onKeyDown={(ev) => {
                        if (ev.key === 'Escape') setEditingCrumb(false)
                      }}
                      placeholder="输入工作区相对路径，如 docs/plan.md"
                      className="h-7 w-full rounded border border-primary bg-background px-2 font-mono text-xs outline-none"
                    />
                  </form>
                ) : (
                  <div
                    onDoubleClick={() => {
                      setCrumbDraft(path)
                      setEditingCrumb(true)
                    }}
                    title="双击可输入路径直达"
                    className="flex items-center gap-0.5 overflow-x-auto rounded-md border border-border/60 bg-background/55 px-2 py-1"
                  >
                    {breadcrumbs.map((crumb, idx) => (
                      <span key={crumb.path || '__root'} className="flex shrink-0 items-center gap-0.5">
                        {idx > 0 && <span className="text-muted-foreground/50">/</span>}
                        <button
                          type="button"
                          onClick={() => openPath(crumb.path)}
                          className={`rounded px-1 py-0.5 transition-colors hover:bg-accent ${
                            idx === breadcrumbs.length - 1
                              ? 'font-medium text-foreground'
                              : 'text-muted-foreground'
                          }`}
                        >
                          {crumb.label}
                        </button>
                      </span>
                    ))}
                  </div>
                )}
              </div>

              <div className="flex shrink-0 items-center gap-1">
                {!driveListRoot && virtualMode === 'tree' && (
                  <>
                    <div className="relative">
                      <button
                        type="button"
                        onClick={() => {
                          setNewMenuOpen((v) => !v)
                          setUploadMenuOpen(false)
                          setSortMenuOpen(false)
                        }}
                        className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent bg-background px-2 text-xs text-foreground hover:bg-muted"
                      >
                        <WbPlus size={12.5} />
                        <span className="hidden sm:inline">新建</span>
                        <WbChevronDown size={11} className="text-muted-foreground" />
                      </button>
                      {newMenuOpen && (
                        <div
                          role="menu"
                          aria-label="新建文件菜单"
                          data-native-overlay="menu"
                          onContextMenu={(ev) => ev.preventDefault()}
                          className="absolute right-0 top-8 z-50 w-48 rounded-xl border border-border-accent/90 bg-popover p-1 text-xs text-popover-foreground shadow-[var(--shadow-popover)]"
                        >
                          <button
                            type="button"
                            onClick={() => {
                              setNewMenuOpen(false)
                              setDialog({ kind: 'new-folder', parentDir: currentDirPath })
                            }}
                            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
                          >
                            <WbFolderPlus size={13} className="text-brand" />
                            <span>新建文件夹…</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              setNewMenuOpen(false)
                              setDialog({ kind: 'new-file', parentDir: currentDirPath })
                            }}
                            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
                          >
                            <FilePlus size={13} />
                            <span>新建空白文件…</span>
                          </button>
                          <div className="my-1 h-px bg-border" />
                          {NEW_FILE_TEMPLATES.map((tpl) => (
                            <button
                              key={tpl.id}
                              type="button"
                              onClick={() => void createFromTemplate(tpl.id)}
                              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
                            >
                              <WbPlus size={12} className="text-muted-foreground" />
                              <span>{tpl.label}</span>
                            </button>
                          ))}
                        </div>
                      )}
                    </div>

                    <div className="relative">
                      <button
                        type="button"
                        onClick={() => {
                          setUploadMenuOpen((v) => !v)
                          setNewMenuOpen(false)
                          setSortMenuOpen(false)
                        }}
                        className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent bg-background px-2 text-xs text-foreground hover:bg-muted"
                      >
                        <WbUpload size={12.5} />
                        <span className="hidden sm:inline">上传</span>
                        <WbChevronDown size={11} className="text-muted-foreground" />
                      </button>
                      {uploadMenuOpen && (
                        <div
                          role="menu"
                          aria-label="上传菜单"
                          data-native-overlay="menu"
                          onContextMenu={(ev) => ev.preventDefault()}
                          className="absolute right-0 top-8 z-50 w-44 rounded-xl border border-border-accent/90 bg-popover p-1 text-xs text-popover-foreground shadow-[var(--shadow-popover)]"
                        >
                          <button
                            type="button"
                            onClick={() => {
                              setUploadMenuOpen(false)
                              openUploadPicker(currentDirPath)
                            }}
                            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
                          >
                            <WbUpload size={13} />
                            <span>上传文件…</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              setUploadMenuOpen(false)
                              openUploadFolderPicker(currentDirPath)
                            }}
                            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
                          >
                            <FolderOpen size={13} />
                            <span>上传整个文件夹…</span>
                          </button>
                          {!client && (
                            <button
                              type="button"
                              onClick={() => {
                                setUploadMenuOpen(false)
                                setOfflineFetchOpen(true)
                              }}
                              className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
                            >
                              <WbGlobe size={13} className="text-brand" />
                              <span>URL 离线下载…</span>
                            </button>
                          )}
                        </div>
                      )}
                    </div>
                  </>
                )}

                <div className="hidden items-center overflow-hidden rounded-md border border-border bg-background/70 sm:inline-flex">
                  <button
                    type="button"
                    title="列表视图 (Alt+1)"
                    aria-label="列表视图"
                    onClick={() => setViewMode('list')}
                    className={`p-1.5 ${viewMode === 'list' ? 'bg-accent text-foreground' : 'text-muted-foreground hover:text-foreground'}`}
                  >
                    <WbList size={13} />
                  </button>
                  <button
                    type="button"
                    title="缩略图网格视图 (Alt+2)"
                    aria-label="网格视图"
                    onClick={() => setViewMode('grid')}
                    className={`border-s border-border p-1.5 ${viewMode === 'grid' ? 'bg-accent text-foreground' : 'text-muted-foreground hover:text-foreground'}`}
                  >
                    <WbLayoutGrid size={13} />
                  </button>
                  <button
                    type="button"
                    title="Miller 分栏视图 (Alt+3)"
                    aria-label="分栏视图"
                    onClick={() => setViewMode('columns')}
                    className={`border-s border-border p-1.5 ${viewMode === 'columns' ? 'bg-accent text-foreground' : 'text-muted-foreground hover:text-foreground'}`}
                  >
                    <WbColumns3 size={13} />
                  </button>
                </div>

                <button
                  type="button"
                  title={showSystemFiles ? '隐藏系统与点文件（.git / _ai 等）' : '显示隐藏与系统文件'}
                  aria-label={showSystemFiles ? '隐藏系统文件' : '显示隐藏文件'}
                  aria-pressed={showSystemFiles}
                  onClick={toggleShowSystemFiles}
                  className={`inline-flex h-7 items-center gap-1 rounded-md border px-2 transition-colors ${
                    showSystemFiles
                      ? 'border-brand/40 bg-brand/10 text-brand dark:text-brand-bright'
                      : 'border-border text-muted-foreground hover:bg-accent hover:text-foreground'
                  }`}
                >
                  {showSystemFiles ? <WbEye size={13} /> : <WbEyeOff size={13} />}
                </button>

                <div className="relative">
                  <button
                    type="button"
                    title="排序方式"
                    aria-label="排序方式"
                    onClick={() => {
                      setSortMenuOpen((v) => !v)
                      setNewMenuOpen(false)
                      setUploadMenuOpen(false)
                    }}
                    className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-muted-foreground hover:bg-accent hover:text-foreground"
                  >
                    {sortDesc ? <WbSortDesc size={13} /> : <WbSortAsc size={13} />}
                  </button>
                  {sortMenuOpen && (
                    <div
                      role="menu"
                      aria-label="排序方式"
                      data-native-overlay="menu"
                      onContextMenu={(ev) => ev.preventDefault()}
                      className="absolute right-0 top-8 z-50 w-40 rounded-xl border border-border-accent/90 bg-popover p-1 text-xs text-popover-foreground shadow-[var(--shadow-popover)]"
                    >
                      {(
                        [
                          { id: 'name', label: '按名称' },
                          { id: 'modified', label: '按修改时间' },
                          { id: 'size', label: '按文件大小' },
                          { id: 'kind', label: '按类型' },
                        ] as const
                      ).map((opt) => (
                        <button
                          key={opt.id}
                          type="button"
                          onClick={() => {
                            setSort(opt.id, sortField === opt.id ? !sortDesc : false)
                            setSortMenuOpen(false)
                          }}
                          className="flex w-full items-center justify-between rounded-md px-2.5 py-1.5 hover:bg-menu-hover"
                        >
                          <span>{opt.label}</span>
                          {sortField === opt.id && <WbCheck size={12} />}
                        </button>
                      ))}
                    </div>
                  )}
                </div>

                {!client && (
                  <button
                    type="button"
                    title="文件属性/版本/锁定/关联面板 (])"
                    aria-label="信息面板"
                    aria-pressed={inspectorOpen}
                    onClick={() => setInspectorOpen((v) => !v)}
                    className={`inline-flex h-7 items-center gap-1 rounded-md border px-2 transition-colors ${
                      inspectorOpen
                        ? 'border-primary bg-primary/15 text-primary'
                        : 'border-border text-muted-foreground hover:bg-accent hover:text-foreground'
                    }`}
                  >
                    <WbPanelRight size={13} />
                    <span className="hidden lg:inline">详情</span>
                  </button>
                )}
              </div>
            </div>

            {selectedPaths.size > 0 && virtualMode !== 'trash' && virtualMode !== 'shares' && !workspaceSearch && (
              <div className="flex flex-wrap items-center gap-2 border-b border-border bg-primary/10 px-4 py-1.5 text-xs">
                <span className="font-medium text-foreground">已选 {selectedPaths.size} 项</span>
                {!client && (
                  <>
                    <button
                      type="button"
                      onClick={() => void runBatchOp('star', { starred: true })}
                      className="rounded border border-border bg-background/80 px-2 py-0.5 hover:bg-accent"
                    >
                      收藏
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        setBatchTagDraft('')
                        setBatchTagOpen(true)
                        setBatchMoveOpen(false)
                      }}
                      className="rounded border border-border bg-background/80 px-2 py-0.5 hover:bg-accent"
                    >
                      打标签
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        setBatchMoveDraft(currentDirPath)
                        setBatchMoveOpen(true)
                        setBatchTagOpen(false)
                      }}
                      className="rounded border border-border bg-background/80 px-2 py-0.5 hover:bg-accent"
                    >
                      移动到…
                    </button>
                    <button
                      type="button"
                      onClick={() => void runBatchOp('trash')}
                      className="rounded border border-destructive/40 bg-background/80 px-2 py-0.5 text-destructive hover:bg-destructive/15"
                    >
                      移入回收站
                    </button>
                  </>
                )}
                <button
                  type="button"
                  onClick={() => setSelectedPaths(new Set())}
                  className="ms-auto text-muted-foreground hover:text-foreground"
                >
                  取消选择
                </button>
              </div>
            )}

            {batchTagOpen && (
              <form
                onSubmit={(ev) => {
                  ev.preventDefault()
                  const tags = batchTagDraft
                    .split(/[,，\s]+/)
                    .map((s) => s.trim())
                    .filter(Boolean)
                  if (tags.length > 0) void runBatchOp('tag', { tags })
                  setBatchTagOpen(false)
                }}
                className="flex items-center gap-2 border-b border-border bg-card px-4 py-2 text-xs"
              >
                <span className="text-muted-foreground">批量设置标签（逗号分隔）：</span>
                <input
                  autoFocus
                  value={batchTagDraft}
                  onChange={(e) => setBatchTagDraft(e.target.value)}
                  placeholder="例如：架构, v2"
                  className="h-7 flex-1 rounded border border-border bg-background px-2 outline-none"
                />
                <button type="submit" className="h-7 rounded bg-primary px-2.5 text-primary-foreground">
                  应用
                </button>
                <button
                  type="button"
                  onClick={() => setBatchTagOpen(false)}
                  className="h-7 rounded border border-border px-2.5 text-muted-foreground"
                >
                  取消
                </button>
              </form>
            )}

            {batchMoveOpen && (
              <form
                onSubmit={(ev) => {
                  ev.preventDefault()
                  void runBatchOp('move', { targetDir: batchMoveDraft.trim() })
                  setBatchMoveOpen(false)
                }}
                className="flex items-center gap-2 border-b border-border bg-card px-4 py-2 text-xs"
              >
                <span className="text-muted-foreground">批量移动到目标目录：</span>
                <input
                  autoFocus
                  value={batchMoveDraft}
                  onChange={(e) => setBatchMoveDraft(e.target.value)}
                  placeholder="相对工作区目录路径（留空代表根目录）"
                  className="h-7 flex-1 rounded border border-border bg-background px-2 font-mono outline-none"
                />
                <button type="submit" className="h-7 rounded bg-primary px-2.5 text-primary-foreground">
                  确认移动
                </button>
                <button
                  type="button"
                  onClick={() => setBatchMoveOpen(false)}
                  className="h-7 rounded border border-border px-2.5 text-muted-foreground"
                >
                  取消
                </button>
              </form>
            )}

            {!client && virtualMode === 'trash' ? (
              <FileTrashView
                onRestored={refreshListing}
                onNotify={(msg) => setToast(msg)}
              />
            ) : !client && virtualMode === 'shares' ? (
              <FileSharesListView
                onOpenPath={(p) => openPath(p)}
              />
            ) : !client && workspaceSearch ? (
              <FileSearchPanel
                query={query}
                includeContent={searchIncludeContent}
                category={searchCategory}
                loading={searchLoading}
                hits={searchHits}
                onToggleContent={() => setSearchIncludeContent((v) => !v)}
                onChangeCategory={setSearchCategory}
                onOpenHit={(hit, targetLine) => openPath(hit.path, targetLine)}
              />
            ) : virtualMode === 'recent' || virtualMode === 'starred' || virtualMode === 'tag' ? (
              <FileExplorerViews
                client={client}
                dirPath=""
                items={displayedItems}
                loading={virtualListing.isLoading}
                viewMode={viewMode === 'columns' ? 'list' : viewMode}
                sortField={sortField}
                sortDesc={sortDesc}
                selectedPaths={selectedPaths}
                onToggleSelect={toggleSelect}
                onRangeSelect={rangeSelect}
                onOpenEntry={openEntry}
                onContextMenu={showMenu}
                onChangeSort={handleSortHeader}
              />
            ) : path && !entry && (parentListing.isLoading || searched.isLoading) ? (
              <p className="p-6 text-sm text-muted-foreground">正在读取…</p>
            ) : path && !entry && parentListing.isError ? (
              <p className="p-6 text-sm text-destructive">目录没有读到</p>
            ) : path && !entry ? (
              <p className="p-6 text-sm text-muted-foreground">没有找到这个文件。</p>
            ) : entry?.kind === 'file' ? (
              <div className="flex h-full min-h-0 flex-1 flex-col">
                <div
                  className="flex h-10 shrink-0 items-center gap-2.5 border-b border-border px-4"
                  onContextMenu={(event) => {
                    event.preventDefault()
                    event.stopPropagation()
                    showMenu(entry, { x: event.clientX, y: event.clientY })
                  }}
                >
                  <FileGlyph name={entry.name} size={16} />
                  <span className="truncate text-[14px] font-normal text-foreground">{entry.name}</span>
                  {entry.starred && <WbStar size={12.5} className="shrink-0 fill-amber-400 text-amber-400" />}
                  <span className="hidden min-w-0 flex-1 truncate text-xs text-muted-foreground sm:inline">
                    {fileSize(entry.size)}
                    {when(entry.modifiedAt) ? ` · ${when(entry.modifiedAt)}` : ''}
                    {entry.path !== entry.name ? ` · ${entry.path}` : ''}
                  </span>
                  <div className="ms-auto flex shrink-0 items-center gap-1.5">
                    {!client && (
                      <button
                        type="button"
                        onClick={async () => {
                          await updateFileMetaApi({ path: entry.path, starred: !entry.starred })
                          invalidateFiles()
                          setToast(entry.starred ? '已取消收藏' : '已加入收藏')
                        }}
                        className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-xs text-muted-foreground hover:bg-muted hover:text-foreground"
                        title={entry.starred ? '取消收藏' : '收藏'}
                      >
                        <WbStar size={12.5} className={entry.starred ? 'fill-amber-400 text-amber-400' : ''} />
                      </button>
                    )}
                    <ShareButton onClick={() => sharePath(entry.path, false)} />
                    <DownloadButton onClick={() => void downloadEntry(entry)} />
                  </div>
                </div>
                <FileBody
                  key={`${client}:${entry.path}:${previewKey}`}
                  client={client}
                  entry={entry}
                  activeLine={line ? line - 1 : null}
                  onSaved={refreshListing}
                  onOpenPath={(next) => openPath(next)}
                />
              </div>
            ) : (
              <FileExplorerViews
                client={client}
                dirPath={currentDirPath}
                items={displayedItems}
                loading={dirListing.isLoading}
                viewMode={viewMode}
                sortField={sortField}
                sortDesc={sortDesc}
                selectedPaths={selectedPaths}
                onToggleSelect={toggleSelect}
                onRangeSelect={rangeSelect}
                onOpenEntry={openEntry}
                onContextMenu={showMenu}
                onBackgroundContextMenu={(point) => setMenu({ kind: 'background', x: point.x, y: point.y })}
                onChangeSort={handleSortHeader}
                onMoveEntryIntoDir={(src, destDir) => void moveEntryIntoDir(src, destDir)}
                onDropLocalFiles={(destDir, files) => void enqueueDroppedOrPickedFiles(destDir, files)}
                columnSnapshots={viewMode === 'columns' ? columnSnapshots : undefined}
              />
            )}
          </div>

          {inspectorOpen && !client && inspectedPath && (
            <FileInspectorPanel
              path={inspectedPath}
              onClose={() => setInspectorOpen(false)}
              onMutated={refreshListing}
              onOpenShareModal={(target) =>
                setShareTarget({
                  path: target,
                  isDir:
                    (entry?.path === target && entry.kind === 'directory') ||
                    displayedItems.some((it) => it.path === target && it.kind === 'directory'),
                })
              }
            />
          )}
        </div>
      </div>

      <FileUploadDrawer
        tasks={uploadTasks}
        open={uploadDrawerOpen}
        onToggleOpen={() => setUploadDrawerOpen((v) => !v)}
        onCancelTask={(id) => {
          uploadAbortsRef.current.get(id)?.abort()
        }}
        onClearFinished={() =>
          setUploadTasks((prev) => prev.filter((t) => t.status === 'uploading'))
        }
      />

      <OfflineFetchDialog
        open={offlineFetchOpen}
        targetDir={currentDirPath}
        onClose={() => setOfflineFetchOpen(false)}
        onFetched={(savedPath) => {
          invalidateFiles()
          setToast(`已离线下载到 ${savedPath}`)
        }}
      />

      <FileShareDialog
        targetPath={shareTarget?.path ?? null}
        isDir={Boolean(shareTarget?.isDir)}
        onClose={() => setShareTarget(null)}
      />

      {toast && (
        <p role="status" className="pointer-events-none fixed bottom-[calc(env(safe-area-inset-bottom)+5.5rem)] left-1/2 z-50 -translate-x-1/2 rounded-lg border border-border bg-popover px-3 py-1.5 text-sm text-popover-foreground shadow-lg md:bottom-6">
          {toast}
        </p>
      )}
      {menu && (
        <FileActionContextMenu
          point={{ x: menu.x, y: menu.y }}
          ariaLabel={menu.kind === 'entry' ? menu.entry.name : '文件树操作'}
          items={buildMenuItems()}
          onClose={closeMenu}
        />
      )}
      <FileActionDialog
        dialog={dialog}
        clientId={client}
        onClose={() => setDialog(null)}
        onCreateFile={handleCreateFile}
        onCreateFolder={handleCreateFolder}
        onRename={handleRename}
        onMove={handleMove}
        onDelete={handleDelete}
      />
    </main>
  )
}
