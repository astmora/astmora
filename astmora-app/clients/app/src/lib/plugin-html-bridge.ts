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

export const PLUGIN_BRIDGE_SCOPES: ReadonlyArray<{
  id: PluginBridgeScope
  label: string
  description: string
  defaultEnabled: boolean
}> = [
  {
    id: 'storage',
    label: '私有持久化存储',
    description: '读写本插件专属的键值数据（支持乐观锁版本控制）',
    defaultEnabled: true,
  },
  {
    id: 'agents:read',
    label: '读取智能体列表',
    description: '读取工作台已配置智能体的名称、角色与头像',
    defaultEnabled: true,
  },
  {
    id: 'queues:read',
    label: '读取调度队列',
    description: '查看自动调度队列中的任务状态与执行摘要',
    defaultEnabled: false,
  },
  {
    id: 'queues:write',
    label: '派发队列任务',
    description: '从插件页面直接向智能体派发执行任务、重排或取消',
    defaultEnabled: false,
  },
  {
    id: 'board:read',
    label: '读取会话状态',
    description: '查看工作台当前 Attention 焦点与待办提醒',
    defaultEnabled: false,
  },
  {
    id: 'events:emit',
    label: '发送插件事件',
    description: '向工作台自主调度总线投递插件自定义事件',
    defaultEnabled: false,
  },
  {
    id: 'rpc',
    label: '调用插件后端 RPC',
    description: '通过宿主安全网关调用本插件托管后端或脚本 RPC 方法',
    defaultEnabled: false,
  },
  {
    id: 'chat:compose',
    label: '对话协作注入',
    description: '向当前聊天输入框插入上下文或直接发送指令给智能体',
    defaultEnabled: false,
  },
  {
    id: 'ui:statusbar',
    label: '状态栏动态徽标',
    description: '在工作台底部状态栏动态更新本插件的状态与计数',
    defaultEnabled: false,
  },
  {
    id: 'workspace:read',
    label: '只读工作区文件',
    description: '浏览和只读当前活跃工作区内的文件列表与内容',
    defaultEnabled: false,
  },
  {
    id: 'net:fetch',
    label: '白名单网络代理',
    description: '通过宿主安全代发声明域名白名单内的 HTTP 请求，支持服务端自动注入 Vault 密钥',
    defaultEnabled: false,
  },
  {
    id: 'credentials:read',
    label: '读取凭证元数据',
    description: '列出 Astmora 凭证库中授权可见的连接与凭据元信息（绝不包含明文密钥）',
    defaultEnabled: false,
  },
  {
    id: 'credentials:write',
    label: '写入凭证库',
    description: '向 Astmora 加密凭证库保存或更新本插件管理的连接与凭据',
    defaultEnabled: false,
  },
  {
    id: 'mesh:read',
    label: '读取 Mesh 网络节点',
    description: '列出当前 Astmora Mesh 组网在线节点以供选择访问网络出口或跳板节点',
    defaultEnabled: false,
  },
]

const ALWAYS_ALLOWED_METHODS = new Set([
  'plugin.info',
  'theme.get',
  'context.get',
  'ui.toast',
  'ui.setPageContext',
  'ui.navigate',
  'ui.openPanel',
  'ui.openExternal',
  'commands.execute',
])

const METHOD_SCOPE_MAP: Readonly<Record<string, PluginBridgeScope>> = {
  'storage.list': 'storage',
  'storage.get': 'storage',
  'storage.set': 'storage',
  'storage.delete': 'storage',
  'agents.list': 'agents:read',
  'queues.list': 'queues:read',
  'queues.stats': 'queues:read',
  'queues.get': 'queues:read',
  'queues.enqueue': 'queues:write',
  'queues.cancel': 'queues:write',
  'queues.requeue': 'queues:write',
  'queues.promote': 'queues:write',
  'board.get': 'board:read',
  'events.emit': 'events:emit',
  'rpc.call': 'rpc',
  'ws.open': 'rpc',
  'ws.close': 'rpc',
  'chat.insertContext': 'chat:compose',
  'chat.send': 'chat:compose',
  'statusBar.set': 'ui:statusbar',
  'statusBar.clear': 'ui:statusbar',
  'workspace.listFiles': 'workspace:read',
  'workspace.readFile': 'workspace:read',
  'net.fetch': 'net:fetch',
  'credentials.list': 'credentials:read',
  'credentials.upsert': 'credentials:write',
  'credentials.delete': 'credentials:write',
  'mesh.listNodes': 'mesh:read',
}

