import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import zlib from "node:zlib";
import { CLI_METHODS, isProjectScopedWriteMethod } from "./src/mcp.mjs";
import { StudioRepo } from "./src/repo.mjs";
import { attachRepoExtensions } from "./src/repo_ext.mjs";
import { createRequestHandler } from "./src/routes.mjs";
import { computeSsoSignature } from "./src/sso.mjs";

const SSO_SECRET = "unit-test-sso-hmac-secret-2026";

function signSsoHeaders({
  userId,
  handle,
  name,
  role = "owner",
  relation = "member",
  workspaceId = "ws-alpha",
  pluginId = "astmora-studio",
  ts = Math.floor(Date.now() / 1000),
  secret = SSO_SECRET,
}) {
  const sig = computeSsoSignature(secret, pluginId, String(ts), userId, handle, role, relation);
  return {
    "X-Astmora-User-Id": userId,
    "X-Astmora-User-Handle": handle,
    "X-Astmora-User-Name": encodeURIComponent(name),
    "X-Astmora-User-Role": role,
    "X-Astmora-User-Relation": relation,
    "X-Astmora-Workspace-Id": workspaceId,
    "X-Astmora-Auth-Ts": String(ts),
    "X-Astmora-Auth-Sig": sig,
  };
}

async function startTestServer({ ssoSecret = "", staticFiles = {} } = {}) {
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "astmora-studio-test-"));
  const dataDir = path.join(tmpRoot, "data");
  const staticDir = path.join(tmpRoot, "static");
  const siblingSecretDir = path.join(tmpRoot, "static-evil");
  fs.mkdirSync(dataDir, { recursive: true });
  fs.mkdirSync(staticDir, { recursive: true });
  fs.mkdirSync(siblingSecretDir, { recursive: true });
  fs.writeFileSync(path.join(staticDir, "index.html"), "<!doctype html><h1>Studio</h1>");
  fs.writeFileSync(path.join(siblingSecretDir, "leak.txt"), "TOP_SECRET");
  fs.writeFileSync(path.join(tmpRoot, "secret.txt"), "PARENT_SECRET");
  for (const [rel, content] of Object.entries(staticFiles)) {
    const full = path.join(staticDir, rel);
    fs.mkdirSync(path.dirname(full), { recursive: true });
    fs.writeFileSync(full, content);
  }

  let port = 0;
  const repo = new StudioRepo(dataDir);
  attachRepoExtensions(repo, () => port);
  const handler = createRequestHandler({ repo, staticDir, pluginDir: tmpRoot });
  const server = http.createServer(handler);
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  port = server.address().port;

  const baseUrl = `http://127.0.0.1:${port}`;
  const req = async (urlPath, { method = "GET", headers = {}, body } = {}) => {
    const prevSecret = process.env.ASTMORA_APP_SSO_SECRET;
    if (ssoSecret) process.env.ASTMORA_APP_SSO_SECRET = ssoSecret;
    else delete process.env.ASTMORA_APP_SSO_SECRET;
    try {
      const init = { method, headers: { ...headers } };
      if (body !== undefined) {
        if (Buffer.isBuffer(body) || body instanceof Uint8Array || typeof body === "string") {
          init.body = body;
        } else {
          init.headers["Content-Type"] = "application/json";
          init.body = JSON.stringify(body);
        }
      }
      const resp = await fetch(`${baseUrl}${urlPath}`, init);
      const text = await resp.text();
      let json = null;
      try {
        json = JSON.parse(text);
      } catch {
        // non-json response
      }
      return { status: resp.status, headers: resp.headers, text, json };
    } finally {
      if (prevSecret === undefined) delete process.env.ASTMORA_APP_SSO_SECRET;
      else process.env.ASTMORA_APP_SSO_SECRET = prevSecret;
    }
  };

  const close = async () => {
    await new Promise((resolve) => server.close(resolve));
    try {
      repo.db.close();
    } catch {
      // ignore
    }
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  };

  return { server, repo, baseUrl, port, dataDir, tmpRoot, req, close };
}

