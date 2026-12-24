//! HTTP API handlers for the Unified Trigger Center:
//! - `GET    /api/triggers`                  — Unified overview (triggers + agent schedules + system builtins + methods)
//! - `POST   /api/triggers`                  — Create trigger (returns one-time `external_secret` for external triggers)
//! - `GET    /api/triggers/{id}`             — Get single trigger detail + recent runs
//! - `PUT    /api/triggers/{id}`             — Update trigger
//! - `DELETE /api/triggers/{id}`             — Delete trigger and its runs
//! - `POST   /api/triggers/{id}/toggle`      — Quick enable/disable toggle
//! - `POST   /api/triggers/{id}/fire`        — Manual test fire (sync or async, optional payload)
//! - `POST   /api/triggers/{id}/rotate-secret` — Rotate external webhook secret
//! - `GET    /api/triggers/{id}/runs`        — List runs for a trigger
//! - `GET    /api/triggers/runs`             — Global recent runs across all triggers
//! - `GET    /api/triggers/methods`          — List whitelisted system methods
//! - `POST   /api/triggers/preview-cron`     — Preview next N fire times of a cron expression
//! - `POST   /api/triggers/system/{id}/fire` — Manually fire a system built-in trigger method
//! - `POST   /api/triggers/hook/{id_or_slug}` — Public self-authenticated external webhook ingress

