/**
 * Zero-Root Android OkHttp Logcat Capture Engine for Astmora Net Studio.
 *
 * Streams `adb -s <serial> logcat -v threadtime` (NO root, NO http_proxy, NO VPN, NO CA cert)
 * and parses both standard OkHttp `HttpLoggingInterceptor` logs and custom OkHttp tag formats
 * into full `net-studio` flows (headers, request/response bodies, duration, status, errors).
 */

import { execFile, spawn } from 'node:child_process'
import { validatePackageName, validateSerial } from './adb.mjs'

const DEFAULT_LOGCAT_TAGS = ['okhttp', 'OkHttp', 'okhttp.OkHttpClient']

function runAdbQuick(args, timeoutMs = 5000) {
  return new Promise((resolve, reject) => {
    execFile('adb', args, { timeout: timeoutMs, maxBuffer: 1024 * 1024 }, (err, stdout, stderr) => {
      if (err) {
        reject(new Error(String(stderr || err.message || err).trim() || 'adb failed'))
        return
      }
      resolve({ stdout: String(stdout || ''), stderr: String(stderr || '') })
    })
  })
}

/**
 * Parses an `adb logcat -v threadtime` line:
 * `01-01 02:40:31.763 10072 13270 I okhttp  : --> GET http://...`
 * Preserves leading spaces inside `message` after `: ` so custom prefixes like ` body:{` are distinguishable.
 */
export function parseLogcatThreadtimeLine(rawLine, refYear = new Date().getFullYear()) {
  const line = String(rawLine || '').replace(/\r$/, '')
  const m = /^(\d{2})-(\d{2})\s+(\d{2}):(\d{2}):(\d{2})\.(\d{3})\s+(\d+)\s+(\d+)\s+([VDIWEFA])\s+([^:]+?)\s*:\s?(.*)$/.exec(line)
  if (!m) return null
  const month = Number.parseInt(m[1], 10) - 1
  const day = Number.parseInt(m[2], 10)
  const hour = Number.parseInt(m[3], 10)
  const min = Number.parseInt(m[4], 10)
  const sec = Number.parseInt(m[5], 10)
  const ms = Number.parseInt(m[6], 10)
  const ts = new Date(refYear, month, day, hour, min, sec, ms).getTime()
  return {
    ts,
    pid: Number.parseInt(m[7], 10),
    tid: Number.parseInt(m[8], 10),
    level: m[9],
    tag: m[10].trim(),
    message: m[11],
  }
}

function updateJsonBraceBalance(state, text) {
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i]
    if (state.inString) {
      if (state.escaped) {
        state.escaped = false
      } else if (ch === '\\') {
        state.escaped = true
      } else if (ch === '"') {
        state.inString = false
      }
      continue
    }
    if (ch === '"') {
      state.inString = true
    } else if (ch === '{' || ch === '[') {
      state.depth += 1
      state.started = true
    } else if (ch === '}' || ch === ']') {
      state.depth -= 1
    }
  }
}

function parseUrlParts(rawUrl) {
  try {
    const u = new URL(rawUrl)
    const scheme = u.protocol.replace(':', '').toLowerCase()
    const port = Number(u.port) || (scheme === 'https' ? 443 : 80)
    return {
      scheme,
      protocol: scheme === 'https' ? 'https' : 'http',
      host: u.hostname,
      port,
      path: `${u.pathname}${u.search}`,
      url: rawUrl,
    }
  } catch {
    return {
      scheme: 'http',
      protocol: 'http',
      host: '',
      port: 80,
      path: '/',
      url: rawUrl,
    }
  }
}

