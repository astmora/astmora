use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use chrono::{Duration, Local, NaiveDate, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};
use uuid::Uuid;

use astmora_core::domain::{open_shared_in_memory, SharedSqlite};

use crate::issues::{
    infer_workflow_stage_from_list_name, is_active_status, is_terminal_status, kind_clause,
    normalize_kind, normalize_status, status_clause, workflow_stage_for_status,
};

use super::models::*;

#[derive(Clone)]
pub struct ProjectStore {
    conn: SharedSqlite,
}

fn now_ts() -> String {
    Utc::now().to_rfc3339()
}

fn today_local() -> NaiveDate {
    Local::now().date_naive()
}

fn short_id(prefix: &str) -> String {
    let raw = Uuid::new_v4().simple().to_string();
    format!("{prefix}_{}", &raw[..12])
}

fn bool_to_i64(v: bool) -> i64 {
    if v {
        1
    } else {
        0
    }
}

fn i64_to_bool(v: i64) -> bool {
    v != 0
}

fn sanitize_date(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let prefix = if trimmed.len() >= 10 {
        &trimmed[..10]
    } else {
        trimmed
    };
    if NaiveDate::parse_from_str(prefix, "%Y-%m-%d").is_ok() {
        prefix.to_owned()
    } else {
        String::new()
    }
}

fn status_is_done(meta: &ProjectMeta, finish_status: &str) -> bool {
    match meta.finish_type.as_str() {
        "taskStatus" => matches!(finish_status, "finished" | "closed"),
        "taskBug" => matches!(finish_status, "fixed" | "closed"),
        "custom" => meta
            .custom_statuses
            .iter()
            .find(|s| s.id == finish_status)
            .map(|s| s.is_done)
            .unwrap_or(false),
        _ => finish_status == "done",
    }
}