export function isBridgeMethodAllowed(method: string, scopes: readonly string[]): boolean {
  if (!method || typeof method !== 'string') return false
  if (ALWAYS_ALLOWED_METHODS.has(method)) return true
  const required = METHOD_SCOPE_MAP[method]
  if (!required) return false
  return scopes.includes(required)
}

export type WorkbenchThemeSnapshot = {
  mode: 'light' | 'dark'
  theme: string
  vars: Record<string, string>
}

const DEFAULT_LIGHT_VARS: Record<string, string> = {
  '--astmora-bg': '#ffffff',
  '--astmora-fg': '#1a1a1e',
  '--astmora-panel': '#f7f7f8',
  '--astmora-card': '#fbfbfc',
  '--astmora-card-fg': '#1a1a1e',
  '--astmora-muted': '#f3f4f6',
  '--astmora-muted-fg': '#6c6d76',
  '--astmora-accent': '#e8e9ed',
  '--astmora-accent-fg': '#1a1a1e',
  '--astmora-brand': '#20744a',
  '--astmora-brand-bright': '#239956',
  '--astmora-border': '#e8e9ed',
  '--astmora-border-accent': '#d7d8df',
  '--astmora-destructive': '#b04138',
  '--astmora-code-bg': '#f5f5f7',
  '--astmora-status-online': '#299f51',
  '--astmora-status-running': '#268ae0',
  '--astmora-status-warning': '#b7791f',
  '--astmora-radius': '0.5rem',
}

const CSS_TOKEN_MAPPING: ReadonlyArray<[string, string]> = [
  ['--background', '--astmora-bg'],
  ['--foreground', '--astmora-fg'],
  ['--panel', '--astmora-panel'],
  ['--card', '--astmora-card'],
  ['--card-foreground', '--astmora-card-fg'],
  ['--muted', '--astmora-muted'],
  ['--muted-foreground', '--astmora-muted-fg'],
  ['--accent', '--astmora-accent'],
  ['--accent-foreground', '--astmora-accent-fg'],
  ['--brand', '--astmora-brand'],
  ['--brand-bright', '--astmora-brand-bright'],
  ['--border', '--astmora-border'],
  ['--border-accent', '--astmora-border-accent'],
  ['--destructive', '--astmora-destructive'],
  ['--code-bg', '--astmora-code-bg'],
  ['--status-online', '--astmora-status-online'],
  ['--status-running', '--astmora-status-running'],
  ['--status-warning', '--astmora-status-warning'],
  ['--radius', '--astmora-radius'],
]

export function readWorkbenchThemeSnapshot(): WorkbenchThemeSnapshot {
  if (typeof document === 'undefined' || typeof window === 'undefined') {
    return { mode: 'light', theme: 'light', vars: { ...DEFAULT_LIGHT_VARS } }
  }
  const root = document.documentElement
  const isDark = root.classList.contains('dark')
  const theme = root.dataset.theme || (isDark ? 'dark' : 'light')
  const cs = window.getComputedStyle(root)
  const vars: Record<string, string> = { ...DEFAULT_LIGHT_VARS }
  for (const [srcVar, destVar] of CSS_TOKEN_MAPPING) {
    const val = cs.getPropertyValue(srcVar).trim()
    if (val) vars[destVar] = val
  }
  return {
    mode: isDark ? 'dark' : 'light',
    theme,
    vars,
  }
}

export function safeInlineJson(value: unknown): string {
  return JSON.stringify(value)
    .replace(/</g, '\\u003c')
    .replace(/>/g, '\\u003e')
    .replace(/&/g, '\\u0026')
    .replace(/\u2028/g, '\\u2028')
    .replace(/\u2029/g, '\\u2029')
}

function renderThemeCssText(theme: WorkbenchThemeSnapshot): string {
  const entries = Object.entries(theme.vars)
    .filter(([k]) => /^--astmora-[a-z0-9-]+$/i.test(k))
    .map(([k, v]) => `  ${k}: ${v.replace(/[{}<>]/g, '')};`)
    .join('\n')
  return `:root {\n  color-scheme: ${theme.mode};\n${entries}\n}\n`
}

