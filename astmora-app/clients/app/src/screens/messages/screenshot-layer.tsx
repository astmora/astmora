import {
  useEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from 'react'
import { createPortal } from 'react-dom'
import { cropIsValid, type ScreenshotCrop } from '../../screenshot'

export function ScreenshotSelectLayer({
  onCancel,
  onCapture,
}: {
  onCancel: () => void
  onCapture: (crop: ScreenshotCrop | null) => void
}) {
  const origin = useRef<{ x: number; y: number } | null>(null)
  const [crop, setCrop] = useState<ScreenshotCrop | null>(null)
  const [dragging, setDragging] = useState(false)
  const cropRef = useRef(crop)
  cropRef.current = crop

  useEffect(() => {
    const previousUserSelect = document.body.style.userSelect
    const previousOverflow = document.documentElement.style.overflow
    document.body.style.userSelect = 'none'
    document.documentElement.style.overflow = 'hidden'
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        event.stopPropagation()
        onCancel()
        return
      }
      const current = cropRef.current
      if (event.key === 'Enter' && cropIsValid(current)) {
        event.preventDefault()
        event.stopPropagation()
        onCapture(normalizeCrop(current))
      }
    }
    window.addEventListener('keydown', onKey, true)
    return () => {
      document.body.style.userSelect = previousUserSelect
      document.documentElement.style.overflow = previousOverflow
      window.removeEventListener('keydown', onKey, true)
    }
  }, [onCancel, onCapture])

  function point(event: ReactPointerEvent<HTMLDivElement>) {
    return {
      x: clampView(event.clientX, window.innerWidth),
      y: clampView(event.clientY, window.innerHeight),
    }
  }

  function onPointerDown(event: ReactPointerEvent<HTMLDivElement>) {
    if (event.button !== 0) return
    if (event.target instanceof Element && event.target.closest('[data-screenshot-action]')) return
    event.preventDefault()
    const start = point(event)
    origin.current = start
    setDragging(true)
    setCrop({ x: start.x, y: start.y, width: 0, height: 0 })
    event.currentTarget.setPointerCapture(event.pointerId)
  }

  function onPointerMove(event: ReactPointerEvent<HTMLDivElement>) {
    const start = origin.current
    if (!start) return
    setCrop(boxBetween(start, point(event)))
  }

  function onPointerUp() {
    const start = origin.current
    origin.current = null
    setDragging(false)
    if (!start) return
    setCrop((current) => (cropIsValid(current) ? normalizeCrop(current) : null))
  }

  const readyCrop = !dragging && cropIsValid(crop) && crop ? normalizeCrop(crop) : null
  const bar = readyCrop ? placeShotBar(readyCrop) : null

  return createPortal(
    <div
      data-screenshot-ui=""
      role="dialog"
      aria-label="自定义截图"
      className="fixed inset-0 z-[200] cursor-crosshair touch-none select-none"
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerUp}
      onContextMenu={(event) => event.preventDefault()}
    >
      {!(crop && crop.width > 0 && crop.height > 0) && <div className="pointer-events-none absolute inset-0 bg-black/45" />}
      {crop && crop.width > 0 && crop.height > 0 && (
        <div
          className="pointer-events-none absolute border-2 border-white"
          style={{
            left: crop.x,
            top: crop.y,
            width: Math.max(crop.width, 1),
            height: Math.max(crop.height, 1),
            boxShadow: '0 0 0 9999px rgba(0, 0, 0, 0.45)',
          }}
        >
          <span className="absolute bottom-1 left-1 rounded bg-black/70 px-1.5 py-0.5 text-[11px] leading-4 text-white">
            {Math.round(crop.width)} × {Math.round(crop.height)}
          </span>
        </div>
      )}
      <div
        data-screenshot-action=""
        className="absolute start-1/2 top-[max(0.75rem,env(safe-area-inset-top))] flex -translate-x-1/2 items-center gap-2 rounded-xl border border-white/20 bg-black/80 px-2 py-1.5 text-xs text-white shadow-lg"
      >
        <span className="px-1">拖拽框选，Esc 取消</span>
        <button
          type="button"
          className="inline-flex h-8 items-center rounded-lg px-2 font-medium hover:bg-white/10"
          onClick={onCancel}
        >
          取消
        </button>
        <button
          type="button"
          className="inline-flex h-8 items-center rounded-lg bg-white/15 px-2 font-medium hover:bg-white/25"
          onClick={() => onCapture(null)}
        >
          截取当前页面
        </button>
      </div>
      {readyCrop && bar && (
        <div
          data-screenshot-action=""
          className="absolute flex items-center gap-2 rounded-xl border border-white/20 bg-black/80 p-1.5 shadow-lg"
          style={{ left: bar.left, top: bar.top }}
        >
          <button
            type="button"
            className="inline-flex h-8 items-center rounded-lg px-2 text-xs font-medium text-white hover:bg-white/10"
            onClick={onCancel}
          >
            取消
          </button>
          <button
            type="button"
            className="inline-flex h-8 items-center rounded-lg bg-brand px-3 text-xs font-medium text-white"
            onClick={() => onCapture(readyCrop)}
          >
            截取选区
          </button>
        </div>
      )}
    </div>,
    document.body,
  )
}

export function boxBetween(start: { x: number; y: number }, end: { x: number; y: number }): ScreenshotCrop {
  const x = Math.min(start.x, end.x)
  const y = Math.min(start.y, end.y)
  return { x, y, width: Math.abs(end.x - start.x), height: Math.abs(end.y - start.y) }
}

export function normalizeCrop(crop: ScreenshotCrop): ScreenshotCrop {
  return {
    x: Math.round(crop.x),
    y: Math.round(crop.y),
    width: Math.round(crop.width),
    height: Math.round(crop.height),
  }
}

export function placeShotBar(crop: ScreenshotCrop) {
  const width = 168
  const height = 44
  let left = crop.x + crop.width - width
  let top = crop.y + crop.height + 8
  if (left < 8) left = 8
  if (left + width > window.innerWidth - 8) left = Math.max(8, window.innerWidth - width - 8)
  if (top + height > window.innerHeight - 8) top = crop.y - height - 8
  if (top < 8) top = 8
  return { left, top }
}

export function clampView(value: number, max: number) {
  return Math.min(max, Math.max(0, value))
}

export function nextFrame() {
  return new Promise((resolve) => window.requestAnimationFrame(() => resolve(undefined)))
}