fn default_open_status(meta: &ProjectMeta) -> String {
    match meta.finish_type.as_str() {
        "taskStatus" => "ready".to_owned(),
        "taskBug" => "new".to_owned(),
        "custom" => meta
            .custom_statuses
            .iter()
            .find(|s| s.is_default)
            .or_else(|| meta.custom_statuses.iter().find(|s| !s.is_done))
            .map(|s| s.id.clone())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn default_done_status(meta: &ProjectMeta) -> String {
    match meta.finish_type.as_str() {
        "taskStatus" => "finished".to_owned(),
        "taskBug" => "closed".to_owned(),
        "custom" => meta
            .custom_statuses
            .iter()
            .rev()
            .find(|s| s.is_done)
            .map(|s| s.id.clone())
            .unwrap_or_default(),
        _ => "done".to_owned(),
    }
}

fn sync_completion(
    meta: &ProjectMeta,
    completed_opt: Option<bool>,
    finish_status_opt: Option<&str>,
    cur_completed: bool,
    cur_finish_status: &str,
    cur_completed_at: &str,
) -> (bool, String, String) {
    let mut next_completed = cur_completed;
    let mut next_status = cur_finish_status.to_owned();

    if let Some(fs) = finish_status_opt {
        next_status = fs.trim().to_owned();
        if meta.finish_type == "taskCheck" {
            if let Some(c) = completed_opt {
                next_completed = c;
            } else {
                next_completed = next_status == "done";
            }
        } else {
            next_completed = status_is_done(meta, &next_status);
        }
    } else if let Some(c) = completed_opt {
        next_completed = c;
        if c {
            if !status_is_done(meta, &next_status) {
                next_status = default_done_status(meta);
            }
        } else if status_is_done(meta, &next_status) || next_status == "done" {
            next_status = default_open_status(meta);
        }
    }

    let next_completed_at = if next_completed {
        if cur_completed && !cur_completed_at.is_empty() {
            cur_completed_at.to_owned()
        } else {
            now_ts()
        }
    } else {
        String::new()
    };

    (next_completed, next_status, next_completed_at)
}

fn parse_meta(raw: &str) -> ProjectMeta {
    if raw.trim().is_empty() {
        return ProjectMeta::default();
    }
    let mut meta: ProjectMeta = serde_json::from_str::<ProjectMeta>(raw).unwrap_or_default();
    ensure_roadmap_app(&mut meta);
    meta
}

/// 工单 #45 · M2-E1：存量项目的 `meta_json` 持久化了旧版 apps 列表（无 roadmap 视图）。
/// 读取时幂等补齐「路线图」页签（不破坏用户自定义排序；仅当 apps 非空且缺 roadmap 时
/// 插在 analysis 之后）。新项目由 `default_apps()` 直接生成。
#[cfg(test)]
pub(crate) fn ensure_roadmap_app_for_test(raw: &str) -> ProjectMeta {
    let mut meta: ProjectMeta = serde_json::from_str::<ProjectMeta>(raw).unwrap_or_default();
    ensure_roadmap_app(&mut meta);
    meta
}

fn ensure_roadmap_app(meta: &mut ProjectMeta) {
    if meta.apps.is_empty() {
        return;
    }
    if meta.apps.iter().any(|a| a.app_type == "roadmap") {
        return;
    }
    let pos = meta
        .apps
        .iter()
        .position(|a| a.app_type == "analysis")
        .map(|p| p + 1)
        .unwrap_or(meta.apps.len());
    meta.apps.insert(
        pos,
        ProjectAppConfig {
            app_type: "roadmap".to_owned(),
            label: "路线图".to_owned(),
        },
    );
}

fn normalize_workspace_filter(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty() && *s != "all")
}

fn normalize_workspace_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "all" {
        DEFAULT_WORKSPACE_ID.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn row_to_workspace(row: &Row<'_>) -> rusqlite::Result<ProjectWorkspace> {
    Ok(ProjectWorkspace {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        icon: row.get(3)?,
        color: row.get(4)?,
        is_default: i64_to_bool(row.get(5)?),
        sort_order: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
        project_count: row.get(9)?,
    })
}

fn row_to_group(row: &Row<'_>) -> rusqlite::Result<ProjectGroup> {
    let ws: String = row.get(7).unwrap_or_default();
    Ok(ProjectGroup {
        id: row.get(0)?,
        workspace_id: if ws.trim().is_empty() {
            DEFAULT_WORKSPACE_ID.to_owned()
        } else {
            ws
        },
        name: row.get(1)?,
        description: row.get(2)?,
        parent_id: row.get(3)?,
        sort_order: row.get(4)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

fn row_to_project(row: &Row<'_>) -> rusqlite::Result<Project> {
    let meta_json: String = row.get(11)?;
    let ws: String = row.get(17).unwrap_or_default();
    let owner_agent_id: String = row.get(18).unwrap_or_default();
    let git_url: String = row.get(19).unwrap_or_default();
    let chat_group_id: String = row.get(20).unwrap_or_default();
    let reviewer_agent_id: String = row.get(21).unwrap_or_default();
    let is_template = i64_to_bool(row.get(6)?);
    Ok(Project {
        id: row.get(0)?,
        workspace_id: if ws.trim().is_empty() && !is_template {
            DEFAULT_WORKSPACE_ID.to_owned()
        } else {
            ws
        },
        name: row.get(1)?,
        description: row.get(2)?,
        group_id: row.get(3)?,
        status: row.get(4)?,
        is_todo: i64_to_bool(row.get(5)?),
        is_template,
        template_category: row.get(7)?,
        starred: i64_to_bool(row.get(8)?),
        workspace_dir: row.get(9)?,
        git_url,
        owner_agent_id,
        reviewer_agent_id,
        chat_group_id,
        cover: row.get(10)?,
        meta: parse_meta(&meta_json),
        background: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
        task_total: row.get(15)?,
        task_done: row.get(16)?,
    })
}

fn row_to_list(row: &Row<'_>) -> rusqlite::Result<ProjectList> {
    Ok(ProjectList {
        id: row.get(0)?,
        project_id: row.get(1)?,
        name: row.get(2)?,
        color: row.get(3)?,
        workflow_stage: row.get(4)?,
        sort_order: row.get(5)?,
        collapsed: i64_to_bool(row.get(6)?),
        status: row.get(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

fn row_to_task(row: &Row<'_>) -> rusqlite::Result<ProjectTask> {
    let participants_raw: String = row.get(22)?;
    let tags_raw: String = row.get(28)?;
    let custom_raw: String = row.get(29)?;
    Ok(ProjectTask {
        id: row.get(0)?,
        seq: row.get(1)?,
        project_id: row.get(2)?,
        project_name: row.get(3)?,
        project_slug: row.get(4)?,
        list_id: row.get(5)?,
        parent_id: row.get(6)?,
        title: row.get(7)?,
        description: row.get(8)?,
        status: row.get(9)?,
        kind: row.get(10)?,
        workflow_status: row.get(11)?,
        source: row.get(12)?,
        handler: row.get(13)?,
        window_id: row.get(14)?,
        note: row.get(15)?,
        blocked_by: row.get(16)?,
        duplicate_of: row.get(17)?,
        completed: i64_to_bool(row.get(18)?),
        finish_status: row.get(19)?,
        priority: row.get(20)?,
        owner: row.get(21)?,
        participants: serde_json::from_str(&participants_raw).unwrap_or_default(),
        start_date: row.get(23)?,
        due_date: row.get(24)?,
        plan_hours: row.get(25)?,
        actual_hours: row.get(26)?,
        progress: row.get(27)?,
        tags: serde_json::from_str(&tags_raw).unwrap_or_default(),
        custom_values: serde_json::from_str(&custom_raw).unwrap_or_default(),
        cover_file: row.get(30)?,
        sort_order: row.get(31)?,
        linked_agent_id: row.get(32)?,
        linked_session_id: row.get(33)?,
        created_at: row.get(34)?,
        updated_at: row.get(35)?,
        completed_at: row.get(36)?,
        subtask_total: row.get(37)?,
        subtask_done: row.get(38)?,
        attachment_count: row.get(39)?,
        comment_count: row.get(40)?,
    })
}

fn row_to_task_event(row: &Row<'_>) -> rusqlite::Result<ProjectTaskEvent> {
    Ok(ProjectTaskEvent {
        id: row.get(0)?,
        task_id: row.get(1)?,
        task_seq: row.get(2)?,
        actor: row.get(3)?,
        verb: row.get(4)?,
        from_status: row.get(5)?,
        to_status: row.get(6)?,
        note: row.get(7)?,
        related_seq: row.get(8)?,
        created_at: row.get(9)?,
    })
}

const LIST_SELECT_SQL: &str = "
SELECT id, project_id, name, color, workflow_stage, sort_order, collapsed, status, created_at, updated_at
FROM project_lists";

const PROJECT_SELECT_SQL: &str = "
SELECT p.id, p.name, p.description, p.group_id, p.status, p.is_todo, p.is_template,
       p.template_category, p.starred, p.workspace_dir, p.cover, p.meta_json, p.background,
       p.created_at, p.updated_at,
       (SELECT COUNT(*) FROM project_tasks t WHERE t.project_id = p.id AND t.status = 'active' AND t.parent_id = ''),
       (SELECT COUNT(*) FROM project_tasks t WHERE t.project_id = p.id AND t.status = 'active' AND t.parent_id = '' AND t.completed = 1),
       p.workspace_id,
       p.owner_agent_id,
       p.git_url,
       p.chat_group_id,
       p.reviewer_agent_id
FROM projects p";

const TASK_SELECT_COLUMNS: &str = "
       t.id, t.seq, t.project_id, COALESCE(p.name, ''), COALESCE(p.slug, ''), t.list_id, t.parent_id,
       t.title, t.description, t.status, t.kind, t.workflow_status, t.source, t.handler, t.window_id,
       t.note, t.blocked_by, t.duplicate_of, t.completed, t.finish_status, t.priority, t.owner,
       t.participants_json, t.start_date, t.due_date, t.plan_hours, t.actual_hours, t.progress,
       t.tags_json, t.custom_values_json, t.cover_file, t.sort_order,
       t.linked_agent_id, t.linked_session_id, t.created_at, t.updated_at, t.completed_at,
       (SELECT COUNT(*) FROM project_tasks s WHERE s.parent_id = t.id AND s.status = 'active'),
       (SELECT COUNT(*) FROM project_tasks s WHERE s.parent_id = t.id AND s.status = 'active' AND s.completed = 1),
       (SELECT COUNT(*) FROM project_task_attachments a WHERE a.task_id = t.id),
       (SELECT COUNT(*) FROM project_task_comments c WHERE c.task_id = t.id)";

const TASK_SELECT_SQL: &str = "
SELECT t.id, t.seq, t.project_id, COALESCE(p.name, ''), COALESCE(p.slug, ''), t.list_id, t.parent_id,
       t.title, t.description, t.status, t.kind, t.workflow_status, t.source, t.handler, t.window_id,
       t.note, t.blocked_by, t.duplicate_of, t.completed, t.finish_status, t.priority, t.owner,
       t.participants_json, t.start_date, t.due_date, t.plan_hours, t.actual_hours, t.progress,
       t.tags_json, t.custom_values_json, t.cover_file, t.sort_order,
       t.linked_agent_id, t.linked_session_id, t.created_at, t.updated_at, t.completed_at,
       (SELECT COUNT(*) FROM project_tasks s WHERE s.parent_id = t.id AND s.status = 'active'),
       (SELECT COUNT(*) FROM project_tasks s WHERE s.parent_id = t.id AND s.status = 'active' AND s.completed = 1),
       (SELECT COUNT(*) FROM project_task_attachments a WHERE a.task_id = t.id),
       (SELECT COUNT(*) FROM project_task_comments c WHERE c.task_id = t.id)
FROM project_tasks t
LEFT JOIN projects p ON p.id = t.project_id";

impl ProjectStore {
    pub fn open(path: &Path) -> Result<Self, String> {
        let conn = Connection::open(path)
            .map_err(|e| format!("open projects.db '{}': {e}", path.display()))?;
        Self::from_shared(Arc::new(Mutex::new(conn)), None)
    }

    pub fn in_memory() -> Result<Self, String> {
        let shared = open_shared_in_memory().map_err(|e| e.to_string())?;
        Self::from_shared(shared, None)
    }

    pub fn shared_db(&self) -> SharedSqlite {
        self.conn.clone()
    }

    pub(crate) fn shared_conn(&self) -> &SharedSqlite {
        &self.conn
    }

    /// Open `ProjectStore` directly on Astmora's unified SQLite database (`astmora.db`).
    /// When `legacy_projects_db` points to an older standalone `projects.db`, migrates project
    /// metadata tables and rebuilds unified task tables cleanly.
    pub fn from_shared(
        conn: SharedSqlite,
        legacy_projects_db: Option<&Path>,
    ) -> Result<Self, String> {
        {
            let guard = conn.lock().unwrap_or_else(|e| e.into_inner());
            Self::init_schema_on(&guard)?;
            if let Some(legacy_path) = legacy_projects_db {
                Self::migrate_legacy_projects_db(&guard, legacy_path)?;
            }
            Self::backfill_project_slugs(&guard);
            Self::ensure_lists_for_existing_projects(&guard)?;
        }

        let store = Self { conn };
        store.ensure_default_workspaces()?;
        store.seed_defaults()?;
        {
            let guard = store.conn.lock().unwrap_or_else(|e| e.into_inner());
            Self::backfill_project_slugs(&guard);
            Self::upgrade_engineering_templates_testcase(&guard);
            Self::ensure_lists_for_existing_projects(&guard)?;
        }
        Ok(store)
    }

    fn init_schema_on(conn: &Connection) -> Result<(), String> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             PRAGMA busy_timeout=5000;",
        )
        .map_err(|e| format!("init projects pragmas: {e}"))?;

        let has_work_issues: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='work_issues')",
                [],
                |r| r.get(0),
            )
            .unwrap_or(false);
        let task_cols = Self::table_columns(conn, "main", "project_tasks");
        let list_cols = Self::table_columns(conn, "main", "project_lists");
        let legacy_tasks = !task_cols.is_empty()
            && (!task_cols.iter().any(|c| c == "seq")
                || !task_cols.iter().any(|c| c == "workflow_status"));
        let legacy_lists =
            !list_cols.is_empty() && !list_cols.iter().any(|c| c == "workflow_stage");

        // 2026-12-08 数据毁灭事故根因：旧 slot 二进制滞留使 work_issues 表被重建后，
        // 本分支在健康 v2 表族存在时也无条件 DROP 全部任务表（含活跃数据）。
        // 修复：健康新表 + 旧 work_issues 表共存时不再连带 DROP（仅隔离 quarantine），
        // 且任何 DROP 前必须先做时间戳备份（VACUUM INTO，见 backup_before_drop），
        // 备份失败 fail-safe 拒绝启动——杜绝「删而不备」（#70 防再发，2026-12-08 落实）。
        let unified_tasks_healthy = task_cols.iter().any(|c| c == "seq")
            && task_cols.iter().any(|c| c == "workflow_status");
        let has_unified_row = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM main.project_tasks LIMIT 1)",
                [],
                |r| r.get(0),
            )
            .unwrap_or(false);
        let quarantine_only = has_work_issues
            && !legacy_tasks
            && !legacy_lists
            && unified_tasks_healthy
            && has_unified_row;
        if quarantine_only {
            // 健康新统一表 + 残留 work_issues：只隔离旧表，绝不清空活跃任务数据。
            // 注意：标识符必须加引号且时间戳用下划线（连字符是非法未加引号标识符，
            // 曾导致 RENAME 静默失败、旧表名原封残留）。
            let ts = chrono::Utc::now().format("%Y%m%d_%H%M%S");
            let renamed_issues = conn
                .execute_batch(&format!(
                    "ALTER TABLE work_issues RENAME TO \"_quarantine_work_issues_{ts}\";"
                ))
                .is_ok();
            let renamed_events = conn
                .execute_batch(&format!(
                    "ALTER TABLE IF EXISTS work_issue_events RENAME TO \"_quarantine_work_issue_events_{ts}\";"
                ))
                .is_ok();
            tracing::warn!(
                renamed_issues,
                renamed_events,
                "detected residual work_issues table alongside healthy unified tasks; \
                 quarantined (renamed) instead of destructive DROP"
            );
        } else if has_work_issues || legacy_tasks || legacy_lists {
            // #70 防再发（L480 注释承诺的落实）：任何 DROP 前必须先做时间戳备份
            // （VACUUM INTO）。备份失败 → fail-safe 拒绝启动（绝不无备份删数据）；
            // in-memory 测试库跳过备份（无文件可备份，也不存在真实数据可毁）。
            match Self::backup_before_drop(conn) {
                Ok(Some(backup_path)) => {
                    tracing::warn!(
                        backup = %backup_path.display(),
                        "legacy task-table DROP branch triggered: full pre-drop backup taken"
                    );
                }
                Ok(None) => {}
                Err(err) => {
                    return Err(format!(
                        "legacy DROP guard: pre-drop backup failed, refusing destructive \
                         cleanup: {err}"
                    ));
                }
            }
            let _ = conn.execute_batch(
                "PRAGMA foreign_keys=OFF;
                 DROP TABLE IF EXISTS work_issue_events;
                 DROP TABLE IF EXISTS work_issues;
                 DROP TABLE IF EXISTS project_task_events;
                 DROP TABLE IF EXISTS project_task_desc_versions;
                 DROP TABLE IF EXISTS project_task_comments;
                 DROP TABLE IF EXISTS project_task_attachments;
                 DROP TABLE IF EXISTS project_task_links;
                 DROP TABLE IF EXISTS project_tasks;
                 DROP TABLE IF EXISTS project_lists;
                 DROP TABLE IF EXISTS task_seq_allocator;
                 PRAGMA foreign_keys=ON;",
            );
            let _ = conn.execute("DELETE FROM project_activities", []);
            let _ = conn.execute("UPDATE project_test_run_items SET bug_task_id = ''", []);
            tracing::info!(
                has_work_issues,
                legacy_tasks,
                legacy_lists,
                "cleaned up legacy work_issues / project_tasks tables for unified task store"
            );
        }

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS project_workspaces (
                 id TEXT PRIMARY KEY,
                 name TEXT NOT NULL,
                 description TEXT NOT NULL DEFAULT '',
                 icon TEXT NOT NULL DEFAULT 'user',
                 color TEXT NOT NULL DEFAULT 'blue',
                 is_default INTEGER NOT NULL DEFAULT 0,
                 sort_order INTEGER NOT NULL DEFAULT 0,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS project_groups (
                 id TEXT PRIMARY KEY,
                 workspace_id TEXT NOT NULL DEFAULT 'ws_personal',
                 name TEXT NOT NULL,
                 description TEXT NOT NULL DEFAULT '',
                 parent_id TEXT NOT NULL DEFAULT '',
                 sort_order INTEGER NOT NULL DEFAULT 0,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS projects (
                 id TEXT PRIMARY KEY,
                 workspace_id TEXT NOT NULL DEFAULT 'ws_personal',
                 name TEXT NOT NULL,
                 description TEXT NOT NULL DEFAULT '',
                 group_id TEXT NOT NULL DEFAULT '',
                 status TEXT NOT NULL DEFAULT 'active',
                 is_todo INTEGER NOT NULL DEFAULT 0,
                 is_template INTEGER NOT NULL DEFAULT 0,
                 template_category TEXT NOT NULL DEFAULT '',
                 starred INTEGER NOT NULL DEFAULT 0,
                 workspace_dir TEXT NOT NULL DEFAULT '',
                 git_url TEXT NOT NULL DEFAULT '',
                 owner_agent_id TEXT NOT NULL DEFAULT '',
                 reviewer_agent_id TEXT NOT NULL DEFAULT '',
                 slug TEXT NOT NULL DEFAULT '',
                 autonomy_json TEXT NOT NULL DEFAULT '{}',
                 chat_group_id TEXT NOT NULL DEFAULT '',
                 cover TEXT NOT NULL DEFAULT '',
                 meta_json TEXT NOT NULL DEFAULT '{}',
                 background TEXT NOT NULL DEFAULT '',
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS task_seq_allocator (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT
             );
             CREATE TABLE IF NOT EXISTS project_lists (
                 id TEXT PRIMARY KEY,
                 project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                 name TEXT NOT NULL,
                 color TEXT NOT NULL DEFAULT '',
                 workflow_stage TEXT NOT NULL DEFAULT 'open',
                 sort_order INTEGER NOT NULL DEFAULT 0,
                 collapsed INTEGER NOT NULL DEFAULT 0,
                 status TEXT NOT NULL DEFAULT 'active',
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS project_tasks (
                 id TEXT PRIMARY KEY,
                 seq INTEGER UNIQUE NOT NULL,
                 project_id TEXT NOT NULL DEFAULT '',
                 list_id TEXT NOT NULL DEFAULT '',
                 parent_id TEXT NOT NULL DEFAULT '',
                 title TEXT NOT NULL,
                 description TEXT NOT NULL DEFAULT '',
                 status TEXT NOT NULL DEFAULT 'active',
                 kind TEXT NOT NULL DEFAULT 'requirement',
                 workflow_status TEXT NOT NULL DEFAULT 'open',
                 source TEXT NOT NULL DEFAULT 'user',
                 handler TEXT NOT NULL DEFAULT '',
                 window_id TEXT NOT NULL DEFAULT '',
                 note TEXT NOT NULL DEFAULT '',
                 blocked_by INTEGER,
                 duplicate_of INTEGER,
                 completed INTEGER NOT NULL DEFAULT 0,
                 finish_status TEXT NOT NULL DEFAULT '',
                 priority TEXT NOT NULL DEFAULT 'normal',
                 owner TEXT NOT NULL DEFAULT '',
                 participants_json TEXT NOT NULL DEFAULT '[]',
                 start_date TEXT NOT NULL DEFAULT '',
                 due_date TEXT NOT NULL DEFAULT '',
                 plan_hours REAL NOT NULL DEFAULT 0.0,
                 actual_hours REAL NOT NULL DEFAULT 0.0,
                 progress INTEGER NOT NULL DEFAULT 0,
                 tags_json TEXT NOT NULL DEFAULT '[]',
                 custom_values_json TEXT NOT NULL DEFAULT '{}',
                 cover_file TEXT NOT NULL DEFAULT '',
                 sort_order INTEGER NOT NULL DEFAULT 0,
                 linked_agent_id TEXT NOT NULL DEFAULT '',
                 linked_session_id TEXT NOT NULL DEFAULT '',
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 completed_at TEXT NOT NULL DEFAULT ''
             );
             CREATE UNIQUE INDEX IF NOT EXISTS idx_proj_tasks_seq ON project_tasks(seq);
             CREATE INDEX IF NOT EXISTS idx_proj_tasks_workflow ON project_tasks(workflow_status, updated_at DESC);
             CREATE INDEX IF NOT EXISTS idx_proj_tasks_project ON project_tasks(project_id, status, sort_order);
             CREATE INDEX IF NOT EXISTS idx_proj_tasks_list ON project_tasks(list_id, parent_id, sort_order);
             CREATE INDEX IF NOT EXISTS idx_proj_tasks_due ON project_tasks(due_date);
             CREATE TABLE IF NOT EXISTS project_task_events (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 task_id TEXT NOT NULL REFERENCES project_tasks(id) ON DELETE CASCADE,
                 task_seq INTEGER NOT NULL,
                 actor TEXT NOT NULL DEFAULT 'user',
                 verb TEXT NOT NULL,
                 from_status TEXT NOT NULL DEFAULT '',
                 to_status TEXT NOT NULL DEFAULT '',
                 note TEXT NOT NULL DEFAULT '',
                 related_seq INTEGER,
                 created_at TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_proj_task_events_task ON project_task_events(task_id, id ASC);
             CREATE INDEX IF NOT EXISTS idx_proj_task_events_seq ON project_task_events(task_seq, id ASC);
             CREATE TABLE IF NOT EXISTS project_task_links (
                 id TEXT PRIMARY KEY,
                 project_id TEXT NOT NULL DEFAULT '',
                 source_task_id TEXT NOT NULL REFERENCES project_tasks(id) ON DELETE CASCADE,
                 target_task_id TEXT NOT NULL REFERENCES project_tasks(id) ON DELETE CASCADE,
                 link_type TEXT NOT NULL DEFAULT 'FS',
                 created_at TEXT NOT NULL,
                 UNIQUE(project_id, source_task_id, target_task_id, link_type)
             );
             CREATE TABLE IF NOT EXISTS project_task_attachments (
                 id TEXT PRIMARY KEY,
                 project_id TEXT NOT NULL DEFAULT '',
                 task_id TEXT NOT NULL REFERENCES project_tasks(id) ON DELETE CASCADE,
                 file_path TEXT NOT NULL,
                 file_name TEXT NOT NULL,
                 file_size INTEGER NOT NULL DEFAULT 0,
                 is_cover INTEGER NOT NULL DEFAULT 0,
                 created_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS project_task_comments (
                 id TEXT PRIMARY KEY,
                 project_id TEXT NOT NULL DEFAULT '',
                 task_id TEXT NOT NULL REFERENCES project_tasks(id) ON DELETE CASCADE,
                 author TEXT NOT NULL DEFAULT '你',
                 content TEXT NOT NULL,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS project_task_desc_versions (
                 id TEXT PRIMARY KEY,
                 task_id TEXT NOT NULL REFERENCES project_tasks(id) ON DELETE CASCADE,
                 content TEXT NOT NULL,
                 author TEXT NOT NULL DEFAULT '你',
                 created_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS project_activities (
                 id TEXT PRIMARY KEY,
                 project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                 task_id TEXT NOT NULL DEFAULT '',
                 actor TEXT NOT NULL DEFAULT '你',
                 action_type TEXT NOT NULL,
                 summary TEXT NOT NULL,
                 detail_json TEXT NOT NULL DEFAULT '{}',
                 created_at TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_proj_act_proj ON project_activities(project_id, created_at DESC);",
        )
        .map_err(|e| format!("init projects schema: {e}"))?;

        let _ = conn.execute(
            "ALTER TABLE project_groups ADD COLUMN workspace_id TEXT NOT NULL DEFAULT 'ws_personal'",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE projects ADD COLUMN workspace_id TEXT NOT NULL DEFAULT 'ws_personal'",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE projects ADD COLUMN owner_agent_id TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE projects ADD COLUMN git_url TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE projects ADD COLUMN slug TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE projects ADD COLUMN reviewer_agent_id TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE projects ADD COLUMN autonomy_json TEXT NOT NULL DEFAULT '{}'",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE projects ADD COLUMN chat_group_id TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "UPDATE project_groups SET workspace_id = 'ws_personal' WHERE workspace_id = ''",
            [],
        );
        let _ = conn.execute(
            "UPDATE projects SET workspace_id = 'ws_personal' WHERE workspace_id = '' AND is_template = 0",
            [],
        );
        super::testcases::init_schema_on(conn)?;
        Ok(())
    }

    /// #70 防再发：legacy DROP 分支的前置全库时间戳备份（落实 L480 注释承诺）。
    ///
    /// - 通过 `PRAGMA database_list` 解析 main 库文件路径；in-memory 库返回 `None`
    ///   （无文件可备、无真实数据可毁，测试路径不受影响）。
    /// - 备份目标：与主库同目录（同文件系统，保证可写）的
    ///   `<db_stem>.pre-drop-<UTC 时间戳>.db`，幂等防覆盖。
    /// - `VACUUM INTO` 生成紧凑完整快照（含全部表数据）。**备份失败返回 Err**，
    ///   调用方 fail-safe 拒绝执行 DROP——宁可启动失败也不无备份删数据。
    fn backup_before_drop(conn: &Connection) -> Result<Option<PathBuf>, String> {
        let main_file: Option<String> = conn
            .query_row("PRAGMA database_list", [], |row| {
                let db_name: String = row.get(1)?;
                let file: String = row.get(2)?;
                if db_name == "main" && !file.is_empty() {
                    Ok(Some(file))
                } else {
                    Ok(None)
                }
            })
            .unwrap_or(None);
        let Some(db_path) = main_file else {
            return Ok(None);
        };
        let db_path = PathBuf::from(db_path);
        let Some(dir) = db_path.parent() else {
            return Ok(None);
        };
        let stem = db_path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "astmora".to_owned());
        let ts = chrono::Utc::now().format("%Y%m%d_%H%M%S");
        let backup_path = dir.join(format!("{stem}.pre-drop-{ts}.db"));
        // WAL 模式下 VACUUM INTO 会输出一致的完整快照；但目标路径已存在时会失败，
        // 用微秒级后缀兜底防同秒撞名。
        let backup_path = if backup_path.exists() {
            let us = chrono::Utc::now().timestamp_subsec_micros();
            dir.join(format!("{stem}.pre-drop-{ts}_{us}.db"))
        } else {
            backup_path
        };
        conn.execute_batch(&format!(
            "VACUUM INTO '{}';",
            backup_path.display().to_string().replace('\'', "''")
        ))
        .map_err(|e| format!("VACUUM INTO '{}' failed: {e}", backup_path.display()))?;
        Ok(Some(backup_path))
    }

    fn ensure_lists_for_existing_projects(conn: &Connection) -> Result<(), String> {
        let missing: Vec<(String, bool)> = {
            let mut stmt = conn
                .prepare(
                    "SELECT p.id, p.is_todo
                     FROM projects p
                     WHERE p.is_template = 0
                       AND NOT EXISTS (SELECT 1 FROM project_lists l WHERE l.project_id = p.id)",
                )
                .map_err(|e| e.to_string())?;
            let iter = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, i64_to_bool(r.get(1)?))))
                .map_err(|e| e.to_string())?;
            iter.flatten().collect()
        };
        let now = now_ts();
        for (pid, is_todo) in missing {
            let defaults: &[(&str, &str, &str)] = if is_todo {
                &[
                    ("待办", "blue", "open"),
                    ("进行中", "orange", "handling"),
                    ("已完成", "green", "done"),
                ]
            } else {
                &[
                    ("规划池", "grey", "backlog"),
                    ("待办", "blue", "open"),
                    ("进行中", "orange", "handling"),
                    ("待验收", "purple", "review"),
                    ("已完成", "green", "done"),
                ]
            };
            for (idx, (name, color, stage)) in defaults.iter().enumerate() {
                conn.execute(
                    "INSERT INTO project_lists (id, project_id, name, color, workflow_stage, sort_order, collapsed, status, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 'active', ?7, ?7)",
                    params![short_id("list"), &pid, name, color, stage, idx as i64, &now],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    fn allocate_seq(conn: &Connection) -> Result<i64, String> {
        conn.execute("INSERT INTO task_seq_allocator DEFAULT VALUES", [])
            .map_err(|e| e.to_string())?;
        Ok(conn.last_insert_rowid())
    }

    fn upgrade_engineering_templates_testcase(conn: &Connection) {
        for tpl_id in ["tpl_scrum", "tpl_bugtracker"] {
            let Ok(Some(raw)) = conn
                .query_row(
                    "SELECT meta_json FROM projects WHERE id = ?1",
                    params![tpl_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            else {
                continue;
            };
            let mut meta = parse_meta(&raw);
            if !meta.apps.iter().any(|a| a.app_type == "testcase") {
                ensure_testcase_app(&mut meta);
                if let Ok(encoded) = serde_json::to_string(&meta) {
                    let _ = conn.execute(
                        "UPDATE projects SET meta_json = ?2 WHERE id = ?1",
                        params![tpl_id, encoded],
                    );
                }
            }
        }
    }

    fn table_columns(conn: &Connection, schema: &str, table: &str) -> Vec<String> {
        let sql = format!("PRAGMA {schema}.table_info({table})");
        let Ok(mut stmt) = conn.prepare(&sql) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    fn migrate_legacy_projects_db(conn: &Connection, legacy_path: &Path) -> Result<(), String> {
        let legacy_len = std::fs::metadata(legacy_path).map(|m| m.len()).unwrap_or(0);
        if legacy_len == 0 {
            return Ok(());
        }
        let existing_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM projects", [], |r| r.get(0))
            .unwrap_or(0);
        if existing_count > 0 {
            return Ok(());
        }

        // Flush WAL frames inside legacy `projects.db` before attaching.
        if let Ok(legacy_conn) = Connection::open(legacy_path) {
            let _ = legacy_conn
                .execute_batch("PRAGMA busy_timeout=5000; PRAGMA wal_checkpoint(TRUNCATE);");
        }

        let legacy_str = legacy_path.to_string_lossy().to_string();
        let _ = conn.execute_batch("PRAGMA foreign_keys = OFF;");
        let attach_res = conn.execute("ATTACH DATABASE ?1 AS legacy_proj", params![legacy_str]);
        if let Err(err) = attach_res {
            let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
            return Err(format!("attach legacy projects.db: {err}"));
        }

        let tables = ["project_workspaces", "project_groups", "projects"];

        let mut migrated_rows = 0usize;
        let copy_res: Result<(), String> = (|| {
            conn.execute_batch("BEGIN IMMEDIATE;")
                .map_err(|e| format!("begin projects migration: {e}"))?;
            for tbl in tables {
                let dst_cols = Self::table_columns(conn, "main", tbl);
                let src_cols = Self::table_columns(conn, "legacy_proj", tbl);
                if src_cols.is_empty() || dst_cols.is_empty() {
                    continue;
                }
                let shared: Vec<String> = dst_cols
                    .into_iter()
                    .filter(|c| src_cols.iter().any(|s| s == c))
                    .collect();
                if shared.is_empty() {
                    continue;
                }
                let col_list = shared.join(", ");
                let sql = format!(
                    "INSERT OR IGNORE INTO main.{tbl} ({col_list}) SELECT {col_list} FROM legacy_proj.{tbl}"
                );
                let n = conn
                    .execute(&sql, [])
                    .map_err(|e| format!("copy legacy table {tbl}: {e}"))?;
                migrated_rows += n;
            }
            conn.execute_batch("COMMIT;")
                .map_err(|e| format!("commit projects migration: {e}"))?;
            Ok(())
        })();

        if copy_res.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        }
        let _ = conn.execute_batch("DETACH DATABASE legacy_proj; PRAGMA foreign_keys = ON;");
        copy_res?;

        let backup_path = legacy_path.with_extension("db.migrated.bak");
        let _ = std::fs::rename(legacy_path, &backup_path);
        for suffix in ["-wal", "-shm"] {
            let sidecar =
                Path::new(&format!("{}{suffix}", legacy_path.to_string_lossy())).to_path_buf();
            let _ = std::fs::remove_file(sidecar);
        }
        tracing::info!(
            migrated_rows,
            backup = %backup_path.display(),
            "migrated legacy projects.db into unified astmora.db"
        );
        Ok(())
    }

    fn derive_slug_raw(workspace_dir: &str, name: &str, id: &str) -> String {
        let from_ws = workspace_dir
            .trim()
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("");
        let raw = if !from_ws.is_empty() {
            from_ws
        } else {
            name.trim()
        };
        let mut slug = String::new();
        for ch in raw.chars() {
            if ch.is_ascii_alphanumeric() {
                slug.push(ch.to_ascii_lowercase());
            } else if (ch == '-' || ch == '_' || ch.is_whitespace())
                && !slug.ends_with('-')
                && !slug.is_empty()
            {
                slug.push('-');
            }
            if slug.len() >= 36 {
                break;
            }
        }
        let trimmed = slug.trim_matches(['-', '_']).to_owned();
        if !trimmed.is_empty()
            && trimmed
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
        {
            trimmed
        } else {
            id.trim_start_matches("proj_").to_ascii_lowercase()
        }
    }

    fn backfill_project_slugs(conn: &Connection) {
        let rows: Vec<(String, String, String)> = {
            let Ok(mut stmt) = conn.prepare(
                "SELECT id, name, workspace_dir FROM projects WHERE is_template = 0 AND (slug IS NULL OR TRIM(slug) = '')",
            ) else {
                return;
            };
            let Ok(iter) = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2).unwrap_or_default(),
                ))
            }) else {
                return;
            };
            iter.flatten().collect()
        };
        for (id, name, ws) in rows {
            let slug = Self::derive_slug_raw(&ws, &name, &id);
            let _ = conn.execute(
                "UPDATE projects SET slug = ?2 WHERE id = ?1",
                params![id, slug],
            );
        }
    }

    fn record_activity(
        conn: &Connection,
        project_id: &str,
        task_id: &str,
        actor: &str,
        action_type: &str,
        summary: &str,
        detail: Value,
    ) {
        if project_id.trim().is_empty() {
            return;
        }
        let _ = conn.execute(
            "INSERT INTO project_activities (id, project_id, task_id, actor, action_type, summary, detail_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                short_id("act"),
                project_id,
                task_id,
                if actor.trim().is_empty() { "你" } else { actor },
                action_type,
                summary,
                detail.to_string(),
                now_ts(),
            ],
        );
    }

    fn touch_project(conn: &Connection, project_id: &str) {
        if project_id.trim().is_empty() {
            return;
        }
        let _ = conn.execute(
            "UPDATE projects SET updated_at = ?2 WHERE id = ?1",
            params![project_id, now_ts()],
        );
    }

    fn ensure_default_workspaces(&self) -> Result<(), String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let now = now_ts();
        for (id, name, desc, icon, color, is_default, sort_order) in [
            (
                DEFAULT_WORKSPACE_ID,
                "我的",
                "个人日常事务、学习计划与独立研发工作空间",
                "user",
                "blue",
                1i64,
                0i64,
            ),
            (
                COMPANY_WORKSPACE_ID,
                "公司",
                "团队协作、产品研发与公司业务交付工作空间",
                "building",
                "purple",
                0i64,
                1i64,
            ),
        ] {
            conn.execute(
                "INSERT OR IGNORE INTO project_workspaces (id, name, description, icon, color, is_default, sort_order, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                params![id, name, desc, icon, color, is_default, sort_order, &now],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn seed_defaults(&self) -> Result<(), String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM projects", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if count > 0 {
            return Ok(());
        }

        let now = now_ts();
        let today = today_local();
        let d = |offset: i64| {
            (today + Duration::days(offset))
                .format("%Y-%m-%d")
                .to_string()
        };

        // 1. Seed personal TODO project
        let todo_meta = ProjectMeta {
            tags: vec![
                ProjectTag {
                    id: "tag_todo_urgent".into(),
                    name: "今日优先".into(),
                    color: "red".into(),
                },
                ProjectTag {
                    id: "tag_todo_deep".into(),
                    name: "深度工作".into(),
                    color: "purple".into(),
                },
                ProjectTag {
                    id: "tag_todo_wait".into(),
                    name: "跟进协调".into(),
                    color: "orange".into(),
                },
            ],
            ..ProjectMeta::default()
        };
        conn.execute(
            "INSERT INTO projects (id, name, description, group_id, status, is_todo, is_template, template_category, starred, workspace_dir, cover, meta_json, background, created_at, updated_at)
             VALUES (?1, ?2, ?3, '', 'active', 1, 0, '', 0, '', 'cover-slate', ?4, '', ?5, ?5)",
            params![
                "proj_personal_todo",
                "个人 TODO",
                "个人日常待办与随手记录的个人看板",
                serde_json::to_string(&todo_meta).unwrap_or_default(),
                &now
            ],
        )
        .map_err(|e| e.to_string())?;
        for (idx, (lid, lname, lcolor, stage)) in [
            ("list_todo_open", "待办", "blue", "open"),
            ("list_todo_doing", "进行中", "orange", "handling"),
            ("list_todo_done", "已完成", "green", "done"),
        ]
        .iter()
        .enumerate()
        {
            conn.execute(
                "INSERT INTO project_lists (id, project_id, name, color, workflow_stage, sort_order, collapsed, status, created_at, updated_at)
                 VALUES (?1, 'proj_personal_todo', ?2, ?3, ?4, ?5, 0, 'active', ?6, ?6)",
                params![lid, lname, lcolor, stage, idx as i64, &now],
            )
            .map_err(|e| e.to_string())?;
        }

        // 2. Seed default project groups across personal and company workspaces
        for (idx, (gid, gname, gdesc, ws_id)) in [
            (
                "grp_personal_life",
                "个人成长",
                "个人学习、日常事务与独立实践",
                DEFAULT_WORKSPACE_ID,
            ),
            (
                "grp_dev",
                "研发与产品",
                "软件迭代、架构设计与技术研发项目",
                COMPANY_WORKSPACE_ID,
            ),
            (
                "grp_ops",
                "运营与交付",
                "内容运营、客户实施与工程交付项目",
                COMPANY_WORKSPACE_ID,
            ),
        ]
        .iter()
        .enumerate()
        {
            conn.execute(
                "INSERT INTO project_groups (id, workspace_id, name, description, parent_id, sort_order, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, '', ?5, ?6, ?6)",
                params![gid, ws_id, gname, gdesc, idx as i64, &now],
            )
            .map_err(|e| e.to_string())?;
        }

        // 3. Seed 5 curated workflow templates
        Self::seed_template_scrum(&conn, &now, &d)?;
        Self::seed_template_roadmap(&conn, &now, &d)?;
        Self::seed_template_bugtracker(&conn, &now, &d)?;
        Self::seed_template_operations(&conn, &now, &d)?;
        Self::seed_template_delivery(&conn, &now, &d)?;

        Ok(())
    }

    fn seed_template_scrum(
        conn: &Connection,
        now: &str,
        d: &dyn Fn(i64) -> String,
    ) -> Result<(), String> {
        let meta = ProjectMeta {
            finish_type: "taskStatus".to_owned(),
            tags: vec![
                ProjectTag {
                    id: "t_feat".into(),
                    name: "新功能".into(),
                    color: "blue".into(),
                },
                ProjectTag {
                    id: "t_arch".into(),
                    name: "架构".into(),
                    color: "purple".into(),
                },
                ProjectTag {
                    id: "t_perf".into(),
                    name: "性能优化".into(),
                    color: "green".into(),
                },
                ProjectTag {
                    id: "t_risk".into(),
                    name: "高风险".into(),
                    color: "red".into(),
                },
            ],
            custom_fields: vec![
                CustomFieldDef {
                    id: "cf_points".into(),
                    name: "故事点".into(),
                    field_type: "number".into(),
                    description: "研发工作量估算".into(),
                    show_card: true,
                    suffix: "pt".into(),
                    options: vec![],
                    enabled: true,
                },
                CustomFieldDef {
                    id: "cf_sprint".into(),
                    name: "迭代版本".into(),
                    field_type: "text".into(),
                    description: "".into(),
                    show_card: true,
                    suffix: "".into(),
                    options: vec![],
                    enabled: true,
                },
                CustomFieldDef {
                    id: "cf_module".into(),
                    name: "所属模块".into(),
                    field_type: "select".into(),
                    description: "".into(),
                    show_card: false,
                    suffix: "".into(),
                    options: vec![
                        CustomFieldOption {
                            id: "m_be".into(),
                            label: "服务端".into(),
                            color: "blue".into(),
                        },
                        CustomFieldOption {
                            id: "m_fe".into(),
                            label: "前端".into(),
                            color: "cyan".into(),
                        },
                        CustomFieldOption {
                            id: "m_ai".into(),
                            label: "智能体".into(),
                            color: "purple".into(),
                        },
                    ],
                    enabled: true,
                },
            ],
            custom_props: vec![
                CustomProp {
                    id: "cp_1".into(),
                    name: "迭代周期".into(),
                    value: "2 周".into(),
                    description: "双周敏捷发版".into(),
                },
                CustomProp {
                    id: "cp_2".into(),
                    name: "代码仓库".into(),
                    value: "astmora-app".into(),
                    description: "".into(),
                },
            ],
            ..ProjectMeta::default()
        };
        let mut meta = meta;
        ensure_testcase_app(&mut meta);
        let pid = "tpl_scrum";
        conn.execute(
            "INSERT INTO projects (id, name, description, group_id, status, is_todo, is_template, template_category, starred, workspace_dir, cover, meta_json, background, created_at, updated_at)
             VALUES (?1, '软件研发迭代（Scrum）', '适用于敏捷研发团队的需求排期、开发看板、甘特依赖与燃尽统计。', '', 'active', 0, 1, '研发', 0, '', 'cover-ocean', ?2, '', ?3, ?3)",
            params![pid, serde_json::to_string(&meta).unwrap_or_default(), now],
        )
        .map_err(|e| e.to_string())?;

        let lists = [
            ("tpl_s_l1", "需求池", "grey", "backlog"),
            ("tpl_s_l2", "本轮待办", "blue", "open"),
            ("tpl_s_l3", "开发中", "orange", "handling"),
            ("tpl_s_l4", "测试验收", "purple", "review"),
            ("tpl_s_l5", "已上线", "green", "done"),
        ];
        for (i, (lid, name, color, stage)) in lists.iter().enumerate() {
            conn.execute(
                "INSERT INTO project_lists (id, project_id, name, color, workflow_stage, sort_order, collapsed, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 'active', ?7, ?7)",
                params![lid, pid, name, color, stage, i as i64, now],
            )
            .map_err(|e| e.to_string())?;
        }

        let tasks = [
            (
                "tpl_s_t1",
                "tpl_s_l5",
                "",
                "完成核心接口设计与 SQLite Schema 评审",
                "输出完整数据结构与迁移方案。",
                true,
                "finished",
                "high",
                "你",
                d(-4),
                d(-2),
                8.0,
                vec!["t_arch"],
                json!({"cf_points": "5", "cf_sprint": "Sprint 1", "cf_module": "m_be"}),
            ),
            (
                "tpl_s_t2",
                "tpl_s_l3",
                "",
                "实现服务端工作区协同与状态机接口",
                "涵盖事务一致性和并发测试。",
                false,
                "doing",
                "high",
                "你",
                d(-2),
                d(2),
                16.0,
                vec!["t_feat", "t_arch"],
                json!({"cf_points": "8", "cf_sprint": "Sprint 1", "cf_module": "m_be"}),
            ),
            (
                "tpl_s_t3",
                "tpl_s_l2",
                "",
                "构建可视化甘特图与拖拽排期视图",
                "支持日/周/月缩放与任务连线。",
                false,
                "ready",
                "normal",
                "",
                d(1),
                d(5),
                12.0,
                vec!["t_feat"],
                json!({"cf_points": "8", "cf_sprint": "Sprint 1", "cf_module": "m_fe"}),
            ),
            (
                "tpl_s_t4",
                "tpl_s_l4",
                "",
                "端到端回归测试与性能基准验证",
                "",
                false,
                "doing",
                "very-high",
                "你",
                d(2),
                d(6),
                6.0,
                vec!["t_perf", "t_risk"],
                json!({"cf_points": "3", "cf_sprint": "Sprint 1", "cf_module": "m_ai"}),
            ),
            (
                "tpl_s_t5",
                "tpl_s_l2",
                "tpl_s_t2",
                "补充边界条件单元测试",
                "",
                true,
                "finished",
                "normal",
                "你",
                String::new(),
                String::new(),
                2.0,
                vec![],
                json!({}),
            ),
            (
                "tpl_s_t6",
                "tpl_s_l2",
                "tpl_s_t2",
                "补齐 API 鉴权与错误码映射",
                "",
                false,
                "doing",
                "normal",
                "你",
                String::new(),
                String::new(),
                3.0,
                vec![],
                json!({}),
            ),
        ];
        for (i, (tid, lid, parent, title, desc, comp, fs, prio, owner, sd, dd, hrs, tags, cv)) in
            tasks.iter().enumerate()
        {
            let actual_lid = if parent.is_empty() { *lid } else { "tpl_s_l3" };
            let comp_at = if *comp { now } else { "" };
            let ws = match actual_lid {
                "tpl_s_l1" => "backlog",
                "tpl_s_l2" => "open",
                "tpl_s_l3" => "handling",
                "tpl_s_l4" => "review",
                "tpl_s_l5" => "done",
                _ => "open",
            };
            let seq = Self::allocate_seq(conn)?;
            conn.execute(
                "INSERT INTO project_tasks (id, seq, project_id, list_id, parent_id, title, description, status, kind, workflow_status, source, handler, window_id, note, blocked_by, duplicate_of, completed, finish_status, priority, owner, participants_json, start_date, due_date, plan_hours, actual_hours, progress, tags_json, custom_values_json, cover_file, sort_order, linked_agent_id, linked_session_id, created_at, updated_at, completed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', 'requirement', ?8, 'template', '', '', '', NULL, NULL, ?9, ?10, ?11, ?12, '[]', ?13, ?14, ?15, 0.0, ?16, ?17, ?18, '', ?19, '', '', ?20, ?20, ?21)",
                params![
                    tid, seq, pid, actual_lid, parent, title, desc, ws, bool_to_i64(*comp), fs, prio, owner, sd, dd, hrs,
                    if *comp { 100 } else { 40 },
                    serde_json::to_string(tags).unwrap_or_default(),
                    cv.to_string(),
                    i as i64,
                    now,
                    comp_at,
                ],
            )
            .map_err(|e| e.to_string())?;
        }

        for (id, src, dst) in [
            ("tpl_s_lnk1", "tpl_s_t1", "tpl_s_t2"),
            ("tpl_s_lnk2", "tpl_s_t2", "tpl_s_t4"),
            ("tpl_s_lnk3", "tpl_s_t3", "tpl_s_t4"),
        ] {
            conn.execute(
                "INSERT INTO project_task_links (id, project_id, source_task_id, target_task_id, link_type, created_at)
                 VALUES (?1, ?2, ?3, ?4, 'FS', ?5)",
                params![id, pid, src, dst, now],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn seed_template_roadmap(
        conn: &Connection,
        now: &str,
        d: &dyn Fn(i64) -> String,
    ) -> Result<(), String> {
        let meta = ProjectMeta {
            tags: vec![
                ProjectTag {
                    id: "tr_core".into(),
                    name: "核心体验".into(),
                    color: "purple".into(),
                },
                ProjectTag {
                    id: "tr_growth".into(),
                    name: "增长".into(),
                    color: "green".into(),
                },
            ],
            custom_fields: vec![
                CustomFieldDef {
                    id: "cf_src".into(),
                    name: "需求来源".into(),
                    field_type: "select".into(),
                    description: "".into(),
                    show_card: true,
                    suffix: "".into(),
                    options: vec![
                        CustomFieldOption {
                            id: "s_user".into(),
                            label: "用户反馈".into(),
                            color: "blue".into(),
                        },
                        CustomFieldOption {
                            id: "s_internal".into(),
                            label: "内部规划".into(),
                            color: "cyan".into(),
                        },
                    ],
                    enabled: true,
                },
                CustomFieldDef {
                    id: "cf_impact".into(),
                    name: "影响面".into(),
                    field_type: "select".into(),
                    description: "".into(),
                    show_card: true,
                    suffix: "".into(),
                    options: vec![
                        CustomFieldOption {
                            id: "i_high".into(),
                            label: "全局用户".into(),
                            color: "orange".into(),
                        },
                        CustomFieldOption {
                            id: "i_mid".into(),
                            label: "特定角色".into(),
                            color: "grey".into(),
                        },
                    ],
                    enabled: true,
                },
            ],
            ..ProjectMeta::default()
        };
        let pid = "tpl_roadmap";
        conn.execute(
            "INSERT INTO projects (id, name, description, group_id, status, is_todo, is_template, template_category, starred, workspace_dir, cover, meta_json, background, created_at, updated_at)
             VALUES (?1, '产品路线图与排期', '从用户调研到设计评审、开发落地及上线复盘的全流程产品规划看板。', '', 'active', 0, 1, '产品', 0, '', 'cover-aurora', ?2, '', ?3, ?3)",
            params![pid, serde_json::to_string(&meta).unwrap_or_default(), now],
        )
        .map_err(|e| e.to_string())?;
        for (i, (lid, name, color, stage)) in [
            ("tpl_r_l1", "调研规划", "cyan", "backlog"),
            ("tpl_r_l2", "设计评审", "purple", "open"),
            ("tpl_r_l3", "开发落地", "blue", "handling"),
            ("tpl_r_l4", "发布复盘", "green", "done"),
        ]
        .iter()
        .enumerate()
        {
            conn.execute(
                "INSERT INTO project_lists (id, project_id, name, color, workflow_stage, sort_order, collapsed, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 'active', ?7, ?7)",
                params![lid, pid, name, color, stage, i as i64, now],
            )
            .map_err(|e| e.to_string())?;
        }
        let seq1 = Self::allocate_seq(conn)?;
        conn.execute(
            "INSERT INTO project_tasks (id, seq, project_id, list_id, parent_id, title, description, status, kind, workflow_status, source, handler, window_id, note, blocked_by, duplicate_of, completed, finish_status, priority, owner, participants_json, start_date, due_date, plan_hours, actual_hours, progress, tags_json, custom_values_json, cover_file, sort_order, linked_agent_id, linked_session_id, created_at, updated_at, completed_at)
             VALUES ('tpl_r_t1', ?1, ?2, 'tpl_r_l1', '', '收集 Q4 核心工作流痛点并输出 PRD', '整理高频客户访谈结论。', 'active', 'requirement', 'backlog', 'template', '', '', '', NULL, NULL, 0, '', 'high', '你', '[]', ?3, ?4, 12.0, 0.0, 30, '[\"tr_core\"]', '{\"cf_src\":\"s_user\",\"cf_impact\":\"i_high\"}', '', 0, '', '', ?5, ?5, '')",
            params![seq1, pid, d(-1), d(4), now],
        )
        .map_err(|e| e.to_string())?;
        let seq2 = Self::allocate_seq(conn)?;
        conn.execute(
            "INSERT INTO project_tasks (id, seq, project_id, list_id, parent_id, title, description, status, kind, workflow_status, source, handler, window_id, note, blocked_by, duplicate_of, completed, finish_status, priority, owner, participants_json, start_date, due_date, plan_hours, actual_hours, progress, tags_json, custom_values_json, cover_file, sort_order, linked_agent_id, linked_session_id, created_at, updated_at, completed_at)
             VALUES ('tpl_r_t2', ?1, ?2, 'tpl_r_l2', '', '交互原型与视觉走查评审会', '', 'active', 'requirement', 'open', 'template', '', '', '', NULL, NULL, 0, '', 'normal', '', '[]', ?3, ?4, 6.0, 0.0, 0, '[\"tr_growth\"]', '{\"cf_src\":\"s_internal\",\"cf_impact\":\"i_mid\"}', '', 1, '', '', ?5, ?5, '')",
            params![seq2, pid, d(3), d(7), now],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn seed_template_bugtracker(
        conn: &Connection,
        now: &str,
        d: &dyn Fn(i64) -> String,
    ) -> Result<(), String> {
        let meta = ProjectMeta {
            finish_type: "taskBug".to_owned(),
            tags: vec![
                ProjectTag {
                    id: "tb_p0".into(),
                    name: "阻塞问题".into(),
                    color: "red".into(),
                },
                ProjectTag {
                    id: "tb_ui".into(),
                    name: "界面交互".into(),
                    color: "cyan".into(),
                },
            ],
            custom_fields: vec![
                CustomFieldDef {
                    id: "cf_sev".into(),
                    name: "严重程度".into(),
                    field_type: "select".into(),
                    description: "".into(),
                    show_card: true,
                    suffix: "".into(),
                    options: vec![
                        CustomFieldOption {
                            id: "sev_crit".into(),
                            label: "致命 P0".into(),
                            color: "red".into(),
                        },
                        CustomFieldOption {
                            id: "sev_maj".into(),
                            label: "严重 P1".into(),
                            color: "orange".into(),
                        },
                        CustomFieldOption {
                            id: "sev_min".into(),
                            label: "一般 P2".into(),
                            color: "blue".into(),
                        },
                    ],
                    enabled: true,
                },
                CustomFieldDef {
                    id: "cf_env".into(),
                    name: "复现环境".into(),
                    field_type: "text".into(),
                    description: "".into(),
                    show_card: true,
                    suffix: "".into(),
                    options: vec![],
                    enabled: true,
                },
            ],
            ..ProjectMeta::default()
        };
        let mut meta = meta;
        ensure_testcase_app(&mut meta);
        let pid = "tpl_bugtracker";
        conn.execute(
            "INSERT INTO projects (id, name, description, group_id, status, is_todo, is_template, template_category, starred, workspace_dir, cover, meta_json, background, created_at, updated_at)
             VALUES (?1, '缺陷跟踪（Bug Tracker）', '内置完整 Bug 生命周期状态（待处理/已确认/已处理/已修复-关闭/仍存在/暂不处理）的 QA 追踪模板。', '', 'active', 0, 1, '研发', 0, '', 'cover-crimson', ?2, '', ?3, ?3)",
            params![pid, serde_json::to_string(&meta).unwrap_or_default(), now],
        )
        .map_err(|e| e.to_string())?;
        for (i, (lid, name, color, stage)) in [
            ("tpl_b_l1", "新提交", "red", "open"),
            ("tpl_b_l2", "已确认", "orange", "open"),
            ("tpl_b_l3", "修复中", "blue", "handling"),
            ("tpl_b_l4", "待回归", "purple", "review"),
            ("tpl_b_l5", "已关闭", "green", "done"),
        ]
        .iter()
        .enumerate()
        {
            conn.execute(
                "INSERT INTO project_lists (id, project_id, name, color, workflow_stage, sort_order, collapsed, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 'active', ?7, ?7)",
                params![lid, pid, name, color, stage, i as i64, now],
            )
            .map_err(|e| e.to_string())?;
        }
        let seq = Self::allocate_seq(conn)?;
        conn.execute(
            "INSERT INTO project_tasks (id, seq, project_id, list_id, parent_id, title, description, status, kind, workflow_status, source, handler, window_id, note, blocked_by, duplicate_of, completed, finish_status, priority, owner, participants_json, start_date, due_date, plan_hours, actual_hours, progress, tags_json, custom_values_json, cover_file, sort_order, linked_agent_id, linked_session_id, created_at, updated_at, completed_at)
             VALUES ('tpl_b_t1', ?1, ?2, 'tpl_b_l2', '', '示例：弱网环境下大文件分片上传重连异常', '1. 上传 >20MB 文件\\n2. 断开网络 3 秒\\n3. 期望自动续传成功', 'active', 'problem', 'open', 'template', '', '', '', NULL, NULL, 0, 'open', 'high', '你', '[]', ?3, ?4, 4.0, 0.0, 20, '[\"tb_p0\"]', '{\"cf_sev\":\"sev_maj\",\"cf_env\":\"Chrome 131 / Linux\"}', '', 0, '', '', ?5, ?5, '')",
            params![seq, pid, d(0), d(3), now],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn seed_template_operations(
        conn: &Connection,
        now: &str,
        d: &dyn Fn(i64) -> String,
    ) -> Result<(), String> {
        let meta = ProjectMeta {
            tags: vec![
                ProjectTag {
                    id: "to_brand".into(),
                    name: "品牌宣传".into(),
                    color: "pink".into(),
                },
                ProjectTag {
                    id: "to_event".into(),
                    name: "线上活动".into(),
                    color: "orange".into(),
                },
            ],
            custom_fields: vec![
                CustomFieldDef {
                    id: "cf_channel".into(),
                    name: "分发渠道".into(),
                    field_type: "multi_select".into(),
                    description: "".into(),
                    show_card: true,
                    suffix: "".into(),
                    options: vec![
                        CustomFieldOption {
                            id: "ch_wx".into(),
                            label: "公众号".into(),
                            color: "green".into(),
                        },
                        CustomFieldOption {
                            id: "ch_bili".into(),
                            label: "B 站".into(),
                            color: "blue".into(),
                        },
                        CustomFieldOption {
                            id: "ch_xhs".into(),
                            label: "小红书".into(),
                            color: "red".into(),
                        },
                    ],
                    enabled: true,
                },
                CustomFieldDef {
                    id: "cf_budget".into(),
                    name: "预算".into(),
                    field_type: "number".into(),
                    description: "".into(),
                    show_card: true,
                    suffix: "元".into(),
                    options: vec![],
                    enabled: true,
                },
            ],
            ..ProjectMeta::default()
        };
        let pid = "tpl_operations";
        conn.execute(
            "INSERT INTO projects (id, name, description, group_id, status, is_todo, is_template, template_category, starred, workspace_dir, cover, meta_json, background, created_at, updated_at)
             VALUES (?1, '内容与活动运营', '覆盖选题策划、物料制作、审核排期到数据复盘的多渠道营销日历。', '', 'active', 0, 1, '运营', 0, '', 'cover-sunset', ?2, '', ?3, ?3)",
            params![pid, serde_json::to_string(&meta).unwrap_or_default(), now],
        )
        .map_err(|e| e.to_string())?;
        for (i, (lid, name, color, stage)) in [
            ("tpl_o_l1", "选题策划", "yellow", "backlog"),
            ("tpl_o_l2", "内容制作", "orange", "handling"),
            ("tpl_o_l3", "审核排期", "purple", "review"),
            ("tpl_o_l4", "已发布", "green", "done"),
        ]
        .iter()
        .enumerate()
        {
            conn.execute(
                "INSERT INTO project_lists (id, project_id, name, color, workflow_stage, sort_order, collapsed, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 'active', ?7, ?7)",
                params![lid, pid, name, color, stage, i as i64, now],
            )
            .map_err(|e| e.to_string())?;
        }
        let seq = Self::allocate_seq(conn)?;
        conn.execute(
            "INSERT INTO project_tasks (id, seq, project_id, list_id, parent_id, title, description, status, kind, workflow_status, source, handler, window_id, note, blocked_by, duplicate_of, completed, finish_status, priority, owner, participants_json, start_date, due_date, plan_hours, actual_hours, progress, tags_json, custom_values_json, cover_file, sort_order, linked_agent_id, linked_session_id, created_at, updated_at, completed_at)
             VALUES ('tpl_o_t1', ?1, ?2, 'tpl_o_l2', '', 'v2.0 版本发布预热长图文与演示视频', '', 'active', 'requirement', 'handling', 'template', '', '', '', NULL, NULL, 0, '', 'high', '你', '[]', ?3, ?4, 10.0, 0.0, 50, '[\"to_brand\"]', '{\"cf_channel\":[\"ch_wx\",\"ch_bili\"],\"cf_budget\":\"3000\"}', '', 0, '', '', ?5, ?5, '')",
            params![seq, pid, d(0), d(4), now],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn seed_template_delivery(
        conn: &Connection,
        now: &str,
        d: &dyn Fn(i64) -> String,
    ) -> Result<(), String> {
        let meta = ProjectMeta {
            tags: vec![
                ProjectTag {
                    id: "td_contract".into(),
                    name: "合同里程碑".into(),
                    color: "blue".into(),
                },
                ProjectTag {
                    id: "td_accept".into(),
                    name: "客户验收".into(),
                    color: "purple".into(),
                },
            ],
            custom_fields: vec![
                CustomFieldDef {
                    id: "cf_client".into(),
                    name: "客户名称".into(),
                    field_type: "text".into(),
                    description: "".into(),
                    show_card: true,
                    suffix: "".into(),
                    options: vec![],
                    enabled: true,
                },
                CustomFieldDef {
                    id: "cf_milestone".into(),
                    name: "里程碑阶段".into(),
                    field_type: "select".into(),
                    description: "".into(),
                    show_card: true,
                    suffix: "".into(),
                    options: vec![
                        CustomFieldOption {
                            id: "ms_kick".into(),
                            label: "启动阶段".into(),
                            color: "cyan".into(),
                        },
                        CustomFieldOption {
                            id: "ms_uat".into(),
                            label: "UAT 验收".into(),
                            color: "purple".into(),
                        },
                        CustomFieldOption {
                            id: "ms_handover".into(),
                            label: "终验交付".into(),
                            color: "green".into(),
                        },
                    ],
                    enabled: true,
                },
            ],
            ..ProjectMeta::default()
        };
        let pid = "tpl_delivery";
        conn.execute(
            "INSERT INTO projects (id, name, description, group_id, status, is_todo, is_template, template_category, starred, workspace_dir, cover, meta_json, background, created_at, updated_at)
             VALUES (?1, '工程与客户交付', '对应立项启动、方案设计、实施开发与验收移交的标准项目交付流程。', '', 'active', 0, 1, '交付', 0, '', 'cover-emerald', ?2, '', ?3, ?3)",
            params![pid, serde_json::to_string(&meta).unwrap_or_default(), now],
        )
        .map_err(|e| e.to_string())?;
        for (i, (lid, name, color, stage)) in [
            ("tpl_d_l1", "立项启动", "cyan", "backlog"),
            ("tpl_d_l2", "方案设计", "blue", "open"),
            ("tpl_d_l3", "实施开发", "orange", "handling"),
            ("tpl_d_l4", "验收移交", "green", "done"),
        ]
        .iter()
        .enumerate()
        {
            conn.execute(
                "INSERT INTO project_lists (id, project_id, name, color, workflow_stage, sort_order, collapsed, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 'active', ?7, ?7)",
                params![lid, pid, name, color, stage, i as i64, now],
            )
            .map_err(|e| e.to_string())?;
        }
        let seq = Self::allocate_seq(conn)?;
        conn.execute(
            "INSERT INTO project_tasks (id, seq, project_id, list_id, parent_id, title, description, status, kind, workflow_status, source, handler, window_id, note, blocked_by, duplicate_of, completed, finish_status, priority, owner, participants_json, start_date, due_date, plan_hours, actual_hours, progress, tags_json, custom_values_json, cover_file, sort_order, linked_agent_id, linked_session_id, created_at, updated_at, completed_at)
             VALUES ('tpl_d_t1', ?1, ?2, 'tpl_d_l1', '', '项目启动会与现场环境调研', '', 'active', 'requirement', 'backlog', 'template', '', '', '', NULL, NULL, 0, '', 'high', '你', '[]', ?3, ?4, 8.0, 0.0, 0, '[\"td_contract\"]', '{\"cf_client\":\"示范客户\",\"cf_milestone\":\"ms_kick\"}', '', 0, '', '', ?5, ?5, '')",
            params![seq, pid, d(0), d(3), now],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn list_workspaces_locked(conn: &Connection) -> Result<Vec<ProjectWorkspace>, String> {
        let mut stmt = conn
            .prepare(
                "SELECT w.id, w.name, w.description, w.icon, w.color, w.is_default, w.sort_order, w.created_at, w.updated_at,
                        (SELECT COUNT(*) FROM projects p WHERE p.workspace_id = w.id AND p.is_template = 0 AND p.is_todo = 0 AND p.status = 'active')
                 FROM project_workspaces w
                 ORDER BY w.sort_order ASC, w.created_at ASC",
            )
            .map_err(|e| e.to_string())?;
        let items = stmt
            .query_map([], row_to_workspace)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        Ok(items)
    }

    pub fn list_workspaces(&self) -> Result<Vec<ProjectWorkspace>, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        Self::list_workspaces_locked(&conn)
    }

    pub fn create_workspace(
        &self,
        name: &str,
        description: &str,
        icon: &str,
        color: &str,
    ) -> Result<ProjectWorkspace, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("工作空间名称不能为空".to_owned());
        }
        let clean_icon = if icon.trim().is_empty() {
            "briefcase"
        } else {
            icon.trim()
        };
        let clean_color = if color.trim().is_empty() {
            "cyan"
        } else {
            color.trim()
        };
        let conn = self.conn.lock().expect("projects db poisoned");
        let id = short_id("ws");
        let now = now_ts();
        let next_sort: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(sort_order) + 1, 0) FROM project_workspaces",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        conn.execute(
            "INSERT INTO project_workspaces (id, name, description, icon, color, is_default, sort_order, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?7)",
            params![id, trimmed, description.trim(), clean_icon, clean_color, next_sort, &now],
        )
        .map_err(|e| e.to_string())?;
        Ok(ProjectWorkspace {
            id,
            name: trimmed.to_owned(),
            description: description.trim().to_owned(),
            icon: clean_icon.to_owned(),
            color: clean_color.to_owned(),
            is_default: false,
            sort_order: next_sort,
            project_count: 0,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn update_workspace(
        &self,
        id: &str,
        name: Option<&str>,
        description: Option<&str>,
        icon: Option<&str>,
        color: Option<&str>,
    ) -> Result<ProjectWorkspace, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let cur = conn
            .query_row(
                "SELECT w.id, w.name, w.description, w.icon, w.color, w.is_default, w.sort_order, w.created_at, w.updated_at,
                        (SELECT COUNT(*) FROM projects p WHERE p.workspace_id = w.id AND p.is_template = 0 AND p.is_todo = 0 AND p.status = 'active')
                 FROM project_workspaces w WHERE w.id = ?1",
                params![id],
                row_to_workspace,
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "工作空间不存在".to_owned())?;
        let next_name = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&cur.name)
            .to_owned();
        let next_desc = description
            .map(|s| s.trim().to_owned())
            .unwrap_or(cur.description);
        let next_icon = icon
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&cur.icon)
            .to_owned();
        let next_color = color
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&cur.color)
            .to_owned();
        let now = now_ts();
        conn.execute(
            "UPDATE project_workspaces SET name = ?2, description = ?3, icon = ?4, color = ?5, updated_at = ?6 WHERE id = ?1",
            params![id, &next_name, &next_desc, &next_icon, &next_color, &now],
        )
        .map_err(|e| e.to_string())?;
        Ok(ProjectWorkspace {
            id: cur.id,
            name: next_name,
            description: next_desc,
            icon: next_icon,
            color: next_color,
            is_default: cur.is_default,
            sort_order: cur.sort_order,
            project_count: cur.project_count,
            created_at: cur.created_at,
            updated_at: now,
        })
    }

    pub fn delete_workspace(&self, id: &str) -> Result<(), String> {
        let mut conn = self.conn.lock().expect("projects db poisoned");
        let is_default: Option<i64> = conn
            .query_row(
                "SELECT is_default FROM project_workspaces WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(def_flag) = is_default else {
            return Err("工作空间不存在".to_owned());
        };
        if def_flag != 0 || id == DEFAULT_WORKSPACE_ID {
            return Err("默认工作空间「我的」不支持删除".to_owned());
        }
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE projects SET workspace_id = ?2 WHERE workspace_id = ?1",
            params![id, DEFAULT_WORKSPACE_ID],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE project_groups SET workspace_id = ?2 WHERE workspace_id = ?1",
            params![id, DEFAULT_WORKSPACE_ID],
        )
        .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM project_workspaces WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_hub(&self, workspace_id: Option<&str>) -> Result<ProjectHubResponse, String> {
        let ws_filter = normalize_workspace_filter(workspace_id);
        let conn = self.conn.lock().expect("projects db poisoned");
        let workspaces = Self::list_workspaces_locked(&conn)?;

        let mut stmt = conn
            .prepare(&format!(
                "{PROJECT_SELECT_SQL} ORDER BY p.starred DESC, p.updated_at DESC"
            ))
            .map_err(|e| e.to_string())?;
        let projects: Vec<Project> = stmt
            .query_map([], row_to_project)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let mut g_stmt = conn
            .prepare(
                "SELECT id, name, description, parent_id, sort_order, created_at, updated_at, workspace_id
                 FROM project_groups ORDER BY sort_order ASC, created_at ASC",
            )
            .map_err(|e| e.to_string())?;
        let mut groups: Vec<ProjectGroup> = g_stmt
            .query_map([], row_to_group)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        if let Some(ws) = ws_filter {
            groups.retain(|g| g.workspace_id == ws);
        }

        let mut todo = None;
        let mut fav = Vec::new();
        let mut active = Vec::new();
        let mut archived = Vec::new();
        let mut recycle = Vec::new();
        let mut templates = Vec::new();

        for p in projects {
            if p.is_template {
                templates.push(p);
                continue;
            }
            if let Some(ws) = ws_filter {
                if p.workspace_id != ws {
                    continue;
                }
            }
            if p.is_todo {
                todo = Some(p);
                continue;
            }
            match p.status.as_str() {
                "archived" => archived.push(p),
                "recycle" => recycle.push(p),
                _ => {
                    if p.starred {
                        fav.push(p.clone());
                    }
                    active.push(p);
                }
            }
        }

        Ok(ProjectHubResponse {
            workspaces,
            todo,
            fav,
            active,
            archived,
            recycle,
            templates,
            groups,
        })
    }

    pub fn list_groups(&self, workspace_id: Option<&str>) -> Result<Vec<ProjectGroup>, String> {
        let ws_filter = normalize_workspace_filter(workspace_id);
        let conn = self.conn.lock().expect("projects db poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, name, description, parent_id, sort_order, created_at, updated_at, workspace_id
                 FROM project_groups ORDER BY sort_order ASC, created_at ASC",
            )
            .map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query_map([], row_to_group)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        if let Some(ws) = ws_filter {
            rows.retain(|g| g.workspace_id == ws);
        }
        Ok(rows)
    }

    pub fn create_group(
        &self,
        name: &str,
        description: &str,
        parent_id: &str,
        workspace_id: &str,
    ) -> Result<ProjectGroup, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("分组名称不能为空".to_owned());
        }
        let ws = normalize_workspace_id(workspace_id);
        let conn = self.conn.lock().expect("projects db poisoned");
        let id = short_id("grp");
        let now = now_ts();
        let next_sort: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(sort_order) + 1, 0) FROM project_groups",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        conn.execute(
            "INSERT INTO project_groups (id, workspace_id, name, description, parent_id, sort_order, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            params![id, ws, trimmed, description.trim(), parent_id.trim(), next_sort, now],
        )
        .map_err(|e| e.to_string())?;
        Ok(ProjectGroup {
            id,
            workspace_id: ws,
            name: trimmed.to_owned(),
            description: description.trim().to_owned(),
            parent_id: parent_id.trim().to_owned(),
            sort_order: next_sort,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn update_group(
        &self,
        id: &str,
        name: Option<&str>,
        description: Option<&str>,
        parent_id: Option<&str>,
    ) -> Result<ProjectGroup, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let cur: ProjectGroup = conn
            .query_row(
                "SELECT id, name, description, parent_id, sort_order, created_at, updated_at, workspace_id FROM project_groups WHERE id = ?1",
                params![id],
                row_to_group,
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "分组不存在".to_owned())?;
        let next_name = name
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(&cur.name)
            .to_owned();
        let next_desc = description
            .map(|s| s.trim().to_owned())
            .unwrap_or(cur.description);
        let next_parent = parent_id
            .map(|s| s.trim().to_owned())
            .unwrap_or(cur.parent_id);
        let now = now_ts();
        conn.execute(
            "UPDATE project_groups SET name = ?2, description = ?3, parent_id = ?4, updated_at = ?5 WHERE id = ?1",
            params![id, next_name, next_desc, next_parent, now],
        )
        .map_err(|e| e.to_string())?;
        Ok(ProjectGroup {
            id: id.to_owned(),
            workspace_id: cur.workspace_id,
            name: next_name,
            description: next_desc,
            parent_id: next_parent,
            sort_order: cur.sort_order,
            created_at: cur.created_at,
            updated_at: now,
        })
    }

    pub fn delete_group(&self, id: &str) -> Result<(), String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let parent_id: String = conn
            .query_row(
                "SELECT parent_id FROM project_groups WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "分组不存在".to_owned())?;
        conn.execute(
            "UPDATE project_groups SET parent_id = ?2 WHERE parent_id = ?1",
            params![id, &parent_id],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE projects SET group_id = ?2 WHERE group_id = ?1",
            params![id, &parent_id],
        )
        .map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM project_groups WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn get_project_inner(conn: &Connection, id: &str) -> Result<Option<Project>, String> {
        conn.query_row(
            &format!("{PROJECT_SELECT_SQL} WHERE p.id = ?1"),
            params![id],
            row_to_project,
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn find_project_by_owner_agent(&self, agent_id: &str) -> Result<Option<Project>, String> {
        let trimmed = agent_id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let conn = self.conn.lock().expect("projects db poisoned");
        conn.query_row(
            &format!("{PROJECT_SELECT_SQL} WHERE p.owner_agent_id = ?1 AND p.is_template = 0 AND p.status != 'recycle' ORDER BY p.updated_at DESC LIMIT 1"),
            params![trimmed],
            row_to_project,
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn list_active_projects(&self) -> Result<Vec<Project>, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let mut stmt = conn
            .prepare(&format!("{PROJECT_SELECT_SQL} WHERE p.is_template = 0 AND p.is_todo = 0 AND p.status = 'active' ORDER BY p.updated_at DESC"))
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], row_to_project)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        Ok(rows)
    }

    pub fn set_project_owner_agent(
        &self,
        project_id: &str,
        owner_agent_id: &str,
    ) -> Result<Project, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let now = now_ts();
        conn.execute(
            "UPDATE projects SET owner_agent_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![project_id, owner_agent_id.trim(), &now],
        )
        .map_err(|e| e.to_string())?;
        Self::get_project_inner(&conn, project_id)?.ok_or_else(|| "项目不存在".to_owned())
    }

    pub fn set_project_reviewer_agent(
        &self,
        project_id: &str,
        reviewer_agent_id: &str,
    ) -> Result<Project, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let now = now_ts();
        conn.execute(
            "UPDATE projects SET reviewer_agent_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![project_id, reviewer_agent_id.trim(), &now],
        )
        .map_err(|e| e.to_string())?;
        Self::get_project_inner(&conn, project_id)?.ok_or_else(|| "项目不存在".to_owned())
    }

    pub fn get_project_autonomy(&self, project_ref: &str) -> Result<ProjectAutonomyConfig, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let proj = Self::resolve_project_ref_inner(&conn, project_ref)
            .ok_or_else(|| format!("项目 '{project_ref}' 不存在"))?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT autonomy_json FROM projects WHERE id = ?1",
                params![&proj.id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let parsed = raw
            .as_deref()
            .and_then(|s| serde_json::from_str::<ProjectAutonomyConfig>(s).ok())
            .unwrap_or_default();
        Ok(parsed)
    }

    pub fn set_project_autonomy(
        &self,
        project_ref: &str,
        cfg: &ProjectAutonomyConfig,
    ) -> Result<(String, ProjectAutonomyConfig), String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let proj = Self::resolve_project_ref_inner(&conn, project_ref)
            .ok_or_else(|| format!("项目 '{project_ref}' 不存在"))?;
        let mut normalized = cfg.clone();
        if let Some(depth) = normalized.target_pipeline_depth {
            normalized.target_pipeline_depth = Some(depth.clamp(1, 8));
        }
        let encoded = serde_json::to_string(&normalized).map_err(|e| e.to_string())?;
        let now = now_ts();
        conn.execute(
            "UPDATE projects SET autonomy_json = ?2, updated_at = ?3 WHERE id = ?1",
            params![&proj.id, &encoded, &now],
        )
        .map_err(|e| e.to_string())?;
        Ok((proj.id, normalized))
    }

    pub fn list_project_autonomy_map(
        &self,
    ) -> Result<std::collections::HashMap<String, ProjectAutonomyConfig>, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, name, COALESCE(slug, ''), workspace_dir, COALESCE(autonomy_json, '{}')
                 FROM projects
                 WHERE is_template = 0 AND is_todo = 0 AND status = 'active'",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1).unwrap_or_default(),
                    row.get::<_, String>(2).unwrap_or_default(),
                    row.get::<_, String>(3).unwrap_or_default(),
                    row.get::<_, String>(4).unwrap_or_default(),
                ))
            })
            .map_err(|e| e.to_string())?;
        let mut out = std::collections::HashMap::new();
        for (id, name, raw_slug, ws_dir, autonomy_raw) in rows.flatten() {
            let cfg =
                serde_json::from_str::<ProjectAutonomyConfig>(&autonomy_raw).unwrap_or_default();
            if !raw_slug.trim().is_empty() {
                out.insert(raw_slug.trim().to_ascii_lowercase(), cfg.clone());
            }
            let derived = Self::derive_slug_raw(&ws_dir, &name, &id);
            if !derived.is_empty() {
                out.entry(derived).or_insert_with(|| cfg.clone());
            }
            let ws_base = ws_dir
                .trim()
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if !ws_base.is_empty() {
                out.entry(ws_base).or_insert(cfg);
            }
        }
        Ok(out)
    }

    pub fn create_project(&self, input: CreateProjectInput) -> Result<Project, String> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err("项目名称不能为空".to_owned());
        }
        let tpl_id = input.from_template_id.trim();
        let resolved_ws_id = normalize_workspace_id(&input.workspace_id);
        if !tpl_id.is_empty() {
            let created = self.copy_project_inner(
                tpl_id,
                Some(name.to_owned()),
                Some(input.description.trim().to_owned()),
                Some(input.group_id.trim().to_owned()),
                Some(resolved_ws_id),
                Some(input.workspace_dir.trim().to_owned()),
                Some(input.git_url.trim().to_owned()),
                input.is_template,
                if input.is_template {
                    Some(input.template_category.trim().to_owned())
                } else {
                    Some(String::new())
                },
                !input.skip_template_tasks,
            )?;
            if !input.owner_agent_id.trim().is_empty() {
                return self.set_project_owner_agent(&created.id, &input.owner_agent_id);
            }
            return Ok(created);
        }

        let conn = self.conn.lock().expect("projects db poisoned");
        let id = short_id("proj");
        let now = now_ts();
        let mut meta = input.meta.unwrap_or_else(|| ProjectMeta {
            tags: vec![
                ProjectTag {
                    id: short_id("tag"),
                    name: "核心".into(),
                    color: "blue".into(),
                },
                ProjectTag {
                    id: short_id("tag"),
                    name: "风险".into(),
                    color: "red".into(),
                },
                ProjectTag {
                    id: short_id("tag"),
                    name: "待确认".into(),
                    color: "orange".into(),
                },
            ],
            ..ProjectMeta::default()
        });
        if !input.is_template
            && (!input.workspace_dir.trim().is_empty() || !input.git_url.trim().is_empty())
        {
            ensure_testcase_app(&mut meta);
        }
        let cover = if input.cover.trim().is_empty() {
            "cover-ocean".to_owned()
        } else {
            input.cover.trim().to_owned()
        };
        let slug = Self::derive_slug_raw(input.workspace_dir.trim(), name, &id);
        conn.execute(
            "INSERT INTO projects (id, workspace_id, name, description, group_id, status, is_todo, is_template, template_category, starred, workspace_dir, git_url, owner_agent_id, slug, cover, meta_json, background, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'active', 0, ?6, ?7, 0, ?8, ?9, ?10, ?11, ?12, ?13, '', ?14, ?14)",
            params![
                id,
                &resolved_ws_id,
                name,
                input.description.trim(),
                input.group_id.trim(),
                bool_to_i64(input.is_template),
                input.template_category.trim(),
                input.workspace_dir.trim(),
                input.git_url.trim(),
                input.owner_agent_id.trim(),
                &slug,
                cover,
                serde_json::to_string(&meta).unwrap_or_default(),
                &now,
            ],
        )
        .map_err(|e| e.to_string())?;

        for (i, (lname, lcolor, stage)) in [
            ("规划池", "grey", "backlog"),
            ("待办", "blue", "open"),
            ("进行中", "orange", "handling"),
            ("待验收", "purple", "review"),
            ("已完成", "green", "done"),
        ]
        .iter()
        .enumerate()
        {
            conn.execute(
                "INSERT INTO project_lists (id, project_id, name, color, workflow_stage, sort_order, collapsed, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 'active', ?7, ?7)",
                params![short_id("list"), &id, lname, lcolor, stage, i as i64, &now],
            )
            .map_err(|e| e.to_string())?;
        }
        Self::record_activity(
            &conn,
            &id,
            "",
            "你",
            "project_create",
            &format!("创建了项目「{name}」"),
            json!({}),
        );
        Self::get_project_inner(&conn, &id)?.ok_or_else(|| "创建项目失败".to_owned())
    }

    pub fn copy_project(
        &self,
        source_id: &str,
        new_name: Option<String>,
        new_desc: Option<String>,
        new_group_id: Option<String>,
        new_workspace_id: Option<String>,
        workspace_dir: Option<String>,
        git_url: Option<String>,
        as_template: bool,
        template_category: Option<String>,
    ) -> Result<Project, String> {
        self.copy_project_inner(
            source_id,
            new_name,
            new_desc,
            new_group_id,
            new_workspace_id,
            workspace_dir,
            git_url,
            as_template,
            template_category,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn copy_project_inner(
        &self,
        source_id: &str,
        new_name: Option<String>,
        new_desc: Option<String>,
        new_group_id: Option<String>,
        new_workspace_id: Option<String>,
        workspace_dir: Option<String>,
        git_url: Option<String>,
        as_template: bool,
        template_category: Option<String>,
        include_tasks: bool,
    ) -> Result<Project, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let src = Self::get_project_inner(&conn, source_id)?
            .ok_or_else(|| "源项目或模板不存在".to_owned())?;
        let new_id = short_id("proj");
        let now = now_ts();
        let final_name = new_name
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if as_template {
                    format!("{}（模板）", src.name)
                } else {
                    format!("{}（副本）", src.name)
                }
            });
        let final_desc = new_desc.unwrap_or_else(|| src.description.clone());
        let final_ws_id = new_workspace_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all")
            .map(str::to_owned)
            .unwrap_or_else(|| {
                if src.workspace_id.trim().is_empty() {
                    DEFAULT_WORKSPACE_ID.to_owned()
                } else {
                    src.workspace_id.clone()
                }
            });
        let final_group = new_group_id.unwrap_or_else(|| {
            if as_template || final_ws_id != src.workspace_id {
                String::new()
            } else {
                src.group_id.clone()
            }
        });
        let final_ws = workspace_dir.unwrap_or_default();
        let final_git_url = git_url.map(|s| s.trim().to_owned()).unwrap_or_else(|| {
            if as_template {
                String::new()
            } else {
                src.git_url.clone()
            }
        });
        let final_cat = template_category.unwrap_or_else(|| {
            if as_template {
                "自定义".to_owned()
            } else {
                String::new()
            }
        });

        conn.execute(
            "INSERT INTO projects (id, workspace_id, name, description, group_id, status, is_todo, is_template, template_category, starred, workspace_dir, git_url, cover, meta_json, background, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'active', 0, ?6, ?7, 0, ?8, ?9, ?10, ?11, ?12, ?13, ?13)",
            params![
                &new_id,
                &final_ws_id,
                &final_name,
                &final_desc,
                &final_group,
                bool_to_i64(as_template),
                &final_cat,
                &final_ws,
                &final_git_url,
                &src.cover,
                serde_json::to_string(&src.meta).unwrap_or_default(),
                &src.background,
                &now,
            ],
        )
        .map_err(|e| e.to_string())?;

        // Copy active lists
        let mut l_stmt = conn
            .prepare(&format!(
                "{LIST_SELECT_SQL} WHERE project_id = ?1 AND status != 'recycle' ORDER BY sort_order ASC"
            ))
            .map_err(|e| e.to_string())?;
        let lists: Vec<ProjectList> = l_stmt
            .query_map(params![source_id], row_to_list)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        let mut list_map = HashMap::new();
        for l in &lists {
            let nl = short_id("list");
            list_map.insert(l.id.clone(), nl.clone());
            conn.execute(
                "INSERT INTO project_lists (id, project_id, name, color, workflow_stage, sort_order, collapsed, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 'active', ?7, ?7)",
                params![nl, &new_id, &l.name, &l.color, &l.workflow_stage, l.sort_order, &now],
            )
            .map_err(|e| e.to_string())?;
        }

        if include_tasks {
            // Copy active tasks (top-level first, then subtasks)
            let mut t_stmt = conn
            .prepare(&format!(
                "{TASK_SELECT_SQL} WHERE t.project_id = ?1 AND t.status != 'recycle' ORDER BY t.parent_id ASC, t.sort_order ASC"
            ))
            .map_err(|e| e.to_string())?;
            let mut tasks: Vec<ProjectTask> = t_stmt
                .query_map(params![source_id], row_to_task)
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            tasks.sort_by_key(|t| if t.parent_id.is_empty() { 0 } else { 1 });

            let mut task_map = HashMap::new();
            for t in &tasks {
                let Some(new_lid) = list_map.get(&t.list_id) else {
                    continue;
                };
                let new_tid = short_id("task");
                let new_seq = Self::allocate_seq(&conn)?;
                task_map.insert(t.id.clone(), new_tid.clone());
                let new_pid = if t.parent_id.is_empty() {
                    String::new()
                } else {
                    task_map.get(&t.parent_id).cloned().unwrap_or_default()
                };
                conn.execute(
                "INSERT INTO project_tasks (id, seq, project_id, list_id, parent_id, title, description, status, kind, workflow_status, source, handler, window_id, note, blocked_by, duplicate_of, completed, finish_status, priority, owner, participants_json, start_date, due_date, plan_hours, actual_hours, progress, tags_json, custom_values_json, cover_file, sort_order, linked_agent_id, linked_session_id, created_at, updated_at, completed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', ?8, ?9, 'copy', '', '', '', NULL, NULL, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, '', ?22, '', '', ?23, ?23, ?24)",
                params![
                    &new_tid,
                    new_seq,
                    &new_id,
                    new_lid,
                    &new_pid,
                    &t.title,
                    &t.description,
                    &t.kind,
                    &t.workflow_status,
                    bool_to_i64(t.completed),
                    &t.finish_status,
                    &t.priority,
                    &t.owner,
                    serde_json::to_string(&t.participants).unwrap_or_else(|_| "[]".into()),
                    &t.start_date,
                    &t.due_date,
                    t.plan_hours,
                    t.actual_hours,
                    t.progress,
                    serde_json::to_string(&t.tags).unwrap_or_else(|_| "[]".into()),
                    serde_json::to_string(&t.custom_values).unwrap_or_else(|_| "{}".into()),
                    t.sort_order,
                    &now,
                    if t.completed { &now } else { "" },
                ],
            )
            .map_err(|e| e.to_string())?;
            }

            // Copy links
            let mut lnk_stmt = conn
            .prepare("SELECT source_task_id, target_task_id, link_type FROM project_task_links WHERE project_id = ?1")
            .map_err(|e| e.to_string())?;
            let link_rows: Vec<(String, String, String)> = lnk_stmt
                .query_map(params![source_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            for (src_tid, dst_tid, ltype) in link_rows {
                if let (Some(ns), Some(nd)) = (task_map.get(&src_tid), task_map.get(&dst_tid)) {
                    let _ = conn.execute(
                    "INSERT OR IGNORE INTO project_task_links (id, project_id, source_task_id, target_task_id, link_type, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![short_id("lnk"), &new_id, ns, nd, ltype, &now],
                );
                }
            }
        }

        Self::record_activity(
            &conn,
            &new_id,
            "",
            "你",
            "project_create",
            &format!("基于「{}」创建了「{final_name}」", src.name),
            json!({ "source_id": source_id }),
        );
        Self::get_project_inner(&conn, &new_id)?.ok_or_else(|| "复制项目失败".to_owned())
    }

    pub fn update_project(&self, id: &str, input: UpdateProjectInput) -> Result<Project, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let cur = Self::get_project_inner(&conn, id)?.ok_or_else(|| "项目不存在".to_owned())?;

        if cur.is_todo && matches!(input.status.as_deref(), Some("archived") | Some("recycle")) {
            return Err("个人 TODO 不支持归档或删除".to_owned());
        }

        let next_name = input
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&cur.name)
            .to_owned();
        let next_ws_id = input
            .workspace_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all")
            .map(|s| {
                if cur.is_todo {
                    cur.workspace_id.clone()
                } else {
                    s.to_owned()
                }
            })
            .unwrap_or_else(|| cur.workspace_id.clone());
        let next_desc = input.description.unwrap_or(cur.description);
        let next_group = if let Some(g) = input.group_id {
            g
        } else if next_ws_id != cur.workspace_id {
            String::new()
        } else {
            cur.group_id
        };
        let next_status = input
            .status
            .filter(|s| matches!(s.as_str(), "active" | "archived" | "recycle"))
            .unwrap_or(cur.status);
        let next_starred = input.starred.unwrap_or(cur.starred);
        let next_tpl = input.is_template.unwrap_or(cur.is_template);
        let next_tpl_cat = input.template_category.unwrap_or(cur.template_category);
        let next_ws = input.workspace_dir.unwrap_or(cur.workspace_dir);
        let next_git_url = input
            .git_url
            .map(|s| s.trim().to_owned())
            .unwrap_or(cur.git_url);
        let next_owner_agent_id = input
            .owner_agent_id
            .map(|s| s.trim().to_owned())
            .unwrap_or(cur.owner_agent_id);
        let next_reviewer_agent_id = input
            .reviewer_agent_id
            .map(|s| s.trim().to_owned())
            .unwrap_or(cur.reviewer_agent_id);
        let next_chat_group_id = input
            .chat_group_id
            .map(|s| s.trim().to_owned())
            .unwrap_or(cur.chat_group_id);
        let next_cover = input.cover.unwrap_or(cur.cover);
        let next_bg = input.background.unwrap_or(cur.background);
        let next_meta = input.meta.unwrap_or(cur.meta);
        let now = now_ts();

        conn.execute(
            "UPDATE projects
             SET name = ?2, workspace_id = ?3, description = ?4, group_id = ?5, status = ?6, starred = ?7,
                 is_template = ?8, template_category = ?9, workspace_dir = ?10, git_url = ?11, owner_agent_id = ?12,
                 cover = ?13, background = ?14, meta_json = ?15, updated_at = ?16, chat_group_id = ?17, reviewer_agent_id = ?18
             WHERE id = ?1",
            params![
                id,
                &next_name,
                &next_ws_id,
                &next_desc,
                &next_group,
                &next_status,
                bool_to_i64(next_starred),
                bool_to_i64(next_tpl),
                &next_tpl_cat,
                &next_ws,
                &next_git_url,
                &next_owner_agent_id,
                &next_cover,
                &next_bg,
                serde_json::to_string(&next_meta).unwrap_or_default(),
                &now,
                &next_chat_group_id,
                &next_reviewer_agent_id,
            ],
        )
        .map_err(|e| e.to_string())?;
        Self::record_activity(
            &conn,
            id,
            "",
            "你",
            "project_edit",
            "更新了项目设置",
            json!({}),
        );
        Self::get_project_inner(&conn, id)?.ok_or_else(|| "项目不存在".to_owned())
    }

    pub fn delete_project(&self, id: &str, force: bool) -> Result<(), String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let cur = Self::get_project_inner(&conn, id)?.ok_or_else(|| "项目不存在".to_owned())?;
        if cur.is_todo {
            return Err("个人 TODO 不支持删除".to_owned());
        }
        if force {
            conn.execute(
                "DELETE FROM project_tasks WHERE project_id = ?1",
                params![id],
            )
            .map_err(|e| e.to_string())?;
            conn.execute("DELETE FROM projects WHERE id = ?1", params![id])
                .map_err(|e| e.to_string())?;
        } else {
            conn.execute(
                "UPDATE projects SET status = 'recycle', updated_at = ?2 WHERE id = ?1",
                params![id, now_ts()],
            )
            .map_err(|e| e.to_string())?;
            Self::record_activity(
                &conn,
                id,
                "",
                "你",
                "project_remove",
                "将项目移到回收站",
                json!({}),
            );
        }
        Ok(())
    }

    pub fn get_snapshot(
        &self,
        id: &str,
        include_inactive: bool,
    ) -> Result<ProjectSnapshot, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let project = Self::get_project_inner(&conn, id)?.ok_or_else(|| "项目不存在".to_owned())?;

        let list_sql = if include_inactive {
            format!(
                "{LIST_SELECT_SQL} WHERE project_id = ?1 ORDER BY sort_order ASC, created_at ASC"
            )
        } else {
            format!(
                "{LIST_SELECT_SQL} WHERE project_id = ?1 AND status = 'active' ORDER BY sort_order ASC, created_at ASC"
            )
        };
        let mut l_stmt = conn.prepare(&list_sql).map_err(|e| e.to_string())?;
        let lists = l_stmt
            .query_map(params![id], row_to_list)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let task_sql = if include_inactive {
            format!("{TASK_SELECT_SQL} WHERE t.project_id = ?1 ORDER BY t.sort_order ASC, t.created_at ASC")
        } else {
            format!("{TASK_SELECT_SQL} WHERE t.project_id = ?1 AND t.status = 'active' ORDER BY t.sort_order ASC, t.created_at ASC")
        };
        let mut t_stmt = conn.prepare(&task_sql).map_err(|e| e.to_string())?;
        let tasks = t_stmt
            .query_map(params![id], row_to_task)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let mut lnk_stmt = conn
            .prepare(
                "SELECT id, project_id, source_task_id, target_task_id, link_type, created_at
                 FROM project_task_links WHERE project_id = ?1 ORDER BY created_at ASC",
            )
            .map_err(|e| e.to_string())?;
        let links = lnk_stmt
            .query_map(params![id], |r| {
                Ok(TaskLink {
                    id: r.get(0)?,
                    project_id: r.get(1)?,
                    source_task_id: r.get(2)?,
                    target_task_id: r.get(3)?,
                    link_type: r.get(4)?,
                    created_at: r.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let mut a_stmt = conn
            .prepare(
                "SELECT id, project_id, task_id, file_path, file_name, file_size, is_cover, created_at
                 FROM project_task_attachments WHERE project_id = ?1 ORDER BY created_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let attachments = a_stmt
            .query_map(params![id], |r| {
                Ok(TaskAttachment {
                    id: r.get(0)?,
                    project_id: r.get(1)?,
                    task_id: r.get(2)?,
                    file_path: r.get(3)?,
                    file_name: r.get(4)?,
                    file_size: r.get(5)?,
                    is_cover: i64_to_bool(r.get(6)?),
                    created_at: r.get(7)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        Ok(ProjectSnapshot {
            project,
            lists,
            tasks,
            links,
            attachments,
        })
    }

    pub fn create_list(
        &self,
        project_id: &str,
        input: CreateListInput,
    ) -> Result<ProjectList, String> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err("列表名称不能为空".to_owned());
        }
        let conn = self.conn.lock().expect("projects db poisoned");
        let _ =
            Self::get_project_inner(&conn, project_id)?.ok_or_else(|| "项目不存在".to_owned())?;
        let next_sort: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(sort_order) + 1, 0) FROM project_lists WHERE project_id = ?1",
                params![project_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let id = short_id("list");
        let now = now_ts();
        let color = if input.color.trim().is_empty() {
            "blue".to_owned()
        } else {
            input.color.trim().to_owned()
        };
        let stage = input
            .workflow_stage
            .as_deref()
            .map(str::trim)
            .filter(|s| {
                matches!(
                    *s,
                    "backlog" | "open" | "handling" | "review" | "done" | "archived"
                )
            })
            .unwrap_or_else(|| infer_workflow_stage_from_list_name(name))
            .to_owned();
        conn.execute(
            "INSERT INTO project_lists (id, project_id, name, color, workflow_stage, sort_order, collapsed, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 'active', ?7, ?7)",
            params![&id, project_id, name, &color, &stage, next_sort, &now],
        )
        .map_err(|e| e.to_string())?;
        Self::touch_project(&conn, project_id);
        Self::record_activity(
            &conn,
            project_id,
            "",
            "你",
            "list_add",
            &format!("新建列表「{name}」"),
            json!({ "workflow_stage": stage }),
        );
        conn.query_row(
            &format!("{LIST_SELECT_SQL} WHERE id = ?1"),
            params![&id],
            row_to_list,
        )
        .map_err(|e| e.to_string())
    }

    pub fn update_list(
        &self,
        list_id: &str,
        input: UpdateListInput,
    ) -> Result<ProjectList, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let cur: ProjectList = conn
            .query_row(
                &format!("{LIST_SELECT_SQL} WHERE id = ?1"),
                params![list_id],
                row_to_list,
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "列表不存在".to_owned())?;
        let next_name = input
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&cur.name)
            .to_owned();
        let next_color = input.color.unwrap_or(cur.color);
        let next_stage = input
            .workflow_stage
            .as_deref()
            .map(str::trim)
            .filter(|s| {
                matches!(
                    *s,
                    "backlog" | "open" | "handling" | "review" | "done" | "archived"
                )
            })
            .map(str::to_owned)
            .unwrap_or(cur.workflow_stage);
        let next_collapsed = input.collapsed.unwrap_or(cur.collapsed);
        let next_status = input
            .status
            .filter(|s| matches!(s.as_str(), "active" | "archived" | "recycle"))
            .unwrap_or(cur.status);
        let now = now_ts();
        conn.execute(
            "UPDATE project_lists SET name = ?2, color = ?3, workflow_stage = ?4, collapsed = ?5, status = ?6, updated_at = ?7 WHERE id = ?1",
            params![list_id, &next_name, &next_color, &next_stage, bool_to_i64(next_collapsed), &next_status, &now],
        )
        .map_err(|e| e.to_string())?;
        Self::touch_project(&conn, &cur.project_id);
        Self::record_activity(
            &conn,
            &cur.project_id,
            "",
            "你",
            "list_edit",
            &format!("编辑列表「{next_name}」"),
            json!({ "workflow_stage": next_stage }),
        );
        conn.query_row(
            &format!("{LIST_SELECT_SQL} WHERE id = ?1"),
            params![list_id],
            row_to_list,
        )
        .map_err(|e| e.to_string())
    }

    pub fn delete_list(&self, list_id: &str, force: bool) -> Result<(), String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let cur: ProjectList = conn
            .query_row(
                &format!("{LIST_SELECT_SQL} WHERE id = ?1"),
                params![list_id],
                row_to_list,
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "列表不存在".to_owned())?;
        if force {
            conn.execute(
                "DELETE FROM project_tasks WHERE list_id = ?1",
                params![list_id],
            )
            .map_err(|e| e.to_string())?;
            conn.execute("DELETE FROM project_lists WHERE id = ?1", params![list_id])
                .map_err(|e| e.to_string())?;
        } else {
            let now = now_ts();
            conn.execute(
                "UPDATE project_lists SET status = 'recycle', updated_at = ?2 WHERE id = ?1",
                params![list_id, &now],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "UPDATE project_tasks SET status = 'recycle', updated_at = ?2 WHERE list_id = ?1",
                params![list_id, &now],
            )
            .map_err(|e| e.to_string())?;
        }
        Self::touch_project(&conn, &cur.project_id);
        Self::record_activity(
            &conn,
            &cur.project_id,
            "",
            "你",
            "list_remove",
            &format!("移除列表「{}」", cur.name),
            json!({}),
        );
        Ok(())
    }

    pub fn reorder_lists(&self, project_id: &str, list_ids: &[String]) -> Result<(), String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let now = now_ts();
        for (idx, lid) in list_ids.iter().enumerate() {
            conn.execute(
                "UPDATE project_lists SET sort_order = ?3, updated_at = ?4 WHERE id = ?1 AND project_id = ?2",
                params![lid, project_id, idx as i64, &now],
            )
            .map_err(|e| e.to_string())?;
        }
        Self::touch_project(&conn, project_id);
        Ok(())
    }

    fn resolve_task_id_inner(conn: &Connection, task_ref: &str) -> Result<Option<String>, String> {
        let trimmed = task_ref.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let num_str = trimmed.strip_prefix('#').unwrap_or(trimmed).trim();
        if !num_str.is_empty() && num_str.chars().all(|c| c.is_ascii_digit()) {
            if let Ok(seq) = num_str.parse::<i64>() {
                if seq > 0 {
                    if let Some(id) = conn
                        .query_row(
                            "SELECT id FROM project_tasks WHERE seq = ?1",
                            params![seq],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?
                    {
                        return Ok(Some(id));
                    }
                }
            }
        }
        conn.query_row(
            "SELECT id FROM project_tasks WHERE id = ?1",
            params![trimmed],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    fn resolve_project_ref_inner(conn: &Connection, raw: &str) -> Option<Project> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Ok(Some(proj)) = Self::get_project_inner(conn, trimmed) {
            if !proj.is_template {
                return Some(proj);
            }
        }
        let target_slug = Self::derive_slug_raw(trimmed, trimmed, trimmed);
        let cleaned_raw = trimmed
            .trim_start_matches("projects/")
            .trim_end_matches(['/', '\\'])
            .to_ascii_lowercase();
        let Ok(mut stmt) = conn.prepare(&format!(
            "{PROJECT_SELECT_SQL} WHERE p.is_template = 0 AND p.is_todo = 0 AND p.status = 'active'"
        )) else {
            return None;
        };
        let Ok(rows) = stmt.query_map([], row_to_project) else {
            return None;
        };
        let projects: Vec<Project> = rows.flatten().collect();
        for p in &projects {
            let p_slug = Self::derive_slug_raw(&p.workspace_dir, &p.name, &p.id);
            let ws_clean = p
                .workspace_dir
                .trim()
                .trim_start_matches("projects/")
                .trim_end_matches(['/', '\\'])
                .to_ascii_lowercase();
            if p.id == trimmed
                || p_slug == target_slug
                || p_slug == cleaned_raw
                || (!ws_clean.is_empty() && ws_clean == cleaned_raw)
                || p.name.trim().eq_ignore_ascii_case(trimmed)
            {
                return Some(p.clone());
            }
        }
        None
    }

    fn list_workflow_stage_inner(conn: &Connection, list_id: &str) -> Option<String> {
        if list_id.trim().is_empty() {
            return None;
        }
        conn.query_row(
            "SELECT workflow_stage FROM project_lists WHERE id = ?1",
            params![list_id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    fn find_list_for_stage_inner(
        conn: &Connection,
        project_id: &str,
        stage: &str,
    ) -> Option<String> {
        if project_id.trim().is_empty() {
            return None;
        }
        let mut stmt = conn
            .prepare(&format!(
                "{LIST_SELECT_SQL} WHERE project_id = ?1 AND status = 'active' ORDER BY sort_order ASC, created_at ASC"
            ))
            .ok()?;
        let lists: Vec<ProjectList> = stmt
            .query_map(params![project_id], row_to_list)
            .ok()?
            .flatten()
            .collect();
        if lists.is_empty() {
            return None;
        }
        if let Some(hit) = lists.iter().find(|l| l.workflow_stage == stage) {
            return Some(hit.id.clone());
        }
        match stage {
            "review" => lists
                .iter()
                .find(|l| l.workflow_stage == "handling")
                .or_else(|| lists.iter().find(|l| l.workflow_stage == "open"))
                .or_else(|| lists.first())
                .map(|l| l.id.clone()),
            "backlog" => lists
                .iter()
                .find(|l| l.workflow_stage == "open")
                .or_else(|| lists.first())
                .map(|l| l.id.clone()),
            "handling" => lists
                .iter()
                .find(|l| l.workflow_stage == "open")
                .or_else(|| lists.first())
                .map(|l| l.id.clone()),
            "done" => lists.last().map(|l| l.id.clone()),
            _ => lists
                .iter()
                .find(|l| l.workflow_stage == "open")
                .or_else(|| lists.first())
                .map(|l| l.id.clone()),
        }
    }

    /// 写侧活跃态降级实时复核闸门（#35 / #72 裁决）：单点判定 + 审计留痕。
    /// 设计目标（#72 用户拍板）：**只拦「智能体凭滞后队列快照把 handling/review 卡
    /// 误拉回 open/backlog」**（实证 18s 滞后即造成过一次误流转）；人工路径一律
    /// 豁免（UI 显式带 allow_demote=true 放行）。`update_task` 与
    /// `reorder_tasks` / `batch_tasks("move")` 三条写路径共用同一守卫，防「拖拽
    /// 裸 SQL 绕过、智能体经拖拽通道误降级」的口径缺口——注意这与「人工拖拽豁免」
    /// 并不冲突：人工拖拽是 handler 本人（或前端带 allow_demote），不会被拦；
    /// 智能体路径（不带 opt-in、非 handler）无论走哪条通道都会被拦并留痕。
    ///
    /// 拦截形状：实时 handling/review/reviewing 的任务被非 handler 本人降级回
    /// open/backlog/blocked。豁免：handler 本人、`allow_demote=true` 显式确认、
    /// 以及 handler 为空的活跃卡（#72 裁决④：无「本人」可豁免时放行，避免死锁）。
    /// `blocked` 维持算降级目标（#72 裁决③：与读侧 `is_active_status` 口径对称，
    /// handling→blocked 属活跃度回退，须走确认通道）。
    ///
    /// 返回 `Ok(())` 放行；`Err(中文指引)` 拒绝（调用方直接透传给用户），并已在
    /// 事件流记录 `update_skipped_stale` 审计事件。`via` 用于审计备注区分来源
    /// （"update" / "reorder" / "batch"）。
    fn guard_active_demotion(
        conn: &Connection,
        cur: &ProjectTask,
        next_status: &str,
        actor: &str,
        via: &str,
        allow_demote: bool,
    ) -> Result<(), String> {
        let cur_active_demotable = matches!(
            cur.workflow_status.as_str(),
            "handling" | "review" | "reviewing"
        );
        // #72 裁决③：blocked 维持算降级目标——把 handling/review 卡挪出流水线
        //（哪怕标记为「被挡住」）本身就是活跃度回退，须走确认通道，与读侧
        // `is_active_status` 口径对称。
        let next_is_demotion = matches!(next_status, "open" | "backlog" | "blocked");
        // #72 裁决④：handler 为空的活跃卡放行降级——人工路径一律豁免口径下，
        // 未指派卡无「本人」可匹配，放行（任何人显式带 allow_demote 亦可）。
        let unassigned = cur.handler.trim().is_empty();
        let actor_is_handler =
            !cur.handler.trim().is_empty() && actor.trim().eq_ignore_ascii_case(cur.handler.trim());
        if !cur_active_demotable
            || !next_is_demotion
            || unassigned
            || actor_is_handler
            || allow_demote
        {
            return Ok(());
        }
        let now_guard = now_ts();
        let stale_note = format!(
            "update_skipped_stale: {} 试图把实时 {} 任务经 {} 降级为 {}（疑似滞后队列快照，已拒绝）",
            actor.trim(),
            cur.workflow_status,
            via,
            next_status
        );
        Self::record_task_event_inner(
            conn,
            &cur.id,
            cur.seq,
            actor,
            "update_skipped_stale",
            &cur.workflow_status,
            &cur.workflow_status,
            &stale_note,
            None,
            &now_guard,
        );
        Err(format!(
            "任务 #{} 当前为 {}（handler：{}），快照可能滞后，请先实时复核；如确需降级为 {}，请带 allow_demote=true 确认。",
            cur.seq,
            cur.workflow_status,
            if cur.handler.trim().is_empty() {
                "未指派"
            } else {
                cur.handler.trim()
            },
            next_status
        ))
    }

    fn record_task_event_inner(
        conn: &Connection,
        task_id: &str,
        task_seq: i64,
        actor: &str,
        verb: &str,
        from_status: &str,
        to_status: &str,
        note: &str,
        related_seq: Option<i64>,
        created_at: &str,
    ) {
        let clean_actor = {
            let trimmed = actor.trim();
            if trimmed.is_empty() {
                "user"
            } else {
                trimmed
            }
        };
        let _ = conn.execute(
            "INSERT INTO project_task_events (task_id, task_seq, actor, verb, from_status, to_status, note, related_seq, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                task_id,
                task_seq,
                clean_actor,
                verb,
                from_status,
                to_status,
                note.trim(),
                related_seq,
                created_at
            ],
        );
    }

    fn get_task_inner(conn: &Connection, task_ref: &str) -> Result<Option<ProjectTask>, String> {
        let Some(task_id) = Self::resolve_task_id_inner(conn, task_ref)? else {
            return Ok(None);
        };
        conn.query_row(
            &format!("{TASK_SELECT_SQL} WHERE t.id = ?1"),
            params![task_id],
            row_to_task,
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn create_task(
        &self,
        project_id: &str,
        input: CreateTaskInput,
    ) -> Result<ProjectTask, String> {
        let title = input.title.trim();
        if title.is_empty() {
            return Err("任务标题不能为空".to_owned());
        }
        let conn = self.conn.lock().expect("projects db poisoned");
        let proj =
            Self::get_project_inner(&conn, project_id)?.ok_or_else(|| "项目不存在".to_owned())?;

        // Validate or infer list inside this project
        let list_id = if input.parent_id.trim().is_empty() {
            let requested = input.list_id.trim();
            if requested.is_empty() {
                let stage = if input.workflow_status.trim().is_empty() {
                    "open"
                } else {
                    workflow_stage_for_status(&input.workflow_status)
                };
                Self::find_list_for_stage_inner(&conn, project_id, stage)
                    .ok_or_else(|| "目标列表不存在".to_owned())?
            } else {
                let valid: Option<String> = conn
                    .query_row(
                        "SELECT id FROM project_lists WHERE id = ?1 AND project_id = ?2",
                        params![requested, project_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                valid.ok_or_else(|| "目标列表不存在".to_owned())?
            }
        } else {
            let parent = Self::get_task_inner(&conn, input.parent_id.trim())?
                .ok_or_else(|| "父任务不存在".to_owned())?;
            if parent.project_id != project_id {
                return Err("父任务不属于当前项目".to_owned());
            }
            if !parent.parent_id.is_empty() {
                return Err("子任务不支持再创建子任务".to_owned());
            }
            parent.list_id
        };

        let next_sort: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(sort_order) + 1, 0) FROM project_tasks WHERE list_id = ?1 AND parent_id = ?2",
                params![&list_id, input.parent_id.trim()],
                |r| r.get(0),
            )
            .unwrap_or(0);

        let id = short_id("task");
        let seq = Self::allocate_seq(&conn)?;
        let now = now_ts();
        let kind = if input.kind.trim().is_empty() {
            "requirement".to_owned()
        } else {
            normalize_kind(&input.kind)
        };
        let list_stage =
            Self::list_workflow_stage_inner(&conn, &list_id).unwrap_or_else(|| "open".to_owned());
        let workflow_status =
            normalize_status(&input.workflow_status).unwrap_or_else(|| list_stage.clone());
        let completed = is_terminal_status(&workflow_status);
        let finish_status = if completed {
            default_done_status(&proj.meta)
        } else {
            default_open_status(&proj.meta)
        };
        let completed_at = if completed { now.as_str() } else { "" };
        let progress = if completed { 100 } else { 0 };
        let prio = if matches!(
            input.priority.as_str(),
            "very-low" | "low" | "normal" | "high" | "very-high"
        ) {
            input.priority.clone()
        } else {
            "normal".to_owned()
        };
        let source = if input.source.trim().is_empty() {
            "user".to_owned()
        } else {
            input.source.trim().to_owned()
        };
        let handler = input.handler.trim().to_owned();
        let linked_agent = if !input.linked_agent_id.trim().is_empty() {
            input.linked_agent_id.trim().to_owned()
        } else {
            handler.clone()
        };
        let owner = if !input.owner.trim().is_empty() {
            input.owner.trim().to_owned()
        } else {
            handler.clone()
        };

        conn.execute(
            "INSERT INTO project_tasks (id, seq, project_id, list_id, parent_id, title, description, status, kind, workflow_status, source, handler, window_id, note, blocked_by, duplicate_of, completed, finish_status, priority, owner, participants_json, start_date, due_date, plan_hours, actual_hours, progress, tags_json, custom_values_json, cover_file, sort_order, linked_agent_id, linked_session_id, created_at, updated_at, completed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', ?8, ?9, ?10, ?11, ?12, ?13, NULL, NULL, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, 0.0, ?22, ?23, ?24, '', ?25, ?26, '', ?27, ?27, ?28)",
            params![
                &id,
                seq,
                project_id,
                &list_id,
                input.parent_id.trim(),
                title,
                input.description.trim(),
                &kind,
                &workflow_status,
                &source,
                &handler,
                input.window_id.trim(),
                input.note.trim(),
                bool_to_i64(completed),
                &finish_status,
                &prio,
                &owner,
                serde_json::to_string(&input.participants).unwrap_or_else(|_| "[]".into()),
                sanitize_date(&input.start_date),
                sanitize_date(&input.due_date),
                input.plan_hours.max(0.0),
                progress,
                serde_json::to_string(&input.tags).unwrap_or_else(|_| "[]".into()),
                serde_json::to_string(&input.custom_values).unwrap_or_else(|_| "{}".into()),
                next_sort,
                &linked_agent,
                &now,
                completed_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        Self::record_task_event_inner(
            &conn,
            &id,
            seq,
            &source,
            "opened",
            "",
            &workflow_status,
            input.note.trim(),
            None,
            &now,
        );
        Self::touch_project(&conn, project_id);
        Self::record_activity(
            &conn,
            project_id,
            &id,
            if source == "user" { "你" } else { &source },
            "task_add",
            &format!("创建任务 #{seq}「{title}」"),
            json!({ "seq": seq, "kind": kind, "workflow_status": workflow_status }),
        );
        Self::get_task_inner(&conn, &id)?.ok_or_else(|| "创建任务失败".to_owned())
    }

    pub fn create_task_global(&self, input: CreateGlobalTaskInput) -> Result<ProjectTask, String> {
        let title = input.title.trim();
        if title.is_empty() {
            return Err("任务标题不能为空".to_owned());
        }
        let conn = self.conn.lock().expect("projects db poisoned");
        let resolved_proj = if !input.project_id.trim().is_empty() {
            Self::get_project_inner(&conn, input.project_id.trim())?
                .or_else(|| Self::resolve_project_ref_inner(&conn, &input.project_id))
        } else if !input.project.trim().is_empty() {
            Self::resolve_project_ref_inner(&conn, &input.project)
        } else {
            None
        };

        let project_id = resolved_proj
            .as_ref()
            .map(|p| p.id.clone())
            .unwrap_or_default();
        let workflow_status =
            normalize_status(&input.workflow_status).unwrap_or_else(|| "open".to_owned());
        let list_id = if !project_id.is_empty() {
            let requested = input.list_id.trim();
            if !requested.is_empty() {
                let valid: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM project_lists WHERE id = ?1 AND project_id = ?2)",
                        params![requested, &project_id],
                        |r| r.get(0),
                    )
                    .unwrap_or(false);
                if valid {
                    requested.to_owned()
                } else {
                    Self::find_list_for_stage_inner(
                        &conn,
                        &project_id,
                        workflow_stage_for_status(&workflow_status),
                    )
                    .unwrap_or_default()
                }
            } else {
                Self::find_list_for_stage_inner(
                    &conn,
                    &project_id,
                    workflow_stage_for_status(&workflow_status),
                )
                .unwrap_or_default()
            }
        } else {
            String::new()
        };

        let next_sort: i64 = if !list_id.is_empty() {
            conn.query_row(
                "SELECT COALESCE(MAX(sort_order) + 1, 0) FROM project_tasks WHERE list_id = ?1 AND parent_id = ''",
                params![&list_id],
                |r| r.get(0),
            )
            .unwrap_or(0)
        } else {
            0
        };

        let id = short_id("task");
        let seq = Self::allocate_seq(&conn)?;
        let now = now_ts();
        let kind = normalize_kind(&input.kind);
        let source = if input.source.trim().is_empty() {
            "user".to_owned()
        } else {
            input.source.trim().to_owned()
        };
        let handler = input.handler.trim().to_owned();
        let owner = if !input.owner.trim().is_empty() {
            input.owner.trim().to_owned()
        } else {
            handler.clone()
        };
        let completed = is_terminal_status(&workflow_status);
        let finish_status = match resolved_proj.as_ref() {
            Some(p) if completed => default_done_status(&p.meta),
            Some(p) => default_open_status(&p.meta),
            None if completed => "done".to_owned(),
            None => String::new(),
        };
        let completed_at = if completed { now.as_str() } else { "" };
        let prio = if matches!(
            input.priority.as_str(),
            "very-low" | "low" | "normal" | "high" | "very-high"
        ) {
            input.priority.clone()
        } else {
            "normal".to_owned()
        };

        conn.execute(
            "INSERT INTO project_tasks (id, seq, project_id, list_id, parent_id, title, description, status, kind, workflow_status, source, handler, window_id, note, blocked_by, duplicate_of, completed, finish_status, priority, owner, participants_json, start_date, due_date, plan_hours, actual_hours, progress, tags_json, custom_values_json, cover_file, sort_order, linked_agent_id, linked_session_id, created_at, updated_at, completed_at)
             VALUES (?1, ?2, ?3, ?4, '', ?5, ?6, 'active', ?7, ?8, ?9, ?10, ?11, ?12, NULL, NULL, ?13, ?14, ?15, ?16, '[]', '', '', 0.0, 0.0, ?17, ?18, '{}', '', ?19, ?20, '', ?21, ?21, ?22)",
            params![
                &id,
                seq,
                &project_id,
                &list_id,
                title,
                input.description.trim(),
                &kind,
                &workflow_status,
                &source,
                &handler,
                input.window_id.trim(),
                input.note.trim(),
                bool_to_i64(completed),
                &finish_status,
                &prio,
                &owner,
                if completed { 100 } else { 0 },
                serde_json::to_string(&input.tags).unwrap_or_else(|_| "[]".into()),
                next_sort,
                &handler,
                &now,
                completed_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        Self::record_task_event_inner(
            &conn,
            &id,
            seq,
            &source,
            "opened",
            "",
            &workflow_status,
            input.note.trim(),
            None,
            &now,
        );
        Self::touch_project(&conn, &project_id);
        Self::record_activity(
            &conn,
            &project_id,
            &id,
            if source == "user" { "你" } else { &source },
            "task_add",
            &format!("创建任务 #{seq}「{title}」"),
            json!({ "seq": seq, "kind": kind, "workflow_status": workflow_status }),
        );
        Self::get_task_inner(&conn, &id)?.ok_or_else(|| "创建任务失败".to_owned())
    }

    pub fn update_task(
        &self,
        task_ref: &str,
        input: UpdateTaskInput,
    ) -> Result<ProjectTask, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let cur = Self::get_task_inner(&conn, task_ref)?.ok_or_else(|| "任务不存在".to_owned())?;
        let task_id = cur.id.clone();

        let next_project_id = match input.project_id.as_deref() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    String::new()
                } else {
                    Self::resolve_project_ref_inner(&conn, trimmed)
                        .map(|p| p.id)
                        .or_else(|| {
                            Self::get_project_inner(&conn, trimmed)
                                .ok()
                                .flatten()
                                .map(|p| p.id)
                        })
                        .ok_or_else(|| "目标项目不存在".to_owned())?
                }
            }
            None => cur.project_id.clone(),
        };
        let proj = if next_project_id.is_empty() {
            None
        } else {
            Self::get_project_inner(&conn, &next_project_id)?
        };
        let actor = input
            .actor
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("user")
            .to_owned();

        let explicit_list = input
            .list_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut next_list = match explicit_list {
            Some(lid) if lid != cur.list_id || next_project_id != cur.project_id => {
                let exists: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM project_lists WHERE id = ?1 AND project_id = ?2)",
                        params![lid, &next_project_id],
                        |r| r.get(0),
                    )
                    .unwrap_or(false);
                if !exists {
                    return Err("目标列表不在当前项目中".to_owned());
                }
                lid.to_owned()
            }
            _ => {
                if next_project_id.is_empty() {
                    String::new()
                } else if next_project_id != cur.project_id {
                    Self::find_list_for_stage_inner(
                        &conn,
                        &next_project_id,
                        workflow_stage_for_status(&cur.workflow_status),
                    )
                    .unwrap_or_default()
                } else {
                    cur.list_id.clone()
                }
            }
        };

        let explicit_ws = input.workflow_status.as_deref().and_then(normalize_status);
        let mut next_workflow_status = if let Some(ws) = explicit_ws.clone() {
            ws
        } else if let Some(comp) = input.completed {
            if comp != cur.completed {
                if comp {
                    "done".to_owned()
                } else {
                    let stage = Self::list_workflow_stage_inner(&conn, &next_list);
                    if let Some(st) = stage.filter(|s| s != "done" && s != "archived") {
                        st
                    } else if cur.workflow_status == "done" {
                        "handling".to_owned()
                    } else {
                        "open".to_owned()
                    }
                }
            } else {
                cur.workflow_status.clone()
            }
        } else if next_list != cur.list_id && !next_list.is_empty() {
            Self::list_workflow_stage_inner(&conn, &next_list)
                .unwrap_or_else(|| cur.workflow_status.clone())
        } else {
            cur.workflow_status.clone()
        };

        // 终态防复活守卫：dismissed / duplicate / fixed 不允许被 update 直接拉回活跃流转态；
        // done 允许因看板取消勾选 / board_reopen / 拖出完成列而回到活跃流转态。
        let cur_hard_terminal = matches!(
            cur.workflow_status.as_str(),
            "dismissed" | "duplicate" | "fixed"
        );
        let allow_done_reopen = cur.workflow_status == "done"
            && (input.board_reopen || input.completed == Some(false) || explicit_list.is_some());
        if (cur_hard_terminal || (cur.workflow_status == "done" && !allow_done_reopen))
            && is_active_status(&next_workflow_status)
        {
            return Err(format!(
                "任务 #{} 已收口或归档（{}），不能直接流转回 {}。如确需重开，请使用显式 reopen 动作。",
                cur.seq, cur.workflow_status, next_workflow_status
            ));
        }

        // 写侧活跃态降级实时复核闸门（#35 / #72 裁决版）：实时 handling/review 的任务，
        // 非 handler 本人的 update 不得凭滞后队列快照降级回 open/backlog/blocked（实证
        // 18s 滞后即造成一次误流转）。拒绝时记 `update_skipped_stale` 审计事件（对齐读侧
        // 派发闸门命名）。豁免：①显式 `allow_demote=true`（调用方已实时复核并确认降级）；
        // ②handler 本人降级；③#72 裁决④——handler 为空的活跃卡放行降级（无「本人」可豁
        // 免时不应死锁，滞后快照场景下 handler 空卡也无在途执行者可被误伤）。
        // 注：Web UI / 工具枚举提供 `reviewing` 字面值，而 normalize_status 不映射它
        // （真值归一仅覆盖 in_review/verifying 等），故当前态判定须同时接受 `reviewing`。
        if let Err(err) = Self::guard_active_demotion(
            &conn,
            &cur,
            &next_workflow_status,
            actor.as_str(),
            "update",
            input.allow_demote,
        ) {
            return Err(err);
        }

        // 若通过 workflow_status / completed 改变了阶段，且未显式指定 list_id，则同步列位置（blocked 保持原列）
        if explicit_list.is_none()
            && !next_project_id.is_empty()
            && next_workflow_status != cur.workflow_status
            && next_workflow_status != "blocked"
        {
            let target_stage = workflow_stage_for_status(&next_workflow_status);
            let cur_stage = Self::list_workflow_stage_inner(&conn, &next_list);
            if cur_stage.as_deref() != Some(target_stage) {
                if let Some(aligned_lid) =
                    Self::find_list_for_stage_inner(&conn, &next_project_id, target_stage)
                {
                    next_list = aligned_lid;
                }
            }
        }
        // 若用户显式勾选/取消 completed 且 finish_status 来自自定义完成规则，保底对齐
        if explicit_ws.is_none()
            && input.completed == Some(true)
            && !is_terminal_status(&next_workflow_status)
        {
            next_workflow_status = "done".to_owned();
        }

        let want_completed = matches!(
            next_workflow_status.as_str(),
            "done" | "fixed" | "dismissed" | "duplicate"
        );
        let meta = proj.as_ref().map(|p| &p.meta);
        let default_meta = ProjectMeta::default();
        let meta_ref = meta.unwrap_or(&default_meta);
        let (next_completed, next_finish_status, next_completed_at) = sync_completion(
            meta_ref,
            Some(want_completed),
            input.finish_status.as_deref(),
            cur.completed,
            &cur.finish_status,
            &cur.completed_at,
        );

        let next_title = input
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&cur.title)
            .to_owned();
        let next_desc = input
            .description
            .clone()
            .unwrap_or_else(|| cur.description.clone());
        if input.description.is_some()
            && next_desc != cur.description
            && !cur.description.trim().is_empty()
        {
            let _ = conn.execute(
                "INSERT INTO project_task_desc_versions (id, task_id, content, author, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    short_id("ver"),
                    &task_id,
                    &cur.description,
                    &actor,
                    now_ts()
                ],
            );
        }

        let next_status = input
            .status
            .filter(|s| matches!(s.as_str(), "active" | "archived" | "recycle"))
            .unwrap_or_else(|| cur.status.clone());
        let next_kind = input
            .kind
            .as_deref()
            .map(normalize_kind)
            .unwrap_or_else(|| cur.kind.clone());
        let next_handler = input
            .handler
            .as_deref()
            .map(str::trim)
            .map(str::to_owned)
            .unwrap_or_else(|| cur.handler.clone());
        let next_note = input
            .note
            .as_deref()
            .map(str::trim)
            .map(str::to_owned)
            .unwrap_or_else(|| cur.note.clone());

        let keeps_relations = matches!(
            next_workflow_status.as_str(),
            "done" | "dismissed" | "fixed"
        );
        let next_blocked = if keeps_relations || next_workflow_status == "blocked" {
            cur.blocked_by
        } else {
            None
        };
        let next_dup = if keeps_relations || next_workflow_status == "duplicate" {
            cur.duplicate_of
        } else {
            None
        };

        let next_prio = input
            .priority
            .filter(|p| {
                matches!(
                    p.as_str(),
                    "very-low" | "low" | "normal" | "high" | "very-high"
                )
            })
            .unwrap_or_else(|| cur.priority.clone());
        let next_owner = input.owner.unwrap_or_else(|| cur.owner.clone());
        let next_participants = input
            .participants
            .unwrap_or_else(|| cur.participants.clone());
        let next_start = input
            .start_date
            .as_deref()
            .map(sanitize_date)
            .unwrap_or_else(|| cur.start_date.clone());
        let next_due = input
            .due_date
            .as_deref()
            .map(sanitize_date)
            .unwrap_or_else(|| cur.due_date.clone());
        let next_plan = input.plan_hours.unwrap_or(cur.plan_hours).max(0.0);
        let next_actual = input.actual_hours.unwrap_or(cur.actual_hours).max(0.0);
        let next_progress = input
            .progress
            .unwrap_or_else(|| {
                if next_completed && !cur.completed {
                    100
                } else if !next_completed && cur.completed {
                    cur.progress.min(90)
                } else {
                    cur.progress
                }
            })
            .clamp(0, 100);
        let next_tags = input.tags.unwrap_or_else(|| cur.tags.clone());
        let next_custom = input
            .custom_values
            .unwrap_or_else(|| cur.custom_values.clone());
        let next_cover = input.cover_file.unwrap_or_else(|| cur.cover_file.clone());
        let next_agent = input.linked_agent_id.unwrap_or_else(|| {
            if next_handler != cur.handler && !next_handler.is_empty() {
                next_handler.clone()
            } else {
                cur.linked_agent_id.clone()
            }
        });
        let next_session = input
            .linked_session_id
            .unwrap_or_else(|| cur.linked_session_id.clone());
        let now = now_ts();

        conn.execute(
            "UPDATE project_tasks
             SET project_id = ?2, list_id = ?3, title = ?4, description = ?5, status = ?6,
                 kind = ?7, workflow_status = ?8, handler = ?9, note = ?10,
                 blocked_by = ?11, duplicate_of = ?12, completed = ?13,
                 finish_status = ?14, priority = ?15, owner = ?16, participants_json = ?17,
                 start_date = ?18, due_date = ?19, plan_hours = ?20, actual_hours = ?21,
                 progress = ?22, tags_json = ?23, custom_values_json = ?24, cover_file = ?25,
                 linked_agent_id = ?26, linked_session_id = ?27,
                 updated_at = ?28, completed_at = ?29
             WHERE id = ?1",
            params![
                &task_id,
                &next_project_id,
                &next_list,
                &next_title,
                &next_desc,
                &next_status,
                &next_kind,
                &next_workflow_status,
                &next_handler,
                &next_note,
                next_blocked,
                next_dup,
                bool_to_i64(next_completed),
                &next_finish_status,
                &next_prio,
                &next_owner,
                serde_json::to_string(&next_participants).unwrap_or_else(|_| "[]".into()),
                &next_start,
                &next_due,
                next_plan,
                next_actual,
                next_progress,
                serde_json::to_string(&next_tags).unwrap_or_else(|_| "[]".into()),
                serde_json::to_string(&next_custom).unwrap_or_else(|_| "{}".into()),
                &next_cover,
                &next_agent,
                &next_session,
                &now,
                &next_completed_at,
            ],
        )
        .map_err(|e| e.to_string())?;

        // Keep child tasks' list_id / project_id aligned if parent moved
        if next_list != cur.list_id || next_project_id != cur.project_id {
            let _ = conn.execute(
                "UPDATE project_tasks SET project_id = ?2, list_id = ?3, updated_at = ?4 WHERE parent_id = ?1",
                params![&task_id, &next_project_id, &next_list, &now],
            );
        }

        if next_workflow_status != cur.workflow_status
            || next_note != cur.note
            || next_handler != cur.handler
            || next_title != cur.title
            || next_kind != cur.kind
        {
            let verb = if next_workflow_status != cur.workflow_status {
                next_workflow_status.clone()
            } else {
                "revised".to_owned()
            };
            Self::record_task_event_inner(
                &conn,
                &task_id,
                cur.seq,
                &actor,
                &verb,
                &cur.workflow_status,
                &next_workflow_status,
                &next_note,
                None,
                &now,
            );
        }

        let action_summary = if next_completed != cur.completed {
            if next_completed {
                format!("完成了任务 #{}「{next_title}」", cur.seq)
            } else {
                format!("重新打开任务 #{}「{next_title}」", cur.seq)
            }
        } else if next_workflow_status != cur.workflow_status {
            format!(
                "将任务 #{}「{next_title}」状态改为 {}",
                cur.seq, next_workflow_status
            )
        } else if next_list != cur.list_id {
            format!("移动任务 #{}「{next_title}」到其他列表", cur.seq)
        } else {
            format!("更新任务 #{}「{next_title}」", cur.seq)
        };
        Self::touch_project(&conn, &next_project_id);
        Self::record_activity(
            &conn,
            &next_project_id,
            &task_id,
            if actor == "user" { "你" } else { &actor },
            "task_edit",
            &action_summary,
            json!({ "seq": cur.seq, "workflow_status": next_workflow_status }),
        );
        Self::get_task_inner(&conn, &task_id)?.ok_or_else(|| "任务不存在".to_owned())
    }

    pub fn delete_task(&self, task_ref: &str, force: bool) -> Result<(), String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let cur = Self::get_task_inner(&conn, task_ref)?.ok_or_else(|| "任务不存在".to_owned())?;
        let task_id = cur.id.clone();
        if force {
            conn.execute(
                "DELETE FROM project_tasks WHERE id = ?1 OR parent_id = ?1",
                params![&task_id],
            )
            .map_err(|e| e.to_string())?;
        } else {
            let now = now_ts();
            conn.execute(
                "UPDATE project_tasks SET status = 'recycle', updated_at = ?2 WHERE id = ?1 OR parent_id = ?1",
                params![&task_id, &now],
            )
            .map_err(|e| e.to_string())?;
        }
        Self::touch_project(&conn, &cur.project_id);
        Self::record_activity(
            &conn,
            &cur.project_id,
            &task_id,
            "你",
            "task_remove",
            &format!("删除任务「{}」", cur.title),
            json!({}),
        );
        Ok(())
    }

    pub fn reorder_tasks(
        &self,
        project_id: &str,
        target_list_id: &str,
        ordered_task_ids: &[String],
        actor: &str,
        allow_demote: bool,
    ) -> Result<Vec<ProjectTask>, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let target_stage: Option<String> = conn
            .query_row(
                "SELECT workflow_stage FROM project_lists WHERE id = ?1 AND project_id = ?2",
                params![target_list_id, project_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(target_stage) = target_stage else {
            return Err("目标列表不在当前项目中".to_owned());
        };
        let proj = Self::get_project_inner(&conn, project_id)?;
        let meta = proj.as_ref().map(|p| p.meta.clone()).unwrap_or_default();
        let now = now_ts();
        let mut changed_tasks = Vec::new();
        for (idx, tid) in ordered_task_ids.iter().enumerate() {
            let Some(cur) = Self::get_task_inner(&conn, tid)? else {
                continue;
            };
            if cur.project_id != project_id {
                continue;
            }
            if cur.list_id != target_list_id {
                let want_ws = match target_stage.as_str() {
                    "backlog" | "open" | "handling" | "review" | "done" => target_stage.clone(),
                    "archived" => "dismissed".to_owned(),
                    _ => cur.workflow_status.clone(),
                };
                // #72 裁决（用户拍板）：人工拖拽视为「已实时复核」——handler 本人或
                // 带 allow_demote 的拖拽一律放行，闸门只拦智能体凭滞后快照的误降级。
                // 拖拽/批量移动与 update_task 共用同一守卫，防止智能体经裸 SQL 通道
                // 绕过闸门（口径缺口）；人工路径在此必然满足豁免条件，不受影响。
                Self::guard_active_demotion(&conn, &cur, &want_ws, actor, "reorder", allow_demote)?;
                let want_done = is_terminal_status(&want_ws);
                let (comp, fs, comp_at) = sync_completion(
                    &meta,
                    Some(want_done),
                    None,
                    cur.completed,
                    &cur.finish_status,
                    &cur.completed_at,
                );
                let next_prog = if comp {
                    100
                } else if want_ws == "review" {
                    cur.progress.max(80)
                } else if want_ws == "handling" {
                    cur.progress.max(10)
                } else {
                    cur.progress
                };
                conn.execute(
                    "UPDATE project_tasks
                     SET list_id = ?3, sort_order = ?4, workflow_status = ?5, completed = ?6,
                         finish_status = ?7, completed_at = ?8, progress = ?9, updated_at = ?10
                     WHERE id = ?1 AND project_id = ?2",
                    params![
                        &cur.id,
                        project_id,
                        target_list_id,
                        idx as i64,
                        &want_ws,
                        bool_to_i64(comp),
                        &fs,
                        &comp_at,
                        next_prog,
                        &now,
                    ],
                )
                .map_err(|e| e.to_string())?;
                if want_ws != cur.workflow_status {
                    Self::record_task_event_inner(
                        &conn,
                        &cur.id,
                        cur.seq,
                        "user",
                        &want_ws,
                        &cur.workflow_status,
                        &want_ws,
                        "",
                        None,
                        &now,
                    );
                }
                if let Some(updated) = Self::get_task_inner(&conn, &cur.id)? {
                    changed_tasks.push(updated);
                }
            } else {
                conn.execute(
                    "UPDATE project_tasks SET sort_order = ?3, updated_at = ?4 WHERE id = ?1 AND project_id = ?2",
                    params![&cur.id, project_id, idx as i64, &now],
                )
                .map_err(|e| e.to_string())?;
            }
            conn.execute(
                "UPDATE project_tasks SET list_id = ?2, updated_at = ?3 WHERE parent_id = ?1 AND project_id = ?4",
                params![&cur.id, target_list_id, &now, project_id],
            )
            .map_err(|e| e.to_string())?;
        }
        Self::touch_project(&conn, project_id);
        Ok(changed_tasks)
    }

    pub fn batch_tasks(&self, project_id: &str, input: BatchTasksInput) -> Result<usize, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let proj =
            Self::get_project_inner(&conn, project_id)?.ok_or_else(|| "项目不存在".to_owned())?;
        let now = now_ts();
        let actor = input
            .actor
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("user");
        let mut updated = 0usize;

        for tid in &input.task_ids {
            let Some(cur) = Self::get_task_inner(&conn, tid)? else {
                continue;
            };
            if cur.project_id != project_id {
                continue;
            }
            match input.action.as_str() {
                "move" => {
                    if let Some(lid) = input.target_list_id.as_deref() {
                        let stage = Self::list_workflow_stage_inner(&conn, lid)
                            .unwrap_or_else(|| cur.workflow_status.clone());
                        let want_ws = match stage.as_str() {
                            "backlog" | "open" | "handling" | "review" | "done" => stage,
                            "archived" => "dismissed".to_owned(),
                            _ => cur.workflow_status.clone(),
                        };
                        // #72 裁决（用户拍板）：批量移动与拖拽同守卫——只拦智能体
                        // 滞后快照误降级；人工路径（handler 本人 / allow_demote）放行。
                        Self::guard_active_demotion(
                            &conn,
                            &cur,
                            &want_ws,
                            actor,
                            "batch",
                            input.allow_demote,
                        )?;
                        let want_done = is_terminal_status(&want_ws);
                        let (comp, fs, comp_at) = sync_completion(
                            &proj.meta,
                            Some(want_done),
                            None,
                            cur.completed,
                            &cur.finish_status,
                            &cur.completed_at,
                        );
                        conn.execute(
                            "UPDATE project_tasks
                             SET list_id = ?2, workflow_status = ?3, completed = ?4, finish_status = ?5,
                                 completed_at = ?6, progress = ?7, updated_at = ?8
                             WHERE id = ?1",
                            params![
                                &cur.id,
                                lid,
                                &want_ws,
                                bool_to_i64(comp),
                                &fs,
                                &comp_at,
                                if comp { 100 } else { cur.progress },
                                &now
                            ],
                        )
                        .map_err(|e| e.to_string())?;
                        let _ = conn.execute(
                            "UPDATE project_tasks SET list_id = ?2, updated_at = ?3 WHERE parent_id = ?1",
                            params![&cur.id, lid, &now],
                        );
                        if want_ws != cur.workflow_status {
                            Self::record_task_event_inner(
                                &conn,
                                &cur.id,
                                cur.seq,
                                actor,
                                &want_ws,
                                &cur.workflow_status,
                                &want_ws,
                                "",
                                None,
                                &now,
                            );
                        }
                        updated += 1;
                    }
                }
                "complete" | "uncomplete" => {
                    let want = input.action == "complete";
                    let want_ws = if want {
                        "done".to_owned()
                    } else if cur.workflow_status == "done" {
                        "handling".to_owned()
                    } else {
                        "open".to_owned()
                    };
                    let next_lid = Self::find_list_for_stage_inner(
                        &conn,
                        project_id,
                        workflow_stage_for_status(&want_ws),
                    )
                    .unwrap_or_else(|| cur.list_id.clone());
                    let (comp, fs, comp_at) = sync_completion(
                        &proj.meta,
                        Some(want),
                        None,
                        cur.completed,
                        &cur.finish_status,
                        &cur.completed_at,
                    );
                    conn.execute(
                        "UPDATE project_tasks
                         SET list_id = ?2, workflow_status = ?3, completed = ?4, finish_status = ?5,
                             completed_at = ?6, progress = ?7, updated_at = ?8
                         WHERE id = ?1",
                        params![
                            &cur.id,
                            &next_lid,
                            &want_ws,
                            bool_to_i64(comp),
                            &fs,
                            &comp_at,
                            if comp { 100 } else { cur.progress },
                            &now
                        ],
                    )
                    .map_err(|e| e.to_string())?;
                    if want_ws != cur.workflow_status {
                        Self::record_task_event_inner(
                            &conn,
                            &cur.id,
                            cur.seq,
                            actor,
                            &want_ws,
                            &cur.workflow_status,
                            &want_ws,
                            "",
                            None,
                            &now,
                        );
                    }
                    updated += 1;
                }
                "priority" => {
                    if let Some(p) = input.priority.as_deref() {
                        conn.execute(
                            "UPDATE project_tasks SET priority = ?2, updated_at = ?3 WHERE id = ?1",
                            params![&cur.id, p, &now],
                        )
                        .map_err(|e| e.to_string())?;
                        updated += 1;
                    }
                }
                "owner" => {
                    let owner = input.owner.as_deref().unwrap_or("");
                    conn.execute(
                        "UPDATE project_tasks SET owner = ?2, updated_at = ?3 WHERE id = ?1",
                        params![&cur.id, owner, &now],
                    )
                    .map_err(|e| e.to_string())?;
                    updated += 1;
                }
                "tag" => {
                    if let Some(tag_id) = input.tag_id.as_deref() {
                        let mut tags = cur.tags.clone();
                        if !tags.iter().any(|t| t == tag_id) {
                            tags.push(tag_id.to_owned());
                            conn.execute(
                                "UPDATE project_tasks SET tags_json = ?2, updated_at = ?3 WHERE id = ?1",
                                params![&cur.id, serde_json::to_string(&tags).unwrap_or_else(|_| "[]".into()), &now],
                            )
                            .map_err(|e| e.to_string())?;
                        }
                        updated += 1;
                    }
                }
                "archive" => {
                    conn.execute(
                        "UPDATE project_tasks SET status = 'archived', workflow_status = 'dismissed', updated_at = ?2 WHERE id = ?1",
                        params![&cur.id, &now],
                    )
                    .map_err(|e| e.to_string())?;
                    updated += 1;
                }
                "recycle" => {
                    conn.execute(
                        "UPDATE project_tasks SET status = 'recycle', updated_at = ?2 WHERE id = ?1 OR parent_id = ?1",
                        params![&cur.id, &now],
                    )
                    .map_err(|e| e.to_string())?;
                    updated += 1;
                }
                "restore" => {
                    conn.execute(
                        "UPDATE project_tasks SET status = 'active', updated_at = ?2 WHERE id = ?1 OR parent_id = ?1",
                        params![&cur.id, &now],
                    )
                    .map_err(|e| e.to_string())?;
                    updated += 1;
                }
                "delete" => {
                    conn.execute(
                        "DELETE FROM project_tasks WHERE id = ?1 OR parent_id = ?1",
                        params![&cur.id],
                    )
                    .map_err(|e| e.to_string())?;
                    updated += 1;
                }
                _ => {}
            }
        }
        Self::touch_project(&conn, project_id);
        Self::record_activity(
            &conn,
            project_id,
            "",
            if actor == "user" { "你" } else { actor },
            "task_batch",
            &format!("批量处理了 {updated} 条任务（{}）", input.action),
            json!({ "action": input.action, "count": updated }),
        );
        Ok(updated)
    }

    pub fn relate_task(
        &self,
        task_ref: &str,
        action: &str,
        related_seq: Option<i64>,
        note: Option<&str>,
        actor: Option<&str>,
    ) -> Result<Option<ProjectTask>, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let Some(cur) = Self::get_task_inner(&conn, task_ref)? else {
            return Ok(None);
        };
        let now = now_ts();
        let clean_note = note.map(str::trim).unwrap_or("");
        let actor_str = actor
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("user")
            .to_owned();
        let (next_ws, next_blocked, next_dup, verb) = match action.trim() {
            "duplicate" => ("duplicate", cur.blocked_by, related_seq, "duplicated"),
            "block" => ("blocked", related_seq, cur.duplicate_of, "blocked"),
            "unblock" => ("open", None, cur.duplicate_of, "unblocked"),
            "close" | "fixed" | "done" => ("done", cur.blocked_by, cur.duplicate_of, "done"),
            "reopen" => ("open", None, None, "reopened"),
            "comment" => (
                cur.workflow_status.as_str(),
                cur.blocked_by,
                cur.duplicate_of,
                "commented",
            ),
            other => return Err(format!("unsupported task relate action: {other}")),
        };
        let next_list =
            if !cur.project_id.is_empty() && next_ws != cur.workflow_status && next_ws != "blocked"
            {
                Self::find_list_for_stage_inner(
                    &conn,
                    &cur.project_id,
                    workflow_stage_for_status(next_ws),
                )
                .unwrap_or_else(|| cur.list_id.clone())
            } else {
                cur.list_id.clone()
            };
        let want_done = is_terminal_status(next_ws);
        let proj = if cur.project_id.is_empty() {
            None
        } else {
            Self::get_project_inner(&conn, &cur.project_id)?
        };
        let default_meta = ProjectMeta::default();
        let meta_ref = proj.as_ref().map(|p| &p.meta).unwrap_or(&default_meta);
        let (next_completed, next_finish, next_completed_at) = sync_completion(
            meta_ref,
            Some(want_done),
            None,
            cur.completed,
            &cur.finish_status,
            &cur.completed_at,
        );
        let next_progress = if next_completed {
            100
        } else if !next_completed && cur.completed {
            cur.progress.min(90)
        } else {
            cur.progress
        };

        conn.execute(
            "UPDATE project_tasks
             SET list_id = ?2, workflow_status = ?3, blocked_by = ?4, duplicate_of = ?5,
                 note = CASE WHEN ?6 != '' THEN ?6 ELSE note END,
                 completed = ?7, finish_status = ?8, completed_at = ?9, progress = ?10, updated_at = ?11
             WHERE id = ?1",
            params![
                &cur.id,
                &next_list,
                next_ws,
                next_blocked,
                next_dup,
                clean_note,
                bool_to_i64(next_completed),
                &next_finish,
                &next_completed_at,
                next_progress,
                &now
            ],
        )
        .map_err(|e| e.to_string())?;

        Self::record_task_event_inner(
            &conn,
            &cur.id,
            cur.seq,
            &actor_str,
            verb,
            &cur.workflow_status,
            next_ws,
            clean_note,
            related_seq,
            &now,
        );
        Self::touch_project(&conn, &cur.project_id);
        Self::record_activity(
            &conn,
            &cur.project_id,
            &cur.id,
            if actor_str == "user" {
                "你"
            } else {
                &actor_str
            },
            "task_edit",
            &format!("任务 #{}「{}」执行动作：{}", cur.seq, cur.title, verb),
            json!({ "seq": cur.seq, "action": action, "workflow_status": next_ws }),
        );
        Self::get_task_inner(&conn, &cur.id)
    }

    pub fn get_task_with_events(
        &self,
        task_ref: &str,
    ) -> Result<Option<(ProjectTask, Vec<ProjectTaskEvent>)>, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let Some(task) = Self::get_task_inner(&conn, task_ref)? else {
            return Ok(None);
        };
        let mut ev_stmt = conn
            .prepare(
                "SELECT id, task_id, task_seq, actor, verb, from_status, to_status, note, related_seq, created_at
                 FROM project_task_events WHERE task_id = ?1 ORDER BY id ASC",
            )
            .map_err(|e| e.to_string())?;
        let events = ev_stmt
            .query_map(params![&task.id], row_to_task_event)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        Ok(Some((task, events)))
    }

    pub fn list_tasks_global(&self, filter: GlobalTaskFilter) -> Result<Vec<ProjectTask>, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let mut where_parts = vec![
            "t.status = 'active'".to_owned(),
            "(p.id IS NULL OR (p.is_template = 0 AND p.status = 'active'))".to_owned(),
        ];
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        if !filter.include_subtasks {
            where_parts.push("t.parent_id = ''".to_owned());
        }
        if let Some(pid) = filter
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if pid == "__unbound__" {
                where_parts.push("t.project_id = ''".to_owned());
            } else {
                where_parts.push("t.project_id = ?".to_owned());
                args.push(pid.to_owned().into());
            }
        }
        if let Some(pslug) = filter
            .project_slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if pslug == "__unbound__" {
                where_parts.push("t.project_id = ''".to_owned());
            } else if let Some(proj) = Self::resolve_project_ref_inner(&conn, pslug) {
                where_parts.push("t.project_id = ?".to_owned());
                args.push(proj.id.into());
            } else {
                where_parts
                    .push("(LOWER(COALESCE(p.slug, '')) = ? OR LOWER(p.name) = ?)".to_owned());
                let norm = Self::derive_slug_raw(pslug, pslug, pslug);
                args.push(norm.into());
                args.push(pslug.to_ascii_lowercase().into());
            }
        }
        if let Some((clause, clause_args)) =
            status_clause(filter.workflow_status.as_deref(), "t.workflow_status")
        {
            where_parts.push(clause);
            for a in clause_args {
                args.push(a.into());
            }
        }
        if let Some((clause, clause_args)) = kind_clause(filter.kind.as_deref(), "t.kind") {
            where_parts.push(clause);
            for a in clause_args {
                args.push(a.into());
            }
        }
        if let Some(handler) = filter
            .handler
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            where_parts.push("t.handler = ?".to_owned());
            args.push(handler.to_owned().into());
        }

        let lim = filter.limit.unwrap_or(200).clamp(1, 1000) as i64;
        let sql = format!(
            "{TASK_SELECT_SQL} WHERE {} ORDER BY t.updated_at DESC, t.seq DESC LIMIT ?",
            where_parts.join(" AND ")
        );
        args.push(lim.into());
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(args), row_to_task)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        Ok(rows)
    }

    pub fn list_active_autonomy_tasks(&self) -> Result<Vec<ProjectTask>, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let sql = format!(
            "{TASK_SELECT_SQL}
             WHERE t.status = 'active'
               AND t.parent_id = ''
               AND t.workflow_status IN ('open', 'handling', 'review')
               AND (p.id IS NULL OR (p.is_template = 0 AND p.is_todo = 0 AND p.status = 'active'))
             ORDER BY t.seq ASC
             LIMIT 500"
        );
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], row_to_task)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        Ok(rows)
    }

    /// #87 缺陷③测试钩子：把任务 `updated_at` 回拨到指定时刻（RFC3339），
    /// 用于模拟 review 态任务超阈值无人照看（不能真睡 10 分钟）。
    /// 仅 `cfg(test)` 可见，不进入生产构建。
    #[cfg(test)]
    pub(crate) fn set_task_updated_at_for_test(
        &self,
        task_id: &str,
        iso_ts: &str,
    ) -> Result<(), String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        conn.execute(
            "UPDATE project_tasks SET updated_at = ?1 WHERE id = ?2",
            rusqlite::params![iso_ts, task_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_backlog_tasks_for_plan_deduction(&self) -> Result<Vec<PlanDeductionTask>, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT p.id, COALESCE(p.slug, ''), p.workspace_dir, p.name,
                        t.id, t.seq, t.title, t.priority, COALESCE(l.name, ''), t.workflow_status
                 FROM project_tasks t
                 JOIN projects p ON p.id = t.project_id
                 LEFT JOIN project_lists l ON l.id = t.list_id
                 WHERE p.is_template = 0
                   AND p.is_todo = 0
                   AND p.status = 'active'
                   AND t.status = 'active'
                   AND t.completed = 0
                   AND t.parent_id = ''
                   AND (t.workflow_status = 'backlog' OR (t.workflow_status = 'open' AND TRIM(t.handler) = ''))
                 ORDER BY
                   CASE WHEN t.workflow_status = 'open' THEN 0 ELSE 1 END,
                   t.sort_order ASC,
                   t.seq ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                let pid: String = row.get(0)?;
                let raw_slug: String = row.get(1).unwrap_or_default();
                let ws_dir: String = row.get(2).unwrap_or_default();
                let pname: String = row.get(3).unwrap_or_default();
                let project_slug = if !raw_slug.trim().is_empty() {
                    Self::derive_slug_raw(&raw_slug, &pname, &pid)
                } else {
                    Self::derive_slug_raw(&ws_dir, &pname, &pid)
                };
                Ok(PlanDeductionTask {
                    project_id: pid,
                    project_slug,
                    task_id: row.get(4)?,
                    task_seq: row.get(5)?,
                    title: row.get(6)?,
                    priority: row.get(7).unwrap_or_else(|_| "normal".to_owned()),
                    list_name: row.get(8).unwrap_or_default(),
                    workflow_status: row.get(9).unwrap_or_else(|_| "backlog".to_owned()),
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        Ok(rows)
    }

    pub fn count_recent_task_events(
        &self,
        task_seq: i64,
        within_secs: i64,
    ) -> Result<usize, String> {
        let cutoff = (Utc::now() - chrono::Duration::seconds(within_secs.max(1))).to_rfc3339();
        let conn = self.conn.lock().expect("projects db poisoned");
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM project_task_events WHERE task_seq = ?1 AND created_at >= ?2",
                params![task_seq, cutoff],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        Ok(count.max(0) as usize)
    }

    pub fn convert_task(
        &self,
        task_ref: &str,
        parent_id: Option<&str>,
    ) -> Result<ProjectTask, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let cur = Self::get_task_inner(&conn, task_ref)?.ok_or_else(|| "任务不存在".to_owned())?;
        let task_id = cur.id.as_str();
        let now = now_ts();
        match parent_id.map(str::trim).filter(|s| !s.is_empty()) {
            None => {
                // Promote subtask to top-level task
                conn.execute(
                    "UPDATE project_tasks SET parent_id = '', updated_at = ?2 WHERE id = ?1",
                    params![task_id, &now],
                )
                .map_err(|e| e.to_string())?;
                Self::record_activity(
                    &conn,
                    &cur.project_id,
                    task_id,
                    "你",
                    "task_edit",
                    &format!("将「{}」转为独立任务", cur.title),
                    json!({}),
                );
            }
            Some(pid) => {
                if cur.subtask_total > 0 {
                    return Err("已有子任务的卡片不能降级为子任务".to_owned());
                }
                let target =
                    Self::get_task_inner(&conn, pid)?.ok_or_else(|| "父任务不存在".to_owned())?;
                if target.id == task_id {
                    return Err("任务不能成为自身的子任务".to_owned());
                }
                if target.project_id != cur.project_id || !target.parent_id.is_empty() {
                    return Err("目标父任务不合法".to_owned());
                }
                conn.execute(
                    "UPDATE project_tasks SET parent_id = ?2, list_id = ?3, updated_at = ?4 WHERE id = ?1",
                    params![task_id, &target.id, &target.list_id, &now],
                )
                .map_err(|e| e.to_string())?;
                Self::record_activity(
                    &conn,
                    &cur.project_id,
                    task_id,
                    "你",
                    "task_edit",
                    &format!("将「{}」转为子任务", cur.title),
                    json!({}),
                );
            }
        }
        Self::touch_project(&conn, &cur.project_id);
        Self::get_task_inner(&conn, task_id)?.ok_or_else(|| "任务不存在".to_owned())
    }

    pub fn get_task_detail(&self, task_ref: &str) -> Result<TaskDetailResponse, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let task = Self::get_task_inner(&conn, task_ref)?.ok_or_else(|| "任务不存在".to_owned())?;
        let task_id = task.id.as_str();

        let mut s_stmt = conn
            .prepare(&format!(
                "{TASK_SELECT_SQL} WHERE t.parent_id = ?1 AND t.status != 'recycle' ORDER BY t.sort_order ASC, t.created_at ASC"
            ))
            .map_err(|e| e.to_string())?;
        let subtasks = s_stmt
            .query_map(params![task_id], row_to_task)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let mut a_stmt = conn
            .prepare(
                "SELECT id, project_id, task_id, file_path, file_name, file_size, is_cover, created_at
                 FROM project_task_attachments WHERE task_id = ?1 ORDER BY created_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let attachments = a_stmt
            .query_map(params![task_id], |r| {
                Ok(TaskAttachment {
                    id: r.get(0)?,
                    project_id: r.get(1)?,
                    task_id: r.get(2)?,
                    file_path: r.get(3)?,
                    file_name: r.get(4)?,
                    file_size: r.get(5)?,
                    is_cover: i64_to_bool(r.get(6)?),
                    created_at: r.get(7)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let mut c_stmt = conn
            .prepare(
                "SELECT id, project_id, task_id, author, content, created_at, updated_at
                 FROM project_task_comments WHERE task_id = ?1 ORDER BY created_at ASC",
            )
            .map_err(|e| e.to_string())?;
        let comments = c_stmt
            .query_map(params![task_id], |r| {
                Ok(TaskComment {
                    id: r.get(0)?,
                    project_id: r.get(1)?,
                    task_id: r.get(2)?,
                    author: r.get(3)?,
                    content: r.get(4)?,
                    created_at: r.get(5)?,
                    updated_at: r.get(6)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let mut v_stmt = conn
            .prepare(
                "SELECT id, task_id, content, author, created_at
                 FROM project_task_desc_versions WHERE task_id = ?1 ORDER BY created_at DESC LIMIT 30",
            )
            .map_err(|e| e.to_string())?;
        let desc_versions = v_stmt
            .query_map(params![task_id], |r| {
                Ok(TaskDescVersion {
                    id: r.get(0)?,
                    task_id: r.get(1)?,
                    content: r.get(2)?,
                    author: r.get(3)?,
                    created_at: r.get(4)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let mut act_stmt = conn
            .prepare(
                "SELECT id, project_id, task_id, actor, action_type, summary, detail_json, created_at
                 FROM project_activities WHERE task_id = ?1 ORDER BY created_at DESC LIMIT 50",
            )
            .map_err(|e| e.to_string())?;
        let activities = act_stmt
            .query_map(params![task_id], |r| {
                let d: String = r.get(6)?;
                Ok(ProjectActivity {
                    id: r.get(0)?,
                    project_id: r.get(1)?,
                    task_id: r.get(2)?,
                    actor: r.get(3)?,
                    action_type: r.get(4)?,
                    summary: r.get(5)?,
                    detail_json: serde_json::from_str(&d).unwrap_or(json!({})),
                    created_at: r.get(7)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let mut lnk_stmt = conn
            .prepare(
                "SELECT id, project_id, source_task_id, target_task_id, link_type, created_at
                 FROM project_task_links WHERE source_task_id = ?1 OR target_task_id = ?1",
            )
            .map_err(|e| e.to_string())?;
        let links = lnk_stmt
            .query_map(params![task_id], |r| {
                Ok(TaskLink {
                    id: r.get(0)?,
                    project_id: r.get(1)?,
                    source_task_id: r.get(2)?,
                    target_task_id: r.get(3)?,
                    link_type: r.get(4)?,
                    created_at: r.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let mut ev_stmt = conn
            .prepare(
                "SELECT id, task_id, task_seq, actor, verb, from_status, to_status, note, related_seq, created_at
                 FROM project_task_events WHERE task_id = ?1 ORDER BY id ASC",
            )
            .map_err(|e| e.to_string())?;
        let events = ev_stmt
            .query_map(params![task_id], row_to_task_event)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        Ok(TaskDetailResponse {
            task,
            subtasks,
            attachments,
            comments,
            desc_versions,
            activities,
            links,
            events,
        })
    }

    pub fn restore_desc_version(
        &self,
        task_ref: &str,
        ver_id: &str,
    ) -> Result<ProjectTask, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let cur = Self::get_task_inner(&conn, task_ref)?.ok_or_else(|| "任务不存在".to_owned())?;
        let task_id = cur.id.as_str();
        let ver_content: String = conn
            .query_row(
                "SELECT content FROM project_task_desc_versions WHERE id = ?1 AND task_id = ?2",
                params![ver_id, task_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "历史版本不存在".to_owned())?;

        let now = now_ts();
        if !cur.description.trim().is_empty() && cur.description != ver_content {
            let _ = conn.execute(
                "INSERT INTO project_task_desc_versions (id, task_id, content, author, created_at) VALUES (?1, ?2, ?3, '你', ?4)",
                params![short_id("ver"), task_id, &cur.description, &now],
            );
        }
        conn.execute(
            "UPDATE project_tasks SET description = ?2, updated_at = ?3 WHERE id = ?1",
            params![task_id, &ver_content, &now],
        )
        .map_err(|e| e.to_string())?;
        Self::record_activity(
            &conn,
            &cur.project_id,
            task_id,
            "你",
            "task_edit",
            "还原了任务描述历史版本",
            json!({}),
        );
        Self::get_task_inner(&conn, task_id)?.ok_or_else(|| "任务不存在".to_owned())
    }

    pub fn add_link(
        &self,
        project_id: &str,
        source_task_id: &str,
        target_task_id: &str,
        link_type: &str,
    ) -> Result<TaskLink, String> {
        if source_task_id == target_task_id {
            return Err("不能连接任务自身".to_owned());
        }
        let ltype = match link_type {
            "SS" | "FF" | "SF" => link_type,
            _ => "FS",
        };
        let conn = self.conn.lock().expect("projects db poisoned");
        let src = Self::get_task_inner(&conn, source_task_id)?
            .ok_or_else(|| "前置任务不存在".to_owned())?;
        let dst = Self::get_task_inner(&conn, target_task_id)?
            .ok_or_else(|| "后续任务不存在".to_owned())?;
        if src.project_id != project_id || dst.project_id != project_id {
            return Err("跨项目不能建立依赖连接".to_owned());
        }
        let id = short_id("lnk");
        let now = now_ts();
        conn.execute(
            "INSERT INTO project_task_links (id, project_id, source_task_id, target_task_id, link_type, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![&id, project_id, source_task_id, target_task_id, ltype, &now],
        )
        .map_err(|e| format!("添加依赖连线失败（可能已存在）：{e}"))?;
        Self::touch_project(&conn, project_id);
        Self::record_activity(
            &conn,
            project_id,
            source_task_id,
            "你",
            "link_add",
            &format!("建立 {ltype} 依赖：「{}」→「{}」", src.title, dst.title),
            json!({}),
        );
        Ok(TaskLink {
            id,
            project_id: project_id.to_owned(),
            source_task_id: source_task_id.to_owned(),
            target_task_id: target_task_id.to_owned(),
            link_type: ltype.to_owned(),
            created_at: now,
        })
    }

    pub fn delete_link(&self, link_id: &str) -> Result<(), String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let project_id: Option<String> = conn
            .query_row(
                "SELECT project_id FROM project_task_links WHERE id = ?1",
                params![link_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let pid = project_id.ok_or_else(|| "依赖连线不存在".to_owned())?;
        conn.execute(
            "DELETE FROM project_task_links WHERE id = ?1",
            params![link_id],
        )
        .map_err(|e| e.to_string())?;
        Self::touch_project(&conn, &pid);
        Ok(())
    }

    pub fn add_attachment(
        &self,
        task_id: &str,
        file_path: &str,
        file_name: &str,
        file_size: i64,
        is_cover: bool,
    ) -> Result<TaskAttachment, String> {
        let clean_path = file_path
            .trim()
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_owned();
        if clean_path.is_empty() {
            return Err("附件文件路径不能为空".to_owned());
        }
        let conn = self.conn.lock().expect("projects db poisoned");
        let task = Self::get_task_inner(&conn, task_id)?.ok_or_else(|| "任务不存在".to_owned())?;
        let resolved_task_id = task.id.clone();
        let final_name = if file_name.trim().is_empty() {
            clean_path
                .split('/')
                .next_back()
                .unwrap_or(&clean_path)
                .to_owned()
        } else {
            file_name.trim().to_owned()
        };
        let id = short_id("att");
        let now = now_ts();
        if is_cover {
            let _ = conn.execute(
                "UPDATE project_task_attachments SET is_cover = 0 WHERE task_id = ?1",
                params![&resolved_task_id],
            );
            let _ = conn.execute(
                "UPDATE project_tasks SET cover_file = ?2, updated_at = ?3 WHERE id = ?1",
                params![&resolved_task_id, &clean_path, &now],
            );
        }
        conn.execute(
            "INSERT INTO project_task_attachments (id, project_id, task_id, file_path, file_name, file_size, is_cover, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![&id, &task.project_id, &resolved_task_id, &clean_path, &final_name, file_size, bool_to_i64(is_cover), &now],
        )
        .map_err(|e| e.to_string())?;
        Self::touch_project(&conn, &task.project_id);
        Self::record_activity(
            &conn,
            &task.project_id,
            &resolved_task_id,
            "你",
            "task_file",
            &format!("添加附件「{final_name}」"),
            json!({}),
        );
        Ok(TaskAttachment {
            id,
            project_id: task.project_id,
            task_id: resolved_task_id,
            file_path: clean_path,
            file_name: final_name,
            file_size,
            is_cover,
            created_at: now,
        })
    }

    pub fn update_attachment(
        &self,
        att_id: &str,
        is_cover: bool,
    ) -> Result<TaskAttachment, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let att: TaskAttachment = conn
            .query_row(
                "SELECT id, project_id, task_id, file_path, file_name, file_size, is_cover, created_at FROM project_task_attachments WHERE id = ?1",
                params![att_id],
                |r| {
                    Ok(TaskAttachment {
                        id: r.get(0)?,
                        project_id: r.get(1)?,
                        task_id: r.get(2)?,
                        file_path: r.get(3)?,
                        file_name: r.get(4)?,
                        file_size: r.get(5)?,
                        is_cover: i64_to_bool(r.get(6)?),
                        created_at: r.get(7)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "附件不存在".to_owned())?;
        let now = now_ts();
        if is_cover {
            conn.execute(
                "UPDATE project_task_attachments SET is_cover = 0 WHERE task_id = ?1",
                params![&att.task_id],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "UPDATE project_task_attachments SET is_cover = 1 WHERE id = ?1",
                params![att_id],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "UPDATE project_tasks SET cover_file = ?2, updated_at = ?3 WHERE id = ?1",
                params![&att.task_id, &att.file_path, &now],
            )
            .map_err(|e| e.to_string())?;
        } else {
            conn.execute(
                "UPDATE project_task_attachments SET is_cover = 0 WHERE id = ?1",
                params![att_id],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "UPDATE project_tasks SET cover_file = '', updated_at = ?2 WHERE id = ?1 AND cover_file = ?3",
                params![&att.task_id, &now, &att.file_path],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(TaskAttachment { is_cover, ..att })
    }

    pub fn delete_attachment(&self, att_id: &str) -> Result<(), String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let row: Option<(String, String, bool)> = conn
            .query_row(
                "SELECT task_id, project_id, is_cover FROM project_task_attachments WHERE id = ?1",
                params![att_id],
                |r| Ok((r.get(0)?, r.get(1)?, i64_to_bool(r.get(2)?))),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let (task_id, project_id, was_cover) = row.ok_or_else(|| "附件不存在".to_owned())?;
        conn.execute(
            "DELETE FROM project_task_attachments WHERE id = ?1",
            params![att_id],
        )
        .map_err(|e| e.to_string())?;
        if was_cover {
            let _ = conn.execute(
                "UPDATE project_tasks SET cover_file = '' WHERE id = ?1",
                params![task_id],
            );
        }
        Self::touch_project(&conn, &project_id);
        Ok(())
    }

    pub fn add_comment(
        &self,
        task_id: &str,
        author: &str,
        content: &str,
    ) -> Result<TaskComment, String> {
        let body = content.trim();
        if body.is_empty() {
            return Err("评论内容不能为空".to_owned());
        }
        let conn = self.conn.lock().expect("projects db poisoned");
        let task = Self::get_task_inner(&conn, task_id)?.ok_or_else(|| "任务不存在".to_owned())?;
        let resolved_task_id = task.id.clone();
        let id = short_id("cmt");
        let now = now_ts();
        let who = if author.trim().is_empty() {
            "你"
        } else {
            author.trim()
        };
        conn.execute(
            "INSERT INTO project_task_comments (id, project_id, task_id, author, content, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![&id, &task.project_id, &resolved_task_id, who, body, &now],
        )
        .map_err(|e| e.to_string())?;
        Self::touch_project(&conn, &task.project_id);
        Self::record_activity(
            &conn,
            &task.project_id,
            &resolved_task_id,
            who,
            "comment_add",
            &format!("在「{}」发表了评论", task.title),
            json!({}),
        );
        Ok(TaskComment {
            id,
            project_id: task.project_id,
            task_id: resolved_task_id,
            author: who.to_owned(),
            content: body.to_owned(),
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn update_comment(&self, comment_id: &str, content: &str) -> Result<TaskComment, String> {
        let body = content.trim();
        if body.is_empty() {
            return Err("评论内容不能为空".to_owned());
        }
        let conn = self.conn.lock().expect("projects db poisoned");
        let cur: TaskComment = conn
            .query_row(
                "SELECT id, project_id, task_id, author, content, created_at, updated_at FROM project_task_comments WHERE id = ?1",
                params![comment_id],
                |r| {
                    Ok(TaskComment {
                        id: r.get(0)?,
                        project_id: r.get(1)?,
                        task_id: r.get(2)?,
                        author: r.get(3)?,
                        content: r.get(4)?,
                        created_at: r.get(5)?,
                        updated_at: r.get(6)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "评论不存在".to_owned())?;
        let now = now_ts();
        conn.execute(
            "UPDATE project_task_comments SET content = ?2, updated_at = ?3 WHERE id = ?1",
            params![comment_id, body, &now],
        )
        .map_err(|e| e.to_string())?;
        Ok(TaskComment {
            content: body.to_owned(),
            updated_at: now,
            ..cur
        })
    }

    pub fn delete_comment(&self, comment_id: &str) -> Result<(), String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let n = conn
            .execute(
                "DELETE FROM project_task_comments WHERE id = ?1",
                params![comment_id],
            )
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("评论不存在".to_owned());
        }
        Ok(())
    }

    pub fn list_activities(
        &self,
        project_id: &str,
        limit: usize,
    ) -> Result<Vec<ProjectActivity>, String> {
        let conn = self.conn.lock().expect("projects db poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, project_id, task_id, actor, action_type, summary, detail_json, created_at
                 FROM project_activities WHERE project_id = ?1 ORDER BY created_at DESC LIMIT ?2",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![project_id, limit as i64], |r| {
                let d: String = r.get(6)?;
                Ok(ProjectActivity {
                    id: r.get(0)?,
                    project_id: r.get(1)?,
                    task_id: r.get(2)?,
                    actor: r.get(3)?,
                    action_type: r.get(4)?,
                    summary: r.get(5)?,
                    detail_json: serde_json::from_str(&d).unwrap_or(json!({})),
                    created_at: r.get(7)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        Ok(rows)
    }

    pub fn my_tasks(&self, workspace_id: Option<&str>) -> Result<MyTasksResponse, String> {
        let ws_filter = normalize_workspace_filter(workspace_id);
        let conn = self.conn.lock().expect("projects db poisoned");
        let (ws_clause, bound): (&str, Vec<rusqlite::types::Value>) = if let Some(ws) = ws_filter {
            (" AND p.workspace_id = ?1", vec![ws.to_owned().into()])
        } else {
            ("", Vec::new())
        };
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {TASK_SELECT_COLUMNS}, COALESCE(l.name, ''), COALESCE(p.is_todo, 0)
                 FROM project_tasks t
                 JOIN projects p ON p.id = t.project_id
                 JOIN project_lists l ON l.id = t.list_id
                 WHERE p.is_template = 0 AND p.status = 'active' AND t.status = 'active' AND t.parent_id = ''{ws_clause}
                 ORDER BY t.completed ASC, CASE WHEN t.due_date = '' THEN 1 ELSE 0 END ASC, t.due_date ASC, t.updated_at DESC
                 LIMIT 500"
            ))
            .map_err(|e| e.to_string())?;
        let items: Vec<MyTaskItem> = stmt
            .query_map(rusqlite::params_from_iter(bound), |row| {
                let task = row_to_task(row)?;
                let list_name: String = row.get(41)?;
                let project_is_todo = i64_to_bool(row.get(42)?);
                Ok(MyTaskItem {
                    task,
                    list_name,
                    project_is_todo,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let today = today_local().format("%Y-%m-%d").to_string();
        let mut stats = MyTaskStats {
            total: items.len() as i64,
            todo: 0,
            done: 0,
            today: 0,
            overdue: 0,
        };
        for it in &items {
            if it.task.completed {
                stats.done += 1;
            } else {
                stats.todo += 1;
                if !it.task.due_date.is_empty() {
                    if it.task.due_date == today {
                        stats.today += 1;
                    } else if it.task.due_date < today {
                        stats.overdue += 1;
                    }
                }
            }
        }
        Ok(MyTasksResponse { stats, items })
    }

    pub fn calendar_tasks(&self, workspace_id: Option<&str>) -> Result<Vec<MyTaskItem>, String> {
        let all = self.my_tasks(workspace_id)?;
        Ok(all
            .items
            .into_iter()
            .filter(|it| !it.task.start_date.is_empty() || !it.task.due_date.is_empty())
            .collect())
    }

    pub fn analytics(&self, project_id: &str) -> Result<ProjectAnalytics, String> {
        let snap = self.get_snapshot(project_id, false)?;
        let today_date = today_local();
        let today_str = today_date.format("%Y-%m-%d").to_string();

        let top_tasks: Vec<&ProjectTask> = snap
            .tasks
            .iter()
            .filter(|t| t.parent_id.is_empty())
            .collect();

        let mut total = 0i64;
        let mut done = 0i64;
        let mut open = 0i64;
        let mut overdue = 0i64;
        let mut done_overdue = 0i64;
        let mut due_today = 0i64;
        let mut no_date = 0i64;
        let mut no_owner = 0i64;

        let mut list_counts: HashMap<String, (i64, i64)> = HashMap::new();
        let mut prio_counts: HashMap<String, (i64, i64)> = HashMap::new();
        let mut owner_counts: HashMap<String, (i64, i64)> = HashMap::new();
        let mut tag_counts: HashMap<String, (i64, i64)> = HashMap::new();

        for t in &top_tasks {
            total += 1;
            if t.completed {
                done += 1;
                if !t.due_date.is_empty()
                    && !t.completed_at.is_empty()
                    && t.completed_at[..10].to_string() > t.due_date
                {
                    done_overdue += 1;
                }
            } else {
                open += 1;
                if !t.due_date.is_empty() {
                    if t.due_date == today_str {
                        due_today += 1;
                    } else if t.due_date < today_str {
                        overdue += 1;
                    }
                }
            }
            if t.due_date.is_empty() && t.start_date.is_empty() {
                no_date += 1;
            }
            if t.owner.trim().is_empty() {
                no_owner += 1;
            }

            let lc = list_counts.entry(t.list_id.clone()).or_default();
            lc.0 += 1;
            if t.completed {
                lc.1 += 1;
            }

            let pc = prio_counts.entry(t.priority.clone()).or_default();
            pc.0 += 1;
            if t.completed {
                pc.1 += 1;
            }

            let owner_key = if t.owner.trim().is_empty() {
                "待认领".to_owned()
            } else {
                t.owner.clone()
            };
            let oc = owner_counts.entry(owner_key).or_default();
            oc.0 += 1;
            if t.completed {
                oc.1 += 1;
            }

            for tag_id in &t.tags {
                let tc = tag_counts.entry(tag_id.clone()).or_default();
                tc.0 += 1;
                if t.completed {
                    tc.1 += 1;
                }
            }
        }

        let by_list = snap
            .lists
            .iter()
            .map(|l| {
                let (tot, dn) = list_counts.get(&l.id).copied().unwrap_or((0, 0));
                AnalyticsBucket {
                    key: l.id.clone(),
                    label: l.name.clone(),
                    color: l.color.clone(),
                    total: tot,
                    done: dn,
                }
            })
            .collect();

        let by_priority = [
            ("very-high", "非常紧急", "red"),
            ("high", "紧急", "orange"),
            ("normal", "普通", "blue"),
            ("low", "较低", "cyan"),
            ("very-low", "最低", "grey"),
        ]
        .iter()
        .map(|(k, label, color)| {
            let (tot, dn) = prio_counts.get(*k).copied().unwrap_or((0, 0));
            AnalyticsBucket {
                key: (*k).to_owned(),
                label: (*label).to_owned(),
                color: (*color).to_owned(),
                total: tot,
                done: dn,
            }
        })
        .collect();

        let mut by_owner: Vec<AnalyticsBucket> = owner_counts
            .into_iter()
            .map(|(k, (tot, dn))| AnalyticsBucket {
                key: k.clone(),
                label: k,
                color: "blue".to_owned(),
                total: tot,
                done: dn,
            })
            .collect();
        by_owner.sort_by(|a, b| b.total.cmp(&a.total));

        let by_tag = snap
            .project
            .meta
            .tags
            .iter()
            .map(|tg| {
                let (tot, dn) = tag_counts.get(&tg.id).copied().unwrap_or((0, 0));
                AnalyticsBucket {
                    key: tg.id.clone(),
                    label: tg.name.clone(),
                    color: tg.color.clone(),
                    total: tot,
                    done: dn,
                }
            })
            .collect();

        // 14-day burndown & daily trend
        let days = 14i64;
        let start_day = today_date - Duration::days(days - 1);
        let mut burndown = Vec::with_capacity(days as usize);
        let mut daily_trend = Vec::with_capacity(days as usize);
        let baseline = total.max(1) as f64;

        for idx in 0..days {
            let day = start_day + Duration::days(idx);
            let ds = day.format("%Y-%m-%d").to_string();
            let mut created_on_day = 0i64;
            let mut completed_on_day = 0i64;
            let mut remaining = 0i64;

            for t in &top_tasks {
                let c_day = if t.created_at.len() >= 10 {
                    &t.created_at[..10]
                } else {
                    ""
                };
                let d_day = if t.completed_at.len() >= 10 {
                    &t.completed_at[..10]
                } else {
                    ""
                };
                if c_day == ds {
                    created_on_day += 1;
                }
                if t.completed && d_day == ds {
                    completed_on_day += 1;
                }
                if c_day <= ds.as_str() {
                    let already_done = t.completed && !d_day.is_empty() && d_day <= ds.as_str();
                    if !already_done {
                        remaining += 1;
                    }
                }
            }

            let ideal =
                ((baseline * (days - 1 - idx) as f64 / (days - 1) as f64) * 10.0).round() / 10.0;
            burndown.push(BurndownPoint {
                date: ds.clone(),
                ideal,
                actual: remaining,
            });
            daily_trend.push(DailyTrendPoint {
                date: ds,
                created: created_on_day,
                completed: completed_on_day,
            });
        }

        Ok(ProjectAnalytics {
            total,
            done,
            open,
            overdue,
            done_overdue,
            due_today,
            no_date,
            no_owner,
            by_list,
            by_priority,
            by_owner,
            by_tag,
            burndown,
            daily_trend,
        })
    }

    pub fn export_csv(&self, project_id: &str) -> Result<(String, String), String> {
        let snap = self.get_snapshot(project_id, false)?;
        let list_names: HashMap<&str, &str> = snap
            .lists
            .iter()
            .map(|l| (l.id.as_str(), l.name.as_str()))
            .collect();
        let tag_names: HashMap<&str, &str> = snap
            .project
            .meta
            .tags
            .iter()
            .map(|t| (t.id.as_str(), t.name.as_str()))
            .collect();

        fn csv_cell(v: &str) -> String {
            if v.contains(',') || v.contains('"') || v.contains('\n') || v.contains('\r') {
                format!("\"{}\"", v.replace('"', "\"\""))
            } else {
                v.to_owned()
            }
        }

        let mut out = String::from("\u{FEFF}ID,列表,父任务ID,标题,描述,是否完成,完成状态,优先级,负责人,开始时间,截止时间,预估工时,实际工时,进度,标签\r\n");
        for t in &snap.tasks {
            let list_name = list_names.get(t.list_id.as_str()).copied().unwrap_or("");
            let tags_joined = t
                .tags
                .iter()
                .map(|id| tag_names.get(id.as_str()).copied().unwrap_or(id.as_str()))
                .collect::<Vec<_>>()
                .join(";");
            let row = [
                csv_cell(&t.id),
                csv_cell(list_name),
                csv_cell(&t.parent_id),
                csv_cell(&t.title),
                csv_cell(&t.description),
                csv_cell(if t.completed { "是" } else { "否" }),
                csv_cell(&t.finish_status),
                csv_cell(&t.priority),
                csv_cell(&t.owner),
                csv_cell(&t.start_date),
                csv_cell(&t.due_date),
                format!("{}", t.plan_hours),
                format!("{}", t.actual_hours),
                format!("{}", t.progress),
                csv_cell(&tags_joined),
            ]
            .join(",");
            out.push_str(&row);
            out.push_str("\r\n");
        }
        Ok((snap.project.name, out))
    }

    pub fn import_tasks(
        &self,
        project_id: &str,
        format: &str,
        data: &str,
    ) -> Result<ImportResult, String> {
        if format.eq_ignore_ascii_case("json") {
            self.import_json(project_id, data)
        } else {
            self.import_csv(project_id, data)
        }
    }

    fn import_json(&self, project_id: &str, raw: &str) -> Result<ImportResult, String> {
        let val: Value = serde_json::from_str(raw).map_err(|e| format!("JSON 解析失败: {e}"))?;
        let conn = self.conn.lock().expect("projects db poisoned");
        let _ =
            Self::get_project_inner(&conn, project_id)?.ok_or_else(|| "项目不存在".to_owned())?;

        let now = now_ts();
        let mut created_lists = 0usize;
        let mut imported_tasks = 0usize;
        let mut list_by_name: HashMap<String, String> = HashMap::new();
        let mut list_by_old_id: HashMap<String, String> = HashMap::new();

        {
            let mut l_stmt = conn
                .prepare("SELECT id, name FROM project_lists WHERE project_id = ?1 AND status = 'active' ORDER BY sort_order ASC")
                .map_err(|e| e.to_string())?;
            let existing: Vec<(String, String)> = l_stmt
                .query_map(params![project_id], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            for (lid, lname) in existing {
                list_by_name.insert(lname, lid);
            }
        }

        if let Some(arr) = val.get("lists").and_then(|v| v.as_array()) {
            for item in arr {
                let lname = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if lname.is_empty() {
                    continue;
                }
                let old_id = item
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned();
                if let Some(existing_id) = list_by_name.get(lname) {
                    if !old_id.is_empty() {
                        list_by_old_id.insert(old_id, existing_id.clone());
                    }
                    continue;
                }
                let nl = short_id("list");
                let sort_order = item.get("sort_order").and_then(|v| v.as_i64()).unwrap_or(0);
                let color = item.get("color").and_then(|v| v.as_str()).unwrap_or("blue");
                let stage = item
                    .get("workflow_stage")
                    .and_then(|v| v.as_str())
                    .filter(|s| {
                        matches!(
                            *s,
                            "backlog" | "open" | "handling" | "review" | "done" | "archived"
                        )
                    })
                    .unwrap_or_else(|| infer_workflow_stage_from_list_name(lname));
                conn.execute(
                    "INSERT INTO project_lists (id, project_id, name, color, workflow_stage, sort_order, collapsed, status, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 'active', ?7, ?7)",
                    params![&nl, project_id, lname, color, stage, sort_order, &now],
                )
                .map_err(|e| e.to_string())?;
                list_by_name.insert(lname.to_owned(), nl.clone());
                if !old_id.is_empty() {
                    list_by_old_id.insert(old_id, nl);
                }
                created_lists += 1;
            }
        }

        let fallback_list_id = if let Some(first) = list_by_name.values().next() {
            first.clone()
        } else {
            let nl = short_id("list");
            conn.execute(
                "INSERT INTO project_lists (id, project_id, name, color, sort_order, collapsed, status, created_at, updated_at)
                 VALUES (?1, ?2, '导入列表', 'blue', 0, 0, 'active', ?3, ?3)",
                params![&nl, project_id, &now],
            )
            .map_err(|e| e.to_string())?;
            created_lists += 1;
            nl
        };

        let task_arr = val
            .get("tasks")
            .and_then(|v| v.as_array())
            .or_else(|| val.as_array())
            .ok_or_else(|| "JSON 中未找到 tasks 数组".to_owned())?;

        let mut task_id_map: HashMap<String, String> = HashMap::new();
        // Two passes: top-level first, then subtasks
        for pass in 0..2 {
            for item in task_arr {
                let raw_pid = item
                    .get("parent_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let is_child = !raw_pid.is_empty();
                if (pass == 0 && is_child) || (pass == 1 && !is_child) {
                    continue;
                }
                let title = item
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if title.is_empty() {
                    continue;
                }
                let old_tid = item
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned();
                let target_lid = item
                    .get("list_id")
                    .and_then(|v| v.as_str())
                    .and_then(|oid| list_by_old_id.get(oid))
                    .cloned()
                    .unwrap_or_else(|| fallback_list_id.clone());
                let mapped_pid = if is_child {
                    task_id_map.get(raw_pid).cloned().unwrap_or_default()
                } else {
                    String::new()
                };
                let new_tid = short_id("task");
                if !old_tid.is_empty() {
                    task_id_map.insert(old_tid, new_tid.clone());
                }
                let desc = item
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let completed = item
                    .get("completed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let prio = item
                    .get("priority")
                    .and_then(|v| v.as_str())
                    .unwrap_or("normal");
                let owner = item.get("owner").and_then(|v| v.as_str()).unwrap_or("");
                let sd = sanitize_date(
                    item.get("start_date")
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                );
                let dd = sanitize_date(item.get("due_date").and_then(|v| v.as_str()).unwrap_or(""));
                let plan = item
                    .get("plan_hours")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                let progress = item.get("progress").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let seq = Self::allocate_seq(&conn)?;
                let kind = item
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .map(normalize_kind)
                    .unwrap_or_else(|| "requirement".to_owned());
                let ws = item
                    .get("workflow_status")
                    .and_then(|v| v.as_str())
                    .and_then(normalize_status)
                    .unwrap_or_else(|| {
                        if completed {
                            "done".to_owned()
                        } else {
                            Self::list_workflow_stage_inner(&conn, &target_lid)
                                .unwrap_or_else(|| "open".to_owned())
                        }
                    });
                conn.execute(
                    "INSERT INTO project_tasks (id, seq, project_id, list_id, parent_id, title, description, status, kind, workflow_status, source, handler, window_id, note, blocked_by, duplicate_of, completed, finish_status, priority, owner, participants_json, start_date, due_date, plan_hours, actual_hours, progress, tags_json, custom_values_json, cover_file, sort_order, linked_agent_id, linked_session_id, created_at, updated_at, completed_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', ?8, ?9, 'import', '', '', '', NULL, NULL, ?10, '', ?11, ?12, '[]', ?13, ?14, ?15, 0.0, ?16, '[]', '{}', '', ?17, '', '', ?18, ?18, ?19)",
                    params![
                        &new_tid,
                        seq,
                        project_id,
                        &target_lid,
                        &mapped_pid,
                        title,
                        desc,
                        &kind,
                        &ws,
                        bool_to_i64(completed),
                        prio,
                        owner,
                        sd,
                        dd,
                        plan,
                        progress.clamp(0, 100),
                        imported_tasks as i64,
                        &now,
                        if completed { &now } else { "" },
                    ],
                )
                .map_err(|e| e.to_string())?;
                imported_tasks += 1;
            }
        }
        Self::touch_project(&conn, project_id);
        Self::record_activity(
            &conn,
            project_id,
            "",
            "你",
            "import",
            &format!("JSON 导入了 {imported_tasks} 条任务"),
            json!({}),
        );
        Ok(ImportResult {
            created_lists,
            imported_tasks,
            errors: Vec::new(),
        })
    }

    fn import_csv(&self, project_id: &str, raw: &str) -> Result<ImportResult, String> {
        let cleaned = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
        let rows = parse_csv_rows(cleaned);
        if rows.len() < 2 {
            return Err("CSV 至少需要表头行和一行任务数据".to_owned());
        }
        let header: Vec<String> = rows[0].iter().map(|h| h.trim().to_lowercase()).collect();
        let col_idx = |keys: &[&str]| -> Option<usize> {
            header.iter().position(|h| keys.iter().any(|k| h == k))
        };
        let title_col = col_idx(&["标题", "title", "名称", "name", "任务名称"])
            .ok_or_else(|| "CSV 缺少「标题 / title」列".to_owned())?;
        let list_col = col_idx(&["列表", "list", "所在列表", "阶段"]);
        let owner_col = col_idx(&["负责人", "owner"]);
        let prio_col = col_idx(&["优先级", "priority"]);
        let sd_col = col_idx(&["开始时间", "start_date", "start"]);
        let dd_col = col_idx(&["截止时间", "due_date", "due"]);
        let comp_col = col_idx(&["是否完成", "completed"]);
        let desc_col = col_idx(&["描述", "description", "desc"]);

        let conn = self.conn.lock().expect("projects db poisoned");
        let _ =
            Self::get_project_inner(&conn, project_id)?.ok_or_else(|| "项目不存在".to_owned())?;
        let now = now_ts();
        let mut list_map: HashMap<String, String> = HashMap::new();
        {
            let mut stmt = conn
                .prepare("SELECT id, name FROM project_lists WHERE project_id = ?1 AND status = 'active' ORDER BY sort_order ASC")
                .map_err(|e| e.to_string())?;
            for r in stmt
                .query_map(params![project_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|e| e.to_string())?
            {
                if let Ok((lid, lname)) = r {
                    list_map.insert(lname, lid);
                }
            }
        }
        let mut created_lists = 0usize;
        let mut imported_tasks = 0usize;

        for row in rows.iter().skip(1) {
            let title = row.get(title_col).map(|s| s.trim()).unwrap_or("");
            if title.is_empty() {
                continue;
            }
            let list_name = list_col
                .and_then(|c| row.get(c))
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("未分类");
            let lid = if let Some(existing) = list_map.get(list_name) {
                existing.clone()
            } else {
                let nl = short_id("list");
                let sort_order = list_map.len() as i64;
                let stage = infer_workflow_stage_from_list_name(list_name);
                conn.execute(
                    "INSERT INTO project_lists (id, project_id, name, color, workflow_stage, sort_order, collapsed, status, created_at, updated_at)
                     VALUES (?1, ?2, ?3, 'blue', ?4, ?5, 0, 'active', ?6, ?6)",
                    params![&nl, project_id, list_name, stage, sort_order, &now],
                )
                .map_err(|e| e.to_string())?;
                list_map.insert(list_name.to_owned(), nl.clone());
                created_lists += 1;
                nl
            };
            let owner = owner_col
                .and_then(|c| row.get(c))
                .map(|s| s.trim())
                .unwrap_or("");
            let prio_raw = prio_col
                .and_then(|c| row.get(c))
                .map(|s| s.trim())
                .unwrap_or("normal");
            let prio = match prio_raw {
                "very-high" | "非常紧急" => "very-high",
                "high" | "紧急" => "high",
                "low" | "较低" => "low",
                "very-low" | "最低" => "very-low",
                _ => "normal",
            };
            let sd = sanitize_date(
                sd_col
                    .and_then(|c| row.get(c))
                    .map(|s| s.as_str())
                    .unwrap_or(""),
            );
            let dd = sanitize_date(
                dd_col
                    .and_then(|c| row.get(c))
                    .map(|s| s.as_str())
                    .unwrap_or(""),
            );
            let completed = matches!(
                comp_col
                    .and_then(|c| row.get(c))
                    .map(|s| s.trim().to_lowercase())
                    .as_deref(),
                Some("是" | "true" | "1" | "done" | "已完成")
            );
            let desc = desc_col
                .and_then(|c| row.get(c))
                .map(|s| s.trim())
                .unwrap_or("");
            let seq = Self::allocate_seq(&conn)?;
            let ws = if completed {
                "done".to_owned()
            } else {
                Self::list_workflow_stage_inner(&conn, &lid).unwrap_or_else(|| "open".to_owned())
            };
            conn.execute(
                "INSERT INTO project_tasks (id, seq, project_id, list_id, parent_id, title, description, status, kind, workflow_status, source, handler, window_id, note, blocked_by, duplicate_of, completed, finish_status, priority, owner, participants_json, start_date, due_date, plan_hours, actual_hours, progress, tags_json, custom_values_json, cover_file, sort_order, linked_agent_id, linked_session_id, created_at, updated_at, completed_at)
                 VALUES (?1, ?2, ?3, ?4, '', ?5, ?6, 'active', 'requirement', ?7, 'import', '', '', '', NULL, NULL, ?8, '', ?9, ?10, '[]', ?11, ?12, 0.0, 0.0, ?13, '[]', '{}', '', ?14, '', '', ?15, ?15, ?16)",
                params![
                    short_id("task"),
                    seq,
                    project_id,
                    &lid,
                    title,
                    desc,
                    &ws,
                    bool_to_i64(completed),
                    prio,
                    owner,
                    sd,
                    dd,
                    if completed { 100 } else { 0 },
                    imported_tasks as i64,
                    &now,
                    if completed { &now } else { "" },
                ],
            )
            .map_err(|e| e.to_string())?;
            imported_tasks += 1;
        }
        Self::touch_project(&conn, project_id);
        Self::record_activity(
            &conn,
            project_id,
            "",
            "你",
            "import",
            &format!("CSV 导入了 {imported_tasks} 条任务"),
            json!({}),
        );
        Ok(ImportResult {
            created_lists,
            imported_tasks,
            errors: Vec::new(),
        })
    }
}

fn parse_csv_rows(input: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut cur_row = Vec::new();
    let mut cur_cell = String::new();
    let mut in_quotes = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur_cell.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur_cell.push(ch);
            }
        } else {
            match ch {
                '"' => in_quotes = true,
                ',' => {
                    cur_row.push(cur_cell.clone());
                    cur_cell.clear();
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    cur_row.push(cur_cell.clone());
                    cur_cell.clear();
                    if cur_row.iter().any(|c| !c.is_empty()) {
                        rows.push(cur_row.clone());
                    }
                    cur_row.clear();
                }
                '\n' => {
                    cur_row.push(cur_cell.clone());
                    cur_cell.clear();
                    if cur_row.iter().any(|c| !c.is_empty()) {
                        rows.push(cur_row.clone());
                    }
                    cur_row.clear();
                }
                _ => cur_cell.push(ch),
            }
        }
    }
    if !cur_cell.is_empty() || !cur_row.is_empty() {
        cur_row.push(cur_cell);
        if cur_row.iter().any(|c| !c.is_empty()) {
            rows.push(cur_row);
        }
    }
    rows
}

#[cfg(test)]
mod pre_drop_backup_tests {
    use super::*;
    use tempfile::tempdir;

    /// #70：备份成功路径——生成 `<stem>.pre-drop-<ts>.db` 且数据完整。
    #[test]
    fn backup_before_drop_creates_timestamped_snapshot() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("astmora.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE project_tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL);
             INSERT INTO project_tasks VALUES ('t1', '备份内容');",
        )
        .unwrap();

        let backup = ProjectStore::backup_before_drop(&conn)
            .unwrap()
            .expect("file-backed db must produce a backup");
        assert!(backup.exists());
        let name = backup.file_name().unwrap().to_string_lossy().to_string();
        assert!(
            name.starts_with("astmora.pre-drop-") && name.ends_with(".db"),
            "unexpected backup name: {name}"
        );

        let bc = Connection::open(&backup).unwrap();
        let title: String = bc
            .query_row("SELECT title FROM project_tasks WHERE id='t1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(title, "备份内容");
    }

    /// #70：in-memory 库跳过备份（无文件可备、无真实数据可毁）。
    #[test]
    fn backup_before_drop_skips_in_memory_db() {
        let conn = Connection::open_in_memory().unwrap();
        let result = ProjectStore::backup_before_drop(&conn).unwrap();
        assert!(result.is_none());
    }

    /// #70 fail-safe：VACUUM 目标不可写（目录只读）时返回 Err，
    /// 调用方据此拒绝 DROP——宁可启动失败也不无备份删数据。
    #[test]
    fn backup_before_drop_fails_when_target_unwritable() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("astmora.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE project_tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL);
                 INSERT INTO project_tasks VALUES ('t2', '不可删除的数据');",
            )
            .unwrap();
        }
        // 库已建好；将目录改为只读后重开（journal 已 checkpoint 到主文件），
        // VACUUM INTO 无法在只读目录创建新文件 → 必须报 Err。
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(dir.path()).unwrap().permissions();
        perms.set_mode(0o555);
        std::fs::set_permissions(dir.path(), perms).unwrap();

        let conn = Connection::open(&db_path).unwrap();
        let result = ProjectStore::backup_before_drop(&conn);
        assert!(
            result.is_err(),
            "readonly target dir must fail the backup, got {:?}",
            result
        );
        assert!(result.err().unwrap().contains("VACUUM INTO"));

        // 恢复权限便于 tempdir 清理，并确认原数据未被破坏（调用方在 Err 时不会执行 DROP）。
        let mut perms = std::fs::metadata(dir.path()).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(dir.path(), perms).unwrap();
        let check = Connection::open(&db_path).unwrap();
        let title: String = check
            .query_row("SELECT title FROM project_tasks WHERE id='t2'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(title, "不可删除的数据");
    }
}
