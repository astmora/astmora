use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use astmora_mesh::proto::{ArtifactRef, GroupAgentView, GroupEventView, GroupMention};

use crate::domain::{open_shared_in_memory, SharedSqlite};

const GROUP_ENHANCED_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS group_agent_settings (
    group_id              TEXT NOT NULL,
    agent_id              TEXT NOT NULL,
    trigger_mode          TEXT NOT NULL DEFAULT 'mention_only',
    reply_on_reply_to_me  INTEGER NOT NULL DEFAULT 1,
    allow_silent_skip     INTEGER NOT NULL DEFAULT 1,
    subscriptions_json    TEXT NOT NULL DEFAULT '[]',
    cooldown_secs         INTEGER NOT NULL DEFAULT 2,
    daily_wake_limit      INTEGER NOT NULL DEFAULT 50,
    wakes_today           INTEGER NOT NULL DEFAULT 0,
    wakes_date            TEXT NOT NULL DEFAULT '',
    max_chain_depth       INTEGER NOT NULL DEFAULT 3,
    updated_at            TEXT NOT NULL,
    PRIMARY KEY (group_id, agent_id)
);

CREATE TABLE IF NOT EXISTS group_agent_cursors (
    group_id          TEXT NOT NULL,
    agent_id          TEXT NOT NULL,
    delivered_seq     INTEGER NOT NULL DEFAULT 0,
    last_replied_seq  INTEGER NOT NULL DEFAULT 0,
    seen_file_ids_json TEXT NOT NULL DEFAULT '[]',
    last_triggered_at TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (group_id, agent_id)
);

CREATE TABLE IF NOT EXISTS group_events_cache (
    group_id       TEXT NOT NULL,
    seq            INTEGER NOT NULL,
    kind           TEXT NOT NULL,
    sender_node_id TEXT NOT NULL,
    sender_name    TEXT NOT NULL DEFAULT '',
    task_id        TEXT,
    body           TEXT NOT NULL DEFAULT '',
    payload_json   TEXT NOT NULL DEFAULT '{}',
    mentions_json  TEXT NOT NULL DEFAULT '[]',
    artifact_json  TEXT,
    created_at     TEXT NOT NULL,
    PRIMARY KEY (group_id, seq)
);

CREATE INDEX IF NOT EXISTS idx_group_events_cache_group_seq
    ON group_events_cache (group_id, seq DESC);

