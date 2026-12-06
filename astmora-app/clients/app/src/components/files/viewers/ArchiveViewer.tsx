import { FileArchive, FileText, Folder, FolderOpen } from 'lucide-react'
import { useEffect, useState } from 'react'

import {
  extractArchiveApi,
  listArchiveEntriesApi,
  readArchiveEntryApi,
  type ArchiveEntryInfo,
} from '@/lib/file-ops'

function formatSize(bytes: number) {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

export function ArchiveViewer({
  path,
  onExtracted,
}: {
  path: string
  onExtracted?: (destDir: string, count: number) => void
}) {
  const [entries, setEntries] = useState<ArchiveEntryInfo[]>([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')
  const [selected, setSelected] = useState<string>('')
  const [preview, setPreview] = useState<{
    entry: string
    kind: 'text' | 'image' | 'binary'
    content?: string
    mime?: string
    data_base64?: string
    size: number
  } | null>(null)
  const [previewLoading, setPreviewLoading] = useState(false)
  const [extracting, setExtracting] = useState(false)
  const [notice, setNotice] = useState('')

  useEffect(() => {
    let cancelled = false
    setLoading(true)
    setError('')
    setSelected('')
    setPreview(null)
    setNotice('')
    void listArchiveEntriesApi(path)
      .then((list) => {
        if (!cancelled) setEntries(list)
      })
      .catch((e) => {
        if (!cancelled) setError(e instanceof Error ? e.message : '读取压缩包失败')
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [path])

  const openEntry = async (item: ArchiveEntryInfo) => {
    if (item.is_dir) return
    setSelected(item.path)
    setPreviewLoading(true)
    try {
      const res = await readArchiveEntryApi(path, item.path)
      setPreview(res)
    } catch (e) {
      setNotice(e instanceof Error ? e.message : '读取压缩包条目失败')
    } finally {
      setPreviewLoading(false)
    }
  }

  const handleExtract = async (only?: string[]) => {
    setExtracting(true)
    setNotice('')
    try {
      const res = await extractArchiveApi(path, '', only)
      setNotice(`已解压 ${res.count} 个文件到「${res.extracted_to}」`)
      onExtracted?.(res.extracted_to, res.count)
    } catch (e) {
      setNotice(e instanceof Error ? e.message : '解压失败')
    } finally {
      setExtracting(false)
    }
  }

  if (loading) return <p className="p-6 text-sm text-muted-foreground">正在解析压缩包目录…</p>
  if (error) return <p className="p-6 text-sm text-destructive">{error}</p>

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-background">
      <div className="flex flex-wrap items-center gap-2 border-b border-border bg-card/40 px-3 py-1.5 text-xs">
        <FileArchive size={14} className="text-amber-400" />
        <span className="text-muted-foreground tabular-nums">共 {entries.length} 项</span>
        {notice && <span className="text-emerald-400">{notice}</span>}
        <div className="ms-auto flex items-center gap-1.5">
          {selected && (
            <button
              type="button"
              disabled={extracting}
              onClick={() => void handleExtract([selected])}
              className="inline-flex h-7 items-center gap-1 rounded border border-border px-2.5 text-xs hover:bg-accent disabled:opacity-45"
            >
              <FolderOpen size={12} />
              <span>解压选中文件</span>
            </button>
          )}
          <button
            type="button"
            disabled={extracting || entries.length === 0}
            onClick={() => void handleExtract()}
            className="inline-flex h-7 items-center gap-1 rounded bg-primary px-2.5 text-xs font-medium text-primary-foreground disabled:opacity-45"
          >
            <FolderOpen size={12} />
            <span>{extracting ? '解压中…' : '全部解压到同级目录'}</span>
          </button>
        </div>
      </div>

      <div className="flex min-h-0 flex-1 flex-col md:flex-row">
        <div className="h-56 shrink-0 overflow-y-auto border-b border-border md:h-auto md:w-80 md:border-e md:border-b-0">
          {entries.map((it) => (
            <button
              key={it.path}
              type="button"
              disabled={it.is_dir}
              onClick={() => void openEntry(it)}
              className={`flex w-full items-center gap-2 px-3 py-1.5 text-left text-xs transition-colors ${
                selected === it.path ? 'bg-accent text-foreground' : 'hover:bg-muted/60'
              }`}
            >
              {it.is_dir ? (
                <Folder size={13} className="shrink-0 text-brand" />
              ) : (
                <FileText size={13} className="shrink-0 text-muted-foreground" />
              )}
              <span className="min-w-0 flex-1 truncate font-mono">{it.path}</span>
              {!it.is_dir && (
                <span className="shrink-0 font-mono text-[10.5px] text-muted-foreground">
                  {formatSize(it.size)}
                </span>
              )}
            </button>
          ))}
        </div>

        <div className="min-h-0 flex-1 overflow-auto p-4">
          {!selected && (
            <p className="text-xs text-muted-foreground">选择左侧压缩包内文件即可直接在线预览，无需整包解压。</p>
          )}
          {previewLoading && <p className="text-xs text-muted-foreground">正在读取条目…</p>}
          {!previewLoading && preview && preview.kind === 'text' && (
            <pre className="m-0 rounded-lg border border-border bg-card/50 p-3 font-mono text-xs leading-5 whitespace-pre-wrap break-words">
              {preview.content}
            </pre>
          )}
          {!previewLoading && preview && preview.kind === 'image' && preview.data_base64 && (
            <div className="flex items-center justify-center">
              <img
                src={`data:${preview.mime || 'image/png'};base64,${preview.data_base64}`}
                alt={preview.entry}
                className="max-h-[70vh] max-w-full rounded border border-border object-contain"
              />
            </div>
          )}
          {!previewLoading && preview && preview.kind === 'binary' && (
            <p className="text-xs text-muted-foreground">
              二进制文件（{formatSize(preview.size)}），可点击右上角「解压选中文件」释放到工作区。
            </p>
          )}
        </div>
      </div>
    </div>
  )
}