export function compileCustomPatterns(raw = null) {
  if (!raw || typeof raw !== 'object') return null
  const reqStr = String(raw.reqRegex || '').trim()
  const resStr = String(raw.resRegex || '').trim()
  const errStr = String(raw.errRegex || '').trim()
  const resBodyPrefix = String(raw.resBodyPrefix || '')
  if (!reqStr && !resStr && !errStr && !resBodyPrefix) return null
  return {
    reqRegex: reqStr ? new RegExp(reqStr, 'i') : null,
    resRegex: resStr ? new RegExp(resStr, 'i') : null,
    errRegex: errStr ? new RegExp(errStr, 'i') : null,
    resBodyPrefix,
    raw: { reqRegex: reqStr, resRegex: resStr, errRegex: errStr, resBodyPrefix },
  }
}

function extractCustomRequestMatch(m) {
  const g = m.groups || {}
  let method = g.method ? String(g.method).trim().toUpperCase() : ''
  let url = g.url ? String(g.url).trim() : ''
  const inlineBody = g.body ? String(g.body) : ''

  if (!url) {
    const caps = m.slice(1).filter((v) => v !== undefined && String(v).trim() !== '').map((v) => String(v).trim())
    for (const c of caps) {
      if (!url && /^https?:\/\/\S+$/i.test(c)) {
        url = c
      } else if (!method && /^(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)$/i.test(c)) {
        method = c.toUpperCase()
      }
    }
    if (!url && caps.length >= 2) {
      if (!method) method = caps[0].toUpperCase()
      url = caps[1]
    } else if (!url && caps.length === 1) {
      url = caps[0]
    }
  }
  if (!url) return null
  return {
    method: method || 'GET',
    url,
    inlineBody,
  }
}

function extractCustomResponseMatch(m) {
  const g = m.groups || {}
  const hasNamed = Boolean(g.status || g.duration || g.body || g.url)
  let statusCode = g.status ? Number.parseInt(String(g.status), 10) : 0
  let durationMs = g.duration !== undefined && g.duration !== '' ? Number.parseInt(String(g.duration), 10) : null
  let url = g.url ? String(g.url).trim() : ''
  let inlineBody = g.body !== undefined ? String(g.body) : ''

  if (!hasNamed) {
    const caps = m.slice(1).filter((v) => v !== undefined).map((v) => String(v))
    for (const raw of caps) {
      const c = raw.trim()
      if (!c) continue
      if (!statusCode && /^\d{3}$/.test(c)) {
        statusCode = Number.parseInt(c, 10)
      } else if (!url && /^https?:\/\/\S+$/i.test(c)) {
        url = c
      } else if (durationMs === null && statusCode && /^\d+\s*ms$/i.test(c)) {
        durationMs = Number.parseInt(c, 10)
      } else if (!inlineBody) {
        inlineBody = raw
      }
    }
  }
  return {
    statusCode: Number.isFinite(statusCode) ? statusCode : 0,
    durationMs: durationMs !== null && Number.isFinite(durationMs) ? durationMs : null,
    url,
    inlineBody,
  }
}

/**
 * Stateful per-thread (`pid:tid`) OkHttp + custom regex logcat parser.
 * Supports:
 * 1) Standard OkHttp `HttpLoggingInterceptor` (`--> METHOD URL`, `--> END`, `<-- 200 ...`, `<-- END HTTP`, `<-- HTTP FAILED: ...`)
 * 2) Custom OkHttp loggers emitting `--> METHOD URL`, `Header: val`, `body:<req>`, ` body:<res json>`
 * 3) Optional per-app `customPatterns` (`reqRegex`, `resRegex`, `errRegex`, `resBodyPrefix`) for Flutter Dio / Volley / custom SDK logs
 */
export class OkHttpLogcatParser {
  constructor({
    onFlow,
    allowedTags = DEFAULT_LOGCAT_TAGS,
    filterPid = null,
    peerId = '',
    peerName = '',
    packageName = '',
    profileName = '',
    customPatterns = null,
  }) {
    this.onFlow = onFlow
    this.allowedTags = new Set(allowedTags.map((t) => String(t).toLowerCase()))
    this.filterPid = filterPid ? Number(filterPid) : null
    this.peerId = peerId
    this.peerName = peerName
    this.packageName = packageName
    this.profileName = profileName
    this.customPatterns = compileCustomPatterns(customPatterns)
    this.pending = new Map() // `${pid}:${tid}` -> draft
    this.flushTimers = new Map()
  }

