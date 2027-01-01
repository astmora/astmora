import { Select } from '@/components/ui/select'
import {
  Bot,
  CheckCircle2,
  FilePlus2,
  FileText,
  FolderOpen,
  FolderSync,
  LayoutGrid,
  List,
  Pin,
  PinOff,
  Search,
  Sparkles,
  Star,
  Trash2,
  Upload,
  X,
} from 'lucide-react'
import { Link } from '@tanstack/react-router'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { getTagTone } from '@/lib/tag-colors'

import {
  deleteDocument,
  fetchDocuments,
  markDocumentReviewed,
  patchDocumentMeta,
  searchKbSemantic,
  syncAgentSessions,
  syncKbDirectory,
  uploadKbFiles,
  type KbCollection,
  type KbDocument,
  type KnowledgeHit,
  type UnifiedTagStat,
} from './api'
import type { LibrarySection } from './LibrarySidebar'

type Props = {
  collectionId?: string
  collections: KbCollection[]
  unifiedTags: UnifiedTagStat[]
  refreshKey: number
  onNavigate: (section: LibrarySection) => void
  onChanged: () => void
  onNotify: (tone: 'ok' | 'err', text: string) => void
}

function formatDate(iso: string): string {
  try {
    const d = new Date(iso)
    return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(
      d.getDate(),
    ).padStart(2, '0')}`
  } catch {
    return iso.slice(0, 10)
  }
}

export function LibraryDocsView({
  collectionId,
  collections,
  unifiedTags,
  refreshKey,
  onNavigate,
  onChanged,
  onNotify,
}: Props) {
  const [docs, setDocs] = useState<KbDocument[]>([])
  const [loading, setLoading] = useState(false)
  const [query, setQuery] = useState('')
  const [searchMode, setSearchMode] = useState<'keyword' | 'semantic'>('keyword')
  const [semanticHits, setSemanticHits] = useState<KnowledgeHit[]>([])
  const [selectedTags, setSelectedTags] = useState<string[]>([])
  const [tagMode, setTagMode] = useState<'and' | 'or'>('and')
  const [authority, setAuthority] = useState<'all' | 'imported' | 'distilled'>('all')
  const [statusFilter, setStatusFilter] = useState<'all' | 'active' | 'needs_review'>('all')
  const [starredOnly, setStarredOnly] = useState(false)
  const [sort, setSort] = useState<'updated' | 'created' | 'title'>('updated')
  const [layout, setLayout] = useState<'grid' | 'list'>('grid')
  const [showSyncModal, setShowSyncModal] = useState(false)
  const [syncDirInput, setSyncDirInput] = useState('')
  const [syncing, setSyncing] = useState(false)
  const [syncingSessions, setSyncingSessions] = useState(false)
  const fileInputRef = useRef<HTMLInputElement | null>(null)

  const handleSyncAgentSessions = async () => {
    setSyncingSessions(true)
    try {
      const rep = await syncAgentSessions()
      onChanged()
      void loadDocs()
      onNotify(
        'ok',
        `智能体会话已同步为 Markdown：新增/更新 ${rep.synced} 篇，未变化 ${rep.unchanged} 篇`,
      )
    } catch (err) {
      onNotify('err', `同步智能体会话失败：${(err as Error).message}`)
    } finally {
      setSyncingSessions(false)
    }
  }

  const activeCollection = useMemo(
    () => collections.find((c) => c.id === collectionId),
    [collections, collectionId],
  )

  const docTagPool = useMemo(() => {
    if (collectionId) {
      // Inside a specific collection (e.g. `project:myo`), build tag chips exclusively from
      // tags present on documents in THIS collection so global/unrelated tags never crowd it out.
      const counts = new Map<string, { tag: string; count: number }>()
      for (const d of docs) {
        for (const raw of d.tags ?? []) {
          const clean = raw.trim()
          if (!clean) continue
          const key = clean.toLowerCase()
          const prev = counts.get(key)
          if (prev) {
            prev.count += 1
          } else {
            counts.set(key, { tag: clean, count: 1 })
          }
        }
      }
      for (const sel of selectedTags) {
        const key = sel.toLowerCase()
        if (!counts.has(key)) {
          counts.set(key, { tag: sel, count: 0 })
        }
      }
      return Array.from(counts.values())
        .sort((a, b) => b.count - a.count || a.tag.localeCompare(b.tag, 'zh-CN'))
        .map((x) => ({
          tag: x.tag,
          doc_count: x.count,
          media_count: 0,
          total: x.count,
        }))
    }
    return unifiedTags.filter((t) => t.doc_count > 0 || selectedTags.includes(t.tag))
  }, [collectionId, docs, unifiedTags, selectedTags])

  const loadDocs = useCallback(async () => {
    setLoading(true)
    try {
      if (searchMode === 'semantic' && query.trim()) {
        const hits = await searchKbSemantic(query.trim(), collectionId, 20)
        setSemanticHits(hits)
      } else {
        setSemanticHits([])
        const list = await fetchDocuments({
          collection_id: collectionId,
          exclude_collections: collectionId ? undefined : ['experiences', 'agent-sessions'],
          authority: authority === 'all' ? undefined : authority,
          status: statusFilter === 'all' ? undefined : statusFilter,
          starred: starredOnly ? true : undefined,
          tags: selectedTags,
          tag_mode: tagMode,
          q: query.trim() || undefined,
          sort,
          limit: 500,
        })
        const visible = collectionId
          ? list
          : list.filter(
              (d) => d.collection_id !== 'experiences' && d.collection_id !== 'agent-sessions',
            )
        setDocs(visible)
      }
    } catch (e) {
      onNotify('err', `加载文档失败：${(e as Error).message}`)
    } finally {
      setLoading(false)
    }
  }, [
    collectionId,
    searchMode,
    query,
    authority,
    statusFilter,
    starredOnly,
    selectedTags,
    tagMode,
    sort,
    onNotify,
  ])

  useEffect(() => {
    void loadDocs()
  }, [loadDocs, refreshKey])

  const toggleTag = (tag: string) => {
    setSelectedTags((prev) =>
      prev.some((t) => t.toLowerCase() === tag.toLowerCase())
        ? prev.filter((t) => t.toLowerCase() !== tag.toLowerCase())
        : [...prev, tag],
    )
  }

  const handleToggleStar = async (doc: KbDocument, e: React.MouseEvent) => {
    e.stopPropagation()
    try {
      const updated = await patchDocumentMeta(doc.id, { starred: !doc.starred })
      setDocs((prev) => prev.map((d) => (d.id === doc.id ? updated : d)))
      onChanged()
    } catch (err) {
      onNotify('err', (err as Error).message)
    }
  }

  const handleTogglePin = async (doc: KbDocument, e: React.MouseEvent) => {
    e.stopPropagation()
    try {
      const updated = await patchDocumentMeta(doc.id, { pinned: !doc.pinned })
      setDocs((prev) => prev.map((d) => (d.id === doc.id ? updated : d)))
      onChanged()
    } catch (err) {
      onNotify('err', (err as Error).message)
    }
  }

  const handleMarkReviewed = async (doc: KbDocument, e: React.MouseEvent) => {
    e.stopPropagation()
    try {
      const updated = await markDocumentReviewed(doc.id)
      setDocs((prev) => prev.map((d) => (d.id === doc.id ? updated : d)))
      onChanged()
      onNotify('ok', `已确认文档「${doc.title}」`)
    } catch (err) {
      onNotify('err', (err as Error).message)
    }
  }

  const handleDelete = async (doc: KbDocument, e: React.MouseEvent) => {
    e.stopPropagation()
    if (!window.confirm(`确定删除文档「${doc.title}」？此操作不可撤销。`)) return
    try {
      await deleteDocument(doc.id)
      setDocs((prev) => prev.filter((d) => d.id !== doc.id))
      onChanged()
      onNotify('ok', `已删除文档「${doc.title}」`)
    } catch (err) {
      onNotify('err', (err as Error).message)
    }
  }

  const handleUploadLocalDocs = async (files: FileList) => {
    const arr = Array.from(files)
    if (arr.length === 0) return
    const targetCol = collectionId ?? collections[0]?.id ?? 'default'
    try {
      const payloads = await Promise.all(
        arr.map(async (f) => ({
          filename: f.name,
          content: await f.text(),
          authority: 'imported',
        })),
      )
      const res = await uploadKbFiles(targetCol, payloads)
      onNotify(
        'ok',
        `已导入 ${res.count} 篇文档${res.conflicts_opened ? `（检测到 ${res.conflicts_opened} 条记忆冲突）` : ''}`,
      )
      onChanged()
      void loadDocs()
    } catch (err) {
      onNotify('err', `导入文档失败：${(err as Error).message}`)
    }
  }

  const handleSyncDir = async () => {
    const dir = syncDirInput.trim()
    if (!dir) return
    const targetCol = collectionId ?? collections[0]?.id ?? 'default'
    setSyncing(true)
    try {
      const res = await syncKbDirectory(targetCol, dir)
      const rep = res.report
      onNotify(
        'ok',
        `目录同步完成：新增/更新 ${String(rep.added_or_updated ?? 0)} 篇，未变更 ${String(rep.unchanged ?? 0)} 篇`,
      )
      setShowSyncModal(false)
      setSyncDirInput('')
      onChanged()
      void loadDocs()
    } catch (err) {
      onNotify('err', `同步目录失败：${(err as Error).message}`)
    } finally {
      setSyncing(false)
    }
  }

  const collectionNameMap = useMemo(
    () => new Map(collections.map((c) => [c.id, c.name])),
    [collections],
  )

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-background">
      {/* Header Toolbar */}
      <div className="shrink-0 border-b border-border/75 bg-background/95 px-6 py-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <div className="flex items-center gap-2">
              <h1 className="text-lg font-semibold tracking-tight text-foreground">
                {activeCollection ? activeCollection.name : '全部文档'}
              </h1>
              <span className="rounded-full border border-border/70 bg-muted/70 px-2.5 py-0.5 text-[11px] font-medium tabular-nums text-muted-foreground">
                {searchMode === 'semantic' && query.trim()
                  ? `${semanticHits.length} 条命中`
                  : `${docs.length} 篇`}
              </span>
            </div>
            {activeCollection?.description && (
              <p className="mt-0.5 text-xs text-muted-foreground">{activeCollection.description}</p>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {(!collectionId || collectionId === 'agent-sessions') && (
              <>
                <button
                  type="button"
                  disabled={syncingSessions}
                  onClick={() => void handleSyncAgentSessions()}
                  className="inline-flex h-8 items-center gap-1.5 rounded-xl border border-border/80 bg-background px-3 text-xs text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.025)] transition hover:bg-muted/70 disabled:opacity-50 dark:shadow-none"
                >
                  <Bot className={`size-3.5 text-[var(--brand-bright)] ${syncingSessions ? 'animate-pulse' : ''}`} />
                  <span>{syncingSessions ? '同步会话中...' : '同步智能体会话'}</span>
                </button>
                {collectionId === 'agent-sessions' && (
                  <Link
                    to="/files"
                    search={{ path: '_ai/sessions', client: '' }}
                    className="inline-flex h-8 items-center gap-1.5 rounded-xl border border-border/80 bg-background px-3 text-xs text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.025)] transition hover:bg-muted/70 dark:shadow-none"
                  >
                    <FolderOpen className="size-3.5 text-muted-foreground" />
                    <span>打开 .md 目录</span>
                  </Link>
                )}
              </>
            )}
            <input
              ref={fileInputRef}
              type="file"
              multiple
              accept=".md,.markdown,.txt,.json,.yaml,.yml,.toml"
              className="hidden"
              onChange={(e) => {
                if (e.target.files) {
                  void handleUploadLocalDocs(e.target.files)
                  e.target.value = ''
                }
              }}
            />
            <button
              type="button"
              onClick={() => fileInputRef.current?.click()}
              className="inline-flex h-8 items-center gap-1.5 rounded-xl border border-border/80 bg-background px-3 text-xs text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.025)] transition hover:bg-muted/70 dark:shadow-none"
            >
              <Upload className="size-3.5 text-muted-foreground" />
              <span>导入文档</span>
            </button>
            <button
              type="button"
              onClick={() => setShowSyncModal(true)}
              className="inline-flex h-8 items-center gap-1.5 rounded-xl border border-border/80 bg-background px-3 text-xs text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.025)] transition hover:bg-muted/70 dark:shadow-none"
            >
              <FolderSync className="size-3.5 text-muted-foreground" />
              <span>同步目录</span>
            </button>
            <button
              type="button"
              onClick={() =>
                onNavigate({
                  kind: 'new-doc',
                  collectionId: collectionId ?? collections[0]?.id ?? 'default',
                  template: 'blank',
                })
              }
              className="inline-flex h-8 items-center gap-1.5 rounded-xl bg-[var(--brand)] px-3.5 text-xs font-medium text-white shadow-xs transition hover:opacity-90"
            >
              <FilePlus2 className="size-3.5" />
              <span>新建文档</span>
            </button>
          </div>
        </div>

        {/* Faceted Filter Bar */}
        <div className="mt-3.5 flex flex-wrap items-center gap-2">
          <div className="flex h-8.5 items-center rounded-xl border border-border/80 bg-card/70 px-2.5 text-xs shadow-[0_1px_2px_rgba(0,0,0,0.025)] transition focus-within:border-[var(--list-selected-border)] focus-within:bg-background dark:shadow-none">
            <Search className="mr-1.5 size-3.5 text-muted-foreground" />
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={searchMode === 'semantic' ? '输入问题进行向量语义检索...' : '筛选标题 / 摘要 / 标签...'}
              className="w-48 bg-transparent text-foreground outline-none placeholder:text-muted-foreground sm:w-56"
            />
            {query && (
              <button
                type="button"
                onClick={() => setQuery('')}
                className="mr-1 text-muted-foreground hover:text-foreground"
              >
                <X className="size-3.5" />
              </button>
            )}
            <div className="ml-1 flex rounded-full bg-muted/75 p-0.5 text-[11px]">
              <button
                type="button"
                onClick={() => setSearchMode('keyword')}
                className={`rounded-full px-2 py-0.5 transition ${
                  searchMode === 'keyword'
                    ? 'bg-background font-medium text-foreground shadow-2xs ring-1 ring-border/60'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                关键词
              </button>
              <button
                type="button"
                onClick={() => setSearchMode('semantic')}
                className={`inline-flex items-center gap-0.5 rounded-full px-2 py-0.5 transition ${
                  searchMode === 'semantic'
                    ? 'bg-[var(--list-selected)] font-medium text-[var(--brand-bright)] ring-1 ring-[var(--list-selected-border)]'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                <Sparkles className="size-3" />
                <span>语义</span>
              </button>
            </div>
          </div>

          {searchMode === 'keyword' && (
            <>
              <Select value={authority}
              onChange={(e) => setAuthority(e.target.value as typeof authority)}
              className="h-8.5 rounded-xl border border-border/80 bg-background px-2.5 text-xs text-foreground outline-none transition hover:border-border-accent"><option value="all">全部来源</option>
              <option value="imported">导入文档</option>
              <option value="distilled">AI 沉淀</option></Select>

              <Select value={statusFilter}
              onChange={(e) => setStatusFilter(e.target.value as typeof statusFilter)}
              className="h-8.5 rounded-xl border border-border/80 bg-background px-2.5 text-xs text-foreground outline-none transition hover:border-border-accent"><option value="all">全部状态</option>
              <option value="active">已确认</option>
              <option value="needs_review">待复核</option></Select>

              <button
                type="button"
                onClick={() => setStarredOnly((v) => !v)}
                className={`inline-flex h-8.5 items-center gap-1.5 rounded-xl border px-3 text-xs transition ${
                  starredOnly
                    ? 'border-amber-500/35 bg-amber-500/10 font-medium text-amber-600 dark:text-amber-400'
                    : 'border-border/80 bg-background text-muted-foreground hover:border-border-accent hover:text-foreground'
                }`}
              >
                <Star className={`size-3.5 ${starredOnly ? 'fill-amber-400 text-amber-400' : ''}`} />
                <span>仅收藏</span>
              </button>

              <Select value={sort}
              onChange={(e) => setSort(e.target.value as typeof sort)}
              className="h-8.5 rounded-xl border border-border/80 bg-background px-2.5 text-xs text-foreground outline-none transition hover:border-border-accent"><option value="updated">最近更新</option>
              <option value="created">创建时间</option>
              <option value="title">标题 A-Z</option></Select>
            </>
          )}

          <div className="ml-auto inline-flex rounded-full border border-border/80 bg-muted/60 p-0.5">
            <button
              type="button"
              title="卡片视图"
              onClick={() => setLayout('grid')}
              className={`rounded-full p-1.5 transition ${
                layout === 'grid'
                  ? 'bg-background text-foreground shadow-2xs ring-1 ring-border/60'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <LayoutGrid className="size-3.5" />
            </button>
            <button
              type="button"
              title="列表视图"
              onClick={() => setLayout('list')}
              className={`rounded-full p-1.5 transition ${
                layout === 'list'
                  ? 'bg-background text-foreground shadow-2xs ring-1 ring-border/60'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <List className="size-3.5" />
            </button>
          </div>
        </div>

        {/* Multi-Tag Faceted Chip Strip (AND / OR) */}
        {searchMode === 'keyword' && docTagPool.length > 0 && (
          <div className="mt-2.5 flex flex-wrap items-center gap-1.5 text-xs">
            <span className="text-[11px] text-muted-foreground">标签过滤:</span>
            {selectedTags.length > 1 && (
              <div className="mr-1 inline-flex rounded-full border border-border bg-muted/60 p-0.5 text-[10.5px]">
                <button
                  type="button"
                  onClick={() => setTagMode('and')}
                  className={`rounded-full px-2 py-0.5 ${
                    tagMode === 'and' ? 'bg-primary text-primary-foreground' : 'text-muted-foreground'
                  }`}
                >
                  全部满足 AND
                </button>
                <button
                  type="button"
                  onClick={() => setTagMode('or')}
                  className={`rounded-full px-2 py-0.5 ${
                    tagMode === 'or' ? 'bg-primary text-primary-foreground' : 'text-muted-foreground'
                  }`}
                >
                  任一满足 OR
                </button>
              </div>
            )}
            {docTagPool.slice(0, 20).map((t) => {
              const active = selectedTags.some((s) => s.toLowerCase() === t.tag.toLowerCase())
              const tone = getTagTone(t.tag)
              return (
                <button
                  key={t.tag}
                  type="button"
                  onClick={() => toggleTag(t.tag)}
                  className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-[11px] transition ${
                    active
                      ? `${tone.pill} font-medium shadow-2xs`
                      : 'border-border/80 bg-background text-muted-foreground hover:border-border-accent hover:text-foreground'
                  }`}
                >
                  <span className={`size-1.5 shrink-0 rounded-full ${tone.dot}`} />
                  <span>{t.tag}</span>
                  <span className="tabular-nums opacity-65">{t.doc_count}</span>
                </button>
              )
            })}
            {selectedTags.length > 0 && (
              <button
                type="button"
                onClick={() => setSelectedTags([])}
                className="text-[11px] text-muted-foreground underline hover:text-foreground"
              >
                清空标签
              </button>
            )}
          </div>
        )}
      </div>

      {/* Main Results */}
      <div className="flex-1 overflow-y-auto px-6 py-5">
        {loading ? (
          <div className="py-16 text-center text-xs text-muted-foreground">加载中...</div>
        ) : searchMode === 'semantic' && query.trim() ? (
          semanticHits.length === 0 ? (
            <div className="py-16 text-center text-sm text-muted-foreground">
              未检索到匹配的文档章节
            </div>
          ) : (
            <div className="mx-auto max-w-[1360px] space-y-2.5">
              {semanticHits.map((hit) => (
                <button
                  key={`${hit.doc_id}-${hit.section_id}`}
                  type="button"
                  onClick={() =>
                    onNavigate({
                      kind: 'doc',
                      docId: hit.doc_id,
                      collectionId: hit.collection_id,
                    })
                  }
                  className="block w-full rounded-xl border border-border bg-card p-4 text-left transition hover:border-foreground/30 hover:shadow-sm"
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span className="text-sm font-semibold text-foreground">{hit.title}</span>
                      <span className="rounded bg-panel px-2 py-0.5 text-[10.5px] text-muted-foreground">
                        {hit.collection_name}
                      </span>
                      {hit.heading_path && (
                        <span className="text-xs text-muted-foreground">§ {hit.heading_path}</span>
                      )}
                    </div>
                    <span className="font-mono text-[11px] text-[var(--brand-bright)]">
                      {hit.score.toFixed(3)}
                    </span>
                  </div>
                  <p className="mt-1.5 line-clamp-2 text-xs leading-relaxed text-muted-foreground">
                    {hit.l0_summary || hit.snippet}
                  </p>
                </button>
              ))}
            </div>
          )
        ) : docs.length === 0 ? (
          <div className="flex h-64 flex-col items-center justify-center rounded-2xl border border-dashed border-border text-center">
            <FileText className="mb-2 size-8 text-muted-foreground/45" />
            <p className="text-sm font-medium text-foreground">暂无符合条件的文档</p>
            <p className="mt-1 text-xs text-muted-foreground">
              可调整筛选条件、新建文档，或直接导入本地 Markdown 文件
            </p>
          </div>
        ) : layout === 'grid' ? (
          <div className="grid grid-cols-1 gap-3.5 md:grid-cols-2 xl:grid-cols-3">
            {docs.map((doc) => (
              <div
                key={doc.id}
                onClick={() =>
                  onNavigate({ kind: 'doc', docId: doc.id, collectionId: doc.collection_id })
                }
                className="group flex cursor-pointer flex-col justify-between rounded-2xl border border-border/80 bg-card p-4 shadow-[0_1px_2px_rgba(0,0,0,0.03)] transition-all duration-150 hover:-translate-y-[1px] hover:border-[var(--list-selected-border)] hover:shadow-[0_8px_22px_-12px_rgba(0,0,0,0.12)] dark:shadow-none dark:hover:shadow-[0_10px_26px_-12px_rgba(0,0,0,0.48)]"
              >
                <div>
                  {/* Tier 1: Title + Quick Hover Actions */}
                  <div className="flex items-start justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-1.5">
                      {doc.pinned && <Pin className="size-3.5 shrink-0 text-[var(--brand-bright)]" />}
                      <h3 className="truncate text-[14.5px] font-semibold tracking-tight text-foreground">
                        {doc.title}
                      </h3>
                    </div>
                    <div className="flex shrink-0 items-center gap-0.5 opacity-75 transition-opacity group-hover:opacity-100">
                      <button
                        type="button"
                        title={doc.starred ? '取消收藏' : '收藏'}
                        onClick={(e) => void handleToggleStar(doc, e)}
                        className="rounded-md p-1 text-muted-foreground hover:bg-muted hover:text-foreground"
                      >
                        <Star
                          className={`size-3.5 ${
                            doc.starred ? 'fill-amber-400 text-amber-400' : ''
                          }`}
                        />
                      </button>
                      <button
                        type="button"
                        title={doc.pinned ? '取消置顶' : '置顶'}
                        onClick={(e) => void handleTogglePin(doc, e)}
                        className="rounded-md p-1 text-muted-foreground hover:bg-muted hover:text-foreground"
                      >
                        {doc.pinned ? <PinOff className="size-3.5" /> : <Pin className="size-3.5" />}
                      </button>
                      <button
                        type="button"
                        title="删除文档"
                        onClick={(e) => void handleDelete(doc, e)}
                        className="hidden rounded-md p-1 text-muted-foreground hover:bg-muted hover:text-destructive group-hover:inline-flex"
                      >
                        <Trash2 className="size-3.5" />
                      </button>
                    </div>
                  </div>

                  {/* Tier 2: Soft Colored-Dot Tags & Status */}
                  {(doc.tags.length > 0 ||
                    doc.authority === 'distilled' ||
                    doc.status === 'needs_review') && (
                    <div className="mt-2 flex flex-wrap items-center gap-1.5">
                      {doc.authority === 'distilled' && (
                        <span className="inline-flex items-center rounded-full border border-[var(--brand)]/25 bg-[var(--brand)]/10 px-2 py-0.5 text-[10px] font-medium text-[var(--brand-bright)]">
                          沉淀
                        </span>
                      )}
                      {doc.status === 'needs_review' && (
                        <button
                          type="button"
                          onClick={(e) => void handleMarkReviewed(doc, e)}
                          className="inline-flex items-center gap-0.5 rounded-full border border-amber-500/30 bg-amber-500/12 px-2 py-0.5 text-[10px] font-medium text-amber-600 hover:bg-amber-500/20 dark:text-amber-400"
                        >
                          <CheckCircle2 className="size-2.5" />
                          <span>待复核</span>
                        </button>
                      )}
                      {doc.tags.map((tag) => {
                        const tone = getTagTone(tag)
                        return (
                          <button
                            key={tag}
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation()
                              toggleTag(tag)
                            }}
                            className={`inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[10.5px] transition hover:opacity-90 ${tone.pill}`}
                          >
                            <span className={`size-1.5 shrink-0 rounded-full ${tone.dot}`} />
                            <span>{tag}</span>
                          </button>
                        )
                      })}
                    </div>
                  )}

                  {/* Tier 3: Calm 2-Line Snippet */}
                  <p className="mt-2.5 line-clamp-2 text-[12.5px] leading-[1.6] text-muted-foreground">
                    {doc.l0_abstract || doc.source_path || 'Markdown 文档'}
                  </p>
                </div>

                <div className="mt-3.5 flex items-center justify-between border-t border-border/55 pt-2.5 text-[11px] text-muted-foreground">
                  <div className="flex min-w-0 items-center gap-1.5">
                    <span className="truncate font-medium text-foreground/75">
                      {collectionNameMap.get(doc.collection_id) ?? doc.collection_id}
                    </span>
                    <span className="text-extra-muted">· v{doc.version}</span>
                  </div>
                  <span className="shrink-0 tabular-nums text-extra-muted">
                    {formatDate(doc.updated_at)}
                  </span>
                </div>
              </div>
            ))}
          </div>
        ) : (
          <div className="divide-y divide-border/70 overflow-hidden rounded-2xl border border-border/80 bg-card shadow-[0_1px_2px_rgba(0,0,0,0.025)] dark:shadow-none">
            {docs.map((doc) => (
              <div
                key={doc.id}
                onClick={() =>
                  onNavigate({ kind: 'doc', docId: doc.id, collectionId: doc.collection_id })
                }
                className="group flex cursor-pointer items-center justify-between gap-3 px-4 py-3.5 transition hover:bg-[var(--list-selected)]/60"
              >
                <div className="flex min-w-0 flex-1 items-center gap-2.5">
                  <FileText className="size-4 shrink-0 text-muted-foreground" />
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      {doc.pinned && <Pin className="size-3 shrink-0 text-[var(--brand-bright)]" />}
                      <span className="truncate text-[13.5px] font-semibold tracking-tight text-foreground">
                        {doc.title}
                      </span>
                      {doc.tags.map((t) => {
                        const tone = getTagTone(t)
                        return (
                          <span
                            key={t}
                            className={`hidden items-center gap-1 rounded-full border px-2 py-0.5 text-[10.5px] sm:inline-flex ${tone.pill}`}
                          >
                            <span className={`size-1.5 shrink-0 rounded-full ${tone.dot}`} />
                            <span>{t}</span>
                          </span>
                        )
                      })}
                    </div>
                    <p className="mt-0.5 truncate text-xs text-muted-foreground">
                      {doc.l0_abstract || doc.source_path}
                    </p>
                  </div>
                </div>

                <div className="flex shrink-0 items-center gap-2 text-[11px] text-muted-foreground">
                  <span className="hidden md:inline">
                    {collectionNameMap.get(doc.collection_id) ?? doc.collection_id}
                  </span>
                  <span className="tabular-nums text-extra-muted">{formatDate(doc.updated_at)}</span>
                  <button
                    type="button"
                    onClick={(e) => void handleToggleStar(doc, e)}
                    className="rounded-md p-1 hover:bg-muted"
                  >
                    <Star
                      className={`size-3.5 ${
                        doc.starred ? 'fill-amber-400 text-amber-400' : ''
                      }`}
                    />
                  </button>
                  <button
                    type="button"
                    onClick={(e) => void handleDelete(doc, e)}
                    className="hidden rounded-md p-1 hover:bg-muted hover:text-destructive group-hover:inline-flex"
                  >
                    <Trash2 className="size-3.5" />
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>

      {/* Sync Directory Modal */}
      {showSyncModal && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-xs"
          onClick={() => setShowSyncModal(false)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-md rounded-2xl border border-border bg-background p-5 shadow-xl"
          >
            <div className="mb-3 flex items-center justify-between">
              <h3 className="text-sm font-semibold text-foreground">同步本地目录到集合</h3>
              <button
                type="button"
                onClick={() => setShowSyncModal(false)}
                className="text-muted-foreground hover:text-foreground"
              >
                <X className="size-4" />
              </button>
            </div>
            <p className="mb-3 text-xs text-muted-foreground">
              将扫描指定本地目录下的 Markdown / 文本文件并增量摄入「
              {activeCollection?.name ?? collections[0]?.name ?? '默认集合'}」。
            </p>
            <input
              autoFocus
              value={syncDirInput}
              onChange={(e) => setSyncDirInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') void handleSyncDir()
              }}
              placeholder="/path/to/docs"
              className="w-full rounded-lg border border-border bg-panel px-3 py-2 font-mono text-xs text-foreground outline-none focus:border-foreground/40"
            />
            <div className="mt-4 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setShowSyncModal(false)}
                className="rounded-lg border border-border px-3 py-1.5 text-xs text-muted-foreground hover:text-foreground"
              >
                取消
              </button>
              <button
                type="button"
                disabled={syncing || !syncDirInput.trim()}
                onClick={() => void handleSyncDir()}
                className="rounded-lg bg-[var(--brand)] px-4 py-1.5 text-xs font-medium text-white disabled:opacity-50"
              >
                {syncing ? '同步中...' : '开始同步'}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
