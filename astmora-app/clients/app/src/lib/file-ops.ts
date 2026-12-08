import { useEffect, useState } from 'react'

import { apiUrl, SPACE_SWITCHED_EVENT } from '@/server-base'

export type FileEntryKind = 'file' | 'directory'

export type FileClipboardItem = {
  mode: 'copy' | 'cut'
  clientId: string
  path: string
  name: string
  kind: FileEntryKind
}

const CLIPBOARD_EVENT = 'astmora:file-clipboard-change'
let currentClipboard: FileClipboardItem | null = null

export function getFileClipboard(): FileClipboardItem | null {
  return currentClipboard
}

export function setFileClipboard(next: FileClipboardItem | null) {
  currentClipboard = next
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(CLIPBOARD_EVENT))
  }
}

if (typeof window !== 'undefined') {
  window.addEventListener(SPACE_SWITCHED_EVENT, () => {
    if (currentClipboard !== null) {
      setFileClipboard(null)
    }
  })
}

export function useFileClipboard(): [
  FileClipboardItem | null,
  (next: FileClipboardItem | null) => void,
] {
  const [item, setItem] = useState<FileClipboardItem | null>(currentClipboard)

  useEffect(() => {
    const sync = () => setItem(currentClipboard)
    window.addEventListener(CLIPBOARD_EVENT, sync)
    return () => window.removeEventListener(CLIPBOARD_EVENT, sync)
  }, [])

  return [item, setFileClipboard]
}

export function isWindowsDriveRoot(raw: string): boolean {
  return /^[A-Za-z]:[\\/]?$/.test(raw.trim())
}

export function normalizeDisplayPath(raw: string): string {
  let s = raw.trim().replace(/\\/g, '/')
  while (s.length > 1 && s.endsWith('/')) {
    s = s.slice(0, -1)
  }
  return s
}

export function isDriveListRoot(
  clientId: string,
  dirPath: string,
  items: ReadonlyArray<{ name: string; kind: string }>,
): boolean {
  return Boolean(
    clientId &&
      !dirPath &&
      items.length > 0 &&
      items.every((it) => it.kind === 'directory' && isWindowsDriveRoot(it.name)),
  )
}

export function joinFilePath(dir: string, name: string): string {
  const cleanName = name.trim().replace(/^[\\/]+|[\\/]+$/g, '')
  const normDir = normalizeDisplayPath(dir)
  if (!normDir) return cleanName
  if (normDir === '/') return `/${cleanName}`
  return `${normDir}/${cleanName}`
}

export function parentFilePath(path: string): string {
  const norm = normalizeDisplayPath(path)
  if (!norm || norm === '/' || isWindowsDriveRoot(norm)) return ''
  const leadingSlash = norm.startsWith('/')
  const parts = norm.split('/').filter(Boolean)
  parts.pop()
  if (parts.length === 0) return leadingSlash ? '/' : ''
  return leadingSlash ? `/${parts.join('/')}` : parts.join('/')
}

export function baseFileName(path: string): string {
  const norm = normalizeDisplayPath(path)
  if (!norm || norm === '/') return norm
  const idx = norm.lastIndexOf('/')
  return idx >= 0 ? norm.slice(idx + 1) : norm
}

export function validateEntryName(raw: string): string | null {
  const trimmed = raw.trim()
  if (!trimmed) return '名称不能为空'
  if (trimmed === '.' || trimmed === '..') return '名称不能是 . 或 ..'
  if (/[\\/\0]/.test(trimmed)) return '名称不能包含 / 或 \\'
  return null
}

export function suggestDuplicateName(
  name: string,
  kind: FileEntryKind,
  siblingNames: ReadonlySet<string>,
): string {
  let stem = name
  let ext = ''
  if (kind === 'file') {
    const dot = name.lastIndexOf('.')
    if (dot > 0) {
      stem = name.slice(0, dot)
      ext = name.slice(dot)
    }
  }
  const first = `${stem} 副本${ext}`
  if (!siblingNames.has(first)) return first
  for (let i = 2; i < 1000; i += 1) {
    const candidate = `${stem} 副本 ${i}${ext}`
    if (!siblingNames.has(candidate)) return candidate
  }
  return `${stem}-${Date.now()}${ext}`
}

