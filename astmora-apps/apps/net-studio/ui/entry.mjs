/**
 * Astmora Net Studio — Flagship Native Zero-Iframe ESM Workbench (`ui/entry.mjs`)
 *
 * - 100% synced with Astmora Light & Dark theme tokens (`--astmora-bg`, `--astmora-fg`, etc.)
 * - Crisp inline Lucide-style SVG iconography (zero emoji clutter)
 * - Built-in ADB 1-click phone capture (`adb reverse` + `http_proxy` + CA push) & Astmora Mesh capture
 * - Zero external imports (Blob-URL safe)
 */

const SVG_NS = 'http://www.w3.org/2000/svg'

const ICONS = {
  play: ['M6 4l14 8-14 8V4Z'],
  stop: ['M6 6h12v12H6z'],
  phone: ['M7 2h10a2 2 0 0 1 2 2v16a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2Z', 'M12 18h.01'],
  mesh: ['M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20Z', 'M2 12h20', 'M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1-4-10 15.3 15.3 0 0 1 4-10Z'],
  shield: ['M12 2 4 5v6c0 5.5 3.8 9.7 8 11 4.2-1.3 8-5.5 8-11V5l-8-3Z'],
  sliders: ['M4 21v-7', 'M4 10V3', 'M12 21v-9', 'M12 8V3', 'M20 21v-5', 'M20 12V3', 'M2 14h4', 'M10 8h4', 'M18 16h4'],
  send: ['M22 2 11 13', 'M22 2 15 22l-4-9-9-4 20-7Z'],
  diff: ['M18 20V10', 'M12 20V4', 'M6 20v-6'],
  download: ['M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4', 'M7 10l5 5 5-5', 'M12 15V3'],
  trash: ['M3 6h18', 'M8 6V4h8v2', 'M19 6l-1 14H6L5 6'],
  search: ['M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16Z', 'm21 21-4.35-4.35'],
  radar: ['M19.07 4.93A10 10 0 0 0 6.99 3.34', 'M4 6h.01', 'M2.29 9.62A10 10 0 1 0 21.31 8.35', 'M16.24 7.76A6 6 0 1 0 8.23 16.67', 'M12 12l7-7', 'M12 12h.01'],
  spark: ['M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9L12 3Z'],
  refresh: ['M21 12a9 9 0 1 1-2.64-6.36', 'M21 3v6h-6'],
  copy: ['M9 9h11v11H9z', 'M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1'],
  close: ['M18 6 6 18', 'M6 6l12 12'],
  pause: ['M6 4h4v16H6z', 'M14 4h4v16h-4z'],
  lock: ['M5 11h14a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a2 2 0 0 1 2-2Z', 'M7 11V7a5 5 0 0 1 10 0v4'],
  unlock: ['M5 11h14a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a2 2 0 0 1 2-2Z', 'M7 11V7a5 5 0 0 1 9.9-1'],
  star: ['M12 2.8 14.9 8.7l6.5.9-4.7 4.6 1.1 6.5L12 17.6 6.2 20.7l1.1-6.5-4.7-4.6 6.5-.9L12 2.8Z'],
  edit: ['M12 20h9', 'M16.5 3.5a2.12 2.12 0 1 1 3 3L7 19l-4 1 1-4Z'],
  terminal: ['M4 17l6-6-6-6', 'M12 19h8'],
}

function ico(name, size = 14) {
  const paths = ICONS[name] || ICONS.radar
  const svg = document.createElementNS(SVG_NS, 'svg')
  svg.setAttribute('width', String(size))
  svg.setAttribute('height', String(size))
  svg.setAttribute('viewBox', '0 0 24 24')
  svg.setAttribute('fill', 'none')
  svg.setAttribute('stroke', 'currentColor')
  svg.setAttribute('stroke-width', '1.9')
  svg.setAttribute('stroke-linecap', 'round')
  svg.setAttribute('stroke-linejoin', 'round')
  svg.classList.add('a-net-studio-ico')
  for (const d of paths) {
    const p = document.createElementNS(SVG_NS, 'path')
    p.setAttribute('d', d)
    svg.appendChild(p)
  }
  return svg
}

function h(tag, attrs, ...children) {
  const el = document.createElement(tag)
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) {
      if (v === null || v === undefined || v === false) continue
      if (k === 'className') el.className = String(v)
      else if (k === 'style' && typeof v === 'object') Object.assign(el.style, v)
      else if (k.startsWith('on') && typeof v === 'function') {
        el.addEventListener(k.slice(2).toLowerCase(), v)
      } else if (k === 'checked' || k === 'disabled' || k === 'selected' || k === 'value') {
        el[k] = v
      } else {
        el.setAttribute(k, v === true ? '' : String(v))
      }
    }
  }
  for (const child of children.flat(Infinity)) {
    if (child === null || child === undefined || child === false) continue
    el.appendChild(typeof child === 'string' || typeof child === 'number' ? document.createTextNode(String(child)) : child)
  }
  return el
}

function formatBytes(n) {
  const v = Number(n) || 0
  if (v < 1024) return `${v} B`
  if (v < 1024 * 1024) return `${(v / 1024).toFixed(1)} KB`
  return `${(v / (1024 * 1024)).toFixed(2)} MB`
}

function formatMs(ms) {
  const v = Number(ms) || 0
  if (v < 1000) return `${v}ms`
  return `${(v / 1000).toFixed(2)}s`
}

function formatTime(ts) {
  if (!ts) return '-'
  const d = new Date(ts)
  return d.toLocaleTimeString([], { hour12: false, hour: '2-digit', minute: '2-digit', second: '2-digit' })
}

function prettyMaybeJson(text) {
  if (!text) return ''
  const t = String(text).trim()
  if ((t.startsWith('{') && t.endsWith('}')) || (t.startsWith('[') && t.endsWith(']'))) {
    try {
      return JSON.stringify(JSON.parse(t), null, 2)
    } catch {
      return text
    }
  }
  return text
}

function statusClass(code) {
  if (!code) return 'a-net-studio-st-0'
  if (code >= 500) return 'a-net-studio-st-5xx'
  if (code >= 400) return 'a-net-studio-st-4xx'
  if (code >= 300) return 'a-net-studio-st-3xx'
  return 'a-net-studio-st-2xx'
}

function methodClass(method) {
  const m = String(method || '').toLowerCase()
  if (m === 'get') return 'a-net-studio-m-get'
  if (m === 'post') return 'a-net-studio-m-post'
  if (m === 'put' || m === 'patch') return 'a-net-studio-m-put'
  if (m === 'delete') return 'a-net-studio-m-delete'
  return 'a-net-studio-m-ws'
}

function parseSvgSafe(svgText) {
  if (!svgText) return null
  try {
    const doc = new DOMParser().parseFromString(svgText, 'image/svg+xml')
    const svg = doc.documentElement
    if (svg && svg.nodeName.toLowerCase() === 'svg') {
      return document.importNode(svg, true)
    }
  } catch {
    return null
  }
  return null
}

function copyText(text, sdk, label = '已复制到剪贴板') {
  if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
    navigator.clipboard.writeText(String(text || '')).then(
      () => sdk.ui?.toast?.(label, 'success'),
      () => sdk.ui?.toast?.('复制失败，请手动复制', 'warning'),
    )
  } else {
    sdk.ui?.toast?.('当前环境不支持自动复制', 'warning')
  }
}

function buildAgentContextMarkdown(flow) {
  const lines = [
    `### 抓包记录 #${flow.seq} (${flow.method} ${flow.statusCode || flow.statusText || ''})`,
    `- **URL**: \`${flow.url}\``,
    `- **来源**: ${flow.sourceKind === 'mesh_peer' ? `Mesh 设备 (${flow.peerName || flow.peerId})` : flow.sourceKind} · 协议: ${flow.protocol} · MITM: ${flow.mitmMode}`,
    `- **耗时 / 体积**: ${formatMs(flow.durationMs)} · Req ${formatBytes(flow.reqSize)} / Res ${formatBytes(flow.resSize)}`,
  ]
  if (flow.errorText) lines.push(`- **错误**: ${flow.errorText}`)
  if (flow.aiMeta?.isAi) {
    lines.push(
      `- **AI 流信息**: model=${flow.aiMeta.model || '-'}, TTFT=${flow.aiMeta.ttftMs ?? '-'}ms, tokens=${flow.aiMeta.usage?.totalTokens ?? '-'}`,
    )
  }
  const reqSnippet = prettyMaybeJson(flow.reqBodyText || '').slice(0, 1500)
  const resSnippet = prettyMaybeJson(flow.resBodyText || '').slice(0, 2500)
  if (reqSnippet) lines.push('', '**Request Body**:', '```json', reqSnippet, '```')
  if (resSnippet) lines.push('', '**Response Body**:', '```json', resSnippet, '```')
  lines.push('', '请帮我分析这条抓包记录的问题原因或给出排查/修复建议。')
  return lines.join('\n')
}

