use std::path::{Path, PathBuf};

use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use astmora_core::domain::SharedSqlite;

pub const MAX_ROLE_LESSONS: usize = 5;
pub const MAX_LESSON_CHARS: usize = 240;

pub const LESSONS_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS triad_role_lessons (
    id          TEXT PRIMARY KEY,
    agent_id    TEXT NOT NULL,
    role        TEXT NOT NULL,
    ordinal     INTEGER NOT NULL DEFAULT 1,
    text        TEXT NOT NULL,
    reason      TEXT NOT NULL DEFAULT '',
    source_run  TEXT NOT NULL DEFAULT '',
    updated_at  TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_triad_role_lessons_agent_role
    ON triad_role_lessons (agent_id, role, ordinal ASC);

CREATE TABLE IF NOT EXISTS triad_lesson_snapshots (
    id            TEXT PRIMARY KEY,
    agent_id      TEXT NOT NULL,
    role          TEXT NOT NULL,
    reason        TEXT NOT NULL DEFAULT '',
    lessons_json  TEXT NOT NULL DEFAULT '[]',
    created_at    TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_triad_lesson_snapshots_agent_role
    ON triad_lesson_snapshots (agent_id, role, created_at DESC);
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriadRole {
    Reviewer,
    Guardian,
    Builder,
}

impl TriadRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reviewer => "reviewer",
            Self::Guardian => "guardian",
            Self::Builder => "builder",
        }
    }

    pub fn display_zh(self) -> &'static str {
        match self {
            Self::Reviewer => "审校",
            Self::Guardian => "守门",
            Self::Builder => "实作",
        }
    }

    pub fn agent_id(self) -> &'static str {
        match self {
            Self::Reviewer => astmora_core::domain::AUDIT_OFFICER_ID,
            Self::Guardian => astmora_core::domain::GATE_OFFICER_ID,
            Self::Builder => astmora_core::domain::BUILD_OFFICER_ID,
        }
    }

    pub fn session_id(self) -> &'static str {
        match self {
            Self::Reviewer => astmora_core::domain::REVIEW_SESSION_ID,
            Self::Guardian => astmora_core::domain::GUARDIAN_SESSION_ID,
            Self::Builder => astmora_core::domain::BUILDER_SESSION_ID,
        }
    }

    pub fn from_agent_and_session(agent_id: &str, session_id: &str) -> Option<Self> {
        if let Some(canon) = astmora_core::domain::canonical_governance_agent_id(agent_id) {
            return match canon {
                astmora_core::domain::AUDIT_OFFICER_ID => Some(Self::Reviewer),
                astmora_core::domain::GATE_OFFICER_ID => Some(Self::Guardian),
                astmora_core::domain::BUILD_OFFICER_ID => Some(Self::Builder),
                _ => None,
            };
        }
        Self::from_session_id(session_id)
    }

    pub fn from_session_id(session_id: &str) -> Option<Self> {
        match session_id {
            astmora_core::domain::REVIEW_SESSION_ID | astmora_core::domain::COACH_SESSION_ID => {
                Some(Self::Reviewer)
            }
            astmora_core::domain::GUARDIAN_SESSION_ID => Some(Self::Guardian),
            astmora_core::domain::BUILDER_SESSION_ID => Some(Self::Builder),
            _ => None,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "reviewer" | "review" | "a" => Some(Self::Reviewer),
            "guardian" | "guard" | "b" => Some(Self::Guardian),
            "builder" | "build" | "c" => Some(Self::Builder),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleLesson {
    pub id: String,
    pub agent_id: String,
    pub role: String,
    pub ordinal: i64,
    pub text: String,
    pub reason: String,
    pub source_run: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LessonSnapshot {
    pub id: String,
    pub agent_id: String,
    pub role: String,
    pub reason: String,
    pub lessons: Vec<RoleLesson>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LessonMutationResult {
    pub op: String,
    pub role: String,
    pub snapshot_id: String,
    pub active_count: usize,
    pub max_cap: usize,
    pub lessons: Vec<RoleLesson>,
    pub markdown_path: String,
}

#[derive(Clone)]
pub struct RoleLessonStore {
    db: SharedSqlite,
    exp_dir: PathBuf,
}

impl RoleLessonStore {
    pub fn open(db: SharedSqlite, exp_dir: PathBuf) -> Result<Self, String> {
        {
            let conn = db.lock().expect("triad lessons sqlite mutex poisoned");
            conn.execute_batch(LESSONS_SCHEMA_SQL)
                .map_err(|e| format!("init triad role lessons schema: {e}"))?;
        }
        Ok(Self { db, exp_dir })
    }

    pub fn markdown_path(&self, agent_id: &str, role: TriadRole) -> PathBuf {
        let safe_agent = sanitize_path_component(agent_id);
        self.exp_dir
            .join("triad")
            .join(safe_agent)
            .join(format!("{}.md", role.as_str()))
    }

    pub fn list(&self, agent_id: &str, role: TriadRole) -> Result<Vec<RoleLesson>, String> {
        let conn = self.db.lock().expect("triad lessons sqlite mutex poisoned");
        list_with_conn(&conn, agent_id, role.as_str())
    }

    pub fn list_all_roles(&self, agent_id: &str) -> Result<serde_json::Value, String> {
        let reviewer = self.list(agent_id, TriadRole::Reviewer)?;
        let guardian = self.list(agent_id, TriadRole::Guardian)?;
        let builder = self.list(agent_id, TriadRole::Builder)?;
        Ok(serde_json::json!({
            "reviewer": reviewer,
            "guardian": guardian,
            "builder": builder,
            "max_per_role": MAX_ROLE_LESSONS,
        }))
    }

    pub fn list_snapshots(
        &self,
        agent_id: &str,
        role: TriadRole,
        limit: usize,
    ) -> Result<Vec<LessonSnapshot>, String> {
        let conn = self.db.lock().expect("triad lessons sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, agent_id, role, reason, lessons_json, created_at
                 FROM triad_lesson_snapshots
                 WHERE agent_id = ?1 AND role = ?2
                 ORDER BY created_at DESC LIMIT ?3",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![agent_id, role.as_str(), limit as i64], |r| {
                let raw: String = r.get(4)?;
                let lessons: Vec<RoleLesson> = serde_json::from_str(&raw).unwrap_or_default();
                Ok(LessonSnapshot {
                    id: r.get(0)?,
                    agent_id: r.get(1)?,
                    role: r.get(2)?,
                    reason: r.get(3)?,
                    lessons,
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

    /// Render a compact `<role-lessons>` block injected directly into the role's step prompt.
    pub fn render_prompt_block(&self, agent_id: &str, role: TriadRole) -> String {
        let lessons = self.list(agent_id, role).unwrap_or_default();
        if lessons.is_empty() {
            return format!(
                "<role-lessons role=\"{}\" count=\"0/{}\">\n(尚无历史自省经验；当你被上游追责或自我校准时，请用 `update_role_lesson` 沉淀精炼规则。)\n</role-lessons>",
                role.as_str(),
                MAX_ROLE_LESSONS
            );
        }
        let mut lines = Vec::with_capacity(lessons.len() + 2);
        lines.push(format!(
            "<role-lessons role=\"{}\" count=\"{}/{}\">",
            role.as_str(),
            lessons.len(),
            MAX_ROLE_LESSONS
        ));
        for l in &lessons {
            lines.push(format!("- [{}] {}", l.id, l.text));
        }
        lines.push("</role-lessons>".to_owned());
        lines.join("\n")
    }

    /// Mutate a role's lessons with hard anti-bloat cap (`<= 5` rules).
    ///
    /// Supported `op`:
    /// - `add`: inserts a new rule ONLY if active rules < 5; rejects with actionable hint when full.
    /// - `replace`: replaces an existing `rule_id` in place.
    /// - `merge`: replaces `rule_id` with merged text and deletes `merge_with_id` (if given), freeing a slot.
    /// - `delete`: removes `rule_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn mutate(
        &self,
        agent_id: &str,
        role: TriadRole,
        op: &str,
        rule_id: Option<&str>,
        merge_with_id: Option<&str>,
        text: Option<&str>,
        reason: &str,
        source_run: &str,
    ) -> Result<LessonMutationResult, String> {
        let op_norm = op.trim().to_ascii_lowercase();
        let clean_text = text.map(normalize_lesson_text).unwrap_or_default();
        let clean_reason = reason.trim().chars().take(240).collect::<String>();
        let now = Utc::now().to_rfc3339();
        let snapshot_id = format!("lsnap_{}", &Uuid::new_v4().simple().to_string()[..10]);

        let updated_lessons = {
            let conn = self.db.lock().expect("triad lessons sqlite mutex poisoned");
            let current = list_with_conn(&conn, agent_id, role.as_str())?;

            // Validate before snapshot/mutation.
            match op_norm.as_str() {
                "add" => {
                    if clean_text.is_empty() {
                        return Err("update_role_lesson(add) requires non-empty `text`".to_owned());
                    }
                    if current.len() >= MAX_ROLE_LESSONS {
                        let existing_ids: Vec<&str> =
                            current.iter().map(|l| l.id.as_str()).collect();
                        return Err(format!(
                            "role lesson cap reached ({}/{} for {}): adding a 6th rule is forbidden to prevent prompt bloat. Use op='replace' or op='merge' against an existing rule_id ({:?}) instead.",
                            current.len(),
                            MAX_ROLE_LESSONS,
                            role.as_str(),
                            existing_ids
                        ));
                    }
                }
                "replace" => {
                    let target = rule_id
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            "update_role_lesson(replace) requires `rule_id`".to_owned()
                        })?;
                    if clean_text.is_empty() {
                        return Err(
                            "update_role_lesson(replace) requires non-empty `text`".to_owned()
                        );
                    }
                    if !current.iter().any(|l| l.id == target) {
                        return Err(format!(
                            "rule_id '{target}' not found for role '{}'",
                            role.as_str()
                        ));
                    }
                }
                "merge" => {
                    let target = rule_id
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| "update_role_lesson(merge) requires `rule_id`".to_owned())?;
                    if clean_text.is_empty() {
                        return Err(
                            "update_role_lesson(merge) requires non-empty `text`".to_owned()
                        );
                    }
                    if !current.iter().any(|l| l.id == target) {
                        return Err(format!(
                            "rule_id '{target}' not found for role '{}'",
                            role.as_str()
                        ));
                    }
                    if let Some(other) = merge_with_id.map(str::trim).filter(|s| !s.is_empty()) {
                        if other == target {
                            return Err("merge_with_id must differ from rule_id".to_owned());
                        }
                        if !current.iter().any(|l| l.id == other) {
                            return Err(format!(
                                "merge_with_id '{other}' not found for role '{}'",
                                role.as_str()
                            ));
                        }
                    }
                }
                "delete" => {
                    let target = rule_id
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            "update_role_lesson(delete) requires `rule_id`".to_owned()
                        })?;
                    if !current.iter().any(|l| l.id == target) {
                        return Err(format!(
                            "rule_id '{target}' not found for role '{}'",
                            role.as_str()
                        ));
                    }
                }
                other => {
                    return Err(format!(
                        "unsupported op '{other}' (expected add | replace | merge | delete)"
                    ));
                }
            }

            // Save pre-mutation rollback snapshot.
            let snap_json = serde_json::to_string(&current).unwrap_or_else(|_| "[]".to_owned());
            conn.execute(
                "INSERT INTO triad_lesson_snapshots (id, agent_id, role, reason, lessons_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    snapshot_id,
                    agent_id,
                    role.as_str(),
                    clean_reason,
                    snap_json,
                    now
                ],
            )
            .map_err(|e| format!("save lesson snapshot: {e}"))?;

            // Apply mutation.
            match op_norm.as_str() {
                "add" => {
                    let new_id = format!(
                        "r_{}_{}",
                        &role.as_str()[..3],
                        &Uuid::new_v4().simple().to_string()[..6]
                    );
                    let next_ord = current.iter().map(|l| l.ordinal).max().unwrap_or(0) + 1;
                    conn.execute(
                        "INSERT INTO triad_role_lessons (id, agent_id, role, ordinal, text, reason, source_run, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            new_id,
                            agent_id,
                            role.as_str(),
                            next_ord,
                            clean_text,
                            clean_reason,
                            source_run,
                            now
                        ],
                    )
                    .map_err(|e| e.to_string())?;
                }
                "replace" => {
                    let target = rule_id.unwrap().trim();
                    conn.execute(
                        "UPDATE triad_role_lessons
                         SET text = ?1, reason = ?2, source_run = ?3, updated_at = ?4
                         WHERE id = ?5 AND agent_id = ?6 AND role = ?7",
                        params![
                            clean_text,
                            clean_reason,
                            source_run,
                            now,
                            target,
                            agent_id,
                            role.as_str()
                        ],
                    )
                    .map_err(|e| e.to_string())?;
                }
                "merge" => {
                    let target = rule_id.unwrap().trim();
                    conn.execute(
                        "UPDATE triad_role_lessons
                         SET text = ?1, reason = ?2, source_run = ?3, updated_at = ?4
                         WHERE id = ?5 AND agent_id = ?6 AND role = ?7",
                        params![
                            clean_text,
                            clean_reason,
                            source_run,
                            now,
                            target,
                            agent_id,
                            role.as_str()
                        ],
                    )
                    .map_err(|e| e.to_string())?;
                    if let Some(other) = merge_with_id.map(str::trim).filter(|s| !s.is_empty()) {
                        conn.execute(
                            "DELETE FROM triad_role_lessons
                             WHERE id = ?1 AND agent_id = ?2 AND role = ?3",
                            params![other, agent_id, role.as_str()],
                        )
                        .map_err(|e| e.to_string())?;
                    }
                }
                "delete" => {
                    let target = rule_id.unwrap().trim();
                    conn.execute(
                        "DELETE FROM triad_role_lessons
                         WHERE id = ?1 AND agent_id = ?2 AND role = ?3",
                        params![target, agent_id, role.as_str()],
                    )
                    .map_err(|e| e.to_string())?;
                }
                _ => unreachable!(),
            }

            // Re-compact ordinals 1..=N and trim snapshot history to last 20 per role.
            let mut refreshed = list_with_conn(&conn, agent_id, role.as_str())?;
            for (idx, lesson) in refreshed.iter_mut().enumerate() {
                let ord = (idx + 1) as i64;
                if lesson.ordinal != ord {
                    lesson.ordinal = ord;
                    let _ = conn.execute(
                        "UPDATE triad_role_lessons SET ordinal = ?1 WHERE id = ?2",
                        params![ord, lesson.id],
                    );
                }
            }
            let _ = conn.execute(
                "DELETE FROM triad_lesson_snapshots
                 WHERE agent_id = ?1 AND role = ?2
                   AND id NOT IN (
                     SELECT id FROM triad_lesson_snapshots
                     WHERE agent_id = ?1 AND role = ?2
                     ORDER BY created_at DESC LIMIT 20
                   )",
                params![agent_id, role.as_str()],
            );
            refreshed
        };

        let md_path = self.markdown_path(agent_id, role);
        write_role_markdown(&md_path, agent_id, role, &updated_lessons)?;

        Ok(LessonMutationResult {
            op: op_norm,
            role: role.as_str().to_owned(),
            snapshot_id,
            active_count: updated_lessons.len(),
            max_cap: MAX_ROLE_LESSONS,
            lessons: updated_lessons,
            markdown_path: md_path.display().to_string(),
        })
    }

    /// Roll back a role's lessons to the latest snapshot (or a specific `snapshot_id`).
    pub fn rollback(
        &self,
        agent_id: &str,
        role: TriadRole,
        snapshot_id: Option<&str>,
    ) -> Result<Vec<RoleLesson>, String> {
        let restored = {
            let conn = self.db.lock().expect("triad lessons sqlite mutex poisoned");
            let row: Option<(String, String)> =
                if let Some(sid) = snapshot_id.map(str::trim).filter(|s| !s.is_empty()) {
                    conn.query_row(
                        "SELECT id, lessons_json FROM triad_lesson_snapshots
                     WHERE id = ?1 AND agent_id = ?2 AND role = ?3",
                        params![sid, agent_id, role.as_str()],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?
                } else {
                    conn.query_row(
                        "SELECT id, lessons_json FROM triad_lesson_snapshots
                     WHERE agent_id = ?1 AND role = ?2
                     ORDER BY created_at DESC LIMIT 1",
                        params![agent_id, role.as_str()],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?
                };

            let (chosen_id, raw_json) = row.ok_or_else(|| {
                format!(
                    "no lesson snapshot available to roll back for {}/{}",
                    agent_id,
                    role.as_str()
                )
            })?;
            let lessons: Vec<RoleLesson> =
                serde_json::from_str(&raw_json).map_err(|e| format!("corrupt snapshot: {e}"))?;

            conn.execute(
                "DELETE FROM triad_role_lessons WHERE agent_id = ?1 AND role = ?2",
                params![agent_id, role.as_str()],
            )
            .map_err(|e| e.to_string())?;
            for (idx, l) in lessons.iter().enumerate() {
                conn.execute(
                    "INSERT INTO triad_role_lessons (id, agent_id, role, ordinal, text, reason, source_run, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        l.id,
                        agent_id,
                        role.as_str(),
                        (idx + 1) as i64,
                        l.text,
                        l.reason,
                        l.source_run,
                        l.updated_at
                    ],
                )
                .map_err(|e| e.to_string())?;
            }
            // Consume the rolled-back snapshot so repeated rollback walks backwards cleanly.
            let _ = conn.execute(
                "DELETE FROM triad_lesson_snapshots WHERE id = ?1",
                params![chosen_id],
            );
            list_with_conn(&conn, agent_id, role.as_str())?
        };

        let md_path = self.markdown_path(agent_id, role);
        write_role_markdown(&md_path, agent_id, role, &restored)?;
        Ok(restored)
    }
}

fn list_with_conn(
    conn: &rusqlite::Connection,
    agent_id: &str,
    role: &str,
) -> Result<Vec<RoleLesson>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id, agent_id, role, ordinal, text, reason, source_run, updated_at
             FROM triad_role_lessons
             WHERE agent_id = ?1 AND role = ?2
             ORDER BY ordinal ASC, updated_at ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![agent_id, role], |r| {
            Ok(RoleLesson {
                id: r.get(0)?,
                agent_id: r.get(1)?,
                role: r.get(2)?,
                ordinal: r.get(3)?,
                text: r.get(4)?,
                reason: r.get(5)?,
                source_run: r.get(6)?,
                updated_at: r.get(7)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

fn normalize_lesson_text(raw: &str) -> String {
    let collapsed = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    collapsed.chars().take(MAX_LESSON_CHARS).collect()
}

fn sanitize_path_component(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "default".to_owned()
    } else {
        cleaned
    }
}

fn write_role_markdown(
    path: &Path,
    agent_id: &str,
    role: TriadRole,
    lessons: &[RoleLesson],
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create triad lesson dir: {e}"))?;
    }
    let mut out = String::new();
    out.push_str(&format!(
        "---\nagent_id: {agent_id}\nrole: {}\ncap: {MAX_ROLE_LESSONS}\nupdated_at: {}\n---\n\n",
        role.as_str(),
        Utc::now().to_rfc3339()
    ));
    out.push_str(&format!(
        "# {}（{}）角色自省经验（上限 {MAX_ROLE_LESSONS} 条）\n\n",
        role.display_zh(),
        role.as_str()
    ));
    if lessons.is_empty() {
        out.push_str("_暂无沉淀规则。_\n");
    } else {
        for l in lessons {
            out.push_str(&format!("- **[{}]** {}\n", l.id, l.text));
            if !l.reason.is_empty() {
                out.push_str(&format!("  - 校准来源：{}\n", l.reason));
            }
        }
    }
    let tmp = path.with_extension("md.tmp");
    std::fs::write(&tmp, out).map_err(|e| format!("write role lesson tmp: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("rename role lesson md: {e}"))?;
    Ok(())
}
