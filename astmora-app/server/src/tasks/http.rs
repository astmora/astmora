//! HTTP REST API for the Unified Task Center (`/api/tasks/*`).

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, patch, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    store::{
        AddRetrospectiveInput, CreateWorkTaskInput, CreateWorkTaskStepInput, ListWorkTasksFilter,
        UpdateWorkTaskInput, UpdateWorkTaskStepInput,
    },
    TaskCenterService,
};

pub fn router(service: TaskCenterService) -> Router {
    Router::new()
        .route("/", get(list_tasks).post(create_task))
        .route("/counts", get(get_counts))
        .route("/dev-branch/status", get(get_dev_branch_status))
        .route("/dev-branch/diff", get(get_dev_branch_diff))
        .route("/dev-branch/merge-main", post(merge_dev_branch_to_main))
        .route("/{id}", get(get_task).patch(update_task))
        .route("/{id}/approve", post(approve_task))
        .route("/{id}/cancel", post(cancel_task))
        .route("/{id}/steps", post(add_step))
        .route("/{id}/steps/{step_id}", patch(update_step))
        .route("/{id}/steps/{step_id}/dispatch", post(dispatch_step))
        .route("/{id}/worktrees/{wt_id}/diff", get(get_task_worktree_diff))
        .route("/{id}/worktrees/{wt_id}/merge", post(merge_task_worktree))
        .route(
            "/{id}/worktrees/{wt_id}/merge-dev",
            post(merge_task_worktree_to_dev),
        )
        .route(
            "/{id}/worktrees/{wt_id}/request-hub-review",
            post(request_hub_dev_review),
        )
        .route("/{id}/worktrees/{wt_id}/discard", post(discard_task_worktree))
        .route("/{id}/retrospectives", post(add_retrospective))
        .route(
            "/{id}/retrospectives/{ret_id}/spawn-task",
            post(spawn_task_from_retrospective),
        )
        .with_state(service)
}

fn err_resp(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "ok": false, "error": msg.into() })))
}

#[derive(Debug, Default, Deserialize)]
struct ListQuery {
    status: Option<String>,
    kind: Option<String>,
    owner_agent_id: Option<String>,
    session_id: Option<String>,
    parent_task_id: Option<String>,
    attention_only: Option<bool>,
    q: Option<String>,
    limit: Option<usize>,
}

