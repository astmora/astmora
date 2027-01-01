import { EventEmitter } from "node:events";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { LocalFsBlobStore } from "./blobs.mjs";
import {
  buildFallbackLiveHtml,
  computeGateMetrics,
  defaultScreenStates,
  defaultTokens,
  defaultUserRoles,
  deriveTestCasesFromPrd,
  exportEpicHandoffMarkdown,
  lintPrdBlocks,
  newId,
  nowIso,
  parseDataUrl,
  sanitizeId,
} from "./logic.mjs";
import { DEFAULT_LOCAL_WS_ID, SCHEMA_SQL } from "./schema.mjs";

export function safeJsonParse(raw, fallback) {
  if (raw === null || raw === undefined || raw === "") return fallback;
  try {
    return JSON.parse(raw);
  } catch {
    return fallback;
  }
}

export function httpErr(status, message) {
  return Object.assign(new Error(message), { status });
}

export class StudioRepo {
  constructor(dataDir) {
    this.dataDir = dataDir;
    this.mode = "local";
    this.dbPath = path.join(dataDir, "studio.db");
    this.blobs = new LocalFsBlobStore(dataDir);
    this.events = new EventEmitter();
    this.events.setMaxListeners(128);
    this.db = new DatabaseSync(this.dbPath);
    this.db.exec(SCHEMA_SQL);
    this._runMigrations();
    this._ensureDefaultWorkspace();
  }

  _runMigrations() {
    const wiCols = this.db.prepare("PRAGMA table_info(work_items)").all().map((c) => c.name);
    if (!wiCols.includes("start_date")) {
      this.db.exec("ALTER TABLE work_items ADD COLUMN start_date TEXT");
    }
    if (!wiCols.includes("sort_order")) {
      this.db.exec("ALTER TABLE work_items ADD COLUMN sort_order REAL NOT NULL DEFAULT 0");
    }
    const projCols = this.db.prepare("PRAGMA table_info(projects)").all().map((c) => c.name);
    if (!projCols.includes("feature_flags_json")) {
      this.db.exec("ALTER TABLE projects ADD COLUMN feature_flags_json TEXT NOT NULL DEFAULT '{}'");
    }
    if (!projCols.includes("webhook_secret")) {
      this.db.exec("ALTER TABLE projects ADD COLUMN webhook_secret TEXT NOT NULL DEFAULT ''");
    }
    if (!projCols.includes("deploy_webhook_url")) {
      this.db.exec("ALTER TABLE projects ADD COLUMN deploy_webhook_url TEXT NOT NULL DEFAULT ''");
    }
    const relCols = this.db.prepare("PRAGMA table_info(releases)").all().map((c) => c.name);
    if (!relCols.includes("deploy_status")) {
      this.db.exec("ALTER TABLE releases ADD COLUMN deploy_status TEXT NOT NULL DEFAULT ''");
    }
    if (!relCols.includes("deploy_response")) {
      this.db.exec("ALTER TABLE releases ADD COLUMN deploy_response TEXT NOT NULL DEFAULT ''");
    }
    const intakeCols = this.db.prepare("PRAGMA table_info(intake_items)").all().map((c) => c.name);
    if (!intakeCols.includes("fingerprint")) {
      this.db.exec("ALTER TABLE intake_items ADD COLUMN fingerprint TEXT NOT NULL DEFAULT ''");
    }
    if (!intakeCols.includes("occurrence_count")) {
      this.db.exec("ALTER TABLE intake_items ADD COLUMN occurrence_count INTEGER NOT NULL DEFAULT 1");
    }
    const screenCols = this.db.prepare("PRAGMA table_info(screens)").all().map((c) => c.name);
    if (!screenCols.includes("board_id")) {
      this.db.exec("ALTER TABLE screens ADD COLUMN board_id TEXT NOT NULL DEFAULT ''");
    }
    const edgeCols = this.db.prepare("PRAGMA table_info(flow_edges)").all().map((c) => c.name);
    if (!edgeCols.includes("board_id")) {
      this.db.exec("ALTER TABLE flow_edges ADD COLUMN board_id TEXT NOT NULL DEFAULT ''");
    }
    const cbCols = this.db.prepare("PRAGMA table_info(canvas_blocks)").all().map((c) => c.name);
    if (!cbCols.includes("board_id")) {
      this.db.exec("ALTER TABLE canvas_blocks ADD COLUMN board_id TEXT NOT NULL DEFAULT ''");
    }
  }

  _validateRepoPath(actor, nextRepoPath, currentRepoPath = "") {
    const next = String(nextRepoPath ?? "").trim();
    const cur = String(currentRepoPath ?? "").trim();
    if (next === cur) return next;
    if (!actor?.canAdmin) {
      throw httpErr(403, "仅空间管理员可配置或修改本地代码仓路径");
    }
    if (!next) return "";
    const resolved = path.resolve(next);
    const forbiddenRoots = ["/etc", "/proc", "/sys", "/root", "/dev", "/boot", "/var/run", "/private/etc"];
    if (
      resolved === "/" ||
      forbiddenRoots.some((root) => resolved === root || resolved.startsWith(`${root}${path.sep}`))
    ) {
      throw httpErr(400, "不允许绑定系统敏感目录作为项目代码仓");
    }
    return resolved;
  }

  createNotification({ workspaceId, projectId = null, recipientId = "all", title, body = "", entityType = null, entityId = null }) {
    if (!title) return null;
    const wsId = workspaceId || this.defaultWorkspaceId();
    const id = newId("ntf");
    const now = nowIso();
    try {
      this.db
        .prepare(
          `INSERT INTO notifications (id, workspace_id, project_id, recipient_id, title, body, entity_type, entity_id, read_at, created_at)
           VALUES (?,?,?,?,?,?,?,?,NULL,?)`
        )
        .run(id, wsId, projectId, recipientId || "all", String(title), String(body || ""), entityType, entityId, now);
      this.events.emit("change", {
        type: "studio_change",
        source: "system",
        workspaceId: wsId,
        projectId: projectId || "",
        epicId: null,
        entityType: "notification",
        entityId: id,
        action: "create",
        summary: title,
        timestamp: now,
      });
      return { id, workspaceId: wsId, projectId, recipientId: recipientId || "all", title, body, entityType, entityId, readAt: null, createdAt: now };
    } catch {
      return null;
    }
  }

  recordCycleSnapshot(projectId, cycleId, snapshotDate = null) {
    if (!projectId || !cycleId) return;
    const cycle = this.db
      .prepare("SELECT id, start_date, end_date FROM cycles WHERE project_id = ? AND id = ? AND deleted_at IS NULL")
      .get(projectId, cycleId);
    if (!cycle) return;
    const items = this.listWorkItems(projectId, { cycleId });
    const remaining = items.filter((w) => w.status !== "done" && w.status !== "closed");
    const remainingHours = Number(remaining.reduce((s, w) => s + Number(w.estimateHours || 0), 0).toFixed(1));
    const date = (snapshotDate || nowIso().slice(0, 10)).slice(0, 10);
    const now = nowIso();
    this.db
      .prepare(
        `INSERT INTO cycle_snapshots (id, cycle_id, project_id, snapshot_date, total_items, remaining_items, remaining_hours, created_at)
         VALUES (?,?,?,?,?,?,?,?)
         ON CONFLICT(cycle_id, snapshot_date) DO UPDATE SET
           total_items=excluded.total_items,
           remaining_items=excluded.remaining_items,
           remaining_hours=excluded.remaining_hours,
           created_at=excluded.created_at`
      )
      .run(newId("csnap"), cycleId, projectId, date, items.length, remaining.length, remainingHours, now);
  }

  assertScopedId(table, id, scopeCol, scopeVal) {
    const ALLOWED = {
      projects: "workspace_id",
      modules: "project_id",
      cycles: "project_id",
      intake_items: "project_id",
      saved_views: "project_id",
      test_suites: "project_id",
      test_plans: "project_id",
      api_environments: "project_id",
      api_collections: "project_id",
      api_requests: "project_id",
      test_scenarios: "project_id",
    };
    if (ALLOWED[table] !== scopeCol) {
      throw httpErr(500, `Invalid scoped table check: ${table}.${scopeCol}`);
    }
    const owner = this.db.prepare(`SELECT ${scopeCol} AS scope FROM ${table} WHERE id = ?`).get(id);
    if (owner && owner.scope !== scopeVal) {
      throw httpErr(409, `实体 ID「${id}」已被其他空间或项目占用，拒绝越权覆盖`);
    }
  }

  verifyBlobInWorkspace(workspaceId, sha256) {
    const ws = workspaceId || this.defaultWorkspaceId();
    const clean = String(sha256 || "").trim().toLowerCase();
    if (!/^[0-9a-f]{64}$/.test(clean)) return false;
    const inScreen = this.db
      .prepare(
        `SELECT 1 FROM screens s
         JOIN projects p ON p.id = s.project_id
         WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND s.deleted_at IS NULL
           AND (s.html_blob_sha256 = ? OR s.image_blob_sha256 = ?)
         LIMIT 1`
      )
      .get(ws, clean, clean);
    if (inScreen) return true;
    const inDrive = this.db
      .prepare(
        `SELECT 1 FROM drive_nodes d
         JOIN projects p ON p.id = d.project_id
         WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND d.deleted_at IS NULL
           AND d.current_blob_sha256 = ?
         LIMIT 1`
      )
      .get(ws, clean);
    if (inDrive) return true;
    const inDriveVersion = this.db
      .prepare(
        `SELECT 1 FROM drive_file_versions v
         JOIN drive_nodes d ON d.id = v.node_id
         JOIN projects p ON p.id = v.project_id
         WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND d.deleted_at IS NULL
           AND v.blob_sha256 = ?
         LIMIT 1`
      )
      .get(ws, clean);
    if (inDriveVersion) return true;
    const inCanvasBlock = this.db
      .prepare(
        `SELECT 1 FROM canvas_blocks cb
         JOIN projects p ON p.id = cb.project_id
         WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND cb.deleted_at IS NULL
           AND cb.blob_sha256 = ?
         LIMIT 1`
      )
      .get(ws, clean);
    return Boolean(inCanvasBlock);
  }

  defaultWorkspaceId() {
    return DEFAULT_LOCAL_WS_ID;
  }

  localActor(workspaceId) {
    return {
      actorType: "human",
      actorId: "local-dev",
      actorName: "本地开发者",
      handle: "local-dev",
      avatarUrl: "",
      workspaceId: workspaceId || this.defaultWorkspaceId(),
      role: "owner",
      relation: "owner",
      lastDevice: "local",
      ssoAuthenticated: false,
      canWrite: true,
      canAdmin: true,
      agentRunId: null,
    };
  }

  _normalizeMemberRole(raw, fallback = "member") {
    const v = String(raw || "").trim().toLowerCase();
    if (v === "owner" || v === "admin" || v === "member" || v === "viewer") return v;
    if (v === "guest") return "viewer";
    return fallback;
  }

  _rowToStudioMember(row) {
    if (!row) return null;
    return {
      id: row.id,
      workspaceId: row.workspace_id,
      handle: row.handle,
      displayName: row.display_name || row.handle,
      avatarUrl: row.avatar_url || "",
      role: this._normalizeMemberRole(row.role, "member"),
      relation: row.relation || "hubnet",
      lastDevice: row.last_device || "",
      firstSeenAt: row.first_seen_at,
      lastSeenAt: row.last_seen_at,
    };
  }

  upsertSsoMember(workspaceId, { id, handle, displayName, avatarUrl, relation, defaultRole, lastDevice }) {
    const wsId = workspaceId || this.defaultWorkspaceId();
    const now = nowIso();
    const isHostOwner = relation === "owner" || relation === "self";
    const normDefault = isHostOwner ? "owner" : this._normalizeMemberRole(defaultRole, "member");
    const existing = this.db
      .prepare("SELECT * FROM studio_members WHERE workspace_id = ? AND id = ?")
      .get(wsId, id);

    if (existing) {
      const nextRole = isHostOwner ? "owner" : this._normalizeMemberRole(existing.role, normDefault);
      const nextName = displayName || existing.display_name || handle;
      const nextAvatar = avatarUrl || existing.avatar_url || "";
      const nextDev = lastDevice || existing.last_device || "";
      this.db
        .prepare(
          `UPDATE studio_members
           SET handle = ?, display_name = ?, avatar_url = ?, role = ?, relation = ?, last_device = ?, last_seen_at = ?
           WHERE workspace_id = ? AND id = ?`
        )
        .run(handle, nextName, nextAvatar, nextRole, isHostOwner ? "owner" : relation || existing.relation, nextDev, now, wsId, id);
      return this._rowToStudioMember(
        this.db.prepare("SELECT * FROM studio_members WHERE workspace_id = ? AND id = ?").get(wsId, id)
      );
    }

    this.db
      .prepare(
        `INSERT INTO studio_members
         (id, workspace_id, handle, display_name, avatar_url, role, relation, last_device, first_seen_at, last_seen_at)
         VALUES (?,?,?,?,?,?,?,?,?,?)`
      )
      .run(
        id,
        wsId,
        handle,
        displayName || handle,
        avatarUrl || "",
        normDefault,
        isHostOwner ? "owner" : relation || "hubnet",
        lastDevice || "",
        now,
        now
      );
    const created = this._rowToStudioMember(
      this.db.prepare("SELECT * FROM studio_members WHERE workspace_id = ? AND id = ?").get(wsId, id)
    );
    this.events.emit("change", {
      type: "studio_change",
      source: "human",
      workspaceId: wsId,
      projectId: "",
      epicId: null,
      entityType: "member",
      entityId: id,
      action: "joined",
      summary: `${created.displayName} 通过 Astmora 账号免登加入协作`,
      timestamp: now,
    });
    return created;
  }

  listMembers(workspaceId) {
    const wsId = workspaceId || this.defaultWorkspaceId();
    const rows = this.db
      .prepare(
        `SELECT * FROM studio_members
         WHERE workspace_id = ?
         ORDER BY CASE role WHEN 'owner' THEN 0 WHEN 'admin' THEN 1 WHEN 'member' THEN 2 ELSE 3 END, last_seen_at DESC`
      )
      .all(wsId);
    return rows.map((r) => this._rowToStudioMember(r));
  }

  updateMemberRole(actor, workspaceId, targetUserId, rawRole) {
    if (!actor?.canAdmin) {
      throw httpErr(403, "仅空间所有者或管理员可以修改成员角色");
    }
    const wsId = workspaceId || this.defaultWorkspaceId();
    const target = this.db
      .prepare("SELECT * FROM studio_members WHERE workspace_id = ? AND id = ?")
      .get(wsId, targetUserId);
    if (!target) {
      throw httpErr(404, "未找到该协作成员");
    }
    if (target.role === "owner" || target.relation === "owner") {
      throw httpErr(403, "宿主机所有者不可降权或移除");
    }
    const nextRole = this._normalizeMemberRole(rawRole, "");
    if (!["admin", "member", "viewer"].includes(nextRole)) {
      throw httpErr(400, "无效的角色（仅支持 admin / member / viewer）");
    }
    if (target.id === actor.actorId && nextRole !== "admin") {
      throw httpErr(400, "不能将自己降级为非管理员");
    }
    this.db
      .prepare("UPDATE studio_members SET role = ? WHERE workspace_id = ? AND id = ?")
      .run(nextRole, wsId, targetUserId);
    const updated = this._rowToStudioMember(
      this.db.prepare("SELECT * FROM studio_members WHERE workspace_id = ? AND id = ?").get(wsId, targetUserId)
    );
    this.events.emit("change", {
      type: "studio_change",
      source: "human",
      workspaceId: wsId,
      projectId: "",
      epicId: null,
      entityType: "member",
      entityId: targetUserId,
      action: "role_updated",
      summary: `${actor.actorName} 将 ${updated.displayName} 的角色调整为 ${nextRole}`,
      timestamp: nowIso(),
    });
    return updated;
  }

  _ensureDefaultWorkspace() {
    const now = nowIso();
    const wsId = this.defaultWorkspaceId();
    const existing = this.db.prepare("SELECT id FROM workspaces WHERE id = ?").get(wsId);
    if (!existing) {
      this.db
        .prepare(
          "INSERT OR IGNORE INTO workspaces (id, name, slug, mode, created_at, updated_at) VALUES (?,?,?,?,?,?)"
        )
        .run(wsId, "本地产研空间", "local-default", "local", now, now);
    }
    const existingUser = this.db.prepare("SELECT id FROM users WHERE id = 'local-dev'").get();
    if (!existingUser) {
      this.db
        .prepare("INSERT OR IGNORE INTO users (id, email, name, password_hash, created_at) VALUES (?,?,?,?,?)")
        .run("local-dev", "dev@local.astmora", "本地开发者", "", now);
      this.db
        .prepare(
          "INSERT OR IGNORE INTO workspace_members (id, workspace_id, user_id, role, created_at) VALUES (?,?,?,?,?)"
        )
        .run("wm-local-default", wsId, "local-dev", "owner", now);
    }
  }

  emitChange(actor, projectId, epicId, entityType, entityId, action, summary, diffBefore = null, diffAfter = null) {
    const ts = nowIso();
    const ev = {
      type: "studio_change",
      source: actor?.actorType || "human",
      workspaceId: actor?.workspaceId || this.defaultWorkspaceId(),
      projectId: projectId || "",
      epicId: epicId || null,
      entityType,
      entityId,
      action,
      summary,
      timestamp: ts,
    };
    if (projectId) {
      try {
        this.db
          .prepare(
            `INSERT INTO activity_events (
              id, workspace_id, project_id, entity_type, entity_id, action, summary,
              actor_type, actor_id, actor_name, agent_run_id, diff_before_json, diff_after_json, created_at
            ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)`
          )
          .run(
            newId("act"),
            ev.workspaceId,
            projectId,
            entityType,
            entityId,
            action,
            summary,
            actor?.actorType || "human",
            actor?.actorId || "local-dev",
            actor?.actorName || "本地开发者",
            actor?.agentRunId || null,
            diffBefore ? JSON.stringify(diffBefore) : null,
            diffAfter ? JSON.stringify(diffAfter) : null,
            ts
          );
      } catch {
        // ignore audit failure
      }
    }
    this.events.emit("change", ev);
  }

  upsertSearchIndex(entityType, entityId, projectId, title, body) {
    try {
      this.db
        .prepare("DELETE FROM search_index WHERE entity_type = ? AND entity_id = ? AND project_id = ?")
        .run(entityType, entityId, projectId);
      this.db
        .prepare(
          "INSERT INTO search_index (entity_type, entity_id, project_id, title, body, updated_at) VALUES (?,?,?,?,?,?)"
        )
        .run(entityType, entityId, projectId, String(title || ""), String(body || ""), nowIso());
    } catch {
      // ignore FTS error
    }
  }

  deleteSearchIndex(entityType, entityId, projectId) {
    try {
      this.db
        .prepare("DELETE FROM search_index WHERE entity_type = ? AND entity_id = ? AND project_id = ?")
        .run(entityType, entityId, projectId);
    } catch {
      // ignore
    }
  }

  // ---- Project & Epic Resolution ----
  resolveProjectId(workspaceId, candidate) {
    const ws = workspaceId || this.defaultWorkspaceId();
    const raw = String(candidate || "").trim();
    if (raw) {
      const byId = this.db
        .prepare("SELECT id FROM projects WHERE id = ? AND workspace_id = ? AND deleted_at IS NULL")
        .get(raw, ws);
      if (byId) return byId.id;
      const byAstmora = this.db
        .prepare("SELECT id FROM projects WHERE astmora_project_id = ? AND workspace_id = ? AND deleted_at IS NULL")
        .get(raw, ws);
      if (byAstmora) return byAstmora.id;
      throw httpErr(404, `Project not found in workspace: ${raw}`);
    }
    const first = this.db
      .prepare("SELECT id FROM projects WHERE workspace_id = ? AND deleted_at IS NULL ORDER BY updated_at DESC LIMIT 1")
      .get(ws);
    if (!first) throw httpErr(404, "No active projects found");
    return first.id;
  }

  resolveEpicId(projectId, candidate) {
    const raw = String(candidate || "").trim();
    if (raw) {
      const row = this.db
        .prepare("SELECT id FROM epics WHERE project_id = ? AND id = ? AND deleted_at IS NULL")
        .get(projectId, raw);
      if (row) return row.id;
    }
    const proj = this.db.prepare("SELECT active_epic_id FROM projects WHERE id = ?").get(projectId);
    if (proj?.active_epic_id) {
      const check = this.db
        .prepare("SELECT id FROM epics WHERE project_id = ? AND id = ? AND deleted_at IS NULL")
        .get(projectId, proj.active_epic_id);
      if (check) return check.id;
    }
    const first = this.db
      .prepare("SELECT id FROM epics WHERE project_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC LIMIT 1")
      .get(projectId);
    if (first) return first.id;
    throw httpErr(404, `No active epic in project ${projectId}`);
  }

