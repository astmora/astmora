use axum::{
    extract::{Path, Query, State},
    http::{Extensions, HeaderMap, StatusCode, Uri},
    Extension, Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use astmora_core::{
    memory::{MemoryEmbedder, MemoryReranker},
    runtime::decision_router::DecisionRouterConfig,
};

use crate::{
    config::{ConfigStore, UpsertConfigItem},
    devices::{
        live_motor::{invalidate_motor_health_cache, LocalMotorClient},
        live_text_screen::{configured_vlm_endpoint, configured_vlm_model},
        live_vision::{invalidate_grounder_health_cache, LocalVisualGrounder},
    },
    library::LibraryServerState,
};

use super::{
    audio::{
        is_local_or_private_endpoint, is_voice_master_disabled, resolve_asr_config,
        resolve_asr_transport_mode, resolve_tts_config, AsrTransportMode,
    },
    daemon::is_trusted_workbench_client_parts,
    ApiError, AppState,
};

#[derive(Debug, Default, Deserialize)]
pub struct ListConfigQuery {
    #[serde(default)]
    pub category: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct CapabilitiesQuery {
    #[serde(default)]
    pub probe: bool,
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

fn endpoint_host_label(raw_url: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw_url.trim()).ok()?;
    let host = url.host_str()?;
    Some(match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_owned(),
    })
}

fn endpoint_mode_label(enabled: bool, endpoint: Option<&str>) -> &'static str {
    if !enabled {
        return "disabled";
    }
    match endpoint {
        Some(ep) if !ep.trim().is_empty() => {
            if is_local_or_private_endpoint(ep) {
                "local"
            } else {
                "cloud"
            }
        }
        _ => "disabled",
    }
}

fn read_effective_str(state: &AppState, key: &str) -> Option<String> {
    state.config.get_enabled_value(key).or_else(|| {
        std::env::var(key)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    })
}

fn read_toggle_setting(state: &AppState, key: &str) -> &'static str {
    match read_effective_str(state, key)
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("0" | "false" | "off" | "no" | "disabled") => "false",
        Some("1" | "true" | "on" | "yes" | "enabled") => "true",
        _ => "auto",
    }
}

