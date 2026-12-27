use astmora_mesh::proto::BillingCheckoutRequest;
use axum::{
    extract::{Extension, Query, Request},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{entitlement::EntitlementManager, mesh::is_local_or_trusted_web_request};

use super::ApiError;

#[derive(Debug, Default, Deserialize)]
pub struct BillingStatusQuery {
    #[serde(default)]
    pub refresh: Option<bool>,
}

pub async fn get_billing_status(
    Extension(entitlement): Extension<EntitlementManager>,
    Query(query): Query<BillingStatusQuery>,
) -> Json<Value> {
    let view = entitlement.status(query.refresh.unwrap_or(false)).await;
    Json(serde_json::to_value(view).unwrap_or_else(|_| json!({})))
}

pub async fn post_billing_checkout(
    Extension(entitlement): Extension<EntitlementManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机客户端或可信 Web 会话变更订阅套餐",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败：{e}")))?;
    let body: BillingCheckoutRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("无效 JSON：{e}")))?;
    if body.plan_id.trim().is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "plan_id 不能为空"));
    }
    let resp = entitlement
        .checkout(&body)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(serde_json::to_value(resp).unwrap_or_else(|_| json!({}))))
}
