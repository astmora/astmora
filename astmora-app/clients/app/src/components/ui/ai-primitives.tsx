import { AlertCircle, AlertTriangle, Check, CheckCircle2, Info } from 'lucide-react'
import { useEffect, useState, type ReactNode } from 'react'

import { cn } from '@/lib/utils'

const CHEVRON_DELAYS = Array.from({ length: 9 }, (_, i) => {
  const row = Math.floor(i / 3)
  const column = i % 3
  return (column + Math.abs(row - 1)) * 90
})

/** Format elapsed duration since `startedAtMs` as `0.0s` or `1m 2.3s`. */
export function formatElapsed(startedAtMs: number, nowMs: number): string {
  const totalTenths = Math.round(Math.max(0, nowMs - startedAtMs) / 100)
  const minutes = Math.floor(totalTenths / 600)
  const seconds = (totalTenths % 600) / 10
  if (minutes === 0) return `${seconds.toFixed(1)}s`
  return `${minutes}m ${seconds.toFixed(1)}s`
}

/** 3x3 pixel wave loader with chevron wavefront delays. */
export function PixelWaveLoader({ className }: { className?: string }) {
  return (
    <span
      aria-hidden
      className={cn('inline-grid shrink-0 grid-cols-[repeat(3,4px)] gap-[1.5px]', className)}
    >
      {CHEVRON_DELAYS.map((delay, i) => (
        <span
          key={i}
          className="astmora-pixel-dot h-[4px] w-[4px] rounded-[1px] bg-foreground opacity-15"
          style={{ animationDelay: `${delay}ms` }}
        />
      ))}
    </span>
  )
}

/** Smooth horizontal luminance sweep for live AI activity labels. */
export function ShimmerText({
  children,
  className,
}: {
  children: ReactNode
  className?: string
}) {
  return <span className={cn('astmora-shimmer-text', className)}>{children}</span>
}

/** Live AI working indicator: 3x3 pixel wave, shimmering label, optional tool preview, elapsed timer, optional meta. */
export function AiLoadingState({
  label = '思考中',
  detail,
  startedAt,
  meta,
  className,
}: {
  label?: string
  detail?: string
  startedAt?: number
  meta?: string
  className?: string
}) {
  const [fallbackStart] = useState(() => Date.now())
  const effectiveStart = startedAt && startedAt > 0 ? startedAt : fallbackStart
  const [now, setNow] = useState(() => Date.now())

  useEffect(() => {
    setNow(Date.now())
    const timer = window.setInterval(() => setNow(Date.now()), 200)
    return () => window.clearInterval(timer)
  }, [effectiveStart])

  return (
    <span
      role="status"
      aria-live="polite"
      className={cn('inline-flex min-w-0 max-w-full items-center gap-2', className)}
    >
      <PixelWaveLoader />
      <ShimmerText
        className={cn(
          'text-[13px] font-medium',
          detail ? 'shrink-0 max-w-[78%] truncate sm:max-w-none' : 'truncate',
        )}
      >
        {label}
      </ShimmerText>
      {detail ? (
        <span
          title={detail}
          className="min-w-0 flex-1 truncate font-mono text-[12px] text-muted-foreground/75"
        >
          {detail}
        </span>
      ) : null}
      <span className="shrink-0 font-mono text-[11.5px] text-muted-foreground tabular-nums">
        {formatElapsed(effectiveStart, now)}
      </span>
      {meta ? (
        <span className="hidden shrink-0 font-mono text-[11px] text-muted-foreground/80 tabular-nums sm:inline">
          · {meta}
        </span>
      ) : null}
    </span>
  )
}

/** Pop-in completion beat for resolved interactive cards. */
export function SuccessPop({
  label,
  className,
}: {
  label: string
  className?: string
}) {
  return (
    <span role="status" className={cn('inline-flex items-center gap-2', className)}>
      <span className="astmora-pop-in inline-flex size-5 shrink-0 items-center justify-center rounded-full bg-status-success text-white">
        <Check size={11.5} strokeWidth={2.75} aria-hidden />
      </span>
      <span className="astmora-fade-up text-xs font-medium text-foreground">{label}</span>
    </span>
  )
}

export type NoticeTone = 'info' | 'warning' | 'error' | 'success'

/** Calm tinted box where the icon carries the tone color and text stays primary ink. */
export function Notice({
  tone = 'info',
  children,
  className,
}: {
  tone?: NoticeTone
  children: ReactNode
  className?: string
}) {
  const Icon =
    tone === 'error'
      ? AlertCircle
      : tone === 'warning'
        ? AlertTriangle
        : tone === 'success'
          ? CheckCircle2
          : Info

  const containerTone =
    tone === 'error'
      ? 'border-destructive/30 bg-destructive/8'
      : tone === 'warning'
        ? 'border-status-warning/35 bg-status-warning/10'
        : tone === 'success'
          ? 'border-status-success/35 bg-status-success/10'
          : 'border-border-accent bg-muted/50'

  const iconTone =
    tone === 'error'
      ? 'text-destructive'
      : tone === 'warning'
        ? 'text-status-warning'
        : tone === 'success'
          ? 'text-status-success'
          : 'text-muted-foreground'

  return (
    <div
      role={tone === 'error' ? 'alert' : 'status'}
      className={cn(
        'flex items-start gap-2 rounded-lg border px-3 py-2 text-xs leading-5 text-foreground',
        containerTone,
        className,
      )}
    >
      <Icon size={14} strokeWidth={1.75} className={cn('mt-0.5 shrink-0', iconTone)} aria-hidden />
      <div className="min-w-0 flex-1">{children}</div>
    </div>
  )
}
