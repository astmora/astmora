/**
 * Stateless, content-addressed read-only cache for bundled plugin UI HTML
 * fetched from the active Astmora host (local or remote over P2P Mesh).
 *
 * Design invariants:
 * - Stores ONLY static UI code (`html`, `sha256`, `entry`, `bridge_scopes`),
 *   NEVER user/business data (all business state stays on the host).
 * - Always revalidates with the host via `If-None-Match: "<sha256>"`:
 *   - `304 Not Modified` -> 0 bytes transferred over P2P, instant render.
 *   - `200 OK` -> caches the updated bundle keyed by `(hostBase, pluginId, entry)`.
 * - Gracefully degrades to in-memory LRU when IndexedDB is unavailable
 *   (private mode, SSR, restricted WebView, Node tests).
 */

export type CachedPluginUiBundle = {
  key: string
  host_base: string
  plugin_id: string
  entry: string
  html: string
  sha256: string
  bridge_scopes: string[]
  bytes: number
  cached_at: number
  last_used_at: number
}

export type PluginUiBundlePayload = {
  ok: boolean
  plugin_id: string
  entry: string
  html: string
  sha256: string
  bridge_scopes: string[]
  from_cache?: boolean
}

export type PluginUiCacheBackend = {
  get(key: string): Promise<CachedPluginUiBundle | null>
  put(record: CachedPluginUiBundle): Promise<void>
  delete(key: string): Promise<void>
  listAll(): Promise<CachedPluginUiBundle[]>
  clear(): Promise<void>
}

const IDB_DB_NAME = 'astmora-plugin-ui-cache-v1'
const IDB_STORE_NAME = 'bundles'
const DEFAULT_MAX_ENTRIES = 32
const DEFAULT_MAX_BYTES = 24 * 1024 * 1024

export function normalizePluginUiHostKey(hostBase: string): string {
  const trimmed = (hostBase || '').trim().replace(/\/+$/, '')
  return trimmed || 'same-origin'
}

export function makePluginUiCacheKey(hostBase: string, pluginId: string, entry?: string): string {
  const normHost = normalizePluginUiHostKey(hostBase)
  const normId = (pluginId || '').trim()
  const normEntry = (entry || '').trim()
  return `${normHost}::${normId}::${normEntry}`
}

function estimateBundleBytes(html: string): number {
  if (typeof TextEncoder !== 'undefined') {
    return new TextEncoder().encode(html).byteLength
  }
  return html.length * 2
}

class IndexedDbPluginUiBackend implements PluginUiCacheBackend {
  private dbPromise: Promise<IDBDatabase | null> | null = null

  private openDb(): Promise<IDBDatabase | null> {
    if (typeof indexedDB === 'undefined') {
      return Promise.resolve(null)
    }
    if (this.dbPromise) return this.dbPromise
    this.dbPromise = new Promise<IDBDatabase | null>((resolve) => {
      try {
        const req = indexedDB.open(IDB_DB_NAME, 1)
        req.onupgradeneeded = () => {
          const db = req.result
          if (!db.objectStoreNames.contains(IDB_STORE_NAME)) {
            db.createObjectStore(IDB_STORE_NAME, { keyPath: 'key' })
          }
        }
        req.onsuccess = () => resolve(req.result)
        req.onerror = () => resolve(null)
        req.onblocked = () => resolve(null)
      } catch {
        resolve(null)
      }
    })
    return this.dbPromise
  }

  async get(key: string): Promise<CachedPluginUiBundle | null> {
    const db = await this.openDb()
    if (!db) return null
    return new Promise((resolve) => {
      try {
        const tx = db.transaction(IDB_STORE_NAME, 'readonly')
        const req = tx.objectStore(IDB_STORE_NAME).get(key)
        req.onsuccess = () => {
          const val = req.result as CachedPluginUiBundle | undefined
          resolve(val && typeof val.html === 'string' && typeof val.sha256 === 'string' ? val : null)
        }
        req.onerror = () => resolve(null)
      } catch {
        resolve(null)
      }
    })
  }

