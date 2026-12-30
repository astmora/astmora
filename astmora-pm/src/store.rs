use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
};

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const ITEM_KINDS: &[&str] = &["task", "bug", "story", "epic"];
pub const ITEM_STATUSES: &[&str] = &[
    "backlog",
    "todo",
    "in_progress",
    "in_review",
    "done",
    "cancelled",
];
pub const ITEM_PRIORITIES: &[&str] = &["p0", "p1", "p2", "p3"];
pub const MILESTONE_STATUSES: &[&str] = &["open", "closed"];
pub const TEST_CASE_STATUSES: &[&str] = &["draft", "passed", "failed", "blocked"];
pub const MEMBER_ROLES: &[&str] = &["admin", "member", "viewer"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PmMember {
    pub id: String,
    pub handle: String,
    pub display_name: String,
    #[serde(default)]
    pub avatar_url: String,
    pub role: String,
    pub relation: String,
    #[serde(default)]
    pub last_device: String,
    pub first_seen_at: String,
    pub last_seen_at: String,
}

#[derive(Debug, Clone)]
pub struct SsoMemberUpsert {
    pub id: String,
    pub handle: String,
    pub display_name: String,
    pub avatar_url: String,
    pub default_role: String,
    pub relation: String,
    pub device_name: String,
}

#[derive(Debug)]
pub enum PmError {
    InvalidInput(String),
    NotFound(String),
    Conflict(String),
    Db(rusqlite::Error),
    Io(std::io::Error),
}

impl std::fmt::Display for PmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::Conflict(msg) => write!(f, "conflict: {msg}"),
            Self::Db(err) => write!(f, "database error: {err}"),
            Self::Io(err) => write!(f, "io error: {err}"),
        }
    }
}

impl std::error::Error for PmError {}

impl From<rusqlite::Error> for PmError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Db(value)
    }
}

