import crypto from "node:crypto";
import { nowIso } from "./logic.mjs";

export async function notifyAstmoraWorkflow(repo, eventType, extraPayload = {}) {
  const baseUrl = (process.env.ASTMORA_SERVER_URL || "").trim().replace(/\/+$/, "");
  if (!baseUrl) return { sent: false, reason: "no_astmora_server_url" };
  try {
    const bodyObj = {
      event_type: eventType,
      dispatch_mode: "tactical",
      plugin_id: "astmora-studio",
      timestamp: nowIso(),
      ...extraPayload,
    };
    const raw = JSON.stringify(bodyObj);
    const headers = { "Content-Type": "application/json" };
    const secret = (process.env.ASTMORA_PLUGIN_SECRET_ASTMORA_STUDIO || "").trim();
    if (secret) {
      const sig = crypto.createHmac("sha256", secret).update(raw).digest("hex");
      headers["X-Astmora-Signature-256"] = `sha256=${sig}`;
    }
    const ctrl = new AbortController();
    const t = setTimeout(() => ctrl.abort(), 4000);
    const resp = await fetch(`${baseUrl}/api/plugins/external/astmora-studio/events`, {
      method: "POST",
      headers,
      body: raw,
      signal: ctrl.signal,
    });
    clearTimeout(t);
    const text = await resp.text().catch(() => "");
    return { sent: resp.ok, status: resp.status, body: text.slice(0, 240) };
  } catch (err) {
    return { sent: false, error: String(err?.message || err) };
  }
}

export function attachAstmoraWorkflowBridge(repo) {
  const recentBridgeEvents = new Map();
  const shouldEmitBridge = (eventType, projId, windowMs = 20000) => {
    const key = `${eventType}:${projId}`;
    const now = Date.now();
    const prev = recentBridgeEvents.get(key) || 0;
    if (now - prev < windowMs) return false;
    recentBridgeEvents.set(key, now);
    return true;
  };
  repo.events.on("change", (ev) => {
    if (!ev || !ev.projectId) return;
    let proj;
    try {
      proj = repo.db
        .prepare("SELECT id, name, astmora_project_id, repo_path FROM projects WHERE id = ?")
        .get(ev.projectId);
    } catch {
      return;
    }
    if (!proj || !proj.astmora_project_id) return;
    const base = {
      studio_project_id: proj.id,
      project_name: proj.name,
      astmora_project_id: proj.astmora_project_id,
      project_slug: proj.astmora_project_id,
      repo_path: proj.repo_path || "",
      entity_type: ev.entityType,
      entity_id: ev.entityId,
      summary: ev.summary || "",
    };
    if (ev.entityType === "snapshot" && ev.action === "create") {
      if (shouldEmitBridge("prd.snapshot_frozen", proj.id, 15000)) {
        void notifyAstmoraWorkflow(repo, "prd.snapshot_frozen", base);
      }
    } else if (ev.entityType === "prd_block" && ev.action === "update") {
      try {
        const staleScreens = repo.db
          .prepare("SELECT id, title FROM screens WHERE project_id = ? AND stale = 1 AND deleted_at IS NULL")
          .all(proj.id);
        const staleItems = repo.db
          .prepare("SELECT id, title, item_type FROM work_items WHERE project_id = ? AND stale = 1 AND deleted_at IS NULL")
          .all(proj.id);
        if (
          (staleScreens.length > 0 || staleItems.length > 0) &&
          shouldEmitBridge("prd.changed_stale", proj.id, 20000)
        ) {
          void notifyAstmoraWorkflow(repo, "prd.changed_stale", {
            ...base,
            stale_screens: staleScreens,
            stale_work_items: staleItems,
          });
        }
      } catch {
        // ignore workflow bridge errors
      }
    } else if (ev.entityType === "work_item" && (ev.action === "create" || ev.action === "update")) {
      try {
        const wi = repo.db
          .prepare("SELECT id, item_type, title, status, priority FROM work_items WHERE project_id = ? AND id = ?")
          .get(proj.id, ev.entityId);
        if (
          wi &&
          wi.item_type === "bug" &&
          (wi.status === "active" || wi.status === "confirmed" || wi.status === "todo" || wi.status === "open")
        ) {
          const evName = ev.action === "create" ? "bug.created" : "bug.reopened";
          if (shouldEmitBridge(`${evName}:${wi.id}`, proj.id, 15000)) {
            void notifyAstmoraWorkflow(repo, evName, {
              ...base,
              bug_id: wi.id,
              bug_title: wi.title,
              bug_status: wi.status,
              priority: wi.priority,
            });
          }
        }
      } catch {
        // ignore workflow bridge errors
      }
    }
  });
}
