export function normalizeBookmarkDedupKey(rawUrl: string): string {
  const trimmed = rawUrl.trim()
  if (!trimmed) return ''
  try {
    const parsed = new URL(trimmed)
    const scheme = parsed.protocol.toLowerCase()
    const host = parsed.hostname.toLowerCase()
    const port = parsed.port ? `:${parsed.port}` : ''
    const path = parsed.pathname === '/' ? '' : parsed.pathname
    return `${scheme}//${host}${port}${path}${parsed.search}${parsed.hash}`
  } catch {
    return trimmed.replace(/\/+$/, '').toLowerCase()
  }
}

export function summarizeBookmarkFolders<T extends { folder: string }>(
  bookmarks: T[],
  existingUrlKeys: Set<string>,
  getUrl: (b: T) => string,
): Array<{ folder: string; total: number; fresh: number }> {
  const counts = new Map<string, { total: number; fresh: number }>()
  for (const bm of bookmarks) {
    const folder = bm.folder.trim() || '浏览器书签'
    const entry = counts.get(folder) ?? { total: 0, fresh: 0 }
    entry.total += 1
    const key = normalizeBookmarkDedupKey(getUrl(bm))
    if (!key || !existingUrlKeys.has(key)) {
      entry.fresh += 1
    }
    counts.set(folder, entry)
  }
  return Array.from(counts.entries()).map(([folder, stats]) => ({
    folder,
    total: stats.total,
    fresh: stats.fresh,
  }))
}

export function filterBookmarksForImport<
  T extends { title: string; url: string; folder: string; folder_path: string },
>(bookmarks: T[], query: string, folder: string): T[] {
  const q = query.trim().toLowerCase()
  const activeFolder = folder.trim()
  return bookmarks.filter((bm) => {
    if (activeFolder && activeFolder !== '全部' && bm.folder !== activeFolder) {
      return false
    }
    if (!q) return true
    return (
      bm.title.toLowerCase().includes(q) ||
      bm.url.toLowerCase().includes(q) ||
      bm.folder.toLowerCase().includes(q) ||
      bm.folder_path.toLowerCase().includes(q)
    )
  })
}

export function buildBookmarkImportToast(result: {
  imported_count: number
  skipped_count: number
  created_groups: unknown[]
}): string {
  const { imported_count, skipped_count, created_groups } = result
  const groupCount = Array.isArray(created_groups) ? created_groups.length : 0
  if (imported_count === 0) {
    return skipped_count > 0
      ? `未发现可导入的新书签（已跳过 ${skipped_count} 个重复或无效链接）`
      : '未导入任何书签'
  }
  const details: string[] = []
  if (groupCount > 0) details.push(`新建 ${groupCount} 个分组`)
  if (skipped_count > 0) details.push(`跳过 ${skipped_count} 个重复`)
  return details.length > 0
    ? `已导入 ${imported_count} 个书签（${details.join('，')}）`
    : `已导入 ${imported_count} 个书签，可直接点击内置打开`
}
