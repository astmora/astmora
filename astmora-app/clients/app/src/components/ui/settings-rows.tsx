import { Link } from '@tanstack/react-router'
import { ChevronRight } from 'lucide-react'
import type { ReactNode } from 'react'

import { cn } from '@/lib/utils'

/** Consistent section heading aligned flush to the outer edge of its group. */
export function SectionHeading({
  title,
  description,
  action,
  className,
}: {
  title: string
  description?: string
  action?: ReactNode
  className?: string
}) {
  return (
    <div className={cn('flex items-start justify-between gap-3', className)}>
      <div className="min-w-0 space-y-0.5">
        <h2 className="text-[13.5px] font-semibold tracking-tight text-foreground">{title}</h2>
        {description ? <p className="text-xs leading-relaxed text-muted-foreground">{description}</p> : null}
      </div>
      {action ? <div className="shrink-0">{action}</div> : null}
    </div>
  )
}

/** Titled, bordered group of settings rows following the one-page-edge alignment rule. */
export function SettingsGroup({
  title,
  description,
  action,
  label,
  children,
  className,
}: {
  title?: string
  description?: string
  action?: ReactNode
  label?: string
  children: ReactNode
  className?: string
}) {
  return (
    <section className={cn('space-y-3', className)} aria-label={label ?? title}>
      {title ? <SectionHeading title={title} description={description} action={action} /> : null}
      <div className="divide-y divide-border/80 overflow-hidden rounded-2xl border border-border/90 bg-card shadow-[var(--shadow-card)]">
        {children}
      </div>
    </section>
  )
}

/** Label + optional description on the left, control on the right. */
export function SettingsRow({
  title,
  description,
  control,
  children,
  className,
}: {
  title: ReactNode
  description?: ReactNode
  control?: ReactNode
  children?: ReactNode
  className?: string
}) {
  return (
    <div className={cn('px-4 py-3.5', className)}>
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
        <div className="min-w-0 flex-1 space-y-0.5">
          <div className="text-[13.5px] font-medium text-foreground">{title}</div>
          {description ? (
            <div className="text-xs leading-relaxed text-muted-foreground">{description}</div>
          ) : null}
        </div>
        {control ? <div className="shrink-0">{control}</div> : null}
      </div>
      {children ? <div className="mt-3">{children}</div> : null}
    </div>
  )
}

/** Clickable settings navigation row with leading icon plate, optional badge, and chevron. */
export function SettingsListRow({
  to,
  onClick,
  icon,
  title,
  description,
  badge,
  className,
}: {
  to?: string
  onClick?: () => void
  icon?: ReactNode
  title: string
  description?: string
  badge?: ReactNode
  className?: string
}) {
  const inner = (
    <>
      <div className="flex min-w-0 items-center gap-3">
        {icon ? (
          <span className="inline-flex size-8.5 shrink-0 items-center justify-center rounded-xl border border-border/80 bg-muted/60 text-foreground/85 transition-colors group-hover:border-brand/30 group-hover:bg-brand/10 group-hover:text-brand dark:group-hover:text-brand-bright">
            {icon}
          </span>
        ) : null}
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <p className="truncate text-[13.5px] font-medium text-foreground">{title}</p>
            {badge}
          </div>
          {description ? (
            <p className="truncate text-xs text-muted-foreground">{description}</p>
          ) : null}
        </div>
      </div>
      <ChevronRight
        size={16}
        className="shrink-0 text-muted-foreground/80 transition-transform duration-150 group-hover:translate-x-0.5 group-hover:text-foreground"
        aria-hidden
      />
    </>
  )

  const rowClass = cn(
    'group flex w-full items-center justify-between gap-3 px-4 py-3.5 text-left transition-colors hover:bg-muted/50',
    className,
  )

  if (to) {
    return (
      <Link to={to as never} className={rowClass}>
        {inner}
      </Link>
    )
  }

  return (
    <button type="button" onClick={onClick} className={rowClass}>
      {inner}
    </button>
  )
}

/** Bordered block for non-row settings content. */
export function SettingsCard({
  children,
  className,
}: {
  children: ReactNode
  className?: string
}) {
  return (
    <div
      className={cn(
        'rounded-2xl border border-border/90 bg-card p-4 shadow-[var(--shadow-card)]',
        className,
      )}
    >
      {children}
    </div>
  )
}