/// `GET /api/system/capabilities` — Unified runtime capability snapshot describing all optional
/// BYOK / local model enhancements so Web, Desktop, and Mobile UIs can gracefully hide unconfigured
/// features (pure-cloud SaaS mode) and let advanced users toggle or configure them live.
pub async fn system_capabilities(
    State(state): State<AppState>,
    Query(query): Query<CapabilitiesQuery>,
) -> Json<Value> {
    let local_models_mode = match read_effective_str(&state, "ASTMORA_LOCAL_MODELS_MODE")
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("cloud_only" | "cloud" | "off" | "none" | "disabled") => "cloud_only",
        _ => "auto",
    };

    // 1. Voice (ASR + TTS)
    let voice_toggle = read_toggle_setting(&state, "ASTMORA_VOICE_ENABLED");
    let voice_master_disabled = is_voice_master_disabled(&state);
    let asr_cfg = resolve_asr_config(&state).ok().flatten();
    let tts_cfg = resolve_tts_config(&state).ok().flatten();
    let asr_mode = resolve_asr_transport_mode(&state);
    let voice_configured = asr_cfg.is_some() || tts_cfg.is_some();
    let voice_enabled = !voice_master_disabled && voice_configured;
    let voice_transport = if !voice_enabled {
        None
    } else if asr_cfg.is_some() {
        Some(match asr_mode {
            AsrTransportMode::Http => "http",
            AsrTransportMode::StreamWs => "stream_ws",
            AsrTransportMode::Auto => {
                if asr_cfg
                    .as_ref()
                    .is_some_and(|c| is_local_or_private_endpoint(&c.transcriptions_url))
                {
                    "stream_ws"
                } else {
                    "http"
                }
            }
        })
    } else {
        Some("tts_only")
    };
    let voice_primary_ep = asr_cfg
        .as_ref()
        .map(|c| c.transcriptions_url.as_str())
        .or_else(|| tts_cfg.as_ref().map(|c| c.speech_url.as_str()));
    let voice_fast_lane = read_effective_str(&state, "ASTMORA_VOICE_FAST_LANE")
        .unwrap_or_else(|| "greeting_only".to_owned());
    let voice_reasoning_effort = read_effective_str(&state, "ASTMORA_VOICE_REASONING_EFFORT")
        .unwrap_or_else(|| "low".to_owned());

    // 2. Decision Router (SystemOne / Clef-Flash or cloud gateway)
    let dr_cfg = state.runtime.decision_router_config();
    let dr_enabled = dr_cfg.is_endpoint_configured();
    let dr_ep = dr_cfg.endpoint_url.as_deref();

    // 3. Embedding
    let embedder = state.runtime.memory_embedder();
    let embed_enabled = embedder.is_enabled();
    let embed_ep = embedder.endpoint();

    // 4. Reranker
    let reranker = state.runtime.memory_reranker();
    let rerank_enabled = reranker.is_enabled();
    let rerank_ep = read_effective_str(&state, "ASTMORA_RERANK_ENDPOINT");

    // 5. Screen VLM (text-screen + visual grounder)
    let screen_vlm_ep = configured_vlm_endpoint();
    let screen_vlm_enabled = screen_vlm_ep.is_some();
    let screen_vlm_available = if query.probe && screen_vlm_enabled {
        LocalVisualGrounder::from_env().is_available().await
    } else {
        screen_vlm_enabled
    };

    // 6. Visual-Motor
    let motor_client = LocalMotorClient::from_env();
    let motor_enabled = motor_client.is_enabled();
    let motor_ep = motor_enabled.then(|| motor_client.config().endpoint.clone());
    let motor_available = if query.probe && motor_enabled {
        motor_client.health().await.healthy
    } else {
        motor_enabled
    };

    Json(json!({
        "ok": true,
        "local_models_mode": local_models_mode,
        "capabilities": {
            "voice": {
                "enabled": voice_enabled,
                "toggle": voice_toggle,
                "configured": voice_configured,
                "available": voice_enabled,
                "mode": endpoint_mode_label(voice_enabled, voice_primary_ep),
                "asr_configured": asr_cfg.is_some(),
                "tts_configured": tts_cfg.is_some(),
                "asr_mode": asr_mode.as_str(),
                "transport": voice_transport,
                "asr_model": asr_cfg.as_ref().map(|c| c.model.as_str()),
                "asr_endpoint_host": asr_cfg.as_ref().map(|c| c.endpoint_host.as_str()),
                "tts_model": tts_cfg.as_ref().map(|c| c.model.as_str()),
                "tts_voice": tts_cfg.as_ref().map(|c| c.voice.as_str()),
                "tts_endpoint_host": tts_cfg.as_ref().map(|c| c.endpoint_host.as_str()),
                "fast_lane": voice_fast_lane,
                "reasoning_effort": voice_reasoning_effort,
            },
            "decision_router": {
                "enabled": dr_enabled,
                "toggle": read_toggle_setting(&state, "ASTMORA_DECISION_ROUTER_ENABLED"),
                "configured": dr_enabled,
                "available": dr_enabled,
                "mode": endpoint_mode_label(dr_enabled, dr_ep),
                "endpoint_host": dr_ep.and_then(endpoint_host_label),
                "model": dr_cfg.model,
            },
            "embedding": {
                "enabled": embed_enabled,
                "toggle": read_toggle_setting(&state, "ASTMORA_EMBED_ENABLED"),
                "configured": embed_enabled,
                "available": embed_enabled,
                "mode": endpoint_mode_label(embed_enabled, embed_ep),
                "endpoint_host": embed_ep.and_then(endpoint_host_label),
                "model": embedder.model(),
                "fallback": "sqlite_fts5",
            },
            "reranker": {
                "enabled": rerank_enabled,
                "toggle": read_toggle_setting(&state, "ASTMORA_RERANK_ENABLED"),
                "configured": rerank_enabled,
                "available": rerank_enabled,
                "mode": endpoint_mode_label(rerank_enabled, rerank_ep.as_deref()),
                "endpoint_host": rerank_ep.as_deref().and_then(endpoint_host_label),
                "model": reranker.model(),
            },
            "screen_vlm": {
                "enabled": screen_vlm_enabled,
                "toggle": read_toggle_setting(&state, "ASTMORA_SCREEN_VLM_ENABLED"),
                "configured": screen_vlm_enabled,
                "available": screen_vlm_available,
                "mode": endpoint_mode_label(screen_vlm_enabled, screen_vlm_ep.as_deref()),
                "endpoint_host": screen_vlm_ep.as_deref().and_then(endpoint_host_label),
                "model": screen_vlm_enabled.then(configured_vlm_model),
                "fallback": "primary_llm_vision",
            },
            "visual_motor": {
                "enabled": motor_enabled,
                "toggle": read_toggle_setting(&state, "ASTMORA_MOTOR_ENABLED"),
                "configured": motor_enabled,
                "available": motor_available,
                "mode": endpoint_mode_label(motor_enabled, motor_ep.as_deref()),
                "endpoint_host": motor_ep.as_deref().and_then(endpoint_host_label),
                "model": motor_enabled.then(|| motor_client.config().model.clone()),
                "fallback": "accessibility_planner",
            },
        },
    }))
}

