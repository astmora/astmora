import {
  FilePlus2,
  FileText,
  Flame,
  FolderPlus,
  Hash,
  Image as ImageIcon,
  Inbox,
  Pin,
  Search,
  Sparkles,
  Star,
  Upload,
  Wrench,
  X,
} from 'lucide-react'
import { useMemo, useRef, useState } from 'react'

import {
  api,
  mediaUrl,
  searchKbSemantic,
  searchMediaHybrid,
  type CoreMemoryRecord,
  type CoreMemoryStats,
  type EngineStats,
  type KbCollection,
  type KbDocument,
  type KnowledgeHit,
  type MediaAsset,
  type MediaSearchHit,
  type MediaVaultSummary,
  type UnifiedTagStat,
} from './api'
import type { LibrarySection } from './LibrarySidebar'

type Props = {
  collections: KbCollection[]
  documents: KbDocument[]
  mediaAssets: MediaAsset[]
  mediaVault: MediaVaultSummary | null
  coreStats: CoreMemoryStats | null
  engineStats: EngineStats | null
  pinnedMemories: CoreMemoryRecord[]
  unifiedTags: UnifiedTagStat[]
  embedderLabel: string
  onNavigate: (section: LibrarySection) => void
  onCreateCollection: () => void
  onUploadMedia: (files: FileList) => void
}

function formatShortDate(iso: string): string {
  try {
    const d = new Date(iso)
    return `${d.getMonth() + 1}月${d.getDate()}日`
  } catch {
    return iso.slice(0, 10)
  }
}

