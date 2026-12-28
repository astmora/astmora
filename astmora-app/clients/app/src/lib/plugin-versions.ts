/**
 * Shared lenient SemVer comparison & store update helpers for Workbench Apps and Plugins.
 */

export function compareVersions(a: string, b: string): number {
  const norm = (raw: string) => raw.trim().replace(/^v/i, '')
  const naStr = norm(a)
  const nbStr = norm(b)
  const parse = (v: string) =>
    v
      .split('.')
      .map((seg) => Number.parseInt(seg.replace(/\D.*$/, ''), 10) || 0)
  const sa = parse(naStr)
  const sb = parse(nbStr)
  for (let i = 0; i < Math.max(sa.length, sb.length); i += 1) {
    const na = sa[i] ?? 0
    const nb = sb[i] ?? 0
    if (na !== nb) return na - nb
  }
  return naStr.localeCompare(nbStr)
}

export function hasNewerVersion(
  latestVersion: string | undefined | null,
  installedVersion: string | undefined | null,
): boolean {
  if (!latestVersion || !installedVersion) return false
  return compareVersions(latestVersion, installedVersion) > 0
}

export function findRollbackVersion(
  availableVersions: readonly string[] | undefined,
  installedVersion: string | undefined | null,
): string | undefined {
  if (!availableVersions?.length || !installedVersion) return undefined
  const older = [...availableVersions]
    .filter((v) => compareVersions(v, installedVersion) < 0)
    .sort(compareVersions)
  return older.length > 0 ? older[older.length - 1] : undefined
}

export function sortVersionsDesc(versions: readonly string[] | undefined): string[] {
  if (!versions?.length) return []
  return Array.from(new Set(versions.filter(Boolean))).sort((a, b) => compareVersions(b, a))
}

export type InstalledVersionLike = {
  manifest: {
    id: string
    version: string
  }
}

export type StoreVersionLike = {
  id: string
  version: string
  installed_version?: string
}

/**
 * Computes a map of `appId -> storeItem` for every installed workbench app that has
 * a strictly newer version available in the App Store (picking the highest version if
 * multiple sources publish the same app).
 */
export function buildWorkbenchAppUpdateMap<T extends StoreVersionLike>(
  installedApps: readonly InstalledVersionLike[],
  storeApps: readonly T[] | undefined,
): Map<string, T> {
  const updates = new Map<string, T>()
  if (!storeApps?.length || !installedApps.length) return updates

  const installedById = new Map<string, string>()
  for (const app of installedApps) {
    installedById.set(app.manifest.id, app.manifest.version)
  }

  for (const storeItem of storeApps) {
    const installedVer = installedById.get(storeItem.id)
    if (!installedVer) continue
    if (!hasNewerVersion(storeItem.version, installedVer)) continue
    const prev = updates.get(storeItem.id)
    if (!prev || compareVersions(storeItem.version, prev.version) > 0) {
      updates.set(storeItem.id, storeItem)
    }
  }
  return updates
}
