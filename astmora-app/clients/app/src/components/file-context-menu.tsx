import { Loader2, type LucideIcon } from 'lucide-react'
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'

import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import {
  joinFilePath,
  normalizeDisplayPath,
  parentFilePath,
  validateEntryName,
  type FileEntryKind,
} from '@/lib/file-ops'

export type ContextMenuEntry =
  | { kind: 'separator'; key: string }
  | {
      kind: 'item'
      key: string
      label: string
      icon?: LucideIcon
      shortcut?: string
      destructive?: boolean
      disabled?: boolean
      title?: string
      onSelect: () => void
    }

export function FileActionContextMenu({
  point,
  ariaLabel,
  items,
  onClose,
}: {
  point: { x: number; y: number }
  ariaLabel: string
  items: ContextMenuEntry[]
  onClose: () => void
}) {
  const ref = useRef<HTMLDivElement>(null)
  const [box, setBox] = useState({ left: point.x, top: point.y, ready: false })

  useLayoutEffect(() => {
    const node = ref.current
    if (!node) return
    const rect = node.getBoundingClientRect()
    const left = Math.max(8, Math.min(point.x, window.innerWidth - rect.width - 8))
    const top = Math.max(8, Math.min(point.y, window.innerHeight - rect.height - 8))
    setBox({ left, top, ready: true })
  }, [point.x, point.y, items.length])

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose()
    }
    const onPointer = (event: PointerEvent) => {
      if (ref.current?.contains(event.target as Node)) return
      onClose()
    }
    const onScroll = () => onClose()
    window.addEventListener('keydown', onKey)
    window.addEventListener('resize', onClose)
    window.addEventListener('blur', onClose)
    window.addEventListener('pointerdown', onPointer, true)
    window.addEventListener('scroll', onScroll, true)
    return () => {
      window.removeEventListener('keydown', onKey)
      window.removeEventListener('resize', onClose)
      window.removeEventListener('blur', onClose)
      window.removeEventListener('pointerdown', onPointer, true)
      window.removeEventListener('scroll', onScroll, true)
    }
  }, [onClose])

  return createPortal(
    <div
      ref={ref}
      role="menu"
      aria-label={ariaLabel}
      onContextMenu={(event) => event.preventDefault()}
      className="fixed z-50 min-w-44 rounded-lg border border-border-accent bg-popover p-1 text-popover-foreground shadow-xl shadow-black/40"
      style={{ left: box.left, top: box.top, visibility: box.ready ? 'visible' : 'hidden' }}
    >
      {items.map((item) => {
        if (item.kind === 'separator') {
          return <div key={item.key} role="separator" className="my-1 h-px bg-border/80" />
        }
        const Icon = item.icon
        return (
          <button
            key={item.key}
            type="button"
            role="menuitem"
            title={item.title}
            disabled={item.disabled}
            onClick={() => {
              if (item.disabled) return
              onClose()
              item.onSelect()
            }}
            className={`flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[12.5px] transition-colors disabled:pointer-events-none disabled:opacity-40 ${
              item.destructive
                ? 'text-destructive hover:bg-destructive/12'
                : 'text-popover-foreground hover:bg-menu-hover'
            }`}
          >
            {Icon ? <Icon size={13.5} strokeWidth={1.6} className="shrink-0 opacity-80" /> : null}
            <span className="min-w-0 flex-1 truncate">{item.label}</span>
            {item.shortcut ? (
              <span className="ms-2 shrink-0 font-mono text-[10.5px] text-muted-foreground">
                {item.shortcut}
              </span>
            ) : null}
          </button>
        )
      })}
    </div>,
    document.body,
  )
}

export type FileDialogEntry = {
  name: string
  path: string
  kind: FileEntryKind
  revision?: string
}

export type FileDialogState =
  | { kind: 'new-file'; parentDir: string }
  | { kind: 'new-folder'; parentDir: string }
  | { kind: 'rename'; entry: FileDialogEntry }
  | { kind: 'move'; entry: FileDialogEntry }
  | { kind: 'delete'; entry: FileDialogEntry }