  setFilterPid(pid) {
    this.filterPid = pid ? Number(pid) : null
  }

  findDraftForCustomLine(key, pid, hintUrl = '') {
    const exact = this.pending.get(key)
    if (exact) return exact
    let latestSamePid = null
    for (const draft of this.pending.values()) {
      if (draft.pid !== pid) continue
      if (hintUrl && draft.url === hintUrl) return draft
      if (!latestSamePid || draft.startedAt >= latestSamePid.startedAt) {
        latestSamePid = draft
      }
    }
    return latestSamePid
  }

  rebindDraftKey(draft, nextKey) {
    if (!draft || draft.key === nextKey) return
    const oldKey = draft.key
    if (this.pending.get(oldKey) === draft) {
      this.pending.delete(oldKey)
    }
    const oldTimer = this.flushTimers.get(oldKey)
    if (oldTimer) {
      clearTimeout(oldTimer)
      this.flushTimers.delete(oldKey)
    }
    draft.key = nextKey
    this.pending.set(nextKey, draft)
  }

  ingestResponseBodySnippet(draft, rest, entryTs, currentKey = null) {
    if (currentKey && draft.key !== currentKey) {
      this.rebindDraftKey(draft, currentKey)
    }
    draft.statusCode = draft.statusCode || 200
    draft.statusText = draft.statusText || 'OK'
    if (draft.durationMs === null) {
      draft.durationMs = Math.max(0, entryTs - draft.startedAt)
    }
    draft.resBodyLines.push(rest)
    const firstChar = rest.trim()[0]
    if (firstChar === '{' || firstChar === '[') {
      const js = { depth: 0, inString: false, escaped: false, started: false }
      updateJsonBraceBalance(js, rest)
      draft.jsonState = js
      if (js.started && js.depth <= 0) {
        this.finalize(draft.key, entryTs)
      } else {
        draft.phase = 'custom_res_json'
        this.scheduleIdleFlush(draft.key, 800)
      }
    } else {
      this.finalize(draft.key, entryTs)
    }
  }

