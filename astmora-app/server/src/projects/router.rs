use std::{
    path::{Path as FsPath, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::IntoResponse,
    routing::{delete, get, post, put},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::http::{
    files::{file_revision, resolve_jailed_path},
    ApiError,
};

use super::{models::*, roadmap, ProjectEngine};

use crate::{http::issues::resolve_project_owner_agent, issues::is_active_status};

fn bad_req(msg: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, msg)
}

fn is_external_abs_path(raw: &str) -> bool {
    let t = raw.trim();
    t.starts_with('/')
        || t.starts_with('~')
        || (t.len() >= 2 && t.as_bytes()[0].is_ascii_alphabetic() && t.as_bytes()[1] == b':')
}

fn expand_local_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home);
        }
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(trimmed)
}

fn sanitize_project_slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() || ch == '-' || ch == '_' || ('\u{4e00}'..='\u{9fff}').contains(&ch)
        {
            out.push(ch);
        } else if ch.is_whitespace() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        "project".to_owned()
    } else {
        trimmed
    }
}

pub(crate) fn validate_git_url(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > 512 {
        return Err(bad_req("Git 仓库地址过长（最多 512 字符）"));
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || (c as u32) < 0x20 || c == '\u{7f}')
    {
        return Err(bad_req("Git 仓库地址不能包含空白或控制字符"));
    }
    if trimmed.starts_with('-') {
        return Err(bad_req("非法的 Git 仓库地址"));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("ssh://")
    {
        let parsed = reqwest::Url::parse(trimmed)
            .map_err(|e| bad_req(format!("Git 仓库地址格式无效：{e}")))?;
        let host = parsed
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| bad_req("Git 仓库地址缺少主机名"))?;
        if host.starts_with('-') {
            return Err(bad_req("Git 仓库主机名非法"));
        }
        if (lower.starts_with("http://") || lower.starts_with("https://"))
            && parsed.password().is_some()
        {
            return Err(bad_req(
                "请勿在 Git 仓库地址中内嵌密码或令牌（建议改用 SSH 或本机凭据助手）",
            ));
        }
        return Ok(trimmed.to_owned());
    }

    // Standard SCP-style SSH URL: `git@github.com:owner/repo.git`
    if let Some((user_host, repo_path)) = trimmed.split_once(':') {
        if !user_host.contains('/') && !user_host.contains("://") {
            if let Some((user, host)) = user_host.split_once('@') {
                let valid_user = !user.is_empty()
                    && !user.starts_with('-')
                    && user
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
                let valid_host = !host.is_empty()
                    && !host.starts_with('-')
                    && host
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
                let valid_path = !repo_path.is_empty()
                    && !repo_path.starts_with('-')
                    && !repo_path.starts_with('/')
                    && !repo_path.contains("..");
                if valid_user && valid_host && valid_path {
                    return Ok(trimmed.to_owned());
                }
            }
        }
    }

    Err(bad_req(
        "仅支持 https://、http://、ssh:// 或 git@host:owner/repo.git 格式的 Git 仓库地址",
    ))
}

fn validate_git_branch(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > 128
        || trimmed.starts_with('-')
        || trimmed.contains("..")
        || trimmed
            .chars()
            .any(|c| c.is_whitespace() || (c as u32) < 0x20 || c == '\u{7f}' || c == '\\')
    {
        return Err(bad_req("Git 分支名称格式无效"));
    }
    Ok(trimmed.to_owned())
}

fn derive_repo_slug_from_git_url(git_url: &str) -> Option<String> {
    let trimmed = git_url.trim().trim_end_matches('/');
    let last_seg = trimmed.rsplit(['/', ':']).next()?.trim();
    let base = last_seg.strip_suffix(".git").unwrap_or(last_seg).trim();
    if base.is_empty() {
        None
    } else {
        Some(sanitize_project_slug(base))
    }
}

fn sanitize_remote_git_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        if let Ok(mut parsed) = reqwest::Url::parse(trimmed) {
            if !parsed.username().is_empty() || parsed.password().is_some() {
                let _ = parsed.set_username("");
                let _ = parsed.set_password(None);
            }
            return parsed.to_string();
        }
    }
    trimmed.to_owned()
}

fn read_git_origin_url(dir: &FsPath) -> String {
    let Ok(out) = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["remote", "get-url", "origin"])
        .output()
    else {
        return String::new();
    };
    if !out.status.success() {
        return String::new();
    }
    sanitize_remote_git_url(&String::from_utf8_lossy(&out.stdout))
}

async fn clone_git_repo_into_workspace(
    engine: &ProjectEngine,
    git_url: &str,
    git_branch: &str,
    raw_dir: &str,
    fallback_name: &str,
) -> Result<String, ApiError> {
    let trimmed_dir = raw_dir.trim();
    let (target_abs, stored_dir) = if trimmed_dir.is_empty() {
        let slug = derive_repo_slug_from_git_url(git_url)
            .filter(|s| !s.is_empty() && s != "project")
            .unwrap_or_else(|| sanitize_project_slug(fallback_name));
        let target_raw = format!("projects/{slug}");
        resolve_jailed_path(&engine.workspace_root, &target_raw)?
    } else if is_external_abs_path(trimmed_dir) {
        let expanded = expand_local_path(trimmed_dir);
        let parent = expanded
            .parent()
            .ok_or_else(|| bad_req("目标克隆目录路径无效"))?;
        if !parent.exists() || !parent.is_dir() {
            return Err(bad_req(format!(
                "目标克隆目录的父目录不存在：{}",
                parent.display()
            )));
        }
        let stored = expanded.to_string_lossy().replace('\\', "/");
        (expanded, stored)
    } else {
        resolve_jailed_path(&engine.workspace_root, trimmed_dir)?
    };

    if target_abs.exists() {
        if !target_abs.is_dir() {
            return Err(bad_req(format!("目标路径已存在且不是目录：{}", stored_dir)));
        }
        let is_empty = std::fs::read_dir(&target_abs)
            .map(|mut rd| rd.next().is_none())
            .unwrap_or(false);
        if !is_empty {
            return Err(bad_req(format!(
                "目标目录已存在且非空：{stored_dir}，请改选「绑定本机已有目录」或更换项目目录"
            )));
        }
    }

    let existed_before = target_abs.exists();
    if let Some(parent) = target_abs.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }

    let mut cmd = tokio::process::Command::new("git");
    cmd.env("GIT_TERMINAL_PROMPT", "0").args([
        "-c",
        "protocol.ext.allow=never",
        "-c",
        "protocol.file.allow=never",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.symlinks=false",
        "clone",
    ]);
    if !git_branch.is_empty() {
        cmd.args(["--branch", git_branch]);
    }
    cmd.arg("--").arg(git_url).arg(&target_abs);

    let output = match tokio::time::timeout(Duration::from_secs(180), cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(err)) => {
            if !existed_before {
                let _ = std::fs::remove_dir_all(&target_abs);
            }
            return Err(bad_req(format!("执行 git clone 失败：{err}")));
        }
        Err(_) => {
            if !existed_before {
                let _ = std::fs::remove_dir_all(&target_abs);
            }
            return Err(bad_req("克隆 Git 仓库超时（180s），请检查网络或认证配置"));
        }
    };

    if !output.status.success() {
        if !existed_before {
            let _ = std::fs::remove_dir_all(&target_abs);
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let brief = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("请检查仓库地址、分支名及访问权限");
        return Err(bad_req(format!("克隆 Git 仓库失败：{brief}")));
    }

    if is_external_abs_path(trimmed_dir) {
        let canon = std::fs::canonicalize(&target_abs).unwrap_or(target_abs);
        Ok(canon.to_string_lossy().replace('\\', "/"))
    } else {
        Ok(stored_dir)
    }
}

