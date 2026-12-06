import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  ArrowLeft,
  BookOpenCheck,
  Code2,
  Download,
  Eye,
  FilePlus,
  Folder,
  FolderOpen,
  FolderPlus,
  LayoutGrid,
  List,
  RefreshCw,
  Save,
  Upload,
} from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'

import { FileExplorerViews } from '@/components/files/FileExplorerViews'
import { ViewerHost } from '@/components/files/viewers/ViewerHost'
import {
  chunkedUploadFileApi,
  createFileApi,
  joinFilePath,
  mkdirApi,
  parentFilePath,
  renameFileApi,
  type DroppedUploadItem,
  type ExtendedFileEntry,
  type FileSortField,
  type FileViewMode,
} from '@/lib/file-ops'
import {
  isExternalProjectDir,
  listProjectFilesApi,
  mkdirProjectFileApi,
  projectFileRawHref,
  readProjectFileContentApi,
  renameProjectFileApi,
  syncDirToLibraryApi,
  updateProjectApi,
  writeProjectFileApi,
  type ProjectRecord,
} from '@/lib/project-api'
import { apiUrl } from '@/server-base'

async function listInternalDir(
  dirPath: string,
  sort: FileSortField,
  desc: boolean,
): Promise<ExtendedFileEntry[]> {
  const params = new URLSearchParams({
    path: dirPath,
    sort,
    descending: desc ? 'true' : 'false',
    limit: '500',
    offset: '0',
  })
  const res = await fetch(apiUrl(`/api/files?${params.toString()}`), { cache: 'no-store' })
  if (!res.ok) throw new Error('无法读取项目目录')
  const body = (await res.json()) as { items?: Array<Record<string, unknown>> }
  const raw = Array.isArray(body.items) ? body.items : []
  return raw.flatMap((row): ExtendedFileEntry[] => {
    if (typeof row.name !== 'string' || typeof row.path !== 'string') return []
    if (row.kind !== 'file' && row.kind !== 'directory') return []
    return [
      {
        name: row.name,
        path: row.path,
        kind: row.kind,
        size: typeof row.size === 'number' ? row.size : 0,
        modifiedAt: typeof row.modified_at === 'string' ? row.modified_at : '',
        revision: typeof row.revision === 'string' ? row.revision : '',
        starred: row.starred === true,
        tags: Array.isArray(row.tags) ? row.tags.filter((t): t is string => typeof t === 'string') : [],
        lockedBy: typeof row.locked_by === 'string' ? row.locked_by : null,
      },
    ]
  })
}

function isImageName(name: string): boolean {
  return /\.(png|jpe?g|gif|webp|svg|bmp|avif|ico)$/i.test(name)
}

function isMarkdownName(name: string): boolean {
  return /\.(md|markdown)$/i.test(name)
}

function isPdfName(name: string): boolean {
  return /\.pdf$/i.test(name)
}