export const FILE_OP_ERROR: Record<string, string> = {
  already_exists: '同名文件或文件夹已存在',
  invalid_move: '不能移动或复制到自身及其子目录内',
  file_managed_path: '该位置受保护，不支持此操作',
  write_forbidden: '目标处于只读模式，无法修改',
  write_forbidden_remote: '远程写入已被关闭',
  write_token_unavailable: '写入令牌未就绪，请刷新页面后重试',
  file_revision_conflict: '文件已被修改，请刷新后重试',
  file_not_found: '文件或目录不存在',
  file_too_large: '文件过大，超出操作限制',
  preview_too_large: '文件过大，超出操作限制',
  text_too_large: '文本内容过大，无法保存',
  preview_unsupported: '该文件不支持按文本处理',
  file_type_restricted: '该条目类型不支持此操作',
  path_not_relative: '路径超出了允许范围',
  client_offline: '目标客户端不在线',
  client_not_found: '找不到目标客户端',
  client_needs_update: '客户端版本较旧，暂不支持该操作，请更新客户端后重试',
  file_locked: '文件已被锁定，暂时无法覆盖写入',
  share_not_found: '共享链接不存在',
  share_revoked: '共享链接已被撤回',
  share_expired: '共享链接已过期',
  client_command_failed: '客户端执行失败',
}

export function formatFileOpError(code: string | undefined, fallback: string): string {
  if (!code) return fallback
  if (FILE_OP_ERROR[code]) return FILE_OP_ERROR[code]
  const prefix = code.split(':')[0]?.trim()
  if (prefix && FILE_OP_ERROR[prefix]) return FILE_OP_ERROR[prefix]
  return code || fallback
}

function filesEndpoint(clientId: string, suffix: string): string {
  if (clientId) {
    return apiUrl(`/api/clients/${encodeURIComponent(clientId)}/files${suffix}`)
  }
  return apiUrl(`/api/files${suffix}`)
}

async function postJsonOp<T = Record<string, unknown>>(
  clientId: string,
  suffix: string,
  payload: Record<string, unknown>,
  fallbackError: string,
): Promise<T> {
  const response = await fetch(filesEndpoint(clientId, suffix), {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  })
  const body = (await response.json().catch(() => null)) as
    | ({ error?: string } & Record<string, unknown>)
    | null
  if (!response.ok) {
    throw new Error(formatFileOpError(body?.error, fallbackError))
  }
  return (body ?? {}) as T
}

export async function createFileApi(
  clientId: string,
  path: string,
  content = '',
): Promise<{ path: string; revision: string }> {
  const res = await postJsonOp<{ entry?: { path?: string; revision?: string } }>(
    clientId,
    '/create',
    { path, content },
    '新建文件失败',
  )
  return {
    path: res.entry?.path || path,
    revision: res.entry?.revision || '',
  }
}

export async function mkdirApi(clientId: string, path: string): Promise<{ path: string }> {
  const res = await postJsonOp<{ path?: string; entry?: { path?: string } }>(
    clientId,
    '/mkdir',
    { path },
    '新建文件夹失败',
  )
  return { path: res.entry?.path || res.path || path }
}

export async function renameFileApi(
  clientId: string,
  from: string,
  to: string,
): Promise<{ from: string; to: string }> {
  const res = await postJsonOp<{ from?: string; to?: string }>(
    clientId,
    '/rename',
    { from, to },
    '重命名或移动失败',
  )
  return { from: res.from || from, to: res.to || to }
}