fn ensure_project_workspace_dir(
    engine: &ProjectEngine,
    raw_dir: &str,
    fallback_name: &str,
    init_dir: bool,
) -> Result<String, ApiError> {
    let trimmed = raw_dir.trim();
    if trimmed.is_empty() {
        if !init_dir {
            return Ok(String::new());
        }
        let target_raw = format!("projects/{}", sanitize_project_slug(fallback_name));
        let (abs_path, rel_path) = resolve_jailed_path(&engine.workspace_root, &target_raw)?;
        if !abs_path.exists() {
            std::fs::create_dir_all(&abs_path)
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        }
        return Ok(rel_path);
    }

    if is_external_abs_path(trimmed) {
        let expanded = expand_local_path(trimmed);
        if !expanded.exists() || !expanded.is_dir() {
            return Err(bad_req(format!(
                "本机目录不存在或不可访问：{}",
                expanded.display()
            )));
        }
        let canon = std::fs::canonicalize(&expanded).unwrap_or(expanded);
        return Ok(canon.to_string_lossy().replace('\\', "/"));
    }

    let (abs_path, rel_path) = resolve_jailed_path(&engine.workspace_root, trimmed)?;
    if init_dir || !abs_path.exists() {
        std::fs::create_dir_all(&abs_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    Ok(rel_path)
}

fn resolve_project_root(
    engine: &ProjectEngine,
    project_id: &str,
) -> Result<(PathBuf, bool), ApiError> {
    let snap = engine
        .store
        .get_snapshot(project_id, true)
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let ws = snap.project.workspace_dir.trim();
    if ws.is_empty() {
        return Err(bad_req("该项目尚未绑定工作区目录"));
    }
    if is_external_abs_path(ws) {
        let expanded = expand_local_path(ws);
        if !expanded.exists() || !expanded.is_dir() {
            return Err(bad_req(format!(
                "项目绑定的本机目录不存在：{}",
                expanded.display()
            )));
        }
        let canon = std::fs::canonicalize(&expanded).unwrap_or(expanded);
        Ok((canon, true))
    } else {
        let (abs, _) = resolve_jailed_path(&engine.workspace_root, ws)?;
        if !abs.exists() || !abs.is_dir() {
            return Err(bad_req(format!("项目工作区目录不存在：{}", ws)));
        }
        Ok((abs, false))
    }
}

pub(crate) fn resolve_project_root_path(
    engine: &ProjectEngine,
    project_id: &str,
) -> Result<(PathBuf, bool), String> {
    resolve_project_root(engine, project_id).map_err(|e| e.message)
}

pub(crate) fn resolve_safe_subpath(root: &FsPath, rel: &str) -> Result<(PathBuf, String), String> {
    resolve_jailed_path(root, rel).map_err(|e| e.message)
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct CreateProjectReq {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) workspace_id: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) group_id: String,
    #[serde(default)]
    pub(crate) workspace_dir: String,
    #[serde(default)]
    pub(crate) git_url: String,
    #[serde(default)]
    pub(crate) git_branch: String,
    #[serde(default)]
    pub(crate) clone_git_repo: bool,
    #[serde(default)]
    pub(crate) init_workspace_dir: bool,
    #[serde(default)]
    pub(crate) cover: String,
    #[serde(default)]
    pub(crate) from_template_id: String,
    #[serde(default)]
    pub(crate) is_template: bool,
    #[serde(default)]
    pub(crate) template_category: String,
    #[serde(default)]
    pub(crate) owner_agent_id: String,
    #[serde(default, alias = "experience_officer_id")]
    pub(crate) reviewer_agent_id: String,
    #[serde(default)]
    pub(crate) chat_group_id: String,
    #[serde(default)]
    pub(crate) auto_create_owner: bool,
    #[serde(default)]
    pub(crate) auto_init_owner: bool,
    #[serde(default)]
    pub(crate) owner_name: Option<String>,
    #[serde(default)]
    pub(crate) owner_model: Option<String>,
    #[serde(default)]
    pub(crate) owner_engine: Option<String>,
    #[serde(default, alias = "auto_create_experience_officer")]
    pub(crate) auto_create_reviewer: bool,
    #[serde(default, alias = "experience_officer_name")]
    pub(crate) reviewer_name: Option<String>,
    #[serde(default)]
    pub(crate) reviewer_model: Option<String>,
    #[serde(default)]
    pub(crate) reviewer_engine: Option<String>,
    #[serde(default)]
    pub(crate) auto_create_group: bool,
    #[serde(default)]
    pub(crate) chat_group_name: Option<String>,
    #[serde(default)]
    pub(crate) skip_template_tasks: Option<bool>,
    #[serde(default)]
    pub(crate) meta: Option<ProjectMeta>,
}

#[derive(Debug, Default, Deserialize)]
struct UpdateProjectReq {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    starred: Option<bool>,
    #[serde(default)]
    is_template: Option<bool>,
    #[serde(default)]
    template_category: Option<String>,
    #[serde(default)]
    workspace_dir: Option<String>,
    #[serde(default)]
    git_url: Option<String>,
    #[serde(default)]
    init_workspace_dir: bool,
    #[serde(default)]
    cover: Option<String>,
    #[serde(default)]
    background: Option<String>,
    #[serde(default)]
    owner_agent_id: Option<String>,
    #[serde(default, alias = "experience_officer_id")]
    reviewer_agent_id: Option<String>,
    #[serde(default)]
    chat_group_id: Option<String>,
    #[serde(default)]
    meta: Option<ProjectMeta>,
}

#[derive(Debug, Default, Deserialize)]
struct BootstrapOwnerReq {
    #[serde(default)]
    existing_owner_id: Option<String>,
    #[serde(default)]
    owner_name: Option<String>,
    #[serde(default)]
    owner_model: Option<String>,
    #[serde(default)]
    owner_engine: Option<String>,
    #[serde(default)]
    auto_init: bool,
}

#[derive(Debug, Default, Deserialize)]
struct BootstrapReviewerReq {
    #[serde(default, alias = "existing_experience_officer_id")]
    existing_reviewer_id: Option<String>,
    #[serde(default, alias = "experience_officer_name")]
    reviewer_name: Option<String>,
    #[serde(default)]
    reviewer_model: Option<String>,
    #[serde(default)]
    reviewer_engine: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct BootstrapGroupReq {
    #[serde(default)]
    group_name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct OwnerWindowReq {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    worktree: bool,
    #[serde(default)]
    worktree_repo: Option<String>,
    #[serde(default)]
    initial_prompt: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct DeleteQuery {
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Default, Deserialize)]
struct SnapshotQuery {
    #[serde(default)]
    include_inactive: bool,
}

#[derive(Debug, Default, Deserialize)]
struct WorkspaceQuery {
    #[serde(default)]
    workspace_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct WorkspaceReq {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    icon: String,
    #[serde(default)]
    color: String,
}

#[derive(Debug, Default, Deserialize)]
struct PatchWorkspaceReq {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    color: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct GroupReq {
    name: String,
    #[serde(default)]
    workspace_id: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    parent_id: String,
}

#[derive(Debug, Default, Deserialize)]
struct PatchGroupReq {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    parent_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CopyProjectReq {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    workspace_dir: Option<String>,
    #[serde(default)]
    git_url: Option<String>,
    #[serde(default)]
    as_template: bool,
    #[serde(default)]
    template_category: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ReorderIdsReq {
    #[serde(default)]
    list_ids: Vec<String>,
    #[serde(default)]
    target_list_id: String,
    #[serde(default)]
    task_ids: Vec<String>,
    /// 写侧降级复核闸门（#72 裁决①）：拖拽换列涉及活跃态降级时的显式确认；
    /// 与 update_task / batch move 的 allow_demote 同语义。
    #[serde(default)]
    allow_demote: bool,
    #[serde(default)]
    actor: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ConvertTaskReq {
    #[serde(default)]
    parent_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LinkReq {
    source_task_id: String,
    target_task_id: String,
    #[serde(default)]
    link_type: String,
}

#[derive(Debug, Deserialize)]
struct AttachmentReq {
    file_path: String,
    #[serde(default)]
    file_name: String,
    #[serde(default)]
    file_size: i64,
    #[serde(default)]
    is_cover: bool,
}

#[derive(Debug, Deserialize)]
struct PatchAttachmentReq {
    is_cover: bool,
}

#[derive(Debug, Deserialize)]
struct CommentReq {
    content: String,
    #[serde(default)]
    author: String,
}

#[derive(Debug, Default, Deserialize)]
struct ActivitiesQuery {
    #[serde(default = "default_act_limit")]
    limit: usize,
}

fn default_act_limit() -> usize {
    100
}

#[derive(Debug, Default, Deserialize)]
struct ExportQuery {
    #[serde(default = "default_export_fmt")]
    format: String,
}

fn default_export_fmt() -> String {
    "json".to_owned()
}

#[derive(Debug, Deserialize)]
struct ImportReq {
    #[serde(default = "default_export_fmt")]
    format: String,
    data: String,
}

#[derive(Debug, Deserialize)]
struct ProbeDirReq {
    path: String,
}

#[derive(Debug, Default, Deserialize)]
struct ProjectFilesQuery {
    #[serde(default)]
    path: String,
    #[serde(default = "default_sort")]
    sort: String,
    #[serde(default)]
    descending: bool,
}

fn default_sort() -> String {
    "name".to_owned()
}

#[derive(Debug, Default, Deserialize)]
struct ProjectFilePathQuery {
    path: String,
    #[serde(default)]
    download: bool,
}

#[derive(Debug, Deserialize)]
struct ProjectFileWriteReq {
    path: String,
    content: String,
}

#[derive(Debug, Deserialize)]
struct ProjectFileMkdirReq {
    path: String,
}

#[derive(Debug, Deserialize)]
struct ProjectFileRenameReq {
    from: String,
    to: String,
}

#[derive(Debug, Default, Deserialize)]
struct GlobalTasksQuery {
    project_id: Option<String>,
    project: Option<String>,
    status: Option<String>,
    workflow_status: Option<String>,
    kind: Option<String>,
    handler: Option<String>,
    include_subtasks: Option<bool>,
    limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
struct CreateGlobalTaskReq {
    #[serde(default)]
    project_id: String,
    #[serde(default)]
    project: String,
    #[serde(default)]
    list_id: String,
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    detail: Option<String>,
    #[serde(default)]
    priority: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    workflow_status: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    source: String,
    #[serde(default)]
    handler: String,
    #[serde(default)]
    owner: String,
    #[serde(default)]
    window_id: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RelateTaskReq {
    action: String,
    #[serde(default)]
    related_seq: Option<i64>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    actor: Option<String>,
}

pub fn project_router(engine: ProjectEngine) -> Router {
    Router::new()
        .route("/", get(list_hub).post(create_project))
        .route("/probe-dir", post(probe_dir))
        .route("/workspaces", get(list_workspaces).post(create_workspace))
        .route(
            "/workspaces/{id}",
            put(update_workspace).delete(delete_workspace),
        )
        .route("/groups", get(list_groups).post(create_group))
        .route("/groups/{id}", put(update_group).delete(delete_group))
        .route("/my-tasks", get(my_tasks))
        .route("/calendar", get(calendar_tasks))
        .route("/tasks", get(list_global_tasks).post(create_global_task))
        .route(
            "/tasks/{task_id}",
            get(get_task_detail).put(update_task).delete(delete_task),
        )
        .route("/tasks/{task_id}/relate", post(relate_task))
        .route("/tasks/{task_id}/convert", post(convert_task))
        .route(
            "/tasks/{task_id}/desc-versions/{ver_id}/restore",
            post(restore_desc_version),
        )
        .route("/tasks/{task_id}/attachments", post(add_attachment))
        .route("/tasks/{task_id}/comments", post(add_comment))
        .route("/lists/{list_id}", put(update_list).delete(delete_list))
        .route(
            "/{id}",
            get(get_snapshot).put(update_project).delete(delete_project),
        )
        .route("/{id}/files", get(list_project_files))
        .route("/{id}/files/content", get(read_project_file_content))
        .route("/{id}/files/raw", get(serve_project_file_raw))
        .route("/{id}/files/write", post(write_project_file))
        .route("/{id}/files/mkdir", post(mkdir_project_file))
        .route("/{id}/files/rename", post(rename_project_file))
        .route("/{id}/copy", post(copy_project))
        .route("/{id}/owner/bootstrap", post(bootstrap_project_owner))
        .route("/{id}/owner/init", post(init_project_owner))
        .route("/{id}/owner/window", post(create_owner_window))
        .route("/{id}/reviewer/bootstrap", post(bootstrap_project_reviewer))
        .route("/{id}/group/bootstrap", post(bootstrap_project_group))
        .route("/{id}/analytics", get(get_analytics))
        .route("/{id}/activities", get(list_activities))
        .route("/{id}/roadmap", get(roadmap::get_project_roadmap))
        .route("/{id}/export", get(export_project))
        .route("/{id}/import", post(import_project))
        .route("/{id}/lists", post(create_list))
        .route("/{id}/lists/reorder", post(reorder_lists))
        .route("/{id}/tasks", post(create_task))
        .route(
            "/{id}/tasks/{task_id}/dispatch",
            post(dispatch_project_task),
        )
        .route("/{id}/tasks/reorder", post(reorder_tasks))
        .route("/{id}/tasks/batch", post(batch_tasks))
        .route("/{id}/links", post(add_link))
        .route("/links/{link_id}", delete(delete_link))
        .route(
            "/attachments/{att_id}",
            put(update_attachment).delete(delete_attachment),
        )
        .route(
            "/comments/{comment_id}",
            put(update_comment).delete(delete_comment),
        )
        .merge(super::testcases::testcase_router())
        .with_state(engine)
}

async fn list_hub(
    State(engine): State<ProjectEngine>,
    Query(q): Query<WorkspaceQuery>,
) -> Result<Json<Value>, ApiError> {
    let hub = engine
        .store
        .list_hub(q.workspace_id.as_deref())
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(hub).unwrap_or_else(|_| json!({})),
    ))
}

async fn list_workspaces(State(engine): State<ProjectEngine>) -> Result<Json<Value>, ApiError> {
    let items = engine.store.list_workspaces().map_err(bad_req)?;
    Ok(Json(json!({ "items": items })))
}

async fn create_workspace(
    State(engine): State<ProjectEngine>,
    Json(req): Json<WorkspaceReq>,
) -> Result<Json<Value>, ApiError> {
    let ws = engine
        .store
        .create_workspace(&req.name, &req.description, &req.icon, &req.color)
        .map_err(bad_req)?;
    Ok(Json(serde_json::to_value(ws).unwrap_or_else(|_| json!({}))))
}

async fn update_workspace(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<PatchWorkspaceReq>,
) -> Result<Json<Value>, ApiError> {
    let ws = engine
        .store
        .update_workspace(
            &id,
            req.name.as_deref(),
            req.description.as_deref(),
            req.icon.as_deref(),
            req.color.as_deref(),
        )
        .map_err(bad_req)?;
    Ok(Json(serde_json::to_value(ws).unwrap_or_else(|_| json!({}))))
}

async fn delete_workspace(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    engine.store.delete_workspace(&id).map_err(bad_req)?;
    Ok(Json(json!({ "ok": true })))
}

async fn create_project(
    State(engine): State<ProjectEngine>,
    Json(req): Json<CreateProjectReq>,
) -> Result<Json<Value>, ApiError> {
    create_project_internal(&engine, req).await.map(Json)
}

pub(crate) async fn create_project_internal(
    engine: &ProjectEngine,
    req: CreateProjectReq,
) -> Result<Value, ApiError> {
    let git_url = validate_git_url(&req.git_url)?;
    let git_branch = validate_git_branch(&req.git_branch)?;
    let ws = if req.is_template {
        String::new()
    } else if req.clone_git_repo && !git_url.is_empty() {
        clone_git_repo_into_workspace(engine, &git_url, &git_branch, &req.workspace_dir, &req.name)
            .await?
    } else if !req.workspace_dir.trim().is_empty() || req.init_workspace_dir {
        ensure_project_workspace_dir(engine, &req.workspace_dir, &req.name, true)?
    } else {
        String::new()
    };
    let skip_template_tasks = req.skip_template_tasks.unwrap_or(req.auto_create_owner);
    let mut created = engine
        .store
        .create_project(CreateProjectInput {
            name: req.name,
            workspace_id: req.workspace_id,
            description: req.description,
            group_id: req.group_id,
            workspace_dir: ws,
            git_url,
            cover: req.cover,
            from_template_id: req.from_template_id,
            is_template: req.is_template,
            template_category: req.template_category,
            owner_agent_id: req.owner_agent_id.clone(),
            skip_template_tasks,
            meta: req.meta,
        })
        .map_err(bad_req)?;
    if !req.chat_group_id.trim().is_empty() {
        created = engine
            .store
            .update_project(
                &created.id,
                UpdateProjectInput {
                    chat_group_id: Some(req.chat_group_id.trim().to_owned()),
                    ..Default::default()
                },
            )
            .map_err(bad_req)?;
    }

    let mut owner_agent_val: Option<Value> = None;
    let mut reviewer_agent_val: Option<Value> = None;
    let mut chat_group_val: Option<Value> = None;
    let mut init_session_id: Option<String> = None;
    if !req.is_template && (req.auto_create_owner || !req.owner_agent_id.trim().is_empty()) {
        let outcome = super::owner::provision_project_owner(
            engine,
            &created,
            super::owner::ProvisionOwnerOptions {
                existing_owner_id: if req.owner_agent_id.trim().is_empty() {
                    None
                } else {
                    Some(req.owner_agent_id)
                },
                owner_name: req.owner_name,
                owner_model: req.owner_model,
                owner_engine: req.owner_engine,
            },
        )
        .await
        .map_err(bad_req)?;
        created = outcome.project;
        owner_agent_val = serde_json::to_value(&outcome.owner_agent).ok();
    }

    if !req.is_template && (req.auto_create_reviewer || !req.reviewer_agent_id.trim().is_empty()) {
        let outcome = super::owner::provision_project_reviewer(
            engine,
            &created,
            super::owner::ProvisionReviewerOptions {
                existing_reviewer_id: if req.reviewer_agent_id.trim().is_empty() {
                    None
                } else {
                    Some(req.reviewer_agent_id)
                },
                reviewer_name: req.reviewer_name,
                reviewer_model: req.reviewer_model,
                reviewer_engine: req.reviewer_engine,
            },
        )
        .await
        .map_err(bad_req)?;
        created = outcome.project;
        reviewer_agent_val = serde_json::to_value(&outcome.reviewer_agent).ok();
    }

    if !req.is_template && req.auto_create_group && created.chat_group_id.trim().is_empty() {
        if engine.groups.is_some() {
            let outcome = super::owner::provision_project_group(
                engine,
                &created,
                req.chat_group_name.as_deref(),
            )
            .await
            .map_err(bad_req)?;
            created = outcome.project;
            chat_group_val = serde_json::to_value(&outcome.group).ok();
        }
    }

    if !req.is_template && req.auto_init_owner && !created.owner_agent_id.trim().is_empty() {
        if let Ok(sid) = super::owner::trigger_project_initialization(engine, &created).await {
            init_session_id = Some(sid);
        }
    }

    let mut out = serde_json::to_value(created).unwrap_or_else(|_| json!({}));
    if let Some(obj) = out.as_object_mut() {
        if let Some(agent_v) = owner_agent_val {
            obj.insert("owner_agent".to_owned(), agent_v);
        }
        if let Some(rev_v) = reviewer_agent_val {
            obj.insert("reviewer_agent".to_owned(), rev_v);
        }
        if let Some(grp_v) = chat_group_val {
            obj.insert("chat_group".to_owned(), grp_v);
        }
        if let Some(sid) = init_session_id {
            obj.insert("init_session_id".to_owned(), Value::String(sid));
        }
    }
    Ok(out)
}

async fn update_project(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<UpdateProjectReq>,
) -> Result<Json<Value>, ApiError> {
    let snap = engine.store.get_snapshot(&id, true).map_err(bad_req)?;
    let next_ws = if req.init_workspace_dir || req.workspace_dir.is_some() {
        let raw = req
            .workspace_dir
            .as_deref()
            .unwrap_or(&snap.project.workspace_dir);
        let fallback_name = req.name.as_deref().unwrap_or(&snap.project.name);
        if raw.trim().is_empty() && !req.init_workspace_dir {
            Some(String::new())
        } else {
            Some(ensure_project_workspace_dir(
                &engine,
                raw,
                fallback_name,
                req.init_workspace_dir,
            )?)
        }
    } else {
        None
    };

    let next_git_url = match req.git_url.as_deref() {
        Some(raw) => Some(validate_git_url(raw)?),
        None => None,
    };

    let updated = engine
        .store
        .update_project(
            &id,
            UpdateProjectInput {
                name: req.name,
                workspace_id: req.workspace_id,
                description: req.description,
                group_id: req.group_id,
                status: req.status,
                starred: req.starred,
                is_template: req.is_template,
                template_category: req.template_category,
                workspace_dir: next_ws,
                git_url: next_git_url,
                cover: req.cover,
                background: req.background,
                owner_agent_id: req.owner_agent_id,
                reviewer_agent_id: req.reviewer_agent_id,
                chat_group_id: req.chat_group_id,
                meta: req.meta,
            },
        )
        .map_err(bad_req)?;
    super::owner::sync_bound_owner_metadata(&engine, &updated);
    Ok(Json(
        serde_json::to_value(updated).unwrap_or_else(|_| json!({})),
    ))
}

async fn bootstrap_project_owner(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<BootstrapOwnerReq>,
) -> Result<Json<Value>, ApiError> {
    let snap = engine
        .store
        .get_snapshot(&id, true)
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let outcome = super::owner::provision_project_owner(
        &engine,
        &snap.project,
        super::owner::ProvisionOwnerOptions {
            existing_owner_id: req.existing_owner_id,
            owner_name: req.owner_name,
            owner_model: req.owner_model,
            owner_engine: req.owner_engine,
        },
    )
    .await
    .map_err(bad_req)?;
    let init_session_id = if req.auto_init {
        Some(
            super::owner::trigger_project_initialization(&engine, &outcome.project)
                .await
                .map_err(bad_req)?,
        )
    } else {
        None
    };
    Ok(Json(json!({
        "project": outcome.project,
        "owner_agent": outcome.owner_agent,
        "created_new": outcome.created_new,
        "init_session_id": init_session_id,
    })))
}

async fn bootstrap_project_reviewer(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<BootstrapReviewerReq>,
) -> Result<Json<Value>, ApiError> {
    let snap = engine
        .store
        .get_snapshot(&id, true)
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let outcome = super::owner::provision_project_reviewer(
        &engine,
        &snap.project,
        super::owner::ProvisionReviewerOptions {
            existing_reviewer_id: req.existing_reviewer_id,
            reviewer_name: req.reviewer_name,
            reviewer_model: req.reviewer_model,
            reviewer_engine: req.reviewer_engine,
        },
    )
    .await
    .map_err(bad_req)?;
    Ok(Json(json!({
        "project": outcome.project,
        "reviewer_agent": outcome.reviewer_agent,
        "created_new": outcome.created_new,
    })))
}

async fn bootstrap_project_group(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<BootstrapGroupReq>,
) -> Result<Json<Value>, ApiError> {
    let snap = engine
        .store
        .get_snapshot(&id, true)
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let outcome =
        super::owner::provision_project_group(&engine, &snap.project, req.group_name.as_deref())
            .await
            .map_err(bad_req)?;
    Ok(Json(json!({
        "project": outcome.project,
        "chat_group": outcome.group,
        "created_new": outcome.created_new,
    })))
}

async fn init_project_owner(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let snap = engine
        .store
        .get_snapshot(&id, true)
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let session_id = super::owner::trigger_project_initialization(&engine, &snap.project)
        .await
        .map_err(bad_req)?;
    Ok(Json(json!({
        "ok": true,
        "project_id": snap.project.id,
        "owner_agent_id": snap.project.owner_agent_id,
        "session_id": session_id,
    })))
}

async fn create_owner_window(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<OwnerWindowReq>,
) -> Result<Json<Value>, ApiError> {
    let snap = engine
        .store
        .get_snapshot(&id, true)
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    let (agent_id, session_id) = super::owner::create_owner_parallel_window(
        &engine,
        &snap.project,
        req.title.as_deref(),
        req.worktree,
        req.worktree_repo.as_deref(),
        req.initial_prompt.as_deref(),
    )
    .await
    .map_err(bad_req)?;
    Ok(Json(json!({
        "ok": true,
        "project_id": snap.project.id,
        "agent_id": agent_id,
        "session_id": session_id,
    })))
}

async fn dispatch_project_task(
    State(engine): State<ProjectEngine>,
    Path((id, task_id)): Path<(String, String)>,
    Json(req): Json<super::owner::DispatchTaskOptions>,
) -> Result<Json<Value>, ApiError> {
    let outcome = super::owner::dispatch_task_to_owner_window(&engine, &id, &task_id, req)
        .await
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(outcome).unwrap_or_else(|_| json!({})),
    ))
}

async fn delete_project(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Query(q): Query<DeleteQuery>,
) -> Result<Json<Value>, ApiError> {
    let snap = engine.store.get_snapshot(&id, true).ok();
    engine.store.delete_project(&id, q.force).map_err(bad_req)?;

    let mut kb_docs_removed = 0usize;
    let mut experiences_removed = 0usize;
    let mut memories_purged = 0usize;

    if let Some(snap) = snap {
        let slug = super::owner::derive_project_slug(&snap.project);
        let shared_by_other_active = engine
            .store
            .list_active_projects()
            .unwrap_or_default()
            .into_iter()
            .any(|p| p.id != snap.project.id && super::owner::derive_project_slug(&p) == slug);

        if !shared_by_other_active {
            // Always evict stale `project:<slug>` KB index so recycled/deleted projects never
            // pollute live KB search.
            if let Some(ref lib_store) = engine.library_store {
                let col_id = format!("project:{slug}");
                kb_docs_removed = lib_store.delete_collection_cascade(&col_id).unwrap_or(0);
            }
            // On permanent delete (`force=true`), also clean up exclusively project-bound SOPs
            // and `domain:<slug>` memory records.
            if q.force {
                if let Some(ref experiences) = engine.experiences {
                    let filter = crate::library::experiences::ExperienceFilter {
                        project: Some(slug.clone()),
                        status: Some("all".to_owned()),
                        ..Default::default()
                    };
                    if let Ok(cards) = experiences.list(&filter) {
                        for card in cards {
                            if card.projects.len() == 1
                                && card.projects[0].eq_ignore_ascii_case(&slug)
                                && experiences.delete(&card.id).unwrap_or(false)
                            {
                                experiences_removed += 1;
                            }
                        }
                    }
                    let sop_dir = experiences
                        .exp_dir()
                        .join("_ai")
                        .join("experiences")
                        .join("projects")
                        .join(&slug);
                    if sop_dir.is_dir()
                        && std::fs::read_dir(&sop_dir)
                            .map(|mut rd| rd.next().is_none())
                            .unwrap_or(false)
                    {
                        let _ = std::fs::remove_dir(&sop_dir);
                    }
                }
                if let Some(ref rt) = engine.runtime {
                    let scope = format!("domain:{slug}");
                    memories_purged = rt.memory().purge_scope_records(&scope).unwrap_or(0);
                }
            }
        }
    }

    Ok(Json(json!({
        "ok": true,
        "cleanup": {
            "kb_docs_removed": kb_docs_removed,
            "experiences_removed": experiences_removed,
            "memories_purged": memories_purged,
        }
    })))
}

async fn copy_project(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<CopyProjectReq>,
) -> Result<Json<Value>, ApiError> {
    let ws = if let Some(ref w) = req.workspace_dir {
        if !w.trim().is_empty() && !req.as_template {
            Some(ensure_project_workspace_dir(
                &engine,
                w,
                req.name.as_deref().unwrap_or("project"),
                true,
            )?)
        } else {
            Some(String::new())
        }
    } else {
        None
    };
    let git_url = match req.git_url.as_deref() {
        Some(raw) => Some(validate_git_url(raw)?),
        None => None,
    };
    let copied = engine
        .store
        .copy_project(
            &id,
            req.name,
            req.description,
            req.group_id,
            req.workspace_id,
            ws,
            git_url,
            req.as_template,
            req.template_category,
        )
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(copied).unwrap_or_else(|_| json!({})),
    ))
}

async fn get_snapshot(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Query(q): Query<SnapshotQuery>,
) -> Result<Json<Value>, ApiError> {
    let snap = engine
        .store
        .get_snapshot(&id, q.include_inactive)
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    Ok(Json(
        serde_json::to_value(snap).unwrap_or_else(|_| json!({})),
    ))
}

async fn list_groups(
    State(engine): State<ProjectEngine>,
    Query(q): Query<WorkspaceQuery>,
) -> Result<Json<Value>, ApiError> {
    let groups = engine
        .store
        .list_groups(q.workspace_id.as_deref())
        .map_err(bad_req)?;
    Ok(Json(json!({ "items": groups })))
}

async fn create_group(
    State(engine): State<ProjectEngine>,
    Json(req): Json<GroupReq>,
) -> Result<Json<Value>, ApiError> {
    let group = engine
        .store
        .create_group(
            &req.name,
            &req.description,
            &req.parent_id,
            &req.workspace_id,
        )
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(group).unwrap_or_else(|_| json!({})),
    ))
}

async fn update_group(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<PatchGroupReq>,
) -> Result<Json<Value>, ApiError> {
    let group = engine
        .store
        .update_group(
            &id,
            req.name.as_deref(),
            req.description.as_deref(),
            req.parent_id.as_deref(),
        )
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(group).unwrap_or_else(|_| json!({})),
    ))
}

async fn delete_group(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    engine.store.delete_group(&id).map_err(bad_req)?;
    Ok(Json(json!({ "ok": true })))
}

async fn create_list(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<CreateListInput>,
) -> Result<Json<Value>, ApiError> {
    let list = engine.store.create_list(&id, req).map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(list).unwrap_or_else(|_| json!({})),
    ))
}

