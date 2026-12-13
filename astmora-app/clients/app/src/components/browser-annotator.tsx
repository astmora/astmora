import { ArrowUpRight, Check, Pencil, RotateCcw, Square, Trash2, X } from 'lucide-react'
import { useCallback, useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from 'react'

type AnnotateTool = 'rect' | 'arrow' | 'pen'

type Point = { x: number; y: number }

type AnnotationShape =
  | { kind: 'rect'; color: string; start: Point; end: Point }
  | { kind: 'arrow'; color: string; start: Point; end: Point }
  | { kind: 'pen'; color: string; points: Point[] }

const COLORS = [
  { id: 'red', hex: '#ef4444', label: '红' },
  { id: 'amber', hex: '#f59e0b', label: '黄' },
  { id: 'blue', hex: '#3b82f6', label: '蓝' },
]

function drawShape(ctx: CanvasRenderingContext2D, shape: AnnotationShape, lineWidth: number) {
  ctx.save()
  ctx.strokeStyle = shape.color
  ctx.fillStyle = shape.color
  ctx.lineWidth = lineWidth
  ctx.lineCap = 'round'
  ctx.lineJoin = 'round'

  if (shape.kind === 'rect') {
    const x = Math.min(shape.start.x, shape.end.x)
    const y = Math.min(shape.start.y, shape.end.y)
    const w = Math.abs(shape.end.x - shape.start.x)
    const h = Math.abs(shape.end.y - shape.start.y)
    ctx.strokeRect(x, y, w, h)
    ctx.fillStyle = `${shape.color}1c`
    ctx.fillRect(x, y, w, h)
  } else if (shape.kind === 'arrow') {
    const { start, end } = shape
    const dx = end.x - start.x
    const dy = end.y - start.y
    const angle = Math.atan2(dy, dx)
    const headLen = Math.max(12, lineWidth * 4.2)

    ctx.beginPath()
    ctx.moveTo(start.x, start.y)
    ctx.lineTo(end.x, end.y)
    ctx.stroke()

    ctx.beginPath()
    ctx.moveTo(end.x, end.y)
    ctx.lineTo(
      end.x - headLen * Math.cos(angle - Math.PI / 6),
      end.y - headLen * Math.sin(angle - Math.PI / 6),
    )
    ctx.lineTo(
      end.x - headLen * Math.cos(angle + Math.PI / 6),
      end.y - headLen * Math.sin(angle + Math.PI / 6),
    )
    ctx.closePath()
    ctx.fill()
  } else if (shape.kind === 'pen' && shape.points.length > 0) {
    ctx.beginPath()
    ctx.moveTo(shape.points[0].x, shape.points[0].y)
    for (let i = 1; i < shape.points.length; i += 1) {
      ctx.lineTo(shape.points[i].x, shape.points[i].y)
    }
    ctx.stroke()
  }

  ctx.restore()
}

export function BrowserAnnotator({
  baseDataUrl,
  width,
  height,
  onCancel,
  onConfirm,
}: {
  baseDataUrl: string
  width: number
  height: number
  onCancel: () => void
  onConfirm: (file: File, shapeCount: number) => void
}) {
  const [tool, setTool] = useState<AnnotateTool>('rect')
  const [color, setColor] = useState(COLORS[0].hex)
  const [shapes, setShapes] = useState<AnnotationShape[]>([])
  const [draftShape, setDraftShape] = useState<AnnotationShape | null>(null)
  const [exporting, setExporting] = useState(false)

  const canvasRef = useRef<HTMLCanvasElement>(null)
  const baseImageRef = useRef<HTMLImageElement | null>(null)
  const [imageReady, setImageReady] = useState(false)

  useEffect(() => {
    const img = new Image()
    img.onload = () => {
      baseImageRef.current = img
      setImageReady(true)
    }
    img.src = baseDataUrl
  }, [baseDataUrl])

  const redraw = useCallback(() => {
    const canvas = canvasRef.current
    const img = baseImageRef.current
    if (!canvas || !img) return
    if (canvas.width !== width || canvas.height !== height) {
      canvas.width = width
      canvas.height = height
    }
    const ctx = canvas.getContext('2d')
    if (!ctx) return
    ctx.clearRect(0, 0, width, height)
    ctx.drawImage(img, 0, 0, width, height)
    const strokeW = Math.max(2.5, Math.round(Math.max(width, height) / 340))
    for (const shape of shapes) {
      drawShape(ctx, shape, strokeW)
    }
    if (draftShape) {
      drawShape(ctx, draftShape, strokeW)
    }
  }, [draftShape, height, shapes, width])

  useEffect(() => {
    if (imageReady) redraw()
  }, [imageReady, redraw])

  const toCanvasPoint = (event: ReactPointerEvent<HTMLCanvasElement>): Point | null => {
    const canvas = canvasRef.current
    if (!canvas) return null
    const rect = canvas.getBoundingClientRect()
    if (rect.width <= 0 || rect.height <= 0) return null
    return {
      x: Math.max(0, Math.min(width, ((event.clientX - rect.left) * width) / rect.width)),
      y: Math.max(0, Math.min(height, ((event.clientY - rect.top) * height) / rect.height)),
    }
  }

  const handlePointerDown = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    if (event.button !== 0) return
    const pt = toCanvasPoint(event)
    if (!pt) return
    try {
      event.currentTarget.setPointerCapture(event.pointerId)
    } catch {
      // Ignore synthetic capture failures.
    }
    if (tool === 'pen') {
      setDraftShape({ kind: 'pen', color, points: [pt] })
    } else {
      setDraftShape({ kind: tool, color, start: pt, end: pt })
    }
  }

  const handlePointerMove = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    if (!draftShape) return
    const pt = toCanvasPoint(event)
    if (!pt) return
    if (draftShape.kind === 'pen') {
      setDraftShape({ ...draftShape, points: [...draftShape.points, pt] })
    } else {
      setDraftShape({ ...draftShape, end: pt })
    }
  }

  const handlePointerUp = () => {
    if (!draftShape) return
    setShapes((prev) => [...prev, draftShape])
    setDraftShape(null)
  }

  const handleExport = () => {
    const canvas = canvasRef.current
    if (!canvas || exporting) return
    setExporting(true)
    canvas.toBlob(
      (blob) => {
        setExporting(false)
        if (!blob) return
        const file = new File([blob], `browser-annotation-${Date.now()}.png`, {
          type: 'image/png',
        })
        onConfirm(file, shapes.length)
      },
      'image/png',
      0.95,
    )
  }

  return (
    <div className="absolute inset-0 z-20 flex flex-col bg-background/95 backdrop-blur-xs">
      <div className="flex h-9 shrink-0 items-center justify-between gap-2 border-b border-border/70 bg-card/90 px-2.5 text-xs">
        <div className="flex items-center gap-1">
          <button
            type="button"
            title="矩形框选"
            onClick={() => setTool('rect')}
            className={`inline-flex size-6 items-center justify-center rounded ${
              tool === 'rect' ? 'bg-primary text-primary-foreground' : 'text-muted-foreground hover:bg-muted hover:text-foreground'
            }`}
          >
            <Square size={12.5} strokeWidth={1.8} />
          </button>
          <button
            type="button"
            title="箭头指向"
            onClick={() => setTool('arrow')}
            className={`inline-flex size-6 items-center justify-center rounded ${
              tool === 'arrow' ? 'bg-primary text-primary-foreground' : 'text-muted-foreground hover:bg-muted hover:text-foreground'
            }`}
          >
            <ArrowUpRight size={13.5} strokeWidth={1.8} />
          </button>
          <button
            type="button"
            title="自由画笔"
            onClick={() => setTool('pen')}
            className={`inline-flex size-6 items-center justify-center rounded ${
              tool === 'pen' ? 'bg-primary text-primary-foreground' : 'text-muted-foreground hover:bg-muted hover:text-foreground'
            }`}
          >
            <Pencil size={12.5} strokeWidth={1.8} />
          </button>
          <span className="mx-1 h-3.5 w-px bg-border" />
          {COLORS.map((item) => (
            <button
              key={item.id}
              type="button"
              title={`颜色：${item.label}`}
              onClick={() => setColor(item.hex)}
              className={`inline-flex size-4 items-center justify-center rounded-full border ${
                color === item.hex ? 'scale-110 border-foreground ring-1 ring-foreground/40' : 'border-transparent opacity-80 hover:opacity-100'
              }`}
              style={{ backgroundColor: item.hex }}
            />
          ))}
          <span className="mx-1 h-3.5 w-px bg-border" />
          <button
            type="button"
            title="撤销上一笔"
            disabled={shapes.length === 0}
            onClick={() => setShapes((prev) => prev.slice(0, -1))}
            className="inline-flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-35"
          >
            <RotateCcw size={12.5} strokeWidth={1.7} />
          </button>
          <button
            type="button"
            title="清空标注"
            disabled={shapes.length === 0}
            onClick={() => setShapes([])}
            className="inline-flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-35"
          >
            <Trash2 size={12.5} strokeWidth={1.7} />
          </button>
        </div>

        <div className="flex items-center gap-1.5">
          <button
            type="button"
            onClick={onCancel}
            className="inline-flex h-6 items-center gap-1 rounded-md border border-border px-2 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground"
          >
            <X size={12} />
            <span>取消</span>
          </button>
          <button
            type="button"
            disabled={exporting || !imageReady}
            onClick={handleExport}
            className="inline-flex h-6 items-center gap-1 rounded-md bg-primary px-2.5 text-[11px] font-medium text-primary-foreground hover:opacity-90 disabled:opacity-40"
          >
            <Check size={12} />
            <span>插入对话</span>
          </button>
        </div>
      </div>

      <div
        className="flex min-h-0 flex-1 items-center justify-center overflow-hidden bg-panel/30 p-2"
        onContextMenu={(event) => event.preventDefault()}
      >
        <canvas
          ref={canvasRef}
          style={{ aspectRatio: `${width} / ${height}` }}
          onContextMenu={(event) => event.preventDefault()}
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={handlePointerUp}
          onPointerCancel={handlePointerUp}
          className="max-h-full max-w-full cursor-crosshair rounded-md border border-primary/50 bg-black/5 shadow-sm touch-none"
        />
      </div>
      <div className="flex h-6 shrink-0 items-center justify-between border-t border-border/50 px-2.5 text-[10.5px] text-muted-foreground">
        <span>在画面上圈选或画箭头标注，点「插入对话」直接附带截图发送给 Agent</span>
        <span className="tabular-nums">{shapes.length} 处标注</span>
      </div>
    </div>
  )
}
