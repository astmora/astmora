/**
 * Zero-iframe Native ESM Plugin Host & P2P Auto-Sync Loader.
 *
 * Architecture:
 * - Plugin UI code (`ui/entry.mjs` + optional co-located `.css`) is automatically
 *   synced over P2P from the active Host A onto Client B's stateless local module
 *   cache (local daemon `/api/plugins/local-modules/*` with Zero-Trust scan +
 *   `sha256` verification, falling back to IndexedDB in pure Web browsers).
 * - Modules are mounted directly into the host DOM via dynamic `import()` — ZERO
 *   `<iframe>`, native styling/popovers/shortcuts, millisecond local load.
 * - ALL business data (`storage`, `rpc`, `hostFetch`, `workspace`, `agents`,
 *   `events`) stays strictly on Host A (Client B remains 100% stateless).
 */

import { PluginUiBundleCache } from './plugin-ui-cache.ts'

export type NativePluginModuleSource = 'local-disk' | 'idb-cache' | 'host-p2p'

export type NativePluginModulePayload = {
  ok: boolean
  plugin_id: string
  version: string
  entry: string
  code: string
  css?: string | null
  sha256: string
  bridge_scopes: string[]
  source?: NativePluginModuleSource
}

export type NativePluginThemeSnapshot = {
  mode: 'light' | 'dark'
  theme: string
  vars: Record<string, string>
}

export type NativePluginContextSnapshot = {
  surface: 'page' | 'workbench_panel'
  agentId?: string
  agentName?: string
  sessionId?: string
  workspace?: string
  activeFilePath?: string
  hostBase?: string
}

export type NativePluginKvEntry = {
  plugin_id: string
  key: string
  value: unknown
  version: number
  updated_at: string
}

export type NativePluginAgentSummary = {
  id: string
  name: string
  description: string
  avatar: string
  is_hub: boolean
  role: string
  status: string
}

export type NativePluginCredentialView = {
  id: string
  name: string
  kind: string
  tags?: string[]
  metadata?: Record<string, unknown>
  secret_keys?: string[]
  updated_at?: string
  [key: string]: unknown
}

export type NativePluginMeshNode = {
  node_id: string
  name: string
  os: string
  arch: string
  online: boolean
  allow_jump_lan: boolean
  advertise_exit: boolean
  is_self: boolean
}

export type NativePluginNetFetchOptions = {
  url: string
  method?: string
  headers?: Record<string, string>
  body?: unknown
  credentialId?: string
  timeoutMs?: number
}

export type NativePluginNetFetchResponse = {
  status: number
  ok?: boolean
  headers?: Record<string, string>
  body?: string
  json?: unknown
  [key: string]: unknown
}

export type NativePluginIdentityMeta = {
  id: string
  name: string
  version: string
  entry: string
  sha256: string
  hostBase: string
  source: NativePluginModuleSource
  bridgeScopes: string[]
}

export type AstmoraNativePluginSdk = {
  app?: NativePluginIdentityMeta
  plugin: NativePluginIdentityMeta
  storage: {
    list(prefix?: string): Promise<NativePluginKvEntry[]>
    get(key: string): Promise<NativePluginKvEntry | null>
    set(key: string, value: unknown, expectedVersion?: number): Promise<NativePluginKvEntry>
    delete(key: string): Promise<boolean>
  }
  rpc: {
    call<T = unknown>(method: string, params?: Record<string, unknown>): Promise<T>
  }
  ws: {
    connect(subPath: string): WebSocket
  }
  hostFetch(path: string, init?: RequestInit): Promise<Response>
  net: {
    fetch(options: NativePluginNetFetchOptions): Promise<NativePluginNetFetchResponse>
  }
  credentials: {
    list(filter?: { kind?: string; tag?: string; q?: string }): Promise<NativePluginCredentialView[]>
    upsert(payload: Record<string, unknown>): Promise<NativePluginCredentialView>
    delete(id: string): Promise<boolean>
  }
  mesh: {
    listNodes(): Promise<NativePluginMeshNode[]>
  }
  chat: {
    insertContext(text: string): void
    send(text: string): void
  }
  workspace: {
    listFiles(path?: string): Promise<unknown>
    readFile(path: string): Promise<unknown>
  }
  agents: {
    list(): Promise<NativePluginAgentSummary[]>
  }
  queues: {
    list(filter?: { agent_id?: string; lane?: string; status?: string; limit?: number }): Promise<unknown[]>
    stats(): Promise<Record<string, unknown>>
    get(id: string): Promise<unknown>
    enqueue(job: {
      agent_id: string
      title: string
      prompt: string
      lane?: string
      priority?: number
      external_ref?: string
      dedup_key?: string
      work_dir?: string
    }): Promise<Record<string, unknown>>
    cancel(id: string, reason?: string): Promise<Record<string, unknown>>
    requeue(id: string, params?: Record<string, unknown>): Promise<Record<string, unknown>>
    promote(id: string, params?: Record<string, unknown>): Promise<Record<string, unknown>>
  }
  board: {
    get(agent?: string): Promise<Record<string, unknown>>
  }
  events: {
    on(listener: (event: { event_type: string; plugin_id: string; payload: Record<string, unknown>; timestamp: string }) => void): () => void
    emit(eventType: string, payload?: Record<string, unknown>): Promise<void>
  }
  theme: {
    get(): NativePluginThemeSnapshot
    onChange(listener: (snap: NativePluginThemeSnapshot) => void): () => void
  }
  context: {
    get(): NativePluginContextSnapshot
    onChange(listener: (ctx: NativePluginContextSnapshot) => void): () => void
  }
  ui: {
    toast(message: string, tone?: 'info' | 'success' | 'warning' | 'error'): void
    navigate(to: string): void
    openExternal(url: string): Promise<void>
    openPanel(panelId: string): void
    setPageContext(ctx: { subtitle?: string; details?: Record<string, string> } | null): void
    setStatusBar(
      id: string,
      spec: {
        label: string
        side?: 'left' | 'right'
        title?: string
        badge?: string
        tone?: 'default' | 'brand' | 'ok' | 'warn' | 'danger'
        command?: string
      },
    ): void
    clearStatusBar(id: string): void
  }
  commands: {
    execute(commandId: string, args?: string): Promise<void>
  }
}