  // ---- Row Mappers ----
  _rowToProject(r) {
    const epicRows = this.db
      .prepare("SELECT id FROM epics WHERE project_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC")
      .all(r.id);
    return {
      id: r.id,
      workspaceId: r.workspace_id,
      name: r.name,
      tagline: r.tagline || "",
      platform: r.platform || "web-saas",
      status: r.status || "active",
      visibility: r.visibility || "workspace",
      astmoraProjectId: r.astmora_project_id || "",
      repoPath: r.repo_path || "",
      tokens: safeJsonParse(r.tokens_json, defaultTokens(r.platform)),
      userRoles: safeJsonParse(r.user_roles_json, defaultUserRoles()),
      featureFlags: safeJsonParse(r.feature_flags_json, {}),
      deployWebhookUrl: r.deploy_webhook_url || "",
      hasWebhookSecret: Boolean(r.webhook_secret),
      activeEpicId: r.active_epic_id || epicRows[0]?.id || "",
      epicIds: epicRows.map((e) => e.id),
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null,
      createdAt: r.created_at,
      updatedAt: r.updated_at,
    };
  }

  _rowToPrdBlock(r) {
    return {
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id,
      kind: r.kind,
      title: r.title,
      content: r.content || "",
      priority: r.priority || "P0",
      screenIds: safeJsonParse(r.screen_ids_json, []),
      status: r.status || "draft",
      checked: Boolean(r.checked),
      auditNote: safeJsonParse(r.audit_note_json, null),
      reviewNote: r.review_note || null,
      approvedBy: r.approved_by || null,
      approvedAt: r.approved_at || null,
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null,
    };
  }

  _rowToScreen(r) {
    const htmlCode = r.html_blob_sha256 ? this.blobs.getUtf8(r.html_blob_sha256) : null;
    let imageDataUrl = null;
    if (r.image_blob_sha256) {
      try {
        const blob = this.blobs.get(r.image_blob_sha256);
        if (blob) imageDataUrl = `data:${blob.mimeType};base64,${blob.bytes.toString("base64")}`;
      } catch {
        // ignore missing blob
      }
    }
    return {
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id,
      boardId: r.board_id || "board-main",
      title: r.title,
      route: r.route || "",
      viewport: r.viewport || "mobile",
      template: r.template === "upload-image" ? "uploaded-image" : r.template || "live-html",
      summary: r.summary || "",
      x: Number(r.x || 0),
      y: Number(r.y || 0),
      linkedBlockIds: safeJsonParse(r.linked_block_ids_json, []),
      stale: Boolean(r.stale),
      staleReason: r.stale_reason || null,
      htmlCode,
      imageDataUrl,
      htmlBlobSha256: r.html_blob_sha256 || null,
      imageBlobSha256: r.image_blob_sha256 || null,
      states: safeJsonParse(r.states_json, defaultScreenStates()),
      customSections: safeJsonParse(r.custom_sections_json, null),
      revisions: safeJsonParse(r.revisions_json, []),
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null,
    };
  }

  _rowToEdge(r) {
    return {
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id,
      boardId: r.board_id || "board-main",
      source: r.source,
      target: r.target,
      label: r.label || "",
      condition: r.condition || null,
    };
  }

  _rowToPin(r) {
    return {
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id,
      screenId: r.screen_id,
      xPercent: Number(r.x_percent ?? 50),
      yPercent: Number(r.y_percent ?? 50),
      authorRole: r.author_role || "pm",
      authorName: r.author_name || "产品经理",
      selector: r.selector || null,
      content: r.content || "",
      resolved: Boolean(r.resolved),
      linkedBugId: r.linked_bug_id || null,
      aiAppliedNote: r.ai_applied_note || null,
      createdAt: r.created_at,
    };
  }

  _rowToWorkItem(r) {
    return {
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id || null,
      cycleId: r.cycle_id || null,
      moduleId: r.module_id || null,
      parentId: r.parent_id || null,
      sortOrder: Number(r.sort_order ?? 0),
      itemType: r.item_type || "story",
      title: r.title,
      description: r.description || "",
      role: r.role || "fullstack",
      priority: r.priority || "P0",
      severity: r.severity || null,
      status: r.status || "todo",
      assignee: r.assignee || "待认领",
      reporter: r.reporter || "",
      estimateHours: Number(r.estimate_hours ?? 4),
      branchName: r.branch_name || null,
      prUrl: r.pr_url || null,
      startDate: r.start_date || null,
      dueDate: r.due_date || null,
      labels: safeJsonParse(r.labels_json, []),
      linkedBlockIds: safeJsonParse(r.linked_block_ids_json, []),
      linkedScreenIds: safeJsonParse(r.linked_screen_ids_json, []),
      linkedStoryId: r.linked_story_id || null,
      linkedPinId: r.linked_pin_id || null,
      stale: Boolean(r.stale),
      staleReason: r.stale_reason || null,
      checklist: safeJsonParse(r.checklist_json, []),
      reproSteps: r.repro_steps || "",
      resolutionNote: r.resolution_note || null,
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null,
      createdAt: r.created_at,
      updatedAt: r.updated_at,
    };
  }

  _rowToTestCase(r, apiLinkMap) {
    return {
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id,
      suiteId: r.suite_id || null,
      title: r.title,
      priority: r.priority || "P0",
      caseType: r.case_type || "functional",
      reviewStatus: r.review_status || "approved",
      linkedBlockId: r.linked_block_id || null,
      linkedScreenId: r.linked_screen_id || null,
      linkedApiRequestId: apiLinkMap ? apiLinkMap.get(r.id) || null : null,
      precondition: r.precondition || "",
      steps: safeJsonParse(r.steps_json, []),
      expected: r.expected || "",
      status: r.status || "untested",
      lastRunner: r.last_runner || null,
      lastRunAt: r.last_run_at || null,
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null,
    };
  }

  _apiLinkMap(projectId) {
    const rows = this.db
      .prepare("SELECT test_case_id, api_request_id FROM test_case_api_links WHERE project_id = ?")
      .all(projectId);
    const map = new Map();
    for (const r of rows) map.set(r.test_case_id, r.api_request_id);
    return map;
  }

  _rowToCanvasBoard(r) {
    return {
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id,
      parentId: r.parent_id || null,
      nodeType: r.node_type === "folder" ? "folder" : "board",
      name: r.name || "主画布",
      icon: r.icon || (r.node_type === "folder" ? "folder" : "canvas"),
      description: r.description || "",
      sortOrder: Number(r.sort_order || 0),
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null,
      createdAt: r.created_at,
      updatedAt: r.updated_at,
    };
  }

  _rowToCanvasBlock(r) {
    const data = safeJsonParse(r.data_json, {});
    const blobSha256 = r.blob_sha256 || null;
    return {
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id,
      boardId: r.board_id || "board-main",
      blockType: r.block_type || "doc",
      title: r.title || "",
      x: Number(r.x || 0),
      y: Number(r.y || 0),
      width: Number(r.width || 360),
      height: Number(r.height || 260),
      zIndex: Number(r.z_index || 0),
      color: r.color || "",
      content: r.content || "",
      data: data && typeof data === "object" ? data : {},
      blobSha256,
      imageUrl: blobSha256 ? `/api/v2/blobs/${blobSha256}` : (typeof data?.imageUrl === "string" ? data.imageUrl : null),
      linkedBlockId: r.linked_block_id || null,
      sortOrder: Number(r.sort_order || 0),
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null,
      createdAt: r.created_at,
      updatedAt: r.updated_at,
    };
  }

  _assembleEpic(projectId, epicRow) {
    const eid = epicRow.id;
    const prdBlocks = this.db
      .prepare("SELECT * FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC")
      .all(projectId, eid)
      .map((r) => this._rowToPrdBlock(r));

    const screens = this.db
      .prepare("SELECT * FROM screens WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC")
      .all(projectId, eid)
      .map((r) => this._rowToScreen(r));

    const canvasBlocks = this.db
      .prepare("SELECT * FROM canvas_blocks WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC")
      .all(projectId, eid)
      .map((r) => this._rowToCanvasBlock(r));

    const canvasBoards = this.listCanvasBoards(projectId, eid);

    const edges = this.db
      .prepare("SELECT * FROM flow_edges WHERE project_id = ? AND epic_id = ?")
      .all(projectId, eid)
      .map((r) => this._rowToEdge(r));

    const pins = this.db
      .prepare("SELECT * FROM annotation_pins WHERE project_id = ? AND epic_id = ? ORDER BY created_at ASC")
      .all(projectId, eid)
      .map((r) => this._rowToPin(r));

    const workItems = this.db
      .prepare("SELECT * FROM work_items WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY created_at ASC")
      .all(projectId, eid)
      .map((r) => this._rowToWorkItem(r));

    const stories = workItems
      .filter((w) => w.itemType === "story" || w.itemType === "task")
      .map((w) => ({
        id: w.id,
        title: w.title,
        role: w.role || "fullstack",
        priority: w.priority || "P0",
        assignee: w.assignee || "待认领",
        estimateHours: w.estimateHours ?? 4,
        branchName: w.branchName || null,
        linkedBlockIds: w.linkedBlockIds || [],
        linkedScreenIds: w.linkedScreenIds || [],
        status: w.status || "todo",
        stale: w.stale,
        staleReason: w.staleReason,
        checklist: w.checklist || [],
      }));

    const bugs = workItems
      .filter((w) => w.itemType === "bug")
      .map((w) => ({
        id: w.id,
        title: w.title,
        severity: w.severity || "major",
        status: w.status || "active",
        linkedBlockId: w.linkedBlockIds?.[0] || null,
        linkedStoryId: w.linkedStoryId || null,
        linkedScreenId: w.linkedScreenIds?.[0] || null,
        linkedPinId: w.linkedPinId || null,
        reporter: w.reporter || "",
        assignee: w.assignee || "待认领",
        reproSteps: w.reproSteps || "",
        resolutionNote: w.resolutionNote || null,
        createdAt: w.createdAt,
        updatedAt: w.updatedAt,
      }));

    const apiSpecs = this.db
      .prepare("SELECT * FROM api_specs WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY updated_at ASC")
      .all(projectId, eid)
      .map((r) => ({
        id: r.id,
        method: r.method,
        path: r.path,
        summary: r.summary || "",
        idempotent: Boolean(r.idempotent),
        authRequired: Boolean(r.auth_required),
        requestExample: r.request_example || "",
        responseExample: r.response_example || "{}",
      }));

    const linkMap = this._apiLinkMap(projectId);
    const testCases = this.db
      .prepare("SELECT * FROM test_cases WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY created_at ASC")
      .all(projectId, eid)
      .map((r) => this._rowToTestCase(r, linkMap));

    const releases = this.db
      .prepare("SELECT * FROM releases WHERE project_id = ? AND epic_id = ? ORDER BY created_at DESC")
      .all(projectId, eid)
      .map((r) => ({
        id: r.id,
        version: r.version_tag,
        title: r.title,
        status: r.status,
        notes: r.notes || "",
        gateMetrics: safeJsonParse(r.gate_metrics_json, computeGateMetrics(prdBlocks, workItems, testCases)),
        deployStatus: r.deploy_status || "",
        deployResponse: r.deploy_response || "",
        createdAt: r.created_at,
      }));

    const snapRows = this.db
      .prepare("SELECT * FROM prd_snapshots WHERE project_id = ? AND epic_id = ? ORDER BY created_at DESC")
      .all(projectId, eid);
    const snapshots = snapRows.length
      ? snapRows.map((s) => ({
          id: s.id,
          label: s.label,
          note: s.note || "",
          createdAt: s.created_at,
          prdBlocks: safeJsonParse(s.prd_blocks_json, []),
          tokens: safeJsonParse(s.tokens_json, defaultTokens()),
          screenCount: Number(s.screen_count || 0),
        }))
      : safeJsonParse(epicRow.snapshots_json, []);

    return {
      id: epicRow.id,
      projectId,
      name: epicRow.name,
      summary: epicRow.summary || "",
      status: epicRow.status || "in_progress",
      goals: safeJsonParse(epicRow.goals_json, []),
      nonGoals: safeJsonParse(epicRow.non_goals_json, []),
      stateMachineMermaid: epicRow.state_machine_mermaid || "",
      prdBlocks,
      screens,
      canvasBoards,
      canvasBlocks,
      edges,
      pins,
      stories,
      apiSpecs,
      testCases,
      bugs,
      releases,
      snapshots,
      createdAt: epicRow.created_at,
      updatedAt: epicRow.updated_at,
    };
  }

  // ---- Projects ----
  listProjectSummaries(workspaceId) {
    const ws = workspaceId || this.defaultWorkspaceId();
    const rows = this.db
      .prepare("SELECT * FROM projects WHERE workspace_id = ? AND deleted_at IS NULL ORDER BY updated_at DESC")
      .all(ws);
    return rows.map((r) => {
      const tokens = safeJsonParse(r.tokens_json, defaultTokens(r.platform));
      const epics = this.db
        .prepare("SELECT id, name, status FROM epics WHERE project_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC")
        .all(r.id);
      const prdCount = this.db.prepare("SELECT COUNT(*) c FROM prd_blocks WHERE project_id = ? AND deleted_at IS NULL").get(r.id).c;
      const approvedPrdCount = this.db
        .prepare("SELECT COUNT(*) c FROM prd_blocks WHERE project_id = ? AND status = 'approved' AND deleted_at IS NULL")
        .get(r.id).c;
      const screenCount = this.db.prepare("SELECT COUNT(*) c FROM screens WHERE project_id = ? AND deleted_at IS NULL").get(r.id).c;
      const staleScreenCount = this.db
        .prepare("SELECT COUNT(*) c FROM screens WHERE project_id = ? AND stale = 1 AND deleted_at IS NULL")
        .get(r.id).c;
      const openPinCount = this.db
        .prepare("SELECT COUNT(*) c FROM annotation_pins WHERE project_id = ? AND resolved = 0")
        .get(r.id).c;
      const storyTotalCount = this.db
        .prepare("SELECT COUNT(*) c FROM work_items WHERE project_id = ? AND item_type IN ('story','task') AND deleted_at IS NULL")
        .get(r.id).c;
      const storyDoneCount = this.db
        .prepare("SELECT COUNT(*) c FROM work_items WHERE project_id = ? AND item_type IN ('story','task') AND status = 'done' AND deleted_at IS NULL")
        .get(r.id).c;
      const openBugCount = this.db
        .prepare("SELECT COUNT(*) c FROM work_items WHERE project_id = ? AND item_type = 'bug' AND status != 'closed' AND deleted_at IS NULL")
        .get(r.id).c;
      const workItemCount = this.db
        .prepare("SELECT COUNT(*) c FROM work_items WHERE project_id = ? AND deleted_at IS NULL")
        .get(r.id).c;
      const testCaseCount = this.db.prepare("SELECT COUNT(*) c FROM test_cases WHERE project_id = ? AND deleted_at IS NULL").get(r.id).c;
      const testPassedCount = this.db
        .prepare("SELECT COUNT(*) c FROM test_cases WHERE project_id = ? AND status = 'passed' AND deleted_at IS NULL")
        .get(r.id).c;
      const driveFileCount = this.db
        .prepare("SELECT COUNT(*) c FROM drive_nodes WHERE project_id = ? AND node_type = 'file' AND deleted_at IS NULL")
        .get(r.id).c;

      return {
        id: r.id,
        workspaceId: r.workspace_id,
        name: r.name,
        tagline: r.tagline || "",
        platform: r.platform || "web-saas",
        status: r.status || "active",
        astmoraProjectId: r.astmora_project_id || "",
        repoPath: r.repo_path || "",
        brandColor: tokens.brandColor || "#20744a",
        brandSecondary: tokens.brandSecondary || "#239956",
        epicCount: epics.length,
        epicNames: epics.map((e) => ({ id: e.id, name: e.name, status: e.status })),
        prdCount,
        approvedPrdCount,
        screenCount,
        staleScreenCount,
        openPinCount,
        storyDoneCount,
        storyTotalCount,
        testCaseCount,
        testPassedCount,
        openBugCount,
        workItemCount,
        driveFileCount,
        updatedAt: r.updated_at,
      };
    });
  }

  getWorkspace(projectId) {
    const pRow = this.db.prepare("SELECT * FROM projects WHERE id = ? AND deleted_at IS NULL").get(projectId);
    if (!pRow) throw httpErr(404, `Project not found: ${projectId}`);
    const project = this._rowToProject(pRow);
    const epicRows = this.db
      .prepare("SELECT * FROM epics WHERE project_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC")
      .all(projectId);
    const epics = epicRows.map((e) => this._assembleEpic(projectId, e));
    return { project, epics };
  }

