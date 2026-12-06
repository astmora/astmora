import { ChevronLeft, ChevronRight } from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

import { fetchHexPreviewApi } from '@/lib/file-ops'

const PAGE_SIZE = 2048

function decodeBase64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64)
  const out = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i += 1) {
    out[i] = bin.charCodeAt(i)
  }
  return out
}

export function HexViewer({ path }: { path: string }) {
  const [offset, setOffset] = useState(0)
  const [total, setTotal] = useState(0)
  const [bytes, setBytes] = useState<Uint8Array>(new Uint8Array())
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')

  useEffect(() => {
    setOffset(0)
  }, [path])

  useEffect(() => {
    let cancelled = false
    setLoading(true)
    setError('')
    void fetchHexPreviewApi(path, offset, PAGE_SIZE)
      .then((res) => {
        if (cancelled) return
        setTotal(res.total_size)
        setBytes(decodeBase64ToBytes(res.data_base64))
      })
      .catch((e) => {
        if (!cancelled) setError(e instanceof Error ? e.message : '读取 Hex 失败')
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [offset, path])

  const rows = useMemo(() => {
    const out: Array<{ addr: string; hex: string[]; ascii: string }> = []
    for (let i = 0; i < bytes.length; i += 16) {
      const slice = bytes.subarray(i, i + 16)
      const hex: string[] = []
      let ascii = ''
      for (let j = 0; j < 16; j += 1) {
        if (j < slice.length) {
          const b = slice[j]
          hex.push(b.toString(16).padStart(2, '0'))
          ascii += b >= 32 && b <= 126 ? String.fromCharCode(b) : '.'
        } else {
          hex.push('  ')
          ascii += ' '
        }
      }
      out.push({
        addr: (offset + i).toString(16).padStart(8, '0'),
        hex,
        ascii,
      })
    }
    return out
  }, [bytes, offset])

  if (loading) return <p className="p-4 text-sm text-muted-foreground">正在读取十六进制字节…</p>
  if (error) return <p className="p-4 text-sm text-destructive">{error}</p>

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-background">
      <div className="flex items-center gap-2 border-b border-border bg-card/40 px-3 py-1.5 text-xs">
        <span className="font-mono text-muted-foreground">
          偏移 0x{offset.toString(16)} / 共 {total} 字节
        </span>
        <div className="ms-auto flex items-center gap-1">
          <button
            type="button"
            disabled={offset === 0}
            onClick={() => setOffset((o) => Math.max(0, o - PAGE_SIZE))}
            className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 hover:bg-accent disabled:opacity-40"
          >
            <ChevronLeft size={13} />
            上一页
          </button>
          <button
            type="button"
            disabled={offset + PAGE_SIZE >= total}
            onClick={() => setOffset((o) => o + PAGE_SIZE)}
            className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 hover:bg-accent disabled:opacity-40"
          >
            下一页
            <ChevronRight size={13} />
          </button>
        </div>
      </div>
      <div className="min-h-0 flex-1 overflow-auto p-3 font-mono text-[12px] leading-5">
        {rows.length === 0 ? (
          <p className="text-muted-foreground">（空文件）</p>
        ) : (
          rows.map((r) => (
            <div key={r.addr} className="flex gap-4 whitespace-pre hover:bg-muted/40">
              <span className="select-none text-muted-foreground">{r.addr}</span>
              <span className="text-foreground">
                {r.hex.slice(0, 8).join(' ')}  {r.hex.slice(8).join(' ')}
              </span>
              <span className="text-brand-bright">{r.ascii}</span>
            </div>
          ))
        )}
      </div>
    </div>
  )
}
