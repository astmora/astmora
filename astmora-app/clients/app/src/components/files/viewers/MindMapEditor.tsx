import { Download, Plus, Save, Trash2, ZoomIn, ZoomOut } from 'lucide-react'
import { useCallback, useEffect, useMemo, useState } from 'react'

import { fetchOfficePreviewApi, triggerBlobDownload } from '@/lib/file-ops'

type MindNode = {
  id: string
  text: string
  children: MindNode[]
  collapsed?: boolean
}

function normalizeSmmNode(raw: unknown, fallbackId: string): MindNode {
  if (!raw || typeof raw !== 'object') {
    return { id: fallbackId, text: '主题', children: [] }
  }
  const obj = raw as Record<string, unknown>
  const data = obj.data && typeof obj.data === 'object' ? (obj.data as Record<string, unknown>) : obj
  const text =
    (typeof data.text === 'string' && data.text) ||
    (typeof obj.title === 'string' && obj.title) ||
    (typeof obj.topic === 'string' && obj.topic) ||
    '节点'
  const id =
    (typeof data.uid === 'string' && data.uid) ||
    (typeof obj.id === 'string' && obj.id) ||
    fallbackId
  const childrenRaw = Array.isArray(obj.children) ? obj.children : []
  return {
    id,
    text,
    children: childrenRaw.map((c, idx) => normalizeSmmNode(c, `${fallbackId}-${idx}`)),
  }
}

function toSmmJson(node: MindNode): Record<string, unknown> {
  return {
    data: { text: node.text, uid: node.id },
    children: node.children.map(toSmmJson),
  }
}

function toMarkdownOutline(node: MindNode, depth = 0): string {
  const indent = '  '.repeat(depth)
  const line = depth === 0 ? `# ${node.text}` : `${indent}- ${node.text}`
  return [line, ...node.children.map((c) => toMarkdownOutline(c, depth + 1))].join('\n')
}

type LayoutItem = {
  node: MindNode
  x: number
  y: number
  w: number
  h: number
  parentX?: number
  parentY?: number
  depth: number
}

function layoutMindTree(root: MindNode): { items: LayoutItem[]; width: number; height: number } {
  const items: LayoutItem[] = []
  let leafY = 48

  function walk(node: MindNode, depth: number, pCoord?: { x: number; y: number }): number {
    const w = Math.max(96, Math.min(240, node.text.length * 13 + 32))
    const h = 36
    const x = 48 + depth * 220
    const visibleChildren = node.collapsed ? [] : node.children
    let cy: number
    if (visibleChildren.length === 0) {
      cy = leafY
      leafY += 56
    } else {
      const childYs = visibleChildren.map((c) => walk(c, depth + 1, { x: x + w, y: 0 }))
      cy = (childYs[0] + childYs[childYs.length - 1]) / 2
      // Patch child parentY now that cy is known
      for (const it of items) {
        if (visibleChildren.some((c) => c.id === it.node.id)) {
          it.parentY = cy + h / 2
        }
      }
    }
    items.push({
      node,
      x,
      y: cy,
      w,
      h,
      parentX: pCoord?.x,
      parentY: pCoord?.y,
      depth,
    })
    return cy
  }

  walk(root, 0)
  const maxX = Math.max(800, ...items.map((i) => i.x + i.w + 80))
  const maxY = Math.max(460, leafY + 60)
  return { items, width: maxX, height: maxY }
}

function updateNodeInTree(root: MindNode, targetId: string, fn: (n: MindNode) => MindNode): MindNode {
  if (root.id === targetId) return fn(root)
  return { ...root, children: root.children.map((c) => updateNodeInTree(c, targetId, fn)) }
}

function removeNodeInTree(root: MindNode, targetId: string): MindNode {
  return {
    ...root,
    children: root.children
      .filter((c) => c.id !== targetId)
      .map((c) => removeNodeInTree(c, targetId)),
  }
}

