import type { ResolvedWorkspaceEntry, WorkspaceFileTab } from '@/components/workspace-file-tab-pane'
import { apiUrl } from '../../server-base'

export type RemoteFileEntry = { name: string; path: string; kind: string }

export const NESTED_CODE_DIRS = new Set(['public', 'src', 'lib', 'test', 'app', 'domains'])
export const FILE_TABS_KEY = 'astmora-chat-file-tabs'

export function readFileTabs(): Record<string, WorkspaceFileTab[]> {
  try {
    const raw = sessionStorage.getItem(FILE_TABS_KEY)
    if (!raw) return {}
    const parsed: unknown = JSON.parse(raw)
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {}
    const out: Record<string, WorkspaceFileTab[]> = {}
    for (const [agent, list] of Object.entries(parsed as Record<string, unknown>)) {
      if (!Array.isArray(list)) continue
      const tabs: WorkspaceFileTab[] = []
      for (const item of list) {
        if (!item || typeof item !== 'object') continue
        const row = item as Record<string, unknown>
        if (
          typeof row.id === 'string' &&
          typeof row.path === 'string' &&
          (row.kind === 'file' || row.kind === 'directory')
        ) {
          tabs.push({
            id: row.id,
            path: row.path,
            kind: row.kind,
            client: typeof row.client === 'string' ? row.client : '',
            ...(typeof row.lineStart === 'number' ? { lineStart: row.lineStart } : {}),
            ...(typeof row.lineEnd === 'number' ? { lineEnd: row.lineEnd } : {}),
          })
        }
      }
      if (tabs.length > 0) out[agent] = tabs
    }
    return out
  } catch {
    return {}
  }
}

export function writeFileTabs(next: Record<string, WorkspaceFileTab[]>) {
  try {
    sessionStorage.setItem(FILE_TABS_KEY, JSON.stringify(next))
  } catch {
    // Session storage may be unavailable in restricted frames.
  }
}

async function fetchDirItems(path: string, q = ''): Promise<RemoteFileEntry[]> {
  if (path.split('/').some((seg) => seg.startsWith('.'))) return []
  const params = new URLSearchParams({ path, q, limit: '200' })
  const response = await fetch(apiUrl(`/api/files?${params}`), { cache: 'no-store' })
  if (!response.ok) return []
  const body = (await response.json().catch(() => null)) as { items?: unknown } | null
  if (!body || !Array.isArray(body.items)) return []
  return body.items.flatMap((item) => {
    if (!item || typeof item !== 'object') return []
    const row = item as Record<string, unknown>
    if (typeof row.name !== 'string' || typeof row.path !== 'string' || typeof row.kind !== 'string') {
      return []
    }
    return [{ name: row.name, path: row.path, kind: row.kind }]
  })
}

export async function buildAgentFileIndex(
  agentRelRoot: string,
): Promise<Map<string, 'file' | 'directory'>> {
  const map = new Map<string, 'file' | 'directory'>()
  const record = (items: RemoteFileEntry[]) => {
    for (const item of items) {
      map.set(item.path, item.kind === 'directory' ? 'directory' : 'file')
    }
  }

  const rootItems = await fetchDirItems('', '')
  record(rootItems)

  if (!agentRelRoot) return map
  map.set(agentRelRoot, 'directory')
  const agentItems = await fetchDirItems(agentRelRoot, '')
  record(agentItems)

  const childDirs = agentItems
    .filter(
      (item) =>
        item.kind === 'directory' &&
        !item.name.startsWith('.') &&
        item.name !== 'sessions' &&
        item.name !== 'node_modules',
    )
    .slice(0, 8)

  await Promise.all(
    childDirs.map(async (child) => {
      const subItems = await fetchDirItems(child.path, '')
      record(subItems)
      const nested = subItems
        .filter((item) => item.kind === 'directory' && NESTED_CODE_DIRS.has(item.name))
        .slice(0, 6)
      await Promise.all(
        nested.map(async (sub) => {
          record(await fetchDirItems(sub.path, ''))
        }),
      )
    }),
  )

  return map
}

