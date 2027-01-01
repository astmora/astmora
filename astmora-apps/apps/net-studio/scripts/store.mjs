/**
 * Zero-dependency SQLite WAL + FTS5 flow/rules/scripts/settings store for Astmora Net Studio.
 * Uses Node.js built-in `node:sqlite` (`DatabaseSync`).
 */

import crypto from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { normalizeTransparentPorts, validatePackageName } from './adb.mjs'

const VALID_PROFILE_MODES = new Set(['logcat', 'transparent', 'proxy'])
const DEFAULT_PROFILE_LOGCAT_TAGS = ['okhttp', 'OkHttp', 'okhttp.OkHttpClient']
const MAX_CUSTOM_REGEX_LEN = 300

function validateOptionalRegex(raw, fieldLabel) {
  const s = String(raw || '').trim()
  if (!s) return ''
  if (s.length > MAX_CUSTOM_REGEX_LEN) {
    throw new Error(`${fieldLabel}长度不能超过 ${MAX_CUSTOM_REGEX_LEN} 字符`)
  }
  try {
    // Compile once to verify syntax before saving
    new RegExp(s, 'i')
  } catch (err) {
    throw new Error(`${fieldLabel}语法无效: ${err?.message || err}`)
  }
  return s
}

export function normalizeCustomPatterns(raw = {}) {
  if (!raw || typeof raw !== 'object') {
    return { reqRegex: '', resRegex: '', errRegex: '', resBodyPrefix: '' }
  }
  const resBodyPrefix = String(raw.resBodyPrefix || '')
  if (resBodyPrefix.length > 120) {
    throw new Error('响应体前缀长度不能超过 120 字符')
  }
  return {
    reqRegex: validateOptionalRegex(raw.reqRegex, '请求行正则 (reqRegex)'),
    resRegex: validateOptionalRegex(raw.resRegex, '响应行正则 (resRegex)'),
    errRegex: validateOptionalRegex(raw.errRegex, '失败行正则 (errRegex)'),
    resBodyPrefix,
  }
}

export function normalizeLogcatTags(rawTags) {
  const list = Array.isArray(rawTags)
    ? rawTags
    : typeof rawTags === 'string'
      ? rawTags.split(/[\s,]+/)
      : []
  const out = []
  for (const item of list) {
    const t = String(item || '').trim()
    if (!t) continue
    if (!/^[A-Za-z0-9_.-]{1,64}$/.test(t)) {
      throw new Error(`Logcat 标签格式非法: ${t}`)
    }
    if (!out.includes(t)) out.push(t)
  }
  if (out.length > 24) {
    throw new Error('Logcat 标签数量不能超过 24 个')
  }
  return out.length > 0 ? out : [...DEFAULT_PROFILE_LOGCAT_TAGS]
}

export function normalizeAppProfile(raw = {}, existing = null, { preserveUpdatedAt = false } = {}) {
  if (!raw || typeof raw !== 'object') {
    throw new Error('无效的应用抓包配置档')
  }
  const now = Date.now()
  const rawId = String(raw.id || existing?.id || '').trim()
  const id = rawId && /^[A-Za-z0-9_-]{3,64}$/.test(rawId)
    ? rawId
    : `prof_${crypto.randomUUID().replace(/-/g, '').slice(0, 10)}`

  const rawPkg = String(raw.packageName ?? existing?.packageName ?? '').trim()
  const packageName = rawPkg ? validatePackageName(rawPkg) : ''

  const mode = String(raw.mode || existing?.mode || 'logcat').trim().toLowerCase()
  if (!VALID_PROFILE_MODES.has(mode)) {
    throw new Error(`不支持的抓包模式: ${mode}（仅支持 logcat / transparent / proxy）`)
  }

  const rawName = String(raw.name ?? existing?.name ?? '').trim()
  const name = (rawName || packageName || '未命名配置档').slice(0, 80)

  const logcatTags = raw.logcatTags !== undefined
    ? normalizeLogcatTags(raw.logcatTags)
    : existing?.logcatTags
      ? normalizeLogcatTags(existing.logcatTags)
      : [...DEFAULT_PROFILE_LOGCAT_TAGS]

  const customPatterns = raw.customPatterns !== undefined
    ? normalizeCustomPatterns(raw.customPatterns)
    : existing?.customPatterns
      ? normalizeCustomPatterns(existing.customPatterns)
      : { reqRegex: '', resRegex: '', errRegex: '', resBodyPrefix: '' }

  const ports = raw.ports !== undefined && raw.ports !== ''
    ? normalizeTransparentPorts(raw.ports)
    : existing?.ports
      ? normalizeTransparentPorts(existing.ports)
      : [80, 443, 8080]

  const rawBackfill = raw.backfillLines !== undefined ? raw.backfillLines : (existing?.backfillLines ?? 200)
  const backfillLines = rawBackfill === false ? 0 : Math.max(0, Math.min(2000, Number.parseInt(String(rawBackfill), 10) || 0))

  return {
    id,
    name,
    packageName,
    mode,
    logcatTags,
    customPatterns,
    ports,
    autoUnpin: raw.autoUnpin !== undefined ? Boolean(raw.autoUnpin) : Boolean(existing?.autoUnpin),
    backfillLines,
    notes: String(raw.notes ?? existing?.notes ?? '').trim().slice(0, 400),
    createdAt: Number(existing?.createdAt) || Number(raw.createdAt) || now,
    updatedAt:
      preserveUpdatedAt && (Number(existing?.updatedAt) || Number(raw.updatedAt))
        ? Number(existing?.updatedAt) || Number(raw.updatedAt)
        : now,
  }
}

