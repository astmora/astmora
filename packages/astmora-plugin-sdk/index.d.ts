/**
 * Official TypeScript definitions for Astmora Zero-Iframe Native ESM Plugins (SDK v2).
 *
 * Usage in plain JS/ESM plugins (zero build step required):
 * ```js
 * /// <reference types="../../../packages/astmora-plugin-sdk/index.d.ts" />
 * /** @param {HTMLElement} container @param {import('@astmora/plugin-sdk').AstmoraPluginSdk} sdk *\/
 * export function mount(container, sdk) { ... }
 * ```
 */

export type PluginBridgeScope =
  | 'storage'
  | 'agents:read'
  | 'queues:read'
  | 'queues:write'
  | 'board:read'
  | 'events:emit'
  | 'rpc'
  | 'chat:compose'
  | 'ui:statusbar'
  | 'workspace:read'
  | 'net:fetch'
  | 'credentials:read'
  | 'credentials:write'
  | 'mesh:read'

export type PluginModuleSource = 'local-disk' | 'idb-cache' | 'host-p2p'

export type PluginThemeSnapshot = {
  mode: 'light' | 'dark'
  theme: string
  vars: Record<string, string>
}

export type PluginContextSnapshot = {
  surface: 'page' | 'workbench_panel'
  agentId?: string
  agentName?: string
  sessionId?: string
  workspace?: string
  activeFilePath?: string
  hostBase?: string
}

export type PluginKvEntry<T = unknown> = {
  plugin_id: string
  key: string
  value: T
  version: number
  updated_at: string
}

export type PluginAgentSummary = {
  id: string
  name: string
  description: string
  avatar: string
  is_hub: boolean
  role: string
  status: string
}

export type PluginCredentialView = {
  id: string
  name: string
  kind: string
  tags?: string[]
  metadata?: Record<string, unknown>
  secret_keys?: string[]
  updated_at?: string
  [key: string]: unknown
}

export type PluginMeshNode = {
  node_id: string
  name: string
  os: string
  arch: string
  online: boolean
  allow_jump_lan: boolean
  advertise_exit: boolean
  is_self: boolean
}

export type PluginNetFetchOptions = {
  url: string
  method?: string
  headers?: Record<string, string>
  body?: unknown
  /** Optional Vault credential ID; server injects `{{secret:<field>}}` placeholders safely. */
  credentialId?: string
  timeoutMs?: number
}

export type PluginNetFetchResponse = {
  status: number
  ok?: boolean
  headers?: Record<string, string>
  body?: string
  json?: unknown
  [key: string]: unknown
}

export type PluginRealtimeEvent = {
  event_type: string
  plugin_id: string
  payload: Record<string, unknown>
  timestamp: string
}

export type PluginStatusBarSpec = {
  label: string
  side?: 'left' | 'right'
  title?: string
  badge?: string
  tone?: 'default' | 'brand' | 'ok' | 'warn' | 'danger'
  command?: string
}

/**
 * Runtime SDK injected by Astmora's zero-iframe host into `mount(container, sdk)`.
 *
 * Architecture invariant:
 * - UI code runs locally on whichever client computer the user is currently operating.
 * - ALL data APIs (`storage`, `rpc`, `hostFetch`, `net`, `credentials`, `mesh`, `workspace`,
 *   `agents`, `queues`, `board`, `events`) transparently target the active Host A over P2P.
 */
