use axum::{
    extract::{Extension, Query},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::http::ApiError;

use super::{
    autonomy::HubAutonomyMode,
    gatekeeper::HubControlService,
    store::{HubAutonomyPolicy, HubDecisionStatus, HubGatekeeperPolicy},
};

#[derive(Debug, Default, Deserialize)]
pub struct UpdateGatekeeperBody {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub intercept_choices: Option<bool>,
    #[serde(default)]
    pub choice_timeout_secs: Option<u64>,
    #[serde(default)]
    pub intercept_approvals: Option<bool>,
    #[serde(default)]
    pub max_auto_approve_risk: Option<crate::runtime::RiskLevel>,
    #[serde(default)]
    pub intercept_incidents: Option<bool>,
    #[serde(default)]
    pub notify_on_auto_decision: Option<bool>,
    #[serde(default)]
    pub approval_timeout_secs: Option<u64>,
    #[serde(default)]
    pub incident_timeout_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateHubAutonomyBody {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub sensor_interval_secs: Option<u64>,
    #[serde(default)]
    pub self_heal_cooldown_secs: Option<u64>,
    #[serde(default)]
    pub tactical_interval_secs: Option<u64>,
    #[serde(default)]
    pub reflect_interval_secs: Option<u64>,
    #[serde(default)]
    pub explore_interval_secs: Option<u64>,
    #[serde(default)]
    pub cycle_timeout_secs: Option<u64>,
    #[serde(default)]
    pub max_daily_cycles: Option<usize>,
    #[serde(default)]
    pub allow_web_exploration: Option<bool>,
    #[serde(default)]
    pub allow_self_evolution: Option<bool>,
    #[serde(default)]
    pub allow_auto_circuit_reset: Option<bool>,
    #[serde(default)]
    pub notify_digest: Option<bool>,
    #[serde(default)]
    pub hub_only_orchestration: Option<bool>,
    #[serde(default)]
    pub fixed_brain_windows: Option<bool>,
    #[serde(default)]
    pub tactical_model: Option<String>,
    #[serde(default)]
    pub ops_model: Option<String>,
    #[serde(default)]
    pub strategy_model: Option<String>,
    #[serde(default)]
    pub brain_max_hot_entries: Option<usize>,
    #[serde(default)]
    pub max_dirty_files_before_freeze: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PulseHubAutonomyBody {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub force: Option<bool>,
    #[serde(default)]
    pub wait: Option<bool>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListDecisionsQuery {
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub kind: Option<String>,
}

pub async fn get_gatekeeper(Extension(hub): Extension<HubControlService>) -> Json<Value> {
    let policy = hub.policy();
    let pending_choices_count = hub
        .bus()
        .list_choices_with_options(None, None, true, true)
        .items
        .len();
    let pending_approvals_count = hub.runtime().list_pending_approvals().len();
    let recent_auto_count = hub
        .decisions()
        .list(200, None)
        .map(|items| {
            items
                .into_iter()
                .filter(|r| r.status == HubDecisionStatus::AutoResolved)
                .count()
        })
        .unwrap_or(0);

    Json(json!({
        "policy": policy,
        "pending_choices_count": pending_choices_count,
        "pending_approvals_count": pending_approvals_count,
        "recent_auto_count": recent_auto_count,
    }))
}

pub async fn update_gatekeeper(
    Extension(hub): Extension<HubControlService>,
    Json(body): Json<UpdateGatekeeperBody>,
) -> Result<Json<Value>, ApiError> {
    let mut next: HubGatekeeperPolicy = hub.policy();
    if let Some(v) = body.enabled {
        next.enabled = v;
    }
    if let Some(v) = body.intercept_choices {
        next.intercept_choices = v;
    }
    if let Some(v) = body.choice_timeout_secs {
        next.choice_timeout_secs = v;
    }
    if let Some(v) = body.intercept_approvals {
        next.intercept_approvals = v;
    }
    if let Some(v) = body.max_auto_approve_risk {
        next.max_auto_approve_risk = v;
    }
    if let Some(v) = body.intercept_incidents {
        next.intercept_incidents = v;
    }
    if let Some(v) = body.notify_on_auto_decision {
        next.notify_on_auto_decision = v;
    }
    if let Some(v) = body.approval_timeout_secs {
        next.approval_timeout_secs = v;
    }
    if let Some(v) = body.incident_timeout_secs {
        next.incident_timeout_secs = v;
    }
    let saved = hub
        .update_policy(next)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "policy": saved })))
}

