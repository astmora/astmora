use axum::{
    extract::{Path, Query, State},
    http::{Extensions, HeaderMap, StatusCode, Uri},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::config::{ConfigStore, UpsertConfigItem};

use super::{daemon::is_trusted_workbench_client_parts, ApiError, AppState};

#[derive(Debug, Default, Deserialize)]
pub struct ListConfigQuery {
    #[serde(default)]
    pub category: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ExportConfigQuery {
    #[serde(default)]
    pub include_secrets: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct BatchConfigBody {
    #[serde(default)]
    pub items: Vec<UpsertConfigItem>,
    #[serde(default)]
    pub dotenv: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default = "default_true")]
    pub overwrite: bool,
}

fn default_true() -> bool {
    true
}

pub async fn list_config(
    State(state): State<AppState>,
    Query(query): Query<ListConfigQuery>,
) -> Result<Json<Value>, ApiError> {
    let (items, summary) = state.config.list_views(query.category.as_deref())?;
    let providers_count = state
        .llm
        .api()
        .store()
        .and_then(|s| s.list_providers().ok())
        .map(|list| list.len())
        .unwrap_or(0);
    let models_count = state
        .llm
        .api()
        .store()
        .and_then(|s| s.list_models().ok())
        .map(|list| list.len())
        .unwrap_or(0);
    Ok(Json(json!({
        "items": items,
        "categories": ConfigStore::categories(),
        "summary": summary,
        "providers_count": providers_count,
        "models_count": models_count,
        "default_model": state.llm.api().default_model(),
        "security_policy": state.runtime.security_policy(),
        "sandbox": state.runtime.sandbox_status(),
    })))
}

fn apply_immediate_runtime_config(state: &AppState, key: &str, value: &str) {
    if key == "ASTMORA_STRICT_ATTENTION" {
        let enabled = !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        );
        state.runtime.set_strict_attention_gate(enabled);
    }
}

pub async fn upsert_config_item(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    extensions: Extensions,
    Json(body): Json<UpsertConfigItem>,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client_parts(&extensions, &headers, uri.query()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机、可信 Web 会话或同账号配对设备修改配置中心",
        ));
    }
    let key = body.key.clone();
    let val = body.value.clone();
    let item = state.config.upsert_item(body)?;
    apply_immediate_runtime_config(&state, &key, &val);
    Ok(Json(json!({
        "ok": true,
        "item": item,
    })))
}

pub async fn batch_upsert_config(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    extensions: Extensions,
    Json(body): Json<BatchConfigBody>,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client_parts(&extensions, &headers, uri.query()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机、可信 Web 会话或同账号配对设备批量修改配置中心",
        ));
    }
    let mut updated_items = Vec::new();
    for item in body.items {
        let key = item.key.clone();
        let val = item.value.clone();
        updated_items.push(state.config.upsert_item(item)?);
        apply_immediate_runtime_config(&state, &key, &val);
    }

    let dotenv_result = if let Some(raw) = body.dotenv.as_deref() {
        if !raw.trim().is_empty() {
            Some(
                state
                    .config
                    .import_dotenv(raw, body.category.as_deref(), body.overwrite)?,
            )
        } else {
            None
        }
    } else {
        None
    };

    Ok(Json(json!({
        "ok": true,
        "updated_count": updated_items.len() + dotenv_result.as_ref().map(|r| r.imported).unwrap_or(0),
        "items": updated_items,
        "dotenv": dotenv_result,
    })))
}

pub async fn delete_config_item(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    extensions: Extensions,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client_parts(&extensions, &headers, uri.query()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机、可信 Web 会话或同账号配对设备删除配置项",
        ));
    }
    let deleted = state.config.delete_item(&key)?;
    if !deleted {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("config key '{key}' not found in store"),
        ));
    }
    Ok(Json(json!({
        "ok": true,
        "deleted": key,
    })))
}

pub async fn export_config(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    extensions: Extensions,
    Query(query): Query<ExportConfigQuery>,
) -> Result<Json<Value>, ApiError> {
    if !is_trusted_workbench_client_parts(&extensions, &headers, uri.query()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机、可信 Web 会话或同账号配对设备导出配置",
        ));
    }
    let exported = state.config.export_snapshot(query.include_secrets)?;
    Ok(Json(
        serde_json::to_value(exported).unwrap_or_else(|_| json!({})),
    ))
}
