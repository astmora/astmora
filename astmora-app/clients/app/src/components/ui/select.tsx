import * as React from 'react'

import { cn } from '@/lib/utils'

export type SelectSize = 'xs' | 'sm' | 'md'

export interface SelectProps extends Omit<React.ComponentProps<'select'>, 'size'> {
  size?: SelectSize
  variant?: 'default' | 'compact' | 'bare'
  surface?: 'theme' | 'dark'
}

const SIZE_CLASSES: Record<SelectSize, string> = {
  xs: 'h-7 rounded-md px-2 text-xs',
  sm: 'h-8 rounded-lg px-2.5 text-xs',
  md: 'h-9 rounded-lg px-3 text-sm',
}

function Select({
  className,
  size = 'sm',
  variant = 'default',
  surface = 'theme',
  ...props
}: SelectProps) {
  return (
    <select
      data-slot="select"
      data-select-variant={variant === 'default' ? undefined : variant}
      data-select-surface={surface === 'theme' ? undefined : surface}
      className={cn(
        variant === 'bare'
          ? 'min-w-0 bg-transparent text-xs text-foreground outline-none'
          : 'block w-full min-w-0 border border-border-accent/90 bg-card/85 text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.03)] transition-all duration-150 outline-none hover:border-border-accent focus-visible:border-brand/70 focus-visible:ring-[3px] focus-visible:ring-brand/15 disabled:pointer-events-none disabled:cursor-not-allowed disabled:opacity-50 aria-invalid:border-destructive dark:bg-input/70',
        variant !== 'bare' && SIZE_CLASSES[size],
        className,
      )}
      {...props}
    />
  )
}

export { Select }