export type AstmoraPluginSdk = {
  readonly plugin: {
    readonly id: string
    readonly name: string
    readonly version: string
    readonly entry: string
    readonly sha256: string
    readonly hostBase: string
    readonly source: PluginModuleSource
    readonly bridgeScopes: readonly string[]
  }
  /** Host-side isolated SQLite KV store with optimistic concurrency (`expectedVersion`). Requires `storage`. */
  readonly storage: {
    list<T = unknown>(prefix?: string): Promise<PluginKvEntry<T>[]>
    get<T = unknown>(key: string): Promise<PluginKvEntry<T> | null>
    set<T = unknown>(key: string, value: T, expectedVersion?: number): Promise<PluginKvEntry<T>>
    delete(key: string): Promise<boolean>
  }
  /** Invoke plugin backend `script_rpc` or `http_service` `/rpc` on Host A. Requires `rpc`. */
  readonly rpc: {
    call<T = unknown>(method: string, params?: Record<string, unknown>): Promise<T>
  }
  /**
   * Fetch custom HTTP routes exposed by this plugin's managed `http_service` on Host A
   * via `/api/plugins/<id>/app/<path>`. Automatically carries auth/P2P routing.
   */
  hostFetch(path: string, init?: RequestInit): Promise<Response>
  /** Host-proxied outbound HTTP with domain allowlist & server-side Vault secret injection. Requires `net:fetch`. */
  readonly net: {
    fetch(options: PluginNetFetchOptions): Promise<PluginNetFetchResponse>
  }
  /** Metadata-only access to Host A's encrypted Credential Vault (plaintext secrets never sent to UI). */
  readonly credentials: {
    /** Requires `credentials:read`. */
    list(filter?: { kind?: string; tag?: string; q?: string }): Promise<PluginCredentialView[]>
    /** Requires `credentials:write`. */
    upsert(payload: Record<string, unknown>): Promise<PluginCredentialView>
    /** Requires `credentials:write`. */
    delete(id: string): Promise<boolean>
  }
  /** Discover online Mesh nodes visible to Host A. Requires `mesh:read`. */
  readonly mesh: {
    listNodes(): Promise<PluginMeshNode[]>
  }
  /** Collaborate with the active Agent chat composer. Requires `chat:compose`. */
  readonly chat: {
    insertContext(text: string): void
    send(text: string): void
  }
  /** Read-only workspace inspection on Host A. Requires `workspace:read`. */
  readonly workspace: {
    listFiles(path?: string): Promise<unknown>
    readFile(path: string): Promise<unknown>
  }
  /** Read-only agent roster on Host A. Requires `agents:read`. */
  readonly agents: {
    list(): Promise<PluginAgentSummary[]>
  }
  /** Background task queue inspection & orchestration on Host A. */
  readonly queues: {
    /** Requires `queues:read`. */
    list(filter?: { agent_id?: string; lane?: string; status?: string; limit?: number }): Promise<unknown[]>
    /** Requires `queues:read`. */
    stats(): Promise<Record<string, unknown>>
    /** Requires `queues:read`. */
    get(id: string): Promise<unknown>
    /** Requires `queues:write`. */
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
    /** Requires `queues:write`. */
    cancel(id: string, reason?: string): Promise<Record<string, unknown>>
    /** Requires `queues:write`. */
    requeue(id: string, params?: Record<string, unknown>): Promise<Record<string, unknown>>
    /** Requires `queues:write`. */
    promote(id: string, params?: Record<string, unknown>): Promise<Record<string, unknown>>
  }
  /** Read-only task board snapshot on Host A. Requires `board:read`. */
  readonly board: {
    get(agent?: string): Promise<Record<string, unknown>>
  }
  /** Realtime SSE event bus from Host A (always readable; `emit` requires `events:emit`). */
  readonly events: {
    on(listener: (event: PluginRealtimeEvent) => void): () => void
    emit(eventType: string, payload?: Record<string, unknown>): Promise<void>
  }
  /** Workbench theme tokens (`--astmora-*` CSS variables are also auto-applied to `container`). */
  readonly theme: {
    get(): PluginThemeSnapshot
    onChange(listener: (snap: PluginThemeSnapshot) => void): () => void
  }
  /** Current host/agent/panel context snapshot. */
  readonly context: {
    get(): PluginContextSnapshot
    onChange(listener: (ctx: PluginContextSnapshot) => void): () => void
  }
  /** Host workbench UI integration helpers. */
  readonly ui: {
    toast(message: string, tone?: 'info' | 'success' | 'warning' | 'error'): void
    navigate(to: string): void
    openPanel(panelId: string): void
    setPageContext(ctx: { subtitle?: string; details?: Record<string, string> } | null): void
    /** Requires `ui:statusbar`. */
    setStatusBar(id: string, spec: PluginStatusBarSpec): void
    /** Requires `ui:statusbar`. */
    clearStatusBar(id: string): void
  }
  /** Execute a command declared in `PLUGIN.yaml` `contributes.commands`. */
  readonly commands: {
    execute(commandId: string, args?: string): Promise<void>
  }
}

export type PluginCleanupFn = () => void

export type PluginMountFn = (
  container: HTMLElement,
  sdk: AstmoraPluginSdk,
) => void | PluginCleanupFn | Promise<void | PluginCleanupFn>

export type PluginModuleDefinition = {
  mount: PluginMountFn
  unmount?: (container: HTMLElement) => void
}

/**
 * Identity helper providing strict type inference for zero-iframe native ESM plugin entries.
 */
export function definePlugin(
  definition: PluginMountFn | PluginModuleDefinition,
): PluginModuleDefinition

/**
 * Conflict-safe optimistic-locking helper for `sdk.storage.set(...)`.
 * Automatically retries on HTTP 409 version conflicts by re-reading the latest Host A state.
 */
export function saveWithOptimisticRetry<T>(
  sdk: Pick<AstmoraPluginSdk, 'storage'>,
  key: string,
  updater: (current: T | null, version: number) => T,
  maxRetries?: number,
): Promise<PluginKvEntry<T>>

/**
 * Human-readable Chinese label for `sdk.plugin.source`.
 */
export function formatModuleSourceLabel(source: PluginModuleSource | string): string

/**
 * Minimal XSS-safe DOM helper (uses `textContent`, never `innerHTML`).
 */
export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  attrs?: Record<string, unknown> | null,
  ...children: Array<Node | string | number | false | null | undefined>
): HTMLElementTagNameMap[K]
