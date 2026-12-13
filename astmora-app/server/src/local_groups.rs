use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use uuid::Uuid;

use astmora_mesh::proto::{
    GroupAgentView, GroupEventView, GroupFileView, GroupKind, GroupMention, GroupView,
    GroupVisibility, PostGroupEventRequest,
};

use crate::domain::{open_shared_in_memory, SharedSqlite};

pub const LOCAL_NODE_ID: &str = "local-host";
pub const BUILTIN_TRIAD_GROUP_ID: &str = "smgrp_triad_evolution";
pub const BUILTIN_FEEDBACK_GROUP_ID: &str = "lgrp_feedback_triage";
pub const STATE_MACHINE_KIND_TRIAD: &str = "triad_evolution";

pub const TRIAD_ROLE_AGENT_REVIEWER: &str = astmora_core::domain::AUDIT_OFFICER_ID;
pub const TRIAD_ROLE_AGENT_GUARDIAN: &str = astmora_core::domain::GATE_OFFICER_ID;
pub const TRIAD_ROLE_AGENT_BUILDER: &str = astmora_core::domain::BUILD_OFFICER_ID;

const LOCAL_GROUPS_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS local_groups (
    id                 TEXT PRIMARY KEY,
    name               TEXT NOT NULL,
    description        TEXT NOT NULL DEFAULT '',
    group_kind         TEXT NOT NULL DEFAULT 'local_chat',
    state_machine_kind TEXT NOT NULL DEFAULT '',
    target_agent_id    TEXT NOT NULL DEFAULT '',
    is_system          INTEGER NOT NULL DEFAULT 0,
    latest_seq         INTEGER NOT NULL DEFAULT 0,
    created_at         TEXT NOT NULL,
    updated_at         TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS local_group_agents (
    group_id   TEXT NOT NULL,
    agent_id   TEXT NOT NULL,
    agent_name TEXT NOT NULL,
    nickname   TEXT NOT NULL DEFAULT '',
    role       TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    PRIMARY KEY (group_id, agent_id)
);

CREATE TABLE IF NOT EXISTS local_group_events (
    group_id       TEXT NOT NULL,
    seq            INTEGER NOT NULL,
    kind           TEXT NOT NULL DEFAULT 'message',
    sender_node_id TEXT NOT NULL,
    sender_name    TEXT NOT NULL DEFAULT '',
    task_id        TEXT,
    body           TEXT NOT NULL DEFAULT '',
    payload_json   TEXT NOT NULL DEFAULT '{}',
    mentions_json  TEXT NOT NULL DEFAULT '[]',
    created_at     TEXT NOT NULL,
    PRIMARY KEY (group_id, seq)
);

CREATE INDEX IF NOT EXISTS idx_local_group_events_group_seq
    ON local_group_events (group_id, seq DESC);

CREATE TABLE IF NOT EXISTS local_group_files (
    id               TEXT PRIMARY KEY,
    group_id         TEXT NOT NULL,
    uploader_node_id TEXT NOT NULL,
    uploader_name    TEXT NOT NULL DEFAULT '',
    file_name        TEXT NOT NULL,
    mime_type        TEXT NOT NULL DEFAULT 'application/octet-stream',
    size_bytes       INTEGER NOT NULL DEFAULT 0,
    sha256           TEXT NOT NULL DEFAULT '',
    local_rel_path   TEXT NOT NULL,
    message_seq      INTEGER,
    created_at       TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_local_group_files_group_created
    ON local_group_files (group_id, created_at DESC);
"#;

pub fn is_local_group_id(id: &str) -> bool {
    let trimmed = id.trim();
    trimmed.starts_with("lgrp_") || trimmed.starts_with("smgrp_")
}

pub fn is_state_machine_group_id(id: &str) -> bool {
    id.trim().starts_with("smgrp_")
}

pub fn triad_role_agent_id(role: &str) -> &'static str {
    match role.trim().to_ascii_lowercase().as_str() {
        "guardian"
        | "guard"
        | "b"
        | TRIAD_ROLE_AGENT_GUARDIAN
        | "triad:guardian"
        | "triad-guardian" => TRIAD_ROLE_AGENT_GUARDIAN,
        "builder"
        | "build"
        | "c"
        | TRIAD_ROLE_AGENT_BUILDER
        | "triad:builder"
        | "triad-builder" => TRIAD_ROLE_AGENT_BUILDER,
        _ => TRIAD_ROLE_AGENT_REVIEWER,
    }
}

pub fn triad_role_display_name(role: &str) -> &'static str {
    match role.trim().to_ascii_lowercase().as_str() {
        "guardian"
        | "guard"
        | "b"
        | TRIAD_ROLE_AGENT_GUARDIAN
        | "triad:guardian"
        | "triad-guardian" => "守门官 (B)",
        "builder"
        | "build"
        | "c"
        | TRIAD_ROLE_AGENT_BUILDER
        | "triad:builder"
        | "triad-builder" => "实作官 (C)",
        _ => "审校官 (A)",
    }
}

pub fn parse_group_kind(raw: &str) -> GroupKind {
    match raw.trim().to_ascii_lowercase().as_str() {
        "state_machine" | "statemachine" => GroupKind::StateMachine,
        "local_chat" | "local" => GroupKind::LocalChat,
        _ => GroupKind::MeshE2ee,
    }
}

pub fn group_kind_str(kind: GroupKind) -> &'static str {
    match kind {
        GroupKind::MeshE2ee => "mesh_e2ee",
        GroupKind::LocalChat => "local_chat",
        GroupKind::StateMachine => "state_machine",
    }
}

#[derive(Clone, Debug)]
pub struct LocalGroupEventsResult {
    pub latest_seq: i64,
    pub has_more: bool,
    pub events: Vec<GroupEventView>,
}