export function FileActionDialog({
  dialog,
  clientId,
  onClose,
  onCreateFile,
  onCreateFolder,
  onRename,
  onMove,
  onDelete,
}: {
  dialog: FileDialogState | null
  clientId: string
  onClose: () => void
  onCreateFile: (parentDir: string, name: string) => Promise<void>
  onCreateFolder: (parentDir: string, name: string) => Promise<void>
  onRename: (entry: FileDialogEntry, newName: string) => Promise<void>
  onMove: (entry: FileDialogEntry, targetPath: string) => Promise<void>
  onDelete: (entry: FileDialogEntry) => Promise<void>
}) {
  const [value, setValue] = useState('')
  const [error, setError] = useState('')
  const [submitting, setSubmitting] = useState(false)
  const inputRef = useRef<HTMLInputElement>(null)

  useEffect(() => {
    if (!dialog) return
    setError('')
    setSubmitting(false)
    if (dialog.kind === 'new-file' || dialog.kind === 'new-folder') {
      setValue('')
    } else if (dialog.kind === 'rename') {
      setValue(dialog.entry.name)
    } else if (dialog.kind === 'move') {
      setValue(parentFilePath(dialog.entry.path))
    }
    const timer = window.setTimeout(() => {
      const input = inputRef.current
      if (!input) return
      input.focus()
      if (dialog.kind === 'rename') {
        const name = dialog.entry.name
        const dot = dialog.entry.kind === 'file' ? name.lastIndexOf('.') : -1
        if (dot > 0) {
          input.setSelectionRange(0, dot)
        } else {
          input.select()
        }
      } else if (dialog.kind === 'move') {
        input.select()
      }
    }, 20)
    return () => window.clearTimeout(timer)
  }, [dialog])

  if (!dialog) return null

  const isDelete = dialog.kind === 'delete'
  const isRemoteNative = Boolean(clientId && !clientId.startsWith('ml:'))

  const title =
    dialog.kind === 'new-file'
      ? '新建文件'
      : dialog.kind === 'new-folder'
        ? '新建文件夹'
        : dialog.kind === 'rename'
          ? `重命名${dialog.entry.kind === 'directory' ? '文件夹' : '文件'}`
          : dialog.kind === 'move'
            ? `移动${dialog.entry.kind === 'directory' ? '文件夹' : '文件'}`
            : `删除${dialog.entry.kind === 'directory' ? '文件夹' : '文件'}`

  const description =
    dialog.kind === 'new-file' || dialog.kind === 'new-folder'
      ? `目标目录：${dialog.parentDir || '根目录'}`
      : dialog.kind === 'rename'
        ? `当前路径：${dialog.entry.path}`
        : dialog.kind === 'move'
          ? `将「${dialog.entry.name}」移动到目标目录（保留原名，也可输入完整目标路径）`
          : dialog.entry.kind === 'directory'
            ? isRemoteNative
              ? `将永久删除文件夹「${dialog.entry.name}」及其全部子内容，此操作不可撤销。`
              : `将把文件夹「${dialog.entry.name}」移入回收站（.trash/）。`
            : isRemoteNative
              ? `将永久删除文件「${dialog.entry.name}」，此操作不可撤销。`
              : `将把文件「${dialog.entry.name}」移入回收站（.trash/）。`

  const handleSubmit = async () => {
    if (submitting) return
    setError('')
    try {
      if (dialog.kind === 'new-file' || dialog.kind === 'new-folder') {
        const err = validateEntryName(value)
        if (err) {
          setError(err)
          return
        }
        setSubmitting(true)
        if (dialog.kind === 'new-file') {
          await onCreateFile(dialog.parentDir, value.trim())
        } else {
          await onCreateFolder(dialog.parentDir, value.trim())
        }
        onClose()
        return
      }
      if (dialog.kind === 'rename') {
        const err = validateEntryName(value)
        if (err) {
          setError(err)
          return
        }
        const trimmed = value.trim()
        if (trimmed === dialog.entry.name) {
          onClose()
          return
        }
        setSubmitting(true)
        await onRename(dialog.entry, trimmed)
        onClose()
        return
      }
      if (dialog.kind === 'move') {
        const targetDir = normalizeDisplayPath(value)
        const currentParent = parentFilePath(dialog.entry.path)
        const nextPath = joinFilePath(targetDir, dialog.entry.name)
        if (!nextPath || nextPath === dialog.entry.path || targetDir === currentParent) {
          onClose()
          return
        }
        setSubmitting(true)
        await onMove(dialog.entry, nextPath)
        onClose()
        return
      }
      if (dialog.kind === 'delete') {
        setSubmitting(true)
        await onDelete(dialog.entry)
        onClose()
      }
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : '操作失败')
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <Dialog open onOpenChange={(open) => !open && !submitting && onClose()}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription className="break-all">{description}</DialogDescription>
        </DialogHeader>

        {isDelete ? (
          <div className="rounded-lg border border-border bg-muted/40 px-3 py-2 font-mono text-xs break-all text-foreground/90">
            {dialog.entry.path}
          </div>
        ) : (
          <form
            id="file-action-dialog-form"
            onSubmit={(event) => {
              event.preventDefault()
              void handleSubmit()
            }}
            className="space-y-2"
          >
            <input
              ref={inputRef}
              type="text"
              value={value}
              disabled={submitting}
              onChange={(event) => {
                setValue(event.target.value)
                if (error) setError('')
              }}
              placeholder={
                dialog.kind === 'new-file'
                  ? '例如：notes.md 或 main.ts'
                  : dialog.kind === 'new-folder'
                    ? '例如：components'
                    : dialog.kind === 'move'
                      ? '输入目标目录路径（留空为根目录）'
                      : '输入新名称'
              }
              className="h-9 w-full rounded-lg border border-border-accent bg-background px-3 text-sm text-foreground outline-none placeholder:text-muted-foreground focus:border-muted-foreground/70"
            />
          </form>
        )}

        {error ? <p className="text-xs text-destructive">{error}</p> : null}

        <DialogFooter>
          <button
            type="button"
            disabled={submitting}
            onClick={onClose}
            className="inline-flex h-8 items-center justify-center rounded-lg border border-border px-3 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
          >
            取消
          </button>
          <button
            type={isDelete ? 'button' : 'submit'}
            form={isDelete ? undefined : 'file-action-dialog-form'}
            disabled={submitting}
            onClick={isDelete ? () => void handleSubmit() : undefined}
            className={`inline-flex h-8 items-center justify-center gap-1.5 rounded-lg px-3.5 text-xs font-medium transition-colors disabled:opacity-50 ${
              isDelete
                ? 'bg-destructive text-destructive-foreground hover:bg-destructive/90'
                : 'bg-primary text-primary-foreground hover:bg-primary/90'
            }`}
          >
            {submitting ? <Loader2 size={13} className="animate-spin" /> : null}
            <span>
              {isDelete
                ? '确认删除'
                : dialog.kind === 'new-file' || dialog.kind === 'new-folder'
                  ? '创建'
                  : dialog.kind === 'move'
                    ? '移动'
                    : '保存'}
            </span>
          </button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