export async function copyFileApi(
  clientId: string,
  from: string,
  to: string,
): Promise<{ from: string; to: string }> {
  const res = await postJsonOp<{ from?: string; to?: string }>(
    clientId,
    '/copy',
    { from, to },
    '复制失败',
  )
  return { from: res.from || from, to: res.to || to }
}

export async function deleteFileApi(
  clientId: string,
  path: string,
  expectedRevision?: string,
): Promise<void> {
  const payload: Record<string, unknown> = { path }
  if (expectedRevision) payload.expected_revision = expectedRevision
  await postJsonOp(clientId, '/trash', payload, '删除失败')
}

export async function saveTextFileApi(
  clientId: string,
  path: string,
  content: string,
  expectedRevision?: string,
): Promise<{ path: string; revision: string; size: number }> {
  const payload: Record<string, unknown> = { path, content }
  if (expectedRevision) payload.expected_revision = expectedRevision
  const res = await postJsonOp<{ entry?: { path?: string; revision?: string; size?: number } }>(
    clientId,
    '/text',
    payload,
    '保存失败',
  )
  return {
    path: res.entry?.path || path,
    revision: res.entry?.revision || '',
    size: typeof res.entry?.size === 'number' ? res.entry.size : content.length,
  }
}

export async function uploadFileApi(
  clientId: string,
  dirPath: string,
  file: File,
): Promise<{ path: string }> {
  const params = new URLSearchParams({
    path: dirPath,
    name: file.name,
  })
  const response = await fetch(`${filesEndpoint(clientId, '/upload')}?${params}`, {
    method: 'POST',
    headers: { 'content-type': 'application/octet-stream' },
    body: file,
  })
  const body = (await response.json().catch(() => null)) as {
    error?: string
    path?: string
    entry?: { path?: string }
  } | null
  if (!response.ok) {
    throw new Error(formatFileOpError(body?.error, `上传 ${file.name} 失败`))
  }
  return { path: body?.entry?.path || body?.path || joinFilePath(dirPath, file.name) }
}

export function triggerBlobDownload(name: string, blob: Blob) {
  const url = URL.createObjectURL(blob)
  const link = document.createElement('a')
  link.href = url
  link.download = name
  document.body.appendChild(link)
  link.click()
  link.remove()
  window.setTimeout(() => URL.revokeObjectURL(url), 1000)
}

export async function downloadFileApi(clientId: string, path: string, name: string): Promise<void> {
  const params = new URLSearchParams({ path })
  const response = await fetch(`${filesEndpoint(clientId, '/download')}?${params}`, {
    cache: 'no-store',
  })
  if (!response.ok) {
    const body = (await response.json().catch(() => null)) as { error?: string } | null
    throw new Error(formatFileOpError(body?.error, '下载失败'))
  }
  const blob = await response.blob()
  triggerBlobDownload(name || baseFileName(path) || 'download', blob)
}

// ============================================================================
// Extended File Workbench Types & APIs
// ============================================================================

export type FileSortField = 'name' | 'size' | 'modified' | 'kind'
export type FileViewMode = 'grid' | 'list' | 'columns'

export type ExtendedFileEntry = {
  name: string
  path: string
  kind: FileEntryKind
  category?: string
  size: number
  modifiedAt: string
  revision: string
  starred?: boolean
  tags?: string[]
  lockedBy?: string | null
  action?: string
}

export type TrashEntry = {
  trash_name: string
  name: string
  original_path: string
  kind: FileEntryKind
  size: number
  trashed_at: string
}

export type FileMetaRecord = {
  path: string
  tags: string[]
  note: string
  starred: boolean
  custom_meta: Record<string, string>
  updated_at: string
}

export type FileLockInfo = {
  path: string
  owner: string
  reason: string
  locked_at: string
  expires_at: string
}

export type FileVersionInfo = {
  id: string
  path: string
  size: number
  sha256: string
  revision: string
  actor: string
  note: string
  created_at: string
}

