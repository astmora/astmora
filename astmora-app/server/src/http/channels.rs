//! HTTP management & webhook ingress endpoints for unified multi-channel messaging (`/api/channels/*`).

use axum::{
    body::Bytes,
    extract::{Extension, Path, Query},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::channels::{
    feishu, merge_settings_preserving_secrets,
    store::{ChannelBinding, ChannelConfig, ChannelKind, ChannelStoreError, SessionMode},
    webhook, wechat_ilink,
    wecom::{self, WeComWebhookQuery},
    ChannelManager,
};

use super::ApiError;

impl From<ChannelStoreError> for ApiError {
    fn from(err: ChannelStoreError) -> Self {
        let status = match &err {
            ChannelStoreError::InvalidInput(_) => StatusCode::BAD_REQUEST,
            ChannelStoreError::NotFound(_) => StatusCode::NOT_FOUND,
            ChannelStoreError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self::new(status, err.to_string())
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct UpsertChannelBody {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub default_agent_id: Option<String>,
    #[serde(default)]
    pub require_binding: Option<bool>,
    #[serde(default)]
    pub allowed_peers: Option<Vec<String>>,
    #[serde(default)]
    pub session_mode: Option<SessionMode>,
    #[serde(default, alias = "settings")]
    pub config: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ToggleChannelBody {
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct TestChannelBody {
    #[serde(default)]
    pub to: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct BindingsQuery {
    #[serde(default)]
    pub channel_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpsertBindingBody {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub external_user_id: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub user_alias: String,
    #[serde(default)]
    pub session_mode_override: Option<SessionMode>,
}

pub async fn list_channels(
    Extension(channels): Extension<ChannelManager>,
) -> Result<Json<Value>, ApiError> {
    let list = channels.list_views().await?;
    Ok(Json(json!({ "ok": true, "channels": list })))
}

pub async fn get_channel(
    Extension(channels): Extension<ChannelManager>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let cfg = channels
        .store()
        .get_channel(&id)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "channel_not_found"))?;
    let view = channels.view_for(cfg).await;
    Ok(Json(json!({ "ok": true, "channel": view })))
}

pub async fn create_channel(
    Extension(channels): Extension<ChannelManager>,
    Extension(entitlement): Extension<crate::entitlement::EntitlementManager>,
    Json(body): Json<UpsertChannelBody>,
) -> Result<Json<Value>, ApiError> {
    entitlement
        .check_feature(astmora_mesh::proto::FEATURE_IM_CHANNELS)
        .await
        .map_err(|msg| ApiError::new(StatusCode::PAYMENT_REQUIRED, msg))?;
    let kind_raw = body
        .kind
        .as_deref()
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "kind is required"))?;
    let kind = ChannelKind::parse(kind_raw).ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("unsupported channel kind '{kind_raw}'"),
        )
    })?;

    if let Some(ref explicit_id) = body.id {
        if !explicit_id.trim().is_empty() && channels.store().get_channel(explicit_id)?.is_some() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!("channel '{}' already exists", explicit_id.trim()),
            ));
        }
    }

    let name = body
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| kind.display_label())
        .to_owned();
    let incoming_settings = body
        .config
        .unwrap_or_else(|| Value::Object(Default::default()));
    let merged_settings = merge_settings_preserving_secrets(
        kind,
        &Value::Object(Default::default()),
        &incoming_settings,
    );

    let cfg = ChannelConfig {
        id: body.id.unwrap_or_default(),
        kind,
        name,
        enabled: body.enabled.unwrap_or(true),
        default_agent_id: body
            .default_agent_id
            .unwrap_or_else(|| "intelligence-hub".to_owned()),
        require_binding: body.require_binding.unwrap_or(false),
        allowed_peers: body.allowed_peers.unwrap_or_default(),
        session_mode: body.session_mode.unwrap_or_default(),
        settings: merged_settings,
        created_at: String::new(),
        updated_at: String::new(),
    };

    let saved = channels.store().upsert_channel(cfg)?;
    channels.sync_channel_worker(&saved.id).await;
    let view = channels.view_for(saved).await;
    Ok(Json(json!({ "ok": true, "channel": view })))
}

pub async fn update_channel(
    Extension(channels): Extension<ChannelManager>,
    Path(id): Path<String>,
    Json(body): Json<UpsertChannelBody>,
) -> Result<Json<Value>, ApiError> {
    let existing = channels
        .store()
        .get_channel(&id)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "channel_not_found"))?;

    let kind = match body.kind.as_deref() {
        Some(raw) if !raw.trim().is_empty() => ChannelKind::parse(raw).ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("unsupported channel kind '{raw}'"),
            )
        })?,
        _ => existing.kind,
    };

    let settings = match body.config {
        Some(ref incoming) => merge_settings_preserving_secrets(kind, &existing.settings, incoming),
        None => existing.settings.clone(),
    };

    let next = ChannelConfig {
        id: existing.id,
        kind,
        name: body.name.unwrap_or(existing.name),
        enabled: body.enabled.unwrap_or(existing.enabled),
        default_agent_id: body.default_agent_id.unwrap_or(existing.default_agent_id),
        require_binding: body.require_binding.unwrap_or(existing.require_binding),
        allowed_peers: body.allowed_peers.unwrap_or(existing.allowed_peers),
        session_mode: body.session_mode.unwrap_or(existing.session_mode),
        settings,
        created_at: existing.created_at,
        updated_at: existing.updated_at,
    };

    let saved = channels.store().upsert_channel(next)?;
    channels.sync_channel_worker(&saved.id).await;
    let view = channels.view_for(saved).await;
    Ok(Json(json!({ "ok": true, "channel": view })))
}

