import {
  AlertTriangle,
  Check,
  ChevronLeft,
  ChevronRight,
  Copy,
  CornerDownLeft,
  Search,
  X,
} from 'lucide-react'
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'

export function AstmoraLogo({ className = 'size-5' }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="currentColor"
      className={className}
      aria-hidden="true"
    >
      <path d="M 9.78,3.15 Q 9.92,2.81 10.28,2.81 L 13.44,2.81 Q 14.08,2.81 13.83,3.41 L 6.45,20.85 Q 6.30,21.19 5.94,21.19 L 3.06,21.19 Q 2.14,21.19 2.50,20.34 Z" />
      <path d="M 14.51,5.42 Q 14.85,4.62 15.19,5.42 L 21.50,20.34 Q 21.86,21.19 20.94,21.19 L 18.06,21.19 Q 17.70,21.19 17.55,20.85 L 12.83,9.68 Q 12.76,9.54 12.83,9.40 Z" />
      <path d="M 11.56,13.96 Q 12.00,13.10 12.44,13.96 L 14.94,18.87 Q 15.37,19.72 14.45,19.48 L 12.08,18.88 Q 12.00,18.86 11.92,18.88 L 9.55,19.48 Q 8.63,19.72 9.06,18.87 Z" />
    </svg>
  )
}

export type BadgeTone = 'jade' | 'sky' | 'amber' | 'rose' | 'violet' | 'neutral'

const TONE_CLASS: Record<BadgeTone, string> = {
  jade: 'bg-emerald-500/10 text-emerald-700 dark:text-emerald-300 border-emerald-500/25',
  sky: 'bg-sky-500/10 text-sky-700 dark:text-sky-300 border-sky-500/25',
  amber: 'bg-amber-500/10 text-amber-700 dark:text-amber-300 border-amber-500/25',
  rose: 'bg-rose-500/10 text-rose-700 dark:text-rose-300 border-rose-500/25',
  violet: 'bg-violet-500/10 text-violet-700 dark:text-violet-300 border-violet-500/25',
  neutral: 'bg-subtle text-fg-secondary border-line',
}