export type PluginWorkbenchContextSnapshot = {
  surface: 'page' | 'workbench_panel'
  agentId?: string
  sessionId?: string
  workspace?: string
  activeFilePath?: string
}

export function readHostScriptNonce(): string {
  if (typeof document === 'undefined') return ''
  const scripts = document.querySelectorAll('script')
  for (const el of scripts) {
    const nonce = (el.nonce || el.getAttribute('nonce') || '').trim()
    if (nonce && /^[A-Za-z0-9+/=_-]+$/.test(nonce)) {
      return nonce
    }
  }
  return ''
}

function attachNonceToScriptTags(html: string, nonce: string): string {
  if (!nonce) return html
  return html.replace(/<script\b([^>]*)>/gi, (match, attrs: string) => {
    if (/\bnonce\s*=/i.test(attrs)) return match
    return `<script nonce="${nonce}"${attrs}>`
  })
}

export function buildSandboxedPluginHtml(
  rawHtml: string,
  opts: {
    pluginId: string
    pluginName: string
    pluginVersion: string
    channelToken: string
    bridgeScopes: readonly string[]
    theme: WorkbenchThemeSnapshot
    context?: PluginWorkbenchContextSnapshot
    scriptNonce?: string
  },
): string {
  const safeNonce =
    opts.scriptNonce && /^[A-Za-z0-9+/=_-]+$/.test(opts.scriptNonce.trim())
      ? opts.scriptNonce.trim()
      : ''
  const configJson = safeInlineJson({
    token: opts.channelToken,
    plugin: {
      id: opts.pluginId,
      name: opts.pluginName,
      version: opts.pluginVersion,
      bridgeScopes: opts.bridgeScopes,
    },
    theme: opts.theme,
    context: opts.context ?? { surface: 'page' },
  })

  const scriptSrcDirective = safeNonce
    ? `script-src 'unsafe-inline' 'nonce-${safeNonce}'`
    : `script-src 'unsafe-inline'`
  const cspMeta = `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; ${scriptSrcDirective}; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; form-action 'none'; base-uri 'none';">`

  const themeStyle = `<style id="astmora-theme-vars">\n${renderThemeCssText(opts.theme)}</style>`

  const nonceAttr = safeNonce ? ` nonce="${safeNonce}"` : ''
  const sdkScript = `<script id="astmora-bridge-sdk"${nonceAttr}>
(function () {
  var CFG = ${configJson};
  var currentTheme = CFG.theme;
  var currentContext = CFG.context || { surface: 'page' };
  var seq = 0;
  var pending = Object.create(null);
  var wsSockets = Object.create(null);
  var themeListeners = [];
  var contextListeners = [];
  var eventListeners = Object.create(null);

  function applyTheme(next) {
    if (!next || typeof next !== 'object') return;
    currentTheme = next;
    var root = document.documentElement;
    if (root) {
      root.classList.toggle('dark', next.mode === 'dark');
      root.dataset.theme = next.theme || next.mode || 'light';
      root.style.colorScheme = next.mode === 'dark' ? 'dark' : 'light';
      if (next.vars && typeof next.vars === 'object') {
        Object.keys(next.vars).forEach(function (k) {
          if (/^--astmora-[a-z0-9-]+$/i.test(k)) {
            root.style.setProperty(k, String(next.vars[k]));
          }
        });
      }
    }
  }

  function dispatchEvent(eventName, payload) {
    var exact = eventListeners[eventName] || [];
    var wild = eventListeners['*'] || [];
    exact.concat(wild).forEach(function (fn) {
      try { fn(payload, eventName); } catch (_) {}
    });
  }

  applyTheme(currentTheme);

  window.addEventListener('message', function (ev) {
    if (ev.source !== window.parent) return;
    var msg = ev.data;
    if (!msg || typeof msg !== 'object') return;
    if (msg.token !== CFG.token) return;

    if (typeof msg.__astmoraPluginEvent === 'string') {
      var evName = msg.__astmoraPluginEvent;
      if (evName === 'theme:changed') {
        applyTheme(msg.payload);
        themeListeners.forEach(function (fn) {
          try { fn(currentTheme); } catch (_) {}
        });
      } else if (evName === 'context:changed') {
        currentContext = msg.payload || { surface: 'page' };
        contextListeners.forEach(function (fn) {
          try { fn(currentContext); } catch (_) {}
        });
      }
      dispatchEvent(evName, msg.payload);
      return;
    }

    if (msg.__astmoraPluginWs === 1) {
      var wsSock = wsSockets[msg.sockId];
      if (!wsSock) return;
      if (msg.event === 'open') {
        wsSock.readyState = 1;
        if (typeof wsSock.onopen === 'function') {
          try { wsSock.onopen({}); } catch (_) {}
        }
      } else if (msg.event === 'message') {
        if (typeof wsSock.onmessage === 'function') {
          try { wsSock.onmessage({ data: msg.data }); } catch (_) {}
        }
      } else if (msg.event === 'error') {
        if (typeof wsSock.onerror === 'function') {
          try { wsSock.onerror({ message: msg.error || 'WebSocket error' }); } catch (_) {}
        }
      } else if (msg.event === 'close') {
        wsSock.readyState = 3;
        delete wsSockets[msg.sockId];
        if (typeof wsSock.onclose === 'function') {
          try { wsSock.onclose({ code: msg.code || 1000, reason: msg.reason || '' }); } catch (_) {}
        }
      }
      return;
    }

    if (msg.__astmoraPluginBridge !== 1) return;
    var id = msg.id;
    var entry = pending[id];
    if (!entry) return;
    delete pending[id];
    if (msg.ok) {
      entry.resolve(msg.result);
    } else {
      var err = new Error(msg.error || 'Bridge call failed');
      if (typeof msg.status === 'number') err.status = msg.status;
      if (typeof msg.currentVersion === 'number') err.currentVersion = msg.currentVersion;
      entry.reject(err);
    }
  });

  function call(method, params) {
    return new Promise(function (resolve, reject) {
      var id = 'req_' + (++seq);
      pending[id] = { resolve: resolve, reject: reject };
      window.parent.postMessage({
        __astmoraPluginBridge: 1,
        token: CFG.token,
        id: id,
        method: method,
        params: params || {}
      }, '*');
    });
  }

  window.astmora = Object.freeze({
    version: 2,
    plugin: Object.freeze(CFG.plugin),
    theme: Object.freeze({
      get: function () { return currentTheme; },
      onChange: function (cb) {
        if (typeof cb !== 'function') return function () {};
        themeListeners.push(cb);
        return function () {
          themeListeners = themeListeners.filter(function (fn) { return fn !== cb; });
        };
      }
    }),
    context: Object.freeze({
      get: function () { return currentContext; },
      fetch: function () { return call('context.get', {}); },
      onChange: function (cb) {
        if (typeof cb !== 'function') return function () {};
        contextListeners.push(cb);
        return function () {
          contextListeners = contextListeners.filter(function (fn) { return fn !== cb; });
        };
      }
    }),
    storage: Object.freeze({
      list: function (prefix) { return call('storage.list', { prefix: prefix || '' }); },
      get: function (key) { return call('storage.get', { key: key }); },
      set: function (key, value, opts) {
        var exp = opts && (typeof opts.expectedVersion === 'number' ? opts.expectedVersion : opts.expected_version);
        return call('storage.set', { key: key, value: value, expectedVersion: exp });
      },
      delete: function (key) { return call('storage.delete', { key: key }); }
    }),
    rpc: Object.freeze({
      call: function (method, params) { return call('rpc.call', { method: method, params: params || {} }); }
    }),
    ws: Object.freeze({
      connect: function (subPath) {
        var sockId = 'ws_' + (++seq);
        var sock = {
          readyState: 0,
          binaryType: 'arraybuffer',
          onopen: null,
          onmessage: null,
          onerror: null,
          onclose: null,
          send: function (data) {
            if (sock.readyState !== 1) return;
            if (data instanceof ArrayBuffer) {
              window.parent.postMessage({ __astmoraPluginWsSend: 1, token: CFG.token, sockId: sockId, data: data }, '*', [data]);
            } else if (ArrayBuffer.isView(data)) {
              var copy = data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength);
              window.parent.postMessage({ __astmoraPluginWsSend: 1, token: CFG.token, sockId: sockId, data: copy }, '*', [copy]);
            } else {
              window.parent.postMessage({ __astmoraPluginWsSend: 1, token: CFG.token, sockId: sockId, data: String(data) }, '*');
            }
          },
          close: function () {
            if (sock.readyState === 3) return;
            sock.readyState = 3;
            delete wsSockets[sockId];
            call('ws.close', { sockId: sockId }).catch(function () {});
            if (typeof sock.onclose === 'function') {
              try { sock.onclose({ code: 1000, reason: 'closed by client' }); } catch (_) {}
            }
          }
        };
        wsSockets[sockId] = sock;
        call('ws.open', { sockId: sockId, path: String(subPath || '') }).catch(function (err) {
          if (wsSockets[sockId] !== sock) return;
          sock.readyState = 3;
          delete wsSockets[sockId];
          if (typeof sock.onerror === 'function') {
            try { sock.onerror({ message: (err && err.message) || 'WebSocket open failed' }); } catch (_) {}
          }
          if (typeof sock.onclose === 'function') {
            try { sock.onclose({ code: 1006, reason: (err && err.message) || '' }); } catch (_) {}
          }
        });
        return sock;
      }
    }),
    chat: Object.freeze({
      insertContext: function (text) { return call('chat.insertContext', { text: text }); },
      send: function (text) { return call('chat.send', { text: text }); }
    }),
    statusBar: Object.freeze({
      set: function (item) { return call('statusBar.set', item || {}); },
      clear: function (id) { return call('statusBar.clear', { id: id || 'default' }); }
    }),
    workspace: Object.freeze({
      listFiles: function (path) { return call('workspace.listFiles', { path: path || '' }); },
      readFile: function (path) { return call('workspace.readFile', { path: path }); }
    }),
    net: Object.freeze({
      fetch: function (req) { return call('net.fetch', req || {}); }
    }),
    credentials: Object.freeze({
      list: function (filter) { return call('credentials.list', filter || {}); },
      upsert: function (input) { return call('credentials.upsert', input || {}); },
      delete: function (id) { return call('credentials.delete', { id: id }); }
    }),
    mesh: Object.freeze({
      listNodes: function () { return call('mesh.listNodes', {}); }
    }),
    commands: Object.freeze({
      execute: function (commandId, args) { return call('commands.execute', { commandId: commandId, args: args || '' }); }
    }),
    agents: Object.freeze({
      list: function () { return call('agents.list', {}); }
    }),
    queues: Object.freeze({
      list: function (filter) { return call('queues.list', filter || {}); },
      stats: function () { return call('queues.stats', {}); },
      get: function (id) { return call('queues.get', { id: id }); },
      enqueue: function (input) { return call('queues.enqueue', input || {}); },
      cancel: function (id) { return call('queues.cancel', { id: id }); },
      requeue: function (id) { return call('queues.requeue', { id: id }); },
      promote: function (id) { return call('queues.promote', { id: id }); }
    }),
    board: Object.freeze({
      get: function (agent) { return call('board.get', { agent: agent || '' }); }
    }),
    events: Object.freeze({
      emit: function (eventType, payload) {
        return call('events.emit', { eventType: eventType, payload: payload || {} });
      },
      on: function (eventType, cb) {
        if (typeof cb !== 'function' || !eventType) return function () {};
        if (!eventListeners[eventType]) eventListeners[eventType] = [];
        eventListeners[eventType].push(cb);
        return function () {
          eventListeners[eventType] = (eventListeners[eventType] || []).filter(function (fn) { return fn !== cb; });
        };
      }
    }),
    ui: Object.freeze({
      toast: function (message, tone) { return call('ui.toast', { message: message, tone: tone || 'info' }); },
      setPageContext: function (ctx) { return call('ui.setPageContext', ctx || {}); },
      navigate: function (route, params) { return call('ui.navigate', { route: route, params: params || {} }); },
      openPanel: function (panelId) { return call('ui.openPanel', { panelId: panelId || '' }); },
      openExternal: function (url) { return call('ui.openExternal', { url: url || '' }); }
    })
  });
})();
</script>`

  const preparedRawHtml = safeNonce ? attachNonceToScriptTags(rawHtml, safeNonce) : rawHtml
  const headInject = `${cspMeta}\n${themeStyle}\n${sdkScript}\n`
  const headMatch = /<head\b[^>]*>/i.exec(preparedRawHtml)
  if (headMatch) {
    const insertAt = headMatch.index + headMatch[0].length
    return `${preparedRawHtml.slice(0, insertAt)}\n${headInject}${preparedRawHtml.slice(insertAt)}`
  }
  const htmlMatch = /<html\b[^>]*>/i.exec(preparedRawHtml)
  if (htmlMatch) {
    const insertAt = htmlMatch.index + htmlMatch[0].length
    return `${preparedRawHtml.slice(0, insertAt)}\n<head>\n${headInject}</head>\n${preparedRawHtml.slice(insertAt)}`
  }
  return `<!doctype html>\n<html>\n<head>\n<meta charset="utf-8">\n${headInject}</head>\n<body>\n${preparedRawHtml}\n</body>\n</html>`
}

