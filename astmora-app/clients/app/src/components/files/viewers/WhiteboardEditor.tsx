import {
  Circle,
  Diamond,
  Download,
  Eraser,
  Minus,
  MousePointer,
  MoveRight,
  Pencil,
  Redo2,
  Save,
  Square,
  Type,
  Undo2,
  ZoomIn,
  ZoomOut,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from 'react'

type ToolKind = 'select' | 'rectangle' | 'ellipse' | 'diamond' | 'line' | 'arrow' | 'freedraw' | 'text'

type ExcalElement = {
  id: string
  type: 'rectangle' | 'ellipse' | 'diamond' | 'line' | 'arrow' | 'freedraw' | 'text'
  x: number
  y: number
  width: number
  height: number
  strokeColor?: string
  backgroundColor?: string
  strokeWidth?: number
  points?: Array<[number, number]>
  text?: string
  isDeleted?: boolean
}

type ExcalDoc = {
  type?: string
  version?: number
  source?: string
  elements?: ExcalElement[]
  appState?: Record<string, unknown>
}

const COLORS = ['#e6e8ec', '#2d8b62', '#38bdf8', '#f59e0b', '#f43f5e', '#a78bfa']

function parseExcalidraw(raw: string): { doc: ExcalDoc; elements: ExcalElement[]; parseError?: string } {
  try {
    const parsed = JSON.parse(raw || '{}') as ExcalDoc
    const elements = Array.isArray(parsed.elements)
      ? parsed.elements.filter((e) => e && !e.isDeleted)
      : []
    return { doc: parsed, elements }
  } catch (e) {
    return {
      doc: { type: 'excalidraw', version: 2, elements: [] },
      elements: [],
      parseError: e instanceof Error ? e.message : 'JSON 解析失败',
    }
  }
}

export function WhiteboardEditor({
  path,
  content,
  writable,
  onSaveText,
}: {
  path: string
  content: string
  writable: boolean
  onSaveText?: (nextContent: string) => Promise<void>
}) {
  const initial = useMemo(() => parseExcalidraw(content), [content])
  const [elements, setElements] = useState<ExcalElement[]>(initial.elements)
  const [history, setHistory] = useState<ExcalElement[][]>([])
  const [redoStack, setRedoStack] = useState<ExcalElement[][]>([])
  const [tool, setTool] = useState<ToolKind>('select')
  const [strokeColor, setStrokeColor] = useState('#2d8b62')
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [zoom, setZoom] = useState(1)
  const [pan, setPan] = useState({ x: 0, y: 0 })
  const [dirty, setDirty] = useState(false)
  const [saving, setSaving] = useState(false)
  const [statusMsg, setStatusMsg] = useState('')
  const [editingTextId, setEditingTextId] = useState<string | null>(null)

  const svgRef = useRef<SVGSVGElement>(null)
  const dragRef = useRef<{
    mode: 'draw' | 'move' | 'pan'
    startX: number
    startY: number
    originX: number
    originY: number
    elementId?: string
    snapshot?: ExcalElement[]
  } | null>(null)

  useEffect(() => {
    setElements(initial.elements)
    setHistory([])
    setRedoStack([])
    setSelectedId(null)
    setDirty(false)
    setStatusMsg('')
  }, [initial])

  const commit = useCallback((next: ExcalElement[], prevSnapshot?: ExcalElement[]) => {
    setHistory((h) => [...h.slice(-29), prevSnapshot ?? elements])
    setRedoStack([])
    setElements(next)
    setDirty(true)
  }, [elements])

  const undo = () => {
    if (history.length === 0) return
    const prev = history[history.length - 1]
    setHistory((h) => h.slice(0, -1))
    setRedoStack((r) => [...r, elements])
    setElements(prev)
    setDirty(true)
  }

  const redo = () => {
    if (redoStack.length === 0) return
    const next = redoStack[redoStack.length - 1]
    setRedoStack((r) => r.slice(0, -1))
    setHistory((h) => [...h, elements])
    setElements(next)
    setDirty(true)
  }

  const save = useCallback(async () => {
    if (!writable || !onSaveText || saving) return
    setSaving(true)
    setStatusMsg('')
    try {
      const nextDoc: ExcalDoc = {
        ...initial.doc,
        type: 'excalidraw',
        version: 2,
        source: 'astmora-workbench',
        elements,
      }
      await onSaveText(JSON.stringify(nextDoc, null, 2))
      setDirty(false)
      setStatusMsg('已保存')
    } catch (e) {
      setStatusMsg(e instanceof Error ? e.message : '保存失败')
    } finally {
      setSaving(false)
    }
  }, [elements, initial.doc, onSaveText, saving, writable])

  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 's') {
        ev.preventDefault()
        void save()
      } else if ((ev.key === 'Delete' || ev.key === 'Backspace') && selectedId && !editingTextId) {
        const tag = (ev.target as HTMLElement | null)?.tagName
        if (tag === 'INPUT' || tag === 'TEXTAREA') return
        ev.preventDefault()
        commit(elements.filter((el) => el.id !== selectedId))
        setSelectedId(null)
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [commit, editingTextId, elements, save, selectedId])

  const toCanvas = (clientX: number, clientY: number) => {
    const rect = svgRef.current?.getBoundingClientRect()
    if (!rect) return { x: 0, y: 0 }
    return {
      x: Math.round((clientX - rect.left - pan.x) / zoom),
      y: Math.round((clientY - rect.top - pan.y) / zoom),
    }
  }

  const onCanvasDown = (ev: ReactPointerEvent<SVGSVGElement>) => {
    if (ev.button === 1 || (ev.button === 0 && ev.altKey)) {
      dragRef.current = {
        mode: 'pan',
        startX: ev.clientX,
        startY: ev.clientY,
        originX: pan.x,
        originY: pan.y,
      }
      ev.currentTarget.setPointerCapture(ev.pointerId)
      return
    }
    if (ev.button !== 0) return
    const pt = toCanvas(ev.clientX, ev.clientY)

    if (tool === 'select') {
      if (ev.target === svgRef.current) {
        setSelectedId(null)
        setEditingTextId(null)
      }
      return
    }

    if (!writable) return
    const id = `el-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`
    if (tool === 'text') {
      const nextEl: ExcalElement = {
        id,
        type: 'text',
        x: pt.x,
        y: pt.y,
        width: 140,
        height: 32,
        strokeColor,
        text: '双击编辑文本',
      }
      commit([...elements, nextEl])
      setSelectedId(id)
      setEditingTextId(id)
      setTool('select')
      return
    }

    const snap = [...elements]
    const nextEl: ExcalElement =
      tool === 'freedraw'
        ? {
            id,
            type: 'freedraw',
            x: pt.x,
            y: pt.y,
            width: 0,
            height: 0,
            strokeColor,
            points: [[0, 0]],
          }
        : {
            id,
            type: tool,
            x: pt.x,
            y: pt.y,
            width: 2,
            height: 2,
            strokeColor,
            backgroundColor: tool === 'line' || tool === 'arrow' ? 'transparent' : `${strokeColor}1c`,
            points: tool === 'line' || tool === 'arrow' ? [[0, 0], [2, 2]] : undefined,
          }

    setElements([...snap, nextEl])
    setSelectedId(id)
    dragRef.current = {
      mode: 'draw',
      startX: pt.x,
      startY: pt.y,
      originX: pt.x,
      originY: pt.y,
      elementId: id,
      snapshot: snap,
    }
    ev.currentTarget.setPointerCapture(ev.pointerId)
  }

  const onCanvasMove = (ev: ReactPointerEvent<SVGSVGElement>) => {
    const drag = dragRef.current
    if (!drag) return
    if (drag.mode === 'pan') {
      setPan({
        x: drag.originX + (ev.clientX - drag.startX),
        y: drag.originY + (ev.clientY - drag.startY),
      })
      return
    }
    const pt = toCanvas(ev.clientX, ev.clientY)
    if (drag.mode === 'move' && drag.elementId) {
      const dx = pt.x - drag.startX
      const dy = pt.y - drag.startY
      setElements((prev) =>
        prev.map((el) =>
          el.id === drag.elementId
            ? { ...el, x: drag.originX + dx, y: drag.originY + dy }
            : el,
        ),
      )
      return
    }
    if (drag.mode === 'draw' && drag.elementId) {
      setElements((prev) =>
        prev.map((el) => {
          if (el.id !== drag.elementId) return el
          if (el.type === 'freedraw') {
            const pts = el.points ?? [[0, 0]]
            return { ...el, points: [...pts, [pt.x - el.x, pt.y - el.y]] }
          }
          if (el.type === 'line' || el.type === 'arrow') {
            return {
              ...el,
              width: pt.x - drag.startX,
              height: pt.y - drag.startY,
              points: [[0, 0], [pt.x - drag.startX, pt.y - drag.startY]],
            }
          }
          const nx = Math.min(drag.startX, pt.x)
          const ny = Math.min(drag.startY, pt.y)
          const nw = Math.max(8, Math.abs(pt.x - drag.startX))
          const nh = Math.max(8, Math.abs(pt.y - drag.startY))
          return { ...el, x: nx, y: ny, width: nw, height: nh }
        }),
      )
    }
  }

  const onCanvasUp = () => {
    const drag = dragRef.current
    dragRef.current = null
    if (!drag) return
    if (drag.mode === 'draw' || drag.mode === 'move') {
      setHistory((h) => [...h.slice(-29), drag.snapshot ?? elements])
      setRedoStack([])
      setDirty(true)
      if (drag.mode === 'draw' && tool !== 'freedraw') {
        setTool('select')
      }
    }
  }

  const exportSvg = () => {
    if (!svgRef.current) return
    const serializer = new XMLSerializer()
    const rawSvg = serializer.serializeToString(svgRef.current)
    const blob = new Blob([rawSvg], { type: 'image/svg+xml;charset=utf-8' })
    const url = URL.createObjectURL(blob)
    const a = document.createElement('a')
    a.href = url
    a.download = `${path.split('/').pop() || 'whiteboard'}.svg`
    a.click()
    window.setTimeout(() => URL.revokeObjectURL(url), 1000)
  }

  if (initial.parseError) {
    return (
      <div className="p-4 text-sm text-destructive">
        无法解析白板文件：{initial.parseError}（可切换到「源码」查看原始内容）
      </div>
    )
  }

  const tools: Array<{ id: ToolKind; label: string; icon: typeof MousePointer }> = [
    { id: 'select', label: '选择/拖动', icon: MousePointer },
    { id: 'rectangle', label: '矩形', icon: Square },
    { id: 'ellipse', label: '圆形', icon: Circle },
    { id: 'diamond', label: '菱形', icon: Diamond },
    { id: 'arrow', label: '箭头', icon: MoveRight },
    { id: 'line', label: '直线', icon: Minus },
    { id: 'freedraw', label: '画笔', icon: Pencil },
    { id: 'text', label: '文本', icon: Type },
  ]

  const editingEl = elements.find((e) => e.id === editingTextId) ?? null

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-background">
      <div className="flex flex-wrap items-center gap-1.5 border-b border-border bg-card/50 px-3 py-1.5">
        <div className="flex items-center gap-0.5 rounded-md border border-border bg-background/70 p-0.5">
          {tools.map((t) => {
            const Icon = t.icon
            const active = tool === t.id
            return (
              <button
                key={t.id}
                type="button"
                title={t.label}
                disabled={!writable && t.id !== 'select'}
                onClick={() => setTool(t.id)}
                className={`inline-flex size-7 items-center justify-center rounded transition-colors disabled:opacity-40 ${
                  active ? 'bg-primary text-primary-foreground' : 'text-muted-foreground hover:bg-accent hover:text-foreground'
                }`}
              >
                <Icon size={14} />
              </button>
            )
          })}
        </div>

        <div className="flex items-center gap-1 px-1">
          {COLORS.map((c) => (
            <button
              key={c}
              type="button"
              title={`颜色 ${c}`}
              onClick={() => {
                setStrokeColor(c)
                if (selectedId && writable) {
                  commit(
                    elements.map((el) =>
                      el.id === selectedId
                        ? {
                            ...el,
                            strokeColor: c,
                            backgroundColor:
                              el.type === 'line' || el.type === 'arrow' || el.type === 'freedraw'
                                ? 'transparent'
                                : `${c}1c`,
                          }
                        : el,
                    ),
                  )
                }
              }}
              className={`size-4 rounded-full border ${
                strokeColor === c ? 'scale-110 ring-2 ring-foreground/60' : 'border-border'
              }`}
              style={{ backgroundColor: c }}
            />
          ))}
        </div>

        <div className="flex items-center gap-0.5">
          <button
            type="button"
            title="撤销"
            disabled={history.length === 0}
            onClick={undo}
            className="inline-flex size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-35"
          >
            <Undo2 size={14} />
          </button>
          <button
            type="button"
            title="重做"
            disabled={redoStack.length === 0}
            onClick={redo}
            className="inline-flex size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-35"
          >
            <Redo2 size={14} />
          </button>
          <button
            type="button"
            title="删除选中"
            disabled={!selectedId || !writable}
            onClick={() => {
              if (!selectedId) return
              commit(elements.filter((el) => el.id !== selectedId))
              setSelectedId(null)
            }}
            className="inline-flex size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-destructive disabled:opacity-35"
          >
            <Eraser size={14} />
          </button>
        </div>

        <div className="ms-auto flex items-center gap-1.5 text-xs">
          <button
            type="button"
            title="缩小"
            onClick={() => setZoom((z) => Math.max(0.3, Number((z - 0.15).toFixed(2))))}
            className="inline-flex size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent"
          >
            <ZoomOut size={13.5} />
          </button>
          <span className="w-10 text-center font-mono text-[11px] text-muted-foreground">
            {Math.round(zoom * 100)}%
          </span>
          <button
            type="button"
            title="放大"
            onClick={() => setZoom((z) => Math.min(3, Number((z + 0.15).toFixed(2))))}
            className="inline-flex size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent"
          >
            <ZoomIn size={13.5} />
          </button>
          <button
            type="button"
            onClick={exportSvg}
            className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Download size={12} />
            <span>SVG</span>
          </button>
          {writable && onSaveText && (
            <button
              type="button"
              disabled={!dirty || saving}
              onClick={() => void save()}
              className="inline-flex h-7 items-center gap-1 rounded bg-primary px-2.5 text-[11px] font-medium text-primary-foreground disabled:opacity-45"
            >
              <Save size={12} />
              <span>{saving ? '保存中…' : dirty ? '保存白板' : statusMsg || '已保存'}</span>
            </button>
          )}
        </div>
      </div>

      {editingEl && writable && (
        <div className="flex items-center gap-2 border-b border-border bg-muted/40 px-3 py-1.5 text-xs">
          <span className="text-muted-foreground">编辑文本：</span>
          <input
            autoFocus
            value={editingEl.text ?? ''}
            onChange={(e) => {
              const val = e.target.value
              setElements((prev) =>
                prev.map((item) => (item.id === editingEl.id ? { ...item, text: val } : item)),
              )
              setDirty(true)
            }}
            onKeyDown={(e) => {
              if (e.key === 'Enter' || e.key === 'Escape') setEditingTextId(null)
            }}
            className="h-7 flex-1 rounded border border-border bg-background px-2 text-xs text-foreground outline-none"
          />
          <button
            type="button"
            onClick={() => setEditingTextId(null)}
            className="rounded border border-border px-2 py-1 text-[11px] hover:bg-accent"
          >
            完成
          </button>
        </div>
      )}

      <div className="relative min-h-0 flex-1 overflow-hidden bg-[radial-gradient(circle,rgba(148,163,184,0.16)_1px,transparent_1px)] [background-size:20px_20px]">
        <svg
          ref={svgRef}
          className={`h-full w-full select-none ${tool === 'select' ? 'cursor-default' : 'cursor-crosshair'}`}
          onContextMenu={(ev) => ev.preventDefault()}
          onPointerDown={onCanvasDown}
          onPointerMove={onCanvasMove}
          onPointerUp={onCanvasUp}
        >
          <defs>
            <marker id="excal-arrow" markerWidth="10" markerHeight="7" refX="9" refY="3.5" orient="auto">
              <polygon points="0 0, 10 3.5, 0 7" fill="currentColor" />
            </marker>
          </defs>
          <g transform={`translate(${pan.x}, ${pan.y}) scale(${zoom})`}>
            {elements.map((el) => {
              const stroke = el.strokeColor || '#e6e8ec'
              const fill = el.backgroundColor || 'transparent'
              const isSel = selectedId === el.id
              const startDrag = (ev: ReactPointerEvent<SVGGElement>) => {
                if (tool !== 'select' || ev.button !== 0) return
                ev.stopPropagation()
                setSelectedId(el.id)
                if (!writable) return
                const pt = toCanvas(ev.clientX, ev.clientY)
                dragRef.current = {
                  mode: 'move',
                  startX: pt.x,
                  startY: pt.y,
                  originX: el.x,
                  originY: el.y,
                  elementId: el.id,
                  snapshot: elements,
                }
                svgRef.current?.setPointerCapture(ev.pointerId)
              }

              return (
                <g
                  key={el.id}
                  onPointerDown={startDrag}
                  onDoubleClick={(ev) => {
                    ev.stopPropagation()
                    if (writable) setEditingTextId(el.id)
                  }}
                  style={{ color: stroke, cursor: tool === 'select' ? 'move' : 'crosshair' }}
                >
                  {el.type === 'rectangle' && (
                    <rect
                      x={el.x}
                      y={el.y}
                      width={Math.max(el.width, 4)}
                      height={Math.max(el.height, 4)}
                      rx={8}
                      fill={fill}
                      stroke={stroke}
                      strokeWidth={el.strokeWidth ?? 2}
                    />
                  )}
                  {el.type === 'ellipse' && (
                    <ellipse
                      cx={el.x + el.width / 2}
                      cy={el.y + el.height / 2}
                      rx={Math.max(el.width / 2, 2)}
                      ry={Math.max(el.height / 2, 2)}
                      fill={fill}
                      stroke={stroke}
                      strokeWidth={el.strokeWidth ?? 2}
                    />
                  )}
                  {el.type === 'diamond' && (
                    <polygon
                      points={`${el.x + el.width / 2},${el.y} ${el.x + el.width},${el.y + el.height / 2} ${el.x + el.width / 2},${el.y + el.height} ${el.x},${el.y + el.height / 2}`}
                      fill={fill}
                      stroke={stroke}
                      strokeWidth={el.strokeWidth ?? 2}
                    />
                  )}
                  {(el.type === 'line' || el.type === 'arrow') && (
                    <path
                      d={
                        el.points && el.points.length >= 2
                          ? `M ${el.x + el.points[0][0]} ${el.y + el.points[0][1]} ` +
                            el.points
                              .slice(1)
                              .map((p) => `L ${el.x + p[0]} ${el.y + p[1]}`)
                              .join(' ')
                          : `M ${el.x} ${el.y} L ${el.x + el.width} ${el.y + el.height}`
                      }
                      fill="none"
                      stroke={stroke}
                      strokeWidth={el.strokeWidth ?? 2}
                      markerEnd={el.type === 'arrow' ? 'url(#excal-arrow)' : undefined}
                    />
                  )}
                  {el.type === 'freedraw' && el.points && el.points.length > 0 && (
                    <path
                      d={`M ${el.x + el.points[0][0]} ${el.y + el.points[0][1]} ` + el.points.slice(1).map((p) => `L ${el.x + p[0]} ${el.y + p[1]}`).join(' ')}
                      fill="none"
                      stroke={stroke}
                      strokeWidth={el.strokeWidth ?? 2.2}
                      strokeLinecap="round"
                      strokeLinejoin="round"
                    />
                  )}
                  {el.text && (
                    <text
                      x={el.type === 'text' ? el.x : el.x + el.width / 2}
                      y={el.type === 'text' ? el.y + 18 : el.y + el.height / 2 + 5}
                      textAnchor={el.type === 'text' ? 'start' : 'middle'}
                      fill={stroke}
                      fontSize="14"
                      fontFamily="system-ui, sans-serif"
                    >
                      {el.text}
                    </text>
                  )}
                  {isSel && (
                    <rect
                      x={el.x - 4}
                      y={el.y - 4}
                      width={Math.max(Math.abs(el.width), 24) + 8}
                      height={Math.max(Math.abs(el.height), 24) + 8}
                      fill="none"
                      stroke="#38bdf8"
                      strokeWidth={1.5}
                      strokeDasharray="4 3"
                    />
                  )}
                </g>
              )
            })}
          </g>
        </svg>
        <div className="pointer-events-none absolute bottom-2 left-3 rounded bg-background/80 px-2 py-0.5 text-[11px] text-muted-foreground">
          提示：双击图形可编辑标签 · Alt+拖拽平移画布 · Delete 删除选中 · Ctrl+S 保存
        </div>
      </div>
    </div>
  )
}