CREATE TABLE IF NOT EXISTS group_sync_state (
    group_id   TEXT PRIMARY KEY,
    synced_seq INTEGER NOT NULL DEFAULT 0,
    latest_seq INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS group_agent_memberships (
    group_id   TEXT NOT NULL,
    group_name TEXT NOT NULL DEFAULT '',
    agent_id   TEXT NOT NULL,
    nickname   TEXT NOT NULL DEFAULT '',
    role       TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL,
    PRIMARY KEY (group_id, agent_id)
);

CREATE INDEX IF NOT EXISTS idx_group_agent_memberships_agent
    ON group_agent_memberships (agent_id);
"#;

const MAX_SEEN_FILE_IDS: usize = 128;

fn default_true() -> bool {
    true
}

fn default_cooldown_secs() -> u64 {
    2
}

fn default_daily_wake_limit() -> u32 {
    50
}

fn default_max_chain_depth() -> u32 {
    3
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupAgentTriggerMode {
    #[default]
    MentionOnly,
    Subscribed,
    All,
    Muted,
}

impl GroupAgentTriggerMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MentionOnly => "mention_only",
            Self::Subscribed => "subscribed",
            Self::All => "all",
            Self::Muted => "muted",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "subscribed" => Self::Subscribed,
            "all" | "free" => Self::All,
            "muted" | "read_only" => Self::Muted,
            _ => Self::MentionOnly,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupSubscriptionRule {
    Member {
        node_id: String,
        #[serde(default)]
        label: String,
    },
    Agent {
        node_id: String,
        agent_id: String,
        #[serde(default)]
        label: String,
    },
    AnyHuman,
    AnyAgent,
    Keyword {
        pattern: String,
    },
    HasAttachment,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupAgentSettings {
    pub group_id: String,
    pub agent_id: String,
    #[serde(default)]
    pub trigger_mode: GroupAgentTriggerMode,
    #[serde(default = "default_true")]
    pub reply_on_reply_to_me: bool,
    #[serde(default = "default_true")]
    pub allow_silent_skip: bool,
    #[serde(default)]
    pub subscriptions: Vec<GroupSubscriptionRule>,
    #[serde(default = "default_cooldown_secs")]
    pub cooldown_secs: u64,
    #[serde(default = "default_daily_wake_limit")]
    pub daily_wake_limit: u32,
    #[serde(default)]
    pub wakes_today: u32,
    #[serde(default)]
    pub wakes_date: String,
    #[serde(default = "default_max_chain_depth")]
    pub max_chain_depth: u32,
    #[serde(default)]
    pub updated_at: String,
}

impl GroupAgentSettings {
    pub fn default_for(group_id: &str, agent_id: &str) -> Self {
        Self {
            group_id: group_id.to_owned(),
            agent_id: agent_id.to_owned(),
            trigger_mode: GroupAgentTriggerMode::MentionOnly,
            reply_on_reply_to_me: true,
            allow_silent_skip: true,
            subscriptions: Vec::new(),
            cooldown_secs: default_cooldown_secs(),
            daily_wake_limit: default_daily_wake_limit(),
            wakes_today: 0,
            wakes_date: Utc::now().format("%Y-%m-%d").to_string(),
            max_chain_depth: default_max_chain_depth(),
            updated_at: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GroupAgentCursor {
    pub group_id: String,
    pub agent_id: String,
    pub delivered_seq: i64,
    pub last_replied_seq: i64,
    #[serde(default)]
    pub seen_file_ids: Vec<String>,
    #[serde(default)]
    pub last_triggered_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupAgentSettingsWithCursor {
    pub settings: GroupAgentSettings,
    pub cursor: GroupAgentCursor,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GroupSyncState {
    pub group_id: String,
    pub synced_seq: i64,
    pub latest_seq: i64,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedMembershipRow {
    pub group_id: String,
    pub group_name: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default)]
    pub role: String,
    pub updated_at: String,
}

#[derive(Clone)]
pub struct GroupEnhancedStore {
    db: SharedSqlite,
}

impl GroupEnhancedStore {
    pub fn open(db: SharedSqlite) -> Result<Self, String> {
        {
            let conn = db
                .lock()
                .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
            conn.execute_batch(GROUP_ENHANCED_SCHEMA_SQL)
                .map_err(|e| format!("init group_store schema: {e}"))?;
        }
        Ok(Self { db })
    }

    pub fn in_memory() -> Result<Self, String> {
        let db = open_shared_in_memory().map_err(|e| e.to_string())?;
        Self::open(db)
    }

    pub fn get_agent_settings(
        &self,
        group_id: &str,
        agent_id: &str,
    ) -> Result<GroupAgentSettings, String> {
        let today = Utc::now().format("%Y-%m-%d").to_string();
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let mut settings = conn
            .query_row(
                "SELECT group_id, agent_id, trigger_mode, reply_on_reply_to_me, allow_silent_skip,
                        subscriptions_json, cooldown_secs, daily_wake_limit, wakes_today,
                        wakes_date, max_chain_depth, updated_at
                 FROM group_agent_settings
                 WHERE group_id = ?1 AND agent_id = ?2",
                params![group_id, agent_id],
                read_settings_row,
            )
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or_else(|| GroupAgentSettings::default_for(group_id, agent_id));
        if settings.wakes_date != today {
            settings.wakes_date = today;
            settings.wakes_today = 0;
        }
        Ok(settings)
    }

    pub fn put_agent_settings(
        &self,
        group_id: &str,
        agent_id: &str,
        mut settings: GroupAgentSettings,
    ) -> Result<GroupAgentSettings, String> {
        let today = Utc::now().format("%Y-%m-%d").to_string();
        let now = Utc::now().to_rfc3339();
        let existing = self.get_agent_settings(group_id, agent_id)?;
        settings.group_id = group_id.to_owned();
        settings.agent_id = agent_id.to_owned();
        settings.cooldown_secs = settings.cooldown_secs.min(600);
        settings.daily_wake_limit = settings.daily_wake_limit.clamp(1, 2000);
        settings.max_chain_depth = settings.max_chain_depth.clamp(1, 10);
        if settings.wakes_date != today {
            settings.wakes_date = existing.wakes_date;
            settings.wakes_today = existing.wakes_today;
        }
        settings.updated_at = now.clone();

        let subs_json =
            serde_json::to_string(&settings.subscriptions).unwrap_or_else(|_| "[]".to_owned());
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        conn.execute(
            "INSERT INTO group_agent_settings
             (group_id, agent_id, trigger_mode, reply_on_reply_to_me, allow_silent_skip,
              subscriptions_json, cooldown_secs, daily_wake_limit, wakes_today, wakes_date,
              max_chain_depth, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(group_id, agent_id) DO UPDATE SET
               trigger_mode = excluded.trigger_mode,
               reply_on_reply_to_me = excluded.reply_on_reply_to_me,
               allow_silent_skip = excluded.allow_silent_skip,
               subscriptions_json = excluded.subscriptions_json,
               cooldown_secs = excluded.cooldown_secs,
               daily_wake_limit = excluded.daily_wake_limit,
               wakes_today = excluded.wakes_today,
               wakes_date = excluded.wakes_date,
               max_chain_depth = excluded.max_chain_depth,
               updated_at = excluded.updated_at",
            params![
                settings.group_id,
                settings.agent_id,
                settings.trigger_mode.as_str(),
                if settings.reply_on_reply_to_me {
                    1i64
                } else {
                    0i64
                },
                if settings.allow_silent_skip {
                    1i64
                } else {
                    0i64
                },
                subs_json,
                settings.cooldown_secs as i64,
                settings.daily_wake_limit as i64,
                settings.wakes_today as i64,
                settings.wakes_date,
                settings.max_chain_depth as i64,
                settings.updated_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(settings)
    }

    pub fn list_group_agent_settings(
        &self,
        group_id: &str,
    ) -> Result<Vec<GroupAgentSettings>, String> {
        let today = Utc::now().format("%Y-%m-%d").to_string();
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT group_id, agent_id, trigger_mode, reply_on_reply_to_me, allow_silent_skip,
                        subscriptions_json, cooldown_secs, daily_wake_limit, wakes_today,
                        wakes_date, max_chain_depth, updated_at
                 FROM group_agent_settings
                 WHERE group_id = ?1
                 ORDER BY agent_id ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![group_id], read_settings_row)
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            let mut s = r.map_err(|e| e.to_string())?;
            if s.wakes_date != today {
                s.wakes_date = today.clone();
                s.wakes_today = 0;
            }
            out.push(s);
        }
        Ok(out)
    }

    pub fn try_consume_wake_quota(&self, group_id: &str, agent_id: &str) -> Result<bool, String> {
        let today = Utc::now().format("%Y-%m-%d").to_string();
        let now = Utc::now().to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let mut settings = conn
            .query_row(
                "SELECT group_id, agent_id, trigger_mode, reply_on_reply_to_me, allow_silent_skip,
                        subscriptions_json, cooldown_secs, daily_wake_limit, wakes_today,
                        wakes_date, max_chain_depth, updated_at
                 FROM group_agent_settings
                 WHERE group_id = ?1 AND agent_id = ?2",
                params![group_id, agent_id],
                read_settings_row,
            )
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or_else(|| GroupAgentSettings::default_for(group_id, agent_id));
        if settings.wakes_date != today {
            settings.wakes_date = today;
            settings.wakes_today = 0;
        }
        if settings.wakes_today >= settings.daily_wake_limit {
            return Ok(false);
        }
        settings.wakes_today += 1;
        settings.updated_at = now;
        let subs_json =
            serde_json::to_string(&settings.subscriptions).unwrap_or_else(|_| "[]".to_owned());
        conn.execute(
            "INSERT INTO group_agent_settings
             (group_id, agent_id, trigger_mode, reply_on_reply_to_me, allow_silent_skip,
              subscriptions_json, cooldown_secs, daily_wake_limit, wakes_today, wakes_date,
              max_chain_depth, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(group_id, agent_id) DO UPDATE SET
               wakes_today = excluded.wakes_today,
               wakes_date = excluded.wakes_date,
               updated_at = excluded.updated_at",
            params![
                settings.group_id,
                settings.agent_id,
                settings.trigger_mode.as_str(),
                if settings.reply_on_reply_to_me { 1i64 } else { 0i64 },
                if settings.allow_silent_skip { 1i64 } else { 0i64 },
                subs_json,
                settings.cooldown_secs as i64,
                settings.daily_wake_limit as i64,
                settings.wakes_today as i64,
                settings.wakes_date,
                settings.max_chain_depth as i64,
                settings.updated_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(true)
    }

    pub fn get_cursor(&self, group_id: &str, agent_id: &str) -> Result<GroupAgentCursor, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let row = conn
            .query_row(
                "SELECT group_id, agent_id, delivered_seq, last_replied_seq,
                        seen_file_ids_json, last_triggered_at
                 FROM group_agent_cursors
                 WHERE group_id = ?1 AND agent_id = ?2",
                params![group_id, agent_id],
                read_cursor_row,
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(row.unwrap_or_else(|| GroupAgentCursor {
            group_id: group_id.to_owned(),
            agent_id: agent_id.to_owned(),
            ..Default::default()
        }))
    }

    pub fn seed_cursor_if_empty(
        &self,
        group_id: &str,
        agent_id: &str,
        delivered_seq: i64,
    ) -> Result<(), String> {
        if delivered_seq <= 0 {
            return Ok(());
        }
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        conn.execute(
            "INSERT OR IGNORE INTO group_agent_cursors
             (group_id, agent_id, delivered_seq, last_replied_seq, seen_file_ids_json, last_triggered_at)
             VALUES (?1, ?2, ?3, 0, '[]', '')",
            params![group_id, agent_id, delivered_seq],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn advance_cursor(
        &self,
        group_id: &str,
        agent_id: &str,
        delivered_seq: i64,
        replied_seq: Option<i64>,
        new_file_ids: &[String],
    ) -> Result<GroupAgentCursor, String> {
        let mut cursor = self.get_cursor(group_id, agent_id)?;
        if delivered_seq > cursor.delivered_seq {
            cursor.delivered_seq = delivered_seq;
        }
        if let Some(rseq) = replied_seq {
            if rseq > cursor.last_replied_seq {
                cursor.last_replied_seq = rseq;
            }
        }
        for fid in new_file_ids {
            let clean = fid.trim();
            if clean.is_empty() {
                continue;
            }
            if !cursor.seen_file_ids.iter().any(|x| x == clean) {
                cursor.seen_file_ids.push(clean.to_owned());
            }
        }
        if cursor.seen_file_ids.len() > MAX_SEEN_FILE_IDS {
            let drop_n = cursor.seen_file_ids.len() - MAX_SEEN_FILE_IDS;
            cursor.seen_file_ids.drain(0..drop_n);
        }
        cursor.last_triggered_at = Utc::now().to_rfc3339();
        let files_json =
            serde_json::to_string(&cursor.seen_file_ids).unwrap_or_else(|_| "[]".to_owned());

        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        conn.execute(
            "INSERT INTO group_agent_cursors
             (group_id, agent_id, delivered_seq, last_replied_seq, seen_file_ids_json, last_triggered_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(group_id, agent_id) DO UPDATE SET
               delivered_seq = MAX(group_agent_cursors.delivered_seq, excluded.delivered_seq),
               last_replied_seq = MAX(group_agent_cursors.last_replied_seq, excluded.last_replied_seq),
               seen_file_ids_json = excluded.seen_file_ids_json,
               last_triggered_at = excluded.last_triggered_at",
            params![
                cursor.group_id,
                cursor.agent_id,
                cursor.delivered_seq,
                cursor.last_replied_seq,
                files_json,
                cursor.last_triggered_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(cursor)
    }

    pub fn get_sync_state(&self, group_id: &str) -> Result<GroupSyncState, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let row = conn
            .query_row(
                "SELECT group_id, synced_seq, latest_seq, updated_at
                 FROM group_sync_state
                 WHERE group_id = ?1",
                params![group_id],
                |r| {
                    Ok(GroupSyncState {
                        group_id: r.get(0)?,
                        synced_seq: r.get(1)?,
                        latest_seq: r.get(2)?,
                        updated_at: r.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(row.unwrap_or_else(|| GroupSyncState {
            group_id: group_id.to_owned(),
            ..Default::default()
        }))
    }

    pub fn upsert_events_cache(
        &self,
        group_id: &str,
        latest_seq: Option<i64>,
        events: &[GroupEventView],
        advance_synced_seq_to: Option<i64>,
    ) -> Result<(), String> {
        let now = Utc::now().to_rfc3339();
        let mut conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let mut max_ev_seq = 0i64;
        for ev in events {
            if ev.kind == "e2ee.key" {
                continue;
            }
            if ev.seq > max_ev_seq {
                max_ev_seq = ev.seq;
            }
            // Do not permanently cache locked/decrypt_failed placeholders.
            let e2ee_status = ev.payload.get("e2ee_status").and_then(Value::as_str);
            if matches!(e2ee_status, Some("locked" | "decrypt_failed")) {
                continue;
            }
            let payload_json =
                serde_json::to_string(&ev.payload).unwrap_or_else(|_| "{}".to_owned());
            let mentions_json =
                serde_json::to_string(&ev.mentions).unwrap_or_else(|_| "[]".to_owned());
            let artifact_json = ev
                .artifact
                .as_ref()
                .and_then(|a| serde_json::to_string(a).ok());
            tx.execute(
                "INSERT INTO group_events_cache
                 (group_id, seq, kind, sender_node_id, sender_name, task_id, body,
                  payload_json, mentions_json, artifact_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(group_id, seq) DO UPDATE SET
                   kind = excluded.kind,
                   sender_node_id = excluded.sender_node_id,
                   sender_name = excluded.sender_name,
                   task_id = excluded.task_id,
                   body = excluded.body,
                   payload_json = excluded.payload_json,
                   mentions_json = excluded.mentions_json,
                   artifact_json = excluded.artifact_json",
                params![
                    group_id,
                    ev.seq,
                    ev.kind,
                    ev.sender_node_id,
                    ev.sender_name,
                    ev.task_id,
                    ev.body,
                    payload_json,
                    mentions_json,
                    artifact_json,
                    ev.created_at,
                ],
            )
            .map_err(|e| e.to_string())?;
        }

        let next_synced = advance_synced_seq_to.unwrap_or(0);
        let next_latest = latest_seq.unwrap_or(max_ev_seq).max(next_synced);
        if next_synced > 0 || latest_seq.is_some() {
            tx.execute(
                "INSERT INTO group_sync_state (group_id, synced_seq, latest_seq, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(group_id) DO UPDATE SET
                   synced_seq = MAX(group_sync_state.synced_seq, excluded.synced_seq),
                   latest_seq = MAX(group_sync_state.latest_seq, excluded.latest_seq),
                   updated_at = excluded.updated_at",
                params![group_id, next_synced, next_latest, now],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn clear_group_events_cache(&self, group_id: &str) -> Result<(), String> {
        let mut conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM group_events_cache WHERE group_id = ?1",
            params![group_id],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM group_sync_state WHERE group_id = ?1",
            params![group_id],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_cached_events_page(
        &self,
        group_id: &str,
        after_seq: i64,
        before_seq: Option<i64>,
        limit: u32,
    ) -> Result<(Vec<GroupEventView>, bool), String> {
        let capped = limit.clamp(1, 200) as usize;
        let q_limit = (capped + 1) as i64;
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let mut events = if let Some(b) = before_seq {
            let mut stmt = conn
                .prepare(
                    "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body,
                            payload_json, mentions_json, artifact_json, created_at
                     FROM group_events_cache
                     WHERE group_id = ?1 AND seq > ?2 AND seq < ?3
                     ORDER BY seq DESC
                     LIMIT ?4",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(
                    params![group_id, after_seq.max(0), b.max(0), q_limit],
                    read_cached_event_row,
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
                    "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body,
                            payload_json, mentions_json, artifact_json, created_at
                     FROM group_events_cache
                     WHERE group_id = ?1
                     ORDER BY seq DESC
                     LIMIT ?2",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![group_id, q_limit], read_cached_event_row)
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| e.to_string())?);
            }
            out
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body,
                            payload_json, mentions_json, artifact_json, created_at
                     FROM group_events_cache
                     WHERE group_id = ?1 AND seq > ?2
                     ORDER BY seq ASC
                     LIMIT ?3",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![group_id, after_seq, q_limit], read_cached_event_row)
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
        Ok((events, has_more))
    }

    pub fn list_cached_events_range(
        &self,
        group_id: &str,
        min_seq_exclusive: i64,
        max_seq_inclusive: i64,
        limit: u32,
    ) -> Result<Vec<GroupEventView>, String> {
        let capped = limit.clamp(1, 500) as i64;
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body,
                        payload_json, mentions_json, artifact_json, created_at
                 FROM group_events_cache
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
                read_cached_event_row,
            )
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn list_cached_events_by_seqs(
        &self,
        group_id: &str,
        seqs: &[i64],
    ) -> Result<Vec<GroupEventView>, String> {
        if seqs.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body,
                        payload_json, mentions_json, artifact_json, created_at
                 FROM group_events_cache
                 WHERE group_id = ?1 AND seq = ?2",
            )
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for &seq in seqs {
            if let Some(ev) = stmt
                .query_row(params![group_id, seq], read_cached_event_row)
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

    pub fn all_cached_events_for_search(
        &self,
        group_id: &str,
        limit: u32,
    ) -> Result<Vec<GroupEventView>, String> {
        let capped = limit.clamp(1, 2000) as i64;
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT group_id, seq, kind, sender_node_id, sender_name, task_id, body,
                        payload_json, mentions_json, artifact_json, created_at
                 FROM group_events_cache
                 WHERE group_id = ?1
                 ORDER BY seq DESC
                 LIMIT ?2",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![group_id, capped], read_cached_event_row)
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        out.reverse();
        Ok(out)
    }

    pub fn sync_group_memberships(
        &self,
        group_id: &str,
        group_name: &str,
        self_node_id: &str,
        agents: &[GroupAgentView],
    ) -> Result<(), String> {
        let now = Utc::now().to_rfc3339();
        let mut conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM group_agent_memberships WHERE group_id = ?1",
            params![group_id],
        )
        .map_err(|e| e.to_string())?;
        for a in agents {
            if a.node_id != self_node_id {
                continue;
            }
            let nick = a.nickname.as_deref().unwrap_or("").trim();
            tx.execute(
                "INSERT OR REPLACE INTO group_agent_memberships
                 (group_id, group_name, agent_id, nickname, role, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![group_id, group_name, a.agent_id, nick, a.role, now],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn upsert_membership(&self, row: &CachedMembershipRow) -> Result<(), String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        conn.execute(
            "INSERT OR REPLACE INTO group_agent_memberships
             (group_id, group_name, agent_id, nickname, role, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                row.group_id,
                row.group_name,
                row.agent_id,
                row.nickname.as_deref().unwrap_or("").trim(),
                row.role,
                row.updated_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn remove_membership(&self, group_id: &str, agent_id: &str) -> Result<(), String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        conn.execute(
            "DELETE FROM group_agent_memberships WHERE group_id = ?1 AND agent_id = ?2",
            params![group_id, agent_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_memberships_for_agent(
        &self,
        agent_id: &str,
    ) -> Result<Vec<CachedMembershipRow>, String> {
        let clean = agent_id.trim();
        if clean.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT group_id, group_name, agent_id, nickname, role, updated_at
                 FROM group_agent_memberships
                 WHERE agent_id = ?1
                 ORDER BY updated_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![clean], |r| {
                let nick_raw: String = r.get(3)?;
                Ok(CachedMembershipRow {
                    group_id: r.get(0)?,
                    group_name: r.get(1)?,
                    agent_id: r.get(2)?,
                    nickname: if nick_raw.trim().is_empty() {
                        None
                    } else {
                        Some(nick_raw.trim().to_owned())
                    },
                    role: r.get(4)?,
                    updated_at: r.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn list_memberships_for_group(
        &self,
        group_id: &str,
    ) -> Result<Vec<CachedMembershipRow>, String> {
        let clean = group_id.trim();
        if clean.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT group_id, group_name, agent_id, nickname, role, updated_at
                 FROM group_agent_memberships
                 WHERE group_id = ?1
                 ORDER BY updated_at ASC, agent_id ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![clean], |r| {
                let nick_raw: String = r.get(3)?;
                Ok(CachedMembershipRow {
                    group_id: r.get(0)?,
                    group_name: r.get(1)?,
                    agent_id: r.get(2)?,
                    nickname: if nick_raw.trim().is_empty() {
                        None
                    } else {
                        Some(nick_raw.trim().to_owned())
                    },
                    role: r.get(4)?,
                    updated_at: r.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn delete_group_data(&self, group_id: &str) -> Result<(), String> {
        let mut conn = self
            .db
            .lock()
            .map_err(|_| "group_store sqlite mutex poisoned".to_owned())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        for sql in [
            "DELETE FROM group_agent_settings WHERE group_id = ?1",
            "DELETE FROM group_agent_cursors WHERE group_id = ?1",
            "DELETE FROM group_events_cache WHERE group_id = ?1",
            "DELETE FROM group_sync_state WHERE group_id = ?1",
            "DELETE FROM group_agent_memberships WHERE group_id = ?1",
        ] {
            tx.execute(sql, params![group_id])
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn read_settings_row(r: &rusqlite::Row<'_>) -> Result<GroupAgentSettings, rusqlite::Error> {
    let mode_raw: String = r.get(2)?;
    let subs_raw: String = r.get(5)?;
    let subs: Vec<GroupSubscriptionRule> = serde_json::from_str(&subs_raw).unwrap_or_default();
    Ok(GroupAgentSettings {
        group_id: r.get(0)?,
        agent_id: r.get(1)?,
        trigger_mode: GroupAgentTriggerMode::parse(&mode_raw),
        reply_on_reply_to_me: r.get::<_, i64>(3)? != 0,
        allow_silent_skip: r.get::<_, i64>(4)? != 0,
        subscriptions: subs,
        cooldown_secs: r.get::<_, i64>(6)?.max(0) as u64,
        daily_wake_limit: r.get::<_, i64>(7)?.max(1) as u32,
        wakes_today: r.get::<_, i64>(8)?.max(0) as u32,
        wakes_date: r.get(9)?,
        max_chain_depth: r.get::<_, i64>(10)?.max(1) as u32,
        updated_at: r.get(11)?,
    })
}

fn read_cursor_row(r: &rusqlite::Row<'_>) -> Result<GroupAgentCursor, rusqlite::Error> {
    let files_raw: String = r.get(4)?;
    let seen_file_ids: Vec<String> = serde_json::from_str(&files_raw).unwrap_or_default();
    Ok(GroupAgentCursor {
        group_id: r.get(0)?,
        agent_id: r.get(1)?,
        delivered_seq: r.get(2)?,
        last_replied_seq: r.get(3)?,
        seen_file_ids,
        last_triggered_at: r.get(5)?,
    })
}

fn read_cached_event_row(r: &rusqlite::Row<'_>) -> Result<GroupEventView, rusqlite::Error> {
    let payload_raw: String = r.get(7)?;
    let mentions_raw: String = r.get(8)?;
    let artifact_raw: Option<String> = r.get(9)?;
    let payload: Value = serde_json::from_str(&payload_raw).unwrap_or_else(|_| json!({}));
    let mentions: Vec<GroupMention> = serde_json::from_str(&mentions_raw).unwrap_or_default();
    let artifact: Option<ArtifactRef> = artifact_raw.and_then(|s| serde_json::from_str(&s).ok());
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
        artifact,
        created_at: r.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_quota_and_cursor_roundtrip() {
        let store = GroupEnhancedStore::in_memory().unwrap();
        let def = store.get_agent_settings("g1", "a1").unwrap();
        assert_eq!(def.trigger_mode, GroupAgentTriggerMode::MentionOnly);
        assert!(def.reply_on_reply_to_me);
        assert!(def.allow_silent_skip);

        let updated = store
            .put_agent_settings(
                "g1",
                "a1",
                GroupAgentSettings {
                    trigger_mode: GroupAgentTriggerMode::Subscribed,
                    subscriptions: vec![
                        GroupSubscriptionRule::Member {
                            node_id: "node-1".into(),
                            label: "Alice".into(),
                        },
                        GroupSubscriptionRule::Keyword {
                            pattern: "告警".into(),
                        },
                    ],
                    daily_wake_limit: 2,
                    ..def
                },
            )
            .unwrap();
        assert_eq!(updated.trigger_mode, GroupAgentTriggerMode::Subscribed);
        assert_eq!(updated.subscriptions.len(), 2);

        assert!(store.try_consume_wake_quota("g1", "a1").unwrap());
        assert!(store.try_consume_wake_quota("g1", "a1").unwrap());
        assert!(!store.try_consume_wake_quota("g1", "a1").unwrap());

        let cur = store
            .advance_cursor("g1", "a1", 15, Some(16), &["f1".into(), "f2".into()])
            .unwrap();
        assert_eq!(cur.delivered_seq, 15);
        assert_eq!(cur.last_replied_seq, 16);
        assert_eq!(cur.seen_file_ids, vec!["f1", "f2"]);

        // Advancing with lower seq does not regress cursor.
        let cur2 = store
            .advance_cursor("g1", "a1", 10, Some(12), &["f2".into(), "f3".into()])
            .unwrap();
        assert_eq!(cur2.delivered_seq, 15);
        assert_eq!(cur2.last_replied_seq, 16);
        assert_eq!(cur2.seen_file_ids, vec!["f1", "f2", "f3"]);
    }

    #[test]
    fn events_cache_skips_locked_and_paginates_cleanly() {
        let store = GroupEnhancedStore::in_memory().unwrap();
        let evs = vec![
            GroupEventView {
                group_id: "g1".into(),
                seq: 1,
                kind: "e2ee.key".into(),
                sender_node_id: "n1".into(),
                sender_name: "A".into(),
                task_id: None,
                body: "".into(),
                payload: json!({}),
                mentions: vec![],
                artifact: None,
                created_at: Utc::now().to_rfc3339(),
            },
            GroupEventView {
                group_id: "g1".into(),
                seq: 2,
                kind: "message".into(),
                sender_node_id: "n1".into(),
                sender_name: "A".into(),
                task_id: None,
                body: "hello".into(),
                payload: json!({ "e2ee_status": "decrypted" }),
                mentions: vec![],
                artifact: None,
                created_at: Utc::now().to_rfc3339(),
            },
            GroupEventView {
                group_id: "g1".into(),
                seq: 3,
                kind: "message".into(),
                sender_node_id: "n2".into(),
                sender_name: "B".into(),
                task_id: None,
                body: "locked".into(),
                payload: json!({ "e2ee_status": "locked" }),
                mentions: vec![],
                artifact: None,
                created_at: Utc::now().to_rfc3339(),
            },
            GroupEventView {
                group_id: "g1".into(),
                seq: 4,
                kind: "message".into(),
                sender_node_id: "n1".into(),
                sender_name: "A".into(),
                task_id: None,
                body: "world".into(),
                payload: json!({}),
                mentions: vec![],
                artifact: None,
                created_at: Utc::now().to_rfc3339(),
            },
        ];
        store
            .upsert_events_cache("g1", Some(4), &evs, Some(4))
            .unwrap();
        let (page, has_more) = store.list_cached_events_page("g1", 0, None, 10).unwrap();
        assert!(!has_more);
        assert_eq!(page.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![2, 4]);

        store.clear_group_events_cache("g1").unwrap();
        let (after_clear, _) = store.list_cached_events_page("g1", 0, None, 10).unwrap();
        assert!(after_clear.is_empty());
        assert_eq!(store.get_sync_state("g1").unwrap().synced_seq, 0);
    }
}