async fn reorder_lists(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<ReorderIdsReq>,
) -> Result<Json<Value>, ApiError> {
    engine
        .store
        .reorder_lists(&id, &req.list_ids)
        .map_err(bad_req)?;
    Ok(Json(json!({ "ok": true })))
}

async fn update_list(
    State(engine): State<ProjectEngine>,
    Path(list_id): Path<String>,
    Json(req): Json<UpdateListInput>,
) -> Result<Json<Value>, ApiError> {
    let list = engine.store.update_list(&list_id, req).map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(list).unwrap_or_else(|_| json!({})),
    ))
}

async fn delete_list(
    State(engine): State<ProjectEngine>,
    Path(list_id): Path<String>,
    Query(q): Query<DeleteQuery>,
) -> Result<Json<Value>, ApiError> {
    engine
        .store
        .delete_list(&list_id, q.force)
        .map_err(bad_req)?;
    Ok(Json(json!({ "ok": true })))
}

async fn create_task(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<CreateTaskInput>,
) -> Result<Json<Value>, ApiError> {
    let actor = if !req.owner.trim().is_empty() {
        req.owner.trim().to_owned()
    } else {
        "user".to_owned()
    };
    let task = engine.store.create_task(&id, req).map_err(bad_req)?;
    if !task.handler.trim().is_empty() {
        engine.notify_autonomy(&task, &actor, true);
    }
    Ok(Json(
        serde_json::to_value(task).unwrap_or_else(|_| json!({})),
    ))
}

