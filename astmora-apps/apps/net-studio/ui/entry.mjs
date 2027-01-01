/**
 * Astmora Net Studio — Flagship Reqable-Inspired Native Zero-Iframe ESM Workbench (`ui/entry.mjs`)
 *
 * - 100% synced with Astmora Light & Dark theme tokens (`--astmora-bg`, `--astmora-fg`, etc.)
 * - Reqable-style 3-pane layout: Domain Tree & Noise Blocker | High-Clarity Flow List | Default Split Req/Res Inspector
 * - Default I/O view shows decoded Query/Form KV params + interactive collapsible JSON Tree with live search & click-to-copy
 * - Streamlined Topbar + Unified Mobile Capture Center (ADB / Mesh / Zero-Root Logcat / App Profiles) + Dedicated Settings/CA Modal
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
  settings: ['M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6Z', 'M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1Z'],
  sidebar: ['M3 3h18v18H3z', 'M9 3v18'],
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
  eyeOff: ['M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94', 'M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19', 'M1 1l22 22'],
  filter: ['M22 3H2l8 9.46V19l4 2v-8.54L22 3z'],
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

function loadPref(key, fallback) {
  try {
    const raw = window.localStorage?.getItem(`astmora_ns_${key}`)
    return raw ? JSON.parse(raw) : fallback
  } catch {
    return fallback
  }
}

function savePref(key, val) {
  try {
    window.localStorage?.setItem(`astmora_ns_${key}`, JSON.stringify(val))
  } catch {
    // ignore storage errors
  }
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

function formatDateTime(ms) {
  const d = new Date(ms)
  if (Number.isNaN(d.getTime())) return ''
  const pad = (n) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`
}

function decodeBase64UrlToUtf8(input) {
  let b64 = String(input || '').replace(/-/g, '+').replace(/_/g, '/')
  while (b64.length % 4 !== 0) b64 += '='
  const bin = atob(b64)
  const bytes = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i)
  return new TextDecoder('utf-8', { fatal: false }).decode(bytes)
}

function tryDecodeJwt(rawVal) {
  if (typeof rawVal !== 'string') return null
  const stripped = rawVal.trim().replace(/^Bearer\s+/i, '')
  const parts = stripped.split('.')
  if (parts.length < 2 || parts.length > 3) return null
  if (!parts[0] || !parts[1] || !/^[A-Za-z0-9_-]{8,}$/.test(parts[0]) || !/^[A-Za-z0-9_-]{4,}$/.test(parts[1])) {
    return null
  }
  try {
    const headerText = decodeBase64UrlToUtf8(parts[0])
    const header = JSON.parse(headerText)
    if (!header || typeof header !== 'object' || (!header.alg && !header.typ)) return null
    const payloadRaw = decodeBase64UrlToUtf8(parts[1])
    let payloadJson = null
    try {
      const p = JSON.parse(payloadRaw)
      if (p && typeof p === 'object') payloadJson = p
    } catch {
      // Some apps use plain-text custom JWT payloads (e.g. "17966_90014")
    }
    const expSec = payloadJson && typeof payloadJson.exp === 'number' ? payloadJson.exp : null
    const iatSec = payloadJson && typeof payloadJson.iat === 'number' ? payloadJson.iat : null
    const expired = expSec !== null ? expSec * 1000 < Date.now() : false
    return {
      kind: 'jwt',
      header,
      payloadJson,
      payloadText: payloadJson ? JSON.stringify(payloadJson, null, 2) : payloadRaw,
      expText: expSec !== null ? formatDateTime(expSec * 1000) : '',
      iatText: iatSec !== null ? formatDateTime(iatSec * 1000) : '',
      expired,
    }
  } catch {
    return null
  }
}

function tryDecodeTimestamp(rawVal) {
  const s = typeof rawVal === 'number' ? String(Math.trunc(rawVal)) : typeof rawVal === 'string' ? rawVal.trim() : ''
  if (/^\d{10}$/.test(s)) {
    const n = Number(s)
    if (n >= 1500000000 && n <= 2200000000) {
      return { kind: 'timestamp', unit: 's', text: formatDateTime(n * 1000) }
    }
  } else if (/^\d{13}$/.test(s)) {
    const n = Number(s)
    if (n >= 1500000000000 && n <= 2200000000000) {
      return { kind: 'timestamp', unit: 'ms', text: formatDateTime(n) }
    }
  }
  return null
}

function tryDecodeBase64(rawVal) {
  if (typeof rawVal !== 'string') return null
  const s = rawVal.trim()
  if (s.length < 12 || s.length > 4096 || s.includes('.') || /\s/.test(s)) return null
  if (!/^[A-Za-z0-9+/_-]+={0,2}$/.test(s)) return null
  if (!s.endsWith('=') && (s.length % 4 !== 0 || !/[0-9+/]/.test(s))) return null
  try {
    const decoded = decodeBase64UrlToUtf8(s)
    if (!decoded || decoded === s) return null
    let printable = 0
    for (let i = 0; i < decoded.length; i += 1) {
      const c = decoded.charCodeAt(i)
      if ((c >= 32 && c <= 126) || c === 9 || c === 10 || c === 13 || c >= 0x4e00) {
        printable += 1
      }
    }
    if (printable / decoded.length < 0.92) return null
    return { kind: 'base64', text: decoded }
  } catch {
    return null
  }
}

function detectSmartHint(rawVal) {
  return tryDecodeJwt(rawVal) || tryDecodeTimestamp(rawVal) || tryDecodeBase64(rawVal)
}

function renderSmartHintEl(rawVal, labelName, onInspect) {
  const hint = detectSmartHint(rawVal)
  if (!hint) return null
  if (hint.kind === 'timestamp') {
    return h('span', { className: 'a-net-studio-decode-tag', title: `Unix ${hint.unit === 'ms' ? '毫秒' : '秒'}时间戳` }, `🕒 ${hint.text}`)
  }
  if (hint.kind === 'jwt') {
    return h(
      'button',
      {
        className: `a-net-studio-decode-tag a-net-studio-decode-btn ${hint.expired ? 'a-net-studio-decode-exp' : ''}`,
        type: 'button',
        title: '点击查看解码后的 JWT Header / Payload',
        onClick: (e) => {
          e.stopPropagation()
          onInspect({ title: labelName ? `JWT 解码 · ${labelName}` : 'JWT 解码', ...hint })
        },
      },
      hint.expired ? 'JWT 已过期' : '解 JWT',
    )
  }
  if (hint.kind === 'base64') {
    return h(
      'button',
      {
        className: 'a-net-studio-decode-tag a-net-studio-decode-b64',
        type: 'button',
        title: `Base64 预览：${hint.text.slice(0, 80)}`,
        onClick: (e) => {
          e.stopPropagation()
          onInspect({ title: labelName ? `Base64 解码 · ${labelName}` : 'Base64 解码', ...hint })
        },
      },
      '解 B64',
    )
  }
  return null
}

function tryParseJson(text) {
  if (!text) return null
  const t = String(text).trim()
  if (!((t.startsWith('{') && t.endsWith('}')) || (t.startsWith('[') && t.endsWith(']')))) return null
  try {
    const parsed = JSON.parse(t)
    return parsed && typeof parsed === 'object' ? parsed : null
  } catch {
    return null
  }
}

function prettyMaybeJson(text) {
  if (!text) return ''
  const parsed = tryParseJson(text)
  return parsed ? JSON.stringify(parsed, null, 2) : String(text)
}

function parseQueryParams(rawUrl) {
  if (!rawUrl) return []
  try {
    const u = new URL(rawUrl)
    return Array.from(u.searchParams.entries())
  } catch {
    const idx = String(rawUrl).indexOf('?')
    if (idx < 0) return []
    try {
      return Array.from(new URLSearchParams(String(rawUrl).slice(idx + 1)).entries())
    } catch {
      return []
    }
  }
}

function countQueryParams(rawPathOrUrl) {
  const s = String(rawPathOrUrl || '')
  const idx = s.indexOf('?')
  if (idx < 0) return 0
  const qs = s.slice(idx + 1)
  if (!qs) return 0
  return qs.split('&').filter(Boolean).length
}

function parseFormBody(text, contentType = '') {
  const t = String(text || '').trim()
  if (!t) return []
  const ct = String(contentType || '').toLowerCase()
  const looksUrlEncoded = ct.includes('application/x-www-form-urlencoded') || (!t.startsWith('{') && !t.startsWith('[') && !t.startsWith('<') && /^[^=\s]+=[^&]*(&[^=\s]+=[^&]*)*$/.test(t))
  if (!looksUrlEncoded) return []
  try {
    return Array.from(new URLSearchParams(t).entries())
  } catch {
    return []
  }
}

function parseCookies(headers = {}, isReq = true) {
  const out = []
  if (!headers || typeof headers !== 'object') return out
  if (isReq) {
    const raw = headers.cookie || headers.Cookie || ''
    for (const seg of String(raw).split(';')) {
      const s = seg.trim()
      if (!s) continue
      const eq = s.indexOf('=')
      if (eq > 0) out.push([s.slice(0, eq).trim(), s.slice(eq + 1).trim()])
    }
  } else {
    const raw = headers['set-cookie'] || headers['Set-Cookie']
    const arr = Array.isArray(raw) ? raw : raw ? [String(raw)] : []
    for (const item of arr) {
      const first = String(item).split(';')[0] || ''
      const eq = first.indexOf('=')
      if (eq > 0) out.push([first.slice(0, eq).trim(), item])
    }
  }
  return out
}

function detectBadgeForFlow(f) {
  if (f.protocol === 'tcp') return { label: 'TCP', cls: '' }
  if (f.protocol === 'ws' || f.protocol === 'wss') return { label: 'WS', cls: 'a-net-studio-ctype-ws' }
  if (f.isAi) return { label: 'SSE', cls: 'a-net-studio-ctype-ws' }
  const ct = String(f.contentType || '').toLowerCase()
  if (ct.includes('json')) return { label: 'JSON', cls: 'a-net-studio-ctype-json' }
  if (ct.includes('image/')) return { label: 'IMG', cls: 'a-net-studio-ctype-img' }
  if (ct.includes('html')) return { label: 'HTML', cls: '' }
  if (ct.includes('javascript')) return { label: 'JS', cls: '' }
  if (ct.includes('protobuf') || ct.includes('grpc')) return { label: 'PB', cls: 'a-net-studio-ctype-ws' }
  if (ct.includes('event-stream')) return { label: 'SSE', cls: 'a-net-studio-ctype-ws' }
  return null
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

function sourceLabel(flow) {
  if (flow.sourceKind === 'mesh_peer') return `Mesh · ${flow.peerName || flow.peerId || '手机'}`
  if (flow.sourceKind === 'adb_device') return `ADB · ${flow.peerName || flow.peerId || '手机'}`
  if (flow.sourceKind === 'adb_logcat') return `Logcat · ${flow.peerName || '无Root'}`
  if (flow.sourceKind === 'app_sdk') return `SDK · ${flow.peerName || 'App'}`
  if (flow.sourceKind === 'composer') return 'Composer'
  return '本机代理'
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
    `- **来源**: ${sourceLabel(flow)} · 协议: ${flow.protocol} · MITM: ${flow.mitmMode}`,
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

function jsonContainsQuery(val, qLower, depth = 0) {
  if (!qLower || depth > 8) return false
  if (val === null || val === undefined) return 'null'.includes(qLower)
  if (typeof val !== 'object') return String(val).toLowerCase().includes(qLower)
  if (Array.isArray(val)) {
    for (let i = 0; i < Math.min(val.length, 200); i += 1) {
      if (jsonContainsQuery(val[i], qLower, depth + 1)) return true
    }
    return false
  }
  for (const [k, v] of Object.entries(val)) {
    if (k.toLowerCase().includes(qLower) || jsonContainsQuery(v, qLower, depth + 1)) return true
  }
  return false
}

function renderJsonTree(rootVal, { searchQuery = '', collapsedSet, onToggle, onInspect, sdk, maxNodes = 900 }) {
  const qLower = String(searchQuery || '').trim().toLowerCase()
  let renderedNodes = 0
  let truncated = false

  function buildNode(keyLabel, val, pathKey, depth) {
    if (renderedNodes >= maxNodes) {
      truncated = true
      return null
    }
    renderedNodes += 1

    const keyMatch = Boolean(qLower && keyLabel !== null && String(keyLabel).toLowerCase().includes(qLower))
    const isObj = val !== null && typeof val === 'object'

    if (!isObj) {
      let valCls = 'a-net-studio-j-null'
      let displayVal = 'null'
      if (typeof val === 'string') {
        valCls = 'a-net-studio-j-str'
        displayVal = `"${val}"`
      } else if (typeof val === 'number') {
        valCls = 'a-net-studio-j-num'
        displayVal = String(val)
      } else if (typeof val === 'boolean') {
        valCls = 'a-net-studio-j-bool'
        displayVal = String(val)
      }
      const valMatch = Boolean(qLower && String(val).toLowerCase().includes(qLower))
      const rawCopy = typeof val === 'string' ? val : JSON.stringify(val)
      const hintEl = onInspect ? renderSmartHintEl(val, keyLabel, onInspect) : null
      return h(
        'div',
        { className: `a-net-studio-j-line ${keyMatch || valMatch ? 'a-net-studio-j-match' : ''}` },
        h('span', { className: 'a-net-studio-j-toggle' }, ''),
        keyLabel !== null ? h('span', { className: 'a-net-studio-j-key' }, `${keyLabel}:`) : null,
        h('span', { className: valCls }, displayVal),
        hintEl,
        h(
          'button',
          {
            className: 'a-net-studio-j-copy',
            title: '复制该字段值',
            onClick: (e) => {
              e.stopPropagation()
              copyText(rawCopy, sdk, keyLabel !== null ? `已复制 ${keyLabel}` : '已复制字段值')
            },
          },
          '复制',
        ),
      )
    }

    const isArr = Array.isArray(val)
    const entries = isArr ? val.map((v, i) => [String(i), v]) : Object.entries(val)
    const hasMatchInside = qLower ? jsonContainsQuery(val, qLower) : false
    const defaultCollapsed = depth >= 3 && entries.length > 4
    const isCollapsed = qLower && hasMatchInside
      ? false
      : collapsedSet.has(pathKey)
        ? !defaultCollapsed
        : defaultCollapsed

    const openBrace = isArr ? '[' : '{'
    const closeBrace = isArr ? ']' : '}'
    const preview = entries.length === 0 ? `${openBrace}${closeBrace}` : `${openBrace} ${entries.length} 项 ${closeBrace}`

    return h(
      'div',
      { className: 'a-net-studio-j-node' },
      h(
        'div',
        {
          className: `a-net-studio-j-line ${keyMatch ? 'a-net-studio-j-match' : ''}`,
          style: { cursor: entries.length > 0 ? 'pointer' : 'default' },
          onClick: () => {
            if (entries.length > 0) onToggle(pathKey)
          },
        },
        h('button', { className: 'a-net-studio-j-toggle', type: 'button' }, entries.length === 0 ? '' : isCollapsed ? '▸' : '▾'),
        keyLabel !== null ? h('span', { className: 'a-net-studio-j-key' }, `${keyLabel}:`) : null,
        h('span', { className: 'a-net-studio-j-brace' }, isCollapsed || entries.length === 0 ? preview : openBrace),
        h(
          'button',
          {
            className: 'a-net-studio-j-copy',
            title: '复制此 JSON 节点',
            onClick: (e) => {
              e.stopPropagation()
              copyText(JSON.stringify(val, null, 2), sdk, '已复制 JSON 节点')
            },
          },
          '复制',
        ),
      ),
      !isCollapsed && entries.length > 0
        ? h(
            'div',
            { className: 'a-net-studio-j-children' },
            ...entries.map(([k, v]) => buildNode(isArr ? `[${k}]` : k, v, `${pathKey}.${k}`, depth + 1)),
          )
        : null,
      !isCollapsed && entries.length > 0
        ? h('div', { className: 'a-net-studio-j-line' }, h('span', { className: 'a-net-studio-j-toggle' }, ''), h('span', { className: 'a-net-studio-j-brace' }, closeBrace))
        : null,
    )
  }

  const tree = buildNode(null, rootVal, '$', 0)
  return h(
    'div',
    { className: 'a-net-studio-json-tree' },
    tree,
    truncated
      ? h('div', { style: { marginTop: '8px', fontSize: '11px', color: 'var(--ns-warn)' } }, 'JSON 节点较多，已截断树形渲染；请切至「源码」查看完整内容或使用搜索过滤。')
      : null,
  )
}

export function mount(container, sdk) {
  const cachedSnap = loadPref('view_cache_v1', null)
  const hasCachedFlows = Array.isArray(cachedSnap?.flows) && cachedSnap.flows.length > 0

  const state = {
    loading: !hasCachedFlows,
    syncing: true,
    proxy: cachedSnap?.proxy || { running: false, bindHost: '127.0.0.1', port: 18888, activeConnections: 0, pendingBreakpoints: [], autoBypassHosts: [] },
    mesh: cachedSnap?.mesh || { connected: false, meshReady: false, deviceName: '', meshIp: null, advertiseExit: false, captureProxyPort: null, exitProxyActive: false, exitProxyAddr: null, peers: [], lastError: '' },
    adb: cachedSnap?.adb || { available: false, devices: [], mdns: [], active: [], logcatActive: [] },
    settings: cachedSnap?.settings || { mitmMode: 'all_except_bypass', upstreamMode: 'direct', customUpstreamProxy: '', proxyPort: 18888, proxyBind: '127.0.0.1' },
    stats: cachedSnap?.stats || { total: 0, apiTotal: 0, tcpTotal: 0, meshTotal: 0, adbTotal: 0, sdkTotal: 0, localTotal: 0, errorTotal: 0, aiTotal: 0, activePeers: [], topHosts: [] },
    flows: hasCachedFlows ? cachedSnap.flows : [],
    totalFlows: cachedSnap?.totalFlows || (hasCachedFlows ? cachedSnap.flows.length : 0),
    selectedId: null,
    selectedFlow: null,
    checkedIds: new Set(),

    // Reqable-style layout & inspector preferences
    sidebarOpen: loadPref('sidebar_open', true),
    splitRatio: Number(loadPref('split_ratio', 42)) || 42,
    hiddenHosts: loadPref('hidden_hosts', []),
    pinnedHosts: loadPref('pinned_hosts', []),
    detailTab: 'io', // 'io' (default Req/Res split) | 'req' | 'res' | 'overview' | 'ai' | 'frames' | 'curl'
    ioReqSub: 'params', // 'params' | 'headers' | 'cookies' | 'raw'
    ioResSub: 'body', // 'body' | 'headers' | 'cookies' | 'hex' | 'protobuf'
    resJsonAsRaw: false,
    resSearch: '',
    codeLang: 'curl', // 'curl' | 'fetch' | 'python' | 'kotlin'
    decodedInspect: null, // { title, kind, ... }
    repeatDraft: { id: '', url: '', method: 'GET', count: '5', intervalMs: '150', concurrency: '1', running: false, result: null },
    phoneMeshBySerial: {}, // serial -> phoneMesh status
    jsonCollapsed: new Set(),
    reqView: 'body',
    resView: 'body',

    filter: {
      q: '',
      sourceKind: 'all',
      peerId: '',
      exactHost: '',
      protocol: 'all',
      statusClass: 'all',
      mitmMode: 'all',
      contentTypeKind: 'all',
      hideRawTcp: true,
      starred: false,
    },

    rules: [],
    scripts: [],
    appProfiles: Array.isArray(cachedSnap?.appProfiles) ? cachedSnap.appProfiles : [],
    moduleArtifacts: [],
    selectedModeBySerial: {}, // serial -> 'logcat' | 'transparent' | 'proxy' | 'profile:<id>'
    expandedEnvBySerial: {}, // serial -> boolean
    profileDraft: {
      id: '',
      name: '',
      packageName: '',
      mode: 'logcat',
      logcatTags: 'okhttp, OkHttp, okhttp.OkHttpClient',
      ports: '80, 443, 8080',
      autoUnpin: false,
      showAdvanced: false,
      reqRegex: '',
      resRegex: '',
      errRegex: '',
      resBodyPrefix: '',
      notes: '',
    },
    caMeta: null,
    modal: null, // null | 'mobile' | 'settings' | 'rules' | 'composer' | 'breakpoint' | 'diff'
    mobileTab: 'adb', // 'adb' | 'mesh' | 'noroot'
    sdkMeta: null,
    apkPatchStatus: null,
    apkPatchBusy: false,
    apkPatchResult: null,
    apkPatchDraft: {
      sourceMode: 'adb_pull', // 'adb_pull' | 'local_file'
      apkPath: '',
      serial: '',
      packageName: '',
      embedCa: true,
      allowCleartext: true,
      makeDebuggable: false,
      install: true,
      reinstallClean: false,
    },
    adbConnectInput: '',
    unpinInputBySerial: {},
    transparentPkgBySerial: {},
    rulesTab: 'rules',
    composerDraft: { method: 'GET', url: 'https://httpbin.org/get', headersText: '{\n  "accept": "application/json"\n}', body: '' },
    ruleDraft: { name: '', kind: 'mock', host: '', pathContains: '', statusCode: '200', body: '{\n  "ok": true\n}', targetUrl: '', phase: 'request', setHeaderKey: '', setHeaderVal: '' },
    scriptDraft: { name: '请求改写脚本', matchHost: '*', code: 'function onRequest(ctx) {\n  // ctx.headers["x-debug"] = "1";\n}\n\nfunction onResponse(ctx) {\n  // ctx.headers["x-net-studio"] = "1";\n}' },
    diffResult: null,
    activeBp: null,
    bpHeadersText: '',
    bpBodyText: '',
    bpStatusText: '',
    ctxMenu: null, // { x, y, flow }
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

  function buildFlowFilterParams() {
    const fl = state.filter
    const out = { limit: 180 }
    if (fl.q) out.q = fl.q
    if (fl.sourceKind && fl.sourceKind !== 'all') out.sourceKind = fl.sourceKind
    if (fl.peerId) out.peerId = fl.peerId
    if (fl.exactHost) out.exactHost = fl.exactHost
    if (fl.protocol && fl.protocol !== 'all') out.protocol = fl.protocol
    if (fl.statusClass && fl.statusClass !== 'all') out.statusClass = fl.statusClass
    if (fl.mitmMode && fl.mitmMode !== 'all') out.mitmMode = fl.mitmMode
    if (fl.contentTypeKind && fl.contentTypeKind !== 'all') out.contentTypeKind = fl.contentTypeKind
    if (fl.hideRawTcp && fl.protocol !== 'tcp') out.hideRawTcp = true
    if (fl.starred) out.starred = true
    if (state.hiddenHosts.length > 0 && !fl.exactHost) out.excludeHosts = state.hiddenHosts
    return out
  }

  function toggleHideHost(host) {
    const hName = String(host || '').trim()
    if (!hName) return
    if (state.hiddenHosts.includes(hName)) {
      state.hiddenHosts = state.hiddenHosts.filter((x) => x !== hName)
      sdk.ui?.toast?.(`已恢复显示域名：${hName}`, 'info')
    } else {
      state.hiddenHosts = [...state.hiddenHosts, hName].slice(-60)
      if (state.filter.exactHost === hName) state.filter.exactHost = ''
      sdk.ui?.toast?.(`已隐藏噪声域名：${hName}`, 'info')
    }
    savePref('hidden_hosts', state.hiddenHosts)
    refreshFlowListOnly()
  }

  function togglePinHost(host) {
    const hName = String(host || '').trim()
    if (!hName) return
    if (state.pinnedHosts.includes(hName)) {
      state.pinnedHosts = state.pinnedHosts.filter((x) => x !== hName)
    } else {
      state.pinnedHosts = [hName, ...state.pinnedHosts].slice(0, 30)
    }
    savePref('pinned_hosts', state.pinnedHosts)
    render()
  }

  function resetAllFilters() {
    state.filter = {
      q: '',
      sourceKind: 'all',
      peerId: '',
      exactHost: '',
      protocol: 'all',
      statusClass: 'all',
      mitmMode: 'all',
      contentTypeKind: 'all',
      hideRawTcp: false,
      starred: false,
    }
    refreshFlowListOnly()
  }

  function updateStatusBar() {
    if (!sdk.ui?.setStatusBar) return
    const meshOn = Boolean(state.mesh.captureProxyPort)
    const adbCount = (state.adb.active || []).length + (state.adb.logcatActive || []).length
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

  function persistViewCache() {
    savePref('view_cache_v1', {
      savedAt: Date.now(),
      proxy: state.proxy,
      mesh: state.mesh,
      adb: {
        available: state.adb.available,
        active: state.adb.active || [],
        logcatActive: state.adb.logcatActive || [],
        devices: (state.adb.devices || []).map((d) => ({
          serial: d.serial,
          state: d.state,
          brand: d.brand,
          model: d.model,
          androidVersion: d.androidVersion,
          rootAvailable: d.rootAvailable,
          capturing: d.capturing,
          captureMode: d.captureMode,
          logcatCapturing: d.logcatCapturing,
          logcatCapturedCount: d.logcatCapturedCount,
          caTrust: d.caTrust,
          unpin: d.unpin,
        })),
      },
      settings: state.settings,
      stats: state.stats,
      appProfiles: state.appProfiles,
      flows: (state.flows || []).slice(0, 80),
      totalFlows: state.totalFlows,
    })
  }

  async function refreshStatusAndList() {
    state.syncing = true
    // Stage 1 (Fast ~15ms): Load SQLite flows, stats, rules, scripts & profiles immediately without waiting for ADB probe!
    const fastPromise = Promise.all([
      rpc('flows.list', buildFlowFilterParams()),
      rpc('rules.list').catch(() => ({ items: state.rules })),
      rpc('scripts.list').catch(() => ({ items: state.scripts })),
      rpc('profiles.list').catch(() => ({ items: state.appProfiles })),
    ])
      .then(async ([listRes, rulesRes, scriptsRes, profRes]) => {
        if (destroyed) return
        state.flows = listRes.items || []
        state.totalFlows = listRes.total || state.flows.length
        if (listRes.stats) state.stats = listRes.stats
        state.rules = rulesRes.items || []
        state.scripts = scriptsRes.items || []
        if (Array.isArray(profRes.items)) state.appProfiles = profRes.items
        state.loading = false
        if (state.selectedId && state.flows.some((f) => f.id === state.selectedId)) {
          await loadSelectedFlow(state.selectedId, true)
        }
        persistViewCache()
        updateStatusBar()
        render()
      })
      .catch((err) => {
        if (destroyed) return
        state.loading = false
        sdk.ui?.toast?.(`加载抓包列表失败：${err?.message || err}`, 'error')
        render()
      })

    // Stage 2 (Background ~300-800ms): Probe live proxy, Mesh & ADB status independently
    const statusPromise = rpc('status')
      .then((st) => {
        if (destroyed) return
        state.proxy = st.proxy || state.proxy
        state.mesh = st.mesh || state.mesh
        state.adb = st.adb || state.adb
        state.settings = st.settings || state.settings
        if (Array.isArray(st.appProfiles)) state.appProfiles = st.appProfiles
        if (st.stats) state.stats = st.stats
        state.syncing = false
        persistViewCache()
        updateStatusBar()
        render()
      })
      .catch(() => {
        if (destroyed) return
        state.syncing = false
        render()
      })

    await Promise.allSettled([fastPromise, statusPromise])
  }

  async function refreshFlowListOnly() {
    state.syncing = true
    try {
      const listRes = await rpc('flows.list', buildFlowFilterParams())
      if (destroyed) return
      state.flows = listRes.items || []
      state.totalFlows = listRes.total || state.flows.length
      if (listRes.stats) state.stats = listRes.stats
      state.loading = false
      state.syncing = false
      persistViewCache()
      updateStatusBar()
      render()
    } catch {
      state.syncing = false
      // ignore transient errors
    }
  }

  async function loadSelectedFlow(id, silent = false) {
    const changed = state.selectedId !== id
    state.selectedId = id
    if (changed) {
      state.resSearch = ''
      state.jsonCollapsed = new Set()
    }
    try {
      const res = await rpc('flows.get', { id })
      if (destroyed || state.selectedId !== id) return
      state.selectedFlow = res.flow
      if (!silent) render()
    } catch (err) {
      if (!silent) sdk.ui?.toast?.(err?.message || '读取流量详情失败', 'error')
    }
  }

  function flowMatchesCurrentFilter(f) {
    const fl = state.filter
    if (fl.q) return false
    if (fl.exactHost && f.host !== fl.exactHost) return false
    if (!fl.exactHost && state.hiddenHosts.includes(f.host)) return false
    if (fl.hideRawTcp && fl.protocol !== 'tcp' && f.protocol === 'tcp') return false
    if (fl.sourceKind !== 'all') {
      if (fl.sourceKind === 'noroot') {
        if (f.sourceKind !== 'adb_logcat' && f.sourceKind !== 'app_sdk') return false
      } else if (fl.sourceKind === 'mobile') {
        if (!['mesh_peer', 'adb_device', 'adb_logcat', 'app_sdk'].includes(f.sourceKind)) return false
      } else if (f.sourceKind !== fl.sourceKind) {
        return false
      }
    }
    if (fl.peerId && f.peerId !== fl.peerId) return false
    if (fl.starred && !f.starred) return false
    if (fl.mitmMode !== 'all' && f.mitmMode !== fl.mitmMode) return false
    if (fl.contentTypeKind === 'json' && !String(f.contentType || '').toLowerCase().includes('json')) return false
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
    const isNew = idx < 0
    if (isNew) {
      state.stats.total = (state.stats.total || 0) + 1
      if (summary.protocol === 'tcp') state.stats.tcpTotal = (state.stats.tcpTotal || 0) + 1
      else state.stats.apiTotal = (state.stats.apiTotal || 0) + 1
      if (summary.sourceKind === 'mesh_peer') state.stats.meshTotal = (state.stats.meshTotal || 0) + 1
      else if (summary.sourceKind === 'adb_device') state.stats.adbTotal = (state.stats.adbTotal || 0) + 1
      else if (summary.sourceKind === 'adb_logcat' || summary.sourceKind === 'app_sdk') state.stats.sdkTotal = (state.stats.sdkTotal || 0) + 1
      else if (summary.sourceKind === 'local_proxy') state.stats.localTotal = (state.stats.localTotal || 0) + 1
      if (summary.host) {
        const list = state.stats.topHosts || []
        const existingHost = list.find((x) => x.host === summary.host)
        if (existingHost) {
          existingHost.count += 1
          if (summary.protocol !== 'tcp') existingHost.httpCount = (existingHost.httpCount || 0) + 1
        } else {
          list.push({ host: summary.host, count: 1, httpCount: summary.protocol !== 'tcp' ? 1 : 0, avgMs: summary.durationMs || 0 })
        }
      }
    }
    if (flowMatchesCurrentFilter(summary)) {
      if (idx >= 0) {
        state.flows[idx] = { ...state.flows[idx], ...summary }
      } else {
        state.flows.unshift(summary)
        if (state.flows.length > 260) state.flows.length = 260
      }
    } else if (idx >= 0) {
      state.flows.splice(idx, 1)
    }
    if (state.selectedId === summary.id) {
      loadSelectedFlow(summary.id, false)
    }
    updateStatusBar()
    // Avoid disrupting typing inside an open modal when background traffic streams in
    const active = document.activeElement
    const typingInModal =
      state.modal && active && root.contains(active) && (active.tagName === 'INPUT' || active.tagName === 'TEXTAREA')
    if (!typingInModal) {
      render()
    }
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
          } else if (evType === 'profiles_updated') {
            if (Array.isArray(payload?.items)) {
              state.appProfiles = payload.items
              render()
            }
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

  async function refreshPhoneMeshStatuses() {
    const rootDevs = (state.adb.devices || []).filter((d) => d.state === 'device' && d.rootAvailable)
    await Promise.all(
      rootDevs.map(async (dev) => {
        try {
          const res = await rpc('adb.meshStatus', { serial: dev.serial })
          if (res.phoneMesh) state.phoneMeshBySerial[dev.serial] = res.phoneMesh
        } catch {
          // ignore transient status errors
        }
      }),
    )
    if (!destroyed) render()
  }

  async function rescueAdbPhoneNetwork(device) {
    state.busyAdbSerial = device.serial
    render()
    try {
      const res = await rpc('adb.rescueNetwork', { serial: device.serial })
      if (res.adb) state.adb = res.adb
      sdk.ui?.toast?.(res.hint || '手机网络已恢复正常', 'success')
      updateStatusBar()
    } catch (err) {
      sdk.ui?.toast?.(`网络急救失败：${err?.message || err}`, 'error')
    } finally {
      state.busyAdbSerial = null
      render()
    }
  }

  async function togglePhoneMeshCapture(device, action) {
    state.busyAdbSerial = device.serial
    render()
    try {
      const res = await rpc('adb.configureMeshCapture', { serial: device.serial, action })
      if (res.phoneMesh) state.phoneMeshBySerial[device.serial] = res.phoneMesh
      if (res.mesh) state.mesh = res.mesh
      if (res.proxy) state.proxy = res.proxy
      sdk.ui?.toast?.(res.hint || 'Mesh 出口已更新', 'success')
      updateStatusBar()
    } catch (err) {
      sdk.ui?.toast?.(`切换手机 Mesh 出口失败：${err?.message || err}`, 'error')
    } finally {
      state.busyAdbSerial = null
      render()
    }
  }

  async function openMobileModal(tab = 'adb') {
    state.mobileTab = tab
    state.modal = 'mobile'
    render()
    try {
      const [meshRes, adbRes, sdkRes, profRes, modRes, apkRes] = await Promise.all([
        rpc('mesh.sync'),
        rpc('adb.devices').catch(() => ({ adb: state.adb })),
        rpc('sdk.snippet').catch(() => null),
        rpc('profiles.list').catch(() => null),
        rpc('modules.list').catch(() => null),
        rpc('apk.status').catch(() => null),
      ])
      if (destroyed) return
      state.mesh = meshRes.mesh || state.mesh
      state.proxy = meshRes.proxy || state.proxy
      if (adbRes.adb) state.adb = adbRes.adb
      if (sdkRes) state.sdkMeta = sdkRes
      if (profRes && Array.isArray(profRes.items)) state.appProfiles = profRes.items
      if (modRes && Array.isArray(modRes.items)) state.moduleArtifacts = modRes.items
      if (apkRes && apkRes.apk) state.apkPatchStatus = apkRes.apk
      const firstOnline = (state.adb.devices || []).find((d) => d.state === 'device')
      if (firstOnline && !state.apkPatchDraft.serial) {
        state.apkPatchDraft.serial = firstOnline.serial
      }
      updateStatusBar()
      render()
      if (state.mobileTab === 'mesh') {
        refreshPhoneMeshStatuses()
      }
    } catch (err) {
      sdk.ui?.toast?.(err?.message || '读取手机状态失败', 'error')
    }
  }

  async function openSettingsModal() {
    state.modal = 'settings'
    render()
    try {
      const [caRes, modRes, adbRes] = await Promise.all([
        rpc('ca.info'),
        rpc('modules.list').catch(() => null),
        rpc('adb.devices').catch(() => ({ adb: state.adb })),
      ])
      if (destroyed) return
      state.caMeta = caRes.ca
      if (modRes && Array.isArray(modRes.items)) state.moduleArtifacts = modRes.items
      if (adbRes.adb) state.adb = adbRes.adb
      render()
    } catch (err) {
      sdk.ui?.toast?.(err?.message || '读取设置与证书状态失败', 'error')
    }
  }

  async function toggleAdbCapture(device, mode = 'proxy') {
    state.busyAdbSerial = device.serial
    render()
    try {
      const targetPkg = mode === 'transparent' ? (state.transparentPkgBySerial[device.serial] || '').trim() : ''
      const res = device.capturing
        ? await rpc('adb.stop', { serial: device.serial })
        : await rpc('adb.start', {
            serial: device.serial,
            mode,
            ...(targetPkg ? { packageName: targetPkg } : {}),
          })
      if (res.adb) state.adb = res.adb
      if (res.proxy) state.proxy = res.proxy
      sdk.ui?.toast?.(
        device.capturing
          ? `已停止 ${device.brand || device.model || device.serial} 抓包并恢复网络`
          : res.warning
            ? `已开启抓包，注意：${res.warning}`
            : mode === 'transparent'
              ? `已开启 ${device.brand || device.model || device.serial} Root 透明抓包${targetPkg ? `（仅 ${targetPkg}）` : ''}`
              : `已开启 ${device.brand || device.model || device.serial} 代理模式抓包`,
        device.capturing ? 'success' : res.warning ? 'warning' : 'success',
      )
      updateStatusBar()
    } catch (err) {
      sdk.ui?.toast?.(`ADB 抓包切换失败：${err?.message || err}`, 'error')
    } finally {
      state.busyAdbSerial = null
      render()
    }
  }

  async function toggleAdbLogcat(device) {
    state.busyAdbSerial = device.serial
    render()
    try {
      const targetPkg = (state.transparentPkgBySerial[device.serial] || '').trim()
      const res = device.logcatCapturing
        ? await rpc('adb.logcatStop', { serial: device.serial })
        : await rpc('adb.logcatStart', {
            serial: device.serial,
            ...(targetPkg ? { packageName: targetPkg } : {}),
          })
      if (res.adb) state.adb = res.adb
      sdk.ui?.toast?.(
        device.logcatCapturing
          ? `已停止 ${device.brand || device.model || device.serial} 无 Root Logcat 抓包`
          : `已开启无 Root Logcat 抓包${targetPkg ? `（${targetPkg}）` : ''}`,
        'success',
      )
      updateStatusBar()
    } catch (err) {
      sdk.ui?.toast?.(`Logcat 抓包切换失败：${err?.message || err}`, 'error')
    } finally {
      state.busyAdbSerial = null
      render()
    }
  }

  function resetProfileDraft() {
    state.profileDraft = {
      id: '',
      name: '',
      packageName: '',
      mode: 'logcat',
      logcatTags: 'okhttp, OkHttp, okhttp.OkHttpClient',
      ports: '80, 443, 8080',
      autoUnpin: false,
      showAdvanced: false,
      reqRegex: '',
      resRegex: '',
      errRegex: '',
      resBodyPrefix: '',
      notes: '',
    }
  }

  function applyProfilePreset(kind) {
    if (kind === 'okhttp') {
      state.profileDraft = { ...state.profileDraft, mode: 'logcat', logcatTags: 'okhttp, OkHttp, okhttp.OkHttpClient', showAdvanced: false, reqRegex: '', resRegex: '', errRegex: '', resBodyPrefix: '' }
    } else if (kind === 'dio') {
      state.profileDraft = {
        ...state.profileDraft,
        mode: 'logcat',
        logcatTags: 'flutter',
        showAdvanced: true,
        reqRegex: '^\\[?Dio\\]?\\s+(GET|POST|PUT|PATCH|DELETE)\\s+(https?://\\S+)',
        resRegex: '^\\[?DioRes\\]?\\s+(\\d{3})\\s*(.*)$',
        errRegex: '^\\[?DioErr\\]?\\s*(.*)$',
        resBodyPrefix: 'response:',
      }
    } else if (kind === 'transparent') {
      state.profileDraft = { ...state.profileDraft, mode: 'transparent', ports: '80, 443, 8080', autoUnpin: false, showAdvanced: false }
    }
    render()
  }

  function editAppProfile(p) {
    const cp = p.customPatterns || {}
    state.profileDraft = {
      id: p.id || '',
      name: p.name || '',
      packageName: p.packageName || '',
      mode: p.mode || 'logcat',
      logcatTags: Array.isArray(p.logcatTags) ? p.logcatTags.join(', ') : 'okhttp, OkHttp, okhttp.OkHttpClient',
      ports: Array.isArray(p.ports) ? p.ports.join(', ') : '80, 443, 8080',
      autoUnpin: Boolean(p.autoUnpin),
      showAdvanced: Boolean(cp.reqRegex || cp.resRegex || cp.errRegex || cp.resBodyPrefix),
      reqRegex: cp.reqRegex || '',
      resRegex: cp.resRegex || '',
      errRegex: cp.errRegex || '',
      resBodyPrefix: cp.resBodyPrefix || '',
      notes: p.notes || '',
    }
    render()
  }

  async function saveProfileDraft() {
    const d = state.profileDraft
    try {
      const res = await rpc('profiles.upsert', {
        id: d.id || undefined,
        name: d.name.trim(),
        packageName: d.packageName.trim(),
        mode: d.mode,
        logcatTags: d.logcatTags,
        ports: d.ports,
        autoUnpin: Boolean(d.autoUnpin),
        customPatterns: d.mode === 'logcat'
          ? { reqRegex: d.reqRegex.trim(), resRegex: d.resRegex.trim(), errRegex: d.errRegex.trim(), resBodyPrefix: d.resBodyPrefix }
          : {},
        notes: d.notes.trim(),
      })
      state.appProfiles = res.items || state.appProfiles
      resetProfileDraft()
      sdk.ui?.toast?.(`已保存配置档：${res.profile?.name || ''}`, 'success')
      render()
    } catch (err) {
      sdk.ui?.toast?.(`保存配置档失败：${err?.message || err}`, 'error')
    }
  }

  async function deleteAppProfile(id, name) {
    try {
      const res = await rpc('profiles.delete', { id })
      state.appProfiles = res.items || []
      if (state.profileDraft.id === id) resetProfileDraft()
      sdk.ui?.toast?.(`已删除配置档：${name || id}`, 'info')
      render()
    } catch (err) {
      sdk.ui?.toast?.(`删除配置档失败：${err?.message || err}`, 'error')
    }
  }

  async function startAdbProfile(device, profileId) {
    if (!profileId) return
    state.busyAdbSerial = device.serial
    render()
    try {
      const res = await rpc('adb.startProfile', { serial: device.serial, profileId })
      if (res.adb) state.adb = res.adb
      if (res.proxy) state.proxy = res.proxy
      const modeLabel = res.mode === 'logcat' ? '无 Root Logcat' : res.mode === 'transparent' ? 'Root 透明' : '全局代理'
      sdk.ui?.toast?.(
        res.warning
          ? `已按配置档「${res.profile?.name || ''}」启动${modeLabel}抓包（${res.warning}）`
          : `已按配置档「${res.profile?.name || ''}」启动${modeLabel}抓包`,
        res.warning ? 'warning' : 'success',
      )
      updateStatusBar()
    } catch (err) {
      sdk.ui?.toast?.(`按配置档启动失败：${err?.message || err}`, 'error')
    } finally {
      state.busyAdbSerial = null
      render()
    }
  }

  async function startSelectedModeForDevice(device) {
    const defaultMode = device.rootAvailable ? 'transparent' : 'logcat'
    const chosen = state.selectedModeBySerial[device.serial] || defaultMode
    if (chosen.startsWith('profile:')) {
      await startAdbProfile(device, chosen.slice(8))
    } else if (chosen === 'logcat') {
      await toggleAdbLogcat(device)
    } else if (chosen === 'transparent') {
      await toggleAdbCapture(device, 'transparent')
    } else {
      await toggleAdbCapture(device, 'proxy')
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

  async function installSystemCaToAdbDevice(device) {
    state.busyAdbSerial = device.serial
    render()
    try {
      const res = await rpc('adb.installSystemCa', { serial: device.serial })
      if (res.adb) state.adb = res.adb
      if (res.proxy) state.proxy = res.proxy
      sdk.ui?.toast?.(res.hint || '系统 CA 注入完成', res.ok ? 'success' : 'warning')
    } catch (err) {
      sdk.ui?.toast?.(`注入系统 CA 失败：${err?.message || err}`, 'error')
    } finally {
      state.busyAdbSerial = null
      render()
    }
  }

  async function pushModuleToAdbDevice(device, kind = 'capture') {
    state.busyAdbSerial = device.serial
    render()
    try {
      const res = await rpc('adb.pushModule', { serial: device.serial, kind })
      sdk.ui?.toast?.(res.hint || '已推送模块包到手机 Download 目录', 'success')
    } catch (err) {
      sdk.ui?.toast?.(`推送模块失败：${err?.message || err}`, 'error')
    } finally {
      state.busyAdbSerial = null
      render()
    }
  }

  async function installModuleToAdbDevice(device, kind = 'capture') {
    state.busyAdbSerial = device.serial
    render()
    try {
      const res = await rpc('adb.installModule', { serial: device.serial, kind, injectCaAfter: true })
      if (res.adb) state.adb = res.adb
      if (res.proxy) state.proxy = res.proxy
      sdk.ui?.toast?.(res.hint || '模块已部署', res.ok ? 'success' : 'warning')
    } catch (err) {
      sdk.ui?.toast?.(`部署模块失败：${err?.message || err}`, 'error')
    } finally {
      state.busyAdbSerial = null
      render()
    }
  }

  async function updateAdbUnpin(device, action, target = '', forceStop = true) {
    state.busyAdbSerial = device.serial
    render()
    try {
      const res = await rpc('adb.unpin', { serial: device.serial, action, target, forceStop })
      if (res.adb) state.adb = res.adb
      if (action === 'add') {
        state.unpinInputBySerial[device.serial] = ''
        sdk.ui?.toast?.(`已将 ${target} 加入 Unpin 白名单${res.forcedStop ? '并停止目标进程' : ''}`, 'success')
      } else if (action === 'remove') {
        sdk.ui?.toast?.(`已移除 ${target}`, 'success')
      } else if (action === 'clear') {
        sdk.ui?.toast?.('已清空 Unpin 白名单（恢复默认拒绝）', 'success')
      }
    } catch (err) {
      sdk.ui?.toast?.(`更新 Unpin 失败：${err?.message || err}`, 'error')
    } finally {
      state.busyAdbSerial = null
      render()
    }
  }

  async function runApkDebugPatch(overrides = {}) {
    const d = { ...state.apkPatchDraft, ...overrides }
    const onlineDevs = (state.adb.devices || []).filter((x) => x.state === 'device')
    const serial = (d.serial || onlineDevs[0]?.serial || '').trim()
    if (d.sourceMode === 'local_file' && !d.apkPath.trim()) {
      sdk.ui?.toast?.('请填写宿主机本地 APK 文件路径', 'warning')
      return
    }
    if (d.sourceMode === 'adb_pull') {
      if (!serial) {
        sdk.ui?.toast?.('请先连接一台在线 ADB Android 设备', 'warning')
        return
      }
      if (!d.packageName.trim()) {
        sdk.ui?.toast?.('请填写目标测试 App 包名（如 ai.astmora.pinselftest）', 'warning')
        return
      }
    }
    state.apkPatchBusy = true
    state.apkPatchResult = null
    render()
    try {
      const res = await rpc('apk.patch', {
        ...(d.sourceMode === 'local_file' ? { apkPath: d.apkPath.trim() } : { serial, packageName: d.packageName.trim() }),
        ...(d.install && serial ? { serial, install: true, reinstallClean: Boolean(d.reinstallClean) } : { install: false }),
        embedCa: Boolean(d.embedCa),
        allowCleartext: Boolean(d.allowCleartext),
        makeDebuggable: Boolean(d.makeDebuggable),
      })
      state.apkPatchResult = res
      if (res.status) state.apkPatchStatus = res.status
      if (res.installResult) {
        if (res.installResult.installed) {
          sdk.ui?.toast?.(`重打包并安装成功：${res.packageName}（已内置 CA ${res.caHash || 'user'}）`, 'success')
        } else if (res.installResult.signatureConflict) {
          sdk.ui?.toast?.('APK 重打包成功，但设备上存在原签名版本；可点「卸载原版并安装」完成替换', 'warning')
        } else {
          sdk.ui?.toast?.(`APK 重打包成功，但安装失败：${res.installResult.output || ''}`, 'warning')
        }
      } else {
        sdk.ui?.toast?.(`APK 重打包成功：${res.outputPath}`, 'success')
      }
    } catch (err) {
      sdk.ui?.toast?.(`APK 调试重打包失败：${err?.message || err}`, 'error')
    } finally {
      state.apkPatchBusy = false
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

  async function quickReplayFlow(id) {
    try {
      const res = await rpc('flows.replay', { id })
      sdk.ui?.toast?.(`重放完成：HTTP ${res.flow?.statusCode || ''}`, 'success')
      await refreshFlowListOnly()
      if (res.flow?.id) await loadSelectedFlow(res.flow.id)
    } catch (err) {
      sdk.ui?.toast?.(err?.message || '重放失败', 'error')
    }
  }

  function openQuickMockForFlow(f) {
    state.ruleDraft = {
      ...state.ruleDraft,
      name: `Mock ${f.host}${(f.path || '').slice(0, 24)}`,
      kind: 'mock',
      host: f.host || '',
      pathContains: (f.path || '').split('?')[0],
      statusCode: String(f.statusCode || 200),
      body: prettyMaybeJson(f.resBodyText || '{"ok":true}'),
    }
    state.rulesTab = 'rules'
    state.modal = 'rules'
    render()
  }

  // ── Top Command Bar (Streamlined 3-Group Reqable Layout) ──────────────────

  function renderTopBar() {
    const meshOn = Boolean(state.mesh.captureProxyPort)
    const adbSessions = state.adb.active || []
    const logcatSessions = state.adb.logcatActive || []
    const adbOnline = (state.adb.devices || []).filter((d) => d.state === 'device').length
    const activeTotal = (meshOn ? 1 : 0) + adbSessions.length + logcatSessions.length
    const bpCount = (state.proxy.pendingBreakpoints || []).length
    const enabledRules = state.rules.filter((r) => r.enabled).length + state.scripts.filter((s) => s.enabled).length
    const checkedCount = state.checkedIds.size

    return h(
      'div',
      { className: 'a-net-studio-topbar' },
      // 1. Capture Master Switch + Port Pill
      h(
        'button',
        {
          className: `a-net-studio-btn ${state.proxy.running ? 'a-net-studio-btn-ok' : 'a-net-studio-btn-primary'}`,
          title: state.proxy.running ? '点击停止本地抓包代理' : '点击启动本地抓包代理',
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
        h('span', { className: `a-net-studio-dot ${state.proxy.running ? 'a-net-studio-dot-on' : ''}` }),
        state.proxy.running ? '抓包中' : '开始抓包',
      ),
      h(
        'span',
        {
          className: 'a-net-studio-pill a-net-studio-pill-mono',
          title: '点击复制终端代理环境变量 (HTTP_PROXY / HTTPS_PROXY)',
          onClick: () =>
            copyText(
              `export HTTP_PROXY=http://${state.proxy.bindHost}:${state.proxy.port} HTTPS_PROXY=http://${state.proxy.bindHost}:${state.proxy.port}`,
              sdk,
              '已复制 HTTP_PROXY / HTTPS_PROXY 环境变量',
            ),
        },
        state.proxy.running ? `:${state.proxy.port}` : '未监听',
      ),
      h('span', { className: 'a-net-studio-divider' }),

      // 2. Unified Mobile Capture Hub + Live Active Pills
      h(
        'button',
        {
          className: `a-net-studio-btn ${activeTotal > 0 ? 'a-net-studio-btn-ok' : 'a-net-studio-btn-primary'}`,
          onClick: () => openMobileModal('adb'),
        },
        ico('phone', 14),
        activeTotal > 0 ? `手机抓包 (${activeTotal} 运行中)` : `手机抓包${adbOnline > 0 ? ` (${adbOnline} 台在线)` : ''}`,
      ),
      meshOn
        ? h(
            'button',
            {
              className: 'a-net-studio-btn a-net-studio-btn-ok a-net-studio-mini-btn',
              title: 'Mesh 跨网手机抓包运行中，点击管理',
              onClick: () => openMobileModal('mesh'),
            },
            ico('mesh', 12),
            'Mesh 运行中',
          )
        : null,
      ...adbSessions.map((s) =>
        h(
          'button',
          {
            className: 'a-net-studio-btn a-net-studio-btn-ok a-net-studio-mini-btn',
            title: `点击管理 ${s.serial}`,
            onClick: () => openMobileModal('adb'),
          },
          `${s.brand || s.model || s.serial} · ${s.mode === 'transparent' ? '透明' : '代理'}`,
        ),
      ),
      ...logcatSessions.map((s) =>
        h(
          'button',
          {
            className: 'a-net-studio-btn a-net-studio-btn-ok a-net-studio-mini-btn',
            title: `点击管理无 Root Logcat 抓包`,
            onClick: () => openMobileModal('adb'),
          },
          ico('terminal', 11),
          `${s.profileName || s.packageName || 'Logcat'} (${s.capturedCount || 0})`,
        ),
      ),
      state.settings.mitmMode === 'passthrough_only'
        ? h(
            'button',
            {
              className: 'a-net-studio-btn a-net-studio-btn-warn a-net-studio-mini-btn',
              title: '当前为纯透传模式，不会解密 HTTPS 正文，点击修改',
              onClick: () => openSettingsModal(),
            },
            '仅透传(不解密)',
          )
        : null,

      h('span', { className: 'a-net-studio-spacer' }),

      // 3. Toolbox Group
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
            state.modal = 'rules'
            render()
          },
        },
        ico('sliders', 13),
        '规则',
        enabledRules > 0 ? h('span', { className: 'a-net-studio-badge' }, String(enabledRules)) : null,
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
        ico('send', 13),
        'Composer',
      ),
      checkedCount > 0
        ? h(
            'button',
            {
              className: `a-net-studio-btn ${checkedCount === 2 ? 'a-net-studio-btn-primary' : ''}`,
              disabled: checkedCount !== 2,
              title: '对比已勾选的 2 条流量',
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
          )
        : null,
      h(
        'button',
        {
          className: 'a-net-studio-btn',
          title: '代理策略、CA 证书下载与 Android Root 抓包模块',
          onClick: () => openSettingsModal(),
        },
        ico('settings', 13),
        '设置 / 证书',
      ),
      h(
        'button',
        {
          className: 'a-net-studio-btn',
          title: '清空非标星流量',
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
    const chip = (label, active, onClick, title = '') =>
      h('button', { className: `a-net-studio-chip ${active ? 'a-net-studio-chip-active' : ''}`, title, onClick }, label)

    const tcpCount = state.stats.tcpTotal || 0
    return h(
      'div',
      { className: 'a-net-studio-filterbar' },
      h(
        'button',
        {
          className: `a-net-studio-btn a-net-studio-mini-btn ${state.sidebarOpen ? 'a-net-studio-chip-active' : ''}`,
          title: state.sidebarOpen ? '收起左侧域名树边栏' : '展开左侧域名树边栏',
          onClick: () => {
            state.sidebarOpen = !state.sidebarOpen
            savePref('sidebar_open', state.sidebarOpen)
            render()
          },
        },
        ico('sidebar', 13),
      ),
      h(
        'div',
        { className: 'a-net-studio-search-wrap' },
        h('span', { className: 'a-net-studio-search-ico' }, ico('search', 13)),
        h('input', {
          className: 'a-net-studio-input a-net-studio-search',
          type: 'search',
          'data-ns-focus': 'list-search',
          placeholder: '搜 URL / 域名 / 入参 / 出参内容 (FTS5)...',
          value: state.filter.q,
          onInput: (e) => {
            state.filter.q = e.target.value
            clearTimeout(searchTimer)
            searchTimer = setTimeout(() => refreshFlowListOnly(), 240)
          },
        }),
      ),
      state.filter.exactHost
        ? h(
            'button',
            {
              className: 'a-net-studio-chip a-net-studio-chip-active',
              title: '点击取消域名聚焦',
              onClick: () => setFilter({ exactHost: '' }),
            },
            `域名: ${state.filter.exactHost} ×`,
          )
        : null,
      chip(
        state.filter.hideRawTcp ? `已隐藏 Raw TCP${tcpCount > 0 ? ` (${tcpCount})` : ''}` : `显示 Raw TCP (${tcpCount})`,
        state.filter.hideRawTcp,
        () => setFilter({ hideRawTcp: !state.filter.hideRawTcp, protocol: state.filter.protocol === 'tcp' ? 'all' : state.filter.protocol }),
        '隐藏非 HTTP/HTTPS 的底层 Raw TCP（如 DNS :53 / 穿透端口噪声）',
      ),
      chip('仅 JSON', state.filter.contentTypeKind === 'json', () =>
        setFilter({ contentTypeKind: state.filter.contentTypeKind === 'json' ? 'all' : 'json' }),
      ),
      chip('已解密', state.filter.mitmMode === 'decrypted', () =>
        setFilter({ mitmMode: state.filter.mitmMode === 'decrypted' ? 'all' : 'decrypted' }),
      ),
      chip(`报错 (${state.stats.errorTotal || 0})`, state.filter.statusClass === 'err', () =>
        setFilter({ statusClass: state.filter.statusClass === 'err' ? 'all' : 'err' }),
      ),
      chip('标星', state.filter.starred, () => setFilter({ starred: !state.filter.starred })),
      h('span', { className: 'a-net-studio-spacer' }),
      state.syncing
        ? h('span', { className: 'a-net-studio-sync-pill', title: '正在与后台同步最新抓包与设备状态' }, h('span', { className: 'a-net-studio-spinner' }), '同步中')
        : null,
      h(
        'button',
        {
          className: 'a-net-studio-btn a-net-studio-mini-btn',
          title: '导出 HAR 1.2 抓包文件',
          onClick: () => downloadFromBackend('/export/har', `net-studio-${Date.now()}.har`),
        },
        ico('download', 12),
        'HAR',
      ),
    )
  }

  // ── Left Domain Tree & Sources Sidebar (Reqable Style) ────────────────────

  function renderSidebar() {
    if (!state.sidebarOpen) return null
    const fl = state.filter
    const setFilter = (patch) => {
      Object.assign(state.filter, patch)
      refreshFlowListOnly()
    }

    const navItem = (label, count, active, onClick) =>
      h(
        'button',
        { className: `a-net-studio-side-item ${active ? 'a-net-studio-side-item-active' : ''}`, onClick },
        h('span', { className: 'a-net-studio-side-label' }, label),
        count !== undefined && count !== null ? h('span', { className: 'a-net-studio-side-count' }, String(count)) : null,
      )

    const rawHosts = (state.stats.topHosts || []).filter((x) => !state.hiddenHosts.includes(x.host))
    const visibleHosts = (fl.hideRawTcp ? rawHosts.filter((x) => (x.httpCount ?? x.count) > 0) : rawHosts).sort((a, b) => {
      const ap = state.pinnedHosts.includes(a.host) ? 1 : 0
      const bp = state.pinnedHosts.includes(b.host) ? 1 : 0
      if (ap !== bp) return bp - ap
      return (fl.hideRawTcp ? (b.httpCount || 0) - (a.httpCount || 0) : b.count - a.count)
    })

    const onlineDev = (state.adb.devices || []).find((d) => d.state === 'device') || null

    return h(
      'div',
      { className: 'a-net-studio-sidebar' },
      // 1. Sources
      h(
        'div',
        { className: 'a-net-studio-side-sec' },
        h('div', { className: 'a-net-studio-side-title' }, '流量视图'),
        navItem('HTTP / API 流量', state.stats.apiTotal ?? state.stats.total, fl.sourceKind === 'all' && !fl.peerId && !fl.exactHost && fl.protocol === 'all' && fl.hideRawTcp, () =>
          setFilter({ sourceKind: 'all', peerId: '', exactHost: '', protocol: 'all', hideRawTcp: true }),
        ),
        navItem('全部（含 Raw TCP）', state.stats.total || 0, fl.sourceKind === 'all' && !fl.peerId && !fl.exactHost && fl.protocol === 'all' && !fl.hideRawTcp, () =>
          setFilter({ sourceKind: 'all', peerId: '', exactHost: '', protocol: 'all', hideRawTcp: false }),
        ),
        navItem('Mesh 跨网手机', state.stats.meshTotal || 0, fl.sourceKind === 'mesh_peer' && !fl.peerId, () =>
          setFilter({ sourceKind: 'mesh_peer', peerId: '', exactHost: '' }),
        ),
        navItem('ADB 手机', state.stats.adbTotal || 0, fl.sourceKind === 'adb_device' && !fl.peerId, () =>
          setFilter({ sourceKind: 'adb_device', peerId: '', exactHost: '' }),
        ),
        navItem('无 Root (Logcat/SDK)', state.stats.sdkTotal || 0, fl.sourceKind === 'noroot' && !fl.peerId, () =>
          setFilter({ sourceKind: 'noroot', peerId: '', exactHost: '' }),
        ),
        navItem('本机代理', state.stats.localTotal || 0, fl.sourceKind === 'local_proxy', () =>
          setFilter({ sourceKind: 'local_proxy', peerId: '', exactHost: '' }),
        ),
        navItem('AI / SSE 流', state.stats.aiTotal || 0, fl.protocol === 'ai', () =>
          setFilter({ protocol: fl.protocol === 'ai' ? 'all' : 'ai' }),
        ),
      ),

      // 2. Active Devices
      (state.stats.activePeers || []).length > 0
        ? h(
            'div',
            { className: 'a-net-studio-side-sec' },
            h('div', { className: 'a-net-studio-side-title' }, '活跃设备'),
            ...(state.stats.activePeers || []).slice(0, 6).map((p) =>
              navItem(p.peerName, p.count, fl.peerId === p.peerId, () =>
                setFilter({
                  peerId: fl.peerId === p.peerId ? '' : p.peerId,
                  sourceKind: fl.peerId === p.peerId ? 'all' : p.sourceKind || 'all',
                  exactHost: '',
                }),
              ),
            ),
          )
        : null,

      // 3. Domain Tree (Top Hosts)
      h(
        'div',
        { className: 'a-net-studio-side-sec' },
        h(
          'div',
          { className: 'a-net-studio-side-title' },
          h('span', null, `域名 (${visibleHosts.length})`),
          fl.exactHost
            ? h('button', { className: 'a-net-studio-side-iconbtn', style: { width: 'auto', padding: '0 4px', fontSize: '10px' }, onClick: () => setFilter({ exactHost: '' }) }, '清除')
            : null,
        ),
        visibleHosts.length === 0
          ? state.loading
            ? h(
                'div',
                { style: { display: 'flex', flexDirection: 'column', gap: '7px', padding: '6px 8px' } },
                ...[76, 62, 84, 54, 70].map((w) => h('div', { className: 'a-net-studio-skel', style: { height: '16px', width: `${w}%` } })),
              )
            : h('div', { style: { fontSize: '11px', color: 'var(--ns-muted-fg)', padding: '4px 8px' } }, '暂无可见域名')
          : visibleHosts.slice(0, 30).map((item) => {
              const pinned = state.pinnedHosts.includes(item.host)
              const active = fl.exactHost === item.host
              const cnt = fl.hideRawTcp ? (item.httpCount ?? item.count) : item.count
              return h(
                'div',
                {
                  className: `a-net-studio-side-item ${active ? 'a-net-studio-side-item-active' : ''}`,
                  title: `${item.host} (${cnt} 条 · 均值 ${item.avgMs}ms)`,
                  onClick: () => setFilter({ exactHost: active ? '' : item.host }),
                },
                h('span', { className: 'a-net-studio-side-label a-net-studio-side-mono' }, `${pinned ? '★ ' : ''}${item.host}`),
                h('span', { className: 'a-net-studio-side-count' }, String(cnt)),
                h(
                  'span',
                  { className: 'a-net-studio-side-actions' },
                  h(
                    'button',
                    {
                      className: `a-net-studio-side-iconbtn ${pinned ? 'a-net-studio-side-iconbtn-pinned' : ''}`,
                      title: pinned ? '取消置顶' : '置顶常用域名',
                      onClick: (e) => {
                        e.stopPropagation()
                        togglePinHost(item.host)
                      },
                    },
                    '★',
                  ),
                  h(
                    'button',
                    {
                      className: 'a-net-studio-side-iconbtn',
                      title: '隐藏此噪声域名',
                      onClick: (e) => {
                        e.stopPropagation()
                        toggleHideHost(item.host)
                      },
                    },
                    '×',
                  ),
                ),
              )
            }),
      ),

      // 4. Hidden Noise Hosts
      state.hiddenHosts.length > 0
        ? h(
            'div',
            { className: 'a-net-studio-side-sec' },
            h(
              'div',
              { className: 'a-net-studio-side-title' },
              h('span', null, `已隐藏噪声 (${state.hiddenHosts.length})`),
              h(
                'button',
                {
                  className: 'a-net-studio-side-iconbtn',
                  style: { width: 'auto', padding: '0 4px', fontSize: '10px' },
                  onClick: () => {
                    state.hiddenHosts = []
                    savePref('hidden_hosts', [])
                    refreshFlowListOnly()
                  },
                },
                '全恢复',
              ),
            ),
            ...state.hiddenHosts.map((host) =>
              h(
                'button',
                {
                  className: 'a-net-studio-side-item',
                  style: { opacity: 0.72 },
                  title: '点击恢复显示该域名',
                  onClick: () => toggleHideHost(host),
                },
                h('span', { className: 'a-net-studio-side-label a-net-studio-side-mono' }, host),
                h('span', { className: 'a-net-studio-side-count' }, '恢复'),
              ),
            ),
          )
        : null,

      // 5. Quick App Profiles Launcher
      state.appProfiles.length > 0
        ? h(
            'div',
            { className: 'a-net-studio-side-sec' },
            h('div', { className: 'a-net-studio-side-title' }, '配置档快启'),
            ...state.appProfiles.slice(0, 5).map((p) =>
              h(
                'button',
                {
                  className: 'a-net-studio-side-item',
                  title: onlineDev ? `在 ${onlineDev.brand || onlineDev.model} 上一键启动「${p.name}」` : '点击管理配置档',
                  onClick: () => (onlineDev ? startAdbProfile(onlineDev, p.id) : openMobileModal('adb')),
                },
                ico('play', 11),
                h('span', { className: 'a-net-studio-side-label' }, p.name),
              ),
            ),
          )
        : null,
    )
  }

  // ── Flow List + Clean Onboarding ──────────────────────────────────────────

  function renderEmptyListOnboarding() {
    if ((state.stats.total || 0) > 0) {
      return h(
        'div',
        { className: 'a-net-studio-empty' },
        h('div', { className: 'a-net-studio-empty-icon' }, ico('filter', 22)),
        h('div', { className: 'a-net-studio-empty-title' }, '当前筛选条件下暂无流量'),
        h(
          'div',
          { className: 'a-net-studio-empty-desc' },
          `库中共有 ${state.stats.total} 条记录（其中 Raw TCP ${state.stats.tcpTotal || 0} 条，已隐藏噪声域名 ${state.hiddenHosts.length} 个）。`,
        ),
        h(
          'button',
          { className: 'a-net-studio-btn a-net-studio-btn-primary', onClick: () => resetAllFilters() },
          '重置筛选显示全部',
        ),
      )
    }

    const adbOnline = (state.adb.devices || []).filter((d) => d.state === 'device')
    const primaryPhone = adbOnline[0]

    return h(
      'div',
      { className: 'a-net-studio-empty' },
      h('div', { className: 'a-net-studio-empty-icon' }, ico('radar', 24)),
      h('div', { className: 'a-net-studio-empty-title' }, '抓包工作台已就绪'),
      h(
        'div',
        { className: 'a-net-studio-empty-desc' },
        `代理正在监听 ${state.proxy.bindHost}:${state.proxy.port}。选一种方式马上开始抓包，点击任意请求右侧直接展示入参和出参：`,
      ),
      h(
        'div',
        { className: 'a-net-studio-onboard-cards' },
        h(
          'div',
          { className: 'a-net-studio-onboard-item' },
          h(
            'div',
            null,
            h('div', { className: 'a-net-studio-onboard-item-title' }, primaryPhone ? `ADB 手机：${[primaryPhone.brand, primaryPhone.model].filter(Boolean).join(' ') || primaryPhone.serial}` : 'ADB 手机抓包（支持无 Root Logcat / Root 透明）'),
            h('div', { className: 'a-net-studio-onboard-item-sub' }, primaryPhone ? `在线 ${adbOnline.length} 台 · 支持一键配置档启动` : '插 USB 或无线调试，自动识别系统 CA 与配置档'),
          ),
          h('button', { className: 'a-net-studio-btn a-net-studio-btn-primary', onClick: () => openMobileModal('adb') }, '打开手机抓包'),
        ),
        h(
          'div',
          { className: 'a-net-studio-onboard-item' },
          h(
            'div',
            null,
            h('div', { className: 'a-net-studio-onboard-item-title' }, 'Astmora Mesh 跨公网抓包'),
            h('div', { className: 'a-net-studio-onboard-item-sub' }, '无需同 Wi-Fi，4G/5G 经 QUIC 隧道直达本工作台'),
          ),
          h('button', { className: 'a-net-studio-btn', onClick: () => openMobileModal('mesh') }, '配置 Mesh'),
        ),
        h(
          'div',
          { className: 'a-net-studio-onboard-item' },
          h(
            'div',
            null,
            h('div', { className: 'a-net-studio-onboard-item-title' }, 'Composer 立即发一条测试请求'),
            h('div', { className: 'a-net-studio-onboard-item-sub' }, '或点击顶部端口胶囊复制终端 HTTP_PROXY 变量'),
          ),
          h('button', { className: 'a-net-studio-btn', onClick: () => { state.modal = 'composer'; render() } }, '发测试包'),
        ),
      ),
    )
  }

  function renderLoadingSkeletonList() {
    const widths = [
      ['46%', '72%'],
      ['38%', '64%'],
      ['52%', '80%'],
      ['42%', '58%'],
      ['48%', '76%'],
      ['35%', '68%'],
      ['50%', '74%'],
      ['44%', '60%'],
    ]
    return h(
      'div',
      null,
      ...widths.map(([w1, w2]) =>
        h(
          'div',
          { className: 'a-net-studio-skel-row' },
          h('div', { className: 'a-net-studio-skel', style: { width: '14px', height: '14px' } }),
          h('div', { className: 'a-net-studio-skel', style: { width: '28px', height: '13px' } }),
          h('div', { className: 'a-net-studio-skel', style: { width: '40px', height: '18px' } }),
          h('div', { className: 'a-net-studio-skel', style: { width: '32px', height: '14px', margin: '0 auto' } }),
          h(
            'div',
            { style: { display: 'flex', flexDirection: 'column', gap: '5px' } },
            h('div', { className: 'a-net-studio-skel', style: { width: w1, height: '13px' } }),
            h('div', { className: 'a-net-studio-skel', style: { width: w2, height: '11px' } }),
          ),
          h('div', { className: 'a-net-studio-skel', style: { width: '44px', height: '13px', marginLeft: 'auto' } }),
          h('div', { className: 'a-net-studio-skel', style: { width: '38px', height: '13px', marginLeft: 'auto' } }),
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
        h('span', null, '域名 / 路径 · 类型与来源'),
        h('span', { style: { textAlign: 'right' } }, '体积'),
        h('span', { style: { textAlign: 'right' } }, '耗时'),
      ),
      h(
        'div',
        { className: 'a-net-studio-list-body' },
        state.loading && state.flows.length === 0
          ? renderLoadingSkeletonList()
          : state.flows.length === 0
            ? renderEmptyListOnboarding()
            : state.flows.map((f) => {
              const selected = f.id === state.selectedId
              const isErr = Boolean(f.errorText) || (f.statusCode >= 400 && f.statusCode !== 0)
              const checked = state.checkedIds.has(f.id)
              const badge = detectBadgeForFlow(f)
              const qCount = countQueryParams(f.path || f.url)
              const cleanPath = (f.path || '/').split('?')[0]
              return h(
                'div',
                {
                  className: `a-net-studio-row ${selected ? 'a-net-studio-row-selected' : ''} ${isErr ? 'a-net-studio-row-err' : ''}`,
                  onClick: () => loadSelectedFlow(f.id),
                  onContextMenu: (e) => {
                    e.preventDefault()
                    const maxX = Math.max(12, window.innerWidth - 210)
                    const maxY = Math.max(12, window.innerHeight - 300)
                    state.ctxMenu = { x: Math.min(e.clientX, maxX), y: Math.min(e.clientY, maxY), flow: f }
                    render()
                  },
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
                h('span', { className: `a-net-studio-status ${statusClass(f.statusCode)}` }, f.statusCode ? String(f.statusCode) : f.statusText || '...'),
                h(
                  'div',
                  { className: 'a-net-studio-urlcell' },
                  h(
                    'div',
                    { className: 'a-net-studio-hostline' },
                    badge ? h('span', { className: `a-net-studio-ctype ${badge.cls}` }, badge.label) : null,
                    f.sourceKind !== 'local_proxy' && f.sourceKind !== 'composer'
                      ? h('span', { className: 'a-net-studio-tag a-net-studio-tag-mesh' }, f.sourceKind === 'mesh_peer' ? 'Mesh' : f.sourceKind === 'adb_logcat' ? 'Logcat' : f.sourceKind === 'app_sdk' ? 'SDK' : 'ADB')
                      : null,
                    f.mitmMode === 'passthrough' ? h('span', { className: 'a-net-studio-tag a-net-studio-tag-pass' }, '透传') : null,
                    h('span', { className: 'a-net-studio-host', title: f.host }, f.host || '(unknown)'),
                  ),
                  h(
                    'div',
                    { className: 'a-net-studio-hostline' },
                    h('span', { className: 'a-net-studio-path', title: f.url }, cleanPath),
                    qCount > 0 ? h('span', { className: 'a-net-studio-ctype', style: { fontSize: '9px' }, title: `含 ${qCount} 个 URL 查询参数` }, `?${qCount}参`) : null,
                  ),
                ),
                h('span', { className: 'a-net-studio-num' }, formatBytes((f.resSize || 0) + (f.reqSize || 0))),
                h('span', { className: 'a-net-studio-num' }, formatMs(f.durationMs)),
              )
            }),
      ),
    )
  }

  // ── Context Menu (Right-Click on Flow Row) ────────────────────────────────

  function renderContextMenu() {
    if (!state.ctxMenu) return null
    const { x, y, flow: f } = state.ctxMenu
    const close = () => {
      state.ctxMenu = null
      render()
    }
    const item = (label, onClick, danger = false) =>
      h(
        'button',
        {
          className: `a-net-studio-ctxitem ${danger ? 'a-net-studio-ctxitem-danger' : ''}`,
          onClick: async (e) => {
            e.stopPropagation()
            close()
            await onClick()
          },
        },
        label,
      )

    const pinned = f.host && state.pinnedHosts.includes(f.host)
    return h(
      'div',
      {
        className: 'a-net-studio-ctxmenu',
        style: { left: `${x}px`, top: `${y}px` },
        onClick: (e) => e.stopPropagation(),
      },
      f.host
        ? item(`🎯 只看此域名 (${f.host.slice(0, 22)})`, () => {
            state.filter.exactHost = f.host
            refreshFlowListOnly()
          })
        : null,
      f.host ? item(pinned ? '★ 取消置顶域名' : '★ 置顶到左侧域名树', () => togglePinHost(f.host)) : null,
      f.host ? item('🙈 隐藏此噪声域名', () => toggleHideHost(f.host), true) : null,
      h('div', { className: 'a-net-studio-ctxsep' }),
      item('📋 复制完整 URL', () => copyText(f.url, sdk, '已复制 URL')),
      item('📋 复制响应正文', async () => {
        const res = await rpc('flows.get', { id: f.id })
        copyText(prettyMaybeJson(res.flow?.resBodyText || ''), sdk, '已复制响应正文')
      }),
      item('📋 复制 cURL 命令', async () => {
        const res = await rpc('flows.get', { id: f.id })
        copyText(res.flow?.curl || '', sdk, '已复制 cURL')
      }),
      h('div', { className: 'a-net-studio-ctxsep' }),
      item('🔁 重放此请求', () => quickReplayFlow(f.id)),
      item('⚡ 多次 / 并发重放...', () => {
        state.repeatDraft = { id: f.id, url: f.url, method: f.method, count: '5', intervalMs: '150', concurrency: '1', running: false, result: null }
        state.modal = 'repeat'
        render()
      }),
      item('🧪 一键创建 Mock', async () => {
        const res = await rpc('flows.get', { id: f.id })
        if (res.flow) openQuickMockForFlow(res.flow)
      }),
      f.host
        ? item(
            f.mitmMode === 'passthrough' ? '🔓 加入 HTTPS 解密白名单' : '🔒 设为透传（不解密）',
            () => quickAddDomainRule(f.host, f.mitmMode === 'passthrough' ? 'decrypt_allow' : 'decrypt_bypass'),
          )
        : null,
      item(f.starred ? '取消标星' : '⭐ 标星收藏', async () => {
        const res = await rpc('flows.star', { id: f.id, starred: !f.starred })
        f.starred = res.starred
        if (state.selectedFlow?.id === f.id) state.selectedFlow.starred = res.starred
        render()
      }),
    )
  }

  // ── Detail Inspector Helpers (KV Params, Headers, Split I/O View) ─────────

  function renderKvParamsTable(entries = [], emptyText = '无数据') {
    if (!entries || entries.length === 0) {
      return h('div', { style: { color: 'var(--ns-muted-fg)', fontSize: '12px' } }, emptyText)
    }
    const openDecode = (info) => {
      state.decodedInspect = info
      render()
    }
    return h(
      'div',
      { className: 'a-net-studio-param-table' },
      ...entries.map(([k, v]) => {
        const strVal = String(v)
        const hintEl = renderSmartHintEl(strVal, k, openDecode)
        return h(
          'div',
          { className: 'a-net-studio-param-row' },
          h('div', { className: 'a-net-studio-param-k' }, k),
          h('div', { className: 'a-net-studio-param-v' }, strVal, hintEl),
          h(
            'button',
            {
              className: 'a-net-studio-param-copy',
              title: `复制 ${k}`,
              onClick: () => copyText(strVal, sdk, `已复制 ${k}`),
            },
            '复制',
          ),
        )
      }),
    )
  }

  function renderHeadersTable(headers = {}) {
    const entries = Object.entries(headers || {}).map(([k, v]) => [k, Array.isArray(v) ? v.join('; ') : String(v)])
    return renderKvParamsTable(entries, '无 Headers')
  }

  function renderRequestContent(f, subTab) {
    const queryEntries = parseQueryParams(f.url)
    const formEntries = parseFormBody(f.reqBodyText, f.reqHeaders?.['content-type'])
    const reqJson = tryParseJson(f.reqBodyText)
    const reqCookies = parseCookies(f.reqHeaders, true)

    if (subTab === 'headers') return renderHeadersTable(f.reqHeaders)
    if (subTab === 'cookies') return renderKvParamsTable(reqCookies, '无 Cookie')
    if (subTab === 'raw') return h('pre', { className: 'a-net-studio-pre' }, f.reqBodyText || f.reqHex || '(无请求体)')

    // Default 'params' view: show Query Params + Form Params + JSON/Body cleanly
    const blocks = []
    if (queryEntries.length > 0) {
      blocks.push(
        h('div', { className: 'a-net-studio-section-title', style: { marginTop: '2px' } }, `URL Query 参数 (${queryEntries.length})`),
        renderKvParamsTable(queryEntries),
      )
    }
    if (formEntries.length > 0) {
      blocks.push(
        h('div', { className: 'a-net-studio-section-title', style: { marginTop: blocks.length ? '8px' : '2px' } }, `Form 表单参数 (${formEntries.length})`),
        renderKvParamsTable(formEntries),
      )
    } else if (reqJson) {
      blocks.push(
        h('div', { className: 'a-net-studio-section-title', style: { marginTop: blocks.length ? '8px' : '2px' } }, `JSON 请求体 (${formatBytes(f.reqSize)})`),
        renderJsonTree(reqJson, {
          collapsedSet: state.jsonCollapsed,
          onToggle: (pk) => {
            if (state.jsonCollapsed.has(pk)) state.jsonCollapsed.delete(pk)
            else state.jsonCollapsed.add(pk)
            render()
          },
          onInspect: (info) => {
            state.decodedInspect = info
            render()
          },
          sdk,
        }),
      )
    } else if (f.reqBodyText) {
      blocks.push(
        h('div', { className: 'a-net-studio-section-title', style: { marginTop: blocks.length ? '8px' : '2px' } }, `请求体 (${formatBytes(f.reqSize)})`),
        h('pre', { className: 'a-net-studio-pre' }, f.reqBodyText),
      )
    } else if (f.reqHex) {
      blocks.push(
        h('div', { className: 'a-net-studio-section-title', style: { marginTop: '2px' } }, `二进制请求体 (${formatBytes(f.reqSize)})`),
        h('pre', { className: 'a-net-studio-pre' }, f.reqHex),
      )
    }

    if (blocks.length === 0) {
      // No Query and no Body: show key auth/meta headers concisely instead of an empty blank box
      const keyHeaders = Object.entries(f.reqHeaders || {}).filter(([k]) =>
        ['authorization', 'token', 'content-type', 'user-agent', 'origin', 'referer'].includes(k.toLowerCase()),
      )
      return h(
        'div',
        null,
        h('div', { style: { fontSize: '12px', color: 'var(--ns-muted-fg)', marginBottom: keyHeaders.length ? '8px' : 0 } }, '无 URL Query 参数与请求 Body（可切换上方 Headers 查看完整请求头）'),
        keyHeaders.length > 0 ? renderKvParamsTable(keyHeaders) : null,
      )
    }
    return h('div', null, ...blocks)
  }

  function renderResponseContent(f, subTab) {
    const resCookies = parseCookies(f.resHeaders, false)
    if (subTab === 'headers') return renderHeadersTable(f.resHeaders)
    if (subTab === 'cookies') return renderKvParamsTable(resCookies, '无 Set-Cookie')
    if (subTab === 'hex') return h('pre', { className: 'a-net-studio-pre' }, f.resHex || '(空响应体)')
    if (subTab === 'protobuf') {
      return h('pre', { className: 'a-net-studio-pre' }, f.resProtobuf ? JSON.stringify(f.resProtobuf, null, 2) : '未能解析为 Protobuf')
    }

    // Default 'body' view
    if (f.mitmMode === 'passthrough') {
      return h(
        'div',
        { className: 'a-net-studio-banner' },
        h('div', { style: { fontWeight: '700', marginBottom: '4px' } }, '此请求当前为「透传」状态（未解密 HTTPS 正文）'),
        h('div', { style: { color: 'var(--ns-muted-fg)', marginBottom: '8px' } }, '通常是因为手机尚未安装/信任本机调试 CA，或该域名处于透传白名单中。'),
        h(
          'div',
          { className: 'a-net-studio-flex-row' },
          f.host
            ? h('button', { className: 'a-net-studio-btn a-net-studio-btn-primary a-net-studio-mini-btn', onClick: () => quickAddDomainRule(f.host, 'decrypt_allow') }, `将 ${f.host} 加入解密白名单`)
            : null,
          h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => openSettingsModal() }, '检查 CA 证书 / 模块'),
        ),
      )
    }

    const ct = String(f.contentType || f.resHeaders?.['content-type'] || '').toLowerCase()
    if (ct.startsWith('image/') && f.resBodyBase64) {
      return h(
        'div',
        { style: { display: 'flex', flexDirection: 'column', gap: '8px', alignItems: 'flex-start' } },
        h('div', { style: { fontSize: '11.5px', color: 'var(--ns-muted-fg)' } }, `图片预览 · ${ct} · ${formatBytes(f.resSize)}`),
        h('img', {
          src: `data:${ct.split(';')[0]};base64,${f.resBodyBase64}`,
          style: { maxWidth: '100%', maxHeight: '280px', borderRadius: '8px', border: '1px solid var(--ns-border)' },
        }),
      )
    }

    if (f.aiMeta?.isAi && f.aiMeta.assistantText) {
      return h(
        'div',
        { style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
        h(
          'div',
          { className: 'a-net-studio-banner a-net-studio-banner-ai', style: { marginBottom: 0, display: 'flex', justifyContent: 'space-between', alignItems: 'center' } },
          h('span', null, `AI 流式输出 (${f.aiMeta.model || '-'} · TTFT ${f.aiMeta.ttftMs ?? '-'}ms · ${f.aiMeta.usage?.totalTokens ?? '-'} tok)`),
          h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => { state.detailTab = 'ai'; render() } }, '查看完整 SSE'),
        ),
        h('pre', { className: 'a-net-studio-pre' }, f.aiMeta.assistantText),
      )
    }

    const parsedJson = tryParseJson(f.resBodyText)
    if (parsedJson) {
      if (state.resJsonAsRaw) {
        return h('pre', { className: 'a-net-studio-pre' }, JSON.stringify(parsedJson, null, 2))
      }
      return renderJsonTree(parsedJson, {
        searchQuery: state.resSearch,
        collapsedSet: state.jsonCollapsed,
        onToggle: (pk) => {
          if (state.jsonCollapsed.has(pk)) state.jsonCollapsed.delete(pk)
          else state.jsonCollapsed.add(pk)
          render()
        },
        onInspect: (info) => {
          state.decodedInspect = info
          render()
        },
        sdk,
      })
    }

    if (f.resBodyText) {
      return h('pre', { className: 'a-net-studio-pre' }, f.resBodyText)
    }
    if (f.resHex) {
      return h('pre', { className: 'a-net-studio-pre' }, f.resHex)
    }
    return h('div', { style: { color: 'var(--ns-muted-fg)', fontSize: '12px' } }, f.errorText ? `请求失败：${f.errorText}` : '(无响应正文)')
  }

  function renderSplitIoInspector(f) {
    const queryEntries = parseQueryParams(f.url)
    const reqHeaderCount = Object.keys(f.reqHeaders || {}).length
    const resHeaderCount = Object.keys(f.resHeaders || {}).length
    const reqCookieCount = parseCookies(f.reqHeaders, true).length
    const resCookieCount = parseCookies(f.resHeaders, false).length
    const resIsJson = Boolean(tryParseJson(f.resBodyText))

    const reqSubBtn = (id, label) =>
      h('button', { className: `a-net-studio-chip ${state.ioReqSub === id ? 'a-net-studio-chip-active' : ''}`, style: { height: '22px', fontSize: '11px' }, onClick: () => { state.ioReqSub = id; render() } }, label)

    const resSubBtn = (id, label) =>
      h('button', { className: `a-net-studio-chip ${state.ioResSub === id ? 'a-net-studio-chip-active' : ''}`, style: { height: '22px', fontSize: '11px' }, onClick: () => { state.ioResSub = id; render() } }, label)

    const splitRoot = h('div', { className: 'a-net-studio-split' })
    const topPct = Math.max(20, Math.min(76, state.splitRatio))

    const copyReqPayload = () => {
      if (f.reqBodyText) return copyText(prettyMaybeJson(f.reqBodyText), sdk, '已复制请求 Body')
      if (queryEntries.length > 0) return copyText(JSON.stringify(Object.fromEntries(queryEntries), null, 2), sdk, '已复制 Query 参数 JSON')
      return copyText(f.url, sdk, '已复制请求 URL')
    }

    const reqPane = h(
      'div',
      { className: 'a-net-studio-split-pane', style: { flex: `0 0 ${topPct}%` } },
      h(
        'div',
        { className: 'a-net-studio-split-head' },
        h(
          'div',
          { className: 'a-net-studio-flex-row', style: { gap: '6px' } },
          h('span', { className: 'a-net-studio-split-title' }, '↑ 入参 (Request)'),
          reqSubBtn('params', `参数/正文${queryEntries.length ? ` (${queryEntries.length})` : ''}`),
          reqSubBtn('headers', `Headers (${reqHeaderCount})`),
          reqCookieCount > 0 ? reqSubBtn('cookies', `Cookies (${reqCookieCount})`) : null,
          f.reqBodyText ? reqSubBtn('raw', 'Raw') : null,
        ),
        h(
          'button',
          { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: copyReqPayload },
          ico('copy', 11),
          '复制入参',
        ),
      ),
      h('div', { className: 'a-net-studio-split-body' }, renderRequestContent(f, state.ioReqSub)),
    )

    const handle = h('div', {
      className: 'a-net-studio-split-handle',
      title: '拖动调整入参 / 出参上下比例',
      onMouseDown: (e) => {
        e.preventDefault()
        const rect = splitRoot.getBoundingClientRect()
        if (!rect.height) return
        const onMove = (ev) => {
          const pct = Math.max(20, Math.min(76, ((ev.clientY - rect.top) / rect.height) * 100))
          state.splitRatio = Math.round(pct)
          reqPane.style.flex = `0 0 ${state.splitRatio}%`
        }
        const onUp = () => {
          window.removeEventListener('mousemove', onMove)
          window.removeEventListener('mouseup', onUp)
          savePref('split_ratio', state.splitRatio)
        }
        window.addEventListener('mousemove', onMove)
        window.addEventListener('mouseup', onUp)
      },
    })

    const resPane = h(
      'div',
      { className: 'a-net-studio-split-pane', style: { flex: '1 1 0%' } },
      h(
        'div',
        { className: 'a-net-studio-split-head' },
        h(
          'div',
          { className: 'a-net-studio-flex-row', style: { gap: '6px' } },
          h('span', { className: 'a-net-studio-split-title' }, '↓ 出参 (Response)'),
          resSubBtn('body', resIsJson ? 'JSON 响应' : `正文 (${formatBytes(f.resSize)})`),
          resSubBtn('headers', `Headers (${resHeaderCount})`),
          resCookieCount > 0 ? resSubBtn('cookies', `Cookies (${resCookieCount})`) : null,
          resSubBtn('hex', 'Hex'),
          f.resProtobuf ? resSubBtn('protobuf', 'Protobuf') : null,
        ),
        h(
          'div',
          { className: 'a-net-studio-flex-row', style: { gap: '5px' } },
          state.ioResSub === 'body' && resIsJson
            ? h('input', {
                className: 'a-net-studio-input a-net-studio-mini-input',
                'data-ns-focus': 'res-search',
                style: { width: '130px' },
                placeholder: '搜响应字段/值...',
                value: state.resSearch,
                onInput: (e) => {
                  state.resSearch = e.target.value
                  render()
                },
              })
            : null,
          state.ioResSub === 'body' && resIsJson
            ? h(
                'button',
                {
                  className: 'a-net-studio-btn a-net-studio-mini-btn',
                  onClick: () => {
                    state.resJsonAsRaw = !state.resJsonAsRaw
                    render()
                  },
                },
                state.resJsonAsRaw ? '树形' : '源码',
              )
            : null,
          h(
            'button',
            {
              className: 'a-net-studio-btn a-net-studio-mini-btn',
              onClick: () => copyText(prettyMaybeJson(f.resBodyText || f.resHex || ''), sdk, '已复制出参正文'),
            },
            ico('copy', 11),
            '复制出参',
          ),
        ),
      ),
      h('div', { className: 'a-net-studio-split-body' }, renderResponseContent(f, state.ioResSub)),
    )

    splitRoot.appendChild(reqPane)
    splitRoot.appendChild(handle)
    splitRoot.appendChild(resPane)
    return splitRoot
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
        ? h('div', { className: 'a-net-studio-banner a-net-studio-banner-ai' }, `Token 拆解：Input ${ai.usage.inputTokens} · Output ${ai.usage.outputTokens} · Cached ${ai.usage.cachedTokens || 0}`)
        : null,
      ai.reasoningText ? h('div', null, h('div', { className: 'a-net-studio-section-title' }, '思考链 / Reasoning'), h('pre', { className: 'a-net-studio-pre' }, ai.reasoningText)) : null,
      ai.assistantText ? h('div', null, h('div', { className: 'a-net-studio-section-title' }, '重组后模型输出'), h('pre', { className: 'a-net-studio-pre' }, ai.assistantText)) : null,
      ai.toolCalls && ai.toolCalls.length > 0
        ? h(
            'div',
            null,
            h('div', { className: 'a-net-studio-section-title' }, `Tool Calls (${ai.toolCalls.length})`),
            ...ai.toolCalls.map((tc) =>
              h('div', { className: 'a-net-studio-frame' }, h('div', { className: 'a-net-studio-frame-head' }, h('strong', null, tc.name || '(tool)'), tc.id || ''), h('pre', { className: 'a-net-studio-pre' }, prettyMaybeJson(tc.arguments || ''))),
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
          h('div', { className: 'a-net-studio-empty-title' }, '点击任意请求，直接看入参和出参'),
          h(
            'div',
            { className: 'a-net-studio-empty-desc' },
            '默认上下分栏同时展示 URL Query/请求体与格式化 JSON 响应树，支持字段检索、单值复制、右键屏蔽噪声域名、一键重放与 Mock。',
          ),
        ),
      )
    }

    const tabBtn = (id, label) =>
      h('button', { className: `a-net-studio-tab ${state.detailTab === id ? 'a-net-studio-tab-active' : ''}`, onClick: () => { state.detailTab = id; render() } }, label)

    let bodyEl = null
    if (state.detailTab === 'io') {
      bodyEl = renderSplitIoInspector(f)
    } else if (state.detailTab === 'req') {
      bodyEl = h(
        'div',
        { className: 'a-net-studio-detail-body' },
        h(
          'div',
          { className: 'a-net-studio-subtabs' },
          ...[['params', '参数/正文'], ['headers', `Headers (${Object.keys(f.reqHeaders || {}).length})`], ['cookies', 'Cookies'], ['raw', 'Raw']].map(([id, label]) =>
            h('button', { className: `a-net-studio-chip ${state.reqView === id ? 'a-net-studio-chip-active' : ''}`, onClick: () => { state.reqView = id; render() } }, label),
          ),
        ),
        renderRequestContent(f, state.reqView === 'body' ? 'params' : state.reqView),
      )
    } else if (state.detailTab === 'res') {
      bodyEl = h(
        'div',
        { className: 'a-net-studio-detail-body' },
        h(
          'div',
          { className: 'a-net-studio-subtabs' },
          ...[['body', '正文/JSON'], ['headers', `Headers (${Object.keys(f.resHeaders || {}).length})`], ['cookies', 'Cookies'], ['hex', 'Hex'], ...(f.resProtobuf ? [['protobuf', 'Protobuf']] : [])].map(([id, label]) =>
            h('button', { className: `a-net-studio-chip ${state.resView === id ? 'a-net-studio-chip-active' : ''}`, onClick: () => { state.resView = id; render() } }, label),
          ),
        ),
        renderResponseContent(f, state.resView),
      )
    } else if (state.detailTab === 'overview') {
      bodyEl = h(
        'div',
        { className: 'a-net-studio-detail-body' },
        h(
          'div',
          { className: 'a-net-studio-metrics' },
          h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, '状态'), h('div', { className: `a-net-studio-metric-val ${statusClass(f.statusCode)}` }, f.statusCode ? `${f.statusCode}` : f.statusText || '-')),
          h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, '总耗时'), h('div', { className: 'a-net-studio-metric-val' }, formatMs(f.durationMs))),
          h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, 'TTFB'), h('div', { className: 'a-net-studio-metric-val' }, f.timings?.ttfbMs != null ? formatMs(f.timings.ttfbMs) : '-')),
          h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, '上行 / 下行'), h('div', { className: 'a-net-studio-metric-val', style: { fontSize: '13px' } }, `${formatBytes(f.reqSize)} / ${formatBytes(f.resSize)}`)),
        ),
        h('div', { className: 'a-net-studio-section-title' }, '连接与路由溯源'),
        renderKvParamsTable([
          ['流量 ID', `${f.id} (#${f.seq})`],
          ['来源设备', sourceLabel(f)],
          ['协议 / MITM', `${f.protocol} · ${f.mitmMode}`],
          ['出站上游', f.upstreamMode || 'direct'],
          ['发起时间', formatTime(f.startedAt)],
          ['命中规则', (f.matchedRules || []).length > 0 ? f.matchedRules.map((r) => `${r.name}(${r.kind})`).join(', ') : '无'],
          ...(f.notes ? [['备注', f.notes]] : []),
        ]),
      )
    } else if (state.detailTab === 'ai') {
      bodyEl = h('div', { className: 'a-net-studio-detail-body' }, renderAiInspector(f))
    } else if (state.detailTab === 'frames') {
      const frames = f.wsFrames || []
      bodyEl = h(
        'div',
        { className: 'a-net-studio-detail-body' },
        frames.length === 0
          ? h('div', { className: 'a-net-studio-empty' }, '暂无 WebSocket / Raw TCP 帧记录')
          : h(
              'div',
              null,
              ...frames.map((fr, idx) =>
                h(
                  'div',
                  { className: 'a-net-studio-frame' },
                  h('div', { className: 'a-net-studio-frame-head' }, `#${idx + 1}`, h('strong', { style: { color: fr.dir === 'up' ? 'var(--ns-info)' : 'var(--ns-ok)' } }, fr.dir === 'up' ? '↑ UP' : '↓ DOWN'), fr.kind, formatBytes(fr.size), formatTime(fr.time)),
                  h('pre', { className: 'a-net-studio-pre' }, fr.payload || ''),
                ),
              ),
            ),
      )
    } else if (state.detailTab === 'curl') {
      const snippets = f.codeSnippets || { curl: f.curl || '' }
      const langs = [
        ['curl', 'cURL'],
        ['fetch', 'JS fetch'],
        ['python', 'Python requests'],
        ['kotlin', 'Kotlin OkHttp'],
      ]
      const activeCode = snippets[state.codeLang] || snippets.curl || f.curl || ''
      bodyEl = h(
        'div',
        { className: 'a-net-studio-detail-body' },
        h(
          'div',
          { className: 'a-net-studio-flex-row', style: { justifyContent: 'space-between', marginBottom: '10px' } },
          h(
            'div',
            { className: 'a-net-studio-flex-row', style: { gap: '6px' } },
            ...langs.map(([id, label]) =>
              h(
                'button',
                {
                  className: `a-net-studio-chip ${state.codeLang === id ? 'a-net-studio-chip-active' : ''}`,
                  onClick: () => {
                    state.codeLang = id
                    render()
                  },
                },
                label,
              ),
            ),
          ),
          h(
            'button',
            {
              className: 'a-net-studio-btn a-net-studio-btn-primary a-net-studio-mini-btn',
              onClick: () => copyText(activeCode, sdk, `已复制 ${langs.find(([k]) => k === state.codeLang)?.[1] || ''} 代码`),
            },
            ico('copy', 12),
            '复制代码',
          ),
        ),
        h('pre', { className: 'a-net-studio-pre' }, activeCode),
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
          h(
            'span',
            {
              style: { flex: '1 1 auto', cursor: 'pointer' },
              title: '点击复制完整 URL',
              onClick: () => copyText(f.url, sdk, '已复制完整 URL'),
            },
            f.url,
          ),
        ),
        // Compact 1-Line Summary Strip (replaces having to switch to Overview tab)
        h(
          'div',
          { className: 'a-net-studio-summary-strip' },
          h('span', { className: `a-net-studio-summary-pill ${statusClass(f.statusCode)}` }, f.statusCode ? `${f.statusCode} ${f.statusText || ''}`.trim() : f.statusText || 'PENDING'),
          h('span', null, formatMs(f.durationMs)),
          h('span', null, `↑${formatBytes(f.reqSize)} ↓${formatBytes(f.resSize)}`),
          h('span', { className: 'a-net-studio-summary-pill' }, sourceLabel(f)),
          h('span', { className: 'a-net-studio-summary-pill' }, f.mitmMode === 'decrypted' ? 'HTTPS 已解密' : f.mitmMode === 'passthrough' ? '透传' : f.mitmMode),
          h('span', null, formatTime(f.startedAt)),
        ),
        f.errorText
          ? h(
              'div',
              { className: 'a-net-studio-banner a-net-studio-banner-err', style: { marginBottom: 0, padding: '7px 10px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '8px', flexWrap: 'wrap' } },
              h('span', { style: { color: 'var(--ns-danger)', fontWeight: '600' } }, `异常：${f.errorText}`),
              /TLS|CA|Pinning/i.test(f.errorText) && f.host
                ? h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => quickAddDomainRule(f.host, 'decrypt_bypass') }, `放行透传 ${f.host}`)
                : null,
            )
          : null,
        h(
          'div',
          { className: 'a-net-studio-detail-actions' },
          h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => quickReplayFlow(f.id) }, ico('refresh', 12), '重放'),
          h(
            'button',
            {
              className: 'a-net-studio-btn a-net-studio-mini-btn',
              title: '批量 / 并发重放以排查偶发或耗时波动问题',
              onClick: () => {
                state.repeatDraft = { id: f.id, url: f.url, method: f.method, count: '5', intervalMs: '150', concurrency: '1', running: false, result: null }
                state.modal = 'repeat'
                render()
              },
            },
            '多次重放',
          ),
          h(
            'button',
            {
              className: 'a-net-studio-btn a-net-studio-mini-btn',
              onClick: () => {
                state.composerDraft = { method: f.method || 'GET', url: f.url || '', headersText: JSON.stringify(f.reqHeaders || {}, null, 2), body: f.reqBodyText || '' }
                state.modal = 'composer'
                render()
              },
            },
            ico('edit', 12),
            '编辑重发',
          ),
          h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => openQuickMockForFlow(f) }, ico('sliders', 12), '一键 Mock'),
          h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => copyText(f.curl || '', sdk, '已复制 cURL') }, ico('copy', 12), 'cURL'),
          h(
            'button',
            {
              className: 'a-net-studio-btn a-net-studio-mini-btn',
              onClick: async () => {
                const res = await rpc('flows.star', { id: f.id, starred: !f.starred })
                f.starred = res.starred
                const item = state.flows.find((x) => x.id === f.id)
                if (item) item.starred = res.starred
                render()
              },
            },
            ico('star', 12),
            f.starred ? '已标星' : '标星',
          ),
          sdk.chat?.insertContext
            ? h(
                'button',
                {
                  className: 'a-net-studio-btn a-net-studio-btn-ai a-net-studio-mini-btn',
                  onClick: () => {
                    sdk.chat.insertContext(buildAgentContextMarkdown(f))
                    sdk.ui?.toast?.('已将抓包详情发给智能体', 'success')
                  },
                },
                ico('spark', 12),
                '问智能体',
              )
            : null,
        ),
      ),
      h(
        'div',
        { className: 'a-net-studio-tabs' },
        tabBtn('io', '出入参'),
        tabBtn('req', '请求'),
        tabBtn('res', '响应'),
        tabBtn('overview', '概览'),
        f.aiMeta?.isAi ? tabBtn('ai', 'AI / SSE') : null,
        (f.wsFrames || []).length > 0 || f.protocol === 'ws' || f.protocol === 'wss' ? tabBtn('frames', `帧 (${(f.wsFrames || []).length})`) : null,
        tabBtn('curl', '代码'),
      ),
      bodyEl,
    )
  }

  // ── Redesigned Mobile Capture Modal ───────────────────────────────────────

  function renderMobileModal() {
    const meshOn = Boolean(state.mesh.captureProxyPort)
    const adbActive = state.adb.active || []
    const logcatActive = state.adb.logcatActive || []
    const hasAnyActive = meshOn || adbActive.length > 0 || logcatActive.length > 0

    const tabBtn = (id, label) =>
      h(
        'button',
        {
          className: `a-net-studio-tab ${state.mobileTab === id ? 'a-net-studio-tab-active' : ''}`,
          onClick: () => {
            state.mobileTab = id
            render()
            if (id === 'mesh') refreshPhoneMeshStatuses()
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
        // Device Cards
        h(
          'div',
          { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '10px' } },
          h(
            'div',
            { className: 'a-net-studio-flex-row', style: { justifyContent: 'space-between' } },
            h('strong', null, '已连接的 Android 设备'),
            h(
              'button',
              {
                className: 'a-net-studio-btn a-net-studio-mini-btn',
                onClick: async () => {
                  const res = await rpc('adb.devices')
                  state.adb = res.adb || state.adb
                  render()
                },
              },
              ico('refresh', 12),
              '刷新设备',
            ),
          ),
          !state.adb.available
            ? h('div', { style: { color: 'var(--ns-muted-fg)' } }, '当前主机未检测到 adb 命令，请安装 android-tools 或改用「Mesh 跨网」模式。')
            : devices.length === 0
              ? h('div', { style: { color: 'var(--ns-muted-fg)' } }, '暂未发现已连接设备，请插 USB 或在下方输入无线调试地址连接。')
              : h(
                  'div',
                  { style: { display: 'flex', flexDirection: 'column', gap: '10px' } },
                  ...devices.map((dev) => {
                    const busy = state.busyAdbSerial === dev.serial
                    const title = [dev.brand, dev.model].filter(Boolean).join(' ') || dev.serial
                    const caTrust = dev.caTrust || {}
                    const unpin = dev.unpin || {}
                    const unpinTargets = Array.isArray(unpin.targets) ? unpin.targets : []
                    const caReady = Boolean(caTrust.certInstalled && caTrust.overlayActive)
                    const defaultMode = dev.rootAvailable ? 'transparent' : 'logcat'
                    const selectedMode = state.selectedModeBySerial[dev.serial] || defaultMode
                    const showEnv = state.expandedEnvBySerial[dev.serial] ?? (dev.rootAvailable && !caReady)

                    return h(
                      'div',
                      { style: { display: 'flex', flexDirection: 'column', gap: '8px', padding: '11px 12px', border: '1px solid var(--ns-border)', borderRadius: '10px', background: 'var(--ns-bg)' } },
                      // Row 1: Device Identity + Compact Readiness Lights
                      h(
                        'div',
                        { className: 'a-net-studio-flex-row', style: { justifyContent: 'space-between' } },
                        h(
                          'div',
                          { style: { display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap' } },
                          h('span', { className: `a-net-studio-dot ${dev.state === 'device' ? 'a-net-studio-dot-on' : ''}` }),
                          h('strong', null, title),
                          dev.androidVersion ? h('span', { className: 'a-net-studio-pill', style: { height: '20px', fontSize: '10.5px' } }, `Android ${dev.androidVersion}`) : null,
                          dev.rootAvailable ? h('span', { className: 'a-net-studio-pill', style: { height: '20px', fontSize: '10.5px', color: 'var(--ns-ok)' } }, 'Root ✓') : null,
                          dev.rootAvailable
                            ? h('span', { className: 'a-net-studio-pill', style: { height: '20px', fontSize: '10.5px', color: caReady ? 'var(--ns-ok)' : 'var(--ns-warn)' } }, caReady ? '系统 CA ✓' : '未注系统 CA')
                            : null,
                          unpin.moduleInstalled ? h('span', { className: 'a-net-studio-pill', style: { height: '20px', fontSize: '10.5px' } }, `Unpin (${unpinTargets.length})`) : null,
                        ),
                        h('span', { style: { fontSize: '11px', fontFamily: 'var(--ns-mono)', color: 'var(--ns-muted-fg)' } }, dev.serial),
                      ),

                      // Row 2: One Clear Action Row (Mode Picker + Optional Pkg + Primary Button)
                      dev.state === 'device'
                        ? h(
                            'div',
                            { className: 'a-net-studio-flex-row', style: { flexWrap: 'wrap' } },
                            h(
                              'select',
                              {
                                className: 'a-net-studio-select',
                                style: { flex: '1 1 170px', height: '30px', fontSize: '12px' },
                                value: selectedMode,
                                onChange: (e) => {
                                  state.selectedModeBySerial[dev.serial] = e.target.value
                                  render()
                                },
                              },
                              dev.rootAvailable ? h('option', { value: 'transparent', selected: selectedMode === 'transparent' }, 'Root 透明抓包（推荐·防代理闪退）') : null,
                              h('option', { value: 'logcat', selected: selectedMode === 'logcat' }, '无 Root Logcat（免证书·测试包）'),
                              h('option', { value: 'proxy', selected: selectedMode === 'proxy' }, '常规全局代理模式'),
                              ...state.appProfiles.map((p) => {
                                const v = `profile:${p.id}`
                                return h('option', { value: v, selected: selectedMode === v }, `配置档：${p.name}`)
                              }),
                            ),
                            !selectedMode.startsWith('profile:') && (selectedMode === 'transparent' || selectedMode === 'logcat')
                              ? h('input', {
                                  className: 'a-net-studio-input',
                                  style: { flex: '1 1 160px', height: '30px', fontSize: '12px', fontFamily: 'var(--ns-mono)' },
                                  placeholder: '可选包名（留空=整机）',
                                  value: state.transparentPkgBySerial[dev.serial] || '',
                                  onInput: (e) => { state.transparentPkgBySerial[dev.serial] = e.target.value },
                                })
                              : null,
                            h(
                              'button',
                              {
                                className: 'a-net-studio-btn a-net-studio-btn-primary',
                                disabled: busy,
                                onClick: () => startSelectedModeForDevice(dev),
                              },
                              ico('play', 12),
                              '开始抓包',
                            ),
                            dev.capturing
                              ? h('button', { className: 'a-net-studio-btn a-net-studio-btn-danger', disabled: busy, onClick: () => toggleAdbCapture(dev) }, '停止代理/透明')
                              : null,
                            dev.logcatCapturing
                              ? h('button', { className: 'a-net-studio-btn a-net-studio-btn-danger', disabled: busy, onClick: () => toggleAdbLogcat(dev) }, `停止 Logcat (${dev.logcatCapturedCount || 0})`)
                              : null,
                            h(
                              'button',
                              {
                                className: 'a-net-studio-btn',
                                disabled: busy,
                                title: '网络急救：一键清空全局代理、清理残留 iptables 透明链与失效端口映射，快速恢复手机上网',
                                onClick: () => rescueAdbPhoneNetwork(dev),
                              },
                              '网络急救',
                            ),
                          )
                        : h('span', { className: 'a-net-studio-pill' }, '请在手机确认 USB/无线调试授权'),

                      // Row 3: Collapsible Cert / Module / Unpin Panel
                      dev.state === 'device'
                        ? h(
                            'div',
                            { style: { borderTop: '1px dashed var(--ns-border)', paddingTop: '6px', display: 'flex', flexDirection: 'column', gap: '6px' } },
                            h(
                              'button',
                              {
                                style: { display: 'flex', alignItems: 'center', justifyContent: 'space-between', border: 'none', background: 'transparent', color: 'var(--ns-muted-fg)', fontSize: '11.5px', cursor: 'pointer', padding: 0 },
                                onClick: () => {
                                  state.expandedEnvBySerial[dev.serial] = !showEnv
                                  render()
                                },
                              },
                              h('span', null, `${showEnv ? '▾' : '▸'} 证书 / 合集模块 / Unpin 白名单管理`),
                              !caReady && dev.rootAvailable ? h('span', { style: { color: 'var(--ns-warn)', fontWeight: '600' } }, '需注入系统 CA 以解密 HTTPS') : null,
                            ),
                            showEnv
                              ? h(
                                  'div',
                                  { style: { display: 'flex', flexDirection: 'column', gap: '8px', paddingTop: '4px' } },
                                  h(
                                    'div',
                                    { className: 'a-net-studio-flex-row' },
                                    dev.rootAvailable && !caTrust.moduleInstalled
                                      ? h('button', { className: 'a-net-studio-btn a-net-studio-btn-ok a-net-studio-mini-btn', disabled: busy, onClick: () => installModuleToAdbDevice(dev, 'capture') }, ico('shield', 12), '一键装合集模块 + 注入 CA')
                                      : null,
                                    caTrust.moduleInstalled
                                      ? h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', disabled: busy, onClick: () => installSystemCaToAdbDevice(dev) }, ico('shield', 12), caReady ? '重同步系统 CA' : '热注入系统 CA')
                                      : null,
                                    h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', disabled: busy, onClick: () => pushCaToAdbDevice(dev) }, ico('download', 12), '推送用户 CA'),
                                  ),
                                  unpin.moduleInstalled
                                    ? h(
                                        'div',
                                        { style: { display: 'flex', flexDirection: 'column', gap: '6px' } },
                                        h(
                                          'div',
                                          { className: 'a-net-studio-flex-row', style: { flexWrap: 'wrap', gap: '6px' } },
                                          h('span', { style: { fontSize: '11.5px', color: 'var(--ns-muted-fg)' } }, 'Unpin 白名单：'),
                                          unpinTargets.length === 0
                                            ? h('span', { style: { fontSize: '11px', color: 'var(--ns-muted-fg)' } }, '空（默认拒绝）')
                                            : unpinTargets.map((pkg) =>
                                                h(
                                                  'span',
                                                  { className: 'a-net-studio-pill', style: { height: '22px', fontFamily: 'var(--ns-mono)', fontSize: '11px' } },
                                                  pkg,
                                                  h('button', { style: { border: 'none', background: 'transparent', color: 'inherit', cursor: 'pointer', padding: '0 2px' }, disabled: busy, onClick: () => updateAdbUnpin(dev, 'remove', pkg, true) }, '×'),
                                                ),
                                              ),
                                        ),
                                        h(
                                          'div',
                                          { className: 'a-net-studio-flex-row' },
                                          h('input', {
                                            className: 'a-net-studio-input a-net-studio-mini-input',
                                            style: { flex: '1 1 180px' },
                                            placeholder: '输入已授权测试包名加入 Unpin 白名单',
                                            value: state.unpinInputBySerial[dev.serial] || '',
                                            onInput: (e) => { state.unpinInputBySerial[dev.serial] = e.target.value },
                                          }),
                                          h(
                                            'button',
                                            {
                                              className: 'a-net-studio-btn a-net-studio-mini-btn',
                                              disabled: busy,
                                              onClick: () => {
                                                const pkg = (state.unpinInputBySerial[dev.serial] || '').trim()
                                                if (pkg) updateAdbUnpin(dev, 'add', pkg, true)
                                              },
                                            },
                                            '加入白名单',
                                          ),
                                        ),
                                      )
                                    : null,
                                )
                              : null,
                          )
                        : null,
                    )
                  }),
                ),
        ),

        // App Capture Profiles Manager
        h(
          'div',
          { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
          h(
            'div',
            { className: 'a-net-studio-flex-row', style: { justifyContent: 'space-between' } },
            h('strong', null, `应用抓包配置档 (${state.appProfiles.length})`),
            h(
              'div',
              { className: 'a-net-studio-flex-row', style: { gap: '5px' } },
              h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => applyProfilePreset('okhttp') }, '模板：OkHttp'),
              h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => applyProfilePreset('dio') }, '模板：Flutter Dio'),
              h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => applyProfilePreset('transparent') }, '模板：Root 透明'),
            ),
          ),
          h(
            'div',
            { className: 'a-net-studio-flex-row' },
            h('input', { className: 'a-net-studio-input', style: { flex: '1 1 140px', height: '28px' }, placeholder: '配置名称', value: state.profileDraft.name, onInput: (e) => { state.profileDraft.name = e.target.value } }),
            h('input', { className: 'a-net-studio-input', style: { flex: '1 1 160px', height: '28px', fontFamily: 'var(--ns-mono)' }, placeholder: '包名（如 com.datalink.miyi）', value: state.profileDraft.packageName, onInput: (e) => { state.profileDraft.packageName = e.target.value } }),
            h(
              'select',
              { className: 'a-net-studio-select', style: { height: '28px' }, value: state.profileDraft.mode, onChange: (e) => { state.profileDraft.mode = e.target.value; render() } },
              h('option', { value: 'logcat', selected: state.profileDraft.mode === 'logcat' }, '无 Root Logcat'),
              h('option', { value: 'transparent', selected: state.profileDraft.mode === 'transparent' }, 'Root 透明'),
              h('option', { value: 'proxy', selected: state.profileDraft.mode === 'proxy' }, '全局代理'),
            ),
          ),
          state.profileDraft.mode === 'logcat'
            ? h(
                'div',
                { style: { display: 'flex', flexDirection: 'column', gap: '6px' } },
                h(
                  'div',
                  { className: 'a-net-studio-flex-row' },
                  h('input', { className: 'a-net-studio-input', style: { flex: '1 1 220px', height: '28px', fontFamily: 'var(--ns-mono)' }, placeholder: 'Logcat 标签（逗号分隔）', value: state.profileDraft.logcatTags, onInput: (e) => { state.profileDraft.logcatTags = e.target.value } }),
                  h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => { state.profileDraft.showAdvanced = !state.profileDraft.showAdvanced; render() } }, state.profileDraft.showAdvanced ? '收起正则' : '自定义正则'),
                ),
                state.profileDraft.showAdvanced
                  ? h(
                      'div',
                      { style: { display: 'flex', flexDirection: 'column', gap: '5px', padding: '8px', borderRadius: '6px', border: '1px dashed var(--ns-border)' } },
                      h('input', { className: 'a-net-studio-input a-net-studio-mini-input', style: { fontFamily: 'var(--ns-mono)' }, placeholder: 'reqRegex（例：^\\[API\\]\\s+(GET|POST)\\s+(https?://\\S+)）', value: state.profileDraft.reqRegex, onInput: (e) => { state.profileDraft.reqRegex = e.target.value } }),
                      h('input', { className: 'a-net-studio-input a-net-studio-mini-input', style: { fontFamily: 'var(--ns-mono)' }, placeholder: 'resRegex（例：^\\[API_RES\\]\\s+(\\d{3})\\s*(.*)$）', value: state.profileDraft.resRegex, onInput: (e) => { state.profileDraft.resRegex = e.target.value } }),
                      h(
                        'div',
                        { className: 'a-net-studio-flex-row' },
                        h('input', { className: 'a-net-studio-input a-net-studio-mini-input', style: { flex: '1 1 180px', fontFamily: 'var(--ns-mono)' }, placeholder: 'errRegex', value: state.profileDraft.errRegex, onInput: (e) => { state.profileDraft.errRegex = e.target.value } }),
                        h('input', { className: 'a-net-studio-input a-net-studio-mini-input', style: { flex: '1 1 140px', fontFamily: 'var(--ns-mono)' }, placeholder: 'resBodyPrefix', value: state.profileDraft.resBodyPrefix, onInput: (e) => { state.profileDraft.resBodyPrefix = e.target.value } }),
                      ),
                    )
                  : null,
              )
            : h(
                'div',
                { className: 'a-net-studio-flex-row', style: { fontSize: '12px' } },
                state.profileDraft.mode === 'transparent'
                  ? h('input', { className: 'a-net-studio-input', style: { flex: '1 1 160px', height: '28px', fontFamily: 'var(--ns-mono)' }, placeholder: '拦截端口（默认 80,443,8080）', value: state.profileDraft.ports, onInput: (e) => { state.profileDraft.ports = e.target.value } })
                  : null,
                h('label', { style: { display: 'inline-flex', alignItems: 'center', gap: '5px', cursor: 'pointer', color: 'var(--ns-muted-fg)' } }, h('input', { type: 'checkbox', checked: state.profileDraft.autoUnpin, onChange: (e) => { state.profileDraft.autoUnpin = Boolean(e.target.checked) } }), '启动时自动加入 Unpin 白名单'),
              ),
          h(
            'div',
            { className: 'a-net-studio-flex-row' },
            h('button', { className: 'a-net-studio-btn a-net-studio-btn-primary a-net-studio-mini-btn', onClick: () => saveProfileDraft() }, state.profileDraft.id ? '保存修改' : '保存配置档'),
            state.profileDraft.id ? h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => { resetProfileDraft(); render() } }, '取消') : null,
          ),
          ...state.appProfiles.map((p) => {
            const onlineDev = devices.find((d) => d.state === 'device') || null
            return h(
              'div',
              { className: 'a-net-studio-device-row', style: { padding: '7px 10px' } },
              h(
                'div',
                null,
                h('div', { style: { fontWeight: '600', fontSize: '12px' } }, `${p.name} · ${p.mode === 'logcat' ? '无Root Logcat' : p.mode === 'transparent' ? 'Root 透明' : '全局代理'}`),
                h('div', { style: { fontSize: '11px', fontFamily: 'var(--ns-mono)', color: 'var(--ns-muted-fg)' } }, p.packageName || '全部应用'),
              ),
              h(
                'div',
                { className: 'a-net-studio-flex-row', style: { gap: '5px' } },
                onlineDev ? h('button', { className: 'a-net-studio-btn a-net-studio-btn-primary a-net-studio-mini-btn', onClick: () => startAdbProfile(onlineDev, p.id) }, '启动') : null,
                h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => editAppProfile(p) }, '编辑'),
                h('button', { className: 'a-net-studio-btn a-net-studio-btn-danger a-net-studio-mini-btn', onClick: () => deleteAppProfile(p.id, p.name) }, '删除'),
              ),
            )
          }),
        ),

        // Connect Wireless ADB
        h(
          'div',
          { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
          h('strong', null, '连接无线调试设备'),
          h(
            'div',
            { className: 'a-net-studio-flex-row' },
            h('input', { className: 'a-net-studio-input', style: { flex: '1 1 220px' }, placeholder: '输入 IP:端口（如 198.51.100.42:5555）', value: state.adbConnectInput, onInput: (e) => { state.adbConnectInput = e.target.value } }),
            h(
              'button',
              {
                className: 'a-net-studio-btn',
                onClick: async () => {
                  if (!state.adbConnectInput.trim()) return
                  const res = await rpc('adb.connect', { address: state.adbConnectInput.trim() })
                  state.adb = res.adb || state.adb
                  sdk.ui?.toast?.(res.message || '连接结果已更新', res.ok ? 'success' : 'warning')
                  render()
                },
              },
              '连接 ADB',
            ),
          ),
          ...mdns.map((m) =>
            h(
              'div',
              { className: 'a-net-studio-device-row', style: { padding: '6px 10px' } },
              h('span', { style: { fontFamily: 'var(--ns-mono)', fontSize: '11.5px' } }, m.address),
              h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: async () => { const res = await rpc('adb.connect', { address: m.address }); state.adb = res.adb || state.adb; render() } }, '连接'),
            ),
          ),
        ),
      )
    } else if (state.mobileTab === 'mesh') {
      const onlinePeers = (state.mesh.peers || []).filter((p) => p.online)
      const rootAdbDevs = (state.adb.devices || []).filter((d) => d.state === 'device' && d.rootAvailable)
      bodyContent = h(
        'div',
        { style: { display: 'flex', flexDirection: 'column', gap: '12px' } },
        h(
          'div',
          { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '10px' } },
          h('strong', null, '第 1 步：本机 Mesh 抓包引流开关（无需同 Wi-Fi）'),
          h(
            'div',
            { className: 'a-net-studio-kv-grid', style: { marginBottom: 0 } },
            h('div', { className: 'a-net-studio-kv-k' }, '本机 Mesh 节点'),
            h('div', { className: 'a-net-studio-kv-v' }, `${state.mesh.deviceName || '-'} (${state.mesh.meshIp || '-'})`),
            h('div', { className: 'a-net-studio-kv-k' }, '抓包引流状态'),
            h('div', { className: 'a-net-studio-kv-v' }, meshOn ? `已接管 → 127.0.0.1:${state.mesh.captureProxyPort}` : '未开启'),
            h('div', { className: 'a-net-studio-kv-k' }, '在线 Mesh 节点'),
            h('div', { className: 'a-net-studio-kv-v' }, onlinePeers.length > 0 ? onlinePeers.map((p) => `${p.name}(${p.os})`).join(' · ') : '暂无'),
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
              meshOn ? '停止本机 Mesh 引流' : '一键开启本机 Mesh 引流',
            ),
            h('button', { className: 'a-net-studio-btn', onClick: async () => { const res = await rpc('mesh.sync'); state.mesh = res.mesh; render(); refreshPhoneMeshStatuses() } }, ico('refresh', 13), '刷新状态'),
          ),
        ),
        h(
          'div',
          { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
          h('strong', null, '第 2 步：一键切换手机 Mesh 出口至本机（自动避让共存 VPN 防 DNS 失效）'),
          rootAdbDevs.length === 0
            ? h('div', { style: { fontSize: '12px', color: 'var(--ns-muted-fg)' } }, '未检测到已连接的 Root Android 设备；可在手机 Astmora App 中手动把出口节点切到本机。')
            : h(
                'div',
                { style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
                ...rootAdbDevs.map((dev) => {
                  const pm = state.phoneMeshBySerial[dev.serial]
                  const busy = state.busyAdbSerial === dev.serial
                  const title = [dev.brand, dev.model].filter(Boolean).join(' ') || dev.serial
                  const pointingToHost = Boolean(pm?.tunExitActive && pm?.effectiveExitNodeId && pm.effectiveExitNodeId === state.mesh.selfNodeId)
                  return h(
                    'div',
                    { className: 'a-net-studio-device-row', style: { padding: '9px 11px' } },
                    h(
                      'div',
                      null,
                      h(
                        'div',
                        { style: { fontWeight: '600', display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap', fontSize: '12.5px' } },
                        title,
                        pointingToHost ? h('span', { className: 'a-net-studio-pill', style: { height: '20px', fontSize: '10.5px', color: 'var(--ns-ok)' } }, '正走本机抓包') : null,
                        pm?.coexistingVpn ? h('span', { className: 'a-net-studio-pill', style: { height: '20px', fontSize: '10.5px', color: 'var(--ns-warn)' } }, `共存 VPN: ${pm.coexistingVpn.packageName || 'tun0'}`) : null,
                      ),
                      h(
                        'div',
                        { style: { fontSize: '11px', fontFamily: 'var(--ns-mono)', color: 'var(--ns-muted-fg)', marginTop: '2px' } },
                        !pm
                          ? '正在读取手机 Mesh 状态...'
                          : !pm.reachable
                            ? '手机未运行 astmora-server (127.0.0.1:8000)'
                            : `账号: ${pm.accountHandle || '-'} · 当前出口: ${pm.effectiveExitNodeName || '未设'} · TUN: ${pm.tunExitActive ? '开启' : '关闭'}`,
                      ),
                    ),
                    h(
                      'div',
                      { className: 'a-net-studio-flex-row', style: { gap: '6px' } },
                      pointingToHost || pm?.hasBackup
                        ? h('button', { className: 'a-net-studio-btn a-net-studio-btn-danger a-net-studio-mini-btn', disabled: busy, onClick: () => togglePhoneMeshCapture(dev, 'restore') }, '恢复原出口')
                        : null,
                      !pointingToHost && pm?.reachable
                        ? h('button', { className: 'a-net-studio-btn a-net-studio-btn-primary a-net-studio-mini-btn', disabled: busy, onClick: () => togglePhoneMeshCapture(dev, 'enable') }, '切到本机抓包')
                        : null,
                    ),
                  )
                }),
              ),
        ),
      )
    } else {
      const sdkMeta = state.sdkMeta || {}
      const apkStatus = state.apkPatchStatus || {}
      const apkDraft = state.apkPatchDraft
      const apkRes = state.apkPatchResult
      const onlineDevs = (state.adb.devices || []).filter((d) => d.state === 'device')
      const activeSerial = apkDraft.serial || onlineDevs[0]?.serial || ''
      bodyContent = h(
        'div',
        { style: { display: 'flex', flexDirection: 'column', gap: '12px' } },
        h(
          'div',
          { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '10px' } },
          h(
            'div',
            { className: 'a-net-studio-flex-row', style: { justifyContent: 'space-between', flexWrap: 'wrap' } },
            h('strong', null, '方案 A：测试 APK 一键开启 HTTPS 抓包（注入调试 CA + 重签 · 原生运行）'),
            h(
              'span',
              {
                className: 'a-net-studio-pill',
                style: { height: '20px', fontSize: '10.5px', color: apkStatus.available ? '#10b981' : '#f59e0b' },
              },
              apkStatus.available ? `签名工具就绪 · CA ${apkStatus.caHash || '-'}` : '缺少 build-tools / keytool',
            ),
          ),
          h(
            'div',
            { style: { fontSize: '12px', color: 'var(--ns-muted-fg)', lineHeight: '1.6' } },
            '在电脑端为自有/已授权测试 APK 自动注入允许 system + user + 当前 net-studio CA 的 network_security_config（自动清理原 <pin-set>）并对齐重签。装到任意无 Root Android 7–17 手机原生运行即可解密 HTTPS，连系统用户证书都不用手动装。',
          ),
          h(
            'div',
            { className: 'a-net-studio-flex-row', style: { gap: '8px', flexWrap: 'wrap' } },
            h(
              'button',
              {
                className: `a-net-studio-btn a-net-studio-mini-btn ${apkDraft.sourceMode === 'adb_pull' ? 'a-net-studio-btn-primary' : ''}`,
                onClick: () => { apkDraft.sourceMode = 'adb_pull'; render() },
              },
              '从已连 ADB 手机拉取测试包',
            ),
            h(
              'button',
              {
                className: `a-net-studio-btn a-net-studio-mini-btn ${apkDraft.sourceMode === 'local_file' ? 'a-net-studio-btn-primary' : ''}`,
                onClick: () => { apkDraft.sourceMode = 'local_file'; render() },
              },
              '本机 APK 文件路径',
            ),
          ),
          apkDraft.sourceMode === 'adb_pull'
            ? h(
                'div',
                { className: 'a-net-studio-flex-row', style: { flexWrap: 'wrap' } },
                h(
                  'select',
                  {
                    className: 'a-net-studio-select',
                    style: { flex: '1 1 180px', height: '28px', fontSize: '12px' },
                    value: activeSerial,
                    onChange: (e) => { apkDraft.serial = e.target.value; render() },
                  },
                  onlineDevs.length === 0
                    ? h('option', { value: '' }, '暂无在线 ADB 设备')
                    : onlineDevs.map((d) =>
                        h(
                          'option',
                          { value: d.serial, selected: activeSerial === d.serial },
                          `${[d.brand, d.model].filter(Boolean).join(' ') || d.serial} (${d.serial})`,
                        ),
                      ),
                ),
                h('input', {
                  className: 'a-net-studio-input',
                  style: { flex: '1 1 200px', height: '28px', fontSize: '12px', fontFamily: 'var(--ns-mono)' },
                  placeholder: '输入测试包名（如 ai.astmora.pinselftest）',
                  value: apkDraft.packageName,
                  onInput: (e) => { apkDraft.packageName = e.target.value },
                }),
              )
            : h(
                'div',
                { className: 'a-net-studio-flex-row', style: { flexWrap: 'wrap' } },
                h('input', {
                  className: 'a-net-studio-input',
                  style: { flex: '1 1 320px', height: '28px', fontSize: '12px', fontFamily: 'var(--ns-mono)' },
                  placeholder: '输入宿主机 .apk 绝对路径（如 ~/Downloads/app-beta.apk）',
                  value: apkDraft.apkPath,
                  onInput: (e) => { apkDraft.apkPath = e.target.value },
                }),
                onlineDevs.length > 0
                  ? h(
                      'select',
                      {
                        className: 'a-net-studio-select',
                        style: { flex: '0 1 210px', height: '28px', fontSize: '12px' },
                        value: activeSerial,
                        onChange: (e) => { apkDraft.serial = e.target.value; render() },
                      },
                      ...onlineDevs.map((d) =>
                        h(
                          'option',
                          { value: d.serial, selected: activeSerial === d.serial },
                          `安装目标: ${[d.brand, d.model].filter(Boolean).join(' ') || d.serial}`,
                        ),
                      ),
                    )
                  : null,
              ),
          h(
            'div',
            { className: 'a-net-studio-flex-row', style: { flexWrap: 'wrap', gap: '12px', fontSize: '12px', color: 'var(--ns-muted-fg)' } },
            h(
              'label',
              { style: { display: 'inline-flex', alignItems: 'center', gap: '5px', cursor: 'pointer' } },
              h('input', { type: 'checkbox', checked: apkDraft.embedCa, onChange: (e) => { apkDraft.embedCa = Boolean(e.target.checked) } }),
              '内置当前 net-studio CA（免手动装用户证书）',
            ),
            h(
              'label',
              { style: { display: 'inline-flex', alignItems: 'center', gap: '5px', cursor: 'pointer' } },
              h('input', { type: 'checkbox', checked: apkDraft.allowCleartext, onChange: (e) => { apkDraft.allowCleartext = Boolean(e.target.checked) } }),
              '允许明文 HTTP',
            ),
            h(
              'label',
              { style: { display: 'inline-flex', alignItems: 'center', gap: '5px', cursor: 'pointer' } },
              h('input', { type: 'checkbox', checked: apkDraft.makeDebuggable, onChange: (e) => { apkDraft.makeDebuggable = Boolean(e.target.checked) } }),
              '开启 debuggable',
            ),
            onlineDevs.length > 0
              ? h(
                  'label',
                  { style: { display: 'inline-flex', alignItems: 'center', gap: '5px', cursor: 'pointer' } },
                  h('input', { type: 'checkbox', checked: apkDraft.install, onChange: (e) => { apkDraft.install = Boolean(e.target.checked); render() } }),
                  '打包后直接安装到所选设备',
                )
              : null,
            onlineDevs.length > 0 && apkDraft.install
              ? h(
                  'label',
                  { style: { display: 'inline-flex', alignItems: 'center', gap: '5px', cursor: 'pointer' } },
                  h('input', { type: 'checkbox', checked: apkDraft.reinstallClean, onChange: (e) => { apkDraft.reinstallClean = Boolean(e.target.checked) } }),
                  '安装前先卸载原签名版本',
                )
              : null,
          ),
          h(
            'div',
            { className: 'a-net-studio-flex-row', style: { gap: '8px', flexWrap: 'wrap' } },
            h(
              'button',
              {
                className: 'a-net-studio-btn a-net-studio-btn-primary a-net-studio-mini-btn',
                disabled: state.apkPatchBusy || !apkStatus.available,
                onClick: () => runApkDebugPatch(),
              },
              ico('shield', 12),
              state.apkPatchBusy ? '正在注入 CA 并重签名...' : '一键调试重打包',
            ),
            apkRes && apkRes.outputPath
              ? h(
                  'button',
                  {
                    className: 'a-net-studio-btn a-net-studio-mini-btn',
                    onClick: () => copyText(apkRes.outputPath, sdk, '已复制输出 APK 路径'),
                  },
                  ico('copy', 11),
                  '复制 APK 路径',
                )
              : null,
            apkRes && apkRes.splitCount === 1 && apkRes.outputPath
              ? h(
                  'button',
                  {
                    className: 'a-net-studio-btn a-net-studio-mini-btn',
                    onClick: () => {
                      const base = apkRes.outputPath.split('/').pop() || 'patched.apk'
                      downloadFromBackend(`/apk-patch/download?file=${encodeURIComponent(base)}`, base)
                    },
                  },
                  ico('download', 11),
                  '下载重签 APK',
                )
              : null,
          ),
          apkRes
            ? h(
                'div',
                {
                  className: `a-net-studio-banner ${apkRes.installResult && !apkRes.installResult.installed ? 'a-net-studio-banner-err' : ''}`,
                  style: { marginBottom: 0, fontSize: '12px', display: 'flex', flexDirection: 'column', gap: '6px' },
                },
                h(
                  'div',
                  { style: { fontWeight: '600' } },
                  `已生成 ${apkRes.packageName} (${formatBytes(apkRes.outputSizeBytes)}${apkRes.splitCount > 1 ? ` · 共 ${apkRes.splitCount} 个 Split APK` : ''}) · NSC ${apkRes.nscResId}${apkRes.caResId ? ` · 内置 CA ${apkRes.caResId}` : ''}${apkRes.replacedPreviousNsc ? ' · 已替换原 NSC/清理 Pinning' : ''}`,
                ),
                h('div', { style: { fontFamily: 'var(--ns-mono)', fontSize: '11px', wordBreak: 'break-all' } }, apkRes.outputPath),
                apkRes.installResult
                  ? h(
                      'div',
                      { className: 'a-net-studio-flex-row', style: { flexWrap: 'wrap', gap: '8px' } },
                      h(
                        'span',
                        null,
                        apkRes.installResult.installed
                          ? '安装状态：已成功安装到目标设备（可直接配合 Mesh 单应用 VPN 解密 HTTPS）'
                          : `安装未完成：${apkRes.installResult.hint || apkRes.installResult.output}`,
                      ),
                      apkRes.installResult.signatureConflict
                        ? h(
                            'button',
                            {
                              className: 'a-net-studio-btn a-net-studio-btn-danger a-net-studio-mini-btn',
                              disabled: state.apkPatchBusy,
                              onClick: () => runApkDebugPatch({ install: true, reinstallClean: true }),
                            },
                            '卸载原版并重新安装',
                          )
                        : null,
                    )
                  : null,
              )
            : null,
        ),
        h(
          'div',
          { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
          h('strong', null, '方案 B：无 Root Logcat 抓包（零代理 · 零证书）'),
          h('div', { style: { fontSize: '12px', color: 'var(--ns-muted-fg)' } }, '在「手机设备 / 配置档」标签选择「无 Root Logcat」或对应应用配置档，即可直接解析测试包的 OkHttp / 自定义正则日志，完全规避代理检测与证书限制。'),
        ),
        h(
          'div',
          { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
          h(
            'div',
            { className: 'a-net-studio-flex-row', style: { justifyContent: 'space-between' } },
            h('strong', null, '方案 C：App Debug SDK 明文直推'),
            sdkMeta.kotlinOkHttp ? h('button', { className: 'a-net-studio-btn a-net-studio-btn-primary a-net-studio-mini-btn', onClick: () => copyText(sdkMeta.kotlinOkHttp, sdk, '已复制 Kotlin 拦截器') }, ico('copy', 12), '复制 Kotlin 代码') : null,
          ),
          h('div', { style: { fontSize: '11.5px', fontFamily: 'var(--ns-mono)', color: 'var(--ns-muted-fg)' } }, `上报地址：${sdkMeta.localEndpoint || `http://127.0.0.1:${state.proxy.port}/_net_studio/ingest`} · 局域网：${sdkMeta.lanEndpoint || '-'}`),
          h('pre', { className: 'a-net-studio-pre', style: { maxHeight: '240px', overflow: 'auto', fontSize: '11px' } }, sdkMeta.kotlinOkHttp || '加载中...'),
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
          '手机抓包协同中心',
          h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => { state.modal = null; render() } }, ico('close', 14)),
        ),
        // Active Captures Banner
        hasAnyActive
          ? h(
              'div',
              { style: { padding: '10px 18px 0' } },
              h(
                'div',
                { className: 'a-net-studio-active-banner' },
                h('strong', { style: { fontSize: '12px', color: 'var(--ns-ok)' } }, '当前正在运行的手机抓包通道'),
                meshOn
                  ? h(
                      'div',
                      { className: 'a-net-studio-flex-row', style: { justifyContent: 'space-between', fontSize: '12px' } },
                      h('span', null, `🟢 Mesh 跨网引流 (127.0.0.1:${state.mesh.captureProxyPort})`),
                      h('button', { className: 'a-net-studio-btn a-net-studio-btn-danger a-net-studio-mini-btn', onClick: async () => { const res = await rpc('mesh.sync', { enabled: false }); state.mesh = res.mesh; updateStatusBar(); render() } }, '停止 Mesh'),
                    )
                  : null,
                ...adbActive.map((s) =>
                  h(
                    'div',
                    { className: 'a-net-studio-flex-row', style: { justifyContent: 'space-between', fontSize: '12px' } },
                    h('span', null, `🟢 ADB ${s.brand || s.model || s.serial} · ${s.mode === 'transparent' ? 'Root 透明抓包' : '全局代理'}${s.packageName ? ` (${s.packageName})` : ''}`),
                    h('button', { className: 'a-net-studio-btn a-net-studio-btn-danger a-net-studio-mini-btn', onClick: () => toggleAdbCapture({ serial: s.serial, capturing: true, brand: s.brand, model: s.model }) }, '停止并还原'),
                  ),
                ),
                ...logcatActive.map((s) =>
                  h(
                    'div',
                    { className: 'a-net-studio-flex-row', style: { justifyContent: 'space-between', fontSize: '12px' } },
                    h('span', null, `🟢 无 Root Logcat · ${s.profileName || s.packageName || s.serial} (已捕获 ${s.capturedCount || 0} 条)`),
                    h('button', { className: 'a-net-studio-btn a-net-studio-btn-danger a-net-studio-mini-btn', onClick: () => toggleAdbLogcat({ serial: s.serial, logcatCapturing: true }) }, '停止 Logcat'),
                  ),
                ),
              ),
            )
          : null,
        h(
          'div',
          { className: 'a-net-studio-tabs' },
          tabBtn('adb', `手机设备 / 配置档 (${(state.adb.devices || []).length})`),
          tabBtn('mesh', `Mesh 跨网${meshOn ? ' ●' : ''}`),
          tabBtn('noroot', '无 Root (APK 注入 / Logcat / SDK)'),
        ),
        h('div', { className: 'a-net-studio-modal-body' }, bodyContent),
      ),
    )
  }

  // ── Dedicated Settings, CA & Root Modules Modal ───────────────────────────

  function renderSettingsModal() {
    const ca = state.caMeta
    const qrNode = ca?.qrSvg ? parseSvgSafe(ca.qrSvg) : null
    const onlineDev = (state.adb.devices || []).find((d) => d.state === 'device') || null

    return h(
      'div',
      { className: 'a-net-studio-backdrop', onClick: () => { state.modal = null; render() } },
      h(
        'div',
        { className: 'a-net-studio-modal', onClick: (e) => e.stopPropagation() },
        h(
          'div',
          { className: 'a-net-studio-modal-head' },
          '代理设置 · 调试 CA 证书 · Android Root 模块',
          h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => { state.modal = null; render() } }, ico('close', 14)),
        ),
        h(
          'div',
          { className: 'a-net-studio-modal-body' },
          // 1. Proxy & MITM Strategy
          h(
            'div',
            { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '10px' } },
            h('strong', null, 'HTTPS 解密与上游出站策略'),
            h(
              'div',
              { className: 'a-net-studio-flex-row' },
              h('span', { style: { fontSize: '12px', color: 'var(--ns-muted-fg)', minWidth: '84px' } }, 'HTTPS 解密：'),
              h(
                'select',
                {
                  className: 'a-net-studio-select',
                  style: { flex: '1 1 200px' },
                  value: state.settings.mitmMode,
                  onChange: async (e) => {
                    const res = await rpc('settings.update', { mitmMode: e.target.value })
                    state.settings = res.settings
                    sdk.ui?.toast?.('已更新 HTTPS 解密策略', 'info')
                    render()
                  },
                },
                h('option', { value: 'all_except_bypass', selected: state.settings.mitmMode === 'all_except_bypass' }, '智能解密（推荐 · 拒签自动透传防断网）'),
                h('option', { value: 'whitelist', selected: state.settings.mitmMode === 'whitelist' }, '仅解密白名单域名'),
                h('option', { value: 'passthrough_only', selected: state.settings.mitmMode === 'passthrough_only' }, '纯透传观测（不解密正文）'),
              ),
            ),
            h(
              'div',
              { className: 'a-net-studio-flex-row' },
              h('span', { style: { fontSize: '12px', color: 'var(--ns-muted-fg)', minWidth: '84px' } }, '出站上游：'),
              h(
                'select',
                {
                  className: 'a-net-studio-select',
                  style: { flex: '1 1 200px' },
                  value: state.settings.upstreamMode,
                  onChange: async (e) => {
                    const res = await rpc('settings.update', { upstreamMode: e.target.value })
                    state.settings = res.settings
                    sdk.ui?.toast?.('已更新上游出站策略', 'info')
                    render()
                  },
                },
                h('option', { value: 'direct', selected: state.settings.upstreamMode === 'direct' }, '直连互联网'),
                h('option', { value: 'mesh_exit', selected: state.settings.upstreamMode === 'mesh_exit' }, state.mesh.exitProxyActive ? `串联本机 Mesh 出口 (${state.mesh.effectiveExitNodeName || state.mesh.exitProxyAddr})` : '串联本机 Mesh 出口'),
                h('option', { value: 'custom_proxy', selected: state.settings.upstreamMode === 'custom_proxy' }, '自定义上游代理'),
              ),
            ),
            h(
              'div',
              { className: 'a-net-studio-flex-row' },
              h('span', { style: { fontSize: '12px', color: 'var(--ns-muted-fg)', minWidth: '84px' } }, '监听地址：'),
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
              h('input', {
                className: 'a-net-studio-input',
                style: { flex: '1 1 160px' },
                placeholder: '自定义上游 http://127.0.0.1:7890',
                value: state.settings.customUpstreamProxy || '',
                onChange: async (e) => {
                  const res = await rpc('settings.update', { customUpstreamProxy: e.target.value })
                  state.settings = res.settings
                },
              }),
            ),
            h(
              'div',
              { className: 'a-net-studio-flex-row' },
              h(
                'button',
                {
                  className: `a-net-studio-btn a-net-studio-mini-btn ${state.settings.autoBypassPinning !== false ? 'a-net-studio-btn-ok' : ''}`,
                  onClick: async () => {
                    const res = await rpc('settings.update', { autoBypassPinning: state.settings.autoBypassPinning === false })
                    state.settings = res.settings
                    render()
                  },
                },
                state.settings.autoBypassPinning !== false ? '拒签自动透传：开启' : '拒签自动透传：关闭',
              ),
              (state.proxy.autoBypassHosts || []).length > 0
                ? h(
                    'button',
                    {
                      className: 'a-net-studio-btn a-net-studio-mini-btn',
                      onClick: async () => {
                        const res = await rpc('mitm.clearAutoBypass')
                        state.proxy = res.proxy
                        sdk.ui?.toast?.('已清空自动透传缓存', 'info')
                        render()
                      },
                    },
                    `清空自动透传缓存 (${state.proxy.autoBypassHosts.length})`,
                  )
                : null,
            ),
          ),

          // 2. Local Debug CA
          h(
            'div',
            { className: 'a-net-studio-card' },
            h('div', { style: { fontWeight: '700', marginBottom: '10px' } }, '本机调试 Root CA 证书'),
            h(
              'div',
              { className: 'a-net-studio-qr-box' },
              qrNode ? h('div', { className: 'a-net-studio-qr-svg' }, qrNode) : null,
              h(
                'div',
                { style: { flex: '1 1 260px', display: 'flex', flexDirection: 'column', gap: '8px' } },
                h('div', { style: { fontSize: '12px', color: 'var(--ns-muted-fg)' } }, '挂代理的手机可直接访问 http://net-studio.ca/ 下载证书，或下载后安装；Root 设备推荐直接使用下方合集模块热注入系统信任库。'),
                h(
                  'div',
                  { className: 'a-net-studio-flex-row' },
                  h('button', { className: 'a-net-studio-btn a-net-studio-btn-primary a-net-studio-mini-btn', onClick: () => downloadFromBackend('/ca/cert.crt', 'astmora-net-studio-ca.crt') }, ico('download', 12), '下载 .crt'),
                  h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => downloadFromBackend('/ca/cert.pem', 'astmora-net-studio-ca.pem') }, ico('download', 12), '下载 .pem'),
                  h(
                    'button',
                    {
                      className: 'a-net-studio-btn a-net-studio-btn-danger a-net-studio-mini-btn',
                      onClick: async () => {
                        const res = await rpc('ca.regenerate')
                        state.caMeta = res.ca
                        sdk.ui?.toast?.('已重置调试 CA，请重新注入/安装', 'warning')
                        render()
                      },
                    },
                    '重置 CA',
                  ),
                ),
                ca ? h('div', { style: { fontFamily: 'var(--ns-mono)', fontSize: '11px', color: 'var(--ns-muted-fg)', wordBreak: 'break-all' } }, `Android Hash: ${ca.androidCertFilename || '-'} · SHA-256: ${ca.sha256Fingerprint}`) : null,
              ),
            ),
          ),

          // 3. Android Root Modules (Unified + Standalone)
          h(
            'div',
            { className: 'a-net-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
            h('strong', null, 'Android Root 抓包模块（Magisk / KernelSU / APatch 通用）'),
            ...(state.moduleArtifacts || []).map((mod) => {
              const busy = onlineDev && state.busyAdbSerial === onlineDev.serial
              return h(
                'div',
                { className: 'a-net-studio-device-row', style: { padding: '8px 10px' } },
                h(
                  'div',
                  null,
                  h(
                    'div',
                    { style: { fontWeight: '600', display: 'flex', alignItems: 'center', gap: '6px', flexWrap: 'wrap', fontSize: '12.5px' } },
                    mod.title,
                    h('span', { className: 'a-net-studio-pill', style: { height: '20px', fontSize: '10.5px', fontFamily: 'var(--ns-mono)' } }, `${mod.filename} (${formatBytes(mod.sizeBytes)})`),
                  ),
                  h('div', { style: { fontSize: '11.5px', color: 'var(--ns-muted-fg)', marginTop: '2px' } }, mod.description),
                ),
                h(
                  'div',
                  { className: 'a-net-studio-flex-row', style: { gap: '5px' } },
                  mod.available ? h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => downloadFromBackend(`/modules/${mod.filename}`, mod.filename) }, ico('download', 11), '下载') : null,
                  mod.available && onlineDev ? h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', disabled: busy, onClick: () => pushModuleToAdbDevice(onlineDev, mod.kind) }, '推到手机') : null,
                  mod.available && onlineDev && onlineDev.rootAvailable ? h('button', { className: 'a-net-studio-btn a-net-studio-btn-primary a-net-studio-mini-btn', disabled: busy, onClick: () => installModuleToAdbDevice(onlineDev, mod.kind) }, '一键部署') : null,
                ),
              )
            }),
          ),
        ),
      ),
    )
  }

  // ── Rules/Scripts, Composer, Breakpoint, Diff Modals ──────────────────────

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
          h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => { state.modal = null; render() } }, ico('close', 14)),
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
                      { className: 'a-net-studio-select', value: d.kind, onChange: (e) => { d.kind = e.target.value; render() } },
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
                    ? h('div', { style: { display: 'flex', flexDirection: 'column', gap: '6px' } }, h('input', { className: 'a-net-studio-input', placeholder: '状态码，如 200', value: d.statusCode, onInput: (e) => { d.statusCode = e.target.value } }), h('textarea', { className: 'a-net-studio-textarea', rows: 4, value: d.body, onInput: (e) => { d.body = e.target.value } }))
                    : null,
                  d.kind === 'map_remote' ? h('input', { className: 'a-net-studio-input', placeholder: '转发目标 URL，如 http://127.0.0.1:8080/api', value: d.targetUrl, onInput: (e) => { d.targetUrl = e.target.value } }) : null,
                  d.kind === 'rewrite'
                    ? h('div', { className: 'a-net-studio-flex-row' }, h('input', { className: 'a-net-studio-input', placeholder: '注入请求 Header 名', value: d.setHeaderKey, onInput: (e) => { d.setHeaderKey = e.target.value } }), h('input', { className: 'a-net-studio-input', placeholder: 'Header 值', style: { flex: '1 1 160px' }, value: d.setHeaderVal, onInput: (e) => { d.setHeaderVal = e.target.value } }))
                    : null,
                  d.kind === 'breakpoint'
                    ? h('select', { className: 'a-net-studio-select', value: d.phase, onChange: (e) => { d.phase = e.target.value } }, h('option', { value: 'request', selected: d.phase === 'request' }, '请求发送前暂停'), h('option', { value: 'response', selected: d.phase === 'response' }, '响应返回前暂停'))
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
                        const res = await rpc('rules.upsert', { name: d.name || `${d.kind} ${d.host || '*'}`, kind: d.kind, enabled: true, match: { host: d.host || '*', pathContains: d.pathContains || '' }, action })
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
                      h('div', { style: { fontWeight: '600', display: 'flex', alignItems: 'center', gap: '6px' } }, h('span', { className: `a-net-studio-dot ${r.enabled ? 'a-net-studio-dot-on' : ''}` }), r.name, h('span', { className: 'a-net-studio-pill', style: { height: '20px', fontSize: '10.5px' } }, r.kind)),
                      h('div', { style: { fontSize: '11px', color: 'var(--ns-muted-fg)', fontFamily: 'var(--ns-mono)', marginTop: '2px' } }, `${JSON.stringify(r.match)} · 命中 ${r.hitCount} 次`),
                    ),
                    h(
                      'div',
                      { className: 'a-net-studio-flex-row' },
                      h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: async () => { const res = await rpc('rules.upsert', { ...r, enabled: !r.enabled }); state.rules = res.items || []; render() } }, r.enabled ? '停用' : '启用'),
                      h('button', { className: 'a-net-studio-btn a-net-studio-btn-danger a-net-studio-mini-btn', onClick: async () => { const res = await rpc('rules.delete', { id: r.id }); state.rules = res.items || []; render() } }, '删除'),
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
                  h('div', { style: { fontWeight: '700' } }, '新增 JS 拦截脚本'),
                  h('div', { className: 'a-net-studio-flex-row' }, h('input', { className: 'a-net-studio-input', placeholder: '脚本名称', value: s.name, onInput: (e) => { s.name = e.target.value } }), h('input', { className: 'a-net-studio-input', placeholder: '匹配域名，如 *.example.com', value: s.matchHost, onInput: (e) => { s.matchHost = e.target.value } })),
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
                    h('div', null, h('div', { style: { fontWeight: '600', display: 'flex', alignItems: 'center', gap: '6px' } }, h('span', { className: `a-net-studio-dot ${sc.enabled ? 'a-net-studio-dot-on' : ''}` }), `${sc.name} (${sc.matchHost})`), h('div', { style: { fontSize: '11px', color: sc.lastError ? 'var(--ns-danger)' : 'var(--ns-muted-fg)', marginTop: '2px' } }, sc.lastError ? `最近错误：${sc.lastError}` : `执行 ${sc.hitCount} 次`)),
                    h('div', { className: 'a-net-studio-flex-row' }, h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: async () => { const res = await rpc('scripts.upsert', { ...sc, enabled: !sc.enabled }); state.scripts = res.items || []; render() } }, sc.enabled ? '停用' : '启用'), h('button', { className: 'a-net-studio-btn a-net-studio-btn-danger a-net-studio-mini-btn', onClick: async () => { const res = await rpc('scripts.delete', { id: sc.id }); state.scripts = res.items || []; render() } }, '删除')),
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
        h('div', { className: 'a-net-studio-modal-head' }, 'Composer 请求构造与重发', h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => { state.modal = null; render() } }, ico('close', 14))),
        h(
          'div',
          { className: 'a-net-studio-modal-body' },
          h(
            'div',
            { className: 'a-net-studio-flex-row' },
            h('select', { className: 'a-net-studio-select', value: c.method, onChange: (e) => { c.method = e.target.value } }, ...['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'].map((m) => h('option', { value: m, selected: c.method === m }, m))),
            h('input', { className: 'a-net-studio-input', style: { flex: '1 1 320px' }, placeholder: 'https://api.example.com/v1/demo', value: c.url, onInput: (e) => { c.url = e.target.value } }),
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
        h('div', { className: 'a-net-studio-modal-head' }, `断点已暂停 (${bp.phase === 'response' ? '响应阶段' : '请求阶段'})`, h('span', { className: 'a-net-studio-pill' }, bp.snapshot?.url || '')),
        h(
          'div',
          { className: 'a-net-studio-modal-body' },
          bp.phase === 'response' ? h('input', { className: 'a-net-studio-input', value: state.bpStatusText, onInput: (e) => { state.bpStatusText = e.target.value } }) : null,
          h('div', { className: 'a-net-studio-section-title' }, 'Headers (可编辑 JSON)'),
          h('textarea', { className: 'a-net-studio-textarea', rows: 5, value: state.bpHeadersText, onInput: (e) => { state.bpHeadersText = e.target.value } }),
          h('div', { className: 'a-net-studio-section-title' }, 'Body (可编辑)'),
          h('textarea', { className: 'a-net-studio-textarea', rows: 7, value: state.bpBodyText, onInput: (e) => { state.bpBodyText = e.target.value } }),
        ),
        h(
          'div',
          { className: 'a-net-studio-modal-foot' },
          h('button', { className: 'a-net-studio-btn a-net-studio-btn-danger', onClick: async () => { await rpc('breakpoints.resolve', { id: bp.id, action: 'abort' }); state.activeBp = null; state.modal = null; render() } }, '中止请求'),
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
                await rpc('breakpoints.resolve', { id: bp.id, action: 'resume', patch: { statusCode: bp.phase === 'response' ? Number(state.bpStatusText) || 200 : undefined, headers, body: state.bpBodyText } })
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
                h('div', { className: `a-net-studio-diff-${it.kind}` }, `${it.kind === 'added' ? '+' : it.kind === 'removed' ? '-' : '~'} ${it.path || it.header}: `, it.before !== undefined ? `旧=${JSON.stringify(it.before)} ` : '', it.after !== undefined ? `新=${JSON.stringify(it.after)}` : ''),
              ),
            ),
      )

    return h(
      'div',
      { className: 'a-net-studio-backdrop', onClick: () => { state.modal = null; render() } },
      h(
        'div',
        { className: 'a-net-studio-modal', onClick: (e) => e.stopPropagation() },
        h('div', { className: 'a-net-studio-modal-head' }, `语义 Diff 对比 (#${d.left.seq} vs #${d.right.seq})`, h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => { state.modal = null; render() } }, ico('close', 14))),
        h(
          'div',
          { className: 'a-net-studio-modal-body' },
          h('div', { className: 'a-net-studio-banner' }, `状态：${d.left.statusCode} → ${d.right.statusCode} · 耗时变化：${d.summary.durationDeltaMs >= 0 ? '+' : ''}${d.summary.durationDeltaMs}ms · 隔离易变字段：${d.summary.ignoredVolatileCount} 项`),
          renderDiffList('响应体 JSON 差异', d.resBody.diffs),
          renderDiffList('请求体 JSON 差异', d.reqBody.diffs),
          renderDiffList('响应 Headers 差异', d.resHeaders.diffs),
          renderDiffList('请求 Headers 差异', d.reqHeaders.diffs),
        ),
      ),
    )
  }

  function renderDecodedInspectModal() {
    const info = state.decodedInspect
    if (!info) return null
    return h(
      'div',
      { className: 'a-net-studio-backdrop', onClick: () => { state.decodedInspect = null; render() } },
      h(
        'div',
        { className: 'a-net-studio-modal', style: { width: 'min(560px, 100%)' }, onClick: (e) => e.stopPropagation() },
        h(
          'div',
          { className: 'a-net-studio-modal-head' },
          info.title || '解码详情',
          h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => { state.decodedInspect = null; render() } }, ico('close', 14)),
        ),
        h(
          'div',
          { className: 'a-net-studio-modal-body' },
          info.kind === 'jwt'
            ? h(
                'div',
                { style: { display: 'flex', flexDirection: 'column', gap: '10px' } },
                info.expText || info.iatText
                  ? h(
                      'div',
                      { className: `a-net-studio-banner ${info.expired ? 'a-net-studio-banner-err' : ''}`, style: { marginBottom: 0 } },
                      `${info.iatText ? `签发时间：${info.iatText}  ` : ''}${info.expText ? `过期时间：${info.expText} (${info.expired ? '已过期' : '有效'})` : ''}`,
                    )
                  : null,
                h('div', { className: 'a-net-studio-section-title', style: { marginTop: 0 } }, 'Header'),
                h('pre', { className: 'a-net-studio-pre' }, JSON.stringify(info.header, null, 2)),
                h(
                  'div',
                  { className: 'a-net-studio-flex-row', style: { justifyContent: 'space-between' } },
                  h('div', { className: 'a-net-studio-section-title', style: { margin: 0 } }, 'Payload'),
                  h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => copyText(info.payloadText, sdk, '已复制 JWT Payload') }, ico('copy', 11), '复制 Payload'),
                ),
                h('pre', { className: 'a-net-studio-pre' }, info.payloadText),
              )
            : h(
                'div',
                { style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
                h(
                  'div',
                  { className: 'a-net-studio-flex-row', style: { justifyContent: 'space-between' } },
                  h('div', { className: 'a-net-studio-section-title', style: { margin: 0 } }, 'Base64 解码原文'),
                  h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => copyText(info.text, sdk, '已复制解码结果') }, ico('copy', 11), '复制'),
                ),
                h('pre', { className: 'a-net-studio-pre' }, prettyMaybeJson(info.text)),
              ),
        ),
      ),
    )
  }

  function renderRepeatModal() {
    const r = state.repeatDraft
    const res = r.result
    return h(
      'div',
      { className: 'a-net-studio-backdrop', onClick: () => { state.modal = null; render() } },
      h(
        'div',
        { className: 'a-net-studio-modal', style: { width: 'min(620px, 100%)' }, onClick: (e) => e.stopPropagation() },
        h(
          'div',
          { className: 'a-net-studio-modal-head' },
          '高级批量 / 并发重放',
          h('button', { className: 'a-net-studio-btn a-net-studio-mini-btn', onClick: () => { state.modal = null; render() } }, ico('close', 14)),
        ),
        h(
          'div',
          { className: 'a-net-studio-modal-body' },
          h(
            'div',
            { className: 'a-net-studio-banner', style: { marginBottom: 0, fontFamily: 'var(--ns-mono)', wordBreak: 'break-all' } },
            `${r.method} ${r.url}`,
          ),
          h(
            'div',
            { className: 'a-net-studio-flex-row' },
            h('label', { style: { fontSize: '12px', color: 'var(--ns-muted-fg)' } }, '重放次数 (1-30):'),
            h('input', { className: 'a-net-studio-input', style: { width: '74px' }, type: 'number', min: '1', max: '30', value: r.count, onInput: (e) => { r.count = e.target.value } }),
            h('label', { style: { fontSize: '12px', color: 'var(--ns-muted-fg)' } }, '间隔 (ms):'),
            h('input', { className: 'a-net-studio-input', style: { width: '84px' }, type: 'number', min: '0', max: '5000', value: r.intervalMs, onInput: (e) => { r.intervalMs = e.target.value } }),
            h('label', { style: { fontSize: '12px', color: 'var(--ns-muted-fg)' } }, '并发 (1-5):'),
            h('input', { className: 'a-net-studio-input', style: { width: '68px' }, type: 'number', min: '1', max: '5', value: r.concurrency, onInput: (e) => { r.concurrency = e.target.value } }),
          ),
          res
            ? h(
                'div',
                { style: { display: 'flex', flexDirection: 'column', gap: '8px' } },
                h(
                  'div',
                  { className: 'a-net-studio-metrics', style: { marginBottom: 0 } },
                  h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, '成功 / 失败'), h('div', { className: 'a-net-studio-metric-val', style: { color: res.failed ? 'var(--ns-warn)' : 'var(--ns-ok)' } }, `${res.succeeded} / ${res.failed}`)),
                  h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, '均值耗时'), h('div', { className: 'a-net-studio-metric-val' }, formatMs(res.avgMs))),
                  h('div', { className: 'a-net-studio-metric-card' }, h('div', { className: 'a-net-studio-metric-label' }, '最快 / 最慢'), h('div', { className: 'a-net-studio-metric-val', style: { fontSize: '13px' } }, `${formatMs(res.minMs)} / ${formatMs(res.maxMs)}`)),
                ),
                h(
                  'div',
                  { style: { display: 'flex', flexDirection: 'column', gap: '4px', maxHeight: '220px', overflowY: 'auto' } },
                  ...(res.items || []).map((it) =>
                    h(
                      'div',
                      {
                        className: 'a-net-studio-device-row',
                        style: { padding: '6px 10px', cursor: it.id ? 'pointer' : 'default', fontFamily: 'var(--ns-mono)', fontSize: '11.5px' },
                        onClick: () => {
                          if (!it.id) return
                          state.modal = null
                          loadSelectedFlow(it.id)
                        },
                      },
                      h('span', null, `第 ${it.run} 次 ${it.seq ? `(#${it.seq})` : ''}`),
                      h('span', { className: statusClass(it.statusCode), style: { fontWeight: '700' } }, it.errorText ? `ERR: ${it.errorText.slice(0, 35)}` : `HTTP ${it.statusCode}`),
                      h('span', { style: { color: 'var(--ns-muted-fg)' } }, `${formatMs(it.durationMs)} · ${formatBytes(it.resSize)}`),
                    ),
                  ),
                ),
              )
            : null,
        ),
        h(
          'div',
          { className: 'a-net-studio-modal-foot' },
          h('button', { className: 'a-net-studio-btn', onClick: () => { state.modal = null; render() } }, '关闭'),
          h(
            'button',
            {
              className: 'a-net-studio-btn a-net-studio-btn-primary',
              disabled: r.running,
              onClick: async () => {
                r.running = true
                r.result = null
                render()
                try {
                  const out = await rpc('flows.repeat', {
                    id: r.id,
                    count: Number(r.count) || 5,
                    intervalMs: Number(r.intervalMs) || 0,
                    concurrency: Number(r.concurrency) || 1,
                  })
                  r.result = out
                  await refreshFlowListOnly()
                  sdk.ui?.toast?.(`重放完成：${out.succeeded}/${out.count} 成功，均值 ${out.avgMs}ms`, out.failed ? 'warning' : 'success')
                } catch (err) {
                  sdk.ui?.toast?.(`批量重放失败：${err?.message || err}`, 'error')
                } finally {
                  r.running = false
                  render()
                }
              },
            },
            r.running ? '重放执行中...' : '开始批量重放',
          ),
        ),
      ),
    )
  }

  function render() {
    if (destroyed) return
    const activeEl = document.activeElement
    const focusId = activeEl && root.contains(activeEl) ? activeEl.getAttribute('data-ns-focus') : null
    const selStart = focusId && typeof activeEl.selectionStart === 'number' ? activeEl.selectionStart : null
    const selEnd = focusId && typeof activeEl.selectionEnd === 'number' ? activeEl.selectionEnd : null

    root.innerHTML = ''
    root.appendChild(renderTopBar())
    root.appendChild(renderFilterBar())
    root.appendChild(
      h(
        'div',
        { className: `a-net-studio-main ${state.sidebarOpen ? '' : 'a-net-studio-main-nosidebar'}` },
        renderSidebar(),
        renderFlowList(),
        renderDetailPane(),
      ),
    )
    if (state.ctxMenu) root.appendChild(renderContextMenu())
    if (state.modal === 'mobile') root.appendChild(renderMobileModal())
    else if (state.modal === 'settings') root.appendChild(renderSettingsModal())
    else if (state.modal === 'rules') root.appendChild(renderRulesAndScriptsModal())
    else if (state.modal === 'composer') root.appendChild(renderComposerModal())
    else if (state.modal === 'repeat') root.appendChild(renderRepeatModal())
    else if (state.modal === 'breakpoint') {
      const m = renderBreakpointModal()
      if (m) root.appendChild(m)
    } else if (state.modal === 'diff') {
      const m = renderDiffModal()
      if (m) root.appendChild(m)
    }
    if (state.decodedInspect) root.appendChild(renderDecodedInspectModal())

    if (focusId) {
      const next = root.querySelector(`[data-ns-focus="${focusId}"]`)
      if (next) {
        next.focus()
        if (selStart !== null && typeof next.setSelectionRange === 'function') {
          try {
            next.setSelectionRange(selStart, selEnd ?? selStart)
          } catch {
            // ignore non-selectable input types
          }
        }
      }
    }
  }

  const onWindowClick = () => {
    if (state.ctxMenu) {
      state.ctxMenu = null
      render()
    }
  }

  const onKeyDown = (e) => {
    if (e.key === 'Escape') {
      if (state.decodedInspect) {
        state.decodedInspect = null
        render()
        return
      }
      if (state.ctxMenu) {
        state.ctxMenu = null
        render()
        return
      }
      if (state.modal && state.modal !== 'breakpoint') {
        state.modal = null
        render()
        return
      }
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
  window.addEventListener('click', onWindowClick)
  window.addEventListener('keydown', onKeyDown)

  render()
  refreshStatusAndList()
  connectSse()
  pollTimer = setInterval(() => {
    if (!state.sseConnected && !destroyed) refreshFlowListOnly()
  }, 4000)

  return () => {
    destroyed = true
    window.removeEventListener('click', onWindowClick)
    window.removeEventListener('keydown', onKeyDown)
    if (sseAbort) sseAbort.abort()
    clearTimeout(searchTimer)
    clearInterval(pollTimer)
    sdk.ui?.clearStatusBar?.('net-studio-live')
  }
}
