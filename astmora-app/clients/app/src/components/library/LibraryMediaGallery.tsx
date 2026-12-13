import {
  Check,
  CheckSquare,
  Copy,
  Download,
  ExternalLink,
  Eye,
  EyeOff,
  FilePlus2,
  Film,
  FolderOpen,
  Hash,
  Image as ImageIcon,
  Maximize2,
  PanelRightClose,
  PanelRightOpen,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  Sparkles,
  Star,
  Trash2,
  Upload,
  X,
} from 'lucide-react'
import { Link } from '@tanstack/react-router'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import {
  analyzeMediaAsset,
  batchTriageMedia,
  convertMediaToNote,
  createMediaAlbum,
  fetchMediaAssets,
  formatBytes,
  formatDurationMs,
  mediaUrl,
  searchMediaHybrid,
  updateAlbumItems,
  updateMediaAsset,
  uploadMediaFiles,
  type KbCollection,
  type MediaAlbum,
  type MediaAsset,
  type MediaLibrary,
  type MediaSearchHit,
  type MediaVaultSummary,
  type UnifiedTagStat,
} from './api'
import type { LibrarySection } from './LibrarySidebar'

type Props = {
  vault: MediaVaultSummary | null
  collections: KbCollection[]
  unifiedTags: UnifiedTagStat[]
  libraryId?: string
  albumId?: string
  initialTriageStatus?: 'active' | 'inbox' | 'organized' | 'trashed'
  refreshKey: number
  onNavigate: (section: LibrarySection) => void
  onNotify: (tone: 'ok' | 'err', text: string) => void
  onChanged: () => void
}

