/**
 * @astmora/app-sdk/server/node — Zero-dependency Node.js (>=20) Backend SDK for Astmora Workbench Apps.
 *
 * Covers both:
 * - L1 On-Demand Script Backend (`runtime.kind: script_rpc`) via `runAppScriptRpc()`
 * - L2 Managed Resident Service (`runtime.kind: http_service`) via `defineHttpAppServer()`
 *   Automatically serves standard `/health`, `/rpc`, Streamable HTTP `/mcp` (JSON-RPC 2.0),
 *   Host Vault credential resolution, Mesh TCP forwarding, and realtime SSE event emission.
 */

import http from 'node:http'

const MAX_BODY_BYTES = 4 * 1024 * 1024
const MCP_PROTOCOL_VERSION = '2025-03-26'

function toEnvIdent(raw) {
  return String(raw || '')
    .trim()
    .replace(/[^A-Za-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '')
    .toUpperCase()
}

function parseCliPort(argv) {
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === '--port' && argv[i + 1]) {
      const n = Number(argv[i + 1])
      if (Number.isInteger(n) && n > 0 && n <= 65535) return n
    } else if (argv[i].startsWith('--port=')) {
      const n = Number(argv[i].slice('--port='.length))
      if (Number.isInteger(n) && n > 0 && n <= 65535) return n
    }
  }
  return 0
}

function parseCliFlag(argv, flag) {
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === flag && argv[i + 1]) return argv[i + 1]
    if (argv[i].startsWith(`${flag}=`)) return argv[i].slice(flag.length + 1)
  }
  return ''
}

/**
 * Reads standard environment variables & CLI flags injected by Astmora's managed app supervisor.
 * Accepts both `ASTMORA_APP_*` and `ASTMORA_PLUGIN_*` seamlessly.
 */
export function readAppRuntimeEnv(env = process.env, argv = process.argv.slice(2)) {
  const appId = String(env.ASTMORA_APP_ID || env.ASTMORA_PLUGIN_ID || '').trim()
  const appDir = String(env.ASTMORA_APP_DIR || env.ASTMORA_PLUGIN_DIR || process.cwd()).trim()
  const dataDir = String(
    parseCliFlag(argv, '--data-dir') || env.ASTMORA_APP_DATA_DIR || env.ASTMORA_PLUGIN_DATA_DIR || '',
  ).trim()
  const port = parseCliPort(argv) || Number(env.ASTMORA_APP_PORT || env.ASTMORA_PLUGIN_PORT || 0) || 0
  const serverUrl = String(env.ASTMORA_SERVER_URL || 'http://127.0.0.1:8000').replace(/\/+$/, '')
  const apiBase = String(
    env.ASTMORA_APP_API_BASE ||
      env.ASTMORA_PLUGIN_API_BASE ||
      (appId ? `${serverUrl}/api/plugins/${encodeURIComponent(appId)}` : ''),
  ).replace(/\/+$/, '')
  const hostToken = String(env.ASTMORA_APP_HOST_TOKEN || env.ASTMORA_PLUGIN_HOST_TOKEN || '').trim()

  return {
    appId,
    pluginId: appId,
    appDir,
    dataDir,
    port,
    serverUrl,
    apiBase,
    hostToken,
    /** Reads a non-secret `config_schema` field injected as `ASTMORA_PLUGIN_CFG_<KEY>`. */
    getConfig(key, fallback = '') {
      const ident = toEnvIdent(key)
      const val = env[`ASTMORA_APP_CFG_${ident}`] ?? env[`ASTMORA_PLUGIN_CFG_${ident}`]
      return val !== undefined && val !== '' ? val : fallback
    },
    /** Reads a `secret: true` `config_schema` field injected into the app runtime environment. */
    getSecret(key) {
      if (!appId) return ''
      const idIdent = toEnvIdent(appId)
      const keyIdent = toEnvIdent(key)
      return String(env[`ASTMORA_APP_${idIdent}_${keyIdent}`] || env[`ASTMORA_PLUGIN_${idIdent}_${keyIdent}`] || '')
    },
  }
}

/**
 * Creates a Host A API client authenticated with the supervisor host token.
 */