export type FileMetaDetails = {
  path: string
  name: string
  kind: FileEntryKind
  size: number
  revision: string
  modified_at: string
  sha256: string | null
  metadata: FileMetaRecord
  lock: FileLockInfo | null
  version_count: number
  active_share_count: number
  relations: {
    issues: Array<{ id: number; task_id?: string; seq?: number; title: string; status: string; kind: string }>
    kb_docs: Array<{ id: string; title: string; collection_id: string; source_path: string }>
  }
}

export type FileSearchHit = {
  name: string
  path: string
  kind: FileEntryKind
  category: string
  size: number
  modified_at: string
  revision: string
  starred: boolean
  tags: string[]
  note: string
  score: number
  snippets: Array<{ line: number; text: string }>
}

export type FileShareInfo = {
  token: string
  path: string
  mode: string
  label: string
  has_password: boolean
  allow_download: boolean
  allow_upload: boolean
  watermark: string
  max_downloads: number
  download_count: number
  view_count: number
  expires_at: string | null
  created_at: string
  revoked: boolean
}

export type ArchiveEntryInfo = {
  path: string
  name: string
  is_dir: boolean
  size: number
  compressed_size: number
}

export type WebDavConfigInfo = {
  enabled: boolean
  username: string
  password: string
  read_only: boolean
  mount_library: boolean
  mount_path: string
}

async function apiJson<T>(url: string, init?: RequestInit, fallbackErr = '请求失败'): Promise<T> {
  const response = await fetch(apiUrl(url), init)
  const body = (await response.json().catch(() => null)) as
    | ({ error?: string } & Record<string, unknown>)
    | null
  if (!response.ok) {
    throw new Error(formatFileOpError(body?.error, fallbackErr))
  }
  return (body ?? {}) as T
}

export async function searchWorkspaceFilesApi(params: {
  q: string
  rootPath?: string
  includeContent?: boolean
  category?: string
  tag?: string
  starred?: boolean
  limit?: number
}): Promise<{ query: string; total: number; items: FileSearchHit[] }> {
  const qs = new URLSearchParams()
  if (params.q) qs.set('q', params.q)
  if (params.rootPath) qs.set('root_path', params.rootPath)
  if (params.includeContent) qs.set('include_content', 'true')
  if (params.category && params.category !== 'all') qs.set('category', params.category)
  if (params.tag) qs.set('tag', params.tag)
  if (params.starred !== undefined) qs.set('starred', String(params.starred))
  if (params.limit) qs.set('limit', String(params.limit))
  return apiJson(`/api/files/search?${qs.toString()}`, { cache: 'no-store' }, '搜索失败')
}

export async function listVirtualViewApi(
  view: 'recent' | 'starred' | 'tag' | 'category' | 'tags',
  value = '',
): Promise<{
  view: string
  items?: Array<{
    name: string
    path: string
    kind: FileEntryKind
    category?: string
    size: number
    modified_at: string
    action?: string
    revision: string
    starred?: boolean
    tags?: string[]
  }>
  tags?: Array<{ tag: string; count: number }>
}> {
  const qs = new URLSearchParams({ view })
  if (value) qs.set('value', value)
  return apiJson(`/api/files/virtual?${qs.toString()}`, { cache: 'no-store' }, '读取视图失败')
}

export async function listTrashApi(): Promise<TrashEntry[]> {
  const res = await apiJson<{ items?: TrashEntry[] }>(
    '/api/files/trash',
    { cache: 'no-store' },
    '读取回收站失败',
  )
  return res.items ?? []
}

export async function restoreTrashApi(trashName: string, targetPath?: string): Promise<string> {
  const res = await apiJson<{ restored_to?: string }>(
    '/api/files/trash/restore',
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ trash_name: trashName, ...(targetPath ? { target_path: targetPath } : {}) }),
    },
    '还原失败',
  )
  return res.restored_to ?? ''
}

export async function deleteTrashItemApi(trashName: string): Promise<void> {
  await apiJson(
    '/api/files/trash/delete',
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ trash_name: trashName }),
    },
    '彻底删除失败',
  )
}

