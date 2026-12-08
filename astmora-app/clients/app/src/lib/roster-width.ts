export const ROSTER_WIDTH_KEY = 'astmora-roster-width'
export const ROSTER_MIN = 240
export const ROSTER_MAX = 520
export const ROSTER_DEFAULT = 320
export const ROSTER_MAX_RATIO = 0.5

/** Compute the responsive default width for the desktop Messages roster list. */
export function defaultRosterWidth(viewportWidth?: number): number {
  const vw = viewportWidth ?? (typeof window !== 'undefined' ? window.innerWidth : undefined)
  if (typeof vw === 'number' && Number.isFinite(vw)) {
    if (vw < 1024) return 280
    if (vw >= 1800) return 340
  }
  return ROSTER_DEFAULT
}

/** Compute the upper width bound, capped by both ROSTER_MAX and 50% of the container width. */
export function maxRosterWidth(containerWidth?: number): number {
  if (typeof containerWidth === 'number' && Number.isFinite(containerWidth) && containerWidth > 0) {
    return Math.max(ROSTER_MIN, Math.min(ROSTER_MAX, Math.floor(containerWidth * ROSTER_MAX_RATIO)))
  }
  return ROSTER_MAX
}

/** Clamp a candidate roster width within [ROSTER_MIN, maxRosterWidth(containerWidth)]. */
export function clampRosterWidth(value: number, containerWidth?: number): number {
  const max = maxRosterWidth(containerWidth)
  if (!Number.isFinite(value)) {
    return Math.min(max, Math.max(ROSTER_MIN, defaultRosterWidth()))
  }
  return Math.min(max, Math.max(ROSTER_MIN, Math.round(value)))
}

/** Read persisted roster width from storage, falling back cleanly on missing or invalid values. */
export function readRosterWidth(
  storage: Pick<Storage, 'getItem'> | null = typeof localStorage !== 'undefined' ? localStorage : null,
  viewportWidth?: number,
): number {
  try {
    const raw = storage?.getItem(ROSTER_WIDTH_KEY)
    if (!raw || !raw.trim()) return defaultRosterWidth(viewportWidth)
    const parsed = Number(raw)
    if (!Number.isFinite(parsed)) return defaultRosterWidth(viewportWidth)
    return clampRosterWidth(parsed)
  } catch {
    return defaultRosterWidth(viewportWidth)
  }
}

/** Persist a clamped roster width to storage and return the stored pixel value. */
export function writeRosterWidth(
  value: number,
  storage: Pick<Storage, 'setItem'> | null = typeof localStorage !== 'undefined' ? localStorage : null,
): number {
  const clamped = clampRosterWidth(value)
  try {
    storage?.setItem(ROSTER_WIDTH_KEY, String(clamped))
  } catch {
    // Roster width still applies for this session when storage is blocked.
  }
  return clamped
}