export function createAppHostClient(runtimeEnv = readAppRuntimeEnv(), fetchImpl = globalThis.fetch) {
  const ensureHostAuth = () => {
    if (!runtimeEnv.apiBase) {
      throw new Error('ASTMORA_APP_API_BASE / ASTMORA_PLUGIN_API_BASE 未注入')
    }
    if (!runtimeEnv.hostToken) {
      throw new Error('ASTMORA_APP_HOST_TOKEN 未注入（仅受管 http_service 运行时可用）')
    }
  }

  return {
    async resolveCredential(credId) {
      ensureHostAuth()
      const cleanId = String(credId || '').trim()
      if (!cleanId) throw new Error('resolveCredential requires credId')
      const res = await fetchImpl(
        `${runtimeEnv.apiBase}/runtime/credentials/${encodeURIComponent(cleanId)}/resolve`,
        {
          method: 'POST',
          headers: {
            accept: 'application/json',
            'x-astmora-plugin-host-token': runtimeEnv.hostToken,
          },
        },
      )
      const data = await res.json().catch(() => ({}))
      if (!res.ok || data.ok === false) {
        throw new Error(data.error || `resolveCredential failed (HTTP ${res.status})`)
      }
      return data.credential
    },

    async openMeshForward({ nodeId, host, port }) {
      ensureHostAuth()
      const res = await fetchImpl(`${runtimeEnv.apiBase}/runtime/mesh/forward`, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          accept: 'application/json',
          'x-astmora-plugin-host-token': runtimeEnv.hostToken,
        },
        body: JSON.stringify({ node_id: nodeId, host, port }),
      })
      const data = await res.json().catch(() => ({}))
      if (!res.ok || data.ok === false) {
        throw new Error(data.error || `openMeshForward failed (HTTP ${res.status})`)
      }
      return data
    },

    async emitEvent(eventType, payload = {}) {
      if (!runtimeEnv.appId) {
        throw new Error('ASTMORA_APP_ID 未注入')
      }
      const res = await fetchImpl(
        `${runtimeEnv.serverUrl}/api/plugins/external/${encodeURIComponent(runtimeEnv.appId)}/events`,
        {
          method: 'POST',
          headers: { 'content-type': 'application/json', accept: 'application/json' },
          body: JSON.stringify({ event_type: eventType, ...payload }),
        },
      )
      const data = await res.json().catch(() => ({}))
      if (!res.ok || data.ok === false) {
        throw new Error(data.error || `emitEvent failed (HTTP ${res.status})`)
      }
      return data
    },
  }
}

export function sendJson(res, statusCode, payload) {
  const body = Buffer.from(JSON.stringify(payload), 'utf8')
  res.writeHead(statusCode, {
    'content-type': 'application/json; charset=utf-8',
    'content-length': String(body.length),
    'cache-control': 'no-store',
  })
  res.end(body)
}

export async function readJsonBody(req, maxBytes = MAX_BODY_BYTES) {
  const chunks = []
  let total = 0
  for await (const chunk of req) {
    total += chunk.length
    if (total > maxBytes) {
      const err = new Error(`Request body exceeds ${maxBytes} bytes limit`)
      err.statusCode = 413
      throw err
    }
    chunks.push(chunk)
  }
  const text = Buffer.concat(chunks).toString('utf8').trim()
  if (!text) return {}
  try {
    return JSON.parse(text)
  } catch {
    const err = new Error('Invalid JSON request body')
    err.statusCode = 400
    throw err
  }
}

function normalizeMcpTools(mcpTools) {
  if (!mcpTools) return new Map()
  const map = new Map()
  const list = Array.isArray(mcpTools)
    ? mcpTools
    : Object.entries(mcpTools).map(([name, spec]) => ({ name, ...spec }))
  for (const item of list) {
    if (!item || !item.name || typeof item.handler !== 'function') continue
    map.set(item.name, {
      name: item.name,
      description: item.description || item.name,
      inputSchema: item.inputSchema || { type: 'object', properties: {} },
      handler: item.handler,
    })
  }
  return map
}