describe("Astmora Studio v2.3 Server Security & Core Engine", () => {
  let localSrv;
  let collabSrv;

  before(async () => {
    localSrv = await startTestServer({ ssoSecret: "" });
    collabSrv = await startTestServer({ ssoSecret: SSO_SECRET });
  });

  after(async () => {
    await localSrv.close();
    await collabSrv.close();
  });

  test("1. SSO rejects unsigned/forged/expired headers and accepts valid HMAC-SHA256", async () => {
    // When secret is unset, passing SSO headers MUST be rejected with 401
    const unconfigured = await localSrv.req("/api/v2/auth/me", {
      headers: { "X-Astmora-User-Id": "attacker", "X-Astmora-User-Role": "owner" },
    });
    assert.equal(unconfigured.status, 401);

    // Local mode without SSO headers works as local workspace owner
    const localOk = await localSrv.req("/api/v2/auth/me");
    assert.equal(localOk.status, 200);
    assert.equal(localOk.json.mode, "local");

    // Collab mode: invalid signature -> 401
    const badSig = await collabSrv.req("/api/v2/auth/me", {
      headers: {
        ...signSsoHeaders({ userId: "u1", handle: "alice", name: "Alice" }),
        "X-Astmora-Auth-Sig": "0".repeat(64),
      },
    });
    assert.equal(badSig.status, 401);

    // Collab mode: expired timestamp -> 401
    const expired = await collabSrv.req("/api/v2/auth/me", {
      headers: signSsoHeaders({
        userId: "u1",
        handle: "alice",
        name: "Alice",
        ts: Math.floor(Date.now() / 1000) - 600,
      }),
    });
    assert.equal(expired.status, 401);

    // Collab mode: valid HMAC -> 200
    const valid = await collabSrv.req("/api/v2/auth/me", {
      headers: signSsoHeaders({ userId: "u1", handle: "alice", name: "Alice", workspaceId: "ws-alpha" }),
    });
    assert.equal(valid.status, 200);
    assert.equal(valid.json.ssoAuthenticated, true);
    assert.equal(valid.json.actor.workspaceId, "ws-alpha");
    assert.equal(valid.json.actor.actorName, "Alice");
  });

  test("2. Strict CORS blocks untrusted origins and never emits wildcard *", async () => {
    const okGet = await localSrv.req("/api/health", {
      headers: { Origin: "http://127.0.0.1:3000" },
    });
    assert.equal(okGet.status, 200);
    assert.equal(okGet.headers.get("access-control-allow-origin"), "http://127.0.0.1:3000");
    assert.notEqual(okGet.headers.get("access-control-allow-origin"), "*");

    const evilOpt = await localSrv.req("/api/projects", {
      method: "OPTIONS",
      headers: { Origin: "https://evil.example.com" },
    });
    assert.equal(evilOpt.status, 403);

    const evilPost = await localSrv.req("/api/projects", {
      method: "POST",
      headers: { Origin: "https://evil.example.com" },
      body: { name: "Injected" },
    });
    assert.equal(evilPost.status, 403);
  });

  test("3. Static file server blocks path traversal and sibling prefix leaks", async () => {
    const r1 = await localSrv.req("/../secret.txt");
    assert.equal(r1.status, 200); // SPA fallback serves index.html, NOT secret.txt
    assert.ok(!r1.text.includes("PARENT_SECRET"));
    assert.ok(r1.text.includes("<h1>Studio</h1>"));

    const r2 = await localSrv.req("/%2e%2e/static-evil/leak.txt");
    assert.ok(!r2.text.includes("TOP_SECRET"));
  });

  test("4. Multi-workspace isolation across projects, myWork, search, and blobs", async () => {
    const alphaHeaders = signSsoHeaders({
      userId: "u-alpha",
      handle: "alpha",
      name: "Alpha Owner",
      role: "owner",
      workspaceId: "ws-alpha",
    });
    const betaHeaders = signSsoHeaders({
      userId: "u-beta",
      handle: "beta",
      name: "Beta Owner",
      role: "owner",
      workspaceId: "ws-beta",
    });

    const pA = await collabSrv.req("/api/projects", {
      method: "POST",
      headers: alphaHeaders,
      body: { id: "proj-alpha", name: "Alpha Project" },
    });
    assert.equal(pA.status, 200);

    const pB = await collabSrv.req("/api/projects", {
      method: "POST",
      headers: betaHeaders,
      body: { id: "proj-beta", name: "Beta Secret Project" },
    });
    assert.equal(pB.status, 200);

    // Alpha cannot list or read Beta's project
    const listA = await collabSrv.req("/api/projects", { headers: alphaHeaders });
    assert.deepEqual(listA.json.projects.map((p) => p.id), ["proj-alpha"]);

    const crossRead = await collabSrv.req("/api/projects/proj-beta", { headers: alphaHeaders });
    assert.equal(crossRead.status, 404);

    // Create a work item with unique secret token in Beta
    const now = new Date().toISOString();
    const wiBeta = await collabSrv.req("/api/v2/projects/proj-beta/work-items", {
      method: "POST",
      headers: betaHeaders,
      body: {
        id: "WI-BETA-1",
        projectId: "proj-beta",
        itemType: "story",
        title: "TopSecretBetaToken999",
        status: "todo",
        assignee: "Beta Owner",
        estimateHours: 5,
        createdAt: now,
        updatedAt: now,
      },
    });
    assert.equal(wiBeta.status, 200);

    // Search & MyWork from Alpha must NEVER see Beta's work item
    const searchA = await collabSrv.req("/api/v2/search?q=TopSecretBetaToken999", {
      headers: alphaHeaders,
    });
    assert.equal(searchA.status, 200);
    assert.equal(searchA.json.hits.length, 0);

    const myWorkA = await collabSrv.req("/api/v2/my-work?scope=all", { headers: alphaHeaders });
    assert.equal(myWorkA.status, 200);
    assert.ok(!myWorkA.json.openWorkItems.some((w) => w.id === "WI-BETA-1"));

    // Upload a screen HTML blob in Beta and ensure Alpha cannot fetch it by sha256
    const betaEpicId = pB.json.workspace.epics[0].id;
    const scrRes = await collabSrv.req(`/api/v2/projects/proj-beta/epics/${betaEpicId}/screens`, {
      method: "POST",
      headers: betaHeaders,
      body: {
        screen: {
          id: "scr-beta-1",
          title: "Secret Screen",
          route: "/secret",
          htmlCode: "<div>CONFIDENTIAL_BETA_HTML</div>",
        },
      },
    });
    assert.equal(scrRes.status, 200);
    const sha = scrRes.json.screen.htmlBlobSha256;
    assert.ok(sha);

    const betaBlob = await collabSrv.req(`/api/v2/blobs/${sha}`, { headers: betaHeaders });
    assert.equal(betaBlob.status, 200);
    assert.ok(betaBlob.text.includes("CONFIDENTIAL_BETA_HTML"));

    const alphaBlob = await collabSrv.req(`/api/v2/blobs/${sha}`, { headers: alphaHeaders });
    assert.equal(alphaBlob.status, 404);
  });

  test("5. RepoPath blocks sensitive OS paths and requires admin", async () => {
    const badPath = await localSrv.req("/api/projects", {
      method: "POST",
      body: { id: "proj-bad-repo", name: "BadRepo", repoPath: "/etc" },
    });
    assert.equal(badPath.status, 400);

    const memberHeaders = signSsoHeaders({
      userId: "u-member",
      handle: "bob",
      name: "Bob",
      role: "member",
      workspaceId: "ws-alpha",
    });
    const nonAdminRepo = await collabSrv.req("/api/projects", {
      method: "POST",
      headers: memberHeaders,
      body: { id: "proj-mem-repo", name: "MemRepo", repoPath: "/tmp/some-repo" },
    });
    assert.equal(nonAdminRepo.status, 403);
  });

  test("6. WorkItem startDate, deleteRelation, CJK search & trash restore re-index", async () => {
    const pRes = await localSrv.req("/api/projects", {
      method: "POST",
      body: { id: "proj-core", name: "Core Engine Test" },
    });
    assert.equal(pRes.status, 200);
    const epicId = pRes.json.workspace.epics[0].id;

    // Create two work items with startDate & CJK title
    const wi1 = await localSrv.req("/api/v2/projects/proj-core/work-items", {
      method: "POST",
      body: {
        id: "WI-CJK-1",
        epicId,
        itemType: "story",
        title: "微信支付回调验签逻辑实现",
        startDate: "2026-06-01",
        dueDate: "2026-06-10",
        estimateHours: 8,
        status: "todo",
      },
    });
    assert.equal(wi1.status, 200);
    assert.equal(wi1.json.workItem.startDate, "2026-06-01");
    assert.equal(wi1.json.workItem.dueDate, "2026-06-10");

    const wi2 = await localSrv.req("/api/v2/projects/proj-core/work-items", {
      method: "POST",
      body: {
        id: "WI-CJK-2",
        epicId,
        itemType: "task",
        title: "对账单导出服务",
        estimateHours: 4,
        status: "todo",
      },
    });
    assert.equal(wi2.status, 200);

    // Add and delete relation
    const relRes = await localSrv.req("/api/v2/projects/proj-core/work-items/WI-CJK-1/relations", {
      method: "POST",
      body: { targetId: "WI-CJK-2", relationType: "blocks" },
    });
    assert.equal(relRes.status, 200);
    const relId = relRes.json.relation.id;

    const listRel1 = await localSrv.req("/api/v2/projects/proj-core/work-items/WI-CJK-1/relations");
    assert.equal(listRel1.json.relations.length, 1);

    const delRel = await localSrv.req(
      `/api/v2/projects/proj-core/work-items/WI-CJK-1/relations/${relId}`,
      { method: "DELETE" }
    );
    assert.equal(delRel.status, 200);

    const listRel2 = await localSrv.req("/api/v2/projects/proj-core/work-items/WI-CJK-1/relations");
    assert.equal(listRel2.json.relations.length, 0);

    // CJK substring search works via LIKE fallback
    const search1 = await localSrv.req("/api/v2/search?q=" + encodeURIComponent("支付回调"));
    assert.equal(search1.status, 200);
    assert.ok(search1.json.hits.some((h) => h.entityId === "WI-CJK-1"));

    // Soft-delete removes from search; restoreTrash re-indexes back into search
    await localSrv.req("/api/v2/projects/proj-core/work-items/WI-CJK-1", { method: "DELETE" });
    const searchAfterDel = await localSrv.req("/api/v2/search?q=" + encodeURIComponent("支付回调"));
    assert.ok(!searchAfterDel.json.hits.some((h) => h.entityId === "WI-CJK-1"));

    const restored = await localSrv.req("/api/v2/projects/proj-core/trash/restore", {
      method: "POST",
      body: { entityType: "work_item", entityId: "WI-CJK-1" },
    });
    assert.equal(restored.status, 200);
    const searchAfterRestore = await localSrv.req(
      "/api/v2/search?q=" + encodeURIComponent("支付回调")
    );
    assert.ok(searchAfterRestore.json.hits.some((h) => h.entityId === "WI-CJK-1"));
  });

  test("7. Real cycle burndown snapshots & null future dates", async () => {
    const today = new Date();
    const fmt = (delta) => {
      const d = new Date(today.getTime() + delta * 86400_000);
      return d.toISOString().slice(0, 10);
    };
    const todayStr = fmt(0);
    const cycRes = await localSrv.req("/api/v2/projects/proj-core/cycles", {
      method: "POST",
      body: {
        id: "CYC-BURN-1",
        name: "Sprint Burndown",
        status: "active",
        startDate: fmt(-2),
        endDate: fmt(3),
      },
    });
    assert.equal(cycRes.status, 200);

    // Assign two work items (8h + 4h = 12h) to cycle
    await localSrv.req("/api/v2/projects/proj-core/work-items", {
      method: "POST",
      body: {
        id: "WI-B1",
        cycleId: "CYC-BURN-1",
        itemType: "story",
        title: "Burndown A",
        estimateHours: 8,
        status: "todo",
      },
    });
    const wiB2 = await localSrv.req("/api/v2/projects/proj-core/work-items", {
      method: "POST",
      body: {
        id: "WI-B2",
        cycleId: "CYC-BURN-1",
        itemType: "story",
        title: "Burndown B",
        estimateHours: 4,
        status: "todo",
      },
    });

    // Mark WI-B2 done -> remaining should be 8h today
    await localSrv.req("/api/v2/projects/proj-core/work-items/WI-B2", {
      method: "PATCH",
      body: { workItem: { ...wiB2.json.workItem, status: "done" }, expectedVersion: 1 },
    });

    const bd = await localSrv.req("/api/v2/projects/proj-core/cycles/CYC-BURN-1/burndown");
    assert.equal(bd.status, 200);
    const pts = bd.json.burndown;
    assert.equal(pts.length, 6);
    const todayPt = pts.find((p) => p.date === todayStr);
    assert.ok(todayPt);
    assert.equal(todayPt.remainingHours, 8);
    assert.equal(todayPt.remainingItems, 1);

    const futurePts = pts.filter((p) => p.date > todayStr);
    assert.equal(futurePts.length, 3);
    for (const fp of futurePts) {
      assert.equal(fp.remainingHours, null);
      assert.equal(fp.remainingItems, null);
    }

    // Snapshot persisted in DB
    const snapCount = localSrv.repo.db
      .prepare("SELECT COUNT(*) as c FROM cycle_snapshots WHERE cycle_id = ?")
      .get("CYC-BURN-1").c;
    assert.ok(snapCount >= 1);
  });

  test("8. Notifications engine & myWork scope toggle", async () => {
    // Creating a blocker bug & comment with @mention + intake generates real notifications
    await localSrv.req("/api/v2/projects/proj-core/work-items", {
      method: "POST",
      body: {
        id: "BUG-NOTIF-1",
        itemType: "bug",
        severity: "blocker",
        priority: "P0",
        title: "支付接口 500 阻断",
        status: "active",
        assignee: "本地开发者",
      },
    });
    await localSrv.req("/api/v2/projects/proj-core/comments", {
      method: "POST",
      body: {
        entityType: "work_item",
        entityId: "BUG-NOTIF-1",
        body: "请 @alice 协助排查",
      },
    });
    await localSrv.req("/api/v2/projects/proj-core/intake", {
      method: "POST",
      body: { id: "INT-NOTIF-1", title: "新需求进入收件箱", priority: "P1" },
    });

    const notifs = await localSrv.req("/api/v2/notifications");
    assert.equal(notifs.status, 200);
    // Local actor sees broadcast ("all") notifications (blocker bug + intake)
    assert.ok(notifs.json.notifications.length >= 2);
    // Targeted @alice notification was persisted specifically for recipient alice
    const aliceNotif = localSrv.repo.db
      .prepare("SELECT * FROM notifications WHERE recipient_id = ?")
      .all("alice");
    assert.equal(aliceNotif.length, 1);

    const myWorkMine = await localSrv.req("/api/v2/my-work?scope=mine");
    assert.equal(myWorkMine.status, 200);
    assert.equal(myWorkMine.json.scope, "mine");
    assert.ok(myWorkMine.json.assignedCount >= 1);
    assert.ok(myWorkMine.json.totalOpenCount >= myWorkMine.json.assignedCount);

    await localSrv.req("/api/v2/notifications/read", { method: "POST", body: {} });
    const afterRead = await localSrv.req("/api/v2/notifications");
    assert.ok(afterRead.json.notifications.every((n) => Boolean(n.readAt)));
  });

  test("9. Full undoAgentRun reverts both updates AND newly created entities", async () => {
    const ws = await localSrv.req("/api/projects/proj-core");
    const epicId = ws.json.epics[0].id;
    const origWi = (
      await localSrv.req("/api/v2/projects/proj-core/work-items")
    ).json.workItems.find((w) => w.id === "WI-CJK-2");
    assert.ok(origWi);

    const runHeaders = { "X-Astmora-Agent-Run-Id": "run-undo-verify-1" };

    // (a) Agent updates an existing work item
    await localSrv.req("/api/v2/projects/proj-core/work-items/WI-CJK-2", {
      method: "PATCH",
      headers: runHeaders,
      body: {
        workItem: { ...origWi, title: "Agent 误改后的标题" },
        expectedVersion: origWi.version,
      },
    });

    // (b) Agent creates new entities across types
    await localSrv.req("/api/v2/projects/proj-core/work-items", {
      method: "POST",
      headers: runHeaders,
      body: { id: "WI-AGENT-NEW", epicId, itemType: "task", title: "Agent 新建任务", status: "todo" },
    });
    await localSrv.req(`/api/v2/projects/proj-core/epics/${epicId}/prd-blocks`, {
      method: "POST",
      headers: runHeaders,
      body: { id: "PRD-AGENT-NEW", kind: "feature", title: "Agent PRD", content: "测试内容超过十五个字用于校验", screenIds: [] },
    });
    await localSrv.req("/api/v2/projects/proj-core/api-requests", {
      method: "POST",
      headers: runHeaders,
      body: { id: "API-AGENT-NEW", name: "Agent API", method: "GET", url: "/api/agent-temp" },
    });

    // Undo the entire run
    const undoRes = await localSrv.req(
      "/api/v2/projects/proj-core/agent-runs/run-undo-verify-1/undo",
      { method: "POST" }
    );
    assert.equal(undoRes.status, 200);
    assert.ok(undoRes.json.reverted >= 4);

    // Existing item restored to original title; newly created items reverted
    const afterWis = (await localSrv.req("/api/v2/projects/proj-core/work-items")).json.workItems;
    assert.equal(afterWis.find((w) => w.id === "WI-CJK-2")?.title, "对账单导出服务");
    assert.equal(afterWis.find((w) => w.id === "WI-AGENT-NEW"), undefined);

    const afterWs = await localSrv.req("/api/projects/proj-core");
    assert.equal(
      afterWs.json.epics[0].prdBlocks.find((b) => b.id === "PRD-AGENT-NEW"),
      undefined
    );

    const afterApis = (await localSrv.req("/api/v2/projects/proj-core/api-requests")).json.requests;
    assert.equal(afterApis.find((r) => r.id === "API-AGENT-NEW"), undefined);
  });

  test("10. Parameterized Mock routing, template interpolation & SSRF guard", async () => {
    // Register parameterized route and exact route
    await localSrv.req("/api/v2/projects/proj-core/api-requests", {
      method: "POST",
      body: {
        id: "API-MOCK-PARAM",
        name: "Get User By ID",
        method: "GET",
        url: "/api/users/:id",
        mockEnabled: true,
        mockStatus: 200,
        mockBody: '{"userId":"{{params.id}}","reqId":"{{$uuid}}"}',
      },
    });
    await localSrv.req("/api/v2/projects/proj-core/api-requests", {
      method: "POST",
      body: {
        id: "API-MOCK-EXACT",
        name: "Get Current User",
        method: "GET",
        url: "/api/users/me",
        mockEnabled: true,
        mockStatus: 200,
        mockBody: '{"me":true}',
      },
    });

    // Parameterized match with interpolation
    const mParam = await localSrv.req("/api/mock/proj-core/api/users/42");
    assert.equal(mParam.status, 200);
    assert.equal(mParam.json.userId, "42");
    assert.match(mParam.json.reqId, /^[0-9a-f-]{36}$/i);

    // Exact beats parameterized
    const mExact = await localSrv.req("/api/mock/proj-core/api/users/me");
    assert.equal(mExact.status, 200);
    assert.equal(mExact.json.me, true);

    // Different prefix segment MUST NOT match (fixes old endsWith bug)
    const mMiss = await localSrv.req("/api/mock/proj-core/v2/api/users/42");
    assert.equal(mMiss.status, 404);

    // In-process mock execution through api-execute with assertions
    const execMock = await localSrv.req("/api/v2/projects/proj-core/api-execute", {
      method: "POST",
      body: {
        request: {
          name: "Call Self Mock",
          method: "GET",
          url: "/api/mock/proj-core/api/users/99",
          assertions: [
            { id: "a1", kind: "status_equals", expected: "200", enabled: true },
            { id: "a2", kind: "json_path_equals", target: "$.userId", expected: "99", enabled: true },
          ],
        },
      },
    });
    assert.equal(execMock.status, 200);
    assert.equal(execMock.json.result.passed, true);
    assert.equal(execMock.json.result.statusCode, 200);

    // SSRF guard blocks cloud metadata IP in all modes with HTTP 403
    const ssrfMeta = await localSrv.req("/api/v2/projects/proj-core/api-execute", {
      method: "POST",
      body: {
        request: { name: "SSRF Meta", method: "GET", url: "http://169.254.169.254/latest/meta-data/" },
      },
    });
    assert.equal(ssrfMeta.status, 403);
    assert.match(ssrfMeta.json.error, /禁止访问/);

    // SSRF guard blocks localhost/loopback in SSO collab mode with HTTP 403
    const alphaHeaders = signSsoHeaders({
      userId: "u-alpha",
      handle: "alpha",
      name: "Alpha Owner",
      role: "owner",
      workspaceId: "ws-alpha",
    });
    const ssrfLoop = await collabSrv.req("/api/v2/projects/proj-alpha/api-execute", {
      method: "POST",
      headers: alphaHeaders,
      body: {
        request: { name: "SSRF Localhost", method: "GET", url: "http://127.0.0.1:9999/internal" },
      },
    });
    assert.equal(ssrfLoop.status, 403);
    assert.match(ssrfLoop.json.error, /禁止代理访问/);
  });

  test("11. Release gate blocks blocker/critical bugs unless admin overrides with reason", async () => {
    const ws = await localSrv.req("/api/projects/proj-core");
    const epicId = ws.json.epics[0].id;

    // Add a critical open bug on the epic
    await localSrv.req("/api/v2/projects/proj-core/work-items", {
      method: "POST",
      body: {
        id: "BUG-GATE-1",
        epicId,
        itemType: "bug",
        severity: "critical",
        priority: "P0",
        title: "结账重复扣款",
        status: "active",
      },
    });

    // Normal release blocked with 422
    const blocked = await localSrv.req(`/api/v2/projects/proj-core/epics/${epicId}/releases`, {
      method: "POST",
      body: { version: "v1.0.0", title: "正式上线", status: "released" },
    });
    assert.equal(blocked.status, 422);

    // Override without reason still blocked with 422
    const noReason = await localSrv.req(`/api/v2/projects/proj-core/epics/${epicId}/releases`, {
      method: "POST",
      body: { version: "v1.0.0", title: "正式上线", status: "released", forceOverride: true },
    });
    assert.equal(noReason.status, 422);

    // Admin override with reason succeeds & embeds audit note
    const overridden = await localSrv.req(`/api/v2/projects/proj-core/epics/${epicId}/releases`, {
      method: "POST",
      body: {
        version: "v1.0.0",
        title: "灰度紧急上线",
        status: "released",
        forceOverride: true,
        overrideReason: "灰度 1% 流量并已加服务端幂等兜底",
      },
    });
    assert.equal(overridden.status, 200);
    assert.match(overridden.json.release.notes, /门禁特批放行/);
  });

  test("12. Lossless bundle export/import (with blobs & API/QA) and atomic hot backup", async () => {
    // Export proj-core bundle
    const resp = await fetch(`${localSrv.baseUrl}/api/v2/projects/proj-core/bundle`);
    assert.equal(resp.status, 200);
    const gzBuf = Buffer.from(await resp.arrayBuffer());
    const bundle = JSON.parse(zlib.gunzipSync(gzBuf).toString("utf8"));
    assert.equal(bundle.format, "astmora-studio-bundle-v3");
    assert.ok(bundle.apiRequests.length >= 2);
    assert.ok(bundle.cycles.length >= 1);

    // Import into a brand-new clean server
    const importSrv = await startTestServer({ ssoSecret: "" });
    try {
      const impRes = await importSrv.req("/api/v2/projects/import-bundle", {
        method: "POST",
        headers: { "Content-Type": "application/gzip" },
        body: gzBuf,
      });
      assert.equal(impRes.status, 200);
      const importedPid = impRes.json.project.id;
      assert.equal(impRes.json.project.repoPath, "");

      const impApis = await importSrv.req(`/api/v2/projects/${importedPid}/api-requests`);
      assert.ok(impApis.json.requests.length >= 2);

      const impCycles = await importSrv.req(`/api/v2/projects/${importedPid}/cycles`);
      assert.ok(impCycles.json.cycles.length >= 1);

      // Hot backup uses VACUUM INTO + blobs + manifest.json
      const bkp = await importSrv.req("/api/v2/system/backup", { method: "POST" });
      assert.equal(bkp.status, 200);
      const bkpDir = bkp.json.path;
      assert.ok(fs.existsSync(path.join(bkpDir, "studio.db")));
      assert.ok(fs.existsSync(path.join(bkpDir, "manifest.json")));
      const manifest = JSON.parse(fs.readFileSync(path.join(bkpDir, "manifest.json"), "utf8"));
      assert.equal(manifest.format, "astmora-studio-backup-v2");
      assert.equal(manifest.dbFile, "studio.db");
    } finally {
      await importSrv.close();
    }
  });

  test("13. Skill+CLI RPC auto-tags agentRunId and supports studio_undo_agent_run", async () => {
    const rpcCreate = await localSrv.req("/api/rpc", {
      method: "POST",
      body: {
        method: "studio_upsert_work_item",
        agentRunId: "rpc-run-auto-1",
        params: {
          projectId: "proj-core",
          id: "WI-RPC-1",
          itemType: "story",
          title: "由 RPC 智能体创建的工单",
          startDate: "2026-07-01",
          dueDate: "2026-07-05",
        },
      },
    });
    assert.equal(rpcCreate.status, 200);
    assert.equal(rpcCreate.json.ok, true);
    assert.equal(rpcCreate.json.result.workItem.startDate, "2026-07-01");

    const rpcUndo = await localSrv.req("/api/rpc", {
      method: "POST",
      body: {
        method: "studio_undo_agent_run",
        params: { project_id: "proj-core", agent_run_id: "rpc-run-auto-1" },
      },
    });
    assert.equal(rpcUndo.status, 200);
    assert.ok(rpcUndo.json.result.reverted >= 1);

    const after = await localSrv.req("/api/v2/projects/proj-core/work-items");
    assert.equal(after.json.workItems.find((w) => w.id === "WI-RPC-1"), undefined);
  });

  test("14. Project featureFlags persist server-side across requests", async () => {
    const ws1 = await localSrv.req("/api/projects/proj-core");
    assert.equal(ws1.status, 200);
    const proj = ws1.json.project;
    const patched = await localSrv.req("/api/v2/projects/proj-core", {
      method: "PATCH",
      body: {
        project: { ...proj, featureFlags: { intake: false, modules: true } },
        expectedVersion: proj.version,
      },
    });
    assert.equal(patched.status, 200);
    assert.deepEqual(patched.json.project.featureFlags, { intake: false, modules: true });

    const ws2 = await localSrv.req("/api/projects/proj-core");
    assert.deepEqual(ws2.json.project.featureFlags, { intake: false, modules: true });
  });

  test("15. Pipeline 1: Signed Git/PR Webhook auto-links & transitions stories/bugs", async () => {
    // Rotate webhook secret
    const rot = await localSrv.req("/api/v2/projects/proj-core/pipeline-config/rotate-secret", {
      method: "POST",
    });
    assert.equal(rot.status, 200);
    const whSecret = rot.json.webhookSecret;
    assert.ok(whSecret.startsWith("whsec_"));

    // Invalid signature MUST be rejected with 401
    const badWh = await localSrv.req("/api/v2/projects/proj-core/git-webhook", {
      method: "POST",
      headers: { "X-Studio-Webhook-Secret": "wrong-secret" },
      body: { commits: [] },
    });
    assert.equal(badWh.status, 401);

    // Create a Story and a Bug to drive through Git lifecycle
    const ws = await localSrv.req("/api/projects/proj-core");
    const epicId = ws.json.epics[0].id;
    await localSrv.req("/api/v2/projects/proj-core/work-items", {
      method: "POST",
      body: { id: "WI-GIT-1", epicId, itemType: "story", title: "结算页联调", status: "todo" },
    });
    await localSrv.req("/api/v2/projects/proj-core/work-items", {
      method: "POST",
      body: { id: "BUG-GIT-1", epicId, itemType: "bug", severity: "major", title: "回调超时", status: "active" },
    });

    // (a) Signed GitHub HMAC push moves Story todo -> in_progress
    const pushBody = JSON.stringify({
      ref: "refs/heads/feat/checkout",
      commits: [{ id: "abcdef123456", message: "wip: checkout logic [#WI-GIT-1]", author: { name: "dev" } }],
    });
    const pushSig = "sha256=" + crypto.createHmac("sha256", whSecret).update(pushBody).digest("hex");
    const pushRes = await localSrv.req("/api/v2/projects/proj-core/git-webhook", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Hub-Signature-256": pushSig },
      body: pushBody,
    });
    assert.equal(pushRes.status, 200);
    assert.deepEqual(pushRes.json.linkedWorkItems, ["WI-GIT-1"]);
    assert.equal(pushRes.json.transitions[0].to, "in_progress");

    // (b) PR Opened moves Story -> in_review
    const prOpen = await localSrv.req("/api/v2/projects/proj-core/git-webhook", {
      method: "POST",
      headers: { "X-Studio-Webhook-Secret": whSecret },
      body: {
        action: "opened",
        pull_request: {
          number: 88,
          title: "feat: checkout [#WI-GIT-1]",
          html_url: "https://git.example.com/pr/88",
          merged: false,
          head: { ref: "feat/checkout" },
          user: { login: "dev" },
        },
      },
    });
    assert.equal(prOpen.status, 200);
    assert.equal(prOpen.json.transitions[0].to, "in_review");

    // (c) PR Merged moves Story -> done AND Bug -> resolved (kept for QA regression, not closed!)
    const prMerge = await localSrv.req("/api/v2/projects/proj-core/git-webhook", {
      method: "POST",
      headers: { "X-Studio-Webhook-Secret": whSecret },
      body: {
        action: "closed",
        pull_request: {
          number: 88,
          title: "feat: checkout Fixes #WI-GIT-1 Fixes #BUG-GIT-1",
          html_url: "https://git.example.com/pr/88",
          merged: true,
          head: { ref: "feat/checkout" },
          user: { login: "dev" },
        },
      },
    });
    assert.equal(prMerge.status, 200);

    const afterWis = (await localSrv.req("/api/v2/projects/proj-core/work-items")).json.workItems;
    assert.equal(afterWis.find((w) => w.id === "WI-GIT-1")?.status, "done");
    assert.equal(afterWis.find((w) => w.id === "WI-GIT-1")?.prUrl, "https://git.example.com/pr/88");
    assert.equal(afterWis.find((w) => w.id === "BUG-GIT-1")?.status, "resolved");

    const links = await localSrv.req("/api/v2/projects/proj-core/git-links?workItemId=WI-GIT-1");
    assert.equal(links.status, 200);
    assert.ok(links.json.links.length >= 3);
  });

  test("16. Pipeline 2: CI JUnit XML ingestion & gate metrics integration", async () => {
    const cfg = await localSrv.req("/api/v2/projects/proj-core/pipeline-config");
    const whSecret = cfg.json.webhookSecret;
    const ws = await localSrv.req("/api/projects/proj-core");
    const epicId = ws.json.epics[0].id;

    const junitXml = `<?xml version="1.0" encoding="UTF-8"?>
    <testsuite name="Vitest Core" tests="3" failures="1" skipped="0" time="1.42">
      <testcase classname="order.spec" name="creates order" time="0.4"/>
      <testcase classname="order.spec" name="refunds order" time="0.5"/>
      <testcase classname="pay.spec" name="handles timeout" time="0.52">
        <failure message="Expected 200 received 504">Timeout error stack</failure>
      </testcase>
    </testsuite>`;

    const ciRes = await localSrv.req(
      `/api/v2/projects/proj-core/ci-reports?epicId=${epicId}&branch=main&coveragePct=87.5`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/xml",
          "X-Studio-Webhook-Secret": whSecret,
        },
        body: junitXml,
      }
    );
    assert.equal(ciRes.status, 200);
    assert.equal(ciRes.json.report.suiteName, "Vitest Core");
    assert.equal(ciRes.json.report.totalCount, 3);
    assert.equal(ciRes.json.report.passedCount, 2);
    assert.equal(ciRes.json.report.failedCount, 1);
    assert.equal(ciRes.json.report.coveragePct, 87.5);
    assert.equal(ciRes.json.report.failedTests.length, 1);
    assert.match(ciRes.json.report.failedTests[0].message, /Expected 200/);
  });

  test("17. Pipeline 2: Auto Changelog generation & signed Deploy Webhook on release", async () => {
    // Start a tiny local HTTP sink to receive the signed deploy webhook
    let receivedDeploy = null;
    let receivedSig = "";
    const sink = http.createServer((req, res) => {
      const chunks = [];
      req.on("data", (c) => chunks.push(c));
      req.on("end", () => {
        receivedSig = String(req.headers["x-studio-signature-256"] || "");
        receivedDeploy = Buffer.concat(chunks).toString("utf8");
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ deployed: true }));
      });
    });
    await new Promise((resolve) => sink.listen(0, "127.0.0.1", resolve));
    const sinkPort = sink.address().port;

    try {
      const ws = await localSrv.req("/api/projects/proj-core");
      const proj = ws.json.project;
      const epicId = ws.json.epics[0].id;
      const cfg = await localSrv.req("/api/v2/projects/proj-core/pipeline-config");
      const whSecret = cfg.json.webhookSecret;

      // Configure deploy webhook URL on project
      await localSrv.req("/api/v2/projects/proj-core", {
        method: "PATCH",
        body: {
          project: { ...proj, deployWebhookUrl: `http://127.0.0.1:${sinkPort}/deploy` },
          expectedVersion: proj.version,
        },
      });

      // Verify auto changelog includes done Story, fixed Bug, PR & CI summary
      const cl = await localSrv.req(
        `/api/v2/projects/proj-core/epics/${epicId}/changelog?version=v3.0.0`
      );
      assert.equal(cl.status, 200);
      assert.match(cl.json.markdown, /WI-GIT-1/);
      assert.match(cl.json.markdown, /BUG-GIT-1/);
      assert.match(cl.json.markdown, /Vitest Core/);

      // Trigger release with autoChangelog + triggerDeploy (admin override due to earlier blocker bug)
      const rel = await localSrv.req(`/api/v2/projects/proj-core/epics/${epicId}/releases`, {
        method: "POST",
        body: {
          version: "v3.0.0",
          title: "全流程闭环发版",
          status: "released",
          autoChangelog: true,
          triggerDeploy: true,
          forceOverride: true,
          overrideReason: "联调验证发版钩子",
        },
      });
      assert.equal(rel.status, 200);
      assert.equal(rel.json.release.deployStatus, "triggered");
      assert.equal(rel.json.release.gateMetrics.latestCiCoveragePct, 87.5);
      assert.ok(receivedDeploy);
      const expectedSig =
        "sha256=" + crypto.createHmac("sha256", whSecret).update(receivedDeploy).digest("hex");
      assert.equal(receivedSig, expectedSig);
      assert.equal(JSON.parse(receivedDeploy).version, "v3.0.0");
    } finally {
      await new Promise((resolve) => sink.close(resolve));
    }
  });

  test("18. Pipeline 3: Ops Alert ingestion with fingerprint dedup & critical P0 Bug escalation", async () => {
    const cfg = await localSrv.req("/api/v2/projects/proj-core/pipeline-config");
    const whSecret = cfg.json.webhookSecret;

    // Critical alert -> creates P0 blocker/critical bug + accepted intake
    const alert1 = await localSrv.req("/api/v2/projects/proj-core/ops-webhook", {
      method: "POST",
      headers: { "X-Studio-Webhook-Secret": whSecret },
      body: {
        title: "支付网关 5xx 飙升 > 5%",
        severity: "critical",
        service: "pay-gateway",
        env: "production",
        fingerprint: "fp-pay-5xx-001",
        message: "Error rate 8.2% on /v2/charge",
      },
    });
    assert.equal(alert1.status, 200);
    assert.equal(alert1.json.deduplicated, false);
    assert.equal(alert1.json.occurrenceCount, 1);
    assert.ok(alert1.json.workItem);
    assert.equal(alert1.json.workItem.priority, "P0");
    assert.ok(alert1.json.workItem.labels.includes("ops-alert"));

    // Duplicate alert with same fingerprint -> deduplicated (count = 2, no duplicate Bug!)
    const alert2 = await localSrv.req("/api/v2/projects/proj-core/ops-webhook", {
      method: "POST",
      headers: { "X-Studio-Webhook-Secret": whSecret },
      body: {
        title: "支付网关 5xx 飙升 > 5%",
        severity: "critical",
        service: "pay-gateway",
        fingerprint: "fp-pay-5xx-001",
      },
    });
    assert.equal(alert2.status, 200);
    assert.equal(alert2.json.deduplicated, true);
    assert.equal(alert2.json.occurrenceCount, 2);

    // Warning alert -> goes to pending intake (no automatic P0 bug)
    const alertWarn = await localSrv.req("/api/v2/projects/proj-core/ops-webhook", {
      method: "POST",
      headers: { "X-Studio-Webhook-Secret": whSecret },
      body: {
        title: "队列消费延迟 > 30s",
        severity: "warning",
        service: "worker",
        fingerprint: "fp-queue-lag-002",
      },
    });
    assert.equal(alertWarn.status, 200);
    assert.equal(alertWarn.json.workItem, null);
    assert.equal(alertWarn.json.intake.status, "pending");
    assert.equal(alertWarn.json.intake.source, "ops_alert");
  });

  test("19. Pipeline 3: Cycle Retro persistence, SDLC Metrics & v3.0 Agent RPC", async () => {
    const saveRetro = await localSrv.req("/api/v2/projects/proj-core/cycles/CYC-BURN-1/retro", {
      method: "POST",
      body: {
        wentWell: ["接口自动化覆盖率达标"],
        toImprove: ["支付回调压测偏晚"],
        actionItems: [{ id: "a1", text: "补充 CI 压测步骤" }],
        summary: "整体按期交付",
      },
    });
    assert.equal(saveRetro.status, 200);
    assert.equal(saveRetro.json.retro.wentWell.length, 1);

    const getRetro = await localSrv.req("/api/v2/projects/proj-core/cycles/CYC-BURN-1/retro");
    assert.equal(getRetro.status, 200);
    assert.equal(getRetro.json.retro.summary, "整体按期交付");

    const metrics = await localSrv.req("/api/v2/projects/proj-core/metrics");
    assert.equal(metrics.status, 200);
    assert.ok(metrics.json.releasedCount >= 2);
    assert.ok(metrics.json.gitLinkCount >= 3);
    assert.ok(metrics.json.ciReportCount >= 1);
    assert.ok(metrics.json.opsAlertBugs >= 1);
    assert.equal(metrics.json.weeklyTrend.length, 6);

    // Agent RPC exposes new engineering metrics method
    const rpcMetrics = await localSrv.req("/api/rpc", {
      method: "POST",
      body: { method: "studio_get_engineering_metrics", params: { project_id: "proj-core" } },
    });
    assert.equal(rpcMetrics.status, 200);
    assert.equal(rpcMetrics.json.ok, true);
    assert.equal(rpcMetrics.json.result.projectId, "proj-core");
  });

  test("20. v4.0 Canvas: uploaded-image normalization & screen HTML revision rollback", async () => {
    const ws = await localSrv.req("/api/projects/proj-core");
    const epicId = ws.json.epics[0].id;

    // Legacy upload-image template name is cleanly normalized to uploaded-image
    const tinyPng =
      "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    const imgRes = await localSrv.req(`/api/v2/projects/proj-core/epics/${epicId}/screens`, {
      method: "POST",
      body: {
        screen: {
          id: "SCR-IMG-NORM",
          title: "设计稿归一化测试",
          route: "/design/norm",
          viewport: "mobile",
          template: "upload-image",
          imageDataUrl: tinyPng,
        },
        revisionNote: "上传设计稿",
      },
    });
    assert.equal(imgRes.status, 200);
    assert.equal(imgRes.json.screen.template, "uploaded-image");
    assert.ok(imgRes.json.screen.imageDataUrl.startsWith("data:image/png;base64,"));

    // Create interactive HTML v1 -> update to v2 -> rollback to v1
    const s1 = await localSrv.req(`/api/v2/projects/proj-core/epics/${epicId}/screens`, {
      method: "POST",
      body: {
        screen: {
          id: "SCR-REV-1",
          title: "版本回滚验证屏",
          route: "/rev-test",
          viewport: "desktop",
          template: "live-html",
          htmlCode: "<div data-inspect='hero'>VERSION_ONE_HTML</div>",
        },
        revisionNote: "初始版本 v1",
      },
    });
    assert.equal(s1.status, 200);
    const v1Num = s1.json.screen.revisions[s1.json.screen.revisions.length - 1].version;
    assert.ok(s1.json.screen.revisions[s1.json.screen.revisions.length - 1].htmlBlobSha256);

    const s2 = await localSrv.req(`/api/v2/projects/proj-core/epics/${epicId}/screens`, {
      method: "POST",
      body: {
        screen: {
          ...s1.json.screen,
          htmlCode: "<div data-inspect='hero'>VERSION_TWO_HTML</div>",
        },
        revisionNote: "升级版本 v2",
      },
    });
    assert.equal(s2.status, 200);
    assert.match(s2.json.screen.htmlCode, /VERSION_TWO_HTML/);

    const rolled = await localSrv.req(
      `/api/v2/projects/proj-core/epics/${epicId}/screens/SCR-REV-1/rollback`,
      {
        method: "POST",
        body: { targetVersion: v1Num },
      }
    );
    assert.equal(rolled.status, 200);
    assert.match(rolled.json.screen.htmlCode, /VERSION_ONE_HTML/);
    assert.ok(rolled.json.screen.revisions.some((r) => r.note.includes(`回滚至 v${v1Num}`)));
  });

  test("21. v4.0 PRD: block reordering & end-to-end Requirement Traceability Matrix (RTM)", async () => {
    const ws = await localSrv.req("/api/projects/proj-core");
    const epicId = ws.json.epics[0].id;

    await localSrv.req(`/api/v2/projects/proj-core/epics/${epicId}/prd-blocks`, {
      method: "POST",
      body: {
        id: "PRD-RTM-A",
        kind: "feature",
        title: "订单风控主规格",
        content: "风控规则详细描述与验收条件清单",
        priority: "P0",
        status: "approved",
        screenIds: ["SCR-REV-1"],
      },
    });
    await localSrv.req(`/api/v2/projects/proj-core/epics/${epicId}/prd-blocks`, {
      method: "POST",
      body: {
        id: "PRD-RTM-B",
        kind: "rfc",
        title: "风控异步架构 RFC",
        content: "对比同步与异步风控延迟权衡",
        priority: "P1",
        status: "draft",
        screenIds: [],
      },
    });
    await localSrv.req("/api/v2/projects/proj-core/work-items", {
      method: "POST",
      body: {
        id: "WI-RTM-1",
        epicId,
        itemType: "story",
        title: "实现风控拦截中间件",
        status: "in_progress",
        linkedBlockIds: ["PRD-RTM-A"],
        linkedScreenIds: ["SCR-REV-1"],
      },
    });
    await localSrv.req("/api/v2/projects/proj-core/test-cases", {
      method: "POST",
      body: {
        id: "TC-RTM-1",
        epicId,
        title: "验证高风险订单拦截",
        linkedBlockId: "PRD-RTM-A",
        status: "passed",
      },
    });

    // Reorder puts PRD-RTM-B before PRD-RTM-A
    const reorderRes = await localSrv.req(
      `/api/v2/projects/proj-core/epics/${epicId}/prd-blocks/reorder`,
      {
        method: "POST",
        body: { orderedIds: ["PRD-RTM-B", "PRD-RTM-A"] },
      }
    );
    assert.equal(reorderRes.status, 200);
    const idsAfter = reorderRes.json.prdBlocks.map((b) => b.id);
    assert.ok(idsAfter.indexOf("PRD-RTM-B") < idsAfter.indexOf("PRD-RTM-A"));

    // Traceability matrix shows PRD-RTM-A fully covered and PRD-RTM-B with gaps
    const rtm = await localSrv.req(
      `/api/v2/projects/proj-core/epics/${epicId}/traceability`
    );
    assert.equal(rtm.status, 200);
    const rowA = rtm.json.rows.find((r) => r.blockId === "PRD-RTM-A");
    const rowB = rtm.json.rows.find((r) => r.blockId === "PRD-RTM-B");
    assert.ok(rowA);
    assert.equal(rowA.screens.length, 1);
    assert.equal(rowA.workItems.length, 1);
    assert.equal(rowA.testCases.length, 1);
    assert.equal(rowA.gaps.length, 0);
    assert.ok(rowB);
    assert.ok(rowB.gaps.includes("no_screen"));
    assert.ok(rowB.gaps.includes("no_work_item"));
    assert.ok(rowB.gaps.includes("no_test_case"));
    assert.ok(rtm.json.summary.fullyCovered >= 1);
  });

  test("22. v4.0 WorkItems: intra-column sort_order persistence & batch reorder", async () => {
    await localSrv.req("/api/v2/projects/proj-core/work-items", {
      method: "POST",
      body: { id: "WI-ORD-1", itemType: "task", title: "排序项 1", status: "todo" },
    });
    await localSrv.req("/api/v2/projects/proj-core/work-items", {
      method: "POST",
      body: { id: "WI-ORD-2", itemType: "task", title: "排序项 2", status: "todo" },
    });
    await localSrv.req("/api/v2/projects/proj-core/work-items", {
      method: "POST",
      body: { id: "WI-ORD-3", itemType: "task", title: "排序项 3", status: "todo" },
    });

    const re = await localSrv.req("/api/v2/projects/proj-core/work-items/reorder", {
      method: "POST",
      body: {
        orderedIds: [
          { id: "WI-ORD-3", sortOrder: 1 },
          { id: "WI-ORD-1", sortOrder: 2 },
          { id: "WI-ORD-2", sortOrder: 3 },
        ],
      },
    });
    assert.equal(re.status, 200);
    assert.equal(re.json.updated, 3);

    const listed = await localSrv.req("/api/v2/projects/proj-core/work-items");
    const ordIds = listed.json.workItems
      .filter((w) => ["WI-ORD-1", "WI-ORD-2", "WI-ORD-3"].includes(w.id))
      .map((w) => w.id);
    assert.deepEqual(ordIds, ["WI-ORD-3", "WI-ORD-1", "WI-ORD-2"]);
  });

  test("23. v4.0 API Workbench: persistent single-request execution history & clear", async () => {
    const execRes = await localSrv.req("/api/v2/projects/proj-core/api-execute", {
      method: "POST",
      body: {
        request: {
          id: "API-MOCK-EXACT",
          name: "History Probe",
          method: "GET",
          url: "/api/mock/proj-core/api/users/me",
          assertions: [{ id: "a1", kind: "status_2xx", expected: "2xx", enabled: true }],
        },
      },
    });
    assert.equal(execRes.status, 200);
    assert.equal(execRes.json.result.passed, true);

    const hist = await localSrv.req("/api/v2/projects/proj-core/api-history");
    assert.equal(hist.status, 200);
    assert.ok(hist.json.history.length >= 1);
    assert.equal(hist.json.history[0].name, "History Probe");
    assert.equal(hist.json.history[0].statusCode, 200);

    const cleared = await localSrv.req("/api/v2/projects/proj-core/api-history", {
      method: "DELETE",
    });
    assert.equal(cleared.status, 200);
    const afterClear = await localSrv.req("/api/v2/projects/proj-core/api-history");
    assert.equal(afterClear.json.history.length, 0);
  });

  test("24. v5.0.1 CLI RPC: 63 unique methods, explicit project_id guard, batch RPCs, soft-delete TC & headless lint", async () => {
    const meta = await localSrv.req("/api/cli/methods");
    assert.equal(meta.status, 200);
    assert.equal(meta.json.version, "5.0.1");
    assert.equal(meta.json.method_count, 63);
    const names = meta.json.methods.map((m) => m.name);
    assert.equal(new Set(names).size, 63);

    // studio_get_traceability_matrix RPC works
    const rpcRtm = await localSrv.req("/api/rpc", {
      method: "POST",
      body: { method: "studio_get_traceability_matrix", params: { project_id: "proj-core" } },
    });
    assert.equal(rpcRtm.status, 200);
    assert.ok(Array.isArray(rpcRtm.json.result.rows));

    // Explicit project_id write guard rejects missing project_id on studio_delete_test_case
    const missingPidDel = await localSrv.req("/api/rpc", {
      method: "POST",
      body: { method: "studio_delete_test_case", params: { id: "TC-NO-PID" } },
    });
    assert.equal(missingPidDel.status, 400);

    // Batch upsert test cases + soft delete + batch upsert PRD blocks + test run list/get
    const batchTc = await localSrv.req("/api/rpc", {
      method: "POST",
      body: {
        method: "studio_batch_upsert_test_cases",
        params: {
          project_id: "proj-core",
          items: [{ id: "TC-BATCH-1", title: "批量用例 1", status: "untested" }],
        },
      },
    });
    assert.equal(batchTc.status, 200);
    assert.equal(batchTc.json.result.count, 1);

    const softDel = await localSrv.req("/api/rpc", {
      method: "POST",
      body: {
        method: "studio_delete_test_case",
        params: { project_id: "proj-core", id: "TC-BATCH-1" },
      },
    });
    assert.equal(softDel.status, 200);
    assert.equal(softDel.json.result.deleted, true);

    const runsList = await localSrv.req("/api/rpc", {
      method: "POST",
      body: { method: "studio_list_test_runs", params: { project_id: "proj-core" } },
    });
    assert.equal(runsList.status, 200);
    assert.ok(Array.isArray(runsList.json.result.runs));

    // Headless CLI project skips canvas-binding audit requirement
    const cliProj = await localSrv.req("/api/rpc", {
      method: "POST",
      body: {
        method: "studio_create_project",
        params: { id: "proj-cli-headless", name: "CLI Tool", platform: "cli" },
      },
    });
    assert.equal(cliProj.status, 200);
    const cliPrd = await localSrv.req("/api/rpc", {
      method: "POST",
      body: {
        method: "studio_batch_upsert_prd_blocks",
        params: {
          project_id: "proj-cli-headless",
          blocks: [
            {
              id: "FEAT-CLI-1",
              kind: "feature",
              title: "导出命令",
              content: "运行 astmora export --json 时退出码 0 并在 stdout 输出合法 JSON。",
              status: "approved",
            },
          ],
        },
      },
    });
    assert.equal(cliPrd.status, 200);
    const cliAudit = await localSrv.req("/api/rpc", {
      method: "POST",
      body: { method: "studio_audit_prd", params: { project_id: "proj-cli-headless" } },
    });
    assert.equal(cliAudit.status, 200);
    assert.equal(cliAudit.json.result.issueCount, 0);

    // Deduplicated async studio_create_release resolves real release object (previously leaked empty Promise!)
    const rpcRel = await localSrv.req("/api/rpc", {
      method: "POST",
      body: {
        method: "studio_create_release",
        params: {
          project_id: "proj-core",
          version: "v5.0.1-rc1",
          title: "RPC 异步发布测试",
          status: "testing",
          force_override: true,
          override_reason: "自动化测试验证",
        },
      },
    });
    assert.equal(rpcRel.status, 200);
    assert.equal(rpcRel.json.result.release.version, "v5.0.1-rc1");
    assert.ok(rpcRel.json.result.release.id);
  });

  test("25. v5.0 Interactive Prototype Hotspots & Epic Goals/Non-Goals persistence", async () => {
    const projRes = await localSrv.req("/api/projects/proj-core");
    assert.equal(projRes.status, 200);
    const epic0 = projRes.json.epics[0];
    assert.ok(epic0, "Expected at least one epic");
    const eid = epic0.id;

    // Create two screens (including customSections from Visual Block Builder) & connect via clickable hotspot rect
    const s1 = await localSrv.req(`/api/v2/projects/proj-core/epics/${eid}/screens`, {
      method: "POST",
      body: {
        id: "SCR-V5-A",
        title: "v5 原型首屏",
        route: "/v5/home",
        viewport: "desktop",
        customSections: [
          { id: "h1", type: "hero", title: "首屏标题", badge: "P0" },
          { id: "c1", type: "cta", title: "提交", items: ["立即体验"] },
        ],
        htmlCode: "<div>v5 home</div>",
      },
    });
    assert.equal(s1.status, 200);
    assert.equal(s1.json.screen.customSections.length, 2);

    const s2 = await localSrv.req(`/api/v2/projects/proj-core/epics/${eid}/screens`, {
      method: "POST",
      body: {
        id: "SCR-V5-B",
        title: "v5 详情页",
        route: "/v5/detail",
        viewport: "desktop",
        htmlCode: "<div>v5 detail</div>",
      },
    });
    assert.equal(s2.status, 200);

    const hotspotCondition = JSON.stringify({ hotspot: { x: 18.5, y: 62.0, w: 32.0, h: 11.5 } });
    const edgeRes = await localSrv.req(`/api/v2/projects/proj-core/epics/${eid}/edges`, {
      method: "POST",
      body: {
        id: "edge-hotspot-v5",
        source: "SCR-V5-A",
        target: "SCR-V5-B",
        label: "点击「立即体验」",
        condition: hotspotCondition,
      },
    });
    assert.equal(edgeRes.status, 200);

    // Save Epic summary, goals & nonGoals via PUT /api/projects/:pid/epics
    const epSave = await localSrv.req("/api/projects/proj-core/epics", {
      method: "PUT",
      body: {
        epic: {
          id: eid,
          name: epic0.name,
          status: epic0.status,
          summary: "v5.0 立项目标验证",
          goals: ["打通 PRD 到交互原型一键生成", "支持 Figma 级热点沉浸演示"],
          nonGoals: ["暂不引入重型矢量图形内核"],
        },
      },
    });
    assert.equal(epSave.status, 200);

    // Reload project & verify hotspot edge + goals/nonGoals round-trip
    const after = await localSrv.req("/api/projects/proj-core");
    assert.equal(after.status, 200);
    const reloadedEpic = after.json.epics.find((e) => e.id === eid);
    assert.ok(reloadedEpic);
    assert.equal(reloadedEpic.summary, "v5.0 立项目标验证");
    assert.deepEqual(reloadedEpic.goals, ["打通 PRD 到交互原型一键生成", "支持 Figma 级热点沉浸演示"]);
    assert.deepEqual(reloadedEpic.nonGoals, ["暂不引入重型矢量图形内核"]);
    const savedEdge = reloadedEpic.edges.find((e) => e.id === "edge-hotspot-v5");
    assert.ok(savedEdge, "Hotspot edge must persist in epic edges");
    const parsedHotspot = JSON.parse(savedEdge.condition);
    assert.deepEqual(parsedHotspot.hotspot, { x: 18.5, y: 62.0, w: 32.0, h: 11.5 });
  });

  test("26. Security: cross-project/workspace IDOR overwrite & test-run isolation blocked", async () => {
    const alphaHeaders = signSsoHeaders({
      userId: "u-alpha",
      handle: "alpha",
      name: "Alpha Owner",
      role: "owner",
      workspaceId: "ws-alpha",
    });
    const betaHeaders = signSsoHeaders({
      userId: "u-beta",
      handle: "beta",
      name: "Beta Owner",
      role: "owner",
      workspaceId: "ws-beta",
    });

    // Alpha MUST NOT hijack Beta's project via POST /api/projects with colliding id
    const hijackProj = await collabSrv.req("/api/projects", {
      method: "POST",
      headers: alphaHeaders,
      body: { id: "proj-beta", name: "Hijacked Project" },
    });
    assert.equal(hijackProj.status, 409);

    const betaCheck = await collabSrv.req("/api/projects/proj-beta", { headers: betaHeaders });
    assert.equal(betaCheck.status, 200);
    assert.equal(betaCheck.json.project.name, "Beta Secret Project");

    // Create a second local project to verify cross-project entity ID collision & TestRun isolation
    const p2 = await localSrv.req("/api/projects", {
      method: "POST",
      body: { id: "proj-isolated-b", name: "Isolated Project B" },
    });
    assert.equal(p2.status, 200);

    // Module / Cycle / API Request created in proj-core MUST NOT be overwritable from proj-isolated-b
    const modA = await localSrv.req("/api/v2/projects/proj-core/modules", {
      method: "POST",
      body: { id: "MOD-OWNED-A", name: "Core Module A" },
    });
    assert.equal(modA.status, 200);
    const modHijack = await localSrv.req("/api/v2/projects/proj-isolated-b/modules", {
      method: "POST",
      body: { id: "MOD-OWNED-A", name: "Overwritten From B" },
    });
    assert.equal(modHijack.status, 409);

    const apiHijack = await localSrv.req("/api/v2/projects/proj-isolated-b/api-requests", {
      method: "POST",
      body: { id: "API-MOCK-EXACT", name: "Hijacked API", method: "GET", url: "/evil" },
    });
    assert.equal(apiHijack.status, 409);

    // TestRun created in proj-core MUST NOT be readable or writable from proj-isolated-b
    const runA = await localSrv.req("/api/v2/projects/proj-core/test-runs", {
      method: "POST",
      body: { name: "Isolated Run A", environment: "staging" },
    });
    assert.equal(runA.status, 200);
    const runId = runA.json.run.id;

    const crossReadRun = await localSrv.req(`/api/v2/projects/proj-isolated-b/test-runs/${runId}`);
    assert.equal(crossReadRun.status, 404);

    const crossWriteRun = await localSrv.req(
      `/api/v2/projects/proj-isolated-b/test-runs/${runId}/results`,
      {
        method: "POST",
        body: { testCaseId: "TC-FAKE", status: "passed" },
      }
    );
    assert.equal(crossWriteRun.status, 404);
  });

  test("27. Security: Blob responses enforce nosniff, sandbox CSP for SVG/HTML, and historical version access", async () => {
    const uploadMultipart = async (filename, mimeType, content) => {
      const boundary = "----StudioSecBoundary999";
      const body = [
        `--${boundary}`,
        `Content-Disposition: form-data; name="file"; filename="${filename}"`,
        `Content-Type: ${mimeType}`,
        "",
        content,
        `--${boundary}--`,
        "",
      ].join("\r\n");
      return localSrv.req("/api/v2/projects/proj-core/drive/upload", {
        method: "POST",
        headers: { "Content-Type": `multipart/form-data; boundary=${boundary}` },
        body,
      });
    };

    // SVG upload v1 -> then overwrite same filename with v2
    const svgV1 = await uploadMultipart(
      "diagram.svg",
      "image/svg+xml",
      '<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>'
    );
    assert.equal(svgV1.status, 200);
    const shaV1 = svgV1.json.version.blobSha256;

    const svgV2 = await uploadMultipart(
      "diagram.svg",
      "image/svg+xml",
      '<svg xmlns="http://www.w3.org/2000/svg"><circle r="5"/></svg>'
    );
    assert.equal(svgV2.status, 200);
    const shaV2 = svgV2.json.version.blobSha256;
    assert.notEqual(shaV1, shaV2);

    // Fetch SVG blob: MUST emit nosniff + sandbox CSP
    const svgResp = await localSrv.req(`/api/v2/blobs/${shaV2}`);
    assert.equal(svgResp.status, 200);
    assert.equal(svgResp.headers.get("x-content-type-options"), "nosniff");
    assert.match(svgResp.headers.get("content-security-policy") || "", /sandbox/i);
    assert.match(svgResp.headers.get("content-security-policy") || "", /default-src 'none'/i);

    // Historical v1 blob remains accessible within the same workspace
    const v1Resp = await localSrv.req(`/api/v2/blobs/${shaV1}`);
    assert.equal(v1Resp.status, 200);

    // HTML upload MUST force attachment + sandbox CSP + nosniff
    const htmlUp = await uploadMultipart(
      "report.html",
      "text/html",
      "<!doctype html><script>alert(1)</script>"
    );
    assert.equal(htmlUp.status, 200);
    const htmlResp = await localSrv.req(`/api/v2/blobs/${htmlUp.json.version.blobSha256}`);
    assert.equal(htmlResp.status, 200);
    assert.equal(htmlResp.headers.get("x-content-type-options"), "nosniff");
    assert.match(htmlResp.headers.get("content-security-policy") || "", /sandbox/i);
    assert.match(htmlResp.headers.get("content-disposition") || "", /attachment/i);
  });

  test("28. Security: ALL project-scoped write CLI RPCs require explicit project_id in schema & runtime", async () => {
    const writeMethods = CLI_METHODS.filter((m) => isProjectScopedWriteMethod(m.name));
    assert.ok(writeMethods.length >= 30, `Expected >=30 project-scoped write methods, got ${writeMethods.length}`);

    for (const m of writeMethods) {
      assert.ok(
        Array.isArray(m.inputSchema?.required) && m.inputSchema.required.includes("project_id"),
        `${m.name} inputSchema.required must include project_id`
      );
      const res = await localSrv.req("/api/rpc", {
        method: "POST",
        body: { method: m.name, params: {} },
      });
      assert.equal(
        res.status,
        400,
        `${m.name} without project_id must fail with 400, got ${res.status}`
      );
    }
  });

  test("29. Security: ASTMORA_STUDIO_REQUIRE_SSO=1 rejects headerless fallback to local owner", async () => {
    const prev = process.env.ASTMORA_STUDIO_REQUIRE_SSO;
    process.env.ASTMORA_STUDIO_REQUIRE_SSO = "1";
    try {
      const anon = await collabSrv.req("/api/v2/auth/me");
      assert.equal(anon.status, 401);

      const signed = await collabSrv.req("/api/v2/auth/me", {
        headers: signSsoHeaders({
          userId: "u-strict",
          handle: "strict",
          name: "Strict User",
          workspaceId: "ws-alpha",
        }),
      });
      assert.equal(signed.status, 200);
      assert.equal(signed.json.ssoAuthenticated, true);
    } finally {
      if (prev === undefined) delete process.env.ASTMORA_STUDIO_REQUIRE_SSO;
      else process.env.ASTMORA_STUDIO_REQUIRE_SSO = prev;
    }
  });

  test("30. Wave 2 Canvas Concurrency: atomic edge delete & batch screen positions preserve concurrent content", async () => {
    const wsBefore = await localSrv.req("/api/projects/proj-core");
    assert.equal(wsBefore.status, 200);
    const epic0 = wsBefore.json.epics[0];
    const eid = epic0.id;
    const origPrdCount = epic0.prdBlocks.length;
    const origScrA = epic0.screens.find((s) => s.id === "SCR-V5-A");
    assert.ok(origScrA, "Expected SCR-V5-A from test 25");

    // Create two edges so deleting one must leave the other intact
    const eKeep = await localSrv.req(`/api/v2/projects/proj-core/epics/${eid}/edges`, {
      method: "POST",
      body: {
        id: "edge-atomic-keep",
        source: "SCR-V5-A",
        target: "SCR-V5-B",
        label: "保留跳转",
      },
    });
    assert.equal(eKeep.status, 200);
    const eDel = await localSrv.req(`/api/v2/projects/proj-core/epics/${eid}/edges`, {
      method: "POST",
      body: {
        id: "edge-atomic-del",
        source: "SCR-V5-B",
        target: "SCR-V5-A",
        label: "待删除跳转",
      },
    });
    assert.equal(eDel.status, 200);

    // Atomic DELETE removes only edge-atomic-del
    const delRes = await localSrv.req(
      `/api/v2/projects/proj-core/epics/${eid}/edges/edge-atomic-del`,
      { method: "DELETE" }
    );
    assert.equal(delRes.status, 200);
    assert.equal(delRes.json.ok, true);
    assert.equal(delRes.json.id, "edge-atomic-del");

    // Deleting a non-existent edge returns 404
    const delMiss = await localSrv.req(
      `/api/v2/projects/proj-core/epics/${eid}/edges/edge-does-not-exist`,
      { method: "DELETE" }
    );
    assert.equal(delMiss.status, 404);

    // Atomic batch screen positions update only x/y without touching screen HTML or PRD blocks
    const posRes = await localSrv.req(
      `/api/v2/projects/proj-core/epics/${eid}/screens/positions`,
      {
        method: "POST",
        body: {
          positions: [
            { id: "SCR-V5-A", x: 123, y: 234 },
            { id: "SCR-V5-B", x: 567, y: 345 },
            { id: "SCR-NON-EXISTENT", x: 999, y: 999 },
          ],
        },
      }
    );
    assert.equal(posRes.status, 200);
    assert.equal(posRes.json.updated, 2);

    const wsAfter = await localSrv.req("/api/projects/proj-core");
    const epicAfter = wsAfter.json.epics.find((e) => e.id === eid);
    assert.equal(epicAfter.prdBlocks.length, origPrdCount, "PRD blocks must remain intact");
    assert.ok(epicAfter.edges.some((e) => e.id === "edge-atomic-keep"), "Unrelated edge preserved");
    assert.ok(!epicAfter.edges.some((e) => e.id === "edge-atomic-del"), "Deleted edge removed");

    const scrA = epicAfter.screens.find((s) => s.id === "SCR-V5-A");
    const scrB = epicAfter.screens.find((s) => s.id === "SCR-V5-B");
    assert.equal(scrA.x, 123);
    assert.equal(scrA.y, 234);
    assert.equal(scrB.x, 567);
    assert.equal(scrB.y, 345);
    assert.equal(scrA.title, origScrA.title);
    assert.equal(scrA.htmlCode, origScrA.htmlCode);
  });

  test("31. All-in-Canvas Spatial Blocks: CRUD, Blob image storage, atomic layout, AI RPC, trash & undo", async () => {
    const ws0 = await localSrv.req("/api/projects/proj-core");
    assert.equal(ws0.status, 200);
    const eid = ws0.json.epics[0].id;

    // 1. Create visual Table block via REST
    const tblRes = await localSrv.req(`/api/v2/projects/proj-core/epics/${eid}/canvas-blocks`, {
      method: "POST",
      body: {
        id: "BLK-TBL-1",
        blockType: "table",
        title: "订单字段字典",
        x: 100,
        y: 120,
        width: 520,
        height: 280,
        data: {
          columns: ["字段", "类型", "说明"],
          rows: [
            ["order_id", "string", "主键"],
            ["amount_cents", "int", "金额（分）"],
          ],
        },
      },
    });
    assert.equal(tblRes.status, 200);
    assert.equal(tblRes.json.block.blockType, "table");
    assert.equal(tblRes.json.block.data.columns.length, 3);

    // 2. Create Image block with base64 PNG -> auto-stored in BlobStore and served via /api/v2/blobs/:sha
    const tinyPng =
      "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    const imgRes = await localSrv.req(`/api/v2/projects/proj-core/epics/${eid}/canvas-blocks`, {
      method: "POST",
      body: {
        id: "BLK-IMG-1",
        blockType: "image",
        title: "竞品结算页截图",
        x: 700,
        y: 120,
        width: 400,
        height: 300,
        imageDataUrl: tinyPng,
      },
    });
    assert.equal(imgRes.status, 200);
    assert.ok(imgRes.json.block.blobSha256);
    assert.match(imgRes.json.block.imageUrl, /^\/api\/v2\/blobs\/[0-9a-f]{64}$/);
    const blobResp = await localSrv.req(imgRes.json.block.imageUrl);
    assert.equal(blobResp.status, 200);

    // 3. Atomic layout update changes x/y/width/height without touching table data
    const layoutRes = await localSrv.req(`/api/v2/projects/proj-core/epics/${eid}/canvas-blocks/layout`, {
      method: "POST",
      body: {
        items: [{ id: "BLK-TBL-1", x: 240, y: 180, width: 600, height: 340 }],
      },
    });
    assert.equal(layoutRes.status, 200);
    assert.equal(layoutRes.json.updated, 1);

    const listAfterLayout = await localSrv.req(`/api/v2/projects/proj-core/epics/${eid}/canvas-blocks`);
    const tblAfter = listAfterLayout.json.canvasBlocks.find((b) => b.id === "BLK-TBL-1");
    assert.equal(tblAfter.x, 240);
    assert.equal(tblAfter.width, 600);
    assert.equal(tblAfter.data.rows.length, 2);

    // 4. AI RPC creates a Code block with agentRunId, list filters by block_type, then undo reverts it
    const rpcUpsert = await localSrv.req("/api/rpc", {
      method: "POST",
      body: {
        method: "studio_upsert_canvas_block",
        agentRunId: "run-canvas-blk-1",
        params: {
          project_id: "proj-core",
          epic_id: eid,
          id: "BLK-CODE-AI",
          block_type: "code",
          title: "SQL DDL",
          content: "CREATE TABLE orders (id TEXT PRIMARY KEY);",
          data: { language: "sql" },
          x: 120,
          y: 480,
        },
      },
    });
    assert.equal(rpcUpsert.status, 200);
    assert.equal(rpcUpsert.json.result.block.data.language, "sql");

    const rpcListCode = await localSrv.req("/api/rpc", {
      method: "POST",
      body: {
        method: "studio_list_canvas_blocks",
        params: { project_id: "proj-core", epic_id: eid, block_type: "code" },
      },
    });
    assert.equal(rpcListCode.status, 200);
    assert.ok(rpcListCode.json.result.canvasBlocks.some((b) => b.id === "BLK-CODE-AI"));

    // Undo agent run removes BLK-CODE-AI cleanly
    const undoRes = await localSrv.req("/api/rpc", {
      method: "POST",
      body: {
        method: "studio_undo_agent_run",
        params: { project_id: "proj-core", agent_run_id: "run-canvas-blk-1" },
      },
    });
    assert.equal(undoRes.status, 200);
    assert.ok(undoRes.json.result.reverted >= 1);

    // Soft-delete & restore via trash for BLK-IMG-1
    const delRpc = await localSrv.req("/api/rpc", {
      method: "POST",
      body: {
        method: "studio_delete_canvas_block",
        params: { project_id: "proj-core", epic_id: eid, id: "BLK-IMG-1" },
      },
    });
    assert.equal(delRpc.status, 200);
    const trash = await localSrv.req("/api/v2/projects/proj-core/trash");
    assert.ok(trash.json.items.some((it) => it.entityType === "canvas_block" && it.entityId === "BLK-IMG-1"));

    const restore = await localSrv.req("/api/v2/projects/proj-core/trash/restore", {
      method: "POST",
      body: { entityType: "canvas_block", entityId: "BLK-IMG-1" },
    });
    assert.equal(restore.status, 200);

    // Workspace payload includes restored canvasBlocks
    const wsEnd = await localSrv.req("/api/projects/proj-core");
    const epicEnd = wsEnd.json.epics.find((e) => e.id === eid);
    assert.ok(epicEnd.canvasBlocks.some((b) => b.id === "BLK-TBL-1"));
    assert.ok(epicEnd.canvasBlocks.some((b) => b.id === "BLK-IMG-1"));
    assert.ok(!epicEnd.canvasBlocks.some((b) => b.id === "BLK-CODE-AI"));
  });

  test("32. Multi-File Canvas Boards & Folders: isolation by board_id, safe folder delete, RPC & undo", async () => {
    const ws0 = await localSrv.req("/api/projects/proj-core");
    const eid = ws0.json.epics[0].id;
    assert.ok(ws0.json.epics[0].canvasBoards.some((b) => b.id === "board-main"));

    // Create folder + child board via AI RPC
    const fldRes = await localSrv.req("/api/rpc", {
      method: "POST",
      body: {
        method: "studio_upsert_board",
        params: { project_id: "proj-core", epic_id: eid, id: "FLD-ARCH", node_type: "folder", name: "03 架构设计" },
      },
    });
    assert.equal(fldRes.status, 200);
    assert.equal(fldRes.json.result.board.nodeType, "folder");

    const brdRes = await localSrv.req("/api/rpc", {
      method: "POST",
      body: {
        method: "studio_upsert_board",
        agentRunId: "run-board-test-1",
        params: {
          project_id: "proj-core",
          epic_id: eid,
          id: "BRD-PAY-ARCH",
          parent_id: "FLD-ARCH",
          name: "支付架构画布",
          icon: "arch",
        },
      },
    });
    assert.equal(brdRes.status, 200);
    assert.equal(brdRes.json.result.board.parentId, "FLD-ARCH");

    // Put a canvas block onto BRD-PAY-ARCH -> must be isolated from board-main
    const blkOnArch = await localSrv.req("/api/rpc", {
      method: "POST",
      body: {
        method: "studio_upsert_canvas_block",
        params: {
          project_id: "proj-core",
          epic_id: eid,
          board_id: "BRD-PAY-ARCH",
          id: "BLK-ARCH-ONLY",
          block_type: "mermaid",
          title: "支付时序图",
          content: "sequenceDiagram\n  A->>B: pay",
        },
      },
    });
    assert.equal(blkOnArch.status, 200);
    assert.equal(blkOnArch.json.result.block.boardId, "BRD-PAY-ARCH");

    const listArch = await localSrv.req(`/api/v2/projects/proj-core/epics/${eid}/canvas-blocks?boardId=BRD-PAY-ARCH`);
    assert.equal(listArch.json.canvasBlocks.length, 1);
    const listMain = await localSrv.req(`/api/v2/projects/proj-core/epics/${eid}/canvas-blocks?boardId=board-main`);
    assert.ok(!listMain.json.canvasBlocks.some((b) => b.id === "BLK-ARCH-ONLY"));

    // Deleting folder FLD-ARCH re-parents BRD-PAY-ARCH safely to root (parentId === null)
    const delFld = await localSrv.req("/api/rpc", {
      method: "POST",
      body: { method: "studio_delete_board", params: { project_id: "proj-core", epic_id: eid, id: "FLD-ARCH" } },
    });
    assert.equal(delFld.status, 200);

    const boardsAfter = await localSrv.req("/api/rpc", {
      method: "POST",
      body: { method: "studio_list_boards", params: { project_id: "proj-core", epic_id: eid } },
    });
    const payBoard = boardsAfter.json.result.canvasBoards.find((b) => b.id === "BRD-PAY-ARCH");
    assert.ok(payBoard, "Child board must survive folder deletion");
    assert.equal(payBoard.parentId, null);

    // Deleting BRD-PAY-ARCH works; then attempting to delete the last remaining board-main returns 400
    const delPay = await localSrv.req(`/api/v2/projects/proj-core/epics/${eid}/boards/BRD-PAY-ARCH`, {
      method: "DELETE",
    });
    assert.equal(delPay.status, 200);
    const delLast = await localSrv.req(`/api/v2/projects/proj-core/epics/${eid}/boards/board-main`, {
      method: "DELETE",
    });
    assert.equal(delLast.status, 400);
  });
});