  feedLine(rawLine) {
    const entry = parseLogcatThreadtimeLine(rawLine)
    if (!entry) return
    if (this.filterPid && entry.pid !== this.filterPid) return
    if (this.allowedTags.size > 0 && !this.allowedTags.has(entry.tag.toLowerCase())) return

    const key = `${entry.pid}:${entry.tid}`
    const msg = entry.message
    const trimmed = msg.trim()
    const matchText = trimmed.length > 8192 ? trimmed.slice(0, 8192) : trimmed
    const cp = this.customPatterns

    // 0a. Optional custom request pattern (e.g. Flutter Dio / custom HTTP logger)
    if (cp?.reqRegex) {
      const cm = cp.reqRegex.exec(matchText)
      const extracted = cm ? extractCustomRequestMatch(cm) : null
      if (extracted) {
        if (this.pending.has(key)) {
          this.finalize(key, entry.ts)
        }
        const draft = {
          key,
          pid: entry.pid,
          tid: entry.tid,
          tag: entry.tag,
          startedAt: entry.ts,
          lastAt: entry.ts,
          method: extracted.method,
          url: extracted.url,
          phase: 'req_headers',
          reqHeaders: {},
          reqBodyLines: extracted.inlineBody ? [extracted.inlineBody] : [],
          resHeaders: {},
          resBodyLines: [],
          statusCode: 0,
          statusText: '',
          durationMs: null,
          errorText: '',
          jsonState: null,
        }
        this.pending.set(key, draft)
        this.scheduleIdleFlush(key, 6000)
        return
      }
    }

    // 1. New request start (built-in OkHttp): `--> GET https://...`
    const reqStart = /^-->\s+(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\s+(https?:\/\/\S+)(?:\s+.*)?$/i.exec(trimmed)
    if (reqStart) {
      if (this.pending.has(key)) {
        this.finalize(key, entry.ts)
      }
      const method = reqStart[1].toUpperCase()
      const url = reqStart[2]
      const draft = {
        key,
        pid: entry.pid,
        tid: entry.tid,
        tag: entry.tag,
        startedAt: entry.ts,
        lastAt: entry.ts,
        method,
        url,
        phase: 'req_headers', // req_headers | req_body | awaiting_res | res_headers | res_body | custom_res_json
        reqHeaders: {},
        reqBodyLines: [],
        resHeaders: {},
        resBodyLines: [],
        statusCode: 0,
        statusText: '',
        durationMs: null,
        errorText: '',
        jsonState: null,
      }
      this.pending.set(key, draft)
      this.scheduleIdleFlush(key, 6000)
      return
    }

    // 0b. Optional custom error / response / response-body-prefix (supports cross-thread async loggers within same PID)
    if (cp) {
      if (cp.errRegex) {
        const em = cp.errRegex.exec(matchText)
        if (em) {
          const target = this.findDraftForCustomLine(key, entry.pid, em.groups?.url || '')
          if (target) {
            target.lastAt = entry.ts
            target.statusCode = 0
            target.statusText = 'FAILED'
            target.errorText = String(em.groups?.error || em[1] || trimmed).trim() || 'HTTP FAILED'
            target.durationMs = Math.max(0, entry.ts - target.startedAt)
            this.finalize(target.key, entry.ts)
            return
          }
        }
      }
      if (cp.resRegex) {
        const rm = cp.resRegex.exec(matchText)
        if (rm) {
          const parsedRes = extractCustomResponseMatch(rm)
          const target = this.findDraftForCustomLine(key, entry.pid, parsedRes.url)
          if (target) {
            target.lastAt = entry.ts
            if (parsedRes.statusCode) {
              target.statusCode = parsedRes.statusCode
              target.statusText = parsedRes.statusCode === 200 ? 'OK' : ''
            }
            if (parsedRes.durationMs !== null) {
              target.durationMs = parsedRes.durationMs
            } else {
              target.durationMs = Math.max(0, entry.ts - target.startedAt)
            }
            if (parsedRes.inlineBody) {
              this.ingestResponseBodySnippet(target, parsedRes.inlineBody, entry.ts, key)
            } else {
              this.rebindDraftKey(target, key)
              target.phase = 'res_headers'
              this.scheduleIdleFlush(target.key, cp.resBodyPrefix ? 2500 : 1200)
            }
            return
          }
        }
      }
      if (cp.resBodyPrefix) {
        const idx = msg.indexOf(cp.resBodyPrefix)
        if (idx === 0 || (idx > 0 && msg.slice(0, idx).trim() === '')) {
          const target = this.findDraftForCustomLine(key, entry.pid)
          if (target && target.phase !== 'custom_res_json') {
            target.lastAt = entry.ts
            const rest = msg.slice(idx + cp.resBodyPrefix.length)
            this.ingestResponseBodySnippet(target, rest, entry.ts, key)
            return
          }
        }
      }
    }

    const draft = this.pending.get(key)
    if (!draft) return
    draft.lastAt = entry.ts

    // 2. Request end (standard OkHttp): `--> END POST ...`
    if (/^-->\s+END\b/i.test(trimmed)) {
      draft.phase = 'awaiting_res'
      this.scheduleIdleFlush(key, 15000)
      return
    }

    // 3. HTTP failure: `<-- HTTP FAILED: ...`
    const failMatch = /^<--\s+HTTP\s+FAILED:\s*(.*)$/i.exec(trimmed)
    if (failMatch) {
      draft.statusCode = 0
      draft.statusText = 'FAILED'
      draft.errorText = failMatch[1].trim() || 'HTTP FAILED'
      draft.durationMs = Math.max(0, entry.ts - draft.startedAt)
      this.finalize(key, entry.ts)
      return
    }

    // 4. Response start (standard OkHttp): `<-- 200 OK https://... (42ms)` or `<-- 200 https://... (42ms)`
    const resStart = /^<--\s+(\d{3})(?:\s+(.*?))?\s+(https?:\/\/\S+)(?:\s+\((\d+)ms.*\))?$/i.exec(trimmed)
    if (resStart) {
      draft.statusCode = Number.parseInt(resStart[1], 10)
      draft.statusText = (resStart[2] || '').trim() || (draft.statusCode === 200 ? 'OK' : '')
      if (resStart[4]) draft.durationMs = Number.parseInt(resStart[4], 10)
      draft.phase = 'res_headers'
      this.scheduleIdleFlush(key, 4000)
      return
    }

    // 5. Response end (standard OkHttp): `<-- END HTTP ...`
    if (/^<--\s+END\s+HTTP\b/i.test(trimmed)) {
      this.finalize(key, entry.ts)
      return
    }

    // 6. Custom OkHttp logger response body: leading space ` body:...` (e.g. ` body:{` or ` body:{"code":0}`)
    if (draft.phase !== 'res_body' && draft.phase !== 'custom_res_json' && /^\s+body:(.*)$/i.test(msg)) {
      const rest = msg.replace(/^\s+body:/i, '')
      this.ingestResponseBodySnippet(draft, rest, entry.ts)
      return
    }

    // 7. Continuing multi-line JSON from custom ` body:{`
    if (draft.phase === 'custom_res_json' && draft.jsonState) {
      draft.resBodyLines.push(msg)
      updateJsonBraceBalance(draft.jsonState, msg)
      if (draft.jsonState.started && draft.jsonState.depth <= 0) {
        this.finalize(key, entry.ts)
      } else {
        this.scheduleIdleFlush(key, 800)
      }
      return
    }

    // 8. Custom OkHttp request body line: `body:...` (no leading space)
    if ((draft.phase === 'req_headers' || draft.phase === 'req_body' || draft.phase === 'awaiting_res') && /^body:(.*)$/i.test(msg)) {
      draft.reqBodyLines.push(msg.slice(5).trimEnd())
      draft.phase = 'awaiting_res'
      this.scheduleIdleFlush(key, 15000)
      return
    }

    // 9. Standard headers / blank-line transitions
    if (draft.phase === 'req_headers') {
      if (trimmed === '') {
        draft.phase = 'req_body'
        this.scheduleIdleFlush(key, 15000)
        return
      }
      const hdr = /^([A-Za-z0-9_.-]+):\s*(.*)$/.exec(trimmed)
      if (hdr) {
        draft.reqHeaders[hdr[1].toLowerCase()] = hdr[2].trim()
      }
      return
    }

    if (draft.phase === 'req_body') {
      draft.reqBodyLines.push(msg)
      return
    }

    if (draft.phase === 'res_headers') {
      if (trimmed === '') {
        draft.phase = 'res_body'
        this.scheduleIdleFlush(key, 1500)
        return
      }
      const hdr = /^([A-Za-z0-9_.-]+):\s*(.*)$/.exec(trimmed)
      if (hdr) {
        draft.resHeaders[hdr[1].toLowerCase()] = hdr[2].trim()
      }
      return
    }

    if (draft.phase === 'res_body') {
      draft.resBodyLines.push(msg)
      this.scheduleIdleFlush(key, 1200)
    }
  }

  scheduleIdleFlush(key, delayMs) {
    const old = this.flushTimers.get(key)
    if (old) clearTimeout(old)
    const timer = setTimeout(() => {
      this.flushTimers.delete(key)
      this.finalize(key)
    }, delayMs)
    if (typeof timer.unref === 'function') timer.unref()
    this.flushTimers.set(key, timer)
  }

  finalize(key, endedAtOverride = null) {
    const timer = this.flushTimers.get(key)
    if (timer) {
      clearTimeout(timer)
      this.flushTimers.delete(key)
    }
    const draft = this.pending.get(key)
    if (!draft) return
    this.pending.delete(key)

    const endedAt = endedAtOverride || draft.lastAt || Date.now()
    const durationMs = draft.durationMs !== null ? draft.durationMs : Math.max(0, endedAt - draft.startedAt)
    const parts = parseUrlParts(draft.url)
    const reqBodyText = draft.reqBodyLines.join('\n').trim()
    const resBodyText = draft.resBodyLines.join('\n').trim()
    const resTrim = resBodyText.trim()
    const inferredCt =
      draft.resHeaders['content-type'] ||
      (resTrim.startsWith('{') || resTrim.startsWith('[') ? 'application/json; charset=utf-8' : resBodyText ? 'text/plain; charset=utf-8' : '')

    const flow = {
      startedAt: draft.startedAt,
      endedAt,
      durationMs,
      sourceKind: 'adb_logcat',
      peerId: this.peerId,
      peerName: this.peerName,
      protocol: parts.protocol,
      method: draft.method,
      scheme: parts.scheme,
      host: parts.host,
      port: parts.port,
      path: parts.path,
      url: parts.url,
      statusCode: draft.statusCode || (resBodyText ? 200 : 0),
      statusText: draft.statusText || (resBodyText ? 'OK' : draft.errorText ? 'ERR' : 'PENDING'),
      contentType: inferredCt,
      reqSize: Buffer.byteLength(reqBodyText, 'utf8'),
      resSize: Buffer.byteLength(resBodyText, 'utf8'),
      reqHeaders: draft.reqHeaders,
      resHeaders: draft.resHeaders,
      reqBodyText,
      resBodyText,
      mitmMode: 'logcat',
      upstreamMode: 'app_direct',
      errorText: draft.errorText,
      notes: `零 Root Logcat 抓包 (${draft.tag}, pid=${draft.pid}${this.packageName ? `, pkg=${this.packageName}` : ''}${this.profileName ? `, 配置档=${this.profileName}` : ''})`,
    }
    this.onFlow(flow)
  }

  flushAll() {
    for (const key of Array.from(this.pending.keys())) {
      this.finalize(key)
    }
  }
}

export class AdbLogcatCaptureManager {
  constructor({ onFlow }) {
    this.onFlow = onFlow
    this.sessions = new Map() // serial -> { serial, packageName, pid, tags, child, parser, startedAt, capturedCount, peerName }
  }

