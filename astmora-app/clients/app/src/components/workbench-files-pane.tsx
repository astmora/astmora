import {
  ChevronDown,
  ChevronRight,
  ClipboardPaste,
  Copy,
  CopyPlus,
  Download,
  ExternalLink,
  Eye,
  EyeOff,
  FilePlus,
  FileText,
  Folder,
  FolderInput,
  FolderOpen,
  FolderPlus,
  Link2,
  MessageSquarePlus,
  Pencil,
  Pin,
  PinOff,
  RotateCw,
  Scissors,
  Search,
  SquarePen,
  Trash2,
  Upload,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import {
  FileActionContextMenu,
  FileActionDialog,
  type ContextMenuEntry,
  type FileDialogEntry,
  type FileDialogState,
} from '@/components/file-context-menu'
import { copyTextToClipboard, SubtleFileIcon } from '@/components/markdown-code'
import {
  copyFileApi,
  createFileApi,
  deleteFileApi,
  downloadFileApi,
  isDriveListRoot,
  isWindowsDriveRoot,
  joinFilePath,
  mkdirApi,
  normalizeDisplayPath,
  parentFilePath,
  renameFileApi,
  suggestDuplicateName,
  uploadFileApi,
  useFileClipboard,
} from '@/lib/file-ops'
import { apiUrl } from '@/server-base'

type DirItem = {
  name: string
  path: string
  kind: 'file' | 'directory'
  size: number
  revision: string
}

export type WorkbenchFileMutation =
  | { kind: 'renamed'; from: string; to: string; entryKind: 'file' | 'directory' }
  | { kind: 'deleted'; path: string }

function remoteClientId(workClient: string) {
  const trimmed = workClient.trim()
  if (!trimmed || trimmed === 'server' || trimmed === 'local') return ''
  return trimmed
}

function formatCompactSize(size: number) {
  if (size <= 0) return ''
  if (size < 1024) return `${size} B`
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(size >= 10 * 1024 ? 0 : 1)} K`
  return `${(size / 1024 / 1024).toFixed(1)} M`
}

async function fetchDirectoryListing(
  clientId: string,
  path: string,
  skipInternalSessions = false,
  showHidden = false,
): Promise<DirItem[]> {
  const params = new URLSearchParams({
    path,
    q: '',
    sort: 'name',
    descending: 'false',
    limit: '500',
    offset: '0',
  })
  const endpoint = clientId
    ? apiUrl(`/api/clients/${encodeURIComponent(clientId)}/files?${params}`)
    : apiUrl(`/api/files?${params}`)
  const response = await fetch(endpoint, { cache: 'no-store' })
  if (!response.ok) return []
  const body = (await response.json().catch(() => null)) as { items?: unknown } | null
  if (!body || !Array.isArray(body.items)) return []
  const items: DirItem[] = []
  for (const raw of body.items) {
    if (!raw || typeof raw !== 'object') continue
    const row = raw as Record<string, unknown>
    if (typeof row.name !== 'string' || typeof row.path !== 'string' || typeof row.kind !== 'string') {
      continue
    }
    if (!showHidden && row.name.startsWith('.')) continue
    if (skipInternalSessions && row.name === 'sessions') continue
    items.push({
      name: row.name,
      path: row.path,
      kind: row.kind === 'directory' ? 'directory' : 'file',
      size: typeof row.size === 'number' ? row.size : 0,
      revision: typeof row.revision === 'string' ? row.revision : '',
    })
  }
  items.sort((left, right) => {
    if (left.kind !== right.kind) return left.kind === 'directory' ? -1 : 1
    return left.name.localeCompare(right.name, 'zh')
  })
  return items
}

type ContextMenuState =
  | { kind: 'entry'; x: number; y: number; entry: DirItem }
  | { kind: 'background'; x: number; y: number }

export function WorkbenchFilesPane({
  agentId,
  agentWorkspace,
  agentRelRoot,
  workClient,
  activeFilePath,
  onSelectFile,
  onOpenInFilesApp,
  onInsertContext,
  onFileMutated,
  onBindWorkspace,
  visible,
}: {
  agentId: string
  agentWorkspace?: string
  agentRelRoot: string
  workClient: string
  activeFilePath?: string
  onSelectFile: (path: string, kind: 'file' | 'directory', opts?: { edit?: boolean }) => void
  onOpenInFilesApp: (path: string) => void
  onInsertContext?: (text: string) => void
  onFileMutated?: (event: WorkbenchFileMutation) => void
  onBindWorkspace?: (dirPath: string) => Promise<void>
  visible: boolean
}) {
  const clientId = remoteClientId(workClient)
  const normalizedAgentWorkspace = normalizeDisplayPath(agentWorkspace ?? '')
  const boundRoot = clientId ? normalizedAgentWorkspace : normalizeDisplayPath(agentRelRoot)
  const isOutOfRootLocalWorkspace = Boolean(!clientId && normalizedAgentWorkspace && !boundRoot)
  const [browseFullRoot, setBrowseFullRoot] = useState(false)
  const rootPath = boundRoot && !browseFullRoot ? boundRoot : ''

  const [filter, setFilter] = useState('')
  const [showHidden, setShowHidden] = useState(false)
  const [dirs, setDirs] = useState<Record<string, DirItem[]>>({})
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set())
  const [loadingPaths, setLoadingPaths] = useState<ReadonlySet<string>>(() => new Set())
  const [loadedOnce, setLoadedOnce] = useState(false)
  const [contextMenu, setContextMenu] = useState<ContextMenuState | null>(null)
  const [dialog, setDialog] = useState<FileDialogState | null>(null)
  const [toast, setToast] = useState<{ text: string; error?: boolean } | null>(null)
  const [bindingWorkspace, setBindingWorkspace] = useState(false)
  const [clipboard, setClipboard] = useFileClipboard()

  const uploadInputRef = useRef<HTMLInputElement>(null)
  const uploadTargetDirRef = useRef<string>(rootPath)

  const notify = useCallback((text: string, error = false) => {
    setToast({ text, error })
  }, [])

  useEffect(() => {
    setBrowseFullRoot(false)
  }, [agentId, clientId, boundRoot])

  const handleBindWorkspace = useCallback(
    async (dirPath: string, label?: string) => {
      if (!onBindWorkspace || bindingWorkspace) return
      const clean = normalizeDisplayPath(dirPath)
      setBindingWorkspace(true)
      try {
        await onBindWorkspace(clean)
        setBrowseFullRoot(false)
        notify(clean ? `已将「${label || clean}」设为工作目录` : '已取消工作目录绑定')
      } catch (cause) {
        notify(cause instanceof Error ? cause.message : '更新工作目录失败', true)
      } finally {
        setBindingWorkspace(false)
      }
    },
    [bindingWorkspace, notify, onBindWorkspace],
  )

  useEffect(() => {
    if (!toast) return
    const timer = window.setTimeout(() => setToast(null), toast.error ? 3200 : 2000)
    return () => window.clearTimeout(timer)
  }, [toast])

  const loadDir = useCallback(
    async (dirPath: string, hiddenOverride?: boolean) => {
      const hidden = hiddenOverride ?? showHidden
      setLoadingPaths((prev) => {
        const next = new Set(prev)
        next.add(dirPath)
        return next
      })
      try {
        const skipSessions =
          !clientId &&
          dirPath === rootPath &&
          (!rootPath || rootPath.startsWith('agents/'))
        const items = await fetchDirectoryListing(
          clientId,
          dirPath,
          skipSessions,
          hidden,
        )
        setDirs((prev) => ({ ...prev, [dirPath]: items }))
        return items
      } finally {
        setLoadingPaths((prev) => {
          const next = new Set(prev)
          next.delete(dirPath)
          return next
        })
      }
    },
    [clientId, rootPath, showHidden],
  )

  useEffect(() => {
    setDirs({})
    setExpanded(new Set())
    setFilter('')
    setLoadedOnce(false)
    setContextMenu(null)
    setDialog(null)
  }, [agentId, clientId, rootPath])

  useEffect(() => {
    if (!visible || loadedOnce) return
    setLoadedOnce(true)
    void loadDir(rootPath)
  }, [loadDir, loadedOnce, rootPath, visible])

  const refreshPaths = useCallback(
    async (paths: string[]) => {
      const unique = Array.from(new Set(paths))
      await Promise.all(unique.map((p) => loadDir(p)))
    },
    [loadDir],
  )

  const handleRefresh = useCallback(
    (hiddenOverride?: boolean) => {
      const paths = [rootPath, ...Array.from(expanded)]
      for (const dirPath of paths) {
        void loadDir(dirPath, hiddenOverride)
      }
    },
    [expanded, loadDir, rootPath],
  )

  const expandAndLoad = useCallback(
    (dirPath: string) => {
      if (dirPath !== rootPath) {
        setExpanded((prev) => {
          if (prev.has(dirPath)) return prev
          const next = new Set(prev)
          next.add(dirPath)
          return next
        })
      }
      void loadDir(dirPath)
    },
    [loadDir, rootPath],
  )

  const toggleDirectory = (dirPath: string) => {
    setExpanded((prev) => {
      const next = new Set(prev)
      if (next.has(dirPath)) {
        next.delete(dirPath)
        return next
      }
      next.add(dirPath)
      if (!dirs[dirPath]) {
        void loadDir(dirPath)
      }
      return next
    })
  }

  const rootItems = dirs[rootPath] ?? []
  const driveListRoot = useMemo(
    () => isDriveListRoot(clientId, rootPath, rootItems),
    [clientId, rootItems, rootPath],
  )
  const query = filter.trim().toLowerCase()

  const matchesFilter = useCallback(
    (item: DirItem): boolean => {
      if (!query) return true
      if (item.name.toLowerCase().includes(query) || item.path.toLowerCase().includes(query)) {
        return true
      }
      if (item.kind === 'directory') {
        const children = dirs[item.path]
        return Boolean(children?.some(matchesFilter))
      }
      return false
    },
    [dirs, query],
  )

  const visibleRootItems = useMemo(
    () => rootItems.filter(matchesFilter),
    [matchesFilter, rootItems],
  )

  const openUploadPicker = useCallback((targetDir: string) => {
    uploadTargetDirRef.current = targetDir
    uploadInputRef.current?.click()
  }, [])

  const handleUploadSelected = async (fileList: FileList | null) => {
    if (!fileList || fileList.length === 0) return
    const targetDir = uploadTargetDirRef.current
    const files = Array.from(fileList)
    let okCount = 0
    let lastErr = ''
    for (const file of files) {
      try {
        await uploadFileApi(clientId, targetDir, file)
        okCount += 1
      } catch (cause) {
        lastErr = cause instanceof Error ? cause.message : `上传 ${file.name} 失败`
      }
    }
    expandAndLoad(targetDir)
    if (lastErr && okCount === 0) {
      notify(lastErr, true)
    } else if (lastErr) {
      notify(`已上传 ${okCount}/${files.length} 个文件，部分失败：${lastErr}`, true)
    } else {
      notify(okCount === 1 ? `已上传 ${files[0].name}` : `已上传 ${okCount} 个文件`)
    }
  }

  const handleCreateFile = async (parentDir: string, name: string) => {
    const target = joinFilePath(parentDir, name)
    const created = await createFileApi(clientId, target, '')
    expandAndLoad(parentDir)
    notify(`已新建文件 ${name}`)
    onSelectFile(created.path, 'file', { edit: true })
  }

  const handleCreateFolder = async (parentDir: string, name: string) => {
    const target = joinFilePath(parentDir, name)
    await mkdirApi(clientId, target)
    expandAndLoad(parentDir)
    notify(`已新建文件夹 ${name}`)
  }

  const handleRename = async (entry: FileDialogEntry, newName: string) => {
    const parent = parentFilePath(entry.path)
    const nextPath = joinFilePath(parent, newName)
    await renameFileApi(clientId, entry.path, nextPath)
    if (clipboard && clipboard.clientId === clientId && clipboard.path === entry.path) {
      setClipboard(null)
    }
    if (entry.kind === 'directory') {
      setExpanded((prev) => {
        if (!prev.has(entry.path)) return prev
        const next = new Set(prev)
        next.delete(entry.path)
        next.add(nextPath)
        return next
      })
    }
    await refreshPaths([parent || rootPath])
    onFileMutated?.({ kind: 'renamed', from: entry.path, to: nextPath, entryKind: entry.kind })
    notify(`已重命名为 ${newName}`)
  }

  const handleMove = async (entry: FileDialogEntry, targetPath: string) => {
    const oldParent = parentFilePath(entry.path)
    const newParent = parentFilePath(targetPath)
    await renameFileApi(clientId, entry.path, targetPath)
    if (clipboard && clipboard.clientId === clientId && clipboard.path === entry.path) {
      setClipboard(null)
    }
    await refreshPaths([oldParent || rootPath, newParent || rootPath])
    if (newParent && newParent !== rootPath) {
      expandAndLoad(newParent)
    }
    onFileMutated?.({ kind: 'renamed', from: entry.path, to: targetPath, entryKind: entry.kind })
    notify(`已移动 ${entry.name}`)
  }

  const handleDelete = async (entry: FileDialogEntry) => {
    await deleteFileApi(clientId, entry.path, !clientId ? entry.revision : undefined)
    if (clipboard && clipboard.clientId === clientId && clipboard.path === entry.path) {
      setClipboard(null)
    }
    const parent = parentFilePath(entry.path)
    setExpanded((prev) => {
      if (!prev.has(entry.path)) return prev
      const next = new Set(prev)
      next.delete(entry.path)
      return next
    })
    await refreshPaths([parent || rootPath])
    onFileMutated?.({ kind: 'deleted', path: entry.path })
    notify(`已删除 ${entry.name}`)
  }

  const handleDuplicate = async (entry: DirItem) => {
    const parent = parentFilePath(entry.path)
    const siblings = dirs[parent] ?? (await loadDir(parent))
    const siblingNames = new Set(siblings.map((it) => it.name))
    const nextName = suggestDuplicateName(entry.name, entry.kind, siblingNames)
    const targetPath = joinFilePath(parent, nextName)
    try {
      await copyFileApi(clientId, entry.path, targetPath)
      await refreshPaths([parent || rootPath])
      notify(`已创建副本 ${nextName}`)
    } catch (cause) {
      notify(cause instanceof Error ? cause.message : '创建副本失败', true)
    }
  }

  const handlePasteInto = async (targetDir: string) => {
    if (!clipboard || clipboard.clientId !== clientId) return
    const existing = dirs[targetDir] ?? (await loadDir(targetDir))
    const siblingNames = new Set(existing.map((it) => it.name))
    let targetName = clipboard.name
    if (clipboard.mode === 'copy' && siblingNames.has(targetName)) {
      targetName = suggestDuplicateName(clipboard.name, clipboard.kind, siblingNames)
    }
    const destPath = joinFilePath(targetDir, targetName)
    const srcParent = parentFilePath(clipboard.path)
    try {
      if (clipboard.mode === 'cut') {
        if (destPath === clipboard.path) {
          setClipboard(null)
          return
        }
        await renameFileApi(clientId, clipboard.path, destPath)
        setClipboard(null)
        await refreshPaths([srcParent || rootPath, targetDir || rootPath])
        expandAndLoad(targetDir)
        onFileMutated?.({
          kind: 'renamed',
          from: clipboard.path,
          to: destPath,
          entryKind: clipboard.kind,
        })
        notify(`已移动 ${targetName}`)
      } else {
        await copyFileApi(clientId, clipboard.path, destPath)
        expandAndLoad(targetDir)
        notify(`已粘贴 ${targetName}`)
      }
    } catch (cause) {
      notify(cause instanceof Error ? cause.message : '粘贴失败', true)
    }
  }

  const handleCopyPath = async (targetPath: string) => {
    const ok = await copyTextToClipboard(targetPath)
    notify(ok ? '已复制路径' : '复制路径失败', !ok)
  }

  const handleDownload = async (entry: DirItem) => {
    try {
      await downloadFileApi(clientId, entry.path, entry.name)
      notify(`开始下载 ${entry.name}`)
    } catch (cause) {
      notify(cause instanceof Error ? cause.message : '下载失败', true)
    }
  }

  const buildMenuItems = (): ContextMenuEntry[] => {
    if (!contextMenu) return []
    const canPasteHere = Boolean(clipboard && clipboard.clientId === clientId)

    if (contextMenu.kind === 'background') {
      const items: ContextMenuEntry[] = []
      if (!driveListRoot) {
        items.push(
          {
            kind: 'item',
            key: 'new-file',
            label: '新建文件…',
            icon: FilePlus,
            onSelect: () => setDialog({ kind: 'new-file', parentDir: rootPath }),
          },
          {
            kind: 'item',
            key: 'new-folder',
            label: '新建文件夹…',
            icon: FolderPlus,
            onSelect: () => setDialog({ kind: 'new-folder', parentDir: rootPath }),
          },
          {
            kind: 'item',
            key: 'upload',
            label: '上传文件…',
            icon: Upload,
            onSelect: () => openUploadPicker(rootPath),
          },
        )
        if (canPasteHere && clipboard) {
          items.push({
            kind: 'item',
            key: 'paste',
            label: `粘贴「${clipboard.name}」`,
            icon: ClipboardPaste,
            onSelect: () => void handlePasteInto(rootPath),
          })
        }
        items.push({ kind: 'separator', key: 'sep-bg-1' })
      }
      if (boundRoot) {
        items.push({
          kind: 'item',
          key: 'toggle-full-root',
          label: browseFullRoot
            ? '回到工作目录'
            : clientId
              ? '切换到全盘浏览'
              : '切换到默认根目录',
          icon: browseFullRoot ? Pin : FolderOpen,
          onSelect: () => setBrowseFullRoot((prev) => !prev),
        })
        if (onBindWorkspace) {
          items.push({
            kind: 'item',
            key: 'unbind-workspace',
            label: '取消工作目录绑定',
            icon: PinOff,
            onSelect: () => void handleBindWorkspace(''),
          })
        }
        items.push({ kind: 'separator', key: 'sep-bg-ws' })
      }
      items.push(
        {
          kind: 'item',
          key: 'toggle-hidden',
          label: showHidden ? '隐藏点文件（.xxx）' : '显示隐藏文件（.xxx）',
          icon: showHidden ? EyeOff : Eye,
          onSelect: () => {
            const next = !showHidden
            setShowHidden(next)
            handleRefresh(next)
          },
        },
        {
          kind: 'item',
          key: 'refresh-all',
          label: '刷新文件树',
          icon: RotateCw,
          onSelect: () => handleRefresh(),
        },
      )
      return items
    }

    const entry = contextMenu.entry
    const isDir = entry.kind === 'directory'
    const isDriveRoot = isDir && isWindowsDriveRoot(entry.path)
    const isOpen = isDir && expanded.has(entry.path)
    const items: ContextMenuEntry[] = []

    if (isDir) {
      const isCurrentBound = Boolean(
        boundRoot && normalizeDisplayPath(entry.path) === normalizeDisplayPath(boundRoot),
      )
      items.push(
        {
          kind: 'item',
          key: 'toggle',
          label: isOpen ? '折叠文件夹' : '展开文件夹',
          icon: isOpen ? Folder : FolderOpen,
          onSelect: () => toggleDirectory(entry.path),
        },
        {
          kind: 'item',
          key: 'open-files-app',
          label: '在文件管理中打开',
          icon: ExternalLink,
          onSelect: () => onOpenInFilesApp(entry.path),
        },
      )
      if (onBindWorkspace) {
        items.push(
          isCurrentBound
            ? {
                kind: 'item',
                key: 'unbind-workspace-dir',
                label: '取消工作目录绑定',
                icon: PinOff,
                onSelect: () => void handleBindWorkspace(''),
              }
            : {
                kind: 'item',
                key: 'bind-workspace-dir',
                label: '设为当前智能体工作目录',
                icon: Pin,
                onSelect: () => void handleBindWorkspace(entry.path, entry.name),
              },
        )
      }
      items.push(
        { kind: 'separator', key: 'sep-dir-create' },
        {
          kind: 'item',
          key: 'new-file',
          label: '新建文件…',
          icon: FilePlus,
          onSelect: () => setDialog({ kind: 'new-file', parentDir: entry.path }),
        },
        {
          kind: 'item',
          key: 'new-folder',
          label: '新建文件夹…',
          icon: FolderPlus,
          onSelect: () => setDialog({ kind: 'new-folder', parentDir: entry.path }),
        },
        {
          kind: 'item',
          key: 'upload',
          label: '上传文件到此目录…',
          icon: Upload,
          onSelect: () => openUploadPicker(entry.path),
        },
      )
      if (canPasteHere && clipboard) {
        items.push({
          kind: 'item',
          key: 'paste',
          label: `粘贴「${clipboard.name}」`,
          icon: ClipboardPaste,
          onSelect: () => void handlePasteInto(entry.path),
        })
      }
      if (!isDriveRoot) {
        items.push(
          { kind: 'separator', key: 'sep-dir-edit' },
          {
            kind: 'item',
            key: 'rename',
            label: '重命名…',
            icon: Pencil,
            onSelect: () => setDialog({ kind: 'rename', entry }),
          },
          {
            kind: 'item',
            key: 'duplicate',
            label: '创建副本',
            icon: CopyPlus,
            onSelect: () => void handleDuplicate(entry),
          },
          {
            kind: 'item',
            key: 'copy',
            label: '复制',
            icon: Copy,
            onSelect: () => {
              setClipboard({
                mode: 'copy',
                clientId,
                path: entry.path,
                name: entry.name,
                kind: 'directory',
              })
              notify(`已复制 ${entry.name}，在目标目录右键粘贴`)
            },
          },
          {
            kind: 'item',
            key: 'cut',
            label: '剪切',
            icon: Scissors,
            onSelect: () => {
              setClipboard({
                mode: 'cut',
                clientId,
                path: entry.path,
                name: entry.name,
                kind: 'directory',
              })
              notify(`已剪切 ${entry.name}，在目标目录右键粘贴`)
            },
          },
          {
            kind: 'item',
            key: 'move',
            label: '移动到…',
            icon: FolderInput,
            onSelect: () => setDialog({ kind: 'move', entry }),
          },
        )
      }
      items.push(
        { kind: 'separator', key: 'sep-dir-util' },
        {
          kind: 'item',
          key: 'refresh-dir',
          label: '刷新此目录',
          icon: RotateCw,
          onSelect: () => expandAndLoad(entry.path),
        },
        {
          kind: 'item',
          key: 'copy-path',
          label: '复制路径',
          icon: Link2,
          onSelect: () => void handleCopyPath(entry.path),
        },
      )
      if (onInsertContext) {
        items.push({
          kind: 'item',
          key: 'insert-context',
          label: '引用路径到对话',
          icon: MessageSquarePlus,
          onSelect: () => {
            onInsertContext(`\`${entry.path}\``)
            notify('已插入到对话输入框')
          },
        })
      }
      if (!isDriveRoot) {
        items.push(
          { kind: 'separator', key: 'sep-dir-del' },
          {
            kind: 'item',
            key: 'delete',
            label: '删除…',
            icon: Trash2,
            destructive: true,
            onSelect: () => setDialog({ kind: 'delete', entry }),
          },
        )
      }
      return items
    }

    // File context menu
    const fileParent = parentFilePath(entry.path)
    items.push(
      {
        kind: 'item',
        key: 'open',
        label: '打开预览',
        icon: FileText,
        onSelect: () => onSelectFile(entry.path, 'file'),
      },
      {
        kind: 'item',
        key: 'edit',
        label: '编辑文件内容',
        icon: SquarePen,
        onSelect: () => onSelectFile(entry.path, 'file', { edit: true }),
      },
      {
        kind: 'item',
        key: 'open-files-app',
        label: '在文件管理中打开',
        icon: ExternalLink,
        onSelect: () => onOpenInFilesApp(entry.path),
      },
      { kind: 'separator', key: 'sep-file-edit' },
      {
        kind: 'item',
        key: 'rename',
        label: '重命名…',
        icon: Pencil,
        onSelect: () => setDialog({ kind: 'rename', entry }),
      },
      {
        kind: 'item',
        key: 'duplicate',
        label: '创建副本',
        icon: CopyPlus,
        onSelect: () => void handleDuplicate(entry),
      },
      {
        kind: 'item',
        key: 'copy',
        label: '复制',
        icon: Copy,
        onSelect: () => {
          setClipboard({
            mode: 'copy',
            clientId,
            path: entry.path,
            name: entry.name,
            kind: 'file',
          })
          notify(`已复制 ${entry.name}，在目标目录右键粘贴`)
        },
      },
      {
        kind: 'item',
        key: 'cut',
        label: '剪切',
        icon: Scissors,
        onSelect: () => {
          setClipboard({
            mode: 'cut',
            clientId,
            path: entry.path,
            name: entry.name,
            kind: 'file',
          })
          notify(`已剪切 ${entry.name}，在目标目录右键粘贴`)
        },
      },
      {
        kind: 'item',
        key: 'move',
        label: '移动到…',
        icon: FolderInput,
        onSelect: () => setDialog({ kind: 'move', entry }),
      },
      { kind: 'separator', key: 'sep-file-sibling' },
      {
        kind: 'item',
        key: 'new-file-here',
        label: '同级新建文件…',
        icon: FilePlus,
        onSelect: () => setDialog({ kind: 'new-file', parentDir: fileParent }),
      },
      {
        kind: 'item',
        key: 'new-folder-here',
        label: '同级新建文件夹…',
        icon: FolderPlus,
        onSelect: () => setDialog({ kind: 'new-folder', parentDir: fileParent }),
      },
      { kind: 'separator', key: 'sep-file-util' },
      {
        kind: 'item',
        key: 'download',
        label: '下载',
        icon: Download,
        onSelect: () => void handleDownload(entry),
      },
      {
        kind: 'item',
        key: 'copy-path',
        label: '复制路径',
        icon: Link2,
        onSelect: () => void handleCopyPath(entry.path),
      },
    )
    if (onInsertContext) {
      items.push({
        kind: 'item',
        key: 'insert-context',
        label: '引用路径到对话',
        icon: MessageSquarePlus,
        onSelect: () => {
          onInsertContext(`\`${entry.path}\``)
          notify('已插入到对话输入框')
        },
      })
    }
    items.push(
      { kind: 'separator', key: 'sep-file-del' },
      {
        kind: 'item',
        key: 'delete',
        label: '删除…',
        icon: Trash2,
        destructive: true,
        onSelect: () => setDialog({ kind: 'delete', entry }),
      },
    )
    return items
  }

  const contextTargetPath = contextMenu?.kind === 'entry' ? contextMenu.entry.path : ''

  const renderBranch = (items: DirItem[], depth: number) =>
    items.map((item) => {
      const isDir = item.kind === 'directory'
      const isOpen = expanded.has(item.path)
      const isLoading = loadingPaths.has(item.path)
      const selected = !isDir && activeFilePath === item.path
      const isMenuTarget = contextTargetPath === item.path
      const isCut =
        clipboard?.mode === 'cut' &&
        clipboard.clientId === clientId &&
        clipboard.path === item.path
      const isBoundDir =
        isDir && Boolean(boundRoot && normalizeDisplayPath(item.path) === normalizeDisplayPath(boundRoot))
      const children = (dirs[item.path] ?? []).filter(matchesFilter)

      return (
        <div key={item.path}>
          <button
            type="button"
            title={item.path}
            onClick={() => {
              if (isDir) {
                toggleDirectory(item.path)
              } else {
                onSelectFile(item.path, 'file')
              }
            }}
            onContextMenu={(event) => {
              event.preventDefault()
              event.stopPropagation()
              setContextMenu({ kind: 'entry', x: event.clientX, y: event.clientY, entry: item })
            }}
            style={{ paddingInlineStart: `${depth * 14 + 8}px` }}
            className={`group flex h-7 w-full items-center gap-1.5 rounded-md pe-2 text-left text-[12.5px] transition-colors ${
              isMenuTarget
                ? 'bg-muted/80 text-foreground ring-1 ring-brand/50'
                : selected
                  ? 'bg-muted text-foreground'
                  : 'text-foreground/85 hover:bg-muted/60 hover:text-foreground'
            } ${isCut ? 'opacity-50' : ''}`}
          >
            <span className="inline-flex size-3.5 shrink-0 items-center justify-center text-muted-foreground">
              {isDir ? (
                isOpen ? (
                  <ChevronDown size={12} strokeWidth={1.6} />
                ) : (
                  <ChevronRight size={12} strokeWidth={1.6} />
                )
              ) : null}
            </span>
            <SubtleFileIcon
              target={{ isDirectory: isDir, displayBase: item.name }}
              className="size-3.5 shrink-0 text-muted-foreground"
            />
            <span className="min-w-0 flex-1 truncate">{item.name}</span>
            {isBoundDir ? (
              <span
                title="当前智能体默认工作目录"
                className="inline-flex shrink-0 items-center text-brand"
              >
                <Pin size={11} strokeWidth={1.7} />
              </span>
            ) : null}
            {!isDir && item.size > 0 ? (
              <span className="shrink-0 font-mono text-[10.5px] text-extra-muted tabular-nums">
                {formatCompactSize(item.size)}
              </span>
            ) : null}
            {isDir && isLoading ? (
              <span className="shrink-0 text-[10px] text-muted-foreground">…</span>
            ) : null}
          </button>
          {isDir && isOpen && (
            <div>
              {children.length > 0 ? (
                renderBranch(children, depth + 1)
              ) : !isLoading ? (
                <div
                  style={{ paddingInlineStart: `${(depth + 1) * 14 + 26}px` }}
                  onContextMenu={(event) => {
                    event.preventDefault()
                    event.stopPropagation()
                    setContextMenu({ kind: 'entry', x: event.clientX, y: event.clientY, entry: item })
                  }}
                  className="py-1 text-[11px] text-muted-foreground"
                >
                  空目录
                </div>
              ) : null}
            </div>
          )}
        </div>
      )
    })

  return (
    <div className="relative flex min-h-0 flex-1 flex-col bg-background">
      <input
        ref={uploadInputRef}
        type="file"
        multiple
        className="hidden"
        onChange={(event) => {
          void handleUploadSelected(event.target.files)
          event.target.value = ''
        }}
      />
      <div className="flex h-8 shrink-0 items-center gap-1 border-b border-border/70 bg-panel/35 px-2">
        <div className="relative min-w-0 flex-1">
          <Search
            size={12}
            strokeWidth={1.5}
            className="pointer-events-none absolute start-2 top-1/2 -translate-y-1/2 text-muted-foreground"
          />
          <input
            type="text"
            value={filter}
            placeholder="筛选工作区文件…"
            aria-label="筛选工作区文件"
            onChange={(event) => setFilter(event.target.value)}
            className="h-6 w-full rounded-md border border-border-accent bg-background ps-6.5 pe-2 text-[12px] text-foreground outline-none placeholder:text-muted-foreground focus:border-muted-foreground/60"
          />
        </div>
        {!driveListRoot && (
          <>
            <button
              type="button"
              aria-label="新建文件"
              title="新建文件"
              onClick={() => setDialog({ kind: 'new-file', parentDir: rootPath })}
              className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              <FilePlus size={12.5} strokeWidth={1.5} />
            </button>
            <button
              type="button"
              aria-label="新建文件夹"
              title="新建文件夹"
              onClick={() => setDialog({ kind: 'new-folder', parentDir: rootPath })}
              className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              <FolderPlus size={12.5} strokeWidth={1.5} />
            </button>
            <button
              type="button"
              aria-label="上传文件"
              title="上传文件"
              onClick={() => openUploadPicker(rootPath)}
              className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              <Upload size={12.5} strokeWidth={1.5} />
            </button>
          </>
        )}
        <button
          type="button"
          aria-label="刷新文件树"
          title="刷新文件树"
          onClick={() => handleRefresh()}
          className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
        >
          <RotateCw
            size={12.5}
            strokeWidth={1.5}
            className={loadingPaths.has(rootPath) ? 'animate-spin' : ''}
          />
        </button>
        <button
          type="button"
          aria-label="打开文件管理"
          title="在文件管理中打开"
          onClick={() => onOpenInFilesApp(rootPath)}
          className="inline-flex h-6 shrink-0 items-center gap-1 rounded-md px-1.5 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
        >
          <FolderOpen size={12.5} strokeWidth={1.5} />
          <span>文件管理</span>
        </button>
      </div>

      {boundRoot ? (
        <div className="flex h-7 shrink-0 items-center gap-1.5 border-b border-border/60 bg-muted/25 px-2 text-[11px]">
          <Pin size={11.5} strokeWidth={1.6} className={browseFullRoot ? 'shrink-0 text-muted-foreground' : 'shrink-0 text-brand'} />
          {browseFullRoot ? (
            <span className="min-w-0 flex-1 truncate text-muted-foreground" title={`已绑定工作目录：${boundRoot}`}>
              {clientId ? '当前浏览：全盘' : '当前浏览：默认根目录'}
            </span>
          ) : (
            <span className="min-w-0 flex-1 truncate font-mono text-foreground/85" title={`默认工作目录：${boundRoot}`}>
              {boundRoot}
            </span>
          )}
          <button
            type="button"
            onClick={() => setBrowseFullRoot((prev) => !prev)}
            title={browseFullRoot ? `回到工作目录：${boundRoot}` : clientId ? '浏览设备全盘' : '浏览默认根目录'}
            className="shrink-0 rounded px-1.5 py-0.5 text-[10.5px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
          >
            {browseFullRoot ? '回到工作目录' : clientId ? '查看全盘' : '根目录'}
          </button>
          {onBindWorkspace && (
            <button
              type="button"
              disabled={bindingWorkspace}
              aria-label="取消工作目录绑定"
              title="取消工作目录绑定"
              onClick={() => void handleBindWorkspace('')}
              className="inline-flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
            >
              <X size={11} strokeWidth={1.6} />
            </button>
          )}
        </div>
      ) : isOutOfRootLocalWorkspace ? (
        <div className="flex h-7 shrink-0 items-center gap-1.5 border-b border-border/60 bg-muted/25 px-2 text-[11px]">
          <Pin size={11.5} strokeWidth={1.6} className="shrink-0 text-brand" />
          <span
            className="min-w-0 flex-1 truncate font-mono text-muted-foreground"
            title={`默认工作目录：${normalizedAgentWorkspace}（位于当前文件区之外，工具仍默认从此目录开始）`}
          >
            {normalizedAgentWorkspace}
          </span>
          {onBindWorkspace && (
            <button
              type="button"
              disabled={bindingWorkspace}
              aria-label="取消工作目录绑定"
              title="取消工作目录绑定"
              onClick={() => void handleBindWorkspace('')}
              className="inline-flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
            >
              <X size={11} strokeWidth={1.6} />
            </button>
          )}
        </div>
      ) : null}

      <div
        className="min-h-0 flex-1 overflow-y-auto px-1.5 py-1.5"
        onContextMenu={(event) => {
          event.preventDefault()
          setContextMenu({ kind: 'background', x: event.clientX, y: event.clientY })
        }}
      >
        {loadingPaths.has(rootPath) && rootItems.length === 0 ? (
          <p className="px-2 py-4 text-xs text-muted-foreground">正在读取工作区文件…</p>
        ) : visibleRootItems.length === 0 ? (
          <p className="px-2 py-4 text-xs text-muted-foreground">
            {query ? '没有匹配的文件' : '工作区暂无可展示的文件（可右键新建或上传）'}
          </p>
        ) : (
          renderBranch(visibleRootItems, 0)
        )}
      </div>

      {toast && (
        <div
          role="status"
          className={`pointer-events-none absolute inset-x-2 bottom-2 z-20 truncate rounded-lg border px-2.5 py-1.5 text-center text-xs shadow-lg ${
            toast.error
              ? 'border-destructive/40 bg-popover text-destructive'
              : 'border-border-accent bg-popover text-popover-foreground'
          }`}
        >
          {toast.text}
        </div>
      )}

      {contextMenu && (
        <FileActionContextMenu
          point={{ x: contextMenu.x, y: contextMenu.y }}
          ariaLabel={contextMenu.kind === 'entry' ? contextMenu.entry.name : '文件树操作'}
          items={buildMenuItems()}
          onClose={() => setContextMenu(null)}
        />
      )}

      <FileActionDialog
        dialog={dialog}
        clientId={clientId}
        onClose={() => setDialog(null)}
        onCreateFile={handleCreateFile}
        onCreateFolder={handleCreateFolder}
        onRename={handleRename}
        onMove={handleMove}
        onDelete={handleDelete}
      />
    </div>
  )
}
