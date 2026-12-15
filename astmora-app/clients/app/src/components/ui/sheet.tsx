import * as React from 'react'
import * as SheetPrimitive from '@radix-ui/react-dialog'
import { XIcon } from 'lucide-react'
import { cn } from '@/lib/utils'

const SheetControlContext = React.createContext<(open: boolean) => void>(() => {})

function Sheet({ ...props }: React.ComponentProps<typeof SheetPrimitive.Root>) {
  return (
    <SheetControlContext.Provider value={props.onOpenChange ?? (() => {})}>
      <SheetPrimitive.Root data-slot='sheet' {...props} />
    </SheetControlContext.Provider>
  )
}

function SheetTrigger({
  ...props
}: React.ComponentProps<typeof SheetPrimitive.Trigger>) {
  return <SheetPrimitive.Trigger data-slot='sheet-trigger' {...props} />
}

function SheetClose({
  ...props
}: React.ComponentProps<typeof SheetPrimitive.Close>) {
  return <SheetPrimitive.Close data-slot='sheet-close' {...props} />
}

function SheetPortal({
  ...props
}: React.ComponentProps<typeof SheetPrimitive.Portal>) {
  return <SheetPrimitive.Portal data-slot='sheet-portal' {...props} />
}

function SheetOverlay({
  className,
  ...props
}: React.ComponentProps<typeof SheetPrimitive.Overlay>) {
  return (
    <SheetPrimitive.Overlay
      data-slot='sheet-overlay'
      className={cn(
        'fixed inset-0 z-50 bg-black/50 data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:animate-in data-[state=open]:fade-in-0',
        className
      )}
      {...props}
    />
  )
}