pub async fn get_hub_autonomy(Extension(hub): Extension<HubControlService>) -> Json<Value> {
    Json(hub.autonomy_status_snapshot())
}

pub async fn update_hub_autonomy(
    Extension(hub): Extension<HubControlService>,
    Json(body): Json<UpdateHubAutonomyBody>,
) -> Result<Json<Value>, ApiError> {
    let mut next: HubAutonomyPolicy = hub.autonomy_policy();
    if let Some(v) = body.enabled {
        next.enabled = v;
    }
    if let Some(v) = body.sensor_interval_secs {
        next.sensor_interval_secs = v;
    }
    if let Some(v) = body.self_heal_cooldown_secs {
        next.self_heal_cooldown_secs = v;
    }
    if let Some(v) = body.tactical_interval_secs {
        next.tactical_interval_secs = v;
    }
    if let Some(v) = body.reflect_interval_secs {
        next.reflect_interval_secs = v;
    }
    if let Some(v) = body.explore_interval_secs {
        next.explore_interval_secs = v;
    }
    if let Some(v) = body.cycle_timeout_secs {
        next.cycle_timeout_secs = v;
    }
    if let Some(v) = body.max_daily_cycles {
        next.max_daily_cycles = v;
    }
    if let Some(v) = body.allow_web_exploration {
        next.allow_web_exploration = v;
    }
    if let Some(v) = body.allow_self_evolution {
        next.allow_self_evolution = v;
    }
    if let Some(v) = body.allow_auto_circuit_reset {
        next.allow_auto_circuit_reset = v;
    }
    if let Some(v) = body.notify_digest {
        next.notify_digest = v;
    }
    if let Some(v) = body.hub_only_orchestration {
        next.hub_only_orchestration = v;
    }
    if let Some(v) = body.fixed_brain_windows {
        next.fixed_brain_windows = v;
    }
    if let Some(v) = body.tactical_model {
        let trimmed = v.trim();
        next.tactical_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(v) = body.ops_model {
        let trimmed = v.trim();
        next.ops_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(v) = body.strategy_model {
        let trimmed = v.trim();
        next.strategy_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(v) = body.brain_max_hot_entries {
        next.brain_max_hot_entries = v;
    }
    if let Some(v) = body.max_dirty_files_before_freeze {
        next.max_dirty_files_before_freeze = v;
    }
    let saved = hub
        .update_autonomy_policy(next)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "policy": saved })))
}

pub async fn pulse_hub_autonomy(
    Extension(hub): Extension<HubControlService>,
    body: Option<Json<PulseHubAutonomyBody>>,
) -> Result<Json<Value>, ApiError> {
    let body = body.map(|b| b.0).unwrap_or_default();
    let mode = match body
        .mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match HubAutonomyMode::parse(raw) {
            Some(m) => Some(m),
            None => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "invalid hub autonomy mode `{raw}` (expected self_heal|tactical_plan|self_reflect|strategic_explore)"
                    ),
                ));
            }
        },
        None => None,
    };
    let force = body.force.unwrap_or(true);
    let wait = body.wait.unwrap_or(false);
    let reason = body
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("http_pulse")
        .to_owned();

    if wait {
        let out = hub
            .run_autonomy_cycle(mode, force, &reason)
            .await
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        Ok(Json(out))
    } else {
        let svc = hub.clone();
        tokio::spawn(async move {
            if let Err(err) = svc.run_autonomy_cycle(mode, force, &reason).await {
                tracing::warn!(%err, "background /api/hub/autonomy/pulse failed");
            }
        });
        Ok(Json(json!({
            "ok": true,
            "accepted": true,
            "mode": mode.map(|m| m.as_str()),
        })))
    }
}

pub async fn list_decisions(
    Extension(hub): Extension<HubControlService>,
    Query(query): Query<ListDecisionsQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let items = hub
        .decisions()
        .list(limit, query.kind.as_deref())
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let total = items.len();
    Ok(Json(json!({
        "items": items,
        "total": total,
    })))
}