const DEFAULT_SETTINGS = {
  proxyPort: 18888,
  proxyBind: '127.0.0.1',
  autoStartProxy: true,
  meshCaptureEnabled: false,
  meshAutoAdvertiseExit: true,
  mitmMode: 'all_except_bypass', // 'all_except_bypass' | 'whitelist' | 'passthrough_only'
  autoBypassPinning: true, // auto-passthrough hosts that reject our local CA on TLS handshake
  upstreamMode: 'mesh_exit', // 'mesh_exit' (auto-falls back to direct) | 'direct' | 'custom_proxy'
  customUpstreamProxy: '',
  upstreamFallbackDirect: true, // retry directly when the upstream proxy refuses/fails CONNECT
  maxBodyBytes: 2 * 1024 * 1024,
  maxStoredFlows: 15000,
  verifyUpstreamTls: false,
  allowMeshLocalDev: false,
  appProfiles: [],
}

const DEFAULT_BYPASS_DOMAINS = [
  '*.apple.com',
  '*.icloud.com',
  '*.mzstatic.com',
  '*.googleapis.com',
  '*.gstatic.com',
  'push.services.mozilla.com',
]

function safeJsonParse(raw, fallback) {
  if (!raw) return fallback
  try {
    return JSON.parse(raw)
  } catch {
    return fallback
  }
}

export class NetStudioStore {
  constructor(dataDir) {
    this.dataDir = dataDir
    fs.mkdirSync(this.dataDir, { recursive: true })
    this.dbPath = path.join(this.dataDir, 'net-studio.db')
    this.db = new DatabaseSync(this.dbPath)
    this.initSchema()
    this.seedDefaultsIfNeeded()
    this.insertCountSincePrune = 0
  }