  listSessions() {
    return Array.from(this.sessions.values()).map((s) => ({
      serial: s.serial,
      packageName: s.packageName,
      pid: s.pid,
      tags: s.tags,
      profileId: s.profileId || '',
      profileName: s.profileName || '',
      hasCustomPatterns: Boolean(s.hasCustomPatterns),
      startedAt: s.startedAt,
      capturedCount: s.capturedCount,
      peerName: s.peerName,
    }))
  }

  isActive(serial) {
    return this.sessions.has(serial)
  }

  async start(
    serial,
    {
      packageName = '',
      tags = DEFAULT_LOGCAT_TAGS,
      customPatterns = null,
      backfillLines = 200,
      peerName = '',
      profileId = '',
      profileName = '',
    } = {},
  ) {
    const s = validateSerial(serial)
    const pkg = String(packageName || '').trim() ? validatePackageName(packageName) : ''
    const cleanTags = (Array.isArray(tags) ? tags : String(tags || '').split(/[\s,]+/))
      .map((t) => String(t).trim())
      .filter((t) => /^[A-Za-z0-9_.-]{1,64}$/.test(t))
    const activeTags = cleanTags.length > 0 ? cleanTags : DEFAULT_LOGCAT_TAGS
    const compiledCustom = compileCustomPatterns(customPatterns)

    if (this.sessions.has(s)) {
      await this.stop(s)
    }

    let pid = null
    if (pkg) {
      try {
        const { stdout } = await runAdbQuick(['-s', s, 'shell', 'pidof', pkg], 4000)
        const firstPid = String(stdout || '').trim().split(/\s+/)[0]
        if (/^\d+$/.test(firstPid)) pid = Number.parseInt(firstPid, 10)
      } catch {
        // App may not be running yet; we'll keep watching and resolve PID dynamically if needed
      }
    }

    const label = peerName || s
    const session = {
      serial: s,
      packageName: pkg,
      pid,
      tags: activeTags,
      profileId: String(profileId || '').trim(),
      profileName: String(profileName || '').trim(),
      hasCustomPatterns: Boolean(compiledCustom),
      startedAt: Date.now(),
      capturedCount: 0,
      peerName: profileName ? `${label} · ${profileName}` : pkg ? `${label} · ${pkg}` : label,
      child: null,
      parser: null,
      pidRefreshTimer: null,
    }

    const parser = new OkHttpLogcatParser({
      allowedTags: activeTags,
      filterPid: pid,
      peerId: `${s}:logcat`,
      peerName: session.peerName,
      packageName: pkg,
      profileName: session.profileName,
      customPatterns: compiledCustom?.raw || null,
      onFlow: (flow) => {
        session.capturedCount += 1
        this.onFlow(flow)
      },
    })
    session.parser = parser

    // Note: Android `logcat -T <N>` truncates the global ring buffer BEFORE `-s <tag>` filtering,
    // which drops recent okhttp lines when system tags are noisy. Omit `-T` when backfilling so
    // matching tag lines in the current buffer are captured immediately and then streamed live.
    const wantBackfill = backfillLines !== 0 && backfillLines !== false
    const logcatArgs = [
      '-s',
      s,
      'logcat',
      '-v',
      'threadtime',
      ...(wantBackfill ? [] : ['-T', '1']),
      '-s',
      ...activeTags.map((t) => `${t}:V`),
    ]
    const child = spawn('adb', logcatArgs, { stdio: ['ignore', 'pipe', 'pipe'] })
    session.child = child

    let partial = ''
    child.stdout.setEncoding('utf8')
    child.stdout.on('data', (chunk) => {
      partial += chunk
      const lines = partial.split(/\r?\n/)
      partial = lines.pop() || ''
      for (const line of lines) {
        parser.feedLine(line)
      }
    })

    child.on('exit', () => {
      if (partial) parser.feedLine(partial)
      parser.flushAll()
      if (session.pidRefreshTimer) clearInterval(session.pidRefreshTimer)
      if (this.sessions.get(s) === session) {
        this.sessions.delete(s)
      }
    })

    // Periodically refresh target package PID in case the user restarts the target App
    if (pkg) {
      session.pidRefreshTimer = setInterval(async () => {
        if (this.sessions.get(s) !== session) return
        try {
          const { stdout } = await runAdbQuick(['-s', s, 'shell', 'pidof', pkg], 3000)
          const firstPid = String(stdout || '').trim().split(/\s+/)[0]
          if (/^\d+$/.test(firstPid)) {
            const nextPid = Number.parseInt(firstPid, 10)
            if (nextPid !== session.pid) {
              session.pid = nextPid
              parser.setFilterPid(nextPid)
            }
          }
        } catch {
          // ignore transient pidof errors
        }
      }, 3000)
      if (typeof session.pidRefreshTimer.unref === 'function') session.pidRefreshTimer.unref()
    }

    this.sessions.set(s, session)
    return {
      ok: true,
      session: {
        serial: s,
        packageName: pkg,
        pid,
        tags: activeTags,
        profileId: session.profileId,
        profileName: session.profileName,
        hasCustomPatterns: session.hasCustomPatterns,
        startedAt: session.startedAt,
        peerName: session.peerName,
      },
      sessions: this.listSessions(),
    }
  }

