import { useQuery } from '@tanstack/react-query'
import {
  Archive,
  Check,
  ChevronLeft,
  ChevronRight,
  Copy,
  Download,
  FileCode,
  FileSpreadsheet,
  FileText,
  Folder,
  Image as ImageIcon,
  Lock,
  Paperclip,
  Presentation,
  Search,
  ZoomIn,
  ZoomOut,
  RotateCcw,
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

import {
  getGroupFilePreview,
  groupFileContentUrl,
  type GroupFilePreviewDocxBlock,
  type GroupFilePreviewPptxSlide,
  type GroupFilePreviewSheet,
  type GroupFileView,
} from '@/api'
import { ChatMarkdownBody } from '@/components/chat-markdown-body'
import { copyTextToClipboard } from '@/components/markdown-code'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from '@/components/ui/dialog'

export function formatGroupFileBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '0 B'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`
}

export type FileVisualKind =
  | 'sheet'
  | 'pdf'
  | 'doc'
  | 'slide'
  | 'image'
  | 'code'
  | 'archive'
  | 'file'

export type FileVisualMeta = {
  kind: FileVisualKind
  badge: string
  tileClass: string
  badgeClass: string
  previewable: boolean
}

export function getGroupFileVisualMeta(fileName: string, mimeType?: string | null): FileVisualMeta {
  const lower = (fileName || '').trim().toLowerCase()
  const mime = (mimeType || '').trim().toLowerCase()
  const ext = lower.includes('.') ? lower.slice(lower.lastIndexOf('.') + 1) : ''

  if (
    mime.startsWith('image/') ||
    ['png', 'jpg', 'jpeg', 'webp', 'gif', 'svg', 'bmp', 'ico'].includes(ext)
  ) {
    return {
      kind: 'image',
      badge: ext ? ext.toUpperCase().slice(0, 4) : 'IMG',
      tileClass:
        'bg-violet-500/12 text-violet-600 ring-1 ring-violet-500/20 dark:bg-violet-400/12 dark:text-violet-300 dark:ring-violet-400/20',
      badgeClass: 'bg-violet-500/12 text-violet-700 dark:text-violet-300',
      previewable: true,
    }
  }
  if (['xlsx', 'xls', 'csv', 'tsv'].includes(ext) || mime.includes('spreadsheet') || mime.includes('excel')) {
    return {
      kind: 'sheet',
      badge: ext ? ext.toUpperCase() : 'XLS',
      tileClass:
        'bg-emerald-500/12 text-emerald-600 ring-1 ring-emerald-500/20 dark:bg-emerald-400/12 dark:text-emerald-300 dark:ring-emerald-400/20',
      badgeClass: 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300',
      previewable: true,
    }
  }
  if (ext === 'pdf' || mime === 'application/pdf') {
    return {
      kind: 'pdf',
      badge: 'PDF',
      tileClass:
        'bg-rose-500/12 text-rose-600 ring-1 ring-rose-500/20 dark:bg-rose-400/12 dark:text-rose-300 dark:ring-rose-400/20',
      badgeClass: 'bg-rose-500/12 text-rose-700 dark:text-rose-300',
      previewable: true,
    }
  }
  if (['docx', 'doc'].includes(ext) || mime.includes('wordprocessingml')) {
    return {
      kind: 'doc',
      badge: ext.toUpperCase(),
      tileClass:
        'bg-sky-500/12 text-sky-600 ring-1 ring-sky-500/20 dark:bg-sky-400/12 dark:text-sky-300 dark:ring-sky-400/20',
      badgeClass: 'bg-sky-500/12 text-sky-700 dark:text-sky-300',
      previewable: true,
    }
  }
  if (['pptx', 'ppt'].includes(ext) || mime.includes('presentationml')) {
    return {
      kind: 'slide',
      badge: ext.toUpperCase(),
      tileClass:
        'bg-amber-500/12 text-amber-600 ring-1 ring-amber-500/20 dark:bg-amber-400/12 dark:text-amber-300 dark:ring-amber-400/20',
      badgeClass: 'bg-amber-500/12 text-amber-700 dark:text-amber-300',
      previewable: true,
    }
  }
  if (['zip', 'tar', 'tgz', 'gz', '7z', 'rar'].includes(ext) || lower.endsWith('.tar.gz')) {
    return {
      kind: 'archive',
      badge: lower.endsWith('.tar.gz') ? 'TGZ' : ext.toUpperCase(),
      tileClass:
        'bg-orange-500/12 text-orange-600 ring-1 ring-orange-500/20 dark:bg-orange-400/12 dark:text-orange-300 dark:ring-orange-400/20',
      badgeClass: 'bg-orange-500/12 text-orange-700 dark:text-orange-300',
      previewable: ['zip', 'tar', 'tgz'].includes(ext) || lower.endsWith('.tar.gz'),
    }
  }
  if (
    [
      'md',
      'markdown',
      'json',
      'jsonl',
      'yaml',
      'yml',
      'toml',
      'xml',
      'sql',
      'html',
      'htm',
      'py',
      'rs',
      'ts',
      'tsx',
      'js',
      'jsx',
      'go',
      'java',
      'kt',
      'sh',
      'css',
      'txt',
      'log',
    ].includes(ext) ||
    mime.startsWith('text/')
  ) {
    return {
      kind: 'code',
      badge: ext ? ext.toUpperCase().slice(0, 4) : 'TXT',
      tileClass:
        'bg-indigo-500/12 text-indigo-600 ring-1 ring-indigo-500/20 dark:bg-indigo-400/12 dark:text-indigo-300 dark:ring-indigo-400/20',
      badgeClass: 'bg-indigo-500/12 text-indigo-700 dark:text-indigo-300',
      previewable: true,
    }
  }
  return {
    kind: 'file',
    badge: ext ? ext.toUpperCase().slice(0, 4) : 'FILE',
    tileClass: 'bg-muted text-muted-foreground ring-1 ring-border',
    badgeClass: 'bg-muted text-muted-foreground',
    previewable: false,
  }
}

export function GroupFileTypeIcon({
  kind,
  size = 16,
}: {
  kind: FileVisualKind
  size?: number
}) {
  switch (kind) {
    case 'sheet':
      return <FileSpreadsheet size={size} strokeWidth={1.65} />
    case 'slide':
      return <Presentation size={size} strokeWidth={1.65} />
    case 'image':
      return <ImageIcon size={size} strokeWidth={1.65} />
    case 'code':
      return <FileCode size={size} strokeWidth={1.65} />
    case 'archive':
      return <Archive size={size} strokeWidth={1.65} />
    case 'pdf':
    case 'doc':
    case 'file':
    default:
      return <FileText size={size} strokeWidth={1.65} />
  }
}

function isNumericCell(val: string): boolean {
  const s = val.trim().replace(/,/g, '')
  if (!s) return false
  return /^-?\d+(\.\d+)?%?$/.test(s)
}

function SpreadsheetPreview({ sheets }: { sheets: GroupFilePreviewSheet[] }) {
  const [sheetIdx, setSheetIdx] = useState(0)
  const [filter, setFilter] = useState('')

  useEffect(() => {
    setSheetIdx(0)
    setFilter('')
  }, [sheets])

  const active = sheets[sheetIdx] ?? sheets[0]
  const headerRow = active?.rows[0] ?? []
  const bodyRows = useMemo(() => (active ? active.rows.slice(1) : []), [active])
  const needle = filter.trim().toLowerCase()
  const filteredBody = useMemo(() => {
    if (!needle) return bodyRows
    return bodyRows.filter((r) => r.some((c) => c.toLowerCase().includes(needle)))
  }, [bodyRows, needle])

  const colCount = useMemo(() => {
    if (!active) return 0
    return active.rows.reduce((max, r) => Math.max(max, r.length), 0)
  }, [active])

  if (!active) {
    return (
      <div className="flex flex-1 items-center justify-center text-sm text-muted-foreground">
        该表格文件未包含工作表数据
      </div>
    )
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {/* Frosted sub-toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-muted/25 px-4 py-2">
        <div className="flex min-w-0 items-center gap-1 overflow-x-auto">
          {sheets.map((s, idx) => (
            <button
              key={`${s.name}-${idx}`}
              type="button"
              onClick={() => setSheetIdx(idx)}
              className={`shrink-0 rounded-md px-2.5 py-1 text-xs transition-colors ${
                idx === sheetIdx
                  ? 'bg-background font-medium text-foreground shadow-xs ring-1 ring-border'
                  : 'text-muted-foreground hover:bg-muted/70 hover:text-foreground'
              }`}
            >
              {s.name}
            </button>
          ))}
        </div>

        <div className="flex items-center gap-2.5">
          <span className="text-[11px] tabular-nums text-muted-foreground">
            {needle ? `${filteredBody.length} / ` : ''}
            {Math.max(0, active.total_rows - 1)} 行 × {colCount} 列
            {active.truncated ? '（已截取前部分行）' : ''}
          </span>
          <div className="relative">
            <Search
              size={12}
              className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-muted-foreground"
            />
            <input
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              placeholder="筛选表格内容…"
              className="h-7 w-44 rounded-md border border-border bg-background pe-2.5 ps-7 text-xs text-foreground outline-none focus:border-ring"
            />
          </div>
        </div>
      </div>

      {/* Scrollable Data Grid */}
      <div className="min-h-0 flex-1 overflow-auto bg-background">
        <table className="w-max min-w-full border-collapse text-left text-xs">
          <thead className="sticky top-0 z-10 bg-muted/90 backdrop-blur-sm">
            <tr>
              <th className="w-10 border-b border-e border-border px-2.5 py-2 text-center font-mono text-[10.5px] font-medium text-muted-foreground">
                #
              </th>
              {Array.from({ length: colCount }).map((_, ci) => (
                <th
                  key={ci}
                  className="max-w-[260px] truncate border-b border-e border-border px-3 py-2 font-medium text-foreground last:border-e-0"
                  title={headerRow[ci] ?? ''}
                >
                  {headerRow[ci] || `列 ${ci + 1}`}
                </th>
              ))}
            </tr>
          </thead>
          <tbody className="divide-y divide-border/55">
            {filteredBody.length === 0 ? (
              <tr>
                <td
                  colSpan={colCount + 1}
                  className="px-4 py-10 text-center text-xs text-muted-foreground"
                >
                  {needle ? `未找到包含「${filter}」的行` : '暂无明细数据行'}
                </td>
              </tr>
            ) : (
              filteredBody.map((row, ri) => (
                <tr key={ri} className="transition-colors hover:bg-muted/35">
                  <td className="border-e border-border/55 bg-muted/20 px-2.5 py-1.5 text-center font-mono text-[10.5px] tabular-nums text-muted-foreground">
                    {ri + 1}
                  </td>
                  {Array.from({ length: colCount }).map((_, ci) => {
                    const cell = row[ci] ?? ''
                    const numeric = isNumericCell(cell)
                    return (
                      <td
                        key={ci}
                        className={`max-w-[300px] truncate border-e border-border/45 px-3 py-1.5 text-foreground/90 last:border-e-0 ${
                          numeric ? 'text-right font-mono tabular-nums' : ''
                        }`}
                        title={cell}
                      >
                        {cell}
                      </td>
                    )
                  })}
                </tr>
              ))
            )}
          </tbody>
        </table>
      </div>
    </div>
  )
}

function DocxPreview({ blocks }: { blocks: GroupFilePreviewDocxBlock[] }) {
  return (
    <div className="min-h-0 flex-1 overflow-y-auto bg-muted/20 px-5 py-6">
      <div className="mx-auto max-w-3xl space-y-3 rounded-xl border border-border bg-card p-6 shadow-xs sm:p-8">
        {blocks.length === 0 ? (
          <p className="py-10 text-center text-sm text-muted-foreground">文档内容为空</p>
        ) : (
          blocks.map((blk, i) => {
            if (blk.type === 'heading') {
              const cls =
                blk.level === 1
                  ? 'text-xl font-semibold pt-2'
                  : blk.level === 2
                    ? 'text-lg font-semibold pt-1.5'
                    : 'text-[15px] font-medium pt-1'
              return (
                <h3 key={i} className={`${cls} text-foreground`}>
                  {blk.text}
                </h3>
              )
            }
            if (blk.type === 'table') {
              return (
                <div key={i} className="my-3 overflow-x-auto rounded-lg border border-border">
                  <table className="w-full border-collapse text-left text-xs">
                    <tbody>
                      {blk.rows.map((row, ri) => (
                        <tr
                          key={ri}
                          className={
                            ri === 0 ? 'bg-muted/65 font-medium' : 'border-t border-border/60'
                          }
                        >
                          {row.map((cell, ci) => (
                            <td
                              key={ci}
                              className="border-e border-border/50 px-3 py-1.5 last:border-e-0"
                            >
                              {cell}
                            </td>
                          ))}
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )
            }
            return (
              <p key={i} className="text-[14px] leading-7 text-foreground/90">
                {blk.text}
              </p>
            )
          })
        )}
      </div>
    </div>
  )
}

function PptxPreview({ slides }: { slides: GroupFilePreviewPptxSlide[] }) {
  const [idx, setIdx] = useState(0)
  const slide = slides[idx] ?? slides[0]
  if (!slide) {
    return (
      <div className="flex flex-1 items-center justify-center text-sm text-muted-foreground">
        未解析到幻灯片内容
      </div>
    )
  }
  return (
    <div className="flex min-h-0 flex-1 flex-col items-center justify-between bg-muted/20 p-6">
      <div className="flex w-full max-w-3xl flex-1 flex-col justify-center rounded-2xl border border-border bg-card p-8 shadow-sm">
        <div className="mb-3 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
          Slide {slide.index} / {slides.length}
        </div>
        <h3 className="text-xl font-semibold text-foreground">{slide.title || '无标题页'}</h3>
        <ul className="mt-4 space-y-2.5 text-sm leading-relaxed text-foreground/90">
          {slide.bullets.map((b, bi) => (
            <li key={bi} className="flex items-start gap-2">
              <span className="mt-2 size-1.5 shrink-0 rounded-full bg-muted-foreground/60" />
              <span>{b}</span>
            </li>
          ))}
        </ul>
      </div>
      <div className="mt-4 flex items-center gap-3">
        <button
          type="button"
          disabled={idx <= 0}
          onClick={() => setIdx((n) => Math.max(0, n - 1))}
          className="inline-flex h-8 items-center gap-1 rounded-md border border-border bg-background px-3 text-xs text-foreground hover:bg-muted disabled:opacity-40"
        >
          <ChevronLeft size={14} />
          上一页
        </button>
        <span className="text-xs tabular-nums text-muted-foreground">
          {idx + 1} / {slides.length}
        </span>
        <button
          type="button"
          disabled={idx >= slides.length - 1}
          onClick={() => setIdx((n) => Math.min(slides.length - 1, n + 1))}
          className="inline-flex h-8 items-center gap-1 rounded-md border border-border bg-background px-3 text-xs text-foreground hover:bg-muted disabled:opacity-40"
        >
          下一页
          <ChevronRight size={14} />
        </button>
      </div>
    </div>
  )
}

export function GroupFilePreviewDialog({
  groupId,
  file,
  onClose,
  onReuseFile,
}: {
  groupId: string
  file: GroupFileView | null
  onClose: () => void
  onReuseFile: (file: GroupFileView) => void
}) {
  const [zoom, setZoom] = useState(100)
  const [mdRaw, setMdRaw] = useState(false)
  const [copiedText, setCopiedText] = useState(false)

  useEffect(() => {
    setZoom(100)
    setMdRaw(false)
    setCopiedText(false)
  }, [file?.id])

  const previewQuery = useQuery({
    queryKey: ['group-file-preview', groupId, file?.id],
    queryFn: () => getGroupFilePreview(groupId, file!.id),
    enabled: Boolean(groupId && file?.id && !file?.locked),
    staleTime: 60_000,
    retry: false,
  })

  if (!file) return null
  const visual = getGroupFileVisualMeta(file.file_name, file.mime_type)
  const data = previewQuery.data
  const inlineUrl = groupFileContentUrl(groupId, file.id, false)
  const downloadUrl = groupFileContentUrl(groupId, file.id, true)

  return (
    <Dialog open={Boolean(file)} onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="flex h-[min(86vh,54rem)] w-[min(94vw,68rem)] max-w-none flex-col gap-0 overflow-hidden p-0 sm:max-w-[min(94vw,68rem)]">
        {/* Studio Top Toolbar */}
        <div className="flex shrink-0 items-center justify-between gap-3 border-b border-border bg-card/70 px-4 py-3 pe-12">
          <div className="flex min-w-0 items-center gap-3">
            <div
              className={`inline-flex size-9 shrink-0 items-center justify-center rounded-lg ${visual.tileClass}`}
            >
              <GroupFileTypeIcon kind={visual.kind} size={17} />
            </div>
            <div className="min-w-0">
              <DialogTitle className="truncate text-[14px] font-medium text-foreground">
                {file.file_name}
              </DialogTitle>
              <DialogDescription className="mt-0.5 flex flex-wrap items-center gap-x-2 text-[11.5px] text-muted-foreground">
                <span className={`rounded px-1.5 py-0.5 text-[10px] font-semibold ${visual.badgeClass}`}>
                  {visual.badge}
                </span>
                <span className="tabular-nums">{formatGroupFileBytes(file.size_bytes)}</span>
                {file.uploader_name && (
                  <>
                    <span>·</span>
                    <span>上传者 {file.uploader_name}</span>
                  </>
                )}
                {file.encrypted && (
                  <>
                    <span>·</span>
                    <span className="inline-flex items-center gap-0.5 text-emerald-600 dark:text-emerald-400">
                      <Lock size={10} />
                      端到端加密
                    </span>
                  </>
                )}
              </DialogDescription>
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            {data?.kind === 'markdown' && (
              <button
                type="button"
                onClick={() => setMdRaw((v) => !v)}
                className="inline-flex h-8 items-center rounded-md border border-border px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              >
                {mdRaw ? '渲染视图' : '源码'}
              </button>
            )}
            {(data?.kind === 'markdown' || data?.kind === 'text' || data?.kind === 'html') &&
              data.text && (
                <button
                  type="button"
                  onClick={() => {
                    void copyTextToClipboard(data.text || '')
                    setCopiedText(true)
                    window.setTimeout(() => setCopiedText(false), 1400)
                  }}
                  className="inline-flex h-8 items-center gap-1 rounded-md border border-border px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                >
                  {copiedText ? <Check size={13} className="text-emerald-500" /> : <Copy size={13} />}
                  <span className="hidden sm:inline">{copiedText ? '已复制' : '复制全文'}</span>
                </button>
              )}
            <button
              type="button"
              onClick={() => {
                onReuseFile(file)
                onClose()
              }}
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border-accent bg-background px-2.5 text-xs font-medium text-foreground transition-colors hover:bg-muted"
            >
              <Paperclip size={13} />
              <span className="hidden sm:inline">引用给智能体</span>
            </button>
            <a
              href={downloadUrl}
              download={file.file_name}
              className="inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90"
            >
              <Download size={13} />
              <span>下载</span>
            </a>
          </div>
        </div>

        {/* Preview Stage */}
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
          {file.locked ? (
            <div className="flex flex-1 flex-col items-center justify-center gap-2 p-8 text-center text-sm text-muted-foreground">
              <Lock size={22} className="text-amber-500" />
              <p>本机缺少该群端到端解密密钥，暂无法预览文件内容。</p>
            </div>
          ) : previewQuery.isLoading ? (
            <div className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-xs text-muted-foreground">
              <div className="size-6 animate-spin rounded-full border-2 border-muted-foreground/30 border-t-foreground" />
              <span>正在端到端解密并解析预览…</span>
            </div>
          ) : previewQuery.isError ? (
            <div className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center">
              <p className="text-sm text-destructive">
                {previewQuery.error instanceof Error ? previewQuery.error.message : '预览加载失败'}
              </p>
              <a
                href={downloadUrl}
                download={file.file_name}
                className="inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3.5 text-xs font-medium text-background"
              >
                <Download size={13} />
                直接下载原文件
              </a>
            </div>
          ) : data?.kind === 'image' ? (
            <div className="relative flex min-h-0 flex-1 flex-col bg-muted/25">
              <div className="flex min-h-0 flex-1 items-center justify-center overflow-auto p-6">
                <img
                  src={inlineUrl}
                  alt={file.file_name}
                  style={{
                    transform: `scale(${zoom / 100})`,
                    transformOrigin: 'center center',
                  }}
                  className="max-h-full max-w-full rounded-lg border border-border/50 object-contain shadow-md transition-transform duration-150"
                />
              </div>
              <div className="pointer-events-none absolute inset-x-0 bottom-4 flex justify-center">
                <div className="pointer-events-auto inline-flex items-center gap-1 rounded-full border border-border-accent bg-popover/95 px-2 py-1 text-xs shadow-lg backdrop-blur">
                  <button
                    type="button"
                    onClick={() => setZoom((z) => Math.max(50, z - 25))}
                    className="inline-flex size-6 items-center justify-center rounded-full text-muted-foreground hover:bg-muted hover:text-foreground"
                  >
                    <ZoomOut size={13} />
                  </button>
                  <span className="min-w-11 text-center font-mono text-[11px] tabular-nums text-foreground">
                    {zoom}%
                  </span>
                  <button
                    type="button"
                    onClick={() => setZoom((z) => Math.min(300, z + 25))}
                    className="inline-flex size-6 items-center justify-center rounded-full text-muted-foreground hover:bg-muted hover:text-foreground"
                  >
                    <ZoomIn size={13} />
                  </button>
                  {zoom !== 100 && (
                    <button
                      type="button"
                      onClick={() => setZoom(100)}
                      title="重置缩放"
                      className="inline-flex size-6 items-center justify-center rounded-full text-muted-foreground hover:bg-muted hover:text-foreground"
                    >
                      <RotateCcw size={12} />
                    </button>
                  )}
                </div>
              </div>
            </div>
          ) : data?.kind === 'pdf' ? (
            <iframe
              src={inlineUrl}
              title={file.file_name}
              className="h-full w-full flex-1 border-0 bg-muted/20"
            />
          ) : data?.kind === 'office' && data.office?.kind === 'xlsx' ? (
            <SpreadsheetPreview sheets={data.office.sheets} />
          ) : data?.kind === 'office' && data.office?.kind === 'docx' ? (
            <DocxPreview blocks={data.office.blocks} />
          ) : data?.kind === 'office' && data.office?.kind === 'pptx' ? (
            <PptxPreview slides={data.office.slides} />
          ) : data?.kind === 'markdown' ? (
            mdRaw ? (
              <pre className="min-h-0 flex-1 overflow-auto bg-muted/15 p-5 font-mono text-xs leading-6 text-foreground">
                {data.text || ''}
              </pre>
            ) : (
              <div className="min-h-0 flex-1 overflow-y-auto bg-muted/15 px-5 py-6">
                <div className="mx-auto max-w-3xl rounded-xl border border-border bg-card p-6 text-[14.5px] leading-relaxed shadow-xs sm:p-8">
                  <ChatMarkdownBody
                    text={data.text || ''}
                    mine={false}
                    linkifyWorkspacePaths={false}
                  />
                </div>
              </div>
            )
          ) : data?.kind === 'html' ? (
            <iframe
              srcDoc={data.text || ''}
              sandbox=""
              title={file.file_name}
              className="h-full w-full flex-1 border-0 bg-white"
            />
          ) : data?.kind === 'text' ? (
            <div className="min-h-0 flex-1 overflow-auto bg-muted/15">
              {data.truncated && (
                <div className="border-b border-amber-500/25 bg-amber-500/10 px-4 py-1.5 text-[11px] text-amber-700 dark:text-amber-300">
                  文件较大，当前预览前 512 KB 内容，完整内容请点击右上角下载。
                </div>
              )}
              <pre className="p-5 font-mono text-xs leading-6 text-foreground/95">
                {(() => {
                  const raw = data.text || ''
                  if (data.language === 'json') {
                    try {
                      return JSON.stringify(JSON.parse(raw), null, 2)
                    } catch {
                      return raw
                    }
                  }
                  return raw
                })()}
              </pre>
            </div>
          ) : data?.kind === 'archive' ? (
            <div className="min-h-0 flex-1 overflow-y-auto p-5">
              <div className="mx-auto max-w-3xl overflow-hidden rounded-xl border border-border bg-card">
                <div className="border-b border-border bg-muted/35 px-4 py-2 text-xs text-muted-foreground">
                  压缩包内容清单（共 {data.entries?.length ?? 0} 项）
                </div>
                <div className="divide-y divide-border/55">
                  {(data.entries ?? []).map((entry, idx) => (
                    <div
                      key={`${entry.path}-${idx}`}
                      className="flex items-center justify-between gap-3 px-4 py-2 text-xs"
                    >
                      <div className="flex min-w-0 items-center gap-2">
                        {entry.is_dir ? (
                          <Folder size={13.5} className="shrink-0 text-amber-500" />
                        ) : (
                          <FileText size={13.5} className="shrink-0 text-muted-foreground" />
                        )}
                        <span className="truncate font-mono text-[11.5px] text-foreground">
                          {entry.path}
                        </span>
                      </div>
                      {!entry.is_dir && (
                        <span className="shrink-0 font-mono text-[11px] tabular-nums text-muted-foreground">
                          {formatGroupFileBytes(entry.size)}
                        </span>
                      )}
                    </div>
                  ))}
                </div>
              </div>
            </div>
          ) : (
            <div className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center">
              <div
                className={`inline-flex size-14 items-center justify-center rounded-2xl ${visual.tileClass}`}
              >
                <GroupFileTypeIcon kind={visual.kind} size={26} />
              </div>
              <div>
                <p className="text-sm font-medium text-foreground">{file.file_name}</p>
                <p className="mt-1 text-xs text-muted-foreground">
                  {data?.error || '该文件类型暂不支持在线预览，请下载后使用本机应用打开'}
                </p>
              </div>
              <a
                href={downloadUrl}
                download={file.file_name}
                className="mt-1 inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-4 text-xs font-medium text-background hover:opacity-90"
              >
                <Download size={13} />
                下载原文件（{formatGroupFileBytes(file.size_bytes)}）
              </a>
            </div>
          )}
        </div>
      </DialogContent>
    </Dialog>
  )
}