export async function emptyTrashApi(): Promise<number> {
  const res = await apiJson<{ removed_count?: number }>(
    '/api/files/trash/empty',
    { method: 'POST' },
    '清空回收站失败',
  )
  return res.removed_count ?? 0
}

export async function batchFileOpsApi(body: {
  op: 'trash' | 'move' | 'copy' | 'star' | 'tag'
  paths: string[]
  target_dir?: string
  starred?: boolean
  tags?: string[]
}): Promise<{ ok: boolean; succeeded: string[]; errors: Array<{ path: string; error: string }> }> {
  return apiJson(
    '/api/files/batch',
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(body),
    },
    '批量操作失败',
  )
}

export async function fetchFileMetaApi(path: string): Promise<FileMetaDetails> {
  const qs = new URLSearchParams({ path })
  return apiJson(`/api/files/meta?${qs.toString()}`, { cache: 'no-store' }, '读取文件属性失败')
}

export async function updateFileMetaApi(body: {
  path: string
  tags?: string[]
  note?: string
  starred?: boolean
  custom_meta?: Record<string, string>
}): Promise<FileMetaRecord> {
  const res = await apiJson<{ metadata: FileMetaRecord }>(
    '/api/files/meta',
    {
      method: 'PUT',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(body),
    },
    '保存文件属性失败',
  )
  return res.metadata
}

export async function acquireFileLockApi(path: string, owner = 'user', reason = ''): Promise<FileLockInfo> {
  const res = await apiJson<{ lock: FileLockInfo }>(
    '/api/files/lock',
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ path, owner, reason }),
    },
    '锁定文件失败',
  )
  return res.lock
}

export async function releaseFileLockApi(path: string, owner = 'user'): Promise<void> {
  await apiJson(
    '/api/files/lock',
    {
      method: 'DELETE',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ path, owner }),
    },
    '解锁文件失败',
  )
}

export async function listFileVersionsApi(path: string): Promise<FileVersionInfo[]> {
  const qs = new URLSearchParams({ path })
  const res = await apiJson<{ versions?: FileVersionInfo[] }>(
    `/api/files/versions?${qs.toString()}`,
    { cache: 'no-store' },
    '读取历史版本失败',
  )
  return res.versions ?? []
}

export async function createFileSnapshotApi(path: string, note = ''): Promise<FileVersionInfo | null> {
  const res = await apiJson<{ version: FileVersionInfo | null }>(
    '/api/files/versions/snapshot',
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ path, note }),
    },
    '创建快照失败',
  )
  return res.version
}

export async function readFileVersionApi(id: string): Promise<{
  version: FileVersionInfo
  is_text: boolean
  content: string | null
}> {
  const qs = new URLSearchParams({ id })
  return apiJson(`/api/files/versions/read?${qs.toString()}`, { cache: 'no-store' }, '读取版本内容失败')
}

export async function restoreFileVersionApi(id: string): Promise<{ path: string; revision: string }> {
  return apiJson(
    '/api/files/versions/restore',
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ id }),
    },
    '恢复版本失败',
  )
}

export async function fetchHexPreviewApi(
  path: string,
  offset = 0,
  length = 4096,
): Promise<{ path: string; total_size: number; offset: number; length: number; data_base64: string }> {
  const qs = new URLSearchParams({ path, offset: String(offset), length: String(length) })
  return apiJson(`/api/files/hex?${qs.toString()}`, { cache: 'no-store' }, '读取 Hex 预览失败')
}

export async function listArchiveEntriesApi(path: string): Promise<ArchiveEntryInfo[]> {
  const qs = new URLSearchParams({ path })
  const res = await apiJson<{ entries?: ArchiveEntryInfo[] }>(
    `/api/files/archive/list?${qs.toString()}`,
    { cache: 'no-store' },
    '读取压缩包目录失败',
  )
  return res.entries ?? []
}

