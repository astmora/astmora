import assert from 'node:assert/strict'
import { Readable } from 'node:stream'
import test from 'node:test'

import {
  definePlugin,
  formatModuleSourceLabel,
  saveWithOptimisticRetry,
} from './index.mjs'
import {
  createHostClient,
  defineHttpPluginServer,
  readPluginRuntimeEnv,
  runScriptRpc,
  sendJson,
} from './server/node.mjs'

test('frontend SDK helpers: definePlugin, formatModuleSourceLabel, saveWithOptimisticRetry', async () => {
  const fnDef = definePlugin(() => {})
  assert.equal(typeof fnDef.mount, 'function')
  assert.throws(() => definePlugin({}), TypeError)

  assert.equal(formatModuleSourceLabel('local-disk'), '客户端本机已安装')
  assert.equal(formatModuleSourceLabel('idb-cache'), '浏览器缓存命中')
  assert.equal(formatModuleSourceLabel('host-p2p'), 'P2P 已同步')

  // Simulate 409 conflict on first attempt, then clean merge on retry
  let serverState = { value: ['a'], version: 1 }
  let setCalls = 0
  const fakeSdk = {
    storage: {
      async get() {
        return { plugin_id: 'demo', key: 'notes', value: [...serverState.value], version: serverState.version, updated_at: '' }
      },
      async set(_key, value, expectedVersion) {
        setCalls += 1
        if (setCalls === 1) {
          serverState = { value: ['a', 'concurrent'], version: 2 }
          const err = new Error('conflict')
          err.status = 409
          throw err
        }
        assert.equal(expectedVersion, 2)
        serverState = { value, version: 3 }
        return { plugin_id: 'demo', key: 'notes', value, version: 3, updated_at: '' }
      },
    },
  }

  const saved = await saveWithOptimisticRetry(fakeSdk, 'notes', (cur) => [...(cur || []), 'mine'])
  assert.equal(setCalls, 2)
  assert.equal(saved.version, 3)
  assert.deepEqual(saved.value, ['a', 'concurrent', 'mine'])
})

test('readPluginRuntimeEnv parses env vars, CLI flags, config, and Vault secrets', () => {
  const env = readPluginRuntimeEnv(
    {
      ASTMORA_PLUGIN_ID: 'sprint-hub',
      ASTMORA_PLUGIN_DIR: '/tmp/plugin',
      ASTMORA_PLUGIN_DATA_DIR: '/tmp/data-from-env',
      ASTMORA_PLUGIN_PORT: '9001',
      ASTMORA_SERVER_URL: 'http://127.0.0.1:8000/',
      ASTMORA_PLUGIN_HOST_TOKEN: 'tok_xyz',
      ASTMORA_PLUGIN_CFG_DEFAULT_TAG: 'prod',
      ASTMORA_PLUGIN_SPRINT_HUB_API_KEY: 'secret_val',
    },
    ['--port', '9123', '--data-dir=/tmp/data-cli'],
  )
  assert.equal(env.pluginId, 'sprint-hub')
  assert.equal(env.port, 9123)
  assert.equal(env.dataDir, '/tmp/data-cli')
  assert.equal(env.apiBase, 'http://127.0.0.1:8000/api/plugins/sprint-hub')
  assert.equal(env.getConfig('default_tag'), 'prod')
  assert.equal(env.getConfig('missing', 'fallback'), 'fallback')
  assert.equal(env.getSecret('api_key'), 'secret_val')
})