  createProject(actor, input) {
    const now = nowIso();
    const id = input.id ? sanitizeId(input.id) : newId("proj");
    const name = String(input.name || "").trim();
    if (!name) throw httpErr(400, "Project name is required");
    const platform = input.platform || "web-saas";
    const tokens = defaultTokens(platform, input.brandColor || "#20744a");
    const epicId = "epic-01-mvp";
    const wsId = actor?.workspaceId || this.defaultWorkspaceId();
    this.assertScopedId("projects", id, "workspace_id", wsId);
    const safeRepoPath = input.repoPath ? this._validateRepoPath(actor, input.repoPath, "") : "";

    this.db
      .prepare(
        `INSERT INTO projects (
          id, workspace_id, name, tagline, platform, status, visibility, astmora_project_id, repo_path,
          tokens_json, user_roles_json, active_epic_id, version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,1,NULL,?,?)
        ON CONFLICT(id) DO UPDATE SET
          name=excluded.name, tagline=excluded.tagline, platform=excluded.platform,
          astmora_project_id=excluded.astmora_project_id, repo_path=excluded.repo_path,
          deleted_at=NULL, updated_at=excluded.updated_at`
      )
      .run(
        id,
        wsId,
        name,
        input.tagline || "按项目维度沉淀 Design System，并按迭代 Epic 持续演进 PRD 与活原型",
        platform,
        "active",
        "workspace",
        input.astmoraProjectId || "",
        safeRepoPath,
        JSON.stringify(tokens),
        JSON.stringify(defaultUserRoles()),
        epicId,
        now,
        now
      );

    this.db
      .prepare(
        `INSERT OR IGNORE INTO epics (
          id, project_id, sort_order, name, summary, status, goals_json, non_goals_json,
          state_machine_mermaid, snapshots_json, version, deleted_at, created_at, updated_at
        ) VALUES (?,?,0,?,?,'in_progress',?,?,?,?,1,NULL,?,?)`
      )
      .run(
        epicId,
        id,
        input.initialEpicName || "v1.0 核心主流程 (MVP)",
        `${name} 首个迭代`,
        JSON.stringify(["完成核心主流程 PRD 与活原型评审", "打通前后端接口契约与回归测试"]),
        JSON.stringify(["首期不做非核心边缘配置项"]),
        "stateDiagram-v2\n  [*] --> Draft\n  Draft --> InReview\n  InReview --> Approved\n  Approved --> Released",
        "[]",
        now,
        now
      );

    const htmlCode = buildFallbackLiveHtml(
      `${name} 首页`,
      "/home",
      `${name} 核心业务入口`,
      platform === "web-saas" ? "desktop" : "mobile",
      [
        { id: "s1", type: "banner", title: name, subtitle: input.tagline || "全链路需求与原型工作空间" },
        {
          id: "s2",
          type: "list",
          title: "快速起步指南",
          items: [
            "双击画布空白处，直接新建 Markdown 文档卡",
            "Ctrl+V 智能粘贴截图、Excel 表格、代码或 Mermaid",
            "点击右上角「AI 共创」让智能体扩写需求与原型",
          ],
        },
        { id: "s3", type: "cta", title: "开始核心业务流程" },
      ],
      []
    );
    const htmlBlob = this.blobs.put(Buffer.from(htmlCode, "utf8"), "text/html");
    this.db
      .prepare(
        `INSERT OR IGNORE INTO canvas_boards (
          id, project_id, epic_id, parent_id, node_type, name, icon, description, sort_order, version, deleted_at, created_at, updated_at
        ) VALUES ('board-main', ?, ?, NULL, 'board', '主画布', 'canvas', '默认画布文件', 0, 1, NULL, ?, ?)`
      )
      .run(id, epicId, now, now);

    const screenX = input.skipStarterCanvas ? 80 : 1024;
    const screenY = input.skipStarterCanvas ? 80 : 104;
    this.db
      .prepare(
        `INSERT OR IGNORE INTO screens (
          id, project_id, epic_id, board_id, sort_order, title, route, viewport, template, summary, x, y,
          linked_block_ids_json, stale, stale_reason, html_blob_sha256, image_blob_sha256,
          states_json, custom_sections_json, revisions_json, version, deleted_at, created_at, updated_at
        ) VALUES ('scr-home',?,?,'board-main',0,?,?,?,'live-html',?,?,?,'[]',0,NULL,?,NULL,?,NULL,?,1,NULL,?,?)`
      )
      .run(
        id,
        epicId,
        `${name} 首页`,
        "/home",
        platform === "web-saas" ? "desktop" : "mobile",
        `${name} 核心业务入口`,
        screenX,
        screenY,
        htmlBlob.sha256,
        JSON.stringify(defaultScreenStates()),
        JSON.stringify([{ version: 1, note: "初始化首页原型", at: now }]),
        now,
        now
      );

    if (!input.skipStarterCanvas) {
      const insertBlock = this.db.prepare(
        `INSERT OR IGNORE INTO canvas_blocks (
          id, project_id, epic_id, board_id, block_type, title, x, y, width, height, z_index,
          color, content, data_json, blob_sha256, linked_block_id, sort_order,
          version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,'board-main',?,?,?,?,?,?,?,?,?,?,NULL,NULL,?,1,NULL,?,?)`
      );
      const taglineLine = input.tagline
        ? `${input.tagline}`
        : "统一承载产品需求、业务流程、数据表格、代码片段与可交互 UI 原型。";
      insertBlock.run(
        "BLK-START-FRAME",
        id,
        epicId,
        "frame",
        `01 · ${name} 空间起步`,
        48,
        48,
        920,
        668,
        -10,
        "emerald",
        "",
        "{}",
        0,
        now,
        now
      );
      insertBlock.run(
        "BLK-START-DOC",
        id,
        epicId,
        "doc",
        "项目目标与定位",
        84,
        104,
        406,
        262,
        1,
        "",
        `### ${name}\n${taglineLine}\n\n### 核心里程碑\n- [ ] 梳理核心业务流程与字段模型\n- [ ] 评审首期可交互 UI 原型\n- [ ] 拆解研发任务并进入迭代交付`,
        "{}",
        1,
        now,
        now
      );
      insertBlock.run(
        "BLK-START-FLOW",
        id,
        epicId,
        "mermaid",
        "核心业务流程图",
        530,
        104,
        404,
        262,
        1,
        "",
        `flowchart LR\n  A[用户进入 ${name.replace(/[\[\]()]/g, "").slice(0, 12)}] --> B{核验状态}\n  B -->|正常| C[核心业务处理]\n  B -->|异常| D[兜底引导与提示]\n  C --> E[结果反馈与沉淀]`,
        "{}",
        2,
        now,
        now
      );
      insertBlock.run(
        "BLK-START-TABLE",
        id,
        epicId,
        "table",
        "核心模块与范围表",
        84,
        400,
        850,
        276,
        1,
        "",
        "",
        JSON.stringify({
          columns: ["模块 / 功能", "优先级", "负责角色", "核心验收标准"],
          rows: [
            ["核心主流程", "P0", "产品 / 研发", "端到端链路可走通、数据落库一致"],
            ["异常兜底与权限", "P1", "研发 / QA", "空态/错误态可恢复、越权拦截通过"],
          ],
        }),
        3,
        now,
        now
      );
      this.db
        .prepare(
          `INSERT OR IGNORE INTO flow_edges (id, project_id, epic_id, board_id, source, target, label, condition)
           VALUES ('EDGE-START-HOME', ?, ?, 'board-main', 'BLK-START-FLOW', 'scr-home', '对应首屏', NULL)`
        )
        .run(id, epicId);
    }

    this.upsertSearchIndex("project", id, id, name, input.tagline || "");
    this.emitChange(actor, id, epicId, "project", id, "create", `创建项目「${name}」`);
    return this.getWorkspace(id);
  }

  saveProject(actor, projectId, project, expectedVersion) {
    const cur = this.db.prepare("SELECT * FROM projects WHERE id = ? AND deleted_at IS NULL").get(projectId);
    if (!cur) throw httpErr(404, `Project not found: ${projectId}`);
    if (expectedVersion !== undefined && expectedVersion !== null && Number(cur.version) !== Number(expectedVersion)) {
      throw httpErr(409, `Version conflict: expected ${expectedVersion}, current ${cur.version}`);
    }
    const safeRepoPath =
      project.repoPath !== undefined
        ? this._validateRepoPath(actor, project.repoPath, cur.repo_path || "")
        : cur.repo_path;
    let safeDeployUrl = cur.deploy_webhook_url || "";
    if (project.deployWebhookUrl !== undefined) {
      const nextUrl = String(project.deployWebhookUrl || "").trim();
      if (nextUrl !== safeDeployUrl) {
        if (!actor?.canAdmin) throw httpErr(403, "仅空间管理员可配置发布部署 Webhook 地址");
        if (nextUrl && !/^https?:\/\//i.test(nextUrl)) {
          throw httpErr(400, "部署 Webhook 必须为 http:// 或 https:// 地址");
        }
        safeDeployUrl = nextUrl;
      }
    }
    const now = nowIso();
    const nextVersion = Number(cur.version || 1) + 1;
    this.db
      .prepare(
        `UPDATE projects SET
          name = ?, tagline = ?, platform = ?, status = ?, visibility = ?,
          astmora_project_id = ?, repo_path = ?, tokens_json = ?, user_roles_json = ?,
          feature_flags_json = ?, deploy_webhook_url = ?, active_epic_id = ?, version = ?, updated_at = ?
        WHERE id = ?`
      )
      .run(
        project.name ?? cur.name,
        project.tagline ?? cur.tagline,
        project.platform ?? cur.platform,
        project.status ?? cur.status,
        project.visibility ?? cur.visibility,
        project.astmoraProjectId ?? cur.astmora_project_id,
        safeRepoPath,
        JSON.stringify(project.tokens ?? safeJsonParse(cur.tokens_json, defaultTokens())),
        JSON.stringify(project.userRoles ?? safeJsonParse(cur.user_roles_json, defaultUserRoles())),
        JSON.stringify(project.featureFlags ?? safeJsonParse(cur.feature_flags_json, {})),
        safeDeployUrl,
        project.activeEpicId ?? cur.active_epic_id,
        nextVersion,
        now,
        projectId
      );
    this.upsertSearchIndex("project", projectId, projectId, project.name ?? cur.name, project.tagline ?? cur.tagline);
    this.emitChange(actor, projectId, null, "project", projectId, "update", `更新项目配置「${project.name ?? cur.name}」`);
    return this.getWorkspace(projectId);
  }

  deleteProject(actor, projectId) {
    const now = nowIso();
    this.db.prepare("UPDATE projects SET deleted_at = ?, updated_at = ? WHERE id = ?").run(now, now, projectId);
    this.deleteSearchIndex("project", projectId, projectId);
    this.emitChange(actor, projectId, null, "project", projectId, "delete", `删除项目 ${projectId}`);
  }

  seedDemoIfEmpty(actor) {
    const cnt = this.db.prepare("SELECT COUNT(*) c FROM projects WHERE deleted_at IS NULL").get().c;
    if (cnt > 0) return 0;
    const ws = this.createProject(actor, {
      id: "proj-astmora-demo",
      name: "Astmora 产研示范空间",
      tagline: "全流程 AI 协同产研工作台 · 需求 PRD / 交互活原型 / 多视图工作项 / API 联调 / QA 门禁",
      platform: "web-saas",
      brandColor: "#20744a",
      initialEpicName: "v1.0 核心主流程 (MVP)",
    });
    const pid = ws.project.id;
    const eid = ws.epics[0].id;
    const now = nowIso();
    this.upsertPrdBlock(actor, pid, eid, {
      id: "FEAT-01",
      kind: "feature",
      title: "统一产研协同工作台",
      content:
        "### 背景目标\n打通从需求编写、交互原型评审、研发排期到自动化测试与发布门禁的全链路协同。\n\n### 核心能力\n- 项目级 Design Tokens 实时换肤与 4 态交互原型预览\n- 需求追溯矩阵 (RTM) 自动识别 PRD、画布、工单、用例覆盖缺口\n- [x] 支持 Astmora 账号免登多人实时协作",
      priority: "P0",
      screenIds: ["scr-home"],
      status: "approved",
      checked: true,
    });
    this.upsertPrdBlock(actor, pid, eid, {
      id: "AC-01",
      kind: "acceptance",
      title: "PRD 修改自动标脏下游原型与任务",
      content:
        "**Given** 需求块已关联画布页面与研发任务\n**When** 更新 PRD 内容并保存\n**Then** 对应屏幕与 Story 自动标记待同步 (stale) 并推送实时通知与刷新\n\n- [x] 画布卡片显示待同步角标\n- [ ] 精审弹窗内支持一键标为已同步",
      priority: "P0",
      screenIds: ["scr-home"],
      status: "approved",
      checked: true,
    });
    const mod = this.upsertModule(actor, pid, {
      id: "mod-core",
      name: "核心产研引擎",
      description: "PRD / Canvas / WorkItems / API / QA 一体化核心模块",
      lead: "本地开发者",
      status: "active",
    });
    const cyc = this.upsertCycle(actor, pid, {
      id: "cyc-sprint-1",
      epicId: eid,
      name: "Sprint 1 · 产研闭环落地",
      description: "完成需求、原型、研发与发布门禁全流程闭环",
      status: "active",
      startDate: now.slice(0, 10),
      endDate: new Date(Date.now() + 14 * 86400_000).toISOString().slice(0, 10),
    });
    this.upsertWorkItem(actor, pid, {
      id: "WI-001",
      epicId: eid,
      cycleId: cyc.id,
      moduleId: mod.id,
      itemType: "story",
      title: "完成产研协同工作台与 Skill + CLI 集成",
      description:
        "支持从 Astmora 应用商店一键安装，自动托管运行并提供 **50 个** Skill + CLI 协同命令，打通 Git/CI/运维告警闭环。",
      role: "fullstack",
      priority: "P0",
      status: "in_progress",
      assignee: "本地开发者",
      estimateHours: 8,
      linkedBlockIds: ["FEAT-01"],
      linkedScreenIds: ["scr-home"],
      checklist: ["零依赖单文件 Node 后端", "Astmora 免登 SSO 与实时主题同步", "50 个 Skill + CLI 协同命令"],
    });
    this.upsertIntake(actor, pid, {
      id: "in-001",
      title: "支持将原型画布评审图钉一键转为缺陷工单",
      description: "在原型精审定位图钉上点击转 Bug，自动关联屏幕、坐标与责任人。",
      source: "human",
      status: "pending",
      priority: "P1",
      linkedScreenId: "scr-home",
      reporter: "产品经理",
    });
    return 1;
  }

  // ---- Epics ----
  createEpic(actor, projectId, input) {
    const now = nowIso();
    const id = input.id ? sanitizeId(input.id) : newId("epic");
    const name = String(input.name || "").trim();
    if (!name) throw httpErr(400, "Epic name is required");
    const maxOrder =
      this.db.prepare("SELECT COALESCE(MAX(sort_order), -1) m FROM epics WHERE project_id = ?").get(projectId).m ?? -1;
    this.db
      .prepare(
        `INSERT INTO epics (
          id, project_id, sort_order, name, summary, status, goals_json, non_goals_json,
          state_machine_mermaid, snapshots_json, version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,?,?,'in_progress','[]','[]','','[]',1,NULL,?,?)
        ON CONFLICT(project_id, id) DO UPDATE SET name=excluded.name, summary=excluded.summary, deleted_at=NULL, updated_at=excluded.updated_at`
      )
      .run(id, projectId, maxOrder + 1, name, input.summary || "", now, now);
    this.db.prepare("UPDATE projects SET active_epic_id = ?, updated_at = ? WHERE id = ?").run(id, now, projectId);
    this.emitChange(actor, projectId, id, "epic", id, "create", `新建迭代「${name}」`);
    return this.getWorkspace(projectId);
  }

  saveEpic(actor, projectId, epic) {
    const now = nowIso();
    const eid = sanitizeId(epic.id);
    const exists = this.db.prepare("SELECT 1 FROM epics WHERE project_id = ? AND id = ?").get(projectId, eid);
    if (!exists) {
      this.db
        .prepare(
          `INSERT INTO epics (id, project_id, sort_order, name, summary, status, goals_json, non_goals_json, state_machine_mermaid, snapshots_json, version, created_at, updated_at)
           VALUES (?,?,0,?,?,?,?,?,?,?,1,?,?)`
        )
        .run(
          eid,
          projectId,
          epic.name || eid,
          epic.summary || "",
          epic.status || "in_progress",
          JSON.stringify(epic.goals || []),
          JSON.stringify(epic.nonGoals || []),
          epic.stateMachineMermaid || "",
          JSON.stringify(epic.snapshots || []),
          now,
          now
        );
    } else {
      this.db
        .prepare(
          `UPDATE epics SET name=?, summary=?, status=?, goals_json=?, non_goals_json=?, state_machine_mermaid=?, version=version+1, deleted_at=NULL, updated_at=? WHERE project_id=? AND id=?`
        )
        .run(
          epic.name || eid,
          epic.summary || "",
          epic.status || "in_progress",
          JSON.stringify(epic.goals || []),
          JSON.stringify(epic.nonGoals || []),
          epic.stateMachineMermaid || "",
          now,
          projectId,
          eid
        );
    }

    if (Array.isArray(epic.prdBlocks)) {
      const keep = new Set();
      epic.prdBlocks.forEach((b, idx) => {
        if (!b?.id) return;
        keep.add(b.id);
        this.upsertPrdBlock(actor, projectId, eid, { ...b, sortOrder: idx }, { silent: true });
      });
      const existing = this.db
        .prepare("SELECT id FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL")
        .all(projectId, eid);
      for (const row of existing) {
        if (!keep.has(row.id)) {
          this.db
            .prepare("UPDATE prd_blocks SET deleted_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?")
            .run(now, projectId, eid, row.id);
        }
      }
    }

    if (Array.isArray(epic.screens)) {
      const keep = new Set();
      epic.screens.forEach((s, idx) => {
        if (!s?.id) return;
        keep.add(s.id);
        this.upsertScreen(actor, projectId, eid, { ...s, sortOrder: idx }, null, { silent: true });
      });
      const existing = this.db
        .prepare("SELECT id FROM screens WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL")
        .all(projectId, eid);
      for (const row of existing) {
        if (!keep.has(row.id)) {
          this.db
            .prepare("UPDATE screens SET deleted_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?")
            .run(now, projectId, eid, row.id);
        }
      }
    }

    if (Array.isArray(epic.edges)) {
      this.db.prepare("DELETE FROM flow_edges WHERE project_id = ? AND epic_id = ?").run(projectId, eid);
      for (const e of epic.edges) {
        this.upsertEdge(actor, projectId, eid, e, { silent: true });
      }
    }

    if (Array.isArray(epic.pins)) {
      for (const pin of epic.pins) {
        this.upsertPin(actor, projectId, eid, pin, { silent: true });
      }
    }

    if (Array.isArray(epic.apiSpecs)) {
      for (const sp of epic.apiSpecs) {
        this.upsertApiSpec(actor, projectId, eid, sp, { silent: true });
      }
    }

    if (Array.isArray(epic.stories)) {
      for (const st of epic.stories) {
        this.upsertWorkItem(
          actor,
          projectId,
          {
            id: st.id,
            epicId: eid,
            itemType: "story",
            title: st.title,
            role: st.role,
            priority: st.priority,
            assignee: st.assignee,
            estimateHours: st.estimateHours,
            branchName: st.branchName,
            linkedBlockIds: st.linkedBlockIds,
            linkedScreenIds: st.linkedScreenIds,
            status: st.status,
            stale: st.stale,
            staleReason: st.staleReason,
            checklist: st.checklist,
          },
          { silent: true }
        );
      }
    }

    if (Array.isArray(epic.bugs)) {
      for (const bg of epic.bugs) {
        this.upsertWorkItem(
          actor,
          projectId,
          {
            id: bg.id,
            epicId: eid,
            itemType: "bug",
            title: bg.title,
            severity: bg.severity,
            status: bg.status,
            linkedBlockIds: bg.linkedBlockId ? [bg.linkedBlockId] : [],
            linkedScreenIds: bg.linkedScreenId ? [bg.linkedScreenId] : [],
            linkedStoryId: bg.linkedStoryId,
            linkedPinId: bg.linkedPinId,
            reporter: bg.reporter,
            assignee: bg.assignee,
            reproSteps: bg.reproSteps,
            resolutionNote: bg.resolutionNote,
          },
          { silent: true }
        );
      }
    }

    if (Array.isArray(epic.testCases)) {
      for (const tc of epic.testCases) {
        this.upsertTestCase(actor, projectId, { ...tc, epicId: eid }, { silent: true });
      }
    }

    if (Array.isArray(epic.releases)) {
      for (const rel of epic.releases) {
        this.db
          .prepare(
            `INSERT INTO releases (id, project_id, epic_id, version_tag, title, status, notes, gate_metrics_json, created_at)
             VALUES (?,?,?,?,?,?,?,?,?)
             ON CONFLICT(project_id, id) DO UPDATE SET
               version_tag=excluded.version_tag, title=excluded.title, status=excluded.status,
               notes=excluded.notes, gate_metrics_json=excluded.gate_metrics_json`
          )
          .run(
            rel.id || newId("rel"),
            projectId,
            eid,
            rel.version || "v1.0.0",
            rel.title || "发布单",
            rel.status || "testing",
            rel.notes || "",
            JSON.stringify(rel.gateMetrics || computeGateMetrics(epic.prdBlocks, [], epic.testCases)),
            rel.createdAt || now
          );
      }
    }

    this.db.prepare("UPDATE projects SET updated_at = ? WHERE id = ?").run(now, projectId);
    this.emitChange(actor, projectId, eid, "epic", eid, "update", `保存迭代「${epic.name || eid}」`);
    return this.getWorkspace(projectId);
  }

  deleteEpic(actor, projectId, epicId) {
    const now = nowIso();
    this.db
      .prepare("UPDATE epics SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?")
      .run(now, now, projectId, epicId);
    const next = this.db
      .prepare("SELECT id FROM epics WHERE project_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC LIMIT 1")
      .get(projectId);
    if (next) {
      this.db.prepare("UPDATE projects SET active_epic_id = ?, updated_at = ? WHERE id = ?").run(next.id, now, projectId);
    }
    this.emitChange(actor, projectId, epicId, "epic", epicId, "delete", `删除迭代 ${epicId}`);
    return this.getWorkspace(projectId);
  }

  auditEpic(actor, projectId, epicId) {
    const ws = this.getWorkspace(projectId);
    const epic = ws.epics.find((e) => e.id === epicId);
    if (!epic) throw httpErr(404, `Epic not found: ${epicId}`);
    const lint = lintPrdBlocks(epic.prdBlocks, epic.screens, ws.project?.platform || "");
    const now = nowIso();
    for (const b of lint.updatedBlocks) {
      this.db
        .prepare("UPDATE prd_blocks SET audit_note_json = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?")
        .run(b.auditNote ? JSON.stringify(b.auditNote) : null, now, projectId, epicId, b.id);
    }
    this.emitChange(actor, projectId, epicId, "prd_block", epicId, "audit", lint.summary);
    return {
      issueCount: lint.issueCount,
      summary: lint.summary,
      workspace: this.getWorkspace(projectId),
    };
  }

