import { ChevronDown } from 'lucide-react'
import type { ReactNode } from 'react'

/** Refined mobile header bar with navigation trigger, title/subtitle, and right actions. */
export function PhoneBar({
  navigation,
  title,
  subtitle,
  onTitle,
  titleLabel,
  actions,
}: {
  navigation: ReactNode
  title: string
  subtitle?: string
  onTitle?: () => void
  titleLabel?: string
  actions?: ReactNode
}) {
  const heading = (
    <>
      <span className="flex w-full max-w-full items-center gap-1">
        <span className="truncate text-[16.5px] font-semibold leading-5 tracking-[-0.01em] text-foreground">
          {title}
        </span>
        {onTitle ? (
          <ChevronDown size={14} strokeWidth={1.75} className="shrink-0 text-muted-foreground/75" />
        ) : null}
      </span>
      {subtitle ? (
        <span className="mt-0.5 w-full max-w-full truncate text-[12.5px] leading-4 text-muted-foreground">
          {subtitle}
        </span>
      ) : null}
    </>
  )
  return (
    <header className="shrink-0 border-b border-border/55 bg-background/95 px-3.5 pt-[env(safe-area-inset-top)] backdrop-blur-md md:hidden">
      <div className="flex h-14 items-center gap-2.5">
        <div className="flex shrink-0 items-center">{navigation}</div>
        {onTitle ? (
          <button
            type="button"
            className="flex min-w-0 flex-1 flex-col items-start rounded-lg py-1 text-left transition-opacity active:opacity-75"
            aria-label={titleLabel || title}
            aria-haspopup="dialog"
            onClick={onTitle}
          >
            {heading}
          </button>
        ) : (
          <div className="flex min-w-0 flex-1 flex-col items-start">{heading}</div>
        )}
        {actions ? <div className="flex shrink-0 items-center gap-1.5">{actions}</div> : null}
      </div>
    </header>
  )
}