pub async fn delete_channel(
    Extension(channels): Extension<ChannelManager>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    channels.stop_channel_worker(&id).await;
    let deleted = channels.store().delete_channel(&id)?;
    channels.sync_channel_worker(&id).await;
    Ok(Json(json!({ "ok": deleted, "id": id })))
}

pub async fn toggle_channel(
    Extension(channels): Extension<ChannelManager>,
    Path(id): Path<String>,
    body: Option<Json<ToggleChannelBody>>,
) -> Result<Json<Value>, ApiError> {
    let mut cfg = channels
        .store()
        .get_channel(&id)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "channel_not_found"))?;
    let next_enabled = body.and_then(|Json(b)| b.enabled).unwrap_or(!cfg.enabled);
    cfg.enabled = next_enabled;
    let saved = channels.store().upsert_channel(cfg)?;
    channels.sync_channel_worker(&saved.id).await;
    let view = channels.view_for(saved).await;
    Ok(Json(json!({ "ok": true, "channel": view })))
}

pub async fn restart_channel(
    Extension(channels): Extension<ChannelManager>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let cfg = channels
        .store()
        .get_channel(&id)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "channel_not_found"))?;
    channels.sync_channel_worker(&cfg.id).await;
    let view = channels.view_for(cfg).await;
    Ok(Json(json!({ "ok": true, "channel": view })))
}

pub async fn test_channel(
    Extension(channels): Extension<ChannelManager>,
    Path(id): Path<String>,
    Json(body): Json<TestChannelBody>,
) -> Result<Json<Value>, ApiError> {
    channels
        .test_send(&id, &body.to, &body.text)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn start_wechat_qr(
    Extension(channels): Extension<ChannelManager>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let qr = wechat_ilink::start_qr_login(&channels, &id)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(json!({ "ok": true, "qr": qr })))
}

pub async fn get_wechat_qr(
    Extension(channels): Extension<ChannelManager>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let _ = channels
        .store()
        .get_channel(&id)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "channel_not_found"))?;
    let qr = channels.get_qr_status(&id).await;
    Ok(Json(json!({ "ok": true, "qr": qr })))
}

pub async fn logout_wechat(
    Extension(channels): Extension<ChannelManager>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let view = wechat_ilink::logout(&channels, &id)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    Ok(Json(json!({ "ok": true, "channel": view })))
}

pub async fn list_bindings(
    Extension(channels): Extension<ChannelManager>,
    Query(query): Query<BindingsQuery>,
) -> Result<Json<Value>, ApiError> {
    let bindings = channels
        .store()
        .list_bindings(query.channel_id.as_deref())?;
    let legacy = channels.list_legacy_openilink_bindings();
    Ok(Json(json!({
        "ok": true,
        "bindings": bindings,
        "legacy_openilink_bindings": legacy,
    })))
}

pub async fn upsert_binding(
    Extension(channels): Extension<ChannelManager>,
    Json(body): Json<UpsertBindingBody>,
) -> Result<Json<Value>, ApiError> {
    let binding = channels.store().upsert_binding(ChannelBinding {
        id: body.id,
        channel_id: body.channel_id,
        external_user_id: body.external_user_id,
        agent_id: body.agent_id,
        device_id: body.device_id,
        user_alias: body.user_alias,
        session_mode_override: body.session_mode_override,
        ..Default::default()
    })?;
    Ok(Json(json!({ "ok": true, "binding": binding })))
}

pub async fn delete_binding(
    Extension(channels): Extension<ChannelManager>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let deleted = channels.store().delete_binding(&id)?;
    Ok(Json(json!({ "ok": deleted, "id": id })))
}

// ---------------------------------------------------------------------------
// Public Inbound Webhook Endpoints (exempt from remote device-token auth)
// ---------------------------------------------------------------------------

pub async fn wecom_webhook_get(
    Extension(channels): Extension<ChannelManager>,
    Path(id): Path<String>,
    Query(query): Query<WeComWebhookQuery>,
) -> Result<String, (StatusCode, String)> {
    wecom::handle_webhook_verify(&channels, &id, query).await
}

pub async fn wecom_webhook_post(
    Extension(channels): Extension<ChannelManager>,
    Path(id): Path<String>,
    Query(query): Query<WeComWebhookQuery>,
    raw_body: Bytes,
) -> Result<String, (StatusCode, String)> {
    let xml = String::from_utf8(raw_body.to_vec())
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid utf8 xml: {e}")))?;
    wecom::handle_webhook_event(&channels, &id, query, xml).await
}

pub async fn feishu_webhook_post(
    Extension(channels): Extension<ChannelManager>,
    Path(id): Path<String>,
    raw_body: Bytes,
) -> Result<Json<Value>, (StatusCode, String)> {
    let val = feishu::handle_webhook(&channels, &id, &raw_body).await?;
    Ok(Json(val))
}

pub async fn generic_webhook_inbound(
    Extension(channels): Extension<ChannelManager>,
    Path(id): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let (status, val) = webhook::handle_inbound(&channels, &id, &headers, &raw_body).await?;
    Ok((status, Json(val)))
}
