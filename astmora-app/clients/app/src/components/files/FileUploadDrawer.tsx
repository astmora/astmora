import { CheckCircle2, Globe, Loader2, UploadCloud, X, XCircle } from 'lucide-react'
import { useState } from 'react'

import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { fetchUrlToWorkspaceApi } from '@/lib/file-ops'

export type UploadTaskItem = {
  id: string
  name: string
  targetDir: string
  loadedBytes: number
  totalBytes: number
  status: 'uploading' | 'done' | 'error' | 'canceled'
  error?: string
}

function formatSize(bytes: number) {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

export function FileUploadDrawer({
  tasks,
  open,
  onToggleOpen,
  onCancelTask,
  onClearFinished,
}: {
  tasks: UploadTaskItem[]
  open: boolean
  onToggleOpen: () => void
  onCancelTask: (id: string) => void
  onClearFinished: () => void
}) {
  if (tasks.length === 0) return null

  const activeCount = tasks.filter((t) => t.status === 'uploading').length

  return (
    <div className="fixed bottom-4 right-4 z-40 w-80 overflow-hidden rounded-xl border border-border-accent bg-popover shadow-2xl">
      <div
        onClick={onToggleOpen}
        className="flex cursor-pointer items-center justify-between border-b border-border bg-card/80 px-3 py-2 text-xs"
      >
        <div className="flex items-center gap-2 font-medium text-foreground">
          {activeCount > 0 ? (
            <Loader2 size={13.5} className="animate-spin text-primary" />
          ) : (
            <UploadCloud size={13.5} className="text-brand" />
          )}
          <span>
            {activeCount > 0 ? `正在传输 (${activeCount}/${tasks.length})` : `传输队列 (${tasks.length})`}
          </span>
        </div>
        <div className="flex items-center gap-1.5">
          {tasks.some((t) => t.status !== 'uploading') && (
            <button
              type="button"
              onClick={(ev) => {
                ev.stopPropagation()
                onClearFinished()
              }}
              className="rounded px-1.5 py-0.5 text-[10.5px] text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              清空已完成
            </button>
          )}
        </div>
      </div>

      {open && (
        <div className="max-h-60 divide-y divide-border/50 overflow-y-auto p-1 text-xs">
          {tasks.map((t) => {
            const pct = t.totalBytes > 0 ? Math.min(100, Math.round((t.loadedBytes / t.totalBytes) * 100)) : 100
            return (
              <div key={t.id} className="space-y-1 px-2.5 py-2">
                <div className="flex items-center justify-between gap-2">
                  <span className="truncate font-medium text-foreground">{t.name}</span>
                  {t.status === 'uploading' ? (
                    <button
                      type="button"
                      title="取消"
                      onClick={() => onCancelTask(t.id)}
                      className="text-muted-foreground hover:text-destructive"
                    >
                      <X size={12} />
                    </button>
                  ) : t.status === 'done' ? (
                    <CheckCircle2 size={13} className="shrink-0 text-emerald-400" />
                  ) : (
                    <XCircle size={13} className="shrink-0 text-destructive" />
                  )}
                </div>
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
                  <div
                    className={`h-full transition-all ${
                      t.status === 'error' || t.status === 'canceled'
                        ? 'bg-destructive'
                        : t.status === 'done'
                          ? 'bg-emerald-500'
                          : 'bg-primary'
                    }`}
                    style={{ width: `${pct}%` }}
                  />
                </div>
                <div className="flex items-center justify-between text-[10.5px] text-muted-foreground">
                  <span>{t.error ? t.error : `${formatSize(t.loadedBytes)} / ${formatSize(t.totalBytes)}`}</span>
                  <span className="font-mono">{pct}%</span>
                </div>
              </div>
            )
          })}
        </div>
      )}
    </div>
  )
}

export function OfflineFetchDialog({
  open,
  targetDir,
  onClose,
  onFetched,
}: {
  open: boolean
  targetDir: string
  onClose: () => void
  onFetched: (path: string) => void
}) {
  const [url, setUrl] = useState('')
  const [filename, setFilename] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  if (!open) return null

  const submit = async () => {
    const trimmed = url.trim()
    if (!trimmed) {
      setError('请输入 HTTP / HTTPS 下载链接')
      return
    }
    setBusy(true)
    setError('')
    try {
      const res = await fetchUrlToWorkspaceApi(trimmed, targetDir, filename.trim())
      setUrl('')
      setFilename('')
      onFetched(res.path)
      onClose()
    } catch (e) {
      setError(e instanceof Error ? e.message : '离线下载失败')
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open onOpenChange={(o) => !o && !busy && onClose()}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Globe size={16} className="text-brand" />
            <span>服务端离线下载 URL</span>
          </DialogTitle>
          <DialogDescription>
            由 Astmora 服务端直接拉取远程文件并保存到目录：{targetDir || '根目录'}
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-3 text-xs">
          <label className="block space-y-1">
            <span className="text-muted-foreground">远程文件 URL</span>
            <input
              autoFocus
              value={url}
              disabled={busy}
              onChange={(e) => setUrl(e.target.value)}
              placeholder="https://example.com/dataset.csv"
              className="h-9 w-full rounded-lg border border-border bg-background px-3 outline-none"
            />
          </label>
          <label className="block space-y-1">
            <span className="text-muted-foreground">保存文件名（可选，留空自动识别）</span>
            <input
              value={filename}
              disabled={busy}
              onChange={(e) => setFilename(e.target.value)}
              placeholder="例如 report.pdf"
              className="h-9 w-full rounded-lg border border-border bg-background px-3 outline-none"
            />
          </label>
          {error && <p className="text-destructive">{error}</p>}
        </div>
        <DialogFooter>
          <button
            type="button"
            disabled={busy}
            onClick={onClose}
            className="h-8 rounded-lg border border-border px-3 text-xs text-muted-foreground hover:bg-muted"
          >
            取消
          </button>
          <button
            type="button"
            disabled={busy}
            onClick={() => void submit()}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-primary px-3.5 text-xs font-medium text-primary-foreground disabled:opacity-45"
          >
            {busy && <Loader2 size={12.5} className="animate-spin" />}
            <span>{busy ? '正在拉取…' : '开始下载到工作区'}</span>
          </button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