async fn list_global_tasks(
    State(engine): State<ProjectEngine>,
    Query(q): Query<GlobalTasksQuery>,
) -> Result<Json<Value>, ApiError> {
    let tasks = engine
        .store
        .list_tasks_global(GlobalTaskFilter {
            project_id: q.project_id,
            project_slug: q.project,
            workflow_status: q.workflow_status.or(q.status),
            kind: q.kind,
            handler: q.handler,
            include_subtasks: q.include_subtasks.unwrap_or(false),
            limit: q.limit,
        })
        .map_err(bad_req)?;
    let total = tasks.len();
    Ok(Json(json!({
        "ok": true,
        "tasks": tasks,
        "total": total,
    })))
}

async fn create_global_task(
    State(engine): State<ProjectEngine>,
    Json(req): Json<CreateGlobalTaskReq>,
) -> Result<Json<Value>, ApiError> {
    let wf_status = req
        .workflow_status
        .clone()
        .or_else(|| req.status.clone())
        .unwrap_or_else(|| "open".to_owned());
    let description = req.description.or(req.detail).unwrap_or_default();
    let mut handler = req.handler.trim().to_owned();
    if handler.is_empty() && is_active_status(&wf_status) {
        if let Some(rt) = engine.runtime.as_ref() {
            let project_hint = if !req.project.trim().is_empty() {
                req.project.trim().to_owned()
            } else if !req.project_id.trim().is_empty() {
                engine
                    .store
                    .get_snapshot(&req.project_id, true)
                    .ok()
                    .map(|s| super::owner::derive_project_slug(&s.project))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            if !project_hint.is_empty() {
                handler = resolve_project_owner_agent(rt, &project_hint);
            }
        }
    }
    let actor = if !req.source.trim().is_empty() {
        req.source.trim().to_owned()
    } else if !req.owner.trim().is_empty() {
        req.owner.trim().to_owned()
    } else {
        "user".to_owned()
    };
    let task = engine
        .store
        .create_task_global(CreateGlobalTaskInput {
            project_id: req.project_id,
            project: req.project,
            list_id: req.list_id,
            title: req.title,
            description,
            priority: req.priority,
            kind: req.kind,
            workflow_status: wf_status,
            source: req.source,
            handler,
            owner: req.owner,
            window_id: req.window_id,
            note: req.note,
            tags: req.tags,
        })
        .map_err(bad_req)?;
    if !task.handler.trim().is_empty() {
        engine.notify_autonomy(&task, &actor, true);
    }
    Ok(Json(json!({
        "ok": true,
        "task": task,
    })))
}

async fn reorder_tasks(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<ReorderIdsReq>,
) -> Result<Json<Value>, ApiError> {
    let actor = req.actor.clone().unwrap_or_else(|| "user".to_owned());
    let changed = engine
        .store
        .reorder_tasks(
            &id,
            &req.target_list_id,
            &req.task_ids,
            &actor,
            req.allow_demote,
        )
        .map_err(bad_req)?;
    for task in &changed {
        if task.completed {
            let _ = super::spawn_task_completion_distill(&engine, task, None, None);
        }
        engine.notify_autonomy(task, "board", false);
    }
    Ok(Json(json!({ "ok": true, "tasks": changed })))
}

async fn batch_tasks(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<BatchTasksInput>,
) -> Result<Json<Value>, ApiError> {
    let actor = req.actor.clone().unwrap_or_else(|| "user".to_owned());
    let should_notify = matches!(
        req.action.trim().to_ascii_lowercase().as_str(),
        "complete" | "uncomplete" | "move"
    );
    let task_ids = req.task_ids.clone();
    let updated = engine.store.batch_tasks(&id, req).map_err(bad_req)?;
    if should_notify && updated > 0 {
        for tid in task_ids {
            if let Ok(detail) = engine.store.get_task_detail(&tid) {
                if detail.task.completed {
                    let _ = super::spawn_task_completion_distill(&engine, &detail.task, None, None);
                }
                engine.notify_autonomy(&detail.task, &actor, false);
            }
        }
    }
    Ok(Json(json!({ "ok": true, "updated": updated })))
}

async fn get_task_detail(
    State(engine): State<ProjectEngine>,
    Path(task_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let detail = engine
        .store
        .get_task_detail(&task_id)
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    Ok(Json(
        serde_json::to_value(detail).unwrap_or_else(|_| json!({})),
    ))
}

async fn update_task(
    State(engine): State<ProjectEngine>,
    Path(task_id): Path<String>,
    Json(req): Json<UpdateTaskInput>,
) -> Result<Json<Value>, ApiError> {
    let prev_completed = engine
        .store
        .get_task_detail(&task_id)
        .map(|d| d.task.completed)
        .unwrap_or(false);
    let actor = req.actor.clone().unwrap_or_else(|| "user".to_owned());
    let task = engine.store.update_task(&task_id, req).map_err(bad_req)?;
    if !prev_completed && task.completed {
        let _ = super::spawn_task_completion_distill(&engine, &task, None, None);
    }
    engine.notify_autonomy(&task, &actor, true);
    Ok(Json(
        serde_json::to_value(task).unwrap_or_else(|_| json!({})),
    ))
}

async fn relate_task(
    State(engine): State<ProjectEngine>,
    Path(task_id): Path<String>,
    Json(req): Json<RelateTaskReq>,
) -> Result<Json<Value>, ApiError> {
    let actor = req
        .actor
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("user")
        .to_owned();
    let Some(task) = engine
        .store
        .relate_task(
            &task_id,
            &req.action,
            req.related_seq,
            req.note.as_deref(),
            Some(&actor),
        )
        .map_err(bad_req)?
    else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("task '{task_id}' not found"),
        ));
    };
    if task.completed {
        let _ = super::spawn_task_completion_distill(&engine, &task, None, None);
    }
    engine.notify_autonomy(&task, &actor, true);
    Ok(Json(json!({ "ok": true, "task": task })))
}

