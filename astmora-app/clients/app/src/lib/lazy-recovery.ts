import { lazy, type ComponentType, type LazyExoticComponent } from 'react'

export const CHUNK_RELOAD_STORAGE_KEY = 'astmora.chunk_reload_at'
export const CHUNK_RELOAD_COOLDOWN_MS = 15_000
const PROBE_TIMEOUT_MS = 2_500
const PROBE_RETRY_DELAY_MS = 700
const HOLD_BEFORE_REJECT_MS = 4_000

const CHUNK_ERROR_PATTERNS = [
  'importing a module script failed',
  'failed to fetch dynamically imported module',
  'error loading dynamically imported module',
  'failed to load module script',
  'loading chunk',
  'loading css chunk',
  'unable to preload css',
  'chunkloaderror',
]

export type ChunkStorageLike = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>

export type ChunkRecoveryOptions = {
  storage?: ChunkStorageLike | null
  now?: () => number
  cooldownMs?: number
  reload?: () => void
  probeReachable?: () => Promise<boolean>
  holdBeforeRejectMs?: number
}

let inFlightRecovery: Promise<boolean> | null = null

export function isChunkLoadError(error: unknown): boolean {
  let current: unknown = error
  for (let depth = 0; depth < 4 && current != null; depth += 1) {
    if (typeof current === 'string') {
      const lower = current.toLowerCase()
      if (CHUNK_ERROR_PATTERNS.some((pattern) => lower.includes(pattern))) {
        return true
      }
      return false
    }
    if (typeof current !== 'object') {
      return false
    }
    const record = current as { name?: unknown; message?: unknown; cause?: unknown }
    if (typeof record.name === 'string' && record.name.toLowerCase() === 'chunkloaderror') {
      return true
    }
    if (typeof record.message === 'string') {
      const lower = record.message.toLowerCase()
      if (CHUNK_ERROR_PATTERNS.some((pattern) => lower.includes(pattern))) {
        return true
      }
    }
    current = record.cause
  }
  return false
}

function defaultStorage(): ChunkStorageLike | null {
  try {
    return typeof window !== 'undefined' ? window.sessionStorage : null
  } catch {
    return null
  }
}

export function readLastChunkReloadAt(storage: ChunkStorageLike | null = defaultStorage()): number {
  if (!storage) return 0
  try {
    const raw = storage.getItem(CHUNK_RELOAD_STORAGE_KEY)
    if (!raw) return 0
    const parsed = Number(raw)
    return Number.isFinite(parsed) && parsed > 0 ? parsed : 0
  } catch {
    return 0
  }
}

export function stampChunkReloadAt(
  timestamp: number,
  storage: ChunkStorageLike | null = defaultStorage(),
): void {
  if (!storage) return
  try {
    storage.setItem(CHUNK_RELOAD_STORAGE_KEY, String(timestamp))
  } catch {
    // Ignore storage failures in restricted contexts.
  }
}

export function clearChunkReloadGuard(storage: ChunkStorageLike | null = defaultStorage()): void {
  if (!storage) return
  try {
    storage.removeItem(CHUNK_RELOAD_STORAGE_KEY)
  } catch {
    // Ignore storage failures in restricted contexts.
  }
}

export function reloadPageForChunkUpdate(opts?: {
  storage?: ChunkStorageLike | null
  now?: () => number
  reload?: () => void
}): void {
  const storage = opts && 'storage' in opts ? opts.storage ?? null : defaultStorage()
  const now = opts?.now ?? Date.now
  stampChunkReloadAt(now(), storage)
  if (opts?.reload) {
    opts.reload()
    return
  }
  if (typeof window !== 'undefined') {
    window.location.reload()
  }
}

async function probeUrlOnce(
  url: string,
  fetchFn: typeof fetch,
  timeoutMs: number,
): Promise<boolean> {
  const controller = typeof AbortController !== 'undefined' ? new AbortController() : null
  const timer = controller ? setTimeout(() => controller.abort(), timeoutMs) : null
  try {
    const response = await fetchFn(url, {
      method: 'HEAD',
      cache: 'no-store',
      credentials: 'same-origin',
      signal: controller?.signal,
    })
    return response.status < 500
  } catch {
    return false
  } finally {
    if (timer !== null) clearTimeout(timer)
  }
}

