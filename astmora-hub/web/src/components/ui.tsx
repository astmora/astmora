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