#[derive(Clone, Debug)]
pub struct JoinedLocalGroupInfo {
    pub group_id: String,
    pub group_name: String,
    pub group_kind: GroupKind,
    pub agent_id: String,
    pub nickname: Option<String>,
    pub role: String,
}

#[derive(Clone, Debug)]
pub struct LocalGroupFileRow {
    pub id: String,
    pub group_id: String,
    pub uploader_node_id: String,
    pub uploader_name: String,
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub local_rel_path: String,
    pub message_seq: Option<i64>,
    pub created_at: String,
}

impl LocalGroupFileRow {
    pub fn into_view(self) -> GroupFileView {
        GroupFileView {
            id: self.id,
            group_id: self.group_id,
            uploader_node_id: self.uploader_node_id,
            uploader_name: self.uploader_name,
            file_name: self.file_name,
            mime_type: self.mime_type,
            size_bytes: self.size_bytes,
            sha256: self.sha256,
            meta: json!({}),
            storage_backend: "local".to_owned(),
            message_seq: self.message_seq,
            created_at: self.created_at,
        }
    }
}

#[derive(Clone)]
pub struct LocalGroupStore {
    db: SharedSqlite,
}

impl LocalGroupStore {
    pub fn open(db: SharedSqlite) -> Result<Self, String> {
        {
            let conn = db
                .lock()
                .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
            conn.execute_batch(LOCAL_GROUPS_SCHEMA_SQL)
                .map_err(|e| format!("init local_groups schema: {e}"))?;
            let mut stmt = conn
                .prepare("PRAGMA table_info(local_group_agents)")
                .map_err(|e| format!("inspect local_group_agents: {e}"))?;
            let cols: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            if !cols.iter().any(|c| c == "nickname") {
                conn.execute(
                    "ALTER TABLE local_group_agents ADD COLUMN nickname TEXT NOT NULL DEFAULT ''",
                    [],
                )
                .map_err(|e| format!("migrate local_group_agents.nickname: {e}"))?;
            }
        }
        let store = Self { db };
        store.cleanup_legacy_state_machine_groups()?;
        Ok(store)
    }

    pub fn in_memory() -> Result<Self, String> {
        let db = open_shared_in_memory().map_err(|e| e.to_string())?;
        Self::open(db)
    }

    /// Removes legacy `state_machine` groups (such as `smgrp_triad_evolution`) now that
    /// self-evolution runs as a dedicated per-agent state machine inside each agent workbench.
    pub fn cleanup_legacy_state_machine_groups(&self) -> Result<usize, String> {
        let mut conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let ids: Vec<String> = {
            let mut stmt = tx
                .prepare(
                    "SELECT id FROM local_groups
                     WHERE group_kind = 'state_machine' OR id LIKE 'smgrp_%'",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            rows.flatten().collect()
        };
        for gid in &ids {
            let _ = tx.execute(
                "DELETE FROM local_group_files WHERE group_id = ?1",
                params![gid],
            );
            let _ = tx.execute(
                "DELETE FROM local_group_events WHERE group_id = ?1",
                params![gid],
            );
            let _ = tx.execute(
                "DELETE FROM local_group_agents WHERE group_id = ?1",
                params![gid],
            );
            let _ = tx.execute("DELETE FROM local_groups WHERE id = ?1", params![gid]);
        }
        tx.commit().map_err(|e| e.to_string())?;
        if !ids.is_empty() {
            tracing::info!(
                removed = ids.len(),
                group_ids = ?ids,
                "cleaned up legacy state_machine evolution groups"
            );
        }
        Ok(ids.len())
    }

    pub fn ensure_builtin_triad_group(&self) -> Result<(), String> {
        let now = Utc::now().to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM local_groups WHERE id = ?1)",
                params![BUILTIN_TRIAD_GROUP_ID],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;

        if !exists {
            conn.execute(
                "INSERT INTO local_groups
                 (id, name, description, group_kind, state_machine_kind, target_agent_id, is_system, latest_seq, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'state_machine', ?4, '', 1, 1, ?5, ?5)",
                params![
                    BUILTIN_TRIAD_GROUP_ID,
                    "三方进化协作群",
                    "审校官 (A) · 守门官 (B) · 实作官 (C) 严格单令牌状态机协同，负责各业务智能体的复盘、拦截与隔离演进",
                    STATE_MACHINE_KIND_TRIAD,
                    now
                ],
            )
            .map_err(|e| format!("seed builtin triad group: {e}"))?;

            let welcome_body = "系统内置「三方进化协作群」已就绪。由 **审校官 (A) → 守门官 (B) → 实作官 (C) → 审校官 (A)** 按单令牌状态机接力演进各业务智能体；你也可以选择目标智能体并输入关注点，直接发起一轮进化。";
            let payload_json = json!({
                "triad_system": true,
                "state_machine_kind": STATE_MACHINE_KIND_TRIAD,
            })
            .to_string();
            conn.execute(
                "INSERT INTO local_group_events
                 (group_id, seq, kind, sender_node_id, sender_name, task_id, body, payload_json, mentions_json, created_at)
                 VALUES (?1, 1, 'system', ?2, '系统内核', NULL, ?3, ?4, '[]', ?5)",
                params![
                    BUILTIN_TRIAD_GROUP_ID,
                    LOCAL_NODE_ID,
                    welcome_body,
                    payload_json,
                    now
                ],
            )
            .map_err(|e| format!("seed builtin triad welcome event: {e}"))?;
        }

        seed_triad_role_agents_with_conn(&conn, BUILTIN_TRIAD_GROUP_ID, &now)?;
        Ok(())
    }

