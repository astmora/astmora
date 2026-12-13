import {
  ArrowDown,
  ArrowUp,
  Check,
  FileArchive,
  FileAudio,
  FileCode,
  FileImage,
  FileSpreadsheet,
  FileText,
  FileVideo,
  Folder,
  Lock,
  Star,
  Upload,
} from 'lucide-react'
import { useState, type DragEvent, type MouseEvent } from 'react'

import {
  collectDroppedFiles,
  type DroppedUploadItem,
  type ExtendedFileEntry,
  type FileSortField,
  type FileViewMode,
} from '@/lib/file-ops'
import { extFromPath } from '@/lib/file-viewers'
import { apiUrl } from '@/server-base'

function formatSize(bytes: number) {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

function formatTime(iso: string) {
  if (!iso) return ''
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return ''
  return d.toLocaleString('zh-CN', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' })
}

const IMAGE_EXTS = new Set(['png', 'jpg', 'jpeg', 'gif', 'webp', 'svg', 'bmp', 'avif'])
const VIDEO_EXTS = new Set(['mp4', 'webm', 'mov', 'mkv', 'm4v'])
const AUDIO_EXTS = new Set(['mp3', 'wav', 'ogg', 'flac', 'm4a', 'aac', 'opus'])
const ARCHIVE_EXTS = new Set(['zip', 'tar', 'gz', 'tgz', 'rar', '7z', 'apk'])
const SHEET_EXTS = new Set(['csv', 'tsv', 'xls', 'xlsx'])

function EntryThumbIcon({ entry, client, large }: { entry: ExtendedFileEntry; client: string; large?: boolean }) {
  if (entry.kind === 'directory') {
    return <Folder size={large ? 38 : 16} className="shrink-0 text-brand" strokeWidth={1.6} />
  }
  const ext = extFromPath(entry.name)
  if (large && !client && IMAGE_EXTS.has(ext) && entry.size <= 8 * 1024 * 1024) {
    const src = apiUrl(`/api/files/content?${new URLSearchParams({ path: entry.path }).toString()}`)
    return (
      <img
        src={src}
        alt={entry.name}
        loading="lazy"
        className="h-14 w-20 rounded-md border border-border/60 bg-muted/40 object-cover"
      />
    )
  }
  const sz = large ? 34 : 16
  if (IMAGE_EXTS.has(ext)) return <FileImage size={sz} className="shrink-0 text-sky-400" strokeWidth={1.6} />
  if (VIDEO_EXTS.has(ext)) return <FileVideo size={sz} className="shrink-0 text-purple-400" strokeWidth={1.6} />
  if (AUDIO_EXTS.has(ext)) return <FileAudio size={sz} className="shrink-0 text-pink-400" strokeWidth={1.6} />
  if (ARCHIVE_EXTS.has(ext)) return <FileArchive size={sz} className="shrink-0 text-amber-400" strokeWidth={1.6} />
  if (SHEET_EXTS.has(ext)) return <FileSpreadsheet size={sz} className="shrink-0 text-emerald-400" strokeWidth={1.6} />
  if (['ts', 'tsx', 'js', 'jsx', 'rs', 'py', 'go', 'java', 'html', 'css', 'json', 'yaml', 'toml'].includes(ext)) {
    return <FileCode size={sz} className="shrink-0 text-cyan-400" strokeWidth={1.6} />
  }
  return <FileText size={sz} className="shrink-0 text-muted-foreground" strokeWidth={1.6} />
}

export function FileExplorerViews({
  client,
  dirPath,
  items,
  loading,
  viewMode,
  sortField,
  sortDesc,
  selectedPaths,
  onToggleSelect,
  onRangeSelect,
  onOpenEntry,
  onContextMenu,
  onBackgroundContextMenu,
  onChangeSort,
  onMoveEntryIntoDir,
  onDropLocalFiles,
  columnSnapshots,
}: {
  client: string
  dirPath: string
  items: ExtendedFileEntry[]
  loading: boolean
  viewMode: FileViewMode
  sortField: FileSortField
  sortDesc: boolean
  selectedPaths: ReadonlySet<string>
  onToggleSelect: (path: string, additive: boolean) => void
  onRangeSelect: (targetPath: string) => void
  onOpenEntry: (entry: ExtendedFileEntry) => void
  onContextMenu: (entry: ExtendedFileEntry, point: { x: number; y: number }) => void
  onBackgroundContextMenu?: (point: { x: number; y: number }) => void
  onChangeSort: (field: FileSortField) => void
  onMoveEntryIntoDir?: (srcPath: string, targetDir: string) => void
  onDropLocalFiles?: (targetDir: string, files: DroppedUploadItem[]) => void
  columnSnapshots?: Array<{ dirPath: string; label: string; items: ExtendedFileEntry[] }>
}) {
  const [dragOver, setDragOver] = useState(false)
  const [dropTargetDir, setDropTargetDir] = useState<string | null>(null)

  const handleRowClick = (ev: MouseEvent, entry: ExtendedFileEntry) => {
    if (ev.shiftKey) {
      onRangeSelect(entry.path)
      return
    }
    if (ev.ctrlKey || ev.metaKey) {
      onToggleSelect(entry.path, true)
      return
    }
    onToggleSelect(entry.path, false)
  }

  const handleDropContainer = async (ev: DragEvent<HTMLDivElement>, targetDir: string) => {
    ev.preventDefault()
    ev.stopPropagation()
    setDragOver(false)
    setDropTargetDir(null)
    const internalPath = ev.dataTransfer.getData('application/x-astmora-file-path')
    if (internalPath && onMoveEntryIntoDir) {
      if (internalPath !== targetDir) {
        onMoveEntryIntoDir(internalPath, targetDir)
      }
      return
    }
    if (onDropLocalFiles && ev.dataTransfer.items?.length) {
      const dropped = await collectDroppedFiles(ev.dataTransfer)
      if (dropped.length > 0) {
        onDropLocalFiles(targetDir, dropped)
      }
    }
  }

  if (loading) {
    return <p className="p-6 text-sm text-muted-foreground">正在读取目录…</p>
  }

  return (
    <div
      className="relative min-h-0 flex-1 overflow-auto"
      onContextMenu={(ev) => {
        if (!onBackgroundContextMenu) return
        ev.preventDefault()
        ev.stopPropagation()
        onBackgroundContextMenu({ x: ev.clientX, y: ev.clientY })
      }}
      onDragOver={(ev) => {
        ev.preventDefault()
        setDragOver(true)
      }}
      onDragLeave={(ev) => {
        if (!ev.currentTarget.contains(ev.relatedTarget as Node)) {
          setDragOver(false)
        }
      }}
      onDrop={(ev) => void handleDropContainer(ev, dirPath)}
    >
      {dragOver && (
        <div className="pointer-events-none absolute inset-3 z-20 flex flex-col items-center justify-center gap-2 rounded-xl border-2 border-dashed border-primary bg-background/85 backdrop-blur-xs">
          <Upload size={26} className="text-primary" />
          <p className="text-sm font-medium text-foreground">释放以上传文件或整个文件夹到当前目录</p>
        </div>
      )}

      {items.length === 0 ? (
        <div className="flex h-full min-h-[240px] flex-col items-center justify-center gap-2 p-8 text-center">
          <Folder size={28} className="text-muted-foreground/60" />
          <p className="text-sm text-muted-foreground">当前文件夹为空</p>
          <p className="text-xs text-muted-foreground/80">可拖入本机文件或文件夹到此区域上传，或使用上方「新建」按钮。</p>
        </div>
      ) : viewMode === 'grid' ? (
        <div className="grid grid-cols-2 gap-2.5 p-4 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5 xl:grid-cols-6">
          {items.map((entry) => {
            const selected = selectedPaths.has(entry.path)
            const isDropDir = entry.kind === 'directory' && dropTargetDir === entry.path
            return (
              <div
                key={entry.path}
                draggable
                onDragStart={(ev) => ev.dataTransfer.setData('application/x-astmora-file-path', entry.path)}
                onDragOver={(ev) => {
                  if (entry.kind !== 'directory') return
                  ev.preventDefault()
                  ev.stopPropagation()
                  setDropTargetDir(entry.path)
                }}
                onDragLeave={() => {
                  if (dropTargetDir === entry.path) setDropTargetDir(null)
                }}
                onDrop={(ev) => {
                  if (entry.kind !== 'directory') return
                  void handleDropContainer(ev, entry.path)
                }}
                onClick={(ev) => handleRowClick(ev, entry)}
                onDoubleClick={() => onOpenEntry(entry)}
                onContextMenu={(ev) => {
                  ev.preventDefault()
                  ev.stopPropagation()
                  onContextMenu(entry, { x: ev.clientX, y: ev.clientY })
                }}
                className={`group relative flex cursor-pointer flex-col items-center gap-2 rounded-xl border p-3 text-center transition-colors ${
                  isDropDir
                    ? 'border-primary bg-primary/15'
                    : selected
                      ? 'border-brand/60 bg-accent/80'
                      : 'border-transparent hover:border-border hover:bg-muted/50'
                }`}
              >
                <button
                  type="button"
                  aria-label={`选择 ${entry.name}`}
                  onClick={(ev) => {
                    ev.stopPropagation()
                    onToggleSelect(entry.path, true)
                  }}
                  className={`absolute left-2 top-2 inline-flex size-4 items-center justify-center rounded border text-[10px] transition-opacity ${
                    selected
                      ? 'border-primary bg-primary text-primary-foreground opacity-100'
                      : 'border-border-accent bg-background/80 opacity-0 group-hover:opacity-100'
                  }`}
                >
                  {selected && <Check size={11} />}
                </button>
                <div className="absolute right-2 top-2 flex items-center gap-1">
                  {entry.starred && <Star size={12} className="fill-amber-400 text-amber-400" />}
                  {entry.lockedBy && <Lock size={11} className="text-rose-400" />}
                </div>
                <div className="flex h-14 items-center justify-center">
                  <EntryThumbIcon entry={entry} client={client} large />
                </div>
                <div className="w-full space-y-0.5">
                  <div className="line-clamp-2 break-all text-xs font-medium text-foreground">{entry.name}</div>
                  <div className="text-[10.5px] text-muted-foreground tabular-nums">
                    {entry.kind === 'directory' ? '文件夹' : formatSize(entry.size)}
                  </div>
                </div>
              </div>
            )
          })}
        </div>
      ) : viewMode === 'columns' && columnSnapshots && columnSnapshots.length > 0 ? (
        <div className="flex h-full min-h-0 overflow-x-auto divide-x divide-border">
          {columnSnapshots.map((col) => (
            <div key={col.dirPath} className="flex h-full w-64 shrink-0 flex-col">
              <div className="border-b border-border bg-muted/40 px-3 py-1.5 text-[11px] font-medium text-muted-foreground truncate">
                {col.label || '根目录'}
              </div>
              <div className="min-h-0 flex-1 overflow-y-auto p-1 space-y-0.5">
                {col.items.map((entry) => {
                  const selected = selectedPaths.has(entry.path)
                  return (
                    <button
                      key={entry.path}
                      type="button"
                      onClick={(ev) => {
                        handleRowClick(ev, entry)
                        onOpenEntry(entry)
                      }}
                      onContextMenu={(ev) => {
                        ev.preventDefault()
                        ev.stopPropagation()
                        onContextMenu(entry, { x: ev.clientX, y: ev.clientY })
                      }}
                      className={`flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-xs transition-colors ${
                        selected ? 'bg-accent text-foreground' : 'hover:bg-muted/60'
                      }`}
                    >
                      <EntryThumbIcon entry={entry} client={client} />
                      <span className="min-w-0 flex-1 truncate">{entry.name}</span>
                      {entry.starred && <Star size={11} className="shrink-0 fill-amber-400 text-amber-400" />}
                    </button>
                  )
                })}
              </div>
            </div>
          ))}
        </div>
      ) : (
        <table className="w-full border-collapse text-left text-xs">
          <thead className="sticky top-0 z-10 border-b border-border bg-card/95 text-[11px] text-muted-foreground backdrop-blur-xs">
            <tr>
              <th className="w-8 px-3 py-2" />
              <SortTh label="名称" field="name" active={sortField} desc={sortDesc} onClick={onChangeSort} />
              <SortTh label="类型" field="kind" active={sortField} desc={sortDesc} onClick={onChangeSort} className="hidden sm:table-cell w-24" />
              <SortTh label="大小" field="size" active={sortField} desc={sortDesc} onClick={onChangeSort} className="w-24 text-right" />
              <SortTh label="修改时间" field="modified" active={sortField} desc={sortDesc} onClick={onChangeSort} className="hidden md:table-cell w-36 text-right" />
            </tr>
          </thead>
          <tbody className="divide-y divide-border/50">
            {items.map((entry) => {
              const selected = selectedPaths.has(entry.path)
              const ext = extFromPath(entry.name)
              const isDropDir = entry.kind === 'directory' && dropTargetDir === entry.path
              return (
                <tr
                  key={entry.path}
                  draggable
                  onDragStart={(ev) => ev.dataTransfer.setData('application/x-astmora-file-path', entry.path)}
                  onDragOver={(ev) => {
                    if (entry.kind !== 'directory') return
                    ev.preventDefault()
                    ev.stopPropagation()
                    setDropTargetDir(entry.path)
                  }}
                  onDragLeave={() => {
                    if (dropTargetDir === entry.path) setDropTargetDir(null)
                  }}
                  onDrop={(ev) => {
                    if (entry.kind !== 'directory') return
                    void handleDropContainer(ev, entry.path)
                  }}
                  onClick={(ev) => handleRowClick(ev, entry)}
                  onDoubleClick={() => onOpenEntry(entry)}
                  onContextMenu={(ev) => {
                    ev.preventDefault()
                    ev.stopPropagation()
                    onContextMenu(entry, { x: ev.clientX, y: ev.clientY })
                  }}
                  className={`cursor-pointer transition-colors ${
                    isDropDir ? 'bg-primary/15' : selected ? 'bg-accent/80' : 'hover:bg-muted/45'
                  }`}
                >
                  <td className="px-3 py-2" onClick={(ev) => ev.stopPropagation()}>
                    <button
                      type="button"
                      aria-label={`选择 ${entry.name}`}
                      onClick={() => onToggleSelect(entry.path, true)}
                      className={`inline-flex size-4 items-center justify-center rounded border ${
                        selected
                          ? 'border-primary bg-primary text-primary-foreground'
                          : 'border-border-accent bg-background'
                      }`}
                    >
                      {selected && <Check size={11} />}
                    </button>
                  </td>
                  <td className="px-2 py-2">
                    <div className="flex items-center gap-2 min-w-0">
                      <EntryThumbIcon entry={entry} client={client} />
                      <span className="truncate font-medium text-foreground">{entry.name}</span>
                      {entry.starred && <Star size={12} className="shrink-0 fill-amber-400 text-amber-400" />}
                      {entry.lockedBy && (
                        <span className="inline-flex items-center gap-0.5 rounded bg-rose-500/15 px-1.5 py-0.5 text-[10px] text-rose-400">
                          <Lock size={9.5} />
                          {entry.lockedBy}
                        </span>
                      )}
                      {(entry.tags ?? []).slice(0, 3).map((t) => (
                        <span key={t} className="hidden rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground lg:inline">
                          {t}
                        </span>
                      ))}
                    </div>
                  </td>
                  <td className="hidden px-2 py-2 font-mono text-[11px] uppercase text-muted-foreground sm:table-cell">
                    {entry.kind === 'directory' ? '文件夹' : ext || '文件'}
                  </td>
                  <td className="px-2 py-2 text-right font-mono text-muted-foreground tabular-nums">
                    {entry.kind === 'directory' ? '—' : formatSize(entry.size)}
                  </td>
                  <td className="hidden px-3 py-2 text-right text-muted-foreground tabular-nums md:table-cell">
                    {formatTime(entry.modifiedAt)}
                  </td>
                </tr>
              )
            })}
          </tbody>
        </table>
      )}
    </div>
  )
}

function SortTh({
  label,
  field,
  active,
  desc,
  onClick,
  className = '',
}: {
  label: string
  field: FileSortField
  active: FileSortField
  desc: boolean
  onClick: (f: FileSortField) => void
  className?: string
}) {
  const isAct = active === field
  return (
    <th
      onClick={() => onClick(field)}
      className={`cursor-pointer select-none px-2 py-2 font-medium hover:text-foreground ${className}`}
    >
      <span className="inline-flex items-center gap-1">
        <span>{label}</span>
        {isAct && (desc ? <ArrowDown size={11} /> : <ArrowUp size={11} />)}
      </span>
    </th>
  )
}
