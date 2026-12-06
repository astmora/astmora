import type { ReactNode } from 'react'

import { Separator } from '@/components/ui/separator'
import { SidebarTrigger, useSidebar } from '@/components/ui/sidebar'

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
  const { open } = useSidebar()

  return (
    <header className="hidden h-11 shrink-0 items-center gap-2 border-b border-border bg-background px-3 md:flex">
      {!open && (
        <>
          <SidebarTrigger className="size-7 shrink-0 text-muted-foreground hover:bg-accent hover:text-foreground" />
          <Separator orientation="vertical" className="h-4" />
        </>
      )}
      {leading}
      {title !== undefined ? (
        <h1 className="min-w-0 truncate text-[14px] font-normal text-foreground">{title}</h1>
      ) : null}
      {children}
      {actions ? <div className="ms-auto flex shrink-0 items-center gap-2">{actions}</div> : null}
    </header>
  )
}
