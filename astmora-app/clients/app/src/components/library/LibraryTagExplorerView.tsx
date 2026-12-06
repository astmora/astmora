import {
  Check,
  CheckCircle2,
  FileText,
  Film,
  Hash,
  Image as ImageIcon,
  Inbox,
  Star,
  Tag,
  Trash2,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useState } from 'react'

import {
  batchTriageMedia,
  fetchDocuments,
  fetchMediaAssets,
  markDocumentReviewed,
  mediaUrl,
  patchDocumentMeta,
  updateMediaAsset,
  type KbCollection,
  type KbDocument,
  type MediaAsset,
  type MediaVaultSummary,
  type UnifiedTagStat,
} from './api'
import type { LibrarySection } from './LibrarySidebar'

type ExplorerMode = 'tags' | 'inbox' | 'starred'

type Props = {
  mode: ExplorerMode
  selectedTags?: string[]
  tagMode?: 'and' | 'or'
  collections: KbCollection[]
  mediaVault: MediaVaultSummary | null
  unifiedTags: UnifiedTagStat[]
  refreshKey: number
  onNavigate: (section: LibrarySection) => void
  onChanged: () => void
  onNotify: (tone: 'ok' | 'err', text: string) => void
}

export function LibraryTagExplorerView({
  mode,
  selectedTags = [],
  tagMode = 'and',
  collections,
  mediaVault,
  unifiedTags,
  refreshKey,
  onNavigate,
  onChanged,
  onNotify,
}: Props) {
  const [docs, setDocs] = useState<KbDocument[]>([])
  const [assets, setAssets] = useState<MediaAsset[]>([])
  const [loading, setLoading] = useState(false)
  const [assetKindTab, setAssetKindTab] = useState<'all' | 'docs' | 'media'>('all')
  const [checkedMediaIds, setCheckedMediaIds] = useState<Set<string>>(new Set())
  const [batchTagInput, setBatchTagInput] = useState('')

  const organizedLibId = useMemo(
    () =>
      mediaVault?.libraries.find((l) => l.space === 'personal' && !l.id.includes('inbox'))?.id ??
      mediaVault?.libraries.find((l) => l.space !== 'inbox')?.id ??
      mediaVault?.libraries[0]?.id,
    [mediaVault],
  )

  const colNameMap = useMemo(
    () => new Map(collections.map((c) => [c.id, c.name])),
    [collections],
  )

  const loadData = useCallback(async () => {
    setLoading(true)
    try {
      if (mode === 'tags') {
        const [dList, mList] = await Promise.all([
          fetchDocuments({ tags: selectedTags, tag_mode: tagMode, limit: 200 }),
          fetchMediaAssets({ tags: selectedTags, tag_mode: tagMode, limit: 200 }),
        ])
        setDocs(dList)
        setAssets(mList)
      } else if (mode === 'inbox') {
        const [dList, mList] = await Promise.all([
          fetchDocuments({ status: 'needs_review', limit: 200 }),
          fetchMediaAssets({ triage_status: 'inbox', limit: 200 }),
        ])
        setDocs(dList)
        setAssets(mList)
      } else {
        const [dList, mList] = await Promise.all([
          fetchDocuments({ starred: true, limit: 200 }),
          fetchMediaAssets({ starred: true, limit: 200 }),
        ])
        setDocs(dList)
        setAssets(mList)
      }
    } catch (e) {
      onNotify('err', `加载数据失败：${(e as Error).message}`)
    } finally {
      setLoading(false)
    }
  }, [mode, selectedTags, tagMode, onNotify])

  useEffect(() => {
    setCheckedMediaIds(new Set())
    void loadData()
  }, [loadData, refreshKey])

  const toggleTagSelection = (tag: string) => {
    const exists = selectedTags.some((t) => t.toLowerCase() === tag.toLowerCase())
    const next = exists
      ? selectedTags.filter((t) => t.toLowerCase() !== tag.toLowerCase())
      : [...selectedTags, tag]
    onNavigate({ kind: 'tags', selectedTags: next, mode: tagMode })
  }

  const handleOrganizeMedia = async (ids: string[]) => {
    if (ids.length === 0 || !organizedLibId) return
    try {
      await batchTriageMedia({
        asset_ids: ids,
        action: 'organize',
        target_library_id: organizedLibId,
      })
      setCheckedMediaIds(new Set())
      onChanged()
      void loadData()
      onNotify('ok', `已整理归档 ${ids.length} 个素材`)
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const handleBatchAddTag = async () => {
    const tag = batchTagInput.trim()
    const ids = Array.from(checkedMediaIds)
    if (!tag || ids.length === 0) return
    try {
      await batchTriageMedia({ asset_ids: ids, action: 'add_tag', tag })
      setBatchTagInput('')
      setCheckedMediaIds(new Set())
      onChanged()
      void loadData()
      onNotify('ok', `已为 ${ids.length} 个素材添加标签 #${tag}`)
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const handleBatchTrash = async (ids: string[]) => {
    if (ids.length === 0) return
    try {
      await batchTriageMedia({ asset_ids: ids, action: 'trash' })
      setCheckedMediaIds(new Set())
      onChanged()
      void loadData()
      onNotify('ok', `已移入回收站 ${ids.length} 项`)
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const headerTitle =
    mode === 'inbox' ? '待整理收件箱' : mode === 'starred' ? '全局收藏夹' : '全局标签浏览器'
  const headerDesc =
    mode === 'inbox'
      ? '集中快速清理刚导入的媒体素材，以及需要人工复核的知识文档'
      : mode === 'starred'
        ? '跨文档与媒体素材的所有星标收藏项目'
        : '通过多标签与 AND / OR 组合跨文档和素材筛选知识'

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-background">
      {/* Top Header */}
      <div className="shrink-0 border-b border-border bg-panel/40 px-6 py-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <div className="flex items-center gap-2">
              {mode === 'inbox' && <Inbox className="size-4 text-amber-500" />}
              {mode === 'starred' && <Star className="size-4 fill-amber-400 text-amber-400" />}
              {mode === 'tags' && <Tag className="size-4 text-[var(--brand-bright)]" />}
              <h1 className="text-lg font-semibold text-foreground">{headerTitle}</h1>
              <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] text-muted-foreground">
                文档 {docs.length} · 素材 {assets.length}
              </span>
            </div>
            <p className="mt-0.5 text-xs text-muted-foreground">{headerDesc}</p>
          </div>

          <div className="inline-flex rounded-lg border border-border bg-background p-0.5 text-xs">
            {(
              [
                ['all', `全部 (${docs.length + assets.length})`],
                ['docs', `文档 (${docs.length})`],
                ['media', `素材 (${assets.length})`],
              ] as const
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                onClick={() => setAssetKindTab(id)}
                className={`rounded-md px-2.5 py-1 transition ${
                  assetKindTab === id
                    ? 'bg-muted font-medium text-foreground'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                {label}
              </button>
            ))}
          </div>
        </div>

        {/* Multi-Tag Bar when in Tags mode */}
        {mode === 'tags' && (
          <div className="mt-3.5 space-y-2">
            <div className="flex flex-wrap items-center gap-2 text-xs">
              <div className="inline-flex rounded-lg border border-border bg-background p-0.5 text-[11px]">
                <button
                  type="button"
                  onClick={() =>
                    onNavigate({ kind: 'tags', selectedTags, mode: 'and' })
                  }
                  className={`rounded px-2 py-0.5 ${
                    tagMode === 'and'
                      ? 'bg-primary font-medium text-primary-foreground'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  同时包含 AND
                </button>
                <button
                  type="button"
                  onClick={() =>
                    onNavigate({ kind: 'tags', selectedTags, mode: 'or' })
                  }
                  className={`rounded px-2 py-0.5 ${
                    tagMode === 'or'
                      ? 'bg-primary font-medium text-primary-foreground'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  任一包含 OR
                </button>
              </div>
              {selectedTags.length > 0 && (
                <button
                  type="button"
                  onClick={() => onNavigate({ kind: 'tags', selectedTags: [], mode: tagMode })}
                  className="text-[11px] text-muted-foreground underline hover:text-foreground"
                >
                  清空已选 ({selectedTags.length})
                </button>
              )}
            </div>

            <div className="flex flex-wrap gap-1.5">
              {unifiedTags.map((t) => {
                const active = selectedTags.some(
                  (s) => s.toLowerCase() === t.tag.toLowerCase(),
                )
                return (
                  <button
                    key={t.tag}
                    type="button"
                    onClick={() => toggleTagSelection(t.tag)}
                    className={`inline-flex items-center gap-1 rounded-full border px-2.5 py-0.5 text-xs transition ${
                      active
                        ? 'border-[var(--brand)] bg-[var(--brand)]/15 font-medium text-[var(--brand-bright)]'
                        : 'border-border bg-background text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <Hash className="size-3" />
                    <span>{t.tag}</span>
                    <span className="text-[10px] opacity-65">
                      {t.doc_count}文/{t.media_count}图
                    </span>
                  </button>
                )
              })}
            </div>
          </div>
        )}

        {/* Inbox Bulk Bar */}
        {mode === 'inbox' && checkedMediaIds.size > 0 && (
          <div className="mt-3 flex flex-wrap items-center gap-2 rounded-xl border border-[var(--brand)]/40 bg-[var(--brand)]/10 px-3 py-2 text-xs">
            <span className="font-medium text-foreground">已选 {checkedMediaIds.size} 个素材</span>
            {organizedLibId && (
              <button
                type="button"
                onClick={() => void handleOrganizeMedia(Array.from(checkedMediaIds))}
                className="rounded-md bg-[var(--brand)] px-2.5 py-1 font-medium text-white hover:opacity-90"
              >
                标为已整理
              </button>
            )}
            <div className="flex items-center gap-1">
              <input
                value={batchTagInput}
                onChange={(e) => setBatchTagInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') void handleBatchAddTag()
                }}
                placeholder="输入标签后回车..."
                className="h-7 w-32 rounded-md border border-border bg-background px-2 text-xs outline-none"
              />
              <button
                type="button"
                onClick={() => void handleBatchAddTag()}
                className="rounded-md border border-border bg-background px-2 py-1 hover:bg-muted"
              >
                批量打标
              </button>
            </div>
            <button
              type="button"
              onClick={() => void handleBatchTrash(Array.from(checkedMediaIds))}
              className="ml-auto inline-flex items-center gap-1 rounded-md bg-destructive px-2.5 py-1 text-white"
            >
              <Trash2 className="size-3" />
              <span>移入回收站</span>
            </button>
          </div>
        )}
      </div>

      {/* Results Content */}
      <div className="flex-1 space-y-7 overflow-y-auto px-6 py-5">
        {loading ? (
          <div className="py-16 text-center text-xs text-muted-foreground">加载中...</div>
        ) : docs.length === 0 && assets.length === 0 ? (
          <div className="flex h-64 flex-col items-center justify-center rounded-2xl border border-dashed border-border text-center">
            <p className="text-sm font-medium text-foreground">
              {mode === 'inbox' ? '收件箱已清空，干得漂亮' : '暂无匹配的资料项目'}
            </p>
            <p className="mt-1 text-xs text-muted-foreground">
              {mode === 'tags' ? '尝试切换 OR 模式或选择其他标签' : '新的文档或上传素材会自动出现在这里'}
            </p>
          </div>
        ) : (
          <>
            {(assetKindTab === 'all' || assetKindTab === 'docs') && docs.length > 0 && (
              <section>
                <h2 className="mb-3 text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                  {mode === 'inbox' ? `待复核文档 (${docs.length})` : `匹配文档 (${docs.length})`}
                </h2>
                <div className="grid grid-cols-1 gap-3 md:grid-cols-2 xl:grid-cols-3">
                  {docs.map((doc) => (
                    <div
                      key={doc.id}
                      onClick={() =>
                        onNavigate({ kind: 'doc', docId: doc.id, collectionId: doc.collection_id })
                      }
                      className="flex cursor-pointer flex-col justify-between rounded-xl border border-border bg-card p-3.5 transition hover:border-foreground/30"
                    >
                      <div>
                        <div className="flex items-start justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-1.5">
                            <FileText className="size-4 shrink-0 text-[var(--brand-bright)]" />
                            <span className="truncate text-[13.5px] font-semibold text-foreground">
                              {doc.title}
                            </span>
                          </div>
                          {mode === 'inbox' ? (
                            <button
                              type="button"
                              onClick={async (e) => {
                                e.stopPropagation()
                                await markDocumentReviewed(doc.id)
                                onChanged()
                                void loadData()
                                onNotify('ok', `已确认文档「${doc.title}」`)
                              }}
                              className="inline-flex shrink-0 items-center gap-1 rounded-md bg-emerald-500/15 px-2 py-0.5 text-[11px] font-medium text-emerald-600 hover:bg-emerald-500/25 dark:text-emerald-400"
                            >
                              <CheckCircle2 className="size-3" />
                              <span>标记已复核</span>
                            </button>
                          ) : (
                            <button
                              type="button"
                              onClick={async (e) => {
                                e.stopPropagation()
                                await patchDocumentMeta(doc.id, { starred: !doc.starred })
                                onChanged()
                                void loadData()
                              }}
                              className="rounded p-1 hover:bg-muted"
                            >
                              <Star
                                className={`size-3.5 ${
                                  doc.starred ? 'fill-amber-400 text-amber-400' : 'text-muted-foreground'
                                }`}
                              />
                            </button>
                          )}
                        </div>
                        <p className="mt-1 line-clamp-2 text-xs text-muted-foreground">
                          {doc.l0_abstract || doc.source_path}
                        </p>
                      </div>
                      <div className="mt-2.5 flex flex-wrap items-center justify-between gap-1 text-[11px] text-muted-foreground">
                        <span>{colNameMap.get(doc.collection_id) ?? doc.collection_id}</span>
                        <div className="flex flex-wrap gap-1">
                          {doc.tags.map((t) => (
                            <span key={t} className="rounded-full bg-panel px-1.5 py-0.5 text-[10px]">
                              #{t}
                            </span>
                          ))}
                        </div>
                      </div>
                    </div>
                  ))}
                </div>
              </section>
            )}

            {(assetKindTab === 'all' || assetKindTab === 'media') && assets.length > 0 && (
              <section>
                <div className="mb-3 flex items-center justify-between">
                  <h2 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                    {mode === 'inbox' ? `待整理素材 (${assets.length})` : `匹配素材 (${assets.length})`}
                  </h2>
                  {mode === 'inbox' && (
                    <button
                      type="button"
                      onClick={() =>
                        onNavigate({ kind: 'media', triageStatus: 'inbox' })
                      }
                      className="text-xs text-[var(--brand-bright)] hover:underline"
                    >
                      在素材库详细整理 →
                    </button>
                  )}
                </div>

                <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-6">
                  {assets.map((asset) => {
                    const checked = checkedMediaIds.has(asset.id)
                    return (
                      <div
                        key={asset.id}
                        onClick={() => {
                          if (mode === 'inbox') {
                            setCheckedMediaIds((prev) => {
                              const next = new Set(prev)
                              if (next.has(asset.id)) next.delete(asset.id)
                              else next.add(asset.id)
                              return next
                            })
                          } else {
                            onNavigate({ kind: 'media', triageStatus: 'active' })
                          }
                        }}
                        className={`group relative cursor-pointer overflow-hidden rounded-xl border bg-card transition ${
                          checked
                            ? 'border-[var(--brand)] ring-2 ring-[var(--brand)]/30'
                            : 'border-border hover:border-foreground/30'
                        }`}
                      >
                        <div className="relative aspect-square bg-panel">
                          {asset.thumb_url ? (
                            <img
                              src={mediaUrl(asset.thumb_url)}
                              alt={asset.title || asset.filename}
                              className="size-full object-cover"
                            />
                          ) : (
                            <div className="flex size-full flex-col items-center justify-center p-2 text-center text-[11px] text-muted-foreground">
                              {asset.media_kind === 'video' ? (
                                <Film className="mb-1 size-6 opacity-60" />
                              ) : (
                                <ImageIcon className="mb-1 size-6 opacity-60" />
                              )}
                              <span className="line-clamp-2">{asset.filename}</span>
                            </div>
                          )}

                          {mode === 'inbox' && (
                            <div
                              className={`absolute left-2 top-2 flex size-5 items-center justify-center rounded border ${
                                checked
                                  ? 'border-[var(--brand)] bg-[var(--brand)] text-white'
                                  : 'border-white/80 bg-black/35'
                              }`}
                            >
                              {checked && <Check className="size-3.5" />}
                            </div>
                          )}

                          {mode === 'starred' && (
                            <button
                              type="button"
                              onClick={async (e) => {
                                e.stopPropagation()
                                await updateMediaAsset(asset.id, { starred: !asset.starred })
                                onChanged()
                                void loadData()
                              }}
                              className="absolute right-2 top-2 rounded-full bg-black/45 p-1 text-white"
                            >
                              <Star className="size-3.5 fill-amber-400 text-amber-400" />
                            </button>
                          )}
                        </div>
                        <div className="p-2">
                          <div className="truncate text-[11.5px] font-medium text-foreground">
                            {asset.title || asset.filename}
                          </div>
                          {asset.tags.length > 0 && (
                            <div className="mt-1 flex flex-wrap gap-1">
                              {asset.tags.slice(0, 3).map((t) => (
                                <span
                                  key={t}
                                  className="rounded bg-panel px-1.5 py-0.2 text-[10px] text-muted-foreground"
                                >
                                  #{t}
                                </span>
                              ))}
                            </div>
                          )}
                        </div>
                      </div>
                    )
                  })}
                </div>
              </section>
            )}
          </>
        )}
      </div>
    </div>
  )
}