export async function readArchiveEntryApi(
  path: string,
  entry: string,
): Promise<{ entry: string; kind: 'text' | 'image' | 'binary'; content?: string; mime?: string; data_base64?: string; size: number }> {
  const qs = new URLSearchParams({ path, entry })
  return apiJson(`/api/files/archive/read?${qs.toString()}`, { cache: 'no-store' }, '读取压缩包条目失败')
}

export async function extractArchiveApi(
  path: string,
  targetDir = '',
  entries?: string[],
): Promise<{ extracted_to: string; count: number }> {
  return apiJson(
    '/api/files/archive/extract',
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ path, target_dir: targetDir, ...(entries ? { entries } : {}) }),
    },
    '解压失败',
  )
}

export async function fetchOfficePreviewApi(path: string): Promise<Record<string, unknown>> {
  const qs = new URLSearchParams({ path })
  return apiJson(`/api/files/office/preview?${qs.toString()}`, { cache: 'no-store' }, '文档解析失败')
}

export async function listFileSharesApi(path = ''): Promise<FileShareInfo[]> {
  const qs = path ? `?${new URLSearchParams({ path }).toString()}` : ''
  const res = await apiJson<{ shares?: FileShareInfo[] }>(
    `/api/files/shares${qs}`,
    { cache: 'no-store' },
    '读取分享列表失败',
  )
  return res.shares ?? []
}

export async function createFileShareApi(body: {
  path: string
  mode?: 'view' | 'preview' | 'drop'
  label?: string
  password?: string
  allow_download?: boolean
  allow_upload?: boolean
  watermark?: string
  max_downloads?: number
  expires_hours?: number | null
}): Promise<{ share: FileShareInfo; url: string }> {
  return apiJson(
    '/api/files/shares',
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(body),
    },
    '创建外链分享失败',
  )
}

export async function revokeFileShareApi(token: string): Promise<void> {
  await apiJson(`/api/files/shares/${encodeURIComponent(token)}`, { method: 'DELETE' }, '撤回外链失败')
}

export async function fetchWebDavConfigApi(): Promise<WebDavConfigInfo> {
  return apiJson('/api/files/webdav/config', { cache: 'no-store' }, '读取 WebDAV 配置失败')
}

export async function updateWebDavConfigApi(body: {
  enabled?: boolean
  username?: string
  password?: string
  read_only?: boolean
  mount_library?: boolean
  regenerate_password?: boolean
}): Promise<WebDavConfigInfo> {
  return apiJson(
    '/api/files/webdav/config',
    {
      method: 'PUT',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(body),
    },
    '更新 WebDAV 配置失败',
  )
}

export async function fetchUrlToWorkspaceApi(
  url: string,
  dirPath: string,
  filename = '',
): Promise<{ path: string; size: number }> {
  const res = await apiJson<{ entry: { path: string; size: number } }>(
    '/api/files/fetch-url',
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ url, path: dirPath, filename }),
    },
    '离线下载失败',
  )
  return { path: res.entry.path, size: res.entry.size }
}