export type NativePluginMountFn = (
  container: HTMLElement,
  sdk: AstmoraNativePluginSdk,
) => void | (() => void) | Promise<void | (() => void)>

export type NativePluginModuleExports = {
  mount: NativePluginMountFn
  unmount?: (container: HTMLElement) => void
}

const nativeModuleIdbCache = new PluginUiBundleCache({ maxEntries: 32, maxBytes: 24 * 1024 * 1024 })

function packModuleForIdb(mod: NativePluginModulePayload): string {
  return JSON.stringify({
    version: mod.version,
    code: mod.code,
    css: mod.css ?? null,
  })
}

function unpackModuleFromIdb(
  rec: {
    plugin_id: string
    entry: string
    html: string
    sha256: string
    bridge_scopes: string[]
  } | null,
): NativePluginModulePayload | null {
  if (!rec) return null
  try {
    const parsed = JSON.parse(rec.html) as {
      version?: string
      code?: string
      css?: string | null
    }
    if (typeof parsed.code !== 'string') return null
    return {
      ok: true,
      plugin_id: rec.plugin_id,
      version: typeof parsed.version === 'string' && parsed.version ? parsed.version : '1.0.0',
      entry: rec.entry,
      code: parsed.code,
      css: typeof parsed.css === 'string' ? parsed.css : null,
      sha256: rec.sha256,
      bridge_scopes: Array.isArray(rec.bridge_scopes) ? rec.bridge_scopes : [],
      source: 'idb-cache',
    }
  } catch {
    return null
  }
}

/**
 * Fetches a native ESM plugin module from the active Host A with two-tier stateless caching:
 * 1) Check Client B's locally installed copy (`localModuleUrl` on Client B daemon, or IndexedDB).
 * 2) Revalidate with Host A over P2P using `If-None-Match: "<sha256>"`:
 *    - `304 Not Modified` -> zero-byte hit, returns local copy immediately.
 *    - `200 OK` -> auto-syncs/installs onto Client B local daemon (Zero-Trust scan + sha256)
 *      and updates IndexedDB cache, then returns the fresh module.
 */