  initSchema() {
    this.db.exec(`
      PRAGMA journal_mode = WAL;
      PRAGMA synchronous = NORMAL;
      PRAGMA temp_store = MEMORY;
      PRAGMA cache_size = -16000;

      CREATE TABLE IF NOT EXISTS settings (
        key TEXT PRIMARY KEY,
        value_json TEXT NOT NULL,
        updated_at INTEGER NOT NULL
      );

      CREATE TABLE IF NOT EXISTS flows (
        seq INTEGER PRIMARY KEY AUTOINCREMENT,
        id TEXT UNIQUE NOT NULL,
        session_id TEXT NOT NULL DEFAULT 'default',
        started_at INTEGER NOT NULL,
        ended_at INTEGER,
        duration_ms INTEGER DEFAULT 0,
        source_kind TEXT NOT NULL DEFAULT 'local_proxy',
        peer_id TEXT DEFAULT '',
        peer_name TEXT DEFAULT '',
        client_addr TEXT DEFAULT '',
        protocol TEXT NOT NULL DEFAULT 'http',
        method TEXT NOT NULL DEFAULT 'GET',
        scheme TEXT NOT NULL DEFAULT 'http',
        host TEXT NOT NULL DEFAULT '',
        port INTEGER NOT NULL DEFAULT 80,
        path TEXT NOT NULL DEFAULT '/',
        url TEXT NOT NULL DEFAULT '',
        status_code INTEGER DEFAULT 0,
        status_text TEXT DEFAULT '',
        content_type TEXT DEFAULT '',
        req_size INTEGER DEFAULT 0,
        res_size INTEGER DEFAULT 0,
        req_headers_json TEXT DEFAULT '{}',
        res_headers_json TEXT DEFAULT '{}',
        req_body_blob BLOB,
        req_body_text TEXT DEFAULT '',
        res_body_blob BLOB,
        res_body_text TEXT DEFAULT '',
        req_truncated INTEGER DEFAULT 0,
        res_truncated INTEGER DEFAULT 0,
        mitm_mode TEXT DEFAULT 'plain',
        upstream_mode TEXT DEFAULT 'direct',
        matched_rules_json TEXT DEFAULT '[]',
        timings_json TEXT DEFAULT '{}',
        ai_meta_json TEXT,
        ws_frames_json TEXT DEFAULT '[]',
        error_text TEXT DEFAULT '',
        starred INTEGER DEFAULT 0,
        notes TEXT DEFAULT ''
      );

      CREATE INDEX IF NOT EXISTS idx_flows_started ON flows(started_at DESC);
      CREATE INDEX IF NOT EXISTS idx_flows_host ON flows(host);
      CREATE INDEX IF NOT EXISTS idx_flows_peer ON flows(peer_id);
      CREATE INDEX IF NOT EXISTS idx_flows_source ON flows(source_kind);
      CREATE INDEX IF NOT EXISTS idx_flows_status ON flows(status_code);
      CREATE INDEX IF NOT EXISTS idx_flows_protocol ON flows(protocol);

      CREATE VIRTUAL TABLE IF NOT EXISTS flows_fts USING fts5(
        url,
        host,
        req_headers_json,
        res_headers_json,
        req_body_text,
        res_body_text,
        content='flows',
        content_rowid='seq'
      );

      CREATE TRIGGER IF NOT EXISTS flows_ai AFTER INSERT ON flows BEGIN
        INSERT INTO flows_fts(rowid, url, host, req_headers_json, res_headers_json, req_body_text, res_body_text)
        VALUES (new.seq, new.url, new.host, new.req_headers_json, new.res_headers_json, new.req_body_text, new.res_body_text);
      END;

      CREATE TRIGGER IF NOT EXISTS flows_ad AFTER DELETE ON flows BEGIN
        INSERT INTO flows_fts(flows_fts, rowid, url, host, req_headers_json, res_headers_json, req_body_text, res_body_text)
        VALUES ('delete', old.seq, old.url, old.host, old.req_headers_json, old.res_headers_json, old.req_body_text, old.res_body_text);
      END;

      CREATE TRIGGER IF NOT EXISTS flows_au AFTER UPDATE OF url, host, req_headers_json, res_headers_json, req_body_text, res_body_text ON flows BEGIN
        INSERT INTO flows_fts(flows_fts, rowid, url, host, req_headers_json, res_headers_json, req_body_text, res_body_text)
        VALUES ('delete', old.seq, old.url, old.host, old.req_headers_json, old.res_headers_json, old.req_body_text, old.res_body_text);
        INSERT INTO flows_fts(rowid, url, host, req_headers_json, res_headers_json, req_body_text, res_body_text)
        VALUES (new.seq, new.url, new.host, new.req_headers_json, new.res_headers_json, new.req_body_text, new.res_body_text);
      END;

      CREATE TABLE IF NOT EXISTS rules (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        kind TEXT NOT NULL,
        enabled INTEGER NOT NULL DEFAULT 1,
        priority INTEGER NOT NULL DEFAULT 100,
        match_json TEXT NOT NULL DEFAULT '{}',
        action_json TEXT NOT NULL DEFAULT '{}',
        hit_count INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
      );

      CREATE TABLE IF NOT EXISTS scripts (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        enabled INTEGER NOT NULL DEFAULT 1,
        match_host TEXT NOT NULL DEFAULT '*',
        code TEXT NOT NULL DEFAULT '',
        last_error TEXT DEFAULT '',
        hit_count INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
      );
    `)
  }

  seedDefaultsIfNeeded() {
    const existing = this.db.prepare('SELECT COUNT(*) AS c FROM rules').get()
    if (existing && Number(existing.c) === 0) {
      const now = Date.now()
      const stmt = this.db.prepare(`
        INSERT INTO rules (id, name, kind, enabled, priority, match_json, action_json, hit_count, created_at, updated_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?, ?)
      `)
      stmt.run(
        'builtin-pinning-bypass',
        '系统证书固定域名默认透传（防断网）',
        'decrypt_bypass',
        1,
        10,
        JSON.stringify({ hosts: DEFAULT_BYPASS_DOMAINS }),
        JSON.stringify({ passthrough: true }),
        now,
        now,
      )
    }
  }

  getSettings() {
    const rows = this.db.prepare('SELECT key, value_json FROM settings').all()
    const merged = { ...DEFAULT_SETTINGS }
    for (const row of rows) {
      merged[row.key] = safeJsonParse(row.value_json, merged[row.key])
    }
    return merged
  }

  updateSettings(patch = {}) {
    const now = Date.now()
    const stmt = this.db.prepare(`
      INSERT INTO settings (key, value_json, updated_at)
      VALUES (?, ?, ?)
      ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at
    `)
    for (const [k, v] of Object.entries(patch)) {
      if (!(k in DEFAULT_SETTINGS)) continue
      const val = k === 'appProfiles' && Array.isArray(v)
        ? v.map((p) => normalizeAppProfile(p))
        : v
      stmt.run(k, JSON.stringify(val), now)
    }
    return this.getSettings()
  }

