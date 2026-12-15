/**
 * Self-contained TypeScript definitions for `@astmora/plugin-sdk/server/node`
 * (requires zero external `@types/node` dependency).
 */

export type NodeHttpRequest = AsyncIterable<Uint8Array | string> & {
  method?: string
  url?: string
  headers: Record<string, string | string[] | undefined>
}

export type NodeHttpResponse = {
  writableEnded?: boolean
  writeHead(statusCode: number, headers?: Record<string, string | string[] | number>): unknown
  end(chunk?: unknown): unknown
}

export type NodeHttpServer = {
  listen(port?: number, hostname?: string, callback?: () => void): unknown
  close(callback?: (err?: Error) => void): unknown
  address(): string | { port: number; address: string; family: string } | null
}

export type PluginRuntimeEnv = {
  pluginId: string
  pluginDir: string
  dataDir: string
  port: number
  serverUrl: string
  apiBase: string
  hostToken: string
  getConfig(key: string, fallback?: string): string
  getSecret(key: string): string
}

export type PluginHostClient = {
  resolveCredential(credId: string): Promise<Record<string, unknown>>
  openMeshForward(opts: { nodeId: string; host: string; port: number }): Promise<{
    ok: boolean
    direct?: boolean
    local_host?: string
    local_port: number
    node_id: string
    remote_host: string
    remote_port: number
  }>
  emitEvent(eventType: string, payload?: Record<string, unknown>): Promise<Record<string, unknown>>
}

export type HttpPluginContext = {
  env: PluginRuntimeEnv
  host: PluginHostClient
}

export type RpcHandler = (params: Record<string, unknown>, ctx: HttpPluginContext) => unknown | Promise<unknown>

export type McpToolSpec = {
  name: string
  description: string
  inputSchema?: Record<string, unknown>
  handler: (args: Record<string, unknown>, ctx: HttpPluginContext) => unknown | Promise<unknown>
}

export type HttpPluginServerOptions = {
  name?: string
  version?: string
  port?: number
  host?: string
  env?: PluginRuntimeEnv
  rpc?: Record<string, RpcHandler>
  mcpTools?: McpToolSpec[] | Record<string, Omit<McpToolSpec, 'name'>>
  onHealth?: (ctx: HttpPluginContext) => Record<string, unknown> | Promise<Record<string, unknown>>
  routes?: (
    req: NodeHttpRequest,
    res: NodeHttpResponse,
    url: URL,
    ctx: HttpPluginContext,
  ) => boolean | void | Promise<boolean | void>
}

export type HttpPluginServerHandle = {
  server: NodeHttpServer
  env: PluginRuntimeEnv
  host: PluginHostClient
  listen(opts?: {
    port?: number
    host?: string
    installSignalHandlers?: boolean
  }): Promise<{ host: string; port: number; url: string }>
  close(): Promise<void>
}

export function readPluginRuntimeEnv(
  env?: Record<string, string | undefined>,
  argv?: string[],
): PluginRuntimeEnv

export function createHostClient(
  runtimeEnv?: PluginRuntimeEnv,
  fetchImpl?: typeof fetch,
): PluginHostClient

export function sendJson(res: NodeHttpResponse, statusCode: number, payload: unknown): void
export function readJsonBody(req: NodeHttpRequest, maxBytes?: number): Promise<Record<string, unknown>>
export function defineHttpPluginServer(options?: HttpPluginServerOptions): HttpPluginServerHandle

export type ScriptRpcContext = {
  pluginId: string
  config: Record<string, unknown>
  dataDir: string
  env: PluginRuntimeEnv
}

export function runScriptRpc(
  methods: Record<string, (params: Record<string, unknown>, ctx: ScriptRpcContext) => unknown | Promise<unknown>>,
  io?: { stdin?: AsyncIterable<Uint8Array | string>; stdout?: { write(chunk: string): unknown }; env?: PluginRuntimeEnv },
): Promise<void>