async fn delete_task(
    State(engine): State<ProjectEngine>,
    Path(task_id): Path<String>,
    Query(q): Query<DeleteQuery>,
) -> Result<Json<Value>, ApiError> {
    engine
        .store
        .delete_task(&task_id, q.force)
        .map_err(bad_req)?;
    Ok(Json(json!({ "ok": true })))
}

async fn convert_task(
    State(engine): State<ProjectEngine>,
    Path(task_id): Path<String>,
    Json(req): Json<ConvertTaskReq>,
) -> Result<Json<Value>, ApiError> {
    let task = engine
        .store
        .convert_task(&task_id, req.parent_id.as_deref())
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(task).unwrap_or_else(|_| json!({})),
    ))
}

async fn restore_desc_version(
    State(engine): State<ProjectEngine>,
    Path((task_id, ver_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let task = engine
        .store
        .restore_desc_version(&task_id, &ver_id)
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(task).unwrap_or_else(|_| json!({})),
    ))
}

async fn add_link(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<LinkReq>,
) -> Result<Json<Value>, ApiError> {
    let link = engine
        .store
        .add_link(
            &id,
            &req.source_task_id,
            &req.target_task_id,
            &req.link_type,
        )
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(link).unwrap_or_else(|_| json!({})),
    ))
}

