import {
  Bookmark,
  Check,
  FileUp,
  FolderTree,
  Globe,
  Loader2,
  RefreshCw,
  Search,
  Sparkles,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, type DragEvent } from 'react'

import {
  discoverLocalBrowserBookmarks,
  extractDisplayHost,
  importAppBookmarks,
  parseBookmarkFileContent,
  type AppGroup,
  type AppItem,
  type DiscoveredBookmark,
  type DiscoveredBookmarkSource,
  type ImportBookmarksResult,
} from '@/components/apps/api'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import {
  filterBookmarksForImport,
  normalizeBookmarkDedupKey,
  summarizeBookmarkFolders,
} from '@/lib/apps-bookmarks'

const MAX_IMPORT_BATCH = 2000
const INITIAL_VISIBLE_ROWS = 300

type ImportMode = 'local' | 'file'
type GroupMode = 'by_folder' | 'single'

export function BookmarkImportModal({
  open,
  onOpenChange,
  canScanLocal,
  groups,
  existingItems,
  onImported,
  onNotify,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  canScanLocal: boolean
  groups: AppGroup[]
  existingItems: AppItem[]
  onImported: (result: ImportBookmarksResult) => void
  onNotify: (msg: string, isError?: boolean) => void
}) {
  const fileInputRef = useRef<HTMLInputElement | null>(null)
  const [mode, setMode] = useState<ImportMode>(canScanLocal ? 'local' : 'file')
  const [sources, setSources] = useState<DiscoveredBookmarkSource[]>([])
  const [activeSourceId, setActiveSourceId] = useState('')
  const [scanningLocal, setScanningLocal] = useState(false)
  const [localError, setLocalError] = useState('')
  const [fileBookmarks, setFileBookmarks] = useState<DiscoveredBookmark[]>([])
  const [fileLabel, setFileLabel] = useState('')
  const [parsingFile, setParsingFile] = useState(false)
  const [fileError, setFileError] = useState('')
  const [dragActive, setDragActive] = useState(false)

  const [query, setQuery] = useState('')
  const [activeFolder, setActiveFolder] = useState('全部')
  const [groupMode, setGroupMode] = useState<GroupMode>('by_folder')
  const [targetGroupId, setTargetGroupId] = useState('')
  const [selectedIds, setSelectedIds] = useState<Set<string>>(() => new Set())
  const [showAllRows, setShowAllRows] = useState(false)
  const [importing, setImporting] = useState(false)

  useEffect(() => {
    if (!targetGroupId && groups.length > 0) {
      setTargetGroupId(groups[0].id)
    }
  }, [groups, targetGroupId])

  const existingUrlKeys = useMemo(() => {
    const set = new Set<string>()
    for (const item of existingItems) {
      if (item.kind !== 'web') continue
      const key = normalizeBookmarkDedupKey(item.target)
      if (key) set.add(key)
    }
    return set
  }, [existingItems])

  const selectFreshFromList = useCallback(
    (list: DiscoveredBookmark[]) => {
      const next = new Set<string>()
      for (const bm of list) {
        const key = normalizeBookmarkDedupKey(bm.url)
        if (key && existingUrlKeys.has(key)) continue
        next.add(bm.id)
        if (next.size >= MAX_IMPORT_BATCH) break
      }
      setSelectedIds(next)
      setActiveFolder('全部')
      setShowAllRows(false)
    },
    [existingUrlKeys],
  )

  const scanLocalBrowsers = useCallback(async () => {
    setScanningLocal(true)
    setLocalError('')
    try {
      const found = await discoverLocalBrowserBookmarks()
      setSources(found)
      if (found.length > 0) {
        setActiveSourceId(found[0].id)
        selectFreshFromList(found[0].bookmarks)
      } else {
        setActiveSourceId('')
        setSelectedIds(new Set())
      }
    } catch (err) {
      setLocalError(err instanceof Error ? err.message : '读取本机浏览器书签失败')
    } finally {
      setScanningLocal(false)
    }
  }, [selectFreshFromList])

  useEffect(() => {
    if (!open) return
    setQuery('')
    setActiveFolder('全部')
    setShowAllRows(false)
    const defaultMode: ImportMode = canScanLocal ? 'local' : 'file'
    setMode(defaultMode)
    if (defaultMode === 'local') {
      void scanLocalBrowsers()
    }
  }, [canScanLocal, open, scanLocalBrowsers])

  const activeSource = useMemo(
    () => sources.find((s) => s.id === activeSourceId) ?? sources[0] ?? null,
    [activeSourceId, sources],
  )

  const currentBookmarks = useMemo(() => {
    if (mode === 'local') {
      return activeSource?.bookmarks ?? []
    }
    return fileBookmarks
  }, [activeSource?.bookmarks, fileBookmarks, mode])

  const handleSelectSource = (src: DiscoveredBookmarkSource) => {
    setActiveSourceId(src.id)
    selectFreshFromList(src.bookmarks)
  }

  const handleSwitchMode = (nextMode: ImportMode) => {
    setMode(nextMode)
    setQuery('')
    if (nextMode === 'local') {
      if (sources.length === 0 && !scanningLocal) {
        void scanLocalBrowsers()
      } else if (activeSource) {
        selectFreshFromList(activeSource.bookmarks)
      }
    } else {
      selectFreshFromList(fileBookmarks)
    }
  }

  const processBookmarkFile = async (file: File) => {
    if (file.size > 8 * 1024 * 1024) {
      setFileError('书签文件超过 8MB 限制')
      return
    }
    setParsingFile(true)
    setFileError('')
    try {
      const text = await file.text()
      const parsed = await parseBookmarkFileContent(text, file.name)
      setFileBookmarks(parsed.bookmarks)
      setFileLabel(file.name || '已解析书签文件')
      selectFreshFromList(parsed.bookmarks)
    } catch (err) {
      setFileError(err instanceof Error ? err.message : '解析书签文件失败')
    } finally {
      setParsingFile(false)
    }
  }

  const handleDrop = (e: DragEvent<HTMLDivElement>) => {
    e.preventDefault()
    setDragActive(false)
    const dropped = e.dataTransfer.files?.[0]
    if (dropped) {
      void processBookmarkFile(dropped)
    }
  }

  const folderStats = useMemo(
    () => summarizeBookmarkFolders(currentBookmarks, existingUrlKeys, (b) => b.url),
    [currentBookmarks, existingUrlKeys],
  )

  const filteredBookmarks = useMemo(
    () => filterBookmarksForImport(currentBookmarks, query, activeFolder),
    [activeFolder, currentBookmarks, query],
  )

  const visibleBookmarks = useMemo(() => {
    if (showAllRows || filteredBookmarks.length <= INITIAL_VISIBLE_ROWS) {
      return filteredBookmarks
    }
    return filteredBookmarks.slice(0, INITIAL_VISIBLE_ROWS)
  }, [filteredBookmarks, showAllRows])

  const toggleItem = (id: string) => {
    setSelectedIds((prev) => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  const handleSelectVisibleFresh = () => {
    setSelectedIds((prev) => {
      const next = new Set(prev)
      for (const bm of filteredBookmarks) {
        const key = normalizeBookmarkDedupKey(bm.url)
        if (key && existingUrlKeys.has(key)) continue
        next.add(bm.id)
        if (next.size >= MAX_IMPORT_BATCH) break
      }
      return next
    })
  }

  const handleClearVisible = () => {
    const visibleSet = new Set(filteredBookmarks.map((b) => b.id))
    setSelectedIds((prev) => {
      const next = new Set(prev)
      for (const id of visibleSet) {
        next.delete(id)
      }
      return next
    })
  }

  const selectedEntries = useMemo(() => {
    return currentBookmarks
      .filter((bm) => selectedIds.has(bm.id))
      .slice(0, MAX_IMPORT_BATCH)
      .map((bm) => ({
        title: bm.title,
        url: bm.url,
        folder: bm.folder,
        folder_path: bm.folder_path,
      }))
  }, [currentBookmarks, selectedIds])

  const existingInSourceCount = useMemo(() => {
    let count = 0
    for (const bm of currentBookmarks) {
      const key = normalizeBookmarkDedupKey(bm.url)
      if (key && existingUrlKeys.has(key)) count += 1
    }
    return count
  }, [currentBookmarks, existingUrlKeys])

  const handleImport = async () => {
    if (selectedEntries.length === 0 || importing) return
    setImporting(true)
    try {
      const result = await importAppBookmarks({
        items: selectedEntries,
        group_mode: groupMode,
        target_group_id: groupMode === 'single' ? targetGroupId || groups[0]?.id : undefined,
        fallback_group_name: '浏览器书签',
        open_mode: 'embed',
        skip_duplicates: true,
      })
      onImported(result)
      onOpenChange(false)
    } catch (err) {
      onNotify(err instanceof Error ? err.message : '导入书签失败', true)
    } finally {
      setImporting(false)
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex max-h-[86vh] flex-col overflow-hidden sm:max-w-[760px]">
        <DialogHeader className="shrink-0">
          <DialogTitle className="flex items-center gap-2 text-[15px]">
            <Bookmark size={16} className="text-primary" />
            <span>一键导入浏览器书签</span>
            {currentBookmarks.length > 0 && (
              <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] font-normal text-muted-foreground tabular-nums">
                共 {currentBookmarks.length} 条
              </span>
            )}
          </DialogTitle>
          <DialogDescription className="text-[12.5px]">
            把 Chrome / Chromium / Edge 等常用书签一键收进 Astmora，自动按文件夹分组并跳过重复网址，点击即可在内置浏览器打开。
          </DialogDescription>
        </DialogHeader>

        {/* Source mode switcher */}
        <div className="flex shrink-0 flex-wrap items-center justify-between gap-2">
          <div className="inline-flex rounded-lg border border-border bg-muted/40 p-0.5 text-[12px]">
            {canScanLocal && (
              <button
                type="button"
                onClick={() => handleSwitchMode('local')}
                className={`inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 transition-colors ${
                  mode === 'local'
                    ? 'bg-background font-medium text-foreground shadow-2xs'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                <Sparkles size={12.5} />
                <span>本机浏览器自动读取</span>
              </button>
            )}
            <button
              type="button"
              onClick={() => handleSwitchMode('file')}
              className={`inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 transition-colors ${
                mode === 'file'
                  ? 'bg-background font-medium text-foreground shadow-2xs'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <FileUp size={12.5} />
              <span>上传 HTML / JSON 书签文件</span>
            </button>
          </div>

          {mode === 'local' && (
            <button
              type="button"
              onClick={() => void scanLocalBrowsers()}
              disabled={scanningLocal}
              className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border bg-background px-2.5 text-[12px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:opacity-50"
            >
              <RefreshCw size={12.5} className={scanningLocal ? 'animate-spin' : ''} />
              <span>重新检测</span>
            </button>
          )}
        </div>

        {/* Source details */}
        {mode === 'local' ? (
          sources.length > 0 ? (
            <div className="flex shrink-0 flex-wrap items-center gap-1.5">
              {sources.map((src) => {
                const active = activeSource?.id === src.id
                return (
                  <button
                    key={src.id}
                    type="button"
                    onClick={() => handleSelectSource(src)}
                    className={`inline-flex h-7 items-center gap-1.5 rounded-full border px-2.5 text-[11.5px] transition-colors ${
                      active
                        ? 'border-primary/45 bg-primary/12 font-medium text-primary'
                        : 'border-border/80 bg-card/70 text-muted-foreground hover:bg-accent hover:text-foreground'
                    }`}
                  >
                    <span>
                      {src.browser} · {src.profile}
                    </span>
                    <span className="text-[10.5px] opacity-75 tabular-nums">
                      ({src.bookmark_count})
                    </span>
                  </button>
                )
              })}
            </div>
          ) : null
        ) : (
          <div
            onDragOver={(e) => {
              e.preventDefault()
              setDragActive(true)
            }}
            onDragLeave={() => setDragActive(false)}
            onDrop={handleDrop}
            className={`flex shrink-0 flex-wrap items-center justify-between gap-3 rounded-lg border border-dashed px-3.5 py-2.5 transition-colors ${
              dragActive
                ? 'border-primary bg-primary/8'
                : 'border-border bg-muted/25 hover:border-border-accent'
            }`}
          >
            <input
              ref={fileInputRef}
              type="file"
              accept=".html,.htm,.json,text/html,application/json,*/*"
              className="hidden"
              onChange={(e) => {
                const f = e.target.files?.[0]
                e.target.value = ''
                if (f) void processBookmarkFile(f)
              }}
            />
            <div className="min-w-0 flex-1 space-y-0.5">
              <div className="text-[12.5px] font-medium text-foreground">
                {fileLabel ? `已加载：${fileLabel}` : '拖拽或选择导出的书签文件（HTML / Chrome Bookmarks）'}
              </div>
              <div className="text-[11px] text-muted-foreground">
                Chrome/Edge 书签管理器 (Ctrl+Shift+O) 点右上角「导出书签」即可获得 HTML 文件
              </div>
            </div>
            <button
              type="button"
              onClick={() => fileInputRef.current?.click()}
              disabled={parsingFile}
              className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-[12px] font-medium text-foreground hover:bg-accent disabled:opacity-50"
            >
              {parsingFile ? <Loader2 size={13} className="animate-spin" /> : <FileUp size={13} />}
              <span>选择文件</span>
            </button>
          </div>
        )}

        {/* Group placement + search toolbar */}
        {currentBookmarks.length > 0 && (
          <>
            <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 rounded-lg border border-border/70 bg-muted/20 px-2.5 py-2 text-[12px]">
              <div className="flex flex-wrap items-center gap-2">
                <span className="inline-flex items-center gap-1 text-muted-foreground">
                  <FolderTree size={13} />
                  <span>归类方式：</span>
                </span>
                <label className="inline-flex cursor-pointer items-center gap-1.5 text-foreground">
                  <input
                    type="radio"
                    name="bookmark-group-mode"
                    checked={groupMode === 'by_folder'}
                    onChange={() => setGroupMode('by_folder')}
                    className="accent-[var(--brand)]"
                  />
                  <span>按原文件夹自动建组</span>
                </label>
                <label className="inline-flex cursor-pointer items-center gap-1.5 text-foreground">
                  <input
                    type="radio"
                    name="bookmark-group-mode"
                    checked={groupMode === 'single'}
                    onChange={() => setGroupMode('single')}
                    className="accent-[var(--brand)]"
                  />
                  <span>全部放进指定分组</span>
                </label>
                {groupMode === 'single' && (
                  <select
                    value={targetGroupId}
                    onChange={(e) => setTargetGroupId(e.target.value)}
                    aria-label="指定导入分组"
                    className="h-7 rounded-md border border-border-accent/90 bg-card/85 px-2 text-[12px] text-foreground outline-none dark:bg-input/70"
                  >
                    {groups.map((g) => (
                      <option key={g.id} value={g.id}>
                        {g.name}
                      </option>
                    ))}
                  </select>
                )}
              </div>
              <span className="text-[11px] text-muted-foreground">
                导入后默认在内置浏览器打开
              </span>
            </div>

            <div className="flex shrink-0 flex-wrap items-center gap-2">
              <div className="relative min-w-[200px] flex-1">
                <Search
                  size={13.5}
                  className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground"
                />
                <Input
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder="搜索书签标题、网址或文件夹…"
                  className="h-8 pl-8 text-[12.5px]"
                />
              </div>
              <button
                type="button"
                onClick={handleSelectVisibleFresh}
                className="inline-flex h-8 items-center rounded-md border border-border bg-background px-2.5 text-[11.5px] text-foreground hover:bg-accent"
              >
                全选当前新增
              </button>
              <button
                type="button"
                onClick={handleClearVisible}
                className="inline-flex h-8 items-center rounded-md border border-border bg-background px-2.5 text-[11.5px] text-muted-foreground hover:bg-accent hover:text-foreground"
              >
                取消当前选中
              </button>
            </div>

            {/* Folder filter pills */}
            {folderStats.length > 1 && (
              <div className="flex max-h-16 shrink-0 flex-wrap gap-1.5 overflow-y-auto pr-1">
                <button
                  type="button"
                  onClick={() => {
                    setActiveFolder('全部')
                    setShowAllRows(false)
                  }}
                  className={`rounded-full px-2.5 py-0.5 text-[11.5px] transition-colors ${
                    activeFolder === '全部'
                      ? 'bg-foreground font-medium text-background'
                      : 'bg-muted/60 text-muted-foreground hover:bg-accent hover:text-foreground'
                  }`}
                >
                  全部 ({currentBookmarks.length})
                </button>
                {folderStats.map((fs) => (
                  <button
                    key={fs.folder}
                    type="button"
                    onClick={() => {
                      setActiveFolder(fs.folder)
                      setShowAllRows(false)
                    }}
                    className={`rounded-full px-2.5 py-0.5 text-[11.5px] transition-colors ${
                      activeFolder === fs.folder
                        ? 'bg-foreground font-medium text-background'
                        : 'bg-muted/60 text-muted-foreground hover:bg-accent hover:text-foreground'
                    }`}
                  >
                    {fs.folder} ({fs.total})
                  </button>
                ))}
              </div>
            )}
          </>
        )}

        {/* Bookmark checklist */}
        <div className="min-h-[220px] flex-1 overflow-y-auto pr-1">
          {mode === 'local' && scanningLocal ? (
            <div className="flex h-48 items-center justify-center gap-2 text-[13px] text-muted-foreground">
              <Loader2 size={16} className="animate-spin" />
              <span>正在扫描本机 Chrome / Chromium / Edge 书签…</span>
            </div>
          ) : mode === 'local' && localError ? (
            <div className="flex h-48 flex-col items-center justify-center gap-2 text-center">
              <p className="max-w-md text-[12.5px] text-destructive">{localError}</p>
              <Button type="button" variant="outline" size="sm" onClick={() => setMode('file')}>
                改用上传 HTML/JSON 文件
              </Button>
            </div>
          ) : mode === 'local' && sources.length === 0 ? (
            <div className="flex h-48 flex-col items-center justify-center gap-2 text-center text-[12.5px] text-muted-foreground">
              <p>未检测到本机 Chrome / Chromium / Edge 书签文件</p>
              <Button type="button" variant="outline" size="sm" onClick={() => setMode('file')}>
                上传导出的书签 HTML / JSON 文件
              </Button>
            </div>
          ) : mode === 'file' && fileError ? (
            <div className="flex h-48 items-center justify-center text-center text-[12.5px] text-destructive">
              {fileError}
            </div>
          ) : currentBookmarks.length === 0 ? (
            <div className="flex h-48 items-center justify-center text-[12.5px] text-muted-foreground">
              请选择或拖入导出的浏览器书签文件
            </div>
          ) : filteredBookmarks.length === 0 ? (
            <div className="flex h-48 items-center justify-center text-[12.5px] text-muted-foreground">
              当前搜索或筛选下没有匹配的书签
            </div>
          ) : (
            <div className="space-y-1.5">
              {visibleBookmarks.map((bm) => {
                const key = normalizeBookmarkDedupKey(bm.url)
                const alreadyExists = Boolean(key && existingUrlKeys.has(key))
                const checked = selectedIds.has(bm.id)
                const host = extractDisplayHost(bm.url)
                return (
                  <label
                    key={bm.id}
                    className={`flex cursor-pointer items-center gap-2.5 rounded-lg border px-2.5 py-2 transition-colors ${
                      checked
                        ? 'border-primary/40 bg-primary/6'
                        : 'border-border/70 bg-card/60 hover:border-border-accent hover:bg-card'
                    }`}
                  >
                    <input
                      type="checkbox"
                      checked={checked}
                      onChange={() => toggleItem(bm.id)}
                      className="size-3.5 shrink-0 accent-[var(--brand)]"
                    />
                    <div className="flex size-7 shrink-0 items-center justify-center rounded-md border border-border/70 bg-muted/50 text-muted-foreground">
                      <Globe size={13} />
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="truncate text-[12.5px] font-medium text-foreground">
                          {bm.title}
                        </span>
                        {alreadyExists && (
                          <span className="inline-flex shrink-0 items-center gap-0.5 rounded bg-emerald-500/12 px-1.5 py-0.5 text-[10px] font-medium text-emerald-500">
                            <Check size={10} />
                            已存在
                          </span>
                        )}
                      </div>
                      <div className="truncate text-[11px] text-muted-foreground">
                        {host} · {bm.url}
                      </div>
                    </div>
                    <span className="max-w-[130px] shrink-0 truncate rounded-md border border-border/70 bg-muted/40 px-2 py-0.5 text-[10.5px] text-muted-foreground">
                      {bm.folder}
                    </span>
                  </label>
                )
              })}
              {filteredBookmarks.length > visibleBookmarks.length && (
                <div className="pt-2 text-center">
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    onClick={() => setShowAllRows(true)}
                  >
                    显示全部剩余 {filteredBookmarks.length - visibleBookmarks.length} 条书签
                  </Button>
                </div>
              )}
            </div>
          )}
        </div>

        <DialogFooter className="shrink-0 flex-wrap items-center justify-between gap-2 border-t border-border/70 pt-3 sm:justify-between">
          <div className="text-[11.5px] text-muted-foreground tabular-nums">
            {currentBookmarks.length > 0 ? (
              <>
                已勾选 <span className="font-medium text-foreground">{selectedEntries.length}</span> 条
                {existingInSourceCount > 0 && (
                  <span>（默认已跳过 {existingInSourceCount} 条重复）</span>
                )}
                {currentBookmarks.length > MAX_IMPORT_BATCH && (
                  <span> · 单次上限 {MAX_IMPORT_BATCH} 条</span>
                )}
              </>
            ) : (
              <span>支持 Chrome / Edge / Brave / Firefox 导出书签</span>
            )}
          </div>
          <div className="flex items-center gap-2">
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => onOpenChange(false)}
              disabled={importing}
            >
              取消
            </Button>
            <Button
              type="button"
              size="sm"
              disabled={selectedEntries.length === 0 || importing}
              onClick={() => void handleImport()}
            >
              {importing ? (
                <>
                  <Loader2 size={13} className="mr-1.5 animate-spin" />
                  导入中…
                </>
              ) : (
                `一键导入 (${selectedEntries.length})`
              )}
            </Button>
          </div>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