export function resolveIndexedEntry(
  rawPath: string,
  agentRelRoot: string,
  index: Map<string, 'file' | 'directory'>,
): ResolvedWorkspaceEntry | null {
  if (agentRelRoot && rawPath !== agentRelRoot && !rawPath.startsWith(`${agentRelRoot}/`)) {
    const scoped = `${agentRelRoot}/${rawPath}`
    const kind = index.get(scoped)
    if (kind) return { path: scoped, kind }
  }

  const directKind = index.get(rawPath)
  if (directKind) return { path: rawPath, kind: directKind }

  if (agentRelRoot) {
    const prefix = `${agentRelRoot}/`
    for (const [entryPath, kind] of index.entries()) {
      if (kind !== 'directory' || !entryPath.startsWith(prefix)) continue
      const rest = entryPath.slice(prefix.length)
      if (!rest.includes('/')) {
        const candidate = `${entryPath}/${rawPath}`
        const match = index.get(candidate)
        if (match) return { path: candidate, kind: match }
      }
    }
    if (!rawPath.includes('/')) {
      for (const [entryPath, kind] of index.entries()) {
        if (kind !== 'directory' || !entryPath.startsWith(prefix)) continue
        const parts = entryPath.slice(prefix.length).split('/')
        if (parts.length === 2 && NESTED_CODE_DIRS.has(parts[1])) {
          const candidate = `${entryPath}/${rawPath}`
          const match = index.get(candidate)
          if (match) return { path: candidate, kind: match }
        }
      }
    }
  }

  return null
}

async function pathEntryUnder(candidate: string): Promise<'file' | 'directory' | null> {
  const segments = candidate.split('/').filter(Boolean)
  if (segments.length === 0 || segments.some((seg) => seg.startsWith('.'))) return null
  let currentDir = ''
  let lastKind: 'file' | 'directory' = 'file'
  for (let index = 0; index < segments.length; index += 1) {
    const name = segments[index]
    const items = await fetchDirItems(currentDir, name)
    const expectedPath = currentDir ? `${currentDir}/${name}` : name
    const matched = items.find((item) => item.path === expectedPath)
    if (!matched) return null
    const kind = matched.kind === 'directory' ? 'directory' : 'file'
    if (index < segments.length - 1 && kind !== 'directory') return null
    lastKind = kind
    currentDir = expectedPath
  }
  return lastKind
}

export function defaultAgentPath(rawPath: string, agentRelRoot: string): string {
  if (
    agentRelRoot &&
    rawPath !== agentRelRoot &&
    !rawPath.startsWith(`${agentRelRoot}/`) &&
    !rawPath.startsWith('projects/') &&
    !rawPath.startsWith('agents/')
  ) {
    return `${agentRelRoot}/${rawPath}`
  }
  return rawPath
}

export async function resolveServerFilePath(
  rawPath: string,
  agentRelRoot: string,
): Promise<ResolvedWorkspaceEntry> {
  if (agentRelRoot && rawPath !== agentRelRoot && !rawPath.startsWith(`${agentRelRoot}/`)) {
    const scoped = `${agentRelRoot}/${rawPath}`
    const kind = await pathEntryUnder(scoped)
    if (kind) return { path: scoped, kind }
  }

  const directKind = await pathEntryUnder(rawPath)
  if (directKind) return { path: rawPath, kind: directKind }

  if (agentRelRoot) {
    const rootChildren = (await fetchDirItems(agentRelRoot)).filter(
      (item) => item.kind === 'directory' && !item.name.startsWith('.'),
    )
    for (const child of rootChildren) {
      const candidate = `${child.path}/${rawPath}`
      const kind = await pathEntryUnder(candidate)
      if (kind) return { path: candidate, kind }
    }
    if (!rawPath.includes('/')) {
      for (const child of rootChildren) {
        const subDirs = (await fetchDirItems(child.path)).filter(
          (item) => item.kind === 'directory' && NESTED_CODE_DIRS.has(item.name),
        )
        for (const sub of subDirs) {
          const candidate = `${sub.path}/${rawPath}`
          const kind = await pathEntryUnder(candidate)
          if (kind) return { path: candidate, kind }
        }
      }
    }
  }

  return { path: defaultAgentPath(rawPath, agentRelRoot), kind: 'missing' }
}

