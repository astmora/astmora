//! HTTP management API for the WeCom AI Bot multi-bot long-connection subsystem (`/api/wecom/*`).

use std::path::PathBuf;

use axum::{
    extract::{Extension, Path},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::wecom::{
    CreateWeComBotParams, UpdateWeComConfigParams, WeComBinding, WeComBridge, WeComStoreError,
    DEFAULT_BOT_KEY,
};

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
    pub bot_key: String,
    #[serde(default)]
    pub chatid: String,
    #[serde(default)]
    pub content: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct SendWeComFileBody {
    #[serde(default)]
    pub bot_key: String,
    #[serde(default)]
    pub chatid: String,
    #[serde(default)]
    pub file_path: String,
    #[serde(default)]
    pub media_type: Option<String>,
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
    let bots = wecom.list_bot_statuses().await;
    let mut val = serde_json::to_value(st).unwrap_or_else(|_| json!({ "enabled": false }));
    if let Some(obj) = val.as_object_mut() {
        obj.insert(
            "bots".to_owned(),
            serde_json::to_value(bots).unwrap_or_else(|_| json!([])),
        );
    }
    Json(val)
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
    let key = if body.bot_key.trim().is_empty() {
        DEFAULT_BOT_KEY
    } else {
        body.bot_key.trim()
    };
    let ack = wecom
        .send_markdown_for_bot(key, &body.chatid, &body.content)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({
        "ok": true,
        "bot_key": key,
        "req_id": ack.headers.req_id,
        "errcode": ack.errcode.unwrap_or(0),
        "errmsg": ack.errmsg.unwrap_or_else(|| "ok".to_owned()),
    })))
}

pub async fn send_file(
    Extension(wecom): Extension<WeComBridge>,
    Json(body): Json<SendWeComFileBody>,
) -> Result<Json<Value>, ApiError> {
    let key = if body.bot_key.trim().is_empty() {
        DEFAULT_BOT_KEY
    } else {
        body.bot_key.trim()
    };
    let path = PathBuf::from(body.file_path.trim());
    let res = wecom
        .send_file_for_bot(key, &body.chatid, &path, body.media_type.as_deref())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({
        "ok": true,
        "result": res,
    })))
}

// ---- Multi-Bot endpoints (`/api/wecom/bots/*`) ----

pub async fn list_bots(Extension(wecom): Extension<WeComBridge>) -> Json<Value> {
    let bots = wecom.list_bot_statuses().await;
    Json(json!({
        "ok": true,
        "bots": bots,
    }))
}

pub async fn create_bot(
    Extension(wecom): Extension<WeComBridge>,
    Json(body): Json<CreateWeComBotParams>,
) -> Result<Json<Value>, ApiError> {
    let bot = wecom
        .create_bot(body)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "bot": bot,
    })))
}

pub async fn get_bot(
    Extension(wecom): Extension<WeComBridge>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let bot = wecom
        .bot_status(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({
        "ok": true,
        "bot": bot,
    })))
}

pub async fn update_bot(
    Extension(wecom): Extension<WeComBridge>,
    Path(id): Path<String>,
    Json(body): Json<UpdateWeComConfigParams>,
) -> Result<Json<Value>, ApiError> {
    let mut st = wecom
        .update_bot(&id, body)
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
            if let Ok(next) = wecom.bot_status(&id).await {
                st = next;
            } else {
                break;
            }
        }
    }
    Ok(Json(json!({
        "ok": true,
        "bot": st,
    })))
}

pub async fn delete_bot(
    Extension(wecom): Extension<WeComBridge>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    wecom
        .delete_bot(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "id": id,
    })))
}

pub async fn reconnect_bot(
    Extension(wecom): Extension<WeComBridge>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let bot = wecom
        .reconnect_bot(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "bot": bot,
    })))
}

pub async fn send_message_for_bot(
    Extension(wecom): Extension<WeComBridge>,
    Path(id): Path<String>,
    Json(body): Json<SendWeComMessageBody>,
) -> Result<Json<Value>, ApiError> {
    let ack = wecom
        .send_markdown_for_bot(&id, &body.chatid, &body.content)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({
        "ok": true,
        "bot_key": id,
        "req_id": ack.headers.req_id,
        "errcode": ack.errcode.unwrap_or(0),
        "errmsg": ack.errmsg.unwrap_or_else(|| "ok".to_owned()),
    })))
}

pub async fn send_file_for_bot(
    Extension(wecom): Extension<WeComBridge>,
    Path(id): Path<String>,
    Json(body): Json<SendWeComFileBody>,
) -> Result<Json<Value>, ApiError> {
    let path = PathBuf::from(body.file_path.trim());
    let res = wecom
        .send_file_for_bot(&id, &body.chatid, &path, body.media_type.as_deref())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({
        "ok": true,
        "result": res,
    })))
}

// ---- Bindings (legacy default + per-bot) ----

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
        bot_key: DEFAULT_BOT_KEY.to_owned(),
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

pub async fn list_bot_bindings(
    Extension(wecom): Extension<WeComBridge>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let store = wecom.open_store()?;
    let bindings = store.list_for_bot(&id)?;
    Ok(Json(json!({ "bot_key": id, "bindings": bindings })))
}

pub async fn upsert_bot_binding(
    Extension(wecom): Extension<WeComBridge>,
    Path(id): Path<String>,
    Json(body): Json<UpsertWeComBindingBody>,
) -> Result<Json<Value>, ApiError> {
    let store = wecom.open_store()?;
    let binding = store.upsert_for_bot(
        &id,
        WeComBinding {
            bot_key: id.clone(),
            chat_key: body.chat_key,
            agent_id: body.agent_id,
            session_id: body.session_id,
            user_alias: body.user_alias,
            ..Default::default()
        },
    )?;
    Ok(Json(
        serde_json::to_value(binding).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn delete_bot_binding(
    Extension(wecom): Extension<WeComBridge>,
    Path((id, chat_key)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let store = wecom.open_store()?;
    let deleted = store.remove_for_bot(&id, &chat_key)?;
    Ok(Json(json!({ "ok": deleted, "bot_key": id, "chat_key": chat_key })))
}