export async function chunkedUploadFileApi(
  dirPath: string,
  file: File,
  opts?: {
    chunkSize?: number
    signal?: AbortSignal
    onProgress?: (uploadedBytes: number, totalBytes: number) => void
  },
): Promise<{ path: string; size: number }> {
  const chunkSize = opts?.chunkSize ?? 4 * 1024 * 1024
  if (file.size <= chunkSize) {
    const res = await uploadFileApi('', dirPath, file)
    opts?.onProgress?.(file.size, file.size)
    return { path: res.path, size: file.size }
  }

  const init = await apiJson<{
    upload_id: string
    chunk_size: number
    total_chunks: number
  }>(
    '/api/files/upload/init',
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      signal: opts?.signal,
      body: JSON.stringify({
        path: dirPath,
        name: file.name,
        total_size: file.size,
        chunk_size: chunkSize,
      }),
    },
    `初始化分片上传 ${file.name} 失败`,
  )

  let uploaded = 0
  try {
    for (let index = 0; index < init.total_chunks; index += 1) {
      if (opts?.signal?.aborted) {
        throw new DOMException('Aborted', 'AbortError')
      }
      const start = index * init.chunk_size
      const end = Math.min(file.size, start + init.chunk_size)
      const slice = file.slice(start, end)
      const qs = new URLSearchParams({ upload_id: init.upload_id, index: String(index) })
      const resp = await fetch(apiUrl(`/api/files/upload/chunk?${qs.toString()}`), {
        method: 'PUT',
        headers: { 'content-type': 'application/octet-stream' },
        body: slice,
        signal: opts?.signal,
      })
      if (!resp.ok) {
        const body = (await resp.json().catch(() => null)) as { error?: string } | null
        throw new Error(formatFileOpError(body?.error, `分片 ${index + 1} 上传失败`))
      }
      uploaded += end - start
      opts?.onProgress?.(uploaded, file.size)
    }

    const done = await apiJson<{ entry: { path: string; size: number } }>(
      '/api/files/upload/complete',
      {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        signal: opts?.signal,
        body: JSON.stringify({ upload_id: init.upload_id }),
      },
      `合并 ${file.name} 失败`,
    )
    return { path: done.entry.path, size: done.entry.size }
  } catch (err) {
    if (err instanceof DOMException && err.name === 'AbortError') {
      void fetch(apiUrl(`/api/files/upload/${encodeURIComponent(init.upload_id)}`), {
        method: 'DELETE',
      }).catch(() => {})
    }
    throw err
  }
}

export type DroppedUploadItem = {
  file: File
  relDir: string
}

type WebkitEntryLike = {
  isFile?: boolean
  isDirectory?: boolean
  name: string
  file?: (cb: (f: File) => void, err?: (e: unknown) => void) => void
  createReader?: () => {
    readEntries: (cb: (entries: WebkitEntryLike[]) => void, err?: (e: unknown) => void) => void
  }
}

async function readAllDirectoryEntries(reader: NonNullable<WebkitEntryLike['createReader']>): Promise<WebkitEntryLike[]> {
  const dr = reader()
  const all: WebkitEntryLike[] = []
  while (true) {
    const batch = await new Promise<WebkitEntryLike[]>((resolve, reject) => {
      dr.readEntries(resolve, reject)
    })
    if (!batch || batch.length === 0) break
    all.push(...batch)
  }
  return all
}

async function walkEntry(entry: WebkitEntryLike, parentRel: string, out: DroppedUploadItem[]): Promise<void> {
  if (entry.isFile && entry.file) {
    const file = await new Promise<File>((resolve, reject) => {
      entry.file!(resolve, reject)
    })
    out.push({ file, relDir: parentRel })
    return
  }
  if (entry.isDirectory && entry.createReader) {
    const nextRel = parentRel ? `${parentRel}/${entry.name}` : entry.name
    const children = await readAllDirectoryEntries(() => entry.createReader!())
    for (const child of children) {
      await walkEntry(child, nextRel, out)
    }
  }
}

export async function collectDroppedFiles(dataTransfer: DataTransfer): Promise<DroppedUploadItem[]> {
  const items = Array.from(dataTransfer.items ?? [])
  const entries = items
    .map((it) => (it as unknown as { webkitGetAsEntry?: () => WebkitEntryLike | null }).webkitGetAsEntry?.())
    .filter((e): e is WebkitEntryLike => Boolean(e))

  if (entries.length > 0) {
    const out: DroppedUploadItem[] = []
    for (const entry of entries) {
      await walkEntry(entry, '', out)
    }
    return out
  }

  return Array.from(dataTransfer.files ?? []).map((file) => {
    const relPath = (file as unknown as { webkitRelativePath?: string }).webkitRelativePath ?? ''
    const relDir = relPath.includes('/') ? relPath.slice(0, relPath.lastIndexOf('/')) : ''
    return { file, relDir }
  })
}
