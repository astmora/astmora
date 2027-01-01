import {
  Bot,
  ChevronDown,
  ChevronRight,
  Database,
  FileText,
  Flame,
  Folder,
  FolderOpen,
  FolderPlus,
  Image as ImageIcon,
  Inbox,
  Layers,
  LayoutGrid,
  Lightbulb,
  Lock,
  Plus,
  RefreshCw,
  Search,
  Star,
  Trash2,
  Upload,
  Wrench,
} from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'

import { getTagTone } from '@/lib/tag-colors'

import type {
  CoreMemoryStats,
  EngineStats,
  KbCollection,
  KbDocument,
  MediaAlbum,
  MediaVaultSummary,
  UnifiedTagStat,
  VaultTemplateItem,
} from './api'

export type LibrarySection =
  | { kind: 'home' }
  | { kind: 'inbox' }
  | { kind: 'starred' }
  | { kind: 'tags'; selectedTags: string[]; mode: 'and' | 'or' }
  | { kind: 'docs'; collectionId?: string }
  | { kind: 'doc'; docId: string; collectionId?: string }
  | {
      kind: 'new-doc'
      collectionId: string
      template?: 'blank' | 'todo' | 'arch'
      initialTitle?: string
      initialContent?: string
    }
  | {
      kind: 'media'
      triageStatus?: 'active' | 'inbox' | 'organized' | 'trashed'
      albumId?: string
      libraryId?: string
    }
  | { kind: 'experiences' }
  | { kind: 'memory'; vaultPath?: string; tab?: 'records' | 'markdown' }
  | { kind: 'maintenance'; tab?: 'health' | 'mirror' | 'index' }

const ACTIVE_NAV_CLASS =
  'bg-[var(--list-selected)] text-foreground font-medium shadow-[0_1px_2px_rgba(0,0,0,0.035)] ring-1 ring-[var(--list-selected-border)] dark:shadow-none'
const INACTIVE_NAV_CLASS =
  'text-muted-foreground hover:bg-background/70 hover:text-foreground dark:hover:bg-muted/55'

type Props = {
  section: LibrarySection
  collections: KbCollection[]
  documents: KbDocument[]
  mediaVault: MediaVaultSummary | null
  coreStats: CoreMemoryStats | null
  engineStats: EngineStats | null
  experienceCount?: number
  unifiedTags: UnifiedTagStat[]
  templates?: VaultTemplateItem[]
  loading: boolean
  onSelect: (next: LibrarySection) => void
  onCreateCollection: () => void
  onCreateProject: () => void
  onCreateAlbum: () => void
  onDeleteAlbum: (album: MediaAlbum) => void
  onUploadMedia: (files: FileList) => void
  onRefresh: () => void
}

