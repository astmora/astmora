import { ChevronLeft, ChevronRight, FileSpreadsheet, FileText, Presentation } from 'lucide-react'
import { useEffect, useState } from 'react'

import { fetchOfficePreviewApi } from '@/lib/file-ops'

type DocxBlock =
  | { type: 'heading'; level: number; text: string }
  | { type: 'paragraph'; text: string }
  | { type: 'table'; rows: string[][] }

type XlsxSheet = {
  name: string
  rows: string[][]
  total_rows: number
  truncated: boolean
}

type PptxSlide = {
  index: number
  title: string
  bullets: string[]
}

export function OfficeViewer({ path }: { path: string }) {
  const [data, setData] = useState<Record<string, unknown> | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')
  const [sheetIdx, setSheetIdx] = useState(0)
  const [slideIdx, setSlideIdx] = useState(0)
  const [sheetFilter, setSheetFilter] = useState('')

  useEffect(() => {
    let cancelled = false
    setLoading(true)
    setError('')
    setSheetIdx(0)
    setSlideIdx(0)
    setSheetFilter('')
    void fetchOfficePreviewApi(path)
      .then((res) => {
        if (!cancelled) setData(res)
      })
      .catch((e) => {
        if (!cancelled) setError(e instanceof Error ? e.message : '文档解析失败')
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [path])

  if (loading) return <p className="p-6 text-sm text-muted-foreground">正在解析 Office 文档…</p>
  if (error) return <p className="p-6 text-sm text-destructive">{error}</p>
  if (!data) return null

  const kind = data.kind

  if (kind === 'docx') {
    const blocks = (Array.isArray(data.blocks) ? data.blocks : []) as DocxBlock[]
    return (
      <div className="min-h-0 flex-1 overflow-auto px-6 py-6">
        <div className="mx-auto max-w-3xl space-y-3 rounded-xl border border-border bg-card/50 p-6 shadow-sm">
          <div className="mb-4 flex items-center gap-2 border-b border-border pb-3 text-xs text-muted-foreground">
            <FileText size={14} className="text-sky-400" />
            <span>Word 文档解析预览（DOCX）</span>
          </div>
          {blocks.length === 0 && <p className="text-sm text-muted-foreground">（文档内容为空）</p>}
          {blocks.map((blk, i) => {
            if (blk.type === 'heading') {
              const sz = blk.level === 1 ? 'text-xl font-semibold' : blk.level === 2 ? 'text-lg font-semibold' : 'text-base font-medium'
              return <h3 key={i} className={`${sz} pt-2 text-foreground`}>{blk.text}</h3>
            }
            if (blk.type === 'table') {
              return (
                <div key={i} className="my-3 overflow-x-auto rounded-lg border border-border">
                  <table className="w-full border-collapse text-left text-xs">
                    <tbody>
                      {blk.rows.map((row, ri) => (
                        <tr key={ri} className={ri === 0 ? 'bg-muted/60 font-medium' : 'border-t border-border/60'}>
                          {row.map((cell, ci) => (
                            <td key={ci} className="border-e border-border/50 px-2.5 py-1.5 last:border-e-0">
                              {cell}
                            </td>
                          ))}
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )
            }
            return <p key={i} className="text-sm leading-6 text-foreground/90">{blk.text}</p>
          })}
        </div>
      </div>
    )
  }

  if (kind === 'xlsx') {
    const sheets = (Array.isArray(data.sheets) ? data.sheets : []) as XlsxSheet[]
    const active = sheets[sheetIdx] ?? sheets[0]
    if (!active) return <p className="p-6 text-sm text-muted-foreground">（未发现工作表）</p>
    const needle = sheetFilter.trim().toLowerCase()
    const filteredRows = needle
      ? active.rows.filter((r, idx) => idx === 0 || r.some((c) => c.toLowerCase().includes(needle)))
      : active.rows

    return (
      <div className="flex h-full min-h-0 flex-1 flex-col">
        <div className="flex flex-wrap items-center gap-2 border-b border-border bg-card/40 px-3 py-1.5 text-xs">
          <FileSpreadsheet size={14} className="text-emerald-400" />
          <div className="flex items-center gap-1 overflow-x-auto">
            {sheets.map((s, idx) => (
              <button
                key={s.name + idx}
                type="button"
                onClick={() => setSheetIdx(idx)}
                className={`rounded px-2.5 py-1 text-xs transition-colors ${
                  idx === sheetIdx ? 'bg-primary text-primary-foreground' : 'text-muted-foreground hover:bg-accent'
                }`}
              >
                {s.name}
              </button>
            ))}
          </div>
          <input
            value={sheetFilter}
            onChange={(e) => setSheetFilter(e.target.value)}
            placeholder="筛选表格内容…"
            className="ms-auto h-7 w-44 rounded border border-border bg-background px-2 text-xs outline-none"
          />
          {active.truncated && (
            <span className="text-[11px] text-amber-400">
              仅展示前 200 行（共 {active.total_rows} 行）
            </span>
          )}
        </div>
        <div className="min-h-0 flex-1 overflow-auto">
          <table className="w-full border-collapse text-left text-xs">
            <tbody>
              {filteredRows.map((row, ri) => (
                <tr key={ri} className={ri === 0 ? 'sticky top-0 bg-muted font-medium' : 'border-t border-border/50 hover:bg-muted/30'}>
                  <td className="w-10 select-none border-e border-border/60 bg-muted/40 px-2 py-1 text-right font-mono text-[10.5px] text-muted-foreground">
                    {ri + 1}
                  </td>
                  {row.map((cell, ci) => (
                    <td key={ci} className="max-w-xs truncate border-e border-border/40 px-2.5 py-1.5" title={cell}>
                      {cell}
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

  if (kind === 'pptx') {
    const slides = (Array.isArray(data.slides) ? data.slides : []) as PptxSlide[]
    const slide = slides[slideIdx] ?? slides[0]
    if (!slide) return <p className="p-6 text-sm text-muted-foreground">（未发现幻灯片页面）</p>
    return (
      <div className="flex h-full min-h-0 flex-1">
        <div className="w-52 shrink-0 overflow-y-auto border-e border-border bg-card/30 p-2 space-y-1.5">
          <div className="flex items-center gap-1.5 px-2 py-1 text-[11px] text-muted-foreground">
            <Presentation size={13} className="text-amber-400" />
            <span>共 {slides.length} 页</span>
          </div>
          {slides.map((s, idx) => (
            <button
              key={s.index}
              type="button"
              onClick={() => setSlideIdx(idx)}
              className={`w-full rounded-lg border px-2.5 py-2 text-left text-xs transition-colors ${
                idx === slideIdx
                  ? 'border-primary bg-primary/10 text-foreground'
                  : 'border-border/70 bg-card/50 text-muted-foreground hover:bg-accent'
              }`}
            >
              <div className="font-mono text-[10px] opacity-70">Slide {s.index}</div>
              <div className="truncate font-medium">{s.title}</div>
            </button>
          ))}
        </div>
        <div className="flex min-h-0 flex-1 flex-col items-center justify-center p-6">
          <div className="w-full max-w-2xl rounded-xl border border-border bg-card p-8 shadow-md">
            <div className="mb-3 font-mono text-[11px] text-muted-foreground">
              幻灯片 {slideIdx + 1} / {slides.length}
            </div>
            <h2 className="mb-4 text-xl font-semibold text-foreground">{slide.title}</h2>
            <ul className="space-y-2 text-sm leading-6 text-foreground/90">
              {slide.bullets.map((b, bi) => (
                <li key={bi} className="flex items-start gap-2">
                  <span className="mt-2 size-1.5 shrink-0 rounded-full bg-primary" />
                  <span>{b}</span>
                </li>
              ))}
            </ul>
          </div>
          <div className="mt-4 flex items-center gap-2">
            <button
              type="button"
              disabled={slideIdx <= 0}
              onClick={() => setSlideIdx((i) => Math.max(0, i - 1))}
              className="inline-flex h-8 items-center gap-1 rounded border border-border px-3 text-xs hover:bg-accent disabled:opacity-40"
            >
              <ChevronLeft size={14} />
              上一页
            </button>
            <button
              type="button"
              disabled={slideIdx >= slides.length - 1}
              onClick={() => setSlideIdx((i) => Math.min(slides.length - 1, i + 1))}
              className="inline-flex h-8 items-center gap-1 rounded border border-border px-3 text-xs hover:bg-accent disabled:opacity-40"
            >
              下一页
              <ChevronRight size={14} />
            </button>
          </div>
        </div>
      </div>
    )
  }

  return <p className="p-6 text-sm text-muted-foreground">不支持的 Office 预览格式。</p>
}