  // ---- Per-App Capture Profiles CRUD (persisted in settings JSON, zero schema migration) ----

  listAppProfiles() {
    const raw = this.getSettings().appProfiles
    if (!Array.isArray(raw)) return []
    const valid = []
    for (const item of raw) {
      try {
        valid.push(normalizeAppProfile(item, item, { preserveUpdatedAt: true }))
      } catch {
        // skip corrupted entries gracefully
      }
    }
    return valid.sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0))
  }

  getAppProfile(id) {
    const targetId = String(id || '').trim()
    if (!targetId) return null
    return this.listAppProfiles().find((p) => p.id === targetId) || null
  }

  upsertAppProfile(profile = {}) {
    const list = this.listAppProfiles()
    const rawId = String(profile.id || '').trim()
    const existing = rawId ? list.find((p) => p.id === rawId) || null : null
    const normalized = normalizeAppProfile(profile, existing)
    const next = existing
      ? list.map((p) => (p.id === normalized.id ? normalized : p))
      : [normalized, ...list]
    if (next.length > 100) {
      throw new Error('应用抓包配置档最多保存 100 个')
    }
    this.updateSettings({ appProfiles: next })
    return normalized
  }

  deleteAppProfile(id) {
    const targetId = String(id || '').trim()
    const list = this.listAppProfiles()
    const next = list.filter((p) => p.id !== targetId)
    this.updateSettings({ appProfiles: next })
    return next
  }

  insertFlow(flow) {
    const id = flow.id || `fl_${crypto.randomUUID().replace(/-/g, '').slice(0, 16)}`
    const startedAt = flow.startedAt || Date.now()
    const stmt = this.db.prepare(`
      INSERT INTO flows (
        id, session_id, started_at, ended_at, duration_ms,
        source_kind, peer_id, peer_name, client_addr,
        protocol, method, scheme, host, port, path, url,
        status_code, status_text, content_type, req_size, res_size,
        req_headers_json, res_headers_json,
        req_body_blob, req_body_text, res_body_blob, res_body_text,
        req_truncated, res_truncated,
        mitm_mode, upstream_mode, matched_rules_json, timings_json,
        ai_meta_json, ws_frames_json, error_text, starred, notes
      ) VALUES (
        ?, ?, ?, ?, ?,
        ?, ?, ?, ?,
        ?, ?, ?, ?, ?, ?, ?,
        ?, ?, ?, ?, ?,
        ?, ?,
        ?, ?, ?, ?,
        ?, ?,
        ?, ?, ?, ?,
        ?, ?, ?, ?, ?
      )
    `)
    const info = stmt.run(
      id,
      flow.sessionId || 'default',
      startedAt,
      flow.endedAt ?? null,
      flow.durationMs ?? 0,
      flow.sourceKind || 'local_proxy',
      flow.peerId || '',
      flow.peerName || '',
      flow.clientAddr || '',
      flow.protocol || 'http',
      flow.method || 'GET',
      flow.scheme || 'http',
      flow.host || '',
      Number(flow.port) || 80,
      flow.path || '/',
      flow.url || '',
      Number(flow.statusCode) || 0,
      flow.statusText || '',
      flow.contentType || '',
      Number(flow.reqSize) || 0,
      Number(flow.resSize) || 0,
      JSON.stringify(flow.reqHeaders || {}),
      JSON.stringify(flow.resHeaders || {}),
      flow.reqBodyBlob || null,
      flow.reqBodyText || '',
      flow.resBodyBlob || null,
      flow.resBodyText || '',
      flow.reqTruncated ? 1 : 0,
      flow.resTruncated ? 1 : 0,
      flow.mitmMode || 'plain',
      flow.upstreamMode || 'direct',
      JSON.stringify(flow.matchedRules || []),
      JSON.stringify(flow.timings || {}),
      flow.aiMeta ? JSON.stringify(flow.aiMeta) : null,
      JSON.stringify(flow.wsFrames || []),
      flow.errorText || '',
      flow.starred ? 1 : 0,
      flow.notes || '',
    )
    this.insertCountSincePrune += 1
    if (this.insertCountSincePrune >= 200) {
      this.insertCountSincePrune = 0
      this.pruneOldFlows()
    }
    return { id, seq: Number(info.lastInsertRowid) }
  }

  updateFlow(id, patch) {
    const fields = []
    const params = []
    const map = {
      endedAt: 'ended_at',
      durationMs: 'duration_ms',
      protocol: 'protocol',
      method: 'method',
      scheme: 'scheme',
      host: 'host',
      port: 'port',
      path: 'path',
      url: 'url',
      statusCode: 'status_code',
      statusText: 'status_text',
      contentType: 'content_type',
      reqSize: 'req_size',
      resSize: 'res_size',
      reqBodyBlob: 'req_body_blob',
      reqBodyText: 'req_body_text',
      resBodyBlob: 'res_body_blob',
      resBodyText: 'res_body_text',
      mitmMode: 'mitm_mode',
      upstreamMode: 'upstream_mode',
      errorText: 'error_text',
      notes: 'notes',
    }
    for (const [jsKey, col] of Object.entries(map)) {
      if (patch[jsKey] !== undefined) {
        fields.push(`${col} = ?`)
        params.push(patch[jsKey])
      }
    }
    if (patch.reqTruncated !== undefined) {
      fields.push('req_truncated = ?')
      params.push(patch.reqTruncated ? 1 : 0)
    }
    if (patch.resTruncated !== undefined) {
      fields.push('res_truncated = ?')
      params.push(patch.resTruncated ? 1 : 0)
    }
    if (patch.starred !== undefined) {
      fields.push('starred = ?')
      params.push(patch.starred ? 1 : 0)
    }
    if (patch.reqHeaders !== undefined) {
      fields.push('req_headers_json = ?')
      params.push(JSON.stringify(patch.reqHeaders))
    }
    if (patch.resHeaders !== undefined) {
      fields.push('res_headers_json = ?')
      params.push(JSON.stringify(patch.resHeaders))
    }
    if (patch.matchedRules !== undefined) {
      fields.push('matched_rules_json = ?')
      params.push(JSON.stringify(patch.matchedRules))
    }
    if (patch.timings !== undefined) {
      fields.push('timings_json = ?')
      params.push(JSON.stringify(patch.timings))
    }
    if (patch.aiMeta !== undefined) {
      fields.push('ai_meta_json = ?')
      params.push(patch.aiMeta ? JSON.stringify(patch.aiMeta) : null)
    }
    if (patch.wsFrames !== undefined) {
      fields.push('ws_frames_json = ?')
      params.push(JSON.stringify(patch.wsFrames))
    }
    if (fields.length === 0) return
    params.push(id)
    this.db.prepare(`UPDATE flows SET ${fields.join(', ')} WHERE id = ?`).run(...params)
  }

  pruneOldFlows() {
    const { maxStoredFlows } = this.getSettings()
    const limit = Math.max(500, Number(maxStoredFlows) || 15000)
    const row = this.db.prepare('SELECT COUNT(*) AS c FROM flows').get()
    if (!row || Number(row.c) <= limit) return
    const excess = Number(row.c) - limit
    this.db
      .prepare(
        `DELETE FROM flows WHERE seq IN (
           SELECT seq FROM flows WHERE starred = 0 ORDER BY seq ASC LIMIT ?
         )`,
      )
      .run(excess)
  }

  rowToSummary(r) {
    const aiMeta = safeJsonParse(r.ai_meta_json, null)
    return {
      seq: Number(r.seq),
      id: r.id,
      sessionId: r.session_id,
      startedAt: Number(r.started_at),
      endedAt: r.ended_at ? Number(r.ended_at) : null,
      durationMs: Number(r.duration_ms) || 0,
      sourceKind: r.source_kind,
      peerId: r.peer_id || '',
      peerName: r.peer_name || '',
      clientAddr: r.client_addr || '',
      protocol: r.protocol,
      method: r.method,
      scheme: r.scheme,
      host: r.host,
      port: Number(r.port) || 0,
      path: r.path,
      url: r.url,
      statusCode: Number(r.status_code) || 0,
      statusText: r.status_text || '',
      contentType: r.content_type || '',
      reqSize: Number(r.req_size) || 0,
      resSize: Number(r.res_size) || 0,
      mitmMode: r.mitm_mode || 'plain',
      upstreamMode: r.upstream_mode || 'direct',
      matchedRules: safeJsonParse(r.matched_rules_json, []),
      errorText: r.error_text || '',
      starred: Boolean(r.starred),
      isAi: Boolean(aiMeta?.isAi),
      aiModel: aiMeta?.model || null,
      aiTokens: aiMeta?.usage?.totalTokens || null,
      ttftMs: aiMeta?.ttftMs ?? null,
    }
  }

  rowToFull(r) {
    if (!r) return null
    const base = this.rowToSummary(r)
    return {
      ...base,
      reqHeaders: safeJsonParse(r.req_headers_json, {}),
      resHeaders: safeJsonParse(r.res_headers_json, {}),
      reqBodyText: r.req_body_text || '',
      resBodyText: r.res_body_text || '',
      reqBodyBase64: r.req_body_blob ? Buffer.from(r.req_body_blob).toString('base64') : '',
      resBodyBase64: r.res_body_blob ? Buffer.from(r.res_body_blob).toString('base64') : '',
      reqTruncated: Boolean(r.req_truncated),
      resTruncated: Boolean(r.res_truncated),
      timings: safeJsonParse(r.timings_json, {}),
      aiMeta: safeJsonParse(r.ai_meta_json, null),
      wsFrames: safeJsonParse(r.ws_frames_json, []),
      notes: r.notes || '',
    }
  }

  listFlows(filter = {}) {
    const where = []
    const params = []
    const joins = []

    const q = String(filter.q || '').trim()
    if (q) {
      // Try FTS5 query when user supplies search text; safely quote tokens so special chars never fail.
      const tokens = q
        .split(/\s+/)
        .map((t) => t.replace(/"/g, '""'))
        .filter(Boolean)
      if (tokens.length > 0 && !filter.literalOnly) {
        joins.push('JOIN flows_fts ON flows_fts.rowid = flows.seq')
        where.push('flows_fts MATCH ?')
        params.push(tokens.map((t) => `"${t}"*`).join(' AND '))
      } else {
        where.push('(flows.url LIKE ? OR flows.host LIKE ? OR flows.req_body_text LIKE ? OR flows.res_body_text LIKE ?)')
        const like = `%${q}%`
        params.push(like, like, like, like)
      }
    }

    if (filter.sourceKind && filter.sourceKind !== 'all') {
      if (filter.sourceKind === 'noroot') {
        where.push("flows.source_kind IN ('adb_logcat', 'app_sdk')")
      } else if (filter.sourceKind === 'mobile') {
        where.push("flows.source_kind IN ('mesh_peer', 'adb_device', 'adb_logcat', 'app_sdk')")
      } else {
        where.push('flows.source_kind = ?')
        params.push(filter.sourceKind)
      }
    }
    if (filter.peerId) {
      where.push('flows.peer_id = ?')
      params.push(filter.peerId)
    }
    if (filter.exactHost) {
      where.push('flows.host = ?')
      params.push(String(filter.exactHost).trim())
    } else if (filter.host) {
      where.push('flows.host LIKE ?')
      params.push(`%${filter.host}%`)
    }
    if (Array.isArray(filter.excludeHosts) && filter.excludeHosts.length > 0) {
      const cleaned = filter.excludeHosts
        .map((h) => String(h || '').trim())
        .filter(Boolean)
        .slice(0, 60)
      if (cleaned.length > 0) {
        where.push(`flows.host NOT IN (${cleaned.map(() => '?').join(', ')})`)
        params.push(...cleaned)
      }
    }
    if (filter.hideRawTcp) {
      where.push("flows.protocol != 'tcp'")
    }
    if (filter.contentTypeKind === 'json') {
      where.push("(LOWER(flows.content_type) LIKE '%json%' OR flows.res_body_text LIKE '{%' OR flows.res_body_text LIKE '[%')")
    } else if (filter.contentTypeKind === 'image') {
      where.push("LOWER(flows.content_type) LIKE 'image/%'")
    }
    if (filter.method && filter.method !== 'all') {
      where.push('flows.method = ?')
      params.push(String(filter.method).toUpperCase())
    }
    if (filter.protocol && filter.protocol !== 'all') {
      if (filter.protocol === 'ai') {
        where.push("flows.ai_meta_json IS NOT NULL AND flows.ai_meta_json LIKE '%\"isAi\":true%'")
      } else if (filter.protocol === 'ws') {
        where.push("flows.protocol IN ('ws', 'wss')")
      } else {
        where.push('flows.protocol = ?')
        params.push(filter.protocol)
      }
    }
    if (filter.mitmMode && filter.mitmMode !== 'all') {
      where.push('flows.mitm_mode = ?')
      params.push(filter.mitmMode)
    }
    if (filter.statusClass && filter.statusClass !== 'all') {
      if (filter.statusClass === '2xx') where.push('flows.status_code BETWEEN 200 AND 299')
      else if (filter.statusClass === '3xx') where.push('flows.status_code BETWEEN 300 AND 399')
      else if (filter.statusClass === '4xx') where.push('flows.status_code BETWEEN 400 AND 499')
      else if (filter.statusClass === '5xx') where.push('flows.status_code >= 500')
      else if (filter.statusClass === 'err') where.push("(flows.status_code >= 400 OR flows.error_text != '')")
    }
    if (filter.starred) {
      where.push('flows.starred = 1')
    }
    if (filter.afterSeq) {
      where.push('flows.seq > ?')
      params.push(Number(filter.afterSeq))
    }

    const limit = Math.min(500, Math.max(1, Number(filter.limit) || 120))
    const offset = Math.max(0, Number(filter.offset) || 0)
    const whereSql = where.length > 0 ? `WHERE ${where.join(' AND ')}` : ''
    const joinSql = joins.join(' ')

    const selectCols = `
      flows.seq, flows.id, flows.session_id, flows.started_at, flows.ended_at, flows.duration_ms,
      flows.source_kind, flows.peer_id, flows.peer_name, flows.client_addr,
      flows.protocol, flows.method, flows.scheme, flows.host, flows.port, flows.path, flows.url,
      flows.status_code, flows.status_text, flows.content_type, flows.req_size, flows.res_size,
      flows.mitm_mode, flows.upstream_mode, flows.matched_rules_json, flows.error_text,
      flows.starred, flows.ai_meta_json
    `

    let rows
    let totalRow
    try {
      rows = this.db
        .prepare(`SELECT ${selectCols} FROM flows ${joinSql} ${whereSql} ORDER BY flows.seq DESC LIMIT ? OFFSET ?`)
        .all(...params, limit, offset)
      totalRow = this.db
        .prepare(`SELECT COUNT(*) AS c FROM flows ${joinSql} ${whereSql}`)
        .get(...params)
    } catch {
      if (q && !filter.literalOnly) {
        return this.listFlows({ ...filter, literalOnly: true })
      }
      throw new Error('查询流量列表失败')
    }

    return {
      items: rows.map((r) => this.rowToSummary(r)),
      total: Number(totalRow?.c) || 0,
      limit,
      offset,
    }
  }

  getFlow(id) {
    const row = this.db.prepare('SELECT * FROM flows WHERE id = ?').get(id)
    return this.rowToFull(row)
  }

  getFlowsByIds(ids = []) {
    if (!Array.isArray(ids) || ids.length === 0) return []
    const placeholders = ids.map(() => '?').join(', ')
    const rows = this.db
      .prepare(`SELECT * FROM flows WHERE id IN (${placeholders}) ORDER BY seq DESC`)
      .all(...ids)
    return rows.map((r) => this.rowToFull(r))
  }

  clearFlows({ keepStarred = true } = {}) {
    if (keepStarred) {
      this.db.prepare('DELETE FROM flows WHERE starred = 0').run()
    } else {
      this.db.prepare('DELETE FROM flows').run()
    }
  }

  getStats() {
    const totals = this.db
      .prepare(`
        SELECT
          COUNT(*) AS total,
          SUM(CASE WHEN protocol != 'tcp' THEN 1 ELSE 0 END) AS api_total,
          SUM(CASE WHEN protocol = 'tcp' THEN 1 ELSE 0 END) AS tcp_total,
          SUM(CASE WHEN source_kind = 'mesh_peer' THEN 1 ELSE 0 END) AS mesh_total,
          SUM(CASE WHEN source_kind = 'adb_device' THEN 1 ELSE 0 END) AS adb_total,
          SUM(CASE WHEN source_kind IN ('adb_logcat', 'app_sdk') THEN 1 ELSE 0 END) AS sdk_total,
          SUM(CASE WHEN source_kind = 'local_proxy' THEN 1 ELSE 0 END) AS local_total,
          SUM(CASE WHEN status_code >= 400 OR error_text != '' THEN 1 ELSE 0 END) AS error_total,
          SUM(CASE WHEN ai_meta_json IS NOT NULL AND ai_meta_json LIKE '%"isAi":true%' THEN 1 ELSE 0 END) AS ai_total,
          SUM(req_size + res_size) AS total_bytes
        FROM flows
      `)
      .get()
    const peers = this.db
      .prepare(`
        SELECT source_kind, peer_id, peer_name, COUNT(*) AS count, MAX(started_at) AS last_seen
        FROM flows
        WHERE peer_id != ''
        GROUP BY source_kind, peer_id, peer_name
        ORDER BY last_seen DESC
        LIMIT 30
      `)
      .all()
    const topHosts = this.db
      .prepare(`
        SELECT
          host,
          COUNT(*) AS count,
          SUM(CASE WHEN protocol != 'tcp' THEN 1 ELSE 0 END) AS http_count,
          AVG(duration_ms) AS avg_ms,
          MAX(started_at) AS last_seen
        FROM flows
        WHERE host != ''
        GROUP BY host
        ORDER BY http_count DESC, count DESC
        LIMIT 40
      `)
      .all()
    return {
      total: Number(totals?.total) || 0,
      apiTotal: Number(totals?.api_total) || 0,
      tcpTotal: Number(totals?.tcp_total) || 0,
      meshTotal: Number(totals?.mesh_total) || 0,
      adbTotal: Number(totals?.adb_total) || 0,
      sdkTotal: Number(totals?.sdk_total) || 0,
      localTotal: Number(totals?.local_total) || 0,
      errorTotal: Number(totals?.error_total) || 0,
      aiTotal: Number(totals?.ai_total) || 0,
      totalBytes: Number(totals?.total_bytes) || 0,
      activePeers: peers.map((p) => ({
        sourceKind: p.source_kind || 'mesh_peer',
        peerId: p.peer_id,
        peerName: p.peer_name || p.peer_id,
        count: Number(p.count) || 0,
        lastSeen: Number(p.last_seen) || 0,
      })),
      topHosts: topHosts.map((h) => ({
        host: h.host,
        count: Number(h.count) || 0,
        httpCount: Number(h.http_count) || 0,
        avgMs: Math.round(Number(h.avg_ms) || 0),
        lastSeen: Number(h.last_seen) || 0,
      })),
    }
  }

  // ---- Rules CRUD ----

  listRules() {
    const rows = this.db.prepare('SELECT * FROM rules ORDER BY priority ASC, created_at ASC').all()
    return rows.map((r) => ({
      id: r.id,
      name: r.name,
      kind: r.kind,
      enabled: Boolean(r.enabled),
      priority: Number(r.priority) || 100,
      match: safeJsonParse(r.match_json, {}),
      action: safeJsonParse(r.action_json, {}),
      hitCount: Number(r.hit_count) || 0,
      createdAt: Number(r.created_at),
      updatedAt: Number(r.updated_at),
    }))
  }

  upsertRule(rule) {
    const now = Date.now()
    const id = String(rule.id || `rule_${crypto.randomUUID().slice(0, 8)}`).trim()
    const existing = this.db.prepare('SELECT created_at, hit_count FROM rules WHERE id = ?').get(id)
    this.db
      .prepare(`
        INSERT INTO rules (id, name, kind, enabled, priority, match_json, action_json, hit_count, created_at, updated_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
          name = excluded.name,
          kind = excluded.kind,
          enabled = excluded.enabled,
          priority = excluded.priority,
          match_json = excluded.match_json,
          action_json = excluded.action_json,
          updated_at = excluded.updated_at
      `)
      .run(
        id,
        String(rule.name || '未命名规则').trim(),
        String(rule.kind || 'mock').trim(),
        rule.enabled === false ? 0 : 1,
        Number(rule.priority) || 100,
        JSON.stringify(rule.match || {}),
        JSON.stringify(rule.action || {}),
        Number(existing?.hit_count) || 0,
        Number(existing?.created_at) || now,
        now,
      )
    return this.listRules().find((r) => r.id === id)
  }

  incrementRuleHit(id) {
    this.db.prepare('UPDATE rules SET hit_count = hit_count + 1 WHERE id = ?').run(id)
  }

  deleteRule(id) {
    this.db.prepare('DELETE FROM rules WHERE id = ?').run(id)
  }

  // ---- JS Hook Scripts CRUD ----

  listScripts() {
    const rows = this.db.prepare('SELECT * FROM scripts ORDER BY created_at ASC').all()
    return rows.map((r) => ({
      id: r.id,
      name: r.name,
      enabled: Boolean(r.enabled),
      matchHost: r.match_host || '*',
      code: r.code || '',
      lastError: r.last_error || '',
      hitCount: Number(r.hit_count) || 0,
      createdAt: Number(r.created_at),
      updatedAt: Number(r.updated_at),
    }))
  }

  upsertScript(script) {
    const now = Date.now()
    const id = String(script.id || `scr_${crypto.randomUUID().slice(0, 8)}`).trim()
    const existing = this.db.prepare('SELECT created_at, hit_count FROM scripts WHERE id = ?').get(id)
    this.db
      .prepare(`
        INSERT INTO scripts (id, name, enabled, match_host, code, last_error, hit_count, created_at, updated_at)
        VALUES (?, ?, ?, ?, ?, '', ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
          name = excluded.name,
          enabled = excluded.enabled,
          match_host = excluded.match_host,
          code = excluded.code,
          last_error = '',
          updated_at = excluded.updated_at
      `)
      .run(
        id,
        String(script.name || '未命名脚本').trim(),
        script.enabled === false ? 0 : 1,
        String(script.matchHost || '*').trim() || '*',
        String(script.code || ''),
        Number(existing?.hit_count) || 0,
        Number(existing?.created_at) || now,
        now,
      )
    return this.listScripts().find((s) => s.id === id)
  }

  recordScriptResult(id, errText = '') {
    this.db
      .prepare('UPDATE scripts SET hit_count = hit_count + 1, last_error = ? WHERE id = ?')
      .run(String(errText || '').slice(0, 400), id)
  }

  deleteScript(id) {
    this.db.prepare('DELETE FROM scripts WHERE id = ?').run(id)
  }

  close() {
    try {
      this.db.close()
    } catch {
      // ignore
    }
  }
}