async function handleMcpJsonRpc(body, serverMeta, toolMap, ctx) {
  const id = body?.id ?? null
  const method = String(body?.method || '')
  const params = body?.params && typeof body.params === 'object' ? body.params : {}

  if (method === 'notifications/initialized') {
    return { status: 204, body: null }
  }
  if (method === 'initialize') {
    return {
      status: 200,
      body: {
        jsonrpc: '2.0',
        id,
        result: {
          protocolVersion: MCP_PROTOCOL_VERSION,
          capabilities: { tools: {} },
          serverInfo: {
            name: serverMeta.name,
            version: serverMeta.version,
          },
        },
      },
    }
  }
  if (method === 'ping') {
    return { status: 200, body: { jsonrpc: '2.0', id, result: {} } }
  }
  if (method === 'tools/list') {
    const tools = Array.from(toolMap.values()).map((t) => ({
      name: t.name,
      description: t.description,
      inputSchema: t.inputSchema,
    }))
    return { status: 200, body: { jsonrpc: '2.0', id, result: { tools } } }
  }
  if (method === 'tools/call') {
    const toolName = String(params.name || '')
    const args = params.arguments && typeof params.arguments === 'object' ? params.arguments : {}
    const tool = toolMap.get(toolName)
    if (!tool) {
      return {
        status: 200,
        body: {
          jsonrpc: '2.0',
          id,
          error: { code: -32601, message: `Unknown MCP tool: ${toolName}` },
        },
      }
    }
    try {
      const output = await tool.handler(args, ctx)
      const text = typeof output === 'string' ? output : JSON.stringify(output ?? { ok: true })
      return {
        status: 200,
        body: {
          jsonrpc: '2.0',
          id,
          result: {
            content: [{ type: 'text', text }],
            isError: false,
          },
        },
      }
    } catch (err) {
      return {
        status: 200,
        body: {
          jsonrpc: '2.0',
          id,
          result: {
            content: [{ type: 'text', text: err instanceof Error ? err.message : String(err) }],
            isError: true,
          },
        },
      }
    }
  }
  return {
    status: 200,
    body: {
      jsonrpc: '2.0',
      id,
      error: { code: -32601, message: `Unsupported MCP method: ${method}` },
    },
  }
}

/**
 * Defines a spec-compliant L2 Astmora `http_service` Workbench App backend.
 * Standard routes:
 *   - `GET  /health` -> health probe
 *   - `POST /rpc`    -> `{ method, params }` -> `{ ok, result }`
 *   - `POST /mcp`    -> Streamable HTTP MCP JSON-RPC 2.0
 *   - custom `routes(req, res, url, ctx)` for `sdk.hostFetch(...)`
 */
