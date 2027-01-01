import { Select } from '@/components/ui/select'
import { X } from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'

import {
  api,
  createMediaAlbum,
  createVaultProject,
  deleteMediaAlbum,
  fetchDocuments,
  fetchExperiences,
  fetchUnifiedTags,
  fetchVaultTemplates,
  isBinaryMediaFilename,
  uploadKbFiles,
  uploadMediaFiles,
  type CoreMemoryRecord,
  type CoreMemoryStats,
  type EngineStats,
  type KbCollection,
  type KbDocument,
  type MediaAlbum,
  type MediaAsset,
  type MediaVaultSummary,
  type UnifiedTagStat,
  type VaultTemplateItem,
} from '@/components/library/api'
import { LibraryDocEditor } from '@/components/library/LibraryDocEditor'
import { LibraryDocsView } from '@/components/library/LibraryDocsView'
import { LibraryExperiencesView } from '@/components/library/LibraryExperiencesView'
import { LibraryHomeView } from '@/components/library/LibraryHomeView'
import { LibraryMaintenanceView } from '@/components/library/LibraryMaintenanceView'
import { LibraryMediaGallery } from '@/components/library/LibraryMediaGallery'
import { LibraryMemoryView } from '@/components/library/LibraryMemoryView'
import { LibrarySidebar, type LibrarySection } from '@/components/library/LibrarySidebar'
import { LibraryTagExplorerView } from '@/components/library/LibraryTagExplorerView'