async fn delete_link(
    State(engine): State<ProjectEngine>,
    Path(link_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    engine.store.delete_link(&link_id).map_err(bad_req)?;
    Ok(Json(json!({ "ok": true })))
}

async fn add_attachment(
    State(engine): State<ProjectEngine>,
    Path(task_id): Path<String>,
    Json(req): Json<AttachmentReq>,
) -> Result<Json<Value>, ApiError> {
    let att = engine
        .store
        .add_attachment(
            &task_id,
            &req.file_path,
            &req.file_name,
            req.file_size,
            req.is_cover,
        )
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(att).unwrap_or_else(|_| json!({})),
    ))
}

async fn update_attachment(
    State(engine): State<ProjectEngine>,
    Path(att_id): Path<String>,
    Json(req): Json<PatchAttachmentReq>,
) -> Result<Json<Value>, ApiError> {
    let att = engine
        .store
        .update_attachment(&att_id, req.is_cover)
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(att).unwrap_or_else(|_| json!({})),
    ))
}

async fn delete_attachment(
    State(engine): State<ProjectEngine>,
    Path(att_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    engine.store.delete_attachment(&att_id).map_err(bad_req)?;
    Ok(Json(json!({ "ok": true })))
}

async fn add_comment(
    State(engine): State<ProjectEngine>,
    Path(task_id): Path<String>,
    Json(req): Json<CommentReq>,
) -> Result<Json<Value>, ApiError> {
    let cmt = engine
        .store
        .add_comment(&task_id, &req.author, &req.content)
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(cmt).unwrap_or_else(|_| json!({})),
    ))
}

async fn update_comment(
    State(engine): State<ProjectEngine>,
    Path(comment_id): Path<String>,
    Json(req): Json<CommentReq>,
) -> Result<Json<Value>, ApiError> {
    let cmt = engine
        .store
        .update_comment(&comment_id, &req.content)
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(cmt).unwrap_or_else(|_| json!({})),
    ))
}

async fn delete_comment(
    State(engine): State<ProjectEngine>,
    Path(comment_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    engine.store.delete_comment(&comment_id).map_err(bad_req)?;
    Ok(Json(json!({ "ok": true })))
}

async fn my_tasks(
    State(engine): State<ProjectEngine>,
    Query(q): Query<WorkspaceQuery>,
) -> Result<Json<Value>, ApiError> {
    let res = engine
        .store
        .my_tasks(q.workspace_id.as_deref())
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(res).unwrap_or_else(|_| json!({})),
    ))
}

async fn calendar_tasks(
    State(engine): State<ProjectEngine>,
    Query(q): Query<WorkspaceQuery>,
) -> Result<Json<Value>, ApiError> {
    let items = engine
        .store
        .calendar_tasks(q.workspace_id.as_deref())
        .map_err(bad_req)?;
    Ok(Json(json!({ "items": items })))
}

async fn get_analytics(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let res = engine.store.analytics(&id).map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(res).unwrap_or_else(|_| json!({})),
    ))
}

async fn list_activities(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Query(q): Query<ActivitiesQuery>,
) -> Result<Json<Value>, ApiError> {
    let items = engine
        .store
        .list_activities(&id, q.limit)
        .map_err(bad_req)?;
    Ok(Json(json!({ "items": items })))
}

async fn export_project(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Query(q): Query<ExportQuery>,
) -> Result<impl IntoResponse, ApiError> {
    if q.format.eq_ignore_ascii_case("csv") {
        let (name, csv) = engine.store.export_csv(&id).map_err(bad_req)?;
        let fname = format!("{}.csv", sanitize_project_slug(&name));
        let mut res = (StatusCode::OK, csv).into_response();
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("text/csv; charset=utf-8"),
        );
        if let Ok(val) = header::HeaderValue::from_str(&format!("attachment; filename=\"{fname}\""))
        {
            res.headers_mut().insert(header::CONTENT_DISPOSITION, val);
        }
        Ok(res)
    } else {
        let snap = engine.store.get_snapshot(&id, false).map_err(bad_req)?;
        let body = serde_json::to_string_pretty(&snap).unwrap_or_else(|_| "{}".into());
        let fname = format!("{}.json", sanitize_project_slug(&snap.project.name));
        let mut res = (StatusCode::OK, body).into_response();
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json; charset=utf-8"),
        );
        if let Ok(val) = header::HeaderValue::from_str(&format!("attachment; filename=\"{fname}\""))
        {
            res.headers_mut().insert(header::CONTENT_DISPOSITION, val);
        }
        Ok(res)
    }
}

async fn import_project(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<ImportReq>,
) -> Result<Json<Value>, ApiError> {
    let result = engine
        .store
        .import_tasks(&id, &req.format, &req.data)
        .map_err(bad_req)?;
    Ok(Json(
        serde_json::to_value(result).unwrap_or_else(|_| json!({})),
    ))
}

fn is_doc_ext(p: &FsPath) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "txt"))
}

fn read_git_branch(root: &FsPath) -> (bool, String) {
    let git_dir = root.join(".git");
    if !git_dir.exists() {
        return (false, String::new());
    }
    let head_file = if git_dir.is_dir() {
        git_dir.join("HEAD")
    } else {
        return (true, String::new());
    };
    let Ok(head) = std::fs::read_to_string(head_file) else {
        return (true, String::new());
    };
    let trimmed = head.trim();
    if let Some(branch) = trimmed.strip_prefix("ref: refs/heads/") {
        (true, branch.trim().to_owned())
    } else {
        (true, trimmed.chars().take(8).collect())
    }
}

async fn probe_dir(Json(req): Json<ProbeDirReq>) -> Result<Json<Value>, ApiError> {
    let raw = req.path.trim();
    if raw.is_empty() {
        return Err(bad_req("请输入目录路径"));
    }
    let expanded = expand_local_path(raw);
    if !expanded.exists() || !expanded.is_dir() {
        return Err(bad_req(format!(
            "目录不存在或不是有效文件夹：{}",
            expanded.display()
        )));
    }
    let canon = std::fs::canonicalize(&expanded).unwrap_or(expanded);
    let suggested_name = canon
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("project")
        .to_owned();
    let (is_git, git_branch) = read_git_branch(&canon);
    let git_url = if is_git {
        read_git_origin_url(&canon)
    } else {
        String::new()
    };

    let mut subdirs: Vec<String> = Vec::new();
    let mut doc_count = 0usize;
    if let Ok(rd) = std::fs::read_dir(&canon) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.')
                || matches!(
                    name.as_str(),
                    "node_modules" | "target" | "__pycache__" | "dist"
                )
            {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                subdirs.push(name);
            } else if meta.is_file() && is_doc_ext(&entry.path()) {
                doc_count += 1;
            }
        }
    }
    subdirs.sort_by_key(|a| a.to_lowercase());
    subdirs.truncate(16);

    let docs_candidate = canon.join("docs");
    let docs_dir = if docs_candidate.is_dir() {
        if let Ok(rd) = std::fs::read_dir(&docs_candidate) {
            for entry in rd.flatten().take(200) {
                if entry.path().is_file() && is_doc_ext(&entry.path()) {
                    doc_count += 1;
                }
            }
        }
        docs_candidate.to_string_lossy().replace('\\', "/")
    } else {
        canon.to_string_lossy().replace('\\', "/")
    };

    let mut desc_parts: Vec<String> = Vec::new();
    if is_git {
        desc_parts.push(if git_branch.is_empty() {
            "本机 Git 仓库".to_owned()
        } else {
            format!("本机 Git 仓库 ({git_branch})")
        });
    } else {
        desc_parts.push("本机目录项目".to_owned());
    }
    if !subdirs.is_empty() {
        let preview: Vec<&str> = subdirs.iter().take(6).map(String::as_str).collect();
        desc_parts.push(format!("模块：{}", preview.join(" / ")));
    }
    if doc_count > 0 {
        desc_parts.push(format!("含 {doc_count} 篇文档"));
    }

    Ok(Json(json!({
        "path": canon.to_string_lossy().replace('\\', "/"),
        "suggested_name": suggested_name,
        "is_git": is_git,
        "git_branch": git_branch,
        "git_url": git_url,
        "subdirs": subdirs,
        "docs_dir": docs_dir,
        "doc_count": doc_count,
        "suggested_description": desc_parts.join(" · "),
    })))
}