async fn list_tasks(
    State(svc): State<TaskCenterService>,
    Query(q): Query<ListQuery>,
) -> impl IntoResponse {
    let filter = ListWorkTasksFilter {
        status: q.status,
        kind: q.kind,
        owner_agent_id: q.owner_agent_id,
        origin_session_id: q.session_id,
        parent_task_id: q.parent_task_id,
        attention_only: q.attention_only.unwrap_or(false),
        q: q.q,
        limit: q.limit.unwrap_or(100),
    };
    match (svc.store().list_tasks(&filter), svc.store().counts()) {
        (Ok(items), Ok(counts)) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "counts": counts, "items": items })),
        ),
        (Err(e), _) | (_, Err(e)) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn get_counts(State(svc): State<TaskCenterService>) -> impl IntoResponse {
    match svc.store().counts() {
        Ok(counts) => (StatusCode::OK, Json(json!({ "ok": true, "counts": counts }))),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn create_task(
    State(svc): State<TaskCenterService>,
    Json(mut body): Json<CreateWorkTaskInput>,
) -> impl IntoResponse {
    if body.source.is_none() {
        body.source = Some("manual".to_owned());
    }
    if body.actor_kind.is_none() {
        body.actor_kind = Some("user".to_owned());
        body.actor_id = Some("owner".to_owned());
        body.actor_label = Some("主人".to_owned());
    }
    match svc.create_task(body) {
        Ok(detail) => {
            let worktrees = svc.worktrees_for_task(&detail);
            (
                StatusCode::CREATED,
                Json(json!({ "ok": true, "detail": detail, "worktrees": worktrees })),
            )
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn get_task(
    State(svc): State<TaskCenterService>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    match svc.store().get_task_detail(&id) {
        Ok(Some(detail)) => {
            let worktrees = svc.worktrees_for_task(&detail);
            (
                StatusCode::OK,
                Json(json!({ "ok": true, "detail": detail, "worktrees": worktrees })),
            )
        }
        Ok(None) => err_resp(StatusCode::NOT_FOUND, format!("task not found: {id}")),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn update_task(
    State(svc): State<TaskCenterService>,
    Path(id): Path<String>,
    Json(patch): Json<UpdateWorkTaskInput>,
) -> impl IntoResponse {
    match svc
        .store()
        .update_task(&id, patch, "user", "owner", "主人")
    {
        Ok(task) => {
            svc.emit_updated("updated", Some(&task.id));
            (StatusCode::OK, Json(json!({ "ok": true, "task": task })))
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Debug, Default, Deserialize)]
struct ApproveBody {
    note: Option<String>,
    auto_dispatch: Option<bool>,
}

async fn approve_task(
    State(svc): State<TaskCenterService>,
    Path(id): Path<String>,
    body: Option<Json<ApproveBody>>,
) -> impl IntoResponse {
    let note = body.as_ref().and_then(|Json(b)| b.note.as_deref());
    let auto_dispatch = body.as_ref().and_then(|Json(b)| b.auto_dispatch).unwrap_or(true);
    match svc.store().approve_task(&id, note, "主人") {
        Ok(task) => {
            svc.emit_updated("approved", Some(&task.id));
            let dispatched = if auto_dispatch {
                svc.dispatch_next_runnable_step(&task.id, "user", "owner", "主人")
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            let latest = svc.store().get_task_detail(&task.id).ok().flatten();
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "task": latest.as_ref().map(|d| &d.task).unwrap_or(&task),
                    "detail": latest,
                    "dispatched": dispatched,
                })),
            )
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Debug, Default, Deserialize)]
struct CancelBody {
    summary: Option<String>,
}

async fn cancel_task(
    State(svc): State<TaskCenterService>,
    Path(id): Path<String>,
    body: Option<Json<CancelBody>>,
) -> impl IntoResponse {
    let patch = UpdateWorkTaskInput {
        status: Some("cancelled".to_owned()),
        summary: body.and_then(|Json(b)| b.summary),
        ..Default::default()
    };
    match svc.store().update_task(&id, patch, "user", "owner", "主人") {
        Ok(task) => {
            svc.emit_updated("cancelled", Some(&task.id));
            (StatusCode::OK, Json(json!({ "ok": true, "task": task })))
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn add_step(
    State(svc): State<TaskCenterService>,
    Path(id): Path<String>,
    Json(step): Json<CreateWorkTaskStepInput>,
) -> impl IntoResponse {
    match svc
        .store()
        .plan_steps(&id, vec![step], false, "user", "owner", "主人")
    {
        Ok(steps) => {
            svc.emit_updated("step_added", Some(&id));
            (StatusCode::CREATED, Json(json!({ "ok": true, "steps": steps })))
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn update_step(
    State(svc): State<TaskCenterService>,
    Path((id, step_id)): Path<(String, String)>,
    Json(patch): Json<UpdateWorkTaskStepInput>,
) -> impl IntoResponse {
    let ready_wt = svc.ready_worktree_ids();
    match svc.store().update_step(
        &step_id,
        patch,
        &ready_wt,
        "user",
        "owner",
        "主人",
        None,
    ) {
        Ok((step, task)) => {
            svc.emit_updated("step_updated", Some(&id));
            (
                StatusCode::OK,
                Json(json!({ "ok": true, "step": step, "task": task })),
            )
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn dispatch_step(
    State(svc): State<TaskCenterService>,
    Path((id, step_id)): Path<(String, String)>,
) -> impl IntoResponse {
    match svc
        .dispatch_step(&id, &step_id, None, "user", "owner", "主人")
        .await
    {
        Ok(res) => (StatusCode::OK, Json(res)),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn get_task_worktree_diff(
    State(svc): State<TaskCenterService>,
    Path((_id, wt_id)): Path<(String, String)>,
) -> impl IntoResponse {
    match svc.runtime().worktrees().diff_worktree(&wt_id) {
        Ok((worktree, files)) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "worktree": worktree, "files": files })),
        ),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Debug, Default, Deserialize)]
struct MergeBody {
    squash: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct DevBranchQuery {
    repo_dir: Option<String>,
}

async fn get_dev_branch_status(
    State(svc): State<TaskCenterService>,
    Query(q): Query<DevBranchQuery>,
) -> impl IntoResponse {
    let is_maintainer = svc.is_maintainer_mode();
    match svc.dev_branch_status(q.repo_dir.as_deref()) {
        Ok(status) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "evolution_mode": if is_maintainer { "maintainer" } else { "client" },
                "status": status,
            })),
        ),
        Err(e) => (
            StatusCode::OK,
            Json(json!({
                "ok": false,
                "evolution_mode": if is_maintainer { "maintainer" } else { "client" },
                "error": e,
            })),
        ),
    }
}

async fn get_dev_branch_diff(
    State(svc): State<TaskCenterService>,
    Query(q): Query<DevBranchQuery>,
) -> impl IntoResponse {
    match svc.dev_branch_diff(q.repo_dir.as_deref()) {
        Ok(res) => (StatusCode::OK, Json(res)),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Debug, Default, Deserialize)]
struct MergeDevToMainBody {
    repo_dir: Option<String>,
    squash: Option<bool>,
}

async fn merge_dev_branch_to_main(
    State(svc): State<TaskCenterService>,
    body: Option<Json<MergeDevToMainBody>>,
) -> impl IntoResponse {
    let repo_dir = body.as_ref().and_then(|Json(b)| b.repo_dir.as_deref());
    let squash = body.as_ref().and_then(|Json(b)| b.squash).unwrap_or(false);
    match svc.merge_dev_branch_to_main(repo_dir, squash) {
        Ok(res) => (StatusCode::OK, Json(res)),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Debug, Default, Deserialize)]
struct MergeToDevBody {
    review_note: Option<String>,
}

async fn merge_task_worktree_to_dev(
    State(svc): State<TaskCenterService>,
    Path((id, wt_id)): Path<(String, String)>,
    body: Option<Json<MergeToDevBody>>,
) -> impl IntoResponse {
    let note = body.as_ref().and_then(|Json(b)| b.review_note.as_deref());
    match svc.merge_task_worktree_to_dev(&id, &wt_id, "user", "owner", "主人", note) {
        Ok(res) => (StatusCode::OK, Json(res)),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn request_hub_dev_review(
    State(svc): State<TaskCenterService>,
    Path((id, wt_id)): Path<(String, String)>,
) -> impl IntoResponse {
    match svc.trigger_hub_dev_review(&id, None, &wt_id) {
        Ok(res) => (StatusCode::OK, Json(res)),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn merge_task_worktree(
    State(svc): State<TaskCenterService>,
    Path((id, wt_id)): Path<(String, String)>,
    body: Option<Json<MergeBody>>,
) -> impl IntoResponse {
    let squash = body.and_then(|Json(b)| b.squash).unwrap_or(true);
    match svc.merge_task_worktree(&id, &wt_id, squash) {
        Ok(res) => (StatusCode::OK, Json(res)),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Debug, Default, Deserialize)]
struct DiscardBody {
    force: Option<bool>,
    rework_note: Option<String>,
}

async fn discard_task_worktree(
    State(svc): State<TaskCenterService>,
    Path((id, wt_id)): Path<(String, String)>,
    body: Option<Json<DiscardBody>>,
) -> impl IntoResponse {
    let force = body.as_ref().and_then(|Json(b)| b.force).unwrap_or(false);
    let note = body.as_ref().and_then(|Json(b)| b.rework_note.as_deref());
    match svc.discard_task_worktree(&id, &wt_id, force, note, None) {
        Ok(res) => (StatusCode::OK, Json(res)),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn add_retrospective(
    State(svc): State<TaskCenterService>,
    Path(id): Path<String>,
    Json(body): Json<AddRetrospectiveInput>,
) -> impl IntoResponse {
    match svc
        .store()
        .add_retrospective(&id, body, "user", "owner", "主人")
    {
        Ok(retro) => {
            svc.emit_updated("retrospective_added", Some(&id));
            (
                StatusCode::CREATED,
                Json(json!({ "ok": true, "retrospective": retro })),
            )
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Debug, Default, Deserialize)]
struct SpawnRetroTaskBody {
    owner_agent_id: Option<String>,
}

async fn spawn_task_from_retrospective(
    State(svc): State<TaskCenterService>,
    Path((id, ret_id)): Path<(String, String)>,
    body: Option<Json<SpawnRetroTaskBody>>,
) -> impl IntoResponse {
    let detail = match svc.store().get_task_detail(&id) {
        Ok(Some(d)) => d,
        Ok(None) => return err_resp(StatusCode::NOT_FOUND, format!("task not found: {id}")),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let Some(retro) = detail.retrospectives.iter().find(|r| r.id == ret_id) else {
        return err_resp(StatusCode::NOT_FOUND, format!("retrospective not found: {ret_id}"));
    };
    let owner = body
        .and_then(|Json(b)| b.owner_agent_id)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| detail.task.owner_agent_id.clone());
    let kind = if retro.kind == "error" || retro.kind == "friction" {
        "bugfix"
    } else {
        "evolution"
    };
    let created = match svc.create_task(CreateWorkTaskInput {
        title: retro.title.clone(),
        goal: Some(if retro.detail.trim().is_empty() {
            retro.title.clone()
        } else {
            retro.detail.clone()
        }),
        kind: Some(kind.to_owned()),
        source: Some("manual".to_owned()),
        risk_level: Some(retro.severity.clone()),
        owner_agent_id: Some(owner.clone()),
        parent_task_id: Some(detail.task.id.clone()),
        parent_step_id: retro.step_id.clone(),
        steps: vec![CreateWorkTaskStepInput {
            title: "复盘改进实现与验证".to_owned(),
            detail: Some(retro.detail.clone()),
            executor_kind: Some("delegate_agent".to_owned()),
            target_agent_id: Some(owner),
            executor_role: Some("forge".to_owned()),
            use_worktree: Some(true),
            ..Default::default()
        }],
        actor_kind: Some("user".to_owned()),
        actor_id: Some("owner".to_owned()),
        actor_label: Some("主人".to_owned()),
        ..Default::default()
    }) {
        Ok(d) => d,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
    };
    let _ = svc
        .store()
        .link_retrospective_spawned_task(&ret_id, &created.task.id);
    svc.emit_updated("retro_spawned_task", Some(&detail.task.id));
    (
        StatusCode::CREATED,
        Json(json!({ "ok": true, "detail": created })),
    )
}
