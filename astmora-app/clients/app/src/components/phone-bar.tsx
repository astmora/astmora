import type { ReactNode } from 'react'

/** Compact 44px mobile header with a navigation trigger, title, and optional actions. */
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
      <span className="w-full max-w-full truncate text-base font-medium leading-5">{title}</span>
      {subtitle ? (
        <span className="w-full max-w-full truncate text-sm leading-5 text-muted-foreground">{subtitle}</span>
      ) : null}
    </>
  )
  return (
    <header className="shrink-0 px-3 pt-[env(safe-area-inset-top)] md:hidden">
      <div className="flex h-14 items-center gap-2">
        <div className="flex shrink-0 items-center">{navigation}</div>
        {onTitle ? (
          <button
            type="button"
            className="flex min-w-0 flex-1 flex-col items-start text-left"
            aria-label={titleLabel || title}
            aria-haspopup="dialog"
            onClick={onTitle}
          >
            {heading}
          </button>
        ) : (
          <div className="flex min-w-0 flex-1 flex-col items-start">{heading}</div>
        )}
        {actions ? <div className="flex shrink-0 items-center">{actions}</div> : null}
      </div>
    </header>
  )
}
