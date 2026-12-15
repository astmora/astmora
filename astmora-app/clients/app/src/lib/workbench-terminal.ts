export const MAX_TERM_TABS = 16

export type TermTab = {
  id: string
  label: string
}

export type RemoteTerminalSession = {
  id: string
  title?: string
  cwd?: string
  alive?: boolean
  exitCode?: number | null
}

export type TerminalKeyEventLike = {
  type?: string
  key: string
  ctrlKey: boolean
  shiftKey: boolean
  altKey: boolean
  metaKey: boolean
  repeat?: boolean
}

export type TerminalShortcutAction =
  | { kind: 'pass' }
  | { kind: 'copy'; clearSelection: boolean; preventDefault: boolean }
  | { kind: 'paste'; mode: 'clipboard' | 'native'; preventDefault: boolean }

const TERM_ID_INDEX_RE = /^term-(\d+)$/

function parseTermIndex(id: string): number | null {
  const match = TERM_ID_INDEX_RE.exec(id)
  if (!match) return null
  const num = Number(match[1])
  return Number.isSafeInteger(num) ? num : null
}

function formatFallbackLabel(id: string): string {
  const idx = parseTermIndex(id)
  return idx !== null ? `终端 ${idx}` : id
}

/**
 * Resolves terminal keyboard shortcuts so clipboard actions do not leak control
 * sequences to the PTY and SIGINT (`Ctrl+C` with no selection) stays intact.
 */
export function resolveTerminalShortcut(
  event: TerminalKeyEventLike,
  options: { hasSelection: boolean; isMac: boolean; isTauri: boolean },
): TerminalShortcutAction {
  const key = (event.key || '').toLowerCase()
  const { ctrlKey, shiftKey, altKey, metaKey } = event

  if ((ctrlKey && shiftKey && !altKey && !metaKey && key === 'c') || (ctrlKey && !shiftKey && !altKey && !metaKey && key === 'insert')) {
    return { kind: 'copy', clearSelection: false, preventDefault: true }
  }

  if (options.isMac && metaKey && !ctrlKey && !altKey && !shiftKey && key === 'c') {
    if (options.hasSelection) {
      return { kind: 'copy', clearSelection: false, preventDefault: true }
    }
    return { kind: 'pass' }
  }

  if (ctrlKey && !shiftKey && !altKey && !metaKey && key === 'c') {
    if (options.hasSelection) {
      return { kind: 'copy', clearSelection: true, preventDefault: true }
    }
    return { kind: 'pass' }
  }

  if ((ctrlKey && shiftKey && !altKey && !metaKey && key === 'v') || (!ctrlKey && shiftKey && !altKey && !metaKey && key === 'insert')) {
    return { kind: 'paste', mode: 'clipboard', preventDefault: true }
  }

  const isPlatformPaste =
    (!options.isMac && ctrlKey && !shiftKey && !altKey && !metaKey && key === 'v') ||
    (options.isMac && metaKey && !ctrlKey && !altKey && !shiftKey && key === 'v')

  if (isPlatformPaste) {
    if (options.isTauri) {
      return { kind: 'paste', mode: 'clipboard', preventDefault: true }
    }
    return { kind: 'paste', mode: 'native', preventDefault: false }
  }

  return { kind: 'pass' }
}

/** Orders numbered `term-N` tabs numerically before any custom IDs. */
export function sortTermTabs(tabs: TermTab[]): TermTab[] {
  return [...tabs].sort((a, b) => {
    const aNum = parseTermIndex(a.id)
    const bNum = parseTermIndex(b.id)
    if (aNum !== null && bNum !== null) return aNum - bNum
    if (aNum !== null) return -1
    if (bNum !== null) return 1
    return a.id.localeCompare(b.id)
  })
}

/** Allocates the lowest unused `term-N` tab spec. */
export function nextTermTab(existing: TermTab[]): TermTab {
  const used = new Set(existing.map((tab) => tab.id))
  for (let index = 1; index <= existing.length + 1; index += 1) {
    const id = `term-${index}`
    if (!used.has(id)) {
      return { id, label: `终端 ${index}` }
    }
  }
  const fallbackIndex = existing.length + 1
  return { id: `term-${fallbackIndex}`, label: `终端 ${fallbackIndex}` }
}

/** Merges surviving backend PTY sessions into local tabs up to `MAX_TERM_TABS`. */
export function mergeRemoteTerminalSessions(
  currentTabs: TermTab[],
  remoteSessions: RemoteTerminalSession[],
  closedIds?: ReadonlySet<string>,
): TermTab[] {
  const merged = [...currentTabs]
  const seen = new Set(merged.map((tab) => tab.id))

  for (const session of remoteSessions) {
    if (merged.length >= MAX_TERM_TABS) break
    const id = typeof session.id === 'string' ? session.id.trim() : ''
    if (!id || seen.has(id) || closedIds?.has(id)) continue
    seen.add(id)
    const label = (session.title ?? '').trim() || formatFallbackLabel(id)
    merged.push({ id, label })
  }

  return sortTermTabs(merged)
}

/** Picks the next active tab ID when closing a tab. */
export function nextActiveTabAfterClose(
  tabs: TermTab[],
  closingId: string,
  activeId: string,
): string {
  if (activeId !== closingId) return activeId
  const idx = tabs.findIndex((tab) => tab.id === closingId)
  const remaining = tabs.filter((tab) => tab.id !== closingId)
  if (remaining.length === 0) return activeId
  const clamped = Math.min(Math.max(idx, 0), remaining.length - 1)
  return remaining[clamped]?.id ?? activeId
}
