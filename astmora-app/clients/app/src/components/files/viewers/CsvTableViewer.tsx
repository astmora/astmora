import { ArrowDown, ArrowUp, Search } from 'lucide-react'
import { useMemo, useState } from 'react'

function parseDelimited(raw: string, delimiter: string): string[][] {
  const rows: string[][] = []
  let row: string[] = []
  let cell = ''
  let inQuotes = false
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i]
    const next = raw[i + 1]
    if (inQuotes) {
      if (ch === '"' && next === '"') {
        cell += '"'
        i += 1
      } else if (ch === '"') {
        inQuotes = false
      } else {
        cell += ch
      }
      continue
    }
    if (ch === '"') {
      inQuotes = true
    } else if (ch === delimiter) {
      row.push(cell)
      cell = ''
    } else if (ch === '\r' && next === '\n') {
      row.push(cell)
      rows.push(row)
      row = []
      cell = ''
      i += 1
    } else if (ch === '\n' || ch === '\r') {
      row.push(cell)
      rows.push(row)
      row = []
      cell = ''
    } else {
      cell += ch
    }
  }
  if (cell.length > 0 || row.length > 0) {
    row.push(cell)
    rows.push(row)
  }
  return rows.filter((r) => r.some((c) => c !== ''))
}

export function CsvTableViewer({ content, isTsv }: { content: string; isTsv?: boolean }) {
  const [filter, setFilter] = useState('')
  const [sortCol, setSortCol] = useState<number | null>(null)
  const [desc, setDesc] = useState(false)

  const rows = useMemo(() => parseDelimited(content, isTsv ? '\t' : ','), [content, isTsv])
  const header = rows[0] ?? []
  const body = rows.slice(1)

  const visible = useMemo(() => {
    const needle = filter.trim().toLowerCase()
    const filtered = needle
      ? body.filter((r) => r.some((c) => c.toLowerCase().includes(needle)))
      : body
    if (sortCol === null) return filtered
    return [...filtered].sort((a, b) => {
      const av = a[sortCol] ?? ''
      const bv = b[sortCol] ?? ''
      const an = Number(av)
      const bn = Number(bv)
      const cmp =
        av !== '' && bv !== '' && Number.isFinite(an) && Number.isFinite(bn)
          ? an - bn
          : av.localeCompare(bv, 'zh')
      return desc ? -cmp : cmp
    })
  }, [body, desc, filter, sortCol])

  if (rows.length === 0) {
    return <p className="p-4 text-sm text-muted-foreground">（空表格）</p>
  }

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-background">
      <div className="flex items-center gap-2 border-b border-border bg-card/40 px-3 py-1.5 text-xs">
        <span className="text-muted-foreground tabular-nums">
          {visible.length} 行 × {header.length} 列
        </span>
        <label className="ms-auto flex h-7 items-center gap-1.5 rounded border border-border bg-background px-2">
          <Search size={12.5} className="text-muted-foreground" />
          <input
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            placeholder="筛选行…"
            className="w-40 bg-transparent text-xs outline-none"
          />
        </label>
      </div>
      <div className="min-h-0 flex-1 overflow-auto">
        <table className="w-full border-collapse text-left text-xs">
          <thead>
            <tr className="sticky top-0 z-10 border-b border-border bg-muted/95 font-medium">
              <th className="w-10 border-e border-border/60 px-2 py-1.5 text-right font-mono text-[10.5px] text-muted-foreground">
                #
              </th>
              {header.map((col, idx) => (
                <th
                  key={idx}
                  onClick={() => {
                    if (sortCol === idx) setDesc((d) => !d)
                    else {
                      setSortCol(idx)
                      setDesc(false)
                    }
                  }}
                  className="cursor-pointer select-none border-e border-border/60 px-2.5 py-1.5 hover:bg-accent"
                >
                  <span className="inline-flex items-center gap-1">
                    <span>{col || `列 ${idx + 1}`}</span>
                    {sortCol === idx && (desc ? <ArrowDown size={11} /> : <ArrowUp size={11} />)}
                  </span>
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {visible.map((row, ri) => (
              <tr key={ri} className="border-b border-border/40 hover:bg-muted/35">
                <td className="border-e border-border/60 bg-muted/30 px-2 py-1 text-right font-mono text-[10.5px] text-muted-foreground">
                  {ri + 1}
                </td>
                {header.map((_, ci) => (
                  <td key={ci} className="max-w-xs truncate border-e border-border/40 px-2.5 py-1.5" title={row[ci] ?? ''}>
                    {row[ci] ?? ''}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  )
}