fn apply_immediate_runtime_config(
    state: &AppState,
    library: Option<&LibraryServerState>,
    key: &str,
    value: &str,
) {
    if key == "ASTMORA_STRICT_ATTENTION" {
        let enabled = !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        );
        state.runtime.set_strict_attention_gate(enabled);
        return;
    }

    let affects_all_local = key == "ASTMORA_LOCAL_MODELS_MODE";
    if affects_all_local
        || key.starts_with("ASTMORA_DECISION_ROUTER_")
        || key.starts_with("ASTMORA_CHAT_")
        || key.starts_with("ASTMORA_PLAN_")
    {
        state
            .runtime
            .set_decision_router_config(DecisionRouterConfig::from_env());
    }
    if affects_all_local
        || key.starts_with("ASTMORA_EMBED_")
        || key.starts_with("ASTMORA_MEMORY_EMBED_")
    {
        state.runtime.set_memory_embedder(MemoryEmbedder::from_env());
    }
    if affects_all_local
        || key.starts_with("ASTMORA_RERANK_")
        || key.starts_with("ASTMORA_MEMORY_RERANK_")
    {
        let reranker = MemoryReranker::from_env();
        state.runtime.set_memory_reranker(reranker.clone());
        if let Some(lib) = library {
            lib.store.set_reranker(reranker);
        }
    }
    if affects_all_local || key.starts_with("ASTMORA_SCREEN_VLM_") {
        invalidate_grounder_health_cache();
    }
    if affects_all_local || key.starts_with("ASTMORA_MOTOR_") {
        invalidate_motor_health_cache();
    }
}

pub async fn upsert_config_item(
    State(state): State<AppState>,
    library: Option<Extension<LibraryServerState>>,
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
    apply_immediate_runtime_config(&state, library.as_deref(), &key, &val);
    Ok(Json(json!({
        "ok": true,
        "item": item,
    })))
}

pub async fn batch_upsert_config(
    State(state): State<AppState>,
    library: Option<Extension<LibraryServerState>>,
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
        apply_immediate_runtime_config(&state, library.as_deref(), &key, &val);
    }

    let dotenv_result = if let Some(raw) = body.dotenv.as_deref() {
        if !raw.trim().is_empty() {
            let res = state
                .config
                .import_dotenv(raw, body.category.as_deref(), body.overwrite)?;
            for k in &res.updated_keys {
                let v = std::env::var(k).unwrap_or_default();
                apply_immediate_runtime_config(&state, library.as_deref(), k, &v);
            }
            Some(res)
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
    library: Option<Extension<LibraryServerState>>,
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
    apply_immediate_runtime_config(&state, library.as_deref(), &key, "");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_mode_classifies_local_cloud_and_disabled() {
        assert_eq!(endpoint_mode_label(false, Some("http://127.0.0.1:11439/v1")), "disabled");
        assert_eq!(endpoint_mode_label(true, None), "disabled");
        assert_eq!(endpoint_mode_label(true, Some("http://127.0.0.1:11439/v1")), "local");
        assert_eq!(endpoint_mode_label(true, Some("http://192.168.31.104:11435/v1")), "local");
        assert_eq!(
            endpoint_mode_label(true, Some("https://api.openai.com/v1/audio/transcriptions")),
            "cloud"
        );
        assert_eq!(
            endpoint_host_label("https://api.openai.com/v1/audio/transcriptions").as_deref(),
            Some("api.openai.com")
        );
        assert_eq!(
            endpoint_host_label("http://127.0.0.1:8765/v1/systemone").as_deref(),
            Some("127.0.0.1:8765")
        );
    }

    #[tokio::test]
    async fn visual_grounder_and_motor_skip_probing_when_unconfigured() {
        // Guard against inherited host env vars during test execution
        let prev_vlm = std::env::var("ASTMORA_SCREEN_VLM_ENDPOINT").ok();
        let prev_vlm_en = std::env::var("ASTMORA_SCREEN_VLM_ENABLED").ok();
        let prev_motor = std::env::var("ASTMORA_MOTOR_ENDPOINT").ok();
        let prev_motor_en = std::env::var("ASTMORA_MOTOR_ENABLED").ok();

        std::env::remove_var("ASTMORA_SCREEN_VLM_ENDPOINT");
        std::env::remove_var("ASTMORA_SCREEN_VLM_ENABLED");
        std::env::remove_var("ASTMORA_MOTOR_ENDPOINT");
        std::env::remove_var("ASTMORA_MOTOR_ENABLED");
        invalidate_grounder_health_cache();
        invalidate_motor_health_cache();

        let grounder = LocalVisualGrounder::from_env();
        assert!(!grounder.is_enabled(), "unconfigured grounder must be disabled");
        assert!(!grounder.is_available().await, "unconfigured grounder must not probe localhost");

        let motor = LocalMotorClient::from_env();
        assert!(!motor.is_enabled(), "unconfigured motor must be disabled");
        let health = motor.health().await;
        assert!(!health.healthy);
        assert_eq!(health.error.as_deref(), Some("visual_motor_disabled"));

        // Restore any previous environment
        if let Some(v) = prev_vlm {
            std::env::set_var("ASTMORA_SCREEN_VLM_ENDPOINT", v);
        }
        if let Some(v) = prev_vlm_en {
            std::env::set_var("ASTMORA_SCREEN_VLM_ENABLED", v);
        }
        if let Some(v) = prev_motor {
            std::env::set_var("ASTMORA_MOTOR_ENDPOINT", v);
        }
        if let Some(v) = prev_motor_en {
            std::env::set_var("ASTMORA_MOTOR_ENABLED", v);
        }
    }
}