export function defineHttpAppServer(options = {}) {
  const runtimeEnv = options.env || readAppRuntimeEnv()
  const hostClient = createAppHostClient(runtimeEnv)
  const serverMeta = {
    name: options.name || runtimeEnv.appId || 'astmora-app',
    version: options.version || '1.0.0',
  }
  const rpcHandlers = options.rpc || {}
  const rpcSchemas = options.rpcSchemas || {}
  const toolMap = normalizeMcpTools(options.mcpTools)
  const ctx = { env: runtimeEnv, host: hostClient }

  const server = http.createServer(async (req, res) => {
    try {
      const url = new URL(req.url || '/', `http://${req.headers.host || '127.0.0.1'}`)
      const method = (req.method || 'GET').toUpperCase()

      if (method === 'GET' && url.pathname === '/health') {
        const extra = typeof options.onHealth === 'function' ? await options.onHealth(ctx) : {}
        return sendJson(res, 200, {
          status: 'ok',
          app_id: runtimeEnv.appId || serverMeta.name,
          name: serverMeta.name,
          version: serverMeta.version,
          ...(extra && typeof extra === 'object' ? extra : {}),
        })
      }

      if (method === 'POST' && url.pathname === '/rpc') {
        const body = await readJsonBody(req)
        const rpcMethod = String(body?.method || '').trim()
        if (rpcMethod === 'rpc.methods' || rpcMethod === '__methods__') {
          const seen = new Set()
          const methods = []
          for (const [mName, meta] of Object.entries(rpcSchemas)) {
            seen.add(mName)
            methods.push({
              name: mName,
              description: meta?.description || '',
              inputSchema: meta?.inputSchema || { type: 'object', properties: {} },
            })
          }
          for (const mName of Object.keys(rpcHandlers)) {
            if (seen.has(mName)) continue
            seen.add(mName)
            methods.push({
              name: mName,
              description: '',
              inputSchema: { type: 'object', properties: {} },
            })
          }
          return sendJson(res, 200, { ok: true, result: { methods } })
        }
        let handler = rpcHandlers[rpcMethod]
        if (typeof handler !== 'function' && toolMap.has(rpcMethod)) {
          const t = toolMap.get(rpcMethod)
          handler = (p, c) => t.handler(p, c)
        }
        if (typeof handler !== 'function') {
          return sendJson(res, 404, { ok: false, error: `Unknown RPC method: ${rpcMethod}` })
        }
        try {
          const result = await handler(body?.params || {}, ctx)
          return sendJson(res, 200, { ok: true, result })
        } catch (err) {
          return sendJson(res, 200, {
            ok: false,
            error: err instanceof Error ? err.message : String(err),
          })
        }
      }

      if (method === 'POST' && url.pathname === '/mcp') {
        const body = await readJsonBody(req)
        const mcpRes = await handleMcpJsonRpc(body, serverMeta, toolMap, ctx)
        if (mcpRes.status === 204 || mcpRes.body === null) {
          res.writeHead(204)
          res.end()
          return
        }
        return sendJson(res, mcpRes.status, mcpRes.body)
      }

      if (typeof options.routes === 'function') {
        const handled = await options.routes(req, res, url, ctx)
        if (handled !== false || res.writableEnded) return
      }

      return sendJson(res, 404, { ok: false, error: `Not found: ${method} ${url.pathname}` })
    } catch (err) {
      const status = err && typeof err === 'object' && typeof err.statusCode === 'number' ? err.statusCode : 500
      if (!res.writableEnded) {
        sendJson(res, status, { ok: false, error: err instanceof Error ? err.message : String(err) })
      }
    }
  })

  return {
    server,
    env: runtimeEnv,
    host: hostClient,
    async listen(listenOpts = {}) {
      const listenPort = listenOpts.port ?? options.port ?? runtimeEnv.port
      const listenHost = listenOpts.host ?? options.host ?? '127.0.0.1'
      await new Promise((resolve, reject) => {
        server.once('error', reject)
        server.listen(listenPort, listenHost, () => {
          server.off('error', reject)
          resolve()
        })
      })
      const addr = server.address()
      const boundPort = addr && typeof addr === 'object' ? addr.port : listenPort
      const shutdown = () => {
        server.close(() => process.exit(0))
      }
      if (listenOpts.installSignalHandlers !== false) {
        process.once('SIGINT', shutdown)
        process.once('SIGTERM', shutdown)
      }
      return { host: listenHost, port: boundPort, url: `http://${listenHost}:${boundPort}` }
    },
    async close() {
      await new Promise((resolve) => server.close(() => resolve()))
    },
  }
}

/**
 * Runs a spec-compliant L1 on-demand `script_rpc` handler (reads stdin JSON, writes stdout JSON).
 */
export async function runAppScriptRpc(methods = {}, io = {}) {
  const stdin = io.stdin || process.stdin
  const stdout = io.stdout || process.stdout
  const runtimeEnv = io.env || readAppRuntimeEnv()
  const chunks = []
  for await (const chunk of stdin) {
    chunks.push(typeof chunk === 'string' ? Buffer.from(chunk, 'utf8') : chunk)
  }
  const raw = Buffer.concat(chunks).toString('utf8').trim()
  let req
  try {
    req = raw ? JSON.parse(raw) : {}
  } catch {
    stdout.write(`${JSON.stringify({ ok: false, error: 'Invalid JSON on stdin' })}\n`)
    return
  }

  const method = String(req?.method || '').trim()
  const handler = methods[method]
  if (typeof handler !== 'function') {
    stdout.write(`${JSON.stringify({ ok: false, error: `Unknown RPC method: ${method}` })}\n`)
    return
  }

  try {
    const result = await handler(req?.params || {}, {
      appId: req?.app_id || req?.plugin_id || runtimeEnv.appId,
      config: req?.config || {},
      dataDir: req?.data_dir || runtimeEnv.dataDir,
      env: runtimeEnv,
    })
    stdout.write(`${JSON.stringify({ ok: true, result })}\n`)
  } catch (err) {
    stdout.write(
      `${JSON.stringify({ ok: false, error: err instanceof Error ? err.message : String(err) })}\n`,
    )
  }
}
