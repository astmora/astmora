import { useCallback, useEffect, useRef, type MouseEvent as ReactMouseEvent } from 'react'

export const WINDOW_DRAG_THRESHOLD_PX = 4
export const WINDOW_MAXIMIZE_COOLDOWN_MS = 220

const INTERACTIVE_TAGS = new Set([
  'A',
  'BUTTON',
  'INPUT',
  'SELECT',
  'TEXTAREA',
  'LABEL',
  'SUMMARY',
])

const INTERACTIVE_ROLES = new Set([
  'button',
  'link',
  'menuitem',
  'menu',
  'tab',
  'checkbox',
  'radio',
  'switch',
  'option',
])

type ElementLike = {
  tagName?: string
  parentElement?: ElementLike | null
  getAttribute?: (name: string) => string | null
  hasAttribute?: (name: string) => boolean
}

/**
 * Returns true if the event target (or any ancestor up to `boundary`) is an
 * interactive control or explicitly opts out of window dragging.
 */
export function isInteractiveTitlebarTarget(
  target: EventTarget | null,
  boundary?: EventTarget | null,
): boolean {
  let node = target as ElementLike | null
  while (node && node !== boundary) {
    const tag = typeof node.tagName === 'string' ? node.tagName.toUpperCase() : ''
    if (tag && INTERACTIVE_TAGS.has(tag)) return true

    const getAttr = typeof node.getAttribute === 'function' ? node.getAttribute.bind(node) : null
    if (getAttr) {
      if (getAttr('data-no-window-drag') === 'true') return true
      if (getAttr('data-tauri-drag-region') === 'false') return true
      const role = (getAttr('role') || '').trim().toLowerCase()
      if (role && INTERACTIVE_ROLES.has(role)) return true
      const contentEditable = getAttr('contenteditable')
      if (contentEditable !== null && contentEditable !== 'false') return true
      const tabIndex = getAttr('tabindex')
      if (tabIndex !== null && tabIndex !== '-1') return true
    }

    node = node.parentElement ?? null
  }
  return false
}

export function shouldStartWindowDrag(
  start: { x: number; y: number },
  current: { x: number; y: number },
  thresholdPx = WINDOW_DRAG_THRESHOLD_PX,
): boolean {
  return Math.hypot(current.x - start.x, current.y - start.y) >= thresholdPx
}

/**
 * Unified frameless-window titlebar drag & double-click maximize handler.
 *
 * Avoids combining `data-tauri-drag-region` with React mouse handlers (which
 * causes Tauri v2's `drag.js` and React to BOTH fire maximize toggles on one
 * double-click, snapping the window right back) and delays `start_dragging`
 * until the pointer actually moves past `WINDOW_DRAG_THRESHOLD_PX`, preventing
 * Win32 `ReleaseCapture()` + `WM_NCLBUTTONDOWN` from swallowing click #2 or
 * triggering Aero Snap unmaximize jitter on Windows WebView2.
 */
export function useDesktopWindowDrag({
  enabled,
  onStartDrag,
  onToggleMaximize,
}: {
  enabled: boolean
  onStartDrag: () => Promise<unknown> | void
  onToggleMaximize: () => Promise<unknown> | void
}) {
  const cleanupDragRef = useRef<(() => void) | null>(null)
  const toggleInFlightRef = useRef(false)
  const lastToggleAtRef = useRef(0)

  const cancelPendingDrag = useCallback(() => {
    const cleanup = cleanupDragRef.current
    cleanupDragRef.current = null
    cleanup?.()
  }, [])

  useEffect(() => {
    if (!enabled) {
      cancelPendingDrag()
    }
    return cancelPendingDrag
  }, [cancelPendingDrag, enabled])

  const onMouseDown = useCallback(
    (event: ReactMouseEvent<HTMLElement>) => {
      if (!enabled || event.button !== 0) return
      if (isInteractiveTitlebarTarget(event.target, event.currentTarget)) return

      event.preventDefault()
      cancelPendingDrag()

      // Never start an OS drag on click #2+ (double/triple-click to maximize/restore).
      if (event.detail >= 2) return

      const start = { x: event.screenX, y: event.screenY }

      const cleanup = () => {
        window.removeEventListener('mousemove', handleMouseMove, true)
        window.removeEventListener('mouseup', handleCancel, true)
        window.removeEventListener('blur', handleCancel)
        window.removeEventListener('contextmenu', handleCancel, true)
        if (cleanupDragRef.current === cleanup) {
          cleanupDragRef.current = null
        }
      }

      const handleCancel = () => {
        cleanup()
      }

      const handleMouseMove = (moveEvent: MouseEvent) => {
        if ((moveEvent.buttons & 1) === 0) {
          cleanup()
          return
        }
        if (shouldStartWindowDrag(start, { x: moveEvent.screenX, y: moveEvent.screenY })) {
          cleanup()
          void onStartDrag()
        }
      }

      cleanupDragRef.current = cleanup
      window.addEventListener('mousemove', handleMouseMove, true)
      window.addEventListener('mouseup', handleCancel, true)
      window.addEventListener('blur', handleCancel)
      window.addEventListener('contextmenu', handleCancel, true)
    },
    [cancelPendingDrag, enabled, onStartDrag],
  )

  const onDoubleClick = useCallback(
    (event: ReactMouseEvent<HTMLElement>) => {
      if (!enabled || event.button !== 0) return
      if (isInteractiveTitlebarTarget(event.target, event.currentTarget)) return

      event.preventDefault()
      cancelPendingDrag()

      const now = Date.now()
      if (toggleInFlightRef.current || now - lastToggleAtRef.current < WINDOW_MAXIMIZE_COOLDOWN_MS) {
        return
      }
      toggleInFlightRef.current = true
      lastToggleAtRef.current = now
      void Promise.resolve(onToggleMaximize()).finally(() => {
        toggleInFlightRef.current = false
      })
    },
    [cancelPendingDrag, enabled, onToggleMaximize],
  )

  return { onMouseDown, onDoubleClick }
}