  async put(record: CachedPluginUiBundle): Promise<void> {
    const db = await this.openDb()
    if (!db) return
    await new Promise<void>((resolve) => {
      try {
        const tx = db.transaction(IDB_STORE_NAME, 'readwrite')
        tx.objectStore(IDB_STORE_NAME).put(record)
        tx.oncomplete = () => resolve()
        tx.onerror = () => resolve()
        tx.onabort = () => resolve()
      } catch {
        resolve()
      }
    })
  }

  async delete(key: string): Promise<void> {
    const db = await this.openDb()
    if (!db) return
    await new Promise<void>((resolve) => {
      try {
        const tx = db.transaction(IDB_STORE_NAME, 'readwrite')
        tx.objectStore(IDB_STORE_NAME).delete(key)
        tx.oncomplete = () => resolve()
        tx.onerror = () => resolve()
        tx.onabort = () => resolve()
      } catch {
        resolve()
      }
    })
  }

  async listAll(): Promise<CachedPluginUiBundle[]> {
    const db = await this.openDb()
    if (!db) return []
    return new Promise((resolve) => {
      try {
        const tx = db.transaction(IDB_STORE_NAME, 'readonly')
        const req = tx.objectStore(IDB_STORE_NAME).getAll()
        req.onsuccess = () => {
          const items = Array.isArray(req.result) ? (req.result as CachedPluginUiBundle[]) : []
          resolve(items)
        }
        req.onerror = () => resolve([])
      } catch {
        resolve([])
      }
    })
  }

  async clear(): Promise<void> {
    const db = await this.openDb()
    if (!db) return
    await new Promise<void>((resolve) => {
      try {
        const tx = db.transaction(IDB_STORE_NAME, 'readwrite')
        tx.objectStore(IDB_STORE_NAME).clear()
        tx.oncomplete = () => resolve()
        tx.onerror = () => resolve()
        tx.onabort = () => resolve()
      } catch {
        resolve()
      }
    })
  }
}

export class PluginUiBundleCache {
  private readonly mem = new Map<string, CachedPluginUiBundle>()
  private readonly backend: PluginUiCacheBackend | null
  private readonly maxEntries: number
  private readonly maxBytes: number

  constructor(options?: {
    backend?: PluginUiCacheBackend | null
    maxEntries?: number
    maxBytes?: number
  }) {
    this.backend =
      options && 'backend' in options
        ? (options.backend ?? null)
        : new IndexedDbPluginUiBackend()
    this.maxEntries = Math.max(1, options?.maxEntries ?? DEFAULT_MAX_ENTRIES)
    this.maxBytes = Math.max(1024, options?.maxBytes ?? DEFAULT_MAX_BYTES)
  }

  async get(hostBase: string, pluginId: string, entry?: string): Promise<CachedPluginUiBundle | null> {
    const key = makePluginUiCacheKey(hostBase, pluginId, entry)
    const now = Date.now()
    const inMem = this.mem.get(key)
    if (inMem) {
      inMem.last_used_at = now
      return inMem
    }
    if (!this.backend) return null
    const fromDisk = await this.backend.get(key)
    if (!fromDisk) return null
    fromDisk.last_used_at = now
    this.mem.set(key, fromDisk)
    return fromDisk
  }

  async put(
    hostBase: string,
    pluginId: string,
    entry: string | undefined,
    payload: Omit<PluginUiBundlePayload, 'ok' | 'from_cache'>,
  ): Promise<CachedPluginUiBundle> {
    const key = makePluginUiCacheKey(hostBase, pluginId, entry)
    const now = Date.now()
    const record: CachedPluginUiBundle = {
      key,
      host_base: normalizePluginUiHostKey(hostBase),
      plugin_id: payload.plugin_id,
      entry: payload.entry,
      html: payload.html,
      sha256: payload.sha256,
      bridge_scopes: Array.isArray(payload.bridge_scopes) ? [...payload.bridge_scopes] : [],
      bytes: estimateBundleBytes(payload.html),
      cached_at: now,
      last_used_at: now,
    }
    this.mem.set(key, record)
    if (this.backend) {
      await this.backend.put(record)
    }
    await this.evictIfNeeded()
    return record
  }

