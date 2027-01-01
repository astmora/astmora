/**
 * Self-contained TypeScript definitions for `@astmora/app-sdk/server/node`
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

export type AppRuntimeEnv = {
  appId: string
  pluginId: string
  appDir: string
  dataDir: string
  port: number
  serverUrl: string
  apiBase: string
  hostToken: string
  getConfig(key: string, fallback?: string): string
  getSecret(key: string): string
}

export type AppHostClient = {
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

export type HttpAppContext = {
  env: AppRuntimeEnv
  host: AppHostClient
}

export type RpcHandler = (params: Record<string, unknown>, ctx: HttpAppContext) => unknown | Promise<unknown>

export type McpToolSpec = {
  name: string
  description: string
  inputSchema?: Record<string, unknown>
  handler: (args: Record<string, unknown>, ctx: HttpAppContext) => unknown | Promise<unknown>
}

export type HttpAppServerOptions = {
  name?: string
  version?: string
  port?: number
  host?: string
  env?: AppRuntimeEnv
  rpc?: Record<string, RpcHandler>
  mcpTools?: McpToolSpec[] | Record<string, Omit<McpToolSpec, 'name'>>
  onHealth?: (ctx: HttpAppContext) => Record<string, unknown> | Promise<Record<string, unknown>>
  routes?: (
    req: NodeHttpRequest,
    res: NodeHttpResponse,
    url: URL,
    ctx: HttpAppContext,
  ) => boolean | void | Promise<boolean | void>
}

export type HttpAppServerHandle = {
  server: NodeHttpServer
  env: AppRuntimeEnv
  host: AppHostClient
  listen(opts?: {
    port?: number
    host?: string
    installSignalHandlers?: boolean
  }): Promise<{ host: string; port: number; url: string }>
  close(): Promise<void>
}

export function readAppRuntimeEnv(
  env?: Record<string, string | undefined>,
  argv?: string[],
): AppRuntimeEnv

export function createAppHostClient(
  runtimeEnv?: AppRuntimeEnv,
  fetchImpl?: typeof fetch,
): AppHostClient

export function sendJson(res: NodeHttpResponse, statusCode: number, payload: unknown): void
export function readJsonBody(req: NodeHttpRequest, maxBytes?: number): Promise<Record<string, unknown>>
export function defineHttpAppServer(options?: HttpAppServerOptions): HttpAppServerHandle

export type AppScriptRpcContext = {
  appId: string
  config: Record<string, unknown>
  dataDir: string
  env: AppRuntimeEnv
}

export function runAppScriptRpc(
  methods: Record<string, (params: Record<string, unknown>, ctx: AppScriptRpcContext) => unknown | Promise<unknown>>,
  io?: { stdin?: AsyncIterable<Uint8Array | string>; stdout?: { write(chunk: string): unknown }; env?: AppRuntimeEnv },
): Promise<void>
