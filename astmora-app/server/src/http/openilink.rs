//! HTTP management API for the WeChat OpeniLink binding table.
//!
//! Routes (registered in `http/mod.rs`):
//! - `GET    /api/openilink/bindings`         — list all bindings
//! - `POST   /api/openilink/bindings`         — upsert a binding
//! - `GET    /api/openilink/bindings/{oid}`    — lookup by open_id
//! - `DELETE /api/openilink/bindings/{oid}`    — remove a binding

use std::path::PathBuf;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::openilink::{OpeniLinkBinding, OpeniLinkError, OpeniLinkStore};

use super::{ApiError, AppState};

impl From<OpeniLinkError> for ApiError {
    fn from(err: OpeniLinkError) -> Self {
        let status = match &err {
            OpeniLinkError::InvalidInput(_) => StatusCode::BAD_REQUEST,
            OpeniLinkError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self::new(status, err.to_string())
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct UpsertBindingBody {
    #[serde(default)]
    pub open_id: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub user_alias: String,
}

/// Lazily-opened per-process binding store rooted at `<data_dir>/openilink.db`.
fn store(state: &AppState) -> Result<OpeniLinkStore, ApiError> {
    let path: PathBuf = state
        .runtime
        .agents()
        .paths()
        .data_dir()
        .join("openilink.db");
    OpeniLinkStore::from_path(&path).map_err(ApiError::from)
}

pub async fn list_bindings(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let store = store(&state)?;
    let bindings = store.list()?;
    Ok(Json(json!({ "bindings": bindings })))
}

pub async fn upsert_binding(
    State(state): State<AppState>,
    Json(body): Json<UpsertBindingBody>,
) -> Result<Json<Value>, ApiError> {
    let store = store(&state)?;
    let binding = store.upsert(OpeniLinkBinding {
        open_id: body.open_id,
        agent_id: body.agent_id,
        device_id: body.device_id,
        user_alias: body.user_alias,
        ..Default::default()
    })?;
    Ok(Json(
        serde_json::to_value(binding).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn get_binding(
    State(state): State<AppState>,
    Path(open_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let store = store(&state)?;
    match store.get(&open_id)? {
        Some(binding) => Ok(Json(
            serde_json::to_value(binding).unwrap_or_else(|_| json!({})),
        )),
        None => Err(ApiError::new(StatusCode::NOT_FOUND, "binding_not_found")),
    }
}

pub async fn delete_binding(
    State(state): State<AppState>,
    Path(open_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let store = store(&state)?;
    let deleted = store.remove(&open_id)?;
    Ok(Json(json!({ "ok": deleted, "open_id": open_id })))
}
