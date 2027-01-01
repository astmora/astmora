/**
 * Official TypeScript definitions for Astmora Workbench Apps (APP.yaml · Native Zero-Iframe ESM SDK v1).
 *
 * Usage in plain JS/ESM apps (zero build step required):
 * ```js
 * /// <reference types="../../../packages/astmora-app-sdk/index.d.ts" />
 * /** @param {HTMLElement} container @param {import('@astmora/app-sdk').AstmoraAppSdk} sdk *\/
 * export function mount(container, sdk) { ... }
 * ```
 */

export type AppBridgeScope =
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

export type AppModuleSource = 'local-disk' | 'idb-cache' | 'host-p2p'

export type AppThemeSnapshot = {
  mode: 'light' | 'dark'
  theme: string
  vars: Record<string, string>
}

export type AppContextSnapshot = {
  surface: 'page' | 'workbench_panel'
  agentId?: string
  agentName?: string
  sessionId?: string
  workspace?: string
  activeFilePath?: string
  hostBase?: string
}

export type AppKvEntry<T = unknown> = {
  plugin_id: string
  key: string
  value: T
  version: number
  updated_at: string
}

export type AppAgentSummary = {
  id: string
  name: string
  description: string
  avatar: string
  is_hub: boolean
  role: string
  status: string
}

export type AppCredentialView = {
  id: string
  name: string
  kind: string
  tags?: string[]
  metadata?: Record<string, unknown>
  secret_keys?: string[]
  updated_at?: string
  [key: string]: unknown
}

export type AppMeshNode = {
  node_id: string
  name: string
  os: string
  arch: string
  online: boolean
  allow_jump_lan: boolean
  advertise_exit: boolean
  is_self: boolean
}

export type AppNetFetchOptions = {
  url: string
  method?: string
  headers?: Record<string, string>
  body?: unknown
  /** Optional Vault credential ID; server injects `{{secret:<field>}}` placeholders safely. */
  credentialId?: string
  timeoutMs?: number
}

export type AppNetFetchResponse = {
  status: number
  ok?: boolean
  headers?: Record<string, string>
  body?: string
  json?: unknown
  [key: string]: unknown
}

export type AppRealtimeEvent = {
  event_type: string
  plugin_id: string
  payload: Record<string, unknown>
  timestamp: string
}

export type AppStatusBarSpec = {
  label: string
  side?: 'left' | 'right'
  title?: string
  badge?: string
  tone?: 'default' | 'brand' | 'ok' | 'warn' | 'danger'
  command?: string
}

export type AppIdentityMeta = {
  readonly id: string
  readonly name: string
  readonly version: string
  readonly entry: string
  readonly sha256: string
  readonly hostBase: string
  readonly source: AppModuleSource
  readonly bridgeScopes: readonly string[]
}

/**
 * Runtime SDK injected by Astmora's zero-iframe host into `mount(container, sdk)`.
 *
 * Architecture invariant:
 * - UI code runs locally on whichever client computer the user is currently operating.
 * - ALL data APIs (`storage`, `rpc`, `hostFetch`, `net`, `credentials`, `mesh`, `workspace`,
 *   `agents`, `queues`, `board`, `events`) transparently target the active Host A over P2P.
 */
export type AstmoraAppSdk = {
  /** Primary identity metadata of this Workbench App. */
  readonly app?: AppIdentityMeta
  /** Runtime identity alias (always populated for full backward compatibility). */
  readonly plugin: AppIdentityMeta
  /** Host-side isolated SQLite KV store with optimistic concurrency (`expectedVersion`). Requires `storage`. */
  readonly storage: {
    list<T = unknown>(prefix?: string): Promise<AppKvEntry<T>[]>
    get<T = unknown>(key: string): Promise<AppKvEntry<T> | null>
    set<T = unknown>(key: string, value: T, expectedVersion?: number): Promise<AppKvEntry<T>>
    delete(key: string): Promise<boolean>
  }
  /** Invoke app backend `script_rpc` or `http_service` `/rpc` on Host A. Requires `rpc`. */
  readonly rpc: {
    call<T = unknown>(method: string, params?: Record<string, unknown>): Promise<T>
  }
  /**
   * Fetch custom HTTP routes exposed by this app's managed `http_service` on Host A
   * via `/api/apps/workbench/<id>/app/<path>`. Automatically carries auth/P2P routing.
   */
  hostFetch(path: string, init?: RequestInit): Promise<Response>
  /** Host-proxied outbound HTTP with domain allowlist & server-side Vault secret injection. Requires `net:fetch`. */
  readonly net: {
    fetch(options: AppNetFetchOptions): Promise<AppNetFetchResponse>
  }
  /** Metadata-only access to Host A's encrypted Credential Vault (plaintext secrets never sent to UI). */
  readonly credentials: {
    /** Requires `credentials:read`. */
    list(filter?: { kind?: string; tag?: string; q?: string }): Promise<AppCredentialView[]>
    /** Requires `credentials:write`. */
    upsert(payload: Record<string, unknown>): Promise<AppCredentialView>
    /** Requires `credentials:write`. */
    delete(id: string): Promise<boolean>
  }
  /** Discover online Mesh nodes visible to Host A. Requires `mesh:read`. */
  readonly mesh: {
    listNodes(): Promise<AppMeshNode[]>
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
    list(): Promise<AppAgentSummary[]>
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
    on(listener: (event: AppRealtimeEvent) => void): () => void
    emit(eventType: string, payload?: Record<string, unknown>): Promise<void>
  }
  /** Workbench theme tokens (`--astmora-*` CSS variables are also auto-applied to `container`). */
  readonly theme: {
    get(): AppThemeSnapshot
    onChange(listener: (snap: AppThemeSnapshot) => void): () => void
  }
  /** Current host/agent/panel context snapshot. */
  readonly context: {
    get(): AppContextSnapshot
    onChange(listener: (ctx: AppContextSnapshot) => void): () => void
  }
  /** Host workbench UI integration helpers. */
  readonly ui: {
    toast(message: string, tone?: 'info' | 'success' | 'warning' | 'error'): void
    navigate(to: string): void
    openPanel(panelId: string): void
    setPageContext(ctx: { subtitle?: string; details?: Record<string, string> } | null): void
    /** Requires `ui:statusbar`. */
    setStatusBar(id: string, spec: AppStatusBarSpec): void
    /** Requires `ui:statusbar`. */
    clearStatusBar(id: string): void
  }
  /** Execute a command declared in `APP.yaml` `contributes.commands`. */
  readonly commands: {
    execute(commandId: string, args?: string): Promise<void>
  }
}

export type AppCleanupFn = () => void

export type AppMountFn = (
  container: HTMLElement,
  sdk: AstmoraAppSdk,
) => void | AppCleanupFn | Promise<void | AppCleanupFn>

export type AppModuleDefinition = {
  mount: AppMountFn
  unmount?: (container: HTMLElement) => void
}

export function defineApp(definition: AppMountFn | AppModuleDefinition): AppModuleDefinition

export function saveWithOptimisticRetry<T>(
  sdk: Pick<AstmoraAppSdk, 'storage'>,
  key: string,
  updater: (current: T | null, version: number) => T,
  maxRetries?: number,
): Promise<AppKvEntry<T>>

export function formatModuleSourceLabel(source: AppModuleSource | string): string

export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  attrs?: Record<string, unknown> | null,
  ...children: Array<Node | string | number | false | null | undefined>
): HTMLElementTagNameMap[K]