export function LibraryScreen() {
  const [section, setSection] = useState<LibrarySection>({ kind: 'home' })
  const [collections, setCollections] = useState<KbCollection[]>([])
  const [documents, setDocuments] = useState<KbDocument[]>([])
  const [mediaVault, setMediaVault] = useState<MediaVaultSummary | null>(null)
  const [mediaAssets, setMediaAssets] = useState<MediaAsset[]>([])
  const [coreStats, setCoreStats] = useState<CoreMemoryStats | null>(null)
  const [engineStats, setEngineStats] = useState<EngineStats | null>(null)
  const [pinnedMemories, setPinnedMemories] = useState<CoreMemoryRecord[]>([])
  const [unifiedTags, setUnifiedTags] = useState<UnifiedTagStat[]>([])
  const [vaultTemplates, setVaultTemplates] = useState<VaultTemplateItem[]>([])
  const [experienceCount, setExperienceCount] = useState(0)
  const [embedderLabel, setEmbedderLabel] = useState('local')

  const [loading, setLoading] = useState(false)
  const [refreshKey, setRefreshKey] = useState(0)
  const [banner, setBanner] = useState<{ tone: 'ok' | 'err'; text: string } | null>(null)

  const [showCreateCol, setShowCreateCol] = useState(false)
  const [colName, setColName] = useState('')
  const [colDesc, setColDesc] = useState('')

  const [showCreateProject, setShowCreateProject] = useState(false)
  const [projSlug, setProjSlug] = useState('')
  const [projDesc, setProjDesc] = useState('')
  const [creatingProject, setCreatingProject] = useState(false)

  const [showCreateAlbum, setShowCreateAlbum] = useState(false)
  const [albumName, setAlbumName] = useState('')
  const [albumSpace, setAlbumSpace] = useState<'personal' | 'work'>('personal')

  const notify = useCallback((tone: 'ok' | 'err', text: string) => {
    setBanner({ tone, text })
  }, [])

  useEffect(() => {
    if (!banner) return
    const timer = window.setTimeout(() => setBanner(null), 4500)
    return () => window.clearTimeout(timer)
  }, [banner])

  const loadWorkspace = useCallback(async () => {
    setLoading(true)
    try {
      const [
        healthRes,
        colsRes,
        docsList,
        memItemsRes,
        mediaSummary,
        mediaList,
        tagsList,
        expList,
        tplList,
      ] = await Promise.all([
          api<{
            embedder?: string
            stats?: EngineStats
            core_memory_stats?: CoreMemoryStats
          }>('/api/library/health'),
          api<{ collections: KbCollection[] }>('/api/library/kb/collections'),
          fetchDocuments({
            exclude_collections: ['experiences', 'agent-sessions'],
            limit: 500,
          }),
          api<{ records?: CoreMemoryRecord[] }>(
            '/api/library/core-memory/items?include_historical=false&limit=60',
          ).catch(() => ({ records: [] as CoreMemoryRecord[] })),
          api<MediaVaultSummary>('/api/library/media/vault').catch(() => null),
          api<{ items?: MediaAsset[] }>('/api/library/media/assets?limit=60').catch(() => ({
            items: [] as MediaAsset[],
          })),
          fetchUnifiedTags().catch(() => [] as UnifiedTagStat[]),
          fetchExperiences().catch(() => []),
          fetchVaultTemplates().catch(() => [] as VaultTemplateItem[]),
        ])

      setEmbedderLabel(healthRes.embedder ?? 'local')
      setEngineStats(healthRes.stats ?? null)
      setCoreStats(healthRes.core_memory_stats ?? null)
      setCollections(colsRes.collections ?? [])
      setDocuments(docsList)
      setPinnedMemories((memItemsRes.records ?? []).filter((m) => m.pinned))
      setMediaVault(mediaSummary)
      setMediaAssets(mediaList.items ?? [])
      setUnifiedTags(tagsList)
      setExperienceCount(expList.length)
      setVaultTemplates(tplList)
    } catch (e) {
      notify('err', `加载资料库失败：${(e as Error).message}`)
    } finally {
      setLoading(false)
    }
  }, [notify])

  useEffect(() => {
    void loadWorkspace()
  }, [loadWorkspace, refreshKey])

  const refresh = useCallback(() => {
    setRefreshKey((k) => k + 1)
  }, [])

  const handleCreateCollection = async () => {
    const name = colName.trim()
    if (!name) return
    const id =
      name
        .toLowerCase()
        .replace(/[^a-z0-9\u4e00-\u9fa5_-]+/g, '-')
        .replace(/^-+|-+$/g, '') || `col-${Date.now()}`
    try {
      await api('/api/library/kb/collections', {
        method: 'POST',
        body: JSON.stringify({
          id,
          name,
          description: colDesc.trim() || '资料库文档集合',
          scope: 'user',
        }),
      })
      setColName('')
      setColDesc('')
      setShowCreateCol(false)
      refresh()
      notify('ok', `已新建集合「${name}」`)
      setSection({ kind: 'docs', collectionId: id })
    } catch (e) {
      notify('err', `创建集合失败：${(e as Error).message}`)
    }
  }

  const handleCreateProject = async () => {
    const slug = projSlug.trim()
    if (!slug || creatingProject) return
    setCreatingProject(true)
    try {
      const res = await createVaultProject({
        slug,
        title: slug,
        description: projDesc.trim() || undefined,
      })
      setProjSlug('')
      setProjDesc('')
      setShowCreateProject(false)
      refresh()
      notify('ok', `已新建项目空间「${res.collection_name}」并同步建立「项目 UI · ${res.slug}」素材库`)
      if (res.readme_doc_id) {
        setSection({ kind: 'doc', docId: res.readme_doc_id, collectionId: res.collection_id })
      } else {
        setSection({ kind: 'docs', collectionId: res.collection_id })
      }
    } catch (e) {
      notify('err', `创建项目失败：${(e as Error).message}`)
    } finally {
      setCreatingProject(false)
    }
  }

  const handleCreateAlbum = async () => {
    const name = albumName.trim()
    if (!name) return
    try {
      const alb = await createMediaAlbum(name, albumSpace, '')
      setAlbumName('')
      setShowCreateAlbum(false)
      refresh()
      notify('ok', `已新建相册「${alb.name}」`)
      setSection({ kind: 'media', albumId: alb.id })
    } catch (e) {
      notify('err', `创建相册失败：${(e as Error).message}`)
    }
  }

  const handleDeleteAlbum = async (album: MediaAlbum) => {
    if (!window.confirm(`确定删除相册「${album.name}」？（仅移除分组，不会删除素材原文件）`)) {
      return
    }
    try {
      await deleteMediaAlbum(album.id)
      refresh()
      if (section.kind === 'media' && section.albumId === album.id) {
        setSection({ kind: 'media', triageStatus: 'active' })
      }
      notify('ok', `已删除相册「${album.name}」`)
    } catch (e) {
      notify('err', (e as Error).message)
    }
  }

  const handleUploadFiles = async (files: FileList) => {
    const arr = Array.from(files)
    if (arr.length === 0) return
    const mediaList: File[] = []
    const textDocs: File[] = []
    for (const f of arr) {
      if (
        isBinaryMediaFilename(f.name) ||
        f.type.startsWith('image/') ||
        f.type.startsWith('video/') ||
        f.type.startsWith('audio/')
      ) {
        mediaList.push(f)
      } else {
        textDocs.push(f)
      }
    }

    try {
      if (textDocs.length > 0) {
        const colId =
          section.kind === 'docs' && section.collectionId
            ? section.collectionId
            : collections[0]?.id ?? 'default'
        const payloads = await Promise.all(
          textDocs.map(async (f) => ({
            filename: f.name,
            content: await f.text(),
            authority: 'imported',
          })),
        )
        await uploadKbFiles(colId, payloads)
        notify('ok', `已导入 ${textDocs.length} 篇知识文档`)
        if (mediaList.length === 0) {
          refresh()
          setSection({ kind: 'docs', collectionId: colId })
          return
        }
      }
      if (mediaList.length > 0) {
        const res = await uploadMediaFiles(mediaList)
        notify('ok', `已上传 ${res.count} 个媒体文件到资料库`)
        refresh()
        setSection({ kind: 'media', triageStatus: 'active' })
      }
    } catch (e) {
      notify('err', `上传失败：${(e as Error).message}`)
    }
  }

  return (
    <div className="flex h-full min-h-0 w-full flex-1 overflow-hidden bg-background text-foreground">
      <LibrarySidebar
        section={section}
        collections={collections}
        documents={documents}
        mediaVault={mediaVault}
        coreStats={coreStats}
        engineStats={engineStats}
        experienceCount={experienceCount}
        unifiedTags={unifiedTags}
        templates={vaultTemplates}
        loading={loading}
        onSelect={setSection}
        onCreateCollection={() => setShowCreateCol(true)}
        onCreateProject={() => setShowCreateProject(true)}
        onCreateAlbum={() => setShowCreateAlbum(true)}
        onDeleteAlbum={(alb) => void handleDeleteAlbum(alb)}
        onUploadMedia={(files) => void handleUploadFiles(files)}
        onRefresh={refresh}
      />

      <div className="relative flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
        {banner && (
          <div
            className={`flex shrink-0 items-center justify-between border-b px-5 py-2 text-xs ${
              banner.tone === 'ok'
                ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
                : 'border-destructive/30 bg-destructive/10 text-destructive'
            }`}
          >
            <span>{banner.text}</span>
            <button type="button" onClick={() => setBanner(null)} className="ml-3 opacity-75">
              <X className="size-3.5" />
            </button>
          </div>
        )}

        {section.kind === 'home' && (
          <LibraryHomeView
            collections={collections}
            documents={documents}
            mediaAssets={mediaAssets}
            mediaVault={mediaVault}
            coreStats={coreStats}
            engineStats={engineStats}
            pinnedMemories={pinnedMemories}
            unifiedTags={unifiedTags}
            embedderLabel={embedderLabel}
            onNavigate={setSection}
            onCreateCollection={() => setShowCreateCol(true)}
            onUploadMedia={(files) => void handleUploadFiles(files)}
          />
        )}

        {(section.kind === 'inbox' || section.kind === 'starred' || section.kind === 'tags') && (
          <LibraryTagExplorerView
            mode={section.kind}
            selectedTags={section.kind === 'tags' ? section.selectedTags : []}
            tagMode={section.kind === 'tags' ? section.mode : 'and'}
            collections={collections}
            mediaVault={mediaVault}
            unifiedTags={unifiedTags}
            refreshKey={refreshKey}
            onNavigate={setSection}
            onChanged={refresh}
            onNotify={notify}
          />
        )}

        {section.kind === 'docs' && (
          <LibraryDocsView
            collectionId={section.collectionId}
            collections={collections}
            unifiedTags={unifiedTags}
            refreshKey={refreshKey}
            onNavigate={setSection}
            onChanged={refresh}
            onNotify={notify}
          />
        )}

        {section.kind === 'doc' && (
          <LibraryDocEditor
            docId={section.docId}
            collectionId={section.collectionId}
            collections={collections}
            mediaAssets={mediaAssets}
            onBack={() =>
              setSection({ kind: 'docs', collectionId: section.collectionId })
            }
            onOpenDoc={(docId, collectionId) =>
              setSection({ kind: 'doc', docId, collectionId })
            }
            onDeleted={(colId) => {
              refresh()
              setSection({ kind: 'docs', collectionId: colId })
            }}
            onSaved={(saved) => {
              refresh()
              setSection({ kind: 'doc', docId: saved.id, collectionId: saved.collection_id })
            }}
            onMemoryAdded={refresh}
            onMetaChanged={refresh}
            onNotify={notify}
          />
        )}

        {section.kind === 'new-doc' && (
          <LibraryDocEditor
            collectionId={section.collectionId}
            template={section.template}
            initialTitle={section.initialTitle}
            initialContent={section.initialContent}
            collections={collections}
            mediaAssets={mediaAssets}
            onBack={() =>
              setSection({ kind: 'docs', collectionId: section.collectionId })
            }
            onSaved={(saved) => {
              refresh()
              setSection({ kind: 'doc', docId: saved.id, collectionId: saved.collection_id })
            }}
            onMemoryAdded={refresh}
            onMetaChanged={refresh}
            onNotify={notify}
          />
        )}

        {section.kind === 'media' && (
          <LibraryMediaGallery
            vault={mediaVault}
            collections={collections}
            unifiedTags={unifiedTags}
            libraryId={section.libraryId}
            albumId={section.albumId}
            initialTriageStatus={section.triageStatus}
            refreshKey={refreshKey}
            onNavigate={setSection}
            onNotify={notify}
            onChanged={refresh}
          />
        )}

        {section.kind === 'experiences' && (
          <LibraryExperiencesView
            refreshKey={refreshKey}
            onChanged={refresh}
            onNotify={notify}
          />
        )}

        {section.kind === 'memory' && (
          <LibraryMemoryView
            vaultPath={section.vaultPath}
            initialTab={section.tab ?? 'records'}
            refreshKey={refreshKey}
            onSelectPath={(path) => setSection({ kind: 'memory', vaultPath: path, tab: 'markdown' })}
            onNotify={notify}
            onChanged={refresh}
          />
        )}

        {section.kind === 'maintenance' && (
          <LibraryMaintenanceView
            initialTab={section.tab ?? 'health'}
            collections={collections}
            engineStats={engineStats}
            embedderLabel={embedderLabel}
            refreshKey={refreshKey}
            onNavigate={setSection}
            onChanged={refresh}
            onNotify={notify}
          />
        )}
      </div>

      {/* Create Collection Modal */}
      {showCreateCol && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-xs"
          onClick={() => setShowCreateCol(false)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-sm rounded-2xl border border-border bg-background p-5 shadow-xl"
          >
            <div className="mb-3 flex items-center justify-between">
              <h3 className="text-sm font-semibold text-foreground">新建文档集合</h3>
              <button
                type="button"
                onClick={() => setShowCreateCol(false)}
                className="text-muted-foreground hover:text-foreground"
              >
                <X className="size-4" />
              </button>
            </div>
            <div className="space-y-2.5 text-xs">
              <input
                autoFocus
                value={colName}
                onChange={(e) => setColName(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') void handleCreateCollection()
                }}
                placeholder="集合名称（例如：架构设计 / 项目文档）"
                className="w-full rounded-lg border border-border bg-panel px-3 py-2 text-foreground outline-none focus:border-foreground/40"
              />
              <input
                value={colDesc}
                onChange={(e) => setColDesc(e.target.value)}
                placeholder="一句话说明（可选）"
                className="w-full rounded-lg border border-border bg-panel px-3 py-2 text-foreground outline-none focus:border-foreground/40"
              />
              <div className="flex justify-end gap-2 pt-2">
                <button
                  type="button"
                  onClick={() => setShowCreateCol(false)}
                  className="rounded-lg border border-border px-3 py-1.5 text-muted-foreground hover:text-foreground"
                >
                  取消
                </button>
                <button
                  type="button"
                  onClick={() => void handleCreateCollection()}
                  className="rounded-lg bg-[var(--brand)] px-4 py-1.5 font-medium text-white"
                >
                  创建
                </button>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* Create Project Modal */}
      {showCreateProject && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-xs"
          onClick={() => setShowCreateProject(false)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-sm rounded-2xl border border-border bg-background p-5 shadow-xl"
          >
            <div className="mb-3 flex items-center justify-between">
              <h3 className="text-sm font-semibold text-foreground">新建项目空间</h3>
              <button
                type="button"
                onClick={() => setShowCreateProject(false)}
                className="text-muted-foreground hover:text-foreground"
              >
                <X className="size-4" />
              </button>
            </div>
            <p className="mb-3 text-[11.5px] leading-relaxed text-muted-foreground">
              自动在 <span className="font-mono">vault/projects/&lt;项目名&gt;/</span> 生成文档目录、README、经验目录，并将 <span className="font-mono">ui/</span> 自动接入左侧「媒体素材库」。
            </p>
            <div className="space-y-2.5 text-xs">
              <input
                autoFocus
                value={projSlug}
                onChange={(e) => setProjSlug(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') void handleCreateProject()
                }}
                placeholder="项目标识（例如：astmora / crm-v2）"
                className="w-full rounded-lg border border-border bg-panel px-3 py-2 text-foreground outline-none focus:border-foreground/40"
              />
              <input
                value={projDesc}
                onChange={(e) => setProjDesc(e.target.value)}
                placeholder="一句话项目目标（可选，写入 README）"
                className="w-full rounded-lg border border-border bg-panel px-3 py-2 text-foreground outline-none focus:border-foreground/40"
              />
              <div className="flex justify-end gap-2 pt-2">
                <button
                  type="button"
                  onClick={() => setShowCreateProject(false)}
                  className="rounded-lg border border-border px-3 py-1.5 text-muted-foreground hover:text-foreground"
                >
                  取消
                </button>
                <button
                  type="button"
                  disabled={creatingProject || !projSlug.trim()}
                  onClick={() => void handleCreateProject()}
                  className="rounded-lg bg-[var(--brand)] px-4 py-1.5 font-medium text-white disabled:opacity-50"
                >
                  {creatingProject ? '创建中…' : '创建项目'}
                </button>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* Create Album Modal */}
      {showCreateAlbum && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-xs"
          onClick={() => setShowCreateAlbum(false)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-sm rounded-2xl border border-border bg-background p-5 shadow-xl"
          >
            <div className="mb-3 flex items-center justify-between">
              <h3 className="text-sm font-semibold text-foreground">新建媒体相册</h3>
              <button
                type="button"
                onClick={() => setShowCreateAlbum(false)}
                className="text-muted-foreground hover:text-foreground"
              >
                <X className="size-4" />
              </button>
            </div>
            <div className="space-y-2.5 text-xs">
              <input
                autoFocus
                value={albumName}
                onChange={(e) => setAlbumName(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') void handleCreateAlbum()
                }}
                placeholder="相册名称（例如：UI 灵感 / 架构截图）"
                className="w-full rounded-lg border border-border bg-panel px-3 py-2 text-foreground outline-none focus:border-foreground/40"
              />
              <Select value={albumSpace}
              onChange={(e) => setAlbumSpace(e.target.value as 'personal' | 'work')}
              className="h-9 w-full rounded-lg border border-border bg-panel px-3 text-xs text-foreground outline-none"><option value="personal">个人空间 (personal)</option>
              <option value="work">工作空间 (work)</option></Select>
              <div className="flex justify-end gap-2 pt-2">
                <button
                  type="button"
                  onClick={() => setShowCreateAlbum(false)}
                  className="rounded-lg border border-border px-3 py-1.5 text-muted-foreground hover:text-foreground"
                >
                  取消
                </button>
                <button
                  type="button"
                  onClick={() => void handleCreateAlbum()}
                  className="rounded-lg bg-[var(--brand)] px-4 py-1.5 font-medium text-white"
                >
                  创建
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
