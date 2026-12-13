import { Diamond, Link2, Plus, Save, Square, Trash2, ZoomIn, ZoomOut } from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from 'react'

type FlowNode = {
  id: string
  label: string
  shape: 'rect' | 'rounded' | 'diamond'
  x: number
  y: number
  w: number
  h: number
  style: string
}

type FlowEdge = {
  id: string
  source: string
  target: string
  label: string
  style: string
}

function parseDrawioXml(xml: string): { nodes: FlowNode[]; edges: FlowEdge[]; error?: string } {
  try {
    const parser = new DOMParser()
    const doc = parser.parseFromString(xml, 'text/xml')
    if (doc.querySelector('parsererror')) {
      return { nodes: [], edges: [], error: 'Draw.io XML 解析失败' }
    }
    const cells = Array.from(doc.querySelectorAll('mxCell'))
    const nodes: FlowNode[] = []
    const edges: FlowEdge[] = []
    for (const cell of cells) {
      const id = cell.getAttribute('id') || ''
      if (id === '0' || id === '1') continue
      const isEdge = cell.getAttribute('edge') === '1'
      const isVertex = cell.getAttribute('vertex') === '1'
      const style = cell.getAttribute('style') || ''
      const value = (cell.getAttribute('value') || '').replace(/<[^>]+>/g, '')

      if (isEdge) {
        const source = cell.getAttribute('source') || ''
        const target = cell.getAttribute('target') || ''
        if (source && target) {
          edges.push({ id, source, target, label: value, style })
        }
      } else if (isVertex || cell.querySelector('mxGeometry')) {
        const geom = cell.querySelector('mxGeometry')
        const x = Number(geom?.getAttribute('x') ?? 80)
        const y = Number(geom?.getAttribute('y') ?? 80)
        const w = Number(geom?.getAttribute('width') ?? 130)
        const h = Number(geom?.getAttribute('height') ?? 54)
        const shape: FlowNode['shape'] = style.includes('rhombus')
          ? 'diamond'
          : style.includes('rounded=1')
            ? 'rounded'
            : 'rect'
        nodes.push({
          id,
          label: value || '节点',
          shape,
          x: Number.isFinite(x) ? x : 80,
          y: Number.isFinite(y) ? y : 80,
          w: Number.isFinite(w) && w > 20 ? w : 130,
          h: Number.isFinite(h) && h > 20 ? h : 54,
          style,
        })
      }
    }
    return { nodes, edges }
  } catch (e) {
    return { nodes: [], edges: [], error: e instanceof Error ? e.message : 'XML 解析异常' }
  }
}

