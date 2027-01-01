import fs from "node:fs";
import path from "node:path";
import { nowIso, newId } from "./logic.mjs";
import { CLI_METHODS, dispatchStudioTool, isReadOnlyStudioMethod } from "./mcp.mjs";
import { httpErr } from "./repo.mjs";
import { resolveRequestActor } from "./sso.mjs";

const MIME_BY_EXT = {
  ".html": "text/html; charset=utf-8",
  ".htm": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".gif": "image/gif",
  ".ico": "image/x-icon",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".txt": "text/plain; charset=utf-8",
  ".md": "text/markdown; charset=utf-8",
  ".pdf": "application/pdf",
  ".webm": "video/webm",
  ".mp4": "video/mp4",
  ".mp3": "audio/mpeg",
};

function guessMime(filePath) {
  const ext = path.extname(String(filePath || "")).toLowerCase();
  return MIME_BY_EXT[ext] || "application/octet-stream";
}

function resolveAllowedOrigin(req) {
  const origin = String(req.headers.origin || "").trim();
  if (!origin) return "";
  try {
    const u = new URL(origin);
    const reqHost = String(req.headers.host || "").trim().toLowerCase();
    if (reqHost && u.host.toLowerCase() === reqHost) return origin;
    if (
      u.protocol === "tauri:" ||
      u.hostname === "127.0.0.1" ||
      u.hostname === "localhost" ||
      u.hostname === "::1" ||
      u.hostname.endsWith(".mora")
    ) {
      return origin;
    }
  } catch {
    return "";
  }
  return "";
}

function corsHeadersFor(req) {
  const allowed = resolveAllowedOrigin(req);
  if (!allowed) return {};
  return {
    "Access-Control-Allow-Origin": allowed,
    "Access-Control-Allow-Credentials": "true",
    "Access-Control-Allow-Headers": "Content-Type, Authorization, X-Studio-Workspace",
    "Access-Control-Allow-Methods": "GET,POST,PUT,PATCH,DELETE,OPTIONS",
    Vary: "Origin",
  };
}

function sendJson(req, res, status, data) {
  const body = JSON.stringify(data);
  res.writeHead(status, {
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": "no-store",
    ...corsHeadersFor(req),
  });
  res.end(body);
}

function readRawBody(req, maxBytes = 64 * 1024 * 1024) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let total = 0;
    req.on("data", (c) => {
      total += c.length;
      if (total > maxBytes) {
        reject(httpErr(413, "Request body too large"));
        req.destroy();
        return;
      }
      chunks.push(c);
    });
    req.on("end", () => resolve(Buffer.concat(chunks)));
    req.on("error", reject);
  });
}

async function readJsonBody(req) {
  const buf = await readRawBody(req, 16 * 1024 * 1024);
  if (!buf.length) return {};
  try {
    return JSON.parse(buf.toString("utf8"));
  } catch (e) {
    throw httpErr(400, `Invalid JSON body: ${e.message}`);
  }
}

function parseMultipart(buf, contentType) {
  const m = /boundary=(?:"([^"]+)"|([^;\s]+))/i.exec(String(contentType || ""));
  if (!m) throw httpErr(400, "Missing multipart boundary");
  const boundary = `--${m[1] || m[2]}`;
  const bBuf = Buffer.from(boundary);
  const fields = {};
  const files = [];

  let pos = buf.indexOf(bBuf);
  while (pos >= 0) {
    const partStart = pos + bBuf.length;
    if (buf.slice(partStart, partStart + 2).toString() === "--") break;
    let headerStart = partStart;
    if (buf[headerStart] === 13 && buf[headerStart + 1] === 10) headerStart += 2;
    const headerEnd = buf.indexOf(Buffer.from("\r\n\r\n"), headerStart);
    if (headerEnd < 0) break;
    const nextPos = buf.indexOf(bBuf, headerEnd + 4);
    if (nextPos < 0) break;
    let bodyEnd = nextPos;
    if (buf[bodyEnd - 2] === 13 && buf[bodyEnd - 1] === 10) bodyEnd -= 2;

    const headerText = buf.slice(headerStart, headerEnd).toString("utf8");
    const partBody = buf.slice(headerEnd + 4, bodyEnd);
    const disp = /content-disposition:\s*[^\r\n]+/i.exec(headerText)?.[0] || "";
    const name = /name="([^"]+)"/i.exec(disp)?.[1] || "";
    const filename = /filename="([^"]*)"/i.exec(disp)?.[1];
    const partMime = /content-type:\s*([^\r\n;]+)/i.exec(headerText)?.[1]?.trim() || "application/octet-stream";

    if (filename !== undefined) {
      files.push({ fieldName: name, filename, mimeType: partMime, bytes: partBody });
    } else if (name) {
      fields[name] = partBody.toString("utf8");
    }
    pos = nextPos;
  }
  return { fields, files };
}

function matchPath(pattern, pathname) {
  const pParts = pattern.split("/").filter(Boolean);
  const uParts = pathname.split("/").filter(Boolean);
  const params = {};
  for (let i = 0; i < pParts.length; i++) {
    const pp = pParts[i];
    if (pp.startsWith("*")) {
      params[pp.slice(1)] = uParts.slice(i).map(decodeURIComponent).join("/");
      return params;
    }
    if (i >= uParts.length) return null;
    if (pp.startsWith(":")) {
      params[pp.slice(1)] = decodeURIComponent(uParts[i]);
    } else if (pp !== uParts[i]) {
      return null;
    }
  }
  return uParts.length === pParts.length ? params : null;
}