export const STARTER_HTML_PLUGIN_TEMPLATE = `<!doctype html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>自定义 HTML 插件</title>
  <style>
    * { box-sizing: border-box; }
    body {
      margin: 0;
      padding: 20px;
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
      background: var(--astmora-bg);
      color: var(--astmora-fg);
    }
    .card {
      max-width: 720px;
      margin: 0 auto;
      padding: 18px;
      border-radius: 12px;
      background: var(--astmora-card);
      border: 1px solid var(--astmora-border);
    }
    .row { display: flex; gap: 8px; margin-top: 12px; }
    input {
      flex: 1;
      height: 34px;
      padding: 0 10px;
      border-radius: 8px;
      border: 1px solid var(--astmora-border-accent);
      background: var(--astmora-bg);
      color: var(--astmora-fg);
    }
    button {
      height: 34px;
      padding: 0 14px;
      border: 0;
      border-radius: 8px;
      cursor: pointer;
      background: var(--astmora-brand);
      color: #fff;
      font-weight: 500;
    }
    ul { list-style: none; padding: 0; margin: 14px 0 0; display: grid; gap: 8px; }
    li {
      display: flex;
      justify-content: space-between;
      align-items: center;
      padding: 10px 12px;
      border-radius: 8px;
      background: var(--astmora-panel);
      border: 1px solid var(--astmora-border);
    }
  </style>
</head>
<body>
  <div class="card">
    <h2 style="margin:0 0 4px;">沙箱 HTML 插件示例</h2>
    <p style="margin:0;color:var(--astmora-muted-fg);font-size:13px;">
      自动继承工作台主题变量，并通过 <code>window.astmora.storage</code> 持久化保存数据。
    </p>
    <div class="row">
      <input id="itemInput" placeholder="输入一条待办事项…" />
      <button id="addBtn">添加</button>
    </div>
    <ul id="list"></ul>
  </div>
  <script>
    const listEl = document.getElementById('list');
    const inputEl = document.getElementById('itemInput');
    let items = [];
    let version = 0;

    function render() {
      listEl.innerHTML = '';
      items.forEach((text, idx) => {
        const li = document.createElement('li');
        const span = document.createElement('span');
        span.textContent = text;
        const del = document.createElement('button');
        del.textContent = '删除';
        del.style.background = 'var(--astmora-destructive)';
        del.onclick = async () => {
          items.splice(idx, 1);
          await save();
        };
        li.append(span, del);
        listEl.appendChild(li);
      });
    }

    async function save() {
      const res = await window.astmora.storage.set('items', items, { expectedVersion: version });
      version = res.version;
      render();
      window.astmora.ui.toast('已保存到插件私有库', 'success');
    }

    async function load() {
      const entry = await window.astmora.storage.get('items');
      if (entry && Array.isArray(entry.value)) {
        items = entry.value;
        version = entry.version;
      }
      render();
    }

    document.getElementById('addBtn').onclick = async () => {
      const val = inputEl.value.trim();
      if (!val) return;
      items.push(val);
      inputEl.value = '';
      await save();
    };

    load();
  </script>
</body>
</html>`