export function LibraryMediaGallery({
  vault,
  collections,
  unifiedTags,
  libraryId,
  albumId,
  initialTriageStatus = 'active',
  refreshKey,
  onNavigate,
  onNotify,
  onChanged,
}: Props) {
  const [assets, setAssets] = useState<MediaAsset[]>([])
  const [semanticHits, setSemanticHits] = useState<MediaSearchHit[]>([])
  const [loading, setLoading] = useState(false)
  const [cardSize, setCardSize] = useState<'sm' | 'lg'>('sm')
  const [starredOnly, setStarredOnly] = useState(false)
  const [mediaKind, setMediaKind] = useState<'all' | 'image' | 'video' | 'audio' | 'document'>('all')
  const [triageStatus, setTriageStatus] = useState<'active' | 'inbox' | 'organized' | 'trashed'>(
    initialTriageStatus,
  )
  const [sort, setSort] = useState<'newest' | 'oldest' | 'size_desc' | 'name_asc'>('newest')
  const [selectedTags, setSelectedTags] = useState<string[]>([])
  const [tagMode, setTagMode] = useState<'and' | 'or'>('and')
  const [searchMode, setSearchMode] = useState<'keyword' | 'semantic'>('keyword')
  const [searchQuery, setSearchQuery] = useState('')

  const [batchMode, setBatchMode] = useState(false)
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set())
  const [batchTagInput, setBatchTagInput] = useState('')
  const [batchAlbumId, setBatchAlbumId] = useState('')

  const [activeAssetId, setActiveAssetId] = useState<string | null>(null)
  const [showInspector, setShowInspector] = useState(true)
  const [inspectorTitle, setInspectorTitle] = useState('')
  const [newTagInput, setNewTagInput] = useState('')
  const [lightboxAsset, setLightboxAsset] = useState<MediaAsset | null>(null)
  const [analyzingId, setAnalyzingId] = useState<string | null>(null)
  const [convertingId, setConvertingId] = useState<string | null>(null)
  const [creatingAlbum, setCreatingAlbum] = useState(false)
  const [newAlbumName, setNewAlbumName] = useState('')
  const uploadInputRef = useRef<HTMLInputElement | null>(null)

  useEffect(() => {
    setTriageStatus(initialTriageStatus)
  }, [initialTriageStatus])

  const currentLib: MediaLibrary | undefined = useMemo(
    () => vault?.libraries.find((l) => l.id === libraryId),
    [vault, libraryId],
  )
  const currentAlbum: MediaAlbum | undefined = useMemo(
    () => vault?.albums.find((a) => a.id === albumId),
    [vault, albumId],
  )
  const organizedTargetLibId = useMemo(
    () =>
      vault?.libraries.find((l) => l.space === 'personal' && !l.id.includes('inbox'))?.id ??
      vault?.libraries.find((l) => l.space !== 'inbox')?.id ??
      vault?.libraries[0]?.id,
    [vault],
  )

  const mediaTagPool = useMemo(
    () => unifiedTags.filter((t) => t.media_count > 0 || selectedTags.includes(t.tag)),
    [unifiedTags, selectedTags],
  )

  const activeAsset = useMemo(
    () => assets.find((a) => a.id === activeAssetId) ?? null,
    [assets, activeAssetId],
  )

  useEffect(() => {
    setInspectorTitle(activeAsset ? activeAsset.title || activeAsset.filename : '')
  }, [activeAsset])

  const loadAssets = useCallback(async () => {
    setLoading(true)
    try {
      if (searchMode === 'semantic' && searchQuery.trim()) {
        const hits = await searchMediaHybrid(searchQuery.trim(), 40)
        setSemanticHits(hits)
        setAssets(hits.map((h) => h.asset))
      } else {
        setSemanticHits([])
        const list = await fetchMediaAssets({
          library_id: libraryId,
          album_id: albumId,
          media_kind: mediaKind,
          triage_status: triageStatus,
          starred: starredOnly ? true : undefined,
          tags: selectedTags,
          tag_mode: tagMode,
          query: searchQuery.trim() || undefined,
          sort,
          limit: 200,
        })
        setAssets(list)
      }
    } catch (e) {
      onNotify('err', `加载媒体列表失败：${(e as Error).message}`)
    } finally {
      setLoading(false)
    }
  }, [
    libraryId,
    albumId,
    mediaKind,
    triageStatus,
    starredOnly,
    selectedTags,
    tagMode,
    searchMode,
    searchQuery,
    sort,
    onNotify,
  ])

  useEffect(() => {
    void loadAssets()
  }, [loadAssets, refreshKey])

  const semanticScoreMap = useMemo(
    () => new Map(semanticHits.map((h) => [h.asset.id, h])),
    [semanticHits],
  )

  const replaceAssetLocal = (updated: MediaAsset) => {
    setAssets((prev) => prev.map((a) => (a.id === updated.id ? updated : a)))
    if (lightboxAsset?.id === updated.id) setLightboxAsset(updated)
  }

  const handleUpload = async (files: FileList) => {
    try {
      const res = await uploadMediaFiles(files, { libraryId, albumId })
      onNotify('ok', `已上传 ${res.count} 个文件`)
      onChanged()
      void loadAssets()
    } catch (e) {
      onNotify('err', `上传失败：${(e as Error).message}`)
    }
  }

  const handleCopyMarkdown = async (asset: MediaAsset) => {
    const url = mediaUrl(asset.file_url)
    const md =
      asset.media_kind === 'video'
        ? `[${asset.title || asset.filename}](${url})`
        : `![${asset.title || asset.filename}](${url})`
    try {
      await navigator.clipboard.writeText(md)
      onNotify('ok', `已复制 Markdown 引用：${asset.filename}`)
    } catch {
      onNotify('err', '复制失败，请检查剪贴板权限')
    }
  }

  const handleToggleStar = async (asset: MediaAsset) => {
    try {
      const updated = await updateMediaAsset(asset.id, { starred: !asset.starred })
      replaceAssetLocal(updated)
      onChanged()
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const handleSaveTitle = async (asset: MediaAsset) => {
    const clean = inspectorTitle.trim()
    if (!clean || clean === (asset.title || asset.filename)) return
    try {
      const updated = await updateMediaAsset(asset.id, { title: clean })
      replaceAssetLocal(updated)
      onNotify('ok', '已更新标题')
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const handleAddTagToAsset = async (asset: MediaAsset) => {
    const raw = newTagInput.trim().replace(/^#+/, '').trim()
    if (!raw) return
    if (asset.tags.some((t) => t.toLowerCase() === raw.toLowerCase())) {
      setNewTagInput('')
      return
    }
    try {
      const updated = await updateMediaAsset(asset.id, { tags: [...asset.tags, raw] })
      setNewTagInput('')
      replaceAssetLocal(updated)
      onChanged()
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const handleRemoveTagFromAsset = async (asset: MediaAsset, tag: string) => {
    try {
      const next = asset.tags.filter((t) => t !== tag)
      const updated = await updateMediaAsset(asset.id, { tags: next })
      replaceAssetLocal(updated)
      onChanged()
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const handleToggleAlbum = async (asset: MediaAsset, targetAlbumId: string) => {
    const inAlbum = asset.album_ids.includes(targetAlbumId)
    try {
      await updateAlbumItems(targetAlbumId, [asset.id], inAlbum ? 'remove' : 'add')
      const nextAlbumIds = inAlbum
        ? asset.album_ids.filter((id) => id !== targetAlbumId)
        : [...asset.album_ids, targetAlbumId]
      replaceAssetLocal({ ...asset, album_ids: nextAlbumIds })
      onChanged()
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const handleToggleAgentVisible = async (asset: MediaAsset) => {
    try {
      const updated = await updateMediaAsset(asset.id, {
        agent_visible_override: !asset.effective_agent_visible,
      })
      replaceAssetLocal(updated)
      onNotify(
        'ok',
        updated.effective_agent_visible ? '已允许 Agent 检索该素材' : '已设为仅个人私密',
      )
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const handleConvertToNote = async (asset: MediaAsset) => {
    setConvertingId(asset.id)
    try {
      const doc = await convertMediaToNote(
        asset.id,
        collections[0]?.id ?? 'default',
        asset.title || asset.filename,
      )
      onChanged()
      void loadAssets()
      onNotify('ok', `已生成知识文档「${doc.title}」`)
      onNavigate({ kind: 'doc', docId: doc.id, collectionId: doc.collection_id })
    } catch (e) {
      onNotify('err', `转换失败：${(e as Error).message}`)
    } finally {
      setConvertingId(null)
    }
  }

  const handleAnalyze = async (asset: MediaAsset) => {
    setAnalyzingId(asset.id)
    try {
      const res = await analyzeMediaAsset(asset.id, 'auto')
      replaceAssetLocal(res.asset)
      onChanged()
      onNotify('ok', '已完成 OCR / 语义摘要索引')
    } catch (e) {
      onNotify('err', `分析失败：${(e as Error).message}`)
    } finally {
      setAnalyzingId(null)
    }
  }

  const handleSingleTrashOrRestore = async (asset: MediaAsset) => {
    try {
      const action = asset.triage_status === 'trashed' ? 'restore' : 'trash'
      await batchTriageMedia({ asset_ids: [asset.id], action })
      setAssets((prev) => prev.filter((a) => a.id !== asset.id))
      if (activeAssetId === asset.id) setActiveAssetId(null)
      if (lightboxAsset?.id === asset.id) setLightboxAsset(null)
      onChanged()
      onNotify('ok', action === 'restore' ? `已还原：${asset.filename}` : `已移入回收站：${asset.filename}`)
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const runBatchAction = async (
    action: 'organize' | 'trash' | 'restore' | 'purge' | 'star' | 'unstar' | 'add_album' | 'add_tag',
  ) => {
    const ids = Array.from(selectedIds)
    if (ids.length === 0) return
    if (action === 'purge' && !window.confirm(`确认彻底永久删除选中的 ${ids.length} 个文件？此操作不可撤销。`)) {
      return
    }
    try {
      await batchTriageMedia({
        asset_ids: ids,
        action,
        target_library_id: action === 'organize' ? organizedTargetLibId : undefined,
        album_id: action === 'add_album' ? batchAlbumId : undefined,
        tag: action === 'add_tag' ? batchTagInput.trim() : undefined,
      })
      setBatchTagInput('')
      setSelectedIds(new Set())
      setBatchMode(false)
      onChanged()
      void loadAssets()
      onNotify('ok', `已对 ${ids.length} 项执行批量操作`)
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const handleQuickCreateAlbum = async (assetToAttach?: MediaAsset) => {
    const name = newAlbumName.trim()
    if (!name) return
    try {
      const alb = await createMediaAlbum(name, 'personal', '')
      if (assetToAttach) {
        await updateAlbumItems(alb.id, [assetToAttach.id], 'add')
        replaceAssetLocal({
          ...assetToAttach,
          album_ids: [...assetToAttach.album_ids, alb.id],
        })
      }
      setNewAlbumName('')
      setCreatingAlbum(false)
      onChanged()
      onNotify('ok', `已创建相册「${alb.name}」`)
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const toggleFilterTag = (tag: string) => {
    setSelectedTags((prev) =>
      prev.some((t) => t.toLowerCase() === tag.toLowerCase())
        ? prev.filter((t) => t.toLowerCase() !== tag.toLowerCase())
        : [...prev, tag],
    )
  }

  const totalBytes = useMemo(
    () => assets.reduce((sum, a) => sum + (a.size_bytes || 0), 0),
    [assets],
  )

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-background">
      {/* Eagle-Style Multi-Faceted Filter Bar */}
      <div className="shrink-0 border-b border-border bg-panel/40 px-5 py-3">
        <div className="flex flex-wrap items-center justify-between gap-2.5">
          <div className="flex flex-wrap items-center gap-2">
            <h1 className="text-base font-semibold text-foreground">
              {currentAlbum
                ? `相册 · ${currentAlbum.name}`
                : triageStatus === 'trashed'
                  ? '素材回收站'
                  : currentLib?.name ?? '全部媒体素材'}
            </h1>
            <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] text-muted-foreground">
              {assets.length} 项 · {formatBytes(totalBytes)}
            </span>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <div className="flex h-8 items-center rounded-lg border border-border bg-background px-2.5 text-xs">
              <Search className="mr-1.5 size-3.5 text-muted-foreground" />
              <input
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder={searchMode === 'semantic' ? 'AI 语义搜图...' : '文件名 / OCR / 标签...'}
                className="w-40 bg-transparent text-foreground outline-none placeholder:text-muted-foreground sm:w-48"
              />
              {searchQuery && (
                <button
                  type="button"
                  onClick={() => setSearchQuery('')}
                  className="mr-1 text-muted-foreground hover:text-foreground"
                >
                  <X className="size-3.5" />
                </button>
              )}
              <div className="ml-1 flex rounded bg-panel p-0.5 text-[10.5px]">
                <button
                  type="button"
                  onClick={() => setSearchMode('keyword')}
                  className={`rounded px-1.5 py-0.5 ${
                    searchMode === 'keyword'
                      ? 'bg-background font-medium text-foreground shadow-2xs'
                      : 'text-muted-foreground'
                  }`}
                >
                  关键词
                </button>
                <button
                  type="button"
                  onClick={() => setSearchMode('semantic')}
                  className={`inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 ${
                    searchMode === 'semantic'
                      ? 'bg-[var(--brand)]/15 font-medium text-[var(--brand-bright)]'
                      : 'text-muted-foreground'
                  }`}
                >
                  <Sparkles className="size-3" />
                  <span>AI</span>
                </button>
              </div>
            </div>

            <button
              type="button"
              onClick={() => setShowInspector((v) => !v)}
              title="切换右侧属性检查器"
              className={`inline-flex size-8 items-center justify-center rounded-lg border transition ${
                showInspector
                  ? 'border-[var(--brand)]/40 bg-[var(--brand)]/10 text-[var(--brand-bright)]'
                  : 'border-border bg-background text-muted-foreground hover:text-foreground'
              }`}
            >
              {showInspector ? (
                <PanelRightClose className="size-4" />
              ) : (
                <PanelRightOpen className="size-4" />
              )}
            </button>

            <input
              ref={uploadInputRef}
              type="file"
              multiple
              accept="image/*,video/*,audio/*,.pdf"
              className="hidden"
              onChange={(e) => {
                if (e.target.files && e.target.files.length > 0) {
                  void handleUpload(e.target.files)
                  e.target.value = ''
                }
              }}
            />
            <button
              type="button"
              onClick={() => uploadInputRef.current?.click()}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--brand)] px-3 text-xs font-medium text-white transition hover:opacity-90"
            >
              <Upload className="size-3.5" />
              <span>上传</span>
            </button>
          </div>
        </div>

        {/* Faceted Filters Row */}
        {searchMode === 'keyword' && (
          <div className="mt-2.5 flex flex-wrap items-center gap-2 text-xs">
            <select
              value={triageStatus}
              onChange={(e) => setTriageStatus(e.target.value as typeof triageStatus)}
              className="h-7 rounded-lg border border-border bg-background px-2 text-xs text-foreground outline-none"
            >
              <option value="active">全部有效素材</option>
              <option value="inbox">待整理 (Inbox)</option>
              <option value="organized">已整理</option>
              <option value="trashed">回收站</option>
            </select>

            <select
              value={mediaKind}
              onChange={(e) => setMediaKind(e.target.value as typeof mediaKind)}
              className="h-7 rounded-lg border border-border bg-background px-2 text-xs text-foreground outline-none"
            >
              <option value="all">全部格式</option>
              <option value="image">图片</option>
              <option value="video">视频</option>
              <option value="audio">音频</option>
              <option value="document">文档 PDF</option>
            </select>

            <select
              value={sort}
              onChange={(e) => setSort(e.target.value as typeof sort)}
              className="h-7 rounded-lg border border-border bg-background px-2 text-xs text-foreground outline-none"
            >
              <option value="newest">最新拍摄/上传</option>
              <option value="oldest">最早优先</option>
              <option value="size_desc">文件大小降序</option>
              <option value="name_asc">名称 A-Z</option>
            </select>

            <button
              type="button"
              onClick={() => setStarredOnly((v) => !v)}
              className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2 transition ${
                starredOnly
                  ? 'border-amber-500/40 bg-amber-500/10 text-amber-600 dark:text-amber-400'
                  : 'border-border bg-background text-muted-foreground hover:text-foreground'
              }`}
            >
              <Star className={`size-3.5 ${starredOnly ? 'fill-amber-400 text-amber-400' : ''}`} />
              <span>收藏</span>
            </button>

            <div className="inline-flex h-7 overflow-hidden rounded-lg border border-border bg-background p-0.5">
              <button
                type="button"
                onClick={() => setCardSize('sm')}
                className={`rounded px-2 text-[11px] ${
                  cardSize === 'sm' ? 'bg-muted font-medium text-foreground' : 'text-muted-foreground'
                }`}
              >
                紧凑
              </button>
              <button
                type="button"
                onClick={() => setCardSize('lg')}
                className={`rounded px-2 text-[11px] ${
                  cardSize === 'lg' ? 'bg-muted font-medium text-foreground' : 'text-muted-foreground'
                }`}
              >
                大图
              </button>
            </div>

            <button
              type="button"
              onClick={() => {
                setBatchMode((v) => !v)
                setSelectedIds(new Set())
              }}
              className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 transition ${
                batchMode
                  ? 'border-[var(--brand)] bg-[var(--brand)]/15 font-medium text-[var(--brand-bright)]'
                  : 'border-border bg-background text-foreground hover:bg-muted'
              }`}
            >
              <CheckSquare className="size-3.5" />
              <span>批量</span>
            </button>

            <button
              type="button"
              onClick={() => void loadAssets()}
              className="ml-auto inline-flex h-7 items-center gap-1 rounded-lg border border-border bg-background px-2 text-muted-foreground hover:text-foreground"
            >
              <RefreshCw className={`size-3 ${loading ? 'animate-spin' : ''}`} />
              <span>刷新</span>
            </button>
          </div>
        )}

        {/* Multi-Tag Chip Filter Row */}
        {searchMode === 'keyword' && mediaTagPool.length > 0 && (
          <div className="mt-2 flex flex-wrap items-center gap-1.5 text-xs">
            <span className="text-[11px] text-muted-foreground">标签:</span>
            {selectedTags.length > 1 && (
              <div className="inline-flex rounded border border-border bg-background p-0.5 text-[10.5px]">
                <button
                  type="button"
                  onClick={() => setTagMode('and')}
                  className={`rounded px-1.5 ${
                    tagMode === 'and' ? 'bg-primary text-primary-foreground' : 'text-muted-foreground'
                  }`}
                >
                  AND
                </button>
                <button
                  type="button"
                  onClick={() => setTagMode('or')}
                  className={`rounded px-1.5 ${
                    tagMode === 'or' ? 'bg-primary text-primary-foreground' : 'text-muted-foreground'
                  }`}
                >
                  OR
                </button>
              </div>
            )}
            {mediaTagPool.slice(0, 18).map((t) => {
              const active = selectedTags.some((s) => s.toLowerCase() === t.tag.toLowerCase())
              return (
                <button
                  key={t.tag}
                  type="button"
                  onClick={() => toggleFilterTag(t.tag)}
                  className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] transition ${
                    active
                      ? 'border-[var(--brand)] bg-[var(--brand)]/15 font-medium text-[var(--brand-bright)]'
                      : 'border-border bg-background text-muted-foreground hover:text-foreground'
                  }`}
                >
                  <Hash className="size-2.5" />
                  <span>{t.tag}</span>
                  <span className="opacity-65">{t.media_count}</span>
                </button>
              )
            })}
            {selectedTags.length > 0 && (
              <button
                type="button"
                onClick={() => setSelectedTags([])}
                className="text-[11px] text-muted-foreground underline hover:text-foreground"
              >
                清空
              </button>
            )}
          </div>
        )}

        {/* Batch Action Bar */}
        {batchMode && selectedIds.size > 0 && (
          <div className="mt-2.5 flex flex-wrap items-center gap-2 rounded-xl border border-[var(--brand)]/40 bg-[var(--brand)]/10 px-3 py-2 text-xs">
            <span className="font-medium text-foreground">已选 {selectedIds.size} 项</span>

            <div className="flex items-center gap-1">
              <input
                value={batchTagInput}
                onChange={(e) => setBatchTagInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && batchTagInput.trim()) void runBatchAction('add_tag')
                }}
                placeholder="新增标签..."
                className="h-7 w-28 rounded border border-border bg-background px-2 text-xs outline-none"
              />
              <button
                type="button"
                disabled={!batchTagInput.trim()}
                onClick={() => void runBatchAction('add_tag')}
                className="h-7 rounded border border-border bg-background px-2 hover:bg-muted disabled:opacity-40"
              >
                打标
              </button>
            </div>

            {vault && vault.albums.length > 0 && (
              <div className="flex items-center gap-1">
                <select
                  value={batchAlbumId}
                  onChange={(e) => setBatchAlbumId(e.target.value)}
                  className="h-7 rounded-lg border border-border bg-background px-2 text-xs text-foreground outline-none"
                >
                  <option value="">选择相册...</option>
                  {vault.albums.map((a) => (
                    <option key={a.id} value={a.id}>
                      {a.name}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  disabled={!batchAlbumId}
                  onClick={() => void runBatchAction('add_album')}
                  className="h-7 rounded border border-border bg-background px-2 hover:bg-muted disabled:opacity-40"
                >
                  加入相册
                </button>
              </div>
            )}

            <button
              type="button"
              onClick={() => void runBatchAction('star')}
              className="h-7 rounded border border-border bg-background px-2 hover:bg-muted"
            >
              批量收藏
            </button>

            {triageStatus === 'inbox' && organizedTargetLibId && (
              <button
                type="button"
                onClick={() => void runBatchAction('organize')}
                className="h-7 rounded bg-[var(--brand)] px-2.5 font-medium text-white"
              >
                标为已整理
              </button>
            )}

            {triageStatus === 'trashed' ? (
              <div className="ml-auto flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => void runBatchAction('restore')}
                  className="h-7 rounded border border-border bg-background px-2.5 hover:bg-muted"
                >
                  还原
                </button>
                <button
                  type="button"
                  onClick={() => void runBatchAction('purge')}
                  className="h-7 rounded bg-destructive px-2.5 font-medium text-white"
                >
                  彻底删除
                </button>
              </div>
            ) : (
              <button
                type="button"
                onClick={() => void runBatchAction('trash')}
                className="ml-auto h-7 rounded bg-destructive px-2.5 font-medium text-white"
              >
                移入回收站
              </button>
            )}
          </div>
        )}
      </div>

      {/* Main Split: Left Gallery Grid + Right Eagle Inspector */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        <div className="flex-1 overflow-y-auto p-5">
          {assets.length === 0 ? (
            <div className="flex h-64 flex-col items-center justify-center rounded-2xl border border-dashed border-border text-center">
              <ImageIcon className="mb-2 size-8 text-muted-foreground/45" />
              <p className="text-sm font-medium text-foreground">暂无符合条件的媒体素材</p>
              <p className="mt-1 text-xs text-muted-foreground">
                点击右上角「上传」或将文件直接拖入左侧边栏
              </p>
            </div>
          ) : (
            <div
              className={`grid gap-3.5 ${
                cardSize === 'sm'
                  ? 'grid-cols-2 sm:grid-cols-3 md:grid-cols-4 xl:grid-cols-5'
                  : 'grid-cols-1 sm:grid-cols-2 lg:grid-cols-3'
              }`}
            >
              {assets.map((asset) => {
                const isChecked = selectedIds.has(asset.id)
                const isInspected = activeAssetId === asset.id
                const hit = semanticScoreMap.get(asset.id)
                return (
                  <div
                    key={asset.id}
                    onClick={() => {
                      if (batchMode) {
                        setSelectedIds((prev) => {
                          const next = new Set(prev)
                          if (next.has(asset.id)) next.delete(asset.id)
                          else next.add(asset.id)
                          return next
                        })
                      } else {
                        setActiveAssetId(asset.id)
                        setShowInspector(true)
                      }
                    }}
                    onDoubleClick={() => setLightboxAsset(asset)}
                    className={`group relative cursor-pointer overflow-hidden rounded-xl border bg-card transition ${
                      isChecked || isInspected
                        ? 'border-[var(--brand)] ring-2 ring-[var(--brand)]/35'
                        : 'border-border hover:border-foreground/30 hover:shadow-sm'
                    }`}
                  >
                    <div
                      className={`relative overflow-hidden bg-panel ${
                        cardSize === 'sm' ? 'aspect-[4/4]' : 'aspect-[4/3]'
                      }`}
                    >
                      {asset.thumb_url ? (
                        <img
                          src={mediaUrl(asset.thumb_url)}
                          alt={asset.title || asset.filename}
                          loading="lazy"
                          className="size-full object-cover transition duration-300 group-hover:scale-[1.03]"
                        />
                      ) : (
                        <div className="flex size-full flex-col items-center justify-center p-3 text-center text-xs text-muted-foreground">
                          {asset.media_kind === 'video' ? (
                            <Film className="mb-1 size-7 opacity-60" />
                          ) : (
                            <ImageIcon className="mb-1 size-7 opacity-60" />
                          )}
                          <span className="line-clamp-2 break-all">{asset.filename}</span>
                        </div>
                      )}

                      {asset.media_kind === 'video' && asset.duration_ms ? (
                        <span className="absolute right-2 top-2 rounded bg-black/70 px-1.5 py-0.5 font-mono text-[10px] text-white">
                          {formatDurationMs(asset.duration_ms)}
                        </span>
                      ) : null}

                      {hit && (
                        <span className="absolute left-2 top-2 rounded bg-black/70 px-1.5 py-0.5 font-mono text-[10px] text-emerald-300">
                          {hit.score.toFixed(2)}
                        </span>
                      )}

                      {batchMode && (
                        <div
                          className={`absolute left-2 top-2 flex size-5 items-center justify-center rounded border ${
                            isChecked
                              ? 'border-[var(--brand)] bg-[var(--brand)] text-white'
                              : 'border-white/75 bg-black/40'
                          }`}
                        >
                          {isChecked && <Check className="size-3.5" />}
                        </div>
                      )}

                      <div
                        onClick={(e) => e.stopPropagation()}
                        className="absolute inset-x-1.5 bottom-1.5 flex items-center justify-around rounded-lg bg-zinc-900/80 px-1.5 py-1 text-white opacity-0 backdrop-blur-xs transition group-hover:opacity-100"
                      >
                        <button
                          type="button"
                          title="大图预览"
                          onClick={() => setLightboxAsset(asset)}
                          className="rounded p-1 hover:bg-white/20"
                        >
                          <Maximize2 className="size-3.5" />
                        </button>
                        <button
                          type="button"
                          title="复制 Markdown 引用"
                          onClick={() => void handleCopyMarkdown(asset)}
                          className="rounded p-1 hover:bg-white/20"
                        >
                          <Copy className="size-3.5" />
                        </button>
                        <button
                          type="button"
                          title={asset.starred ? '取消收藏' : '收藏'}
                          onClick={() => void handleToggleStar(asset)}
                          className="rounded p-1 hover:bg-white/20"
                        >
                          <Star
                            className={`size-3.5 ${
                              asset.starred ? 'fill-amber-300 text-amber-300' : ''
                            }`}
                          />
                        </button>
                        <button
                          type="button"
                          title={asset.triage_status === 'trashed' ? '还原' : '移入回收站'}
                          onClick={() => void handleSingleTrashOrRestore(asset)}
                          className="rounded p-1 hover:bg-white/20"
                        >
                          {asset.triage_status === 'trashed' ? (
                            <RotateCcw className="size-3.5" />
                          ) : (
                            <Trash2 className="size-3.5" />
                          )}
                        </button>
                      </div>
                    </div>

                    <div className="p-2">
                      <div className="truncate text-[12px] font-medium text-foreground">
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
          )}
        </div>

        {/* Eagle-Style Right Inspector Panel */}
        {showInspector && (
          <aside className="hidden w-[300px] shrink-0 flex-col border-l border-border bg-panel/50 lg:flex">
            {!activeAsset ? (
              <div className="flex flex-1 flex-col items-center justify-center p-6 text-center text-xs text-muted-foreground">
                <ImageIcon className="mb-2 size-7 opacity-40" />
                <p>单击任意素材卡片查看详情、编辑标签与相册，或一键转为知识文档</p>
              </div>
            ) : (
              <div className="flex-1 space-y-4 overflow-y-auto p-4 text-xs">
                {/* Preview Head */}
                <div className="relative overflow-hidden rounded-xl border border-border bg-background">
                  {activeAsset.thumb_url ? (
                    <img
                      src={mediaUrl(activeAsset.thumb_url)}
                      alt={activeAsset.filename}
                      onClick={() => setLightboxAsset(activeAsset)}
                      className="max-h-44 w-full cursor-pointer object-contain"
                    />
                  ) : (
                    <div className="flex h-32 items-center justify-center text-muted-foreground">
                      {activeAsset.filename}
                    </div>
                  )}
                  <button
                    type="button"
                    onClick={() => setLightboxAsset(activeAsset)}
                    className="absolute right-2 bottom-2 rounded-md bg-black/60 p-1.5 text-white hover:bg-black/80"
                    title="全屏预览"
                  >
                    <Maximize2 className="size-3.5" />
                  </button>
                </div>

                {/* Quick Primary Actions */}
                <div className="grid grid-cols-2 gap-1.5">
                  <button
                    type="button"
                    disabled={convertingId === activeAsset.id}
                    onClick={() => void handleConvertToNote(activeAsset)}
                    className="inline-flex h-8 items-center justify-center gap-1 rounded-lg bg-[var(--brand)] px-2 text-xs font-medium text-white hover:opacity-90 disabled:opacity-50"
                  >
                    <FilePlus2 className="size-3.5" />
                    <span>{convertingId === activeAsset.id ? '生成中...' : '转为知识文档'}</span>
                  </button>
                  <button
                    type="button"
                    disabled={analyzingId === activeAsset.id}
                    onClick={() => void handleAnalyze(activeAsset)}
                    className="inline-flex h-8 items-center justify-center gap-1 rounded-lg border border-border bg-background px-2 text-xs text-foreground hover:bg-muted disabled:opacity-50"
                  >
                    <Sparkles className="size-3.5 text-[var(--brand-bright)]" />
                    <span>{analyzingId === activeAsset.id ? '分析中...' : 'AI 识别 / OCR'}</span>
                  </button>
                </div>

                {/* Title Editor */}
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-muted-foreground">
                    名称
                  </label>
                  <input
                    value={inspectorTitle}
                    onChange={(e) => setInspectorTitle(e.target.value)}
                    onBlur={() => void handleSaveTitle(activeAsset)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') void handleSaveTitle(activeAsset)
                    }}
                    className="w-full rounded-lg border border-border bg-background px-2.5 py-1.5 text-xs text-foreground outline-none focus:border-foreground/40"
                  />
                </div>

                {/* Tags Editor */}
                <div>
                  <label className="mb-1.5 block text-[11px] font-medium text-muted-foreground">
                    标签 ({activeAsset.tags.length})
                  </label>
                  <div className="mb-2 flex flex-wrap gap-1.5">
                    {activeAsset.tags.map((tag) => (
                      <span
                        key={tag}
                        className="inline-flex items-center gap-1 rounded-full border border-border bg-background px-2 py-0.5 text-[11px] text-foreground"
                      >
                        #{tag}
                        <button
                          type="button"
                          onClick={() => void handleRemoveTagFromAsset(activeAsset, tag)}
                          className="text-muted-foreground hover:text-destructive"
                        >
                          <X className="size-3" />
                        </button>
                      </span>
                    ))}
                  </div>
                  <div className="flex gap-1">
                    <input
                      value={newTagInput}
                      onChange={(e) => setNewTagInput(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter') {
                          e.preventDefault()
                          void handleAddTagToAsset(activeAsset)
                        }
                      }}
                      placeholder="输入标签后回车..."
                      className="flex-1 rounded-lg border border-border bg-background px-2.5 py-1 text-xs outline-none focus:border-foreground/40"
                    />
                    <button
                      type="button"
                      onClick={() => void handleAddTagToAsset(activeAsset)}
                      className="rounded-lg border border-border bg-background px-2 text-xs hover:bg-muted"
                    >
                      <Plus className="size-3.5" />
                    </button>
                  </div>
                </div>

                {/* Albums Checkboxes */}
                <div>
                  <div className="mb-1.5 flex items-center justify-between text-[11px] font-medium text-muted-foreground">
                    <span>所属相册</span>
                    <button
                      type="button"
                      onClick={() => setCreatingAlbum((v) => !v)}
                      className="text-[var(--brand-bright)] hover:underline"
                    >
                      + 新建
                    </button>
                  </div>
                  {creatingAlbum && (
                    <div className="mb-2 flex gap-1">
                      <input
                        value={newAlbumName}
                        onChange={(e) => setNewAlbumName(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter') void handleQuickCreateAlbum(activeAsset)
                        }}
                        placeholder="相册名..."
                        className="flex-1 rounded border border-border bg-background px-2 py-1 text-xs outline-none"
                      />
                      <button
                        type="button"
                        onClick={() => void handleQuickCreateAlbum(activeAsset)}
                        className="rounded bg-[var(--brand)] px-2 text-xs text-white"
                      >
                        建
                      </button>
                    </div>
                  )}
                  <div className="max-h-28 space-y-1 overflow-y-auto rounded-lg border border-border bg-background p-2">
                    {(vault?.albums ?? []).length === 0 ? (
                      <div className="text-[11px] text-muted-foreground">暂无相册</div>
                    ) : (
                      (vault?.albums ?? []).map((alb) => (
                        <label
                          key={alb.id}
                          className="flex cursor-pointer items-center gap-2 rounded px-1 py-0.5 hover:bg-muted/60"
                        >
                          <input
                            type="checkbox"
                            checked={activeAsset.album_ids.includes(alb.id)}
                            onChange={() => void handleToggleAlbum(activeAsset, alb.id)}
                          />
                          <span className="truncate text-xs text-foreground">{alb.name}</span>
                        </label>
                      ))
                    )}
                  </div>
                </div>

                {/* AI Caption / OCR */}
                {(activeAsset.caption || activeAsset.ocr_text) && (
                  <div className="space-y-1.5 rounded-lg border border-border bg-background p-2.5">
                    {activeAsset.caption && (
                      <div>
                        <div className="text-[10.5px] font-medium text-muted-foreground">AI 摘要</div>
                        <p className="mt-0.5 text-xs leading-relaxed text-foreground">
                          {activeAsset.caption}
                        </p>
                      </div>
                    )}
                    {activeAsset.ocr_text && (
                      <div>
                        <div className="text-[10.5px] font-medium text-muted-foreground">OCR 文本</div>
                        <p className="mt-0.5 line-clamp-4 font-mono text-[11px] text-muted-foreground">
                          {activeAsset.ocr_text}
                        </p>
                      </div>
                    )}
                  </div>
                )}

                {/* Linked Notes */}
                {activeAsset.linked_notes.length > 0 && (
                  <div>
                    <div className="mb-1 text-[11px] font-medium text-muted-foreground">
                      引用此素材的文档 ({activeAsset.linked_notes.length})
                    </div>
                    <div className="space-y-1">
                      {activeAsset.linked_notes.map((n) => (
                        <button
                          key={n.doc_id}
                          type="button"
                          onClick={() =>
                            onNavigate({
                              kind: 'doc',
                              docId: n.doc_id,
                              collectionId: n.collection_id,
                            })
                          }
                          className="flex w-full items-center justify-between rounded-lg border border-border bg-background px-2.5 py-1.5 text-left hover:border-foreground/30"
                        >
                          <span className="truncate text-foreground">{n.title}</span>
                          <ExternalLink className="size-3 shrink-0 text-muted-foreground" />
                        </button>
                      ))}
                    </div>
                  </div>
                )}

                {/* Metadata & Visibility */}
                <div className="space-y-1.5 rounded-lg border border-border bg-background p-2.5 text-[11px] text-muted-foreground">
                  <div className="flex justify-between">
                    <span>格式</span>
                    <span className="text-foreground">{activeAsset.mime_type}</span>
                  </div>
                  <div className="flex justify-between">
                    <span>大小</span>
                    <span className="text-foreground">{formatBytes(activeAsset.size_bytes)}</span>
                  </div>
                  {activeAsset.width && activeAsset.height && (
                    <div className="flex justify-between">
                      <span>尺寸</span>
                      <span className="text-foreground">
                        {activeAsset.width} × {activeAsset.height}
                      </span>
                    </div>
                  )}
                  <div className="flex justify-between">
                    <span>所属库</span>
                    <span className="text-foreground">{activeAsset.library_name}</span>
                  </div>
                  <button
                    type="button"
                    onClick={() => void handleToggleAgentVisible(activeAsset)}
                    className="mt-1 flex w-full items-center justify-between rounded border border-border px-2 py-1 text-foreground hover:bg-muted"
                  >
                    <span className="flex items-center gap-1.5">
                      {activeAsset.effective_agent_visible ? (
                        <Eye className="size-3.5 text-emerald-500" />
                      ) : (
                        <EyeOff className="size-3.5 text-muted-foreground" />
                      )}
                      <span>Agent 检索可见</span>
                    </span>
                    <span className="font-mono text-[10.5px]">
                      {activeAsset.effective_agent_visible ? '开启' : '私密'}
                    </span>
                  </button>
                </div>
              </div>
            )}
          </aside>
        )}
      </div>

      {/* Bottom Status Bar */}
      <footer className="flex h-8 shrink-0 items-center justify-between border-t border-border bg-panel px-4 text-[11px] text-muted-foreground">
        <div className="flex items-center gap-3 truncate">
          <span className="font-medium text-foreground">
            {currentAlbum?.name ?? currentLib?.name ?? '全部素材'}
          </span>
          <span>
            当前展示 {assets.length} 项 / {formatBytes(totalBytes)}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-3">
          <Link
            to="/files"
            search={{ path: 'vault/media', client: '' }}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-muted hover:text-foreground"
          >
            <FolderOpen className="size-3.5" />
            <span className="hidden sm:inline">在文件管理中打开</span>
          </Link>
          <span>
            媒体总计 {vault?.total_assets ?? assets.length} 项 /{' '}
            {formatBytes(vault?.total_bytes ?? totalBytes)}
          </span>
        </div>
      </footer>

      {/* Lightbox Modal */}
      {lightboxAsset && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 p-6 backdrop-blur-xs"
          onClick={() => setLightboxAsset(null)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="flex max-h-[88vh] w-full max-w-4xl flex-col overflow-hidden rounded-2xl border border-border bg-background shadow-2xl"
          >
            <div className="flex items-center justify-between border-b border-border px-4 py-2.5">
              <div className="min-w-0">
                <div className="truncate text-sm font-semibold text-foreground">
                  {lightboxAsset.title || lightboxAsset.filename}
                </div>
                <div className="text-[11px] text-muted-foreground">
                  {formatBytes(lightboxAsset.size_bytes)} · {lightboxAsset.mime_type}
                </div>
              </div>
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  disabled={analyzingId === lightboxAsset.id}
                  onClick={() => void handleAnalyze(lightboxAsset)}
                  className="inline-flex h-8 items-center gap-1 rounded-lg border border-border bg-panel px-2.5 text-xs text-foreground hover:bg-muted disabled:opacity-50"
                >
                  <Sparkles className="size-3.5 text-[var(--brand-bright)]" />
                  <span>{analyzingId === lightboxAsset.id ? '分析中...' : 'AI 识别摘要'}</span>
                </button>
                <button
                  type="button"
                  onClick={() => void handleCopyMarkdown(lightboxAsset)}
                  className="inline-flex h-8 items-center gap-1 rounded-lg bg-[var(--brand)] px-2.5 text-xs font-medium text-white"
                >
                  <Copy className="size-3.5" />
                  <span>复制 MD</span>
                </button>
                <a
                  href={mediaUrl(lightboxAsset.file_url)}
                  download={lightboxAsset.filename}
                  className="inline-flex size-8 items-center justify-center rounded-lg border border-border bg-panel text-foreground hover:bg-muted"
                  title="下载原文件"
                >
                  <Download className="size-3.5" />
                </a>
                <button
                  type="button"
                  onClick={() => setLightboxAsset(null)}
                  className="inline-flex size-8 items-center justify-center rounded-lg text-muted-foreground hover:bg-muted hover:text-foreground"
                >
                  <X className="size-4" />
                </button>
              </div>
            </div>
            <div className="flex min-h-0 flex-1 items-center justify-center overflow-auto bg-panel/60 p-4">
              {lightboxAsset.media_kind === 'video' ? (
                <video
                  src={mediaUrl(lightboxAsset.file_url)}
                  controls
                  className="max-h-[65vh] max-w-full rounded-lg"
                />
              ) : (
                <img
                  src={mediaUrl(lightboxAsset.file_url)}
                  alt={lightboxAsset.filename}
                  className="max-h-[65vh] max-w-full rounded-lg object-contain"
                />
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