export function mount(container, sdk) {
  const state = {
    loading: true,
    proxy: { running: false, bindHost: '127.0.0.1', port: 18888, activeConnections: 0, pendingBreakpoints: [] },
    mesh: { connected: false, meshReady: false, deviceName: '', meshIp: null, advertiseExit: false, captureProxyPort: null, exitProxyActive: false, exitProxyAddr: null, peers: [], lastError: '' },
    adb: { available: false, devices: [], mdns: [], active: [] },
    settings: { mitmMode: 'all_except_bypass', upstreamMode: 'direct', customUpstreamProxy: '', proxyPort: 18888, proxyBind: '127.0.0.1' },
    stats: { total: 0, meshTotal: 0, localTotal: 0, errorTotal: 0, aiTotal: 0, activePeers: [] },
    flows: [],
    totalFlows: 0,
    selectedId: null,
    selectedFlow: null,
    checkedIds: new Set(),
    detailTab: 'overview',
    reqView: 'body',
    resView: 'body',
    filter: {
      q: '',
      sourceKind: 'all',
      peerId: '',
      protocol: 'all',
      statusClass: 'all',
      mitmMode: 'all',
      starred: false,
    },
    rules: [],
    scripts: [],
    caMeta: null,
    modal: null, // null | 'mobile' | 'rules' | 'composer' | 'breakpoint' | 'diff'
    mobileTab: 'adb', // 'adb' | 'mesh' | 'ca'
    adbConnectInput: '',
    rulesTab: 'rules',
    composerDraft: { method: 'GET', url: 'https://httpbin.org/get', headersText: '{\n  "accept": "application/json"\n}', body: '' },
    ruleDraft: { name: '', kind: 'mock', host: '', pathContains: '', statusCode: '200', body: '{\n  "ok": true\n}', targetUrl: '', phase: 'request', setHeaderKey: '', setHeaderVal: '' },
    scriptDraft: { name: '请求改写脚本', matchHost: '*', code: 'function onRequest(ctx) {\n  // ctx.headers["x-debug"] = "1";\n}\n\nfunction onResponse(ctx) {\n  // ctx.headers["x-net-studio"] = "1";\n}' },
    diffResult: null,
    activeBp: null,
    bpHeadersText: '',
    bpBodyText: '',
    bpStatusText: '',
    sseConnected: false,
    busyAdbSerial: null,
  }

  let destroyed = false
  let sseAbort = null
  let searchTimer = null
  let pollTimer = null

  const root = h('div', { className: 'a-net-studio-root' })
  container.innerHTML = ''
  container.appendChild(root)

  const rpc = async (method, params = {}) => {
    const res = await sdk.rpc.call(method, params)
    if (res && res.ok === false) throw new Error(res.error || `RPC ${method} 失败`)
    return res
  }

  function updateStatusBar() {
    if (!sdk.ui?.setStatusBar) return
    const meshOn = Boolean(state.mesh.captureProxyPort)
    const adbCount = (state.adb.active || []).length
    const label = state.proxy.running
      ? adbCount > 0
        ? `抓包 :${state.proxy.port} · ADB(${adbCount})`
        : meshOn
          ? `抓包 :${state.proxy.port} · Mesh`
          : `抓包 :${state.proxy.port}`
      : '抓包已停'
    sdk.ui.setStatusBar('net-studio-live', {
      label,
      side: 'right',
      badge: state.stats.total > 0 ? String(state.stats.total) : undefined,
      tone: state.proxy.pendingBreakpoints?.length
        ? 'warn'
        : adbCount > 0 || meshOn
          ? 'ok'
          : state.proxy.running
            ? 'brand'
            : 'default',
      title: '抓包工作台状态',
      command: 'open-net-studio',
    })
  }

  async function refreshStatusAndList() {
    try {
      const [st, listRes, rulesRes, scriptsRes] = await Promise.all([
        rpc('status'),
        rpc('flows.list', { ...state.filter, limit: 150 }),
        rpc('rules.list'),
        rpc('scripts.list'),
      ])
      if (destroyed) return
      state.proxy = st.proxy || state.proxy
      state.mesh = st.mesh || state.mesh
      state.adb = st.adb || state.adb
      state.settings = st.settings || state.settings
      state.stats = st.stats || listRes.stats || state.stats
      state.flows = listRes.items || []
      state.totalFlows = listRes.total || state.flows.length
      state.rules = rulesRes.items || []
      state.scripts = scriptsRes.items || []
      state.loading = false
      if (state.selectedId && state.flows.some((f) => f.id === state.selectedId)) {
        await loadSelectedFlow(state.selectedId, true)
      }
      updateStatusBar()
      render()
    } catch (err) {
      state.loading = false
      sdk.ui?.toast?.(`加载抓包工作台失败：${err?.message || err}`, 'error')
      render()
    }
  }

  async function refreshFlowListOnly() {
    try {
      const listRes = await rpc('flows.list', { ...state.filter, limit: 150 })
      if (destroyed) return
      state.flows = listRes.items || []
      state.totalFlows = listRes.total || state.flows.length
      if (listRes.stats) state.stats = listRes.stats
      updateStatusBar()
      render()
    } catch {
      // ignore transient errors
    }
  }

  async function loadSelectedFlow(id, silent = false) {
    state.selectedId = id
    try {
      const res = await rpc('flows.get', { id })
      if (destroyed || state.selectedId !== id) return
      state.selectedFlow = res.flow
      if (!silent) {
        if (res.flow?.aiMeta?.isAi && state.detailTab === 'overview') {
          state.detailTab = 'ai'
        }
        render()
      }
    } catch (err) {
      if (!silent) sdk.ui?.toast?.(err?.message || '读取流量详情失败', 'error')
    }
  }

  function flowMatchesCurrentFilter(f) {
    const fl = state.filter
    if (fl.q) return false
    if (fl.sourceKind !== 'all' && f.sourceKind !== fl.sourceKind) return false
    if (fl.peerId && f.peerId !== fl.peerId) return false
    if (fl.starred && !f.starred) return false
    if (fl.mitmMode !== 'all' && f.mitmMode !== fl.mitmMode) return false
    if (fl.protocol !== 'all') {
      if (fl.protocol === 'ai' && !f.isAi) return false
      else if (fl.protocol === 'ws' && f.protocol !== 'ws' && f.protocol !== 'wss') return false
      else if (fl.protocol !== 'ai' && fl.protocol !== 'ws' && f.protocol !== fl.protocol) return false
    }
    if (fl.statusClass !== 'all') {
      const sc = Number(f.statusCode) || 0
      if (fl.statusClass === '2xx' && (sc < 200 || sc > 299)) return false
      if (fl.statusClass === 'err' && sc < 400 && !f.errorText) return false
    }
    return true
  }

  function upsertLiveFlow(summary) {
    if (!summary || !summary.id) return
    if (state.filter.q) {
      clearTimeout(searchTimer)
      searchTimer = setTimeout(() => refreshFlowListOnly(), 350)
      return
    }
    const idx = state.flows.findIndex((x) => x.id === summary.id)
    if (flowMatchesCurrentFilter(summary)) {
      if (idx >= 0) {
        state.flows[idx] = { ...state.flows[idx], ...summary }
      } else {
        state.flows.unshift(summary)
        if (state.flows.length > 250) state.flows.length = 250
        state.stats.total = (state.stats.total || 0) + 1
        if (summary.sourceKind === 'mesh_peer') state.stats.meshTotal = (state.stats.meshTotal || 0) + 1
        else if (summary.sourceKind === 'adb_device') state.stats.adbTotal = (state.stats.adbTotal || 0) + 1
        else if (summary.sourceKind === 'local_proxy') state.stats.localTotal = (state.stats.localTotal || 0) + 1
      }
    } else if (idx >= 0) {
      state.flows.splice(idx, 1)
    }
    if (state.selectedId === summary.id) {
      loadSelectedFlow(summary.id, false)
    }
    updateStatusBar()
    render()
  }

  async function connectSse() {
    if (destroyed || typeof sdk.hostFetch !== 'function') return
    sseAbort = new AbortController()
    try {
      const res = await sdk.hostFetch('/events', {
        headers: { accept: 'text/event-stream' },
        signal: sseAbort.signal,
      })
      if (!res.ok || !res.body) throw new Error(`SSE HTTP ${res.status}`)
      state.sseConnected = true
      const reader = res.body.getReader()
      const decoder = new TextDecoder()
      let buffer = ''
      while (!destroyed) {
        const { done, value } = await reader.read()
        if (done) break
        buffer += decoder.decode(value, { stream: true })
        const parts = buffer.split('\n\n')
        buffer = parts.pop() || ''
        for (const block of parts) {
          let evType = 'message'
          const dataLines = []
          for (const line of block.split('\n')) {
            if (line.startsWith('event:')) evType = line.slice(6).trim()
            else if (line.startsWith('data:')) dataLines.push(line.slice(5).trim())
          }
          if (dataLines.length === 0) continue
          let payload = null
          try {
            payload = JSON.parse(dataLines.join('\n'))
          } catch {
            continue
          }
          if (evType === 'flow_started' || evType === 'flow_updated') {
            upsertLiveFlow(payload)
          } else if (evType === 'proxy_status') {
            state.proxy = payload
            updateStatusBar()
            render()
          } else if (evType === 'mesh_status') {
            state.mesh = payload
            updateStatusBar()
            render()
          } else if (evType === 'adb_status') {
            state.adb = payload
            updateStatusBar()
            render()
          } else if (evType === 'flows_cleared') {
            refreshFlowListOnly()
          } else if (evType === 'breakpoint_paused') {
            state.proxy.pendingBreakpoints = [...(state.proxy.pendingBreakpoints || []).filter((b) => b.id !== payload.id), payload]
            openBreakpointModal(payload)
            updateStatusBar()
            render()
          } else if (evType === 'breakpoint_resolved') {
            state.proxy.pendingBreakpoints = (state.proxy.pendingBreakpoints || []).filter((b) => b.id !== payload.id)
            if (state.activeBp?.id === payload.id) {
              state.activeBp = null
              if (state.modal === 'breakpoint') state.modal = null
            }
            updateStatusBar()
            render()
          }
        }
      }
    } catch {
      state.sseConnected = false
    }
    if (!destroyed) {
      setTimeout(() => connectSse(), 3000)
    }
  }

  function openBreakpointModal(bp) {
    state.activeBp = bp
    state.bpHeadersText = JSON.stringify(bp.snapshot?.headers || {}, null, 2)
    state.bpBodyText = String(bp.snapshot?.body || '')
    state.bpStatusText = String(bp.snapshot?.statusCode || 200)
    state.modal = 'breakpoint'
  }

  async function openMobileModal(tab = 'adb') {
    state.mobileTab = tab
    state.modal = 'mobile'
    render()
    try {
      const [caRes, meshRes, adbRes] = await Promise.all([
        rpc('ca.info'),
        rpc('mesh.sync'),
        rpc('adb.devices').catch(() => ({ adb: state.adb })),
      ])
      if (destroyed) return
      state.caMeta = caRes.ca
      state.mesh = meshRes.mesh || state.mesh
      state.proxy = meshRes.proxy || state.proxy
      if (adbRes.adb) state.adb = adbRes.adb
      updateStatusBar()
      render()
    } catch (err) {
      sdk.ui?.toast?.(err?.message || '读取手机设备/证书状态失败', 'error')
    }
  }

  async function toggleAdbCapture(device) {
    state.busyAdbSerial = device.serial
    render()
    try {
      const res = device.capturing
        ? await rpc('adb.stop', { serial: device.serial })
        : await rpc('adb.start', { serial: device.serial })
      if (res.adb) state.adb = res.adb
      if (res.proxy) state.proxy = res.proxy
      sdk.ui?.toast?.(
        device.capturing
          ? `已停止 ${device.brand || device.model || device.serial} 抓包并恢复网络代理`
          : `已接管 ${device.brand || device.model || device.serial} 流量 → 127.0.0.1:${state.proxy.port}`,
        'success',
      )
      updateStatusBar()
    } catch (err) {
      sdk.ui?.toast?.(`ADB 抓包切换失败：${err?.message || err}`, 'error')
    } finally {
      state.busyAdbSerial = null
      render()
    }
  }

  async function pushCaToAdbDevice(device) {
    state.busyAdbSerial = device.serial
    render()
    try {
      const res = await rpc('adb.pushCa', { serial: device.serial })
      sdk.ui?.toast?.(res.hint || '已推送 CA 证书到手机 Download 目录', 'success')
    } catch (err) {
      sdk.ui?.toast?.(`推送 CA 证书失败：${err?.message || err}`, 'error')
    } finally {
      state.busyAdbSerial = null
      render()
    }
  }

  async function downloadFromBackend(pathStr, filename) {
    try {
      const res = await sdk.hostFetch(pathStr)
      if (!res.ok) throw new Error(`HTTP ${res.status}`)
      const blob = await res.blob()
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = filename
      document.body.appendChild(a)
      a.click()
      a.remove()
      setTimeout(() => URL.revokeObjectURL(url), 5000)
      sdk.ui?.toast?.(`已开始下载 ${filename}`, 'success')
    } catch (err) {
      sdk.ui?.toast?.(`下载失败：${err?.message || err}`, 'error')
    }
  }

  async function quickAddDomainRule(host, kind) {
    try {
      const label = kind === 'decrypt_bypass' ? `透传不解密: ${host}` : `白名单解密: ${host}`
      await rpc('rules.upsert', {
        name: label,
        kind,
        enabled: true,
        priority: 20,
        match: { host },
        action: kind === 'decrypt_bypass' ? { passthrough: true } : { decrypt: true },
      })
      const rulesRes = await rpc('rules.list')
      state.rules = rulesRes.items || []
      sdk.ui?.toast?.(`已添加规则：${label}`, 'success')
      render()
    } catch (err) {
      sdk.ui?.toast?.(err?.message || '添加规则失败', 'error')
    }
  }

  // ── Top Command Bar ───────────────────────────────────────────────────────

  function renderTopBar() {
    const meshOn = Boolean(state.mesh.captureProxyPort)
    const adbActive = (state.adb.active || []).length
    const adbOnline = (state.adb.devices || []).filter((d) => d.state === 'device').length
    const bpCount = (state.proxy.pendingBreakpoints || []).length
    const enabledRules = state.rules.filter((r) => r.enabled).length + state.scripts.filter((s) => s.enabled).length
    const checkedCount = state.checkedIds.size

    return h(
      'div',
      { className: 'a-net-studio-topbar' },
      h(
        'button',
        {
          className: `a-net-studio-btn ${state.proxy.running ? 'a-net-studio-btn-danger' : 'a-net-studio-btn-primary'}`,
          onClick: async () => {
            try {
              const res = state.proxy.running ? await rpc('proxy.stop') : await rpc('proxy.start')
              state.proxy = res.proxy
              state.mesh = res.mesh || state.mesh
              updateStatusBar()
              render()
            } catch (err) {
              sdk.ui?.toast?.(err?.message || '切换代理失败', 'error')
            }
          },
        },
        ico(state.proxy.running ? 'stop' : 'play', 13),
        state.proxy.running ? '停止代理' : '启动代理',
      ),
      h(
        'span',
        {
          className: 'a-net-studio-pill a-net-studio-pill-mono',
          title: '点击复制终端代理环境变量',
          onClick: () =>
            copyText(
              `export HTTP_PROXY=http://${state.proxy.bindHost}:${state.proxy.port} HTTPS_PROXY=http://${state.proxy.bindHost}:${state.proxy.port}`,
              sdk,
              '已复制 HTTP_PROXY / HTTPS_PROXY 环境变量',
            ),
        },
        h('span', { className: `a-net-studio-dot ${state.proxy.running ? 'a-net-studio-dot-on' : ''}` }),
        state.proxy.running ? `${state.proxy.bindHost}:${state.proxy.port}` : '未监听',
      ),
      h('span', { className: 'a-net-studio-divider' }),
      h(
        'button',
        {
          className: `a-net-studio-btn ${adbActive > 0 ? 'a-net-studio-btn-ok' : ''}`,
          onClick: () => openMobileModal('adb'),
        },
        ico('phone', 14),
        adbActive > 0 ? `ADB 抓包中 (${adbActive})` : `ADB 手机 (${adbOnline})`,
      ),
      h(
        'button',
        {
          className: `a-net-studio-btn ${meshOn ? 'a-net-studio-btn-ok' : ''}`,
          title: '开启后，手机通过 Astmora Mesh 经本机出站的流量将实时进入本工作台',
          onClick: () => openMobileModal('mesh'),
        },
        ico('mesh', 14),
        meshOn ? 'Mesh 抓包中' : 'Mesh 抓包',
      ),
      h(
        'button',
        { className: 'a-net-studio-btn', onClick: () => openMobileModal('ca') },
        ico('shield', 14),
        'CA 证书',
      ),
      h('span', { className: 'a-net-studio-divider' }),
      h(
        'select',
        {
          className: 'a-net-studio-select',
          title: 'HTTPS 解密模式',
          value: state.settings.mitmMode,
          onChange: async (e) => {
            const res = await rpc('settings.update', { mitmMode: e.target.value })
            state.settings = res.settings
            sdk.ui?.toast?.('已切换 HTTPS 解密策略', 'info')
            render()
          },
        },
        h('option', { value: 'all_except_bypass', selected: state.settings.mitmMode === 'all_except_bypass' }, '智能解密（自动透传 Pinning）'),
        h('option', { value: 'whitelist', selected: state.settings.mitmMode === 'whitelist' }, '仅白名单域名解密'),
        h('option', { value: 'passthrough_only', selected: state.settings.mitmMode === 'passthrough_only' }, '纯透传观测（不解密）'),
      ),
      h(
        'select',
        {
          className: 'a-net-studio-select',
          title: '出站上游链路',
          value: state.settings.upstreamMode,
          onChange: async (e) => {
            const res = await rpc('settings.update', { upstreamMode: e.target.value })
            state.settings = res.settings
            sdk.ui?.toast?.('已切换出站上游策略', 'info')
            render()
          },
        },
        h('option', { value: 'direct', selected: state.settings.upstreamMode === 'direct' }, '上游：直连出站'),
        h(
          'option',
          { value: 'mesh_exit', selected: state.settings.upstreamMode === 'mesh_exit' },
          state.mesh.exitProxyActive
            ? `上游：Mesh 出口 (${state.mesh.effectiveExitNodeName || state.mesh.exitProxyAddr})`
            : '上游：串联本机 Mesh 出口',
        ),
        h('option', { value: 'custom_proxy', selected: state.settings.upstreamMode === 'custom_proxy' }, '上游：自定义代理'),
      ),
      h('span', { className: 'a-net-studio-spacer' }),
      h(
        'button',
        {
          className: 'a-net-studio-btn',
          onClick: () => {
            state.modal = 'rules'
            render()
          },
        },
        ico('sliders', 13),
        '规则/脚本',
        enabledRules > 0 ? h('span', { className: 'a-net-studio-badge' }, String(enabledRules)) : null,
      ),
      bpCount > 0
        ? h(
            'button',
            {
              className: 'a-net-studio-btn a-net-studio-btn-warn',
              onClick: () => {
                openBreakpointModal(state.proxy.pendingBreakpoints[0])
                render()
              },
            },
            ico('pause', 13),
            `断点 (${bpCount})`,
          )
        : null,
      h(
        'button',
        {
          className: 'a-net-studio-btn',
          onClick: () => {
            state.modal = 'composer'
            render()
          },
        },
        ico('send', 13),
        'Composer',
      ),
      h(
        'button',
        {
          className: `a-net-studio-btn ${checkedCount === 2 ? 'a-net-studio-btn-primary' : ''}`,
          disabled: checkedCount !== 2,
          title: '在左侧勾选 2 条流量进行语义 Diff',
          onClick: async () => {
            const [leftId, rightId] = Array.from(state.checkedIds)
            try {
              const res = await rpc('flows.diff', { leftId, rightId })
              state.diffResult = res.diff
              state.modal = 'diff'
              render()
            } catch (err) {
              sdk.ui?.toast?.(err?.message || 'Diff 对比失败', 'error')
            }
          },
        },
        ico('diff', 13),
        `Diff (${checkedCount}/2)`,
      ),
      h(
        'button',
        {
          className: 'a-net-studio-btn',
          onClick: () => downloadFromBackend('/export/har', `net-studio-${Date.now()}.har`),
        },
        ico('download', 13),
        'HAR',
      ),
      h(
        'button',
        {
          className: 'a-net-studio-btn',
          onClick: async () => {
            await rpc('flows.clear', { keepStarred: true })
            state.checkedIds.clear()
            state.selectedFlow = null
            state.selectedId = null
            await refreshFlowListOnly()
            sdk.ui?.toast?.('已清空非标星流量', 'info')
          },
        },
        ico('trash', 13),
        '清空',
      ),
    )
  }

  // ── Filter Bar ────────────────────────────────────────────────────────────

  function renderFilterBar() {
    const setFilter = (patch) => {
      Object.assign(state.filter, patch)
      refreshFlowListOnly()
    }

    const chip = (label, active, onClick) =>
      h(
        'button',
        {
          className: `a-net-studio-chip ${active ? 'a-net-studio-chip-active' : ''}`,
          onClick,
        },
        label,
      )

    return h(
      'div',
      { className: 'a-net-studio-filterbar' },
      h(
        'div',
        { className: 'a-net-studio-search-wrap' },
        h('span', { className: 'a-net-studio-search-ico' }, ico('search', 13)),
        h('input', {
          className: 'a-net-studio-input a-net-studio-search',
          type: 'search',
          placeholder: 'FTS5 全文搜 URL / Header / 正文内容...',
          value: state.filter.q,
          onInput: (e) => {
            state.filter.q = e.target.value
            clearTimeout(searchTimer)
            searchTimer = setTimeout(() => refreshFlowListOnly(), 260)
          },
        }),
      ),
      chip(`全部 (${state.stats.total || 0})`, state.filter.sourceKind === 'all' && !state.filter.peerId, () =>
        setFilter({ sourceKind: 'all', peerId: '' }),
      ),
      chip(`ADB 手机 (${state.stats.adbTotal || 0})`, state.filter.sourceKind === 'adb_device' && !state.filter.peerId, () =>
        setFilter({ sourceKind: 'adb_device', peerId: '' }),
      ),
      chip(`Mesh 手机 (${state.stats.meshTotal || 0})`, state.filter.sourceKind === 'mesh_peer' && !state.filter.peerId, () =>
        setFilter({ sourceKind: 'mesh_peer', peerId: '' }),
      ),
      chip(`本机 (${state.stats.localTotal || 0})`, state.filter.sourceKind === 'local_proxy', () =>
        setFilter({ sourceKind: 'local_proxy', peerId: '' }),
      ),
      ...(state.stats.activePeers || []).slice(0, 4).map((p) =>
        chip(`${p.peerName} (${p.count})`, state.filter.peerId === p.peerId, () =>
          setFilter({
            sourceKind: state.filter.peerId === p.peerId ? 'all' : p.sourceKind || 'all',
            peerId: state.filter.peerId === p.peerId ? '' : p.peerId,
          }),
        ),
      ),
      chip(`AI / SSE (${state.stats.aiTotal || 0})`, state.filter.protocol === 'ai', () =>
        setFilter({ protocol: state.filter.protocol === 'ai' ? 'all' : 'ai' }),
      ),
      chip('WS', state.filter.protocol === 'ws', () =>
        setFilter({ protocol: state.filter.protocol === 'ws' ? 'all' : 'ws' }),
      ),
      chip('TCP', state.filter.protocol === 'tcp', () =>
        setFilter({ protocol: state.filter.protocol === 'tcp' ? 'all' : 'tcp' }),
      ),
      chip(`报错 (${state.stats.errorTotal || 0})`, state.filter.statusClass === 'err', () =>
        setFilter({ statusClass: state.filter.statusClass === 'err' ? 'all' : 'err' }),
      ),
      chip('已解密', state.filter.mitmMode === 'decrypted', () =>
        setFilter({ mitmMode: state.filter.mitmMode === 'decrypted' ? 'all' : 'decrypted' }),
      ),
      chip('标星', state.filter.starred, () => setFilter({ starred: !state.filter.starred })),
    )
  }

  // ── Flow List + Clean Quick-Start Onboarding ──────────────────────────────

  function renderEmptyListOnboarding() {
    const adbOnline = (state.adb.devices || []).filter((d) => d.state === 'device')
    const primaryPhone = adbOnline.find((d) => /xiaomi|redmi|poco/i.test(d.brand || d.model)) || adbOnline[0]

    return h(
      'div',
      { className: 'a-net-studio-empty' },
      h('div', { className: 'a-net-studio-empty-icon' }, ico('radar', 24)),
      h('div', { className: 'a-net-studio-empty-title' }, '抓包引擎已就绪，等待流量进入'),
      h(
        'div',
        { className: 'a-net-studio-empty-desc' },
        `本地统一代理正在监听 ${state.proxy.bindHost}:${state.proxy.port}（HTTP / HTTPS / SOCKS5 / WS / SSE / Raw TCP）。选择下方任意一种方式即可开始抓包：`,
      ),
      h(
        'div',
        { className: 'a-net-studio-onboard-cards' },
        primaryPhone
          ? h(
              'div',
              { className: 'a-net-studio-onboard-item' },
              h(
                'div',
                null,
                h(
                  'div',
                  { className: 'a-net-studio-onboard-item-title' },
                  `已发现 ADB 手机：${[primaryPhone.brand, primaryPhone.model].filter(Boolean).join(' ') || primaryPhone.serial}`,
                ),
                h(
                  'div',
                  { className: 'a-net-studio-onboard-item-sub' },
                  primaryPhone.capturing
                    ? `正在抓包中（Android ${primaryPhone.androidVersion || '-'}）`
                    : `Android ${primaryPhone.androidVersion || '-'} · ${primaryPhone.serial}（共 ${adbOnline.length} 台在线）`,
                ),
              ),
              h(
                'button',
                {
                  className: `a-net-studio-btn ${primaryPhone.capturing ? 'a-net-studio-btn-danger' : 'a-net-studio-btn-primary'}`,
                  disabled: state.busyAdbSerial === primaryPhone.serial,
                  onClick: () => toggleAdbCapture(primaryPhone),
                },
                primaryPhone.capturing ? '停止抓包' : '一键开抓',
              ),
            )
          : h(
              'div',
              { className: 'a-net-studio-onboard-item' },
              h(
                'div',
                null,
                h('div', { className: 'a-net-studio-onboard-item-title' }, 'ADB 手机一键抓包'),
                h('div', { className: 'a-net-studio-onboard-item-sub' }, '支持 USB / 无线调试自动发现并推送调试 CA 证书'),
              ),
              h('button', { className: 'a-net-studio-btn', onClick: () => openMobileModal('adb') }, '管理设备'),
            ),
        h(
          'div',
          { className: 'a-net-studio-onboard-item' },
          h(
            'div',
            null,
            h('div', { className: 'a-net-studio-onboard-item-title' }, 'Astmora Mesh 跨公网手机抓包'),
            h('div', { className: 'a-net-studio-onboard-item-sub' }, '无需同 Wi-Fi，4G/5G 经 QUIC 隧道透明送回电脑查看'),
          ),
          h('button', { className: 'a-net-studio-btn', onClick: () => openMobileModal('mesh') }, '配置 Mesh'),
        ),
        h(
          'div',
          { className: 'a-net-studio-onboard-item' },
          h(
            'div',
            null,
            h('div', { className: 'a-net-studio-onboard-item-title' }, 'Composer 立即发包验证'),
            h('div', { className: 'a-net-studio-onboard-item-sub' }, '或点击顶部端口标签复制 HTTP_PROXY 环境变量供终端使用'),
          ),
          h(
            'button',
            {
              className: 'a-net-studio-btn',
              onClick: () => {
                state.modal = 'composer'
                render()
              },
            },
            '打开 Composer',
          ),
        ),
      ),
    )
  }

  function renderFlowList() {
    return h(
      'div',
      { className: 'a-net-studio-list-pane' },
      h(
        'div',
        { className: 'a-net-studio-list-head' },
        h('span', null, ''),
        h('span', null, '#'),
        h('span', null, '方法'),
        h('span', null, '状态'),
        h('span', null, '主机 / 路径 · 来源'),
        h('span', { style: { textAlign: 'right' } }, '体积'),
        h('span', { style: { textAlign: 'right' } }, '耗时'),
      ),
      h(
        'div',
        { className: 'a-net-studio-list-body' },
        state.flows.length === 0
          ? renderEmptyListOnboarding()
          : state.flows.map((f) => {
              const selected = f.id === state.selectedId
              const isErr = Boolean(f.errorText) || (f.statusCode >= 400 && f.statusCode !== 0)
              const checked = state.checkedIds.has(f.id)
              return h(
                'div',
                {
                  className: `a-net-studio-row ${selected ? 'a-net-studio-row-selected' : ''} ${isErr ? 'a-net-studio-row-err' : ''}`,
                  onClick: () => loadSelectedFlow(f.id),
                },
                h('input', {
                  type: 'checkbox',
                  checked,
                  onClick: (e) => e.stopPropagation(),
                  onChange: (e) => {
                    if (e.target.checked) {
                      if (state.checkedIds.size >= 2) {
                        const first = state.checkedIds.values().next().value
                        state.checkedIds.delete(first)
                      }
                      state.checkedIds.add(f.id)
                    } else {
                      state.checkedIds.delete(f.id)
                    }
                    render()
                  },
                }),
                h('span', { className: 'a-net-studio-num', style: { textAlign: 'left' } }, `${f.starred ? '★' : ''}${f.seq}`),
                h('span', { className: `a-net-studio-method ${methodClass(f.method)}` }, f.method),
                h(
                  'span',
                  { className: `a-net-studio-status ${statusClass(f.statusCode)}` },
                  f.statusCode ? String(f.statusCode) : f.statusText || '...',
                ),
                h(
                  'div',
                  { className: 'a-net-studio-urlcell' },
                  h(
                    'div',
                    { className: 'a-net-studio-hostline' },
                    f.sourceKind === 'adb_device'
                      ? h('span', { className: 'a-net-studio-tag a-net-studio-tag-mesh' }, `ADB · ${f.peerName || '手机'}`)
                      : null,
                    f.sourceKind === 'mesh_peer'
                      ? h('span', { className: 'a-net-studio-tag a-net-studio-tag-mesh' }, `Mesh · ${f.peerName || '手机'}`)
                      : null,
                    f.isAi
                      ? h('span', { className: 'a-net-studio-tag a-net-studio-tag-ai' }, `AI ${f.aiModel ? f.aiModel.slice(0, 14) : ''}`)
                      : null,
                    f.mitmMode === 'passthrough'
                      ? h('span', { className: 'a-net-studio-tag a-net-studio-tag-pass' }, '透传')
                      : null,
                    h('span', { className: 'a-net-studio-host', title: f.host }, f.host || '(unknown)'),
                  ),
                  h('span', { className: 'a-net-studio-path', title: f.url }, f.path || '/'),
                ),
                h('span', { className: 'a-net-studio-num' }, formatBytes((f.resSize || 0) + (f.reqSize || 0))),
                h('span', { className: 'a-net-studio-num' }, formatMs(f.durationMs)),
              )
            }),
      ),
    )
  }

  // ── Detail Inspector Pane ─────────────────────────────────────────────────

  function renderHeadersTable(headers = {}) {
    const entries = Object.entries(headers || {})
    if (entries.length === 0) return h('div', { style: { color: 'var(--ns-muted-fg)' } }, '无 Headers')
    return h(
      'div',
      { className: 'a-net-studio-kv-grid' },
      ...entries.flatMap(([k, v]) => [
        h('div', { className: 'a-net-studio-kv-k' }, k),
        h('div', { className: 'a-net-studio-kv-v' }, Array.isArray(v) ? v.join('; ') : String(v)),
      ]),
    )
  }

  function renderBodyInspector(side, flow) {
    const isReq = side === 'req'
    const currentView = isReq ? state.reqView : state.resView
    const setView = (v) => {
      if (isReq) state.reqView = v
      else state.resView = v
      render()
    }
    const headers = isReq ? flow.reqHeaders : flow.resHeaders
    const text = isReq ? flow.reqBodyText : flow.resBodyText
    const hex = isReq ? flow.reqHex : flow.resHex
    const pb = isReq ? flow.reqProtobuf : flow.resProtobuf

    const sub = (id, label) =>
      h(
        'button',
        {
          className: `a-net-studio-chip ${currentView === id ? 'a-net-studio-chip-active' : ''}`,
          onClick: () => setView(id),
        },
        label,
      )

    let contentEl = null
    if (currentView === 'headers') {
      contentEl = renderHeadersTable(headers)
    } else if (currentView === 'hex') {
      contentEl = h('pre', { className: 'a-net-studio-pre' }, hex || '(空 Body)')
    } else if (currentView === 'protobuf') {
      contentEl = h(
        'pre',
        { className: 'a-net-studio-pre' },
        pb ? JSON.stringify(pb, null, 2) : '未能按 Protobuf / gRPC 线格式解析当前正文',
      )
    } else {
      contentEl = h(
        'div',
        null,
        h('div', { className: 'a-net-studio-section-title' }, 'Headers'),
        renderHeadersTable(headers),
        h('div', { className: 'a-net-studio-section-title' }, `Body (${formatBytes(isReq ? flow.reqSize : flow.resSize)})`),
        h('pre', { className: 'a-net-studio-pre' }, text ? prettyMaybeJson(text) : hex || '(空正文)'),
      )
    }

    return h(
      'div',
      null,
      h(
        'div',
        { className: 'a-net-studio-subtabs' },
        sub('body', '综合视图'),
        sub('headers', `Headers (${Object.keys(headers || {}).length})`),
        sub('hex', 'Hex 十六进制'),
        pb ? sub('protobuf', 'Protobuf 解析') : null,
      ),
      contentEl,
    )
  }

  function renderAiInspector(flow) {
    const ai = flow.aiMeta
    if (!ai) {
      return h('div', { className: 'a-net-studio-empty' }, '该请求未检测到 LLM / SSE 流式响应元数据')
    }
    return h(
      'div',
      null,
      h(
        'div',
        { className: 'a-net-studio-metrics' },
        h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, '模型 / 协议'), h('div', { className: 'a-net-studio-metric-val', style: { fontSize: '13px' } }, `${ai.model || '-'} (${ai.provider})`)),
        h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, '首字延迟 TTFT'), h('div', { className: 'a-net-studio-metric-val' }, ai.ttftMs != null ? formatMs(ai.ttftMs) : '-')),
        h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, '总 Token'), h('div', { className: 'a-net-studio-metric-val' }, ai.usage ? `${ai.usage.totalTokens}` : '-')),
        h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, '生成速度'), h('div', { className: 'a-net-studio-metric-val' }, ai.tokensPerSec ? `${ai.tokensPerSec} tok/s` : `${ai.eventCount} chunks`)),
      ),
      ai.usage
        ? h(
            'div',
            { className: 'a-net-studio-banner a-net-studio-banner-ai' },
            `Token 拆解：Input ${ai.usage.inputTokens} · Output ${ai.usage.outputTokens} · Cached ${ai.usage.cachedTokens || 0}`,
          )
        : null,
      ai.reasoningText
        ? h(
            'div',
            null,
            h('div', { className: 'a-net-studio-section-title' }, '思考链 / Reasoning'),
            h('pre', { className: 'a-net-studio-pre' }, ai.reasoningText),
          )
        : null,
      ai.assistantText
        ? h(
            'div',
            null,
            h('div', { className: 'a-net-studio-section-title' }, '重组后模型输出'),
            h('pre', { className: 'a-net-studio-pre' }, ai.assistantText),
          )
        : null,
      ai.toolCalls && ai.toolCalls.length > 0
        ? h(
            'div',
            null,
            h('div', { className: 'a-net-studio-section-title' }, `Tool Calls (${ai.toolCalls.length})`),
            ...ai.toolCalls.map((tc) =>
              h(
                'div',
                { className: 'a-net-studio-frame' },
                h('div', { className: 'a-net-studio-frame-head' }, h('strong', null, tc.name || '(tool)'), tc.id || ''),
                h('pre', { className: 'a-net-studio-pre' }, prettyMaybeJson(tc.arguments || '')),
              ),
            ),
          )
        : null,
      ai.eventsPreview && ai.eventsPreview.length > 0
        ? h(
            'div',
            null,
            h('div', { className: 'a-net-studio-section-title' }, `SSE 事件时间线 (${ai.eventsPreview.length} / ${ai.eventCount})`),
            ...ai.eventsPreview.map((ev) =>
              h(
                'div',
                { className: 'a-net-studio-frame' },
                h('div', { className: 'a-net-studio-frame-head' }, `#${ev.index}`, h('strong', null, ev.event)),
                h('pre', { className: 'a-net-studio-pre' }, ev.data),
              ),
            ),
          )
        : null,
    )
  }

  function renderDetailPane() {
    const f = state.selectedFlow
    if (!f) {
      return h(
        'div',
        { className: 'a-net-studio-detail-pane' },
        h(
          'div',
          { className: 'a-net-studio-empty' },
          h('div', { className: 'a-net-studio-empty-icon' }, ico('search', 22)),
          h('div', { className: 'a-net-studio-empty-title' }, '请求详情与协议检查器'),
          h(
            'div',
            { className: 'a-net-studio-empty-desc' },
            '选中左侧任意抓包记录后，可在此查看完整 Headers、JSON/Hex/Protobuf 正文、LLM SSE 流重组、WebSocket 帧，并一键重放、Mock 或发给智能体排查。',
          ),
        ),
      )
    }

    const tabBtn = (id, label) =>
      h(
        'button',
        {
          className: `a-net-studio-tab ${state.detailTab === id ? 'a-net-studio-tab-active' : ''}`,
          onClick: () => {
            state.detailTab = id
            render()
          },
        },
        label,
      )

    let bodyEl = null
    if (state.detailTab === 'overview') {
      bodyEl = h(
        'div',
        null,
        f.errorText
          ? h(
              'div',
              { className: 'a-net-studio-banner a-net-studio-banner-err' },
              h('div', { style: { fontWeight: '700', marginBottom: '4px', color: 'var(--ns-danger)' } }, '错误 / 握手异常'),
              h('div', null, f.errorText),
              /TLS|CA|Pinning/i.test(f.errorText) && f.host
                ? h(
                    'button',
                    {
                      className: 'a-net-studio-btn',
                      style: { marginTop: '8px' },
                      onClick: () => quickAddDomainRule(f.host, 'decrypt_bypass'),
                    },
                    `一键将 ${f.host} 加入透传白名单（不再解密）`,
                  )
                : null,
            )
          : null,
        h(
          'div',
          { className: 'a-net-studio-metrics' },
          h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, '状态'), h('div', { className: `a-net-studio-metric-val ${statusClass(f.statusCode)}` }, f.statusCode ? `${f.statusCode}` : f.statusText || '-')),
          h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, '总耗时'), h('div', { className: 'a-net-studio-metric-val' }, formatMs(f.durationMs))),
          h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, 'TTFB'), h('div', { className: 'a-net-studio-metric-val' }, f.timings?.ttfbMs != null ? formatMs(f.timings.ttfbMs) : '-')),
          h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, '上行 / 下行'), h('div', { className: 'a-net-studio-metric-val', style: { fontSize: '13px' } }, `${formatBytes(f.reqSize)} / ${formatBytes(f.resSize)}`)),
        ),
        h('div', { className: 'a-net-studio-section-title' }, '连接与路由溯源'),
        h(
          'div',
          { className: 'a-net-studio-kv-grid' },
          h('div', { className: 'a-net-studio-kv-k' }, '流量 ID'),
          h('div', { className: 'a-net-studio-kv-v' }, `${f.id} (#${f.seq})`),
          h('div', { className: 'a-net-studio-kv-k' }, '来源设备'),
          h(
            'div',
            { className: 'a-net-studio-kv-v' },
            f.sourceKind === 'adb_device'
              ? `ADB 手机 · ${f.peerName || f.peerId}`
              : f.sourceKind === 'mesh_peer'
                ? `Mesh 设备 · ${f.peerName || f.peerId}`
                : f.sourceKind === 'composer'
                  ? 'Composer 重放/构造'
                  : `本机代理 (${f.clientAddr || '127.0.0.1'})`,
          ),
          h('div', { className: 'a-net-studio-kv-k' }, '协议 / MITM'),
          h('div', { className: 'a-net-studio-kv-v' }, `${f.protocol} · ${f.mitmMode}`),
          h('div', { className: 'a-net-studio-kv-k' }, '出站上游'),
          h('div', { className: 'a-net-studio-kv-v' }, f.upstreamMode || 'direct'),
          h('div', { className: 'a-net-studio-kv-k' }, '发起时间'),
          h('div', { className: 'a-net-studio-kv-v' }, formatTime(f.startedAt)),
          h('div', { className: 'a-net-studio-kv-k' }, '命中规则'),
          h('div', { className: 'a-net-studio-kv-v' }, (f.matchedRules || []).length > 0 ? f.matchedRules.map((r) => `${r.name}(${r.kind})`).join(', ') : '无'),
        ),
      )
    } else if (state.detailTab === 'req') {
      bodyEl = renderBodyInspector('req', f)
    } else if (state.detailTab === 'res') {
      bodyEl = renderBodyInspector('res', f)
    } else if (state.detailTab === 'ai') {
      bodyEl = renderAiInspector(f)
    } else if (state.detailTab === 'frames') {
      const frames = f.wsFrames || []
      bodyEl =
        frames.length === 0
          ? h('div', { className: 'a-net-studio-empty' }, '暂无 WebSocket / Raw TCP 帧记录')
          : h(
              'div',
              null,
              ...frames.map((fr, idx) =>
                h(
                  'div',
                  { className: 'a-net-studio-frame' },
                  h(
                    'div',
                    { className: 'a-net-studio-frame-head' },
                    `#${idx + 1}`,
                    h('strong', { style: { color: fr.dir === 'up' ? 'var(--ns-info)' : 'var(--ns-ok)' } }, fr.dir === 'up' ? '↑ UP' : '↓ DOWN'),
                    fr.kind,
                    formatBytes(fr.size),
                    formatTime(fr.time),
                  ),
                  h('pre', { className: 'a-net-studio-pre' }, fr.payload || ''),
                ),
              ),
            )
    } else if (state.detailTab === 'curl') {
      bodyEl = h(
        'div',
        null,
        h(
          'button',
          {
            className: 'a-net-studio-btn a-net-studio-btn-primary',
            style: { marginBottom: '10px' },
            onClick: () => copyText(f.curl || '', sdk, '已复制 cURL 命令'),
          },
          ico('copy', 13),
          '复制 cURL',
        ),
        h('pre', { className: 'a-net-studio-pre' }, f.curl || ''),
      )
    }

    return h(
      'div',
      { className: 'a-net-studio-detail-pane' },
      h(
        'div',
        { className: 'a-net-studio-detail-head' },
        h(
          'div',
          { className: 'a-net-studio-detail-url' },
          h('span', { className: `a-net-studio-method ${methodClass(f.method)}` }, f.method),
          h('span', null, f.url),
        ),
        h(
          'div',
          { className: 'a-net-studio-detail-actions' },
          h(
            'button',
            {
              className: 'a-net-studio-btn',
              onClick: async () => {
                try {
                  const res = await rpc('flows.replay', { id: f.id })
                  sdk.ui?.toast?.(`重放完成：HTTP ${res.flow?.statusCode || ''}`, 'success')
                  await refreshFlowListOnly()
                  if (res.flow?.id) await loadSelectedFlow(res.flow.id)
                } catch (err) {
                  sdk.ui?.toast?.(err?.message || '重放失败', 'error')
                }
              },
            },
            ico('refresh', 13),
            '重放',
          ),
          h(
            'button',
            {
              className: 'a-net-studio-btn',
              onClick: () => {
                state.composerDraft = {
                  method: f.method || 'GET',
                  url: f.url || '',
                  headersText: JSON.stringify(f.reqHeaders || {}, null, 2),
                  body: f.reqBodyText || '',
                }
                state.modal = 'composer'
                render()
              },
            },
            ico('edit', 13),
            '编辑重发',
          ),
          h(
            'button',
            {
              className: 'a-net-studio-btn',
              onClick: () => {
                state.ruleDraft = {
                  ...state.ruleDraft,
                  name: `Mock ${f.host}${f.path?.slice(0, 24) || ''}`,
                  kind: 'mock',
                  host: f.host || '',
                  pathContains: (f.path || '').split('?')[0],
                  statusCode: String(f.statusCode || 200),
                  body: prettyMaybeJson(f.resBodyText || '{"ok":true}'),
                }
                state.rulesTab = 'rules'
                state.modal = 'rules'
                render()
              },
            },
            ico('sliders', 13),
            '一键 Mock',
          ),
          f.host
            ? h(
                'button',
                {
                  className: 'a-net-studio-btn',
                  onClick: () =>
                    quickAddDomainRule(
                      f.host,
                      f.mitmMode === 'passthrough' ? 'decrypt_allow' : 'decrypt_bypass',
                    ),
                },
                ico(f.mitmMode === 'passthrough' ? 'unlock' : 'lock', 13),
                f.mitmMode === 'passthrough' ? '加入解密白名单' : '域名透传',
              )
            : null,
          h(
            'button',
            {
              className: 'a-net-studio-btn',
              onClick: async () => {
                const res = await rpc('flows.star', { id: f.id, starred: !f.starred })
                f.starred = res.starred
                const item = state.flows.find((x) => x.id === f.id)
                if (item) item.starred = res.starred
                render()
              },
            },
            ico('star', 13),
            f.starred ? '已标星' : '标星',
          ),
          sdk.chat?.insertContext
            ? h(
                'button',
                {
                  className: 'a-net-studio-btn a-net-studio-btn-ai',
                  onClick: () => {
                    sdk.chat.insertContext(buildAgentContextMarkdown(f))
                    sdk.ui?.toast?.('已将抓包详情注入智能体对话输入框', 'success')
                  },
                },
                ico('spark', 13),
                '发给智能体分析',
              )
            : null,
        ),
      ),
      h(
        'div',
        { className: 'a-net-studio-tabs' },
        tabBtn('overview', '概览'),
        tabBtn('req', '请求'),
        tabBtn('res', '响应'),
        tabBtn('ai', f.aiMeta?.isAi ? 'AI / SSE' : 'SSE'),
        tabBtn('frames', `WS / TCP (${(f.wsFrames || []).length})`),
        tabBtn('curl', 'cURL'),
      ),
      h('div', { className: 'a-net-studio-detail-body' }, bodyEl),
    )
  }

  // ── Modals (ADB Phone + Mesh + CA, Rules/Scripts, Composer, Breakpoint, Diff) ──

  function renderMobileAndCaModal() {
    const ca = state.caMeta
    const meshOn = Boolean(state.mesh.captureProxyPort)
    const qrNode = ca?.qrSvg ? parseSvgSafe(ca.qrSvg) : null

    const tabBtn = (id, label) =>
      h(
        'button',
        {
          className: `a-net-studio-tab ${state.mobileTab === id ? 'a-net-studio-tab-active' : ''}`,
          onClick: () => {
            state.mobileTab = id
            render()
          },
        },
        label,
      )

    let bodyContent = null
    if (state.mobileTab === 'adb') {
      const devices = state.adb.devices || []
      const mdns = (state.adb.mdns || []).filter((m) => !m.alreadyConnected)
      bodyContent = h(
        'div',
        { style: { display: 'flex', flexDirection: 'column', gap: '12px' } },
        h(
          'div',
          { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '10px' } },
          h(
            'div',
            { className: 'a-net-studio-flex-row', style: { justifyContent: 'space-between' } },
            h('strong', null, '已连接的 ADB Android 设备（支持 USB 与无线调试）'),
            h(
              'button',
              {
                className: 'a-net-studio-btn',
                onClick: async () => {
                  const res = await rpc('adb.devices')
                  state.adb = res.adb || state.adb
                  render()
                },
              },
              ico('refresh', 13),
              '刷新设备',
            ),
          ),
          !state.adb.available
            ? h('div', { style: { color: 'var(--ns-muted-fg)' } }, '当前主机未检测到 adb 命令，请安装 android-tools 或改用 Mesh / 手动代理模式。')
            : devices.length === 0
              ? h('div', { style: { color: 'var(--ns-muted-fg)' } }, '暂未发现已连接设备，可在下方输入无线调试地址连接，或插入 USB 开启调试。')
              : h(
                  'div',
                  { style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
                  ...devices.map((dev) => {
                    const busy = state.busyAdbSerial === dev.serial
                    const title = [dev.brand, dev.model].filter(Boolean).join(' ') || dev.serial
                    return h(
                      'div',
                      { className: 'a-net-studio-device-row' },
                      h(
                        'div',
                        null,
                        h(
                          'div',
                          { style: { fontWeight: '600', display: 'flex', alignItems: 'center', gap: '6px' } },
                          h('span', { className: `a-net-studio-dot ${dev.state === 'device' ? 'a-net-studio-dot-on' : ''}` }),
                          title,
                          dev.androidVersion ? h('span', { className: 'a-net-studio-pill', style: { height: '20px', fontSize: '10.5px' } }, `Android ${dev.androidVersion}`) : null,
                        ),
                        h(
                          'div',
                          { style: { fontSize: '11.5px', color: 'var(--ns-muted-fg)', fontFamily: 'var(--ns-mono)', marginTop: '2px' } },
                          `${dev.serial} · 状态: ${dev.state}${dev.httpProxy ? ` · 代理: ${dev.httpProxy}` : ''}`,
                        ),
                      ),
                      dev.state === 'device'
                        ? h(
                            'div',
                            { className: 'a-net-studio-flex-row' },
                            h(
                              'button',
                              {
                                className: 'a-net-studio-btn',
                                disabled: busy,
                                onClick: () => pushCaToAdbDevice(dev),
                              },
                              ico('shield', 13),
                              '推送 CA',
                            ),
                            h(
                              'button',
                              {
                                className: `a-net-studio-btn ${dev.capturing ? 'a-net-studio-btn-danger' : 'a-net-studio-btn-primary'}`,
                                disabled: busy,
                                onClick: () => toggleAdbCapture(dev),
                              },
                              dev.capturing ? '停止并还原代理' : '一键开启抓包',
                            ),
                          )
                        : h('span', { className: 'a-net-studio-pill' }, '请在手机确认调试授权'),
                    )
                  }),
                ),
        ),
        mdns.length > 0
          ? h(
              'div',
              { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
              h('strong', null, '局域网发现的无线调试设备 (mDNS)'),
              ...mdns.map((m) =>
                h(
                  'div',
                  { className: 'a-net-studio-device-row' },
                  h('div', { style: { fontFamily: 'var(--ns-mono)', fontSize: '12px' } }, `${m.address} (${m.serviceType})`),
                  h(
                    'button',
                    {
                      className: 'a-net-studio-btn',
                      onClick: async () => {
                        try {
                          const res = await rpc('adb.connect', { address: m.address })
                          state.adb = res.adb || state.adb
                          sdk.ui?.toast?.(res.message || '连接结果已更新', res.ok ? 'success' : 'warning')
                          render()
                        } catch (err) {
                          sdk.ui?.toast?.(err?.message || '连接失败', 'error')
                        }
                      },
                    },
                    '连接',
                  ),
                ),
              ),
            )
          : null,
        h(
          'div',
          { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
          h('strong', null, '手动连接无线调试地址'),
          h(
            'div',
            { className: 'a-net-studio-flex-row' },
            h('input', {
              className: 'a-net-studio-input',
              style: { flex: '1 1 240px' },
              placeholder: '输入手机无线调试 IP:端口',
              value: state.adbConnectInput,
              onInput: (e) => { state.adbConnectInput = e.target.value },
            }),
            h(
              'button',
              {
                className: 'a-net-studio-btn a-net-studio-btn-primary',
                onClick: async () => {
                  if (!state.adbConnectInput.trim()) return
                  try {
                    const res = await rpc('adb.connect', { address: state.adbConnectInput.trim() })
                    state.adb = res.adb || state.adb
                    sdk.ui?.toast?.(res.message || '已尝试连接', res.ok ? 'success' : 'warning')
                    render()
                  } catch (err) {
                    sdk.ui?.toast?.(err?.message || '连接失败', 'error')
                  }
                },
              },
              '连接 ADB',
            ),
          ),
        ),
      )
    } else if (state.mobileTab === 'mesh') {
      bodyContent = h(
        'div',
        { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '10px' } },
        h('strong', null, 'Astmora Mesh 跨公网透明手机抓包（不限同一 Wi-Fi）'),
        state.mesh.lastError
          ? h(
              'div',
              { className: 'a-net-studio-banner a-net-studio-banner-err', style: { marginBottom: 0 } },
              `Mesh 控制面提示：${state.mesh.lastError}（若当前运行的是旧版 astmora 服务二进制，更新重启后即可启用 Mesh 透明接管；此时可直接使用「ADB 手机」标签一键抓包。）`,
            )
          : null,
        h(
          'div',
          { className: 'a-net-studio-kv-grid', style: { marginBottom: '4px' } },
          h('div', { className: 'a-net-studio-kv-k' }, '本机 Mesh 节点'),
          h('div', { className: 'a-net-studio-kv-v' }, `${state.mesh.deviceName || '-'} (${state.mesh.meshReady ? '在线' : '未就绪'})`),
          h('div', { className: 'a-net-studio-kv-k' }, '出口宣告状态'),
          h('div', { className: 'a-net-studio-kv-v' }, state.mesh.advertiseExit ? '已开启' : '未开启'),
          h('div', { className: 'a-net-studio-kv-k' }, '抓包引流钩子'),
          h('div', { className: 'a-net-studio-kv-v' }, meshOn ? `已接管 → 127.0.0.1:${state.mesh.captureProxyPort}` : '未接管'),
        ),
        h(
          'div',
          { className: 'a-net-studio-flex-row' },
          h(
            'button',
            {
              className: `a-net-studio-btn ${meshOn ? 'a-net-studio-btn-danger' : 'a-net-studio-btn-primary'}`,
              onClick: async () => {
                const res = await rpc('mesh.sync', { enabled: !meshOn, autoAdvertiseExit: true })
                state.proxy = res.proxy
                state.mesh = res.mesh
                updateStatusBar()
                render()
              },
            },
            meshOn ? '停止接管 Mesh 手机流量' : '一键开启 Mesh 手机抓包',
          ),
          h(
            'button',
            {
              className: 'a-net-studio-btn',
              onClick: async () => {
                const res = await rpc('mesh.sync')
                state.mesh = res.mesh
                render()
              },
            },
            ico('refresh', 13),
            '刷新状态',
          ),
        ),
      )
    } else {
      bodyContent = h(
        'div',
        { style: { display: 'flex', flexDirection: 'column', gap: '12px' } },
        h(
          'div',
          { className: 'a-net-studio-card' },
          h('div', { style: { fontWeight: '700', marginBottom: '10px' } }, '本机调试 Root CA 证书（用于解密自己调试的 HTTPS 流量）'),
          h(
            'div',
            { className: 'a-net-studio-qr-box' },
            qrNode ? h('div', { className: 'a-net-studio-qr-svg' }, qrNode) : null,
            h(
              'div',
              { style: { flex: '1 1 260px', display: 'flex', flexDirection: 'column', gap: '9px' } },
              h('div', { style: { fontSize: '12px', color: 'var(--ns-muted-fg)' } }, '挂上抓包代理的手机可直接访问 http://net-studio.ca/ 下载，或在「ADB 手机」页一键推送至手机 /sdcard/Download/：'),
              h(
                'div',
                { className: 'a-net-studio-flex-row' },
                h('button', { className: 'a-net-studio-btn a-net-studio-btn-primary', onClick: () => downloadFromBackend('/ca/cert.crt', 'astmora-net-studio-ca.crt') }, ico('download', 13), '下载 .crt'),
                h('button', { className: 'a-net-studio-btn', onClick: () => downloadFromBackend('/ca/cert.pem', 'astmora-net-studio-ca.pem') }, ico('download', 13), '下载 .pem'),
                h(
                  'button',
                  {
                    className: 'a-net-studio-btn a-net-studio-btn-danger',
                    onClick: async () => {
                      const res = await rpc('ca.regenerate')
                      state.caMeta = res.ca
                      sdk.ui?.toast?.('已重新生成本机调试 CA，请重新安装信任', 'warning')
                      render()
                    },
                  },
                  '重置 CA',
                ),
              ),
              ca
                ? h('div', { style: { fontFamily: 'var(--ns-mono)', fontSize: '11px', color: 'var(--ns-muted-fg)', wordBreak: 'break-all' } }, `SHA-256: ${ca.sha256Fingerprint}`)
                : null,
              h(
                'div',
                { style: { fontSize: '11.5px', color: 'var(--ns-muted-fg)' } },
                '小米 / HyperOS 安装路径：设置 → 更多设置 → 系统安全 → 加密与凭据 → 安装证书 → CA 证书。',
              ),
            ),
          ),
        ),
        h(
          'div',
          { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
          h('strong', null, '代理监听、Pinning 自动透传与上游设置'),
          h(
            'div',
            { className: 'a-net-studio-flex-row' },
            h(
              'button',
              {
                className: `a-net-studio-btn ${state.settings.autoBypassPinning !== false ? 'a-net-studio-btn-ok' : ''}`,
                onClick: async () => {
                  const res = await rpc('settings.update', { autoBypassPinning: state.settings.autoBypassPinning === false })
                  state.settings = res.settings
                  render()
                },
              },
              state.settings.autoBypassPinning !== false ? 'Pinning 自动透传：开启' : 'Pinning 自动透传：关闭',
            ),
            (state.proxy.autoBypassHosts || []).length > 0
              ? h(
                  'button',
                  {
                    className: 'a-net-studio-btn',
                    onClick: async () => {
                      const res = await rpc('mitm.clearAutoBypass')
                      state.proxy = res.proxy
                      sdk.ui?.toast?.('已清空本次会话自动透传缓存', 'info')
                      render()
                    },
                  },
                  `清空自动透传缓存 (${state.proxy.autoBypassHosts.length})`,
                )
              : null,
          ),
          h(
            'div',
            { className: 'a-net-studio-flex-row' },
            h('span', { style: { fontSize: '12px', color: 'var(--ns-muted-fg)' } }, '监听地址：'),
            h(
              'select',
              {
                className: 'a-net-studio-select',
                value: state.settings.proxyBind,
                onChange: async (e) => {
                  const res = await rpc('settings.update', { proxyBind: e.target.value })
                  state.settings = res.settings
                  state.proxy = res.proxy
                  render()
                },
              },
              h('option', { value: '127.0.0.1', selected: state.settings.proxyBind === '127.0.0.1' }, '127.0.0.1（本机 + ADB + Mesh 安全推荐）'),
              h('option', { value: '0.0.0.0', selected: state.settings.proxyBind === '0.0.0.0' }, '0.0.0.0（允许局域网 Wi-Fi 手动代理）'),
            ),
            h('span', { style: { fontSize: '12px', color: 'var(--ns-muted-fg)' } }, '自定义上游：'),
            h('input', {
              className: 'a-net-studio-input',
              style: { flex: '1 1 180px' },
              placeholder: 'http://127.0.0.1:7890',
              value: state.settings.customUpstreamProxy || '',
              onChange: async (e) => {
                const res = await rpc('settings.update', { customUpstreamProxy: e.target.value })
                state.settings = res.settings
              },
            }),
          ),
        ),
      )
    }

    return h(
      'div',
      { className: 'a-net-studio-backdrop', onClick: () => { state.modal = null; render() } },
      h(
        'div',
        { className: 'a-net-studio-modal', onClick: (e) => e.stopPropagation() },
        h(
          'div',
          { className: 'a-net-studio-modal-head' },
          '手机抓包连接 & 调试 CA 证书',
          h('button', { className: 'a-net-studio-btn', onClick: () => { state.modal = null; render() } }, ico('close', 14)),
        ),
        h(
          'div',
          { className: 'a-net-studio-tabs' },
          tabBtn('adb', `ADB 手机 (${(state.adb.devices || []).length})`),
          tabBtn('mesh', 'Astmora Mesh 跨网'),
          tabBtn('ca', 'CA 证书与代理设置'),
        ),
        h('div', { className: 'a-net-studio-modal-body' }, bodyContent),
      ),
    )
  }

  function renderRulesAndScriptsModal() {
    const d = state.ruleDraft
    const s = state.scriptDraft
    return h(
      'div',
      { className: 'a-net-studio-backdrop', onClick: () => { state.modal = null; render() } },
      h(
        'div',
        { className: 'a-net-studio-modal', onClick: (e) => e.stopPropagation() },
        h(
          'div',
          { className: 'a-net-studio-modal-head' },
          '拦截规则（Mock / Rewrite / Map / 断点 / 解密）& JS 脚本',
          h('button', { className: 'a-net-studio-btn', onClick: () => { state.modal = null; render() } }, ico('close', 14)),
        ),
        h(
          'div',
          { className: 'a-net-studio-tabs' },
          h('button', { className: `a-net-studio-tab ${state.rulesTab === 'rules' ? 'a-net-studio-tab-active' : ''}`, onClick: () => { state.rulesTab = 'rules'; render() } }, `规则列表 (${state.rules.length})`),
          h('button', { className: `a-net-studio-tab ${state.rulesTab === 'scripts' ? 'a-net-studio-tab-active' : ''}`, onClick: () => { state.rulesTab = 'scripts'; render() } }, `JS 钩子脚本 (${state.scripts.length})`),
        ),
        h(
          'div',
          { className: 'a-net-studio-modal-body' },
          state.rulesTab === 'rules'
            ? h(
                'div',
                { style: { display: 'flex', flexDirection: 'column', gap: '12px' } },
                h(
                  'div',
                  { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
                  h('div', { style: { fontWeight: '700' } }, '新增规则'),
                  h(
                    'div',
                    { className: 'a-net-studio-flex-row' },
                    h('input', { className: 'a-net-studio-input', placeholder: '规则名称', style: { flex: '1 1 160px' }, value: d.name, onInput: (e) => { d.name = e.target.value } }),
                    h(
                      'select',
                      {
                        className: 'a-net-studio-select',
                        value: d.kind,
                        onChange: (e) => { d.kind = e.target.value; render() },
                      },
                      h('option', { value: 'mock', selected: d.kind === 'mock' }, 'Mock 本地返回'),
                      h('option', { value: 'rewrite', selected: d.kind === 'rewrite' }, 'Rewrite 改写 Header'),
                      h('option', { value: 'map_remote', selected: d.kind === 'map_remote' }, 'Map Remote 转发改向'),
                      h('option', { value: 'breakpoint', selected: d.kind === 'breakpoint' }, 'Breakpoint 实时断点'),
                      h('option', { value: 'decrypt_allow', selected: d.kind === 'decrypt_allow' }, 'HTTPS 解密白名单'),
                      h('option', { value: 'decrypt_bypass', selected: d.kind === 'decrypt_bypass' }, 'HTTPS 透传不解密'),
                    ),
                  ),
                  h(
                    'div',
                    { className: 'a-net-studio-flex-row' },
                    h('input', { className: 'a-net-studio-input', placeholder: '域名通配符，如 *.example.com', style: { flex: '1 1 180px' }, value: d.host, onInput: (e) => { d.host = e.target.value } }),
                    h('input', { className: 'a-net-studio-input', placeholder: '路径包含（可选），如 /api/v1/', style: { flex: '1 1 180px' }, value: d.pathContains, onInput: (e) => { d.pathContains = e.target.value } }),
                  ),
                  d.kind === 'mock'
                    ? h(
                        'div',
                        { style: { display: 'flex', flexDirection: 'column', gap: '6px' } },
                        h('input', { className: 'a-net-studio-input', placeholder: '状态码，如 200', value: d.statusCode, onInput: (e) => { d.statusCode = e.target.value } }),
                        h('textarea', { className: 'a-net-studio-textarea', rows: 4, value: d.body, onInput: (e) => { d.body = e.target.value } }),
                      )
                    : null,
                  d.kind === 'map_remote'
                    ? h('input', { className: 'a-net-studio-input', placeholder: '转发目标 URL，如 http://127.0.0.1:8080/api', value: d.targetUrl, onInput: (e) => { d.targetUrl = e.target.value } })
                    : null,
                  d.kind === 'rewrite'
                    ? h(
                        'div',
                        { className: 'a-net-studio-flex-row' },
                        h('input', { className: 'a-net-studio-input', placeholder: '注入请求 Header 名', value: d.setHeaderKey, onInput: (e) => { d.setHeaderKey = e.target.value } }),
                        h('input', { className: 'a-net-studio-input', placeholder: 'Header 值', style: { flex: '1 1 160px' }, value: d.setHeaderVal, onInput: (e) => { d.setHeaderVal = e.target.value } }),
                      )
                    : null,
                  d.kind === 'breakpoint'
                    ? h(
                        'select',
                        { className: 'a-net-studio-select', value: d.phase, onChange: (e) => { d.phase = e.target.value } },
                        h('option', { value: 'request', selected: d.phase === 'request' }, '请求发送前暂停'),
                        h('option', { value: 'response', selected: d.phase === 'response' }, '响应返回前暂停'),
                      )
                    : null,
                  h(
                    'button',
                    {
                      className: 'a-net-studio-btn a-net-studio-btn-primary',
                      style: { alignSelf: 'flex-start' },
                      onClick: async () => {
                        let action = {}
                        if (d.kind === 'mock') action = { statusCode: Number(d.statusCode) || 200, body: d.body }
                        else if (d.kind === 'map_remote') action = { targetUrl: d.targetUrl }
                        else if (d.kind === 'rewrite') action = { request: { setHeaders: d.setHeaderKey ? { [d.setHeaderKey]: d.setHeaderVal } : {} } }
                        else if (d.kind === 'breakpoint') action = { phase: d.phase }
                        else if (d.kind === 'decrypt_bypass') action = { passthrough: true }
                        else if (d.kind === 'decrypt_allow') action = { decrypt: true }
                        const res = await rpc('rules.upsert', {
                          name: d.name || `${d.kind} ${d.host || '*'}`,
                          kind: d.kind,
                          enabled: true,
                          match: { host: d.host || '*', pathContains: d.pathContains || '' },
                          action,
                        })
                        state.rules = res.items || []
                        d.name = ''
                        sdk.ui?.toast?.('规则已保存并实时生效', 'success')
                        render()
                      },
                    },
                    '保存规则',
                  ),
                ),
                ...state.rules.map((r) =>
                  h(
                    'div',
                    { className: 'a-net-studio-device-row' },
                    h(
                      'div',
                      null,
                      h(
                        'div',
                        { style: { fontWeight: '600', display: 'flex', alignItems: 'center', gap: '6px' } },
                        h('span', { className: `a-net-studio-dot ${r.enabled ? 'a-net-studio-dot-on' : ''}` }),
                        r.name,
                        h('span', { className: 'a-net-studio-pill', style: { height: '20px', fontSize: '10.5px' } }, r.kind),
                      ),
                      h('div', { style: { fontSize: '11px', color: 'var(--ns-muted-fg)', fontFamily: 'var(--ns-mono)', marginTop: '2px' } }, `${JSON.stringify(r.match)} · 命中 ${r.hitCount} 次`),
                    ),
                    h(
                      'div',
                      { className: 'a-net-studio-flex-row' },
                      h(
                        'button',
                        {
                          className: 'a-net-studio-btn',
                          onClick: async () => {
                            const res = await rpc('rules.upsert', { ...r, enabled: !r.enabled })
                            state.rules = res.items || []
                            render()
                          },
                        },
                        r.enabled ? '停用' : '启用',
                      ),
                      h(
                        'button',
                        {
                          className: 'a-net-studio-btn a-net-studio-btn-danger',
                          onClick: async () => {
                            const res = await rpc('rules.delete', { id: r.id })
                            state.rules = res.items || []
                            render()
                          },
                        },
                        '删除',
                      ),
                    ),
                  ),
                ),
              )
            : h(
                'div',
                { style: { display: 'flex', flexDirection: 'column', gap: '12px' } },
                h(
                  'div',
                  { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
                  h('div', { style: { fontWeight: '700' } }, '新增 JS 拦截脚本（Node.js 沙箱实时执行）'),
                  h(
                    'div',
                    { className: 'a-net-studio-flex-row' },
                    h('input', { className: 'a-net-studio-input', placeholder: '脚本名称', value: s.name, onInput: (e) => { s.name = e.target.value } }),
                    h('input', { className: 'a-net-studio-input', placeholder: '匹配域名，如 *.example.com', value: s.matchHost, onInput: (e) => { s.matchHost = e.target.value } }),
                  ),
                  h('textarea', { className: 'a-net-studio-textarea', rows: 7, value: s.code, onInput: (e) => { s.code = e.target.value } }),
                  h(
                    'button',
                    {
                      className: 'a-net-studio-btn a-net-studio-btn-primary',
                      style: { alignSelf: 'flex-start' },
                      onClick: async () => {
                        const res = await rpc('scripts.upsert', { name: s.name, matchHost: s.matchHost, code: s.code, enabled: true })
                        state.scripts = res.items || []
                        sdk.ui?.toast?.('JS 拦截脚本已保存并启用', 'success')
                        render()
                      },
                    },
                    '保存并启用脚本',
                  ),
                ),
                ...state.scripts.map((sc) =>
                  h(
                    'div',
                    { className: 'a-net-studio-device-row' },
                    h(
                      'div',
                      null,
                      h(
                        'div',
                        { style: { fontWeight: '600', display: 'flex', alignItems: 'center', gap: '6px' } },
                        h('span', { className: `a-net-studio-dot ${sc.enabled ? 'a-net-studio-dot-on' : ''}` }),
                        `${sc.name} (${sc.matchHost})`,
                      ),
                      h('div', { style: { fontSize: '11px', color: sc.lastError ? 'var(--ns-danger)' : 'var(--ns-muted-fg)', marginTop: '2px' } }, sc.lastError ? `最近错误：${sc.lastError}` : `执行 ${sc.hitCount} 次`),
                    ),
                    h(
                      'div',
                      { className: 'a-net-studio-flex-row' },
                      h('button', { className: 'a-net-studio-btn', onClick: async () => { const res = await rpc('scripts.upsert', { ...sc, enabled: !sc.enabled }); state.scripts = res.items || []; render() } }, sc.enabled ? '停用' : '启用'),
                      h('button', { className: 'a-net-studio-btn a-net-studio-btn-danger', onClick: async () => { const res = await rpc('scripts.delete', { id: sc.id }); state.scripts = res.items || []; render() } }, '删除'),
                    ),
                  ),
                ),
              ),
        ),
      ),
    )
  }

  function renderComposerModal() {
    const c = state.composerDraft
    return h(
      'div',
      { className: 'a-net-studio-backdrop', onClick: () => { state.modal = null; render() } },
      h(
        'div',
        { className: 'a-net-studio-modal', onClick: (e) => e.stopPropagation() },
        h(
          'div',
          { className: 'a-net-studio-modal-head' },
          'Composer 请求构造与重发',
          h('button', { className: 'a-net-studio-btn', onClick: () => { state.modal = null; render() } }, ico('close', 14)),
        ),
        h(
          'div',
          { className: 'a-net-studio-modal-body' },
          h(
            'div',
            { className: 'a-net-studio-flex-row' },
            h(
              'select',
              { className: 'a-net-studio-select', value: c.method, onChange: (e) => { c.method = e.target.value } },
              ...['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'].map((m) =>
                h('option', { value: m, selected: c.method === m }, m),
              ),
            ),
            h('input', {
              className: 'a-net-studio-input',
              style: { flex: '1 1 320px' },
              placeholder: 'https://api.example.com/v1/demo',
              value: c.url,
              onInput: (e) => { c.url = e.target.value },
            }),
          ),
          h('div', { className: 'a-net-studio-section-title' }, 'Headers (JSON)'),
          h('textarea', { className: 'a-net-studio-textarea', rows: 4, value: c.headersText, onInput: (e) => { c.headersText = e.target.value } }),
          h('div', { className: 'a-net-studio-section-title' }, 'Request Body'),
          h('textarea', { className: 'a-net-studio-textarea', rows: 6, value: c.body, onInput: (e) => { c.body = e.target.value } }),
        ),
        h(
          'div',
          { className: 'a-net-studio-modal-foot' },
          h('button', { className: 'a-net-studio-btn', onClick: () => { state.modal = null; render() } }, '取消'),
          h(
            'button',
            {
              className: 'a-net-studio-btn a-net-studio-btn-primary',
              onClick: async () => {
                try {
                  const headers = c.headersText.trim() ? JSON.parse(c.headersText) : {}
                  const res = await rpc('composer.send', { method: c.method, url: c.url, headers, body: c.body })
                  state.modal = null
                  sdk.ui?.toast?.(`发送完成：HTTP ${res.flow?.statusCode || ''}`, 'success')
                  await refreshFlowListOnly()
                  if (res.flow?.id) await loadSelectedFlow(res.flow.id)
                } catch (err) {
                  sdk.ui?.toast?.(`发送失败：${err?.message || err}`, 'error')
                }
              },
            },
            ico('send', 13),
            '发送请求',
          ),
        ),
      ),
    )
  }

  function renderBreakpointModal() {
    const bp = state.activeBp
    if (!bp) return null
    return h(
      'div',
      { className: 'a-net-studio-backdrop' },
      h(
        'div',
        { className: 'a-net-studio-modal' },
        h(
          'div',
          { className: 'a-net-studio-modal-head' },
          `断点已暂停 (${bp.phase === 'response' ? '响应阶段' : '请求阶段'})`,
          h('span', { className: 'a-net-studio-pill' }, bp.snapshot?.url || ''),
        ),
        h(
          'div',
          { className: 'a-net-studio-modal-body' },
          bp.phase === 'response'
            ? h('input', { className: 'a-net-studio-input', value: state.bpStatusText, onInput: (e) => { state.bpStatusText = e.target.value } })
            : null,
          h('div', { className: 'a-net-studio-section-title' }, 'Headers (可编辑 JSON)'),
          h('textarea', { className: 'a-net-studio-textarea', rows: 5, value: state.bpHeadersText, onInput: (e) => { state.bpHeadersText = e.target.value } }),
          h('div', { className: 'a-net-studio-section-title' }, 'Body (可编辑)'),
          h('textarea', { className: 'a-net-studio-textarea', rows: 7, value: state.bpBodyText, onInput: (e) => { state.bpBodyText = e.target.value } }),
        ),
        h(
          'div',
          { className: 'a-net-studio-modal-foot' },
          h(
            'button',
            {
              className: 'a-net-studio-btn a-net-studio-btn-danger',
              onClick: async () => {
                await rpc('breakpoints.resolve', { id: bp.id, action: 'abort' })
                state.activeBp = null
                state.modal = null
                render()
              },
            },
            '中止请求',
          ),
          h(
            'button',
            {
              className: 'a-net-studio-btn a-net-studio-btn-primary',
              onClick: async () => {
                let headers = undefined
                try {
                  headers = JSON.parse(state.bpHeadersText || '{}')
                } catch {
                  sdk.ui?.toast?.('Headers JSON 格式有误', 'error')
                  return
                }
                await rpc('breakpoints.resolve', {
                  id: bp.id,
                  action: 'resume',
                  patch: {
                    statusCode: bp.phase === 'response' ? Number(state.bpStatusText) || 200 : undefined,
                    headers,
                    body: state.bpBodyText,
                  },
                })
                state.activeBp = null
                state.modal = null
                render()
              },
            },
            '应用修改并放行',
          ),
        ),
      ),
    )
  }

  function renderDiffModal() {
    const d = state.diffResult
    if (!d) return null
    const renderDiffList = (title, items) =>
      h(
        'div',
        { className: 'a-net-studio-card' },
        h('div', { style: { fontWeight: '700', marginBottom: '6px' } }, `${title} (${items.length})`),
        items.length === 0
          ? h('div', { style: { color: 'var(--ns-muted-fg)', fontSize: '12px' } }, '完全一致（无业务语义差异）')
          : h(
              'div',
              { style: { display: 'flex', flexDirection: 'column', gap: '4px', fontFamily: 'var(--ns-mono)', fontSize: '11px' } },
              ...items.map((it) =>
                h(
                  'div',
                  { className: `a-net-studio-diff-${it.kind}` },
                  `${it.kind === 'added' ? '+' : it.kind === 'removed' ? '-' : '~'} ${it.path || it.header}: `,
                  it.before !== undefined ? `旧=${JSON.stringify(it.before)} ` : '',
                  it.after !== undefined ? `新=${JSON.stringify(it.after)}` : '',
                ),
              ),
            ),
      )

    return h(
      'div',
      { className: 'a-net-studio-backdrop', onClick: () => { state.modal = null; render() } },
      h(
        'div',
        { className: 'a-net-studio-modal', onClick: (e) => e.stopPropagation() },
        h(
          'div',
          { className: 'a-net-studio-modal-head' },
          `语义 Diff 对比 (#${d.left.seq} vs #${d.right.seq})`,
          h('button', { className: 'a-net-studio-btn', onClick: () => { state.modal = null; render() } }, ico('close', 14)),
        ),
        h(
          'div',
          { className: 'a-net-studio-modal-body' },
          h(
            'div',
            { className: 'a-net-studio-banner' },
            `状态：${d.left.statusCode} → ${d.right.statusCode} · 耗时变化：${d.summary.durationDeltaMs >= 0 ? '+' : ''}${d.summary.durationDeltaMs}ms · 自动隔离易变字段：${d.summary.ignoredVolatileCount} 项`,
          ),
          renderDiffList('响应体 JSON 差异', d.resBody.diffs),
          renderDiffList('请求体 JSON 差异', d.reqBody.diffs),
          renderDiffList('响应 Headers 差异', d.resHeaders.diffs),
          renderDiffList('请求 Headers 差异', d.reqHeaders.diffs),
        ),
      ),
    )
  }

  function render() {
    if (destroyed) return
    root.innerHTML = ''
    root.appendChild(renderTopBar())
    root.appendChild(renderFilterBar())
    root.appendChild(h('div', { className: 'a-net-studio-main' }, renderFlowList(), renderDetailPane()))
    if (state.modal === 'mobile') root.appendChild(renderMobileAndCaModal())
    else if (state.modal === 'rules') root.appendChild(renderRulesAndScriptsModal())
    else if (state.modal === 'composer') root.appendChild(renderComposerModal())
    else if (state.modal === 'breakpoint') {
      const m = renderBreakpointModal()
      if (m) root.appendChild(m)
    } else if (state.modal === 'diff') {
      const m = renderDiffModal()
      if (m) root.appendChild(m)
    }
  }

  const onKeyDown = (e) => {
    if (e.key === 'Escape' && state.modal && state.modal !== 'breakpoint') {
      state.modal = null
      render()
      return
    }
    if (state.modal || !state.flows.length) return
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      const tag = document.activeElement?.tagName
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return
      e.preventDefault()
      const idx = state.flows.findIndex((x) => x.id === state.selectedId)
      const nextIdx =
        e.key === 'ArrowDown'
          ? Math.min(state.flows.length - 1, idx < 0 ? 0 : idx + 1)
          : Math.max(0, idx < 0 ? 0 : idx - 1)
      const next = state.flows[nextIdx]
      if (next) loadSelectedFlow(next.id)
    }
  }
  window.addEventListener('keydown', onKeyDown)

  render()
  refreshStatusAndList()
  connectSse()
  pollTimer = setInterval(() => {
    if (!state.sseConnected && !destroyed) refreshFlowListOnly()
  }, 4000)

  return () => {
    destroyed = true
    window.removeEventListener('keydown', onKeyDown)
    if (sseAbort) sseAbort.abort()
    clearTimeout(searchTimer)
    clearInterval(pollTimer)
    sdk.ui?.clearStatusBar?.('net-studio-live')
  }
}