export async function syncAndFetchNativePluginModule(opts: {
  hostModuleUrl: string
  hostBase: string
  pluginId: string
  entry?: string
  localModuleGetUrl?: string | null
  localModuleSyncUrl?: string | null
  forceRefresh?: boolean
  cache?: PluginUiBundleCache
  fetchImpl?: typeof fetch
}): Promise<NativePluginModulePayload> {
  const cache = opts.cache ?? nativeModuleIdbCache
  const fetchImpl = opts.fetchImpl ?? fetch
  const cacheEntryKey = `esm:${(opts.entry || 'ui/entry.mjs').trim()}`

  let localCandidate: NativePluginModulePayload | null = null

  if (!opts.forceRefresh) {
    // Tier 1: Client B local disk module store (installed via prior P2P sync)
    if (opts.localModuleGetUrl) {
      try {
        const localRes = await fetchImpl(opts.localModuleGetUrl, {
          headers: { accept: 'application/json' },
          cache: 'no-store',
        })
        if (localRes.ok) {
          const payload = (await localRes.json().catch(() => null)) as
            | (NativePluginModulePayload & { installed?: boolean })
            | null
          if (
            payload?.ok &&
            payload.installed !== false &&
            typeof payload.code === 'string' &&
            typeof payload.sha256 === 'string'
          ) {
            localCandidate = { ...payload, source: 'local-disk' }
          }
        }
      } catch {
        // Local daemon may be absent in pure Web browser; fall back to IndexedDB
      }
    }

    // Tier 2: Browser IndexedDB stateless cache
    if (!localCandidate) {
      const idbRec = await cache.get(opts.hostBase, opts.pluginId, cacheEntryKey)
      localCandidate = unpackModuleFromIdb(idbRec)
    }
  }

  const headers: Record<string, string> = { accept: 'application/json' }
  if (localCandidate?.sha256) {
    headers['if-none-match'] = `"${localCandidate.sha256}"`
  }

  const hostRes = await fetchImpl(opts.hostModuleUrl, {
    headers,
    cache: 'no-store',
  })

  if (hostRes.status === 304) {
    if (localCandidate) {
      return localCandidate
    }
    return syncAndFetchNativePluginModule({ ...opts, forceRefresh: true })
  }

  const payload = (await hostRes.json().catch(() => null)) as
    | (NativePluginModulePayload & { error?: string })
    | null
  if (!hostRes.ok || !payload?.ok || typeof payload.code !== 'string') {
    throw new Error(payload?.error || '无法从主机加载原生插件模块')
  }

  const fresh: NativePluginModulePayload = {
    ok: true,
    plugin_id: payload.plugin_id,
    version: payload.version || '1.0.0',
    entry: payload.entry,
    code: payload.code,
    css: typeof payload.css === 'string' ? payload.css : null,
    sha256: payload.sha256,
    bridge_scopes: Array.isArray(payload.bridge_scopes) ? payload.bridge_scopes : [],
    source: 'host-p2p',
  }

  // Persist stateless code copy in IndexedDB cache
  if (fresh.sha256) {
    await cache.put(opts.hostBase, opts.pluginId, cacheEntryKey, {
      plugin_id: fresh.plugin_id,
      entry: fresh.entry,
      html: packModuleForIdb(fresh),
      sha256: fresh.sha256,
      bridge_scopes: fresh.bridge_scopes,
    })
  }

  // Auto-install stateless code copy onto Client B's local daemon disk (best-effort)
  if (opts.localModuleSyncUrl && fresh.sha256) {
    try {
      const syncRes = await fetchImpl(opts.localModuleSyncUrl, {
        method: 'POST',
        headers: { 'content-type': 'application/json', accept: 'application/json' },
        body: JSON.stringify({
          plugin_id: fresh.plugin_id,
          version: fresh.version,
          entry: fresh.entry,
          code: fresh.code,
          css: fresh.css,
          sha256: fresh.sha256,
          bridge_scopes: fresh.bridge_scopes,
        }),
      })
      if (syncRes.ok) {
        fresh.source = 'host-p2p'
      }
    } catch {
      // Ignore when client has no local daemon (pure browser)
    }
  }

  return fresh
}

export async function loadNativePluginExports(code: string): Promise<NativePluginModuleExports> {
  if (typeof URL === 'undefined' || typeof Blob === 'undefined') {
    throw new Error('当前环境不支持动态原生 ESM 插件加载')
  }
  const blob = new Blob([code], { type: 'text/javascript;charset=utf-8' })
  const blobUrl = URL.createObjectURL(blob)
  try {
    const mod = (await import(/* @vite-ignore */ blobUrl)) as Record<string, unknown>
    const def = mod.default
    const mountFn =
      typeof mod.mount === 'function'
        ? (mod.mount as NativePluginMountFn)
        : typeof def === 'function'
          ? (def as NativePluginMountFn)
          : def && typeof def === 'object' && typeof (def as Record<string, unknown>).mount === 'function'
            ? ((def as Record<string, unknown>).mount as NativePluginMountFn)
            : null
    if (!mountFn) {
      throw new Error('原生插件模块必须导出 `export function mount(container, sdk)`')
    }
    const unmountFn =
      typeof mod.unmount === 'function'
        ? (mod.unmount as (container: HTMLElement) => void)
        : def && typeof def === 'object' && typeof (def as Record<string, unknown>).unmount === 'function'
          ? ((def as Record<string, unknown>).unmount as (container: HTMLElement) => void)
          : undefined
    return { mount: mountFn, unmount: unmountFn }
  } finally {
    URL.revokeObjectURL(blobUrl)
  }
}