    /// Idempotently seeds the built-in system LocalChat group 「问题与优化反馈群」
    /// (`lgrp_feedback_triage`) with `intelligence-hub` as the default triage owner.
    pub fn ensure_builtin_feedback_group(&self) -> Result<(), String> {
        let now = Utc::now().to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM local_groups WHERE id = ?1)",
                params![BUILTIN_FEEDBACK_GROUP_ID],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;

        if !exists {
            conn.execute(
                "INSERT INTO local_groups
                 (id, name, description, group_kind, state_machine_kind, target_agent_id, is_system, latest_seq, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'local_chat', '', '', 1, 1, ?4, ?4)",
                params![
                    BUILTIN_FEEDBACK_GROUP_ID,
                    "问题与优化反馈群",
                    "全员问题与优化统一受理台：主人直接反馈或任意智能体上报 Bug / 摩擦 / 能力缺口，由智能中枢后台 0-Token 去重分诊、建任务卡、直派责任专家后脑修复并自动回群结案。",
                    now
                ],
            )
            .map_err(|e| format!("seed builtin feedback group: {e}"))?;

            let welcome_body = "「问题与优化反馈群」已就绪。\n\
                - **主人反馈**：直接在此发消息即可，智能中枢后台（`brain-ops`）会自动受理、分诊并跟踪修复，不阻塞日常主对话。\n\
                - **智能体上报**：各专家通过 `report_feedback` 上报 Bug / 摩擦 / 能力缺口（自动经 0-Token 24h 指纹去重与限频防刷屏）。\n\
                - **闭环流转**：中枢后台执行 4 级分流（记规则/基因 · 锻造技能 · 建任务卡直派责任专家后脑修复 · 升级主人拍板），修复完成后自动回群结案。";
            let payload_json = json!({
                "feedback_system": true,
                "sender_type": "system",
            })
            .to_string();
            conn.execute(
                "INSERT INTO local_group_events
                 (group_id, seq, kind, sender_node_id, sender_name, task_id, body, payload_json, mentions_json, created_at)
                 VALUES (?1, 1, 'system', ?2, '系统内核', NULL, ?3, ?4, '[]', ?5)",
                params![
                    BUILTIN_FEEDBACK_GROUP_ID,
                    LOCAL_NODE_ID,
                    welcome_body,
                    payload_json,
                    now
                ],
            )
            .map_err(|e| format!("seed builtin feedback welcome event: {e}"))?;
        }

