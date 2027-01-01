import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import dns from "node:dns/promises";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import zlib from "node:zlib";
import {
  buildReleaseChangelogMarkdown,
  evalJsonPath,
  evaluateAssertions,
  extractWorkItemRefs,
  matchParameterizedPath,
  newId,
  nowIso,
  parseJunitXml,
  substituteVars,
} from "./logic.mjs";
import { httpErr, safeJsonParse } from "./repo.mjs";

function parseIpv4(ip) {
  const parts = ip.split(".").map((n) => Number(n));
  if (parts.length !== 4 || parts.some((n) => !Number.isInteger(n) || n < 0 || n > 255)) return null;
  return parts;
}

function classifyIp(rawIp) {
  let ip = String(rawIp || "").trim().toLowerCase();
  if (ip.startsWith("::ffff:")) {
    ip = ip.slice("::ffff:".length);
  }
  const v4 = parseIpv4(ip);
  if (v4) {
    const [a, b] = v4;
    if (a === 169 && b === 254) return "metadata";
    if (a === 100 && b === 100 && v4[2] === 100 && v4[3] === 200) return "metadata"; // Alibaba Cloud metadata
    if (a === 0 || a === 127) return "loopback";
    if (a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168) || (a === 100 && b >= 64 && b <= 127)) {
      return "private";
    }
    return "public";
  }
  if (ip === "::1" || ip === "::") return "loopback";
  if (ip.startsWith("fe80:") || ip.startsWith("fe9") || ip.startsWith("fea") || ip.startsWith("feb")) return "metadata";
  if (ip.startsWith("fc") || ip.startsWith("fd")) return "private";
  return "public";
}

export async function assertSafeOutboundUrl(urlObj, { allowPrivate = false } = {}) {
  if (urlObj.protocol !== "http:" && urlObj.protocol !== "https:") {
    throw httpErr(400, `不支持的请求协议: ${urlObj.protocol}`);
  }
  const host = urlObj.hostname.toLowerCase().replace(/^\[|\]$/g, "");
  if (!host) throw httpErr(400, "缺少目标主机名");

  if (host === "metadata.google.internal" || host === "metadata") {
    throw httpErr(403, "安全策略禁止访问云元数据地址");
  }
  if (!allowPrivate && (host === "localhost" || host.endsWith(".localhost") || host.endsWith(".local"))) {
    throw httpErr(403, "协作模式下禁止代理访问宿主机回环或内网地址（可改用内置 Mock 网关）");
  }

  let addresses = [];
  if (net.isIP(host)) {
    addresses = [host];
  } else {
    try {
      const resolved = await dns.lookup(host, { all: true });
      addresses = resolved.map((r) => r.address);
    } catch {
      throw httpErr(400, `无法解析目标主机: ${host}`);
    }
  }

  for (const addr of addresses) {
    const cls = classifyIp(addr);
    if (cls === "metadata") {
      throw httpErr(403, `安全策略禁止访问链路本地/云元数据地址 (${addr})`);
    }
    if (!allowPrivate && (cls === "loopback" || cls === "private")) {
      throw httpErr(403, `协作模式下禁止代理访问宿主机回环或私网地址 (${addr})`);
    }
  }
}