  async deletePlugin(hostBase: string, pluginId: string): Promise<void> {
    const prefix = `${normalizePluginUiHostKey(hostBase)}::${pluginId.trim()}::`
    for (const k of Array.from(this.mem.keys())) {
      if (k.startsWith(prefix)) {
        this.mem.delete(k)
      }
    }
    if (this.backend) {
      const all = await this.backend.listAll()
      for (const item of all) {
        if (item.key.startsWith(prefix)) {
          await this.backend.delete(item.key)
        }
      }
    }
  }

  async clearAll(): Promise<void> {
    this.mem.clear()
    if (this.backend) {
      await this.backend.clear()
    }
  }

  private async evictIfNeeded(): Promise<void> {
    const combined = new Map<string, CachedPluginUiBundle>()
    if (this.backend) {
      const diskItems = await this.backend.listAll()
      for (const item of diskItems) {
        combined.set(item.key, item)
      }
    }
    for (const [k, v] of this.mem.entries()) {
      combined.set(k, v)
    }

    let entries = Array.from(combined.values())
    let totalBytes = entries.reduce((sum, item) => sum + (item.bytes || 0), 0)
    if (entries.length <= this.maxEntries && totalBytes <= this.maxBytes) {
      return
    }

    entries.sort((a, b) => (a.last_used_at || 0) - (b.last_used_at || 0))
    while (entries.length > 1 && (entries.length > this.maxEntries || totalBytes > this.maxBytes)) {
      const victim = entries.shift()
      if (!victim) break
      totalBytes -= victim.bytes || 0
      this.mem.delete(victim.key)
      if (this.backend) {
        await this.backend.delete(victim.key)
      }
    }
  }
}

export const defaultPluginUiCache = new PluginUiBundleCache()

export async function fetchPluginUiBundleWithCache(opts: {
  url: string
  hostBase: string
  pluginId: string
  entry?: string
  forceRefresh?: boolean
  cache?: PluginUiBundleCache
  fetchImpl?: typeof fetch
}): Promise<PluginUiBundlePayload> {
  const cache = opts.cache ?? defaultPluginUiCache
  const fetchImpl = opts.fetchImpl ?? fetch
  const cached = opts.forceRefresh
    ? null
    : await cache.get(opts.hostBase, opts.pluginId, opts.entry)

  const headers: Record<string, string> = { accept: 'application/json' }
  if (cached?.sha256) {
    headers['if-none-match'] = `"${cached.sha256}"`
  }

  const response = await fetchImpl(opts.url, {
    headers,
    cache: 'no-store',
  })

  if (response.status === 304) {
    if (cached) {
      return {
        ok: true,
        plugin_id: cached.plugin_id,
        entry: cached.entry,
        html: cached.html,
        sha256: cached.sha256,
        bridge_scopes: [...cached.bridge_scopes],
        from_cache: true,
      }
    }
    // Unexpected 304 without cached entry: retry unconditionally once.
    return fetchPluginUiBundleWithCache({ ...opts, forceRefresh: true })
  }

  const payload = (await response.json().catch(() => null)) as
    | (PluginUiBundlePayload & { error?: string })
    | null
  if (!response.ok || !payload?.ok || typeof payload.html !== 'string') {
    throw new Error(payload?.error || '无法加载 HTML 插件界面')
  }

  if (typeof payload.sha256 === 'string' && payload.sha256.trim()) {
    await cache.put(opts.hostBase, opts.pluginId, opts.entry, {
      plugin_id: payload.plugin_id,
      entry: payload.entry,
      html: payload.html,
      sha256: payload.sha256.trim(),
      bridge_scopes: Array.isArray(payload.bridge_scopes) ? payload.bridge_scopes : [],
    })
  }

  return {
    ...payload,
    from_cache: false,
  }
}