export function Badge({
  tone = 'neutral',
  dot,
  children,
}: {
  tone?: BadgeTone
  dot?: 'on' | 'off' | 'danger'
  children: ReactNode
}) {
  return (
    <span
      className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-[11px] font-medium whitespace-nowrap ${TONE_CLASS[tone]}`}
    >
      {dot && (
        <span
          className={`size-1.5 rounded-full ${
            dot === 'on'
              ? 'bg-emerald-500 shadow-[0_0_6px_rgba(16,185,129,0.75)]'
              : dot === 'danger'
                ? 'bg-rose-500'
                : 'bg-fg-muted/60'
          }`}
        />
      )}
      {children}
    </span>
  )
}

export function CopyPill({
  value,
  display,
  onCopied,
  accent = false,
}: {
  value: string
  display?: string
  onCopied?: (value: string) => void
  accent?: boolean
}) {
  const [copied, setCopied] = useState(false)

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(value)
    } catch {
      const ta = document.createElement('textarea')
      ta.value = value
      document.body.appendChild(ta)
      ta.select()
      document.execCommand('copy')
      ta.remove()
    }
    setCopied(true)
    onCopied?.(value)
    window.setTimeout(() => setCopied(false), 1500)
  }

  return (
    <button
      type="button"
      onClick={() => void handleCopy()}
      title={`点击复制：${value}`}
      className={`group inline-flex items-center gap-1.5 rounded-md border px-2 py-0.5 font-mono text-[11.5px] transition-colors ${
        accent
          ? 'border-emerald-500/30 bg-emerald-500/10 text-brand-text hover:bg-emerald-500/18'
          : 'border-line bg-subtle/70 text-fg hover:border-line-strong hover:bg-subtle'
      }`}
    >
      <span className="max-w-[260px] truncate">{display || value}</span>
      {copied ? (
        <Check className="size-3 shrink-0 text-emerald-500" />
      ) : (
        <Copy className="size-3 shrink-0 text-fg-muted opacity-65 transition-opacity group-hover:opacity-100" />
      )}
    </button>
  )
}

export function EmptyState({
  icon,
  title,
  description,
}: {
  icon: ReactNode
  title: string
  description?: string
}) {
  return (
    <div className="flex flex-col items-center justify-center px-6 py-14 text-center">
      <div className="mb-3 flex size-10 items-center justify-center rounded-xl border border-line bg-subtle text-fg-muted">
        {icon}
      </div>
      <div className="text-sm font-medium text-fg">{title}</div>
      {description && (
        <p className="mt-1 max-w-sm text-xs text-fg-muted">{description}</p>
      )}
    </div>
  )
}

export function PaginationBar({
  total,
  page,
  pageSize,
  onPageChange,
}: {
  total: number
  page: number
  pageSize: number
  onPageChange: (next: number) => void
}) {
  const totalPages = Math.max(1, Math.ceil(total / pageSize))
  if (total <= pageSize) return null
  const start = (page - 1) * pageSize + 1
  const end = Math.min(total, page * pageSize)

  return (
    <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line bg-subtle/30 px-4 py-2.5 text-[11.5px] text-fg-muted">
      <span className="tabular-nums">
        显示 {start}–{end} / 共 {total} 条
      </span>
      <div className="flex items-center gap-1.5">
        <button
          type="button"
          disabled={page <= 1}
          onClick={() => onPageChange(page - 1)}
          className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-elevated px-2.5 text-xs text-fg transition-colors hover:border-line-strong disabled:opacity-40"
        >
          <ChevronLeft className="size-3.5" />
          <span>上一页</span>
        </button>
        <span className="px-2 font-mono text-[11px] text-fg-secondary tabular-nums">
          {page} / {totalPages}
        </span>
        <button
          type="button"
          disabled={page >= totalPages}
          onClick={() => onPageChange(page + 1)}
          className="inline-flex h-7 items-center gap-1 rounded-lg border border-line bg-elevated px-2.5 text-xs text-fg transition-colors hover:border-line-strong disabled:opacity-40"
        >
          <span>下一页</span>
          <ChevronRight className="size-3.5" />
        </button>
      </div>
    </div>
  )
}

export function ConfirmDialog({
  open,
  title,
  description,
  confirmLabel = '确认',
  danger = false,
  busy = false,
  onConfirm,
  onClose,
}: {
  open: boolean
  title: string
  description: string
  confirmLabel?: string
  danger?: boolean
  busy?: boolean
  onConfirm: () => void
  onClose: () => void
}) {
  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !busy) onClose()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [open, busy, onClose])

  if (!open) return null
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-xs"
      onClick={() => !busy && onClose()}
    >
      <div
        role="dialog"
        aria-modal="true"
        className="animate-modal-in w-full max-w-md rounded-2xl border border-line-strong bg-elevated p-5 shadow-[var(--shadow-modal)]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-start gap-3">
          {danger && (
            <div className="mt-0.5 flex size-9 shrink-0 items-center justify-center rounded-xl border border-rose-500/25 bg-rose-500/10 text-rose-500">
              <AlertTriangle className="size-4" />
            </div>
          )}
          <div className="min-w-0 flex-1">
            <h3 className="text-sm font-semibold text-fg">{title}</h3>
            <p className="mt-1.5 text-xs leading-relaxed text-fg-secondary">{description}</p>
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={onClose}
            aria-label="关闭弹窗"
            className="rounded-lg p-1 text-fg-muted hover:bg-subtle hover:text-fg disabled:opacity-40"
          >
            <X className="size-4" />
          </button>
        </div>
        <div className="mt-5 flex justify-end gap-2">
          <button
            type="button"
            disabled={busy}
            onClick={onClose}
            className="h-8 rounded-lg border border-line bg-subtle px-3.5 text-xs font-medium text-fg hover:border-line-strong disabled:opacity-50"
          >
            取消
          </button>
          <button
            type="button"
            disabled={busy}
            onClick={onConfirm}
            className={`h-8 rounded-lg px-3.5 text-xs font-medium transition-opacity disabled:opacity-50 ${
              danger
                ? 'bg-rose-600 text-white hover:bg-rose-500'
                : 'bg-cta text-cta-fg hover:opacity-90'
            }`}
          >
            {busy ? '处理中…' : confirmLabel}
          </button>
        </div>
      </div>
    </div>
  )
}

export function InputDialog({
  open,
  title,
  description,
  placeholder,
  initialValue = '',
  confirmLabel = '保存',
  busy = false,
  onSubmit,
  onClose,
}: {
  open: boolean
  title: string
  description: string
  placeholder?: string
  initialValue?: string
  confirmLabel?: string
  busy?: boolean
  onSubmit: (value: string) => void
  onClose: () => void
}) {
  const [value, setValue] = useState(initialValue)

  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !busy) onClose()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [open, busy, onClose])

  if (!open) return null
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-xs"
      onClick={() => !busy && onClose()}
    >
      <div
        role="dialog"
        aria-modal="true"
        className="animate-modal-in w-full max-w-md rounded-2xl border border-line-strong bg-elevated p-5 shadow-[var(--shadow-modal)]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-start justify-between gap-3">
          <div>
            <h3 className="text-sm font-semibold text-fg">{title}</h3>
            <p className="mt-1 text-xs leading-relaxed text-fg-secondary">{description}</p>
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={onClose}
            aria-label="关闭弹窗"
            className="rounded-lg p-1 text-fg-muted hover:bg-subtle hover:text-fg disabled:opacity-40"
          >
            <X className="size-4" />
          </button>
        </div>
        <form
          className="mt-4 space-y-4"
          onSubmit={(e) => {
            e.preventDefault()
            if (value.trim()) onSubmit(value.trim())
          }}
        >
          <input
            autoFocus
            value={value}
            onChange={(e) => setValue(e.target.value)}
            placeholder={placeholder}
            className="h-9 w-full rounded-lg border border-line-strong bg-bg px-3 font-mono text-xs text-fg outline-none focus:border-brand"
          />
          <div className="flex justify-end gap-2">
            <button
              type="button"
              disabled={busy}
              onClick={onClose}
              className="h-8 rounded-lg border border-line bg-subtle px-3.5 text-xs font-medium text-fg hover:border-line-strong disabled:opacity-50"
            >
              取消
            </button>
            <button
              type="submit"
              disabled={busy || !value.trim()}
              className="h-8 rounded-lg bg-cta px-3.5 text-xs font-medium text-cta-fg hover:opacity-90 disabled:opacity-50"
            >
              {busy ? '保存中…' : confirmLabel}
            </button>
          </div>
        </form>
      </div>
    </div>
  )
}

export type CommandItem = {
  id: string
  group: string
  label: string
  subtitle?: string
  keywords?: string
  icon?: ReactNode
  badge?: string
  run: () => void
}

export function CommandPalette({
  open,
  items,
  onClose,
}: {
  open: boolean
  items: CommandItem[]
  onClose: () => void
}) {
  const [query, setQuery] = useState('')
  const [activeIndex, setActiveIndex] = useState(0)
  const inputRef = useRef<HTMLInputElement | null>(null)

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return items.slice(0, 24)
    return items
      .filter((item) =>
        `${item.label} ${item.subtitle || ''} ${item.group} ${item.keywords || ''}`
          .toLowerCase()
          .includes(q),
      )
      .slice(0, 24)
  }, [items, query])

  useEffect(() => {
    if (!open) return
    setQuery('')
    setActiveIndex(0)
    window.setTimeout(() => inputRef.current?.focus(), 10)
  }, [open])

  useEffect(() => {
    setActiveIndex(0)
  }, [query])

  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        onClose()
      } else if (e.key === 'ArrowDown') {
        e.preventDefault()
        setActiveIndex((idx) => (filtered.length ? (idx + 1) % filtered.length : 0))
      } else if (e.key === 'ArrowUp') {
        e.preventDefault()
        setActiveIndex((idx) =>
          filtered.length ? (idx - 1 + filtered.length) % filtered.length : 0,
        )
      } else if (e.key === 'Enter' && filtered[activeIndex]) {
        e.preventDefault()
        const target = filtered[activeIndex]
        onClose()
        target.run()
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [open, filtered, activeIndex, onClose])

  if (!open) return null

  return (
    <div
      className="fixed inset-0 z-50 flex items-start justify-center bg-black/55 px-4 pt-[12vh] backdrop-blur-xs"
      onClick={onClose}
    >
      <div
        role="dialog"
        aria-modal="true"
        className="animate-modal-in w-full max-w-lg overflow-hidden rounded-2xl border border-line-strong bg-elevated shadow-[var(--shadow-modal)]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2.5 border-b border-line px-4 py-3">
          <Search className="size-4 shrink-0 text-fg-muted" />
          <input
            ref={inputRef}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="搜索功能模块、设备、账号或快捷操作…"
            className="w-full bg-transparent text-xs text-fg placeholder:text-fg-muted outline-none"
          />
          <span className="kbd-chip shrink-0">ESC</span>
        </div>

        <div className="max-h-[360px] overflow-y-auto p-2">
          {filtered.length === 0 ? (
            <div className="py-10 text-center text-xs text-fg-muted">
              没有找到与「{query}」匹配的模块或资源
            </div>
          ) : (
            <div className="space-y-0.5">
              {filtered.map((item, idx) => {
                const selected = idx === activeIndex
                return (
                  <button
                    key={item.id}
                    type="button"
                    onMouseEnter={() => setActiveIndex(idx)}
                    onClick={() => {
                      onClose()
                      item.run()
                    }}
                    className={`flex w-full items-center justify-between gap-3 rounded-xl px-3 py-2 text-left transition-colors ${
                      selected ? 'bg-subtle text-fg' : 'text-fg-secondary hover:bg-subtle/60'
                    }`}
                  >
                    <div className="flex min-w-0 items-center gap-2.5">
                      {item.icon && (
                        <span className={selected ? 'text-brand' : 'text-fg-muted'}>
                          {item.icon}
                        </span>
                      )}
                      <div className="min-w-0">
                        <div className="truncate text-xs font-medium text-fg">{item.label}</div>
                        {item.subtitle && (
                          <div className="truncate font-mono text-[10.5px] text-fg-muted">
                            {item.subtitle}
                          </div>
                        )}
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                      <span className="rounded-md bg-bg px-1.5 py-0.5 text-[10px] text-fg-muted">
                        {item.badge || item.group}
                      </span>
                      {selected && <CornerDownLeft className="size-3 text-brand" />}
                    </div>
                  </button>
                )
              })}
            </div>
          )}
        </div>

        <div className="flex items-center justify-between border-t border-line bg-subtle/35 px-4 py-2 text-[10.5px] text-fg-muted">
          <div className="flex items-center gap-3">
            <span className="inline-flex items-center gap-1">
              <span className="kbd-chip">↑↓</span> 选择
            </span>
            <span className="inline-flex items-center gap-1">
              <span className="kbd-chip">↵</span> 打开
            </span>
          </div>
          <span>Astmora Hub 快捷命令</span>
        </div>
      </div>
    </div>
  )
}
