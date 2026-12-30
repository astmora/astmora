import { AlertTriangle, Check, Copy, X } from 'lucide-react'
import { useState, type ReactNode } from 'react'

export function AstmoraLogo({ className = 'size-5' }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="currentColor"
      className={className}
      aria-hidden="true"
    >
      <path d="M 11.64,2.14 Q 12.00,1.93 12.36,2.14 L 19.32,6.16 Q 20.23,6.68 19.32,7.20 L 15.44,9.44 Q 15.23,9.57 15.02,9.44 L 12.21,7.82 Q 12.00,7.70 11.79,7.82 L 8.98,9.44 Q 8.77,9.57 8.56,9.44 L 4.68,7.20 Q 3.77,6.68 4.68,6.16 Z" />
      <path d="M 3.41,17.65 Q 3.04,17.44 3.04,17.02 L 3.04,8.98 Q 3.04,7.94 3.95,8.46 L 7.83,10.71 Q 8.04,10.83 8.04,11.07 L 8.04,14.31 Q 8.04,14.56 8.25,14.68 L 11.06,16.30 Q 11.27,16.42 11.27,16.66 L 11.27,21.15 Q 11.27,22.19 10.37,21.67 Z" />
      <path d="M 20.96,17.02 Q 20.96,17.44 20.59,17.65 L 13.63,21.67 Q 12.73,22.19 12.73,21.15 L 12.73,16.66 Q 12.73,16.42 12.94,16.30 L 15.75,14.68 Q 15.96,14.56 15.96,14.31 L 15.96,11.07 Q 15.96,10.83 16.17,10.71 L 20.05,8.46 Q 20.96,7.94 20.96,8.98 Z" />
      <path d="M 11.76,9.40 Q 12.00,9.26 12.24,9.40 L 14.36,10.63 Q 14.60,10.77 14.60,11.05 L 14.60,13.50 Q 14.60,13.77 14.36,13.91 L 12.24,15.14 Q 12.00,15.28 11.76,15.14 L 9.64,13.91 Q 9.40,13.77 9.40,13.50 L 9.40,11.05 Q 9.40,10.77 9.64,10.63 Z" />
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
  if (!open) return null
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-xs"
      onClick={onClose}
    >
      <div
        className="w-full max-w-md rounded-2xl border border-line-strong bg-elevated p-5 shadow-[var(--shadow-modal)]"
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
            onClick={onClose}
            className="rounded-lg p-1 text-fg-muted hover:bg-subtle hover:text-fg"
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

  if (!open) return null
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-xs"
      onClick={onClose}
    >
      <div
        className="w-full max-w-md rounded-2xl border border-line-strong bg-elevated p-5 shadow-[var(--shadow-modal)]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-start justify-between gap-3">
          <div>
            <h3 className="text-sm font-semibold text-fg">{title}</h3>
            <p className="mt-1 text-xs leading-relaxed text-fg-secondary">{description}</p>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg p-1 text-fg-muted hover:bg-subtle hover:text-fg"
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
