//! 软件工程项目「测试用例库 + 测试轮次（Test Run）」管理服务。
//!
//! 设计原则（AI 原生 · 轻量无冗余）：
//! 1. **按需开启**：作为可选项目视图 `app_type = "testcase"`（标签「测试」），仅在研发/QA 项目启用，不污染日常待办或运营项目；
//! 2. **三层极简模型**：
//!    - 用例库（`project_test_cases`）：按 `module` 自动聚合成模块树，记录优先级（P0~P3）、类型、前置条件、`步骤 → 预期结果`、自动化方式与关联需求任务；
//!    - 测试轮次（`project_test_runs` + `project_test_run_items`）：按模块 / 优先级 / 失败重测一键拉起回归单，逐条记录 `passed / failed / blocked / skipped` 与证据，并实时回写用例最新状态；
//!    - 双向闭环：测试失败可一键生成看板缺陷卡片（自动填充前置条件、复现步骤、实际现象并回填 `bug_task_id`），支持一键唤醒项目负责人智能体生成用例或代跑回归。

use std::collections::BTreeMap;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post, put},
    Json, Router,
};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use astmora_core::runtime::TurnRequest;

use super::{models::*, ProjectEngine, ProjectStore};
use crate::http::ApiError;

fn now_ts() -> String {
    Utc::now().to_rfc3339()
}

fn short_id(prefix: &str) -> String {
    let raw = Uuid::new_v4().simple().to_string();
    format!("{prefix}_{}", &raw[..12])
}

fn bad_req(msg: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, msg)
}

fn not_found(msg: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, msg)
}

pub fn normalize_priority(raw: &str) -> String {
    match raw.trim().to_ascii_uppercase().as_str() {
        "P0" | "CRITICAL" | "URGENT" => "P0".to_owned(),
        "P1" | "HIGH" => "P1".to_owned(),
        "P2" | "MEDIUM" | "NORMAL" => "P2".to_owned(),
        "P3" | "LOW" => "P3".to_owned(),
        _ => "P1".to_owned(),
    }
}

pub fn normalize_case_type(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "functional" | "func" | "功能" => "functional".to_owned(),
        "api" | "接口" => "api".to_owned(),
        "e2e" | "ui" | "端到端" => "e2e".to_owned(),
        "unit" | "单测" => "unit".to_owned(),
        "security" | "sec" | "安全" => "security".to_owned(),
        "performance" | "perf" | "性能" => "performance".to_owned(),
        _ => "functional".to_owned(),
    }
}

pub fn normalize_automation(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "manual" | "手工" => "manual".to_owned(),
        "agent" | "ai" | "智能体" => "agent".to_owned(),
        "command" | "script" | "cmd" | "自动化" => "command".to_owned(),
        _ => "manual".to_owned(),
    }
}

pub fn normalize_run_result(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pending" | "untested" | "todo" => Ok("pending".to_owned()),
        "passed" | "pass" | "ok" => Ok("passed".to_owned()),
        "failed" | "fail" | "error" => Ok("failed".to_owned()),
        "blocked" | "block" => Ok("blocked".to_owned()),
        "skipped" | "skip" => Ok("skipped".to_owned()),
        other => Err(format!(
            "无效的测试结果状态 '{other}'（支持 pending / passed / failed / blocked / skipped）"
        )),
    }
}

fn normalize_module(raw: &str) -> String {
    let cleaned = raw
        .trim()
        .trim_matches('/')
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    if cleaned.is_empty() {
        "默认模块".to_owned()
    } else {
        cleaned
    }
}