export function attachRepoExtensions(repo, getLocalPort) {
  const db = repo.db;

  // =========================================================================
  // Workspaces & Atomic Hot Backup (SQLite VACUUM INTO + Blobs)
  // =========================================================================
  repo.listWorkspaces = () =>
    db
      .prepare("SELECT * FROM workspaces ORDER BY created_at ASC")
      .all()
      .map((r) => ({
        id: r.id,
        name: r.name,
        slug: r.slug,
        mode: "local",
        createdAt: r.created_at,
        updatedAt: r.updated_at,
      }));

  repo.createBackup = () => {
    const backupsRoot = path.join(repo.dataDir, "backups");
    fs.mkdirSync(backupsRoot, { recursive: true });
    const stamp = nowIso().replace(/[:.]/g, "-");
    const bundleDir = path.join(backupsRoot, `studio-${stamp}`);
    fs.mkdirSync(bundleDir, { recursive: true });
    const destDb = path.join(bundleDir, "studio.db");
    const escapedPath = destDb.replace(/'/g, "''");
    db.exec(`VACUUM INTO '${escapedPath}'`);

    const blobsSrc = repo.blobs.root;
    const blobsDest = path.join(bundleDir, "blobs");
    let blobCount = 0;
    if (fs.existsSync(blobsSrc)) {
      fs.cpSync(blobsSrc, blobsDest, { recursive: true });
      const countFiles = (dir) => {
        for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
          const full = path.join(dir, entry.name);
          if (entry.isDirectory()) countFiles(full);
          else if (!entry.name.endsWith(".mime")) blobCount++;
        }
      };
      countFiles(blobsDest);
    }

    fs.writeFileSync(
      path.join(bundleDir, "manifest.json"),
      JSON.stringify(
        {
          format: "astmora-studio-backup-v2",
          createdAt: nowIso(),
          dbFile: "studio.db",
          blobDir: "blobs",
          blobCount,
        },
        null,
        2
      ),
      "utf8"
    );
    return bundleDir;
  };

  // =========================================================================
  // API Workbench: Environments, Collections, Requests, Execute, Scenarios, Mock
  // =========================================================================
  repo.listApiEnvironments = (projectId) =>
    db
      .prepare("SELECT * FROM api_environments WHERE project_id = ? ORDER BY is_default DESC, created_at ASC")
      .all(projectId)
      .map((r) => ({
        id: r.id,
        projectId: r.project_id,
        name: r.name,
        baseUrl: r.base_url || "",
        variables: safeJsonParse(r.variables_json, {}),
        isDefault: Boolean(r.is_default),
        createdAt: r.created_at,
        updatedAt: r.updated_at,
      }));

  repo.upsertApiEnvironment = (actor, projectId, env) => {
    const now = nowIso();
    const id = env.id ? String(env.id).trim() : newId("env");
    repo.assertScopedId("api_environments", id, "project_id", projectId);
    const existing = db.prepare("SELECT created_at FROM api_environments WHERE project_id = ? AND id = ?").get(projectId, id);
    if (env.isDefault) {
      db.prepare("UPDATE api_environments SET is_default = 0 WHERE project_id = ?").run(projectId);
    }
    db.prepare(
      `INSERT INTO api_environments (id, project_id, name, base_url, variables_json, is_default, created_at, updated_at)
       VALUES (?,?,?,?,?,?,?,?)
       ON CONFLICT(id) DO UPDATE SET name=excluded.name, base_url=excluded.base_url, variables_json=excluded.variables_json, is_default=excluded.is_default, updated_at=excluded.updated_at`
    ).run(
      id,
      projectId,
      env.name || "默认环境",
      env.baseUrl || "",
      JSON.stringify(env.variables || {}),
      env.isDefault ? 1 : 0,
      existing?.created_at || now,
      now
    );
    const saved = repo.listApiEnvironments(projectId).find((e) => e.id === id);
    repo.emitChange(actor, projectId, null, "api_environment", id, "upsert", `保存环境「${saved.name}」`);
    return saved;
  };

  repo.deleteApiEnvironment = (actor, projectId, eid) => {
    db.prepare("DELETE FROM api_environments WHERE project_id = ? AND id = ?").run(projectId, eid);
    repo.emitChange(actor, projectId, null, "api_environment", eid, "delete", `删除环境 ${eid}`);
  };

  repo.listApiCollections = (projectId) =>
    db
      .prepare("SELECT * FROM api_collections WHERE project_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC")
      .all(projectId)
      .map((r) => ({
        id: r.id,
        projectId: r.project_id,
        parentId: r.parent_id || null,
        name: r.name,
        description: r.description || "",
        sortOrder: Number(r.sort_order || 0),
        deletedAt: r.deleted_at || null,
        createdAt: r.created_at,
        updatedAt: r.updated_at,
      }));

  repo.upsertApiCollection = (actor, projectId, coll) => {
    const now = nowIso();
    const id = coll.id ? String(coll.id).trim() : newId("coll");
    repo.assertScopedId("api_collections", id, "project_id", projectId);
    const existing = db.prepare("SELECT created_at FROM api_collections WHERE project_id = ? AND id = ?").get(projectId, id);
    db.prepare(
      `INSERT INTO api_collections (id, project_id, parent_id, name, description, sort_order, deleted_at, created_at, updated_at)
       VALUES (?,?,?,?,?,?,NULL,?,?)
       ON CONFLICT(id) DO UPDATE SET parent_id=excluded.parent_id, name=excluded.name, description=excluded.description, sort_order=excluded.sort_order, deleted_at=NULL, updated_at=excluded.updated_at`
    ).run(
      id,
      projectId,
      coll.parentId || null,
      coll.name || "未命名目录",
      coll.description || "",
      Number(coll.sortOrder || 0),
      existing?.created_at || now,
      now
    );
    const saved = repo.listApiCollections(projectId).find((c) => c.id === id);
    repo.emitChange(actor, projectId, null, "api_collection", id, "upsert", `接口目录「${saved.name}」`);
    return saved;
  };

  repo.deleteApiCollection = (actor, projectId, cid) => {
    const now = nowIso();
    db.prepare("UPDATE api_collections SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, cid);
    repo.emitChange(actor, projectId, null, "api_collection", cid, "delete", `删除接口目录 ${cid}`);
  };

  const rowToApiReq = (r) => ({
    id: r.id,
    projectId: r.project_id,
    collectionId: r.collection_id || null,
    name: r.name,
    method: r.method || "GET",
    url: r.url || "",
    status: r.status || "developing",
    headers: safeJsonParse(r.headers_json, []),
    queryParams: safeJsonParse(r.query_params_json, []),
    bodyType: r.body_type || "none",
    bodyContent: r.body_content || "",
    assertions: safeJsonParse(r.assertions_json, []),
    extractors: safeJsonParse(r.extractors_json, []),
    mockEnabled: Boolean(r.mock_enabled),
    mockStatus: Number(r.mock_status || 200),
    mockBody: r.mock_body || "{}",
    description: r.description || "",
    linkedBlockId: r.linked_block_id || null,
    deletedAt: r.deleted_at || null,
    createdAt: r.created_at,
    updatedAt: r.updated_at,
  });

  repo.listApiRequests = (projectId) =>
    db
      .prepare("SELECT * FROM api_requests WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at ASC")
      .all(projectId)
      .map(rowToApiReq);

  repo.upsertApiRequest = (actor, projectId, req, opts = {}) => {
    const now = nowIso();
    const id = req.id ? String(req.id).trim() : newId("api");
    repo.assertScopedId("api_requests", id, "project_id", projectId);
    const existing = db.prepare("SELECT * FROM api_requests WHERE project_id = ? AND id = ?").get(projectId, id);
    const before = existing ? rowToApiReq(existing) : null;
    const method = String(req.method || "GET").trim().toUpperCase() || "GET";
    db.prepare(
      `INSERT INTO api_requests (
         id, project_id, collection_id, name, method, url, status,
         headers_json, query_params_json, body_type, body_content,
         assertions_json, extractors_json, mock_enabled, mock_status, mock_body,
         description, linked_block_id, deleted_at, created_at, updated_at
       ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,NULL,?,?)
       ON CONFLICT(id) DO UPDATE SET
         collection_id=excluded.collection_id, name=excluded.name, method=excluded.method,
         url=excluded.url, status=excluded.status, headers_json=excluded.headers_json,
         query_params_json=excluded.query_params_json, body_type=excluded.body_type,
         body_content=excluded.body_content, assertions_json=excluded.assertions_json,
         extractors_json=excluded.extractors_json, mock_enabled=excluded.mock_enabled,
         mock_status=excluded.mock_status, mock_body=excluded.mock_body,
         description=excluded.description, linked_block_id=excluded.linked_block_id,
         deleted_at=NULL, updated_at=excluded.updated_at`
    ).run(
      id,
      projectId,
      req.collectionId || null,
      req.name || `${method} ${req.url || "/"}`,
      method,
      req.url || "",
      req.status || "developing",
      JSON.stringify(req.headers || []),
      JSON.stringify(req.queryParams || []),
      req.bodyType || "none",
      req.bodyContent || "",
      JSON.stringify(req.assertions || []),
      JSON.stringify(req.extractors || []),
      req.mockEnabled ? 1 : 0,
      Number(req.mockStatus || 200),
      req.mockBody || "{}",
      req.description || "",
      req.linkedBlockId || null,
      existing?.created_at || now,
      now
    );
    const saved = rowToApiReq(db.prepare("SELECT * FROM api_requests WHERE id = ?").get(id));
    if (!opts.silent) {
      repo.emitChange(actor, projectId, null, "api_request", id, existing ? "update" : "create", `${saved.method} ${saved.url}`, before, saved);
    }
    return saved;
  };

  repo.deleteApiRequest = (actor, projectId, rid) => {
    const now = nowIso();
    db.prepare("UPDATE api_requests SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, rid);
    db.prepare("DELETE FROM test_case_api_links WHERE project_id = ? AND api_request_id = ?").run(projectId, rid);
    repo.emitChange(actor, projectId, null, "api_request", rid, "delete", `删除接口 ${rid}`);
  };

  repo.matchMockRequest = (projectId, method, reqPath) => {
    const clean = `/${String(reqPath || "").replace(/^\/+/, "").split("?")[0]}`;
    const m = String(method || "GET").toUpperCase();
    const reqs = repo.listApiRequests(projectId).filter((r) => r.mockEnabled);

    let bestMatch = null;
    for (const r of reqs) {
      if (r.method.toUpperCase() !== m && r.method.toUpperCase() !== "ANY") continue;
      let p = String(r.url || "")
        .replace(/^\{\{baseUrl\}\}/, "")
        .replace(/^https?:\/\/[^/]+/, "")
        .replace(new RegExp(`^/?api/mock/${projectId}`), "");
      p = `/${p.replace(/^\/+/, "").split("?")[0]}`;

      const matched = matchParameterizedPath(p, clean);
      if (!matched) continue;
      if (!bestMatch || (matched.exact && !bestMatch.exact)) {
        bestMatch = { req: r, params: matched.params, exact: matched.exact };
        if (matched.exact) break;
      }
    }
    if (!bestMatch) return null;

    const templateVars = {};
    for (const [k, v] of Object.entries(bestMatch.params)) {
      templateVars[k] = v;
      templateVars[`params.${k}`] = v;
    }
    const body = substituteVars(bestMatch.req.mockBody || "{}", templateVars);
    return {
      status: bestMatch.req.mockStatus || 200,
      body,
      params: bestMatch.params,
    };
  };

  repo.listApiHistory = (projectId, limit = 30) => {
    const cap = Math.max(1, Math.min(100, Number(limit) || 30));
    return db
      .prepare("SELECT * FROM api_request_history WHERE project_id = ? ORDER BY created_at DESC LIMIT ?")
      .all(projectId, cap)
      .map((r) => ({
        id: r.id,
        projectId: r.project_id,
        apiRequestId: r.api_request_id || null,
        name: r.name || "",
        method: r.method || "GET",
        url: r.url || "",
        statusCode: Number(r.status_code || 0),
        durationMs: Number(r.duration_ms || 0),
        passed: Boolean(r.passed),
        request: safeJsonParse(r.request_json, {}),
        response: safeJsonParse(r.response_json, {}),
        executedBy: r.executed_by || "",
        createdAt: r.created_at,
      }));
  };

  repo.clearApiHistory = (actor, projectId) => {
    db.prepare("DELETE FROM api_request_history WHERE project_id = ?").run(projectId);
    repo.emitChange(actor, projectId, null, "api_request", projectId, "clear_history", "清空接口调试历史");
  };

  const recordApiHistory = (actor, projectId, apiReq, result, extraMeta) => {
    if (extraMeta?.fromAutomation || extraMeta?.skipHistory) return;
    try {
      const id = newId("ahist");
      const now = nowIso();
      db.prepare(
        `INSERT INTO api_request_history
         (id, project_id, api_request_id, name, method, url, status_code, duration_ms, passed, request_json, response_json, executed_by, created_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)`
      ).run(
        id,
        projectId,
        apiReq.id || null,
        result.stepName || apiReq.name || "",
        result.method || "GET",
        result.resolvedUrl || apiReq.url || "",
        Number(result.statusCode || 0),
        Number(result.durationMs || 0),
        result.passed ? 1 : 0,
        JSON.stringify({
          id: apiReq.id || null,
          name: apiReq.name || "",
          method: apiReq.method || "GET",
          url: apiReq.url || "",
          headers: apiReq.headers || [],
          queryParams: apiReq.queryParams || [],
          bodyType: apiReq.bodyType || "none",
          bodyContent: String(apiReq.bodyContent || "").slice(0, 8192),
        }),
        JSON.stringify({
          ...result,
          responseBody: String(result.responseBody || "").slice(0, 16384),
        }),
        actor?.actorName || "本地开发者",
        now
      );
      db.prepare(
        `DELETE FROM api_request_history
         WHERE project_id = ? AND id NOT IN (
           SELECT id FROM api_request_history WHERE project_id = ? ORDER BY created_at DESC LIMIT 50
         )`
      ).run(projectId, projectId);
    } catch {
      // ignore history errors
    }
  };

  repo.executeApiRequest = async (actor, projectId, apiReq, environmentId, runtimeVars = {}, extraMeta = {}) => {
    const envs = repo.listApiEnvironments(projectId);
    const env = envs.find((e) => e.id === environmentId) || envs.find((e) => e.isDefault) || null;
    const localPort = getLocalPort();
    const localBase = `http://127.0.0.1:${localPort}`;
    const vars = {
      projectId,
      baseUrl: env?.baseUrl || localBase,
      ...(env?.variables || {}),
      ...runtimeVars,
    };

    let rawUrl = substituteVars(apiReq.url || "", vars).trim();
    if (!rawUrl) rawUrl = "/api/health";
    if (rawUrl.startsWith("/")) {
      const prefix = (vars.baseUrl || localBase).replace(/\/+$/, "");
      rawUrl = `${prefix}${rawUrl}`;
    } else if (!/^https?:\/\//i.test(rawUrl)) {
      const prefix = (vars.baseUrl || localBase).replace(/\/+$/, "");
      rawUrl = `${prefix}/${rawUrl}`;
    }

    let u;
    try {
      u = new URL(rawUrl);
    } catch {
      throw httpErr(400, `无效的目标 URL: ${rawUrl}`);
    }

    for (const qp of apiReq.queryParams || []) {
      if (qp.enabled === false || !qp.key) continue;
      u.searchParams.set(substituteVars(qp.key, vars), substituteVars(qp.value || "", vars));
    }

    const method = String(apiReq.method || "GET").toUpperCase();
    const started = Date.now();

    // Fast, SSRF-safe in-process execution when targeting this project's own Mock Gateway
    const mockPrefix = `/api/mock/${projectId}/`;
    const isLocalStudioHost =
      (u.hostname === "127.0.0.1" || u.hostname === "localhost") &&
      (Number(u.port || (u.protocol === "https:" ? 443 : 80)) === Number(localPort));
    if (isLocalStudioHost && u.pathname.startsWith(mockPrefix)) {
      const rest = u.pathname.slice(mockPrefix.length);
      const matched = repo.matchMockRequest(projectId, method, rest);
      const durationMs = Date.now() - started;
      if (!matched) {
        return {
          stepName: extraMeta.stepName || apiReq.name || `${method} ${u.pathname}`,
          apiRequestId: apiReq.id || null,
          testCaseId: extraMeta.testCaseId || null,
          method,
          resolvedUrl: u.toString(),
          statusCode: 404,
          durationMs,
          responseSize: 0,
          responseHeaders: { "x-studio-mock": "miss" },
          responseBody: JSON.stringify({ error: `Mock 未命中或未开启: ${method} /${rest}` }),
          assertions: evaluateAssertions(apiReq.assertions, { statusCode: 404, durationMs, bodyText: "", bodyJson: null }),
          extractedVars: {},
          passed: false,
          error: null,
        };
      }
      let bodyJson = null;
      try {
        bodyJson = JSON.parse(matched.body);
      } catch {
        bodyJson = null;
      }
      const responseHeaders = {
        "content-type": bodyJson !== null ? "application/json; charset=utf-8" : "text/plain; charset=utf-8",
        "x-studio-mock": "hit",
      };
      const extractedVars = {};
      for (const ext of apiReq.extractors || []) {
        if (ext.enabled === false || !ext.varName) continue;
        if (ext.source === "header") {
          const val = responseHeaders[String(ext.expression || "").toLowerCase()];
          if (val !== undefined) extractedVars[ext.varName] = String(val);
        } else {
          const jp = evalJsonPath(bodyJson, ext.expression);
          if (jp.found && jp.value !== undefined) {
            extractedVars[ext.varName] = typeof jp.value === "object" ? JSON.stringify(jp.value) : String(jp.value);
          }
        }
      }
      const assertions = evaluateAssertions(apiReq.assertions, {
        statusCode: matched.status,
        durationMs,
        bodyText: matched.body,
        bodyJson,
      });
      const passed = assertions.length > 0 ? assertions.every((a) => a.passed) : matched.status >= 200 && matched.status < 400;
      const mockResult = {
        stepName: extraMeta.stepName || apiReq.name || `${method} ${u.pathname}`,
        apiRequestId: apiReq.id || null,
        testCaseId: extraMeta.testCaseId || null,
        method,
        resolvedUrl: u.toString(),
        statusCode: matched.status,
        durationMs,
        responseSize: Buffer.byteLength(matched.body, "utf8"),
        responseHeaders,
        responseBody: matched.body.slice(0, 64 * 1024),
        assertions,
        extractedVars,
        passed,
        error: null,
      };
      recordApiHistory(actor, projectId, apiReq, mockResult, extraMeta);
      return mockResult;
    }

    // Strict SSRF check before any outbound network fetch
    const allowPrivate =
      process.env.ASTMORA_STUDIO_ALLOW_LOCAL_FETCH === "1" ||
      (!actor?.ssoAuthenticated && process.env.ASTMORA_STUDIO_BLOCK_LOCAL_FETCH !== "1");
    await assertSafeOutboundUrl(u, { allowPrivate });

    const headers = {};
    for (const h of apiReq.headers || []) {
      if (h.enabled === false || !h.key) continue;
      headers[substituteVars(h.key, vars)] = substituteVars(h.value || "", vars);
    }

    let body;
    if (!["GET", "HEAD"].includes(method) && apiReq.bodyType && apiReq.bodyType !== "none") {
      body = substituteVars(apiReq.bodyContent || "", vars);
      if (apiReq.bodyType === "json" && !Object.keys(headers).some((k) => k.toLowerCase() === "content-type")) {
        headers["Content-Type"] = "application/json";
      } else if (
        apiReq.bodyType === "form-urlencoded" &&
        !Object.keys(headers).some((k) => k.toLowerCase() === "content-type")
      ) {
        headers["Content-Type"] = "application/x-www-form-urlencoded";
      }
    }

    try {
      const resp = await fetch(u.toString(), {
        method,
        headers,
        body,
        redirect: "manual",
        signal: AbortSignal.timeout(20000),
      });
      const bodyText = await resp.text();
      const durationMs = Date.now() - started;
      const responseHeaders = {};
      resp.headers.forEach((v, k) => {
        responseHeaders[k] = v;
      });
      let bodyJson = null;
      try {
        bodyJson = JSON.parse(bodyText);
      } catch {
        bodyJson = null;
      }

      const extractedVars = {};
      for (const ext of apiReq.extractors || []) {
        if (ext.enabled === false || !ext.varName) continue;
        if (ext.source === "header") {
          const val = responseHeaders[String(ext.expression || "").toLowerCase()];
          if (val !== undefined) extractedVars[ext.varName] = String(val);
        } else {
          const jp = evalJsonPath(bodyJson, ext.expression);
          if (jp.found && jp.value !== undefined) {
            extractedVars[ext.varName] = typeof jp.value === "object" ? JSON.stringify(jp.value) : String(jp.value);
          }
        }
      }

      const assertions = evaluateAssertions(apiReq.assertions, {
        statusCode: resp.status,
        durationMs,
        bodyText,
        bodyJson,
      });
      const passed = assertions.length > 0 ? assertions.every((a) => a.passed) : resp.status >= 200 && resp.status < 400;

      const okResult = {
        stepName: extraMeta.stepName || apiReq.name || `${method} ${u.pathname}`,
        apiRequestId: apiReq.id || null,
        testCaseId: extraMeta.testCaseId || null,
        method,
        resolvedUrl: u.toString(),
        statusCode: resp.status,
        durationMs,
        responseSize: Buffer.byteLength(bodyText, "utf8"),
        responseHeaders,
        responseBody: bodyText.slice(0, 64 * 1024),
        assertions,
        extractedVars,
        passed,
        error: null,
      };
      recordApiHistory(actor, projectId, apiReq, okResult, extraMeta);
      return okResult;
    } catch (e) {
      const errResult = {
        stepName: extraMeta.stepName || apiReq.name || `${method} ${u.pathname}`,
        apiRequestId: apiReq.id || null,
        testCaseId: extraMeta.testCaseId || null,
        method,
        resolvedUrl: u.toString(),
        statusCode: 0,
        durationMs: Date.now() - started,
        responseSize: 0,
        responseHeaders: {},
        responseBody: "",
        assertions: [],
        extractedVars: {},
        passed: false,
        error: String(e?.message || e),
      };
      recordApiHistory(actor, projectId, apiReq, errResult, extraMeta);
      return errResult;
    }
  };

  repo.listTestScenarios = (projectId) =>
    db
      .prepare("SELECT * FROM test_scenarios WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at DESC")
      .all(projectId)
      .map((r) => ({
        id: r.id,
        projectId: r.project_id,
        name: r.name,
        description: r.description || "",
        environmentId: r.environment_id || null,
        steps: safeJsonParse(r.steps_json, []),
        deletedAt: r.deleted_at || null,
        createdAt: r.created_at,
        updatedAt: r.updated_at,
      }));

  repo.upsertTestScenario = (actor, projectId, sc) => {
    const now = nowIso();
    const id = sc.id ? String(sc.id).trim() : newId("scen");
    repo.assertScopedId("test_scenarios", id, "project_id", projectId);
    const existing = db.prepare("SELECT created_at FROM test_scenarios WHERE project_id = ? AND id = ?").get(projectId, id);
    db.prepare(
      `INSERT INTO test_scenarios (id, project_id, name, description, environment_id, steps_json, deleted_at, created_at, updated_at)
       VALUES (?,?,?,?,?,?,NULL,?,?)
       ON CONFLICT(id) DO UPDATE SET name=excluded.name, description=excluded.description, environment_id=excluded.environment_id, steps_json=excluded.steps_json, deleted_at=NULL, updated_at=excluded.updated_at`
    ).run(id, projectId, sc.name || "自动化场景", sc.description || "", sc.environmentId || null, JSON.stringify(sc.steps || []), existing?.created_at || now, now);
    const saved = repo.listTestScenarios(projectId).find((s) => s.id === id);
    repo.emitChange(actor, projectId, null, "test_scenario", id, "upsert", `自动化场景「${saved.name}」`);
    return saved;
  };

  repo.deleteTestScenario = (actor, projectId, sid) => {
    const now = nowIso();
    db.prepare("UPDATE test_scenarios SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, sid);
    repo.emitChange(actor, projectId, null, "test_scenario", sid, "delete", `删除自动化场景 ${sid}`);
  };

  repo.listAutomationRuns = (projectId) =>
    db
      .prepare("SELECT * FROM automation_runs WHERE project_id = ? ORDER BY created_at DESC LIMIT 50")
      .all(projectId)
      .map((r) => ({
        id: r.id,
        projectId: r.project_id,
        targetType: r.target_type,
        targetId: r.target_id,
        targetName: r.target_name,
        environmentId: r.environment_id || null,
        environmentName: r.environment_name || "",
        status: r.status,
        totalCount: Number(r.total_count || 0),
        passedCount: Number(r.passed_count || 0),
        failedCount: Number(r.failed_count || 0),
        durationMs: Number(r.duration_ms || 0),
        results: safeJsonParse(r.results_json, []),
        triggeredBy: r.triggered_by || "",
        createdAt: r.created_at,
      }));

  repo.runAutomation = async (actor, projectId, { targetType, targetId, environmentId }) => {
    const allReqs = repo.listApiRequests(projectId);
    const reqMap = new Map(allReqs.map((r) => [r.id, r]));
    const envs = repo.listApiEnvironments(projectId);
    const env = envs.find((e) => e.id === environmentId) || envs.find((e) => e.isDefault) || null;
    let targetName = targetId;
    const queue = [];

    if (targetType === "test_scenario") {
      const sc = repo.listTestScenarios(projectId).find((s) => s.id === targetId);
      if (!sc) throw httpErr(404, `Scenario not found: ${targetId}`);
      targetName = sc.name;
      for (const st of sc.steps || []) {
        if (st.enabled === false) continue;
        const r = reqMap.get(st.apiRequestId);
        if (r) queue.push({ apiReq: r, stepName: st.name || r.name });
      }
    } else if (targetType === "api_collection") {
      const coll = repo.listApiCollections(projectId).find((c) => c.id === targetId);
      targetName = coll?.name || targetId;
      for (const r of allReqs.filter((x) => x.collectionId === targetId)) {
        queue.push({ apiReq: r, stepName: r.name });
      }
    } else if (targetType === "test_case") {
      const tc = repo.listTestCases(projectId).find((c) => c.id === targetId);
      if (!tc) throw httpErr(404, `TestCase not found: ${targetId}`);
      targetName = tc.title;
      const r = tc.linkedApiRequestId ? reqMap.get(tc.linkedApiRequestId) : null;
      if (r) queue.push({ apiReq: r, stepName: tc.title, testCaseId: tc.id });
    } else if (targetType === "test_suite" || targetType === "test_plan") {
      let tcs = repo.listTestCases(projectId);
      if (targetType === "test_suite") {
        const suite = repo.listTestSuites(projectId).find((s) => s.id === targetId);
        targetName = suite?.name || targetId;
        tcs = tcs.filter((c) => c.suiteId === targetId);
      } else {
        const plan = repo.listTestPlans(projectId).find((p) => p.id === targetId);
        targetName = plan?.name || targetId;
        const set = new Set(plan?.testCaseIds || []);
        tcs = tcs.filter((c) => set.has(c.id));
      }
      for (const tc of tcs) {
        const r = tc.linkedApiRequestId ? reqMap.get(tc.linkedApiRequestId) : null;
        if (r) queue.push({ apiReq: r, stepName: tc.title, testCaseId: tc.id });
      }
    }

    const started = Date.now();
    const vars = {};
    const results = [];
    for (const item of queue) {
      const res = await repo.executeApiRequest(actor, projectId, item.apiReq, env?.id, vars, {
        stepName: item.stepName,
        testCaseId: item.testCaseId,
        fromAutomation: true,
      });
      Object.assign(vars, res.extractedVars || {});
      results.push(res);
      if (item.testCaseId) {
        db.prepare("UPDATE test_cases SET status = ?, last_runner = ?, last_run_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(
          res.passed ? "passed" : "failed",
          "Automation Runner",
          nowIso(),
          nowIso(),
          projectId,
          item.testCaseId
        );
      }
    }

    const passedCount = results.filter((r) => r.passed).length;
    const failedCount = results.length - passedCount;
    const id = newId("arun");
    const now = nowIso();
    const durationMs = Date.now() - started;
    const status = failedCount === 0 ? "passed" : "failed";
    db.prepare(
      `INSERT INTO automation_runs (
        id, project_id, target_type, target_id, target_name, environment_id, environment_name,
        status, total_count, passed_count, failed_count, duration_ms, results_json, triggered_by, created_at
      ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`
    ).run(
      id,
      projectId,
      targetType,
      targetId,
      targetName,
      env?.id || null,
      env?.name || "默认环境",
      status,
      results.length,
      passedCount,
      failedCount,
      durationMs,
      JSON.stringify(results),
      actor?.actorName || "本地开发者",
      now
    );
    const run = {
      id,
      projectId,
      targetType,
      targetId,
      targetName,
      environmentId: env?.id || null,
      environmentName: env?.name || "默认环境",
      status,
      totalCount: results.length,
      passedCount,
      failedCount,
      durationMs,
      results,
      triggeredBy: actor?.actorName || "本地开发者",
      createdAt: now,
    };
    repo.emitChange(actor, projectId, null, "automation_run", id, "run", `自动化执行 ${targetName}: ${passedCount}/${results.length}`);
    return run;
  };

  // =========================================================================
  // Entity Attachments (Blob-backed)
  // =========================================================================
  const rowToDriveNode = (r) => ({
    id: r.id,
    projectId: r.project_id,
    parentId: r.parent_id || null,
    ancestorPath: safeJsonParse(r.ancestor_path_json, []),
    nodeType: r.node_type,
    name: r.name,
    currentVersionId: r.current_version_id || null,
    currentBlobSha256: r.current_blob_sha256 || null,
    versionCount: Number(r.version_count || 0),
    mimeType: r.mime_type || "application/octet-stream",
    sizeBytes: Number(r.size_bytes || 0),
    createdBy: r.created_by || "",
    version: Number(r.version || 1),
    deletedAt: r.deleted_at || null,
    createdAt: r.created_at,
    updatedAt: r.updated_at,
  });

  repo.uploadDriveFile = (actor, projectId, { filename, bytes, mimeType, parentId = null, note = "" }) => {
    const cleanName = path.basename(String(filename || "untitled.bin").trim()) || "untitled.bin";
    const blob = repo.blobs.put(bytes, mimeType || "application/octet-stream");
    const now = nowIso();
    const existing = parentId
      ? db
          .prepare("SELECT * FROM drive_nodes WHERE project_id = ? AND parent_id = ? AND name = ? AND node_type = 'file' AND deleted_at IS NULL")
          .get(projectId, parentId, cleanName)
      : db
          .prepare("SELECT * FROM drive_nodes WHERE project_id = ? AND parent_id IS NULL AND name = ? AND node_type = 'file' AND deleted_at IS NULL")
          .get(projectId, cleanName);

    const nodeId = existing?.id || newId("drv");
    const versionNo = existing ? Number(existing.version_count || 0) + 1 : 1;
    const versionId = newId("ver");

    db.prepare(
      `INSERT INTO drive_file_versions (id, node_id, project_id, version_no, blob_sha256, size_bytes, mime_type, note, created_by, created_at)
       VALUES (?,?,?,?,?,?,?,?,?,?)`
    ).run(versionId, nodeId, projectId, versionNo, blob.sha256, blob.sizeBytes, blob.mimeType, note || `v${versionNo}`, actor?.actorName || "本地开发者", now);

    if (existing) {
      db.prepare(
        `UPDATE drive_nodes SET current_version_id=?, current_blob_sha256=?, version_count=?, mime_type=?, size_bytes=?, version=version+1, updated_at=? WHERE id=?`
      ).run(versionId, blob.sha256, versionNo, blob.mimeType, blob.sizeBytes, now, nodeId);
    } else {
      db.prepare(
        `INSERT INTO drive_nodes (id, project_id, parent_id, ancestor_path_json, node_type, name, current_version_id, current_blob_sha256, version_count, mime_type, size_bytes, created_by, version, created_at, updated_at)
         VALUES (?,?,?,'[]','file',?,?,?,?,?,?,?,1,?,?)`
      ).run(nodeId, projectId, parentId || null, cleanName, versionId, blob.sha256, versionNo, blob.mimeType, blob.sizeBytes, actor?.actorName || "本地开发者", now, now);
    }

    const node = rowToDriveNode(db.prepare("SELECT * FROM drive_nodes WHERE id = ?").get(nodeId));
    const version = {
      id: versionId,
      nodeId,
      projectId,
      versionNo,
      blobSha256: blob.sha256,
      sizeBytes: blob.sizeBytes,
      mimeType: blob.mimeType,
      note: note || `v${versionNo}`,
      createdBy: actor?.actorName || "本地开发者",
      createdAt: now,
    };
    repo.emitChange(actor, projectId, null, "attachment", nodeId, "upload", `上传附件「${cleanName}」(v${versionNo})`);
    return { node, version };
  };

  repo.listAttachments = (projectId, entityType, entityId) =>
    db
      .prepare(
        `SELECT a.*, d.name AS drive_node_name, d.mime_type, d.current_blob_sha256
         FROM entity_attachments a LEFT JOIN drive_nodes d ON d.id = a.drive_node_id
         WHERE a.project_id = ? AND a.entity_type = ? AND a.entity_id = ? ORDER BY a.created_at DESC`
      )
      .all(projectId, entityType, entityId)
      .map((r) => ({
        id: r.id,
        projectId: r.project_id,
        entityType: r.entity_type,
        entityId: r.entity_id,
        driveNodeId: r.drive_node_id,
        driveNodeName: r.drive_node_name || r.drive_node_id,
        mimeType: r.mime_type || "application/octet-stream",
        blobSha256: r.current_blob_sha256 || null,
        createdBy: r.created_by || "",
        createdAt: r.created_at,
      }));

  repo.addAttachment = (actor, projectId, entityType, entityId, driveNodeId) => {
    const id = newId("att");
    const now = nowIso();
    db.prepare(
      "INSERT OR IGNORE INTO entity_attachments (id, project_id, entity_type, entity_id, drive_node_id, created_by, created_at) VALUES (?,?,?,?,?,?,?)"
    ).run(id, projectId, entityType, entityId, driveNodeId, actor?.actorName || "本地开发者", now);
    return repo.listAttachments(projectId, entityType, entityId).find((a) => a.driveNodeId === driveNodeId);
  };

  // =========================================================================
  // Git Status & Lossless Project Bundle Export/Import
  // =========================================================================
  repo.gitStatus = (projectId) => {
    const ws = repo.getWorkspace(projectId);
    const repoPath = String(ws.project.repoPath || "").trim();
    if (!repoPath || !fs.existsSync(repoPath)) {
      return { available: false, repoPath, branch: null, dirtyFiles: [], recentCommits: [], error: repoPath ? "目录不存在" : "尚未绑定本地代码仓路径" };
    }
    try {
      const branch = execFileSync("git", ["-C", repoPath, "rev-parse", "--abbrev-ref", "HEAD"], { encoding: "utf8", timeout: 4000 }).trim();
      const porcelain = execFileSync("git", ["-C", repoPath, "status", "--porcelain"], { encoding: "utf8", timeout: 4000 });
      const dirtyFiles = porcelain.split(/\r?\n/).filter(Boolean).slice(0, 60);
      const logRaw = execFileSync("git", ["-C", repoPath, "log", "-n", "12", "--pretty=format:%h%x09%s%x09%cI%x09%an"], { encoding: "utf8", timeout: 4000 });
      const recentCommits = logRaw
        .split(/\r?\n/)
        .filter(Boolean)
        .map((line) => {
          const [hash, subject, at, author] = line.split("\t");
          return { hash: hash || "", subject: subject || "", at: at || "", author: author || "" };
        });
      return { available: true, repoPath, branch, dirtyFiles, recentCommits, error: null };
    } catch (e) {
      return { available: false, repoPath, branch: null, dirtyFiles: [], recentCommits: [], error: String(e?.message || e) };
    }
  };

  repo.exportProjectBundle = (projectId) => {
    const ws = repo.getWorkspace(projectId);
    const workItems = repo.listWorkItems(projectId);
    const relations = db
      .prepare("SELECT * FROM work_item_relations WHERE project_id = ? ORDER BY created_at ASC")
      .all(projectId)
      .map((r) => ({
        id: r.id,
        sourceId: r.source_id,
        targetId: r.target_id,
        relationType: r.relation_type,
        createdAt: r.created_at,
      }));
    const comments = repo.listComments(projectId);
    const savedViews = repo.listSavedViews(projectId);

    // Collect all referenced blobs (screens + attachments) so export is self-contained
    const blobHashes = new Set();
    for (const epic of ws.epics || []) {
      for (const scr of epic.screens || []) {
        if (scr.htmlBlobSha256) blobHashes.add(scr.htmlBlobSha256);
        if (scr.imageBlobSha256) blobHashes.add(scr.imageBlobSha256);
      }
      for (const blk of epic.canvasBlocks || []) {
        if (blk.blobSha256) blobHashes.add(blk.blobSha256);
      }
    }
    for (const d of db
      .prepare("SELECT current_blob_sha256 FROM drive_nodes WHERE project_id = ? AND deleted_at IS NULL AND current_blob_sha256 IS NOT NULL")
      .all(projectId)) {
      blobHashes.add(d.current_blob_sha256);
    }
    const blobs = {};
    for (const sha of blobHashes) {
      const b = repo.blobs.get(sha);
      if (b) {
        blobs[sha] = { mimeType: b.mimeType, base64: b.bytes.toString("base64") };
      }
    }

    const payload = {
      format: "astmora-studio-bundle-v3",
      exportedAt: nowIso(),
      workspace: ws,
      workItems,
      relations,
      comments,
      savedViews,
      cycles: repo.listCycles(projectId),
      modules: repo.listModules(projectId),
      intake: repo.listIntake(projectId),
      apiEnvironments: repo.listApiEnvironments(projectId),
      apiCollections: repo.listApiCollections(projectId),
      apiRequests: repo.listApiRequests(projectId),
      testSuites: repo.listTestSuites(projectId),
      testPlans: repo.listTestPlans(projectId),
      testScenarios: repo.listTestScenarios(projectId),
      blobs,
    };
    return zlib.gzipSync(Buffer.from(JSON.stringify(payload, null, 2), "utf8"));
  };

  repo.importProjectBundle = (actor, rawBuf) => {
    let text;
    try {
      text = zlib.gunzipSync(rawBuf).toString("utf8");
    } catch {
      text = rawBuf.toString("utf8");
    }
    const parsed = JSON.parse(text);
    const ws = parsed.workspace || parsed;
    if (!ws?.project?.name) throw httpErr(400, "Invalid bundle payload");

    // Restore blobs first so screen/attachment hashes resolve cleanly
    if (parsed.blobs && typeof parsed.blobs === "object") {
      for (const item of Object.values(parsed.blobs)) {
        if (item && typeof item.base64 === "string") {
          repo.blobs.put(Buffer.from(item.base64, "base64"), item.mimeType || "application/octet-stream");
        }
      }
    }

    const created = repo.createProject(actor, {
      id: ws.project.id,
      name: ws.project.name,
      tagline: ws.project.tagline,
      platform: ws.project.platform,
      repoPath: "", // Never auto-bind arbitrary repo paths from untrusted bundles
      astmoraProjectId: ws.project.astmoraProjectId,
      brandColor: ws.project.tokens?.brandColor,
      skipStarterCanvas: true,
    });
    const pid = created.project.id;
    if (ws.project.tokens || ws.project.userRoles) {
      repo.saveProject(actor, pid, {
        tokens: ws.project.tokens,
        userRoles: ws.project.userRoles,
        activeEpicId: ws.project.activeEpicId,
      });
    }
    for (const epic of ws.epics || []) {
      repo.saveEpic(actor, pid, epic);
      for (const bd of epic.canvasBoards || []) {
        repo.upsertCanvasBoard(actor, pid, epic.id, bd, { silent: true });
      }
      for (const cb of epic.canvasBlocks || []) {
        repo.upsertCanvasBlock(actor, pid, epic.id, cb, { silent: true });
      }
    }
    for (const m of parsed.modules || []) repo.upsertModule(actor, pid, m, { silent: true });
    for (const c of parsed.cycles || []) repo.upsertCycle(actor, pid, c, { silent: true });
    for (const w of parsed.workItems || []) repo.upsertWorkItem(actor, pid, w, { silent: true });
    for (const rel of parsed.relations || []) {
      if (rel.sourceId && rel.targetId && rel.sourceId !== rel.targetId) {
        repo.addRelation(actor, pid, rel.sourceId, rel.targetId, rel.relationType || "relates_to");
      }
    }
    for (const item of parsed.intake || []) repo.upsertIntake(actor, pid, item, { silent: true });
    for (const sv of parsed.savedViews || []) repo.upsertSavedView(actor, pid, sv);
    for (const cmt of parsed.comments || []) {
      if (cmt.entityType && cmt.entityId && cmt.body) {
        repo.createComment(actor, pid, { entityType: cmt.entityType, entityId: cmt.entityId, body: cmt.body });
      }
    }
    for (const env of parsed.apiEnvironments || []) repo.upsertApiEnvironment(actor, pid, env);
    for (const col of parsed.apiCollections || []) repo.upsertApiCollection(actor, pid, col);
    for (const reqItem of parsed.apiRequests || []) repo.upsertApiRequest(actor, pid, reqItem, { silent: true });
    for (const suite of parsed.testSuites || []) repo.upsertTestSuite(actor, pid, suite);
    for (const plan of parsed.testPlans || []) repo.upsertTestPlan(actor, pid, plan);
    for (const sc of parsed.testScenarios || []) repo.upsertTestScenario(actor, pid, sc);
    return repo.getWorkspace(pid).project;
  };

  // =========================================================================
  // SDLC Pipeline 1: Webhook Security, Git / PR Auto-Linkage & Transitions
  // =========================================================================
  repo.getPipelineConfig = (actor, projectId) => {
    const row = db
      .prepare("SELECT id, webhook_secret, deploy_webhook_url FROM projects WHERE id = ? AND deleted_at IS NULL")
      .get(projectId);
    if (!row) throw httpErr(404, `Project not found: ${projectId}`);
    return {
      projectId: row.id,
      hasWebhookSecret: Boolean(row.webhook_secret),
      webhookSecret: actor?.canAdmin ? row.webhook_secret || "" : "",
      deployWebhookUrl: row.deploy_webhook_url || "",
    };
  };

  repo.rotateWebhookSecret = (actor, projectId) => {
    if (!actor?.canAdmin) throw httpErr(403, "仅空间管理员可生成或轮换 Webhook 密钥");
    const row = db
      .prepare("SELECT id FROM projects WHERE id = ? AND deleted_at IS NULL")
      .get(projectId);
    if (!row) throw httpErr(404, `Project not found: ${projectId}`);
    const secret = `whsec_${crypto.randomBytes(24).toString("hex")}`;
    db.prepare("UPDATE projects SET webhook_secret = ?, updated_at = ? WHERE id = ?").run(
      secret,
      nowIso(),
      projectId
    );
    repo.emitChange(actor, projectId, null, "project", projectId, "rotate_webhook_secret", "轮换工程管道 Webhook 密钥");
    return { projectId, webhookSecret: secret, hasWebhookSecret: true };
  };

  repo.verifyWebhookSecret = (projectId, reqHeaders, rawBodyBuf) => {
    const row = db
      .prepare("SELECT id, workspace_id, webhook_secret FROM projects WHERE id = ? AND deleted_at IS NULL")
      .get(projectId);
    if (!row) throw httpErr(404, `Project not found: ${projectId}`);
    const secret = String(row.webhook_secret || "").trim();
    if (!secret) return { matched: false, hasSecret: false, workspaceId: row.workspace_id };

    const safeEq = (a, b) => {
      const ba = Buffer.from(String(a || ""), "utf8");
      const bb = Buffer.from(String(b || ""), "utf8");
      return ba.length > 0 && ba.length === bb.length && crypto.timingSafeEqual(ba, bb);
    };

    const directToken = String(
      reqHeaders["x-studio-webhook-secret"] || reqHeaders["x-gitlab-token"] || ""
    ).trim();
    if (directToken && safeEq(directToken, secret)) {
      return { matched: true, hasSecret: true, workspaceId: row.workspace_id };
    }

    const hubSig = String(reqHeaders["x-hub-signature-256"] || "").trim();
    if (hubSig.startsWith("sha256=")) {
      const expected =
        "sha256=" +
        crypto.createHmac("sha256", secret).update(rawBodyBuf || Buffer.alloc(0)).digest("hex");
      if (safeEq(hubSig, expected)) {
        return { matched: true, hasSecret: true, workspaceId: row.workspace_id };
      }
    }
    return { matched: false, hasSecret: true, workspaceId: row.workspace_id };
  };

  repo.listGitLinks = (projectId, workItemId = null) => {
    const rows = workItemId
      ? db
          .prepare(
            "SELECT * FROM git_links WHERE project_id = ? AND work_item_id = ? ORDER BY created_at DESC LIMIT 50"
          )
          .all(projectId, workItemId)
      : db
          .prepare("SELECT * FROM git_links WHERE project_id = ? ORDER BY created_at DESC LIMIT 100")
          .all(projectId);
    return rows.map((r) => ({
      id: r.id,
      projectId: r.project_id,
      workItemId: r.work_item_id,
      linkType: r.link_type,
      refId: r.ref_id,
      title: r.title,
      url: r.url,
      author: r.author,
      branch: r.branch,
      status: r.status,
      createdAt: r.created_at,
    }));
  };

  repo.processGitWebhook = (actor, projectId, payload = {}) => {
    const now = nowIso();
    const branch = String(
      payload.branch ||
        payload.pull_request?.head?.ref ||
        payload.object_attributes?.source_branch ||
        (payload.ref ? String(payload.ref).replace(/^refs\/heads\//, "") : "")
    ).trim();

    const items = repo.listWorkItems(projectId);
    const byUpperId = new Map(items.map((w) => [w.id.toUpperCase(), w]));
    const linkedSet = new Set();
    const transitions = [];
    let processedEvents = 0;

    const recordLinkAndTransition = ({
      wi,
      linkType,
      refId,
      title,
      url,
      author,
      linkStatus,
      isClosing,
    }) => {
      const linkId = newId("git");
      db.prepare(
        `INSERT INTO git_links (id, project_id, work_item_id, link_type, ref_id, title, url, author, branch, status, created_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,?)`
      ).run(
        linkId,
        projectId,
        wi.id,
        linkType,
        String(refId || "").slice(0, 64),
        String(title || "").slice(0, 240),
        String(url || "").slice(0, 500),
        String(author || "git").slice(0, 80),
        branch,
        linkStatus,
        now
      );
      linkedSet.add(wi.id);

      let nextStatus = wi.status;
      const isBug = wi.itemType === "bug";
      if (linkStatus === "merged" || isClosing) {
        // Bugs move to resolved (pending QA regression), never silently closed
        if (isBug) {
          if (wi.status !== "closed") nextStatus = "resolved";
        } else {
          nextStatus = "done";
        }
      } else if (linkType === "pr" && (linkStatus === "opened" || linkStatus === "reopened")) {
        if (isBug) {
          if (wi.status === "active") nextStatus = "confirmed";
        } else if (wi.status === "todo" || wi.status === "in_progress") {
          nextStatus = "in_review";
        }
      } else if (linkType === "commit") {
        if (isBug && wi.status === "active") nextStatus = "confirmed";
        else if (!isBug && wi.status === "todo") nextStatus = "in_progress";
      }

      const nextBranch = branch || wi.branchName;
      const nextPrUrl = linkType === "pr" && url ? url : wi.prUrl;
      const changed =
        nextStatus !== wi.status || nextBranch !== wi.branchName || nextPrUrl !== wi.prUrl;

      if (changed) {
        const updated = repo.upsertWorkItem(
          actor,
          projectId,
          { ...wi, status: nextStatus, branchName: nextBranch || null, prUrl: nextPrUrl || null },
          { expectedVersion: wi.version }
        );
        byUpperId.set(wi.id.toUpperCase(), updated);
        if (nextStatus !== wi.status) {
          transitions.push({ workItemId: wi.id, from: wi.status, to: nextStatus, reason: `${linkType}:${linkStatus}` });
        }
      }

      const badge = linkType === "pr" ? `PR ${refId} (${linkStatus})` : `Commit ${String(refId).slice(0, 7)}`;
      repo.createComment(actor, projectId, {
        entityType: "work_item",
        entityId: wi.id,
        body: `[Git 联动] ${badge} — ${title}${url ? ` (${url})` : ""}${
          nextStatus !== wi.status ? `\n自动流转状态：\`${wi.status}\` → \`${nextStatus}\`` : ""
        }`,
      });
    };

    // 1. Pull Request / Merge Request event
    const pr = payload.pull_request || (payload.object_kind === "merge_request" ? payload.object_attributes : null);
    if (pr) {
      processedEvents += 1;
      const rawAction = String(payload.action || pr.action || pr.state || "opened").toLowerCase();
      const merged = Boolean(pr.merged) || rawAction === "merge" || rawAction === "merged" || pr.state === "merged";
      const linkStatus = merged ? "merged" : rawAction === "closed" || rawAction === "close" ? "closed" : "opened";
      const text = `${pr.title || ""} ${pr.body || pr.description || ""} ${branch}`;
      const { mentionRefs, closingRefs } = extractWorkItemRefs(text);
      const closingSet = new Set(closingRefs);
      const prNum = pr.number || pr.iid || pr.id || "PR";
      const prUrl = pr.html_url || pr.url || "";
      const author = pr.user?.login || payload.user?.name || payload.sender?.login || "git";
      for (const ref of mentionRefs) {
        const wi = byUpperId.get(ref);
        if (!wi) continue;
        recordLinkAndTransition({
          wi,
          linkType: "pr",
          refId: `#${prNum}`,
          title: pr.title || `PR #${prNum}`,
          url: prUrl,
          author,
          linkStatus,
          isClosing: merged && (closingSet.has(ref) || mentionRefs.includes(ref)),
        });
      }
    }

    // 2. Push commits event
    const commits = Array.isArray(payload.commits) ? payload.commits : [];
    for (const c of commits) {
      processedEvents += 1;
      const msg = String(c.message || "");
      const { mentionRefs, closingRefs } = extractWorkItemRefs(`${msg} ${branch}`);
      const closingSet = new Set(closingRefs);
      const sha = String(c.id || c.sha || newId("sha")).slice(0, 12);
      const author = c.author?.name || c.author?.username || payload.pusher?.name || "developer";
      const url = c.url || "";
      for (const ref of mentionRefs) {
        const wi = byUpperId.get(ref);
        if (!wi) continue;
        recordLinkAndTransition({
          wi,
          linkType: "commit",
          refId: sha,
          title: msg.split(/\r?\n/)[0] || msg,
          url,
          author,
          linkStatus: "pushed",
          isClosing: closingSet.has(ref),
        });
      }
    }

    const linkedWorkItems = Array.from(linkedSet);
    repo.emitChange(
      actor,
      projectId,
      null,
      "git_link",
      linkedWorkItems[0] || projectId,
      "git_webhook",
      `Git Webhook 联动完成：处理 ${processedEvents} 条事件，关联 ${linkedWorkItems.length} 个工单，状态流转 ${transitions.length} 项`
    );
    return {
      ok: true,
      branch,
      processedEvents,
      linkedWorkItems,
      transitions,
    };
  };

  // =========================================================================
  // SDLC Pipeline 2: CI / JUnit Reports, Auto Changelog & Deploy Webhook
  // =========================================================================
  repo._rowToCiReport = (r) => ({
    id: r.id,
    projectId: r.project_id,
    epicId: r.epic_id || null,
    suiteName: r.suite_name,
    branch: r.branch || "",
    commitSha: r.commit_sha || "",
    pipelineUrl: r.pipeline_url || "",
    status: r.status,
    totalCount: Number(r.total_count || 0),
    passedCount: Number(r.passed_count || 0),
    failedCount: Number(r.failed_count || 0),
    skippedCount: Number(r.skipped_count || 0),
    coveragePct: r.coverage_pct === null || r.coverage_pct === undefined ? null : Number(r.coverage_pct),
    durationMs: Number(r.duration_ms || 0),
    failedTests: safeJsonParse(r.failed_tests_json, []),
    triggeredBy: r.triggered_by || "ci",
    createdAt: r.created_at,
  });

  repo.listCiReports = (projectId, limit = 25) =>
    db
      .prepare("SELECT * FROM ci_reports WHERE project_id = ? ORDER BY created_at DESC LIMIT ?")
      .all(projectId, Math.max(1, Math.min(100, Number(limit) || 25)))
      .map((r) => repo._rowToCiReport(r));

  repo.getLatestCiReport = (projectId, epicId = null) => {
    const row = epicId
      ? db
          .prepare(
            "SELECT * FROM ci_reports WHERE project_id = ? AND (epic_id = ? OR epic_id IS NULL OR epic_id = '') ORDER BY created_at DESC LIMIT 1"
          )
          .get(projectId, epicId)
      : db
          .prepare("SELECT * FROM ci_reports WHERE project_id = ? ORDER BY created_at DESC LIMIT 1")
          .get(projectId);
    return row ? repo._rowToCiReport(row) : null;
  };

  repo.ingestCiReport = (actor, projectId, payload = {}) => {
    const parsed = payload.junitXml ? parseJunitXml(payload.junitXml) : null;
    const totalCount = parsed ? parsed.totalCount : Number(payload.totalCount ?? payload.total ?? 0);
    const failedCount = parsed ? parsed.failedCount : Number(payload.failedCount ?? payload.failed ?? 0);
    const skippedCount = parsed ? parsed.skippedCount : Number(payload.skippedCount ?? payload.skipped ?? 0);
    const passedCount = parsed
      ? parsed.passedCount
      : payload.passedCount !== undefined
      ? Number(payload.passedCount)
      : Math.max(0, totalCount - failedCount - skippedCount);
    const failedTests = parsed ? parsed.failedTests : Array.isArray(payload.failedTests) ? payload.failedTests : [];
    const status = payload.status || (failedCount > 0 ? "failed" : "passed");
    const coveragePct =
      payload.coveragePct !== undefined && payload.coveragePct !== null && payload.coveragePct !== ""
        ? Number(payload.coveragePct)
        : null;
    const suiteName = String(payload.suiteName || parsed?.suiteName || "CI Pipeline").trim();
    const id = newId("ci");
    const now = nowIso();
    db.prepare(
      `INSERT INTO ci_reports
       (id, project_id, epic_id, suite_name, branch, commit_sha, pipeline_url, status, total_count, passed_count, failed_count, skipped_count, coverage_pct, duration_ms, failed_tests_json, triggered_by, created_at)
       VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`
    ).run(
      id,
      projectId,
      payload.epicId || null,
      suiteName,
      String(payload.branch || ""),
      String(payload.commitSha || ""),
      String(payload.pipelineUrl || ""),
      status,
      totalCount,
      passedCount,
      failedCount,
      skippedCount,
      Number.isFinite(coveragePct) ? coveragePct : null,
      parsed ? parsed.durationMs : Number(payload.durationMs || 0),
      JSON.stringify(failedTests.slice(0, 100)),
      actor?.actorName || "CI Pipeline",
      now
    );

    const saved = repo._rowToCiReport(db.prepare("SELECT * FROM ci_reports WHERE id = ?").get(id));
    if (saved.failedCount > 0 || saved.status === "failed") {
      repo.createNotification({
        workspaceId: actor?.workspaceId,
        projectId,
        recipientId: "all",
        title: `CI 构建失败：${saved.suiteName} (${saved.failedCount}/${saved.totalCount} 失败)`,
        body: `${saved.branch ? `分支 ${saved.branch} · ` : ""}${failedTests[0]?.name || "请前往测试与质量查看详情"}`,
        entityType: "ci_report",
        entityId: id,
      });
    }
    repo.emitChange(
      actor,
      projectId,
      saved.epicId,
      "ci_report",
      id,
      "ingest",
      `上报 CI 测试报告「${saved.suiteName}」(${saved.passedCount}/${saved.totalCount})`
    );
    return saved;
  };

  repo.generateEpicChangelog = (projectId, epicId, version = "") => {
    const ws = repo.getWorkspace(projectId);
    const epic = ws.epics.find((e) => e.id === epicId) || ws.epics[0];
    if (!epic) throw httpErr(404, `Epic not found: ${epicId}`);
    const workItems = repo.listWorkItems(projectId, { epicId: epic.id });
    const gitLinks = repo.listGitLinks(projectId);
    const latestCi = repo.getLatestCiReport(projectId, epic.id);
    return buildReleaseChangelogMarkdown({
      project: ws.project,
      epic,
      workItems,
      gitLinks,
      latestCi,
      version: version || `v${epic.releases.length + 1}.0.0`,
    });
  };

  repo.dispatchDeployWebhook = async (actor, projectId, bodyObj) => {
    const row = db
      .prepare("SELECT deploy_webhook_url, webhook_secret FROM projects WHERE id = ? AND deleted_at IS NULL")
      .get(projectId);
    const rawUrl = String(row?.deploy_webhook_url || "").trim();
    if (!rawUrl) return { status: "skipped", detail: "未配置部署 Webhook" };
    let urlObj;
    try {
      urlObj = new URL(rawUrl);
    } catch {
      return { status: "failed", detail: "无效的部署 Webhook URL" };
    }
    const allowPrivate =
      !actor?.ssoAuthenticated || process.env.ASTMORA_STUDIO_ALLOW_LOCAL_FETCH === "1";
    await assertSafeOutboundUrl(urlObj, { allowPrivate });

    const payloadText = JSON.stringify({ event: "studio.release.deployed", projectId, ...bodyObj });
    const headers = {
      "Content-Type": "application/json",
      "User-Agent": "Astmora-Studio/5.0.1",
    };
    if (row?.webhook_secret) {
      headers["X-Studio-Signature-256"] =
        "sha256=" + crypto.createHmac("sha256", row.webhook_secret).update(payloadText).digest("hex");
    }
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 8000);
    try {
      const resp = await fetch(urlObj.toString(), {
        method: "POST",
        headers,
        body: payloadText,
        redirect: "manual",
        signal: controller.signal,
      });
      const text = (await resp.text()).slice(0, 300);
      return {
        status: resp.ok ? "triggered" : `http_${resp.status}`,
        detail: text || `HTTP ${resp.status}`,
      };
    } catch (err) {
      return { status: "failed", detail: err instanceof Error ? err.message : String(err) };
    } finally {
      clearTimeout(timer);
    }
  };

  // =========================================================================
  // SDLC Pipeline 3: Ops Alert Ingestion, Cycle Retros & Engineering Metrics
  // =========================================================================
  repo.ingestOpsAlert = (actor, projectId, payload = {}) => {
    const now = nowIso();
    // Normalize Prometheus Alertmanager / Sentry / generic alert payloads
    const firstAlert = Array.isArray(payload.alerts) ? payload.alerts[0] : null;
    const title = String(
      payload.title ||
        firstAlert?.annotations?.summary ||
        firstAlert?.labels?.alertname ||
        payload.event?.title ||
        "线上运维告警"
    ).trim();
    const severity = String(
      payload.severity ||
        firstAlert?.labels?.severity ||
        payload.level ||
        "major"
    ).toLowerCase();
    const service = String(payload.service || firstAlert?.labels?.service || payload.project || "").trim();
    const message = String(
      payload.message ||
        firstAlert?.annotations?.description ||
        payload.description ||
        ""
    ).trim();
    const alertUrl = String(payload.url || firstAlert?.generatorURL || "").trim();
    const envName = String(payload.env || payload.environment || firstAlert?.labels?.env || "production").trim();
    const fingerprint = String(
      payload.fingerprint ||
        firstAlert?.fingerprint ||
        crypto.createHash("sha256").update(`${service}|${title}`).digest("hex").slice(0, 16)
    ).trim();

    // Smart deduplication: merge repeated alert occurrences by fingerprint
    const existingIntake = db
      .prepare(
        "SELECT * FROM intake_items WHERE project_id = ? AND fingerprint = ? AND deleted_at IS NULL AND status IN ('pending', 'accepted') ORDER BY created_at DESC LIMIT 1"
      )
      .get(projectId, fingerprint);

    if (existingIntake) {
      const nextCount = Number(existingIntake.occurrence_count || 1) + 1;
      db.prepare("UPDATE intake_items SET occurrence_count = ?, updated_at = ? WHERE id = ?").run(
        nextCount,
        now,
        existingIntake.id
      );
      if (existingIntake.linked_work_item_id) {
        repo.createComment(actor, projectId, {
          entityType: "work_item",
          entityId: existingIntake.linked_work_item_id,
          body: `[线上告警复现 #${nextCount}] ${title} (${envName}${service ? ` · ${service}` : ""})${message ? `\n${message}` : ""}`,
        });
      }
      repo.emitChange(
        actor,
        projectId,
        null,
        "intake",
        existingIntake.id,
        "ops_dedup",
        `线上告警去重合并「${title}」(累计 ${nextCount} 次)`
      );
      return {
        deduplicated: true,
        occurrenceCount: nextCount,
        intake: repo.listIntake(projectId).find((x) => x.id === existingIntake.id),
        workItem: existingIntake.linked_work_item_id
          ? repo.listWorkItems(projectId).find((w) => w.id === existingIntake.linked_work_item_id) || null
          : null,
      };
    }

    const isCritical = ["critical", "fatal", "blocker", "p0", "sev1"].includes(severity);
    const descLines = [
      `**环境**: \`${envName}\`${service ? ` · **服务**: \`${service}\`` : ""} · **级别**: \`${severity}\``,
      `**指纹**: \`${fingerprint}\``,
      alertUrl ? `**告警链接**: ${alertUrl}` : "",
      message ? `\n${message}` : "",
    ].filter(Boolean);
    const fullDesc = descLines.join("\n");

    let createdBug = null;
    if (isCritical) {
      const ws = repo.getWorkspace(projectId);
      const epicId = payload.epicId || ws.project.activeEpicId || ws.epics[0]?.id || null;
      createdBug = repo.upsertWorkItem(actor, projectId, {
        id: `BUG-OPS-${Date.now().toString(36).toUpperCase().slice(-5)}`,
        epicId,
        itemType: "bug",
        title: `[线上告警] ${title}`,
        description: fullDesc,
        role: "backend",
        priority: "P0",
        severity: severity === "blocker" ? "blocker" : "critical",
        status: "active",
        assignee: "待认领",
        reporter: "运维告警回流",
        estimateHours: 4,
        labels: ["ops-alert", envName],
        reproSteps: fullDesc,
      });
    }

    const intakeId = `INT-${Date.now().toString(36).toUpperCase()}`;
    db.prepare(
      `INSERT INTO intake_items
       (id, project_id, title, description, source, status, priority, linked_work_item_id, linked_screen_id, reporter, fingerprint, occurrence_count, version, deleted_at, created_at, updated_at)
       VALUES (?,?,?,?,?,?,?,?,?,?,?,?,1,NULL,?,?)`
    ).run(
      intakeId,
      projectId,
      title,
      fullDesc,
      "ops_alert",
      createdBug ? "accepted" : "pending",
      isCritical ? "P0" : "P1",
      createdBug?.id || null,
      null,
      service || "监控告警",
      fingerprint,
      1,
      now,
      now
    );

    repo.createNotification({
      workspaceId: actor?.workspaceId,
      projectId,
      recipientId: "all",
      title: isCritical ? `🚨 线上严重告警已自动建 Bug：${title}` : `线上告警进入收件箱：${title}`,
      body: `${envName}${service ? ` · ${service}` : ""}${createdBug ? ` → ${createdBug.id}` : ""}`,
      entityType: createdBug ? "work_item" : "intake",
      entityId: createdBug ? createdBug.id : intakeId,
    });
    repo.emitChange(
      actor,
      projectId,
      null,
      "intake",
      intakeId,
      "ops_alert",
      `接收线上告警「${title}」`
    );

    return {
      deduplicated: false,
      occurrenceCount: 1,
      intake: repo.listIntake(projectId).find((x) => x.id === intakeId),
      workItem: createdBug,
    };
  };

  repo.getCycleRetro = (projectId, cycleId) => {
    const r = db
      .prepare("SELECT * FROM cycle_retros WHERE project_id = ? AND cycle_id = ?")
      .get(projectId, cycleId);
    if (!r) {
      return {
        id: "",
        projectId,
        cycleId,
        wentWell: [],
        toImprove: [],
        actionItems: [],
        summary: "",
        updatedBy: "",
        updatedAt: "",
      };
    }
    return {
      id: r.id,
      projectId: r.project_id,
      cycleId: r.cycle_id,
      wentWell: safeJsonParse(r.went_well_json, []),
      toImprove: safeJsonParse(r.to_improve_json, []),
      actionItems: safeJsonParse(r.action_items_json, []),
      summary: r.summary || "",
      updatedBy: r.updated_by || "",
      updatedAt: r.updated_at || "",
    };
  };

  repo.upsertCycleRetro = (actor, projectId, cycleId, payload = {}) => {
    const existing = db
      .prepare("SELECT id FROM cycle_retros WHERE project_id = ? AND cycle_id = ?")
      .get(projectId, cycleId);
    const id = existing?.id || newId("retro");
    const now = nowIso();
    const wentWell = Array.isArray(payload.wentWell) ? payload.wentWell : [];
    const toImprove = Array.isArray(payload.toImprove) ? payload.toImprove : [];
    const actionItems = Array.isArray(payload.actionItems) ? payload.actionItems : [];
    const summary = String(payload.summary || "");
    db.prepare(
      `INSERT INTO cycle_retros (id, project_id, cycle_id, went_well_json, to_improve_json, action_items_json, summary, updated_by, updated_at)
       VALUES (?,?,?,?,?,?,?,?,?)
       ON CONFLICT(project_id, cycle_id) DO UPDATE SET
         went_well_json = excluded.went_well_json,
         to_improve_json = excluded.to_improve_json,
         action_items_json = excluded.action_items_json,
         summary = excluded.summary,
         updated_by = excluded.updated_by,
         updated_at = excluded.updated_at`
    ).run(
      id,
      projectId,
      cycleId,
      JSON.stringify(wentWell),
      JSON.stringify(toImprove),
      JSON.stringify(actionItems),
      summary,
      actor?.actorName || "成员",
      now
    );
    repo.emitChange(actor, projectId, null, "cycle", cycleId, "retro", `更新周期复盘记录`);
    return repo.getCycleRetro(projectId, cycleId);
  };

  repo.getEngineeringMetrics = (projectId) => {
    const items = repo.listWorkItems(projectId).filter((w) => w.itemType !== "sub_item");
    const doneItems = items.filter((w) => w.status === "done" || w.status === "closed");
    const bugs = items.filter((w) => w.itemType === "bug");
    const opsBugs = bugs.filter((b) => Array.isArray(b.labels) && b.labels.includes("ops-alert"));
    const releases = db
      .prepare("SELECT * FROM releases WHERE project_id = ? ORDER BY created_at DESC")
      .all(projectId);
    const releasedCount = releases.filter((r) => r.status === "released").length;
    const ciReports = repo.listCiReports(projectId, 30);
    const gitLinks = repo.listGitLinks(projectId);

    // Lead time (hours from createdAt to updatedAt for completed items)
    let leadHoursSum = 0;
    let leadSamples = 0;
    for (const w of doneItems) {
      const t0 = Date.parse(w.createdAt);
      const t1 = Date.parse(w.updatedAt);
      if (Number.isFinite(t0) && Number.isFinite(t1) && t1 >= t0) {
        leadHoursSum += (t1 - t0) / 3600_000;
        leadSamples += 1;
      }
    }
    const avgLeadTimeHours = leadSamples > 0 ? Math.round((leadHoursSum / leadSamples) * 10) / 10 : 0;

    // CI health
    const ciPassed = ciReports.filter((r) => r.status === "passed").length;
    const ciPassRate = ciReports.length > 0 ? Math.round((ciPassed / ciReports.length) * 100) : null;
    const covSamples = ciReports.filter((r) => r.coveragePct !== null);
    const avgCoveragePct =
      covSamples.length > 0
        ? Math.round((covSamples.reduce((s, r) => s + r.coveragePct, 0) / covSamples.length) * 10) / 10
        : null;

    // Escaped defect / ops alert ratio
    const defectEscapeRate =
      bugs.length > 0 ? Math.round((opsBugs.length / bugs.length) * 100) : 0;

    // Last 6 weeks throughput trend
    const nowMs = Date.now();
    const weeklyTrend = [];
    for (let w = 5; w >= 0; w -= 1) {
      const endMs = nowMs - w * 7 * 86400_000;
      const startMs = endMs - 7 * 86400_000;
      const label = new Date(endMs).toISOString().slice(5, 10);
      const completed = doneItems.filter((it) => {
        const t = Date.parse(it.updatedAt);
        return t >= startMs && t < endMs;
      }).length;
      const created = items.filter((it) => {
        const t = Date.parse(it.createdAt);
        return t >= startMs && t < endMs;
      }).length;
      const weekReleases = releases.filter((r) => {
        const t = Date.parse(r.created_at);
        return r.status === "released" && t >= startMs && t < endMs;
      }).length;
      weeklyTrend.push({ week: label, created, completed, releases: weekReleases });
    }

    return {
      projectId,
      totalWorkItems: items.length,
      completedWorkItems: doneItems.length,
      completionRate: items.length > 0 ? Math.round((doneItems.length / items.length) * 100) : 0,
      avgLeadTimeHours,
      totalReleases: releases.length,
      releasedCount,
      gitLinkCount: gitLinks.length,
      ciReportCount: ciReports.length,
      ciPassRate,
      avgCoveragePct,
      totalBugs: bugs.length,
      opsAlertBugs: opsBugs.length,
      defectEscapeRate,
      weeklyTrend,
    };
  };
}