export function createRequestHandler({ repo, staticDir, pluginDir }) {
  const staticRoot = staticDir && fs.existsSync(staticDir) ? fs.realpathSync(staticDir) : null;
  const skillFileCandidates = [
    pluginDir ? path.join(pluginDir, "SKILL.md") : null,
    staticRoot ? path.join(path.dirname(staticRoot), "SKILL.md") : null,
  ].filter(Boolean);

  const readSkillMarkdown = () => {
    for (const p of skillFileCandidates) {
      try {
        if (fs.existsSync(p) && fs.statSync(p).isFile()) {
          return fs.readFileSync(p, "utf8");
        }
      } catch {
        // try next
      }
    }
    return [
      "# 项目管理 Studio (astmora-studio · Skill + CLI)",
      "",
      `提供 ${CLI_METHODS.length} 个产研项目管理 CLI 协同命令：`,
      "- 查看全部命令：`astmora app methods astmora-studio` 或 `GET /api/cli/methods`",
      "- 本机调用：`astmora app call astmora-studio <method> [--json '{...}']`",
      "- 在线调用：`POST /api/rpc` `{ \"method\": \"<method>\", \"params\": {...} }`",
    ].join("\n");
  };

  const serveStatic = (req, res, pathname) => {
    if (!staticRoot) {
      res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
      res.end("Astmora Studio static UI not found.");
      return;
    }
    let rel = pathname.replace(/^\/+/, "");
    if (!rel) rel = "index.html";
    if (rel.includes("..")) {
      res.writeHead(400);
      res.end("Bad path");
      return;
    }
    const candidate = path.resolve(staticRoot, rel);
    const tryFile = (filePath, cache) => {
      if (filePath !== staticRoot && !filePath.startsWith(`${staticRoot}${path.sep}`)) return false;
      if (!fs.existsSync(filePath) || !fs.statSync(filePath).isFile()) return false;
      const real = fs.realpathSync(filePath);
      if (real !== staticRoot && !real.startsWith(`${staticRoot}${path.sep}`)) return false;
      const bytes = fs.readFileSync(real);
      res.writeHead(200, {
        "Content-Type": guessMime(real),
        "Cache-Control": cache,
        "X-Content-Type-Options": "nosniff",
      });
      res.end(bytes);
      return true;
    };
    const cache = rel === "index.html" ? "no-cache" : rel.startsWith("assets/") ? "public, max-age=31536000, immutable" : "public, max-age=300";
    if (tryFile(candidate, cache)) return;
    if (!rel.startsWith("assets/") && tryFile(path.join(staticRoot, "index.html"), "no-cache")) return;
    res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
    res.end("Not found");
  };

  return async function handleRequest(req, res) {
    const rawOrigin = String(req.headers.origin || "").trim();
    const allowedOrigin = resolveAllowedOrigin(req);
    if (req.method === "OPTIONS") {
      if (rawOrigin && !allowedOrigin) {
        res.writeHead(403, { "Content-Type": "text/plain; charset=utf-8" });
        res.end("Origin not allowed");
        return;
      }
      res.writeHead(204, corsHeadersFor(req));
      res.end();
      return;
    }

    let url;
    try {
      url = new URL(req.url || "/", `http://${req.headers.host || "127.0.0.1"}`);
    } catch {
      return sendJson(req, res, 400, { ok: false, error: "Invalid request URL" });
    }
    const pathname = url.pathname;
    const method = (req.method || "GET").toUpperCase();
    const wsHeader = req.headers["x-studio-workspace"] || req.headers["x-astmora-workspace-id"];
    const wsId = typeof wsHeader === "string" && wsHeader.trim() ? wsHeader.trim() : undefined;

    try {
      const isMutating = method === "POST" || method === "PUT" || method === "PATCH" || method === "DELETE";
      if (isMutating && rawOrigin && !allowedOrigin && !pathname.startsWith("/api/mock/")) {
        throw httpErr(403, `拒绝来自未授权来源的跨域写请求: ${rawOrigin}`);
      }

      const isExternalWebhook =
        method === "POST" &&
        (pathname.endsWith("/git-webhook") ||
          pathname.endsWith("/ci-reports") ||
          pathname.endsWith("/ops-webhook")) &&
        Boolean(
          req.headers["x-studio-webhook-secret"] ||
            req.headers["x-hub-signature-256"] ||
            req.headers["x-gitlab-token"]
        );

      const actor = isExternalWebhook ? repo.localActor(wsId) : resolveRequestActor(req, repo, wsId);
      const runIdHeader = req.headers["x-astmora-agent-run-id"] || req.headers["x-studio-agent-run-id"];
      if (typeof runIdHeader === "string" && runIdHeader.trim()) {
        actor.agentRunId = runIdHeader.trim().slice(0, 128);
        actor.actorType = "agent";
      }
      const resolvePid = (raw) => repo.resolveProjectId(actor.workspaceId, raw);

      const isRpcPath = pathname === "/api/rpc" || pathname === "/rpc";
      if (isMutating && !actor.canWrite && pathname !== "/api/v2/notifications/read" && !isRpcPath) {
        throw httpErr(403, "当前账号为只读访客（viewer），请联系空间管理员升级为协作成员");
      }

      let m;

      // ---- Well-known / Health / SSE / Skill + CLI RPC ----
      if (method === "GET" && pathname === "/.well-known/astmora-plugin.json") {
        const base = `http://${req.headers.host || "127.0.0.1"}`;
        return sendJson(req, res, 200, {
          schema_version: 1,
          id: "astmora-studio",
          name: "项目管理 Studio",
          version: "5.0.1",
          category: "product",
          description: `AI 时代多人协作产研项目管理工作台（Astmora 免登 SSO · Skill + CLI · ${CLI_METHODS.length} 个命令）`,
          icon: "folder-kanban",
          health_url: "/api/health",
          skill_url: "/api/skill",
          cli_methods_url: "/api/cli/methods",
          rpc_url: "/api/rpc",
          ui_url: `${base}/?embed=1`,
          auth_type: "astmora-sso",
          capabilities: ["ui", "skill", "cli"],
        });
      }

      if (method === "GET" && (pathname === "/api/health" || pathname === "/health")) {
        const projects = repo.listProjectSummaries(actor.workspaceId);
        const totalEpics = projects.reduce((s, p) => s + p.epicCount, 0);
        const members = repo.listMembers(actor.workspaceId);
        return sendJson(req, res, 200, {
          ok: true,
          status: "online",
          service: "astmora-studio",
          version: "5.0.1",
          mode: actor.ssoAuthenticated ? "collab" : "local",
          dbBackend: "sqlite-node",
          blobBackend: repo.blobs.backendName(),
          architecture: "plugin-managed-collab-v2",
          protocol: "skill+cli",
          summary: `项目管理 Studio v5.0.1（${projects.length} 个项目 · ${totalEpics} 个迭代 · ${members.length} 位协作者 · ${CLI_METHODS.length} 个 CLI 命令）`,
          project_count: projects.length,
          epic_count: totalEpics,
          member_count: members.length,
          cli_method_count: CLI_METHODS.length,
          timestamp: nowIso(),
        });
      }

      if (method === "GET" && (pathname === "/api/skill" || pathname === "/SKILL.md")) {
        const md = readSkillMarkdown();
        res.writeHead(200, {
          "Content-Type": "text/markdown; charset=utf-8",
          "Cache-Control": "no-cache",
          ...corsHeadersFor(req),
        });
        res.end(md);
        return;
      }

      if (method === "GET" && (pathname === "/api/cli/methods" || pathname === "/api/rpc" || pathname === "/rpc")) {
        return sendJson(req, res, 200, {
          ok: true,
          protocol: "skill-cli-rpc",
          app_id: "astmora-studio",
          version: "5.0.1",
          skill_url: "/api/skill",
          rpc_url: "/api/rpc",
          cli_command: "astmora app call astmora-studio <method> [--json '{...}']",
          method_count: CLI_METHODS.length,
          methods: CLI_METHODS.map((t) => ({
            name: t.name,
            description: t.description,
            inputSchema: t.inputSchema,
            readOnly: isReadOnlyStudioMethod(t.name),
          })),
        });
      }

      if (method === "GET" && pathname === "/api/events") {
        res.writeHead(200, {
          "Content-Type": "text/event-stream; charset=utf-8",
          "Cache-Control": "no-cache, no-transform",
          Connection: "keep-alive",
          ...corsHeadersFor(req),
        });
        res.write(`event: connected\ndata: ${JSON.stringify({ ok: true, timestamp: nowIso() })}\n\n`);
        const onChange = (ev) => {
          if (ev?.workspaceId && ev.workspaceId !== actor.workspaceId) return;
          try {
            res.write(`event: studio_change\ndata: ${JSON.stringify(ev)}\n\n`);
          } catch {
            // ignore
          }
        };
        repo.events.on("change", onChange);
        const timer = setInterval(() => {
          try {
            res.write(": keepalive\n\n");
          } catch {
            // ignore
          }
        }, 20000);
        req.on("close", () => {
          clearInterval(timer);
          repo.events.off("change", onChange);
        });
        return;
      }

      if (method === "POST" && isRpcPath) {
        const body = await readJsonBody(req);
        const rpcMethod = String(body.method || "").trim();
        const params = body.params || {};
        if (rpcMethod === "health" || rpcMethod === "ping") {
          return sendJson(req, res, 200, {
            ok: true,
            result: { status: "online", protocol: "skill+cli", methods: CLI_METHODS.length },
          });
        }
        if (rpcMethod === "rpc.methods" || rpcMethod === "methods" || rpcMethod === "list_methods") {
          return sendJson(req, res, 200, {
            ok: true,
            result: {
              methods: CLI_METHODS.map((t) => ({
                name: t.name,
                description: t.description,
                inputSchema: t.inputSchema,
              })),
            },
          });
        }
        const toolName = rpcMethod.startsWith("studio_") ? rpcMethod : `studio_${rpcMethod}`;
        if (!isReadOnlyStudioMethod(toolName) && !actor.canWrite) {
          throw httpErr(403, `当前账号为只读访客，无法执行写操作命令 \`${toolName}\``);
        }
        if (toolName === "studio_undo_agent_run" && !actor.canAdmin) {
          throw httpErr(403, "仅空间管理员可调用 studio_undo_agent_run");
        }
        const rpcActor =
          !isReadOnlyStudioMethod(toolName)
            ? {
                ...actor,
                actorType: "agent",
                agentRunId: actor.agentRunId || body.agentRunId || params.agentRunId || newId("run"),
              }
            : actor;
        const result = await dispatchStudioTool(repo, rpcActor, toolName, params);
        return sendJson(req, res, 200, { ok: true, result });
      }

      // ---- Mock Gateway ----
      if ((m = matchPath("/api/mock/:pid/*rest", pathname))) {
        const pid = resolvePid(m.pid);
        const matched = repo.matchMockRequest(pid, method, m.rest);
        if (!matched) throw httpErr(404, `Mock 未命中或未开启: ${method} /${m.rest}`);
        const trimmed = String(matched.body || "").trimStart();
        const ct = trimmed.startsWith("{") || trimmed.startsWith("[") ? "application/json; charset=utf-8" : "text/plain; charset=utf-8";
        res.writeHead(matched.status, { "Content-Type": ct, ...corsHeadersFor(req) });
        res.end(matched.body);
        return;
      }

      // ---- Runtime / Auth / Team Members / Workspaces / Backup ----
      if (method === "GET" && pathname === "/api/v2/runtime") {
        return sendJson(req, res, 200, {
          mode: actor.ssoAuthenticated ? "collab" : "local",
          dbBackend: "sqlite-node",
          blobBackend: repo.blobs.backendName(),
          defaultWorkspaceId: repo.defaultWorkspaceId(),
          version: "5.0.1",
          collabEnabled: true,
        });
      }
      if (method === "GET" && (pathname === "/api/v2/auth/me" || pathname === "/api/me")) {
        return sendJson(req, res, 200, {
          actor,
          ssoAuthenticated: Boolean(actor.ssoAuthenticated),
          canWrite: Boolean(actor.canWrite),
          canAdmin: Boolean(actor.canAdmin),
          mode: actor.ssoAuthenticated ? "collab" : "local",
        });
      }
      if (method === "GET" && pathname === "/api/v2/members") {
        return sendJson(req, res, 200, { members: repo.listMembers(actor.workspaceId) });
      }
      if (method === "PATCH" && (m = matchPath("/api/v2/members/:uid/role", pathname))) {
        const body = await readJsonBody(req);
        const member = repo.updateMemberRole(actor, actor.workspaceId, m.uid, body.role);
        return sendJson(req, res, 200, { ok: true, member });
      }
      if (method === "GET" && pathname === "/api/v2/workspaces") return sendJson(req, res, 200, { workspaces: repo.listWorkspaces() });
      if (method === "POST" && pathname === "/api/v2/system/backup") {
        if (!actor.canAdmin) throw httpErr(403, "仅空间管理员可执行数据库备份");
        return sendJson(req, res, 200, { ok: true, path: repo.createBackup() });
      }

      // ---- My Work, Notifications, Search ----
      if (method === "GET" && pathname === "/api/v2/my-work") {
        return sendJson(req, res, 200, repo.myWork(actor, { scope: url.searchParams.get("scope") || "auto" }));
      }
      if (method === "GET" && pathname === "/api/v2/notifications") return sendJson(req, res, 200, { notifications: repo.listNotifications(actor) });
      if (method === "POST" && pathname === "/api/v2/notifications/read") {
        const body = await readJsonBody(req);
        repo.markNotificationsRead(actor, body.id);
        return sendJson(req, res, 200, { ok: true });
      }
      if (method === "GET" && pathname === "/api/v2/search") {
        const rawPid = url.searchParams.get("projectId");
        const scopedPid = rawPid ? resolvePid(rawPid) : null;
        return sendJson(req, res, 200, {
          hits: repo.search(url.searchParams.get("q") || "", scopedPid, url.searchParams.get("limit") || 30, actor.workspaceId),
        });
      }

      // ---- Projects & Epics ----
      if (pathname === "/api/projects") {
        if (method === "GET") return sendJson(req, res, 200, { projects: repo.listProjectSummaries(actor.workspaceId) });
        if (method === "POST") {
          const body = await readJsonBody(req);
          const workspace = repo.createProject(actor, body);
          return sendJson(req, res, 200, { workspace, projects: repo.listProjectSummaries(actor.workspaceId) });
        }
        if (method === "PUT") {
          const body = await readJsonBody(req);
          if (body.action === "reset") repo.seedDemoIfEmpty(actor);
          return sendJson(req, res, 200, { projects: repo.listProjectSummaries(actor.workspaceId) });
        }
      }
      if ((m = matchPath("/api/projects/:pid", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, repo.getWorkspace(pid));
        if (method === "PUT") {
          const body = await readJsonBody(req);
          return sendJson(req, res, 200, repo.saveProject(actor, pid, body.project || body));
        }
        if (method === "DELETE") {
          if (!actor.canAdmin) throw httpErr(403, "仅空间管理员可删除项目");
          repo.deleteProject(actor, pid);
          return sendJson(req, res, 200, { projects: repo.listProjectSummaries(actor.workspaceId) });
        }
      }
      if ((m = matchPath("/api/projects/:pid/epics", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "POST") return sendJson(req, res, 200, repo.createEpic(actor, pid, await readJsonBody(req)));
        if (method === "PUT") {
          const body = await readJsonBody(req);
          return sendJson(req, res, 200, repo.saveEpic(actor, pid, body.epic || body));
        }
        if (method === "DELETE") {
          const eid = url.searchParams.get("epicId") || "";
          return sendJson(req, res, 200, repo.deleteEpic(actor, pid, eid));
        }
      }
      if (method === "POST" && (m = matchPath("/api/projects/:pid/epics/:eid/audit", pathname))) {
        return sendJson(req, res, 200, repo.auditEpic(actor, resolvePid(m.pid), m.eid));
      }

      if (method === "POST" && pathname === "/api/v2/projects/import-bundle") {
        if (!actor.canAdmin) throw httpErr(403, "仅空间管理员可导入项目归档包");
        const raw = await readRawBody(req);
        const project = repo.importProjectBundle(actor, raw);
        return sendJson(req, res, 200, { ok: true, project });
      }
      if (method === "PATCH" && (m = matchPath("/api/v2/projects/:pid", pathname))) {
        const body = await readJsonBody(req);
        const ws = repo.saveProject(actor, resolvePid(m.pid), body.project || body, body.expectedVersion);
        return sendJson(req, res, 200, { project: ws.project });
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/bundle", pathname))) {
        const pid = resolvePid(m.pid);
        const gz = repo.exportProjectBundle(pid);
        res.writeHead(200, {
          "Content-Type": "application/gzip",
          "Content-Disposition": `attachment; filename="${pid}.studio.json.gz"`,
          ...corsHeadersFor(req),
        });
        res.end(gz);
        return;
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/readable-export", pathname))) {
        const pid = resolvePid(m.pid);
        const md = repo.exportHandoffMarkdown(pid, url.searchParams.get("epicId"));
        res.writeHead(200, {
          "Content-Type": "text/markdown; charset=utf-8",
          "Content-Disposition": `attachment; filename="${pid}-handoff.md"`,
          ...corsHeadersFor(req),
        });
        res.end(md);
        return;
      }
      // ---- Webhook Inbound Endpoints (Signed Secret OR Authenticated Member) ----
      const tryResolveWebhookActor = async (rawPid, sourceLabel) => {
        const rawBuf = await readRawBody(req, 8 * 1024 * 1024);
        const hasWebhookSigHeader = Boolean(
          req.headers["x-studio-webhook-secret"] ||
            req.headers["x-hub-signature-256"] ||
            req.headers["x-gitlab-token"]
        );
        if (hasWebhookSigHeader) {
          const v = repo.verifyWebhookSecret(rawPid, req.headers, rawBuf);
          if (!v.matched) {
            throw httpErr(401, "Webhook 签名或密钥校验失败");
          }
          return {
            pid: rawPid,
            rawBuf,
            actor: {
              actorType: "agent",
              actorId: `webhook:${sourceLabel}`,
              actorName: sourceLabel,
              handle: sourceLabel,
              workspaceId: v.workspaceId,
              role: "member",
              ssoAuthenticated: false,
              canWrite: true,
              canAdmin: false,
              agentRunId: null,
            },
          };
        }
        // Fallback: authenticated Studio user / local session
        if (!actor.canWrite) throw httpErr(403, "当前账号为只读访客，无法触发工程管道 Webhook");
        return { pid: resolvePid(rawPid), rawBuf, actor };
      };

      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/pipeline-config", pathname))) {
        return sendJson(req, res, 200, repo.getPipelineConfig(actor, resolvePid(m.pid)));
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/pipeline-config/rotate-secret", pathname))) {
        return sendJson(req, res, 200, repo.rotateWebhookSecret(actor, resolvePid(m.pid)));
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/git-links", pathname))) {
        return sendJson(req, res, 200, {
          links: repo.listGitLinks(resolvePid(m.pid), url.searchParams.get("workItemId") || null),
        });
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/git-status", pathname))) {
        return sendJson(req, res, 200, repo.gitStatus(resolvePid(m.pid)));
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/git-webhook", pathname))) {
        const ctx = await tryResolveWebhookActor(m.pid, "Git Webhook");
        let payload = {};
        try {
          payload = ctx.rawBuf.length ? JSON.parse(ctx.rawBuf.toString("utf8")) : {};
        } catch {
          throw httpErr(400, "Invalid Git Webhook JSON payload");
        }
        return sendJson(req, res, 200, repo.processGitWebhook(ctx.actor, ctx.pid, payload));
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/ci-reports", pathname))) {
        return sendJson(req, res, 200, {
          reports: repo.listCiReports(resolvePid(m.pid), url.searchParams.get("limit")),
        });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/ci-reports", pathname))) {
        const ctx = await tryResolveWebhookActor(m.pid, "CI Pipeline");
        const ct = String(req.headers["content-type"] || "").toLowerCase();
        let payload;
        if (ct.includes("xml")) {
          payload = {
            junitXml: ctx.rawBuf.toString("utf8"),
            suiteName: url.searchParams.get("suiteName") || undefined,
            branch: url.searchParams.get("branch") || undefined,
            commitSha: url.searchParams.get("commitSha") || undefined,
            epicId: url.searchParams.get("epicId") || undefined,
            coveragePct: url.searchParams.get("coveragePct") || undefined,
          };
        } else {
          try {
            payload = ctx.rawBuf.length ? JSON.parse(ctx.rawBuf.toString("utf8")) : {};
          } catch {
            throw httpErr(400, "Invalid CI Report JSON payload");
          }
        }
        return sendJson(req, res, 200, { report: repo.ingestCiReport(ctx.actor, ctx.pid, payload) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/ops-webhook", pathname))) {
        const ctx = await tryResolveWebhookActor(m.pid, "Ops Alert");
        let payload = {};
        try {
          payload = ctx.rawBuf.length ? JSON.parse(ctx.rawBuf.toString("utf8")) : {};
        } catch {
          throw httpErr(400, "Invalid Ops Alert JSON payload");
        }
        return sendJson(req, res, 200, repo.ingestOpsAlert(ctx.actor, ctx.pid, payload));
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/metrics", pathname))) {
        return sendJson(req, res, 200, repo.getEngineeringMetrics(resolvePid(m.pid)));
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/activity", pathname))) {
        return sendJson(req, res, 200, {
          events: repo.listActivity(resolvePid(m.pid), url.searchParams.get("limit"), url.searchParams.get("actorType")),
        });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/agent-runs/:runId/undo", pathname))) {
        if (!actor.canAdmin) throw httpErr(403, "仅空间管理员可撤销 AI Agent 运行记录");
        return sendJson(req, res, 200, { ok: true, reverted: repo.undoAgentRun(actor, resolvePid(m.pid), m.runId) });
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/trash", pathname))) {
        return sendJson(req, res, 200, { items: repo.listTrash(resolvePid(m.pid)) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/trash/restore", pathname))) {
        const body = await readJsonBody(req);
        repo.restoreTrash(actor, resolvePid(m.pid), body.entityType, body.entityId);
        return sendJson(req, res, 200, { ok: true });
      }

      // ---- PRD / Canvas / Releases Entity Routes ----
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/prd-blocks/reorder", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, {
          prdBlocks: repo.reorderPrdBlocks(actor, resolvePid(m.pid), m.eid, body.orderedIds || []),
        });
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/traceability", pathname))) {
        return sendJson(req, res, 200, repo.getEpicTraceability(resolvePid(m.pid), m.eid));
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/prd-blocks", pathname))) {
        return sendJson(req, res, 200, { block: repo.upsertPrdBlock(actor, resolvePid(m.pid), m.eid, await readJsonBody(req)) });
      }
      if (method === "PATCH" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/prd-blocks/:bid/status", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, { block: repo.transitionPrdStatus(actor, resolvePid(m.pid), m.eid, m.bid, body.status, body.reviewNote) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/prd-blocks/:bid", pathname))) {
        repo.deletePrdBlock(actor, resolvePid(m.pid), m.eid, m.bid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/snapshots", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, { snapshot: repo.createSnapshot(actor, resolvePid(m.pid), m.eid, body.label, body.note) });
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/changelog", pathname))) {
        const pid = resolvePid(m.pid);
        return sendJson(req, res, 200, {
          markdown: repo.generateEpicChangelog(pid, m.eid, url.searchParams.get("version") || ""),
        });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/releases", pathname))) {
        return sendJson(req, res, 200, {
          release: await repo.createRelease(actor, resolvePid(m.pid), m.eid, await readJsonBody(req)),
        });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/screens/positions", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(
          req,
          res,
          200,
          repo.updateScreenPositions(actor, resolvePid(m.pid), m.eid, body.positions || [])
        );
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/screens", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, { screen: repo.upsertScreen(actor, resolvePid(m.pid), m.eid, body.screen || body, body.revisionNote) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/screens/:sid/rollback", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, {
          screen: repo.rollbackScreen(actor, resolvePid(m.pid), m.eid, m.sid, body.targetVersion),
        });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/screens/:sid", pathname))) {
        repo.deleteScreen(actor, resolvePid(m.pid), m.eid, m.sid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/edges", pathname))) {
        return sendJson(req, res, 200, { edge: repo.upsertEdge(actor, resolvePid(m.pid), m.eid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/edges/:edgeId", pathname))) {
        return sendJson(req, res, 200, repo.deleteEdge(actor, resolvePid(m.pid), m.eid, m.edgeId));
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/boards", pathname))) {
        return sendJson(req, res, 200, { canvasBoards: repo.listCanvasBoards(resolvePid(m.pid), m.eid) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/boards", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, {
          board: repo.upsertCanvasBoard(actor, resolvePid(m.pid), m.eid, body.board || body),
        });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/boards/:boardId", pathname))) {
        return sendJson(req, res, 200, repo.deleteCanvasBoard(actor, resolvePid(m.pid), m.eid, m.boardId));
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/canvas-blocks", pathname))) {
        return sendJson(req, res, 200, {
          canvasBlocks: repo.listCanvasBlocks(resolvePid(m.pid), m.eid, url.searchParams.get("boardId")),
        });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/canvas-blocks/layout", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(
          req,
          res,
          200,
          repo.updateCanvasBlockLayout(actor, resolvePid(m.pid), m.eid, body.items || body.positions || [])
        );
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/canvas-blocks", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, {
          block: repo.upsertCanvasBlock(actor, resolvePid(m.pid), m.eid, body.block || body),
        });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/canvas-blocks/:bid", pathname))) {
        return sendJson(req, res, 200, repo.deleteCanvasBlock(actor, resolvePid(m.pid), m.eid, m.bid));
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/pins", pathname))) {
        return sendJson(req, res, 200, { pin: repo.upsertPin(actor, resolvePid(m.pid), m.eid, await readJsonBody(req)) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/pins/:pinId/resolve", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, { pin: repo.resolvePin(actor, resolvePid(m.pid), m.eid, m.pinId, body.appliedNote) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/api-specs", pathname))) {
        return sendJson(req, res, 200, { spec: repo.upsertApiSpec(actor, resolvePid(m.pid), m.eid, await readJsonBody(req)) });
      }

      // ---- Work Items, Relations, Modules, Cycles, Intake, SavedViews ----
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/work-items/reorder", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, repo.reorderWorkItems(actor, resolvePid(m.pid), body.orderedIds || body.items || []));
      }
      if ((m = matchPath("/api/v2/projects/:pid/work-items", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") {
          return sendJson(req, res, 200, {
            workItems: repo.listWorkItems(pid, {
              epicId: url.searchParams.get("epicId"),
              cycleId: url.searchParams.get("cycleId"),
              moduleId: url.searchParams.get("moduleId"),
              itemType: url.searchParams.get("itemType"),
            }),
          });
        }
        if (method === "POST") return sendJson(req, res, 200, { workItem: repo.upsertWorkItem(actor, pid, await readJsonBody(req)) });
      }
      if ((m = matchPath("/api/v2/projects/:pid/work-items/:wid", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "PATCH") {
          const body = await readJsonBody(req);
          return sendJson(req, res, 200, {
            workItem: repo.upsertWorkItem(actor, pid, { ...(body.workItem || body), id: m.wid }, { expectedVersion: body.expectedVersion }),
          });
        }
        if (method === "DELETE") {
          repo.deleteWorkItem(actor, pid, m.wid);
          return sendJson(req, res, 200, { ok: true });
        }
      }
      if ((m = matchPath("/api/v2/projects/:pid/work-items/:wid/relations", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { relations: repo.listRelations(pid, m.wid) });
        if (method === "POST") {
          const body = await readJsonBody(req);
          return sendJson(req, res, 200, { relation: repo.addRelation(actor, pid, m.wid, body.targetId, body.relationType) });
        }
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/work-items/:wid/relations/:relId", pathname))) {
        repo.deleteRelation(actor, resolvePid(m.pid), m.relId);
        return sendJson(req, res, 200, { ok: true });
      }

      if ((m = matchPath("/api/v2/projects/:pid/modules", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { modules: repo.listModules(pid) });
        if (method === "POST") return sendJson(req, res, 200, { module: repo.upsertModule(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/modules/:mid", pathname))) {
        repo.deleteModule(actor, resolvePid(m.pid), m.mid);
        return sendJson(req, res, 200, { ok: true });
      }

      if ((m = matchPath("/api/v2/projects/:pid/cycles", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { cycles: repo.listCycles(pid) });
        if (method === "POST") return sendJson(req, res, 200, { cycle: repo.upsertCycle(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/cycles/:cid", pathname))) {
        repo.deleteCycle(actor, resolvePid(m.pid), m.cid);
        return sendJson(req, res, 200, { ok: true });
      }
      if ((m = matchPath("/api/v2/projects/:pid/cycles/:cid/retro", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { retro: repo.getCycleRetro(pid, m.cid) });
        if (method === "POST") {
          return sendJson(req, res, 200, {
            retro: repo.upsertCycleRetro(actor, pid, m.cid, await readJsonBody(req)),
          });
        }
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/cycles/:cid/burndown", pathname))) {
        return sendJson(req, res, 200, { burndown: repo.cycleBurndown(resolvePid(m.pid), m.cid) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/cycles/:cid/rollover", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, { ok: true, moved: repo.rolloverCycle(actor, resolvePid(m.pid), m.cid, body.targetCycleId) });
      }

      if ((m = matchPath("/api/v2/projects/:pid/comments", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { comments: repo.listComments(pid, url.searchParams.get("entityType"), url.searchParams.get("entityId")) });
        if (method === "POST") return sendJson(req, res, 200, { comment: repo.createComment(actor, pid, await readJsonBody(req)) });
      }

      if ((m = matchPath("/api/v2/projects/:pid/intake", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { intake: repo.listIntake(pid) });
        if (method === "POST") return sendJson(req, res, 200, { intake: repo.upsertIntake(actor, pid, await readJsonBody(req)) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/intake/:iid/triage", pathname))) {
        return sendJson(req, res, 200, repo.triageIntake(actor, resolvePid(m.pid), m.iid, await readJsonBody(req)));
      }

      if ((m = matchPath("/api/v2/projects/:pid/saved-views", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { views: repo.listSavedViews(pid) });
        if (method === "POST") return sendJson(req, res, 200, { view: repo.upsertSavedView(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/saved-views/:vid", pathname))) {
        repo.deleteSavedView(resolvePid(m.pid), m.vid);
        return sendJson(req, res, 200, { ok: true });
      }

      // ---- 4-Layer QA ----
      if ((m = matchPath("/api/v2/projects/:pid/test-suites", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { suites: repo.listTestSuites(pid) });
        if (method === "POST") return sendJson(req, res, 200, { suite: repo.upsertTestSuite(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/test-suites/:sid", pathname))) {
        repo.deleteTestSuite(actor, resolvePid(m.pid), m.sid);
        return sendJson(req, res, 200, { ok: true });
      }
      if ((m = matchPath("/api/v2/projects/:pid/test-cases", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { testCases: repo.listTestCases(pid) });
        if (method === "POST") return sendJson(req, res, 200, { testCase: repo.upsertTestCase(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/test-cases/:tid", pathname))) {
        repo.deleteTestCase(actor, resolvePid(m.pid), m.tid);
        return sendJson(req, res, 200, { ok: true });
      }
      if ((m = matchPath("/api/v2/projects/:pid/test-plans", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { plans: repo.listTestPlans(pid) });
        if (method === "POST") return sendJson(req, res, 200, { plan: repo.upsertTestPlan(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/test-plans/:tpid", pathname))) {
        repo.deleteTestPlan(actor, resolvePid(m.pid), m.tpid);
        return sendJson(req, res, 200, { ok: true });
      }
      if ((m = matchPath("/api/v2/projects/:pid/test-runs", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { runs: repo.listTestRuns(pid) });
        if (method === "POST") return sendJson(req, res, 200, repo.createTestRun(actor, pid, await readJsonBody(req)));
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/test-runs/:rid", pathname))) {
        return sendJson(req, res, 200, { results: repo.getTestRunResults(resolvePid(m.pid), m.rid) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/test-runs/:rid/results", pathname))) {
        return sendJson(req, res, 200, { result: repo.recordTestRunResult(actor, resolvePid(m.pid), m.rid, await readJsonBody(req)) });
      }

      // ---- API Workbench & Automation ----
      if ((m = matchPath("/api/v2/projects/:pid/api-environments", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { environments: repo.listApiEnvironments(pid) });
        if (method === "POST") return sendJson(req, res, 200, { environment: repo.upsertApiEnvironment(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/api-environments/:eid", pathname))) {
        repo.deleteApiEnvironment(actor, resolvePid(m.pid), m.eid);
        return sendJson(req, res, 200, { ok: true });
      }
      if ((m = matchPath("/api/v2/projects/:pid/api-collections", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { collections: repo.listApiCollections(pid) });
        if (method === "POST") return sendJson(req, res, 200, { collection: repo.upsertApiCollection(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/api-collections/:cid", pathname))) {
        repo.deleteApiCollection(actor, resolvePid(m.pid), m.cid);
        return sendJson(req, res, 200, { ok: true });
      }
      if ((m = matchPath("/api/v2/projects/:pid/api-requests", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { requests: repo.listApiRequests(pid) });
        if (method === "POST") return sendJson(req, res, 200, { request: repo.upsertApiRequest(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/api-requests/:rid", pathname))) {
        repo.deleteApiRequest(actor, resolvePid(m.pid), m.rid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/api-execute", pathname))) {
        const body = await readJsonBody(req);
        const result = await repo.executeApiRequest(actor, resolvePid(m.pid), body.request || body, body.environmentId);
        return sendJson(req, res, 200, { result });
      }
      if ((m = matchPath("/api/v2/projects/:pid/api-history", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") {
          return sendJson(req, res, 200, {
            history: repo.listApiHistory(pid, url.searchParams.get("limit")),
          });
        }
        if (method === "DELETE") {
          repo.clearApiHistory(actor, pid);
          return sendJson(req, res, 200, { ok: true });
        }
      }
      if ((m = matchPath("/api/v2/projects/:pid/test-scenarios", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") return sendJson(req, res, 200, { scenarios: repo.listTestScenarios(pid) });
        if (method === "POST") return sendJson(req, res, 200, { scenario: repo.upsertTestScenario(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/test-scenarios/:sid", pathname))) {
        repo.deleteTestScenario(actor, resolvePid(m.pid), m.sid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/automation/runs", pathname))) {
        return sendJson(req, res, 200, { runs: repo.listAutomationRuns(resolvePid(m.pid)) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/automation/run", pathname))) {
        const run = await repo.runAutomation(actor, resolvePid(m.pid), await readJsonBody(req));
        return sendJson(req, res, 200, { run });
      }

      // ---- Blobs & Entity Attachments ----
      if (method === "GET" && (m = matchPath("/api/v2/blobs/:sha", pathname))) {
        if (!repo.verifyBlobInWorkspace(actor.workspaceId, m.sha)) {
          throw httpErr(404, "Blob not found");
        }
        const blob = repo.blobs.get(m.sha);
        if (!blob) throw httpErr(404, "Blob not found");
        const dl = url.searchParams.get("download");
        const baseMime = String(blob.mimeType || "application/octet-stream")
          .split(";")[0]
          .trim()
          .toLowerCase();
        const isScriptableBlob =
          baseMime === "image/svg+xml" ||
          baseMime === "text/html" ||
          baseMime === "application/xhtml+xml" ||
          baseMime === "text/javascript" ||
          baseMime === "application/javascript" ||
          baseMime === "application/xml" ||
          baseMime === "text/xml";
        const forceAttachment =
          baseMime === "text/html" ||
          baseMime === "application/xhtml+xml" ||
          baseMime === "text/javascript" ||
          baseMime === "application/javascript";
        const hdrs = {
          "Content-Type": blob.mimeType,
          "Cache-Control": "public, max-age=31536000, immutable",
          "X-Content-Type-Options": "nosniff",
          ...corsHeadersFor(req),
        };
        if (isScriptableBlob) {
          hdrs["Content-Security-Policy"] =
            "sandbox; default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'";
        }
        if (dl) {
          hdrs["Content-Disposition"] = `attachment; filename="${encodeURIComponent(dl)}"`;
        } else if (forceAttachment) {
          hdrs["Content-Disposition"] = "attachment";
        }
        res.writeHead(200, hdrs);
        res.end(blob.bytes);
        return;
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/drive/upload", pathname))) {
        const raw = await readRawBody(req, 64 * 1024 * 1024);
        const { fields, files } = parseMultipart(raw, req.headers["content-type"]);
        const file = files[0];
        if (!file) throw httpErr(400, "Missing uploaded file");
        const fname = fields.filename || file.filename || "upload.bin";
        const mime = file.mimeType && file.mimeType !== "application/octet-stream" ? file.mimeType : guessMime(fname);
        return sendJson(
          req,
          res,
          200,
          repo.uploadDriveFile(actor, resolvePid(m.pid), {
            filename: fname,
            bytes: file.bytes,
            mimeType: mime,
            parentId: fields.parentId || null,
            note: fields.note || "",
          })
        );
      }
      if ((m = matchPath("/api/v2/projects/:pid/attachments", pathname))) {
        const pid = resolvePid(m.pid);
        if (method === "GET") {
          return sendJson(req, res, 200, {
            attachments: repo.listAttachments(pid, url.searchParams.get("entityType") || "", url.searchParams.get("entityId") || ""),
          });
        }
        if (method === "POST") {
          const body = await readJsonBody(req);
          return sendJson(req, res, 200, { attachment: repo.addAttachment(actor, pid, body.entityType, body.entityId, body.driveNodeId) });
        }
      }

      // ---- Unknown API route -> 404 JSON, else Static SPA ----
      if (pathname.startsWith("/api/")) {
        return sendJson(req, res, 404, { error: `API route not found: ${method} ${pathname}` });
      }
      return serveStatic(req, res, pathname);
    } catch (err) {
      const status = Number(err?.status) || 500;
      sendJson(req, res, status, { ok: false, error: String(err?.message || err) });
    }
  };
}
