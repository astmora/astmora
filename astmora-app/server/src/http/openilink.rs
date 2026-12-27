//! HTTP management API for the WeChat OpeniLink binding table.
//!
//! Routes (registered in `http/mod.rs`):
//! - `GET    /api/openilink/bindings`         — list all bindings
//! - `POST   /api/openilink/bindings`         — upsert a binding
//! - `GET    /api/openilink/bindings/{oid}`    — lookup by open_id
//! - `DELETE /api/openilink/bindings/{oid}`    — remove a binding

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
};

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

static OPENILINK_STORES: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<OpeniLinkStore>>>>> =
    OnceLock::new();

/// Lazily-opened per-path cached binding store rooted at `<data_dir>/openilink.db`
/// (avoids reopening SQLite & running DDL on every HTTP request).
fn cached_store(state: &AppState) -> Result<Arc<Mutex<OpeniLinkStore>>, ApiError> {
    let path: PathBuf = state
        .runtime
        .agents()
        .paths()
        .data_dir()
        .join("openilink.db");
    let map = OPENILINK_STORES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = guard.get(&path) {
        return Ok(existing.clone());
    }
    let opened = Arc::new(Mutex::new(
        OpeniLinkStore::from_path(&path).map_err(ApiError::from)?,
    ));
    guard.insert(path, opened.clone());
    Ok(opened)
}

pub async fn list_bindings(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let store = cached_store(&state)?;
    let bindings = tokio::task::spawn_blocking(move || {
        store.lock().unwrap_or_else(|e| e.into_inner()).list()
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(json!({ "bindings": bindings })))
}

pub async fn upsert_binding(
    State(state): State<AppState>,
    Json(body): Json<UpsertBindingBody>,
) -> Result<Json<Value>, ApiError> {
    let store = cached_store(&state)?;
    let binding = tokio::task::spawn_blocking(move || {
        store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upsert(OpeniLinkBinding {
                open_id: body.open_id,
                agent_id: body.agent_id,
                device_id: body.device_id,
                user_alias: body.user_alias,
                ..Default::default()
            })
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(
        serde_json::to_value(binding).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn get_binding(
    State(state): State<AppState>,
    Path(open_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let store = cached_store(&state)?;
    let found = tokio::task::spawn_blocking(move || {
        store.lock().unwrap_or_else(|e| e.into_inner()).get(&open_id)
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    match found {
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
    let store = cached_store(&state)?;
    let oid = open_id.clone();
    let deleted = tokio::task::spawn_blocking(move || {
        store.lock().unwrap_or_else(|e| e.into_inner()).remove(&oid)
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(json!({ "ok": deleted, "open_id": open_id })))
}
