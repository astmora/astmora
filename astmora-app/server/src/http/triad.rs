use axum::{
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use astmora_core::domain::MAIN_SESSION_ID;

use crate::triad::{lessons::TriadRole, TriadService};

use super::{ApiError, AppState};

#[derive(Debug, Default, Deserialize)]
pub struct TriggerTriadBody {
    #[serde(default)]
    pub source_session_id: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub wait: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateTriadConfigBody {
    #[serde(default, alias = "coach_enabled")]
    pub review_enabled: Option<bool>,
    #[serde(default, alias = "coach_model")]
    pub reviewer_model: Option<String>,
    #[serde(default)]
    pub guardian_model: Option<String>,
    #[serde(default)]
    pub builder_model: Option<String>,
    #[serde(default)]
    pub reset_circuit_breaker: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct RollbackLessonBody {
    #[serde(default)]
    pub snapshot_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct GlobalTriadQuery {
    #[serde(default)]
    pub target_agent_id: Option<String>,
}

/// `GET /api/triad/overview?target_agent_id=...`
pub async fn get_global_triad_overview(
    Extension(triad): Extension<TriadService>,
    Query(query): Query<GlobalTriadQuery>,
) -> Result<Json<Value>, ApiError> {
    let overview = triad
        .global_overview(query.target_agent_id.as_deref())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!(overview)))
}

/// `GET /api/agent/{id}/review` (and compat alias `/api/agent/{id}/coach`)
pub async fn get_triad_overview(
    Extension(triad): Extension<TriadService>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let overview = triad
        .overview(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!(overview)))
}

/// `POST /api/agent/{id}/review/trigger`
/// Starts an async single-baton `A → B → C → A` cycle (or awaits it when `wait: true`).
pub async fn trigger_triad_cycle(
    State(state): State<AppState>,
    Extension(triad): Extension<TriadService>,
    Path(id): Path<String>,
    body: Option<Json<TriggerTriadBody>>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let source_session_id = req
        .source_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MAIN_SESSION_ID)
        .to_owned();
    let custom_prompt = req.prompt.clone();

    if req.wait {
        let run = triad
            .run_cycle(
                &id,
                &source_session_id,
                vec!["manual_trigger".to_owned()],
                custom_prompt,
                false,
            )
            .await
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        return Ok(Json(json!({
            "ok": true,
            "mode": "sync",
            "run": run,
        })));
    }

    if triad.baton_state(&id).active {
        return Ok(Json(json!({
            "ok": true,
            "started": false,
            "already_running": true,
            "baton": triad.baton_state(&id),
            "message": "接力棒正在运行中（单令牌互斥，等待当前轮完成）",
        })));
    }

    let svc = triad.clone();
    let aid = id.clone();
    let src = source_session_id.clone();
    tokio::spawn(async move {
        let _ = svc
            .run_cycle(
                &aid,
                &src,
                vec!["manual_trigger".to_owned()],
                custom_prompt,
                false,
            )
            .await;
    });

    Ok(Json(json!({
        "ok": true,
        "started": true,
        "source_session_id": source_session_id,
        "message": "已异步启动 A→B→C→A 单令牌自优化接力环",
    })))
}

/// `POST /api/agent/{id}/review/proposals/{run_id}/rollback`
pub async fn rollback_triad_proposal(
    Extension(triad): Extension<TriadService>,
    Path((id, run_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let res = triad
        .rollback_run(&id, &run_id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(res))
}

/// `POST /api/agent/{id}/review/lessons/{role}/rollback`
pub async fn rollback_role_lessons(
    Extension(triad): Extension<TriadService>,
    Path((id, role)): Path<(String, String)>,
    body: Option<Json<RollbackLessonBody>>,
) -> Result<Json<Value>, ApiError> {
    let Some(parsed_role) = TriadRole::parse(&role) else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("invalid role '{role}' (expected reviewer | guardian | builder)"),
        ));
    };
    let snap_id = body.and_then(|b| b.0.snapshot_id);
    let restored = triad
        .lessons()
        .rollback(&id, parsed_role, snap_id.as_deref())
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "agent_id": id,
        "role": parsed_role.as_str(),
        "lessons": restored,
    })))
}

/// `PATCH /api/agent/{id}/review/config` (and compat alias `/api/agent/{id}/coach/config`)
pub async fn update_triad_config(
    State(state): State<AppState>,
    Extension(triad): Extension<TriadService>,
    Path(id): Path<String>,
    Json(body): Json<UpdateTriadConfigBody>,
) -> Result<Json<Value>, ApiError> {
    let mut cfg = state.runtime.agents().get(&id)?;
    if let Some(enabled) = body.review_enabled {
        cfg.review_enabled = enabled;
    }
    if let Some(model) = body.reviewer_model {
        cfg.reviewer_model = normalize_opt_model(&model);
    }
    if let Some(model) = body.guardian_model {
        cfg.guardian_model = normalize_opt_model(&model);
    }
    if let Some(model) = body.builder_model {
        cfg.builder_model = normalize_opt_model(&model);
    }
    cfg.updated_at = chrono::Utc::now();
    state.runtime.agents().save(&cfg)?;
    if body.reset_circuit_breaker {
        let _ = triad.reset_circuit_breaker(&id);
    }
    Ok(Json(json!({
        "ok": true,
        "agent_id": cfg.id,
        "review_enabled": cfg.review_enabled,
        "reviewer_model": cfg.reviewer_model,
        "guardian_model": cfg.guardian_model,
        "builder_model": cfg.builder_model,
        "guard_status": triad.guard_status(&cfg.id),
    })))
}

fn normalize_opt_model(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}
