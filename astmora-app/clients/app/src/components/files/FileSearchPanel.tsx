import { FileText, Folder, Search, Star } from 'lucide-react'

import type { FileSearchHit } from '@/lib/file-ops'

const CATEGORIES = [
  { id: 'all', label: '全部' },
  { id: 'doc', label: '文档' },
  { id: 'code', label: '代码' },
  { id: 'diagram', label: '图表白板' },
  { id: 'image', label: '图片' },
  { id: 'video', label: '视频' },
  { id: 'audio', label: '音频' },
  { id: 'archive', label: '压缩包' },
]

function formatSize(bytes: number) {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

export function FileSearchPanel({
  query,
  includeContent,
  category,
  loading,
  hits,
  onToggleContent,
  onChangeCategory,
  onOpenHit,
}: {
  query: string
  includeContent: boolean
  category: string
  loading: boolean
  hits: FileSearchHit[]
  onToggleContent: () => void
  onChangeCategory: (cat: string) => void
  onOpenHit: (hit: FileSearchHit, line?: number) => void
}) {
  return (
    <div className="flex h-full min-h-0 flex-1 flex-col">
      <div className="flex flex-wrap items-center gap-2 border-b border-border bg-card/40 px-4 py-2 text-xs">
        <Search size={13.5} className="text-brand" />
        <span className="font-medium text-foreground">
          {query ? `全工作区搜索「${query}」` : '按条件筛选文件'}
        </span>
        <span className="text-muted-foreground tabular-nums">({hits.length} 条结果)</span>

        <button
          type="button"
          onClick={onToggleContent}
          className={`rounded-md border px-2 py-1 text-[11px] transition-colors ${
            includeContent
              ? 'border-primary bg-primary/15 text-primary font-medium'
              : 'border-border text-muted-foreground hover:bg-accent'
          }`}
        >
          {includeContent ? '✓ 包含全文内容检索' : '开启全文内容检索'}
        </button>

        <div className="flex flex-wrap items-center gap-1 ms-auto">
          {CATEGORIES.map((c) => (
            <button
              key={c.id}
              type="button"
              onClick={() => onChangeCategory(c.id)}
              className={`rounded px-2 py-0.5 text-[11px] ${
                category === c.id
                  ? 'bg-accent text-foreground font-medium'
                  : 'text-muted-foreground hover:bg-muted/60'
              }`}
            >
              {c.label}
            </button>
          ))}
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-auto p-4">
        {loading ? (
          <p className="text-sm text-muted-foreground">正在检索工作区文件…</p>
        ) : hits.length === 0 ? (
          <p className="py-8 text-center text-sm text-muted-foreground">没有找到匹配的文件或内容。</p>
        ) : (
          <div className="space-y-2">
            {hits.map((hit) => (
              <div
                key={hit.path}
                onClick={() => onOpenHit(hit, hit.snippets[0]?.line)}
                className="cursor-pointer rounded-xl border border-border bg-card/55 px-4 py-2.5 text-xs transition-colors hover:border-border-accent hover:bg-accent/50"
              >
                <div className="flex items-center gap-2">
                  {hit.kind === 'directory' ? (
                    <Folder size={15} className="shrink-0 text-brand" />
                  ) : (
                    <FileText size={15} className="shrink-0 text-muted-foreground" />
                  )}
                  <span className="font-medium text-foreground">{hit.name}</span>
                  {hit.starred && <Star size={11.5} className="fill-amber-400 text-amber-400" />}
                  <span className="truncate font-mono text-[11px] text-muted-foreground">{hit.path}</span>
                  <span className="ms-auto shrink-0 font-mono text-[11px] text-muted-foreground">
                    {hit.kind === 'directory' ? '文件夹' : formatSize(hit.size)}
                  </span>
                </div>
                {hit.snippets.length > 0 && (
                  <div className="mt-2 space-y-1 border-t border-border/50 pt-1.5">
                    {hit.snippets.map((sn) => (
                      <button
                        key={sn.line}
                        type="button"
                        onClick={(ev) => {
                          ev.stopPropagation()
                          onOpenHit(hit, sn.line)
                        }}
                        className="flex w-full items-start gap-2 rounded px-1.5 py-0.5 text-left font-mono text-[11px] hover:bg-background/80"
                      >
                        <span className="shrink-0 text-brand-bright">L{sn.line}</span>
                        <span className="truncate text-foreground/90">{sn.text}</span>
                      </button>
                    ))}
                  </div>
                )}
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  )
}
