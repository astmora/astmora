import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { createPortal } from 'react-dom'

import { cn } from '@/lib/utils'

function isEditableMenuTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false
  return Boolean(target.closest('input, textarea, [contenteditable=""], [contenteditable="true"]'))
}

export function ContextMenuSurface({
  point,
  ariaLabel,
  onClose,
  className,
  children,
  repositionKey,
  allowInternalInputContextMenu = false,
}: {
  point: { x: number; y: number }
  ariaLabel: string
  onClose: () => void
  className?: string
  children: ReactNode
  repositionKey?: string | number
  allowInternalInputContextMenu?: boolean
}) {
  const ref = useRef<HTMLDivElement>(null)
  const [box, setBox] = useState({ left: point.x, top: point.y, ready: false })
  const onCloseRef = useRef(onClose)
  onCloseRef.current = onClose

  useLayoutEffect(() => {
    const node = ref.current
    if (!node) return
    const rect = node.getBoundingClientRect()
    const left = Math.max(8, Math.min(point.x, window.innerWidth - rect.width - 8))
    const top = Math.max(8, Math.min(point.y, window.innerHeight - rect.height - 8))
    setBox({ left, top, ready: true })
  }, [point.x, point.y, repositionKey])

  useEffect(() => {
    const close = () => onCloseRef.current()
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') close()
    }
    const onPointerDown = (event: PointerEvent) => {
      if (ref.current?.contains(event.target as Node)) return
      close()
    }
    const onContextMenu = (event: MouseEvent) => {
      if (ref.current?.contains(event.target as Node)) return
      close()
    }
    const onScroll = (event: Event) => {
      if (event.target instanceof Node && ref.current?.contains(event.target)) return
      close()
    }
    window.addEventListener('keydown', onKey)
    window.addEventListener('resize', close)
    window.addEventListener('blur', close)
    window.addEventListener('pointerdown', onPointerDown, true)
    window.addEventListener('contextmenu', onContextMenu, true)
    window.addEventListener('scroll', onScroll, true)
    return () => {
      window.removeEventListener('keydown', onKey)
      window.removeEventListener('resize', close)
      window.removeEventListener('blur', close)
      window.removeEventListener('pointerdown', onPointerDown, true)
      window.removeEventListener('contextmenu', onContextMenu, true)
      window.removeEventListener('scroll', onScroll, true)
    }
  }, [])

  if (typeof document === 'undefined') return null

  return createPortal(
    <div
      ref={ref}
      role="menu"
      aria-label={ariaLabel}
      data-native-overlay="menu"
      onPointerDown={(event) => event.stopPropagation()}
      onContextMenu={(event) => {
        if (allowInternalInputContextMenu && isEditableMenuTarget(event.target)) return
        event.preventDefault()
        event.stopPropagation()
      }}
      className={cn(
        'fixed z-50 rounded-xl border border-border-accent/85 bg-popover/96 p-1 text-[12px] text-popover-foreground shadow-[var(--shadow-popover)] backdrop-blur-xl',
        className,
      )}
      style={{ left: box.left, top: box.top, visibility: box.ready ? 'visible' : 'hidden' }}
    >
      {children}
    </div>,
    document.body,
  )
}
