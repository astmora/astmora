use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DEFAULT_WORKSPACE_ID: &str = "ws_personal";
pub const COMPANY_WORKSPACE_ID: &str = "ws_company";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectWorkspace {
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub color: String,
    pub is_default: bool,
    pub sort_order: i64,
    pub project_count: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectGroup {
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    pub name: String,
    pub description: String,
    pub parent_id: String,
    pub sort_order: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectAppConfig {
    pub app_type: String,
    #[serde(default)]
    pub label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectTag {
    pub id: String,
    pub name: String,
    pub color: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StatusOption {
    pub id: String,
    pub name: String,
    pub color: String,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub is_done: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CustomFieldOption {
    pub id: String,
    pub label: String,
    #[serde(default = "default_field_option_color")]
    pub color: String,
}

fn default_field_option_color() -> String {
    "blue".to_owned()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CustomFieldDef {
    pub id: String,
    pub name: String,
    /// One of: "text", "number", "date", "select", "multi_select", "user", "file"
    pub field_type: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub show_card: bool,
    #[serde(default)]
    pub suffix: String,
    #[serde(default)]
    pub options: Vec<CustomFieldOption>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CustomProp {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectMeta {
    #[serde(default = "default_apps")]
    pub apps: Vec<ProjectAppConfig>,
    #[serde(default = "default_finish_type")]
    pub finish_type: String,
    #[serde(default)]
    pub custom_statuses: Vec<StatusOption>,
    #[serde(default)]
    pub tags: Vec<ProjectTag>,
    #[serde(default)]
    pub custom_fields: Vec<CustomFieldDef>,
    #[serde(default = "default_card_open_type")]
    pub card_open_type: String,
    #[serde(default = "default_true")]
    pub enable_level: bool,
    #[serde(default = "default_true")]
    pub enable_comments: bool,
    #[serde(default)]
    pub custom_props: Vec<CustomProp>,
    #[serde(default = "default_list_columns")]
    pub list_columns: Vec<String>,
}

pub fn default_apps() -> Vec<ProjectAppConfig> {
    vec![
        ProjectAppConfig {
            app_type: "board".to_owned(),
            label: "看板".to_owned(),
        },
        ProjectAppConfig {
            app_type: "list".to_owned(),
            label: "列表".to_owned(),
        },
        ProjectAppConfig {
            app_type: "gantt".to_owned(),
            label: "甘特图".to_owned(),
        },
        ProjectAppConfig {
            app_type: "calendar".to_owned(),
            label: "日历".to_owned(),
        },
        ProjectAppConfig {
            app_type: "file".to_owned(),
            label: "文件".to_owned(),
        },
        ProjectAppConfig {
            app_type: "analysis".to_owned(),
            label: "概况".to_owned(),
        },
        // 工单 #45 · M2-E1：路线图视图（解析项目工作区 ROADMAP.md 的
        // 里程碑 / Epic 收口进度 / Exit Criteria，与工单库实时聚合）。
        ProjectAppConfig {
            app_type: "roadmap".to_owned(),
            label: "路线图".to_owned(),
        },
        ProjectAppConfig {
            app_type: "activity".to_owned(),
            label: "动态".to_owned(),
        },
    ]
}

/// 为软件研发/QA 类项目幂等开启「测试」（`testcase`）视图（插在「文件」页签之后），
/// 非研发项目（如日常 TODO、内容运营）不主动开启，也可在项目设置里自由开关。
pub fn ensure_testcase_app(meta: &mut ProjectMeta) {
    if meta.apps.is_empty() || meta.apps.iter().any(|a| a.app_type == "testcase") {
        return;
    }
    let pos = meta
        .apps
        .iter()
        .position(|a| a.app_type == "file")
        .map(|p| p + 1)
        .or_else(|| {
            meta.apps
                .iter()
                .position(|a| a.app_type == "list")
                .map(|p| p + 1)
        })
        .unwrap_or(meta.apps.len());
    meta.apps.insert(
        pos,
        ProjectAppConfig {
            app_type: "testcase".to_owned(),
            label: "测试".to_owned(),
        },
    );
}

fn default_finish_type() -> String {
    "taskCheck".to_owned()
}

fn default_card_open_type() -> String {
    "dialog".to_owned()
}

fn default_list_columns() -> Vec<String> {
    vec![
        "priority".to_owned(),
        "owner".to_owned(),
        "due_date".to_owned(),
        "tags".to_owned(),
        "progress".to_owned(),
    ]
}

impl Default for ProjectMeta {
    fn default() -> Self {
        Self {
            apps: default_apps(),
            finish_type: default_finish_type(),
            custom_statuses: Vec::new(),
            tags: Vec::new(),
            custom_fields: Vec::new(),
            card_open_type: default_card_open_type(),
            enable_level: true,
            enable_comments: true,
            custom_props: Vec::new(),
            list_columns: default_list_columns(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectAutonomyConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_plan_deduction: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_pipeline_depth: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

impl Default for ProjectAutonomyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_plan_deduction: true,
            target_pipeline_depth: None,
            notes: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    pub name: String,
    pub description: String,
    pub group_id: String,
    pub status: String,
    pub is_todo: bool,
    pub is_template: bool,
    pub template_category: String,
    pub starred: bool,
    pub workspace_dir: String,
    #[serde(default)]
    pub git_url: String,
    #[serde(default)]
    pub owner_agent_id: String,
    #[serde(default)]
    pub reviewer_agent_id: String,
    #[serde(default)]
    pub chat_group_id: String,
    pub cover: String,
    pub background: String,
    pub meta: ProjectMeta,
    pub created_at: String,
    pub updated_at: String,
    pub task_total: i64,
    pub task_done: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectList {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub color: String,
    #[serde(default = "default_list_workflow_stage")]
    pub workflow_stage: String,
    pub sort_order: i64,
    pub collapsed: bool,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

fn default_list_workflow_stage() -> String {
    "open".to_owned()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProjectTask {
    pub id: String,
    pub seq: i64,
    pub project_id: String,
    #[serde(default)]
    pub project_name: String,
    #[serde(default)]
    pub project_slug: String,
    pub list_id: String,
    pub parent_id: String,
    pub title: String,
    pub description: String,
    pub status: String,
    pub kind: String,
    pub workflow_status: String,
    pub source: String,
    pub handler: String,
    pub window_id: String,
    pub note: String,
    pub blocked_by: Option<i64>,
    pub duplicate_of: Option<i64>,
    pub completed: bool,
    pub finish_status: String,
    pub priority: String,
    pub owner: String,
    pub participants: Vec<String>,
    pub start_date: String,
    pub due_date: String,
    pub plan_hours: f64,
    pub actual_hours: f64,
    pub progress: i32,
    pub tags: Vec<String>,
    pub custom_values: BTreeMap<String, Value>,
    pub cover_file: String,
    pub sort_order: i64,
    pub linked_agent_id: String,
    pub linked_session_id: String,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: String,
    pub subtask_total: i64,
    pub subtask_done: i64,
    pub attachment_count: i64,
    pub comment_count: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectTaskEvent {
    pub id: i64,
    pub task_id: String,
    pub task_seq: i64,
    pub actor: String,
    pub verb: String,
    pub from_status: String,
    pub to_status: String,
    pub note: String,
    pub related_seq: Option<i64>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskLink {
    pub id: String,
    pub project_id: String,
    pub source_task_id: String,
    pub target_task_id: String,
    /// "FS", "SS", "FF", "SF"
    pub link_type: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskAttachment {
    pub id: String,
    pub project_id: String,
    pub task_id: String,
    pub file_path: String,
    pub file_name: String,
    pub file_size: i64,
    pub is_cover: bool,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskComment {
    pub id: String,
    pub project_id: String,
    pub task_id: String,
    pub author: String,
    pub content: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskDescVersion {
    pub id: String,
    pub task_id: String,
    pub content: String,
    pub author: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectActivity {
    pub id: String,
    pub project_id: String,
    pub task_id: String,
    pub actor: String,
    pub action_type: String,
    pub summary: String,
    pub detail_json: Value,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectHubResponse {
    pub workspaces: Vec<ProjectWorkspace>,
    pub todo: Option<Project>,
    pub fav: Vec<Project>,
    pub active: Vec<Project>,
    pub archived: Vec<Project>,
    pub recycle: Vec<Project>,
    pub templates: Vec<Project>,
    pub groups: Vec<ProjectGroup>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectSnapshot {
    pub project: Project,
    pub lists: Vec<ProjectList>,
    pub tasks: Vec<ProjectTask>,
    pub links: Vec<TaskLink>,
    pub attachments: Vec<TaskAttachment>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskDetailResponse {
    pub task: ProjectTask,
    pub subtasks: Vec<ProjectTask>,
    pub attachments: Vec<TaskAttachment>,
    pub comments: Vec<TaskComment>,
    pub desc_versions: Vec<TaskDescVersion>,
    pub activities: Vec<ProjectActivity>,
    pub links: Vec<TaskLink>,
    pub events: Vec<ProjectTaskEvent>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MyTaskStats {
    pub total: i64,
    pub todo: i64,
    pub done: i64,
    pub today: i64,
    pub overdue: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MyTaskItem {
    #[serde(flatten)]
    pub task: ProjectTask,
    pub list_name: String,
    pub project_is_todo: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MyTasksResponse {
    pub stats: MyTaskStats,
    pub items: Vec<MyTaskItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AnalyticsBucket {
    pub key: String,
    pub label: String,
    pub color: String,
    pub total: i64,
    pub done: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BurndownPoint {
    pub date: String,
    pub ideal: f64,
    pub actual: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DailyTrendPoint {
    pub date: String,
    pub created: i64,
    pub completed: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectAnalytics {
    pub total: i64,
    pub done: i64,
    pub open: i64,
    pub overdue: i64,
    pub done_overdue: i64,
    pub due_today: i64,
    pub no_date: i64,
    pub no_owner: i64,
    pub by_list: Vec<AnalyticsBucket>,
    pub by_priority: Vec<AnalyticsBucket>,
    pub by_owner: Vec<AnalyticsBucket>,
    pub by_tag: Vec<AnalyticsBucket>,
    pub burndown: Vec<BurndownPoint>,
    pub daily_trend: Vec<DailyTrendPoint>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct CreateProjectInput {
    pub name: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub group_id: String,
    #[serde(default)]
    pub workspace_dir: String,
    #[serde(default)]
    pub git_url: String,
    #[serde(default)]
    pub owner_agent_id: String,
    #[serde(default)]
    pub skip_template_tasks: bool,
    #[serde(default)]
    pub cover: String,
    #[serde(default)]
    pub from_template_id: String,
    #[serde(default)]
    pub is_template: bool,
    #[serde(default)]
    pub template_category: String,
    #[serde(default)]
    pub meta: Option<ProjectMeta>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateProjectInput {
    pub name: Option<String>,
    pub workspace_id: Option<String>,
    pub description: Option<String>,
    pub group_id: Option<String>,
    pub status: Option<String>,
    pub starred: Option<bool>,
    pub is_template: Option<bool>,
    pub template_category: Option<String>,
    pub workspace_dir: Option<String>,
    pub git_url: Option<String>,
    pub owner_agent_id: Option<String>,
    pub reviewer_agent_id: Option<String>,
    pub chat_group_id: Option<String>,
    pub cover: Option<String>,
    pub background: Option<String>,
    pub meta: Option<ProjectMeta>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateListInput {
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub workflow_stage: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateListInput {
    pub name: Option<String>,
    pub color: Option<String>,
    pub workflow_stage: Option<String>,
    pub collapsed: Option<bool>,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateTaskInput {
    #[serde(default)]
    pub list_id: String,
    #[serde(default)]
    pub parent_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_priority")]
    pub priority: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub participants: Vec<String>,
    #[serde(default)]
    pub start_date: String,
    #[serde(default)]
    pub due_date: String,
    #[serde(default)]
    pub plan_hours: f64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub custom_values: BTreeMap<String, Value>,
    #[serde(default)]
    pub linked_agent_id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub workflow_status: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub handler: String,
    #[serde(default)]
    pub window_id: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateGlobalTaskInput {
    #[serde(default)]
    pub project_id: String,
    /// 支持项目 slug / workspace_dir / 名称或空值（无归属收件箱任务）
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub list_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_priority")]
    pub priority: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub workflow_status: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub handler: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub window_id: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GlobalTaskFilter {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub project_slug: Option<String>,
    #[serde(default)]
    pub workflow_status: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub handler: Option<String>,
    #[serde(default)]
    pub include_subtasks: bool,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct PlanDeductionTask {
    pub project_id: String,
    pub project_slug: String,
    pub task_id: String,
    pub task_seq: i64,
    pub title: String,
    pub priority: String,
    pub list_name: String,
    pub workflow_status: String,
}

fn default_priority() -> String {
    "normal".to_owned()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateTaskInput {
    pub project_id: Option<String>,
    pub list_id: Option<String>,
    pub parent_id: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub kind: Option<String>,
    pub workflow_status: Option<String>,
    pub handler: Option<String>,
    pub note: Option<String>,
    pub completed: Option<bool>,
    pub finish_status: Option<String>,
    pub priority: Option<String>,
    pub owner: Option<String>,
    pub participants: Option<Vec<String>>,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub plan_hours: Option<f64>,
    pub actual_hours: Option<f64>,
    pub progress: Option<i32>,
    pub tags: Option<Vec<String>>,
    pub custom_values: Option<BTreeMap<String, Value>>,
    pub cover_file: Option<String>,
    pub linked_agent_id: Option<String>,
    pub linked_session_id: Option<String>,
    pub actor: Option<String>,
    #[serde(default)]
    pub board_reopen: bool,
    /// 写侧活跃态降级复核闸门（#35）：默认拒绝「非 handler 本人把 handling/review
    /// 任务降级回 open/backlog」（防滞后队列快照误流转）；显式传 true 表示调用方
    /// 已完成实时复核并确认要降级。
    #[serde(default)]
    pub allow_demote: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct BatchTasksInput {
    pub task_ids: Vec<String>,
    /// "move" | "complete" | "uncomplete" | "priority" | "owner" | "tag" | "archive" | "recycle" | "restore" | "delete"
    pub action: String,
    #[serde(default)]
    pub target_list_id: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub tag_id: Option<String>,
    #[serde(default)]
    pub actor: Option<String>,
    /// #72 裁决①：批量移动（move）与拖拽换列统一接入写侧活跃态降级复核闸门；
    /// 语义与 update_task 的 allow_demote 一致（确认后显式放行降级）。
    #[serde(default)]
    pub allow_demote: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImportResult {
    pub created_lists: usize,
    pub imported_tasks: usize,
    pub errors: Vec<String>,
}
