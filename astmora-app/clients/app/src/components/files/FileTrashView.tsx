import { FileText, Folder, RotateCcw, Trash2 } from 'lucide-react'
import { useEffect, useState } from 'react'

import {
  deleteTrashItemApi,
  emptyTrashApi,
  listTrashApi,
  restoreTrashApi,
  type TrashEntry,
} from '@/lib/file-ops'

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

export function FileTrashView({
  onRestored,
  onNotify,
}: {
  onRestored: () => void
  onNotify: (msg: string) => void
}) {
  const [items, setItems] = useState<TrashEntry[]>([])
  const [loading, setLoading] = useState(true)
  const [busy, setBusy] = useState(false)

  const reload = async () => {
    setLoading(true)
    try {
      setItems(await listTrashApi())
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    void reload()
  }, [])

  const handleRestore = async (it: TrashEntry) => {
    setBusy(true)
    try {
      const dest = await restoreTrashApi(it.trash_name)
      onNotify(`已还原到 ${dest}`)
      onRestored()
      await reload()
    } catch (e) {
      onNotify(e instanceof Error ? e.message : '还原失败')
    } finally {
      setBusy(false)
    }
  }

  const handleDelete = async (it: TrashEntry) => {
    setBusy(true)
    try {
      await deleteTrashItemApi(it.trash_name)
      onNotify(`已彻底删除 ${it.name}`)
      await reload()
    } catch (e) {
      onNotify(e instanceof Error ? e.message : '彻底删除失败')
    } finally {
      setBusy(false)
    }
  }

  const handleEmpty = async () => {
    if (!window.confirm('确认清空回收站？其中的所有文件将被永久删除且无法找回。')) return
    setBusy(true)
    try {
      const count = await emptyTrashApi()
      onNotify(`已清空回收站（移除 ${count} 项）`)
      await reload()
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col">
      <div className="flex h-11 shrink-0 items-center justify-between border-b border-border px-4 text-xs">
        <span className="text-muted-foreground">回收站（.trash/） · 共 {items.length} 项</span>
        <button
          type="button"
          disabled={busy || items.length === 0}
          onClick={() => void handleEmpty()}
          className="inline-flex h-7 items-center gap-1 rounded-md border border-destructive/40 px-2.5 text-destructive hover:bg-destructive/10 disabled:opacity-40"
        >
          <Trash2 size={12.5} />
          <span>清空回收站</span>
        </button>
      </div>
      <div className="min-h-0 flex-1 overflow-auto p-4">
        {loading ? (
          <p className="text-sm text-muted-foreground">正在加载回收站…</p>
        ) : items.length === 0 ? (
          <div className="flex h-64 flex-col items-center justify-center gap-2 text-center">
            <Trash2 size={26} className="text-muted-foreground/60" />
            <p className="text-sm text-muted-foreground">回收站是空的</p>
          </div>
        ) : (
          <div className="space-y-2">
            {items.map((it) => (
              <div key={it.trash_name} className="flex flex-wrap items-center gap-3 rounded-xl border border-border bg-card/55 px-4 py-2.5 text-xs">
                {it.kind === 'directory' ? (
                  <Folder size={16} className="shrink-0 text-brand" />
                ) : (
                  <FileText size={16} className="shrink-0 text-muted-foreground" />
                )}
                <div className="min-w-0 flex-1">
                  <div className="font-medium text-foreground truncate">{it.name}</div>
                  <div className="font-mono text-[11px] text-muted-foreground truncate">
                    原路径：{it.original_path} · {it.kind === 'directory' ? '文件夹' : formatSize(it.size)} · 删除于 {formatTime(it.trashed_at)}
                  </div>
                </div>
                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void handleRestore(it)}
                    className="inline-flex h-7 items-center gap-1 rounded border border-border px-2.5 hover:bg-accent disabled:opacity-45"
                  >
                    <RotateCcw size={12} />
                    <span>还原</span>
                  </button>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void handleDelete(it)}
                    className="inline-flex h-7 items-center gap-1 rounded border border-border px-2.5 text-destructive hover:bg-destructive/10 disabled:opacity-45"
                  >
                    <Trash2 size={12} />
                    <span>彻底删除</span>
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  )
}
