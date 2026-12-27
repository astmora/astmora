export const MAX_AUTO_CLIPBOARD_CHARS = 200_000

export type ClipboardShortcutKind = 'copy' | 'paste' | null

export type ClipboardShortcutEventLike = {
  key: string
  code: string
  ctrlKey: boolean
  metaKey: boolean
  altKey: boolean
  shiftKey: boolean
}

export type RemoteClipboardSyncDirection = 'push' | 'pull' | null

export type RemoteClipboardSyncSnapshot = {
  lastLocalText: string | null
  lastRemoteText: string | null
  lastDirection: RemoteClipboardSyncDirection
  lastSyncedAt: number
}

/**
 * Classifies whether a desktop keyboard shortcut represents a clipboard copy/cut or paste
 * gesture on the target host platform.
 */
export function classifyClipboardShortcut(
  e: ClipboardShortcutEventLike,
  remotePlatform?: string | null,
): ClipboardShortcutKind {
  if (e.altKey) return null
  const platform = (remotePlatform ?? '').toLowerCase()
  const isRemoteMac = platform === 'macos' || platform === 'darwin'
  const keyLower = (e.key || '').toLowerCase()
  const code = e.code || ''

  const isV = code === 'KeyV' || keyLower === 'v'
  const isC = code === 'KeyC' || keyLower === 'c'
  const isX = code === 'KeyX' || keyLower === 'x'
  const isInsert = code === 'Insert' || e.key === 'Insert'

  if (isRemoteMac && e.metaKey && !e.ctrlKey) {
    if (isV) return 'paste'
    if (isC || isX) return 'copy'
  }

  if (e.ctrlKey && !e.metaKey) {
    if (isV) return 'paste'
    if (isC || isX) return 'copy'
    if (isInsert && !e.shiftKey) return 'copy'
  }

  if (!e.ctrlKey && !e.metaKey && e.shiftKey && isInsert) {
    return 'paste'
  }

  return null
}

/**
 * Loop-proof bidirectional remote clipboard synchronization state machine.
 *
 * Tracks last observed local and remote clipboard texts separately so:
 * - Initial connect (`seedRemote`) never overwrites the user's local clipboard with stale remote text.
 * - Pushing local -> remote marks both sides equal so the next remote check will NOT echo back.
 * - Pulling remote -> local marks both sides equal so the next focus/Ctrl+V check will NOT re-push.
 */
export class RemoteClipboardSyncController {
  private lastLocalText: string | null = null
  private lastRemoteText: string | null = null
  private lastDirection: RemoteClipboardSyncDirection = null
  private lastSyncedAt = 0
  private generation = 0
  private pushInFlight: Promise<boolean> | null = null
  private pullInFlight: Promise<boolean> | null = null

  reset(): void {
    this.generation += 1
    this.lastLocalText = null
    this.lastRemoteText = null
    this.lastDirection = null
    this.lastSyncedAt = 0
    this.pushInFlight = null
    this.pullInFlight = null
  }

  snapshot(): RemoteClipboardSyncSnapshot {
    return {
      lastLocalText: this.lastLocalText,
      lastRemoteText: this.lastRemoteText,
      lastDirection: this.lastDirection,
      lastSyncedAt: this.lastSyncedAt,
    }
  }

  /**
   * Records the remote clipboard contents observed on initial stream connect without writing
   * to the local clipboard.
   */
  seedRemote(remoteText: string | null | undefined): void {
    if (typeof remoteText === 'string' && remoteText.length > 0) {
      this.lastRemoteText = remoteText
    }
  }

  /**
   * Records a manual user-initiated push so subsequent automatic ticks don't duplicate it.
   */
  noteManualPush(text: string, now = Date.now()): void {
    if (!text) return
    this.lastLocalText = text
    this.lastRemoteText = text
    this.lastDirection = 'push'
    this.lastSyncedAt = now
  }

  /**
   * Records a manual user-initiated pull so subsequent automatic ticks don't bounce it back.
   */
  noteManualPull(text: string, wroteLocal: boolean, now = Date.now()): void {
    if (!text) return
    this.lastRemoteText = text
    if (wroteLocal) {
      this.lastLocalText = text
    }
    this.lastDirection = 'pull'
    this.lastSyncedAt = now
  }

  /**
   * Synchronizes local clipboard text -> remote host if it changed since the last observed
   * local text. Deduplicates concurrent calls.
   */
  async syncLocalToRemote(
    readLocal: () => Promise<string | null>,
    pushRemote: (text: string) => Promise<void>,
    now = Date.now(),
  ): Promise<boolean> {
    if (this.pushInFlight) {
      return this.pushInFlight
    }
    const gen = this.generation
    const job = (async () => {
      const localText = await readLocal()
      if (gen !== this.generation) return false
      if (!localText || localText.length > MAX_AUTO_CLIPBOARD_CHARS) {
        return false
      }
      if (localText === this.lastLocalText) {
        return false
      }
      await pushRemote(localText)
      if (gen !== this.generation) return false
      this.lastLocalText = localText
      this.lastRemoteText = localText
      this.lastDirection = 'push'
      this.lastSyncedAt = now
      return true
    })()

    this.pushInFlight = job
    try {
      return await job
    } finally {
      if (this.pushInFlight === job) {
        this.pushInFlight = null
      }
    }
  }

  /**
   * Synchronizes remote clipboard text -> local host if the remote clipboard changed since
   * the last observed remote text. Deduplicates concurrent calls.
   */
  async syncRemoteToLocal(
    readRemote: () => Promise<string | null>,
    writeLocal: (text: string) => Promise<boolean>,
    now = Date.now(),
  ): Promise<boolean> {
    if (this.pullInFlight) {
      return this.pullInFlight
    }
    const gen = this.generation
    const job = (async () => {
      const remoteText = await readRemote()
      if (gen !== this.generation) return false
      if (!remoteText || remoteText.length > MAX_AUTO_CLIPBOARD_CHARS) {
        return false
      }
      if (remoteText === this.lastRemoteText) {
        return false
      }
      const wrote = await writeLocal(remoteText)
      if (gen !== this.generation) return false
      this.lastRemoteText = remoteText
      if (wrote) {
        this.lastLocalText = remoteText
        this.lastDirection = 'pull'
        this.lastSyncedAt = now
      }
      return wrote
    })()

    this.pullInFlight = job
    try {
      return await job
    } finally {
      if (this.pullInFlight === job) {
        this.pullInFlight = null
      }
    }
  }
}