export function LibraryHomeView({
  collections,
  documents,
  mediaAssets,
  mediaVault,
  coreStats,
  engineStats,
  pinnedMemories,
  unifiedTags,
  embedderLabel,
  onNavigate,
  onCreateCollection,
  onUploadMedia,
}: Props) {
  const [query, setQuery] = useState('')
  const [searching, setSearching] = useState(false)
  const [semanticQuery, setSemanticQuery] = useState('')
  const [docHits, setDocHits] = useState<KnowledgeHit[]>([])
  const [mediaHits, setMediaHits] = useState<MediaSearchHit[]>([])
  const [memHits, setMemHits] = useState<CoreMemoryRecord[]>([])
  const uploadInputRef = useRef<HTMLInputElement | null>(null)

  const defaultColId = collections[0]?.id ?? 'default'
  const activeMemCount = (coreStats?.active_hot ?? 0) + (coreStats?.active_archive ?? 0)
  const needsReviewCount = useMemo(
    () => documents.filter((d) => d.status === 'needs_review').length,
    [documents],
  )
  const inboxCount = (mediaVault?.inbox_count ?? 0) + needsReviewCount
  const alertsCount = (engineStats?.open_conflicts ?? 0) + (engineStats?.open_gaps ?? 0)

  const recentDocs = useMemo(
    () =>
      [...documents]
        .sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.updated_at.localeCompare(a.updated_at))
        .slice(0, 6),
    [documents],
  )

  const recentMedia = useMemo(() => mediaAssets.slice(0, 6), [mediaAssets])

  const colNameMap = useMemo(
    () => new Map(collections.map((c) => [c.id, c.name])),
    [collections],
  )

  const clearSemantic = () => {
    setSemanticQuery('')
    setDocHits([])
    setMediaHits([])
    setMemHits([])
  }

  const runUnifiedSearch = async () => {
    const q = query.trim()
    if (!q) {
      clearSemantic()
      return
    }
    setSearching(true)
    try {
      const [dRes, mRes, memRes] = await Promise.all([
        searchKbSemantic(q, undefined, 6).catch(() => [] as KnowledgeHit[]),
        searchMediaHybrid(q, 6).catch(() => [] as MediaSearchHit[]),
        api<{ records?: CoreMemoryRecord[] }>('/api/library/core-memory/recall', {
          method: 'POST',
          body: JSON.stringify({ query: q, include_historical: false, limit: 6 }),
        })
          .then((r) => r.records ?? [])
          .catch(() => [] as CoreMemoryRecord[]),
      ])
      setSemanticQuery(q)
      setDocHits(dRes)
      setMediaHits(mRes)
      setMemHits(memRes)
    } finally {
      setSearching(false)
    }
  }

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col overflow-y-auto bg-background">
      <div className="mx-auto w-full max-w-[1520px] px-6 py-6 lg:px-8">
        {/* Top Clean Craft Header + Global Search */}
        <div className="flex flex-wrap items-center justify-between gap-4">
          <div>
            <h1 className="text-[22px] font-semibold tracking-tight text-foreground">资料库概览</h1>
            <p className="mt-0.5 text-xs text-muted-foreground">
              统一管理知识文档、媒体素材与长期记忆 · 向量引擎：{embedderLabel}
            </p>
          </div>

          <div className="flex items-center gap-2">
            <div className="flex h-9 items-center rounded-full border border-border bg-panel px-3.5 text-sm transition focus-within:border-foreground/30">
              <Search className="mr-2 size-4 text-muted-foreground" />
              <input
                value={query}
                onChange={(e) => {
                  setQuery(e.target.value)
                  if (!e.target.value.trim()) clearSemantic()
                }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault()
                    void runUnifiedSearch()
                  }
                }}
                placeholder="全局检索文档 / 素材 / 记忆..."
                className="w-48 bg-transparent text-[13px] text-foreground outline-none placeholder:text-muted-foreground sm:w-64"
              />
              {query.trim() && (
                <button
                  type="button"
                  disabled={searching}
                  onClick={() => void runUnifiedSearch()}
                  className="mr-1.5 inline-flex items-center gap-1 rounded-full bg-[var(--brand)]/15 px-2 py-0.5 text-[11px] font-medium text-[var(--brand-bright)] hover:bg-[var(--brand)]/25"
                >
                  <Sparkles className="size-3" />
                  <span>{searching ? '检索中' : '语义检索'}</span>
                </button>
              )}
              {query && (
                <button
                  type="button"
                  onClick={() => {
                    setQuery('')
                    clearSemantic()
                  }}
                  className="text-muted-foreground hover:text-foreground"
                >
                  <X className="size-3.5" />
                </button>
              )}
            </div>
          </div>
        </div>

        {/* Semantic Search Results Panel (shown only when triggered) */}
        {semanticQuery && (
          <div className="mt-5 rounded-2xl border border-[var(--brand)]/35 bg-panel/70 p-4">
            <div className="mb-3 flex items-center justify-between">
              <div className="flex items-center gap-2 text-xs font-semibold text-foreground">
                <Sparkles className="size-3.5 text-[var(--brand-bright)]" />
                <span>全局混合语义召回：“{semanticQuery}”</span>
              </div>
              <button
                type="button"
                onClick={clearSemantic}
                className="text-xs text-muted-foreground hover:text-foreground"
              >
                收起结果
              </button>
            </div>
            <div className="grid gap-4 md:grid-cols-3">
              <div>
                <div className="mb-1.5 text-[11px] font-medium text-muted-foreground">
                  知识文档 ({docHits.length})
                </div>
                {docHits.length === 0 ? (
                  <div className="text-xs text-muted-foreground/70">暂无命中</div>
                ) : (
                  <div className="space-y-1.5">
                    {docHits.map((h) => (
                      <button
                        key={`${h.doc_id}-${h.section_id}`}
                        type="button"
                        onClick={() =>
                          onNavigate({
                            kind: 'doc',
                            docId: h.doc_id,
                            collectionId: h.collection_id,
                          })
                        }
                        className="block w-full rounded-lg border border-border bg-card p-2 text-left text-xs hover:border-foreground/30"
                      >
                        <div className="truncate font-medium text-foreground">{h.title}</div>
                        <div className="truncate text-[11px] text-muted-foreground">
                          {h.l0_summary || h.snippet}
                        </div>
                      </button>
                    ))}
                  </div>
                )}
              </div>

              <div>
                <div className="mb-1.5 text-[11px] font-medium text-muted-foreground">
                  媒体素材 ({mediaHits.length})
                </div>
                {mediaHits.length === 0 ? (
                  <div className="text-xs text-muted-foreground/70">暂无命中</div>
                ) : (
                  <div className="space-y-1.5">
                    {mediaHits.map((h) => (
                      <button
                        key={h.asset.id}
                        type="button"
                        onClick={() =>
                          onNavigate({ kind: 'media', libraryId: h.asset.library_id })
                        }
                        className="flex w-full items-center gap-2 rounded-lg border border-border bg-card p-1.5 text-left text-xs hover:border-foreground/30"
                      >
                        {h.asset.thumb_url && (
                          <img
                            src={mediaUrl(h.asset.thumb_url)}
                            alt={h.asset.filename}
                            className="size-9 shrink-0 rounded object-cover"
                          />
                        )}
                        <div className="min-w-0 flex-1">
                          <div className="truncate font-medium text-foreground">
                            {h.asset.title || h.asset.filename}
                          </div>
                          <div className="truncate text-[10.5px] text-muted-foreground">
                            {h.match_reason}
                          </div>
                        </div>
                      </button>
                    ))}
                  </div>
                )}
              </div>

              <div>
                <div className="mb-1.5 text-[11px] font-medium text-muted-foreground">
                  AI 核心记忆 ({memHits.length})
                </div>
                {memHits.length === 0 ? (
                  <div className="text-xs text-muted-foreground/70">暂无命中</div>
                ) : (
                  <div className="space-y-1.5">
                    {memHits.map((m) => (
                      <button
                        key={m.id}
                        type="button"
                        onClick={() => onNavigate({ kind: 'memory', tab: 'records' })}
                        className="block w-full rounded-lg border border-border bg-card p-2 text-left text-xs hover:border-foreground/30"
                      >
                        <div className="line-clamp-2 text-foreground">{m.content}</div>
                        <div className="mt-1 text-[10.5px] text-muted-foreground">
                          {m.scope} · {m.kind}
                        </div>
                      </button>
                    ))}
                  </div>
                )}
              </div>
            </div>
          </div>
        )}

        {/* 4 Concise Stat Cards */}
        <div className="mt-6 grid grid-cols-2 gap-3.5 md:grid-cols-4">
          <button
            type="button"
            onClick={() => onNavigate({ kind: 'docs' })}
            className="rounded-2xl border border-border bg-card p-4 text-left transition hover:border-foreground/30 hover:shadow-xs"
          >
            <div className="flex items-center justify-between text-xs text-muted-foreground">
              <span>知识文档</span>
              <FileText className="size-4 text-[var(--brand-bright)]" />
            </div>
            <div className="mt-2 text-2xl font-semibold text-foreground">{documents.length}</div>
            <div className="mt-0.5 text-[11px] text-muted-foreground">
              {collections.length} 个集合
            </div>
          </button>

          <button
            type="button"
            onClick={() => onNavigate({ kind: 'media', triageStatus: 'active' })}
            className="rounded-2xl border border-border bg-card p-4 text-left transition hover:border-foreground/30 hover:shadow-xs"
          >
            <div className="flex items-center justify-between text-xs text-muted-foreground">
              <span>媒体素材</span>
              <ImageIcon className="size-4 text-sky-500" />
            </div>
            <div className="mt-2 text-2xl font-semibold text-foreground">
              {mediaVault?.total_assets ?? mediaAssets.length}
            </div>
            <div className="mt-0.5 text-[11px] text-muted-foreground">
              {mediaVault?.albums.length ?? 0} 个相册
            </div>
          </button>

          <button
            type="button"
            onClick={() => onNavigate({ kind: 'inbox' })}
            className="rounded-2xl border border-border bg-card p-4 text-left transition hover:border-foreground/30 hover:shadow-xs"
          >
            <div className="flex items-center justify-between text-xs text-muted-foreground">
              <span>待整理收件箱</span>
              <Inbox className="size-4 text-amber-500" />
            </div>
            <div className="mt-2 text-2xl font-semibold text-foreground">{inboxCount}</div>
            <div className="mt-0.5 text-[11px] text-muted-foreground">
              素材 {mediaVault?.inbox_count ?? 0} · 待复核 {needsReviewCount}
            </div>
          </button>

          <button
            type="button"
            onClick={() => onNavigate({ kind: 'memory', tab: 'records' })}
            className="rounded-2xl border border-border bg-card p-4 text-left transition hover:border-foreground/30 hover:shadow-xs"
          >
            <div className="flex items-center justify-between text-xs text-muted-foreground">
              <span>AI 核心记忆</span>
              <Flame className="size-4 text-rose-500" />
            </div>
            <div className="mt-2 text-2xl font-semibold text-foreground">{activeMemCount}</div>
            <div className="mt-0.5 text-[11px] text-muted-foreground">
              置顶 {coreStats?.pinned ?? pinnedMemories.length} 条
            </div>
          </button>
        </div>

        {/* Popular Tags Strip */}
        {unifiedTags.length > 0 && (
          <div className="mt-6 flex flex-wrap items-center gap-2 rounded-2xl border border-border bg-panel/40 px-4 py-3">
            <span className="text-xs font-medium text-muted-foreground">高频标签:</span>
            {unifiedTags.slice(0, 14).map((t) => (
              <button
                key={t.tag}
                type="button"
                onClick={() => onNavigate({ kind: 'tags', selectedTags: [t.tag], mode: 'and' })}
                className="inline-flex items-center gap-1 rounded-full border border-border bg-background px-2.5 py-0.5 text-xs text-foreground transition hover:border-[var(--brand)] hover:text-[var(--brand-bright)]"
              >
                <Hash className="size-3 opacity-60" />
                <span>{t.tag}</span>
                <span className="text-[10.5px] text-muted-foreground">{t.total}</span>
              </button>
            ))}
          </div>
        )}

        {/* Two-Column Clean Content Area */}
        <div className="mt-7 grid gap-6 lg:grid-cols-3">
          {/* Left 2 Columns: Recent Docs + Recent Media */}
          <div className="space-y-6 lg:col-span-2">
            <section>
              <div className="mb-3 flex items-center justify-between">
                <h2 className="text-sm font-semibold text-foreground">最近文档</h2>
                <button
                  type="button"
                  onClick={() => onNavigate({ kind: 'docs' })}
                  className="text-xs text-muted-foreground hover:text-foreground"
                >
                  查看全部 →
                </button>
              </div>
              {recentDocs.length === 0 ? (
                <div className="rounded-xl border border-dashed border-border p-8 text-center text-xs text-muted-foreground">
                  暂无文档，点击「新建文档」开始记录第一篇笔记。
                </div>
              ) : (
                <div className="grid gap-2.5 sm:grid-cols-2">
                  {recentDocs.map((doc) => (
                    <button
                      key={doc.id}
                      type="button"
                      onClick={() =>
                        onNavigate({
                          kind: 'doc',
                          docId: doc.id,
                          collectionId: doc.collection_id,
                        })
                      }
                      className="flex flex-col justify-between rounded-xl border border-border bg-card p-3.5 text-left transition hover:border-foreground/30"
                    >
                      <div>
                        <div className="flex items-center justify-between gap-2">
                          <span className="flex min-w-0 items-center gap-1.5 text-[13.5px] font-medium text-foreground">
                            {doc.pinned && (
                              <Pin className="size-3 shrink-0 text-[var(--brand-bright)]" />
                            )}
                            <span className="truncate">{doc.title}</span>
                          </span>
                          {doc.starred && (
                            <Star className="size-3 shrink-0 fill-amber-400 text-amber-400" />
                          )}
                        </div>
                        <p className="mt-1 line-clamp-2 text-xs text-muted-foreground">
                          {doc.l0_abstract || doc.source_path}
                        </p>
                      </div>
                      <div className="mt-2.5 flex items-center justify-between text-[11px] text-muted-foreground">
                        <span>{colNameMap.get(doc.collection_id) ?? doc.collection_id}</span>
                        <span>{formatShortDate(doc.updated_at)}</span>
                      </div>
                    </button>
                  ))}
                </div>
              )}
            </section>

            <section>
              <div className="mb-3 flex items-center justify-between">
                <h2 className="text-sm font-semibold text-foreground">最近媒体素材</h2>
                <button
                  type="button"
                  onClick={() => onNavigate({ kind: 'media', triageStatus: 'active' })}
                  className="text-xs text-muted-foreground hover:text-foreground"
                >
                  打开素材库 →
                </button>
              </div>
              {recentMedia.length === 0 ? (
                <div className="rounded-xl border border-dashed border-border p-6 text-center text-xs text-muted-foreground">
                  暂无图片或视频素材
                </div>
              ) : (
                <div className="grid grid-cols-3 gap-2.5 sm:grid-cols-6">
                  {recentMedia.map((a) => (
                    <button
                      key={a.id}
                      type="button"
                      onClick={() => onNavigate({ kind: 'media', triageStatus: 'active' })}
                      className="group overflow-hidden rounded-xl border border-border bg-panel text-left transition hover:border-foreground/30"
                    >
                      <div className="aspect-square overflow-hidden">
                        {a.thumb_url ? (
                          <img
                            src={mediaUrl(a.thumb_url)}
                            alt={a.title || a.filename}
                            className="size-full object-cover transition group-hover:scale-105"
                          />
                        ) : (
                          <div className="flex size-full items-center justify-center text-[10px] text-muted-foreground">
                            <ImageIcon className="size-5 opacity-50" />
                          </div>
                        )}
                      </div>
                    </button>
                  ))}
                </div>
              )}
            </section>
          </div>

          {/* Right Column: Quick Actions + Pinned Core Memories */}
          <div className="space-y-6">
            <section>
              <h2 className="mb-3 text-sm font-semibold text-foreground">快捷操作</h2>
              <div className="space-y-2">
                <button
                  type="button"
                  onClick={() =>
                    onNavigate({
                      kind: 'new-doc',
                      collectionId: defaultColId,
                      template: 'blank',
                    })
                  }
                  className="flex w-full items-center gap-2.5 rounded-xl border border-border bg-card px-3.5 py-2.5 text-left text-xs transition hover:border-foreground/30"
                >
                  <FilePlus2 className="size-4 text-[var(--brand-bright)]" />
                  <div>
                    <div className="font-medium text-foreground">新建 Markdown 文档</div>
                    <div className="text-[11px] text-muted-foreground">写入知识集合并自动建立向量索引</div>
                  </div>
                </button>

                <button
                  type="button"
                  onClick={() => uploadInputRef.current?.click()}
                  className="flex w-full items-center gap-2.5 rounded-xl border border-border bg-card px-3.5 py-2.5 text-left text-xs transition hover:border-foreground/30"
                >
                  <Upload className="size-4 text-sky-500" />
                  <div>
                    <div className="font-medium text-foreground">上传图片 / 视频 / PDF</div>
                    <div className="text-[11px] text-muted-foreground">自动生成缩略图并支持 OCR 与标签分类</div>
                  </div>
                </button>
                <input
                  ref={uploadInputRef}
                  type="file"
                  multiple
                  accept="image/*,video/*,audio/*,.pdf"
                  className="hidden"
                  onChange={(e) => {
                    if (e.target.files && e.target.files.length > 0) {
                      onUploadMedia(e.target.files)
                      e.target.value = ''
                    }
                  }}
                />

                <button
                  type="button"
                  onClick={onCreateCollection}
                  className="flex w-full items-center gap-2.5 rounded-xl border border-border bg-card px-3.5 py-2.5 text-left text-xs transition hover:border-foreground/30"
                >
                  <FolderPlus className="size-4 text-amber-500" />
                  <div>
                    <div className="font-medium text-foreground">新建文档集合</div>
                    <div className="text-[11px] text-muted-foreground">按项目、领域或知识专题分组文档</div>
                  </div>
                </button>

                <button
                  type="button"
                  onClick={() => onNavigate({ kind: 'maintenance', tab: 'health' })}
                  className="flex w-full items-center justify-between rounded-xl border border-border bg-card px-3.5 py-2.5 text-left text-xs transition hover:border-foreground/30"
                >
                  <div className="flex items-center gap-2.5">
                    <Wrench className="size-4 text-muted-foreground" />
                    <div>
                      <div className="font-medium text-foreground">知识维护与体检</div>
                      <div className="text-[11px] text-muted-foreground">
                        冲突仲裁 · 知识缺口 · 镜像与向量重算
                      </div>
                    </div>
                  </div>
                  {alertsCount > 0 && (
                    <span className="rounded-full bg-rose-500/15 px-2 py-0.5 text-[10.5px] font-medium text-rose-600 dark:text-rose-400">
                      {alertsCount}
                    </span>
                  )}
                </button>
              </div>
            </section>

            <section>
              <div className="mb-3 flex items-center justify-between">
                <h2 className="text-sm font-semibold text-foreground">置顶核心记忆</h2>
                <button
                  type="button"
                  onClick={() => onNavigate({ kind: 'memory', tab: 'records' })}
                  className="text-xs text-muted-foreground hover:text-foreground"
                >
                  管理 →
                </button>
              </div>
              {pinnedMemories.length === 0 ? (
                <div className="rounded-xl border border-dashed border-border p-4 text-center text-xs text-muted-foreground">
                  暂无置顶记忆
                </div>
              ) : (
                <div className="space-y-2">
                  {pinnedMemories.slice(0, 5).map((m) => (
                    <button
                      key={m.id}
                      type="button"
                      onClick={() => onNavigate({ kind: 'memory', tab: 'records' })}
                      className="block w-full rounded-xl border border-border bg-card p-3 text-left text-xs transition hover:border-foreground/30"
                    >
                      <div className="line-clamp-2 text-foreground">{m.content}</div>
                      <div className="mt-1.5 flex items-center gap-2 text-[10.5px] text-muted-foreground">
                        <span className="rounded bg-panel px-1.5 py-0.5 font-mono">{m.scope}</span>
                        <span>{m.kind}</span>
                      </div>
                    </button>
                  ))}
                </div>
              )}
            </section>
          </div>
        </div>
      </div>
    </div>
  )
}
