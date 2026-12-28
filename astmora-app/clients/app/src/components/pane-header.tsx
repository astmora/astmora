import type { ReactNode } from 'react'

export function PaneHeader({
  title,
  leading,
  actions,
  children,
}: {
  title?: ReactNode
  leading?: ReactNode
  actions?: ReactNode
  children?: ReactNode
}) {
  return (
    <header className="hidden h-11 shrink-0 items-center gap-2 border-b border-border/70 bg-background px-4 md:flex">
      {leading}
      {title !== undefined ? (
        <h1 className="min-w-0 truncate text-[14px] font-medium tracking-tight text-foreground">{title}</h1>
      ) : null}
      {children}
      {actions ? <div className="ms-auto flex shrink-0 items-center gap-2">{actions}</div> : null}
    </header>
  )
}