  // ---- PRD Blocks & Snapshots ----
  upsertPrdBlock(actor, projectId, epicId, block, opts = {}) {
    const now = nowIso();
    const id = block.id ? String(block.id).trim() : newId("PRD");
    const existing = this.db
      .prepare("SELECT * FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND id = ?")
      .get(projectId, epicId, id);
    const before = existing ? this._rowToPrdBlock(existing) : null;
    const version = existing ? Number(existing.version || 1) + 1 : 1;
    let sortOrder = block.sortOrder ?? existing?.sort_order;
    if (sortOrder === undefined || sortOrder === null) {
      const maxRow = this.db
        .prepare("SELECT COALESCE(MAX(sort_order), -1) m FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL")
        .get(projectId, epicId);
      sortOrder = Number(maxRow?.m ?? -1) + 1;
    }

    this.db
      .prepare(
        `INSERT INTO prd_blocks (
          id, project_id, epic_id, sort_order, kind, title, content, priority,
          screen_ids_json, status, checked, audit_note_json, review_note, approved_by, approved_at,
          version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,NULL,?,?)
        ON CONFLICT(project_id, epic_id, id) DO UPDATE SET
          sort_order=excluded.sort_order, kind=excluded.kind, title=excluded.title,
          content=excluded.content, priority=excluded.priority, screen_ids_json=excluded.screen_ids_json,
          status=excluded.status, checked=excluded.checked, audit_note_json=excluded.audit_note_json,
          review_note=excluded.review_note, approved_by=excluded.approved_by, approved_at=excluded.approved_at,
          version=excluded.version, deleted_at=NULL, updated_at=excluded.updated_at`
      )
      .run(
        id,
        projectId,
        epicId,
        sortOrder,
        block.kind || existing?.kind || "feature",
        block.title ?? existing?.title ?? id,
        block.content ?? existing?.content ?? "",
        block.priority || existing?.priority || "P0",
        JSON.stringify(block.screenIds ?? safeJsonParse(existing?.screen_ids_json, [])),
        block.status || existing?.status || "draft",
        block.checked ? 1 : 0,
        block.auditNote ? JSON.stringify(block.auditNote) : existing?.audit_note_json ?? null,
        block.reviewNote ?? existing?.review_note ?? null,
        block.approvedBy ?? existing?.approved_by ?? null,
        block.approvedAt ?? existing?.approved_at ?? null,
        version,
        existing?.created_at || now,
        now
      );

    // Propagate stale to linked screens & work items when content changes
    if (existing && (block.content !== existing.content || block.title !== existing.title)) {
      const reason = `上游 PRD [${id}] 已变更`;
      let staleScreens = 0;
      let staleItems = 0;
      const screenIds = new Set(block.screenIds ?? safeJsonParse(existing.screen_ids_json, []));
      for (const sRow of this.db
        .prepare("SELECT id, linked_block_ids_json FROM screens WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL")
        .all(projectId, epicId)) {
        const linked = safeJsonParse(sRow.linked_block_ids_json, []);
        if (screenIds.has(sRow.id) || linked.includes(id)) {
          this.db
            .prepare("UPDATE screens SET stale = 1, stale_reason = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?")
            .run(reason, now, projectId, epicId, sRow.id);
          staleScreens++;
        }
      }
      for (const wRow of this.db
        .prepare("SELECT id, assignee, linked_block_ids_json FROM work_items WHERE project_id = ? AND deleted_at IS NULL")
        .all(projectId)) {
        const linked = safeJsonParse(wRow.linked_block_ids_json, []);
        if (linked.includes(id)) {
          this.db
            .prepare("UPDATE work_items SET stale = 1, stale_reason = ?, updated_at = ? WHERE project_id = ? AND id = ?")
            .run(reason, now, projectId, wRow.id);
          staleItems++;
        }
      }
      if (!opts.silent && (staleScreens > 0 || staleItems > 0)) {
        this.createNotification({
          workspaceId: actor?.workspaceId,
          projectId,
          recipientId: "all",
          title: `PRD [${id}] 变更触发下游待同步`,
          body: `${actor?.actorName || "成员"} 更新了「${block.title ?? existing.title}」，影响 ${staleScreens} 个画布屏与 ${staleItems} 项工作项`,
          entityType: "prd_block",
          entityId: id,
        });
      }
    }

    // Keep screen.linked_block_ids_json bidirectionally synced when screenIds are provided (without marking stale)
    if (Array.isArray(block.screenIds)) {
      const nextScreenSet = new Set(block.screenIds.map((s) => String(s).trim()).filter(Boolean));
      const prevScreenSet = new Set(safeJsonParse(existing?.screen_ids_json, []).map((s) => String(s)));
      for (const sRow of this.db
        .prepare("SELECT id, linked_block_ids_json FROM screens WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL")
        .all(projectId, epicId)) {
        const linked = safeJsonParse(sRow.linked_block_ids_json, []).map((x) => String(x));
        const hasBlock = linked.includes(id);
        let updatedLinked = null;
        if (nextScreenSet.has(sRow.id) && !hasBlock) {
          updatedLinked = [...linked, id];
        } else if (!nextScreenSet.has(sRow.id) && prevScreenSet.has(sRow.id) && hasBlock) {
          updatedLinked = linked.filter((x) => x !== id);
        }
        if (updatedLinked) {
          this.db
            .prepare("UPDATE screens SET linked_block_ids_json = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?")
            .run(JSON.stringify(updatedLinked), now, projectId, epicId, sRow.id);
        }
      }
    }

    const saved = this._rowToPrdBlock(
      this.db.prepare("SELECT * FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, id)
    );
    this.upsertSearchIndex("prd_block", id, projectId, saved.title, saved.content);
    if (!opts.silent) {
      this.emitChange(actor, projectId, epicId, "prd_block", id, existing ? "update" : "create", `更新 PRD [${id}] ${saved.title}`, before, saved);
    }
    return saved;
  }

  transitionPrdStatus(actor, projectId, epicId, blockId, status, reviewNote) {
    const existing = this.db
      .prepare("SELECT * FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND id = ? AND deleted_at IS NULL")
      .get(projectId, epicId, blockId);
    if (!existing) throw httpErr(404, `PRD block not found: ${blockId}`);
    const before = this._rowToPrdBlock(existing);
    const now = nowIso();
    const approvedBy = status === "approved" ? actor?.actorName || "本地开发者" : existing.approved_by;
    const approvedAt = status === "approved" ? now : existing.approved_at;
    this.db
      .prepare(
        "UPDATE prd_blocks SET status=?, review_note=?, approved_by=?, approved_at=?, version=version+1, updated_at=? WHERE project_id=? AND epic_id=? AND id=?"
      )
      .run(status, reviewNote ?? existing.review_note, approvedBy, approvedAt, now, projectId, epicId, blockId);
    const saved = this._rowToPrdBlock(
      this.db.prepare("SELECT * FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, blockId)
    );
    if (status === "in_review" || status === "approved") {
      this.createNotification({
        workspaceId: actor?.workspaceId,
        projectId,
        recipientId: "all",
        title: status === "approved" ? `PRD [${blockId}] 已审批定稿` : `PRD [${blockId}] 提交评审`,
        body: `${actor?.actorName || "成员"} 将「${saved.title}」状态流转为 ${status}${reviewNote ? `：${reviewNote}` : ""}`,
        entityType: "prd_block",
        entityId: blockId,
      });
    }
    this.emitChange(actor, projectId, epicId, "prd_block", blockId, "status", `PRD [${blockId}] 状态变更 -> ${status}`, before, saved);
    return saved;
  }

  deletePrdBlock(actor, projectId, epicId, blockId) {
    const now = nowIso();
    this.db
      .prepare("UPDATE prd_blocks SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?")
      .run(now, now, projectId, epicId, blockId);
    this.deleteSearchIndex("prd_block", blockId, projectId);
    this.emitChange(actor, projectId, epicId, "prd_block", blockId, "delete", `删除 PRD [${blockId}]`);
  }

  createSnapshot(actor, projectId, epicId, label, note) {
    const ws = this.getWorkspace(projectId);
    const epic = ws.epics.find((e) => e.id === epicId);
    if (!epic) throw httpErr(404, `Epic not found: ${epicId}`);
    const id = newId("snap");
    const now = nowIso();
    this.db
      .prepare(
        "INSERT INTO prd_snapshots (id, project_id, epic_id, label, note, prd_blocks_json, tokens_json, screen_count, created_at) VALUES (?,?,?,?,?,?,?,?,?)"
      )
      .run(
        id,
        projectId,
        epicId,
        label || `基线 ${now.slice(0, 10)}`,
        note || "",
        JSON.stringify(epic.prdBlocks),
        JSON.stringify(ws.project.tokens),
        epic.screens.length,
        now
      );
    const snap = {
      id,
      label: label || `基线 ${now.slice(0, 10)}`,
      note: note || "",
      createdAt: now,
      prdBlocks: epic.prdBlocks,
      tokens: ws.project.tokens,
      screenCount: epic.screens.length,
    };
    this.emitChange(actor, projectId, epicId, "snapshot", id, "create", `创建基线快照「${snap.label}」`);
    return snap;
  }

  // ---- Screens, Edges, Pins, Legacy API Specs ----
  upsertScreen(actor, projectId, epicId, screen, revisionNote = null, opts = {}) {
    const now = nowIso();
    const id = screen.id ? sanitizeId(screen.id) : newId("scr");
    const existing = this.db
      .prepare("SELECT * FROM screens WHERE project_id = ? AND epic_id = ? AND id = ?")
      .get(projectId, epicId, id);
    const before = existing ? this._rowToScreen(existing) : null;

    let htmlSha = screen.htmlBlobSha256 ?? existing?.html_blob_sha256 ?? null;
    if (typeof screen.htmlCode === "string" && screen.htmlCode.length > 0) {
      htmlSha = this.blobs.put(Buffer.from(screen.htmlCode, "utf8"), "text/html").sha256;
    }
    let imgSha = screen.imageBlobSha256 ?? existing?.image_blob_sha256 ?? null;
    if (typeof screen.imageDataUrl === "string" && screen.imageDataUrl.startsWith("data:")) {
      const parsed = parseDataUrl(screen.imageDataUrl);
      if (parsed) imgSha = this.blobs.put(parsed.buf, parsed.mime).sha256;
    }

    const version = existing ? Number(existing.version || 1) + 1 : 1;
    const normalizedTemplate =
      screen.template === "upload-image"
        ? "uploaded-image"
        : screen.template || existing?.template || "live-html";
    const revisions = Array.isArray(screen.revisions)
      ? [...screen.revisions]
      : safeJsonParse(existing?.revisions_json, []);
    const htmlChanged = Boolean(htmlSha && htmlSha !== existing?.html_blob_sha256);
    if (revisionNote || htmlChanged) {
      revisions.push({
        version,
        note: revisionNote || (existing ? "更新原型代码" : "创建初始原型"),
        at: now,
        htmlBlobSha256: htmlSha || null,
      });
      if (revisions.length > 30) revisions.splice(0, revisions.length - 30);
    }
    const stale = typeof screen.stale === "boolean" ? (screen.stale ? 1 : 0) : 0;

    const boardId = String(screen.boardId ?? existing?.board_id ?? "").trim() || "board-main";

    this.db
      .prepare(
        `INSERT INTO screens (
          id, project_id, epic_id, board_id, sort_order, title, route, viewport, template, summary, x, y,
          linked_block_ids_json, stale, stale_reason, html_blob_sha256, image_blob_sha256,
          states_json, custom_sections_json, revisions_json, version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,NULL,?,?)
        ON CONFLICT(project_id, epic_id, id) DO UPDATE SET
          board_id=excluded.board_id,
          sort_order=excluded.sort_order, title=excluded.title, route=excluded.route,
          viewport=excluded.viewport, template=excluded.template, summary=excluded.summary,
          x=excluded.x, y=excluded.y, linked_block_ids_json=excluded.linked_block_ids_json,
          stale=excluded.stale, stale_reason=excluded.stale_reason,
          html_blob_sha256=excluded.html_blob_sha256, image_blob_sha256=excluded.image_blob_sha256,
          states_json=excluded.states_json, custom_sections_json=excluded.custom_sections_json,
          revisions_json=excluded.revisions_json, version=excluded.version, deleted_at=NULL, updated_at=excluded.updated_at`
      )
      .run(
        id,
        projectId,
        epicId,
        boardId,
        screen.sortOrder ?? existing?.sort_order ?? 0,
        screen.title ?? existing?.title ?? id,
        screen.route ?? existing?.route ?? `/${id}`,
        screen.viewport || existing?.viewport || "mobile",
        normalizedTemplate,
        screen.summary ?? existing?.summary ?? "",
        Number(screen.x ?? existing?.x ?? 80),
        Number(screen.y ?? existing?.y ?? 80),
        JSON.stringify(screen.linkedBlockIds ?? safeJsonParse(existing?.linked_block_ids_json, [])),
        stale,
        stale ? screen.staleReason ?? existing?.stale_reason ?? null : null,
        htmlSha,
        imgSha,
        JSON.stringify(screen.states ?? safeJsonParse(existing?.states_json, defaultScreenStates())),
        screen.customSections !== undefined
          ? JSON.stringify(screen.customSections)
          : existing?.custom_sections_json ?? null,
        JSON.stringify(revisions),
        version,
        existing?.created_at || now,
        now
      );

    // Keep prd_blocks.screen_ids_json bidirectionally synced when linkedBlockIds are provided
    if (Array.isArray(screen.linkedBlockIds)) {
      const nextBlockSet = new Set(screen.linkedBlockIds.map((b) => String(b).trim()).filter(Boolean));
      const prevBlockSet = new Set(safeJsonParse(existing?.linked_block_ids_json, []).map((b) => String(b)));
      for (const bRow of this.db
        .prepare("SELECT id, screen_ids_json FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL")
        .all(projectId, epicId)) {
        const screenIds = safeJsonParse(bRow.screen_ids_json, []).map((x) => String(x));
        const hasScreen = screenIds.includes(id);
        let updatedScreenIds = null;
        if (nextBlockSet.has(bRow.id) && !hasScreen) {
          updatedScreenIds = [...screenIds, id];
        } else if (!nextBlockSet.has(bRow.id) && prevBlockSet.has(bRow.id) && hasScreen) {
          updatedScreenIds = screenIds.filter((x) => x !== id);
        }
        if (updatedScreenIds) {
          this.db
            .prepare("UPDATE prd_blocks SET screen_ids_json = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?")
            .run(JSON.stringify(updatedScreenIds), now, projectId, epicId, bRow.id);
        }
      }
    }

    const saved = this._rowToScreen(
      this.db.prepare("SELECT * FROM screens WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, id)
    );
    this.upsertSearchIndex("screen", id, projectId, saved.title, `${saved.route} ${saved.summary}`);
    if (!opts.silent) {
      this.emitChange(actor, projectId, epicId, "screen", id, existing ? "update" : "create", `更新画布屏幕「${saved.title}」`, before, saved);
    }
    return saved;
  }

  rollbackScreen(actor, projectId, epicId, screenId, targetVersion) {
    const existing = this.db
      .prepare("SELECT * FROM screens WHERE project_id = ? AND epic_id = ? AND id = ? AND deleted_at IS NULL")
      .get(projectId, epicId, screenId);
    if (!existing) throw httpErr(404, `Screen not found: ${screenId}`);
    const cur = this._rowToScreen(existing);
    const rev = (cur.revisions || []).find((r) => Number(r.version) === Number(targetVersion));
    if (!rev) throw httpErr(404, `Revision v${targetVersion} not found on screen ${screenId}`);
    if (!rev.htmlBlobSha256) throw httpErr(400, `Revision v${targetVersion} 没有可恢复的 HTML 快照`);
    const html = this.blobs.getUtf8(rev.htmlBlobSha256);
    if (!html) throw httpErr(404, `Revision v${targetVersion} 快照内容缺失`);
    return this.upsertScreen(
      actor,
      projectId,
      epicId,
      { ...cur, htmlCode: html, htmlBlobSha256: rev.htmlBlobSha256, stale: false, staleReason: null },
      `回滚至 v${targetVersion}`
    );
  }

  reorderPrdBlocks(actor, projectId, epicId, orderedIds) {
    if (!Array.isArray(orderedIds)) throw httpErr(400, "orderedIds must be an array");
    const now = nowIso();
    const stmt = this.db.prepare(
      "UPDATE prd_blocks SET sort_order = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?"
    );
    orderedIds.forEach((rawId, idx) => {
      const id = typeof rawId === "string" ? rawId : rawId?.id;
      if (!id) return;
      stmt.run(idx, now, projectId, epicId, String(id));
    });
    this.emitChange(actor, projectId, epicId, "prd_block", epicId, "reorder", `调整 ${orderedIds.length} 个 PRD 规格块顺序`);
    return this.db
      .prepare("SELECT * FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC")
      .all(projectId, epicId)
      .map((r) => this._rowToPrdBlock(r));
  }

  getEpicTraceability(projectId, epicId) {
    const ws = this.getWorkspace(projectId);
    const epic = ws.epics.find((e) => e.id === epicId);
    if (!epic) throw httpErr(404, `Epic not found: ${epicId}`);
    const workItems = this.listWorkItems(projectId).filter((w) => w.itemType !== "sub_item");
    const apiRequests = typeof this.listApiRequests === "function" ? this.listApiRequests(projectId) : [];
    const testCases = this.listTestCases(projectId, epicId);
    const openPinsByScreen = new Map();
    for (const p of epic.pins) {
      if (!p.resolved) openPinsByScreen.set(p.screenId, (openPinsByScreen.get(p.screenId) || 0) + 1);
    }

    const linkedScreenIdSet = new Set();
    const linkedWorkItemIdSet = new Set();

    const rows = epic.prdBlocks.map((b) => {
      const screens = epic.screens
        .filter((s) => (b.screenIds || []).includes(s.id) || (s.linkedBlockIds || []).includes(b.id))
        .map((s) => {
          linkedScreenIdSet.add(s.id);
          return {
            id: s.id,
            title: s.title,
            route: s.route,
            viewport: s.viewport,
            stale: Boolean(s.stale),
            openPins: openPinsByScreen.get(s.id) || 0,
          };
        });
      const items = workItems
        .filter((w) => (w.linkedBlockIds || []).includes(b.id))
        .map((w) => {
          linkedWorkItemIdSet.add(w.id);
          return {
            id: w.id,
            itemType: w.itemType,
            title: w.title,
            status: w.status,
            priority: w.priority,
            assignee: w.assignee,
            stale: Boolean(w.stale),
          };
        });
      const apis = apiRequests
        .filter((r) => r.linkedBlockId === b.id)
        .map((r) => ({ id: r.id, method: r.method, name: r.name, url: r.url, status: r.status }));
      const tests = testCases
        .filter((tc) => tc.linkedBlockId === b.id)
        .map((tc) => ({ id: tc.id, title: tc.title, status: tc.status, priority: tc.priority }));

      const gaps = [];
      if (b.status !== "approved") gaps.push("unapproved_prd");
      if (screens.length === 0) gaps.push("no_screen");
      if (screens.some((s) => s.stale)) gaps.push("stale_screen");
      if (items.length === 0) gaps.push("no_work_item");
      if (tests.length === 0) gaps.push("no_test_case");

      return {
        blockId: b.id,
        kind: b.kind,
        title: b.title,
        priority: b.priority,
        status: b.status,
        screens,
        workItems: items,
        apiRequests: apis,
        testCases: tests,
        gaps,
      };
    });

    const total = rows.length;
    const summary = {
      totalBlocks: total,
      approvedBlocks: rows.filter((r) => r.status === "approved").length,
      withScreens: rows.filter((r) => r.screens.length > 0).length,
      withWorkItems: rows.filter((r) => r.workItems.length > 0).length,
      withApis: rows.filter((r) => r.apiRequests.length > 0).length,
      withTests: rows.filter((r) => r.testCases.length > 0).length,
      fullyCovered: rows.filter((r) => r.screens.length > 0 && r.workItems.length > 0 && r.testCases.length > 0).length,
      staleCount: rows.filter((r) => r.screens.some((s) => s.stale) || r.workItems.some((w) => w.stale)).length,
      orphanScreens: epic.screens.filter((s) => !linkedScreenIdSet.has(s.id)).map((s) => ({ id: s.id, title: s.title, route: s.route })),
      orphanWorkItems: workItems
        .filter((w) => w.epicId === epicId && !linkedWorkItemIdSet.has(w.id))
        .slice(0, 20)
        .map((w) => ({ id: w.id, title: w.title, status: w.status, itemType: w.itemType })),
    };

    return { projectId, epicId, epicName: epic.name, summary, rows };
  }

  deleteScreen(actor, projectId, epicId, screenId) {
    const now = nowIso();
    this.db
      .prepare("UPDATE screens SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?")
      .run(now, now, projectId, epicId, screenId);
    this.deleteSearchIndex("screen", screenId, projectId);
    this.emitChange(actor, projectId, epicId, "screen", screenId, "delete", `删除屏幕 ${screenId}`);
  }

  updateScreenPositions(actor, projectId, epicId, positions = []) {
    if (!Array.isArray(positions)) throw httpErr(400, "positions must be an array");
    const now = nowIso();
    const stmt = this.db.prepare(
      "UPDATE screens SET x = ?, y = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ? AND deleted_at IS NULL"
    );
    let updated = 0;
    for (const item of positions) {
      const id = String(item?.id || "").trim();
      const x = Number(item?.x);
      const y = Number(item?.y);
      if (!id || !Number.isFinite(x) || !Number.isFinite(y)) continue;
      const res = stmt.run(Math.round(x), Math.round(y), now, projectId, epicId, id);
      if (res.changes > 0) updated += 1;
    }
    this.emitChange(actor, projectId, epicId, "screen", epicId, "layout", `整理 ${updated} 个画布节点位置`);
    return { updated };
  }

  upsertEdge(actor, projectId, epicId, edge, opts = {}) {
    const id = edge.id || `edge-${edge.source}-${edge.target}`;
    const existing = this.db
      .prepare("SELECT * FROM flow_edges WHERE project_id = ? AND epic_id = ? AND id = ?")
      .get(projectId, epicId, id);
    const before = existing ? this._rowToEdge(existing) : null;
    const boardId = String(edge.boardId ?? existing?.board_id ?? "").trim() || "board-main";
    this.db
      .prepare(
        `INSERT INTO flow_edges (id, project_id, epic_id, board_id, source, target, label, condition)
         VALUES (?,?,?,?,?,?,?,?)
         ON CONFLICT(project_id, epic_id, id) DO UPDATE SET
           board_id=excluded.board_id, source=excluded.source, target=excluded.target, label=excluded.label, condition=excluded.condition`
      )
      .run(id, projectId, epicId, boardId, edge.source, edge.target, edge.label || "", edge.condition || null);
    const saved = { id, projectId, epicId, boardId, source: edge.source, target: edge.target, label: edge.label || "", condition: edge.condition || null };
    if (!opts.silent) {
      this.emitChange(actor, projectId, epicId, "edge", id, existing ? "update" : "create", `连线 ${edge.source} -> ${edge.target}`, before, saved);
    }
    return saved;
  }

  deleteEdge(actor, projectId, epicId, edgeId) {
    const existing = this.db
      .prepare("SELECT * FROM flow_edges WHERE project_id = ? AND epic_id = ? AND id = ?")
      .get(projectId, epicId, edgeId);
    if (!existing) throw httpErr(404, `Edge not found: ${edgeId}`);
    const before = this._rowToEdge(existing);
    this.db
      .prepare("DELETE FROM flow_edges WHERE project_id = ? AND epic_id = ? AND id = ?")
      .run(projectId, epicId, edgeId);
    this.emitChange(actor, projectId, epicId, "edge", edgeId, "delete", `删除连线 ${before.source} -> ${before.target}`, before, null);
    return { ok: true, id: edgeId };
  }

  // ---- Multi-File Canvas Boards & Folders ----
  listCanvasBoards(projectId, epicId) {
    let rows = this.db
      .prepare(
        "SELECT * FROM canvas_boards WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC"
      )
      .all(projectId, epicId);
    const hasBoard = rows.some((r) => r.node_type !== "folder");
    if (!hasBoard) {
      const now = nowIso();
      this.db
        .prepare(
          `INSERT OR IGNORE INTO canvas_boards (
            id, project_id, epic_id, parent_id, node_type, name, icon, description, sort_order, version, deleted_at, created_at, updated_at
          ) VALUES ('board-main', ?, ?, NULL, 'board', '主画布', 'canvas', '默认画布文件', 0, 1, NULL, ?, ?)`
        )
        .run(projectId, epicId, now, now);
      rows = this.db
        .prepare(
          "SELECT * FROM canvas_boards WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC"
        )
        .all(projectId, epicId);
    }
    return rows.map((r) => this._rowToCanvasBoard(r));
  }

  upsertCanvasBoard(actor, projectId, epicId, board, opts = {}) {
    const now = nowIso();
    const nodeType = board.nodeType === "folder" || board.node_type === "folder" ? "folder" : "board";
    const id = board.id ? sanitizeId(board.id) : newId(nodeType === "folder" ? "fld" : "brd");
    const existing = this.db
      .prepare("SELECT * FROM canvas_boards WHERE project_id = ? AND epic_id = ? AND id = ?")
      .get(projectId, epicId, id);
    const before = existing ? this._rowToCanvasBoard(existing) : null;

    const parentIdRaw = board.parentId !== undefined ? board.parentId : board.parent_id !== undefined ? board.parent_id : existing?.parent_id ?? null;
    const parentId = parentIdRaw && parentIdRaw !== id ? String(parentIdRaw).trim() : null;
    const name = String(board.name !== undefined ? board.name : existing?.name || (nodeType === "folder" ? "新建文件夹" : "未命名画布")).trim() || "未命名画布";
    const icon = String(board.icon !== undefined ? board.icon : existing?.icon || (nodeType === "folder" ? "folder" : "canvas")).trim();
    const description = String(board.description !== undefined ? board.description : existing?.description || "");
    const sortOrder = Number.isFinite(Number(board.sortOrder ?? board.sort_order))
      ? Number(board.sortOrder ?? board.sort_order)
      : Number(existing?.sort_order ?? 0);
    const version = existing ? Number(existing.version || 1) + 1 : 1;

    this.db
      .prepare(
        `INSERT INTO canvas_boards (
          id, project_id, epic_id, parent_id, node_type, name, icon, description,
          sort_order, version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,NULL,?,?)
        ON CONFLICT(project_id, epic_id, id) DO UPDATE SET
          parent_id=excluded.parent_id, node_type=excluded.node_type, name=excluded.name,
          icon=excluded.icon, description=excluded.description, sort_order=excluded.sort_order,
          version=excluded.version, deleted_at=NULL, updated_at=excluded.updated_at`
      )
      .run(id, projectId, epicId, parentId, nodeType, name, icon, description, sortOrder, version, existing?.created_at || now, now);

    const saved = this._rowToCanvasBoard(
      this.db.prepare("SELECT * FROM canvas_boards WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, id)
    );
    if (!opts.silent) {
      this.emitChange(
        actor,
        projectId,
        epicId,
        "canvas_board",
        id,
        existing ? "update" : "create",
        `${existing ? "更新" : "新建"}${nodeType === "folder" ? "画布文件夹" : "画布文件"}「${name}」`,
        before,
        saved
      );
    }
    return saved;
  }

  deleteCanvasBoard(actor, projectId, epicId, boardId) {
    const existing = this.db
      .prepare("SELECT * FROM canvas_boards WHERE project_id = ? AND epic_id = ? AND id = ? AND deleted_at IS NULL")
      .get(projectId, epicId, boardId);
    if (!existing) throw httpErr(404, `Canvas board not found: ${boardId}`);
    if (existing.node_type !== "folder") {
      const boardCount = this.db
        .prepare("SELECT COUNT(*) AS c FROM canvas_boards WHERE project_id = ? AND epic_id = ? AND node_type != 'folder' AND deleted_at IS NULL")
        .get(projectId, epicId).c;
      if (boardCount <= 1) {
        throw httpErr(400, "至少需要保留 1 张画布文件，无法删除最后一张画布");
      }
    } else {
      // Deleting a folder safely moves child boards to root rather than orphaning them
      this.db
        .prepare("UPDATE canvas_boards SET parent_id = NULL, updated_at = ? WHERE project_id = ? AND epic_id = ? AND parent_id = ?")
        .run(nowIso(), projectId, epicId, boardId);
    }
    const before = this._rowToCanvasBoard(existing);
    const now = nowIso();
    this.db
      .prepare("UPDATE canvas_boards SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?")
      .run(now, now, projectId, epicId, boardId);
    this.emitChange(actor, projectId, epicId, "canvas_board", boardId, "delete", `删除画布${before.nodeType === "folder" ? "文件夹" : "文件"}「${before.name}」`, before, null);
    return { ok: true, id: boardId };
  }

  // ---- Infinite Canvas Spatial Blocks (doc / table / code / image / mermaid / sticky / frame) ----
  listCanvasBlocks(projectId, epicId, boardId = null) {
    const all = this.db
      .prepare(
        "SELECT * FROM canvas_blocks WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC"
      )
      .all(projectId, epicId)
      .map((r) => this._rowToCanvasBlock(r));
    if (boardId) {
      const target = String(boardId).trim();
      return all.filter((b) => (b.boardId || "board-main") === target);
    }
    return all;
  }

  upsertCanvasBlock(actor, projectId, epicId, block, opts = {}) {
    const ALLOWED_TYPES = new Set(["doc", "table", "code", "image", "mermaid", "sticky", "frame"]);
    const now = nowIso();
    const id = block.id ? sanitizeId(block.id) : newId("blk");
    const existing = this.db
      .prepare("SELECT * FROM canvas_blocks WHERE project_id = ? AND epic_id = ? AND id = ?")
      .get(projectId, epicId, id);
    const before = existing ? this._rowToCanvasBlock(existing) : null;

    const rawType = String(block.blockType || block.type || existing?.block_type || "doc").trim();
    const blockType = ALLOWED_TYPES.has(rawType) ? rawType : "doc";
    const title = block.title !== undefined ? String(block.title || "") : existing?.title || "";
    const content = block.content !== undefined ? String(block.content ?? "") : existing?.content || "";
    const color = block.color !== undefined ? String(block.color || "") : existing?.color || "";
    const x = Number.isFinite(Number(block.x)) ? Math.round(Number(block.x)) : Number(existing?.x ?? 80);
    const y = Number.isFinite(Number(block.y)) ? Math.round(Number(block.y)) : Number(existing?.y ?? 80);
    const defaultDims = {
      doc: [380, 300],
      table: [520, 300],
      code: [460, 300],
      image: [400, 300],
      mermaid: [460, 320],
      sticky: [240, 200],
      frame: [840, 560],
    }[blockType] || [360, 260];
    const width = Number.isFinite(Number(block.width)) && Number(block.width) >= 120
      ? Math.round(Number(block.width))
      : Number(existing?.width ?? defaultDims[0]);
    const height = Number.isFinite(Number(block.height)) && Number(block.height) >= 80
      ? Math.round(Number(block.height))
      : Number(existing?.height ?? defaultDims[1]);
    const zIndex = Number.isFinite(Number(block.zIndex))
      ? Math.round(Number(block.zIndex))
      : existing
        ? Number(existing.z_index || 0)
        : blockType === "frame"
          ? -10
          : 0;
    const linkedBlockId =
      block.linkedBlockId !== undefined
        ? block.linkedBlockId || null
        : existing?.linked_block_id || null;
    const sortOrder = Number.isFinite(Number(block.sortOrder))
      ? Number(block.sortOrder)
      : Number(existing?.sort_order ?? 0);

    const prevData = safeJsonParse(existing?.data_json, {});
    const incomingData = block.data && typeof block.data === "object" ? { ...prevData, ...block.data } : { ...prevData };
    let blobSha = block.blobSha256 ?? existing?.blob_sha256 ?? null;
    const rawImageDataUrl =
      typeof block.imageDataUrl === "string"
        ? block.imageDataUrl
        : typeof incomingData.imageDataUrl === "string"
          ? incomingData.imageDataUrl
          : "";
    if (rawImageDataUrl && rawImageDataUrl.startsWith("data:")) {
      const parsed = parseDataUrl(rawImageDataUrl);
      if (parsed) {
        blobSha = this.blobs.put(parsed.buf, parsed.mime).sha256;
        delete incomingData.imageDataUrl;
      }
    }

    const version = existing ? Number(existing.version || 1) + 1 : 1;
    const boardId = String(block.boardId ?? block.board_id ?? existing?.board_id ?? "").trim() || "board-main";
    this.db
      .prepare(
        `INSERT INTO canvas_blocks (
          id, project_id, epic_id, board_id, block_type, title, x, y, width, height, z_index,
          color, content, data_json, blob_sha256, linked_block_id, sort_order,
          version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,NULL,?,?)
        ON CONFLICT(project_id, epic_id, id) DO UPDATE SET
          board_id=excluded.board_id,
          block_type=excluded.block_type, title=excluded.title, x=excluded.x, y=excluded.y,
          width=excluded.width, height=excluded.height, z_index=excluded.z_index,
          color=excluded.color, content=excluded.content, data_json=excluded.data_json,
          blob_sha256=excluded.blob_sha256, linked_block_id=excluded.linked_block_id,
          sort_order=excluded.sort_order, version=excluded.version, deleted_at=NULL,
          updated_at=excluded.updated_at`
      )
      .run(
        id,
        projectId,
        epicId,
        boardId,
        blockType,
        title,
        x,
        y,
        width,
        height,
        zIndex,
        color,
        content,
        JSON.stringify(incomingData),
        blobSha,
        linkedBlockId,
        sortOrder,
        version,
        existing?.created_at || now,
        now
      );

    const saved = this._rowToCanvasBlock(
      this.db.prepare("SELECT * FROM canvas_blocks WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, id)
    );
    const searchableBody = [
      content,
      Array.isArray(incomingData.columns) ? incomingData.columns.join(" ") : "",
      Array.isArray(incomingData.rows) ? incomingData.rows.flat().join(" ") : "",
    ]
      .filter(Boolean)
      .join(" ");
    this.upsertSearchIndex("canvas_block", id, projectId, title || `${blockType}:${id}`, searchableBody);
    if (!opts.silent) {
      this.emitChange(
        actor,
        projectId,
        epicId,
        "canvas_block",
        id,
        existing ? "update" : "create",
        `${existing ? "更新" : "新增"}画布${blockType}卡片「${title || id}」`,
        before,
        saved
      );
    }
    return saved;
  }

  updateCanvasBlockLayout(actor, projectId, epicId, items = []) {
    if (!Array.isArray(items)) throw httpErr(400, "items must be an array");
    const now = nowIso();
    let updated = 0;
    for (const item of items) {
      const id = String(item?.id || "").trim();
      if (!id) continue;
      const existing = this.db
        .prepare("SELECT x, y, width, height, z_index FROM canvas_blocks WHERE project_id = ? AND epic_id = ? AND id = ? AND deleted_at IS NULL")
        .get(projectId, epicId, id);
      if (!existing) continue;
      const nx = Number.isFinite(Number(item.x)) ? Math.round(Number(item.x)) : existing.x;
      const ny = Number.isFinite(Number(item.y)) ? Math.round(Number(item.y)) : existing.y;
      const nw = Number.isFinite(Number(item.width)) && Number(item.width) >= 120 ? Math.round(Number(item.width)) : existing.width;
      const nh = Number.isFinite(Number(item.height)) && Number(item.height) >= 80 ? Math.round(Number(item.height)) : existing.height;
      const nz = Number.isFinite(Number(item.zIndex)) ? Math.round(Number(item.zIndex)) : existing.z_index;
      const res = this.db
        .prepare("UPDATE canvas_blocks SET x = ?, y = ?, width = ?, height = ?, z_index = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ? AND deleted_at IS NULL")
        .run(nx, ny, nw, nh, nz, now, projectId, epicId, id);
      if (res.changes > 0) updated += 1;
    }
    if (updated > 0) {
      this.emitChange(actor, projectId, epicId, "canvas_block", epicId, "layout", `调整 ${updated} 个画布卡片布局`);
    }
    return { updated };
  }

  deleteCanvasBlock(actor, projectId, epicId, blockId) {
    const existing = this.db
      .prepare("SELECT * FROM canvas_blocks WHERE project_id = ? AND epic_id = ? AND id = ? AND deleted_at IS NULL")
      .get(projectId, epicId, blockId);
    if (!existing) throw httpErr(404, `Canvas block not found: ${blockId}`);
    const before = this._rowToCanvasBlock(existing);
    const now = nowIso();
    this.db
      .prepare("UPDATE canvas_blocks SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?")
      .run(now, now, projectId, epicId, blockId);
    this.deleteSearchIndex("canvas_block", blockId, projectId);
    this.emitChange(actor, projectId, epicId, "canvas_block", blockId, "delete", `删除画布卡片「${before.title || blockId}」`, before, null);
    return { ok: true, id: blockId };
  }

  upsertPin(actor, projectId, epicId, pin, opts = {}) {
    const id = pin.id || newId("pin");
    const now = nowIso();
    const existing = this.db
      .prepare("SELECT * FROM annotation_pins WHERE project_id = ? AND epic_id = ? AND id = ?")
      .get(projectId, epicId, id);
    const before = existing ? this._rowToPin(existing) : null;
    this.db
      .prepare(
        `INSERT INTO annotation_pins (
          id, project_id, epic_id, screen_id, x_percent, y_percent,
          author_role, author_name, selector, content, resolved, linked_bug_id, ai_applied_note, created_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)
        ON CONFLICT(project_id, epic_id, id) DO UPDATE SET
          screen_id=excluded.screen_id, x_percent=excluded.x_percent, y_percent=excluded.y_percent,
          selector=excluded.selector, content=excluded.content, resolved=excluded.resolved,
          linked_bug_id=excluded.linked_bug_id, ai_applied_note=excluded.ai_applied_note`
      )
      .run(
        id,
        projectId,
        epicId,
        pin.screenId,
        Number(pin.xPercent ?? 50),
        Number(pin.yPercent ?? 50),
        pin.authorRole || "pm",
        pin.authorName || actor?.actorName || "产品经理",
        pin.selector || null,
        pin.content || "",
        pin.resolved ? 1 : 0,
        pin.linkedBugId || null,
        pin.aiAppliedNote || null,
        pin.createdAt || now
      );
    const saved = this._rowToPin(
      this.db.prepare("SELECT * FROM annotation_pins WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, id)
    );
    if (!opts.silent) {
      this.emitChange(actor, projectId, epicId, "pin", id, existing ? "update" : "create", `批注图钉：${saved.content.slice(0, 40)}`, before, saved);
    }
    return saved;
  }

  resolvePin(actor, projectId, epicId, pinId, appliedNote) {
    this.db
      .prepare("UPDATE annotation_pins SET resolved = 1, ai_applied_note = ? WHERE project_id = ? AND epic_id = ? AND id = ?")
      .run(appliedNote || "已处理", projectId, epicId, pinId);
    const row = this.db
      .prepare("SELECT * FROM annotation_pins WHERE project_id = ? AND epic_id = ? AND id = ?")
      .get(projectId, epicId, pinId);
    if (!row) throw httpErr(404, `Pin not found: ${pinId}`);
    const saved = this._rowToPin(row);
    this.emitChange(actor, projectId, epicId, "pin", pinId, "resolve", `关闭图钉 ${pinId}`);
    return saved;
  }

  upsertApiSpec(actor, projectId, epicId, spec, opts = {}) {
    const id = spec.id || newId("spec");
    const now = nowIso();
    this.db
      .prepare(
        `INSERT INTO api_specs (id, project_id, epic_id, method, path, summary, idempotent, auth_required, request_example, response_example, deleted_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,NULL,?)
         ON CONFLICT(project_id, epic_id, id) DO UPDATE SET
           method=excluded.method, path=excluded.path, summary=excluded.summary,
           idempotent=excluded.idempotent, auth_required=excluded.auth_required,
           request_example=excluded.request_example, response_example=excluded.response_example,
           deleted_at=NULL, updated_at=excluded.updated_at`
      )
      .run(
        id,
        projectId,
        epicId,
        String(spec.method || "GET").toUpperCase(),
        spec.path || "/",
        spec.summary || "",
        spec.idempotent ? 1 : 0,
        spec.authRequired !== false ? 1 : 0,
        spec.requestExample || "",
        spec.responseExample || "{}",
        now
      );
    const saved = {
      id,
      method: String(spec.method || "GET").toUpperCase(),
      path: spec.path || "/",
      summary: spec.summary || "",
      idempotent: Boolean(spec.idempotent),
      authRequired: spec.authRequired !== false,
      requestExample: spec.requestExample || "",
      responseExample: spec.responseExample || "{}",
    };
    this.upsertSearchIndex("api_spec", id, projectId, `${saved.method} ${saved.path}`, saved.summary);
    if (!opts.silent) {
      this.emitChange(actor, projectId, epicId, "api_spec", id, "upsert", `接口契约 ${saved.method} ${saved.path}`);
    }
    return saved;
  }

  // ---- Work Items, Relations, Modules, Cycles, Intake, Saved Views ----
  listWorkItems(projectId, filters = {}) {
    let sql = "SELECT * FROM work_items WHERE project_id = ? AND deleted_at IS NULL";
    const args = [projectId];
    if (filters.epicId) {
      sql += " AND epic_id = ?";
      args.push(filters.epicId);
    }
    if (filters.cycleId) {
      sql += " AND cycle_id = ?";
      args.push(filters.cycleId);
    }
    if (filters.moduleId) {
      sql += " AND module_id = ?";
      args.push(filters.moduleId);
    }
    if (filters.itemType) {
      sql += " AND item_type = ?";
      args.push(filters.itemType);
    }
    sql += " ORDER BY sort_order ASC, updated_at DESC";
    return this.db.prepare(sql).all(...args).map((r) => this._rowToWorkItem(r));
  }

  reorderWorkItems(actor, projectId, orderedItems) {
    if (!Array.isArray(orderedItems)) throw httpErr(400, "orderedIds must be an array");
    const now = nowIso();
    const stmt = this.db.prepare(
      "UPDATE work_items SET sort_order = ?, updated_at = ? WHERE project_id = ? AND id = ?"
    );
    let updated = 0;
    orderedItems.forEach((entry, idx) => {
      const id = typeof entry === "string" ? entry : entry?.id;
      const order = typeof entry === "object" && entry && entry.sortOrder !== undefined ? Number(entry.sortOrder) : idx;
      if (!id) return;
      const res = stmt.run(order, now, projectId, String(id));
      if (res.changes > 0) updated += 1;
    });
    this.emitChange(actor, projectId, null, "work_item", projectId, "reorder", `重排 ${updated} 个工作项顺序`);
    return { updated };
  }

  getWorkItem(projectId, wid) {
    const r = this.db
      .prepare("SELECT * FROM work_items WHERE project_id = ? AND id = ? AND deleted_at IS NULL")
      .get(projectId, wid);
    if (!r) throw httpErr(404, `WorkItem not found: ${wid}`);
    return this._rowToWorkItem(r);
  }

  upsertWorkItem(actor, projectId, item, opts = {}) {
    const now = nowIso();
    const id = item.id ? String(item.id).trim() : newId("WI");
    const existing = this.db.prepare("SELECT * FROM work_items WHERE project_id = ? AND id = ?").get(projectId, id);
    if (
      opts.expectedVersion !== undefined &&
      opts.expectedVersion !== null &&
      existing &&
      Number(existing.version) !== Number(opts.expectedVersion)
    ) {
      throw httpErr(409, `Version conflict: expected ${opts.expectedVersion}, current ${existing.version}`);
    }
    const before = existing ? this._rowToWorkItem(existing) : null;
    const version = existing ? Number(existing.version || 1) + 1 : 1;

    this.db
      .prepare(
        `INSERT INTO work_items (
          id, project_id, epic_id, cycle_id, module_id, parent_id, sort_order, item_type,
          title, description, role, priority, severity, status, assignee, reporter,
          estimate_hours, branch_name, pr_url, start_date, due_date, labels_json, linked_block_ids_json,
          linked_screen_ids_json, linked_story_id, linked_pin_id, stale, stale_reason,
          checklist_json, repro_steps, resolution_note, version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,NULL,?,?)
        ON CONFLICT(project_id, id) DO UPDATE SET
          epic_id=excluded.epic_id, cycle_id=excluded.cycle_id, module_id=excluded.module_id,
          parent_id=excluded.parent_id, sort_order=excluded.sort_order, item_type=excluded.item_type, title=excluded.title,
          description=excluded.description, role=excluded.role, priority=excluded.priority,
          severity=excluded.severity, status=excluded.status, assignee=excluded.assignee,
          reporter=excluded.reporter, estimate_hours=excluded.estimate_hours, branch_name=excluded.branch_name,
          pr_url=excluded.pr_url, start_date=excluded.start_date, due_date=excluded.due_date, labels_json=excluded.labels_json,
          linked_block_ids_json=excluded.linked_block_ids_json, linked_screen_ids_json=excluded.linked_screen_ids_json,
          linked_story_id=excluded.linked_story_id, linked_pin_id=excluded.linked_pin_id,
          stale=excluded.stale, stale_reason=excluded.stale_reason, checklist_json=excluded.checklist_json,
          repro_steps=excluded.repro_steps, resolution_note=excluded.resolution_note,
          version=excluded.version, deleted_at=NULL, updated_at=excluded.updated_at`
      )
      .run(
        id,
        projectId,
        item.epicId !== undefined ? item.epicId || null : existing?.epic_id ?? null,
        item.cycleId !== undefined ? item.cycleId || null : existing?.cycle_id ?? null,
        item.moduleId !== undefined ? item.moduleId || null : existing?.module_id ?? null,
        item.parentId !== undefined ? item.parentId || null : existing?.parent_id ?? null,
        Number(item.sortOrder ?? existing?.sort_order ?? 0),
        item.itemType || existing?.item_type || "story",
        item.title ?? existing?.title ?? id,
        item.description ?? existing?.description ?? "",
        item.role || existing?.role || "fullstack",
        item.priority || existing?.priority || "P0",
        item.severity !== undefined ? item.severity || null : existing?.severity ?? null,
        item.status || existing?.status || (item.itemType === "bug" ? "active" : "todo"),
        item.assignee ?? existing?.assignee ?? "待认领",
        item.reporter ?? existing?.reporter ?? actor?.actorName ?? "",
        Number(item.estimateHours ?? existing?.estimate_hours ?? 4),
        item.branchName !== undefined ? item.branchName || null : existing?.branch_name ?? null,
        item.prUrl !== undefined ? item.prUrl || null : existing?.pr_url ?? null,
        item.startDate !== undefined ? item.startDate || null : existing?.start_date ?? null,
        item.dueDate !== undefined ? item.dueDate || null : existing?.due_date ?? null,
        JSON.stringify(item.labels ?? safeJsonParse(existing?.labels_json, [])),
        JSON.stringify(item.linkedBlockIds ?? safeJsonParse(existing?.linked_block_ids_json, [])),
        JSON.stringify(item.linkedScreenIds ?? safeJsonParse(existing?.linked_screen_ids_json, [])),
        item.linkedStoryId !== undefined ? item.linkedStoryId || null : existing?.linked_story_id ?? null,
        item.linkedPinId !== undefined ? item.linkedPinId || null : existing?.linked_pin_id ?? null,
        item.stale !== undefined ? (item.stale ? 1 : 0) : existing?.stale ?? 0,
        item.staleReason !== undefined ? item.staleReason || null : existing?.stale_reason ?? null,
        JSON.stringify(item.checklist ?? safeJsonParse(existing?.checklist_json, [])),
        item.reproSteps ?? existing?.repro_steps ?? "",
        item.resolutionNote !== undefined ? item.resolutionNote || null : existing?.resolution_note ?? null,
        version,
        existing?.created_at || now,
        now
      );

    // If bug closed, resolve linked pin automatically
    if ((item.itemType === "bug" || existing?.item_type === "bug") && item.status === "closed") {
      const pinId = item.linkedPinId || existing?.linked_pin_id;
      if (pinId) {
        this.db
          .prepare("UPDATE annotation_pins SET resolved = 1, ai_applied_note = COALESCE(ai_applied_note, ?) WHERE project_id = ? AND id = ?")
          .run(item.resolutionNote || `关联 Bug [${id}] 已关闭`, projectId, pinId);
      }
    }

    const saved = this.getWorkItem(projectId, id);
    this.upsertSearchIndex("work_item", id, projectId, saved.title, `${saved.description} ${saved.reproSteps}`);

    // Update daily burndown snapshots for old/new cycles
    if (existing?.cycle_id && existing.cycle_id !== saved.cycleId) {
      this.recordCycleSnapshot(projectId, existing.cycle_id);
    }
    if (saved.cycleId) {
      this.recordCycleSnapshot(projectId, saved.cycleId);
    }

    if (!opts.silent) {
      const assigneeChanged =
        saved.assignee &&
        saved.assignee !== "待认领" &&
        saved.assignee !== existing?.assignee &&
        saved.assignee !== actor?.actorName &&
        saved.assignee !== actor?.handle;
      if (assigneeChanged) {
        this.createNotification({
          workspaceId: actor?.workspaceId,
          projectId,
          recipientId: saved.assignee,
          title: `新指派工作项 [${id}]`,
          body: `${actor?.actorName || "成员"} 将「${saved.title}」指派给了你`,
          entityType: "work_item",
          entityId: id,
        });
      }
      if (
        !existing &&
        saved.itemType === "bug" &&
        (saved.severity === "blocker" || saved.severity === "critical")
      ) {
        this.createNotification({
          workspaceId: actor?.workspaceId,
          projectId,
          recipientId: "all",
          title: `新增阻断级缺陷 [${id}]`,
          body: `[${saved.severity}] ${saved.title}`,
          entityType: "work_item",
          entityId: id,
        });
      }
      this.emitChange(actor, projectId, saved.epicId, "work_item", id, existing ? "update" : "create", `工作项 [${id}] ${saved.title}`, before, saved);
    }
    return saved;
  }

  deleteWorkItem(actor, projectId, wid) {
    const existing = this.db.prepare("SELECT * FROM work_items WHERE project_id = ? AND id = ?").get(projectId, wid);
    const before = existing ? this._rowToWorkItem(existing) : null;
    const now = nowIso();
    this.db.prepare("UPDATE work_items SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, wid);
    this.deleteSearchIndex("work_item", wid, projectId);
    if (existing?.cycle_id) {
      this.recordCycleSnapshot(projectId, existing.cycle_id);
    }
    this.emitChange(actor, projectId, existing?.epic_id || null, "work_item", wid, "delete", `删除工作项 ${wid}`, before, null);
  }

  listRelations(projectId, wid) {
    return this.db
      .prepare("SELECT * FROM work_item_relations WHERE project_id = ? AND (source_id = ? OR target_id = ?) ORDER BY created_at DESC")
      .all(projectId, wid, wid)
      .map((r) => ({
        id: r.id,
        projectId: r.project_id,
        sourceId: r.source_id,
        targetId: r.target_id,
        relationType: r.relation_type,
        createdAt: r.created_at,
      }));
  }

  addRelation(actor, projectId, sourceId, targetId, relationType) {
    if (!sourceId || !targetId || sourceId === targetId) {
      throw httpErr(400, "无效的关联目标");
    }
    const id = newId("rel");
    const now = nowIso();
    this.db
      .prepare(
        `INSERT OR IGNORE INTO work_item_relations (id, project_id, source_id, target_id, relation_type, created_at)
         VALUES (?,?,?,?,?,?)`
      )
      .run(id, projectId, sourceId, targetId, relationType || "relates_to", now);
    const saved = this.db
      .prepare("SELECT * FROM work_item_relations WHERE project_id = ? AND source_id = ? AND target_id = ? AND relation_type = ?")
      .get(projectId, sourceId, targetId, relationType || "relates_to");
    this.emitChange(actor, projectId, null, "work_item", sourceId, "link", `${sourceId} ${relationType || "relates_to"} ${targetId}`);
    return saved
      ? {
          id: saved.id,
          projectId: saved.project_id,
          sourceId: saved.source_id,
          targetId: saved.target_id,
          relationType: saved.relation_type,
          createdAt: saved.created_at,
        }
      : { id, projectId, sourceId, targetId, relationType: relationType || "relates_to", createdAt: now };
  }

  deleteRelation(actor, projectId, relationId) {
    const existing = this.db
      .prepare("SELECT * FROM work_item_relations WHERE project_id = ? AND id = ?")
      .get(projectId, relationId);
    if (!existing) throw httpErr(404, `Relation not found: ${relationId}`);
    this.db.prepare("DELETE FROM work_item_relations WHERE project_id = ? AND id = ?").run(projectId, relationId);
    this.emitChange(actor, projectId, null, "work_item", existing.source_id, "unlink", `解除关联 ${existing.source_id} -> ${existing.target_id}`);
  }

  listModules(projectId) {
    return this.db
      .prepare("SELECT * FROM modules WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at ASC")
      .all(projectId)
      .map((r) => ({
        id: r.id,
        projectId: r.project_id,
        name: r.name,
        description: r.description || "",
        lead: r.lead || "",
        status: r.status || "active",
        startDate: r.start_date || null,
        targetDate: r.target_date || null,
        version: Number(r.version || 1),
        deletedAt: r.deleted_at || null,
        createdAt: r.created_at,
        updatedAt: r.updated_at,
      }));
  }

  upsertModule(actor, projectId, mod, opts = {}) {
    const now = nowIso();
    const id = mod.id ? String(mod.id).trim() : newId("mod");
    this.assertScopedId("modules", id, "project_id", projectId);
    const existing = this.db.prepare("SELECT * FROM modules WHERE project_id = ? AND id = ?").get(projectId, id);
    const before = existing
      ? {
          id: existing.id,
          projectId: existing.project_id,
          name: existing.name,
          description: existing.description || "",
          lead: existing.lead || "",
          status: existing.status || "active",
          startDate: existing.start_date || null,
          targetDate: existing.target_date || null,
        }
      : null;
    this.db
      .prepare(
        `INSERT INTO modules (id, project_id, name, description, lead, status, start_date, target_date, version, deleted_at, created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,1,NULL,?,?)
         ON CONFLICT(id) DO UPDATE SET
           name=excluded.name, description=excluded.description, lead=excluded.lead, status=excluded.status,
           start_date=excluded.start_date, target_date=excluded.target_date, version=version+1, deleted_at=NULL, updated_at=excluded.updated_at`
      )
      .run(
        id,
        projectId,
        mod.name || id,
        mod.description || "",
        mod.lead || "",
        mod.status || "active",
        mod.startDate || null,
        mod.targetDate || null,
        existing?.created_at || now,
        now
      );
    const saved = this.listModules(projectId).find((m) => m.id === id);
    if (!opts.silent) {
      this.emitChange(actor, projectId, null, "module", id, existing ? "update" : "create", `模块「${saved.name}」`, before, saved);
    }
    return saved;
  }

  deleteModule(actor, projectId, mid) {
    const now = nowIso();
    this.db.prepare("UPDATE modules SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, mid);
    this.emitChange(actor, projectId, null, "module", mid, "delete", `删除模块 ${mid}`);
  }

  listCycles(projectId) {
    return this.db
      .prepare("SELECT * FROM cycles WHERE project_id = ? AND deleted_at IS NULL ORDER BY start_date DESC, created_at DESC")
      .all(projectId)
      .map((r) => ({
        id: r.id,
        projectId: r.project_id,
        epicId: r.epic_id || null,
        name: r.name,
        description: r.description || "",
        status: r.status || "active",
        startDate: r.start_date,
        endDate: r.end_date,
        version: Number(r.version || 1),
        deletedAt: r.deleted_at || null,
        createdAt: r.created_at,
        updatedAt: r.updated_at,
      }));
  }

  upsertCycle(actor, projectId, cycle, opts = {}) {
    const now = nowIso();
    const id = cycle.id ? String(cycle.id).trim() : newId("cyc");
    this.assertScopedId("cycles", id, "project_id", projectId);
    const existing = this.db.prepare("SELECT * FROM cycles WHERE project_id = ? AND id = ?").get(projectId, id);
    const before = existing
      ? {
          id: existing.id,
          projectId: existing.project_id,
          epicId: existing.epic_id || null,
          name: existing.name,
          description: existing.description || "",
          status: existing.status || "active",
          startDate: existing.start_date,
          endDate: existing.end_date,
        }
      : null;
    const today = now.slice(0, 10);
    const twoWeeks = new Date(Date.now() + 14 * 86400_000).toISOString().slice(0, 10);
    this.db
      .prepare(
        `INSERT INTO cycles (id, project_id, epic_id, name, description, status, start_date, end_date, version, deleted_at, created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,1,NULL,?,?)
         ON CONFLICT(id) DO UPDATE SET
           epic_id=excluded.epic_id, name=excluded.name, description=excluded.description, status=excluded.status,
           start_date=excluded.start_date, end_date=excluded.end_date, version=version+1, deleted_at=NULL, updated_at=excluded.updated_at`
      )
      .run(
        id,
        projectId,
        cycle.epicId || null,
        cycle.name || id,
        cycle.description || "",
        cycle.status || "active",
        cycle.startDate || today,
        cycle.endDate || twoWeeks,
        existing?.created_at || now,
        now
      );
    const saved = this.listCycles(projectId).find((c) => c.id === id);
    this.recordCycleSnapshot(projectId, id);
    if (!opts.silent) {
      this.emitChange(actor, projectId, saved.epicId, "cycle", id, existing ? "update" : "create", `迭代周期「${saved.name}」`, before, saved);
    }
    return saved;
  }

  deleteCycle(actor, projectId, cid) {
    const now = nowIso();
    this.db.prepare("UPDATE cycles SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, cid);
    this.emitChange(actor, projectId, null, "cycle", cid, "delete", `删除迭代周期 ${cid}`);
  }

  cycleBurndown(projectId, cid) {
    const cycle = this.db.prepare("SELECT * FROM cycles WHERE project_id = ? AND id = ? AND deleted_at IS NULL").get(projectId, cid);
    if (!cycle) throw httpErr(404, `Cycle not found: ${cid}`);
    const items = this.listWorkItems(projectId, { cycleId: cid });
    const totalHours = Number(items.reduce((s, w) => s + Number(w.estimateHours || 0), 0).toFixed(1));
    const remainingItems = items.filter((w) => w.status !== "done" && w.status !== "closed");
    const remainingHours = Number(remainingItems.reduce((s, w) => s + Number(w.estimateHours || 0), 0).toFixed(1));

    const startStr = (cycle.start_date || nowIso()).slice(0, 10);
    const endStr = (cycle.end_date || nowIso()).slice(0, 10);
    const todayStr = nowIso().slice(0, 10);
    if (todayStr >= startStr && todayStr <= endStr) {
      this.recordCycleSnapshot(projectId, cid, todayStr);
    }

    const start = new Date(`${startStr}T00:00:00Z`);
    const end = new Date(`${endStr}T00:00:00Z`);
    const days = Math.max(1, Math.min(60, Math.round((end - start) / 86400_000)));
    const snapMap = new Map();
    for (const s of this.db
      .prepare("SELECT * FROM cycle_snapshots WHERE cycle_id = ? ORDER BY snapshot_date ASC")
      .all(cid)) {
      snapMap.set(String(s.snapshot_date).slice(0, 10), s);
    }

    const points = [];
    let lastKnownItems = items.length;
    let lastKnownHours = totalHours;
    for (let i = 0; i <= days; i++) {
      const d = new Date(start.getTime() + i * 86400_000).toISOString().slice(0, 10);
      const idealHours = Number(Math.max(0, totalHours * (1 - i / days)).toFixed(1));
      const snap = snapMap.get(d);
      if (snap) {
        lastKnownItems = Number(snap.remaining_items);
        lastKnownHours = Number(snap.remaining_hours);
      }
      if (d > todayStr) {
        points.push({
          date: d,
          totalItems: items.length,
          remainingItems: null,
          remainingHours: null,
          idealHours,
        });
      } else if (d === todayStr) {
        points.push({
          date: d,
          totalItems: items.length,
          remainingItems: remainingItems.length,
          remainingHours,
          idealHours,
        });
      } else {
        points.push({
          date: d,
          totalItems: snap ? Number(snap.total_items) : items.length,
          remainingItems: lastKnownItems,
          remainingHours: lastKnownHours,
          idealHours,
        });
      }
    }
    return points;
  }

  rolloverCycle(actor, projectId, cid, targetCycleId) {
    const now = nowIso();
    const res = this.db
      .prepare(
        "UPDATE work_items SET cycle_id = ?, updated_at = ? WHERE project_id = ? AND cycle_id = ? AND status NOT IN ('done','closed') AND deleted_at IS NULL"
      )
      .run(targetCycleId, now, projectId, cid);
    this.recordCycleSnapshot(projectId, cid);
    this.recordCycleSnapshot(projectId, targetCycleId);
    this.emitChange(actor, projectId, null, "cycle", cid, "rollover", `结转未完成工作项 -> ${targetCycleId}`);
    return Number(res.changes || 0);
  }

  listIntake(projectId) {
    return this.db
      .prepare("SELECT * FROM intake_items WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at DESC")
      .all(projectId)
      .map((r) => ({
        id: r.id,
        projectId: r.project_id,
        title: r.title,
        description: r.description || "",
        source: r.source || "human",
        status: r.status || "pending",
        priority: r.priority || "P1",
        linkedWorkItemId: r.linked_work_item_id || null,
        linkedScreenId: r.linked_screen_id || null,
        reporter: r.reporter || "",
        fingerprint: r.fingerprint || "",
        occurrenceCount: Number(r.occurrence_count || 1),
        version: Number(r.version || 1),
        deletedAt: r.deleted_at || null,
        createdAt: r.created_at,
        updatedAt: r.updated_at,
      }));
  }

  upsertIntake(actor, projectId, item, opts = {}) {
    const now = nowIso();
    const id = item.id ? String(item.id).trim() : newId("in");
    this.assertScopedId("intake_items", id, "project_id", projectId);
    const existing = this.db.prepare("SELECT * FROM intake_items WHERE project_id = ? AND id = ?").get(projectId, id);
    const before = existing
      ? {
          id: existing.id,
          projectId: existing.project_id,
          title: existing.title,
          description: existing.description || "",
          source: existing.source || "human",
          status: existing.status || "pending",
          priority: existing.priority || "P1",
          linkedWorkItemId: existing.linked_work_item_id || null,
          linkedScreenId: existing.linked_screen_id || null,
          reporter: existing.reporter || "",
        }
      : null;
    this.db
      .prepare(
        `INSERT INTO intake_items (id, project_id, title, description, source, status, priority, linked_work_item_id, linked_screen_id, reporter, version, deleted_at, created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,1,NULL,?,?)
         ON CONFLICT(id) DO UPDATE SET
           title=excluded.title, description=excluded.description, source=excluded.source, status=excluded.status,
           priority=excluded.priority, linked_work_item_id=excluded.linked_work_item_id,
           linked_screen_id=excluded.linked_screen_id, reporter=excluded.reporter, version=version+1, deleted_at=NULL, updated_at=excluded.updated_at`
      )
      .run(
        id,
        projectId,
        item.title || id,
        item.description || "",
        item.source || "human",
        item.status || "pending",
        item.priority || "P1",
        item.linkedWorkItemId || null,
        item.linkedScreenId || null,
        item.reporter || actor?.actorName || "",
        existing?.created_at || now,
        now
      );
    const saved = this.listIntake(projectId).find((x) => x.id === id);
    if (!opts.silent) {
      if (!existing) {
        this.createNotification({
          workspaceId: actor?.workspaceId,
          projectId,
          recipientId: "all",
          title: `新需求进入收件箱：${saved.title}`,
          body: `由 ${saved.reporter || actor?.actorName || "成员"} 提交（${saved.priority}）`,
          entityType: "intake",
          entityId: id,
        });
      }
      this.emitChange(actor, projectId, null, "intake", id, existing ? "update" : "create", `Intake「${saved.title}」`, before, saved);
    }
    return saved;
  }

  triageIntake(actor, projectId, iid, payload) {
    const row = this.db.prepare("SELECT * FROM intake_items WHERE project_id = ? AND id = ? AND deleted_at IS NULL").get(projectId, iid);
    if (!row) throw httpErr(404, `Intake item not found: ${iid}`);
    const dec = String(payload.decision || "").toLowerCase();
    const status = dec === "accept" || dec === "accepted" ? "accepted" : dec === "decline" || dec === "declined" ? "declined" : "duplicate";
    let workItem;
    let linkedWorkItemId = row.linked_work_item_id || null;
    if (status === "accepted") {
      workItem = this.upsertWorkItem(actor, projectId, {
        epicId: payload.epicId || null,
        cycleId: payload.cycleId || null,
        moduleId: payload.moduleId || null,
        itemType: payload.itemType || "story",
        title: row.title,
        description: row.description,
        priority: row.priority || "P1",
        linkedScreenIds: row.linked_screen_id ? [row.linked_screen_id] : [],
        reporter: row.reporter || actor?.actorName || "",
      });
      linkedWorkItemId = workItem.id;
    }
    const now = nowIso();
    this.db
      .prepare("UPDATE intake_items SET status = ?, linked_work_item_id = ?, version = version + 1, updated_at = ? WHERE id = ?")
      .run(status, linkedWorkItemId, now, iid);
    const intake = this.listIntake(projectId).find((x) => x.id === iid);
    this.emitChange(actor, projectId, null, "intake", iid, "triage", `分诊 Intake「${row.title}」-> ${status}`);
    return { intake, workItem };
  }

  listSavedViews(projectId) {
    return this.db
      .prepare("SELECT * FROM saved_views WHERE project_id = ? ORDER BY created_at ASC")
      .all(projectId)
      .map((r) => ({
        id: r.id,
        projectId: r.project_id,
        name: r.name,
        layout: r.layout || "kanban",
        filtersJson: r.filters_json || "{}",
        groupBy: r.group_by || "status",
        createdBy: r.created_by || "",
        createdAt: r.created_at,
        updatedAt: r.updated_at,
      }));
  }

  upsertSavedView(actor, projectId, view) {
    const now = nowIso();
    const id = view.id ? String(view.id).trim() : newId("view");
    this.assertScopedId("saved_views", id, "project_id", projectId);
    const existing = this.db.prepare("SELECT created_at FROM saved_views WHERE project_id = ? AND id = ?").get(projectId, id);
    this.db
      .prepare(
        `INSERT INTO saved_views (id, project_id, name, layout, filters_json, group_by, created_by, created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,?)
         ON CONFLICT(id) DO UPDATE SET name=excluded.name, layout=excluded.layout, filters_json=excluded.filters_json, group_by=excluded.group_by, updated_at=excluded.updated_at`
      )
      .run(
        id,
        projectId,
        view.name || "自定义视图",
        view.layout || "kanban",
        typeof view.filtersJson === "string" ? view.filtersJson : JSON.stringify(view.filtersJson || {}),
        view.groupBy || "status",
        view.createdBy || actor?.actorName || "",
        existing?.created_at || now,
        now
      );
    return this.listSavedViews(projectId).find((v) => v.id === id);
  }

  deleteSavedView(projectId, vid) {
    this.db.prepare("DELETE FROM saved_views WHERE project_id = ? AND id = ?").run(projectId, vid);
  }

  // ---- 4-Layer QA ----
  listTestSuites(projectId) {
    return this.db
      .prepare("SELECT * FROM test_suites WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at ASC")
      .all(projectId)
      .map((r) => ({
        id: r.id,
        projectId: r.project_id,
        parentId: r.parent_id || null,
        name: r.name,
        description: r.description || "",
        deletedAt: r.deleted_at || null,
        createdAt: r.created_at,
        updatedAt: r.updated_at,
      }));
  }

  upsertTestSuite(actor, projectId, suite) {
    const now = nowIso();
    const id = suite.id ? String(suite.id).trim() : newId("suite");
    this.assertScopedId("test_suites", id, "project_id", projectId);
    const existing = this.db.prepare("SELECT created_at FROM test_suites WHERE project_id = ? AND id = ?").get(projectId, id);
    this.db
      .prepare(
        `INSERT INTO test_suites (id, project_id, parent_id, name, description, deleted_at, created_at, updated_at)
         VALUES (?,?,?,?,?,NULL,?,?)
         ON CONFLICT(id) DO UPDATE SET parent_id=excluded.parent_id, name=excluded.name, description=excluded.description, deleted_at=NULL, updated_at=excluded.updated_at`
      )
      .run(id, projectId, suite.parentId || null, suite.name || id, suite.description || "", existing?.created_at || now, now);
    const saved = this.listTestSuites(projectId).find((s) => s.id === id);
    this.emitChange(actor, projectId, null, "test_suite", id, "upsert", `测试目录「${saved.name}」`);
    return saved;
  }

  deleteTestSuite(actor, projectId, sid) {
    const now = nowIso();
    this.db.prepare("UPDATE test_suites SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, sid);
    this.emitChange(actor, projectId, null, "test_suite", sid, "delete", `删除测试目录 ${sid}`);
  }

  listTestCases(projectId, epicId) {
    const linkMap = this._apiLinkMap(projectId);
    const rows = epicId
      ? this.db
          .prepare("SELECT * FROM test_cases WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY created_at ASC")
          .all(projectId, epicId)
      : this.db
          .prepare("SELECT * FROM test_cases WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at ASC")
          .all(projectId);
    return rows.map((r) => this._rowToTestCase(r, linkMap));
  }

  upsertTestCase(actor, projectId, tc, opts = {}) {
    const now = nowIso();
    const id = tc.id ? String(tc.id).trim() : newId("TC");
    const existing = this.db.prepare("SELECT * FROM test_cases WHERE project_id = ? AND id = ?").get(projectId, id);
    const epicId = tc.epicId || existing?.epic_id || this.resolveEpicId(projectId);
    this.db
      .prepare(
        `INSERT INTO test_cases (
          id, project_id, epic_id, suite_id, title, priority, case_type, review_status,
          linked_block_id, linked_screen_id, precondition, steps_json, expected, status,
          last_runner, last_run_at, version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,1,NULL,?,?)
        ON CONFLICT(project_id, id) DO UPDATE SET
          epic_id=excluded.epic_id, suite_id=excluded.suite_id, title=excluded.title,
          priority=excluded.priority, case_type=excluded.case_type, review_status=excluded.review_status,
          linked_block_id=excluded.linked_block_id, linked_screen_id=excluded.linked_screen_id,
          precondition=excluded.precondition, steps_json=excluded.steps_json, expected=excluded.expected,
          status=excluded.status, last_runner=excluded.last_runner, last_run_at=excluded.last_run_at,
          version=version+1, deleted_at=NULL, updated_at=excluded.updated_at`
      )
      .run(
        id,
        projectId,
        epicId,
        tc.suiteId !== undefined ? tc.suiteId || null : existing?.suite_id ?? null,
        tc.title ?? existing?.title ?? id,
        tc.priority || existing?.priority || "P0",
        tc.caseType || existing?.case_type || "functional",
        tc.reviewStatus || existing?.review_status || "approved",
        tc.linkedBlockId !== undefined ? tc.linkedBlockId || null : existing?.linked_block_id ?? null,
        tc.linkedScreenId !== undefined ? tc.linkedScreenId || null : existing?.linked_screen_id ?? null,
        tc.precondition ?? existing?.precondition ?? "",
        JSON.stringify(tc.steps ?? safeJsonParse(existing?.steps_json, [])),
        tc.expected ?? existing?.expected ?? "",
        tc.status || existing?.status || "untested",
        tc.lastRunner !== undefined ? tc.lastRunner || null : existing?.last_runner ?? null,
        tc.lastRunAt !== undefined ? tc.lastRunAt || null : existing?.last_run_at ?? null,
        existing?.created_at || now,
        now
      );

    if (tc.linkedApiRequestId !== undefined) {
      if (tc.linkedApiRequestId) {
        this.db
          .prepare(
            "INSERT INTO test_case_api_links (project_id, test_case_id, api_request_id, updated_at) VALUES (?,?,?,?) ON CONFLICT(project_id, test_case_id) DO UPDATE SET api_request_id=excluded.api_request_id, updated_at=excluded.updated_at"
          )
          .run(projectId, id, tc.linkedApiRequestId, now);
      } else {
        this.db.prepare("DELETE FROM test_case_api_links WHERE project_id = ? AND test_case_id = ?").run(projectId, id);
      }
    }

    const linkMap = this._apiLinkMap(projectId);
    const before = existing ? this._rowToTestCase(existing, linkMap) : null;
    const saved = this._rowToTestCase(
      this.db.prepare("SELECT * FROM test_cases WHERE project_id = ? AND id = ?").get(projectId, id),
      linkMap
    );
    this.upsertSearchIndex("test_case", id, projectId, saved.title, `${saved.precondition} ${saved.expected}`);
    if (!opts.silent) {
      this.emitChange(actor, projectId, epicId, "test_case", id, existing ? "update" : "create", `测试用例 [${id}] ${saved.title}`, before, saved);
    }
    return saved;
  }

  deleteTestCase(actor, projectId, tid) {
    const now = nowIso();
    this.db.prepare("UPDATE test_cases SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, tid);
    this.deleteSearchIndex("test_case", tid, projectId);
    this.emitChange(actor, projectId, null, "test_case", tid, "delete", `删除测试用例 ${tid}`);
  }

  listTestPlans(projectId) {
    return this.db
      .prepare("SELECT * FROM test_plans WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at DESC")
      .all(projectId)
      .map((r) => ({
        id: r.id,
        projectId: r.project_id,
        name: r.name,
        description: r.description || "",
        testCaseIds: safeJsonParse(r.test_case_ids_json, []),
        deletedAt: r.deleted_at || null,
        createdAt: r.created_at,
        updatedAt: r.updated_at,
      }));
  }

  upsertTestPlan(actor, projectId, plan) {
    const now = nowIso();
    const id = plan.id ? String(plan.id).trim() : newId("plan");
    this.assertScopedId("test_plans", id, "project_id", projectId);
    const existing = this.db.prepare("SELECT created_at FROM test_plans WHERE project_id = ? AND id = ?").get(projectId, id);
    this.db
      .prepare(
        `INSERT INTO test_plans (id, project_id, name, description, test_case_ids_json, deleted_at, created_at, updated_at)
         VALUES (?,?,?,?,?,NULL,?,?)
         ON CONFLICT(id) DO UPDATE SET name=excluded.name, description=excluded.description, test_case_ids_json=excluded.test_case_ids_json, deleted_at=NULL, updated_at=excluded.updated_at`
      )
      .run(id, projectId, plan.name || id, plan.description || "", JSON.stringify(plan.testCaseIds || []), existing?.created_at || now, now);
    const saved = this.listTestPlans(projectId).find((p) => p.id === id);
    this.emitChange(actor, projectId, null, "test_plan", id, "upsert", `测试计划「${saved.name}」`);
    return saved;
  }

  deleteTestPlan(actor, projectId, tpid) {
    const now = nowIso();
    this.db.prepare("UPDATE test_plans SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, tpid);
    this.emitChange(actor, projectId, null, "test_plan", tpid, "delete", `删除测试计划 ${tpid}`);
  }

  listTestRuns(projectId) {
    return this.db
      .prepare("SELECT * FROM test_runs WHERE project_id = ? ORDER BY created_at DESC")
      .all(projectId)
      .map((r) => ({
        id: r.id,
        projectId: r.project_id,
        epicId: r.epic_id || null,
        testPlanId: r.test_plan_id || null,
        name: r.name,
        environment: r.environment || "staging",
        status: r.status || "active",
        dueDate: r.due_date || null,
        createdBy: r.created_by || "",
        createdAt: r.created_at,
        updatedAt: r.updated_at,
      }));
  }

  createTestRun(actor, projectId, payload) {
    const now = nowIso();
    const id = newId("run");
    this.db
      .prepare(
        `INSERT INTO test_runs (id, project_id, epic_id, test_plan_id, name, environment, status, due_date, created_by, created_at, updated_at)
         VALUES (?,?,?,?,?,?,'active',?,?,?,?)`
      )
      .run(
        id,
        projectId,
        payload.epicId || null,
        payload.testPlanId || null,
        payload.name || `回归批次 ${now.slice(0, 10)}`,
        payload.environment || "staging",
        payload.dueDate || null,
        actor?.actorName || "本地开发者",
        now,
        now
      );

    let cases = this.listTestCases(projectId, payload.epicId);
    if (payload.testPlanId) {
      const plan = this.listTestPlans(projectId).find((p) => p.id === payload.testPlanId);
      if (plan && plan.testCaseIds.length) {
        const set = new Set(plan.testCaseIds);
        cases = cases.filter((c) => set.has(c.id));
      }
    }
    const results = [];
    for (const tc of cases) {
      const rid = newId("res");
      this.db
        .prepare(
          `INSERT INTO test_run_results (id, test_run_id, test_case_id, test_case_title, status, notes, runner, linked_bug_id, updated_at)
           VALUES (?,?,?,?,'untested','',?,NULL,?)`
        )
        .run(rid, id, tc.id, tc.title, "", now);
      results.push({
        id: rid,
        testRunId: id,
        testCaseId: tc.id,
        testCaseTitle: tc.title,
        status: "untested",
        notes: "",
        runner: "",
        linkedBugId: null,
        updatedAt: now,
      });
    }
    const run = this.listTestRuns(projectId).find((r) => r.id === id);
    this.emitChange(actor, projectId, payload.epicId || null, "test_run", id, "create", `创建测试批次「${run.name}」`);
    return { run, results };
  }

  getTestRunResults(projectId, runId) {
    const run = this.db
      .prepare("SELECT id FROM test_runs WHERE project_id = ? AND id = ?")
      .get(projectId, runId);
    if (!run) throw httpErr(404, `TestRun not found: ${runId}`);
    return this.db
      .prepare("SELECT * FROM test_run_results WHERE test_run_id = ? ORDER BY test_case_id ASC")
      .all(runId)
      .map((r) => ({
        id: r.id,
        testRunId: r.test_run_id,
        testCaseId: r.test_case_id,
        testCaseTitle: r.test_case_title,
        status: r.status || "untested",
        notes: r.notes || "",
        runner: r.runner || "",
        linkedBugId: r.linked_bug_id || null,
        updatedAt: r.updated_at,
      }));
  }

  recordTestRunResult(actor, projectId, runId, payload) {
    const run = this.db
      .prepare("SELECT id FROM test_runs WHERE project_id = ? AND id = ?")
      .get(projectId, runId);
    if (!run) throw httpErr(404, `TestRun not found: ${runId}`);
    const now = nowIso();
    const tc = this.db.prepare("SELECT title FROM test_cases WHERE project_id = ? AND id = ?").get(projectId, payload.testCaseId);
    const runner = actor?.actorName || "本地开发者";
    const existing = this.db
      .prepare("SELECT id FROM test_run_results WHERE test_run_id = ? AND test_case_id = ?")
      .get(runId, payload.testCaseId);
    const rid = existing?.id || newId("res");
    this.db
      .prepare(
        `INSERT INTO test_run_results (id, test_run_id, test_case_id, test_case_title, status, notes, runner, linked_bug_id, updated_at)
         VALUES (?,?,?,?,?,?,?,?,?)
         ON CONFLICT(test_run_id, test_case_id) DO UPDATE SET
           status=excluded.status, notes=excluded.notes, runner=excluded.runner, linked_bug_id=excluded.linked_bug_id, updated_at=excluded.updated_at`
      )
      .run(rid, runId, payload.testCaseId, tc?.title || payload.testCaseId, payload.status || "passed", payload.notes || "", runner, payload.linkedBugId || null, now);
    this.db
      .prepare("UPDATE test_cases SET status = ?, last_runner = ?, last_run_at = ?, updated_at = ? WHERE project_id = ? AND id = ?")
      .run(payload.status || "passed", runner, now, now, projectId, payload.testCaseId);
    const saved = this.getTestRunResults(projectId, runId).find((r) => r.testCaseId === payload.testCaseId);
    this.emitChange(actor, projectId, null, "test_run", runId, "record", `用例 ${payload.testCaseId} -> ${payload.status}`);
    return saved;
  }

  async createRelease(actor, projectId, epicId, payload) {
    const ws = this.getWorkspace(projectId);
    const epic = ws.epics.find((e) => e.id === epicId);
    if (!epic) throw httpErr(404, `Epic not found: ${epicId}`);
    const workItems = this.listWorkItems(projectId, { epicId });
    const latestCi = typeof this.getLatestCiReport === "function" ? this.getLatestCiReport(projectId, epicId) : null;
    const metrics = computeGateMetrics(epic.prdBlocks, workItems, epic.testCases, latestCi);
    const status = String(payload.status || "testing");
    const forceOverride = Boolean(payload.forceOverride);
    const overrideReason = String(payload.overrideReason || "").trim();
    if (status === "released" && metrics.openBlockerBugs > 0) {
      if (!forceOverride || !overrideReason) {
        throw httpErr(
          422,
          `发布门禁拦截：当前存在 ${metrics.openBlockerBugs} 个未关闭阻断级（blocker/critical）缺陷，无法直接放行；如需特批发布请勾选强制放行并填写特批原因`
        );
      }
      if (!actor?.canAdmin) {
        throw httpErr(403, "仅空间管理员可强制越过发布门禁放行版本");
      }
    }
    const id = newId("rel");
    const now = nowIso();
    const versionTag = payload.version || "v1.0.0";
    const notesParts = [String(payload.notes || "").trim()].filter(Boolean);
    if (payload.autoChangelog && typeof this.generateEpicChangelog === "function") {
      notesParts.push(this.generateEpicChangelog(projectId, epicId, versionTag));
    }
    if (forceOverride && overrideReason) {
      notesParts.push(`[门禁特批放行 · ${actor?.actorName || "管理员"}] ${overrideReason}`);
    }
    const finalNotes = notesParts.join("\n\n");

    let deployStatus = "";
    let deployResponse = "";
    if (
      status === "released" &&
      payload.triggerDeploy &&
      ws.project.deployWebhookUrl &&
      typeof this.dispatchDeployWebhook === "function"
    ) {
      const deployRes = await this.dispatchDeployWebhook(actor, projectId, {
        releaseId: id,
        epicId,
        version: versionTag,
        title: payload.title || "发布单",
        notes: finalNotes,
        gateMetrics: metrics,
      });
      deployStatus = deployRes.status;
      deployResponse = deployRes.detail;
    }

    this.db
      .prepare(
        "INSERT INTO releases (id, project_id, epic_id, version_tag, title, status, notes, gate_metrics_json, deploy_status, deploy_response, created_at) VALUES (?,?,?,?,?,?,?,?,?,?,?)"
      )
      .run(id, projectId, epicId, versionTag, payload.title || "提测单", status, finalNotes, JSON.stringify(metrics), deployStatus, deployResponse, now);
    const rel = {
      id,
      version: versionTag,
      title: payload.title || "提测单",
      status,
      notes: finalNotes,
      gateMetrics: metrics,
      deployStatus,
      deployResponse,
      createdAt: now,
    };
    this.createNotification({
      workspaceId: actor?.workspaceId,
      projectId,
      recipientId: "all",
      title: `版本发布单 ${rel.version} (${rel.status})`,
      body: `${rel.title}${forceOverride ? ` · 特批放行：${overrideReason}` : ""}${deployStatus ? ` · 部署钩子: ${deployStatus}` : ""}`,
      entityType: "release",
      entityId: id,
    });
    this.emitChange(actor, projectId, epicId, "release", id, "create", `创建版本发布单 ${rel.version}`);
    return rel;
  }

  // ---- Comments, Activity, Undo, Search, Trash, MyWork, Notifications ----
  listComments(projectId, entityType, entityId) {
    let sql = "SELECT * FROM entity_comments WHERE project_id = ?";
    const args = [projectId];
    if (entityType) {
      sql += " AND entity_type = ?";
      args.push(entityType);
    }
    if (entityId) {
      sql += " AND entity_id = ?";
      args.push(entityId);
    }
    sql += " ORDER BY created_at ASC";
    return this.db.prepare(sql).all(...args).map((r) => ({
      id: r.id,
      projectId: r.project_id,
      entityType: r.entity_type,
      entityId: r.entity_id,
      authorId: r.author_id,
      authorName: r.author_name,
      authorType: r.author_type,
      body: r.body,
      createdAt: r.created_at,
      updatedAt: r.updated_at,
    }));
  }

  createComment(actor, projectId, { entityType, entityId, body }) {
    const id = newId("cmt");
    const now = nowIso();
    const cleanBody = String(body || "").trim();
    this.db
      .prepare(
        "INSERT INTO entity_comments (id, project_id, entity_type, entity_id, author_id, author_name, author_type, body, created_at, updated_at) VALUES (?,?,?,?,?,?,?,?,?,?)"
      )
      .run(id, projectId, entityType, entityId, actor?.actorId || "local-dev", actor?.actorName || "本地开发者", actor?.actorType || "human", cleanBody, now, now);
    const saved = {
      id,
      projectId,
      entityType,
      entityId,
      authorId: actor?.actorId || "local-dev",
      authorName: actor?.actorName || "本地开发者",
      authorType: actor?.actorType || "human",
      body: cleanBody,
      createdAt: now,
      updatedAt: now,
    };

    // Notify @mentioned handles and work item owner
    const recipients = new Set();
    for (const m of cleanBody.matchAll(/@([A-Za-z0-9_.-]{2,48})/g)) {
      if (m[1] && m[1] !== actor?.handle && m[1] !== actor?.actorId) {
        recipients.add(m[1]);
      }
    }
    if (entityType === "work_item") {
      const wi = this.db.prepare("SELECT assignee, title FROM work_items WHERE project_id = ? AND id = ?").get(projectId, entityId);
      if (wi?.assignee && wi.assignee !== "待认领" && wi.assignee !== actor?.actorName && wi.assignee !== actor?.handle) {
        recipients.add(wi.assignee);
      }
    }
    if (recipients.size === 0) {
      recipients.add("all");
    }
    for (const rcpt of recipients) {
      this.createNotification({
        workspaceId: actor?.workspaceId,
        projectId,
        recipientId: rcpt,
        title: `${saved.authorName} 评论了 ${entityType}:${entityId}`,
        body: cleanBody.slice(0, 140),
        entityType,
        entityId,
      });
    }

    this.emitChange(actor, projectId, null, "comment", id, "create", `发表评论`);
    return saved;
  }

  listActivity(projectId, limit = 50, actorType) {
    let sql = "SELECT * FROM activity_events WHERE project_id = ?";
    const args = [projectId];
    if (actorType) {
      sql += " AND actor_type = ?";
      args.push(actorType);
    }
    sql += " ORDER BY created_at DESC LIMIT ?";
    args.push(Math.min(200, Math.max(1, Number(limit) || 50)));
    return this.db.prepare(sql).all(...args).map((r) => ({
      id: r.id,
      workspaceId: r.workspace_id,
      projectId: r.project_id,
      entityType: r.entity_type,
      entityId: r.entity_id,
      action: r.action,
      summary: r.summary,
      actorType: r.actor_type,
      actorId: r.actor_id,
      actorName: r.actor_name,
      agentRunId: r.agent_run_id || null,
      diffBeforeJson: r.diff_before_json || null,
      diffAfterJson: r.diff_after_json || null,
      createdAt: r.created_at,
    }));
  }

  undoAgentRun(actor, projectId, runId) {
    const events = this.db
      .prepare("SELECT * FROM activity_events WHERE project_id = ? AND agent_run_id = ? ORDER BY created_at DESC, rowid DESC")
      .all(projectId, runId);
    let reverted = 0;
    const now = nowIso();
    for (const ev of events) {
      const before = safeJsonParse(ev.diff_before_json, null);
      const after = safeJsonParse(ev.diff_after_json, null);
      const et = ev.entity_type;
      if (et === "work_item") {
        if (before) {
          this.upsertWorkItem(actor, projectId, before, { silent: true });
        } else {
          this.db.prepare("UPDATE work_items SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
          this.deleteSearchIndex("work_item", ev.entity_id, projectId);
          if (after?.cycleId) this.recordCycleSnapshot(projectId, after.cycleId);
        }
        reverted++;
      } else if (et === "prd_block") {
        const eid = before?.epicId || after?.epicId;
        if (before && eid) {
          this.upsertPrdBlock(actor, projectId, eid, before, { silent: true });
          reverted++;
        } else if (!before) {
          this.db.prepare("UPDATE prd_blocks SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
          this.deleteSearchIndex("prd_block", ev.entity_id, projectId);
          reverted++;
        }
      } else if (et === "screen") {
        const eid = before?.epicId || after?.epicId;
        if (before && eid) {
          this.upsertScreen(actor, projectId, eid, before, "撤销 Agent 变更", { silent: true });
          reverted++;
        } else if (!before) {
          this.db.prepare("UPDATE screens SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
          this.deleteSearchIndex("screen", ev.entity_id, projectId);
          reverted++;
        }
      } else if (et === "cycle") {
        if (before) this.upsertCycle(actor, projectId, before, { silent: true });
        else this.db.prepare("UPDATE cycles SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
        reverted++;
      } else if (et === "module") {
        if (before) this.upsertModule(actor, projectId, before, { silent: true });
        else this.db.prepare("UPDATE modules SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
        reverted++;
      } else if (et === "intake") {
        if (before) this.upsertIntake(actor, projectId, before, { silent: true });
        else this.db.prepare("UPDATE intake_items SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
        reverted++;
      } else if (et === "test_case") {
        if (before) this.upsertTestCase(actor, projectId, before, { silent: true });
        else {
          this.db.prepare("UPDATE test_cases SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
          this.deleteSearchIndex("test_case", ev.entity_id, projectId);
        }
        reverted++;
      } else if (et === "api_request") {
        if (before && typeof this.upsertApiRequest === "function") {
          this.upsertApiRequest(actor, projectId, before, { silent: true });
        } else {
          this.db.prepare("UPDATE api_requests SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
        }
        reverted++;
      } else if (et === "pin") {
        const eid = before?.epicId || after?.epicId;
        if (before && eid) this.upsertPin(actor, projectId, eid, before, { silent: true });
        else this.db.prepare("DELETE FROM annotation_pins WHERE project_id = ? AND id = ?").run(projectId, ev.entity_id);
        reverted++;
      } else if (et === "edge") {
        const eid = before?.epicId || after?.epicId;
        if (before && eid) this.upsertEdge(actor, projectId, eid, before, { silent: true });
        else this.db.prepare("DELETE FROM flow_edges WHERE project_id = ? AND id = ?").run(projectId, ev.entity_id);
        reverted++;
      } else if (et === "canvas_block") {
        const eid = before?.epicId || after?.epicId;
        if (before && eid) {
          this.upsertCanvasBlock(actor, projectId, eid, before, { silent: true });
          reverted++;
        } else if (!before) {
          this.db.prepare("UPDATE canvas_blocks SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
          this.deleteSearchIndex("canvas_block", ev.entity_id, projectId);
          reverted++;
        }
      } else if (et === "canvas_board") {
        const eid = before?.epicId || after?.epicId;
        if (before && eid) {
          this.upsertCanvasBoard(actor, projectId, eid, before, { silent: true });
          reverted++;
        } else if (!before) {
          this.db.prepare("UPDATE canvas_boards SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
          reverted++;
        }
      }
    }
    this.emitChange(actor, projectId, null, "project", projectId, "undo", `撤销 Agent Run ${runId}（回滚 ${reverted} 项）`);
    return reverted;
  }

  listTrash(projectId) {
    const items = [];
    const tables = [
      ["work_item", "SELECT id, title, deleted_at FROM work_items WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["prd_block", "SELECT id, title, deleted_at FROM prd_blocks WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["screen", "SELECT id, title, deleted_at FROM screens WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["canvas_block", "SELECT id, title, deleted_at FROM canvas_blocks WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["canvas_board", "SELECT id, name AS title, deleted_at FROM canvas_boards WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["test_case", "SELECT id, title, deleted_at FROM test_cases WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["module", "SELECT id, name AS title, deleted_at FROM modules WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["cycle", "SELECT id, name AS title, deleted_at FROM cycles WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["api_request", "SELECT id, name AS title, deleted_at FROM api_requests WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["test_scenario", "SELECT id, name AS title, deleted_at FROM test_scenarios WHERE project_id = ? AND deleted_at IS NOT NULL"],
    ];
    for (const [entityType, sql] of tables) {
      for (const r of this.db.prepare(sql).all(projectId)) {
        items.push({ entityType, entityId: r.id, projectId, title: r.title, deletedAt: r.deleted_at });
      }
    }
    return items.sort((a, b) => String(b.deletedAt).localeCompare(String(a.deletedAt)));
  }

  restoreTrash(actor, projectId, entityType, entityId) {
    const map = {
      work_item: "work_items",
      prd_block: "prd_blocks",
      screen: "screens",
      canvas_block: "canvas_blocks",
      canvas_board: "canvas_boards",
      test_case: "test_cases",
      module: "modules",
      cycle: "cycles",
      api_request: "api_requests",
      api_collection: "api_collections",
      test_suite: "test_suites",
      test_plan: "test_plans",
      test_scenario: "test_scenarios",
    };
    const tbl = map[entityType];
    if (!tbl) throw httpErr(400, `Unsupported trash entityType: ${entityType}`);
    this.db.prepare(`UPDATE ${tbl} SET deleted_at = NULL, updated_at = ? WHERE project_id = ? AND id = ?`).run(nowIso(), projectId, entityId);

    // Re-index restored entity back into search_index & refresh cycle snapshot
    if (entityType === "work_item") {
      const r = this.db.prepare("SELECT * FROM work_items WHERE project_id = ? AND id = ?").get(projectId, entityId);
      if (r) {
        this.upsertSearchIndex("work_item", entityId, projectId, r.title, `${r.description || ""} ${r.repro_steps || ""}`);
        if (r.cycle_id) this.recordCycleSnapshot(projectId, r.cycle_id);
      }
    } else if (entityType === "prd_block") {
      const r = this.db.prepare("SELECT * FROM prd_blocks WHERE project_id = ? AND id = ?").get(projectId, entityId);
      if (r) this.upsertSearchIndex("prd_block", entityId, projectId, r.title, r.content || "");
    } else if (entityType === "screen") {
      const r = this.db.prepare("SELECT * FROM screens WHERE project_id = ? AND id = ?").get(projectId, entityId);
      if (r) this.upsertSearchIndex("screen", entityId, projectId, r.title, `${r.route || ""} ${r.summary || ""}`);
    } else if (entityType === "canvas_block") {
      const r = this.db.prepare("SELECT * FROM canvas_blocks WHERE project_id = ? AND id = ?").get(projectId, entityId);
      if (r) this.upsertSearchIndex("canvas_block", entityId, projectId, r.title || entityId, r.content || "");
    } else if (entityType === "test_case") {
      const r = this.db.prepare("SELECT * FROM test_cases WHERE project_id = ? AND id = ?").get(projectId, entityId);
      if (r) this.upsertSearchIndex("test_case", entityId, projectId, r.title, `${r.precondition || ""} ${r.expected || ""}`);
    }

    this.emitChange(actor, projectId, null, entityType, entityId, "restore", `从回收站恢复 ${entityType}:${entityId}`);
  }

  search(q, projectId, limit = 30, workspaceId = null) {
    const clean = String(q || "").trim();
    if (!clean) return [];
    const cap = Math.min(100, Math.max(1, Number(limit) || 30));
    const ws = workspaceId || this.defaultWorkspaceId();
    const hits = [];
    const seen = new Set();
    const pushRows = (rows) => {
      for (const r of rows) {
        const key = `${r.project_id}:${r.entity_type}:${r.entity_id}`;
        if (seen.has(key)) continue;
        seen.add(key);
        hits.push({
          entityType: r.entity_type,
          entityId: r.entity_id,
          projectId: r.project_id,
          title: r.title,
          snippet: r.snippet || "",
          updatedAt: r.updated_at,
        });
        if (hits.length >= cap) break;
      }
    };

    const hasCjk = /[\u4e00-\u9fff]/.test(clean);
    if (!hasCjk) {
      try {
        const ftsQ = clean.replace(/["'*()]/g, " ").trim();
        if (ftsQ) {
          const sql = projectId
            ? `SELECT s.entity_type, s.entity_id, s.project_id, s.title, substr(s.body,1,160) AS snippet, s.updated_at
               FROM search_index s
               JOIN projects p ON p.id = s.project_id
               WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND s.project_id = ? AND search_index MATCH ?
               LIMIT ?`
            : `SELECT s.entity_type, s.entity_id, s.project_id, s.title, substr(s.body,1,160) AS snippet, s.updated_at
               FROM search_index s
               JOIN projects p ON p.id = s.project_id
               WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND search_index MATCH ?
               LIMIT ?`;
          const rows = projectId
            ? this.db.prepare(sql).all(ws, projectId, `"${ftsQ}"`, cap)
            : this.db.prepare(sql).all(ws, `"${ftsQ}"`, cap);
          pushRows(rows);
        }
      } catch {
        // fallback to LIKE
      }
    }

    if (hits.length < cap) {
      const like = `%${clean}%`;
      const sql = projectId
        ? `SELECT s.entity_type, s.entity_id, s.project_id, s.title, substr(s.body,1,160) AS snippet, s.updated_at
           FROM search_index s
           JOIN projects p ON p.id = s.project_id
           WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND s.project_id = ? AND (s.title LIKE ? OR s.body LIKE ?)
           LIMIT ?`
        : `SELECT s.entity_type, s.entity_id, s.project_id, s.title, substr(s.body,1,160) AS snippet, s.updated_at
           FROM search_index s
           JOIN projects p ON p.id = s.project_id
           WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND (s.title LIKE ? OR s.body LIKE ?)
           LIMIT ?`;
      const rows = projectId
        ? this.db.prepare(sql).all(ws, projectId, like, like, cap)
        : this.db.prepare(sql).all(ws, like, like, cap);
      pushRows(rows);
    }
    return hits;
  }

  myWork(actor, { scope = "auto" } = {}) {
    const ws = actor?.workspaceId || this.defaultWorkspaceId();
    const allOpen = this.db
      .prepare(
        `SELECT w.* FROM work_items w
         JOIN projects p ON p.id = w.project_id
         WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND w.deleted_at IS NULL
           AND w.status NOT IN ('done','closed')
         ORDER BY w.updated_at DESC LIMIT 80`
      )
      .all(ws)
      .map((r) => this._rowToWorkItem(r));

    const actorAliases = new Set(
      [actor?.actorId, actor?.handle, actor?.actorName]
        .filter(Boolean)
        .map((s) => String(s).trim().toLowerCase())
    );
    const assignedWorkItems = allOpen.filter((w) => actorAliases.has(String(w.assignee || "").trim().toLowerCase()));
    const effectiveScope = scope === "mine" || scope === "all" ? scope : actor?.ssoAuthenticated ? "mine" : "all";
    const openWorkItems = effectiveScope === "mine" ? assignedWorkItems : allOpen.slice(0, 40);

    const pendingPrds = this.db
      .prepare(
        `SELECT b.* FROM prd_blocks b
         JOIN projects p ON p.id = b.project_id
         WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND b.deleted_at IS NULL
           AND b.status IN ('draft','in_review','stale')
         ORDER BY b.updated_at DESC LIMIT 30`
      )
      .all(ws)
      .map((r) => this._rowToPrdBlock(r));

    const recentAgentActivity = this.db
      .prepare(
        `SELECT * FROM activity_events
         WHERE workspace_id = ?
         ORDER BY created_at DESC LIMIT 25`
      )
      .all(ws)
      .map((r) => ({
        id: r.id,
        workspaceId: r.workspace_id,
        projectId: r.project_id,
        entityType: r.entity_type,
        entityId: r.entity_id,
        action: r.action,
        summary: r.summary,
        actorType: r.actor_type,
        actorId: r.actor_id,
        actorName: r.actor_name,
        agentRunId: r.agent_run_id || null,
        createdAt: r.created_at,
      }));
    const notifications = this.listNotifications(actor);
    return {
      scope: effectiveScope,
      assignedCount: assignedWorkItems.length,
      totalOpenCount: allOpen.length,
      assignedWorkItems,
      openWorkItems,
      pendingPrds,
      recentAgentActivity,
      notifications,
    };
  }

  _notificationRecipientKeys(actor) {
    const set = new Set(["all"]);
    for (const v of [actor?.actorId, actor?.handle, actor?.actorName]) {
      if (v && String(v).trim()) set.add(String(v).trim());
    }
    return Array.from(set);
  }

  listNotifications(actor) {
    const ws = actor?.workspaceId || this.defaultWorkspaceId();
    const keys = this._notificationRecipientKeys(actor);
    const placeholders = keys.map(() => "?").join(",");
    return this.db
      .prepare(
        `SELECT * FROM notifications
         WHERE workspace_id = ? AND recipient_id IN (${placeholders})
         ORDER BY created_at DESC LIMIT 50`
      )
      .all(ws, ...keys)
      .map((r) => ({
        id: r.id,
        workspaceId: r.workspace_id,
        projectId: r.project_id || null,
        recipientId: r.recipient_id,
        title: r.title,
        body: r.body,
        entityType: r.entity_type || null,
        entityId: r.entity_id || null,
        readAt: r.read_at || null,
        createdAt: r.created_at,
      }));
  }

  markNotificationsRead(actor, id) {
    const ws = actor?.workspaceId || this.defaultWorkspaceId();
    const keys = this._notificationRecipientKeys(actor);
    const placeholders = keys.map(() => "?").join(",");
    const now = nowIso();
    if (id) {
      this.db
        .prepare(`UPDATE notifications SET read_at = ? WHERE id = ? AND workspace_id = ? AND recipient_id IN (${placeholders})`)
        .run(now, id, ws, ...keys);
    } else {
      this.db
        .prepare(`UPDATE notifications SET read_at = ? WHERE workspace_id = ? AND recipient_id IN (${placeholders}) AND read_at IS NULL`)
        .run(now, ws, ...keys);
    }
  }

  generateTestCasesFromPrd(actor, projectId, epicId) {
    const ws = this.getWorkspace(projectId);
    const epic = ws.epics.find((e) => e.id === epicId);
    if (!epic) throw httpErr(404, `Epic not found: ${epicId}`);
    const derived = deriveTestCasesFromPrd(projectId, epicId, epic.prdBlocks, epic.testCases);
    const saved = derived.map((tc) => this.upsertTestCase(actor, projectId, tc, { silent: true }));
    if (saved.length > 0) {
      this.emitChange(actor, projectId, epicId, "test_case", epicId, "generate", `从 PRD 派生 ${saved.length} 条测试用例`);
    }
    return saved;
  }

  exportHandoffMarkdown(projectId, epicId) {
    const ws = this.getWorkspace(projectId);
    const eid = this.resolveEpicId(projectId, epicId);
    const epic = ws.epics.find((e) => e.id === eid);
    if (!epic) throw httpErr(404, `Epic not found: ${eid}`);
    return exportEpicHandoffMarkdown(ws.project, epic);
  }
}