export function MindMapEditor({
  path,
  content,
  writable,
  isXmind,
  onSaveText,
}: {
  path: string
  content?: string
  writable: boolean
  isXmind?: boolean
  onSaveText?: (nextContent: string) => Promise<void>
}) {
  const [tree, setTree] = useState<MindNode>({ id: 'root', text: '思维导图', children: [] })
  const [loading, setLoading] = useState(Boolean(isXmind))
  const [error, setError] = useState('')
  const [selectedId, setSelectedId] = useState<string>('root')
  const [editingId, setEditingId] = useState<string | null>(null)
  const [zoom, setZoom] = useState(1)
  const [dirty, setDirty] = useState(false)
  const [saving, setSaving] = useState(false)

  useEffect(() => {
    if (isXmind) {
      setLoading(true)
      setError('')
      void fetchOfficePreviewApi(path)
        .then((res) => {
          const rootRaw = res.root
          const norm = normalizeSmmNode(rootRaw, 'root')
          setTree(norm)
          setSelectedId(norm.id)
          setDirty(false)
        })
        .catch((e) => setError(e instanceof Error ? e.message : 'XMind 解析失败'))
        .finally(() => setLoading(false))
      return
    }
    try {
      const parsed = JSON.parse(content || '{}') as Record<string, unknown>
      const root = normalizeSmmNode(parsed.root ?? parsed, 'root')
      setTree(root)
      setSelectedId(root.id)
      setError('')
      setDirty(false)
    } catch (e) {
      setError(e instanceof Error ? e.message : '思维导图 JSON 解析失败')
    }
  }, [content, isXmind, path])

  const editable = writable && !isXmind && Boolean(onSaveText)

  const save = useCallback(async () => {
    if (!editable || !onSaveText || saving) return
    setSaving(true)
    try {
      await onSaveText(JSON.stringify({ root: toSmmJson(tree) }, null, 2))
      setDirty(false)
    } finally {
      setSaving(false)
    }
  }, [editable, onSaveText, saving, tree])

  const addChild = useCallback(
    (parentId: string) => {
      if (!editable) return
      const nid = `m-${Date.now().toString().slice(-6)}`
      setTree((prev) =>
        updateNodeInTree(prev, parentId, (n) => ({
          ...n,
          collapsed: false,
          children: [...n.children, { id: nid, text: '新分支', children: [] }],
        })),
      )
      setSelectedId(nid)
      setEditingId(nid)
      setDirty(true)
    },
    [editable],
  )

  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 's') {
        ev.preventDefault()
        void save()
      } else if (ev.key === 'Tab' && editable && !editingId) {
        ev.preventDefault()
        addChild(selectedId)
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [addChild, editable, editingId, save, selectedId])

  const layout = useMemo(() => layoutMindTree(tree), [tree])

  if (loading) return <p className="p-4 text-sm text-muted-foreground">正在解析思维导图…</p>
  if (error) return <p className="p-4 text-sm text-destructive">{error}</p>

  const findNode = (n: MindNode): MindNode | null => {
    if (n.id === editingId) return n
    for (const c of n.children) {
      const f = findNode(c)
      if (f) return f
    }
    return null
  }
  const editingNode = editingId ? findNode(tree) : null

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-background">
      <div className="flex flex-wrap items-center gap-1.5 border-b border-border bg-card/50 px-3 py-1.5 text-xs">
        {editable ? (
          <>
            <button
              type="button"
              onClick={() => addChild(selectedId)}
              className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 text-foreground hover:bg-accent"
            >
              <Plus size={12} />
              <span>新增子节点 (Tab)</span>
            </button>
            <button
              type="button"
              disabled={selectedId === tree.id}
              onClick={() => {
                setTree((prev) => removeNodeInTree(prev, selectedId))
                setSelectedId(tree.id)
                setDirty(true)
              }}
              className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 text-destructive hover:bg-destructive/10 disabled:opacity-40"
            >
              <Trash2 size={12} />
              <span>删除节点</span>
            </button>
          </>
        ) : (
          <span className="text-muted-foreground">XMind 只读树状视图</span>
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
            onClick={() => setZoom((z) => Math.min(2.2, Number((z + 0.15).toFixed(2))))}
            className="inline-flex size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent"
          >
            <ZoomIn size={13.5} />
          </button>
          <button
            type="button"
            onClick={() =>
              triggerBlobDownload(
                `${path.split('/').pop() || 'mindmap'}.md`,
                new Blob([toMarkdownOutline(tree)], { type: 'text/markdown;charset=utf-8' }),
              )
            }
            className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Download size={12} />
            <span>导出大纲</span>
          </button>
          {editable && (
            <button
              type="button"
              disabled={!dirty || saving}
              onClick={() => void save()}
              className="inline-flex h-7 items-center gap-1 rounded bg-primary px-2.5 text-[11px] font-medium text-primary-foreground disabled:opacity-45"
            >
              <Save size={12} />
              <span>{saving ? '保存中…' : dirty ? '保存导图' : '已保存'}</span>
            </button>
          )}
        </div>
      </div>

      {editingNode && editable && (
        <div className="flex items-center gap-2 border-b border-border bg-muted/40 px-3 py-1.5 text-xs">
          <span className="text-muted-foreground">编辑节点：</span>
          <input
            autoFocus
            value={editingNode.text}
            onChange={(e) => {
              const val = e.target.value
              setTree((prev) => updateNodeInTree(prev, editingNode.id, (n) => ({ ...n, text: val })))
              setDirty(true)
            }}
            onKeyDown={(e) => {
              if (e.key === 'Enter' || e.key === 'Escape') setEditingId(null)
            }}
            className="h-7 flex-1 rounded border border-border bg-background px-2 text-xs text-foreground outline-none"
          />
          <button
            type="button"
            onClick={() => setEditingId(null)}
            className="rounded border border-border px-2 py-1 text-[11px] hover:bg-accent"
          >
            完成
          </button>
        </div>
      )}

      <div className="min-h-0 flex-1 overflow-auto">
        <svg width={layout.width * zoom} height={layout.height * zoom}>
          <g transform={`scale(${zoom})`}>
            {layout.items.map((it) => {
              if (it.parentX === undefined || it.parentY === undefined) return null
              const x1 = it.parentX
              const y1 = it.parentY
              const x2 = it.x
              const y2 = it.y + it.h / 2
              const mx = (x1 + x2) / 2
              return (
                <path
                  key={`edge-${it.node.id}`}
                  d={`M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`}
                  fill="none"
                  stroke="var(--border)"
                  strokeWidth={1.8}
                />
              )
            })}
            {layout.items.map((it) => {
              const sel = selectedId === it.node.id
              const isRoot = it.depth === 0
              return (
                <g
                  key={it.node.id}
                  onClick={() => setSelectedId(it.node.id)}
                  onDoubleClick={() => editable && setEditingId(it.node.id)}
                  className="cursor-pointer"
                >
                  <rect
                    x={it.x}
                    y={it.y}
                    width={it.w}
                    height={it.h}
                    rx={isRoot ? 10 : 7}
                    fill={isRoot ? 'var(--primary)' : 'var(--card)'}
                    stroke={sel ? '#38bdf8' : 'var(--border)'}
                    strokeWidth={sel ? 2 : 1.2}
                  />
                  <text
                    x={it.x + it.w / 2}
                    y={it.y + it.h / 2 + 4}
                    textAnchor="middle"
                    fontSize={isRoot ? '13.5' : '12.5'}
                    fontWeight={isRoot ? '600' : '400'}
                    fill={isRoot ? 'var(--primary-foreground)' : 'var(--foreground)'}
                  >
                    {it.node.text}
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