export async function probeSameOriginReachable(opts?: {
  href?: string
  protocol?: string
  fetchFn?: typeof fetch
  timeoutMs?: number
  retryDelayMs?: number
}): Promise<boolean> {
  const protocol =
    opts?.protocol ?? (typeof window !== 'undefined' ? window.location.protocol : '')
  if (protocol !== 'http:' && protocol !== 'https:') {
    return true
  }
  const href = opts?.href ?? (typeof window !== 'undefined' ? window.location.href : '')
  const fetchFn = opts?.fetchFn ?? (typeof fetch === 'function' ? fetch : undefined)
  if (!href || !fetchFn) {
    return true
  }
  let probeUrl: string
  try {
    probeUrl = new URL('/', href).toString()
  } catch {
    return true
  }
  const timeoutMs = opts?.timeoutMs ?? PROBE_TIMEOUT_MS
  if (await probeUrlOnce(probeUrl, fetchFn, timeoutMs)) {
    return true
  }
  const retryDelayMs = opts?.retryDelayMs ?? PROBE_RETRY_DELAY_MS
  if (retryDelayMs > 0) {
    await new Promise<void>((resolve) => {
      setTimeout(resolve, retryDelayMs)
    })
  }
  return probeUrlOnce(probeUrl, fetchFn, timeoutMs)
}

async function runRecoveryAttempt(opts?: ChunkRecoveryOptions): Promise<boolean> {
  const storage = opts && 'storage' in opts ? opts.storage ?? null : defaultStorage()
  const now = opts?.now ?? Date.now
  const cooldownMs = opts?.cooldownMs ?? CHUNK_RELOAD_COOLDOWN_MS
  const lastReloadAt = readLastChunkReloadAt(storage)
  const currentTime = now()
  if (lastReloadAt > 0 && currentTime - lastReloadAt < cooldownMs) {
    return false
  }

  const probe = opts?.probeReachable ?? (() => probeSameOriginReachable())
  const reachable = await probe()
  if (!reachable) {
    return false
  }

  stampChunkReloadAt(now(), storage)
  if (opts?.reload) {
    opts.reload()
  } else if (typeof window !== 'undefined') {
    window.location.reload()
  }
  return true
}

export function recoverFromChunkLoadError(opts?: ChunkRecoveryOptions): Promise<boolean> {
  const useSingleFlight = opts === undefined
  if (useSingleFlight && inFlightRecovery) {
    return inFlightRecovery
  }

  const promise = runRecoveryAttempt(opts).then(
    (reloaded) => {
      if (useSingleFlight) {
        if (reloaded) {
          setTimeout(() => {
            if (inFlightRecovery === promise) {
              inFlightRecovery = null
            }
          }, HOLD_BEFORE_REJECT_MS)
        } else if (inFlightRecovery === promise) {
          inFlightRecovery = null
        }
      }
      return reloaded
    },
    (err) => {
      if (useSingleFlight && inFlightRecovery === promise) {
        inFlightRecovery = null
      }
      throw err
    },
  )

  if (useSingleFlight) {
    inFlightRecovery = promise
  }
  return promise
}

export function resetChunkRecoveryStateForTest(): void {
  inFlightRecovery = null
}

export async function loadWithChunkRecovery<T>(
  loader: () => Promise<T>,
  opts?: ChunkRecoveryOptions,
): Promise<T> {
  try {
    return await loader()
  } catch (error) {
    if (isChunkLoadError(error)) {
      const reloaded = await recoverFromChunkLoadError(opts)
      if (reloaded) {
        const holdMs = opts?.holdBeforeRejectMs ?? HOLD_BEFORE_REJECT_MS
        return await new Promise<T>((_resolve, reject) => {
          setTimeout(() => reject(error), holdMs)
        })
      }
    }
    throw error
  }
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export function lazyWithRecovery<T extends ComponentType<any>>(
  loader: () => Promise<{ default: T }>,
): LazyExoticComponent<T> {
  return lazy(() => loadWithChunkRecovery(loader))
}

export function installChunkErrorRecovery(target?: Pick<Window, 'addEventListener' | 'removeEventListener'>): () => void {
  const win = target ?? (typeof window !== 'undefined' ? window : undefined)
  if (!win) return () => {}
  const onPreloadError = (event: Event) => {
    event.preventDefault()
    void recoverFromChunkLoadError()
  }
  win.addEventListener('vite:preloadError', onPreloadError)
  return () => {
    win.removeEventListener('vite:preloadError', onPreloadError)
  }
}
