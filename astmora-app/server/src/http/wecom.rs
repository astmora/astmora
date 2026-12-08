//! HTTP management API for the WeCom AI Bot long-connection subsystem (`/api/wecom/*`).

use axum::{
    extract::{Extension, Path},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::wecom::{UpdateWeComConfigParams, WeComBinding, WeComBridge, WeComStoreError};

use super::ApiError;

impl From<WeComStoreError> for ApiError {
    fn from(err: WeComStoreError) -> Self {
        let status = match &err {
            WeComStoreError::InvalidInput(_) => StatusCode::BAD_REQUEST,
            WeComStoreError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self::new(status, err.to_string())
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct SendWeComMessageBody {
    #[serde(default)]
    pub chatid: String,
    #[serde(default)]
    pub content: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpsertWeComBindingBody {
    #[serde(default)]
    pub chat_key: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub user_alias: String,
}

pub async fn get_status(Extension(wecom): Extension<WeComBridge>) -> Json<Value> {
    let st = wecom.status().await;
    Json(serde_json::to_value(st).unwrap_or_else(|_| json!({ "enabled": false })))
}

pub async fn update_config(
    Extension(wecom): Extension<WeComBridge>,
    Json(body): Json<UpdateWeComConfigParams>,
) -> Result<Json<Value>, ApiError> {
    let mut st = wecom
        .save_config(body)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    if st.enabled && st.configured {
        for _ in 0..20 {
            if st.authenticated
                || matches!(
                    st.state.as_str(),
                    "auth_failed" | "disconnected" | "disconnected_by_peer"
                )
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            st = wecom.status().await;
        }
    }
    Ok(Json(json!({
        "ok": true,
        "status": st,
    })))
}

pub async fn reconnect(Extension(wecom): Extension<WeComBridge>) -> Result<Json<Value>, ApiError> {
    let st = wecom
        .reconnect()
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "status": st,
    })))
}

pub async fn send_message(
    Extension(wecom): Extension<WeComBridge>,
    Json(body): Json<SendWeComMessageBody>,
) -> Result<Json<Value>, ApiError> {
    let ack = wecom
        .send_markdown(&body.chatid, &body.content)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({
        "ok": true,
        "req_id": ack.headers.req_id,
        "errcode": ack.errcode.unwrap_or(0),
        "errmsg": ack.errmsg.unwrap_or_else(|| "ok".to_owned()),
    })))
}

pub async fn list_bindings(
    Extension(wecom): Extension<WeComBridge>,
) -> Result<Json<Value>, ApiError> {
    let store = wecom.open_store()?;
    let bindings = store.list()?;
    Ok(Json(json!({ "bindings": bindings })))
}

pub async fn upsert_binding(
    Extension(wecom): Extension<WeComBridge>,
    Json(body): Json<UpsertWeComBindingBody>,
) -> Result<Json<Value>, ApiError> {
    let store = wecom.open_store()?;
    let binding = store.upsert(WeComBinding {
        chat_key: body.chat_key,
        agent_id: body.agent_id,
        session_id: body.session_id,
        user_alias: body.user_alias,
        ..Default::default()
    })?;
    Ok(Json(
        serde_json::to_value(binding).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn get_binding(
    Extension(wecom): Extension<WeComBridge>,
    Path(chat_key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let store = wecom.open_store()?;
    match store.get(&chat_key)? {
        Some(binding) => Ok(Json(
            serde_json::to_value(binding).unwrap_or_else(|_| json!({})),
        )),
        None => Err(ApiError::new(StatusCode::NOT_FOUND, "binding_not_found")),
    }
}

pub async fn delete_binding(
    Extension(wecom): Extension<WeComBridge>,
    Path(chat_key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let store = wecom.open_store()?;
    let deleted = store.remove(&chat_key)?;
    Ok(Json(json!({ "ok": deleted, "chat_key": chat_key })))
}