export function LibrarySidebar({
  section,
  collections,
  documents,
  mediaVault,
  coreStats,
  engineStats,
  experienceCount = 0,
  unifiedTags,
  templates = [],
  loading,
  onSelect,
  onCreateCollection,
  onCreateProject,
  onCreateAlbum,
  onDeleteAlbum,
  onUploadMedia,
  onRefresh,
}: Props) {
  const [docsGroupOpen, setDocsGroupOpen] = useState(true)
  const [expandedCols, setExpandedCols] = useState<Record<string, boolean>>({})
  const [mediaGroupOpen, setMediaGroupOpen] = useState(true)
  const [tagsGroupOpen, setTagsGroupOpen] = useState(true)
  const [tagSearch, setTagSearch] = useState('')
  const [dragOver, setDragOver] = useState(false)
  const [templateMenuOpen, setTemplateMenuOpen] = useState(false)
  const uploadInputRef = useRef<HTMLInputElement | null>(null)
  const templateMenuRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    if (!templateMenuOpen) return
    const onDown = (ev: PointerEvent) => {
      if (templateMenuRef.current && !templateMenuRef.current.contains(ev.target as Node)) {
        setTemplateMenuOpen(false)
      }
    }
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') setTemplateMenuOpen(false)
    }
    window.addEventListener('pointerdown', onDown)
    window.addEventListener('keydown', onKey)
    return () => {
      window.removeEventListener('pointerdown', onDown)
      window.removeEventListener('keydown', onKey)
    }
  }, [templateMenuOpen])

  const toggleCol = (id: string, e: React.MouseEvent) => {
    e.stopPropagation()
    setExpandedCols((prev) => ({ ...prev, [id]: !(prev[id] ?? false) }))
  }

  const userDocs = useMemo(
    () =>
      documents.filter(
        (d) => d.collection_id !== 'experiences' && d.collection_id !== 'agent-sessions',
      ),
    [documents],
  )
  const sessionDocsCount = useMemo(() => {
    const col = collections.find((c) => c.id === 'agent-sessions')
    if (col && typeof col.doc_count === 'number') return col.doc_count
    return documents.filter((d) => d.collection_id === 'agent-sessions').length
  }, [collections, documents])
  const visibleCollections = useMemo(() => {
    const rank = (id: string) => {
      if (id.startsWith('project:')) return 10
      if (id === 'work') return 20
      if (id === 'meetings') return 21
      if (id === 'default') return 30
      if (id === 'reading') return 35
      if (id === 'people') return 40
      if (id === 'life') return 41
      if (id === 'journal') return 42
      if (id === 'distilled-kb') return 90
      return 32
    }
    return collections
      .filter((col) => {
        if (col.id === 'experiences' || col.id === 'agent-sessions') return false
        if (col.id === 'distilled-kb') {
          return (col.doc_count ?? 0) > 0 || documents.some((d) => d.collection_id === col.id)
        }
        return true
      })
      .sort((a, b) => rank(a.id) - rank(b.id) || a.name.localeCompare(b.name, 'zh-CN'))
  }, [collections, documents])
  const totalUserDocsCount = useMemo(() => {
    const sum = visibleCollections.reduce((acc, col) => acc + (col.doc_count ?? 0), 0)
    return sum > 0 ? sum : userDocs.length
  }, [visibleCollections, userDocs.length])
  const visibleMediaLibraries = useMemo(() => {
    const rank = (id: string) => {
      if (id.startsWith('project-ui:')) return 10
      if (id === 'work-assets') return 20
      if (id === 'work-contracts') return 25
      if (id === 'personal-photos') return 40
      if (id === 'personal-videos') return 41
      if (id === 'personal-files') return 42
      if (id === 'life-private') return 50
      return 35
    }
    return (mediaVault?.libraries ?? [])
      .filter((lib) => lib.id !== 'inbox')
      .sort((a, b) => rank(a.id) - rank(b.id) || a.name.localeCompare(b.name, 'zh-CN'))
  }, [mediaVault])

  const resolveTemplateCollection = (tpl: VaultTemplateItem) => {
    if (tpl.default_collection === 'project') {
      if (
        (section.kind === 'docs' || section.kind === 'doc') &&
        section.collectionId?.startsWith('project:')
      ) {
        return section.collectionId
      }
      const firstProject = visibleCollections.find((c) => c.id.startsWith('project:'))
      return firstProject?.id ?? visibleCollections[0]?.id ?? 'default'
    }
    const exists = visibleCollections.some((c) => c.id === tpl.default_collection)
    return exists ? tpl.default_collection : visibleCollections[0]?.id ?? 'default'
  }

  const needsReviewCount = useMemo(
    () => userDocs.filter((d) => d.status === 'needs_review').length,
    [userDocs],
  )
  const inboxBadge = (mediaVault?.inbox_count ?? 0) + needsReviewCount
  const starredCount = useMemo(() => {
    const starredDocs = userDocs.filter((d) => d.starred).length
    return starredDocs
  }, [userDocs])
  const activeMemCount =
    (coreStats?.active_hot ?? 0) + (coreStats?.active_archive ?? 0)
  const maintenanceAlertCount =
    (engineStats?.open_conflicts ?? 0) + (engineStats?.open_gaps ?? 0)

  const filteredTags = useMemo(() => {
    const q = tagSearch.trim().toLowerCase()
    if (!q) return unifiedTags
    return unifiedTags.filter((t) => t.tag.toLowerCase().includes(q))
  }, [unifiedTags, tagSearch])

  const selectedTagSet = useMemo(() => {
    if (section.kind !== 'tags') return new Set<string>()
    return new Set(section.selectedTags.map((t) => t.toLowerCase()))
  }, [section])

  const handleTagClick = (tag: string, multi: boolean) => {
    if (section.kind === 'tags' && multi) {
      const exists = section.selectedTags.some((t) => t.toLowerCase() === tag.toLowerCase())
      const next = exists
        ? section.selectedTags.filter((t) => t.toLowerCase() !== tag.toLowerCase())
        : [...section.selectedTags, tag]
      onSelect({ kind: 'tags', selectedTags: next, mode: section.mode })
      return
    }
    onSelect({
      kind: 'tags',
      selectedTags: [tag],
      mode: section.kind === 'tags' ? section.mode : 'and',
    })
  }

  return (
    <aside
      onDragOver={(e) => {
        if (e.dataTransfer.types.includes('Files')) {
          e.preventDefault()
          setDragOver(true)
        }
      }}
      onDragLeave={() => setDragOver(false)}
      onDrop={(e) => {
        if (e.dataTransfer.files && e.dataTransfer.files.length > 0) {
          e.preventDefault()
          setDragOver(false)
          onUploadMedia(e.dataTransfer.files)
        }
      }}
      className={`my-2 ml-2 mr-1 flex h-[calc(100%-1rem)] w-[250px] shrink-0 flex-col rounded-2xl border border-border/80 bg-panel/90 shadow-[0_2px_12px_-6px_rgba(0,0,0,0.09)] select-none transition dark:bg-panel dark:shadow-none ${
        dragOver ? 'ring-2 ring-inset ring-[var(--brand)]' : ''
      }`}
    >
      {/* Header + Quick Primary Actions */}
      <div className="shrink-0 px-3.5 pt-3.5 pb-2">
        <div className="mb-2.5 flex items-center justify-between">
          <span className="text-[15px] font-semibold tracking-tight text-foreground">资料库</span>
          <button
            type="button"
            title="刷新资料库"
            onClick={onRefresh}
            className="inline-flex size-7 items-center justify-center rounded-lg text-muted-foreground transition hover:bg-background/80 hover:text-foreground dark:hover:bg-muted"
          >
            <RefreshCw className={`size-3.5 ${loading ? 'animate-spin' : ''}`} />
          </button>
        </div>

        <div className="grid grid-cols-2 gap-1.5">
          <div ref={templateMenuRef} className="relative flex min-w-0">
            <button
              type="button"
              onClick={() =>
                onSelect({
                  kind: 'new-doc',
                  collectionId: visibleCollections[0]?.id ?? 'default',
                  template: 'blank',
                })
              }
              className="inline-flex h-8 min-w-0 flex-1 items-center justify-center gap-1 rounded-l-xl bg-primary px-1.5 text-xs font-medium text-primary-foreground shadow-xs transition hover:opacity-90"
            >
              <Plus className="size-3.5 shrink-0" />
              <span className="truncate">新建文档</span>
            </button>
            <button
              type="button"
              title="从模板新建文档"
              aria-label="从模板新建文档"
              onClick={() => setTemplateMenuOpen((v) => !v)}
              className="inline-flex h-8 w-6 shrink-0 items-center justify-center rounded-r-xl border-l border-primary-foreground/20 bg-primary text-primary-foreground shadow-xs transition hover:opacity-90"
            >
              <ChevronDown className="size-3" />
            </button>

            {templateMenuOpen && (
              <div
                role="menu"
                aria-label="从模板新建文档"
                data-native-overlay="menu"
                onContextMenu={(ev) => ev.preventDefault()}
                className="absolute top-9 left-0 z-40 w-60 rounded-xl border border-border-accent/90 bg-popover p-1.5 text-xs text-popover-foreground shadow-[var(--shadow-popover)]"
              >
                <div className="px-2 py-1 text-[10.5px] font-medium text-muted-foreground">
                  从 _templates/ 模板新建
                </div>
                {templates.length === 0 ? (
                  <div className="px-2 py-2 text-[11px] text-muted-foreground">
                    暂无模板
                  </div>
                ) : (
                  <div className="max-h-64 space-y-0.5 overflow-y-auto">
                    {templates.map((tpl) => (
                      <button
                        key={tpl.id}
                        type="button"
                        onClick={() => {
                          setTemplateMenuOpen(false)
                          onSelect({
                            kind: 'new-doc',
                            collectionId: resolveTemplateCollection(tpl),
                            template: 'blank',
                            initialTitle: tpl.initial_title,
                            initialContent: tpl.content,
                          })
                        }}
                        className="flex w-full flex-col rounded-lg px-2 py-1.5 text-left transition hover:bg-muted"
                      >
                        <span className="font-medium text-foreground">{tpl.label}</span>
                        <span className="line-clamp-1 text-[10.5px] text-muted-foreground">
                          {tpl.description}
                        </span>
                      </button>
                    ))}
                  </div>
                )}
                <div className="mt-1 border-t border-border pt-1">
                  <button
                    type="button"
                    onClick={() => {
                      setTemplateMenuOpen(false)
                      onCreateProject()
                    }}
                    className="flex w-full items-center gap-1.5 rounded-lg px-2 py-1.5 text-left font-medium text-[var(--brand-bright)] transition hover:bg-muted"
                  >
                    <FolderPlus className="size-3.5 shrink-0" />
                    <span>新建项目空间（含 UI 素材库）</span>
                  </button>
                </div>
              </div>
            )}
          </div>
          <button
            type="button"
            onClick={() => uploadInputRef.current?.click()}
            className="inline-flex h-8 items-center justify-center gap-1 rounded-xl border border-border/80 bg-background/90 px-2 text-xs text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.025)] transition hover:bg-background dark:bg-card/70 dark:shadow-none"
          >
            <Upload className="size-3.5 text-muted-foreground" />
            <span>上传素材</span>
          </button>
          <input
            ref={uploadInputRef}
            type="file"
            multiple
            accept="image/*,video/*,audio/*,.pdf,.md,.txt"
            className="hidden"
            onChange={(e) => {
              if (e.target.files && e.target.files.length > 0) {
                onUploadMedia(e.target.files)
                e.target.value = ''
              }
            }}
          />
        </div>
      </div>

      {/* Scrollable 4-Group Navigation */}
      <div className="flex-1 overflow-y-auto px-2 py-2">
        {/* Group 1: 工作视图 */}
        <div className="space-y-0.5">
          <button
            type="button"
            onClick={() => onSelect({ kind: 'home' })}
            className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-[13px] transition ${
              section.kind === 'home' ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
            }`}
          >
            <LayoutGrid className="size-4 shrink-0" />
            <span>概览</span>
          </button>

          <button
            type="button"
            onClick={() => onSelect({ kind: 'inbox' })}
            className={`flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-[13px] transition ${
              section.kind === 'inbox' ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
            }`}
          >
            <span className="flex items-center gap-2.5">
              <Inbox className="size-4 shrink-0" />
              <span>待整理收件箱</span>
            </span>
            {inboxBadge > 0 && (
              <span className="rounded-full bg-amber-500/15 px-1.5 py-0.5 text-[10.5px] font-medium text-amber-600 dark:text-amber-400">
                {inboxBadge}
              </span>
            )}
          </button>

          <button
            type="button"
            onClick={() => onSelect({ kind: 'starred' })}
            className={`flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-[13px] transition ${
              section.kind === 'starred' ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
            }`}
          >
            <span className="flex items-center gap-2.5">
              <Star className="size-4 shrink-0 text-amber-500" />
              <span>收藏夹</span>
            </span>
            {starredCount > 0 && (
              <span className="text-[11px] text-muted-foreground">{starredCount}+</span>
            )}
          </button>
        </div>

        {/* Group 2: 文档空间 */}
        <div className="mt-5">
          <div className="mb-1 flex items-center justify-between px-2 text-[11px] font-medium text-muted-foreground">
            <button
              type="button"
              onClick={() => setDocsGroupOpen((v) => !v)}
              className="flex items-center gap-1 hover:text-foreground"
            >
              {docsGroupOpen ? (
                <ChevronDown className="size-3" />
              ) : (
                <ChevronRight className="size-3" />
              )}
              <span>文档空间</span>
            </button>
            <div className="flex items-center gap-0.5">
              <button
                type="button"
                title="新建项目空间"
                onClick={onCreateProject}
                className="rounded p-0.5 hover:bg-muted hover:text-foreground"
              >
                <FolderPlus className="size-3.5" />
              </button>
              <button
                type="button"
                title="新建集合"
                onClick={onCreateCollection}
                className="rounded p-0.5 hover:bg-muted hover:text-foreground"
              >
                <Plus className="size-3.5" />
              </button>
            </div>
          </div>

          {docsGroupOpen && (
            <div className="space-y-0.5">
              <button
                type="button"
                onClick={() => onSelect({ kind: 'docs' })}
                className={`flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-[12.5px] transition ${
                  section.kind === 'docs' && !section.collectionId
                    ? ACTIVE_NAV_CLASS
                    : INACTIVE_NAV_CLASS
                }`}
              >
                <span className="flex items-center gap-2">
                  <FileText className="size-3.5 shrink-0 opacity-75" />
                  <span>全部文档</span>
                </span>
                <span className="text-[11px] text-muted-foreground">{totalUserDocsCount}</span>
              </button>

              {visibleCollections.map((col) => {
                const colDocs = userDocs.filter((d) => d.collection_id === col.id)
                const colTotalCount =
                  typeof col.doc_count === 'number' ? col.doc_count : colDocs.length
                const open = expandedCols[col.id] ?? false
                const isColActive =
                  section.kind === 'docs' && section.collectionId === col.id
                return (
                  <div key={col.id}>
                    <div
                      onClick={() => onSelect({ kind: 'docs', collectionId: col.id })}
                      className={`group flex cursor-pointer items-center gap-1 rounded-lg px-1.5 py-1 text-[12.5px] transition ${
                        isColActive ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
                      }`}
                    >
                      <button
                        type="button"
                        onClick={(e) => toggleCol(col.id, e)}
                        className="rounded p-0.5 opacity-60 hover:bg-muted hover:opacity-100"
                        aria-label="展开文档"
                      >
                        {open ? (
                          <ChevronDown className="size-3" />
                        ) : (
                          <ChevronRight className="size-3" />
                        )}
                      </button>
                      {open || isColActive ? (
                        <FolderOpen className="size-3.5 shrink-0 text-[var(--brand-bright)]" />
                      ) : (
                        <Folder className="size-3.5 shrink-0 text-[var(--brand-bright)]" />
                      )}
                      <span className="flex-1 truncate">{col.name}</span>
                      <span className="pr-1 text-[10.5px] text-muted-foreground">
                        {colTotalCount}
                      </span>
                    </div>

                    {open && (
                      <div className="ml-4 mt-0.5 space-y-0.5 border-l border-border/60 pl-2">
                        {colDocs.length === 0 ? (
                          colTotalCount > 0 ? (
                            <button
                              type="button"
                              onClick={() => onSelect({ kind: 'docs', collectionId: col.id })}
                              className="flex w-full items-center gap-1.5 rounded-md px-2 py-1 text-[11.5px] text-muted-foreground hover:bg-muted/50 hover:text-foreground"
                            >
                              <FileText className="size-3" />
                              <span>查看全部 {colTotalCount} 篇文档</span>
                            </button>
                          ) : (
                            <button
                              type="button"
                              onClick={() =>
                                onSelect({
                                  kind: 'new-doc',
                                  collectionId: col.id,
                                  template: 'blank',
                                })
                              }
                              className="flex w-full items-center gap-1.5 rounded-md px-2 py-1 text-[11.5px] text-muted-foreground/75 hover:bg-muted/50 hover:text-foreground"
                            >
                              <Plus className="size-3" />
                              <span>新建文档</span>
                            </button>
                          )
                        ) : (
                          colDocs.slice(0, 12).map((doc) => {
                            const active = section.kind === 'doc' && section.docId === doc.id
                            return (
                              <button
                                key={doc.id}
                                type="button"
                                onClick={() =>
                                  onSelect({ kind: 'doc', docId: doc.id, collectionId: col.id })
                                }
                                className={`flex w-full items-center gap-1.5 rounded-md px-2 py-1 text-left text-[12px] transition ${
                                  active ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
                                }`}
                              >
                                <FileText className="size-3 shrink-0 opacity-70" />
                                <span className="truncate">{doc.title}</span>
                              </button>
                            )
                          })
                        )}
                      </div>
                    )}
                  </div>
                )
              })}
            </div>
          )}
        </div>

        {/* Group 3: 媒体素材库 */}
        <div className="mt-5">
          <div className="mb-1 flex items-center justify-between px-2 text-[11px] font-medium text-muted-foreground">
            <button
              type="button"
              onClick={() => setMediaGroupOpen((v) => !v)}
              className="flex items-center gap-1 hover:text-foreground"
            >
              {mediaGroupOpen ? (
                <ChevronDown className="size-3" />
              ) : (
                <ChevronRight className="size-3" />
              )}
              <span>媒体素材库</span>
            </button>
            <button
              type="button"
              title="新建相册"
              onClick={onCreateAlbum}
              className="rounded p-0.5 hover:bg-muted hover:text-foreground"
            >
              <Plus className="size-3.5" />
            </button>
          </div>

          {mediaGroupOpen && (
            <div className="space-y-0.5">
              <button
                type="button"
                onClick={() => onSelect({ kind: 'media', triageStatus: 'active' })}
                className={`flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-[12.5px] transition ${
                  section.kind === 'media' &&
                  !section.albumId &&
                  section.triageStatus !== 'trashed'
                    ? ACTIVE_NAV_CLASS
                    : INACTIVE_NAV_CLASS
                }`}
              >
                <span className="flex items-center gap-2">
                  <ImageIcon className="size-3.5 shrink-0 opacity-75" />
                  <span>全部素材</span>
                </span>
                <span className="text-[11px] text-muted-foreground">
                  {mediaVault?.total_assets ?? 0}
                </span>
              </button>

              {visibleMediaLibraries.map((lib) => {
                const active =
                  section.kind === 'media' &&
                  section.libraryId === lib.id &&
                  !section.albumId &&
                  section.triageStatus !== 'trashed'
                return (
                  <button
                    key={lib.id}
                    type="button"
                    onClick={() =>
                      onSelect({ kind: 'media', libraryId: lib.id, triageStatus: 'active' })
                    }
                    className={`flex w-full items-center justify-between rounded-lg px-2.5 py-1 text-[12px] transition ${
                      active ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
                    }`}
                  >
                    <span className="flex min-w-0 items-center gap-2">
                      {!lib.agent_visible ? (
                        <Lock className="size-3 shrink-0 opacity-60" />
                      ) : lib.id.startsWith('project-ui:') ? (
                        <Layers className="size-3 shrink-0 text-[var(--brand-bright)] opacity-85" />
                      ) : (
                        <Folder className="size-3 shrink-0 opacity-65" />
                      )}
                      <span className="truncate">{lib.name}</span>
                    </span>
                    <span className="text-[10.5px] text-muted-foreground">{lib.asset_count}</span>
                  </button>
                )
              })}

              {(mediaVault?.albums ?? []).map((album) => {
                const active = section.kind === 'media' && section.albumId === album.id
                return (
                  <div
                    key={album.id}
                    onClick={() => onSelect({ kind: 'media', albumId: album.id })}
                    className={`group flex cursor-pointer items-center justify-between rounded-lg px-2.5 py-1 text-[12px] transition ${
                      active ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
                    }`}
                  >
                    <span className="flex min-w-0 items-center gap-2">
                      <Database className="size-3 shrink-0 opacity-65" />
                      <span className="truncate">{album.name}</span>
                    </span>
                    <span className="flex items-center gap-1">
                      <span className="text-[10.5px] text-muted-foreground">
                        {album.item_count}
                      </span>
                      <button
                        type="button"
                        title="删除相册"
                        onClick={(e) => {
                          e.stopPropagation()
                          onDeleteAlbum(album)
                        }}
                        className="hidden rounded p-0.5 text-muted-foreground hover:text-destructive group-hover:inline-flex"
                      >
                        <Trash2 className="size-3" />
                      </button>
                    </span>
                  </div>
                )
              })}

              <button
                type="button"
                onClick={() => onSelect({ kind: 'media', triageStatus: 'trashed' })}
                className={`flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-[12px] transition ${
                  section.kind === 'media' && section.triageStatus === 'trashed'
                    ? ACTIVE_NAV_CLASS
                    : INACTIVE_NAV_CLASS
                }`}
              >
                <span className="flex items-center gap-2">
                  <Trash2 className="size-3.5 shrink-0 opacity-70" />
                  <span>回收站</span>
                </span>
                <span className="text-[10.5px] text-muted-foreground">
                  {mediaVault?.trashed_count ?? 0}
                </span>
              </button>
            </div>
          )}
        </div>

        {/* Group 4: AI 记忆与归档 & 全局标签 */}
        <div className="mt-5 space-y-3">
          <div>
            <div className="mb-1 px-2 text-[11px] font-medium text-muted-foreground">
              AI 记忆与归档
            </div>
            <button
              type="button"
              onClick={() => onSelect({ kind: 'experiences' })}
              className={`flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-[12.5px] transition ${
                section.kind === 'experiences' ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
              }`}
            >
              <span className="flex items-center gap-2">
                <Lightbulb className="size-3.5 shrink-0 text-amber-500" />
                <span>实战经验</span>
              </span>
              <span className="text-[11px] text-muted-foreground">{experienceCount}</span>
            </button>

            <button
              type="button"
              onClick={() => onSelect({ kind: 'memory', tab: 'records' })}
              className={`flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-[12.5px] transition ${
                section.kind === 'memory' ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
              }`}
            >
              <span className="flex items-center gap-2">
                <Flame className="size-3.5 shrink-0 text-[var(--brand-bright)]" />
                <span>AI 核心记忆</span>
              </span>
              <span className="text-[11px] text-muted-foreground">{activeMemCount}</span>
            </button>

            <button
              type="button"
              onClick={() => onSelect({ kind: 'docs', collectionId: 'agent-sessions' })}
              className={`flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-[12.5px] transition ${
                section.kind === 'docs' && section.collectionId === 'agent-sessions'
                  ? ACTIVE_NAV_CLASS
                  : INACTIVE_NAV_CLASS
              }`}
            >
              <span className="flex items-center gap-2">
                <Bot className="size-3.5 shrink-0 opacity-75" />
                <span>智能体会话</span>
              </span>
              <span className="text-[11px] text-muted-foreground">{sessionDocsCount}</span>
            </button>
          </div>

          <div>
            <div className="mb-1 flex items-center justify-between px-2 text-[11px] font-medium text-muted-foreground">
              <button
                type="button"
                onClick={() => setTagsGroupOpen((v) => !v)}
                className="flex items-center gap-1 hover:text-foreground"
              >
                {tagsGroupOpen ? (
                  <ChevronDown className="size-3" />
                ) : (
                  <ChevronRight className="size-3" />
                )}
                <span>全局标签 ({unifiedTags.length})</span>
              </button>
              <button
                type="button"
                onClick={() => onSelect({ kind: 'tags', selectedTags: [], mode: 'and' })}
                className="text-[10.5px] hover:text-foreground"
              >
                全部
              </button>
            </div>

            {tagsGroupOpen && (
              <div className="space-y-1.5 px-1">
                {unifiedTags.length > 6 && (
                  <div className="flex h-7 items-center rounded-md border border-border bg-background px-2 text-[11.5px]">
                    <Search className="mr-1.5 size-3 text-muted-foreground" />
                    <input
                      value={tagSearch}
                      onChange={(e) => setTagSearch(e.target.value)}
                      placeholder="筛选标签..."
                      className="w-full bg-transparent text-foreground outline-none placeholder:text-muted-foreground"
                    />
                  </div>
                )}

                {filteredTags.length === 0 ? (
                  <div className="px-2 py-1 text-[11.5px] text-muted-foreground/70">
                    {unifiedTags.length === 0
                      ? '暂无标签，在文档或素材中添加标签即可聚合并支持多维检索'
                      : '没有匹配的标签'}
                  </div>
                ) : (
                  <div className="space-y-0.5">
                    {filteredTags.slice(0, 24).map((t) => {
                      const active = selectedTagSet.has(t.tag.toLowerCase())
                      const tone = getTagTone(t.tag)
                      return (
                        <button
                          key={t.tag}
                          type="button"
                          title="单击筛选该标签；Ctrl/Cmd+点击可多选交叉过滤"
                          onClick={(e) => handleTagClick(t.tag, e.metaKey || e.ctrlKey)}
                          className={`flex w-full items-center justify-between rounded-lg px-2 py-1 text-[12px] transition ${
                            active ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
                          }`}
                        >
                          <span className="flex min-w-0 items-center gap-2">
                            <span className={`size-2 shrink-0 rounded-full ${tone.dot}`} />
                            <span className="truncate">{t.tag}</span>
                          </span>
                          <span className="text-[10.5px] tabular-nums text-muted-foreground">
                            {t.total}
                          </span>
                        </button>
                      )
                    })}
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      </div>

      {/* Bottom Slim Governance & Engineering Entry */}
      <div className="shrink-0 border-t border-border/75 p-2">
        <button
          type="button"
          onClick={() => onSelect({ kind: 'maintenance', tab: 'health' })}
          className={`flex w-full items-center justify-between rounded-lg px-2.5 py-2 text-[12.5px] transition ${
            section.kind === 'maintenance' ? ACTIVE_NAV_CLASS : INACTIVE_NAV_CLASS
          }`}
        >
          <span className="flex items-center gap-2">
            <Wrench className="size-3.5 shrink-0 opacity-75" />
            <span>知识维护与体检</span>
          </span>
          {maintenanceAlertCount > 0 && (
            <span className="inline-flex items-center gap-1 rounded-full bg-rose-500/15 px-1.5 py-0.5 text-[10px] font-medium text-rose-600 dark:text-rose-400">
              {maintenanceAlertCount}
            </span>
          )}
        </button>
      </div>
    </aside>
  )
}