async fn list_project_files(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Query(q): Query<ProjectFilesQuery>,
) -> Result<Json<Value>, ApiError> {
    let (root, is_external) = resolve_project_root(&engine, &id)?;
    let (dir_path, rel_dir) = resolve_jailed_path(&root, &q.path)?;
    if !dir_path.exists() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "目录不存在"));
    }
    if !dir_path.is_dir() {
        return Err(bad_req("目标不是目录"));
    }

    let mut rows: Vec<(String, String, bool, u64, String, u128, String)> = Vec::new();
    let rd = std::fs::read_dir(&dir_path)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if matches!(name.as_str(), ".git" | ".trash") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let is_dir = meta.is_dir();
        let child_rel = if rel_dir.is_empty() {
            name.clone()
        } else {
            format!("{rel_dir}/{name}")
        };
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let modified = meta
            .modified()
            .ok()
            .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
            .unwrap_or_default();
        let size = if is_dir { 0 } else { meta.len() };
        let rev = file_revision(&meta);
        rows.push((name, child_rel, is_dir, size, modified, mtime_ns, rev));
    }

    let sort_key = q.sort.trim().to_ascii_lowercase();
    let desc = q.descending;
    rows.sort_by(|a, b| {
        let dir_ord = b.2.cmp(&a.2);
        if dir_ord != std::cmp::Ordering::Equal {
            return dir_ord;
        }
        let cmp = match sort_key.as_str() {
            "size" => a.3.cmp(&b.3),
            "modified" | "mtime" => a.5.cmp(&b.5),
            "kind" | "ext" => {
                let ext_a = FsPath::new(&a.0)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("");
                let ext_b = FsPath::new(&b.0)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("");
                ext_a
                    .to_lowercase()
                    .cmp(&ext_b.to_lowercase())
                    .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
            }
            _ => a.0.to_lowercase().cmp(&b.0.to_lowercase()),
        };
        if desc {
            cmp.reverse()
        } else {
            cmp
        }
    });

    let items: Vec<Value> = rows
        .into_iter()
        .map(|(name, rel, is_dir, size, modified_at, _, revision)| {
            json!({
                "name": name,
                "path": rel,
                "kind": if is_dir { "directory" } else { "file" },
                "size": size,
                "modified_at": modified_at,
                "revision": revision,
                "starred": false,
                "tags": [],
                "locked_by": null,
            })
        })
        .collect();

    Ok(Json(json!({
        "root_path": root.to_string_lossy().replace('\\', "/"),
        "path": rel_dir,
        "is_external": is_external,
        "items": items,
    })))
}

async fn read_project_file_content(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Query(q): Query<ProjectFilePathQuery>,
) -> Result<Json<Value>, ApiError> {
    let (root, _) = resolve_project_root(&engine, &id)?;
    let (file_path, rel_path) = resolve_jailed_path(&root, &q.path)?;
    if !file_path.exists() || !file_path.is_file() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "文件不存在"));
    }
    let meta = std::fs::metadata(&file_path)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let name = file_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_owned();
    let mime = mime_guess::from_path(&file_path)
        .first_or_octet_stream()
        .essence_str()
        .to_owned();
    let size = meta.len();
    if size > 2 * 1024 * 1024 {
        return Ok(Json(json!({
            "path": rel_path,
            "name": name,
            "size": size,
            "mime": mime,
            "is_binary": false,
            "too_large": true,
            "content": "",
        })));
    }
    let bytes = std::fs::read(&file_path)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if bytes.contains(&0) {
        return Ok(Json(json!({
            "path": rel_path,
            "name": name,
            "size": size,
            "mime": mime,
            "is_binary": true,
            "too_large": false,
            "content": "",
        })));
    }
    let content = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => {
            return Ok(Json(json!({
                "path": rel_path,
                "name": name,
                "size": size,
                "mime": mime,
                "is_binary": true,
                "too_large": false,
                "content": "",
            })));
        }
    };
    Ok(Json(json!({
        "path": rel_path,
        "name": name,
        "size": size,
        "mime": mime,
        "is_binary": false,
        "too_large": false,
        "content": content,
    })))
}

async fn serve_project_file_raw(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Query(q): Query<ProjectFilePathQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let (root, _) = resolve_project_root(&engine, &id)?;
    let (file_path, _) = resolve_jailed_path(&root, &q.path)?;
    if !file_path.exists() || !file_path.is_file() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "文件不存在"));
    }
    let bytes = tokio::fs::read(&file_path)
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mime = mime_guess::from_path(&file_path)
        .first_or_octet_stream()
        .essence_str()
        .to_owned();
    let filename = file_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file")
        .replace('"', "_");
    let disposition = if q.download {
        format!("attachment; filename=\"{filename}\"")
    } else {
        format!("inline; filename=\"{filename}\"")
    };
    let mut res = (StatusCode::OK, Body::from(bytes)).into_response();
    if let Ok(ct) = header::HeaderValue::from_str(&mime) {
        res.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    if let Ok(cd) = header::HeaderValue::from_str(&disposition) {
        res.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
    }
    Ok(res)
}

async fn write_project_file(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<ProjectFileWriteReq>,
) -> Result<Json<Value>, ApiError> {
    let (root, _) = resolve_project_root(&engine, &id)?;
    let (file_path, rel_path) = resolve_jailed_path(&root, &req.path)?;
    if rel_path.is_empty() {
        return Err(bad_req("文件名不能为空"));
    }
    if let Some(parent) = file_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    std::fs::write(&file_path, req.content.as_bytes())
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "path": rel_path })))
}

async fn mkdir_project_file(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<ProjectFileMkdirReq>,
) -> Result<Json<Value>, ApiError> {
    let (root, _) = resolve_project_root(&engine, &id)?;
    let (dir_path, rel_path) = resolve_jailed_path(&root, &req.path)?;
    if rel_path.is_empty() {
        return Err(bad_req("文件夹名不能为空"));
    }
    std::fs::create_dir_all(&dir_path)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "path": rel_path })))
}