// ---------------------------------------------------------------------------
// Data Models
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TestCaseStep {
    pub step: String,
    #[serde(default)]
    pub expected: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TestCase {
    pub id: String,
    pub project_id: String,
    pub seq_num: i64,
    pub code: String,
    pub module: String,
    pub title: String,
    pub priority: String,
    pub case_type: String,
    pub automation: String,
    pub automation_cmd: String,
    pub preconditions: String,
    pub steps: Vec<TestCaseStep>,
    pub tags: Vec<String>,
    pub linked_task_id: String,
    pub last_status: String,
    pub last_run_at: String,
    pub status: String,
    pub sort_order: i64,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TestModuleStat {
    pub name: String,
    pub total: i64,
    pub passed: i64,
    pub failed: i64,
    pub blocked: i64,
    pub untested: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TestSummary {
    pub total_cases: i64,
    pub p0_cases: i64,
    pub automated_cases: i64,
    pub passed_cases: i64,
    pub failed_cases: i64,
    pub blocked_cases: i64,
    pub untested_cases: i64,
    pub pass_rate: f64,
    pub open_runs: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TestRunSummary {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub description: String,
    pub environment: String,
    pub status: String,
    pub owner: String,
    pub linked_session_id: String,
    pub total: i64,
    pub passed: i64,
    pub failed: i64,
    pub blocked: i64,
    pub skipped: i64,
    pub pending: i64,
    pub pass_rate: f64,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TestRunItemView {
    pub id: String,
    pub run_id: String,
    pub case_id: String,
    pub code: String,
    pub module: String,
    pub title: String,
    pub priority: String,
    pub case_type: String,
    pub automation: String,
    pub automation_cmd: String,
    pub preconditions: String,
    pub steps: Vec<TestCaseStep>,
    pub linked_task_id: String,
    pub result: String,
    pub actual_result: String,
    pub evidence: String,
    pub executed_by: String,
    pub executed_at: String,
    pub bug_task_id: String,
    pub bug_task_seq: Option<i64>,
    pub bug_task_title: String,
    pub bug_task_completed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TestRunDetail {
    pub run: TestRunSummary,
    pub items: Vec<TestRunItemView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TestOverview {
    pub summary: TestSummary,
    pub modules: Vec<TestModuleStat>,
    pub cases: Vec<TestCase>,
    pub runs: Vec<TestRunSummary>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateTestCaseInput {
    #[serde(default)]
    pub module: String,
    pub title: String,
    #[serde(default)]
    pub priority: String,
    #[serde(default)]
    pub case_type: String,
    #[serde(default)]
    pub automation: String,
    #[serde(default)]
    pub automation_cmd: String,
    #[serde(default)]
    pub preconditions: String,
    #[serde(default)]
    pub steps: Vec<TestCaseStep>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub linked_task_id: String,
    #[serde(default)]
    pub created_by: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateTestCaseInput {
    pub module: Option<String>,
    pub title: Option<String>,
    pub priority: Option<String>,
    pub case_type: Option<String>,
    pub automation: Option<String>,
    pub automation_cmd: Option<String>,
    pub preconditions: Option<String>,
    pub steps: Option<Vec<TestCaseStep>>,
    pub tags: Option<Vec<String>>,
    pub linked_task_id: Option<String>,
    pub last_status: Option<String>,
    pub status: Option<String>,
    pub sort_order: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateTestRunInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub environment: String,
    #[serde(default)]
    pub owner: String,
    /// Explicit case IDs to include. If empty, selects active cases filtered by `module` / `priorities` / `only_failed_or_untested`.
    #[serde(default)]
    pub case_ids: Vec<String>,
    #[serde(default)]
    pub module: Option<String>,
    #[serde(default)]
    pub priorities: Vec<String>,
    #[serde(default)]
    pub only_failed_or_untested: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateTestRunInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub environment: Option<String>,
    pub status: Option<String>,
    pub owner: Option<String>,
    pub linked_session_id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RecordRunItemInput {
    pub result: String,
    #[serde(default)]
    pub actual_result: Option<String>,
    #[serde(default)]
    pub evidence: Option<String>,
    #[serde(default)]
    pub executed_by: Option<String>,
    #[serde(default)]
    pub bug_task_id: Option<String>,
}

// ---------------------------------------------------------------------------
// Schema & Store Implementation
// ---------------------------------------------------------------------------

pub(crate) fn init_schema_on(conn: &Connection) -> Result<(), String> {
    let has_legacy_issue_col: bool = conn
        .prepare("PRAGMA table_info(project_test_run_items)")
        .and_then(|mut stmt| {
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            Ok(rows.flatten().any(|col| col == "linked_issue_id"))
        })
        .unwrap_or(false);
    if has_legacy_issue_col {
        let _ = conn.execute_batch("DROP TABLE IF EXISTS project_test_run_items;");
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_test_cases (
             id TEXT PRIMARY KEY,
             project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
             seq_num INTEGER NOT NULL DEFAULT 1,
             code TEXT NOT NULL DEFAULT '',
             module TEXT NOT NULL DEFAULT '默认模块',
             title TEXT NOT NULL,
             priority TEXT NOT NULL DEFAULT 'P1',
             case_type TEXT NOT NULL DEFAULT 'functional',
             automation TEXT NOT NULL DEFAULT 'manual',
             automation_cmd TEXT NOT NULL DEFAULT '',
             preconditions TEXT NOT NULL DEFAULT '',
             steps_json TEXT NOT NULL DEFAULT '[]',
             tags_json TEXT NOT NULL DEFAULT '[]',
             linked_task_id TEXT NOT NULL DEFAULT '',
             last_status TEXT NOT NULL DEFAULT 'untested',
             last_run_at TEXT NOT NULL DEFAULT '',
             status TEXT NOT NULL DEFAULT 'active',
             sort_order INTEGER NOT NULL DEFAULT 0,
             created_by TEXT NOT NULL DEFAULT '你',
             created_at TEXT NOT NULL,
             updated_at TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_proj_tc_project
             ON project_test_cases(project_id, status, module, sort_order, seq_num);
         CREATE TABLE IF NOT EXISTS project_test_runs (
             id TEXT PRIMARY KEY,
             project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
             name TEXT NOT NULL,
             description TEXT NOT NULL DEFAULT '',
             environment TEXT NOT NULL DEFAULT 'dev',
             status TEXT NOT NULL DEFAULT 'open',
             owner TEXT NOT NULL DEFAULT '你',
             linked_session_id TEXT NOT NULL DEFAULT '',
             created_at TEXT NOT NULL,
             updated_at TEXT NOT NULL,
             completed_at TEXT NOT NULL DEFAULT ''
         );
         CREATE INDEX IF NOT EXISTS idx_proj_trun_project
             ON project_test_runs(project_id, created_at DESC);
         CREATE TABLE IF NOT EXISTS project_test_run_items (
             id TEXT PRIMARY KEY,
             run_id TEXT NOT NULL REFERENCES project_test_runs(id) ON DELETE CASCADE,
             project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
             case_id TEXT NOT NULL REFERENCES project_test_cases(id) ON DELETE CASCADE,
             result TEXT NOT NULL DEFAULT 'pending',
             actual_result TEXT NOT NULL DEFAULT '',
             evidence TEXT NOT NULL DEFAULT '',
             executed_by TEXT NOT NULL DEFAULT '',
             executed_at TEXT NOT NULL DEFAULT '',
             bug_task_id TEXT NOT NULL DEFAULT '',
             UNIQUE(run_id, case_id)
         );
         CREATE INDEX IF NOT EXISTS idx_proj_tri_run
             ON project_test_run_items(run_id, result);",
    )
    .map_err(|e| format!("init project testcases schema: {e}"))?;
    Ok(())
}

fn row_to_test_case(row: &Row<'_>) -> rusqlite::Result<TestCase> {
    let steps_raw: String = row.get(11)?;
    let tags_raw: String = row.get(12)?;
    let steps: Vec<TestCaseStep> = serde_json::from_str(&steps_raw).unwrap_or_default();
    let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
    Ok(TestCase {
        id: row.get(0)?,
        project_id: row.get(1)?,
        seq_num: row.get(2)?,
        code: row.get(3)?,
        module: row.get(4)?,
        title: row.get(5)?,
        priority: row.get(6)?,
        case_type: row.get(7)?,
        automation: row.get(8)?,
        automation_cmd: row.get(9)?,
        preconditions: row.get(10)?,
        steps,
        tags,
        linked_task_id: row.get(13)?,
        last_status: row.get(14)?,
        last_run_at: row.get(15)?,
        status: row.get(16)?,
        sort_order: row.get(17)?,
        created_by: row.get(18)?,
        created_at: row.get(19)?,
        updated_at: row.get(20)?,
    })
}

fn row_to_run_summary(row: &Row<'_>) -> rusqlite::Result<TestRunSummary> {
    let total: i64 = row.get(8)?;
    let passed: i64 = row.get(9)?;
    let failed: i64 = row.get(10)?;
    let blocked: i64 = row.get(11)?;
    let skipped: i64 = row.get(12)?;
    let pending: i64 = row.get(13)?;
    let pass_rate = if total > 0 {
        ((passed as f64) * 1000.0 / (total as f64)).round() / 10.0
    } else {
        0.0
    };
    Ok(TestRunSummary {
        id: row.get(0)?,
        project_id: row.get(1)?,
        name: row.get(2)?,
        description: row.get(3)?,
        environment: row.get(4)?,
        status: row.get(5)?,
        owner: row.get(6)?,
        linked_session_id: row.get(7)?,
        total,
        passed,
        failed,
        blocked,
        skipped,
        pending,
        pass_rate,
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
        completed_at: row.get(16)?,
    })
}

const SELECT_RUN_SUMMARY_SQL: &str = "
    SELECT r.id, r.project_id, r.name, r.description, r.environment, r.status, r.owner, r.linked_session_id,
           COUNT(i.id) AS total,
           COALESCE(SUM(CASE WHEN i.result = 'passed' THEN 1 ELSE 0 END), 0) AS passed,
           COALESCE(SUM(CASE WHEN i.result = 'failed' THEN 1 ELSE 0 END), 0) AS failed,
           COALESCE(SUM(CASE WHEN i.result = 'blocked' THEN 1 ELSE 0 END), 0) AS blocked,
           COALESCE(SUM(CASE WHEN i.result = 'skipped' THEN 1 ELSE 0 END), 0) AS skipped,
           COALESCE(SUM(CASE WHEN i.result = 'pending' THEN 1 ELSE 0 END), 0) AS pending,
           r.created_at, r.updated_at, r.completed_at
    FROM project_test_runs r
    LEFT JOIN project_test_run_items i ON i.run_id = r.id
";

impl ProjectStore {
    fn ensure_project_exists_conn(conn: &Connection, project_id: &str) -> Result<(), String> {
        let exists: Option<String> = conn
            .query_row(
                "SELECT id FROM projects WHERE id = ?1",
                params![project_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if exists.is_none() {
            return Err("项目不存在".to_owned());
        }
        Ok(())
    }

    fn insert_activity_conn(
        conn: &Connection,
        project_id: &str,
        task_id: &str,
        actor: &str,
        action_type: &str,
        summary: &str,
        detail: Value,
    ) {
        let _ = conn.execute(
            "INSERT INTO project_activities (id, project_id, task_id, actor, action_type, summary, detail_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                short_id("act"),
                project_id,
                task_id,
                if actor.trim().is_empty() { "你" } else { actor.trim() },
                action_type,
                summary,
                detail.to_string(),
                now_ts(),
            ],
        );
    }

    fn get_test_case_conn(
        conn: &Connection,
        project_id: &str,
        case_id: &str,
    ) -> Result<Option<TestCase>, String> {
        conn.query_row(
            "SELECT id, project_id, seq_num, code, module, title, priority, case_type, automation,
                    automation_cmd, preconditions, steps_json, tags_json, linked_task_id,
                    last_status, last_run_at, status, sort_order, created_by, created_at, updated_at
             FROM project_test_cases
             WHERE project_id = ?1 AND (id = ?2 OR UPPER(code) = UPPER(?2))",
            params![project_id, case_id.trim()],
            row_to_test_case,
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    fn get_run_summary_conn(
        conn: &Connection,
        project_id: &str,
        run_id: &str,
    ) -> Result<Option<TestRunSummary>, String> {
        let sql =
            format!("{SELECT_RUN_SUMMARY_SQL} WHERE r.project_id = ?1 AND r.id = ?2 GROUP BY r.id");
        conn.query_row(&sql, params![project_id, run_id], row_to_run_summary)
            .optional()
            .map_err(|e| e.to_string())
    }

    pub fn get_test_overview(
        &self,
        project_id: &str,
        include_archived: bool,
    ) -> Result<TestOverview, String> {
        let conn = self.shared_conn().lock().expect("projects db poisoned");
        Self::ensure_project_exists_conn(&conn, project_id)?;

        let sql = if include_archived {
            "SELECT id, project_id, seq_num, code, module, title, priority, case_type, automation,
                    automation_cmd, preconditions, steps_json, tags_json, linked_task_id,
                    last_status, last_run_at, status, sort_order, created_by, created_at, updated_at
             FROM project_test_cases
             WHERE project_id = ?1
             ORDER BY module ASC, sort_order ASC, seq_num ASC"
        } else {
            "SELECT id, project_id, seq_num, code, module, title, priority, case_type, automation,
                    automation_cmd, preconditions, steps_json, tags_json, linked_task_id,
                    last_status, last_run_at, status, sort_order, created_by, created_at, updated_at
             FROM project_test_cases
             WHERE project_id = ?1 AND status = 'active'
             ORDER BY module ASC, sort_order ASC, seq_num ASC"
        };
        let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
        let cases: Vec<TestCase> = stmt
            .query_map(params![project_id], row_to_test_case)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let mut mod_map: BTreeMap<String, TestModuleStat> = BTreeMap::new();
        let mut summary = TestSummary::default();
        for tc in &cases {
            if tc.status != "active" {
                continue;
            }
            summary.total_cases += 1;
            if tc.priority == "P0" {
                summary.p0_cases += 1;
            }
            if tc.automation != "manual" {
                summary.automated_cases += 1;
            }
            let entry = mod_map
                .entry(tc.module.clone())
                .or_insert_with(|| TestModuleStat {
                    name: tc.module.clone(),
                    ..Default::default()
                });
            entry.total += 1;
            match tc.last_status.as_str() {
                "passed" => {
                    summary.passed_cases += 1;
                    entry.passed += 1;
                }
                "failed" => {
                    summary.failed_cases += 1;
                    entry.failed += 1;
                }
                "blocked" => {
                    summary.blocked_cases += 1;
                    entry.blocked += 1;
                }
                _ => {
                    summary.untested_cases += 1;
                    entry.untested += 1;
                }
            }
        }
        if summary.total_cases > 0 {
            summary.pass_rate =
                ((summary.passed_cases as f64) * 1000.0 / (summary.total_cases as f64)).round()
                    / 10.0;
        }

        let run_sql = format!(
            "{SELECT_RUN_SUMMARY_SQL}
             WHERE r.project_id = ?1 {}
             GROUP BY r.id
             ORDER BY r.created_at DESC",
            if include_archived {
                ""
            } else {
                "AND r.status != 'archived'"
            }
        );
        let mut r_stmt = conn.prepare(&run_sql).map_err(|e| e.to_string())?;
        let runs: Vec<TestRunSummary> = r_stmt
            .query_map(params![project_id], row_to_run_summary)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        summary.open_runs = runs.iter().filter(|r| r.status == "open").count() as i64;

        Ok(TestOverview {
            summary,
            modules: mod_map.into_values().collect(),
            cases,
            runs,
        })
    }

    fn insert_single_test_case_conn(
        conn: &Connection,
        project_id: &str,
        input: CreateTestCaseInput,
    ) -> Result<TestCase, String> {
        let title = input.title.trim().to_owned();
        if title.is_empty() {
            return Err("测试用例标题不能为空".to_owned());
        }
        let module = normalize_module(&input.module);
        let priority = normalize_priority(&input.priority);
        let case_type = normalize_case_type(&input.case_type);
        let automation = normalize_automation(&input.automation);
        let created_by = if input.created_by.trim().is_empty() {
            "你".to_owned()
        } else {
            input.created_by.trim().to_owned()
        };
        let next_seq: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(seq_num), 0) + 1 FROM project_test_cases WHERE project_id = ?1",
                params![project_id],
                |r| r.get(0),
            )
            .unwrap_or(1);
        let code = format!("TC-{next_seq}");
        let next_sort: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM project_test_cases WHERE project_id = ?1 AND module = ?2",
                params![project_id, &module],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let clean_steps: Vec<TestCaseStep> = input
            .steps
            .into_iter()
            .filter(|s| !s.step.trim().is_empty() || !s.expected.trim().is_empty())
            .map(|s| TestCaseStep {
                step: s.step.trim().to_owned(),
                expected: s.expected.trim().to_owned(),
            })
            .collect();
        let clean_tags: Vec<String> = input
            .tags
            .into_iter()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
            .collect();
        let id = short_id("tc");
        let now = now_ts();
        conn.execute(
            "INSERT INTO project_test_cases (
                id, project_id, seq_num, code, module, title, priority, case_type, automation,
                automation_cmd, preconditions, steps_json, tags_json, linked_task_id,
                last_status, last_run_at, status, sort_order, created_by, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 'untested', '', 'active', ?15, ?16, ?17, ?17)",
            params![
                &id,
                project_id,
                next_seq,
                &code,
                &module,
                &title,
                &priority,
                &case_type,
                &automation,
                input.automation_cmd.trim(),
                input.preconditions.trim(),
                serde_json::to_string(&clean_steps).unwrap_or_else(|_| "[]".to_owned()),
                serde_json::to_string(&clean_tags).unwrap_or_else(|_| "[]".to_owned()),
                input.linked_task_id.trim(),
                next_sort,
                &created_by,
                &now,
            ],
        )
        .map_err(|e| e.to_string())?;

        Ok(TestCase {
            id,
            project_id: project_id.to_owned(),
            seq_num: next_seq,
            code,
            module,
            title,
            priority,
            case_type,
            automation,
            automation_cmd: input.automation_cmd.trim().to_owned(),
            preconditions: input.preconditions.trim().to_owned(),
            steps: clean_steps,
            tags: clean_tags,
            linked_task_id: input.linked_task_id.trim().to_owned(),
            last_status: "untested".to_owned(),
            last_run_at: String::new(),
            status: "active".to_owned(),
            sort_order: next_sort,
            created_by,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn create_test_case(
        &self,
        project_id: &str,
        input: CreateTestCaseInput,
    ) -> Result<TestCase, String> {
        let conn = self.shared_conn().lock().expect("projects db poisoned");
        Self::ensure_project_exists_conn(&conn, project_id)?;
        let actor = if input.created_by.trim().is_empty() {
            "你".to_owned()
        } else {
            input.created_by.trim().to_owned()
        };
        let created = Self::insert_single_test_case_conn(&conn, project_id, input)?;
        Self::insert_activity_conn(
            &conn,
            project_id,
            &created.linked_task_id,
            &actor,
            "testcase_create",
            &format!("新建测试用例 {}「{}」", created.code, created.title),
            json!({ "case_id": created.id, "code": created.code, "module": created.module }),
        );
        Ok(created)
    }

    pub fn batch_create_test_cases(
        &self,
        project_id: &str,
        items: Vec<CreateTestCaseInput>,
        actor: &str,
    ) -> Result<Vec<TestCase>, String> {
        if items.is_empty() {
            return Err("批量创建的用例列表不能为空".to_owned());
        }
        let conn = self.shared_conn().lock().expect("projects db poisoned");
        Self::ensure_project_exists_conn(&conn, project_id)?;
        let mut created = Vec::with_capacity(items.len());
        for mut item in items {
            if item.created_by.trim().is_empty() && !actor.trim().is_empty() {
                item.created_by = actor.trim().to_owned();
            }
            created.push(Self::insert_single_test_case_conn(&conn, project_id, item)?);
        }
        Self::insert_activity_conn(
            &conn,
            project_id,
            "",
            actor,
            "testcase_batch_create",
            &format!("批量新增了 {} 条测试用例", created.len()),
            json!({ "count": created.len() }),
        );
        Ok(created)
    }

    pub fn update_test_case(
        &self,
        project_id: &str,
        case_id: &str,
        input: UpdateTestCaseInput,
    ) -> Result<TestCase, String> {
        let conn = self.shared_conn().lock().expect("projects db poisoned");
        let cur = Self::get_test_case_conn(&conn, project_id, case_id)?
            .ok_or_else(|| "测试用例不存在".to_owned())?;

        let next_module = input
            .module
            .as_deref()
            .map(normalize_module)
            .unwrap_or(cur.module);
        let next_title = match input.title {
            Some(t) => {
                let trimmed = t.trim().to_owned();
                if trimmed.is_empty() {
                    return Err("测试用例标题不能为空".to_owned());
                }
                trimmed
            }
            None => cur.title,
        };
        let next_prio = input
            .priority
            .as_deref()
            .map(normalize_priority)
            .unwrap_or(cur.priority);
        let next_type = input
            .case_type
            .as_deref()
            .map(normalize_case_type)
            .unwrap_or(cur.case_type);
        let next_auto = input
            .automation
            .as_deref()
            .map(normalize_automation)
            .unwrap_or(cur.automation);
        let next_cmd = input
            .automation_cmd
            .map(|s| s.trim().to_owned())
            .unwrap_or(cur.automation_cmd);
        let next_pre = input
            .preconditions
            .map(|s| s.trim().to_owned())
            .unwrap_or(cur.preconditions);
        let next_steps = input
            .steps
            .map(|list| {
                list.into_iter()
                    .filter(|s| !s.step.trim().is_empty() || !s.expected.trim().is_empty())
                    .map(|s| TestCaseStep {
                        step: s.step.trim().to_owned(),
                        expected: s.expected.trim().to_owned(),
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or(cur.steps);
        let next_tags = input
            .tags
            .map(|list| {
                list.into_iter()
                    .map(|t| t.trim().to_owned())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or(cur.tags);
        let next_task = input
            .linked_task_id
            .map(|s| s.trim().to_owned())
            .unwrap_or(cur.linked_task_id);

        let now = now_ts();
        let (next_last_status, next_last_run_at) = match input.last_status.as_deref() {
            Some(raw) => {
                let norm = if raw.trim().eq_ignore_ascii_case("untested") {
                    "untested".to_owned()
                } else {
                    let r = normalize_run_result(raw)?;
                    if r == "pending" {
                        "untested".to_owned()
                    } else {
                        r
                    }
                };
                let ts = if norm == "untested" {
                    cur.last_run_at.clone()
                } else {
                    now.clone()
                };
                (norm, ts)
            }
            None => (cur.last_status, cur.last_run_at),
        };
        let next_status = match input.status.as_deref() {
            Some("archived") => "archived".to_owned(),
            Some("active") => "active".to_owned(),
            Some(other) => return Err(format!("无效的用例状态 '{other}'")),
            None => cur.status,
        };
        let next_sort = input.sort_order.unwrap_or(cur.sort_order);

        conn.execute(
            "UPDATE project_test_cases
             SET module = ?3, title = ?4, priority = ?5, case_type = ?6, automation = ?7,
                 automation_cmd = ?8, preconditions = ?9, steps_json = ?10, tags_json = ?11,
                 linked_task_id = ?12, last_status = ?13, last_run_at = ?14, status = ?15,
                 sort_order = ?16, updated_at = ?17
             WHERE project_id = ?1 AND id = ?2",
            params![
                project_id,
                &cur.id,
                &next_module,
                &next_title,
                &next_prio,
                &next_type,
                &next_auto,
                &next_cmd,
                &next_pre,
                serde_json::to_string(&next_steps).unwrap_or_else(|_| "[]".to_owned()),
                serde_json::to_string(&next_tags).unwrap_or_else(|_| "[]".to_owned()),
                &next_task,
                &next_last_status,
                &next_last_run_at,
                &next_status,
                next_sort,
                &now,
            ],
        )
        .map_err(|e| e.to_string())?;

        Self::get_test_case_conn(&conn, project_id, &cur.id)?
            .ok_or_else(|| "读取更新后的测试用例失败".to_owned())
    }

    pub fn delete_test_case(
        &self,
        project_id: &str,
        case_id: &str,
        force: bool,
        actor: &str,
    ) -> Result<(), String> {
        let conn = self.shared_conn().lock().expect("projects db poisoned");
        let cur = Self::get_test_case_conn(&conn, project_id, case_id)?
            .ok_or_else(|| "测试用例不存在".to_owned())?;
        if force {
            conn.execute(
                "DELETE FROM project_test_cases WHERE project_id = ?1 AND id = ?2",
                params![project_id, &cur.id],
            )
            .map_err(|e| e.to_string())?;
        } else {
            conn.execute(
                "UPDATE project_test_cases SET status = 'archived', updated_at = ?3 WHERE project_id = ?1 AND id = ?2",
                params![project_id, &cur.id, now_ts()],
            )
            .map_err(|e| e.to_string())?;
        }
        Self::insert_activity_conn(
            &conn,
            project_id,
            "",
            actor,
            if force {
                "testcase_delete"
            } else {
                "testcase_archive"
            },
            &format!(
                "{}测试用例 {}「{}」",
                if force { "删除" } else { "归档" },
                cur.code,
                cur.title
            ),
            json!({ "case_id": cur.id, "code": cur.code }),
        );
        Ok(())
    }

    pub fn export_test_cases(&self, project_id: &str, format: &str) -> Result<String, String> {
        let overview = self.get_test_overview(project_id, false)?;
        match format.trim().to_ascii_lowercase().as_str() {
            "md" | "markdown" => {
                let mut out = String::new();
                out.push_str("# 项目测试用例清单\n\n");
                out.push_str(&format!(
                    "- 用例总数：**{}**（P0：{}，自动化/AI：{}，最近通过率：{}%）\n\n",
                    overview.summary.total_cases,
                    overview.summary.p0_cases,
                    overview.summary.automated_cases,
                    overview.summary.pass_rate
                ));
                let mut cur_mod = String::new();
                for tc in &overview.cases {
                    if tc.module != cur_mod {
                        cur_mod = tc.module.clone();
                        out.push_str(&format!("## 模块：{cur_mod}\n\n"));
                    }
                    out.push_str(&format!(
                        "### {} [{}] {}（{} · {}）\n",
                        tc.code, tc.priority, tc.title, tc.case_type, tc.automation
                    ));
                    if !tc.preconditions.is_empty() {
                        out.push_str(&format!("- **前置条件**：{}\n", tc.preconditions));
                    }
                    if !tc.automation_cmd.is_empty() {
                        out.push_str(&format!("- **自动化命令**：`{}`\n", tc.automation_cmd));
                    }
                    if !tc.steps.is_empty() {
                        out.push_str("- **执行步骤与预期结果**：\n");
                        for (idx, st) in tc.steps.iter().enumerate() {
                            if st.expected.is_empty() {
                                out.push_str(&format!("  {}. {}\n", idx + 1, st.step));
                            } else {
                                out.push_str(&format!(
                                    "  {}. {} → **预期**：{}\n",
                                    idx + 1,
                                    st.step,
                                    st.expected
                                ));
                            }
                        }
                    }
                    out.push('\n');
                }
                Ok(out)
            }
            _ => serde_json::to_string_pretty(&overview.cases).map_err(|e| e.to_string()),
        }
    }

    pub fn import_test_cases_json(
        &self,
        project_id: &str,
        raw_json: &str,
        actor: &str,
    ) -> Result<usize, String> {
        let parsed: Value =
            serde_json::from_str(raw_json.trim()).map_err(|e| format!("JSON 格式无效: {e}"))?;
        let arr = if let Some(a) = parsed.as_array() {
            a.clone()
        } else if let Some(a) = parsed.get("cases").and_then(Value::as_array) {
            a.clone()
        } else {
            return Err("导入 JSON 须为用例数组 `[...]` 或 `{\"cases\": [...]}`".to_owned());
        };
        let mut inputs = Vec::with_capacity(arr.len());
        for item in arr {
            let inp: CreateTestCaseInput =
                serde_json::from_value(item).map_err(|e| format!("解析用例项失败: {e}"))?;
            if !inp.title.trim().is_empty() {
                inputs.push(inp);
            }
        }
        if inputs.is_empty() {
            return Ok(0);
        }
        let created = self.batch_create_test_cases(project_id, inputs, actor)?;
        Ok(created.len())
    }

    pub fn create_test_run(
        &self,
        project_id: &str,
        input: CreateTestRunInput,
    ) -> Result<TestRunDetail, String> {
        let name = input.name.trim().to_owned();
        if name.is_empty() {
            return Err("测试轮次名称不能为空".to_owned());
        }
        let env = if input.environment.trim().is_empty() {
            "dev".to_owned()
        } else {
            input.environment.trim().to_owned()
        };
        let owner = if input.owner.trim().is_empty() {
            "你".to_owned()
        } else {
            input.owner.trim().to_owned()
        };

        let run_id = short_id("trun");
        {
            let conn = self.shared_conn().lock().expect("projects db poisoned");
            Self::ensure_project_exists_conn(&conn, project_id)?;

            let selected_ids: Vec<String> = if !input.case_ids.is_empty() {
                let mut valid = Vec::new();
                for raw_id in &input.case_ids {
                    if let Some(tc) = Self::get_test_case_conn(&conn, project_id, raw_id)? {
                        if !valid.contains(&tc.id) {
                            valid.push(tc.id);
                        }
                    }
                }
                valid
            } else {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, module, priority, last_status
                         FROM project_test_cases
                         WHERE project_id = ?1 AND status = 'active'
                         ORDER BY module ASC, sort_order ASC, seq_num ASC",
                    )
                    .map_err(|e| e.to_string())?;
                let norm_prios: Vec<String> = input
                    .priorities
                    .iter()
                    .map(|p| normalize_priority(p))
                    .collect();
                let mod_filter = input
                    .module
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let rows = stmt
                    .query_map(params![project_id], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    })
                    .map_err(|e| e.to_string())?;
                let mut matched = Vec::new();
                for row in rows.flatten() {
                    let (cid, cmod, cprio, clast) = row;
                    if let Some(mf) = mod_filter {
                        if cmod != mf && !cmod.starts_with(&format!("{mf}/")) {
                            continue;
                        }
                    }
                    if !norm_prios.is_empty() && !norm_prios.contains(&cprio) {
                        continue;
                    }
                    if input.only_failed_or_untested
                        && !matches!(clast.as_str(), "failed" | "blocked" | "untested")
                    {
                        continue;
                    }
                    matched.push(cid);
                }
                matched
            };

            if selected_ids.is_empty() {
                return Err("未匹配到任何可用测试用例，请先新建用例或放宽筛选条件".to_owned());
            }

            let now = now_ts();
            conn.execute(
                "INSERT INTO project_test_runs (
                    id, project_id, name, description, environment, status, owner, linked_session_id,
                    created_at, updated_at, completed_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'open', ?6, '', ?7, ?7, '')",
                params![
                    &run_id,
                    project_id,
                    &name,
                    input.description.trim(),
                    &env,
                    &owner,
                    &now,
                ],
            )
            .map_err(|e| e.to_string())?;

            for cid in &selected_ids {
                conn.execute(
                    "INSERT OR IGNORE INTO project_test_run_items (
                        id, run_id, project_id, case_id, result, actual_result, evidence,
                        executed_by, executed_at, bug_task_id
                     ) VALUES (?1, ?2, ?3, ?4, 'pending', '', '', '', '', '')",
                    params![short_id("tri"), &run_id, project_id, cid],
                )
                .map_err(|e| e.to_string())?;
            }

            Self::insert_activity_conn(
                &conn,
                project_id,
                "",
                &owner,
                "testrun_create",
                &format!(
                    "发起测试轮次「{}」（共 {} 条用例）",
                    name,
                    selected_ids.len()
                ),
                json!({ "run_id": run_id, "count": selected_ids.len(), "environment": env }),
            );
        }

        self.get_test_run_detail(project_id, &run_id)
    }

    pub fn get_test_run_detail(
        &self,
        project_id: &str,
        run_id: &str,
    ) -> Result<TestRunDetail, String> {
        let conn = self.shared_conn().lock().expect("projects db poisoned");
        let run = Self::get_run_summary_conn(&conn, project_id, run_id)?
            .ok_or_else(|| "测试轮次不存在".to_owned())?;

        let mut stmt = conn
            .prepare(
                "SELECT i.id, i.run_id, i.case_id, c.code, c.module, c.title, c.priority,
                        c.case_type, c.automation, c.automation_cmd, c.preconditions,
                        c.steps_json, c.linked_task_id,
                        i.result, i.actual_result, i.evidence, i.executed_by, i.executed_at,
                        i.bug_task_id, bt.seq, COALESCE(bt.title, ''), COALESCE(bt.completed, 0)
                 FROM project_test_run_items i
                 JOIN project_test_cases c ON c.id = i.case_id
                 LEFT JOIN project_tasks bt ON bt.id = i.bug_task_id
                 WHERE i.run_id = ?1 AND i.project_id = ?2
                 ORDER BY c.module ASC, c.sort_order ASC, c.seq_num ASC",
            )
            .map_err(|e| e.to_string())?;
        let items = stmt
            .query_map(params![run_id, project_id], |row| {
                let steps_raw: String = row.get(11)?;
                let steps: Vec<TestCaseStep> = serde_json::from_str(&steps_raw).unwrap_or_default();
                let bug_done: i64 = row.get(21)?;
                Ok(TestRunItemView {
                    id: row.get(0)?,
                    run_id: row.get(1)?,
                    case_id: row.get(2)?,
                    code: row.get(3)?,
                    module: row.get(4)?,
                    title: row.get(5)?,
                    priority: row.get(6)?,
                    case_type: row.get(7)?,
                    automation: row.get(8)?,
                    automation_cmd: row.get(9)?,
                    preconditions: row.get(10)?,
                    steps,
                    linked_task_id: row.get(12)?,
                    result: row.get(13)?,
                    actual_result: row.get(14)?,
                    evidence: row.get(15)?,
                    executed_by: row.get(16)?,
                    executed_at: row.get(17)?,
                    bug_task_id: row.get(18)?,
                    bug_task_seq: row.get(19)?,
                    bug_task_title: row.get(20)?,
                    bug_task_completed: bug_done != 0,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        Ok(TestRunDetail { run, items })
    }

    pub fn update_test_run(
        &self,
        project_id: &str,
        run_id: &str,
        input: UpdateTestRunInput,
    ) -> Result<TestRunSummary, String> {
        let conn = self.shared_conn().lock().expect("projects db poisoned");
        let cur = Self::get_run_summary_conn(&conn, project_id, run_id)?
            .ok_or_else(|| "测试轮次不存在".to_owned())?;
        let next_name = match input.name {
            Some(n) => {
                let trimmed = n.trim().to_owned();
                if trimmed.is_empty() {
                    return Err("测试轮次名称不能为空".to_owned());
                }
                trimmed
            }
            None => cur.name,
        };
        let next_desc = input
            .description
            .map(|s| s.trim().to_owned())
            .unwrap_or(cur.description);
        let next_env = input
            .environment
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or(cur.environment);
        let next_owner = input
            .owner
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or(cur.owner);
        let next_session = input
            .linked_session_id
            .map(|s| s.trim().to_owned())
            .unwrap_or(cur.linked_session_id);
        let now = now_ts();
        let (next_status, next_completed_at) = match input.status.as_deref() {
            Some("completed") => (
                "completed".to_owned(),
                if cur.completed_at.is_empty() {
                    now.clone()
                } else {
                    cur.completed_at
                },
            ),
            Some("open") => ("open".to_owned(), String::new()),
            Some("archived") => ("archived".to_owned(), cur.completed_at),
            Some(other) => return Err(format!("无效的测试轮次状态 '{other}'")),
            None => (cur.status, cur.completed_at),
        };

        conn.execute(
            "UPDATE project_test_runs
             SET name = ?3, description = ?4, environment = ?5, status = ?6,
                 owner = ?7, linked_session_id = ?8, updated_at = ?9, completed_at = ?10
             WHERE project_id = ?1 AND id = ?2",
            params![
                project_id,
                run_id,
                &next_name,
                &next_desc,
                &next_env,
                &next_status,
                &next_owner,
                &next_session,
                &now,
                &next_completed_at,
            ],
        )
        .map_err(|e| e.to_string())?;

        Self::get_run_summary_conn(&conn, project_id, run_id)?
            .ok_or_else(|| "读取更新后的测试轮次失败".to_owned())
    }

    pub fn delete_test_run(&self, project_id: &str, run_id: &str) -> Result<(), String> {
        let conn = self.shared_conn().lock().expect("projects db poisoned");
        let affected = conn
            .execute(
                "DELETE FROM project_test_runs WHERE project_id = ?1 AND id = ?2",
                params![project_id, run_id],
            )
            .map_err(|e| e.to_string())?;
        if affected == 0 {
            return Err("测试轮次不存在".to_owned());
        }
        Ok(())
    }

    pub fn record_test_run_item(
        &self,
        project_id: &str,
        run_id: &str,
        case_ref: &str,
        input: RecordRunItemInput,
    ) -> Result<TestRunItemView, String> {
        let norm_result = normalize_run_result(&input.result)?;
        let (resolved_case_id, tc_code, tc_title, exec_actor, bug_ids_to_close) = {
            let conn = self.shared_conn().lock().expect("projects db poisoned");
            let tc = Self::get_test_case_conn(&conn, project_id, case_ref)?
                .ok_or_else(|| "测试用例不存在".to_owned())?;
            let existing: Option<(String, String, String)> = conn
                .query_row(
                    "SELECT actual_result, evidence, bug_task_id
                     FROM project_test_run_items
                     WHERE run_id = ?1 AND project_id = ?2 AND case_id = ?3",
                    params![run_id, project_id, &tc.id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((cur_actual, cur_evidence, cur_bug)) = existing else {
                return Err("该用例不在当前测试轮次中".to_owned());
            };

            let next_actual = input
                .actual_result
                .map(|s| s.trim().to_owned())
                .unwrap_or(cur_actual);
            let next_evidence = input
                .evidence
                .map(|s| s.trim().to_owned())
                .unwrap_or(cur_evidence);
            let next_bug = input
                .bug_task_id
                .map(|s| s.trim().to_owned())
                .unwrap_or(cur_bug);
            let actor = input
                .executed_by
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("你")
                .to_owned();
            let now = now_ts();
            let exec_at = if norm_result == "pending" {
                String::new()
            } else {
                now.clone()
            };

            conn.execute(
                "UPDATE project_test_run_items
                 SET result = ?4, actual_result = ?5, evidence = ?6,
                     executed_by = ?7, executed_at = ?8, bug_task_id = ?9
                 WHERE run_id = ?1 AND project_id = ?2 AND case_id = ?3",
                params![
                    run_id,
                    project_id,
                    &tc.id,
                    &norm_result,
                    &next_actual,
                    &next_evidence,
                    if norm_result == "pending" { "" } else { &actor },
                    &exec_at,
                    &next_bug,
                ],
            )
            .map_err(|e| e.to_string())?;

            if norm_result != "pending" {
                conn.execute(
                    "UPDATE project_test_cases
                     SET last_status = ?3, last_run_at = ?4, updated_at = ?4
                     WHERE project_id = ?1 AND id = ?2",
                    params![project_id, &tc.id, &norm_result, &now],
                )
                .map_err(|e| e.to_string())?;
            }
            conn.execute(
                "UPDATE project_test_runs SET updated_at = ?3 WHERE project_id = ?1 AND id = ?2",
                params![project_id, run_id, &now],
            )
            .map_err(|e| e.to_string())?;

            if norm_result == "failed" || norm_result == "blocked" {
                Self::insert_activity_conn(
                    &conn,
                    project_id,
                    &next_bug,
                    &actor,
                    "testcase_fail",
                    &format!(
                        "用例 {}「{}」执行结果：{}",
                        tc.code,
                        tc.title,
                        if norm_result == "failed" {
                            "失败"
                        } else {
                            "阻塞"
                        }
                    ),
                    json!({
                        "run_id": run_id,
                        "case_id": tc.id,
                        "code": tc.code,
                        "result": norm_result,
                        "actual_result": next_actual,
                    }),
                );
            }

            let mut bug_ids: Vec<String> = Vec::new();
            if norm_result == "passed" {
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT DISTINCT bug_task_id
                     FROM project_test_run_items
                     WHERE project_id = ?1 AND case_id = ?2 AND TRIM(bug_task_id) <> ''",
                ) {
                    if let Ok(rows) =
                        stmt.query_map(params![project_id, &tc.id], |r| r.get::<_, String>(0))
                    {
                        for bid in rows.flatten() {
                            let trimmed = bid.trim().to_owned();
                            if !trimmed.is_empty() && !bug_ids.contains(&trimmed) {
                                bug_ids.push(trimmed);
                            }
                        }
                    }
                }
            }

            (tc.id, tc.code, tc.title, actor, bug_ids)
        };

        // 用例回归复测翻绿时，自动将该用例历史关联的未完成看板缺陷卡标记完成并归入「已上线/已完成」分栏。
        if norm_result == "passed" && !bug_ids_to_close.is_empty() {
            let done_list_id = self.get_snapshot(project_id, false).ok().and_then(|snap| {
                let done_names = ["已上线", "已完成", "已关闭", "Done"];
                done_names
                    .iter()
                    .find_map(|cand| {
                        snap.lists
                            .iter()
                            .find(|l| l.status == "active" && l.name.contains(cand))
                            .map(|l| l.id.clone())
                    })
                    .or_else(|| {
                        snap.lists
                            .iter()
                            .rev()
                            .find(|l| l.status == "active")
                            .map(|l| l.id.clone())
                    })
            });

            for bug_tid in &bug_ids_to_close {
                if let Ok(td) = self.get_task_detail(bug_tid) {
                    if td.task.project_id == project_id && !td.task.completed {
                        let _ = self.update_task(
                            bug_tid,
                            UpdateTaskInput {
                                list_id: done_list_id.clone(),
                                completed: Some(true),
                                finish_status: Some("finished".to_owned()),
                                progress: Some(100),
                                actor: Some(exec_actor.clone()),
                                ..Default::default()
                            },
                        );
                        let _ = self.add_comment(
                            bug_tid,
                            &exec_actor,
                            &format!(
                                "✅ 关联测试用例 {}「{}」在测试轮次 `{}` 中复测通过，缺陷卡自动收口归档。",
                                tc_code, tc_title, run_id
                            ),
                        );
                    }
                }
            }
        }

        let detail = self.get_test_run_detail(project_id, run_id)?;
        detail
            .items
            .into_iter()
            .find(|i| i.case_id == resolved_case_id)
            .ok_or_else(|| "读取更新后的轮次用例项失败".to_owned())
    }

    /// 一键将失败测试用例转化为项目看板缺陷任务（自动带入前置条件、步骤、预期与实际现象，并回写关联）。
    pub fn create_bug_from_test_case(
        &self,
        project_id: &str,
        case_ref: &str,
        run_id: Option<&str>,
        actual_result: Option<&str>,
        evidence: Option<&str>,
        actor: &str,
    ) -> Result<ProjectTask, String> {
        let snap = self.get_snapshot(project_id, false)?;
        let tc = {
            let conn = self.shared_conn().lock().expect("projects db poisoned");
            Self::get_test_case_conn(&conn, project_id, case_ref)?
                .ok_or_else(|| "测试用例不存在".to_owned())?
        };

        let preferred_names = ["新提交", "待回归", "缺陷", "本轮待办", "待办"];
        let target_list_id = preferred_names
            .iter()
            .find_map(|cand| {
                snap.lists
                    .iter()
                    .find(|l| l.status == "active" && l.name.contains(cand))
                    .map(|l| l.id.clone())
            })
            .or_else(|| {
                snap.lists
                    .iter()
                    .find(|l| l.status == "active")
                    .map(|l| l.id.clone())
            })
            .ok_or_else(|| "当前项目尚无可用看板分栏，无法创建缺陷卡片".to_owned())?;

        let bug_tags: Vec<String> = snap
            .project
            .meta
            .tags
            .iter()
            .filter(|t| {
                let lower = t.name.to_ascii_lowercase();
                t.id == "t_bug"
                    || t.id == "tb_p0"
                    || lower.contains("bug")
                    || t.name.contains("缺陷")
                    || (tc.priority == "P0"
                        && (t.name.contains("高风险") || t.name.contains("阻塞")))
            })
            .map(|t| t.id.clone())
            .collect();

        let task_prio = match tc.priority.as_str() {
            "P0" => "very-high",
            "P1" => "high",
            "P2" => "normal",
            _ => "low",
        };

        let mut desc = format!(
            "### 关联测试用例\n- **用例编号**：`{}`\n- **所属模块**：`{}`\n- **用例标题**：{}\n",
            tc.code, tc.module, tc.title
        );
        if let Some(rid) = run_id.filter(|s| !s.trim().is_empty()) {
            desc.push_str(&format!("- **来源测试轮次**：`{rid}`\n"));
        }
        if !tc.preconditions.is_empty() {
            desc.push_str(&format!("\n### 前置条件\n{}\n", tc.preconditions));
        }
        if !tc.steps.is_empty() {
            desc.push_str("\n### 复现步骤与预期结果\n");
            for (idx, st) in tc.steps.iter().enumerate() {
                if st.expected.is_empty() {
                    desc.push_str(&format!("{}. {}\n", idx + 1, st.step));
                } else {
                    desc.push_str(&format!(
                        "{}. {}\n   - **预期结果**：{}\n",
                        idx + 1,
                        st.step,
                        st.expected
                    ));
                }
            }
        }
        if let Some(act) = actual_result.map(str::trim).filter(|s| !s.is_empty()) {
            desc.push_str(&format!("\n### 实际现象 / 失败原因\n{act}\n"));
        }
        if let Some(ev) = evidence.map(str::trim).filter(|s| !s.is_empty()) {
            desc.push_str(&format!("\n### 日志 / 截图证据\n```\n{ev}\n```\n"));
        }

        let bug_title = format!("【缺陷 · {}】{}", tc.code, tc.title);
        let owner = if !snap.project.owner_agent_id.trim().is_empty() {
            snap.project.owner_agent_id.clone()
        } else if actor.trim().is_empty() {
            "你".to_owned()
        } else {
            actor.trim().to_owned()
        };

        let created_bug = self.create_task(
            project_id,
            CreateTaskInput {
                list_id: target_list_id,
                parent_id: String::new(),
                title: bug_title,
                description: desc,
                priority: task_prio.to_owned(),
                owner,
                participants: Vec::new(),
                start_date: String::new(),
                due_date: String::new(),
                plan_hours: 0.0,
                tags: bug_tags,
                custom_values: BTreeMap::new(),
                linked_agent_id: snap.project.owner_agent_id.clone(),
                kind: "problem".to_owned(),
                workflow_status: "open".to_owned(),
                source: if actor.trim().is_empty() {
                    "testcase".to_owned()
                } else {
                    actor.trim().to_owned()
                },
                handler: snap.project.owner_agent_id.clone(),
                window_id: String::new(),
                note: String::new(),
            },
        )?;

        {
            let conn = self.shared_conn().lock().expect("projects db poisoned");
            let now = now_ts();
            conn.execute(
                "UPDATE project_test_cases
                 SET last_status = 'failed', last_run_at = ?3, updated_at = ?3
                 WHERE project_id = ?1 AND id = ?2",
                params![project_id, &tc.id, &now],
            )
            .map_err(|e| e.to_string())?;

            if let Some(rid) = run_id.map(str::trim).filter(|s| !s.is_empty()) {
                let _ = conn.execute(
                    "UPDATE project_test_run_items
                     SET result = 'failed',
                         actual_result = CASE WHEN ?4 != '' THEN ?4 ELSE actual_result END,
                         evidence = CASE WHEN ?5 != '' THEN ?5 ELSE evidence END,
                         bug_task_id = ?6,
                         executed_by = CASE WHEN executed_by = '' THEN ?7 ELSE executed_by END,
                         executed_at = ?8
                     WHERE run_id = ?1 AND project_id = ?2 AND case_id = ?3",
                    params![
                        rid,
                        project_id,
                        &tc.id,
                        actual_result.unwrap_or("").trim(),
                        evidence.unwrap_or("").trim(),
                        &created_bug.id,
                        if actor.trim().is_empty() {
                            "你"
                        } else {
                            actor.trim()
                        },
                        &now,
                    ],
                );
            }
        }

        Ok(created_bug)
    }
}

// ---------------------------------------------------------------------------
// HTTP Router & AI Dispatch Endpoints
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct OverviewQuery {
    #[serde(default)]
    include_archived: bool,
}

#[derive(Debug, Default, Deserialize)]
struct DeleteCaseQuery {
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Default, Deserialize)]
struct ExportCasesQuery {
    #[serde(default = "default_json_fmt")]
    format: String,
}

fn default_json_fmt() -> String {
    "json".to_owned()
}

#[derive(Debug, Default, Deserialize)]
struct BatchCreateCasesReq {
    cases: Vec<CreateTestCaseInput>,
}

#[derive(Debug, Deserialize)]
struct ImportCasesReq {
    data: String,
}

#[derive(Debug, Default, Deserialize)]
struct CreateBugReq {
    #[serde(default)]
    actual_result: Option<String>,
    #[serde(default)]
    evidence: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct AiGenerateCasesReq {
    #[serde(default)]
    module: Option<String>,
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default)]
    focus_prompt: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct DispatchRunReq {
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    extra_instructions: Option<String>,
}

pub fn testcase_router() -> Router<ProjectEngine> {
    Router::new()
        .route("/{id}/test-overview", get(http_get_test_overview))
        .route("/{id}/test-cases", post(http_create_test_case))
        .route("/{id}/test-cases/batch", post(http_batch_create_test_cases))
        .route("/{id}/test-cases/export", get(http_export_test_cases))
        .route("/{id}/test-cases/import", post(http_import_test_cases))
        .route("/{id}/test-cases/ai-generate", post(http_ai_generate_cases))
        .route(
            "/{id}/test-cases/{case_id}",
            put(http_update_test_case).delete(http_delete_test_case),
        )
        .route(
            "/{id}/test-cases/{case_id}/bug",
            post(http_create_bug_from_case),
        )
        .route("/{id}/test-runs", post(http_create_test_run))
        .route(
            "/{id}/test-runs/{run_id}",
            get(http_get_test_run)
                .put(http_update_test_run)
                .delete(http_delete_test_run),
        )
        .route(
            "/{id}/test-runs/{run_id}/items/{case_id}",
            put(http_record_run_item),
        )
        .route(
            "/{id}/test-runs/{run_id}/items/{case_id}/bug",
            post(http_create_bug_from_run_item),
        )
        .route(
            "/{id}/test-runs/{run_id}/dispatch",
            post(http_dispatch_test_run),
        )
}

async fn http_get_test_overview(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Query(q): Query<OverviewQuery>,
) -> Result<Json<Value>, ApiError> {
    let ov = engine
        .store
        .get_test_overview(&id, q.include_archived)
        .map_err(bad_req)?;
    Ok(Json(serde_json::to_value(ov).unwrap_or_else(|_| json!({}))))
}

async fn http_create_test_case(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<CreateTestCaseInput>,
) -> Result<Json<Value>, ApiError> {
    let created = engine.store.create_test_case(&id, req).map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(created).unwrap_or_else(|_| json!({})),
    ))
}

async fn http_batch_create_test_cases(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<BatchCreateCasesReq>,
) -> Result<Json<Value>, ApiError> {
    let created = engine
        .store
        .batch_create_test_cases(&id, req.cases, "你")
        .map_err(bad_req)?;
    Ok(Json(json!({
        "ok": true,
        "count": created.len(),
        "cases": created,
    })))
}

async fn http_update_test_case(
    State(engine): State<ProjectEngine>,
    Path((id, case_id)): Path<(String, String)>,
    Json(req): Json<UpdateTestCaseInput>,
) -> Result<Json<Value>, ApiError> {
    let updated = engine
        .store
        .update_test_case(&id, &case_id, req)
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(updated).unwrap_or_else(|_| json!({})),
    ))
}

async fn http_delete_test_case(
    State(engine): State<ProjectEngine>,
    Path((id, case_id)): Path<(String, String)>,
    Query(q): Query<DeleteCaseQuery>,
) -> Result<Json<Value>, ApiError> {
    engine
        .store
        .delete_test_case(&id, &case_id, q.force, "你")
        .map_err(bad_req)?;
    Ok(Json(json!({ "ok": true })))
}

async fn http_export_test_cases(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Query(q): Query<ExportCasesQuery>,
) -> Result<Json<Value>, ApiError> {
    let data = engine
        .store
        .export_test_cases(&id, &q.format)
        .map_err(bad_req)?;
    Ok(Json(json!({
        "format": q.format,
        "data": data,
    })))
}

async fn http_import_test_cases(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<ImportCasesReq>,
) -> Result<Json<Value>, ApiError> {
    let count = engine
        .store
        .import_test_cases_json(&id, &req.data, "你")
        .map_err(bad_req)?;
    Ok(Json(json!({
        "ok": true,
        "imported": count,
    })))
}

async fn http_create_bug_from_case(
    State(engine): State<ProjectEngine>,
    Path((id, case_id)): Path<(String, String)>,
    Json(req): Json<CreateBugReq>,
) -> Result<Json<Value>, ApiError> {
    let bug = engine
        .store
        .create_bug_from_test_case(
            &id,
            &case_id,
            None,
            req.actual_result.as_deref(),
            req.evidence.as_deref(),
            "你",
        )
        .map_err(bad_req)?;
    engine.notify_autonomy(&bug, "你", false);
    Ok(Json(json!({ "ok": true, "task": bug })))
}

async fn http_create_test_run(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<CreateTestRunInput>,
) -> Result<Json<Value>, ApiError> {
    let created = engine.store.create_test_run(&id, req).map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(created).unwrap_or_else(|_| json!({})),
    ))
}

async fn http_get_test_run(
    State(engine): State<ProjectEngine>,
    Path((id, run_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let detail = engine
        .store
        .get_test_run_detail(&id, &run_id)
        .map_err(not_found)?;
    Ok(Json(
        serde_json::to_value(detail).unwrap_or_else(|_| json!({})),
    ))
}

async fn http_update_test_run(
    State(engine): State<ProjectEngine>,
    Path((id, run_id)): Path<(String, String)>,
    Json(req): Json<UpdateTestRunInput>,
) -> Result<Json<Value>, ApiError> {
    let updated = engine
        .store
        .update_test_run(&id, &run_id, req)
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(updated).unwrap_or_else(|_| json!({})),
    ))
}

async fn http_delete_test_run(
    State(engine): State<ProjectEngine>,
    Path((id, run_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    engine
        .store
        .delete_test_run(&id, &run_id)
        .map_err(bad_req)?;
    Ok(Json(json!({ "ok": true })))
}

async fn http_record_run_item(
    State(engine): State<ProjectEngine>,
    Path((id, run_id, case_id)): Path<(String, String, String)>,
    Json(req): Json<RecordRunItemInput>,
) -> Result<Json<Value>, ApiError> {
    let item = engine
        .store
        .record_test_run_item(&id, &run_id, &case_id, req)
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(item).unwrap_or_else(|_| json!({})),
    ))
}

async fn http_create_bug_from_run_item(
    State(engine): State<ProjectEngine>,
    Path((id, run_id, case_id)): Path<(String, String, String)>,
    Json(req): Json<CreateBugReq>,
) -> Result<Json<Value>, ApiError> {
    let bug = engine
        .store
        .create_bug_from_test_case(
            &id,
            &case_id,
            Some(&run_id),
            req.actual_result.as_deref(),
            req.evidence.as_deref(),
            "你",
        )
        .map_err(bad_req)?;
    engine.notify_autonomy(&bug, "你", false);
    Ok(Json(json!({ "ok": true, "task": bug })))
}

async fn http_ai_generate_cases(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<AiGenerateCasesReq>,
) -> Result<Json<Value>, ApiError> {
    let runtime = engine
        .runtime
        .as_ref()
        .ok_or_else(|| bad_req("项目引擎未挂载智能体运行时"))?
        .clone();
    let snap = engine.store.get_snapshot(&id, false).map_err(not_found)?;
    let owner_id = snap.project.owner_agent_id.trim().to_owned();
    if owner_id.is_empty() {
        return Err(bad_req(
            "该项目尚未绑定项目负责人，请先点击顶部「创建项目负责人」",
        ));
    }
    let _ = runtime
        .agents()
        .get(&owner_id)
        .map_err(|e| bad_req(format!("负责人智能体 '{owner_id}' 不存在: {e}")))?;

    let scope_note = match (
        req.module
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        req.task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(m), Some(tid)) => format!("重点聚焦模块 `{m}` 与需求任务 `{tid}`"),
        (Some(m), None) => format!("重点聚焦模块 `{m}`"),
        (None, Some(tid)) => format!("重点围绕需求任务 `{tid}`"),
        (None, None) => "覆盖本项目的核心业务主链路、关键异常边界与权限/数据一致性".to_owned(),
    };
    let extra = req
        .focus_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("\n- 用户补充要求：{s}"))
        .unwrap_or_default();

    let title = format!("AI 生成用例 · {}", snap.project.name.trim());
    let (session, _) = runtime
        .create_chat_session_with_options(&owner_id, Some(&title), false)
        .await
        .map_err(|e| bad_req(format!("创建生成用例会话失败: {e}")))?;
    let session_id = session.id.clone();

    let prompt = format!(
        r#"请为项目「{proj_name}」（`project_id: {pid}`，目录：`{ws}`）设计并落库一批高质量、可复用的结构化测试用例。

## 本次生成范围
- 范围要求：{scope_note}{extra}

## 执行步骤
1. 先调用 `activate_tools(groups=["project"])` 挂载项目测试工具 `project_testcase` 与 `project_overview`。
2. 调用 `project_testcase(action="overview", project_id="{pid}")` 查看已存在的模块与用例，避免重复创建；按需阅读相关源码/接口或看板任务。
3. 调用 `project_testcase(action="batch_create", project_id="{pid}", cases=[...])` 一次性写入设计好的用例（每条包含清晰的 `module`、`title`、`priority` P0/P1/P2、`case_type`、`automation`、`automation_cmd` 如可自动跑单测/脚本、`preconditions` 以及分步 `steps: [{{"step": "...", "expected": "..."}}]`）。
4. 完成后输出简明的模块覆盖汇总。"#,
        proj_name = snap.project.name.trim(),
        pid = id,
        ws = if snap.project.workspace_dir.trim().is_empty() {
            "(未绑定目录)"
        } else {
            snap.project.workspace_dir.trim()
        },
        scope_note = scope_note,
        extra = extra,
    );

    let turn_req = TurnRequest {
        agent_id: owner_id.clone(),
        session_id: session_id.clone(),
        message: prompt,
        images: Vec::new(),
        model_override: None,
    };
    let owner_log = owner_id.clone();
    tokio::spawn(async move {
        if let Err(err) = runtime.run_turn(turn_req, None).await {
            tracing::warn!(
                agent_id = %owner_log,
                session_id = %session_id,
                error = %err,
                "ai generate testcases turn failed"
            );
        }
    });

    Ok(Json(json!({
        "ok": true,
        "agent_id": owner_id,
        "session_id": session.id,
    })))
}

async fn http_dispatch_test_run(
    State(engine): State<ProjectEngine>,
    Path((id, run_id)): Path<(String, String)>,
    Json(req): Json<DispatchRunReq>,
) -> Result<Json<Value>, ApiError> {
    let runtime = engine
        .runtime
        .as_ref()
        .ok_or_else(|| bad_req("项目引擎未挂载智能体运行时"))?
        .clone();
    let snap = engine.store.get_snapshot(&id, false).map_err(not_found)?;
    let detail = engine
        .store
        .get_test_run_detail(&id, &run_id)
        .map_err(not_found)?;

    let agent_id = req
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| snap.project.owner_agent_id.trim().to_owned());
    if agent_id.is_empty() {
        return Err(bad_req("请指定执行智能体或先为项目绑定负责人"));
    }
    let agent_cfg = runtime
        .agents()
        .get(&agent_id)
        .map_err(|e| bad_req(format!("智能体 '{agent_id}' 不存在: {e}")))?;

    let mut session_id = detail.run.linked_session_id.trim().to_owned();
    let mut reused = false;
    if !session_id.is_empty() {
        if runtime.sessions().get(&agent_id, &session_id).await.is_ok() {
            reused = true;
        } else {
            session_id.clear();
        }
    }
    if session_id.is_empty() {
        let title = format!("测试轮次 · {}", detail.run.name);
        let (session, _) = runtime
            .create_chat_session_with_options(&agent_id, Some(&title), false)
            .await
            .map_err(|e| bad_req(format!("创建测试执行窗口失败: {e}")))?;
        session_id = session.id;
        let _ = engine.store.update_test_run(
            &id,
            &run_id,
            UpdateTestRunInput {
                linked_session_id: Some(session_id.clone()),
                ..Default::default()
            },
        );
    }

    let pending_lines: Vec<String> = detail
        .items
        .iter()
        .filter(|it| matches!(it.result.as_str(), "pending" | "failed" | "blocked"))
        .take(30)
        .map(|it| {
            let cmd_hint = if it.automation_cmd.is_empty() {
                String::new()
            } else {
                format!("（命令：`{}`）", it.automation_cmd)
            };
            format!(
                "- `{}` [{} · {}] {} / {}{}",
                it.code, it.priority, it.automation, it.module, it.title, cmd_hint
            )
        })
        .collect();

    let extra = req
        .extra_instructions
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("\n## 补充说明\n{s}\n"))
        .unwrap_or_default();

    let prompt = format!(
        r#"请你执行项目「{proj_name}」（`project_id: {pid}`，目录：`{ws}`）的测试轮次「{run_name}」（`run_id: {rid}`，环境：`{env}`）。

## 待测 / 待重测用例（共 {cnt} 条）
{cases_block}
{extra}
## 执行规范
1. 先调用 `activate_tools(groups=["project"])` 挂载 `project_testcase` 工具，调用 `project_testcase(action="run_detail", project_id="{pid}", run_id="{rid}")` 读取每条用例的完整前置条件、步骤与预期结果。
2. 逐条真实执行验证（单测/接口/脚本用 `bash` 跑验证命令，页面交互用浏览器/真机核验；无法自动执行的手工项如缺乏环境请标为 `blocked` 或 `skipped` 并写明原因，**严禁未实测盲标 passed**）。
3. 每测完一条，立即调用 `project_testcase(action="record_result", project_id="{pid}", run_id="{rid}", case_id="TC-x", result="passed|failed|blocked|skipped", actual_result="...", evidence="...")` 实时回写结果；若发现真实缺陷，可调用 `project_testcase(action="create_bug", project_id="{pid}", run_id="{rid}", case_id="TC-x", actual_result="...", evidence="...")` 自动建缺陷卡。
4. 全部测完后若本轮已收口，调用 `project_testcase(action="complete_run", project_id="{pid}", run_id="{rid}")` 并输出测试总结报告。"#,
        proj_name = snap.project.name.trim(),
        pid = id,
        ws = if snap.project.workspace_dir.trim().is_empty() {
            "(未绑定目录)"
        } else {
            snap.project.workspace_dir.trim()
        },
        run_name = detail.run.name,
        rid = run_id,
        env = detail.run.environment,
        cnt = pending_lines.len(),
        cases_block = if pending_lines.is_empty() {
            "（当前轮次所有用例均已执行完毕，请复核汇总）".to_owned()
        } else {
            pending_lines.join("\n")
        },
        extra = extra,
    );

    let turn_req = TurnRequest {
        agent_id: agent_id.clone(),
        session_id: session_id.clone(),
        message: prompt,
        images: Vec::new(),
        model_override: None,
    };
    let aid_log = agent_id.clone();
    let sid_log = session_id.clone();
    tokio::spawn(async move {
        if let Err(err) = runtime.run_turn(turn_req, None).await {
            tracing::warn!(
                agent_id = %aid_log,
                session_id = %sid_log,
                error = %err,
                "dispatch test run turn failed"
            );
        }
    });

    Ok(Json(json!({
        "ok": true,
        "agent_id": agent_id,
        "agent_name": agent_cfg.display_name(),
        "session_id": session_id,
        "reused_session": reused,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn testcase_lifecycle_run_sync_and_bug_conversion() {
        let tmp = tempdir().unwrap();
        let store = ProjectStore::open(&tmp.path().join("proj.db")).unwrap();
        let proj = store
            .create_project(CreateProjectInput {
                name: "Demo Eng".into(),
                workspace_id: DEFAULT_WORKSPACE_ID.into(),
                description: String::new(),
                group_id: String::new(),
                workspace_dir: String::new(),
                git_url: String::new(),
                owner_agent_id: "proj-demo".into(),
                skip_template_tasks: true,
                cover: String::new(),
                from_template_id: "tpl_scrum".into(),
                is_template: false,
                template_category: String::new(),
                meta: None,
            })
            .unwrap();

        // 1. Batch create 2 test cases across modules
        let cases = store
            .batch_create_test_cases(
                &proj.id,
                vec![
                    CreateTestCaseInput {
                        module: "交易结算/储值".into(),
                        title: "储值本金消费不重复计入外部流水".into(),
                        priority: "p0".into(),
                        case_type: "api".into(),
                        automation: "command".into(),
                        automation_cmd: "mvn test -Dtest=TradeFeeTest".into(),
                        preconditions: "存在余额 >= 500 元的测试会员".into(),
                        steps: vec![TestCaseStep {
                            step: "使用储值余额支付 200 元理疗单".into(),
                            expected: "实收 +200，外部渠道流水 +0".into(),
                        }],
                        tags: vec!["财务口径".into()],
                        linked_task_id: String::new(),
                        created_by: "QA".into(),
                    },
                    CreateTestCaseInput {
                        module: "预约看板".into(),
                        title: "清空门店预约搜索框后不残留旧筛选条件".into(),
                        priority: "P1".into(),
                        case_type: "e2e".into(),
                        automation: "agent".into(),
                        automation_cmd: String::new(),
                        preconditions: String::new(),
                        steps: vec![TestCaseStep {
                            step: "输入手机号搜索后点击清空按钮".into(),
                            expected: "列表恢复展示全量当日预约".into(),
                        }],
                        tags: vec![],
                        linked_task_id: String::new(),
                        created_by: "QA".into(),
                    },
                ],
                "QA",
            )
            .unwrap();
        assert_eq!(cases.len(), 2);
        assert_eq!(cases[0].code, "TC-1");
        assert_eq!(cases[0].priority, "P0");
        assert_eq!(cases[1].code, "TC-2");

        // 2. Create Test Run & record pass + fail -> verify overview stats sync
        let run = store
            .create_test_run(
                &proj.id,
                CreateTestRunInput {
                    name: "v1.0 发版回归".into(),
                    description: "核心冒烟".into(),
                    environment: "staging".into(),
                    owner: "QA".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(run.run.total, 2);
        assert_eq!(run.run.pending, 2);

        let item1 = store
            .record_test_run_item(
                &proj.id,
                &run.run.id,
                "TC-1",
                RecordRunItemInput {
                    result: "passed".into(),
                    actual_result: Some("单测通过".into()),
                    executed_by: Some("proj-demo".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(item1.result, "passed");

        // 3. Convert TC-2 failure into a Bug Task on the board
        let bug_task = store
            .create_bug_from_test_case(
                &proj.id,
                "TC-2",
                Some(&run.run.id),
                Some("清空后仍携带旧 phone 参数请求接口"),
                Some("GET /admin-api/booking/page?phone=1380000"),
                "QA",
            )
            .unwrap();
        assert!(bug_task.title.contains("TC-2"));
        assert_eq!(bug_task.priority, "high");

        let refreshed_run = store.get_test_run_detail(&proj.id, &run.run.id).unwrap();
        assert_eq!(refreshed_run.run.passed, 1);
        assert_eq!(refreshed_run.run.failed, 1);
        assert_eq!(refreshed_run.run.pass_rate, 50.0);
        let tc2_item = refreshed_run
            .items
            .iter()
            .find(|i| i.code == "TC-2")
            .unwrap();
        assert_eq!(tc2_item.bug_task_id, bug_task.id);
        assert!(!tc2_item.bug_task_completed);

        // 4. Mark Bug Task completed -> run detail reflects bug_task_completed = true!
        store
            .update_task(
                &bug_task.id,
                UpdateTaskInput {
                    completed: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();
        let after_fix = store.get_test_run_detail(&proj.id, &run.run.id).unwrap();
        let tc2_after = after_fix.items.iter().find(|i| i.code == "TC-2").unwrap();
        assert!(tc2_after.bug_task_completed);

        // 5. Export Markdown & JSON
        let md = store.export_test_cases(&proj.id, "markdown").unwrap();
        assert!(md.contains("TC-1"));
        assert!(md.contains("交易结算/储值"));

        let ov = store.get_test_overview(&proj.id, false).unwrap();
        assert_eq!(ov.summary.total_cases, 2);
        assert_eq!(ov.summary.passed_cases, 1);
        assert_eq!(ov.summary.failed_cases, 1);
        assert_eq!(ov.summary.pass_rate, 50.0);
    }
}