function SheetContent({
  className,
  children,
  side = 'right',
  onOpenChange,
  onPointerDownOutside,
  onInteractOutside,
  ...props
}: React.ComponentProps<typeof SheetPrimitive.Content> & {
  side?: 'top' | 'right' | 'bottom' | 'left'
  onOpenChange?: (open: boolean) => void
}) {
  const closeFromRoot = React.useContext(SheetControlContext)
  const [dragY, setDragY] = React.useState(0)
  const [snapping, setSnapping] = React.useState(false)
  const grabNode = React.useRef<HTMLDivElement | null>(null)
  const grabListeners = React.useRef<{
    node: HTMLDivElement
    down: (event: PointerEvent) => void
    move: (event: PointerEvent) => void
    up: (event: PointerEvent) => void
  } | null>(null)
  const drag = React.useRef<{
    pointerId: number
    y: number
    startedAt: number
  } | null>(null)
  const snapTimer = React.useRef<number | null>(null)

  const clearSnap = React.useCallback(() => {
    if (snapTimer.current !== null) {
      window.clearTimeout(snapTimer.current)
      snapTimer.current = null
    }
  }, [])

  const detachGrab = React.useCallback(() => {
    const state = grabListeners.current
    if (state) {
      state.node.removeEventListener('pointerdown', state.down)
      state.node.removeEventListener('pointermove', state.move)
      state.node.removeEventListener('pointerup', state.up)
      state.node.removeEventListener('pointercancel', state.up)
    }
    drag.current = null
  }, [])

  const attachGrab = React.useCallback(
    (node: HTMLDivElement) => {
      detachGrab()
      grabNode.current = node
      if (side !== 'bottom') return

      const down = (event: PointerEvent) => {
        if (event.pointerType === 'mouse' || drag.current) return
        drag.current = {
          pointerId: event.pointerId,
          y: event.clientY,
          startedAt: Date.now(),
        }
        try {
          node.setPointerCapture(event.pointerId)
        } catch {
          // WebView can retire a fast synthetic pointer before capture lands.
        }
        setDragY(0)
        setSnapping(false)
        clearSnap()
      }
      const move = (event: PointerEvent) => {
        const state = drag.current
        if (!state || state.pointerId !== event.pointerId) return
        event.preventDefault()
        setDragY(Math.max(0, event.clientY - state.y))
      }
      const up = (event: PointerEvent) => {
        const state = drag.current
        if (!state || state.pointerId !== event.pointerId) return
        drag.current = null
        const distance = Math.max(0, event.clientY - state.y)
        const elapsed = Math.max(1, Date.now() - state.startedAt)
        const shouldClose = distance > 96 || distance / elapsed > 0.45
        setDragY(0)
        if (shouldClose) {
          setSnapping(false)
          clearSnap()
          ;(onOpenChange ?? closeFromRoot)(false)
        } else {
          setSnapping(true)
          snapTimer.current = window.setTimeout(() => {
            setSnapping(false)
            snapTimer.current = null
          }, 220)
        }
      }

      const listeners = { down, move, up }
      grabListeners.current = { node, ...listeners }
      node.addEventListener('pointerdown', down)
      node.addEventListener('pointermove', move, { passive: false })
      node.addEventListener('pointerup', up)
      node.addEventListener('pointercancel', up)
    },
    [closeFromRoot, detachGrab, onOpenChange, side],
  )

  const setGrabNode = React.useCallback(
    (node: HTMLDivElement | null) => {
      detachGrab()
      grabNode.current = node
      if (node) attachGrab(node)
    },
    [attachGrab, detachGrab],
  )

  React.useEffect(() => {
    const node = grabNode.current
    if (node) attachGrab(node)
    return () => {
      clearSnap()
      detachGrab()
    }
  }, [attachGrab, clearSnap, detachGrab])

  return (
    <SheetPortal>
      <SheetOverlay
        style={dragY > 0 ? { opacity: Math.max(0, 1 - dragY / 320) } : undefined}
      />
      <SheetPrimitive.Content
        data-slot='sheet-content'
        onPointerDownOutside={(e) => {
          if (e.target instanceof Element && e.target.closest('[data-custom-select-menu="true"]')) {
            e.preventDefault()
            return
          }
          onPointerDownOutside?.(e)
        }}
        onInteractOutside={(e) => {
          if (e.target instanceof Element && e.target.closest('[data-custom-select-menu="true"]')) {
            e.preventDefault()
            return
          }
          onInteractOutside?.(e)
        }}
        style={
          side === 'bottom' && dragY > 0
            ? {
                transform: `translateY(${dragY}px)`,
                transition: 'none',
                willChange: 'transform',
              }
            : side === 'bottom' && snapping
              ? {
                  transform: 'translateY(0)',
                  transition: 'transform 220ms cubic-bezier(0.2, 0, 0, 1)',
                }
              : undefined
        }
        className={cn(
          'fixed z-50 flex flex-col gap-4 bg-card shadow-2xl shadow-black/40 transition ease-in-out data-[state=closed]:animate-out data-[state=closed]:duration-260 data-[state=open]:animate-in data-[state=open]:duration-360',
          side === 'right' &&
            'inset-y-0 inset-e-0 h-full w-3/4 border-s border-border data-[state=closed]:slide-out-to-end data-[state=open]:slide-in-from-end sm:max-w-sm',
          side === 'left' &&
            'inset-y-0 inset-s-0 h-full w-3/4 border-e border-border data-[state=closed]:slide-out-to-start data-[state=open]:slide-in-from-start sm:max-w-sm',
          side === 'top' &&
            'inset-x-0 top-0 h-auto border-b border-border data-[state=closed]:slide-out-to-top data-[state=open]:slide-in-from-top',
          side === 'bottom' &&
            'inset-x-0 bottom-0 h-auto rounded-t-[1.75rem] border-t border-border/80 data-[state=closed]:slide-out-to-bottom data-[state=open]:slide-in-from-bottom',
          className
        )}
        {...props}
      >
        {side === 'bottom' && (
          <div
            ref={setGrabNode}
            data-sheet-grab
            className='absolute inset-x-0 top-0 z-10 h-20 cursor-grab touch-none'
          >
            <div className='mx-auto mt-2 h-1 w-9 rounded-full bg-muted-foreground/40' />
          </div>
        )}
        {children}
        <SheetPrimitive.Close className='absolute inset-e-3.5 top-3.5 inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus:outline-hidden disabled:pointer-events-none'>
          <XIcon className='size-4' />
          <span className='sr-only'>Close</span>
        </SheetPrimitive.Close>
      </SheetPrimitive.Content>
    </SheetPortal>
  )
}

function SheetHeader({ className, ...props }: React.ComponentProps<'div'>) {
  return (
    <div
      data-slot='sheet-header'
      className={cn('flex flex-col gap-1.5 p-4', className)}
      {...props}
    />
  )
}

function SheetFooter({ className, ...props }: React.ComponentProps<'div'>) {
  return (
    <div
      data-slot='sheet-footer'
      className={cn('mt-auto flex flex-col gap-2 p-4', className)}
      {...props}
    />
  )
}

function SheetTitle({
  className,
  ...props
}: React.ComponentProps<typeof SheetPrimitive.Title>) {
  return (
    <SheetPrimitive.Title
      data-slot='sheet-title'
      className={cn('font-semibold text-foreground', className)}
      {...props}
    />
  )
}

function SheetDescription({
  className,
  ...props
}: React.ComponentProps<typeof SheetPrimitive.Description>) {
  return (
    <SheetPrimitive.Description
      data-slot='sheet-description'
      className={cn('text-sm text-muted-foreground', className)}
      {...props}
    />
  )
}

export {
  Sheet,
  SheetTrigger,
  SheetClose,
  SheetContent,
  SheetHeader,
  SheetFooter,
  SheetTitle,
  SheetDescription,
}