async fn rename_project_file(
    State(engine): State<ProjectEngine>,
    Path(id): Path<String>,
    Json(req): Json<ProjectFileRenameReq>,
) -> Result<Json<Value>, ApiError> {
    let (root, _) = resolve_project_root(&engine, &id)?;
    let (src_path, src_rel) = resolve_jailed_path(&root, &req.from)?;
    let (dst_path, dst_rel) = resolve_jailed_path(&root, &req.to)?;
    if !src_path.exists() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "源文件不存在"));
    }
    if let Some(parent) = dst_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    std::fs::rename(&src_path, &dst_path)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "from": src_rel, "to": dst_rel })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_git_url_accepts_optional_and_safe_protocols() {
        let ok = |s: &str| validate_git_url(s).map_err(|e| e.message).unwrap();
        assert_eq!(ok(""), "");
        assert_eq!(ok("   "), "");
        assert_eq!(
            ok("https://github.com/astmora/astmora.git"),
            "https://github.com/astmora/astmora.git"
        );
        assert_eq!(
            ok("http://git.example.com/team/app"),
            "http://git.example.com/team/app"
        );
        assert_eq!(
            ok("ssh://git@github.com/astmora/astmora.git"),
            "ssh://git@github.com/astmora/astmora.git"
        );
        assert_eq!(
            ok("git@github.com:astmora/astmora.git"),
            "git@github.com:astmora/astmora.git"
        );
    }

    #[test]
    fn validate_git_url_rejects_unsafe_or_secret_inputs() {
        for bad in [
            "file:///etc/passwd",
            "ext::sh -c id",
            "--upload-pack=sh",
            "-oProxyCommand=sh",
            "https://user:secret@github.com/astmora/astmora.git",
            "https://github.com/astmora/astmora.git --depth=1",
            "git@github.com:../escape.git",
            "git@-badhost:org/repo.git",
            "not-a-git-url",
        ] {
            assert!(
                validate_git_url(bad).is_err(),
                "expected validate_git_url to reject: {bad}"
            );
        }
    }

    #[test]
    fn validate_git_branch_slug_and_sanitize_remote() {
        let ok_branch = |s: &str| validate_git_branch(s).map_err(|e| e.message).unwrap();
        assert_eq!(ok_branch(""), "");
        assert_eq!(ok_branch("main"), "main");
        assert_eq!(ok_branch("release/v1.0"), "release/v1.0");
        for bad in ["-b", "a..b", "feat branch", "a\\b"] {
            assert!(
                validate_git_branch(bad).is_err(),
                "expected validate_git_branch to reject: {bad}"
            );
        }

        assert_eq!(
            derive_repo_slug_from_git_url("https://github.com/astmora/astmora.git").as_deref(),
            Some("astmora")
        );
        assert_eq!(
            derive_repo_slug_from_git_url("git@github.com:astmora/my-app.git").as_deref(),
            Some("my-app")
        );

        assert_eq!(
            sanitize_remote_git_url("https://user:secret@github.com/astmora/demo.git"),
            "https://github.com/astmora/demo.git"
        );
        assert_eq!(
            sanitize_remote_git_url("git@github.com:astmora/demo.git"),
            "git@github.com:astmora/demo.git"
        );
    }

    /// #35 · 写侧活跃态降级实时复核闸门（store 层单点，覆盖 tools/HTTP/hub 全调用面）。
    /// 竞态形状：B 窗口持滞后队列快照（task 仍是 handling），update→open 必须被拒并留痕。
    #[test]
    fn update_skips_stale_demotion_of_active_task() {
        let store = crate::projects::ProjectStore::in_memory().unwrap();
        let created = store
            .create_task_global(crate::projects::CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "写侧降级闸门：滞后快照不得把 handling 拉回 open".to_owned(),
                description: "server/src/projects/store.rs update_task".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();

        // A 窗口接单：open → handling（handler=proj-astmora）。
        store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("handling".to_owned()),
                    actor: Some("proj-astmora".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();

        // B 窗口（体验官）持滞后快照 update→open：必须被拒。
        let err = store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("open".to_owned()),
                    actor: Some("product-experience-officer".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(
            err.contains("实时复核"),
            "guard message must guide re-verify: {err}"
        );
        assert!(
            err.contains("allow_demote"),
            "guard message must mention opt-in: {err}"
        );

        // 状态未被改动，且事件流出现 update_skipped_stale 审计留痕。
        let after = store.get_task_detail(&created.id).unwrap().task;
        assert_eq!(after.workflow_status, "handling");
        assert_eq!(after.handler, "proj-astmora");
        let (_, events) = store
            .get_task_with_events(&created.id)
            .unwrap()
            .expect("task with events");
        assert!(
            events.iter().any(|ev| ev.verb == "update_skipped_stale"),
            "stale demotion attempt must be audited: {:?}",
            events.iter().map(|ev| ev.verb.as_str()).collect::<Vec<_>>()
        );
    }

    /// #35 · 显式 allow_demote 放行合法降级；handler 本人降级不受限（不误伤回归）。
    #[test]
    fn update_allows_explicit_demote_optin_and_handler_self_demotion() {
        let store = crate::projects::ProjectStore::in_memory().unwrap();
        let created = store
            .create_task_global(crate::projects::CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "allow_demote 显式放行回归".to_owned(),
                description: "server/src/projects/store.rs update_task".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("handling".to_owned()),
                    actor: Some("proj-astmora".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();

        // 1) 合法打回：体验官带 allow_demote=true 显式降级 → 放行。
        let demoted = store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("open".to_owned()),
                    actor: Some("product-experience-officer".to_owned()),
                    allow_demote: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(demoted.workflow_status, "open");

        // 2) handler 本人降级不受闸门限制。
        store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("handling".to_owned()),
                    actor: Some("proj-astmora".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        let self_demoted = store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("backlog".to_owned()),
                    actor: Some("proj-astmora".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(self_demoted.workflow_status, "backlog");
    }

    /// #35 补充：Web UI / 工具枚举会下发 `reviewing` 字面值，而 normalize_status
    /// 不把它归一到 `review`（真值归一仅覆盖 in_review/verifying 等）——存量库里可能
    /// 残留该字面状态，闸门对「实时 reviewing → 非本人降级」同样必须拒绝。
    #[test]
    fn update_guard_covers_reviewing_literal_status() {
        let store = crate::projects::ProjectStore::in_memory().unwrap();
        let created = store
            .create_task_global(crate::projects::CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "reviewing 字面态同样受降级闸门保护".to_owned(),
                description: "server/src/projects/store.rs update_task".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        // normalize_status("reviewing") 原样保留该字面值，直接落库。
        store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("reviewing".to_owned()),
                    actor: Some("proj-astmora".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();

        let err = store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("open".to_owned()),
                    actor: Some("product-experience-officer".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(
            err.contains("实时复核"),
            "reviewing literal must be guarded: {err}"
        );
        let after = store.get_task_detail(&created.id).unwrap().task;
        assert_eq!(after.workflow_status, "reviewing");
    }

    /// #72 裁决①：拖拽换列（reorder）与批量移动（batch move）必须与 update_task
    /// 同口径过活跃态降级闸门——非 handler 凭滞后快照把 handling 卡拖回 open 列
    /// 必须被拒并留痕；带 allow_demote=true 重发后放行。防护目标由此从「只拦一半」
    /// 收敛为全路径一致。
    #[test]
    fn reorder_and_batch_move_respect_active_demotion_gate() {
        let store = crate::projects::ProjectStore::in_memory().unwrap();
        let proj = store
            .create_project(crate::projects::CreateProjectInput {
                name: "gate-reorder-fixture".to_owned(),
                skip_template_tasks: true,
                ..Default::default()
            })
            .unwrap();
        let created = store
            .create_task_global(crate::projects::CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "#72 拖拽/批量移动统一接入降级闸门".to_owned(),
                description: "server/src/projects/store.rs reorder_tasks/batch_tasks".to_owned(),
                project_id: proj.id.clone(),
                source: "product-experience-officer".to_owned(),
                handler: "proj-astmora".to_owned(),
                ..Default::default()
            })
            .unwrap();
        store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("handling".to_owned()),
                    actor: Some("proj-astmora".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();

        // 1) 拖拽路径：非 handler（体验官）把 handling 卡拖回 open 列 → 必须被拒。
        let project_id = proj.id.clone();
        let snap = store.get_snapshot(&project_id, false).unwrap();
        let open_list = snap
            .lists
            .iter()
            .find(|l| l.workflow_stage == "open")
            .map(|l| l.id.clone())
            .expect("open stage list exists");
        let err = store
            .reorder_tasks(
                &project_id,
                &open_list,
                &[created.id.clone()],
                "product-experience-officer",
                false,
            )
            .unwrap_err();
        assert!(
            err.contains("allow_demote"),
            "reorder guard must guide opt-in: {err}"
        );
        let after = store.get_task_detail(&created.id).unwrap().task;
        assert_eq!(
            after.workflow_status, "handling",
            "rejected drag must not mutate status"
        );
        let (_, events) = store
            .get_task_with_events(&created.id)
            .unwrap()
            .expect("task with events");
        assert!(
            events
                .iter()
                .any(|ev| ev.verb == "update_skipped_stale" && ev.note.contains("reorder")),
            "rejected drag must audit via reorder: {:?}",
            events
                .iter()
                .map(|ev| (&ev.verb, &ev.note))
                .collect::<Vec<_>>()
        );

        // 2) 确认后带 allow_demote=true 重发 → 放行并落位 open 列。
        let changed = store
            .reorder_tasks(
                &project_id,
                &open_list,
                &[created.id.clone()],
                "product-experience-officer",
                true,
            )
            .unwrap();
        assert_eq!(changed.len(), 1);
        let after = store.get_task_detail(&created.id).unwrap().task;
        assert_eq!(after.workflow_status, "open");
        assert_eq!(after.list_id, open_list);

        // 3) 批量移动路径：重新置 handling 后，非 handler 批量 move 回 open → 被拒；
        //    确认后 allow_demote → 放行。
        store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("handling".to_owned()),
                    actor: Some("proj-astmora".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        let err = store
            .batch_tasks(
                &project_id,
                crate::projects::BatchTasksInput {
                    task_ids: vec![created.id.clone()],
                    action: "move".to_owned(),
                    target_list_id: Some(open_list.clone()),
                    allow_demote: false,
                    actor: Some("product-experience-officer".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(
            err.contains("allow_demote"),
            "batch move guard must guide opt-in: {err}"
        );
        let after = store.get_task_detail(&created.id).unwrap().task;
        assert_eq!(after.workflow_status, "handling");
        let (_, events) = store
            .get_task_with_events(&created.id)
            .unwrap()
            .expect("task with events");
        assert!(
            events
                .iter()
                .any(|ev| ev.verb == "update_skipped_stale" && ev.note.contains("batch")),
            "rejected batch move must audit via batch: {:?}",
            events
                .iter()
                .map(|ev| (&ev.verb, &ev.note))
                .collect::<Vec<_>>()
        );
        store
            .batch_tasks(
                &project_id,
                crate::projects::BatchTasksInput {
                    task_ids: vec![created.id.clone()],
                    action: "move".to_owned(),
                    target_list_id: Some(open_list.clone()),
                    allow_demote: true,
                    actor: Some("product-experience-officer".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        let after = store.get_task_detail(&created.id).unwrap().task;
        assert_eq!(after.workflow_status, "open");

        // 4) handler 本人拖拽降级不受限（不误伤回归）。
        store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("handling".to_owned()),
                    actor: Some("proj-astmora".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        let changed = store
            .reorder_tasks(
                &project_id,
                &open_list,
                &[created.id.clone()],
                "proj-astmora",
                false,
            )
            .unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(
            store
                .get_task_detail(&created.id)
                .unwrap()
                .task
                .workflow_status,
            "open"
        );
    }

    /// #72 裁决④：handler 为空的活跃卡放行降级——「本人豁免」无法匹配时不应把
    /// 人工/任意调用方死锁在闸门外（滞后快照场景下 handler 空卡也无在途执行者）。
    #[test]
    fn unassigned_active_task_allows_demotion() {
        let store = crate::projects::ProjectStore::in_memory().unwrap();
        let created = store
            .create_task_global(crate::projects::CreateGlobalTaskInput {
                kind: "bug".to_owned(),
                title: "#72 空 handler 活跃卡放行降级".to_owned(),
                description: "server/src/projects/store.rs guard_active_demotion".to_owned(),
                project: "astmora".to_owned(),
                source: "product-experience-officer".to_owned(),
                handler: String::new(),
                ..Default::default()
            })
            .unwrap();
        store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("handling".to_owned()),
                    actor: Some("product-experience-officer".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        let demoted = store
            .update_task(
                &created.id,
                crate::projects::UpdateTaskInput {
                    workflow_status: Some("open".to_owned()),
                    actor: Some("product-experience-officer".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(demoted.workflow_status, "open");
    }
}