function escapeXmlAttr(raw: string): string {
  return raw
    .replace(/&/g, '&amp;')
    .replace(/"/g, '&quot;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
}

function serializeDrawioXml(nodes: FlowNode[], edges: FlowEdge[]): string {
  const cellLines: string[] = [
    `        <mxCell id="0" />`,
    `        <mxCell id="1" parent="0" />`,
  ]
  for (const n of nodes) {
    const defaultStyle =
      n.shape === 'diamond'
        ? 'rhombus;whiteSpace=wrap;html=1;'
        : n.shape === 'rounded'
          ? 'rounded=1;whiteSpace=wrap;html=1;'
          : 'whiteSpace=wrap;html=1;'
    const st = n.style || defaultStyle
    cellLines.push(
      `        <mxCell id="${escapeXmlAttr(n.id)}" value="${escapeXmlAttr(n.label)}" style="${escapeXmlAttr(st)}" vertex="1" parent="1">\n          <mxGeometry x="${Math.round(n.x)}" y="${Math.round(n.y)}" width="${Math.round(n.w)}" height="${Math.round(n.h)}" as="geometry" />\n        </mxCell>`,
    )
  }
  for (const e of edges) {
    const st = e.style || 'endArrow=classic;html=1;'
    cellLines.push(
      `        <mxCell id="${escapeXmlAttr(e.id)}" value="${escapeXmlAttr(e.label)}" style="${escapeXmlAttr(st)}" edge="1" parent="1" source="${escapeXmlAttr(e.source)}" target="${escapeXmlAttr(e.target)}">\n          <mxGeometry relative="1" as="geometry" />\n        </mxCell>`,
    )
  }
  return `<mxfile host="astmora">\n  <diagram name="Diagram" id="astmora-flow">\n    <mxGraphModel>\n      <root>\n${cellLines.join('\n')}\n      </root>\n    </mxGraphModel>\n  </diagram>\n</mxfile>\n`
}

export function FlowchartEditor({
  content,
  writable,
  onSaveText,
}: {
  content: string
  writable: boolean
  onSaveText?: (nextContent: string) => Promise<void>
}) {
  const parsed = useMemo(() => parseDrawioXml(content), [content])
  const [nodes, setNodes] = useState<FlowNode[]>(parsed.nodes)
  const [edges, setEdges] = useState<FlowEdge[]>(parsed.edges)
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [connectFrom, setConnectFrom] = useState<string | null>(null)
  const [editingNodeId, setEditingNodeId] = useState<string | null>(null)
  const [zoom, setZoom] = useState(1)
  const [dirty, setDirty] = useState(false)
  const [saving, setSaving] = useState(false)
  const [statusMsg, setStatusMsg] = useState('')

  const svgRef = useRef<SVGSVGElement>(null)
  const dragRef = useRef<{ id: string; startX: number; startY: number; origX: number; origY: number } | null>(null)

  useEffect(() => {
    setNodes(parsed.nodes)
    setEdges(parsed.edges)
    setSelectedId(null)
    setConnectFrom(null)
    setDirty(false)
    setStatusMsg('')
  }, [parsed])

  const save = useCallback(async () => {
    if (!writable || !onSaveText || saving) return
    setSaving(true)
    setStatusMsg('')
    try {
      await onSaveText(serializeDrawioXml(nodes, edges))
      setDirty(false)
      setStatusMsg('已保存')
    } catch (e) {
      setStatusMsg(e instanceof Error ? e.message : '保存失败')
    } finally {
      setSaving(false)
    }
  }, [edges, nodes, onSaveText, saving, writable])

  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 's') {
        ev.preventDefault()
        void save()
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [save])

  const addNode = (shape: FlowNode['shape']) => {
    const id = `n-${Date.now().toString().slice(-5)}`
    const idx = nodes.length
    setNodes((prev) => [
      ...prev,
      {
        id,
        label: shape === 'diamond' ? '条件判断' : shape === 'rounded' ? '流程节点' : '步骤节点',
        shape,
        x: 120 + (idx % 4) * 180,
        y: 80 + Math.floor(idx / 4) * 120,
        w: shape === 'diamond' ? 140 : 148,
        h: shape === 'diamond' ? 76 : 56,
        style: '',
      },
    ])
    setSelectedId(id)
    setDirty(true)
  }

  const removeSelected = () => {
    if (!selectedId) return
    setNodes((prev) => prev.filter((n) => n.id !== selectedId))
    setEdges((prev) => prev.filter((e) => e.id !== selectedId && e.source !== selectedId && e.target !== selectedId))
    setSelectedId(null)
    setDirty(true)
  }

  const onNodeDown = (ev: ReactPointerEvent<SVGGElement>, node: FlowNode) => {
    if (ev.button !== 0) return
    ev.stopPropagation()
    if (connectFrom && writable) {
      if (connectFrom !== node.id) {
        const eid = `e-${Date.now().toString().slice(-6)}`
        setEdges((prev) => [...prev, { id: eid, source: connectFrom, target: node.id, label: '', style: '' }])
        setDirty(true)
      }
      setConnectFrom(null)
      setSelectedId(node.id)
      return
    }
    setSelectedId(node.id)
    if (!writable) return
    dragRef.current = {
      id: node.id,
      startX: ev.clientX,
      startY: ev.clientY,
      origX: node.x,
      origY: node.y,
    }
    svgRef.current?.setPointerCapture(ev.pointerId)
  }

  const onSvgMove = (ev: ReactPointerEvent<SVGSVGElement>) => {
    const d = dragRef.current
    if (!d) return
    const dx = (ev.clientX - d.startX) / zoom
    const dy = (ev.clientY - d.startY) / zoom
    setNodes((prev) => prev.map((n) => (n.id === d.id ? { ...n, x: d.origX + dx, y: d.origY + dy } : n)))
    setDirty(true)
  }

  if (parsed.error) {
    return (
      <div className="p-4 text-sm text-destructive">
        {parsed.error}（可切换「源码」模式直接查看 XML）
      </div>
    )
  }

  const nodeMap = new Map(nodes.map((n) => [n.id, n]))
  const editingNode = nodes.find((n) => n.id === editingNodeId) ?? null

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-background">
      <div className="flex flex-wrap items-center gap-1.5 border-b border-border bg-card/50 px-3 py-1.5 text-xs">
        {writable && (
          <>
            <button
              type="button"
              onClick={() => addNode('rounded')}
              className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 text-foreground hover:bg-accent"
            >
              <Plus size={12} />
              <span>圆角节点</span>
            </button>
            <button
              type="button"
              onClick={() => addNode('rect')}
              className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 text-foreground hover:bg-accent"
            >
              <Square size={12} />
              <span>矩形</span>
            </button>
            <button
              type="button"
              onClick={() => addNode('diamond')}
              className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 text-foreground hover:bg-accent"
            >
              <Diamond size={12} />
              <span>判断</span>
            </button>
            <button
              type="button"
              disabled={!selectedId || !nodeMap.has(selectedId)}
              onClick={() => setConnectFrom((cur) => (cur ? null : selectedId))}
              className={`inline-flex h-7 items-center gap-1 rounded border px-2 disabled:opacity-40 ${
                connectFrom ? 'border-primary bg-primary/15 text-primary' : 'border-border text-foreground hover:bg-accent'
              }`}
            >
              <Link2 size={12} />
              <span>{connectFrom ? '点击目标节点连线…' : '连线'}</span>
            </button>
            <button
              type="button"
              disabled={!selectedId}
              onClick={removeSelected}
              className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 text-destructive hover:bg-destructive/10 disabled:opacity-40"
            >
              <Trash2 size={12} />
              <span>删除</span>
            </button>
          </>
        )}
        <div className="ms-auto flex items-center gap-1.5">
          <button
            type="button"
            onClick={() => setZoom((z) => Math.max(0.4, Number((z - 0.15).toFixed(2))))}
            className="inline-flex size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent"
          >
            <ZoomOut size={13.5} />
          </button>
          <span className="w-10 text-center font-mono text-[11px] text-muted-foreground">
            {Math.round(zoom * 100)}%
          </span>
          <button
            type="button"
            onClick={() => setZoom((z) => Math.min(2.5, Number((z + 0.15).toFixed(2))))}
            className="inline-flex size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent"
          >
            <ZoomIn size={13.5} />
          </button>
          {writable && onSaveText && (
            <button
              type="button"
              disabled={!dirty || saving}
              onClick={() => void save()}
              className="inline-flex h-7 items-center gap-1 rounded bg-primary px-2.5 text-[11px] font-medium text-primary-foreground disabled:opacity-45"
            >
              <Save size={12} />
              <span>{saving ? '保存中…' : dirty ? '保存流程图' : statusMsg || '已保存'}</span>
            </button>
          )}
        </div>
      </div>

      {editingNode && writable && (
        <div className="flex items-center gap-2 border-b border-border bg-muted/40 px-3 py-1.5 text-xs">
          <span className="text-muted-foreground">节点标题：</span>
          <input
            autoFocus
            value={editingNode.label}
            onChange={(e) => {
              const val = e.target.value
              setNodes((prev) => prev.map((n) => (n.id === editingNode.id ? { ...n, label: val } : n)))
              setDirty(true)
            }}
            onKeyDown={(e) => {
              if (e.key === 'Enter' || e.key === 'Escape') setEditingNodeId(null)
            }}
            className="h-7 flex-1 rounded border border-border bg-background px-2 text-xs text-foreground outline-none"
          />
          <button
            type="button"
            onClick={() => setEditingNodeId(null)}
            className="rounded border border-border px-2 py-1 text-[11px] hover:bg-accent"
          >
            确定
          </button>
        </div>
      )}

      <div className="min-h-0 flex-1 overflow-auto bg-[radial-gradient(circle,rgba(148,163,184,0.14)_1px,transparent_1px)] [background-size:24px_24px]">
        <svg
          ref={svgRef}
          className="min-h-full min-w-full"
          width={Math.max(1200, ...nodes.map((n) => (n.x + n.w + 120) * zoom))}
          height={Math.max(800, ...nodes.map((n) => (n.y + n.h + 120) * zoom))}
          onContextMenu={(ev) => ev.preventDefault()}
          onPointerMove={onSvgMove}
          onPointerUp={() => { dragRef.current = null }}
          onClick={() => setSelectedId(null)}
        >
          <defs>
            <marker id="drawio-arrow" markerWidth="10" markerHeight="7" refX="9" refY="3.5" orient="auto">
              <polygon points="0 0, 10 3.5, 0 7" fill="var(--muted-foreground)" />
            </marker>
          </defs>
          <g transform={`scale(${zoom})`}>
            {edges.map((e) => {
              const src = nodeMap.get(e.source)
              const dst = nodeMap.get(e.target)
              if (!src || !dst) return null
              const x1 = src.x + src.w / 2
              const y1 = src.y + src.h / 2
              const x2 = dst.x + dst.w / 2
              const y2 = dst.y + dst.h / 2
              const sel = selectedId === e.id
              return (
                <g
                  key={e.id}
                  onClick={(ev) => {
                    ev.stopPropagation()
                    setSelectedId(e.id)
                  }}
                  className="cursor-pointer"
                >
                  <line
                    x1={x1}
                    y1={y1}
                    x2={x2}
                    y2={y2}
                    stroke={sel ? '#38bdf8' : 'var(--muted-foreground)'}
                    strokeWidth={sel ? 2.5 : 1.75}
                    markerEnd="url(#drawio-arrow)"
                  />
                  {e.label && (
                    <text
                      x={(x1 + x2) / 2}
                      y={(y1 + y2) / 2 - 6}
                      textAnchor="middle"
                      fontSize="11"
                      fill="var(--foreground)"
                    >
                      {e.label}
                    </text>
                  )}
                </g>
              )
            })}
            {nodes.map((n) => {
              const sel = selectedId === n.id || connectFrom === n.id
              return (
                <g
                  key={n.id}
                  onPointerDown={(ev) => onNodeDown(ev, n)}
                  onDoubleClick={(ev) => {
                    ev.stopPropagation()
                    if (writable) setEditingNodeId(n.id)
                  }}
                  className="cursor-move"
                >
                  {n.shape === 'diamond' ? (
                    <polygon
                      points={`${n.x + n.w / 2},${n.y} ${n.x + n.w},${n.y + n.h / 2} ${n.x + n.w / 2},${n.y + n.h} ${n.x},${n.y + n.h / 2}`}
                      fill="var(--card)"
                      stroke={sel ? '#2d8b62' : 'var(--border)'}
                      strokeWidth={sel ? 2.2 : 1.5}
                    />
                  ) : (
                    <rect
                      x={n.x}
                      y={n.y}
                      width={n.w}
                      height={n.h}
                      rx={n.shape === 'rounded' ? 12 : 4}
                      fill="var(--card)"
                      stroke={sel ? '#2d8b62' : 'var(--border)'}
                      strokeWidth={sel ? 2.2 : 1.5}
                    />
                  )}
                  <text
                    x={n.x + n.w / 2}
                    y={n.y + n.h / 2 + 4}
                    textAnchor="middle"
                    fontSize="12.5"
                    fill="var(--foreground)"
                  >
                    {n.label}
                  </text>
                </g>
              )
            })}
          </g>
        </svg>
      </div>
    </div>
  )
}
