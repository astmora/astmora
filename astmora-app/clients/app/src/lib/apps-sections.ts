export type AppsLaunchpadSection = 'all' | 'workbench' | 'web' | 'local' | 'workspace'

export const APPS_SECTION_STORAGE_KEY = 'astmora.apps.section.v1'

type StorageReaderLike = Pick<Storage, 'getItem'>
type StorageWriterLike = Pick<Storage, 'setItem'>

function getDefaultStorage(): Storage | null {
  if (typeof window === 'undefined') return null
  try {
    return window.localStorage
  } catch {
    return null
  }
}

export function normalizeAppsSection(raw: unknown): AppsLaunchpadSection {
  if (
    raw === 'workbench' ||
    raw === 'local' ||
    raw === 'workspace' ||
    raw === 'all' ||
    raw === 'web'
  ) {
    return raw
  }
  return 'all'
}

export function itemMatchesAppsSection(kind: string, section: AppsLaunchpadSection): boolean {
  if (section === 'all') return true
  if (section === 'workbench') return false
  if (section === 'web') return kind === 'web'
  if (section === 'local') return kind === 'local'
  return kind === 'route' || kind === 'agent'
}

export function countItemsByAppsSection(
  items: ReadonlyArray<{ kind: string }>,
  workbenchCount = 0,
): {
  workbench: number
  web: number
  local: number
  workspace: number
  all: number
} {
  let web = 0
  let local = 0
  let workspace = 0
  for (const item of items) {
    if (item.kind === 'web') web += 1
    else if (item.kind === 'local') local += 1
    else if (item.kind === 'route' || item.kind === 'agent') workspace += 1
  }
  return { workbench: workbenchCount, web, local, workspace, all: items.length + workbenchCount }
}

export function filterGroupsForAppsSection<
  G extends { id: string },
  I extends { group_id: string; kind: string },
>(groups: readonly G[], items: readonly I[], section: AppsLaunchpadSection): G[] {
  if (section === 'all') return [...groups]
  const matchingGroupIds = new Set<string>()
  for (const item of items) {
    if (itemMatchesAppsSection(item.kind, section)) {
      matchingGroupIds.add(item.group_id)
    }
  }
  return groups.filter((group) => matchingGroupIds.has(group.id))
}

export function readStoredAppsSection(
  storage: StorageReaderLike | null = getDefaultStorage(),
): AppsLaunchpadSection {
  if (!storage) return 'all'
  try {
    return normalizeAppsSection(storage.getItem(APPS_SECTION_STORAGE_KEY))
  } catch {
    return 'all'
  }
}

export function writeStoredAppsSection(
  section: AppsLaunchpadSection,
  storage: StorageWriterLike | null = getDefaultStorage(),
): void {
  if (!storage) return
  try {
    storage.setItem(APPS_SECTION_STORAGE_KEY, section)
  } catch {
    // Ignore storage quota or privacy restrictions.
  }
}

export function defaultKindForAppsSection(section: AppsLaunchpadSection): 'web' | 'local' | 'route' {
  if (section === 'local') return 'local'
  if (section === 'workspace') return 'route'
  return 'web'
}
