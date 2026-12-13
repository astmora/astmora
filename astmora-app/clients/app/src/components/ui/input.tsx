import * as React from 'react'
import { cn } from '@/lib/utils'

function Input({ className, type, ...props }: React.ComponentProps<'input'>) {
  return (
    <input
      type={type}
      data-slot='input'
      className={cn(
        'flex h-9 w-full min-w-0 rounded-lg border border-border-accent/90 bg-card/85 px-3 py-1.5 text-sm text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.03)] transition-all duration-150 outline-none selection:bg-brand/25 selection:text-foreground file:inline-flex file:h-7 file:border-0 file:bg-transparent file:text-sm file:font-medium file:text-foreground placeholder:text-muted-foreground/80 hover:border-border-accent focus-visible:border-brand/70 focus-visible:ring-[3px] focus-visible:ring-brand/15 disabled:pointer-events-none disabled:cursor-not-allowed disabled:opacity-50 aria-invalid:border-destructive dark:bg-input/70',
        className
      )}
      {...props}
    />
  )
}

export { Input }