  async stop(serial) {
    const s = validateSerial(serial)
    const session = this.sessions.get(s)
    if (session) {
      if (session.pidRefreshTimer) clearInterval(session.pidRefreshTimer)
      session.parser?.flushAll()
      try {
        session.child?.kill('SIGTERM')
      } catch {
        // ignore
      }
      this.sessions.delete(s)
    }
    return { ok: true, serial: s, sessions: this.listSessions() }
  }

  async stopAll() {
    for (const s of Array.from(this.sessions.keys())) {
      await this.stop(s).catch(() => {})
    }
  }
}

export function buildAndroidOkHttpSdkSnippet({ host = '127.0.0.1', port = 18888 } = {}) {
  const endpoint = `http://${host}:${port}/_net_studio/ingest`
  return `// 1. 手机无需 Root、无需安装任何 CA 证书、无需配 http_proxy、无需 VPN
// 2. 电脑执行一次：adb reverse tcp:${port} tcp:${port}（或把地址改为电脑局域网 IP:${port}）
// 3. 在测试/Debug 包的 OkHttpClient.Builder() 上挂入此拦截器即可把 HTTP/HTTPS 明文实时送入 net-studio：

import okhttp3.Interceptor
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okio.Buffer
import org.json.JSONObject
import java.util.concurrent.Executors

class NetStudioIngestInterceptor(
    private val endpoint: String = "${endpoint}",
    private val peerName: String = android.os.Build.MODEL,
) : Interceptor {
    private val reporter = OkHttpClient()
    private val executor = Executors.newSingleThreadExecutor()
    private val jsonType = "application/json; charset=utf-8".toMediaType()

    override fun intercept(chain: Interceptor.Chain): Response {
        val req = chain.request()
        val startMs = System.currentTimeMillis()
        val reqBody = req.body?.let { b ->
            runCatching { Buffer().also { b.writeTo(it) }.readUtf8() }.getOrDefault("")
        } ?: ""
        val reqHeaders = JSONObject().apply {
            for (i in 0 until req.headers.size) put(req.headers.name(i).lowercase(), req.headers.value(i))
        }
        return try {
            val res = chain.proceed(req)
            val durationMs = System.currentTimeMillis() - startMs
            val resBody = runCatching { res.peekBody(256 * 1024).string() }.getOrDefault("")
            val resHeaders = JSONObject().apply {
                for (i in 0 until res.headers.size) put(res.headers.name(i).lowercase(), res.headers.value(i))
            }
            sendAsync(JSONObject().apply {
                put("method", req.method); put("url", req.url.toString())
                put("statusCode", res.code); put("statusText", res.message)
                put("startedAt", startMs); put("durationMs", durationMs)
                put("reqHeaders", reqHeaders); put("reqBody", reqBody)
                put("resHeaders", resHeaders); put("resBody", resBody)
                put("peerName", peerName); put("sourceKind", "app_sdk")
            })
            res
        } catch (t: Throwable) {
            sendAsync(JSONObject().apply {
                put("method", req.method); put("url", req.url.toString())
                put("statusCode", 0); put("startedAt", startMs)
                put("durationMs", System.currentTimeMillis() - startMs)
                put("reqHeaders", reqHeaders); put("reqBody", reqBody)
                put("errorText", t.toString()); put("peerName", peerName); put("sourceKind", "app_sdk")
            })
            throw t
        }
    }

    private fun sendAsync(payload: JSONObject) {
        executor.execute {
            runCatching {
                val r = Request.Builder().url(endpoint).post(payload.toString().toRequestBody(jsonType)).build()
                reporter.newCall(r).execute().close()
            }
        }
    }
}`
}
