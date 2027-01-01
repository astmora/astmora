# `@astmora/app-sdk` Complete API Reference

Zero-dependency official SDK for Astmora Workbench Apps (`APP.yaml` v1).

---

## 1. Frontend Native Zero-Iframe ESM (`ui/entry.mjs` / `ui/panel.mjs`)

The Astmora host dynamically loads `ui/entry.mjs` directly inside the Workbench DOM (no `<iframe>`)
and invokes `mount(container, sdk)`. Return a cleanup function to avoid leaks on unmount.

### Recommended Skeleton (Shadow DOM + Theme Reactive)

```js
/** @param {HTMLElement} container @param {import('@astmora/app-sdk').AstmoraAppSdk} sdk */
export function mount(container, sdk) {
  const shadow = container.shadowRoot || container.attachShadow({ mode: 'open' })
  shadow.innerHTML = ''

  const style = document.createElement('style')
  style.textContent = `
    :host {
      display: block;
      height: 100%;
      color: var(--astmora-fg, #f2f5f4);
      background: var(--astmora-bg, #121515);
      font-family: var(--astmora-font-sans, Inter, system-ui, sans-serif);
    }
    .shell { padding: 20px; display: flex; flex-direction: column; gap: 16px; }
    .card {
      background: var(--astmora-card, #181d1d);
      border: 1px solid var(--astmora-border, #232b2a);
      border-radius: 12px;
      padding: 16px;
    }
    .btn {
      background: var(--astmora-brand, #16774e);
      color: #fff;
      border: 0;
      border-radius: 8px;
      padding: 7px 14px;
      font-size: 13px;
      cursor: pointer;
    }
  `
  shadow.appendChild(style)

  const root = document.createElement('div')
  root.className = 'shell'
  shadow.appendChild(root)

  const offTheme = sdk.theme.onChange((snap) => {
    root.dataset.mode = snap.mode
  })
  const offEvents = sdk.events.on((ev) => {
    if (ev.event_type === 'item.updated') {
      // refresh view
    }
  })

  // Render using safe DOM APIs (textContent, never innerHTML for untrusted input)
  const title = document.createElement('h2')
  title.textContent = sdk.app?.name || sdk.plugin.name
  root.appendChild(title)

  return () => {
    offTheme()
    offEvents()
  }
}
```

### Runtime `sdk` Capabilities by Bridge Scope

| API | Required `bridge_scopes` | Description |
| :--- | :--- | :--- |
| `sdk.storage.get/set/list/delete` | `storage` | Isolated SQLite KV store on Host A with optimistic locking (`expectedVersion` -> HTTP `409` on conflict) |
| `sdk.rpc.call(method, params)` | `rpc` | Calls L1 `script_rpc` or L2 `http_service` `/rpc` on Host A |
| `sdk.hostFetch(path, init)` | `rpc` | Calls custom L2 routes `/api/apps/workbench/<id>/app/<path>` (auto P2P & auth) |
| `sdk.net.fetch(opts)` | `net:fetch` | Host-proxied outbound HTTP with `network_domains` allowlist & Vault `{{secret:<field>}}` injection |
| `sdk.credentials.list/upsert/delete` | `credentials:read` / `credentials:write` | Metadata-only Vault access; plaintext secrets never reach the browser |
| `sdk.mesh.listNodes()` | `mesh:read` | Lists online Mesh peers visible to Host A |
| `sdk.chat.insertContext(text)` / `send(text)` | `chat:compose` | Sends structured context or prompts into the active Astmora chat composer |
| `sdk.workspace.listFiles/readFile` | `workspace:read` | Read-only Host A workspace inspection |
| `sdk.agents.list()` | `agents:read` | Lists available Astmora agents |
| `sdk.queues.list/stats/get/enqueue/cancel` | `queues:read` / `queues:write` | Inspect or enqueue background Agent jobs |
| `sdk.board.get(agent?)` | `board:read` | Read-only task board snapshot |
| `sdk.events.on(fn)` / `emit(type, payload)` | *(read free)* / `events:emit` | Realtime SSE event bus from Host A |
| `sdk.theme.get()` / `onChange(fn)` | *(always available)* | Syncs `light`/`dark` mode, theme ID, and `--astmora-*` CSS variables |
| `sdk.ui.toast/navigate/openPanel/setPageContext` | *(always available)* | Native Workbench notifications, navigation, and header subtitle |
| `sdk.ui.setStatusBar/clearStatusBar` | `ui:statusbar` | Adds a live badge to the desktop status bar |

### Safe Vault Secret Injection from Frontend (`sdk.net.fetch`)

```js
// Plaintext API token stays on Host A — never enters browser memory!
const res = await sdk.net.fetch({
  url: 'https://api.example.com/v1/zones',
  method: 'GET',
  credentialId: selectedCredId,
  headers: {
    Authorization: 'Bearer {{secret:api_token}}',
  },
})
```

---

## 2. Node.js Backend SDK (`scripts/_astmora_app_sdk.mjs` / `@astmora/app-sdk/server/node`)

### L2 Managed HTTP Service (`scripts/server.mjs`)

```js
import { defineHttpAppServer, sendJson } from './_astmora_app_sdk.mjs'

const app = defineHttpAppServer({
  name: 'my-app',
  version: '1.0.0',
  rpc: {
    async list_items(params, { env }) {
      return { ok: true, data_dir: env.dataDir, items: [] }
    },
    async check_remote(params, { host }) {
      // Resolve Vault credential server-side if needed
      const cred = await host.resolveCredential(params.credential_id)
      // Optional Mesh P2P forward to reach a private peer port
      // const tunnel = await host.openMeshForward({ nodeId, host: '127.0.0.1', port: 5432 })
      await host.emitEvent('item.updated', { id: params.id })
      return { ok: true, has_cred: Boolean(cred) }
    },
  },
  routes(req, res, url) {
    if (url.pathname === '/api/ping') {
      sendJson(res, 200, { ok: true, pong: true })
      return true
    }
  },
})

await app.listen()
```

### L1 On-Demand Script RPC (`scripts/rpc.mjs`)

```js
import { runAppScriptRpc } from './_astmora_app_sdk.mjs'

await runAppScriptRpc({
  async ping(params, ctx) {
    return { ok: true, appId: ctx.appId, echo: params }
  },
})
```

---

## 3. Python Backend SDK (`scripts/_astmora_app_sdk.py`)

### L2 Managed HTTP Service (`scripts/server.py`)

```python
#!/usr/bin/env python3
from _astmora_app_sdk import serve_http_app


def handle_list_items(params, ctx):
    return {"ok": True, "data_dir": ctx.env.data_dir, "items": []}


if __name__ == "__main__":
    serve_http_app(
        name="my-app",
        version="1.0.0",
        rpc={
            "list_items": handle_list_items,
        },
    )
```

### L1 On-Demand Script RPC (`scripts/rpc.py`)

```python
#!/usr/bin/env python3
from _astmora_app_sdk import run_app_script_rpc


def handle_ping(params, ctx):
    return {"ok": True, "app_id": ctx.app_id, "echo": params}


if __name__ == "__main__":
    run_app_script_rpc({"ping": handle_ping})
```

---

## 4. AI-Native `Skill + CLI` Pattern (Human & Agent Co-Usability)

Declare in `APP.yaml`:

```yaml
agent:
  guide: SKILL.md
  cli:
    name: my-app
    summary: astmora app call my-app <method> [--json '{...}']
  required_tools: [read, bash]
```

Any Astmora agent (or external terminal user) can then invoke your app's RPC methods directly:

```bash
astmora app call my-app list_items --json '{"limit": 20}'
```

Document every RPC method's name, parameters, and example output in `<app-dir>/SKILL.md` so AI
assistants can operate the app without opening a browser.