use axum::{
    body::Bytes,
    extract::{Extension, Path, Query},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::triggers::{
    list_system_builtin_triggers, list_system_methods, preview_cron_fires, CreateTriggerInput,
    TriggerEngine, UpdateTriggerInput,
};

fn err_resp(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

#[derive(Debug, Default, Deserialize)]
pub struct ListTriggersQuery {
    #[serde(default)]
    pub include_inactive_schedules: bool,
}

pub async fn list_triggers(
    Extension(engine): Extension<TriggerEngine>,
    Query(q): Query<ListTriggersQuery>,
) -> Response {
    match engine.unified_overview(q.include_inactive_schedules) {
        Ok(overview) => Json(json!(overview)).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub async fn create_trigger(
    Extension(engine): Extension<TriggerEngine>,
    Json(input): Json<CreateTriggerInput>,
) -> Response {
    match engine.store().create(input) {
        Ok((rec, generated_secret)) => (
            StatusCode::CREATED,
            Json(json!({
                "ok": true,
                "trigger": rec.to_view(),
                "external_secret": generated_secret,
            })),
        )
            .into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

pub async fn get_trigger(
    Extension(engine): Extension<TriggerEngine>,
    Path(id): Path<String>,
) -> Response {
    let rec = match engine.store().get(&id) {
        Ok(Some(r)) => r,
        Ok(None) => return err_resp(StatusCode::NOT_FOUND, format!("trigger '{id}' not found")),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let runs = engine.store().list_runs(Some(&rec.id), 30).unwrap_or_default();
    Json(json!({
        "trigger": rec.to_view(),
        "runs": runs,
    }))
    .into_response()
}

pub async fn update_trigger(
    Extension(engine): Extension<TriggerEngine>,
    Path(id): Path<String>,
    Json(patch): Json<UpdateTriggerInput>,
) -> Response {
    match engine.store().update(&id, patch) {
        Ok(rec) => Json(json!({
            "ok": true,
            "trigger": rec.to_view(),
        }))
        .into_response(),
        Err(e) => {
            let status = if e.contains("not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            err_resp(status, e)
        }
    }
}

pub async fn delete_trigger(
    Extension(engine): Extension<TriggerEngine>,
    Path(id): Path<String>,
) -> Response {
    match engine.store().delete(&id) {
        Ok(true) => Json(json!({ "ok": true, "deleted": id })).into_response(),
        Ok(false) => err_resp(StatusCode::NOT_FOUND, format!("trigger '{id}' not found")),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct ToggleTriggerBody {
    #[serde(default)]
    pub enabled: Option<bool>,
}

pub async fn toggle_trigger(
    Extension(engine): Extension<TriggerEngine>,
    Path(id): Path<String>,
    body: Option<Json<ToggleTriggerBody>>,
) -> Response {
    let existing = match engine.store().get(&id) {
        Ok(Some(r)) => r,
        Ok(None) => return err_resp(StatusCode::NOT_FOUND, format!("trigger '{id}' not found")),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let next_enabled = body
        .and_then(|Json(b)| b.enabled)
        .unwrap_or(!existing.enabled);
    match engine.store().set_enabled(&id, next_enabled) {
        Ok(rec) => Json(json!({
            "ok": true,
            "trigger": rec.to_view(),
        }))
        .into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct FireTriggerBody {
    #[serde(default)]
    pub payload: Option<Value>,
    #[serde(default)]
    pub sync: Option<bool>,
}

pub async fn fire_trigger(
    Extension(engine): Extension<TriggerEngine>,
    Path(id): Path<String>,
    body: Option<Json<FireTriggerBody>>,
) -> Response {
    let b = body.map(|Json(v)| v).unwrap_or_default();
    let payload = b.payload.unwrap_or_else(|| json!({}));
    let sync = b.sync.unwrap_or(true);
    match engine.fire_manual(&id, payload, sync).await {
        Ok(out) => Json(json!(out)).into_response(),
        Err(e) => {
            let status = if e.contains("not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            err_resp(status, e)
        }
    }
}

pub async fn rotate_trigger_secret(
    Extension(engine): Extension<TriggerEngine>,
    Path(id): Path<String>,
) -> Response {
    match engine.store().rotate_secret(&id) {
        Ok((rec, secret)) => Json(json!({
            "ok": true,
            "trigger": rec.to_view(),
            "external_secret": secret,
        }))
        .into_response(),
        Err(e) => {
            let status = if e.contains("not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            err_resp(status, e)
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct ListRunsQuery {
    #[serde(default)]
    pub trigger_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

pub async fn list_trigger_runs(
    Extension(engine): Extension<TriggerEngine>,
    Path(id): Path<String>,
    Query(q): Query<ListRunsQuery>,
) -> Response {
    match engine.store().list_runs(Some(&id), q.limit.unwrap_or(50)) {
        Ok(runs) => Json(json!({ "runs": runs })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub async fn list_all_trigger_runs(
    Extension(engine): Extension<TriggerEngine>,
    Query(q): Query<ListRunsQuery>,
) -> Response {
    match engine
        .store()
        .list_runs(q.trigger_id.as_deref(), q.limit.unwrap_or(80))
    {
        Ok(runs) => Json(json!({ "runs": runs })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub async fn list_trigger_methods() -> Response {
    Json(json!({
        "methods": list_system_methods(),
        "system_builtins": list_system_builtin_triggers(),
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub struct PreviewCronBody {
    pub cron: String,
    #[serde(default)]
    pub count: Option<usize>,
}

pub async fn preview_cron(Json(body): Json<PreviewCronBody>) -> Response {
    match preview_cron_fires(&body.cron, body.count.unwrap_or(5)) {
        Ok(fires) => Json(json!({
            "ok": true,
            "fires": fires,
        }))
        .into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

pub async fn fire_system_builtin(
    Extension(engine): Extension<TriggerEngine>,
    Path(id): Path<String>,
) -> Response {
    let builtins = list_system_builtin_triggers();
    let Some(builtin) = builtins.into_iter().find(|b| b.id == id) else {
        return err_resp(
            StatusCode::NOT_FOUND,
            format!("system builtin trigger '{id}' not found"),
        );
    };
    match engine
        .fire_system_method_direct(&builtin.id, &builtin.system_method, builtin.default_params)
        .await
    {
        Ok(run) => Json(json!({
            "ok": run.status == "ok",
            "run": run,
        }))
        .into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct WebhookHookQuery {
    #[serde(default)]
    pub sync: Option<bool>,
}

/// Public self-authenticated external webhook ingress (`POST /api/triggers/hook/{id_or_slug}`).
pub async fn external_trigger_hook(
    Extension(engine): Extension<TriggerEngine>,
    Path(id_or_slug): Path<String>,
    Query(q): Query<WebhookHookQuery>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let outcome = engine
        .handle_external_webhook(&id_or_slug, &headers, q.sync, &raw_body)
        .await;
    let status = StatusCode::from_u16(outcome.status).unwrap_or(StatusCode::OK);
    (status, Json(outcome.body)).into_response()
}
