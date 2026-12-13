import * as React from 'react'
import { Slot } from '@radix-ui/react-slot'
import { cva, type VariantProps } from 'class-variance-authority'
import { cn } from '@/lib/utils'

const buttonVariants = cva(
  "inline-flex items-center justify-center gap-2 whitespace-nowrap rounded-lg text-sm font-medium transition-all duration-150 disabled:pointer-events-none disabled:opacity-50 [&_svg]:pointer-events-none [&_svg:not([class*='size-'])]:size-4 shrink-0 [&_svg]:shrink-0 outline-none focus-visible:border-brand/60 focus-visible:ring-brand/25 focus-visible:ring-[3px] aria-invalid:ring-destructive/20 dark:aria-invalid:ring-destructive/40 aria-invalid:border-destructive",
  {
    variants: {
      variant: {
        default:
          'bg-primary text-primary-foreground shadow-[0_1px_2px_rgba(0,0,0,0.12),inset_0_1px_0_rgba(255,255,255,0.12)] hover:bg-primary/90',
        brand:
          'bg-brand text-on-brand shadow-[0_1px_2px_rgba(0,0,0,0.16),inset_0_1px_0_rgba(255,255,255,0.18)] hover:bg-brand/90',
        destructive:
          'bg-destructive text-white shadow-xs hover:bg-destructive/90 focus-visible:ring-destructive/20 dark:focus-visible:ring-destructive/40 dark:bg-destructive/80',
        'destructive-secondary':
          'bg-secondary text-muted-foreground hover:bg-destructive/12 hover:text-destructive active:bg-destructive/18',
        outline:
          'border border-border-accent/85 bg-card/80 shadow-[0_1px_2px_rgba(0,0,0,0.03)] hover:bg-accent/80 hover:text-accent-foreground dark:bg-input/45 dark:border-border-accent dark:hover:bg-input/75',
        secondary:
          'bg-secondary text-secondary-foreground shadow-[0_1px_2px_rgba(0,0,0,0.03)] hover:bg-secondary/80',
        ghost:
          'hover:bg-accent/75 hover:text-accent-foreground dark:hover:bg-accent/55',
        link: 'text-link underline-offset-4 hover:underline',
      },
      size: {
        xs: 'h-6.5 rounded-md gap-1 px-2.5 text-xs has-[>svg]:px-1.5',
        default: 'h-9 px-4 py-2 has-[>svg]:px-3',
        sm: 'h-8 rounded-lg gap-1.5 px-3 text-[13px] has-[>svg]:px-2.5',
        lg: 'h-10 rounded-xl px-6 has-[>svg]:px-4',
        icon: 'size-9 rounded-lg',
        'icon-sm': 'size-7.5 rounded-lg',
        'icon-xs': 'size-6.5 rounded-md',
      },
    },
    defaultVariants: {
      variant: 'default',
      size: 'default',
    },
  }
)

function Button({
  className,
  variant,
  size,
  asChild = false,
  ...props
}: React.ComponentProps<'button'> &
  VariantProps<typeof buttonVariants> & {
    asChild?: boolean
  }) {
  const Comp = asChild ? Slot : 'button'

  return (
    <Comp
      data-slot='button'
      className={cn(buttonVariants({ variant, size, className }))}
      {...props}
    />
  )
}

export { Button, buttonVariants }