export function ProjectFilesView({
  project,
  onProjectUpdated,
}: {
  project: ProjectRecord
  onProjectUpdated: () => void
}) {
  const navigate = useNavigate()
  const qc = useQueryClient()
  const isExternal = isExternalProjectDir(project.workspace_dir)

  const [wsInput, setWsInput] = useState(project.workspace_dir || `projects/${project.name}`)
  const [binding, setBinding] = useState(false)
  const [bindErr, setBindErr] = useState('')
  const [curDir, setCurDir] = useState(() => (isExternal ? '' : project.workspace_dir))
  const [openFile, setOpenFile] = useState<ExtendedFileEntry | null>(null)
  const [viewMode, setViewMode] = useState<FileViewMode>('list')
  const [sortField, setSortField] = useState<FileSortField>('name')
  const [sortDesc, setSortDesc] = useState(false)
  const [selectedPaths, setSelectedPaths] = useState<Set<string>>(() => new Set())
  const [creatingKind, setCreatingKind] = useState<'file' | 'folder' | null>(null)
  const [createName, setCreateName] = useState('')
  const [notice, setNotice] = useState('')
  const [syncingKb, setSyncingKb] = useState(false)

  // External file preview/edit state
  const [extEditContent, setExtEditContent] = useState('')
  const [extDirty, setExtDirty] = useState(false)
  const [extSaving, setExtSaving] = useState(false)
  const [extMdPreview, setExtMdPreview] = useState(true)

  const uploadInputRef = useRef<HTMLInputElement>(null)

  useEffect(() => {
    setCurDir(isExternalProjectDir(project.workspace_dir) ? '' : project.workspace_dir)
    setOpenFile(null)
  }, [project.id, project.workspace_dir])

  const activeDir = isExternal ? curDir : curDir || project.workspace_dir

  const dirQuery = useQuery({
    queryKey: ['project-files', project.id, isExternal, activeDir, sortField, sortDesc],
    queryFn: async (): Promise<ExtendedFileEntry[]> => {
      if (isExternal) {
        const res = await listProjectFilesApi(project.id, activeDir, sortField, sortDesc)
        return res.items.map((it) => ({
          name: it.name,
          path: it.path,
          kind: it.kind,
          size: it.size,
          modifiedAt: it.modified_at,
          revision: it.revision,
          starred: it.starred,
          tags: it.tags,
          lockedBy: it.locked_by,
        }))
      }
      return listInternalDir(activeDir, sortField, sortDesc)
    },
    enabled: Boolean(project.workspace_dir),
    staleTime: 8_000,
  })

  const extFileQuery = useQuery({
    queryKey: ['project-ext-file', project.id, openFile?.path ?? ''],
    queryFn: () => readProjectFileContentApi(project.id, openFile!.path),
    enabled:
      Boolean(openFile) &&
      isExternal &&
      !isImageName(openFile?.name ?? '') &&
      !isPdfName(openFile?.name ?? ''),
    staleTime: 5_000,
  })

  useEffect(() => {
    if (extFileQuery.data && !extFileQuery.data.is_binary && !extFileQuery.data.too_large) {
      setExtEditContent(extFileQuery.data.content)
      setExtDirty(false)
      setExtMdPreview(isMarkdownName(extFileQuery.data.name))
    }
  }, [extFileQuery.data])

  if (!project.workspace_dir) {
    return (
      <div className="flex flex-1 items-center justify-center p-6">
        <div className="w-full max-w-md space-y-4 rounded-2xl border border-border bg-card/70 p-6 text-center text-xs">
          <FolderOpen size={32} className="mx-auto text-brand" />
          <div className="space-y-1">
            <h3 className="text-sm font-medium text-foreground">绑定项目文件目录</h3>
            <p className="text-muted-foreground">
              支持绑定本机绝对路径（例如{' '}
              <code className="font-mono text-foreground">/path/to/workspace/projects/my-app</code>
              ）或工作区相对路径（<code className="font-mono text-foreground">projects/my-app</code>）。
            </p>
          </div>
          <input
            value={wsInput}
            onChange={(e) => setWsInput(e.target.value)}
            placeholder="/path/to/workspace/projects/my-app 或 projects/my-app"
            className="h-9 w-full rounded-lg border border-border bg-background px-3 font-mono text-xs outline-none"
          />
          {bindErr && <p className="text-destructive">{bindErr}</p>}
          <button
            type="button"
            disabled={binding}
            onClick={async () => {
              const raw = wsInput.trim()
              if (!raw) return
              setBinding(true)
              setBindErr('')
              try {
                const updated = await updateProjectApi(project.id, {
                  workspace_dir: raw,
                  init_workspace_dir: !isExternalProjectDir(raw),
                })
                setCurDir(isExternalProjectDir(updated.workspace_dir) ? '' : updated.workspace_dir)
                onProjectUpdated()
              } catch (e) {
                setBindErr(e instanceof Error ? e.message : '绑定失败')
              } finally {
                setBinding(false)
              }
            }}
            className="inline-flex h-9 w-full items-center justify-center gap-1.5 rounded-lg bg-primary px-4 text-xs font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-45"
          >
            <FolderPlus size={14} />
            <span>{binding ? '正在绑定…' : '绑定项目目录'}</span>
          </button>
        </div>
      </div>
    )
  }

  const invalidate = () => {
    void qc.invalidateQueries({ queryKey: ['project-files'] })
    void qc.invalidateQueries({ queryKey: ['project-ext-file'] })
    void qc.invalidateQueries({ queryKey: ['files'] })
  }

  const handleDropFiles = async (targetDir: string, items: DroppedUploadItem[]) => {
    if (isExternal) {
      for (const item of items) {
        const sub = item.relDir.replace(/^\/+|\/+$/g, '')
        const baseDir = sub ? joinFilePath(targetDir, sub) : targetDir
        const destPath = joinFilePath(baseDir, item.file.name)
        const text = await item.file.text()
        await writeProjectFileApi(project.id, destPath, text)
      }
    } else {
      for (const item of items) {
        const sub = item.relDir.replace(/^\/+|\/+$/g, '')
        const destDir = sub ? joinFilePath(targetDir, sub) : targetDir
        await chunkedUploadFileApi(destDir, item.file)
      }
    }
    setNotice(`已导入 ${items.length} 个文件`)
    invalidate()
  }

  const handleSyncDocsToLibrary = async () => {
    setSyncingKb(true)
    setNotice('')
    try {
      const targetDir = isExternal
        ? activeDir
          ? `${project.workspace_dir}/${activeDir}`
          : project.workspace_dir
        : activeDir
      const res = await syncDirToLibraryApi(`proj-${project.id}`, targetDir, project.name)
      setNotice(
        `已同步到资料库：新增/更新 ${res.report.added_or_updated ?? 0} 篇，未变化 ${
          res.report.unchanged ?? 0
        } 篇`,
      )
    } catch (e) {
      setNotice(e instanceof Error ? `同步失败：${e.message}` : '同步失败')
    } finally {
      setSyncingKb(false)
    }
  }

  if (openFile) {
    if (!isExternal) {
      return (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          <div className="flex h-9 shrink-0 items-center justify-between border-b border-border bg-card/35 px-3 text-xs">
            <button
              type="button"
              onClick={() => setOpenFile(null)}
              className="inline-flex items-center gap-1 rounded px-2 py-1 text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <ArrowLeft size={13} />
              <span>返回文件列表</span>
            </button>
            <span className="truncate font-mono text-foreground">{openFile.path}</span>
            <button
              type="button"
              onClick={() =>
                void navigate({ to: '/files', search: { path: openFile.path, client: '' } })
              }
              className="rounded border border-border px-2 py-0.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              在文件管理中打开
            </button>
          </div>
          <ViewerHost
            client=""
            path={openFile.path}
            name={openFile.name}
            size={openFile.size}
            onSaved={invalidate}
            onExtracted={invalidate}
            renderCodeOrMarkdown={({ text }) => (
              <pre className="h-full overflow-auto p-4 font-mono text-xs leading-relaxed text-foreground">
                {text.content}
              </pre>
            )}
          />
        </div>
      )
    }

    const isImg = isImageName(openFile.name)
    const isPdf = isPdfName(openFile.name)
    const isMd = isMarkdownName(openFile.name)
    const extData = extFileQuery.data

    return (
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        <div className="flex h-10 shrink-0 items-center justify-between gap-2 border-b border-border bg-card/35 px-4 text-xs">
          <button
            type="button"
            onClick={() => setOpenFile(null)}
            className="inline-flex items-center gap-1 rounded px-2 py-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <ArrowLeft size={13} />
            <span>返回文件列表</span>
          </button>
          <span className="truncate font-mono text-foreground">
            {project.workspace_dir}/{openFile.path}
          </span>
          <div className="flex items-center gap-1.5">
            {isMd && extData && !extData.is_binary && !extData.too_large && (
              <button
                type="button"
                onClick={() => setExtMdPreview((v) => !v)}
                className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 text-muted-foreground hover:bg-accent hover:text-foreground"
              >
                {extMdPreview ? <Code2 size={12.5} /> : <Eye size={12.5} />}
                <span>{extMdPreview ? '源码编辑' : '渲染预览'}</span>
              </button>
            )}
            {!isImg && !isPdf && extData && !extData.is_binary && !extData.too_large && (
              <button
                type="button"
                disabled={extSaving || !extDirty}
                onClick={async () => {
                  setExtSaving(true)
                  try {
                    await writeProjectFileApi(project.id, openFile.path, extEditContent)
                    setExtDirty(false)
                    setNotice(`已保存 ${openFile.name}`)
                    invalidate()
                  } finally {
                    setExtSaving(false)
                  }
                }}
                className="inline-flex h-7 items-center gap-1 rounded bg-primary px-2.5 font-medium text-primary-foreground disabled:opacity-45"
              >
                <Save size={12.5} />
                <span>{extSaving ? '保存中…' : extDirty ? '保存*' : '已保存'}</span>
              </button>
            )}
            <a
              href={projectFileRawHref(project.id, openFile.path, true)}
              download={openFile.name}
              className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <Download size={12.5} />
              <span>下载</span>
            </a>
          </div>
        </div>

        <div className="flex min-h-0 flex-1 overflow-auto bg-background">
          {isImg ? (
            <div className="flex flex-1 items-center justify-center p-6">
              <img
                src={projectFileRawHref(project.id, openFile.path)}
                alt={openFile.name}
                className="max-h-full max-w-full rounded-lg border border-border object-contain"
              />
            </div>
          ) : isPdf ? (
            <iframe
              src={projectFileRawHref(project.id, openFile.path)}
              title={openFile.name}
              className="h-full w-full border-0"
            />
          ) : extFileQuery.isLoading ? (
            <div className="p-6 text-xs text-muted-foreground">正在读取文件…</div>
          ) : !extData ? (
            <div className="p-6 text-xs text-destructive">读取文件失败</div>
          ) : extData.is_binary || extData.too_large ? (
            <div className="flex flex-1 flex-col items-center justify-center gap-3 p-6 text-xs text-muted-foreground">
              <p>
                {extData.too_large
                  ? '文件超过 2MB 在线预览限制，请下载查看。'
                  : `二进制文件 (${extData.mime}) 不支持文本编辑。`}
              </p>
              <a
                href={projectFileRawHref(project.id, openFile.path, true)}
                download={openFile.name}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-primary px-3 font-medium text-primary-foreground"
              >
                <Download size={13} />
                <span>下载原文件</span>
              </a>
            </div>
          ) : isMd && extMdPreview ? (
            <article className="library-prose mx-auto w-full max-w-4xl px-8 py-6 text-[14px]">
              <ReactMarkdown remarkPlugins={[remarkGfm]}>{extEditContent}</ReactMarkdown>
            </article>
          ) : (
            <textarea
              value={extEditContent}
              onChange={(e) => {
                setExtEditContent(e.target.value)
                setExtDirty(true)
              }}
              spellCheck={false}
              className="h-full w-full resize-none bg-background px-5 py-4 font-mono text-xs leading-relaxed text-foreground outline-none"
            />
          )}
        </div>
      </div>
    )
  }

  const inSubdir = isExternal
    ? Boolean(activeDir)
    : activeDir !== project.workspace_dir && activeDir.startsWith(`${project.workspace_dir}/`)
  const displayPath = isExternal
    ? activeDir
      ? `${project.workspace_dir}/${activeDir}`
      : project.workspace_dir
    : activeDir

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <input
        ref={uploadInputRef}
        type="file"
        multiple
        className="hidden"
        onChange={(e) => {
          const fl = e.target.files
          if (!fl || fl.length === 0) return
          const items: DroppedUploadItem[] = Array.from(fl).map((file) => ({
            file,
            relDir: '',
          }))
          void handleDropFiles(activeDir, items)
          e.target.value = ''
        }}
      />
      <div className="flex h-10 shrink-0 items-center gap-2 border-b border-border bg-card/30 px-4 text-xs">
        {inSubdir && (
          <button
            type="button"
            onClick={() => setCurDir(parentFilePath(activeDir))}
            className="inline-flex items-center gap-1 rounded border border-border px-2 py-1 hover:bg-accent"
          >
            <ArrowLeft size={12.5} />
            <span>上级</span>
          </button>
        )}
        <div className="flex min-w-0 flex-1 items-center gap-1.5 font-mono text-muted-foreground">
          <Folder size={13.5} className="shrink-0 text-brand" />
          <span className="truncate text-foreground">{displayPath}</span>
        </div>
        {notice && <span className="shrink-0 text-emerald-400">{notice}</span>}
        <button
          type="button"
          disabled={syncingKb}
          onClick={() => void handleSyncDocsToLibrary()}
          title="将当前目录下 Markdown / 文本同步到资料库知识库"
          className="inline-flex h-7 shrink-0 items-center gap-1 rounded border border-border px-2 hover:bg-accent disabled:opacity-50"
        >
          <BookOpenCheck size={12.5} className="text-brand" />
          <span className="hidden md:inline">{syncingKb ? '同步中…' : '同步到资料库'}</span>
        </button>
        <button
          type="button"
          onClick={() => {
            setCreatingKind('file')
            setCreateName('')
          }}
          className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 hover:bg-accent"
        >
          <FilePlus size={12.5} />
          <span>新建文件</span>
        </button>
        <button
          type="button"
          onClick={() => {
            setCreatingKind('folder')
            setCreateName('')
          }}
          className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 hover:bg-accent"
        >
          <FolderPlus size={12.5} />
          <span>新建文件夹</span>
        </button>
        <button
          type="button"
          onClick={() => uploadInputRef.current?.click()}
          className="inline-flex h-7 items-center gap-1 rounded border border-border px-2 hover:bg-accent"
        >
          <Upload size={12.5} />
          <span>上传</span>
        </button>
        <div className="inline-flex overflow-hidden rounded-md border border-border">
          <button
            type="button"
            onClick={() => setViewMode('list')}
            className={`p-1.5 ${viewMode === 'list' ? 'bg-accent text-foreground' : 'text-muted-foreground'}`}
          >
            <List size={12.5} />
          </button>
          <button
            type="button"
            onClick={() => setViewMode('grid')}
            className={`border-s border-border p-1.5 ${viewMode === 'grid' ? 'bg-accent text-foreground' : 'text-muted-foreground'}`}
          >
            <LayoutGrid size={12.5} />
          </button>
        </div>
        <button
          type="button"
          onClick={invalidate}
          className="inline-flex size-7 items-center justify-center rounded border border-border text-muted-foreground hover:bg-accent"
        >
          <RefreshCw size={12.5} />
        </button>
        {!isExternal && (
          <button
            type="button"
            onClick={() =>
              void navigate({ to: '/files', search: { path: activeDir, client: '' } })
            }
            className="rounded border border-border px-2 py-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            完整工作台
          </button>
        )}
      </div>

      {creatingKind && (
        <form
          onSubmit={async (e) => {
            e.preventDefault()
            const name = createName.trim()
            if (!name) return
            const target = joinFilePath(activeDir, name)
            if (isExternal) {
              if (creatingKind === 'folder') await mkdirProjectFileApi(project.id, target)
              else await writeProjectFileApi(project.id, target, '')
            } else {
              if (creatingKind === 'folder') await mkdirApi('', target)
              else await createFileApi('', target, '')
            }
            setCreatingKind(null)
            setCreateName('')
            invalidate()
          }}
          className="flex items-center gap-2 border-b border-border bg-card px-4 py-2 text-xs"
        >
          <span>{creatingKind === 'folder' ? '新文件夹名：' : '新文件名：'}</span>
          <input
            autoFocus
            value={createName}
            onChange={(e) => setCreateName(e.target.value)}
            className="h-7 flex-1 rounded border border-border bg-background px-2 font-mono outline-none"
          />
          <button type="submit" className="h-7 rounded bg-primary px-3 text-primary-foreground">
            创建
          </button>
          <button
            type="button"
            onClick={() => setCreatingKind(null)}
            className="h-7 rounded border border-border px-2 text-muted-foreground"
          >
            取消
          </button>
        </form>
      )}

      <FileExplorerViews
        client=""
        dirPath={activeDir}
        items={dirQuery.data ?? []}
        loading={dirQuery.isLoading}
        viewMode={viewMode}
        sortField={sortField}
        sortDesc={sortDesc}
        selectedPaths={selectedPaths}
        onToggleSelect={(p, add) =>
          setSelectedPaths((prev) => {
            const next = add ? new Set(prev) : new Set<string>()
            if (add && next.has(p)) next.delete(p)
            else next.add(p)
            return next
          })
        }
        onRangeSelect={(p) => setSelectedPaths(new Set([p]))}
        onOpenEntry={(entry) => {
          if (entry.kind === 'directory') setCurDir(entry.path)
          else setOpenFile(entry)
        }}
        onContextMenu={() => {}}
        onChangeSort={(f) => {
          if (sortField === f) setSortDesc((v) => !v)
          else {
            setSortField(f)
            setSortDesc(false)
          }
        }}
        onMoveEntryIntoDir={async (src, destDir) => {
          const base = src.split('/').pop()
          if (!base) return
          if (isExternal) {
            await renameProjectFileApi(project.id, src, joinFilePath(destDir, base))
          } else {
            await renameFileApi('', src, joinFilePath(destDir, base))
          }
          invalidate()
        }}
        onDropLocalFiles={(destDir, items) => void handleDropFiles(destDir, items)}
      />
    </div>
  )
}