impl From<std::io::Error> for PmError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub key: String,
    pub name: String,
    pub description: String,
    pub lead: String,
    pub status: String,
    pub next_seq: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Milestone {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub description: String,
    pub due_date: Option<String>,
    pub status: String,
    pub total_items: i64,
    pub done_items: i64,
    pub progress_pct: u8,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkItem {
    pub id: String,
    pub project_id: String,
    pub milestone_id: Option<String>,
    pub seq_key: String,
    pub kind: String,
    pub title: String,
    pub description: String,
    pub status: String,
    pub priority: String,
    pub assignee: String,
    pub reporter: String,
    pub labels: Vec<String>,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub estimate_hours: Option<f64>,
    pub position: i64,
    pub linked_job_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestCase {
    pub id: String,
    pub project_id: String,
    pub item_id: Option<String>,
    pub case_key: String,
    pub title: String,
    pub steps: String,
    pub expected: String,
    pub status: String,
    pub last_run_by: String,
    pub last_run_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    pub item_id: String,
    pub author: String,
    pub body: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Activity {
    pub id: String,
    pub project_id: String,
    pub item_id: Option<String>,
    pub actor: String,
    pub action: String,
    pub detail: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemDetail {
    pub item: WorkItem,
    pub comments: Vec<Comment>,
    pub test_cases: Vec<TestCase>,
    pub activities: Vec<Activity>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectSummary {
    pub project: Project,
    pub total_items: i64,
    pub overdue_items: i64,
    pub by_status: BTreeMap<String, i64>,
    pub by_priority: BTreeMap<String, i64>,
    pub by_kind: BTreeMap<String, i64>,
    pub by_assignee: BTreeMap<String, i64>,
    pub test_cases_by_status: BTreeMap<String, i64>,
    pub milestones: Vec<Milestone>,
    pub recent_activities: Vec<Activity>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateProjectInput {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub lead: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateProjectInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub lead: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateMilestoneInput {
    pub project_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub due_date: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateMilestoneInput {
    pub title: Option<String>,
    pub description: Option<String>,
    pub due_date: Option<Option<String>>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ListItemsFilter {
    pub project_id: Option<String>,
    pub status: Option<String>,
    pub priority: Option<String>,
    pub kind: Option<String>,
    pub milestone_id: Option<String>,
    pub assignee: Option<String>,
    pub search: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateItemInput {
    pub project_id: String,
    pub milestone_id: Option<String>,
    pub kind: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub status: Option<String>,
    pub priority: Option<String>,
    #[serde(default)]
    pub assignee: String,
    #[serde(default)]
    pub reporter: String,
    #[serde(default)]
    pub labels: Vec<String>,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub estimate_hours: Option<f64>,
    pub position: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateItemInput {
    pub milestone_id: Option<Option<String>>,
    pub kind: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    pub reporter: Option<String>,
    pub labels: Option<Vec<String>>,
    pub start_date: Option<Option<String>>,
    pub due_date: Option<Option<String>>,
    pub estimate_hours: Option<Option<f64>>,
    pub position: Option<i64>,
    pub linked_job_id: Option<Option<String>>,
    #[serde(default)]
    pub actor: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpsertTestCaseInput {
    pub id: Option<String>,
    pub project_id: String,
    pub item_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub steps: String,
    #[serde(default)]
    pub expected: String,
    pub status: Option<String>,
    pub last_run_by: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateTestCaseInput {
    pub item_id: Option<Option<String>>,
    pub title: Option<String>,
    pub steps: Option<String>,
    pub expected: Option<String>,
    pub status: Option<String>,
    pub last_run_by: Option<String>,
}

#[derive(Clone)]
pub struct PmStore {
    conn: Arc<Mutex<Connection>>,
}

fn now_iso() -> String {
    Utc::now().to_rfc3339()
}

fn normalize_project_key(raw: &str) -> Result<String, PmError> {
    let trimmed = raw.trim().to_ascii_uppercase();
    if trimmed.is_empty() || trimmed.len() > 16 {
        return Err(PmError::InvalidInput(
            "project key must be 1..=16 uppercase alphanumeric/hyphen characters".into(),
        ));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(PmError::InvalidInput(
            "project key must match [A-Z0-9_]+".into(),
        ));
    }
    Ok(trimmed)
}

fn validate_enum(value: &str, allowed: &[&str], field: &str) -> Result<String, PmError> {
    let norm = value.trim().to_ascii_lowercase();
    if allowed.contains(&norm.as_str()) {
        Ok(norm)
    } else {
        Err(PmError::InvalidInput(format!(
            "invalid {field} '{value}'; expected one of: {}",
            allowed.join(", ")
        )))
    }
}

fn opt_non_empty(opt: Option<String>) -> Option<String> {
    opt.and_then(|s| {
        let t = s.trim().to_string();
        if t.is_empty() {
            None
        } else {
            Some(t)
        }
    })
}

impl PmStore {
    pub fn open(path: &Path) -> Result<Self, PmError> {
        if path != Path::new(":memory:") {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;

            CREATE TABLE IF NOT EXISTS pm_projects (
                id TEXT PRIMARY KEY,
                key TEXT NOT NULL UNIQUE,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                lead TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'active',
                next_seq INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pm_milestones (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES pm_projects(id) ON DELETE CASCADE,
                title TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                due_date TEXT,
                status TEXT NOT NULL DEFAULT 'open',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pm_items (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES pm_projects(id) ON DELETE CASCADE,
                milestone_id TEXT REFERENCES pm_milestones(id) ON DELETE SET NULL,
                seq_key TEXT NOT NULL UNIQUE,
                kind TEXT NOT NULL DEFAULT 'task',
                title TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'backlog',
                priority TEXT NOT NULL DEFAULT 'p2',
                assignee TEXT NOT NULL DEFAULT '',
                reporter TEXT NOT NULL DEFAULT '',
                labels_json TEXT NOT NULL DEFAULT '[]',
                start_date TEXT,
                due_date TEXT,
                estimate_hours REAL,
                position INTEGER NOT NULL DEFAULT 0,
                linked_job_id TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pm_test_cases (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES pm_projects(id) ON DELETE CASCADE,
                item_id TEXT REFERENCES pm_items(id) ON DELETE SET NULL,
                case_key TEXT NOT NULL UNIQUE,
                title TEXT NOT NULL,
                steps TEXT NOT NULL DEFAULT '',
                expected TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'draft',
                last_run_by TEXT NOT NULL DEFAULT '',
                last_run_at TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pm_comments (
                id TEXT PRIMARY KEY,
                item_id TEXT NOT NULL REFERENCES pm_items(id) ON DELETE CASCADE,
                author TEXT NOT NULL,
                body TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pm_activities (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES pm_projects(id) ON DELETE CASCADE,
                item_id TEXT REFERENCES pm_items(id) ON DELETE SET NULL,
                actor TEXT NOT NULL,
                action TEXT NOT NULL,
                detail TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pm_users (
                id TEXT PRIMARY KEY,
                handle TEXT NOT NULL,
                display_name TEXT NOT NULL,
                avatar_url TEXT NOT NULL DEFAULT '',
                role TEXT NOT NULL DEFAULT 'member',
                relation TEXT NOT NULL DEFAULT 'hubnet',
                last_device TEXT NOT NULL DEFAULT '',
                first_seen_at TEXT NOT NULL,
                last_seen_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_pm_items_project_status ON pm_items(project_id, status);
            CREATE INDEX IF NOT EXISTS idx_pm_items_milestone ON pm_items(milestone_id);
            CREATE INDEX IF NOT EXISTS idx_pm_items_job ON pm_items(linked_job_id);
            CREATE INDEX IF NOT EXISTS idx_pm_tc_project ON pm_test_cases(project_id);
            CREATE INDEX IF NOT EXISTS idx_pm_comments_item ON pm_comments(item_id);
            CREATE INDEX IF NOT EXISTS idx_pm_activities_project ON pm_activities(project_id, created_at DESC);
            ",
        )?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn record_activity_conn(
        conn: &Connection,
        project_id: &str,
        item_id: Option<&str>,
        actor: &str,
        action: &str,
        detail: &str,
    ) -> Result<(), PmError> {
        conn.execute(
            "INSERT INTO pm_activities (id, project_id, item_id, actor, action, detail, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                Uuid::new_v4().to_string(),
                project_id,
                item_id,
                actor,
                action,
                detail,
                now_iso()
            ],
        )?;
        Ok(())
    }

    fn resolve_project_id_conn(conn: &Connection, id_or_key: &str) -> Result<String, PmError> {
        let trimmed = id_or_key.trim();
        let found: Option<String> = conn
            .query_row(
                "SELECT id FROM pm_projects WHERE id = ?1 OR UPPER(key) = UPPER(?1) LIMIT 1",
                params![trimmed],
                |r| r.get(0),
            )
            .optional()?;
        found.ok_or_else(|| PmError::NotFound(format!("project '{trimmed}' not found")))
    }

    fn resolve_item_conn(conn: &Connection, id_or_seq: &str) -> Result<(String, String, String), PmError> {
        let trimmed = id_or_seq.trim();
        let found: Option<(String, String, String)> = conn
            .query_row(
                "SELECT id, project_id, seq_key FROM pm_items WHERE id = ?1 OR UPPER(seq_key) = UPPER(?1) LIMIT 1",
                params![trimmed],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        found.ok_or_else(|| PmError::NotFound(format!("work item '{trimmed}' not found")))
    }

    fn read_project_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
        Ok(Project {
            id: row.get(0)?,
            key: row.get(1)?,
            name: row.get(2)?,
            description: row.get(3)?,
            lead: row.get(4)?,
            status: row.get(5)?,
            next_seq: row.get(6)?,
            created_at: row.get(7)?,
            updated_at: row.get(8)?,
        })
    }

    fn read_item_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkItem> {
        let labels_raw: String = row.get(11)?;
        let labels: Vec<String> = serde_json::from_str(&labels_raw).unwrap_or_default();
        Ok(WorkItem {
            id: row.get(0)?,
            project_id: row.get(1)?,
            milestone_id: row.get(2)?,
            seq_key: row.get(3)?,
            kind: row.get(4)?,
            title: row.get(5)?,
            description: row.get(6)?,
            status: row.get(7)?,
            priority: row.get(8)?,
            assignee: row.get(9)?,
            reporter: row.get(10)?,
            labels,
            start_date: row.get(12)?,
            due_date: row.get(13)?,
            estimate_hours: row.get(14)?,
            position: row.get(15)?,
            linked_job_id: row.get(16)?,
            created_at: row.get(17)?,
            updated_at: row.get(18)?,
        })
    }

    fn read_test_case_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TestCase> {
        Ok(TestCase {
            id: row.get(0)?,
            project_id: row.get(1)?,
            item_id: row.get(2)?,
            case_key: row.get(3)?,
            title: row.get(4)?,
            steps: row.get(5)?,
            expected: row.get(6)?,
            status: row.get(7)?,
            last_run_by: row.get(8)?,
            last_run_at: row.get(9)?,
            created_at: row.get(10)?,
            updated_at: row.get(11)?,
        })
    }

    pub fn list_projects(&self) -> Result<Vec<Project>, PmError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, key, name, description, lead, status, next_seq, created_at, updated_at
             FROM pm_projects ORDER BY created_at ASC",
        )?;
        let rows = stmt
            .query_map([], Self::read_project_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_project(&self, id_or_key: &str) -> Result<Project, PmError> {
        let conn = self.conn.lock().unwrap();
        let id = Self::resolve_project_id_conn(&conn, id_or_key)?;
        let project = conn.query_row(
            "SELECT id, key, name, description, lead, status, next_seq, created_at, updated_at
             FROM pm_projects WHERE id = ?1",
            params![id],
            Self::read_project_row,
        )?;
        Ok(project)
    }

    pub fn create_project(&self, input: CreateProjectInput) -> Result<Project, PmError> {
        let key = normalize_project_key(&input.key)?;
        let name = input.name.trim().to_string();
        if name.is_empty() {
            return Err(PmError::InvalidInput("project name cannot be empty".into()));
        }
        let mut conn = self.conn.lock().unwrap();
        let exists: Option<String> = conn
            .query_row(
                "SELECT id FROM pm_projects WHERE UPPER(key) = UPPER(?1)",
                params![key],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_some() {
            return Err(PmError::Conflict(format!("project key '{key}' already exists")));
        }

        let tx = conn.transaction()?;
        let id = Uuid::new_v4().to_string();
        let now = now_iso();
        tx.execute(
            "INSERT INTO pm_projects (id, key, name, description, lead, status, next_seq, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'active', 1, ?6, ?6)",
            params![
                id,
                key,
                name,
                input.description.trim(),
                input.lead.trim(),
                now
            ],
        )?;
        Self::record_activity_conn(
            &tx,
            &id,
            None,
            if input.lead.trim().is_empty() {
                "system"
            } else {
                input.lead.trim()
            },
            "project.created",
            &format!("Created project {key}: {name}"),
        )?;
        tx.commit()?;

        drop(conn);
        self.get_project(&id)
    }

    pub fn update_project(&self, id_or_key: &str, input: UpdateProjectInput) -> Result<Project, PmError> {
        let conn = self.conn.lock().unwrap();
        let id = Self::resolve_project_id_conn(&conn, id_or_key)?;
        let mut cur: Project = conn.query_row(
            "SELECT id, key, name, description, lead, status, next_seq, created_at, updated_at
             FROM pm_projects WHERE id = ?1",
            params![id],
            Self::read_project_row,
        )?;
        if let Some(name) = input.name {
            let trimmed = name.trim().to_string();
            if trimmed.is_empty() {
                return Err(PmError::InvalidInput("project name cannot be empty".into()));
            }
            cur.name = trimmed;
        }
        if let Some(desc) = input.description {
            cur.description = desc;
        }
        if let Some(lead) = input.lead {
            cur.lead = lead.trim().to_string();
        }
        if let Some(status) = input.status {
            cur.status = validate_enum(&status, &["active", "archived"], "status")?;
        }
        cur.updated_at = now_iso();
        conn.execute(
            "UPDATE pm_projects SET name = ?1, description = ?2, lead = ?3, status = ?4, updated_at = ?5 WHERE id = ?6",
            params![cur.name, cur.description, cur.lead, cur.status, cur.updated_at, cur.id],
        )?;
        Ok(cur)
    }

    pub fn delete_project(&self, id_or_key: &str) -> Result<(), PmError> {
        let conn = self.conn.lock().unwrap();
        let id = Self::resolve_project_id_conn(&conn, id_or_key)?;
        conn.execute("DELETE FROM pm_projects WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn list_milestones(&self, project_id_or_key: Option<&str>) -> Result<Vec<Milestone>, PmError> {
        let conn = self.conn.lock().unwrap();
        let resolved_pid = match project_id_or_key {
            Some(p) if !p.trim().is_empty() => Some(Self::resolve_project_id_conn(&conn, p)?),
            _ => None,
        };
        let mut rows_out = Vec::new();
        let sql = if resolved_pid.is_some() {
            "SELECT m.id, m.project_id, m.title, m.description, m.due_date, m.status, m.created_at, m.updated_at,
                    COUNT(i.id) AS total_items,
                    COALESCE(SUM(CASE WHEN i.status = 'done' THEN 1 ELSE 0 END), 0) AS done_items
             FROM pm_milestones m
             LEFT JOIN pm_items i ON i.milestone_id = m.id
             WHERE m.project_id = ?1
             GROUP BY m.id
             ORDER BY COALESCE(m.due_date, '9999-12-31') ASC, m.created_at ASC"
        } else {
            "SELECT m.id, m.project_id, m.title, m.description, m.due_date, m.status, m.created_at, m.updated_at,
                    COUNT(i.id) AS total_items,
                    COALESCE(SUM(CASE WHEN i.status = 'done' THEN 1 ELSE 0 END), 0) AS done_items
             FROM pm_milestones m
             LEFT JOIN pm_items i ON i.milestone_id = m.id
             GROUP BY m.id
             ORDER BY COALESCE(m.due_date, '9999-12-31') ASC, m.created_at ASC"
        };
        let mut stmt = conn.prepare(sql)?;
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Milestone> {
            let total_items: i64 = r.get(8)?;
            let done_items: i64 = r.get(9)?;
            let progress_pct = if total_items <= 0 {
                0
            } else {
                ((done_items * 100) / total_items).clamp(0, 100) as u8
            };
            Ok(Milestone {
                id: r.get(0)?,
                project_id: r.get(1)?,
                title: r.get(2)?,
                description: r.get(3)?,
                due_date: r.get(4)?,
                status: r.get(5)?,
                total_items,
                done_items,
                progress_pct,
                created_at: r.get(6)?,
                updated_at: r.get(7)?,
            })
        };
        if let Some(pid) = resolved_pid {
            for r in stmt.query_map(params![pid], map_row)? {
                rows_out.push(r?);
            }
        } else {
            for r in stmt.query_map([], map_row)? {
                rows_out.push(r?);
            }
        }
        Ok(rows_out)
    }

    pub fn create_milestone(&self, input: CreateMilestoneInput) -> Result<Milestone, PmError> {
        let title = input.title.trim().to_string();
        if title.is_empty() {
            return Err(PmError::InvalidInput("milestone title cannot be empty".into()));
        }
        let conn = self.conn.lock().unwrap();
        let pid = Self::resolve_project_id_conn(&conn, &input.project_id)?;
        let id = Uuid::new_v4().to_string();
        let now = now_iso();
        let due_date = opt_non_empty(input.due_date);
        conn.execute(
            "INSERT INTO pm_milestones (id, project_id, title, description, due_date, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'open', ?6, ?6)",
            params![id, pid, title, input.description, due_date, now],
        )?;
        Self::record_activity_conn(
            &conn,
            &pid,
            None,
            "system",
            "milestone.created",
            &format!("Created milestone: {title}"),
        )?;
        drop(conn);
        self.list_milestones(Some(&pid))?
            .into_iter()
            .find(|m| m.id == id)
            .ok_or_else(|| PmError::NotFound("created milestone missing".into()))
    }

    pub fn update_milestone(
        &self,
        milestone_id: &str,
        input: UpdateMilestoneInput,
    ) -> Result<Milestone, PmError> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(String, String, String, Option<String>, String)> = conn
            .query_row(
                "SELECT project_id, title, description, due_date, status FROM pm_milestones WHERE id = ?1",
                params![milestone_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let (pid, mut title, mut desc, mut due_date, mut status) =
            row.ok_or_else(|| PmError::NotFound(format!("milestone '{milestone_id}' not found")))?;

        if let Some(t) = input.title {
            let trimmed = t.trim().to_string();
            if trimmed.is_empty() {
                return Err(PmError::InvalidInput("milestone title cannot be empty".into()));
            }
            title = trimmed;
        }
        if let Some(d) = input.description {
            desc = d;
        }
        if let Some(dd) = input.due_date {
            due_date = opt_non_empty(dd);
        }
        if let Some(s) = input.status {
            status = validate_enum(&s, MILESTONE_STATUSES, "milestone status")?;
        }
        let now = now_iso();
        conn.execute(
            "UPDATE pm_milestones SET title = ?1, description = ?2, due_date = ?3, status = ?4, updated_at = ?5 WHERE id = ?6",
            params![title, desc, due_date, status, now, milestone_id],
        )?;
        drop(conn);
        self.list_milestones(Some(&pid))?
            .into_iter()
            .find(|m| m.id == milestone_id)
            .ok_or_else(|| PmError::NotFound("updated milestone missing".into()))
    }

    pub fn delete_milestone(&self, milestone_id: &str) -> Result<(), PmError> {
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute("DELETE FROM pm_milestones WHERE id = ?1", params![milestone_id])?;
        if affected == 0 {
            return Err(PmError::NotFound(format!("milestone '{milestone_id}' not found")));
        }
        Ok(())
    }

    pub fn list_items(&self, filter: &ListItemsFilter) -> Result<Vec<WorkItem>, PmError> {
        let conn = self.conn.lock().unwrap();
        let resolved_pid = match &filter.project_id {
            Some(p) if !p.trim().is_empty() => Some(Self::resolve_project_id_conn(&conn, p)?),
            _ => None,
        };
        let mut clauses = Vec::new();
        let mut values: Vec<rusqlite::types::Value> = Vec::new();

        if let Some(pid) = resolved_pid {
            clauses.push(format!("project_id = ?{}", values.len() + 1));
            values.push(pid.into());
        }
        if let Some(s) = &filter.status {
            if !s.trim().is_empty() {
                let norm = validate_enum(s, ITEM_STATUSES, "status")?;
                clauses.push(format!("status = ?{}", values.len() + 1));
                values.push(norm.into());
            }
        }
        if let Some(p) = &filter.priority {
            if !p.trim().is_empty() {
                let norm = validate_enum(p, ITEM_PRIORITIES, "priority")?;
                clauses.push(format!("priority = ?{}", values.len() + 1));
                values.push(norm.into());
            }
        }
        if let Some(k) = &filter.kind {
            if !k.trim().is_empty() {
                let norm = validate_enum(k, ITEM_KINDS, "kind")?;
                clauses.push(format!("kind = ?{}", values.len() + 1));
                values.push(norm.into());
            }
        }
        if let Some(mid) = &filter.milestone_id {
            if !mid.trim().is_empty() {
                clauses.push(format!("milestone_id = ?{}", values.len() + 1));
                values.push(mid.trim().to_string().into());
            }
        }
        if let Some(assignee) = &filter.assignee {
            if !assignee.trim().is_empty() {
                clauses.push(format!("LOWER(assignee) = LOWER(?{})", values.len() + 1));
                values.push(assignee.trim().to_string().into());
            }
        }
        if let Some(q) = &filter.search {
            if !q.trim().is_empty() {
                let pat = format!("%{}%", q.trim().to_lowercase());
                let idx = values.len() + 1;
                clauses.push(format!(
                    "(LOWER(seq_key) LIKE ?{idx} OR LOWER(title) LIKE ?{idx} OR LOWER(description) LIKE ?{idx})"
                ));
                values.push(pat.into());
            }
        }

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        let sql = format!(
            "SELECT id, project_id, milestone_id, seq_key, kind, title, description, status, priority,
                    assignee, reporter, labels_json, start_date, due_date, estimate_hours, position,
                    linked_job_id, created_at, updated_at
             FROM pm_items {where_sql}
             ORDER BY position ASC, created_at DESC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(values.iter()), Self::read_item_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_item(&self, id_or_seq: &str) -> Result<WorkItem, PmError> {
        let conn = self.conn.lock().unwrap();
        let (id, _, _) = Self::resolve_item_conn(&conn, id_or_seq)?;
        let item = conn.query_row(
            "SELECT id, project_id, milestone_id, seq_key, kind, title, description, status, priority,
                    assignee, reporter, labels_json, start_date, due_date, estimate_hours, position,
                    linked_job_id, created_at, updated_at
             FROM pm_items WHERE id = ?1",
            params![id],
            Self::read_item_row,
        )?;
        Ok(item)
    }

    pub fn get_item_detail(&self, id_or_seq: &str) -> Result<ItemDetail, PmError> {
        let item = self.get_item(id_or_seq)?;
        let conn = self.conn.lock().unwrap();

        let mut c_stmt = conn.prepare(
            "SELECT id, item_id, author, body, created_at FROM pm_comments WHERE item_id = ?1 ORDER BY created_at ASC",
        )?;
        let comments = c_stmt
            .query_map(params![item.id], |r| {
                Ok(Comment {
                    id: r.get(0)?,
                    item_id: r.get(1)?,
                    author: r.get(2)?,
                    body: r.get(3)?,
                    created_at: r.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut tc_stmt = conn.prepare(
            "SELECT id, project_id, item_id, case_key, title, steps, expected, status, last_run_by, last_run_at, created_at, updated_at
             FROM pm_test_cases WHERE item_id = ?1 ORDER BY created_at ASC",
        )?;
        let test_cases = tc_stmt
            .query_map(params![item.id], Self::read_test_case_row)?
            .collect::<Result<Vec<_>, _>>()?;

        let mut a_stmt = conn.prepare(
            "SELECT id, project_id, item_id, actor, action, detail, created_at
             FROM pm_activities WHERE item_id = ?1 ORDER BY created_at DESC LIMIT 50",
        )?;
        let activities = a_stmt
            .query_map(params![item.id], |r| {
                Ok(Activity {
                    id: r.get(0)?,
                    project_id: r.get(1)?,
                    item_id: r.get(2)?,
                    actor: r.get(3)?,
                    action: r.get(4)?,
                    detail: r.get(5)?,
                    created_at: r.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(ItemDetail {
            item,
            comments,
            test_cases,
            activities,
        })
    }

    pub fn create_item(&self, input: CreateItemInput) -> Result<WorkItem, PmError> {
        let title = input.title.trim().to_string();
        if title.is_empty() {
            return Err(PmError::InvalidInput("item title cannot be empty".into()));
        }
        let kind = validate_enum(input.kind.as_deref().unwrap_or("task"), ITEM_KINDS, "kind")?;
        let status = validate_enum(
            input.status.as_deref().unwrap_or("todo"),
            ITEM_STATUSES,
            "status",
        )?;
        let priority = validate_enum(
            input.priority.as_deref().unwrap_or("p2"),
            ITEM_PRIORITIES,
            "priority",
        )?;

        let mut conn = self.conn.lock().unwrap();
        let pid = Self::resolve_project_id_conn(&conn, &input.project_id)?;
        let milestone_id = opt_non_empty(input.milestone_id);
        if let Some(mid) = &milestone_id {
            let exists: Option<String> = conn
                .query_row(
                    "SELECT id FROM pm_milestones WHERE id = ?1 AND project_id = ?2",
                    params![mid, pid],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_none() {
                return Err(PmError::InvalidInput(format!(
                    "milestone '{mid}' does not belong to project"
                )));
            }
        }

        let tx = conn.transaction()?;
        let (key_prefix, seq): (String, i64) = tx.query_row(
            "SELECT key, next_seq FROM pm_projects WHERE id = ?1",
            params![pid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        tx.execute(
            "UPDATE pm_projects SET next_seq = ?1, updated_at = ?2 WHERE id = ?3",
            params![seq + 1, now_iso(), pid],
        )?;

        let seq_key = format!("{key_prefix}-{seq}");
        let id = Uuid::new_v4().to_string();
        let now = now_iso();
        let position = input.position.unwrap_or_else(|| {
            tx.query_row(
                "SELECT COALESCE(MAX(position), -1) + 1 FROM pm_items WHERE project_id = ?1 AND status = ?2",
                params![pid, status],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
        });
        let labels_json = serde_json::to_string(&input.labels).unwrap_or_else(|_| "[]".into());

        tx.execute(
            "INSERT INTO pm_items (
                id, project_id, milestone_id, seq_key, kind, title, description, status, priority,
                assignee, reporter, labels_json, start_date, due_date, estimate_hours, position,
                linked_job_id, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, NULL, ?17, ?17)",
            params![
                id,
                pid,
                milestone_id,
                seq_key,
                kind,
                title,
                input.description,
                status,
                priority,
                input.assignee.trim(),
                input.reporter.trim(),
                labels_json,
                opt_non_empty(input.start_date),
                opt_non_empty(input.due_date),
                input.estimate_hours,
                position,
                now
            ],
        )?;
        let actor = if input.reporter.trim().is_empty() {
            "system"
        } else {
            input.reporter.trim()
        };
        Self::record_activity_conn(
            &tx,
            &pid,
            Some(&id),
            actor,
            "item.created",
            &format!("Created {seq_key} [{priority}/{status}]: {title}"),
        )?;
        tx.commit()?;

        drop(conn);
        self.get_item(&id)
    }

    pub fn update_item(&self, id_or_seq: &str, input: UpdateItemInput) -> Result<WorkItem, PmError> {
        let mut cur = self.get_item(id_or_seq)?;
        let prev_status = cur.status.clone();
        let prev_assignee = cur.assignee.clone();
        let prev_priority = cur.priority.clone();

        let conn = self.conn.lock().unwrap();
        if let Some(mid_opt) = input.milestone_id {
            let cleaned = opt_non_empty(mid_opt);
            if let Some(mid) = &cleaned {
                let exists: Option<String> = conn
                    .query_row(
                        "SELECT id FROM pm_milestones WHERE id = ?1 AND project_id = ?2",
                        params![mid, cur.project_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if exists.is_none() {
                    return Err(PmError::InvalidInput(format!(
                        "milestone '{mid}' does not belong to project"
                    )));
                }
            }
            cur.milestone_id = cleaned;
        }
        if let Some(k) = input.kind {
            cur.kind = validate_enum(&k, ITEM_KINDS, "kind")?;
        }
        if let Some(t) = input.title {
            let trimmed = t.trim().to_string();
            if trimmed.is_empty() {
                return Err(PmError::InvalidInput("item title cannot be empty".into()));
            }
            cur.title = trimmed;
        }
        if let Some(d) = input.description {
            cur.description = d;
        }
        if let Some(s) = input.status {
            cur.status = validate_enum(&s, ITEM_STATUSES, "status")?;
        }
        if let Some(p) = input.priority {
            cur.priority = validate_enum(&p, ITEM_PRIORITIES, "priority")?;
        }
        if let Some(a) = input.assignee {
            cur.assignee = a.trim().to_string();
        }
        if let Some(rep) = input.reporter {
            cur.reporter = rep.trim().to_string();
        }
        if let Some(labels) = input.labels {
            cur.labels = labels;
        }
        if let Some(sd) = input.start_date {
            cur.start_date = opt_non_empty(sd);
        }
        if let Some(dd) = input.due_date {
            cur.due_date = opt_non_empty(dd);
        }
        if let Some(est) = input.estimate_hours {
            cur.estimate_hours = est;
        }
        if let Some(pos) = input.position {
            cur.position = pos;
        }
        if let Some(job) = input.linked_job_id {
            cur.linked_job_id = opt_non_empty(job);
        }
        cur.updated_at = now_iso();
        let labels_json = serde_json::to_string(&cur.labels).unwrap_or_else(|_| "[]".into());

        conn.execute(
            "UPDATE pm_items SET
                milestone_id = ?1, kind = ?2, title = ?3, description = ?4, status = ?5, priority = ?6,
                assignee = ?7, reporter = ?8, labels_json = ?9, start_date = ?10, due_date = ?11,
                estimate_hours = ?12, position = ?13, linked_job_id = ?14, updated_at = ?15
             WHERE id = ?16",
            params![
                cur.milestone_id,
                cur.kind,
                cur.title,
                cur.description,
                cur.status,
                cur.priority,
                cur.assignee,
                cur.reporter,
                labels_json,
                cur.start_date,
                cur.due_date,
                cur.estimate_hours,
                cur.position,
                cur.linked_job_id,
                cur.updated_at,
                cur.id
            ],
        )?;

        let mut changes = Vec::new();
        if prev_status != cur.status {
            changes.push(format!("status: {prev_status} -> {}", cur.status));
        }
        if prev_priority != cur.priority {
            changes.push(format!("priority: {prev_priority} -> {}", cur.priority));
        }
        if prev_assignee != cur.assignee {
            changes.push(format!("assignee -> {}", if cur.assignee.is_empty() { "unassigned" } else { &cur.assignee }));
        }
        let detail = if changes.is_empty() {
            format!("Updated {}", cur.seq_key)
        } else {
            format!("Updated {} ({})", cur.seq_key, changes.join(", "))
        };
        let actor = input
            .actor
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("system");
        Self::record_activity_conn(
            &conn,
            &cur.project_id,
            Some(&cur.id),
            actor,
            "item.updated",
            &detail,
        )?;

        Ok(cur)
    }

    pub fn delete_item(&self, id_or_seq: &str) -> Result<(), PmError> {
        let conn = self.conn.lock().unwrap();
        let (id, pid, seq_key) = Self::resolve_item_conn(&conn, id_or_seq)?;
        Self::record_activity_conn(
            &conn,
            &pid,
            None,
            "system",
            "item.deleted",
            &format!("Deleted work item {seq_key}"),
        )?;
        conn.execute("DELETE FROM pm_items WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn add_comment(&self, id_or_seq: &str, author: &str, body: &str) -> Result<Comment, PmError> {
        let trimmed_body = body.trim();
        if trimmed_body.is_empty() {
            return Err(PmError::InvalidInput("comment body cannot be empty".into()));
        }
        let trimmed_author = author.trim();
        let author_name = if trimmed_author.is_empty() {
            "user"
        } else {
            trimmed_author
        };
        let conn = self.conn.lock().unwrap();
        let (item_id, project_id, seq_key) = Self::resolve_item_conn(&conn, id_or_seq)?;
        let id = Uuid::new_v4().to_string();
        let now = now_iso();
        conn.execute(
            "INSERT INTO pm_comments (id, item_id, author, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, item_id, author_name, trimmed_body, now],
        )?;
        Self::record_activity_conn(
            &conn,
            &project_id,
            Some(&item_id),
            author_name,
            "item.commented",
            &format!("Commented on {seq_key}"),
        )?;
        Ok(Comment {
            id,
            item_id,
            author: author_name.to_string(),
            body: trimmed_body.to_string(),
            created_at: now,
        })
    }

    pub fn find_item_by_linked_job(&self, job_id: &str) -> Result<Option<WorkItem>, PmError> {
        let conn = self.conn.lock().unwrap();
        let found: Option<String> = conn
            .query_row(
                "SELECT id FROM pm_items WHERE linked_job_id = ?1 LIMIT 1",
                params![job_id.trim()],
                |r| r.get(0),
            )
            .optional()?;
        drop(conn);
        match found {
            Some(id) => self.get_item(&id).map(Some),
            None => Ok(None),
        }
    }

    pub fn list_test_cases(
        &self,
        project_id_or_key: Option<&str>,
        item_id_or_seq: Option<&str>,
    ) -> Result<Vec<TestCase>, PmError> {
        let conn = self.conn.lock().unwrap();
        let pid = match project_id_or_key {
            Some(p) if !p.trim().is_empty() => Some(Self::resolve_project_id_conn(&conn, p)?),
            _ => None,
        };
        let iid = match item_id_or_seq {
            Some(i) if !i.trim().is_empty() => Some(Self::resolve_item_conn(&conn, i)?.0),
            _ => None,
        };
        let mut clauses = Vec::new();
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(p) = pid {
            clauses.push(format!("project_id = ?{}", values.len() + 1));
            values.push(p.into());
        }
        if let Some(i) = iid {
            clauses.push(format!("item_id = ?{}", values.len() + 1));
            values.push(i.into());
        }
        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        let sql = format!(
            "SELECT id, project_id, item_id, case_key, title, steps, expected, status, last_run_by, last_run_at, created_at, updated_at
             FROM pm_test_cases {where_sql} ORDER BY created_at DESC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(values.iter()), Self::read_test_case_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn upsert_test_case(&self, input: UpsertTestCaseInput) -> Result<TestCase, PmError> {
        let title = input.title.trim().to_string();
        if title.is_empty() {
            return Err(PmError::InvalidInput("test case title cannot be empty".into()));
        }
        let status = validate_enum(
            input.status.as_deref().unwrap_or("draft"),
            TEST_CASE_STATUSES,
            "test case status",
        )?;

        if let Some(existing_id) = input.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return self.update_test_case(
                existing_id,
                UpdateTestCaseInput {
                    item_id: Some(opt_non_empty(input.item_id)),
                    title: Some(title),
                    steps: Some(input.steps),
                    expected: Some(input.expected),
                    status: Some(status),
                    last_run_by: input.last_run_by,
                },
            );
        }

        let mut conn = self.conn.lock().unwrap();
        let pid = Self::resolve_project_id_conn(&conn, &input.project_id)?;
        let resolved_item_id = match opt_non_empty(input.item_id) {
            Some(ref ir) => Some(Self::resolve_item_conn(&conn, ir)?.0),
            None => None,
        };

        let tx = conn.transaction()?;
        let next_num: i64 = tx.query_row(
            "SELECT COALESCE(MAX(CAST(SUBSTR(case_key, 4) AS INTEGER)), 0) + 1 FROM pm_test_cases WHERE case_key LIKE 'TC-%'",
            [],
            |r| r.get(0),
        )?;
        let case_key = format!("TC-{next_num}");
        let id = Uuid::new_v4().to_string();
        let now = now_iso();
        let run_by = input.last_run_by.unwrap_or_default().trim().to_string();
        let run_at = if status != "draft" { Some(now.clone()) } else { None };
        tx.execute(
            "INSERT INTO pm_test_cases (id, project_id, item_id, case_key, title, steps, expected, status, last_run_by, last_run_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
            params![
                id,
                pid,
                resolved_item_id,
                case_key,
                title,
                input.steps,
                input.expected,
                status,
                run_by,
                run_at,
                now
            ],
        )?;
        Self::record_activity_conn(
            &tx,
            &pid,
            resolved_item_id.as_deref(),
            if run_by.is_empty() { "system" } else { &run_by },
            "testcase.created",
            &format!("Created {case_key} [{status}]: {title}"),
        )?;
        tx.commit()?;

        let tc = conn.query_row(
            "SELECT id, project_id, item_id, case_key, title, steps, expected, status, last_run_by, last_run_at, created_at, updated_at
             FROM pm_test_cases WHERE id = ?1",
            params![id],
            Self::read_test_case_row,
        )?;
        Ok(tc)
    }

    pub fn update_test_case(
        &self,
        id_or_key: &str,
        input: UpdateTestCaseInput,
    ) -> Result<TestCase, PmError> {
        let conn = self.conn.lock().unwrap();
        let existing: Option<TestCase> = conn
            .query_row(
                "SELECT id, project_id, item_id, case_key, title, steps, expected, status, last_run_by, last_run_at, created_at, updated_at
                 FROM pm_test_cases WHERE id = ?1 OR UPPER(case_key) = UPPER(?1) LIMIT 1",
                params![id_or_key.trim()],
                Self::read_test_case_row,
            )
            .optional()?;
        let mut cur = existing
            .ok_or_else(|| PmError::NotFound(format!("test case '{id_or_key}' not found")))?;

        if let Some(item_opt) = input.item_id {
            cur.item_id = match opt_non_empty(item_opt) {
                Some(ref ir) => Some(Self::resolve_item_conn(&conn, ir)?.0),
                None => None,
            };
        }
        if let Some(t) = input.title {
            let trimmed = t.trim().to_string();
            if trimmed.is_empty() {
                return Err(PmError::InvalidInput("test case title cannot be empty".into()));
            }
            cur.title = trimmed;
        }
        if let Some(s) = input.steps {
            cur.steps = s;
        }
        if let Some(e) = input.expected {
            cur.expected = e;
        }
        let mut status_changed = false;
        if let Some(s) = input.status {
            let norm = validate_enum(&s, TEST_CASE_STATUSES, "test case status")?;
            status_changed = norm != cur.status;
            cur.status = norm;
        }
        if let Some(rb) = input.last_run_by {
            cur.last_run_by = rb.trim().to_string();
        }
        let now = now_iso();
        if status_changed && cur.status != "draft" {
            cur.last_run_at = Some(now.clone());
        }
        cur.updated_at = now;
        conn.execute(
            "UPDATE pm_test_cases SET item_id = ?1, title = ?2, steps = ?3, expected = ?4, status = ?5, last_run_by = ?6, last_run_at = ?7, updated_at = ?8 WHERE id = ?9",
            params![
                cur.item_id,
                cur.title,
                cur.steps,
                cur.expected,
                cur.status,
                cur.last_run_by,
                cur.last_run_at,
                cur.updated_at,
                cur.id
            ],
        )?;
        Self::record_activity_conn(
            &conn,
            &cur.project_id,
            cur.item_id.as_deref(),
            if cur.last_run_by.is_empty() { "system" } else { &cur.last_run_by },
            "testcase.updated",
            &format!("Updated {} [{}]", cur.case_key, cur.status),
        )?;
        Ok(cur)
    }

    pub fn delete_test_case(&self, id_or_key: &str) -> Result<(), PmError> {
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute(
            "DELETE FROM pm_test_cases WHERE id = ?1 OR UPPER(case_key) = UPPER(?1)",
            params![id_or_key.trim()],
        )?;
        if affected == 0 {
            return Err(PmError::NotFound(format!("test case '{id_or_key}' not found")));
        }
        Ok(())
    }

    pub fn project_summary(&self, project_id_or_key: &str) -> Result<ProjectSummary, PmError> {
        let project = self.get_project(project_id_or_key)?;
        let milestones = self.list_milestones(Some(&project.id))?;
        let items = self.list_items(&ListItemsFilter {
            project_id: Some(project.id.clone()),
            ..Default::default()
        })?;
        let test_cases = self.list_test_cases(Some(&project.id), None)?;

        let today = Utc::now().format("%Y-%m-%d").to_string();
        let mut by_status = BTreeMap::new();
        for s in ITEM_STATUSES {
            by_status.insert((*s).to_string(), 0);
        }
        let mut by_priority = BTreeMap::new();
        for p in ITEM_PRIORITIES {
            by_priority.insert((*p).to_string(), 0);
        }
        let mut by_kind = BTreeMap::new();
        for k in ITEM_KINDS {
            by_kind.insert((*k).to_string(), 0);
        }
        let mut by_assignee: BTreeMap<String, i64> = BTreeMap::new();
        let mut overdue_items = 0;

        for it in &items {
            *by_status.entry(it.status.clone()).or_insert(0) += 1;
            *by_priority.entry(it.priority.clone()).or_insert(0) += 1;
            *by_kind.entry(it.kind.clone()).or_insert(0) += 1;
            let assignee_key = if it.assignee.trim().is_empty() {
                "unassigned".to_string()
            } else {
                it.assignee.trim().to_string()
            };
            *by_assignee.entry(assignee_key).or_insert(0) += 1;
            if it.status != "done" && it.status != "cancelled" {
                if let Some(due) = &it.due_date {
                    if !due.is_empty() && due.as_str() < today.as_str() {
                        overdue_items += 1;
                    }
                }
            }
        }

        let mut test_cases_by_status = BTreeMap::new();
        for s in TEST_CASE_STATUSES {
            test_cases_by_status.insert((*s).to_string(), 0);
        }
        for tc in &test_cases {
            *test_cases_by_status.entry(tc.status.clone()).or_insert(0) += 1;
        }

        let conn = self.conn.lock().unwrap();
        let mut a_stmt = conn.prepare(
            "SELECT id, project_id, item_id, actor, action, detail, created_at
             FROM pm_activities WHERE project_id = ?1 ORDER BY created_at DESC LIMIT 20",
        )?;
        let recent_activities = a_stmt
            .query_map(params![project.id], |r| {
                Ok(Activity {
                    id: r.get(0)?,
                    project_id: r.get(1)?,
                    item_id: r.get(2)?,
                    actor: r.get(3)?,
                    action: r.get(4)?,
                    detail: r.get(5)?,
                    created_at: r.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(ProjectSummary {
            project,
            total_items: items.len() as i64,
            overdue_items,
            by_status,
            by_priority,
            by_kind,
            by_assignee,
            test_cases_by_status,
            milestones,
            recent_activities,
        })
    }

    pub fn seed_demo_if_empty(&self) -> Result<bool, PmError> {
        if !self.list_projects()?.is_empty() {
            return Ok(false);
        }
        let proj = self.create_project(CreateProjectInput {
            key: "AST".into(),
            name: "Astmora Workspace 2.0".into(),
            description: "核心插件平台、AI 协同看板与外部项目管理系统研发迭代".into(),
            lead: "agent-lead".into(),
        })?;
        let ms1 = self.create_milestone(CreateMilestoneInput {
            project_id: proj.id.clone(),
            title: "M1 · HTML 插件平台上线".into(),
            description: "完成沙箱桥接 SDK、服务端打包与侧边栏嵌入".into(),
            due_date: Some("2026-12-20".into()),
        })?;
        let ms2 = self.create_milestone(CreateMilestoneInput {
            project_id: proj.id.clone(),
            title: "M2 · 自主协同闭环".into(),
            description: "打通工单派发 -> Astmora Agent 队列 -> 执行回调回写".into(),
            due_date: Some("2026-12-31".into()),
        })?;
        let i1 = self.create_item(CreateItemInput {
            project_id: proj.id.clone(),
            milestone_id: Some(ms1.id.clone()),
            kind: Some("epic".into()),
            title: "实现通用 HTML 插件沙箱与 window.astmora 桥接".into(),
            description: "确保插件无同源权限、严格 CSP、自动同步深浅色主题，支持 scoped KV 存储。".into(),
            status: Some("done".into()),
            priority: Some("p0".into()),
            assignee: "agent-arch".into(),
            reporter: "lead".into(),
            labels: vec!["platform".into(), "security".into()],
            start_date: Some("2026-12-01".into()),
            due_date: Some("2026-12-10".into()),
            estimate_hours: Some(16.0),
            position: Some(0),
        })?;
        let i2 = self.create_item(CreateItemInput {
            project_id: proj.id.clone(),
            milestone_id: Some(ms1.id.clone()),
            kind: Some("story".into()),
            title: "统一项目管理插件工作台集成".into(),
            description: "通过通用插件平台自动托管服务、挂载 MCP 工具、侧栏应用与右侧工作台面板。".into(),
            status: Some("in_review".into()),
            priority: Some("p1".into()),
            assignee: "agent-ui".into(),
            reporter: "lead".into(),
            labels: vec!["ui".into(), "plugin".into()],
            start_date: Some("2026-12-08".into()),
            due_date: Some("2026-12-15".into()),
            estimate_hours: Some(8.0),
            position: Some(0),
        })?;
        let _i3 = self.create_item(CreateItemInput {
            project_id: proj.id.clone(),
            milestone_id: Some(ms2.id.clone()),
            kind: Some("task".into()),
            title: "工单派发给 Astmora Agent 并接收回调".into(),
            description: "使用 HMAC-SHA256 签名请求 /api/plugins/external/astmora-pm/events，完成后回写评论并切至 in_review。".into(),
            status: Some("in_progress".into()),
            priority: Some("p0".into()),
            assignee: "agent-backend".into(),
            reporter: "lead".into(),
            labels: vec!["autonomy".into(), "backend".into()],
            start_date: Some("2026-12-10".into()),
            due_date: Some("2026-12-22".into()),
            estimate_hours: Some(12.0),
            position: Some(0),
        })?;
        let _i4 = self.create_item(CreateItemInput {
            project_id: proj.id.clone(),
            milestone_id: Some(ms2.id),
            kind: Some("bug".into()),
            title: "甘特图跨月时间条边界对齐修复".into(),
            description: "当仅填写 due_date 未填写 start_date 时自动按单日里程碑标记显示。".into(),
            status: Some("todo".into()),
            priority: Some("p2".into()),
            assignee: "agent-ui".into(),
            reporter: "qa".into(),
            labels: vec!["gantt".into(), "qa".into()],
            start_date: Some("2026-12-16".into()),
            due_date: Some("2026-12-24".into()),
            estimate_hours: Some(4.0),
            position: Some(0),
        })?;
        self.add_comment(&i2.id, "lead", "看板拖拽排序和 AI 建议栏体验很好！")?;
        self.upsert_test_case(UpsertTestCaseInput {
            id: None,
            project_id: proj.id,
            item_id: Some(i1.id),
            title: "验证 iframe 沙箱禁止 allow-same-origin 且 CSP 阻止直连外网".into(),
            steps: "1. 加载 HTML 插件\n2. 在沙箱中执行 fetch('https://example.com')\n3. 读取 window.parent.localStorage".into(),
            expected: "两者均被浏览器安全策略拒绝，仅 window.astmora PostMessage 通道可用".into(),
            status: Some("passed".into()),
            last_run_by: Some("qa-bot".into()),
        })?;
        Ok(true)
    }

    fn read_member_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PmMember> {
        Ok(PmMember {
            id: row.get(0)?,
            handle: row.get(1)?,
            display_name: row.get(2)?,
            avatar_url: row.get(3)?,
            role: row.get(4)?,
            relation: row.get(5)?,
            last_device: row.get(6)?,
            first_seen_at: row.get(7)?,
            last_seen_at: row.get(8)?,
        })
    }

    /// JIT auto-provisioning & profile sync for zero-login Astmora SSO users.
    /// Preserves any admin-assigned role override while guaranteeing `owner` is always `"admin"`.
    pub fn upsert_sso_member(&self, input: &SsoMemberUpsert) -> Result<PmMember, PmError> {
        let id = input.id.trim();
        if id.is_empty() {
            return Err(PmError::InvalidInput("member id cannot be empty".into()));
        }
        let handle = if input.handle.trim().is_empty() {
            id.to_owned()
        } else {
            input.handle.trim().to_owned()
        };
        let display_name = if input.display_name.trim().is_empty() {
            handle.clone()
        } else {
            input.display_name.trim().to_owned()
        };
        let relation = if input.relation.trim().is_empty() {
            "hubnet".to_owned()
        } else {
            input.relation.trim().to_ascii_lowercase()
        };
        let requested_role = if relation == "owner" {
            "admin".to_owned()
        } else {
            validate_enum(&input.default_role, MEMBER_ROLES, "role")
                .unwrap_or_else(|_| "member".to_owned())
        };
        let now = now_iso();
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let existing_role: Option<String> = conn
            .query_row(
                "SELECT role FROM pm_users WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(prev_role) = existing_role {
            let final_role = if relation == "owner" {
                "admin".to_owned()
            } else {
                prev_role
            };
            conn.execute(
                "UPDATE pm_users
                 SET handle = ?2, display_name = ?3, avatar_url = ?4, role = ?5,
                     relation = ?6, last_device = ?7, last_seen_at = ?8
                 WHERE id = ?1",
                params![
                    id,
                    handle,
                    display_name,
                    input.avatar_url.trim(),
                    final_role,
                    relation,
                    input.device_name.trim(),
                    now
                ],
            )?;
        } else {
            conn.execute(
                "INSERT INTO pm_users
                 (id, handle, display_name, avatar_url, role, relation, last_device, first_seen_at, last_seen_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                params![
                    id,
                    handle,
                    display_name,
                    input.avatar_url.trim(),
                    requested_role,
                    relation,
                    input.device_name.trim(),
                    now
                ],
            )?;
        }
        let member = conn.query_row(
            "SELECT id, handle, display_name, avatar_url, role, relation, last_device, first_seen_at, last_seen_at
             FROM pm_users WHERE id = ?1",
            params![id],
            Self::read_member_row,
        )?;
        Ok(member)
    }

    pub fn list_members(&self) -> Result<Vec<PmMember>, PmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, handle, display_name, avatar_url, role, relation, last_device, first_seen_at, last_seen_at
             FROM pm_users
             ORDER BY CASE WHEN relation = 'owner' THEN 0 WHEN role = 'admin' THEN 1 ELSE 2 END,
                      last_seen_at DESC",
        )?;
        let rows = stmt
            .query_map([], Self::read_member_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn update_member_role(&self, id: &str, role: &str) -> Result<PmMember, PmError> {
        let norm_role = validate_enum(role, MEMBER_ROLES, "role")?;
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let current: Option<PmMember> = conn
            .query_row(
                "SELECT id, handle, display_name, avatar_url, role, relation, last_device, first_seen_at, last_seen_at
                 FROM pm_users WHERE id = ?1",
                params![id.trim()],
                Self::read_member_row,
            )
            .optional()?;
        let Some(existing) = current else {
            return Err(PmError::NotFound(format!("member '{id}' not found")));
        };
        if existing.relation == "owner" && norm_role != "admin" {
            return Err(PmError::InvalidInput(
                "cannot demote the host owner from admin role".into(),
            ));
        }
        conn.execute(
            "UPDATE pm_users SET role = ?2 WHERE id = ?1",
            params![existing.id, norm_role],
        )?;
        let updated = conn.query_row(
            "SELECT id, handle, display_name, avatar_url, role, relation, last_device, first_seen_at, last_seen_at
             FROM pm_users WHERE id = ?1",
            params![existing.id],
            Self::read_member_row,
        )?;
        Ok(updated)
    }
}