test('createHostClient sends exact auth headers and endpoints for Vault, Mesh, and SSE events', async () => {
  const seen = []
  const mockFetch = async (url, init) => {
    seen.push({ url, method: init.method, headers: init.headers, body: init.body })
    return new Response(
      JSON.stringify({ ok: true, credential: { id: 'c1', fields: { token: 't' } }, local_port: 45123 }),
      { status: 200, headers: { 'content-type': 'application/json' } },
    )
  }
  const env = readPluginRuntimeEnv({
    ASTMORA_PLUGIN_ID: 'ops-demo',
    ASTMORA_SERVER_URL: 'http://127.0.0.1:8000',
    ASTMORA_PLUGIN_HOST_TOKEN: 'host-tok-99',
  })
  const host = createHostClient(env, mockFetch)

  const cred = await host.resolveCredential('c1')
  assert.equal(cred.id, 'c1')
  assert.equal(seen[0].url, 'http://127.0.0.1:8000/api/plugins/ops-demo/runtime/credentials/c1/resolve')
  assert.equal(seen[0].headers['x-astmora-plugin-host-token'], 'host-tok-99')

  const fwd = await host.openMeshForward({ nodeId: 'node-b', host: '10.0.0.5', port: 5432 })
  assert.equal(fwd.local_port, 45123)
  assert.equal(seen[1].url, 'http://127.0.0.1:8000/api/plugins/ops-demo/runtime/mesh/forward')

  await host.emitEvent('items.updated', { count: 3 })
  assert.equal(seen[2].url, 'http://127.0.0.1:8000/api/plugins/external/ops-demo/events')
  assert.deepEqual(JSON.parse(seen[2].body), { event_type: 'items.updated', count: 3 })
})

test('defineHttpPluginServer serves standard /health, /rpc, /mcp, and custom routes', async () => {
  const app = defineHttpPluginServer({
    name: 'sdk-demo',
    version: '2.0.0',
    port: 0,
    rpc: {
      add: (p) => ({ sum: Number(p.a) + Number(p.b) }),
    },
    mcpTools: [
      {
        name: 'sdk_demo_echo',
        description: 'Echo text',
        inputSchema: { type: 'object', properties: { text: { type: 'string' } } },
        handler: (args) => ({ echoed: args.text }),
      },
    ],
    routes: (req, res, url) => {
      if (req.method === 'GET' && url.pathname === '/custom') {
        sendJson(res, 200, { custom: true })
        return true
      }
      return false
    },
  })

  const { url } = await app.listen({ port: 0, installSignalHandlers: false })
  try {
    const h = await (await fetch(`${url}/health`)).json()
    assert.equal(h.status, 'ok')
    assert.equal(h.name, 'sdk-demo')

    const rpcRes = await (
      await fetch(`${url}/rpc`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ method: 'add', params: { a: 4, b: 6 } }),
      })
    ).json()
    assert.deepEqual(rpcRes, { ok: true, result: { sum: 10 } })

    const init = await (
      await fetch(`${url}/mcp`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'initialize' }),
      })
    ).json()
    assert.equal(init.result.serverInfo.name, 'sdk-demo')

    const list = await (
      await fetch(`${url}/mcp`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ jsonrpc: '2.0', id: 2, method: 'tools/list' }),
      })
    ).json()
    assert.deepEqual(list.result.tools.map((t) => t.name), ['sdk_demo_echo'])

    const call = await (
      await fetch(`${url}/mcp`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({
          jsonrpc: '2.0',
          id: 3,
          method: 'tools/call',
          params: { name: 'sdk_demo_echo', arguments: { text: 'hello' } },
        }),
      })
    ).json()
    assert.equal(call.result.isError, false)
    assert.deepEqual(JSON.parse(call.result.content[0].text), { echoed: 'hello' })

    const custom = await (await fetch(`${url}/custom`)).json()
    assert.deepEqual(custom, { custom: true })
  } finally {
    await app.close()
  }
})

test('runScriptRpc reads stdin JSON and writes stdout JSON', async () => {
  const chunks = []
  await runScriptRpc(
    {
      greet: (params, ctx) => ({ msg: `hi ${params.name}`, plugin: ctx.pluginId }),
    },
    {
      stdin: Readable.from([JSON.stringify({ plugin_id: 'demo', method: 'greet', params: { name: 'world' } })]),
      stdout: { write: (s) => chunks.push(s) },
    },
  )
  assert.deepEqual(JSON.parse(chunks.join('')), {
    ok: true,
    result: { msg: 'hi world', plugin: 'demo' },
  })
})
