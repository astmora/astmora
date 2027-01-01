use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex},
};

use async_trait::async_trait;
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;

use astmora_core::{
    domain::{
        atomic_write_bytes, AgentConfig, AgentStore, ArchiveStore, ArchivedSessionSummary,
        HistoryRow, HotSession, SessionStore,
    },
    runtime::{RuntimeHook, TurnOutcome},
};

use super::store::MindStore;

pub const AGENT_SESSIONS_COLLECTION_ID: &str = "agent-sessions";
pub const AGENT_SESSIONS_COLLECTION_NAME: &str = "智能体会话";
const MAX_ROWS_PER_SESSION: usize = 1200;
const MAX_TURNS_RENDERED: usize = 80;
const MAX_SYNCED_SESSION_DOCS: usize = 300;
const MAX_SINGLE_MSG_CHARS: usize = 8000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncedSessionDoc {
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    pub session_kind: String,
    pub doc_id: String,
    pub title: String,
    pub source_path: String,
    pub vault_rel_path: String,
    pub unchanged: bool,
    pub turn_count: usize,
    pub message_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionSyncReport {
    pub ok: bool,
    pub collection_id: String,
    pub vault_dir: String,
    pub synced: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
    pub docs: Vec<SyncedSessionDoc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionSyncStatus {
    pub ok: bool,
    pub collection_id: String,
    pub collection_name: String,
    pub vault_dir: String,
    pub vault_rel_dir: String,
    pub archived_sessions: usize,
    pub synced_docs: usize,
}

type SessionSyncLockMap = Arc<StdMutex<HashMap<(String, String), Arc<AsyncMutex<()>>>>>;

#[derive(Clone)]
pub struct SessionSyncService {
    store: MindStore,
    agents: AgentStore,
    sessions: SessionStore,
    archive: ArchiveStore,
    vault_dir: PathBuf,
    locks: SessionSyncLockMap,
}

impl SessionSyncService {
    pub fn new(
        store: MindStore,
        agents: AgentStore,
        sessions: SessionStore,
        archive: ArchiveStore,
        data_dir: &Path,
    ) -> Self {
        let vault_dir = super::vault_layout::resolve_vault_root(data_dir)
            .join("_ai")
            .join("sessions");
        let _ = std::fs::create_dir_all(&vault_dir);
        let service = Self {
            store,
            agents,
            sessions,
            archive,
            vault_dir,
            locks: Arc::new(StdMutex::new(HashMap::new())),
        };
        let _ = service.ensure_collection();
        service
    }

    pub fn vault_dir(&self) -> &Path {
        &self.vault_dir
    }

    fn ensure_collection(&self) -> Result<(), String> {
        self.store
            .ensure_collection(
                AGENT_SESSIONS_COLLECTION_ID,
                AGENT_SESSIONS_COLLECTION_NAME,
                "自动沉淀的人机交互会话 Markdown 文档（轻量 FTS5 全文检索，不生成冗余稠密向量，自动滚动保留最近 300 篇）。",
                "user",
                &self.vault_dir.display().to_string(),
                false,
            )
            .map(|_| ())
    }

    fn session_lock(&self, agent_id: &str, session_id: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self.locks.lock().expect("session sync locks poisoned");
        map.entry((agent_id.to_owned(), session_id.to_owned()))
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    /// Evict idle per-session locks to prevent unbounded memory growth over months of uptime.
    pub fn sweep_idle_locks(&self) -> usize {
        let mut map = self.locks.lock().expect("session sync locks poisoned");
        let before = map.len();
        map.retain(|_, lock| Arc::strong_count(lock) > 1);
        before.saturating_sub(map.len())
    }

    pub fn status(&self) -> SessionSyncStatus {
        let archived = self
            .archive
            .list_archived_sessions(500)
            .unwrap_or_default()
            .into_iter()
            .filter(|s| !should_skip_session(&s.session_id, &s.session_kind))
            .count();
        let synced_docs = self
            .store
            .list_documents(Some(AGENT_SESSIONS_COLLECTION_ID), false)
            .map(|d| d.len())
            .unwrap_or(0);
        SessionSyncStatus {
            ok: true,
            collection_id: AGENT_SESSIONS_COLLECTION_ID.to_owned(),
            collection_name: AGENT_SESSIONS_COLLECTION_NAME.to_owned(),
            vault_dir: self.vault_dir.display().to_string(),
            vault_rel_dir: "_ai/sessions".to_owned(),
            archived_sessions: archived,
            synced_docs,
        }
    }

    /// Sync a single `(agent_id, session_id)` thread into `.data/session-vault/<agent>/<sid>.md`
    /// and upsert it into the `agent-sessions` Knowledge Base collection.
    pub async fn sync_session(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<Option<SyncedSessionDoc>, String> {
        let agent_id = agent_id.trim();
        let session_id = session_id.trim();
        if agent_id.is_empty() || session_id.is_empty() {
            return Ok(None);
        }
        if should_skip_session(session_id, "") {
            return Ok(None);
        }

        let lock = self.session_lock(agent_id, session_id);
        let _guard = lock.lock().await;

        self.ensure_collection()?;

        let rows = load_session_rows(&self.archive, agent_id, session_id, MAX_ROWS_PER_SESSION)?;
        if rows.is_empty() {
            return Ok(None);
        }

        let agent_cfg = self.agents.get(agent_id).ok();
        let hot_session = self.sessions.get(agent_id, session_id).await.ok();

        let session_kind = hot_session
            .as_ref()
            .map(|h| format_session_kind_slug(h.kind))
            .or_else(|| rows.last().map(|r| r.session_kind.clone()))
            .unwrap_or_else(|| "main".to_owned());

        if should_skip_session(session_id, &session_kind) {
            return Ok(None);
        }

        let turns = build_turns(&rows);
        let meaningful_turns = turns
            .iter()
            .filter(|t| !t.user_text.is_empty() || !t.assistant_parts.is_empty())
            .count();
        if meaningful_turns == 0 {
            return Ok(None);
        }

        let agent_name = agent_cfg
            .as_ref()
            .map(|a| a.name.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(agent_id)
            .to_owned();

        let safe_agent = sanitize_filename_part(agent_id);
        let safe_session = sanitize_filename_part(session_id);
        let rel_vault_file = format!("{safe_agent}/{safe_session}.md");
        let source_path = format!("sessions/{safe_agent}/{safe_session}.md");
        let abs_vault_file = self
            .vault_dir
            .join(&safe_agent)
            .join(format!("{safe_session}.md"));

        let title = build_session_title(
            &agent_name,
            session_id,
            &session_kind,
            hot_session.as_ref(),
            &turns,
        );

        let markdown = render_session_markdown(
            &title,
            agent_id,
            &agent_name,
            session_id,
            &session_kind,
            agent_cfg.as_ref(),
            hot_session.as_ref(),
            &rows,
            &turns,
            &rel_vault_file,
        );

        // Write readable Markdown mirror on disk atomically.
        if let Some(parent) = abs_vault_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let existing_disk = std::fs::read_to_string(&abs_vault_file).ok();
        if existing_disk.as_deref() != Some(markdown.as_str()) {
            atomic_write_bytes(&abs_vault_file, markdown.as_bytes()).map_err(|e| {
                format!("write session markdown '{}': {e}", abs_vault_file.display())
            })?;
        }

        let outcome = self
            .store
            .ingest_document(
                AGENT_SESSIONS_COLLECTION_ID,
                &title,
                &markdown,
                &source_path,
                "session",
                &[],
            )
            .await?;

        // Apply clean default tags if the document has no tags yet.
        if outcome.document.tags.is_empty() {
            let tags = vec![
                "智能体会话".to_owned(),
                format!("agent:{safe_agent}"),
                session_kind_label(session_id, &session_kind).to_owned(),
            ];
            let _ = self.store.update_document_meta(
                &outcome.document.id,
                None,
                None,
                Some(tags),
                None,
                None,
            );
        }

        let synced = SyncedSessionDoc {
            agent_id: agent_id.to_owned(),
            agent_name,
            session_id: session_id.to_owned(),
            session_kind,
            doc_id: outcome.document.id,
            title: outcome.document.title,
            source_path,
            vault_rel_path: format!("_ai/sessions/{rel_vault_file}"),
            unchanged: outcome.unchanged,
            turn_count: turns.len(),
            message_count: rows.len(),
        };

        // Best-effort refresh of INDEX.md and rolling retention cap.
        let _ = self.prune_excess_sessions(MAX_SYNCED_SESSION_DOCS);
        let _ = self.materialize_index_file();

        Ok(Some(synced))
    }

    /// Enforce rolling retention cap on `agent-sessions` so `library.db` and `_ai/sessions/`
    /// never grow unboundedly. Keeps the newest `max_keep` active session documents.
    pub fn prune_excess_sessions(&self, max_keep: usize) -> usize {
        let Ok(docs) = self.store.list_documents_filtered(
            Some(AGENT_SESSIONS_COLLECTION_ID),
            &[],
            false,
            5000,
        ) else {
            return 0;
        };
        if docs.len() <= max_keep {
            return 0;
        }
        let mut pruned = 0usize;
        for stale in docs.into_iter().skip(max_keep) {
            if self.store.delete_document(&stale.id).is_ok() {
                pruned += 1;
                if let Some(rel) = stale.source_path.strip_prefix("sessions/") {
                    let _ = std::fs::remove_file(self.vault_dir.join(rel));
                }
            }
        }
        pruned
    }

    /// Sync all eligible sessions from `ArchiveStore` into `.data/session-vault/` and the KB.
    /// By default (`include_unregistered = false`), only syncs sessions belonging to currently
    /// registered agents in `AgentStore` so ephemeral test agents don't clutter the KB.
    pub async fn sync_all_sessions(&self, include_unregistered: bool) -> SessionSyncReport {
        if let Err(e) = self.ensure_collection() {
            return SessionSyncReport {
                ok: false,
                collection_id: AGENT_SESSIONS_COLLECTION_ID.to_owned(),
                vault_dir: self.vault_dir.display().to_string(),
                synced: 0,
                unchanged: 0,
                skipped: 0,
                errors: vec![e],
                docs: Vec::new(),
            };
        }

        let registered_ids: HashSet<String> = self
            .agents
            .list()
            .unwrap_or_default()
            .into_iter()
            .map(|a| a.id)
            .collect();

        let summaries: Vec<ArchivedSessionSummary> = match self.archive.list_archived_sessions(500)
        {
            Ok(list) => list,
            Err(e) => {
                return SessionSyncReport {
                    ok: false,
                    collection_id: AGENT_SESSIONS_COLLECTION_ID.to_owned(),
                    vault_dir: self.vault_dir.display().to_string(),
                    synced: 0,
                    unchanged: 0,
                    skipped: 0,
                    errors: vec![format!("list archived sessions: {e}")],
                    docs: Vec::new(),
                };
            }
        };

        let mut synced = 0usize;
        let mut unchanged = 0usize;
        let mut skipped = 0usize;
        let mut errors = Vec::new();
        let mut docs = Vec::new();

        for item in summaries {
            if should_skip_session(&item.session_id, &item.session_kind) {
                skipped += 1;
                continue;
            }
            if !include_unregistered
                && !registered_ids.is_empty()
                && !registered_ids.contains(&item.agent_id)
            {
                skipped += 1;
                continue;
            }
            match self.sync_session(&item.agent_id, &item.session_id).await {
                Ok(Some(doc)) => {
                    if doc.unchanged {
                        unchanged += 1;
                    } else {
                        synced += 1;
                    }
                    docs.push(doc);
                }
                Ok(None) => skipped += 1,
                Err(e) => errors.push(format!("{}/{}: {e}", item.agent_id, item.session_id)),
            }
        }

        let _ = self.materialize_index_file();

        SessionSyncReport {
            ok: errors.is_empty(),
            collection_id: AGENT_SESSIONS_COLLECTION_ID.to_owned(),
            vault_dir: self.vault_dir.display().to_string(),
            synced,
            unchanged,
            skipped,
            errors,
            docs,
        }
    }

    fn materialize_index_file(&self) -> Result<(), String> {
        let docs = self
            .store
            .list_documents(Some(AGENT_SESSIONS_COLLECTION_ID), false)
            .unwrap_or_default();
        let mut md = String::new();
        md.push_str("# 智能体会话知识库索引\n\n");
        md.push_str(&format!(
            "- **更新时间**: {}\n",
            format_local_ts(&Utc::now())
        ));
        md.push_str(&format!("- **已归档会话文档**: {} 篇\n", docs.len()));
        md.push_str("- **说明**: 本目录由 Astmora 会话同步引擎自动维护，每个智能体的主会话、对话窗口与子任务均会实时生成 Markdown 并同步至资料库向量索引。\n\n");
        md.push_str("| 会话标题 | 镜像路径 | 更新时间 |\n");
        md.push_str("| :--- | :--- | :--- |\n");
        for doc in &docs {
            let rel = doc
                .source_path
                .strip_prefix("sessions/")
                .unwrap_or(&doc.source_path);
            let safe_title = doc.title.replace('|', "\\|");
            let updated = DateTime::parse_from_rfc3339(&doc.updated_at)
                .map(|dt| format_local_ts(&dt.with_timezone(&Utc)))
                .unwrap_or_else(|_| doc.updated_at.clone());
            md.push_str(&format!(
                "| [{safe_title}](./{rel}) | `{rel}` | {updated} |\n"
            ));
        }
        let index_path = self.vault_dir.join("INDEX.md");
        atomic_write_bytes(&index_path, md.as_bytes())
            .map_err(|e| format!("write session-vault INDEX.md: {e}"))?;
        Ok(())
    }

    pub fn runtime_hook(&self) -> Arc<dyn RuntimeHook> {
        Arc::new(SessionKnowledgeSyncHook {
            service: self.clone(),
        })
    }
}

/// Non-blocking `RuntimeHook` that automatically syncs every completed agent turn into
/// the Knowledge Base (`agent-sessions`) and `.data/session-vault/` Markdown mirror.
struct SessionKnowledgeSyncHook {
    service: SessionSyncService,
}

#[async_trait]
impl RuntimeHook for SessionKnowledgeSyncHook {
    fn id(&self) -> &str {
        "astmora-library-session-sync"
    }

    async fn on_turn_complete(&self, agent: &AgentConfig, outcome: &TurnOutcome) {
        if !std::env::var("ASTMORA_AUTO_SESSION_SYNC")
            .ok()
            .is_some_and(|v| v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"))
        {
            return;
        }
        if should_skip_session(&outcome.session_id, "") {
            return;
        }
        let service = self.service.clone();
        let agent_id = agent.id.clone();
        let session_id = outcome.session_id.clone();
        tokio::spawn(async move {
            if let Err(err) = service.sync_session(&agent_id, &session_id).await {
                tracing::warn!(
                    agent_id = %agent_id,
                    session_id = %session_id,
                    error = %err,
                    "auto-sync agent session markdown to knowledge base failed"
                );
            }
        });
    }
}

fn should_skip_session(session_id: &str, session_kind: &str) -> bool {
    let sid = session_id.trim();
    let sid_low = sid.to_ascii_lowercase();
    let kind = session_kind.trim().to_ascii_lowercase();
    sid.is_empty()
        || sid_low == "brain-ops"
        || sid_low.starts_with("brain-")
        || sid_low.starts_with("compact-")
        || sid_low.starts_with("surgery-")
        || sid_low.starts_with("bg-")
        || sid_low.starts_with("fork-")
        || sid_low.starts_with("dir_")
        || sid_low.starts_with("dir-")
        || sid_low.starts_with("patrol-")
        || sid_low.starts_with("heartbeat-")
        || sid_low.starts_with("cron-")
        || sid_low.starts_with("eval-")
        || sid_low.starts_with("subtask-")
        || matches!(
            kind.as_str(),
            "compact" | "fork" | "background" | "subtask" | "cron"
        )
}

fn sanitize_filename_part(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "session".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn format_session_kind_slug(kind: astmora_core::domain::SessionKind) -> String {
    match kind {
        astmora_core::domain::SessionKind::Main => "main".to_owned(),
        astmora_core::domain::SessionKind::Fork => "fork".to_owned(),
        astmora_core::domain::SessionKind::Compact => "compact".to_owned(),
        astmora_core::domain::SessionKind::Background => "background".to_owned(),
        astmora_core::domain::SessionKind::Review => "review".to_owned(),
    }
}

fn session_kind_label(session_id: &str, session_kind: &str) -> &'static str {
    if session_id == "guardian" {
        "守门"
    } else if session_id == "builder" {
        "实作"
    } else if session_id == "review"
        || session_id == "coach"
        || session_kind == "review"
        || session_kind == "coach"
    {
        "审校"
    } else if session_id == "main" {
        "主会话"
    } else if session_id.starts_with("chat-") {
        "对话窗口"
    } else if session_id.starts_with("fork-") || session_kind == "fork" {
        "子任务"
    } else if session_id.starts_with("bg-") || session_kind == "background" {
        "后台任务"
    } else {
        "会话"
    }
}

fn load_session_rows(
    archive: &ArchiveStore,
    agent_id: &str,
    session_id: &str,
    max_rows: usize,
) -> Result<Vec<HistoryRow>, String> {
    let mut chunks: Vec<Vec<HistoryRow>> = Vec::new();
    let mut remaining = max_rows;
    let mut before_seq: Option<i64> = None;

    while remaining > 0 {
        let batch_limit = remaining.min(500);
        let batch = archive
            .list_session_history(agent_id, Some(session_id), batch_limit, before_seq)
            .map_err(|e| format!("read chat_history {agent_id}/{session_id}: {e}"))?;
        if batch.is_empty() {
            break;
        }
        let fetched = batch.len();
        before_seq = batch.first().map(|r| r.seq);
        chunks.push(batch);
        remaining = remaining.saturating_sub(fetched);
        if fetched < batch_limit {
            break;
        }
    }

    chunks.reverse();
    let mut out = Vec::new();
    for mut chunk in chunks {
        out.append(&mut chunk);
    }
    Ok(out)
}

#[derive(Default)]
struct TurnBlock {
    started_at: Option<DateTime<Utc>>,
    user_text: String,
    tool_traces: Vec<String>,
    assistant_parts: Vec<String>,
}

fn strip_internal_xml_blocks(raw: &str) -> String {
    astmora_core::memory::strip_injected_memory_blocks(raw)
        .trim()
        .to_owned()
}

fn summarize_tool_row(row: &HistoryRow) -> String {
    let name = row.tool_name.as_deref().unwrap_or("tool");
    let path_note = row
        .tool_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| {
            let short = Path::new(p)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(p);
            format!(" `{short}`")
        })
        .unwrap_or_default();

    let raw = row.content.trim();
    if raw.is_empty() {
        return format!("`{name}`{path_note}");
    }

    let bytes = raw.len();
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) {
        if let Some(err) = val.get("error").and_then(|v| v.as_str()) {
            return format!(
                "`{name}`{path_note} — 失败: {}",
                truncate_single_line(err, 120)
            );
        }
        if let Some(code) = val.get("exit_code").and_then(|v| v.as_i64()) {
            let out_preview = val
                .get("stdout")
                .or_else(|| val.get("output"))
                .and_then(|v| v.as_str())
                .map(|s| truncate_single_line(s, 90))
                .filter(|s| !s.is_empty());
            return match out_preview {
                Some(p) => format!("`{name}`{path_note} — exit {code} (`{p}`)"),
                None => format!("`{name}`{path_note} — exit {code}"),
            };
        }
        if let Some(ok) = val.get("ok").and_then(|v| v.as_bool()) {
            if let Some(lines) = val.get("match_lines").and_then(|v| v.as_u64()) {
                return format!("`{name}`{path_note} — 命中 {lines} 行");
            }
            return format!(
                "`{name}`{path_note} — {} ({})",
                if ok { "完成" } else { "异常" },
                format_bytes_compact(bytes)
            );
        }
        if val.get("content").is_some() && bytes > 400 {
            return format!(
                "`{name}`{path_note} — 已读取 ({})",
                format_bytes_compact(bytes)
            );
        }
    }

    if bytes > 220 {
        format!(
            "`{name}`{path_note} — 输出 {} ({})",
            format_bytes_compact(bytes),
            truncate_single_line(raw, 80)
        )
    } else {
        format!("`{name}`{path_note} — {}", truncate_single_line(raw, 120))
    }
}

fn build_turns(rows: &[HistoryRow]) -> Vec<TurnBlock> {
    let mut turns: Vec<TurnBlock> = Vec::new();
    for row in rows {
        match row.role.as_str() {
            "user" => {
                let clean = strip_internal_xml_blocks(&row.content);
                if clean.is_empty() {
                    continue;
                }
                turns.push(TurnBlock {
                    started_at: Some(row.created_at),
                    user_text: truncate_multiline(&clean, MAX_SINGLE_MSG_CHARS),
                    tool_traces: Vec::new(),
                    assistant_parts: Vec::new(),
                });
            }
            "assistant" => {
                if turns.is_empty() {
                    turns.push(TurnBlock {
                        started_at: Some(row.created_at),
                        ..Default::default()
                    });
                }
                let cur = turns.last_mut().expect("turn exists");
                if cur.started_at.is_none() {
                    cur.started_at = Some(row.created_at);
                }
                let clean = row.content.trim();
                if !clean.is_empty() {
                    cur.assistant_parts
                        .push(truncate_multiline(clean, MAX_SINGLE_MSG_CHARS));
                }
            }
            "tool" => {
                if turns.is_empty() {
                    turns.push(TurnBlock {
                        started_at: Some(row.created_at),
                        ..Default::default()
                    });
                }
                let cur = turns.last_mut().expect("turn exists");
                if cur.tool_traces.len() < 16 {
                    cur.tool_traces.push(summarize_tool_row(row));
                }
            }
            _ => {}
        }
    }
    turns
}

fn build_session_title(
    agent_name: &str,
    session_id: &str,
    session_kind: &str,
    hot_session: Option<&HotSession>,
    turns: &[TurnBlock],
) -> String {
    let kind_label = session_kind_label(session_id, session_kind);
    if session_id == "main" {
        return format!("{agent_name} · {kind_label} (main)");
    }
    let topic = hot_session
        .and_then(|h| h.goal.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            turns
                .iter()
                .map(|t| t.user_text.trim())
                .find(|s| !s.is_empty())
        })
        .map(|s| truncate_single_line(s, 36));
    match topic {
        Some(t) if !t.is_empty() => format!("{agent_name} · {t} ({session_id})"),
        _ => format!("{agent_name} · {kind_label} ({session_id})"),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_session_markdown(
    title: &str,
    agent_id: &str,
    agent_name: &str,
    session_id: &str,
    session_kind: &str,
    agent_cfg: Option<&AgentConfig>,
    hot_session: Option<&HotSession>,
    rows: &[HistoryRow],
    turns: &[TurnBlock],
    rel_vault_file: &str,
) -> String {
    let mut md = String::with_capacity(4096);
    md.push_str(&format!("# {title}\n\n"));

    let engine_spec = hot_session
        .map(|h| {
            let default_eng = agent_cfg.map(|a| a.engine.clone()).unwrap_or_default();
            h.effective_engine(&default_eng).as_spec()
        })
        .or_else(|| agent_cfg.map(|a| a.engine.as_spec()))
        .unwrap_or_else(|| "api".to_owned());

    let first_ts = rows.first().map(|r| format_local_ts(&r.created_at));
    let last_ts = rows.last().map(|r| format_local_ts(&r.created_at));

    md.push_str(&format!("- **智能体**: {agent_name} (`{agent_id}`)\n"));
    md.push_str(&format!(
        "- **会话**: `{session_id}`（{}）\n",
        session_kind_label(session_id, session_kind)
    ));
    md.push_str(&format!("- **执行引擎**: `{engine_spec}`\n"));
    if let Some(goal) = hot_session
        .and_then(|h| h.goal.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        md.push_str(&format!(
            "- **任务目标**: {}\n",
            truncate_single_line(goal, 180)
        ));
    }
    if let Some(cwd) = hot_session
        .and_then(|h| h.cwd.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        md.push_str(&format!("- **工作目录**: `{cwd}`\n"));
    }
    md.push_str(&format!(
        "- **规模**: {} 轮对话 · {} 条历史记录\n",
        turns.len(),
        rows.len()
    ));
    if let (Some(f), Some(l)) = (first_ts, last_ts) {
        md.push_str(&format!("- **时间范围**: {f} ~ {l}\n"));
    }
    md.push_str(&format!(
        "- **本地镜像**: `_ai/sessions/{rel_vault_file}`\n\n"
    ));

    if let Some(summary) = hot_session
        .and_then(|h| h.summary.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        md.push_str("## 会话摘要\n\n");
        md.push_str(&truncate_multiline(summary, 6000));
        md.push_str("\n\n");
    }

    let total_turns = turns.len();
    let skip_turns = total_turns.saturating_sub(MAX_TURNS_RENDERED);
    if skip_turns > 0 {
        md.push_str(&format!(
            "> 提示：更早的 {skip_turns} 轮对话已归档在数据库，本知识库文档展示最近 {MAX_TURNS_RENDERED} 轮完整记录。\n\n"
        ));
    }

    for (offset, turn) in turns.iter().skip(skip_turns).enumerate() {
        let turn_no = skip_turns + offset + 1;
        let ts_label = turn
            .started_at
            .as_ref()
            .map(format_local_ts)
            .unwrap_or_default();
        if ts_label.is_empty() {
            md.push_str(&format!("## Turn {turn_no}\n\n"));
        } else {
            md.push_str(&format!("## Turn {turn_no} · {ts_label}\n\n"));
        }

        if !turn.user_text.is_empty() {
            md.push_str("### 用户\n\n");
            md.push_str(&turn.user_text);
            md.push_str("\n\n");
        }

        if !turn.tool_traces.is_empty() {
            md.push_str("### 执行轨迹\n\n");
            for trace in &turn.tool_traces {
                md.push_str(&format!("- {trace}\n"));
            }
            md.push('\n');
        }

        if !turn.assistant_parts.is_empty() {
            md.push_str("### 智能体\n\n");
            md.push_str(&turn.assistant_parts.join("\n\n"));
            md.push_str("\n\n");
        }
    }

    md
}

fn format_local_ts(dt: &DateTime<Utc>) -> String {
    dt.with_timezone(&Local)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

fn truncate_single_line(raw: &str, max_chars: usize) -> String {
    let single: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut iter = single.chars();
    let head: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn truncate_multiline(raw: &str, max_chars: usize) -> String {
    let mut iter = raw.chars();
    let head: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{head}\n\n…（内容过长已截断）")
    } else {
        head
    }
}

fn format_bytes_compact(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::should_skip_session;

    #[test]
    fn should_skip_session_filters_background_noise_and_keeps_user_sessions() {
        assert!(should_skip_session("brain-ops", "main"));
        assert!(should_skip_session("bg-123456", "main"));
        assert!(should_skip_session("fork-abcdef", "fork"));
        assert!(should_skip_session("dir_5cb5b1f8df29", "main"));
        assert!(should_skip_session("patrol-hourly", "main"));
        assert!(should_skip_session("heartbeat-01", "main"));
        assert!(should_skip_session("cron-daily", "cron"));
        assert!(should_skip_session("compact-1", "compact"));

        assert!(!should_skip_session("main", "main"));
        assert!(!should_skip_session("group-lgrp_abc", "main"));
        assert!(!should_skip_session("win-chat-1", "main"));
    }
}