        conn.execute(
            "INSERT OR IGNORE INTO local_group_agents (group_id, agent_id, agent_name, nickname, role, created_at)
             VALUES (?1, ?2, ?3, '', 'triage_owner', ?4)",
            params![
                BUILTIN_FEEDBACK_GROUP_ID,
                astmora_core::domain::HUB_AGENT_ID,
                "智能中枢",
                now
            ],
        )
        .map_err(|e| format!("seed hub agent in builtin feedback group: {e}"))?;
        Ok(())
    }

    pub fn list_groups(&self) -> Result<Vec<GroupView>, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT g.id, g.name, g.description, g.group_kind, g.state_machine_kind,
                        g.target_agent_id, g.is_system, g.latest_seq, g.created_at, g.updated_at,
                        (SELECT COUNT(*) FROM local_group_agents a WHERE a.group_id = g.id) AS agent_count
                 FROM local_groups g
                 WHERE g.group_kind != 'state_machine'
                 ORDER BY g.is_system DESC, g.updated_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], read_local_group_row)
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn get_group(&self, group_id: &str) -> Result<GroupView, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        conn.query_row(
            "SELECT g.id, g.name, g.description, g.group_kind, g.state_machine_kind,
                    g.target_agent_id, g.is_system, g.latest_seq, g.created_at, g.updated_at,
                    (SELECT COUNT(*) FROM local_group_agents a WHERE a.group_id = g.id) AS agent_count
             FROM local_groups g
             WHERE g.id = ?1",
            params![group_id],
            read_local_group_row,
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("未找到本地群聊 '{group_id}'"))
    }

    pub fn is_system_group(&self, group_id: &str) -> Result<bool, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        let flag: Option<i64> = conn
            .query_row(
                "SELECT is_system FROM local_groups WHERE id = ?1",
                params![group_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(flag.unwrap_or(0) != 0)
    }

    pub fn find_state_machine_groups_for_target(
        &self,
        target_agent_id: &str,
    ) -> Result<Vec<String>, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT id FROM local_groups
                 WHERE group_kind = 'state_machine'
                   AND state_machine_kind = ?1
                   AND (target_agent_id = '' OR target_agent_id = ?2)
                 ORDER BY CASE WHEN target_agent_id = ?2 THEN 0 ELSE 1 END, is_system DESC, updated_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(
                params![STATE_MACHINE_KIND_TRIAD, target_agent_id.trim()],
                |r| r.get::<_, String>(0),
            )
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn create_group(
        &self,
        name: &str,
        description: &str,
        group_kind: GroupKind,
        state_machine_kind: Option<&str>,
        target_agent_id: Option<&str>,
        initial_agents: &[(String, String, String)],
    ) -> Result<GroupView, String> {
        let clean_name = name.trim();
        if clean_name.is_empty() {
            return Err("群名称不能为空".to_owned());
        }
        if group_kind == GroupKind::StateMachine {
            return Err("自进化已改为每个智能体内置状态机，不再支持创建状态机协作群".to_owned());
        }
        if group_kind == GroupKind::MeshE2ee {
            return Err("create_local_group 仅用于创建 local_chat 本地群聊".to_owned());
        }
        let prefix = if group_kind == GroupKind::StateMachine {
            "smgrp"
        } else {
            "lgrp"
        };
        let group_id = format!("{prefix}_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let clean_desc = description.trim();
        let sm_kind = if group_kind == GroupKind::StateMachine {
            state_machine_kind
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(STATE_MACHINE_KIND_TRIAD)
        } else {
            ""
        };
        let target_aid = if group_kind == GroupKind::StateMachine {
            target_agent_id.map(str::trim).unwrap_or("")
        } else {
            ""
        };
        let now = Utc::now().to_rfc3339();
        let welcome_body = if group_kind == GroupKind::StateMachine {
            if target_aid.is_empty() {
                format!(
                    "已创建状态机协作群「{clean_name}」，由审校官 (A) / 守门官 (B) / 实作官 (C) 按单令牌状态机协同负责全量业务智能体进化。"
                )
            } else {
                format!(
                    "已创建状态机协作群「{clean_name}」，绑定目标智能体 `{target_aid}`，由审校官 (A) / 守门官 (B) / 实作官 (C) 按单令牌状态机协同进化。"
                )
            }
        } else {
            format!(
                "已创建本地群聊「{clean_name}」，支持拉入多个本机智能体自由 @ 协作，完全离线可用。"
            )
        };

        {
            let mut conn = self
                .db
                .lock()
                .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO local_groups
                 (id, name, description, group_kind, state_machine_kind, target_agent_id, is_system, latest_seq, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 1, ?7, ?7)",
                params![
                    group_id,
                    clean_name,
                    clean_desc,
                    group_kind_str(group_kind),
                    sm_kind,
                    target_aid,
                    now
                ],
            )
            .map_err(|e| format!("insert local_group: {e}"))?;

            if group_kind == GroupKind::StateMachine {
                seed_triad_role_agents_with_conn(&tx, &group_id, &now)?;
            } else {
                for (aid, aname, role) in initial_agents {
                    let clean_aid = aid.trim();
                    if clean_aid.is_empty() {
                        continue;
                    }
                    let clean_aname = if aname.trim().is_empty() {
                        clean_aid
                    } else {
                        aname.trim()
                    };
                    tx.execute(
                        "INSERT OR IGNORE INTO local_group_agents
                         (group_id, agent_id, agent_name, role, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![group_id, clean_aid, clean_aname, role.trim(), now],
                    )
                    .map_err(|e| format!("insert initial local_group_agent: {e}"))?;
                }
            }

            tx.execute(
                "INSERT INTO local_group_events
                 (group_id, seq, kind, sender_node_id, sender_name, task_id, body, payload_json, mentions_json, created_at)
                 VALUES (?1, 1, 'system', ?2, '系统', NULL, ?3, '{}', '[]', ?4)",
                params![group_id, LOCAL_NODE_ID, welcome_body, now],
            )
            .map_err(|e| format!("insert initial local_group_event: {e}"))?;

            tx.commit().map_err(|e| e.to_string())?;
        }

        self.get_group(&group_id)
    }

    pub fn update_group(
        &self,
        group_id: &str,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<GroupView, String> {
        let mut current = self.get_group(group_id)?;
        if let Some(n) = name.map(str::trim).filter(|s| !s.is_empty()) {
            current.name = n.to_owned();
        }
        if let Some(d) = description {
            current.description = d.trim().to_owned();
        }
        let now = Utc::now().to_rfc3339();
        {
            let conn = self
                .db
                .lock()
                .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
            conn.execute(
                "UPDATE local_groups
                 SET name = ?1, description = ?2, updated_at = ?3
                 WHERE id = ?4",
                params![current.name, current.description, now, group_id],
            )
            .map_err(|e| e.to_string())?;
        }
        self.get_group(group_id)
    }

    pub fn delete_group(&self, group_id: &str) -> Result<(), String> {
        if self.is_system_group(group_id)? {
            return Err("系统内置状态机协作群不可解散".to_owned());
        }
        let _ = self.get_group(group_id)?;
        let mut conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM local_group_files WHERE group_id = ?1",
            params![group_id],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM local_group_events WHERE group_id = ?1",
            params![group_id],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM local_group_agents WHERE group_id = ?1",
            params![group_id],
        )
        .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM local_groups WHERE id = ?1", params![group_id])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_agents(
        &self,
        group_id: &str,
        device_name: &str,
    ) -> Result<Vec<GroupAgentView>, String> {
        let _ = self.get_group(group_id)?;
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT group_id, agent_id, agent_name, nickname, role, created_at
                 FROM local_group_agents
                 WHERE group_id = ?1
                 ORDER BY created_at ASC, agent_id ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![group_id], |r| {
                let nick_raw: String = r.get(3)?;
                let nickname = if nick_raw.trim().is_empty() {
                    None
                } else {
                    Some(nick_raw.trim().to_owned())
                };
                Ok(GroupAgentView {
                    group_id: r.get(0)?,
                    node_id: LOCAL_NODE_ID.to_owned(),
                    agent_id: r.get(1)?,
                    agent_name: r.get(2)?,
                    nickname,
                    role: r.get(4)?,
                    device_name: device_name.to_owned(),
                    online: true,
                    added_by_node_id: LOCAL_NODE_ID.to_owned(),
                    created_at: r.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn add_agent(
        &self,
        group_id: &str,
        agent_id: &str,
        agent_name: &str,
        nickname: Option<&str>,
        role: &str,
        device_name: &str,
    ) -> Result<GroupAgentView, String> {
        let grp = self.get_group(group_id)?;
        if grp.group_kind == GroupKind::StateMachine {
            return Err(
                "状态机协作群固定由审校官 (A) / 守门官 (B) / 实作官 (C) 协同，不支持手动增删成员"
                    .to_owned(),
            );
        }
        let clean_aid = agent_id.trim();
        if clean_aid.is_empty() {
            return Err("agent_id 不能为空".to_owned());
        }
        let clean_name = if agent_name.trim().is_empty() {
            clean_aid.to_owned()
        } else {
            agent_name.trim().to_owned()
        };
        let clean_nick: String = nickname
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(60).collect())
            .unwrap_or_default();
        let now = Utc::now().to_rfc3339();
        {
            let conn = self
                .db
                .lock()
                .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
            conn.execute(
                "INSERT INTO local_group_agents (group_id, agent_id, agent_name, nickname, role, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(group_id, agent_id) DO UPDATE SET
                   agent_name = excluded.agent_name,
                   nickname = CASE WHEN excluded.nickname != '' THEN excluded.nickname ELSE local_group_agents.nickname END,
                   role = excluded.role",
                params![group_id, clean_aid, clean_name, clean_nick, role.trim(), now],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "UPDATE local_groups SET updated_at = ?1 WHERE id = ?2",
                params![now, group_id],
            )
            .map_err(|e| e.to_string())?;
        }
        let stored = self.list_agents(group_id, device_name)?;
        stored
            .into_iter()
            .find(|a| a.agent_id == clean_aid)
            .ok_or_else(|| "添加本地群智能体失败".to_owned())
    }

    pub fn update_agent(
        &self,
        group_id: &str,
        agent_id: &str,
        nickname: Option<&str>,
        role: Option<&str>,
        agent_name: Option<&str>,
        device_name: &str,
    ) -> Result<GroupAgentView, String> {
        let grp = self.get_group(group_id)?;
        if grp.group_kind == GroupKind::StateMachine {
            return Err(
                "状态机协作群固定由审校官 (A) / 守门官 (B) / 实作官 (C) 协同，不支持修改成员"
                    .to_owned(),
            );
        }
        let clean_aid = agent_id.trim();
        let now = Utc::now().to_rfc3339();
        {
            let conn = self
                .db
                .lock()
                .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
            let current: Option<(String, String, String)> = conn
                .query_row(
                    "SELECT agent_name, nickname, role FROM local_group_agents
                     WHERE group_id = ?1 AND agent_id = ?2",
                    params![group_id, clean_aid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((cur_name, cur_nick, cur_role)) = current else {
                return Err(format!("群内未找到智能体 '{clean_aid}'"));
            };
            let next_name = match agent_name.map(str::trim).filter(|s| !s.is_empty()) {
                Some(n) => n.chars().take(80).collect(),
                None => cur_name,
            };
            let next_nick = match nickname {
                Some(n) => n.trim().chars().take(60).collect(),
                None => cur_nick,
            };
            let next_role = match role {
                Some(r) => r.trim().chars().take(120).collect(),
                None => cur_role,
            };
            conn.execute(
                "UPDATE local_group_agents
                 SET agent_name = ?3, nickname = ?4, role = ?5
                 WHERE group_id = ?1 AND agent_id = ?2",
                params![group_id, clean_aid, next_name, next_nick, next_role],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "UPDATE local_groups SET updated_at = ?1 WHERE id = ?2",
                params![now, group_id],
            )
            .map_err(|e| e.to_string())?;
        }
        self.list_agents(group_id, device_name)?
            .into_iter()
            .find(|a| a.agent_id == clean_aid)
            .ok_or_else(|| format!("群内未找到智能体 '{clean_aid}'"))
    }

    pub fn list_groups_for_agent(
        &self,
        agent_id: &str,
    ) -> Result<Vec<JoinedLocalGroupInfo>, String> {
        let clean_aid = agent_id.trim();
        if clean_aid.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT g.id, g.name, g.group_kind, a.agent_id, a.nickname, a.role
                 FROM local_group_agents a
                 JOIN local_groups g ON g.id = a.group_id
                 WHERE a.agent_id = ?1 AND g.group_kind != 'state_machine'
                 ORDER BY g.updated_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![clean_aid], |r| {
                let kind_raw: String = r.get(2)?;
                let nick_raw: String = r.get(4)?;
                Ok(JoinedLocalGroupInfo {
                    group_id: r.get(0)?,
                    group_name: r.get(1)?,
                    group_kind: parse_group_kind(&kind_raw),
                    agent_id: r.get(3)?,
                    nickname: if nick_raw.trim().is_empty() {
                        None
                    } else {
                        Some(nick_raw.trim().to_owned())
                    },
                    role: r.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn remove_agent(&self, group_id: &str, agent_id: &str) -> Result<(), String> {
        let grp = self.get_group(group_id)?;
        if grp.group_kind == GroupKind::StateMachine {
            return Err(
                "状态机协作群固定由审校官 (A) / 守门官 (B) / 实作官 (C) 协同，不支持手动增删成员"
                    .to_owned(),
            );
        }
        let now = Utc::now().to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        conn.execute(
            "DELETE FROM local_group_agents WHERE group_id = ?1 AND agent_id = ?2",
            params![group_id, agent_id.trim()],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE local_groups SET updated_at = ?1 WHERE id = ?2",
            params![now, group_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn post_event(
        &self,
        group_id: &str,
        sender_node_id: &str,
        sender_name: &str,
        req: &PostGroupEventRequest,
    ) -> Result<GroupEventView, String> {
        let now = Utc::now().to_rfc3339();
        let kind = if req.kind.trim().is_empty() {
            "message"
        } else {
            req.kind.trim()
        };
        let payload_val = if req.payload.is_null() {
            json!({})
        } else {
            req.payload.clone()
        };
        let payload_json = serde_json::to_string(&payload_val).unwrap_or_else(|_| "{}".to_owned());
        let mentions_json =
            serde_json::to_string(&req.mentions).unwrap_or_else(|_| "[]".to_owned());

        let next_seq: i64 = {
            let mut conn = self
                .db
                .lock()
                .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            let cur_seq: Option<i64> = tx
                .query_row(
                    "SELECT latest_seq FROM local_groups WHERE id = ?1",
                    params![group_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some(cur) = cur_seq else {
                return Err(format!("未找到本地群聊 '{group_id}'"));
            };
            let next_seq = cur + 1;
            tx.execute(
                "INSERT INTO local_group_events
                 (group_id, seq, kind, sender_node_id, sender_name, task_id, body, payload_json, mentions_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    group_id,
                    next_seq,
                    kind,
                    sender_node_id,
                    sender_name,
                    req.task_id,
                    req.body,
                    payload_json,
                    mentions_json,
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "UPDATE local_groups SET latest_seq = ?1, updated_at = ?2 WHERE id = ?3",
                params![next_seq, now, group_id],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            next_seq
        };

        Ok(GroupEventView {
            group_id: group_id.to_owned(),
            seq: next_seq,
            kind: kind.to_owned(),
            sender_node_id: sender_node_id.to_owned(),
            sender_name: sender_name.to_owned(),
            task_id: req.task_id.clone(),
            body: req.body.clone(),
            payload: payload_val,
            mentions: req.mentions.clone(),
            artifact: req.artifact.clone(),
            created_at: now,
        })
    }

    pub fn list_events(
        &self,
        group_id: &str,
        after_seq: i64,
        limit: u32,
    ) -> Result<LocalGroupEventsResult, String> {
        self.list_events_page(group_id, after_seq, None, limit)
    }

    pub fn list_events_page(
        &self,
        group_id: &str,
        after_seq: i64,
        before_seq: Option<i64>,
        limit: u32,
    ) -> Result<LocalGroupEventsResult, String> {
        let grp = self.get_group(group_id)?;
        let capped = limit.clamp(1, 200) as usize;
        let query_limit = (capped + 1) as i64;
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;

        let mut events: Vec<GroupEventView> = if let Some(b) = before_seq {
            let mut stmt = conn
                .prepare(
                    "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body, payload_json, mentions_json, created_at
                     FROM local_group_events
                     WHERE group_id = ?1 AND seq > ?2 AND seq < ?3
                     ORDER BY seq DESC
                     LIMIT ?4",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(
                    params![group_id, after_seq.max(0), b.max(0), query_limit],
                    read_local_event_row,
                )
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| e.to_string())?);
            }
            out
        } else if after_seq <= 0 {
            let mut stmt = conn
                .prepare(
                    "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body, payload_json, mentions_json, created_at
                     FROM local_group_events
                     WHERE group_id = ?1
                     ORDER BY seq DESC
                     LIMIT ?2",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![group_id, query_limit], read_local_event_row)
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| e.to_string())?);
            }
            out
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body, payload_json, mentions_json, created_at
                     FROM local_group_events
                     WHERE group_id = ?1 AND seq > ?2
                     ORDER BY seq ASC
                     LIMIT ?3",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(
                    params![group_id, after_seq, query_limit],
                    read_local_event_row,
                )
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| e.to_string())?);
            }
            out
        };

        let has_more = events.len() > capped;
        if has_more {
            events.truncate(capped);
        }
        if before_seq.is_some() || after_seq <= 0 {
            events.reverse();
        }

        Ok(LocalGroupEventsResult {
            latest_seq: grp.latest_seq,
            has_more,
            events,
        })
    }

    pub fn list_events_range(
        &self,
        group_id: &str,
        min_seq_exclusive: i64,
        max_seq_inclusive: i64,
        limit: u32,
    ) -> Result<Vec<GroupEventView>, String> {
        let _ = self.get_group(group_id)?;
        let capped = limit.clamp(1, 500) as i64;
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body, payload_json, mentions_json, created_at
                 FROM local_group_events
                 WHERE group_id = ?1 AND seq > ?2 AND seq <= ?3
                 ORDER BY seq ASC
                 LIMIT ?4",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(
                params![
                    group_id,
                    min_seq_exclusive.max(0),
                    max_seq_inclusive.max(0),
                    capped
                ],
                read_local_event_row,
            )
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn list_events_by_seqs(
        &self,
        group_id: &str,
        seqs: &[i64],
    ) -> Result<Vec<GroupEventView>, String> {
        if seqs.is_empty() {
            return Ok(Vec::new());
        }
        let _ = self.get_group(group_id)?;
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        let mut out = Vec::new();
        let mut stmt = conn
            .prepare(
                "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body, payload_json, mentions_json, created_at
                 FROM local_group_events
                 WHERE group_id = ?1 AND seq = ?2",
            )
            .map_err(|e| e.to_string())?;
        for &seq in seqs {
            if let Some(ev) = stmt
                .query_row(params![group_id, seq], read_local_event_row)
                .optional()
                .map_err(|e| e.to_string())?
            {
                out.push(ev);
            }
        }
        out.sort_by_key(|e| e.seq);
        out.dedup_by_key(|e| e.seq);
        Ok(out)
    }

    pub fn all_events_for_search(
        &self,
        group_id: &str,
        limit: u32,
    ) -> Result<Vec<GroupEventView>, String> {
        let _ = self.get_group(group_id)?;
        let capped = limit.clamp(1, 2000) as i64;
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body, payload_json, mentions_json, created_at
                 FROM local_group_events
                 WHERE group_id = ?1
                 ORDER BY seq DESC
                 LIMIT ?2",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![group_id, capped], read_local_event_row)
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        out.reverse();
        Ok(out)
    }

    pub fn insert_file(&self, row: &LocalGroupFileRow) -> Result<(), String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        conn.execute(
            "INSERT INTO local_group_files
             (id, group_id, uploader_node_id, uploader_name, file_name, mime_type, size_bytes, sha256, local_rel_path, message_seq, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                row.id,
                row.group_id,
                row.uploader_node_id,
                row.uploader_name,
                row.file_name,
                row.mime_type,
                row.size_bytes as i64,
                row.sha256,
                row.local_rel_path,
                row.message_seq,
                row.created_at
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_files(&self, group_id: &str, limit: u32) -> Result<Vec<LocalGroupFileRow>, String> {
        let _ = self.get_group(group_id)?;
        let capped = limit.clamp(1, 500) as i64;
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT id, group_id, uploader_node_id, uploader_name, file_name, mime_type,
                        size_bytes, sha256, local_rel_path, message_seq, created_at
                 FROM local_group_files
                 WHERE group_id = ?1
                 ORDER BY created_at DESC
                 LIMIT ?2",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![group_id, capped], read_local_file_row)
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn get_file(&self, group_id: &str, file_id: &str) -> Result<LocalGroupFileRow, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        conn.query_row(
            "SELECT id, group_id, uploader_node_id, uploader_name, file_name, mime_type,
                    size_bytes, sha256, local_rel_path, message_seq, created_at
             FROM local_group_files
             WHERE group_id = ?1 AND id = ?2",
            params![group_id, file_id],
            read_local_file_row,
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("404: local group file '{file_id}' not found"))
    }

    pub fn delete_file(&self, group_id: &str, file_id: &str) -> Result<LocalGroupFileRow, String> {
        let row = self.get_file(group_id, file_id)?;
        let conn = self
            .db
            .lock()
            .map_err(|_| "local_groups sqlite mutex poisoned".to_owned())?;
        conn.execute(
            "DELETE FROM local_group_files WHERE group_id = ?1 AND id = ?2",
            params![group_id, file_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(row)
    }
}

fn seed_triad_role_agents_with_conn(
    conn: &rusqlite::Connection,
    group_id: &str,
    now: &str,
) -> Result<(), String> {
    conn.execute(
        "DELETE FROM local_group_agents
         WHERE group_id = ?1
           AND agent_id IN ('triad:reviewer', 'triad:guardian', 'triad:builder', 'triad-reviewer', 'triad-guardian', 'triad-builder')",
        params![group_id],
    )
    .map_err(|e| format!("cleanup legacy triad virtual agents: {e}"))?;
    let roles = [
        (
            TRIAD_ROLE_AGENT_REVIEWER,
            "审校官 (A)",
            "复盘业务智能体主会话提出高杠杆提案，并终审实作产物完成晋升",
        ),
        (
            TRIAD_ROLE_AGENT_GUARDIAN,
            "守门官 (B)",
            "默认否决只读把关，校验上游审校证据并拦截低质或失实提案",
        ),
        (
            TRIAD_ROLE_AGENT_BUILDER,
            "实作官 (C)",
            "隔离沙箱 / 独立 Worktree 执行与客观单测验证，零侵入主工作区",
        ),
    ];
    for (aid, name, role_desc) in roles {
        conn.execute(
            "INSERT OR IGNORE INTO local_group_agents
             (group_id, agent_id, agent_name, role, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![group_id, aid, name, role_desc, now],
        )
        .map_err(|e| format!("seed triad role agent {aid}: {e}"))?;
    }
    Ok(())
}

fn read_local_group_row(r: &rusqlite::Row<'_>) -> Result<GroupView, rusqlite::Error> {
    let kind_raw: String = r.get(3)?;
    let sm_kind_raw: String = r.get(4)?;
    let target_raw: String = r.get(5)?;
    let is_system: i64 = r.get(6)?;
    let agent_count: i64 = r.get(10)?;
    let group_kind = parse_group_kind(&kind_raw);
    Ok(GroupView {
        id: r.get(0)?,
        name: r.get(1)?,
        description: r.get(2)?,
        group_kind,
        state_machine_kind: if sm_kind_raw.trim().is_empty() {
            None
        } else {
            Some(sm_kind_raw)
        },
        target_agent_id: if target_raw.trim().is_empty() {
            None
        } else {
            Some(target_raw)
        },
        visibility: GroupVisibility::InviteOnly,
        require_approval: false,
        is_default: is_system != 0,
        owner_node_id: LOCAL_NODE_ID.to_owned(),
        owner_account_id: "local".to_owned(),
        member_count: (1 + agent_count.max(0)) as u64,
        latest_seq: r.get(7)?,
        last_summary_seq: 0,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
}

fn read_local_event_row(r: &rusqlite::Row<'_>) -> Result<GroupEventView, rusqlite::Error> {
    let payload_raw: String = r.get(7)?;
    let mentions_raw: String = r.get(8)?;
    let payload: Value = serde_json::from_str(&payload_raw).unwrap_or_else(|_| json!({}));
    let mentions: Vec<GroupMention> = serde_json::from_str(&mentions_raw).unwrap_or_default();
    Ok(GroupEventView {
        group_id: r.get(0)?,
        seq: r.get(1)?,
        kind: r.get(2)?,
        sender_node_id: r.get(3)?,
        sender_name: r.get(4)?,
        task_id: r.get(5)?,
        body: r.get(6)?,
        payload,
        mentions,
        artifact: None,
        created_at: r.get(9)?,
    })
}

fn read_local_file_row(r: &rusqlite::Row<'_>) -> Result<LocalGroupFileRow, rusqlite::Error> {
    Ok(LocalGroupFileRow {
        id: r.get(0)?,
        group_id: r.get(1)?,
        uploader_node_id: r.get(2)?,
        uploader_name: r.get(3)?,
        file_name: r.get(4)?,
        mime_type: r.get(5)?,
        size_bytes: r.get::<_, i64>(6)?.max(0) as u64,
        sha256: r.get(7)?,
        local_rel_path: r.get(8)?,
        message_seq: r.get(9)?,
        created_at: r.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_state_machine_groups_are_cleaned_up_and_creation_rejected() {
        let store = LocalGroupStore::in_memory().unwrap();
        // Even if legacy DB contains smgrp_triad_evolution, reopening cleans it up automatically.
        store.ensure_builtin_triad_group().unwrap();
        assert_eq!(store.cleanup_legacy_state_machine_groups().unwrap(), 1);
        assert!(store.list_groups().unwrap().is_empty());

        let err = store.create_group(
            "研发专属进化群",
            "",
            GroupKind::StateMachine,
            Some(STATE_MACHINE_KIND_TRIAD),
            Some("software-lead"),
            &[],
        );
        assert!(err.is_err(), "creating state_machine groups must be rejected");
    }

    #[test]
    fn local_chat_create_post_list_and_delete_works() {
        let store = LocalGroupStore::in_memory().unwrap();
        let created = store
            .create_group(
                "研发本地协作群",
                "本地多智能体联调",
                GroupKind::LocalChat,
                None,
                None,
                &[(
                    "software-lead".into(),
                    "研发负责人".into(),
                    "主导研发".into(),
                )],
            )
            .unwrap();
        assert!(created.id.starts_with("lgrp_"));
        assert_eq!(created.group_kind, GroupKind::LocalChat);
        assert!(!created.is_default);

        let agents = store.list_agents(&created.id, "本机").unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].agent_id, "software-lead");

        let ev = store
            .post_event(
                &created.id,
                LOCAL_NODE_ID,
                "本机",
                &PostGroupEventRequest {
                    kind: "message".into(),
                    task_id: None,
                    body: "@研发负责人 帮我检查接口".into(),
                    payload: json!({}),
                    mentions: vec![GroupMention {
                        node_id: LOCAL_NODE_ID.into(),
                        agent_id: Some("software-lead".into()),
                    }],
                    artifact: None,
                },
            )
            .unwrap();
        assert_eq!(ev.seq, 2);

        let page = store.list_events(&created.id, 0, 50).unwrap();
        assert_eq!(page.latest_seq, 2);
        assert_eq!(page.events.len(), 2);
        assert!(!page.has_more);

        let delta = store.list_events(&created.id, 1, 50).unwrap();
        assert_eq!(delta.events.len(), 1);
        assert_eq!(delta.events[0].seq, 2);

        let updated = store
            .update_group(&created.id, Some("新名称"), Some("新说明"))
            .unwrap();
        assert_eq!(updated.name, "新名称");
        assert_eq!(updated.description, "新说明");

        store.delete_group(&created.id).unwrap();
        assert!(store.get_group(&created.id).is_err());
    }

    #[test]
    fn list_groups_never_exposes_state_machine_groups() {
        let store = LocalGroupStore::in_memory().unwrap();
        store.ensure_builtin_triad_group().unwrap();
        let groups = store.list_groups().unwrap();
        assert!(
            groups.iter().all(|g| g.group_kind != GroupKind::StateMachine),
            "state_machine groups should never be returned by list_groups"
        );
    }

    #[test]
    fn local_group_files_crud_works() {
        let store = LocalGroupStore::in_memory().unwrap();
        let grp = store
            .create_group("文件群", "", GroupKind::LocalChat, None, None, &[])
            .unwrap();
        let file = LocalGroupFileRow {
            id: "lgf_1".into(),
            group_id: grp.id.clone(),
            uploader_node_id: LOCAL_NODE_ID.into(),
            uploader_name: "本机".into(),
            file_name: "report.md".into(),
            mime_type: "text/markdown".into(),
            size_bytes: 42,
            sha256: "abc".into(),
            local_rel_path: "lgf_1_report.md".into(),
            message_seq: None,
            created_at: Utc::now().to_rfc3339(),
        };
        store.insert_file(&file).unwrap();
        let list = store.list_files(&grp.id, 50).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].file_name, "report.md");

        let fetched = store.get_file(&grp.id, "lgf_1").unwrap();
        assert_eq!(fetched.local_rel_path, "lgf_1_report.md");

        let deleted = store.delete_file(&grp.id, "lgf_1").unwrap();
        assert_eq!(deleted.id, "lgf_1");
        assert!(store.list_files(&grp.id, 50).unwrap().is_empty());
    }

    #[test]
    fn local_agent_nickname_before_seq_paging_and_joined_groups_work() {
        let store = LocalGroupStore::in_memory().unwrap();
        let grp = store
            .create_group("研发群", "", GroupKind::LocalChat, None, None, &[])
            .unwrap();
        let added = store
            .add_agent(&grp.id, "coder", "开发", Some("小码"), "研发", "本机")
            .unwrap();
        assert_eq!(added.nickname.as_deref(), Some("小码"));

        let updated = store
            .update_agent(&grp.id, "coder", Some("主程"), Some("架构"), None, "本机")
            .unwrap();
        assert_eq!(updated.nickname.as_deref(), Some("主程"));
        assert_eq!(updated.role, "架构");

        let joined = store.list_groups_for_agent("coder").unwrap();
        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0].group_id, grp.id);
        assert_eq!(joined[0].nickname.as_deref(), Some("主程"));

        for i in 1..=6 {
            store
                .post_event(
                    &grp.id,
                    LOCAL_NODE_ID,
                    "本机",
                    &PostGroupEventRequest {
                        kind: "message".into(),
                        task_id: None,
                        body: format!("m-{i}"),
                        payload: json!({}),
                        mentions: vec![],
                        artifact: None,
                    },
                )
                .unwrap();
        }
        let latest = store.list_events_page(&grp.id, 0, None, 3).unwrap();
        assert!(latest.has_more);
        assert_eq!(
            latest
                .events
                .iter()
                .map(|e| e.body.as_str())
                .collect::<Vec<_>>(),
            vec!["m-4", "m-5", "m-6"]
        );
        let before = latest.events.first().unwrap().seq;
        let older = store.list_events_page(&grp.id, 0, Some(before), 3).unwrap();
        assert_eq!(
            older
                .events
                .iter()
                .map(|e| e.body.as_str())
                .collect::<Vec<_>>(),
            vec!["m-1", "m-2", "m-3"]
        );
    }
}
